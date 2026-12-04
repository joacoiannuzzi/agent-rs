//! Auto mode in the agent loop: when a shell command, patch or MCP call arrives
//! waiting for approval, the local rules decide or the classifier is asked.
//! Allowed calls run as auto-approved; the rest keep waiting for the user,
//! with the reason on their card. Checks run side by side, stop with the
//! turn, and a result for a call that no longer waits is ignored.

use super::command_dir;
use crate::app::AgentApp;
use crate::conversation::{Role, ToolKind, ToolState};
use crate::permissions::{CallKind, CallReview, Decision, PermissionMode, Verdict, classifier};

impl AgentApp {
    /// Decides whether a waiting shell command or patch runs without asking.
    pub(super) fn review_tool(&mut self, call_id: &str) {
        let Some(chat_id) = self.streaming.clone() else {
            return;
        };
        let folder = self.workdir_for(Some(&chat_id));
        let Some(run) = self
            .streaming_reply()
            .and_then(|reply| reply.tool_mut(call_id))
            .filter(|run| run.state == ToolState::Pending && !run.auto_check.checking())
            .cloned()
        else {
            return;
        };
        let (kind, call) = match run.kind {
            ToolKind::Shell => (CallKind::Shell, run.command.clone()),
            ToolKind::Patch => (CallKind::Patch, run.command.clone()),
            // MCP tools always go to the classifier, with their arguments.
            ToolKind::Mcp => (CallKind::Tool, run.arguments.clone()),
            // Typing into a command goes to the classifier with that command.
            ToolKind::Input => (
                CallKind::Tool,
                self.input_for_review(&chat_id, &run.arguments),
            ),
            // Mouse and keyboard actions go to the classifier as described.
            ToolKind::Computer => (CallKind::Tool, run.arguments.clone()),
            ToolKind::Read | ToolKind::Plan | ToolKind::Ask | ToolKind::Agent | ToolKind::Task => {
                return;
            }
        };
        let review = CallReview {
            kind,
            tool: run.name.clone(),
            call,
            workdir: command_dir(&run, &folder),
            folder,
            user_messages: self.recent_user_messages(&chat_id),
        };
        self.check_call(call_id, review);
    }

    /// Applies the local rules to `review`, then asks the classifier if they
    /// don't decide. Other tools (like MCP tools) can call this with their own
    /// `CallKind::Tool` description.
    pub(in crate::app) fn check_call(&mut self, call_id: &str, review: CallReview) {
        match review.check_locally() {
            Verdict::Allow(reason) => self.run_auto_approved(call_id, reason),
            Verdict::Ask(reason) => self.keep_waiting(call_id, reason),
            Verdict::Classify => self.classify(call_id, &review),
        }
    }

    /// Checks every call already waiting, as when switching to Auto mode.
    pub(super) fn review_waiting_tools(&mut self) {
        let waiting: Vec<String> = self
            .streaming_reply()
            .map(|reply| {
                reply
                    .tools()
                    .filter(|run| run.state == ToolState::Pending)
                    .map(|run| run.call_id.clone())
                    .collect()
            })
            .unwrap_or_default();
        for call_id in waiting {
            self.review_tool(&call_id);
        }
    }

    fn classify(&mut self, call_id: &str, review: &CallReview) {
        let request = match self.classifier_model() {
            Some(model) => classifier::request(model, review),
            None => Err("No model is available to check it.".into()),
        };
        match request {
            Ok(request) => {
                let Some(operation) = self.turn.operation(call_id) else {
                    return;
                };
                let task = self.backend.review_call(operation, request);
                self.update_tool(call_id, |run| run.auto_check.task = Some(task));
            }
            Err(reason) => self.keep_waiting(call_id, reason),
        }
    }

    /// Applies the classifier's answer, if the call still waits for it.
    pub(in crate::app) fn on_reviewed(
        &mut self,
        task: u64,
        call_id: &str,
        result: Result<Decision, String>,
    ) {
        let auto = self.permission_mode == PermissionMode::Auto;
        let mut current = false;
        self.update_tool(call_id, |run| {
            if run.auto_check.task == Some(task) {
                run.auto_check.task = None;
                current = auto && run.state == ToolState::Pending;
            }
        });
        if !current {
            return; // Stale: answered, stopped, or no longer in Auto mode.
        }
        match result {
            Ok(Decision {
                allow: true,
                reason,
            }) => self.run_auto_approved(call_id, reason),
            Ok(Decision { reason, .. }) => self.keep_waiting(call_id, reason),
            Err(error) => {
                self.keep_waiting(call_id, format!("Couldn't check it automatically. {error}"))
            }
        }
    }

    fn run_auto_approved(&mut self, call_id: &str, reason: String) {
        self.update_tool(call_id, |run| {
            if run.state == ToolState::Pending {
                run.auto_check.reason = Some(reason);
            }
        });
        self.run_tool(call_id, true);
    }

    /// Leaves the call for the user, showing why.
    fn keep_waiting(&mut self, call_id: &str, reason: String) {
        self.update_tool(call_id, |run| {
            if run.state == ToolState::Pending {
                run.auto_check.reason = Some(reason);
            }
        });
    }

    /// The model checks run on: the one chosen in Settings, else a small one.
    pub(super) fn classifier_model(&self) -> Option<&crate::codex::ModelInfo> {
        let crate::app::state::ModelsState::Ready(models) = &self.models else {
            return None;
        };
        classifier::pick_model(
            models,
            self.settings.classifier_model.as_deref(),
            &self.settings.model,
        )
    }

    /// The chat's latest user messages, oldest first, for what the user asked for.
    pub(super) fn recent_user_messages(&self, chat_id: &str) -> Vec<String> {
        let Some(chat) = self.chats.get(chat_id) else {
            return Vec::new();
        };
        let mut messages: Vec<String> = chat
            .conversation
            .messages()
            .iter()
            .rev()
            .filter(|m| m.role == Role::User && !m.notice)
            .map(|m| m.text())
            .filter(|text| !text.trim().is_empty())
            .take(classifier::USER_MESSAGES)
            .collect();
        messages.reverse();
        messages
    }
}
