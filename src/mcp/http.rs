//! MCP over HTTP. The Streamable HTTP transport (2025-06-18): every message
//! is a POST to the server's URL, and a request's answer comes back as JSON
//! or as a server-sent event stream (which may carry the server's own
//! notifications and requests first). The server may give a session id at
//! `initialize`, sent back on every request; when it ends the session (404)
//! the transport starts a new one and sends again. A GET stream, when the
//! server offers one, brings notifications like `tools/list_changed`.
//!
//! The older HTTP+SSE transport (2024-11-05) is spoken with `"type": "sse"`,
//! or when a server turns down the first POST: a GET opens an event stream
//! whose first `endpoint` event says where to POST, and answers come back on
//! the stream.
//!
//! Requests carry the config's headers and, once the user signed in, a bearer
//! token, refreshed when it's about to expire or when the server turns it
//! down. A 401 that a refresh can't fix closes the connection as needing
//! sign-in.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use futures_util::stream::BoxStream;
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use reqwest::{StatusCode, Url};
use serde_json::{Value, json};
use tokio::runtime::Handle;
use tokio::sync::mpsc;
use tokio::task::{JoinHandle, JoinSet};

use super::auth::{RemoteAuth, TokenUnavailable};
use super::client::{Outgoing, Shared};
use super::config::{HttpConfig, HttpKind, check_url};
use super::oauth::Challenge;
use crate::codex::{SseDecoder, SseEvent};

const SESSION_HEADER: &str = "mcp-session-id";
const VERSION_HEADER: &str = "mcp-protocol-version";
/// How long the old transport has to name its message endpoint.
const ENDPOINT_TIMEOUT: Duration = Duration::from_secs(30);
/// How long ending a session may take.
const DELETE_TIMEOUT: Duration = Duration::from_secs(3);

/// Why a message couldn't be delivered.
enum SendError {
    /// The server wants the user to sign in.
    SignIn(Challenge),
    Failed(String),
}

#[derive(Default)]
struct State {
    /// `Mcp-Session-Id` from the `initialize` answer.
    session: Option<String>,
    /// The protocol version `initialize` settled on, sent on later requests.
    protocol: Option<String>,
    /// The `initialize` request, sent again when the server ends the session.
    init: Option<Value>,
    /// Where to POST on the old HTTP+SSE transport, once it's in use.
    legacy: Option<Url>,
    /// The GET stream was started.
    listening: bool,
}

pub(super) struct HttpTransport {
    http: reqwest::Client,
    url: Url,
    headers: HeaderMap,
    /// The config sets `Authorization` itself; OAuth stays out of the way.
    static_auth: bool,
    auth: Option<RemoteAuth>,
    kind: HttpKind,
    state: Mutex<State>,
    /// Held while starting a new session, so concurrent 404s start only one.
    restarting: tokio::sync::Mutex<()>,
    rt: Handle,
    /// The GET stream or the old transport's event stream.
    background: Mutex<Vec<JoinHandle<()>>>,
}

