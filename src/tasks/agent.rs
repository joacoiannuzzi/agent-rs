//! Sub-agents: a model loop of their own, run by the backend, that works on
//! one task with a fresh context and ends with a report. They read files,
//! search the web and load skills freely; a shell command, patch or MCP call
//! runs only when it would run without asking in the chat's approval mode
//! (sub-agents can't ask the user), checked when the call is made, so
//! switching modes applies at once. After their allowance of rounds they are
//! asked for a report of what they got done.

mod extras;

use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};

use serde_json::{Value, json};

use crate::chats::AllowedCommand;
use crate::codex::{ApiError, ChatRequest, CodexClient, ModelInfo, StreamEvent, message_item};
use crate::mcp::SharedTools;
use crate::permissions::saved::SavedRules;
use crate::permissions::{CallKind, CallReview, PermissionMode, Verdict, classifier};
use crate::skills::{self, Skill};
use crate::tools::files::{FileCall, FileOutput};
use crate::tools::patch::{self, PatchOutput};
use crate::tools::shell::{self, ShellCall};
use crate::tools::{self, files};

/// Rounds of tool calls a sub-agent gets unless `spawn_agent` asks for more.
pub const DEFAULT_ROUNDS: usize = 40;
/// The most rounds `spawn_agent` can ask for.
pub const MAX_ROUNDS: usize = 100;

/// The approval mode, shared with the app so a change reaches running sub-agents.
pub type SharedMode = Arc<RwLock<PermissionMode>>;

pub fn read_mode(mode: &SharedMode) -> PermissionMode {
    *mode.read().unwrap_or_else(PoisonError::into_inner)
}

/// Everything a sub-agent needs to run.
pub struct AgentJob {
    pub model: String,
    pub effort: Option<String>,
    pub freeform_apply_patch: bool,
    pub parallel_tool_calls: bool,
    pub description: String,
    pub prompt: String,
    /// The chat's folder; commands and relative paths start here.
    pub workdir: PathBuf,
    /// Facts about the machine for the system prompt.
    pub environment: String,
    pub mode: SharedMode,
    /// Commands the chat always allows.
    pub allowed: Vec<AllowedCommand>,
    /// Rules saved for project folders, as when the sub-agent started.
    pub saved: SavedRules,
    /// MCP tools (by function name) the chat always allows.
    pub allowed_tools: Vec<String>,
    /// The MCP tools connected when it started.
    pub mcp: SharedTools,
    /// The skills turned on, for `load_skill`.
    pub skills: Vec<Skill>,
    /// Rounds of tool calls before it must report.
    pub max_rounds: usize,
    /// The model Auto mode checks calls with, if any.
    pub classifier: Option<ModelInfo>,
    /// The chat's latest user messages, for the classifier.
    pub user_messages: Vec<String>,
}

/// What a sub-agent reports while it works.
pub enum Update {
    /// What it is doing now, in a few words.
    Activity(String),
    /// A line for its log.
    Log(String),
}

/// Runs the sub-agent to the end and returns its final report.
pub async fn run(
    client: &CodexClient,
    job: AgentJob,
    on_update: impl Fn(Update) + Send + Sync,
) -> Result<String, String> {
    let mut input = vec![message_item("user", &job.prompt)];
    on_update(Update::Activity("Thinking".into()));
    for _ in 0..job.max_rounds {
        let (items, incomplete) = round(client, &job, &input).await?;
        let calls: Vec<Call> = items.iter().filter_map(Call::from_item).collect();
        input.extend(items.iter().filter_map(crate::codex::replay_item));
        for text in items.iter().filter_map(message_text) {
            on_update(Update::Log(text));
        }
        if calls.is_empty() {
            if let Some(reason) = incomplete {
                return Err(format!("Its reply was cut short: {reason}"));
            }
            let report = items
                .iter()
                .filter_map(message_text)
                .collect::<Vec<_>>()
                .join("\n\n");
            return Ok(if report.trim().is_empty() {
                "(The sub-agent finished without a report.)".into()
            } else {
                report
            });
        }
        let results = futures_util::future::join_all(
            calls.iter().map(|call| call.run(client, &job, &on_update)),
        )
        .await;
        for (call, output) in calls.iter().zip(results) {
            let kind = if call.custom {
                "custom_tool_call_output"
            } else {
                "function_call_output"
            };
            input.push(json!({ "type": kind, "call_id": call.call_id, "output": output }));
        }
        on_update(Update::Activity("Thinking".into()));
    }
    wrap_up(client, &job, input, &on_update).await
}

