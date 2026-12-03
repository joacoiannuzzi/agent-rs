//! The agent loop. A user turn is a series of model rounds: each round streams a
//! reply that may call tools; once every call has a result (run, denied or
//! invalid), the results go back to the model in the next round. The turn ends
//! when a round calls no tools.

use serde_json::Value;

use super::AgentApp;
use crate::codex::{ChatRequest, StreamEvent, TitleRequest, conversation_input};
use crate::conversation::{Message, Part, Status, ToolRun, ToolState};
use crate::tools;
use crate::tools::shell::{self, ShellCall, ShellOutput};

/// Model rounds allowed in one turn before it is cut short.
const MAX_TOOL_ROUNDS: usize = 50;

const DENIED: &str = "The user declined to run this command.";

impl AgentApp {
    pub(super) fn send(&mut self, text: String) {
        let text = text.trim().to_owned();
        if text.is_empty() || self.current_model().is_none() || self.is_current_streaming() {
            return;
        }
        // One turn runs at a time: sending here stops a turn in another chat.
        self.stop_turn();

        let id = match &self.current {
            Some(id) if self.chats.get(id).is_some() => id.clone(),
            _ => self.chats.create(&text),
        };
        let Some(chat) = self.chats.get_mut(&id) else {
            return;
        };
        chat.conversation.push_user(text);
        chat.conversation.start_reply();
        self.chats.touch(&id);
        self.persist(&id);

        self.current = Some(id.clone());
        self.streaming = Some(id.clone());
        self.rounds = 0;
        self.request_round(&id);
    }

    /// Stops the turn in progress, if any.
    pub(super) fn stop_turn(&mut self) {
        if self.streaming.is_some() {
            self.backend.stop_chat();
            self.finish_stream(Status::Stopped);
        }
    }

    pub(super) fn on_stream_event(&mut self, event: StreamEvent) {
        match event {
            StreamEvent::Text(delta) => {
                if let Some(reply) = self.streaming_reply() {
                    reply.push_text(&delta);
                }
            }
            StreamEvent::Reasoning(delta) => {
                if let Some(reply) = self.streaming_reply() {
                    reply.push_reasoning(&delta);
                }
            }
            StreamEvent::Item(item) => {
                let mut pending = None;
                if let Some(reply) = self.streaming_reply() {
                    if let Some(run) = tool_run_from(&item) {
                        if run.state == ToolState::Pending {
                            pending = Some(run.call_id.clone());
                        }
                        reply.parts.push(Part::Tool(run));
                    }
                    reply.items.push(item);
                }
                if let Some(call_id) = pending
                    && self.bypass_permissions
                {
                    self.run_tool(&call_id, true);
                }
            }
            StreamEvent::Completed => {
                self.backend.finish_chat();
                self.advance_turn();
            }
            StreamEvent::Incomplete(reason) => {
                self.backend.finish_chat();
                self.finish_stream(Status::Incomplete(reason));
            }
        }
    }

    pub(super) fn on_stream_failed(&mut self, error: String) {
        self.backend.finish_chat();
        self.finish_stream(Status::Failed(error));
    }

    pub(super) fn approve_tool(&mut self, call_id: &str) {
        self.run_tool(call_id, false);
    }

