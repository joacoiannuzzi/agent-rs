use futures_util::StreamExt;
use reqwest::{RequestBuilder, Response, StatusCode};
use serde_json::{Value, json};

use super::compact::{COMPACT_PROMPT, CompactRequest, clean_summary};
use super::hint::{HINT_PROMPT, HintRequest, clean_hint};
use super::input::message_item;
use super::limits::{self, LimitsObserver, RateLimits};
use super::models::{ModelInfo, parse_models};
use super::retry::{self, Attempts, Failure, RetryPolicy};
use super::sse::{self, SseDecoder, StreamEvent};
use super::title::{TITLE_CONTEXT_CHARS, TITLE_PROMPT, TitleRequest, clean_title, clip};
use crate::auth::{AuthError, AuthStore, Credentials, ORIGINATOR};
use crate::fs_util::random_hex;

const BASE_URL: &str = "https://chatgpt.com/backend-api/codex";
/// The backend tailors the model list to the client version it is told.
const CLIENT_VERSION: &str = "0.164.0";

const SYSTEM_PROMPT: &str = "You are agent-rs, a helpful assistant in a desktop app on the \
user's computer. Reply in the language the user writes in. Use Markdown when it helps: headings \
and lists for structure, fenced code blocks for code. Be concise unless the user asks for detail.

You can run shell commands on this computer with the exec_command tool. Use it when it helps: \
to inspect files, run programs, or answer questions about this machine. Edit files with the \
apply_patch tool, not with shell commands. The environment below says whether the user approves \
each command and patch before it runs. Prefer read-only commands, keep each command focused, and \
say briefly what you are about to do. Do not run destructive commands (deleting or overwriting \
files, changing system settings) unless the user asked for that.

You can search the web with the web_search tool. Use it for recent events, current versions \
and prices, or anything you are not sure about, and cite the pages you relied on.";

#[derive(Debug)]
pub enum ApiError {
    /// The session is gone; the user must sign in again.
    SignedOut(String),
    Message(String),
}

impl From<AuthError> for ApiError {
    fn from(err: AuthError) -> Self {
        match err {
            AuthError::SignedOut(msg) => ApiError::SignedOut(msg),
            AuthError::Other(msg) => ApiError::Message(msg),
        }
    }
}

pub struct ChatRequest {
    pub model: String,
    pub effort: Option<String>,
    /// Conversation so far, as Responses API items.
    pub input: Vec<Value>,
    pub tools: Vec<Value>,
    /// Let the model call several tools in one round.
    pub parallel_tool_calls: bool,
    /// Facts about the user's machine, appended to the system prompt.
    pub environment: String,
}

impl ChatRequest {
    /// The system prompt with the environment, sent as the first input item.
    pub fn developer_prompt(&self) -> String {
        format!("{SYSTEM_PROMPT}\n\n{}", self.environment)
    }
}

/// A one-off request without tools, like an Auto-mode check.
pub struct SideRequest {
    pub model: String,
    pub effort: Option<String>,
    /// Developer instructions.
    pub instructions: String,
    /// The user message.
    pub input: String,
    /// A Responses `text.format` asking for structured output, if any.
    pub format: Option<Value>,
}

pub struct CodexClient {
    http: reqwest::Client,
    auth: AuthStore,
    base_url: String,
    session_id: String,
    /// Told the plan's usage limits whenever a response reports them.
    on_limits: Option<LimitsObserver>,
    /// How failed requests are tried again.
    retry: RetryPolicy,
}

impl CodexClient {
    pub fn new(http: reqwest::Client, auth: AuthStore) -> Self {
        Self::with_base_url(http, auth, BASE_URL)
    }

    pub fn with_base_url(http: reqwest::Client, auth: AuthStore, base_url: &str) -> Self {
        Self {
            http,
            auth,
            base_url: base_url.trim_end_matches('/').to_owned(),
            session_id: new_session_id(),
            on_limits: None,
            retry: RetryPolicy::default(),
        }
    }

    /// Tries failed requests again as `policy` says, instead of the default.
    #[cfg(test)]
    pub fn with_retry_policy(mut self, policy: RetryPolicy) -> Self {
        self.retry = policy;
        self
    }