/// Streams one model round; returns its output items, and why the reply
/// was cut short if it was.
async fn round(
    client: &CodexClient,
    job: &AgentJob,
    input: &[Value],
) -> Result<(Vec<Value>, Option<String>), String> {
    let mode = read_mode(&job.mode);
    let mut tools = tools::agent_specs(job.freeform_apply_patch, mode != PermissionMode::Ask);
    tools.extend(extras::specs(job, mode));
    let request = ChatRequest {
        model: job.model.clone(),
        effort: job.effort.clone(),
        input: input.to_vec(),
        tools,
        parallel_tool_calls: job.parallel_tool_calls,
        environment: environment(job),
    };
    let mut items = Vec::new();
    let mut incomplete = None;
    client
        .stream_chat(request, |event| match event {
            StreamEvent::Item(item) => items.push(item),
            StreamEvent::Incomplete(reason) => incomplete = Some(reason),
            _ => {}
        })
        .await
        .map_err(|e| match e {
            ApiError::SignedOut(e) | ApiError::Message(e) => e,
        })?;
    Ok((items, incomplete))
}

/// After its last allowed round: asks for a report of what it got done,
/// marked as unfinished. Tool calls in that reply don't run.
async fn wrap_up(
    client: &CodexClient,
    job: &AgentJob,
    mut input: Vec<Value>,
    on_update: &impl Fn(Update),
) -> Result<String, String> {
    let rounds = job.max_rounds;
    let limit = format!("It used all {rounds} rounds of tool calls it had");
    on_update(Update::Log(format!("{limit}; asking for its report.")));
    on_update(Update::Activity("Writing its report".into()));
    input.push(message_item(
        "user",
        &format!(
            "You have used all {rounds} rounds of tool calls you get, so you can't call any \
more tools. Reply now with your report: what you found or did, and what is left undone."
        ),
    ));
    let (items, _) = round(client, job, &input).await?;
    let report = items
        .iter()
        .filter_map(message_text)
        .collect::<Vec<_>>()
        .join("\n\n");
    if report.trim().is_empty() {
        return Err(format!("{limit} without finishing, and wrote no report."));
    }
    let more = if rounds < MAX_ROUNDS {
        format!(" `spawn_agent` can give a sub-agent up to {MAX_ROUNDS} rounds with `max_rounds`.")
    } else {
        String::new()
    };
    Ok(format!(
        "[The sub-agent stopped at its limit of {rounds} rounds of tool calls, so its work may \
be unfinished.{more}]\n\n{report}"
    ))
}

/// The sub-agent's instructions, after the machine facts.
fn environment(job: &AgentJob) -> String {
    let approval = match read_mode(&job.mode) {
        PermissionMode::Ask => {
            "You can't run commands or edit files: the user approves each one, and a sub-agent \
can't ask. Read files and search the web; if the task needs a command or an edit, say in your \
report which one."
        }
        PermissionMode::Auto => {
            "Read-only commands, and commands and patches a safety check judges safe and within \
what the user asked for, run; the rest are refused (a sub-agent can't ask the user), and you \
are told why. Then carry on without them and say in your report what you couldn't do."
        }
        PermissionMode::Bypass => {
            "Commands and patches run without the user seeing them first, so be careful with \
anything that changes files or settings."
        }
    };
    let extras = extras::environment(job, read_mode(&job.mode));
    format!(
        "{}\n- Commands and patches: {approval}{extras}\n\nYou are a sub-agent. The main agent in the \
user's chat gave you one task: “{}”. Work on it on your own: nobody sees your messages while you \
work and you can't ask questions, so make reasonable choices and keep going. Prefer \
`read_files`, `list_dir` and `grep_files` for looking at files. When you are done, reply with a \
concise report of what you found or did, with the file paths and facts the main agent needs; \
that reply is all it sees of your work.",
        job.environment, job.description
    )
}