impl HttpTransport {
    /// Must be called on a tokio runtime.
    pub(super) fn new(
        config: &HttpConfig,
        http: reqwest::Client,
        auth: Option<RemoteAuth>,
    ) -> Result<Self, String> {
        let url = check_url(&config.url)?;
        let mut headers = HeaderMap::new();
        for (name, value) in &config.headers {
            let name = HeaderName::from_bytes(name.trim().as_bytes())
                .map_err(|_| format!("`{name}` isn't a valid header name."))?;
            let mut value = HeaderValue::from_str(value.trim())
                .map_err(|_| format!("The value of the header `{name}` isn't valid."))?;
            value.set_sensitive(true);
            headers.insert(name, value);
        }
        let static_auth = config.has_static_auth();
        Ok(Self {
            http,
            url,
            headers,
            static_auth,
            auth: auth.filter(|_| !static_auth),
            kind: config.kind,
            state: Mutex::new(State::default()),
            restarting: tokio::sync::Mutex::new(()),
            rt: Handle::try_current().map_err(|e| e.to_string())?,
            background: Mutex::new(Vec::new()),
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn host(&self) -> &str {
        self.url.host_str().unwrap_or("the server")
    }

    /// Delivers one message, failing the request or the connection if it can't.
    async fn deliver(
        self: &Arc<Self>,
        message: Outgoing,
        shared: &Arc<Shared>,
        out: &mpsc::UnboundedSender<Outgoing>,
    ) {
        match self.send(&message, shared, out).await {
            Ok(()) => {
                if message.body["method"] == "notifications/initialized" {
                    self.start_listening(shared, out);
                }
            }
            Err(SendError::SignIn(challenge)) => shared.needs_sign_in(challenge),
            Err(SendError::Failed(error)) => match message.id {
                Some(id) => shared.resolve(id, Err(error)),
                None => eprintln!("MCP server at {}: {error}", self.host()),
            },
        }
    }

    async fn send(
        self: &Arc<Self>,
        message: &Outgoing,
        shared: &Arc<Shared>,
        out: &mpsc::UnboundedSender<Outgoing>,
    ) -> Result<(), SendError> {
        let body = &message.body;
        let initialize = body["method"] == "initialize";
        if initialize {
            self.lock().init = Some(body.clone());
        }
        if self.kind == HttpKind::Sse && self.lock().legacy.is_none() {
            self.open_legacy(shared, out).await?;
        }
        let legacy = self.lock().legacy.clone();
        if let Some(endpoint) = legacy {
            return self.post_legacy(&endpoint, body).await;
        }

        let mut restarted = false;
        loop {
            let session = self.lock().session.clone();
            let response = self.execute(|| self.post(body, initialize)).await?;
            let status = response.status();
            if status == StatusCode::NOT_FOUND && session.is_some() && !initialize && !restarted {
                // The server ended the session: start a new one and send again.
                restarted = true;
                self.restart_session(session).await?;
                continue;
            }
            if initialize
                && self.kind == HttpKind::Auto
                && matches!(
                    status,
                    StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
                )
            {
                // Perhaps a server on the old HTTP+SSE transport.
                let error = error_text(response).await;
                return match self.open_legacy(shared, out).await {
                    Ok(()) => {
                        let endpoint = self.lock().legacy.clone();
                        match endpoint {
                            Some(endpoint) => self.post_legacy(&endpoint, body).await,
                            None => Err(SendError::Failed(error)),
                        }
                    }
                    Err(SendError::Failed(_)) => Err(SendError::Failed(error)),
                    Err(sign_in) => Err(sign_in),
                };
            }
            if !status.is_success() {
                return Err(SendError::Failed(error_text(response).await));
            }
            if initialize {
                self.keep_session(&response);
            }
            let awaited = message.id.map(|id| json!(id));
            return read_messages(response, awaited.as_ref(), &mut |reply| {
                if initialize {
                    self.keep_protocol(&reply);
                }
                shared.dispatch(reply, out);
            })
            .await;
        }
    }

    /// A POST of `body`, with the session and protocol headers after `initialize`.
    fn post(&self, body: &Value, initialize: bool) -> reqwest::RequestBuilder {
        let request = self
            .http
            .post(self.url.clone())
            .header(ACCEPT, "application/json, text/event-stream")
            .json(body);
        if initialize {
            request
        } else {
            self.session_headers(request)
        }
    }

    fn session_headers(&self, mut request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let state = self.lock();
        if let Some(session) = &state.session {
            request = request.header(SESSION_HEADER, session);
        }
        if let Some(protocol) = &state.protocol {
            request = request.header(VERSION_HEADER, protocol);
        }
        request
    }

    fn keep_session(&self, response: &reqwest::Response) {
        let session = response
            .headers()
            .get(SESSION_HEADER)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        self.lock().session = session;
    }

    fn keep_protocol(&self, reply: &Value) {
        if let Some(version) = reply["result"]["protocolVersion"].as_str() {
            self.lock().protocol = Some(version.to_owned());
        }
    }

    /// Sends a request built by `build` with the config's headers and the
    /// access token. When the server turns the token down, refreshes it and
    /// tries once more; when that can't help, asks for sign-in.
    async fn execute(
        &self,
        build: impl Fn() -> reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, SendError> {
        let mut force_refresh = false;
        let mut challenge = Challenge::default();
        loop {
            let token = match &self.auth {
                None => None,
                Some(auth) => match auth.token(force_refresh).await {
                    Ok(token) => token,
                    Err(TokenUnavailable::SignInNeeded) => None,
                    Err(TokenUnavailable::Failed(error)) => return Err(SendError::Failed(error)),
                },
            };
            if force_refresh && token.is_none() {
                return Err(SendError::SignIn(challenge));
            }
            let mut request = build().headers(self.headers.clone());
            if let Some(token) = &token {
                request = request.bearer_auth(token);
            }
            let response = request.send().await.map_err(|e| {
                SendError::Failed(format!("Could not reach {}: {}", self.host(), describe(&e)))
            })?;
            let status = response.status();
            let found = Challenge::from_headers(response.headers());
            let wants_auth = status == StatusCode::UNAUTHORIZED
                || (status == StatusCode::FORBIDDEN
                    && found.error.as_deref() == Some("insufficient_scope"));
            if !wants_auth {
                return Ok(response);
            }
            challenge = found;
            if self.static_auth {
                return Err(SendError::Failed(format!(
                    "The server turned down the credentials in this server's headers \
                     (HTTP {}). Check the API key in mcp.json.",
                    status.as_u16()
                )));
            }
            if token.is_some() && status == StatusCode::UNAUTHORIZED && !force_refresh {
                force_refresh = true;
                continue;
            }
            return Err(SendError::SignIn(challenge));
        }
    }

    /// Starts a new session after the server ended `ended`: `initialize`
    /// again, then `notifications/initialized`.
    async fn restart_session(&self, ended: Option<String>) -> Result<(), SendError> {
        let _restarting = self.restarting.lock().await;
        if self.lock().session != ended {
            return Ok(()); // Another request already started a new one.
        }
        self.lock().session = None;
        let Some(mut init) = self.lock().init.clone() else {
            return Err(SendError::Failed("The server ended the session.".into()));
        };
        let id = json!("agent-rs-restart");
        init["id"] = id.clone();
        let response = self.execute(|| self.post(&init, true)).await?;
        if !response.status().is_success() {
            return Err(SendError::Failed(error_text(response).await));
        }
        self.keep_session(&response);
        let mut answered = false;
        read_messages(response, Some(&id), &mut |reply| {
            if reply["id"] == id && reply.get("result").is_some() {
                answered = true;
                self.keep_protocol(&reply);
            }
        })
        .await?;
        if !answered {
            return Err(SendError::Failed(
                "The server didn't accept a new session.".into(),
            ));
        }
        let initialized = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        let response = self.execute(|| self.post(&initialized, false)).await?;
        if !response.status().is_success() {
            return Err(SendError::Failed(error_text(response).await));
        }
        Ok(())
    }

    /// Opens the GET stream for the server's notifications, once.
    fn start_listening(
        self: &Arc<Self>,
        shared: &Arc<Shared>,
        out: &mpsc::UnboundedSender<Outgoing>,
    ) {
        {
            let mut state = self.lock();
            if state.listening || state.legacy.is_some() {
                return;
            }
            state.listening = true;
        }
        let task = self
            .rt
            .spawn(listen(self.clone(), shared.clone(), out.clone()));
        self.keep_task(task);
    }

    fn keep_task(&self, task: JoinHandle<()>) {
        let mut tasks = self
            .background
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        tasks.retain(|task| !task.is_finished());
        tasks.push(task);
    }

    /// Opens the old transport's event stream and waits for its `endpoint` event.
    async fn open_legacy(
        self: &Arc<Self>,
        shared: &Arc<Shared>,
        out: &mpsc::UnboundedSender<Outgoing>,
    ) -> Result<(), SendError> {
        let response = self
            .execute(|| {
                self.http
                    .get(self.url.clone())
                    .header(ACCEPT, "text/event-stream")
            })
            .await?;
        if !response.status().is_success() || !is_event_stream(&response) {
            return Err(SendError::Failed(format!(
                "{} doesn't offer an event stream (HTTP {}).",
                self.host(),
                response.status().as_u16()
            )));
        }
        let mut events = EventStream::new(response);
        let endpoint = tokio::time::timeout(ENDPOINT_TIMEOUT, async {
            while let Some(event) = events.next().await {
                let event = event?;
                if event.event.as_deref() == Some("endpoint") {
                    return Ok(event.data);
                }
            }
            Err("The server closed its event stream.".to_owned())
        })
        .await
        .map_err(|_| "The server didn't say where to send messages.".to_owned())
        .and_then(|found| found)
        .map_err(SendError::Failed)?;
        let endpoint = self
            .url
            .join(endpoint.trim())
            .map_err(|e| SendError::Failed(format!("The server's message URL is invalid: {e}")))?;
        // Tokens and headers only ever go to the configured server.
        if endpoint.origin() != self.url.origin() {
            return Err(SendError::Failed(
                "The server's message URL is on another site.".into(),
            ));
        }
        self.lock().legacy = Some(endpoint);
        let (shared, out) = (shared.clone(), out.clone());
        let task = self.rt.spawn(async move {
            while let Some(Ok(event)) = events.next().await {
                if is_message(&event)
                    && let Ok(message) = serde_json::from_str(&event.data)
                {
                    shared.dispatch(message, &out);
                }
            }
            shared.fail("The server closed its event stream.");
        });
        self.keep_task(task);
        Ok(())
    }

    /// POSTs a message on the old transport; its answer comes on the stream.
    async fn post_legacy(&self, endpoint: &Url, body: &Value) -> Result<(), SendError> {
        let response = self
            .execute(|| self.http.post(endpoint.clone()).json(body))
            .await?;
        if response.status().is_success() {
            Ok(())
        } else {
            Err(SendError::Failed(error_text(response).await))
        }
    }

    /// Tells the server the session is over (HTTP DELETE), if there is one.
    pub(super) async fn end_session(&self) {
        let session = self.lock().session.take();
        let Some(session) = session else {
            return;
        };
        let protocol = self.lock().protocol.clone();
        let mut request = self
            .http
            .delete(self.url.clone())
            .headers(self.headers.clone())
            .header(SESSION_HEADER, session);
        if let Some(protocol) = protocol {
            request = request.header(VERSION_HEADER, protocol);
        }
        if let Some(auth) = &self.auth
            && let Ok(Some(token)) = auth.token(false).await
        {
            request = request.bearer_auth(token);
        }
        let _ = tokio::time::timeout(DELETE_TIMEOUT, request.send()).await;
    }

    pub(super) fn end_session_in_background(self: &Arc<Self>) {
        let transport = self.clone();
        self.rt.spawn(async move { transport.end_session().await });
    }

    /// Stops the streams.
    pub(super) fn stop(&self) {
        let tasks = std::mem::take(
            &mut *self
                .background
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        for task in tasks {
            task.abort();
        }
    }
}

/// Moves messages from the connection to the server. Requests go out side by
/// side; notifications and replies go in order, each accepted before the next.
pub(super) async fn run(
    transport: Arc<HttpTransport>,
    mut rx: mpsc::UnboundedReceiver<Outgoing>,
    shared: Arc<Shared>,
    out: mpsc::UnboundedSender<Outgoing>,
) {
    // Dropped when the connection stops, which aborts requests in flight.
    let mut requests = JoinSet::new();
    while let Some(message) = rx.recv().await {
        while requests.try_join_next().is_some() {}
        if message.id.is_some() {
            let (transport, shared, out) = (transport.clone(), shared.clone(), out.clone());
            requests.spawn(async move { transport.deliver(message, &shared, &out).await });
        } else {
            transport.deliver(message, &shared, &out).await;
        }
    }
}

/// Listens on the GET stream, reconnecting when it ends, until the server
/// says it has none (or turns the request down) or the connection closes.
async fn listen(
    transport: Arc<HttpTransport>,
    shared: Arc<Shared>,
    out: mpsc::UnboundedSender<Outgoing>,
) {
    let mut delay = Duration::from_secs(1);
    while shared.closed().is_none() {
        let response = transport
            .execute(|| {
                transport.session_headers(
                    transport
                        .http
                        .get(transport.url.clone())
                        .header(ACCEPT, "text/event-stream"),
                )
            })
            .await;
        let Ok(response) = response else {
            return;
        };
        if !response.status().is_success() || !is_event_stream(&response) {
            return; // 405: the server has no stream to offer.
        }
        let opened = Instant::now();
        let mut events = EventStream::new(response);
        while let Some(Ok(event)) = events.next().await {
            if is_message(&event)
                && let Ok(message) = serde_json::from_str(&event.data)
            {
                shared.dispatch(message, &out);
            }
        }
        delay = if opened.elapsed() > Duration::from_secs(30) {
            Duration::from_secs(1)
        } else {
            (delay * 2).min(Duration::from_secs(60))
        };
        tokio::time::sleep(delay).await;
    }
}

/// Reads a POST's answer, JSON or an event stream, passing each message to
/// `on_message`. With `awaited`, an event stream is read until the answer
/// with that id arrives, and ending without it is an error.
async fn read_messages(
    response: reqwest::Response,
    awaited: Option<&Value>,
    on_message: &mut (dyn FnMut(Value) + Send),
) -> Result<(), SendError> {
    if response.status() == StatusCode::ACCEPTED {
        return Ok(());
    }
    if is_event_stream(&response) {
        let mut events = EventStream::new(response);
        while let Some(event) = events.next().await {
            let event = event.map_err(SendError::Failed)?;
            if !is_message(&event) {
                continue;
            }
            let Ok(message) = serde_json::from_str::<Value>(&event.data) else {
                continue;
            };
            let answered = awaited.is_some_and(|id| answers(&message, id));
            on_message(message);
            if answered {
                return Ok(());
            }
        }
        return match awaited {
            Some(_) => Err(SendError::Failed(
                "The server ended its event stream without answering.".into(),
            )),
            None => Ok(()),
        };
    }
    let bytes = response.bytes().await.map_err(|e| {
        SendError::Failed(format!(
            "Could not read the server's answer: {}",
            describe(&e)
        ))
    })?;
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(());
    }
    let message: Value = serde_json::from_slice(&bytes)
        .map_err(|_| SendError::Failed("The server's answer isn't JSON.".into()))?;
    on_message(message);
    Ok(())
}

/// `message` (or a batch) holds the response to request `id`.
fn answers(message: &Value, id: &Value) -> bool {
    match message {
        Value::Array(batch) => batch.iter().any(|m| answers(m, id)),
        _ => message.get("method").is_none() && message.get("id") == Some(id),
    }
}

fn is_event_stream(response: &reqwest::Response) -> bool {
    response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.trim_start()
                .to_ascii_lowercase()
                .starts_with("text/event-stream")
        })
}

/// Events named `message` (or not named) carry JSON-RPC messages.
fn is_message(event: &SseEvent) -> bool {
    matches!(event.event.as_deref(), None | Some("message"))
}

/// An error answer as a sentence: the status, with the server's message if it gave one.
async fn error_text(response: reqwest::Response) -> String {
    let status = response.status().as_u16();
    let body = response.text().await.unwrap_or_default();
    let detail = serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|v| {
            v["error"]["message"]
                .as_str()
                .or(v["error_description"].as_str())
                .or(v["error"].as_str())
                .or(v["message"].as_str())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| body.trim().chars().take(200).collect());
    if detail.is_empty() {
        format!("The server answered HTTP {status}.")
    } else {
        format!("The server answered HTTP {status}: {detail}")
    }
}

/// An HTTP client error with its causes, without the URL (which may hold secrets).
fn describe(error: &reqwest::Error) -> String {
    let mut text = if error.is_timeout() {
        "timed out".to_owned()
    } else if error.is_connect() {
        "could not connect".to_owned()
    } else {
        "the request failed".to_owned()
    };
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        let cause_text = cause.to_string();
        if !text.contains(&cause_text) {
            text.push_str(": ");
            text.push_str(&cause_text);
        }
        source = cause.source();
    }
    text
}

/// A response body as server-sent events.
struct EventStream {
    body: BoxStream<'static, Result<Vec<u8>, String>>,
    decoder: SseDecoder,
    ready: VecDeque<SseEvent>,
    done: bool,
}

impl EventStream {
    fn new(response: reqwest::Response) -> Self {
        Self {
            body: response
                .bytes_stream()
                .map(|chunk| chunk.map(|b| b.to_vec()).map_err(|e| describe(&e)))
                .boxed(),
            decoder: SseDecoder::default(),
            ready: VecDeque::new(),
            done: false,
        }
    }

