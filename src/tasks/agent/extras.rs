//! Tools a sub-agent takes over from its chat: the connected MCP tools and
//! `load_skill`. Skills only read. An MCP call runs when it would run
//! without asking in the chat (the server says the tool only reads, the
//! chat always allows it, Bypass mode, or Auto mode's safety check), since
//! a sub-agent can't ask; otherwise it is refused and the sub-agent is told
//! why. The mode is read at each call, like for commands.

use serde_json::Value;

use super::calls::auto_check;
use super::{AgentJob, Update, read_mode};
use crate::codex::CodexClient;
use crate::mcp::{McpTool, PREFIX};
use crate::permissions::{CallKind, CallReview, PermissionMode};
use crate::skills::{prompt, tool as skill_tool};

/// Definitions of the MCP tools worth offering in `mode` (in Ask mode, only
/// those that run without asking), and `load_skill` when there are skills.
pub(super) fn specs(job: &AgentJob, mode: PermissionMode) -> Vec<Value> {
    let mut specs = job
        .mcp
        .specs(|tool| mode != PermissionMode::Ask || runs_without_asking(job, tool));
    if !job.skills.is_empty() {
        specs.push(skill_tool::spec());
    }
    specs
}

/// What the sub-agent's instructions say about these tools.
pub(super) fn environment(job: &AgentJob, mode: PermissionMode) -> String {
    let mut text = String::new();
    if !job.mcp.is_empty() {
        let rule = match mode {
            PermissionMode::Ask => {
                "only those that only read, or that the user always allows, are offered"
            }
            PermissionMode::Auto => {
                "those that only read, or that the user always allows, run; the rest run only when \
a safety check judges them safe and within what the user asked for, and are refused otherwise"
            }
            PermissionMode::Bypass => "they run without the user seeing them first, so be careful",
        };
        text.push_str(&format!(
            "\n- MCP tools (functions named `{PREFIX}<server>__<tool>`) act through servers the \
user connected: {rule}."
        ));
    }
    let skills: Vec<&_> = job.skills.iter().collect();
    text.push_str(&prompt::environment(&skills));
    text
}

/// Whether `tool` runs in any mode: it only reads, or the chat always allows it.
fn runs_without_asking(job: &AgentJob, tool: &McpTool) -> bool {
    tool.def.read_only
        || job.allowed_tools.contains(&tool.function)
        || job
            .saved
            .allows_tool(&tool.function, &job.workdir)
            .is_some()
}

/// Runs an MCP call, if allowed, and returns what the sub-agent is told.
pub(super) async fn run_mcp(
    client: &CodexClient,
    job: &AgentJob,
    function: &str,
    arguments: &str,
    on_update: &impl Fn(Update),
) -> String {
    let Some(tool) = job.mcp.get(function) else {
        return format!("There is no MCP tool `{function}`.");
    };
    let line = format!("{} › {}", tool.server, tool.def.name);
    on_update(Update::Log(format!("› {line} {}", one_line(arguments))));
    if let Err(reason) = mcp_allowed(client, job, tool, arguments).await {
        on_update(Update::Log(format!("  refused: {reason}")));
        return format!("The tool was not run: {reason}");
    }
    on_update(Update::Activity(format!("Calling {line}")));
    job.mcp.call(&tool.function, arguments).await.for_model()
}

/// Whether an MCP call may run, by the approval mode right now; the error
/// says why not.
async fn mcp_allowed(
    client: &CodexClient,
    job: &AgentJob,
    tool: &McpTool,
    arguments: &str,
) -> Result<(), String> {
    if runs_without_asking(job, tool) {
        return Ok(());
    }
    match read_mode(&job.mode) {
        PermissionMode::Bypass => Ok(()),
        PermissionMode::Ask => {
            Err("the user approves each call to this MCP tool, and a sub-agent can't ask.".into())
        }
        PermissionMode::Auto => {
            let review = CallReview {
                kind: CallKind::Tool,
                tool: tool.function.clone(),
                call: arguments.to_owned(),
                workdir: job.workdir.clone(),
                folder: job.workdir.clone(),
                user_messages: job.user_messages.clone(),
            };
            auto_check(client, job, review).await
        }
    }
}

/// Runs `load_skill`: the skill's instructions and files, read from disk.
pub(super) async fn load_skill(
    job: &AgentJob,
    arguments: &str,
    on_update: &impl Fn(Update),
) -> String {
    let name = match skill_tool::parse(arguments) {
        Ok(name) => name,
        Err(error) => return error,
    };
    let line = skill_tool::describe(&name);
    on_update(Update::Activity(line.clone()));
    on_update(Update::Log(format!("› {line}")));
    let Some(skill) = job.skills.iter().find(|s| s.name == name).cloned() else {
        let names: Vec<&str> = job.skills.iter().map(|s| s.name.as_str()).collect();
        return skill_tool::unknown(&name, &names);
    };
    tokio::task::spawn_blocking(move || skill_tool::load(&skill).unwrap_or_else(|e| e))
        .await
        .unwrap_or_else(|e| format!("The tool failed: {e}"))
}

/// The arguments on one short line, for the log.
fn one_line(text: &str) -> String {
    let line: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(120) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}