/// The text of an assistant `message` item.
fn message_text(item: &Value) -> Option<String> {
    if item["type"] != "message" {
        return None;
    }
    let text: String = item["content"]
        .as_array()?
        .iter()
        .filter_map(|part| part["text"].as_str())
        .collect();
    (!text.trim().is_empty()).then_some(text)
}

/// A tool call the sub-agent made.
struct Call {
    call_id: String,
    name: String,
    /// JSON arguments, or the raw input of a custom tool.
    arguments: String,
    custom: bool,
}

impl Call {
    fn from_item(item: &Value) -> Option<Self> {
        let custom = match item["type"].as_str()? {
            "function_call" => false,
            "custom_tool_call" => true,
            _ => return None,
        };
        let arguments = if custom {
            item["input"].as_str().unwrap_or_default()
        } else {
            item["arguments"].as_str().unwrap_or("{}")
        };
        Some(Self {
            call_id: item["call_id"].as_str()?.to_owned(),
            name: item["name"].as_str().unwrap_or_default().to_owned(),
            arguments: arguments.to_owned(),
            custom,
        })
    }

    /// Runs the call (if allowed) and returns its output for the sub-agent:
    /// text, or for `view_image` text and the image.
    async fn run(
        &self,
        client: &CodexClient,
        job: &AgentJob,
        on_update: &impl Fn(Update),
    ) -> Value {
        if self.name == files::VIEW_IMAGE && !self.custom {
            return self.view_image(job, on_update).await;
        }
        Value::String(self.run_text(client, job, on_update).await)
    }

    /// Runs any other call and returns what the sub-agent is told.
    async fn run_text(
        &self,
        client: &CodexClient,
        job: &AgentJob,
        on_update: &impl Fn(Update),
    ) -> String {
        match (self.name.as_str(), self.custom) {
            (shell::NAME, false) => match ShellCall::parse(&self.arguments) {
                Ok(call) => match patch::patch_from_shell_command(&call.cmd) {
                    Some(text) => {
                        let dir = shell::resolve_dir(call.workdir.as_deref(), &job.workdir);
                        self.apply_patch(client, job, text, dir, on_update).await
                    }
                    None => self.run_shell(client, job, call, on_update).await,
                },
                Err(error) => error,
            },
            (patch::NAME, true) => {
                let text = self.arguments.clone();
                self.apply_patch(client, job, text, job.workdir.clone(), on_update)
                    .await
            }
            (patch::NAME, false) => match patch::patch_from_arguments(&self.arguments) {
                Ok(text) => {
                    self.apply_patch(client, job, text, job.workdir.clone(), on_update)
                        .await
                }
                Err(error) => error,
            },
            (name, false) if files::NAMES.contains(&name) => {
                match FileCall::parse(name, &self.arguments) {
                    Ok(call) => {
                        let line = call.describe();
                        on_update(Update::Activity(line.clone()));
                        on_update(Update::Log(format!("› {line}")));
                        let dir = job.workdir.clone();
                        tokio::task::spawn_blocking(move || call.run(&dir).for_model())
                            .await
                            .unwrap_or_else(|e| format!("The tool failed: {e}"))
                    }
                    Err(error) => error,
                }
            }
            (skills::tool::NAME, false) => {
                extras::load_skill(job, &self.arguments, on_update).await
            }
            (name, false) if job.mcp.get(name).is_some() => {
                extras::run_mcp(client, job, name, &self.arguments, on_update).await
            }
            (name, _) => format!(
                "Unknown tool `{name}`. You can use `{}`, `web_search`, and `{}`, `{}`, `{}` \
and MCP tools when they are offered.",
                files::NAMES.join("`, `"),
                shell::NAME,
                patch::NAME,
                skills::tool::NAME
            ),
        }
    }