    async fn next(&mut self) -> Option<Result<SseEvent, String>> {
        loop {
            if let Some(event) = self.ready.pop_front() {
                return Some(Ok(event));
            }
            if self.done {
                return None;
            }
            match self.body.next().await {
                Some(Ok(bytes)) => self.ready.extend(self.decoder.push_events(&bytes)),
                Some(Err(error)) => {
                    self.done = true;
                    return Some(Err(format!("The server's event stream broke: {error}")));
                }
                None => {
                    self.done = true;
                    self.ready.extend(self.decoder.finish_event());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::super::auth::{AuthStore, ServerAuth};
    use super::super::client::{Connection, Hooks};
    use super::super::config::{self, Transport};
    use super::super::mock::{MockServer, Request, Response};
    use super::super::oauth::{TokenSet, now};
    use super::*;

    const WAIT: Duration = Duration::from_secs(5);

    fn http_config(entry: Value, env: &dyn Fn(&str) -> Option<String>) -> HttpConfig {
        let text = json!({"mcpServers": {"s": entry}}).to_string();
        match config::parse_with(&text, env).unwrap().remove(0).transport {
            Transport::Http(http) => http,
            other => panic!("{other:?}"),
        }
    }

    fn answer(request: &Request, result: Value) -> Value {
        json!({"jsonrpc": "2.0", "id": request.json()["id"], "result": result})
    }

    fn init_result() -> Value {
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "mock", "version": "1"},
        })
    }

    fn tools_result() -> Value {
        json!({"tools": [{"name": "echo", "inputSchema": {"type": "object"}}]})
    }

    /// Waits for a request matching `found` to reach the mock.
    async fn wait_for(mock: &MockServer, found: impl Fn(&Request) -> bool) -> Request {
        for _ in 0..500 {
            if let Some(request) = mock.requests().into_iter().find(|r| found(r)) {
                return request;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("no such request; got {:#?}", mock.requests());
    }

    fn connect(mock: &MockServer, path: &str, auth: Option<RemoteAuth>) -> Connection {
        let config = http_config(json!({"url": mock.url(path)}), &|_| None);
        Connection::http(&config, reqwest::Client::new(), auth, Hooks::default()).unwrap()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn keeps_the_session_and_ends_it() {
        let mock = MockServer::start(|request| match (request.method.as_str(), request.rpc()) {
            ("POST", Some(method)) if method == "initialize" => {
                Response::json(&answer(request, init_result())).header("Mcp-Session-Id", "s-1")
            }
            ("POST", Some(method)) if method == "tools/list" => {
                Response::json(&answer(request, tools_result()))
            }
            ("POST", _) => Response::status(202),
            ("GET", _) => Response::status(405),
            _ => Response::status(200),
        })
        .await;
        let connection = connect(&mock, "/mcp", None);
        connection.initialize(WAIT).await.unwrap();
        let tools = connection.list_tools(WAIT).await.unwrap();
        assert_eq!(tools[0].name, "echo");

        let requests = mock.requests();
        let init = requests
            .iter()
            .find(|r| r.rpc().as_deref() == Some("initialize"))
            .unwrap();
        assert_eq!(
            init.header("accept"),
            Some("application/json, text/event-stream")
        );
        assert_eq!(init.header("mcp-session-id"), None);
        let list = requests
            .iter()
            .find(|r| r.rpc().as_deref() == Some("tools/list"))
            .unwrap();
        assert_eq!(list.header("mcp-session-id"), Some("s-1"));
        assert_eq!(list.header("mcp-protocol-version"), Some("2025-06-18"));
        // The GET stream was tried once and turned down.
        wait_for(&mock, |r| r.method == "GET").await;

        connection.shutdown().unwrap().await;
        let delete = wait_for(&mock, |r| r.method == "DELETE").await;
        assert_eq!(delete.header("mcp-session-id"), Some("s-1"));
        assert_eq!(
            mock.requests().iter().filter(|r| r.method == "GET").count(),
            1
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn reads_answers_from_event_streams() {
        let mock = MockServer::start(|request| match request.rpc().as_deref() {
            Some("initialize") => Response::sse(&[answer(request, init_result())]),
            Some("tools/call") => Response::sse(&[
                json!({"jsonrpc": "2.0", "method": "notifications/progress", "params": {}}),
                json!({"jsonrpc": "2.0", "id": 99, "method": "ping"}),
                answer(
                    request,
                    json!({"content": [{"type": "text", "text": "hi"}]}),
                ),
                json!({"jsonrpc": "2.0", "method": "notifications/ignored-after"}),
            ]),
            _ => Response::status(202),
        })
        .await;
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let log = seen.clone();
        let hooks = Hooks {
            on_notification: Box::new(move |method, _| {
                log.lock().unwrap().push(method.to_owned());
            }),
            ..Hooks::default()
        };
        let config = http_config(json!({"url": mock.url("/mcp"), "type": "http"}), &|_| None);
        let connection = Connection::http(&config, reqwest::Client::new(), None, hooks).unwrap();
        connection.initialize(WAIT).await.unwrap();
        let result = connection.call_tool("echo", json!({}), WAIT).await.unwrap();
        assert_eq!(result["content"][0]["text"], "hi");
        assert_eq!(*seen.lock().unwrap(), ["notifications/progress"]);
        // The server's ping got an answer.
        let pong = wait_for(&mock, |r| r.json()["id"] == 99).await;
        assert_eq!(pong.json()["result"], json!({}));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn starts_a_new_session_when_the_server_ends_one() {
        let sessions = Arc::new(Mutex::new(0));
        let ended = Arc::new(AtomicBool::new(false));
        let (count, gone) = (sessions.clone(), ended.clone());
        let mock = MockServer::start(move |request| match request.rpc().as_deref() {
            Some("initialize") => {
                let mut count = count.lock().unwrap();
                *count += 1;
                Response::json(&answer(request, init_result()))
                    .header("Mcp-Session-Id", &format!("s-{count}"))
            }
            _ if gone.load(Ordering::SeqCst) && request.header("mcp-session-id") == Some("s-1") => {
                Response::status(404)
            }
            Some("tools/list") => Response::json(&answer(request, tools_result())),
            _ => Response::status(202),
        })
        .await;
        let connection = connect(&mock, "/mcp", None);
        connection.initialize(WAIT).await.unwrap();
        ended.store(true, Ordering::SeqCst);
        connection.list_tools(WAIT).await.unwrap();
        assert_eq!(*sessions.lock().unwrap(), 2);
        let retried = mock
            .requests()
            .into_iter()
            .rfind(|r| r.rpc().as_deref() == Some("tools/list"))
            .unwrap();
        assert_eq!(retried.header("mcp-session-id"), Some("s-2"));
        assert!(mock.requests().iter().any(|r| {
            r.rpc().as_deref() == Some("notifications/initialized")
                && r.header("mcp-session-id") == Some("s-2")
        }));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn asks_for_sign_in_when_turned_away() {
        let mock = MockServer::start(|request| {
            let base = &request.base;
            Response::status(401).header(
                "WWW-Authenticate",
                &format!("Bearer resource_metadata=\"{base}/prm\", scope=\"files:read\""),
            )
        })
        .await;
        let auth = RemoteAuth {
            store: Arc::new(AuthStore::in_memory()),
            server: "s".into(),
            url: mock.url("/mcp"),
            http: reqwest::Client::new(),
        };
        let connection = connect(&mock, "/mcp", Some(auth));
        assert!(connection.initialize(WAIT).await.is_err());
        let challenge = connection.sign_in_challenge().unwrap();
        assert_eq!(challenge.resource_metadata, Some(mock.url("/prm")));
        assert_eq!(challenge.scope.as_deref(), Some("files:read"));
        assert!(connection.closed().is_some());
        // Not signed in: no token went out.
        assert!(
            mock.requests()
                .iter()
                .all(|r| r.header("authorization").is_none())
        );
    }

    fn signed_in(mock: &MockServer, tokens: TokenSet) -> RemoteAuth {
        let store = Arc::new(AuthStore::in_memory());
        store
            .put(
                "s",
                ServerAuth {
                    server_url: mock.url("/mcp"),
                    resource: mock.url("/mcp"),
                    issuer: mock.base.clone(),
                    authorization_endpoint: mock.url("/authorize"),
                    token_endpoint: mock.url("/token"),
                    client_id: "client-1".into(),
                    client_secret: None,
                    basic_auth: false,
                    redirect_uri: None,
                    registered: true,
                    tokens: Some(tokens),
                },
            )
            .unwrap();
        RemoteAuth {
            store,
            server: "s".into(),
            url: mock.url("/mcp"),
            http: reqwest::Client::new(),
        }
    }

    /// Accepts only the token `fresh`, which `/token` gives for refresh token
    /// `rt-1` (when `refresh_works`).
    fn refreshing_server(refresh_works: bool) -> impl Fn(&Request) -> Response {
        move |request| match request.path() {
            "/token" => {
                let ok = refresh_works
                    && request.form("grant_type").as_deref() == Some("refresh_token")
                    && request.form("refresh_token").as_deref() == Some("rt-1")
                    && request.form("client_id").as_deref() == Some("client-1")
                    && request.form("resource") == Some(format!("{}/mcp", request.base));
                if ok {
                    Response::json(&json!({
                        "access_token": "fresh",
                        "token_type": "bearer",
                        "expires_in": 3600,
                    }))
                } else {
                    Response::json(&json!({"error": "invalid_grant"})).status_code(400)
                }
            }
            _ if request.header("authorization") != Some("Bearer fresh") => {
                Response::status(401).header("WWW-Authenticate", "Bearer error=\"invalid_token\"")
            }
            _ => match request.rpc().as_deref() {
                Some("initialize") => Response::json(&answer(request, init_result())),
                _ => Response::status(202),
            },
        }
    }

    fn tokens(access: &str, expires_at: Option<u64>) -> TokenSet {
        TokenSet {
            access_token: access.into(),
            refresh_token: Some("rt-1".into()),
            expires_at,
            scope: None,
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn refreshes_a_turned_down_token_and_retries() {
        let mock = MockServer::start(refreshing_server(true)).await;
        let auth = signed_in(&mock, tokens("stale", None));
        let store = auth.store.clone();
        let connection = connect(&mock, "/mcp", Some(auth));
        connection.initialize(WAIT).await.unwrap();
        let saved = store.get("s").unwrap().tokens.unwrap();
        assert_eq!(saved.access_token, "fresh");
        assert_eq!(saved.refresh_token.as_deref(), Some("rt-1"), "kept");
        let tried: Vec<String> = mock
            .requests()
            .into_iter()
            .filter(|r| r.rpc().as_deref() == Some("initialize"))
            .map(|r| r.header("authorization").unwrap().to_owned())
            .collect();
        assert_eq!(tried, ["Bearer stale", "Bearer fresh"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn refreshes_an_expiring_token_before_sending() {
        let mock = MockServer::start(refreshing_server(true)).await;
        let auth = signed_in(&mock, tokens("stale", Some(now() + 5)));
        let connection = connect(&mock, "/mcp", Some(auth));
        connection.initialize(WAIT).await.unwrap();
        let first = mock
            .requests()
            .into_iter()
            .find(|r| r.path() == "/mcp")
            .unwrap();
        assert_eq!(first.header("authorization"), Some("Bearer fresh"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_refresh_means_signing_in_again() {
        let mock = MockServer::start(refreshing_server(false)).await;
        let auth = signed_in(&mock, tokens("stale", None));
        let store = auth.store.clone();
        let connection = connect(&mock, "/mcp", Some(auth));
        assert!(connection.initialize(WAIT).await.is_err());
        assert!(connection.sign_in_challenge().is_some());
        assert!(store.get("s").unwrap().tokens.is_none(), "tokens dropped");
        assert!(!store.signed_in("s", &mock.url("/mcp")));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn sends_configured_headers_with_variables() {
        let mock = MockServer::start(|request| {
            if request.header("authorization") != Some("Bearer key-1")
                || request.header("x-team") != Some("blue")
            {
                return Response::status(401);
            }
            match request.rpc().as_deref() {
                Some("initialize") => Response::json(&answer(request, init_result())),
                _ => Response::status(202),
            }
        })
        .await;
        let env = |name: &str| match name {
            "MOCK_KEY" => Some("key-1".to_owned()),
            _ => None,
        };
        let entry = json!({
            "url": mock.url("/mcp"),
            "headers": {"Authorization": "Bearer ${MOCK_KEY}", "X-Team": "${TEAM:-blue}"},
        });
        let config = http_config(entry, &env);
        // OAuth stays out of the way when the config brings its own key.
        let auth = signed_in(&mock, tokens("oauth-token", None));
        let connection = Connection::http(
            &config,
            reqwest::Client::new(),
            Some(auth),
            Hooks::default(),
        )
        .unwrap();
        connection.initialize(WAIT).await.unwrap();

        // A wrong key fails plainly rather than asking for sign-in.
        let wrong = json!({"url": mock.url("/mcp"), "headers": {"Authorization": "Bearer nope"}});
        let config = http_config(wrong, &|_| None);
        let connection =
            Connection::http(&config, reqwest::Client::new(), None, Hooks::default()).unwrap();
        let error = connection.initialize(WAIT).await.unwrap_err();
        assert!(error.contains("API key"), "{error}");
        assert!(connection.sign_in_challenge().is_none());
    }

    /// A server on the old HTTP+SSE transport: GET opens the stream, which
    /// names where to POST; answers come back on the stream.
    fn legacy_server() -> impl Fn(&Request) -> Response {
        let stream: Arc<Mutex<Option<mpsc::UnboundedSender<String>>>> = Arc::default();
        move |request| match (request.method.as_str(), request.path()) {
            ("GET", "/sse") => {
                let (tx, rx) = mpsc::unbounded_channel();
                tx.send("event: endpoint\ndata: /messages?session=7\n\n".into())
                    .unwrap();
                *stream.lock().unwrap() = Some(tx);
                Response::stream(rx)
            }
            ("POST", "/messages") => {
                let reply = match request.rpc().as_deref() {
                    Some("initialize") => Some(answer(request, init_result())),
                    Some("tools/list") => Some(answer(request, tools_result())),
                    _ => None,
                };
                if let Some(reply) = reply
                    && let Some(tx) = &*stream.lock().unwrap()
                {
                    let _ = tx.send(format!("event: message\ndata: {reply}\n\n"));
                }
                Response::status(202)
            }
            _ => Response::status(405),
        }
    }

    /// Talks to a public server that needs no sign-in:
    /// `cargo test live_public_server -- --ignored`.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "uses the network"]
    async fn live_public_server() {
        let config = http_config(json!({"url": "https://mcp.deepwiki.com/mcp"}), &|_| None);
        let connection =
            Connection::http(&config, reqwest::Client::new(), None, Hooks::default()).unwrap();
        connection
            .initialize(Duration::from_secs(30))
            .await
            .unwrap();
        let tools = connection
            .list_tools(Duration::from_secs(30))
            .await
            .unwrap();
        assert!(!tools.is_empty());
        eprintln!(
            "tools: {:?}",
            tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>()
        );
        connection.shutdown().unwrap().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn speaks_the_old_sse_transport() {
        for entry_type in [Some("sse"), None] {
            let mock = MockServer::start(legacy_server()).await;
            let mut entry = json!({"url": mock.url("/sse")});
            if let Some(kind) = entry_type {
                entry["type"] = json!(kind);
            }
            let config = http_config(entry, &|_| None);
            let connection =
                Connection::http(&config, reqwest::Client::new(), None, Hooks::default()).unwrap();
            connection.initialize(WAIT).await.unwrap();
            let tools = connection.list_tools(WAIT).await.unwrap();
            assert_eq!(tools[0].name, "echo", "{entry_type:?}");
            let post = wait_for(&mock, |r| r.path() == "/messages").await;
            assert_eq!(post.target, "/messages?session=7");
            connection.close();
        }
    }
}