    /// Calls `observer` with the plan's usage limits from every response
    /// that reports them (chat, side requests and sub-agents alike).
    pub fn on_limits(mut self, observer: LimitsObserver) -> Self {
        self.on_limits = Some(observer);
        self
    }

    pub async fn list_models(&self) -> Result<Vec<ModelInfo>, ApiError> {
        let url = format!("{}/models?client_version={CLIENT_VERSION}", self.base_url);
        let mut attempts = Attempts::new(self.retry);
        let resp = loop {
            match self
                .send(|creds| self.authorize(self.http.get(&url), creds))
                .await
            {
                Ok(resp) => break resp,
                Err(failure) => tokio::time::sleep(attempts.next(failure)?.delay).await,
            }
        };
        let body: Value = resp
            .json()
            .await
            .map_err(|e| ApiError::Message(format!("Unexpected model list: {e}")))?;
        Ok(parse_models(&body))
    }

    /// Streams one reply, calling `on_event` for each piece until it completes.
    pub async fn stream_chat(
        &self,
        request: ChatRequest,
        on_event: impl FnMut(StreamEvent),
    ) -> Result<(), ApiError> {
        let developer_prompt = request.developer_prompt();
        let mut body = self.request_body(
            &developer_prompt,
            &request.model,
            request.effort.as_deref(),
            request.input,
            &request.tools,
            true,
        );
        body["parallel_tool_calls"] = json!(request.parallel_tool_calls);
        self.stream(&body, on_event).await
    }

    /// Asks the model for a short title for a chat that starts with this exchange.
    pub async fn generate_title(&self, request: TitleRequest) -> Result<String, ApiError> {
        let input = vec![
            message_item("user", &clip(&request.user_message, TITLE_CONTEXT_CHARS)),
            message_item("assistant", &clip(&request.reply, TITLE_CONTEXT_CHARS)),
        ];
        let body = self.request_body(
            TITLE_PROMPT,
            &request.model,
            request.effort.as_deref(),
            input,
            &[],
            false,
        );
        let mut text = String::new();
        self.stream(&body, |event| {
            if let StreamEvent::Text(delta) = event {
                text.push_str(&delta);
            }
        })
        .await?;
        clean_title(&text)
            .ok_or_else(|| ApiError::Message("The model returned an empty title.".into()))
    }

    /// Asks the model for the user's likely next message; `None` when it has no clear guess.
    pub async fn generate_hint(&self, request: HintRequest) -> Result<Option<String>, ApiError> {
        let body = self.request_body(
            HINT_PROMPT,
            &request.model,
            request.effort.as_deref(),
            request.input(),
            &[],
            false,
        );
        let mut text = String::new();
        self.stream(&body, |event| {
            if let StreamEvent::Text(delta) = event {
                text.push_str(&delta);
            }
        })
        .await?;
        Ok(clean_hint(&text))
    }

    /// Asks the model for a handoff summary of a conversation, without tools.
    pub async fn summarize_conversation(
        &self,
        request: CompactRequest,
    ) -> Result<String, ApiError> {
        let body = self.request_body(
            COMPACT_PROMPT,
            &request.model,
            request.effort.as_deref(),
            request.input(),
            &[],
            false,
        );
        let mut text = String::new();
        self.stream(&body, |event| {
            if let StreamEvent::Text(delta) = event {
                text.push_str(&delta);
            }
        })
        .await?;
        clean_summary(&text)
            .ok_or_else(|| ApiError::Message("The model returned an empty summary.".into()))
    }

    /// Runs a side request and returns its text. If the backend refuses the
    /// requested format, it tries once more without one.
    pub async fn complete(&self, request: SideRequest) -> Result<String, ApiError> {
        let input = vec![message_item("user", &request.input)];
        let mut body = self.request_body(
            &request.instructions,
            &request.model,
            request.effort.as_deref(),
            input,
            &[],
            false,
        );
        if let Some(format) = request.format {
            body["text"] = json!({ "format": format });
            match self.collect_text(&body).await {
                Err(ApiError::Message(error)) if error.ends_with("(HTTP 400)") => {
                    if let Some(body) = body.as_object_mut() {
                        body.remove("text");
                    }
                }
                result => return result,
            }
        }
        self.collect_text(&body).await
    }

