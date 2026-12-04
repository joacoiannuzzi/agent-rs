//! A sub-agent's tool calls: running each one, and whether a command, patch
//! or MCP call may run in the chat's approval mode.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{AgentJob, Update, extras, read_mode};
use crate::codex::{ApiError, CodexClient};
use crate::hooks::run as hook_run;
use crate::hooks::{self, Event, PreOutcome};
use crate::permissions::{CallKind, CallReview, PermissionMode, Verdict, classifier};
use crate::skills;
use crate::tools::files::{self, FileCall, FileOutput};
use crate::tools::patch::{self, PatchOutput};
use crate::tools::shell::{self, ShellCall};

/// A tool call the sub-agent made.
pub(super) struct Call {
    pub(super) call_id: String,
    pub(super) name: String,
    /// JSON arguments, or the raw input of a custom tool.
    pub(super) arguments: String,
    pub(super) custom: bool,
}

impl Call {
    pub(super) fn from_item(item: &Value) -> Option<Self> {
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
    /// text, or for `view_image` text and the image. The user's PreToolUse
    /// hooks may block it, and PostToolUse hooks may add a note.
    pub(super) async fn run(
        &self,
        client: &CodexClient,
        job: &AgentJob,
        on_update: &impl Fn(Update),
    ) -> Value {
        let pre = job.hooks.matching(Event::PreToolUse, &self.name);
        if !pre.is_empty() {
            let outcome =
                hook_run::pre_tool_use(&pre, &job.hook_context, &self.name, &self.arguments).await;
            if let PreOutcome::Block(reason) = outcome {
                on_update(Update::Log(format!(
                    "{} blocked by hook: {reason}",
                    self.name
                )));
                return Value::String(hooks::blocked_result(&reason));
            }
        }
        let mut output = if self.name == files::VIEW_IMAGE && !self.custom {
            self.view_image(job, on_update).await
        } else {
            Value::String(self.run_text(client, job, on_update).await)
        };
        let post = job.hooks.matching(Event::PostToolUse, &self.name);
        if !post.is_empty() {
            let result = output_text(&output);
            let note = hook_run::post_tool_use(
                &post,
                &job.hook_context,
                &self.name,
                &self.arguments,
                &result,
            )
            .await;
            if let Some(note) = note {
                add_note(&mut output, &note);
            }
        }
        output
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
        let mut output = tokio::task::spawn_blocking(move || patch::apply(&text, &dir))
            .await
            .unwrap_or_else(|e| PatchOutput {
                success: false,
                summary: format!("The patch could not be applied: {e}"),
                changes: Vec::new(),
            });
        // Even a patch that failed partway may have written some files.
        if !output.changes.is_empty() {
            on_update(Update::Patch {
                call_id: self.call_id.clone(),
                changes: std::mem::take(&mut output.changes),
            });
        }
        output.for_model()
    }
}

/// Whether a command or patch may run, by the approval mode right now; the
/// error says why not.
pub(super) async fn allowed(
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
pub(super) async fn auto_check(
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

/// A call's output as text: the text itself, or the text part next to an image.
fn output_text(output: &Value) -> String {
    match output {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Adds a PostToolUse hook's note to a call's output.
fn add_note(output: &mut Value, note: &str) {
    match output {
        Value::String(text) => *text = hooks::with_note(text, note),
        Value::Array(parts) => parts.push(serde_json::json!({
            "type": "input_text",
            "text": hooks::with_note("", note).trim_start(),
        })),
        _ => {}
    }
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}