    async fn view_image(&self, job: &AgentJob, on_update: &impl Fn(Update)) -> Value {
        let call = match FileCall::parse(&self.name, &self.arguments) {
            Ok(call) => call,
            Err(error) => return Value::String(error),
        };
        let line = call.describe();
        on_update(Update::Activity(line.clone()));
        on_update(Update::Log(format!("› {line}")));
        let dir = job.workdir.clone();
        let output = tokio::task::spawn_blocking(move || call.run(&dir))
            .await
            .unwrap_or_else(|e| FileOutput::error(format!("The tool failed: {e}")));
        match &output.image {
            Some(image) => crate::tools::image::output_with_image(&output.for_model(), image),
            None => Value::String(output.for_model()),
        }
    }

    async fn run_shell(
        &self,
        client: &CodexClient,
        job: &AgentJob,
        call: ShellCall,
        on_update: &impl Fn(Update),
    ) -> String {
        let dir = call.resolve_workdir(&job.workdir);
        on_update(Update::Log(format!("$ {}", call.cmd)));
        if let Err(reason) = allowed(client, job, CallKind::Shell, &call.cmd, &dir).await {
            on_update(Update::Log(format!("  refused: {reason}")));
            return format!("The command was not run: {reason}");
        }
        on_update(Update::Activity(format!(
            "Running `{}`",
            first_line(&call.cmd)
        )));
        call.run(&job.workdir, |_| {}).await.for_model()
    }

    async fn apply_patch(
        &self,
        client: &CodexClient,
        job: &AgentJob,
        text: String,
        dir: PathBuf,
        on_update: &impl Fn(Update),
    ) -> String {
        let summary = match patch::parse(&text) {
            Ok(hunks) => patch::summary(&hunks),
            Err(e) => return format!("Invalid patch: {e}"),
        };
        on_update(Update::Log(format!("Patch:\n{summary}")));
        if let Err(reason) = allowed(client, job, CallKind::Patch, &text, &dir).await {
            on_update(Update::Log(format!("  refused: {reason}")));
            return format!("The patch was not applied: {reason}");
        }
        on_update(Update::Activity("Editing files".into()));
        tokio::task::spawn_blocking(move || patch::apply(&text, &dir))
            .await
            .unwrap_or_else(|e| PatchOutput {
                success: false,
                summary: format!("The patch could not be applied: {e}"),
                changes: Vec::new(),
            })
            .for_model()
    }
}

/// Whether a command or patch may run, by the approval mode right now; the
/// error says why not.
async fn allowed(
    client: &CodexClient,
    job: &AgentJob,
    kind: CallKind,
    call: &str,
    dir: &Path,
) -> Result<(), String> {
    let always = kind == CallKind::Shell
        && (job
            .allowed
            .iter()
            .any(|a| a.command == call && a.dir == dir)
            || job.saved.allows_command(call, dir, &job.workdir).is_some());
    match read_mode(&job.mode) {
        PermissionMode::Bypass => return Ok(()),
        _ if always => return Ok(()),
        PermissionMode::Ask => {
            return Err(
                "the user approves each command and patch, and a sub-agent can't ask.".into(),
            );
        }
        PermissionMode::Auto => {}
    }
    let review = CallReview {
        kind,
        tool: match kind {
            CallKind::Patch => patch::NAME.into(),
            _ => shell::NAME.into(),
        },
        call: call.to_owned(),
        workdir: dir.to_owned(),
        folder: job.workdir.clone(),
        user_messages: job.user_messages.clone(),
    };
    auto_check(client, job, review).await
}