    /// The text of a streamed reply.
    async fn collect_text(&self, body: &Value) -> Result<String, ApiError> {
        let mut text = String::new();
        self.stream(body, |event| {
            if let StreamEvent::Text(delta) = event {
                text.push_str(&delta);
            }
        })
        .await?;
        Ok(text)
    }

    /// Posts a Responses request and feeds its events to `on_event` until a
    /// terminal one. A try that fails before any output is repeated as the
    /// retry policy allows, announced with `StreamEvent::Retrying`; once
    /// output has reached `on_event`, a failure ends the request, so nothing
    /// is sent twice. Dropping the future stops the waits too.
    async fn stream(
        &self,
        body: &Value,
        mut on_event: impl FnMut(StreamEvent),
    ) -> Result<(), ApiError> {
        let mut attempts = Attempts::new(self.retry);
        loop {
            let failure = match self.stream_once(body, &mut on_event).await {
                Ok(()) => return Ok(()),
                Err(failure) => failure,
            };
            let next = attempts.next(failure)?;
            on_event(StreamEvent::Retrying {
                attempt: next.attempt,
                of: next.of,
                reason: next.reason,
            });
            tokio::time::sleep(next.delay).await;
        }
    }

    /// One try at a streamed reply. Its failure may be retried only while
    /// no output has reached `on_event`.
    async fn stream_once(
        &self,
        body: &Value,
        on_event: &mut impl FnMut(StreamEvent),
    ) -> Result<(), Failure> {
        let url = format!("{}/responses", self.base_url);
        let resp = self
            .send(|creds| {
                self.authorize(self.http.post(&url), creds)
                    .header("accept", "text/event-stream")
                    .json(body)
            })
            .await?;
        let mut delivered = false;
        let result = read_events(resp, &mut |event| {
            delivered |= event.is_output();
            on_event(event);
        })
        .await;
        result.map_err(|failure| {
            if delivered {
                Failure::fatal(failure.error)
            } else {
                failure
            }
        })
    }

    /// `chat` requests ask for reasoning summaries and the encrypted reasoning
    /// that tool rounds replay; side requests like titles skip both.
    fn request_body(
        &self,
        developer_prompt: &str,
        model: &str,
        effort: Option<&str>,
        conversation: Vec<Value>,
        tools: &[Value],
        chat: bool,
    ) -> Value {
        let mut input = vec![message_item("developer", developer_prompt)];
        input.extend(conversation);

        let mut body = json!({
            "model": model,
            "stream": true,
            "input": input,
            "tool_choice": "auto",
            "parallel_tool_calls": false,
            "store": false,
            "tools": tools,
            "include": [],
            "prompt_cache_key": self.session_id,
        });
        if let Some(effort) = effort {
            if chat {
                body["reasoning"] = json!({ "effort": effort, "summary": "auto" });
                body["include"] = json!(["reasoning.encrypted_content"]);
            } else {
                body["reasoning"] = json!({ "effort": effort });
            }
        }
        body
    }

    fn authorize(&self, rb: RequestBuilder, creds: &Credentials) -> RequestBuilder {
        rb.bearer_auth(&creds.access_token)
            .header("chatgpt-account-id", &creds.account_id)
            .header("originator", ORIGINATOR)
            .header("session_id", &self.session_id)
    }

