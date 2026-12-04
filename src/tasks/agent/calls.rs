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
pub(super) use crate::tools::call::ParsedCall as Call;
use crate::tools::call::{NormalizedCall, normalize};
use crate::tools::files::{self, FileCall, FileOutput};
use crate::tools::patch::{self, PatchOutput};
use crate::tools::shell::{self, ShellCall};

impl Call {
    /// Runs the call (if allowed) and returns its output for the sub-agent:
    /// text, or for `view_image` text and the image. The user's PreToolUse
    /// hooks may block it, and PostToolUse hooks may add a note.
    pub(super) async fn run(
        &self,
        client: &CodexClient,
        job: &AgentJob,
        on_update: &(impl Fn(Update) + Clone + Send + Sync + 'static),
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
        let mut output = match normalize(&self.name, &self.arguments, self.custom) {
            Ok(call) => self.run_normalized(client, job, call, on_update).await,
            Err(error) => Value::String(error),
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

    /// Executes a normalized call without changing its original hook identity.
    async fn run_normalized(
        &self,
        client: &CodexClient,
        job: &AgentJob,
        call: NormalizedCall,
        on_update: &(impl Fn(Update) + Clone + Send + Sync + 'static),
    ) -> Value {
        let output = match call {
            NormalizedCall::Shell(call) => self.run_shell(client, job, call, on_update).await,
            NormalizedCall::Patch { text, workdir } => {
                let dir = shell::resolve_dir(workdir.as_deref(), &job.workdir);
                self.apply_patch(client, job, text, dir, on_update).await
            }
            NormalizedCall::File(call) => {
                return self.run_file(job, call, on_update).await;
            }
            NormalizedCall::Skill(name) => extras::load_skill(job, &name, on_update).await,
            NormalizedCall::Mcp if job.mcp.get(&self.name).is_some() => {
                extras::run_mcp(client, job, &self.name, &self.arguments, on_update).await
            }
            _ => format!(
                "Unknown tool `{}`. You can use `{}`, `web_search`, and `{}`, `{}`, `{}` \
and MCP tools when they are offered.",
                self.name,
                files::NAMES.join("`, `"),
                shell::NAME,
                patch::NAME,
                skills::tool::NAME
            ),
        };
        Value::String(output)
    }

    async fn run_file(&self, job: &AgentJob, call: FileCall, on_update: &impl Fn(Update)) -> Value {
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
        on_update: &(impl Fn(Update) + Clone + Send + Sync + 'static),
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
        let report = on_update.clone();
        let call_id = self.call_id.clone();
        let output = tokio::task::spawn_blocking(move || {
            let mut output = patch::apply(&text, &dir);
            // This worker outlives an aborted sub-agent. Deliver effects here,
            // not in its cancellable async waiter (including partial failures).
            if !output.changes.is_empty() {
                report(Update::Patch {
                    call_id,
                    changes: std::mem::take(&mut output.changes),
                });
            }
            output
        })
        .await
        .unwrap_or_else(|e| PatchOutput {
            success: false,
            summary: format!("The patch could not be applied: {e}"),
            changes: Vec::new(),
        });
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
    let result = check_review(client, job, review).await;
    // Like the main loop's on_reviewed, do not use an Auto authorization
    // after the user has changed the mode while the classifier was pending.
    match read_mode(&job.mode) {
        PermissionMode::Auto => result,
        PermissionMode::Bypass => Ok(()),
        PermissionMode::Ask => Err(
            "the approval mode changed; the user approves this call, and a sub-agent can't ask."
                .into(),
        ),
    }
}

async fn check_review(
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
