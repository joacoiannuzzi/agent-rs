//! Sub-agents: a model loop of their own, run by the backend, that works on
//! one task with a fresh context and ends with a report. They read files,
//! search the web and load skills freely; a shell command, patch or MCP call
//! runs only when it would run without asking in the chat's approval mode
//! (sub-agents can't ask the user), checked when the call is made, so
//! switching modes applies at once. After their allowance of rounds they are
//! asked for a report of what they got done.

mod calls;
mod extras;
#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::{Arc, PoisonError, RwLock};

use serde_json::{Value, json};

use self::calls::Call;
use crate::chats::AllowedCommand;
use crate::checkpoints::FileChange;
use crate::codex::{ApiError, ChatRequest, CodexClient, ModelInfo, StreamEvent, message_item};
use crate::hooks::{HookConfig, HookContext};
use crate::mcp::SharedTools;
use crate::permissions::PermissionMode;
use crate::permissions::saved::SavedRules;
use crate::skills::Skill;
use crate::tools;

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
    /// The user's hooks, as when it started; its tool calls run the
    /// PreToolUse and PostToolUse ones.
    pub hooks: Arc<HookConfig>,
    /// The chat, folder and task id its hooks are told about.
    pub hook_context: HookContext,
}

/// What a sub-agent reports while it works.
pub enum Update {
    /// What it is doing now, in a few words.
    Activity(String),
    /// A line for its log.
    Log(String),
    /// Its patch `call_id` changed these files; the app keeps them for undo.
    Patch {
        call_id: String,
        changes: Vec<FileChange>,
    },
}

/// Runs the sub-agent to the end and returns its final report.
pub async fn run(
    client: &CodexClient,
    job: AgentJob,
    on_update: impl Fn(Update) + Clone + Send + Sync + 'static,
) -> Result<String, String> {
    let mut input = vec![message_item("user", &job.prompt)];
    for _ in 0..job.max_rounds {
        let (items, incomplete) = round(client, &job, &input, "Thinking", &on_update).await?;
        let calls: Vec<Call> = items.iter().filter_map(Call::from_item).collect();
        input.extend(items.iter().filter_map(crate::codex::replay_item));
        for text in items.iter().filter_map(message_text) {
            on_update(Update::Log(text));
        }
        // A truncated round is terminal, even if it emitted complete tool
        // items first. Do not start new side effects from an incomplete reply.
        if let Some(reason) = incomplete {
            return Err(format!("Its reply was cut short: {reason}"));
        }
        if calls.is_empty() {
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
    }
    wrap_up(client, &job, input, &on_update).await
}

/// Streams one model round, showing `activity` meanwhile; returns its
/// output items, and why the reply was cut short if it was. While the
/// request is tried again after a failure, the activity says so.
async fn round(
    client: &CodexClient,
    job: &AgentJob,
    input: &[Value],
    activity: &str,
    on_update: &impl Fn(Update),
) -> Result<(Vec<Value>, Option<String>), String> {
    on_update(Update::Activity(activity.into()));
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
    let mut retrying = false;
    client
        .stream_chat(request, |event| {
            if retrying && !matches!(event, StreamEvent::Retrying { .. }) {
                retrying = false;
                on_update(Update::Activity(activity.into()));
            }
            match event {
                StreamEvent::Item(item) => items.push(item),
                StreamEvent::Incomplete(reason) => incomplete = Some(reason),
                StreamEvent::Retrying { attempt, of, .. } => {
                    retrying = true;
                    on_update(Update::Activity(format!(
                        "Reconnecting… (attempt {attempt} of {of})"
                    )));
                }
                _ => {}
            }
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
    input.push(message_item(
        "user",
        &format!(
            "You have used all {rounds} rounds of tool calls you get, so you can't call any \
more tools. Reply now with your report: what you found or did, and what is left undone."
        ),
    ));
    let (items, incomplete) = round(client, job, &input, "Writing its report", on_update).await?;
    if let Some(reason) = incomplete {
        return Err(format!("Its report was cut short: {reason}"));
    }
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