    /// Sends a request once, refreshing the session and sending it again on
    /// 401. The failure says whether another try may help.
    async fn send(
        &self,
        build: impl Fn(&Credentials) -> RequestBuilder,
    ) -> Result<Response, Failure> {
        let mut creds = self.auth.credentials(false).await?;
        let mut refreshed = false;
        loop {
            let resp = build(&creds).send().await.map_err(|e| Failure {
                retry: retry::retry_send_error(&e),
                error: ApiError::Message(format!("Could not reach ChatGPT: {e}")),
            })?;
            if let Some(observer) = &self.on_limits
                && let Some(limits) = RateLimits::from_headers(resp.headers(), limits::now())
            {
                observer(limits);
            }
            let status = resp.status();
            if status.is_success() {
                return Ok(resp);
            }
            if status == StatusCode::UNAUTHORIZED {
                if !refreshed {
                    refreshed = true;
                    creds = self.auth.credentials(true).await?;
                    continue;
                }
                return Err(Failure::fatal(ApiError::SignedOut(
                    "ChatGPT rejected the session. Sign in again.".into(),
                )));
            }
            let headers = resp.headers().clone();
            let body = resp.text().await.unwrap_or_default();
            return Err(Failure {
                retry: retry::retry_for_status(status, &headers, &body, limits::now()),
                error: ApiError::Message(describe_http_error(status, &body)),
            });
        }
    }
}

/// Feeds a response's events to `on_event` until a terminal one. A dropped
/// connection may be retried; an error the server reports in the stream
/// may not.
async fn read_events(
    resp: Response,
    on_event: &mut impl FnMut(StreamEvent),
) -> Result<(), Failure> {
    let mut decoder = SseDecoder::default();
    let mut handle = |payload: String| -> Result<bool, Failure> {
        let mut done = false;
        let events = sse::parse_payload(&payload)
            .map_err(|error| Failure::fatal(ApiError::Message(error)))?;
        for event in events {
            done |= event.is_terminal();
            on_event(event);
        }
        Ok(done)
    };

    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk
            .map_err(|e| Failure::transient(ApiError::Message(format!("Connection lost: {e}"))))?;
        for payload in decoder.push(&chunk) {
            if handle(payload)? {
                return Ok(());
            }
        }
    }
    if let Some(payload) = decoder.finish()
        && handle(payload)?
    {
        return Ok(());
    }
    Err(Failure::transient(ApiError::Message(
        "The connection closed before the reply finished.".into(),
    )))
}

/// Random id grouping this app run's requests, so the backend can reuse its prompt cache.
fn new_session_id() -> String {
    random_hex(16)
}