    /// Turns bypass mode on or off. Turning it on also runs commands that are
    /// already waiting for approval.
    pub(super) fn set_bypass_permissions(&mut self, on: bool) {
        self.bypass_permissions = on;
        if !on {
            return;
        }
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
            self.run_tool(&call_id, true);
        }
    }

    /// Starts a pending command; `auto` marks it as run without asking.
    fn run_tool(&mut self, call_id: &str, auto: bool) {
        let mut call = None;
        self.update_tool(call_id, |run| {
            if run.state == ToolState::Pending {
                // Pending calls were parsed when they arrived, so this succeeds.
                call = ShellCall::parse(&run.arguments).ok();
                run.state = ToolState::Running;
                run.auto_approved = auto;
            }
        });
        if let Some(call) = call {
            self.backend
                .run_shell(call_id.to_owned(), call, self.workdir.clone());
        }
    }

    pub(super) fn deny_tool(&mut self, call_id: &str) {
        self.update_tool(call_id, |run| {
            if run.state == ToolState::Pending {
                run.state = ToolState::Denied;
                run.result = Some(DENIED.to_owned());
            }
        });
        self.advance_turn();
    }

    pub(super) fn on_tool_finished(&mut self, call_id: &str, output: ShellOutput) {
        self.update_tool(call_id, |run| {
            if run.state == ToolState::Running {
                run.state = ToolState::Finished;
                run.output = output.for_display();
                run.exit_code = output.exit_code;
                run.result = Some(output.for_model());
            }
        });
        self.advance_turn();
    }

    /// Moves the turn forward once the current round has streamed and every
    /// tool call in it has a result.
    fn advance_turn(&mut self) {
        if self.backend.is_chatting() {
            return; // The round is still streaming; `Completed` comes back here.
        }
        let Some(id) = self.streaming.clone() else {
            return;
        };
        let Some(reply) = self.streaming_reply() else {
            return;
        };
        if reply.has_open_tools() {
            self.persist(&id); // Waiting on the user or a running command.
            return;
        }
        if reply.answer_tools() == 0 {
            self.finish_stream(Status::Done);
            self.request_title(&id);
            return;
        }
        self.rounds += 1;
        if self.rounds >= MAX_TOOL_ROUNDS {
            self.finish_stream(Status::Incomplete(format!(
                "it reached {MAX_TOOL_ROUNDS} rounds of tool calls"
            )));
            return;
        }
        self.persist(&id);
        self.request_round(&id);
    }

    fn request_round(&mut self, chat_id: &str) {
        let Some(model) = self.current_model().map(|m| m.slug.clone()) else {
            self.finish_stream(Status::Failed("Choose a model to continue.".into()));
            return;
        };
        let Some(chat) = self.chats.get(chat_id) else {
            return;
        };
        let request = ChatRequest {
            model,
            effort: self.settings.effort.clone(),
            input: conversation_input(&chat.conversation),
            tools: tools::specs(),
            environment: self.environment(),
        };
        self.backend.send_chat(request);
    }

    /// Asks the model to title a chat after its first full exchange, once per chat.
    fn request_title(&mut self, chat_id: &str) {
        let Some(model) = self.current_model() else {
            return;
        };
        let (slug, effort) = (model.slug.clone(), model.lightest_effort());
        let Some(chat) = self.chats.get_mut(chat_id) else {
            return;
        };
        if chat.auto_titled {
            return;
        }
        let Some((user_message, reply)) = chat.first_exchange() else {
            return;
        };
        chat.auto_titled = true;
        let request = TitleRequest {
            model: slug,
            effort,
            user_message,
            reply,
        };
        self.backend.generate_title(chat_id.to_owned(), request);
    }

    /// Ends the turn in progress with `status` and saves its chat.
    pub(super) fn finish_stream(&mut self, status: Status) {
        let Some(id) = self.streaming.take() else {
            return;
        };
        if let Some(chat) = self.chats.get_mut(&id) {
            chat.conversation.finish_reply(status);
            self.persist(&id);
        }
    }

    fn streaming_reply(&mut self) -> Option<&mut Message> {
        let id = self.streaming.as_deref()?;
        self.chats.get_mut(id)?.conversation.streaming_reply()
    }

    fn update_tool(&mut self, call_id: &str, update: impl FnOnce(&mut ToolRun)) {
        if let Some(run) = self.streaming_reply().and_then(|r| r.tool_mut(call_id)) {
            update(run);
        }
    }

    /// Facts about this machine for the system prompt.
    fn environment(&self) -> String {
        let approval = if self.bypass_permissions {
            "off. Commands run as soon as you call the tool, without the user seeing them first, \
so be careful with anything that changes files or settings"
        } else {
            "on. The user sees each command and approves it before it runs"
        };
        format!(
            "Environment:\n- Operating system: {}\n- Shell: {}\n- Default working directory: {}\n\
- Command approval: {approval}.",
            std::env::consts::OS,
            shell::shell_name(),
            self.workdir.display()
        )
    }
}

/// A tool run for a `function_call` output item; other items give `None`.
/// Calls that can't run are marked invalid with an error for the model.
fn tool_run_from(item: &Value) -> Option<ToolRun> {
    if item["type"] != "function_call" {
        return None;
    }
    let name = item["name"].as_str().unwrap_or_default().to_owned();
    let arguments = item["arguments"].as_str().unwrap_or("{}").to_owned();
    let mut run = ToolRun {
        call_id: item["call_id"].as_str()?.to_owned(),
        name: name.clone(),
        arguments: arguments.clone(),
        command: String::new(),
        workdir: None,
        state: ToolState::Pending,
        output: String::new(),
        exit_code: None,
        result: None,
        auto_approved: false,
    };
    let invalid = |run: &mut ToolRun, command: String, error: String| {
        run.command = command;
        run.state = ToolState::Invalid;
        run.output = error.clone();
        run.result = Some(error);
    };
    if name != shell::NAME {
        let error = format!(
            "Unknown tool `{name}`. The available tool is `{}`.",
            shell::NAME
        );
        invalid(&mut run, name, error);
        return Some(run);
    }
    match ShellCall::parse(&arguments) {
        Ok(call) => {
            run.command = call.cmd;
            run.workdir = call.workdir;
        }
        Err(error) => invalid(&mut run, arguments, error),
    }
    Some(run)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_tool_calls_from_items() {
        let item = json!({"type": "function_call", "call_id": "c1", "name": "exec_command",
                          "arguments": "{\"cmd\":\"ls\",\"workdir\":\"/tmp\"}"});
        let run = tool_run_from(&item).unwrap();
        assert_eq!(
            (run.command.as_str(), run.state),
            ("ls", ToolState::Pending)
        );
        assert_eq!(run.workdir.as_deref(), Some("/tmp"));

        let unknown = json!({"type": "function_call", "call_id": "c2", "name": "apply_patch", "arguments": "{}"});
        let run = tool_run_from(&unknown).unwrap();
        assert_eq!(run.state, ToolState::Invalid);
        assert!(run.result.unwrap().contains("exec_command"));

        let message = json!({"type": "message", "role": "assistant", "content": []});
        assert!(tool_run_from(&message).is_none());
    }
}