/// What Auto mode makes of a call: the local rules decide, or the safety
/// check does; the error says why it may not run.
async fn auto_check(
    client: &CodexClient,
    job: &AgentJob,
    review: CallReview,
) -> Result<(), String> {
    match review.check_locally() {
        Verdict::Allow(_) => Ok(()),
        Verdict::Ask(reason) => Err(reason),
        Verdict::Classify => {
            let model = job
                .classifier
                .as_ref()
                .ok_or("no model is available to check it.")?;
            let request = classifier::request(model, &review)?;
            let decision =
                match tokio::time::timeout(classifier::TIMEOUT, client.complete(request)).await {
                    Ok(Ok(text)) => classifier::parse_decision(&text)?,
                    Ok(Err(ApiError::SignedOut(e) | ApiError::Message(e))) => {
                        return Err(format!("the safety check failed: {e}"));
                    }
                    Err(_) => return Err("the safety check took too long.".into()),
                };
            if decision.allow {
                Ok(())
            } else {
                Err(decision.reason)
            }
        }
    }
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_calls_and_message_text() {
        let call = Call::from_item(&json!({"type": "function_call", "call_id": "c1",
            "name": "read_files", "arguments": "{\"path\":\"a\"}"}))
        .unwrap();
        assert_eq!((call.name.as_str(), call.custom), ("read_files", false));
        let custom = Call::from_item(&json!({"type": "custom_tool_call", "call_id": "c2",
            "name": "apply_patch", "input": "*** Begin Patch"}))
        .unwrap();
        assert_eq!(
            (custom.arguments.as_str(), custom.custom),
            ("*** Begin Patch", true)
        );
        assert!(Call::from_item(&json!({"type": "reasoning"})).is_none());

        let message = json!({"type": "message", "role": "assistant",
            "content": [{"type": "output_text", "text": "Found "}, {"type": "output_text", "text": "it."}]});
        assert_eq!(message_text(&message).as_deref(), Some("Found it."));
        assert!(message_text(&json!({"type": "message", "content": []})).is_none());
    }

    /// A server answering one request per scripted SSE body, in order; the
    /// receiver gets each request's JSON body.
    async fn serve(replies: Vec<String>) -> (String, tokio::sync::mpsc::UnboundedReceiver<Value>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            for reply in replies {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut buf = vec![0u8; 65536];
                let body = loop {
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
                            break text[split + 4..].to_owned();
                        }
                    }
                };
                let _ = tx.send(serde_json::from_str(&body).unwrap());
                let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                sock.write_all(head.as_bytes()).await.unwrap();
                sock.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        (format!("http://{addr}"), rx)
    }

    fn sse(items: &[Value]) -> String {
        let mut body: String = items
            .iter()
            .map(|item| {
                let event = json!({"type": "response.output_item.done", "item": item});
                format!("data: {event}\n\n")
            })
            .collect();
        body.push_str("data: {\"type\":\"response.completed\",\"response\":{}}\n\n");
        body
    }

    #[tokio::test]
    async fn works_through_tool_calls_to_a_report() {
        let dir = std::env::temp_dir().join(format!("agent-rs-subagent-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("notes.txt"), "hello").unwrap();
        let (base, mut requests) = serve(vec![
            sse(&[
                json!({"type": "function_call", "call_id": "c1", "name": "list_dir",
                       "arguments": "{\"path\":\".\"}"}),
                json!({"type": "function_call", "call_id": "c2", "name": "exec_command",
                       "arguments": "{\"cmd\":\"touch made.txt\"}"}),
            ]),
            sse(&[json!({"type": "message", "role": "assistant",
                         "content": [{"type": "output_text", "text": "There is notes.txt."}]})]),
        ])
        .await;
        let http = reqwest::Client::new();
        let auth =
            crate::auth::AuthStore::in_memory(http.clone(), crate::auth::tokens_for_tests("acct"));
        let client = CodexClient::with_base_url(http, auth, &base);
        let mut job = job(PermissionMode::Ask);
        job.workdir = dir.clone();
        let log = std::sync::Mutex::new(Vec::new());
        let report = run(&client, job, |update| {
            if let Update::Log(line) = update {
                log.lock().unwrap().push(line);
            }
        })
        .await;
        assert_eq!(report.as_deref(), Ok("There is notes.txt."));

        let first = requests.recv().await.unwrap();
        let tools: Vec<&str> = first["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        // In Ask mode it can only read.
        assert_eq!(
            tools,
            ["read_files", "list_dir", "grep_files", "view_image"]
        );
        assert_eq!(first["input"][1]["content"][0]["text"], "p");

        let second = requests.recv().await.unwrap();
        let outputs: Vec<&Value> = second["input"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item["type"] == "function_call_output")
            .collect();
        assert_eq!(outputs.len(), 2);
        assert!(outputs[0]["output"].as_str().unwrap().contains("notes.txt"));
        assert!(
            outputs[1]["output"]
                .as_str()
                .unwrap()
                .starts_with("The command was not run"),
            "{}",
            outputs[1]
        );
        assert!(!dir.join("made.txt").exists());
        let log = log.into_inner().unwrap();
        assert!(log.iter().any(|line| line == "$ touch made.txt"), "{log:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn job(mode: PermissionMode) -> AgentJob {
        AgentJob {
            model: "m".into(),
            effort: None,
            freeform_apply_patch: false,
            parallel_tool_calls: true,
            description: "Look".into(),
            prompt: "p".into(),
            workdir: PathBuf::from("/p"),
            environment: String::new(),
            mode: Arc::new(RwLock::new(mode)),
            allowed: vec![AllowedCommand {
                command: "make deploy".into(),
                dir: PathBuf::from("/p"),
            }],
            saved: SavedRules::default(),
            allowed_tools: Vec::new(),
            mcp: SharedTools::default(),
            skills: Vec::new(),
            max_rounds: DEFAULT_ROUNDS,
            classifier: None,
            user_messages: Vec::new(),
        }
    }

    #[tokio::test]
    async fn runs_commands_a_saved_rule_covers() {
        use crate::permissions::saved::{Rule, Scope, canonical_folder};
        let http = reqwest::Client::new();
        let auth =
            crate::auth::AuthStore::in_memory(http.clone(), crate::auth::tokens_for_tests("acct"));
        let client = CodexClient::with_base_url(http, auth, "http://127.0.0.1:9");
        let dir = std::env::temp_dir().join(format!(
            "agent-rs-subagent-rules-{}",
            crate::fs_util::random_hex(6)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let dir = canonical_folder(&dir).unwrap();
        let mut auto = job(PermissionMode::Auto);
        auto.workdir = dir.clone();
        let prefix = Rule::Prefix {
            prefix: "cargo test".into(),
        };
        auto.saved.add(Scope::Folder(dir.clone()), prefix).unwrap();
        // No classifier model: only the saved rule lets it run.
        assert!(
            allowed(&client, &auto, CallKind::Shell, "cargo test --lib", &dir)
                .await
                .is_ok()
        );
        assert!(
            allowed(&client, &auto, CallKind::Shell, "cargo test; rm x", &dir)
                .await
                .is_err()
        );
        assert!(
            allowed(&client, &auto, CallKind::Shell, "cargo build", &dir)
                .await
                .is_err()
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn gates_calls_by_the_mode_at_call_time() {
        let http = reqwest::Client::new();
        let auth =
            crate::auth::AuthStore::in_memory(http.clone(), crate::auth::tokens_for_tests("acct"));
        let client = CodexClient::with_base_url(http, auth, "http://127.0.0.1:9");
        let dir = Path::new("/p");
        let ask = job(PermissionMode::Ask);
        assert!(
            allowed(&client, &ask, CallKind::Shell, "ls", dir)
                .await
                .is_err()
        );
        // Commands the chat always allows run in any mode.
        assert!(
            allowed(&client, &ask, CallKind::Shell, "make deploy", dir)
                .await
                .is_ok()
        );

        let auto = job(PermissionMode::Auto);
        assert!(
            allowed(&client, &auto, CallKind::Shell, "git status", dir)
                .await
                .is_ok()
        );
        assert!(
            allowed(&client, &auto, CallKind::Shell, "sudo rm -rf /", dir)
                .await
                .is_err()
        );
        // Without a classifier model, what the rules leave open is refused.
        let patch = "*** Begin Patch\n*** Delete File: a\n*** End Patch";
        assert!(
            allowed(&client, &auto, CallKind::Patch, patch, dir)
                .await
                .is_err()
        );

        *auto.mode.write().unwrap() = PermissionMode::Bypass;
        assert!(
            allowed(&client, &auto, CallKind::Patch, patch, dir)
                .await
                .is_ok()
        );
        assert!(environment(&auto).contains("without the user seeing them first"));
    }

    fn mcp_tool(name: &str, read_only: bool) -> crate::mcp::McpTool {
        crate::mcp::McpTool {
            function: format!("mcp__docs__{name}"),
            server: "docs".into(),
            def: crate::mcp::client::ToolDef {
                name: name.into(),
                description: String::new(),
                input_schema: json!({"type": "object"}),
                read_only,
            },
        }
    }

    /// A job with MCP tools `search` (read-only), `pin` (always allowed in the
    /// chat) and `delete`.
    fn mcp_job(mode: PermissionMode) -> AgentJob {
        let mut job = job(mode);
        job.mcp = SharedTools::for_test(vec![
            mcp_tool("search", true),
            mcp_tool("pin", false),
            mcp_tool("delete", false),
        ]);
        job.allowed_tools = vec!["mcp__docs__pin".into()];
        job
    }

    fn offered(job: &AgentJob) -> Vec<String> {
        extras::specs(job, read_mode(&job.mode))
            .iter()
            .filter_map(|spec| spec["name"].as_str().map(str::to_owned))
            .collect()
    }

    /// Runs `function` through the sub-agent's dispatch; the servers aren't
    /// connected, so a call that is let through fails with that.
    async fn call_mcp(job: &AgentJob, function: &str) -> String {
        let http = reqwest::Client::new();
        let auth =
            crate::auth::AuthStore::in_memory(http.clone(), crate::auth::tokens_for_tests("acct"));
        let client = CodexClient::with_base_url(http, auth, "http://127.0.0.1:9");
        let call = Call {
            call_id: "c".into(),
            name: function.into(),
            arguments: "{}".into(),
            custom: false,
        };
        match call.run(&client, job, &|_| {}).await {
            Value::String(text) => text,
            other => other.to_string(),
        }
    }

    #[tokio::test]
    async fn runs_mcp_tools_a_saved_rule_covers() {
        use crate::permissions::saved::{Rule, Scope};
        let mut ask = mcp_job(PermissionMode::Ask);
        let delete = Rule::Tool {
            function: "mcp__docs__delete".into(),
        };
        ask.saved.add(Scope::Everywhere, delete).unwrap();
        assert_eq!(offered(&ask).len(), 3);
        assert!(
            call_mcp(&ask, "mcp__docs__delete")
                .await
                .contains("isn't connected")
        );
    }

    #[tokio::test]
    async fn gates_mcp_calls_like_commands() {
        let not_connected = "isn't connected";
        let ask = mcp_job(PermissionMode::Ask);
        // Ask mode offers only the tools that run without asking.
        assert_eq!(offered(&ask), ["mcp__docs__search", "mcp__docs__pin"]);
        assert!(
            call_mcp(&ask, "mcp__docs__search")
                .await
                .contains(not_connected)
        );
        assert!(
            call_mcp(&ask, "mcp__docs__pin")
                .await
                .contains(not_connected)
        );
        let refused = call_mcp(&ask, "mcp__docs__delete").await;
        assert!(
            refused.starts_with("The tool was not run: the user approves each call"),
            "{refused}"
        );
        assert!(environment(&ask).contains("only those that only read"));

        // Auto mode offers them all; without a model for the safety check,
        // what needs one is refused.
        let auto = mcp_job(PermissionMode::Auto);
        assert_eq!(offered(&auto).len(), 3);
        let refused = call_mcp(&auto, "mcp__docs__delete").await;
        assert!(refused.contains("no model is available"), "{refused}");
        assert!(
            call_mcp(&auto, "mcp__docs__pin")
                .await
                .contains(not_connected)
        );

        // The mode is read at each call.
        *auto.mode.write().unwrap() = PermissionMode::Bypass;
        assert!(
            call_mcp(&auto, "mcp__docs__delete")
                .await
                .contains(not_connected)
        );

        // Without MCP tools or skills, nothing extra is offered.
        let plain = job(PermissionMode::Bypass);
        assert!(offered(&plain).is_empty());
        assert!(
            call_mcp(&plain, "mcp__docs__search")
                .await
                .starts_with("Unknown tool")
        );
    }

    #[tokio::test]
    async fn loads_skills() {
        let base =
            std::env::temp_dir().join(format!("agent-rs-subagent-skill-{}", std::process::id()));
        let dir = base.join("pdf");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            "---\nname: pdf\ndescription: d\n---\nUse pdftotext.\n",
        )
        .unwrap();
        let mut job = job(PermissionMode::Ask);
        job.skills = vec![Skill {
            name: "pdf".into(),
            description: "Reads PDFs".into(),
            source: skills::Source::User,
            dir: dir.clone(),
        }];
        assert_eq!(offered(&job), [skills::tool::NAME]);
        assert!(environment(&job).contains("- pdf: Reads PDFs"));
        let http = reqwest::Client::new();
        let auth =
            crate::auth::AuthStore::in_memory(http.clone(), crate::auth::tokens_for_tests("acct"));
        let client = CodexClient::with_base_url(http, auth, "http://127.0.0.1:9");
        let call = |name: &str| Call {
            call_id: "c".into(),
            name: skills::tool::NAME.into(),
            arguments: json!({ "name": name }).to_string(),
            custom: false,
        };
        let loaded = call("pdf").run(&client, &job, &|_| {}).await.to_string();
        assert!(loaded.contains("Use pdftotext."), "{loaded}");
        let unknown = call("docx").run(&client, &job, &|_| {}).await.to_string();
        assert!(unknown.contains("Available skills: pdf."), "{unknown}");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[tokio::test]
    async fn reports_what_it_got_done_at_the_round_limit() {
        let (base, mut requests) = serve(vec![
            sse(&[
                json!({"type": "function_call", "call_id": "c1", "name": "list_dir",
                         "arguments": "{\"path\":\".\"}"}),
            ]),
            sse(&[json!({"type": "message", "role": "assistant",
                         "content": [{"type": "output_text", "text": "Half done."}]})]),
        ])
        .await;
        let http = reqwest::Client::new();
        let auth =
            crate::auth::AuthStore::in_memory(http.clone(), crate::auth::tokens_for_tests("acct"));
        let client = CodexClient::with_base_url(http, auth, &base);
        let mut job = job(PermissionMode::Ask);
        job.workdir = std::env::temp_dir();
        job.max_rounds = 1;
        let report = run(&client, job, |_| {}).await.unwrap();
        assert!(
            report.starts_with("[The sub-agent stopped at its limit of 1 rounds"),
            "{report}"
        );
        assert!(
            report.contains("up to 100 rounds with `max_rounds`"),
            "{report}"
        );
        assert!(report.ends_with("\n\nHalf done."), "{report}");

        requests.recv().await.unwrap();
        let last = requests.recv().await.unwrap();
        let input = last["input"].as_array().unwrap();
        // The call's result goes along with the request for a report.
        assert!(
            input
                .iter()
                .any(|item| item["type"] == "function_call_output")
        );
        let ask = input.last().unwrap()["content"][0]["text"]
            .as_str()
            .unwrap();
        assert!(ask.starts_with("You have used all 1 rounds"), "{ask}");
    }
}