fn describe_http_error(status: StatusCode, body: &str) -> String {
    if let Some(message) = limits::describe_usage_error(body, limits::now()) {
        return format!("{message} (HTTP {})", status.as_u16());
    }
    let detail = serde_json::from_str::<Value>(body).ok().and_then(|v| {
        sse::message(&v["error"])
            .or_else(|| v["error"].as_str().map(str::to_owned))
            .or_else(|| v["detail"].as_str().map(str::to_owned))
            .or_else(|| sse::message(&v["detail"]))
    });
    let detail = detail.unwrap_or_else(|| {
        let text = body.trim();
        if text.is_empty() {
            status
                .canonical_reason()
                .unwrap_or("Request failed")
                .to_owned()
        } else {
            text.chars().take(300).collect()
        }
    });
    format!("{detail} (HTTP {})", status.as_u16())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::auth::tokens_for_tests;

    /// Reads one raw request, up to the end of its body (per Content-Length).
    async fn read_request(sock: &mut tokio::net::TcpStream) -> String {
        let mut buf = vec![0u8; 65536];
        let mut request = Vec::new();
        loop {
            let n = sock.read(&mut buf).await.unwrap();
            request.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&request).to_string();
            if let Some(split) = text.find("\r\n\r\n") {
                let len = text
                    .lines()
                    .find_map(|l| {
                        l.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(|v| v.trim().parse::<usize>().unwrap())
                    })
                    .unwrap_or(0);
                if request.len() >= split + 4 + len {
                    return text;
                }
            }
            if n == 0 {
                return text;
            }
        }
    }

    /// Serves one canned response and hands back the raw request it received.
    async fn serve_once(
        status: &'static str,
        content_type: &'static str,
        pieces: Vec<&'static str>,
    ) -> (String, tokio::sync::oneshot::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let _ = tx.send(read_request(&mut sock).await);
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nConnection: close\r\n\r\n"
            );
            sock.write_all(head.as_bytes()).await.unwrap();
            for p in pieces {
                sock.write_all(p.as_bytes()).await.unwrap();
                sock.flush().await.unwrap();
            }
        });
        (format!("http://{addr}"), rx)
    }

    /// Serves `replies` (whole raw HTTP responses) one per connection, in
    /// order; the counter says how many requests arrived.
    async fn serve_each(replies: Vec<String>) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let count = Arc::new(AtomicUsize::new(0));
        let seen = count.clone();
        tokio::spawn(async move {
            for reply in replies {
                let (mut sock, _) = listener.accept().await.unwrap();
                read_request(&mut sock).await;
                seen.fetch_add(1, Ordering::SeqCst);
                sock.write_all(reply.as_bytes()).await.unwrap();
                sock.flush().await.unwrap();
            }
        });
        (format!("http://{addr}"), count)
    }

    /// A raw HTTP response that closes the connection after `body`.
    fn reply(status: &str, headers: &str, body: &str) -> String {
        format!("HTTP/1.1 {status}\r\n{headers}Connection: close\r\n\r\n{body}")
    }

    fn sse_reply(body: &str) -> String {
        reply("200 OK", "Content-Type: text/event-stream\r\n", body)
    }

    const HELLO: &str = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Hello\"}\n\n\
data: {\"type\":\"response.completed\",\"response\":{}}\n\n";

    fn chat() -> ChatRequest {
        ChatRequest {
            model: "m".into(),
            effort: None,
            input: vec![],
            tools: vec![],
            parallel_tool_calls: false,
            environment: String::new(),
        }
    }

    /// Retries wait a millisecond or so, to keep the tests quick.
    fn fast_retries() -> RetryPolicy {
        RetryPolicy {
            base_delay: Duration::from_millis(1),
            ..RetryPolicy::default()
        }
    }

    fn client(base: &str) -> CodexClient {
        let http = reqwest::Client::new();
        let auth = AuthStore::in_memory(http.clone(), tokens_for_tests("acct_42"));
        CodexClient::with_base_url(http, auth, base).with_retry_policy(fast_retries())
    }

    #[tokio::test]
    async fn streams_reply_with_codex_headers_and_body() {
        let (base, request) = serve_once(
            "200 OK",
            "text/event-stream",
            vec![
                "event: response.created\ndata: {\"type\":\"response.created\"}\n\n",
                "data: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"Thinking\"}\n\n",
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Hel\"}\n\ndata: {\"type\":\"response.output_",
                "text.delta\",\"delta\":\"lo\"}\n\n",
                "data: {\"type\":\"response.completed\",\"response\":{}}\n\n",
            ],
        )
        .await;
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        client(&base)
            .stream_chat(
                ChatRequest {
                    model: "gpt-test".into(),
                    effort: Some("low".into()),
                    input: vec![message_item("user", "hi")],
                    tools: crate::tools::specs(true, false),
                    parallel_tool_calls: true,
                    environment: "Environment: test".into(),
                },
                move |e| sink.lock().unwrap().push(e),
            )
            .await
            .unwrap();

        assert_eq!(
            *events.lock().unwrap(),
            vec![
                StreamEvent::Reasoning("Thinking".into()),
                StreamEvent::Text("Hel".into()),
                StreamEvent::Text("lo".into()),
                StreamEvent::Completed,
            ]
        );

        let raw = request.await.unwrap();
        let lower = raw.to_ascii_lowercase();
        assert!(raw.starts_with("POST /responses "), "{raw}");
        assert!(lower.contains("chatgpt-account-id: acct_42"));
        assert!(lower.contains("originator: codex_cli_rs"));
        assert!(lower.contains("authorization: bearer "));
        let body: Value = serde_json::from_str(&raw[raw.find("\r\n\r\n").unwrap() + 4..]).unwrap();
        assert_eq!(body["model"], "gpt-test");
        assert_eq!(body["store"], false);
        assert_eq!(body["reasoning"]["effort"], "low");
        assert_eq!(body["input"][0]["role"], "developer");
        assert_eq!(body["input"][1]["content"][0]["text"], "hi");
        assert!(
            body["input"][0]["content"][0]["text"]
                .as_str()
                .unwrap()
                .ends_with("Environment: test")
        );
        assert_eq!(body["tools"][0]["name"], "exec_command");
        assert_eq!(body["tools"][1]["type"], "custom");
        assert_eq!(body["tools"][2]["name"], "read_files");
        assert_eq!(body["tools"][6]["type"], "web_search");
        assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
        assert_eq!(body["parallel_tool_calls"], true);
    }

    #[tokio::test]
    async fn reports_http_errors() {
        let (base, _) = serve_once(
            "429 Too Many Requests",
            "application/json",
            vec!["{\"error\":{\"type\":\"usage_limit_reached\",\"message\":\"You've hit your usage limit.\"}}"],
        )
        .await;
        let err = client(&base)
            .stream_chat(
                ChatRequest {
                    model: "m".into(),
                    effort: None,
                    input: vec![],
                    tools: vec![],
                    parallel_tool_calls: false,
                    environment: String::new(),
                },
                |_| {},
            )
            .await
            .unwrap_err();
        match err {
            ApiError::Message(msg) => assert_eq!(
                msg,
                "You've hit your ChatGPT usage limit. Try again later. (HTTP 429)"
            ),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[tokio::test]
    async fn reports_usage_limits_from_headers() {
        let (base, _) = serve_once(
            "200 OK",
            "text/event-stream\r\nx-codex-primary-used-percent: 42\r\nx-codex-primary-window-minutes: 300\r\nx-codex-secondary-used-percent: 7.5",
            vec!["data: {\"type\":\"response.completed\",\"response\":{}}\n\n"],
        )
        .await;
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        let client = client(&base).on_limits(Arc::new(move |l| sink.lock().unwrap().push(l)));
        client
            .complete(SideRequest {
                model: "m".into(),
                effort: None,
                instructions: String::new(),
                input: "hi".into(),
                format: None,
            })
            .await
            .unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        let primary = seen[0].primary.as_ref().unwrap();
        assert_eq!(primary.used_percent, 42.0);
        assert_eq!(primary.window_minutes, Some(300));
        assert_eq!(seen[0].secondary.as_ref().unwrap().used_percent, 7.5);
    }

    #[tokio::test]
    async fn lists_models() {
        let (base, request) = serve_once(
            "200 OK",
            "application/json",
            vec!["{\"models\":[{\"slug\":\"gpt-x\",\"display_name\":\"GPT X\"}]}"],
        )
        .await;
        let models = client(&base).list_models().await.unwrap();
        assert_eq!(models[0].display_name, "GPT X");
        assert!(
            request
                .await
                .unwrap()
                .starts_with("GET /models?client_version=")
        );
    }

    #[tokio::test]
    async fn reports_usage_then_completion() {
        let (base, _) = serve_once(
            "200 OK",
            "text/event-stream",
            vec![
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Hi\"}\n\n",
                "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":40,\"output_tokens\":2,\"total_tokens\":42}}}\n\n",
            ],
        )
        .await;
        let mut events = Vec::new();
        client(&base)
            .stream_chat(
                ChatRequest {
                    model: "m".into(),
                    effort: None,
                    input: vec![],
                    tools: vec![],
                    parallel_tool_calls: false,
                    environment: String::new(),
                },
                |e| events.push(e),
            )
            .await
            .unwrap();
        assert_eq!(events.len(), 3);
        assert!(matches!(&events[1], StreamEvent::Usage(u) if u.context_tokens == 42));
        assert_eq!(events[2], StreamEvent::Completed);
    }

    #[tokio::test]
    async fn summarizes_with_compact_prompt_and_no_tools() {
        let (base, request) = serve_once(
            "200 OK",
            "text/event-stream",
            vec![
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"## Goals\\n- ship \"}\n\n",
                "data: {\"type\":\"response.completed\",\"response\":{}}\n\n",
            ],
        )
        .await;
        let summary = client(&base)
            .summarize_conversation(CompactRequest {
                model: "gpt-test".into(),
                effort: Some("low".into()),
                transcript: "[User]\nship it".into(),
            })
            .await
            .unwrap();
        assert_eq!(summary, "## Goals\n- ship");

        let raw = request.await.unwrap();
        let body: Value = serde_json::from_str(&raw[raw.find("\r\n\r\n").unwrap() + 4..]).unwrap();
        assert_eq!(body["input"][0]["content"][0]["text"], COMPACT_PROMPT);
        assert!(
            body["input"][1]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("[User]\nship it")
        );
        assert_eq!(body["tools"], json!([]));
        assert_eq!(body["reasoning"], json!({ "effort": "low" }));
    }

    #[tokio::test]
    async fn completes_side_requests_with_a_format() {
        let (base, request) = serve_once(
            "200 OK",
            "text/event-stream",
            vec![
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"{\\\"decision\\\":\"}\n\n",
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"\\\"ask\\\"}\"}\n\n",
                "data: {\"type\":\"response.completed\",\"response\":{}}\n\n",
            ],
        )
        .await;
        let text = client(&base)
            .complete(SideRequest {
                model: "gpt-mini".into(),
                effort: Some("minimal".into()),
                instructions: "Judge it.".into(),
                input: "ls".into(),
                format: Some(json!({"type": "json_schema", "name": "x", "schema": {}})),
            })
            .await
            .unwrap();
        assert_eq!(text, "{\"decision\":\"ask\"}");

        let raw = request.await.unwrap();
        let body: Value = serde_json::from_str(&raw[raw.find("\r\n\r\n").unwrap() + 4..]).unwrap();
        assert_eq!(body["input"][0]["content"][0]["text"], "Judge it.");
        assert_eq!(body["input"][1]["content"][0]["text"], "ls");
        assert_eq!(body["tools"], json!([]));
        assert_eq!(body["reasoning"], json!({ "effort": "minimal" }));
        assert_eq!(body["text"]["format"]["type"], "json_schema");
    }

    #[tokio::test]
    async fn generates_clean_title_with_title_prompt() {
        let (base, request) = serve_once(
            "200 OK",
            "text/event-stream",
            vec![
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"\\\"Rust async\"}\n\n",
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\" basics.\\\"\"}\n\n",
                "data: {\"type\":\"response.completed\",\"response\":{}}\n\n",
            ],
        )
        .await;
        let title = client(&base)
            .generate_title(TitleRequest {
                model: "gpt-test".into(),
                effort: Some("low".into()),
                user_message: "How does async work in Rust?".into(),
                reply: "It uses futures.".into(),
            })
            .await
            .unwrap();
        assert_eq!(title, "Rust async basics");

        let raw = request.await.unwrap();
        let body: Value = serde_json::from_str(&raw[raw.find("\r\n\r\n").unwrap() + 4..]).unwrap();
        assert_eq!(body["input"][0]["content"][0]["text"], TITLE_PROMPT);
        assert_eq!(body["input"][2]["role"], "assistant");
        assert_eq!(body["reasoning"], json!({ "effort": "low" }));
    }

    #[tokio::test]
    async fn retries_server_errors_and_dropped_streams_before_output() {
        let (base, requests) = serve_each(vec![
            reply("503 Service Unavailable", "Retry-After: 0\r\n", "busy"),
            reply(
                "429 Too Many Requests",
                "",
                r#"{"error":{"type":"rate_limit_exceeded","message":"Slow down"}}"#,
            ),
            // The connection drops before any output.
            sse_reply("data: {\"type\":\"response.created\"}\n\n"),
            sse_reply(HELLO),
        ])
        .await;
        let mut events = Vec::new();
        client(&base)
            .stream_chat(chat(), |e| events.push(e))
            .await
            .unwrap();
        assert_eq!(requests.load(Ordering::SeqCst), 4);
        assert_eq!(
            events,
            vec![
                StreamEvent::Retrying {
                    attempt: 2,
                    of: 5,
                    reason: "busy (HTTP 503)".into(),
                },
                StreamEvent::Retrying {
                    attempt: 3,
                    of: 5,
                    reason: "Slow down (HTTP 429)".into(),
                },
                StreamEvent::Retrying {
                    attempt: 4,
                    of: 5,
                    reason: "The connection closed before the reply finished.".into(),
                },
                StreamEvent::Text("Hello".into()),
                StreamEvent::Completed,
            ]
        );
    }

    #[tokio::test]
    async fn does_not_retry_once_output_arrived() {
        let (base, requests) = serve_each(vec![
            sse_reply("data: {\"type\":\"response.output_text.delta\",\"delta\":\"Hel\"}\n\n"),
            sse_reply(HELLO),
        ])
        .await;
        let mut events = Vec::new();
        let err = client(&base)
            .stream_chat(chat(), |e| events.push(e))
            .await
            .unwrap_err();
        assert!(
            matches!(&err, ApiError::Message(m) if m.contains("closed before the reply finished")),
            "{err:?}"
        );
        assert_eq!(events, vec![StreamEvent::Text("Hel".into())]);
        assert_eq!(requests.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn gives_up_after_the_last_attempt() {
        let failure = || reply("500 Internal Server Error", "", "oops");
        let (base, requests) = serve_each(vec![failure(), failure(), failure()]).await;
        let policy = RetryPolicy {
            max_attempts: 3,
            ..fast_retries()
        };
        let mut retries = 0;
        let err = client(&base)
            .with_retry_policy(policy)
            .stream_chat(chat(), |e| {
                retries += usize::from(matches!(e, StreamEvent::Retrying { .. }))
            })
            .await
            .unwrap_err();
        assert!(
            matches!(&err, ApiError::Message(m) if m == "oops (HTTP 500)"),
            "{err:?}"
        );
        assert_eq!((retries, requests.load(Ordering::SeqCst)), (2, 3));
    }

    #[tokio::test]
    async fn does_not_retry_bad_requests() {
        let (base, requests) =
            serve_each(vec![reply("400 Bad Request", "", "nope"), sse_reply(HELLO)]).await;
        let err = client(&base).stream_chat(chat(), |_| {}).await.unwrap_err();
        assert!(
            matches!(&err, ApiError::Message(m) if m == "nope (HTTP 400)"),
            "{err:?}"
        );
        assert_eq!(requests.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn retries_unreachable_servers() {
        // Nothing listens on the port the first time.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        let policy = RetryPolicy {
            max_attempts: 2,
            ..fast_retries()
        };
        let mut events = Vec::new();
        let err = client(&base)
            .with_retry_policy(policy)
            .stream_chat(chat(), |e| events.push(e))
            .await
            .unwrap_err();
        assert!(
            matches!(&err, ApiError::Message(m) if m.starts_with("Could not reach ChatGPT")),
            "{err:?}"
        );
        assert!(
            matches!(
                &events[..],
                [StreamEvent::Retrying {
                    attempt: 2,
                    of: 2,
                    ..
                }]
            ),
            "{events:?}"
        );
    }

    #[tokio::test]
    async fn stops_waiting_when_dropped() {
        let (base, requests) = serve_each(vec![
            reply("503 Service Unavailable", "Retry-After: 30\r\n", ""),
            sse_reply(HELLO),
        ])
        .await;
        let client = client(&base);
        let started = std::time::Instant::now();
        let mut retrying = false;
        let outcome = tokio::time::timeout(
            Duration::from_millis(300),
            client.stream_chat(chat(), |e| {
                retrying |= matches!(e, StreamEvent::Retrying { .. })
            }),
        )
        .await;
        // The future was dropped mid-wait, long before the server's 30 seconds.
        assert!(outcome.is_err());
        assert!(retrying);
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(requests.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn retries_listing_models() {
        let (base, requests) = serve_each(vec![
            reply("502 Bad Gateway", "", ""),
            reply(
                "200 OK",
                "Content-Type: application/json\r\n",
                "{\"models\":[{\"slug\":\"gpt-x\",\"display_name\":\"GPT X\"}]}",
            ),
        ])
        .await;
        let models = client(&base).list_models().await.unwrap();
        assert_eq!(models[0].display_name, "GPT X");
        assert_eq!(requests.load(Ordering::SeqCst), 2);
    }
}
