//! The agent loop. A user turn is a series of model rounds: each round streams a
//! reply that may call tools; once every call has a result (run, denied or
//! invalid), the results go back to the model in the next round. The turn ends
//! when a round calls no tools, unless the user sent messages meanwhile: those
//! join the turn between rounds and it goes on (see `steer`).

mod auto;
mod events;
mod hooks;
pub(in crate::app) mod saved;
mod steer;
mod tasks;

pub(super) use steer::{Queued, SteerQueue};
pub(super) use tasks::TaskWait;

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::AgentApp;
use super::views::chat::Reconnecting;
use crate::attachment::Attachment;
use crate::codex::{ChatRequest, StreamEvent, TitleRequest, conversation_input};
use crate::conversation::{
    Conversation, Message, Part, Status, ToolKind, ToolRun, ToolState, WebSearch,
};
use crate::mcp::McpOutput;
use crate::permissions::PermissionMode;
use crate::skills;
use crate::tools;
use crate::tools::computer;
use crate::tools::files::{self, FileCall, FileOutput};
use crate::tools::patch::{self, PatchOutput};
use crate::tools::shell::{self, ShellCall, ShellOutput};
use crate::tools::tasks as task_tools;
use crate::tools::ui;
use crate::turn::Advance;

/// Model rounds a turn runs before it pauses for the user to let it continue.
const MAX_TOOL_ROUNDS: usize = 50;

const DENIED_COMMAND: &str = "The user declined to run this command.";
const DENIED_PATCH: &str = "The user declined to apply this patch.";
const DENIED_MCP: &str = "The user declined to run this tool.";
const DENIED_INPUT: &str = "The user declined to send this input.";
const DENIED_COMPUTER: &str = "The user declined this computer action.";
const COMPUTER_OFF: &str = "Computer use is off. The user can turn it on in Settings.";

impl AgentApp {
    pub(super) fn send(&mut self, text: String) {
        self.send_with_attachments(text, Vec::new());
    }

    /// Sends a message in the open chat. While a turn runs there, the
    /// message waits to steer it at its next step instead.
    pub(super) fn send_with_attachments(&mut self, text: String, attachments: Vec<Attachment>) {
        let typed = (text.clone(), attachments.clone());
        let (text, attachments) = self.expand_skill_command(text, attachments);
        let text = text.trim().to_owned();
        // An answer to a waiting question keeps its `@path`s as plain text:
        // attaching them would stop the turn and cancel the question.
        if self.answer_with_message(&text, &attachments) {
            return;
        }
        if (text.is_empty() && attachments.is_empty()) || self.current_model().is_none() {
            return;
        }
        let attachments = self.attach_mentioned_files(&text, attachments);
        if self.is_current_streaming() {
            let (typed, typed_files) = typed;
            // Taken in when the round streaming now, or the tool calls, hooks
            // or summary the turn waits on, are done: each moves the turn on.
            self.queue_message(typed.trim().to_owned(), typed_files, text, attachments);
            return;
        }
        // One turn runs at a time: sending here stops a turn in another chat.
        self.stop_turn();
        self.hint.clear();

        // Whether this send makes the chat, so a blocking hook may remove it again.
        let created = !matches!(&self.current, Some(id) if self.chats.get(id).is_some());
        let id = match &self.current {
            Some(id) if self.chats.get(id).is_some() => id.clone(),
            _ => self.create_chat(match attachments.first() {
                Some(file) if text.is_empty() => &file.name,
                _ => &text,
            }),
        };
        self.add_task_news(&id);
        let Some(chat) = self.chats.get_mut(&id) else {
            return;
        };
        let prompt = text.clone();
        chat.conversation.push_user_with(text, attachments);
        chat.conversation.start_reply();
        self.chats.touch(&id);
        self.persist(&id);

        self.current = Some(id.clone());
        self.begin_turn(&id);
        // Edits to hooks.json apply from the next message.
        self.hooks.refresh();
        if self.start_prompt_hooks(&id, &prompt, created) {
            return; // The turn goes on once they're done.
        }
        if !self.compact_before_send(&id) {
            self.request_round(&id);
        }
    }

    /// Starts a chat in the folder picked for it, or the default for new chats.
    fn create_chat(&mut self, first_message: &str) -> String {
        let id = self.chats.create(first_message);
        let dir = self
            .new_chat_workdir
            .take()
            .or_else(|| self.settings.default_workdir.clone());
        if let Some(chat) = self.chats.get_mut(&id) {
            chat.workdir = dir;
        }
        id
    }

    /// Stops the turn in progress, if any.
    pub(super) fn stop_turn(&mut self) {
        if self.streaming.is_some() {
            self.finish_stream(Status::Stopped);
        }
    }

    /// Begins a distinct lifecycle, even when continuing or regenerating a chat.
    pub(super) fn begin_turn(&mut self, chat_id: &str) {
        self.turn.begin(chat_id.to_owned());
        self.streaming = Some(chat_id.to_owned());
    }

    pub(super) fn on_stream_event(&mut self, event: StreamEvent) {
        self.reconnecting = None;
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
            StreamEvent::ItemStarted(item) => {
                if let Some(reply) = self.streaming_reply()
                    && let Some(search) = WebSearch::from_item(&item)
                {
                    reply.update_search(search);
                }
            }
            StreamEvent::Item(item) => {
                let mut run = tool_run_from(&item).map(|run| self.check_mcp_call(run));
                // The user's PreToolUse hooks see a call before anything else does.
                let hooked = run
                    .as_mut()
                    .filter(|run| self.needs_pre_tool_hooks(run))
                    .map(|run| {
                        run.state = ToolState::HookCheck;
                        run.clone()
                    });
                let mut pending = None;
                let mut ui_call = None;
                if let Some(reply) = self.streaming_reply() {
                    if let Some(search) = WebSearch::from_item(&item) {
                        reply.update_search(search);
                    }
                    if let Some(run) = run {
                        if run.state == ToolState::Pending {
                            pending = Some(run.call_id.clone());
                        }
                        if matches!(run.kind, ToolKind::Plan | ToolKind::Ask) {
                            ui_call = Some(run.clone());
                        }
                        reply.parts.push(Part::Tool(run));
                    }
                    reply.items.push(item);
                }
                if let Some(run) = ui_call {
                    self.open_ui_tool(&run);
                }
                if let Some(run) = hooked {
                    self.start_pre_tool_hooks(&run);
                }
                if let Some(call_id) = pending {
                    self.route_call(&call_id);
                }
            }
            StreamEvent::Usage(usage) => self.on_usage(usage),
            StreamEvent::Completed => {
                self.backend.finish_chat();
                self.turn.complete_round();
                self.advance_turn();
            }
            StreamEvent::Incomplete(reason) => {
                self.finish_stream(Status::Incomplete(reason));
            }
            StreamEvent::Retrying {
                attempt,
                of,
                reason,
            } => {
                self.reconnecting = Some(Reconnecting {
                    attempt,
                    of,
                    reason,
                })
            }
        }
    }

    /// Decides whether a call waiting for approval runs now, is checked by
    /// Auto mode, or waits for the user.
    fn route_call(&mut self, call_id: &str) {
        let Some((kind, name, arguments)) = self
            .streaming_reply()
            .and_then(|reply| reply.tool_mut(call_id))
            .filter(|run| run.state == ToolState::Pending)
            .map(|run| (run.kind, run.name.clone(), run.arguments.clone()))
        else {
            return;
        };
        let mcp_read_only = kind == ToolKind::Mcp && self.backend.mcp().is_read_only(&name);
        let only_looks = kind == ToolKind::Computer
            && computer::Action::parse(&arguments).is_ok_and(|a| a.only_looks());
        match kind {
            // Reading never needs approval, nor do MCP tools that say they
            // only read. Sub-agents get their own calls checked, and
            // reading or stopping tasks changes nothing the model didn't start.
            ToolKind::Read | ToolKind::Agent | ToolKind::Task => self.run_tool(call_id, false),
            ToolKind::Mcp if mcp_read_only => self.run_tool(call_id, false),
            // Screenshots and waits only look; computer use was turned on to allow them.
            ToolKind::Computer if only_looks => self.run_tool(call_id, false),
            _ if self.permission_mode == PermissionMode::Bypass => self.run_tool(call_id, true),
            _ => {
                if matches!(
                    kind,
                    ToolKind::Shell | ToolKind::Mcp | ToolKind::Input | ToolKind::Computer
                ) {
                    self.run_allowed_tools();
                }
                if self.permission_mode == PermissionMode::Auto {
                    self.review_tool(call_id);
                }
            }
        }
    }

    pub(super) fn on_stream_failed(&mut self, error: String) {
        self.finish_stream(Status::Failed(error));
    }

    /// Runs a waiting call. Approving a computer action approves the mouse and
    /// keyboard for the rest of the chat: asking before every click makes the
    /// tool unusable, and Stop ends it at any time.
    pub(super) fn approve_tool(&mut self, call_id: &str) {
        let computer = self
            .streaming_reply()
            .and_then(|reply| reply.tool_mut(call_id))
            .is_some_and(|run| run.kind == ToolKind::Computer);
        if computer {
            self.always_allow_tool(call_id);
        } else {
            self.run_tool(call_id, false);
        }
    }

    /// Runs a waiting shell command, and from now on runs the same command in
    /// the same folder without asking, for the rest of the chat. An MCP tool is
    /// allowed by name, whatever its arguments, as is computer use; typing into
    /// an interactive command is allowed for as long as it runs. Patches are
    /// never allowed this way.
    pub(super) fn always_allow_tool(&mut self, call_id: &str) {
        let Some(id) = self.streaming.clone() else {
            return;
        };
        let dir = self.workdir_for(Some(&id));
        let Some((kind, name, command, command_dir)) = self
            .streaming_reply()
            .and_then(|reply| reply.tool_mut(call_id))
            .filter(|run| {
                matches!(
                    run.kind,
                    ToolKind::Shell | ToolKind::Mcp | ToolKind::Input | ToolKind::Computer
                ) && run.state == ToolState::Pending
            })
            .map(|run| {
                let dir = command_dir(run, &dir);
                (run.kind, run.name.clone(), run.command.clone(), dir)
            })
        else {
            return;
        };
        let arguments = self
            .streaming_reply()
            .and_then(|reply| reply.tool_mut(call_id))
            .map(|run| run.arguments.clone())
            .unwrap_or_default();
        if kind == ToolKind::Input {
            self.allow_input(&id, &arguments);
        } else if let Some(chat) = self.chats.get_mut(&id) {
            match kind {
                ToolKind::Mcp | ToolKind::Computer => chat.allow_tool(&name),
                _ => chat.allow(&command, &command_dir),
            }
        }
        self.persist(&id);
        self.run_tool(call_id, false);
        // Identical commands already waiting in this round run too.
        self.run_allowed_tools();
    }

    /// Runs the waiting shell commands, MCP tools and computer actions that
    /// the chat always allows or a saved rule covers.
    fn run_allowed_tools(&mut self) {
        self.run_saved_rule_tools();
        let Some(id) = self.streaming.clone() else {
            return;
        };
        let dir = self.workdir_for(Some(&id));
        let waiting: Vec<ToolRun> = self
            .streaming_reply()
            .map(|reply| {
                reply
                    .tools()
                    .filter(|run| {
                        matches!(
                            run.kind,
                            ToolKind::Shell | ToolKind::Mcp | ToolKind::Input | ToolKind::Computer
                        ) && run.state == ToolState::Pending
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let Some(chat) = self.chats.get(&id) else {
            return;
        };
        let allowed: Vec<String> = waiting
            .into_iter()
            .filter(|run| match run.kind {
                ToolKind::Mcp | ToolKind::Computer => chat.allows_tool(&run.name),
                ToolKind::Input => self.input_allowed(&id, &run.arguments),
                _ => chat.allows(&run.command, &command_dir(run, &dir)),
            })
            .map(|run| run.call_id)
            .collect();
        for call_id in allowed {
            self.run_tool(&call_id, true);
        }
    }

    /// Switches the permission mode. Calls already waiting for approval run
    /// when switching to Bypass, and get checked when switching to Auto.
    pub(super) fn set_permission_mode(&mut self, mode: PermissionMode) {
        self.permission_mode = mode;
        *self
            .shared_mode
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = mode;
        match mode {
            PermissionMode::Ask => return,
            PermissionMode::Auto => return self.review_waiting_tools(),
            PermissionMode::Bypass => {}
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

    /// Starts a pending tool call; `auto` marks it as run without asking.
    fn run_tool(&mut self, call_id: &str, auto: bool) {
        let Some(operation) = self.turn.operation(call_id) else {
            return;
        };
        let mut job = None;
        self.update_tool(call_id, |run| {
            if run.state == ToolState::Pending {
                job = Some(run.clone());
                run.state = ToolState::Running;
                run.auto_approved = auto;
            }
        });
        let Some(run) = job else {
            return;
        };
        // The chat's folder as it is now: a change mid-chat applies from the next call.
        let workdir = self.workdir_for(self.streaming.as_deref());
        match run.kind {
            // Pending calls were checked when they arrived, so parsing succeeds.
            ToolKind::Shell => match ShellCall::parse(&run.arguments) {
                Ok(call) if call.tty => self.start_interactive_shell(call_id, call, &workdir),
                Ok(call) if call.run_in_background => {
                    self.start_background_shell(call_id, call, &workdir)
                }
                Ok(call) => self.backend.run_shell(operation, call, workdir),
                Err(error) => self.on_tool_finished(call_id, ShellOutput::error(error)),
            },
            ToolKind::Patch => {
                let dir = command_dir(&run, &workdir);
                self.backend.run_patch(operation, run.command, dir);
            }
            ToolKind::Read if run.name == skills::tool::NAME => {
                self.run_load_skill(operation, &run.arguments)
            }
            ToolKind::Read => match FileCall::parse(&run.name, &run.arguments) {
                Ok(call) => self.backend.run_file_tool(operation, call, workdir),
                Err(text) => self.on_file_tool_finished(call_id, FileOutput::error(text)),
            },
            // Interface tools never wait for approval: `ui::open` set them up.
            ToolKind::Plan | ToolKind::Ask => {}
            ToolKind::Agent => self.spawn_agent(call_id, &run.arguments, &workdir),
            ToolKind::Task | ToolKind::Input => {
                self.run_task_tool(call_id, &run.name, &run.arguments)
            }
            ToolKind::Computer if !self.settings.computer_use => {
                self.on_file_tool_finished(call_id, FileOutput::error(COMPUTER_OFF.into()))
            }
            // Pending calls were checked when they arrived, so parsing succeeds.
            ToolKind::Computer => match computer::Action::parse(&run.arguments) {
                Ok(action) => self.backend.run_computer(operation, action),
                Err(text) => self.on_file_tool_finished(call_id, FileOutput::error(text)),
            },
            ToolKind::Mcp => {
                let started = self
                    .backend
                    .run_mcp_tool(operation, &run.name, &run.arguments);
                if let Err(error) = started {
                    self.on_mcp_tool_finished(call_id, McpOutput::error(error));
                }
            }
        }
    }

    pub(super) fn deny_tool(&mut self, call_id: &str) {
        self.update_tool(call_id, |run| {
            if run.state == ToolState::Pending {
                run.state = ToolState::Denied;
                let reason = match run.kind {
                    ToolKind::Patch => DENIED_PATCH,
                    ToolKind::Mcp => DENIED_MCP,
                    ToolKind::Input => DENIED_INPUT,
                    ToolKind::Computer => DENIED_COMPUTER,
                    _ => DENIED_COMMAND,
                };
                run.result = Some(reason.to_owned());
            }
        });
        self.advance_turn();
    }

    /// Adds output from a running command to its card.
    pub(super) fn on_tool_output(&mut self, call_id: &str, chunk: &str) {
        self.update_tool(call_id, |run| {
            if run.state == ToolState::Running {
                shell::append_live_output(&mut run.output, chunk);
            }
        });
    }

    pub(super) fn on_tool_finished(&mut self, call_id: &str, output: ShellOutput) {
        self.finish_tool(call_id, |run| {
            // A command that timed out keeps what it printed before it was stopped.
            run.output = if output.timed_out && !run.output.is_empty() {
                format!("{}\n\n{}", run.output.trim_end(), output.for_display())
            } else {
                output.for_display()
            };
            run.exit_code = output.exit_code;
            run.result = Some(output.for_model());
        });
    }

    pub(super) fn on_patch_finished(&mut self, call_id: &str, output: PatchOutput) {
        self.finish_tool(call_id, |run| {
            run.exit_code = Some(if output.success { 0 } else { 1 });
            run.result = Some(output.for_model());
            run.output = output.summary;
        });
    }

    pub(super) fn on_file_tool_finished(&mut self, call_id: &str, output: FileOutput) {
        // A new screenshot replaces the oldest kept one before the turn goes on,
        // so the context holds only the latest few.
        let screenshot = output.image.is_some()
            && self
                .streaming_reply()
                .and_then(|reply| reply.tool_mut(call_id))
                .is_some_and(|run| run.kind == ToolKind::Computer);
        if screenshot
            && let Some(id) = self.streaming.clone()
            && let Some(chat) = self.chats.get_mut(&id)
        {
            chat.conversation
                .drop_older_images(computer::NAME, computer::KEEP_SCREENSHOTS - 1);
        }
        self.finish_tool(call_id, |run| {
            run.exit_code = Some(if output.ok { 0 } else { 1 });
            run.result = Some(output.for_model());
            run.output = output.for_display();
            run.image = output.image.clone().map(Box::new);
        });
    }

    pub(super) fn on_mcp_tool_finished(&mut self, call_id: &str, output: McpOutput) {
        self.finish_tool(call_id, |run| {
            run.exit_code = Some(if output.ok { 0 } else { 1 });
            run.result = Some(output.for_model());
            run.output = output.for_display();
        });
    }

    /// Ends a running call with what `update` records, starts the
    /// PostToolUse hooks that match it, and moves the turn on.
    fn finish_tool(&mut self, call_id: &str, update: impl FnOnce(&mut ToolRun)) {
        let mut finished = None;
        self.update_tool(call_id, |run| {
            if run.state == ToolState::Running {
                run.state = ToolState::Finished;
                update(run);
                finished = Some(run.clone());
            }
        });
        let Some(run) = finished else {
            return; // A duplicate or stale completion cannot advance another turn.
        };
        self.start_post_tool_hooks(&run);
        self.advance_turn();
    }

    /// Moves the turn forward once the current round has streamed and every
    /// tool call in it has a result.
    pub(super) fn advance_turn(&mut self) {
        if self.backend.is_chatting() {
            return; // The round is still streaming; `Completed` comes back here.
        }
        let Some(id) = self.streaming.clone() else {
            return;
        };
        let hooks_busy = self.hooks_busy();
        let Some(reply) = self.streaming_reply() else {
            return;
        };
        let waiting = reply.has_open_tools() || hooks_busy;
        let answered = if waiting { 0 } else { reply.answer_tools() };
        // Messages the user sent meanwhile join the turn now, whether it
        // would have gone on or ended.
        if !waiting && self.steer_turn(&id) {
            return;
        }
        let advance = self.turn.advance(waiting, answered, MAX_TOOL_ROUNDS);
        if advance == Advance::Wait {
            // Waiting on the user, a running command or the user's hooks.
            self.persist(&id);
            return;
        }
        if advance == Advance::Done {
            self.finish_stream(Status::Done);
            self.request_title(&id);
            self.request_hint(&id);
            // Tasks that ended meanwhile get their turn now.
            self.deliver_task_news();
            return;
        }
        if advance == Advance::RoundLimit {
            // The results so far are kept; Continue sends them on.
            self.finish_stream(Status::RoundLimit(MAX_TOOL_ROUNDS));
            return;
        }
        self.persist(&id);
        self.request_round(&id);
    }

    /// Lets the open chat's turn that paused at the round limit go on for
    /// another batch of rounds, sending the results it has so far.
    pub(super) fn continue_turn(&mut self) {
        let Some(id) = self.current.clone() else {
            return;
        };
        if self.current_model().is_none() || self.is_current_streaming() {
            return;
        }
        let paused = self.chats.get(&id).is_some_and(|chat| {
            let last = chat.conversation.messages().last();
            last.is_some_and(|m| matches!(m.status, Status::RoundLimit(_)))
        });
        if !paused {
            return;
        }
        // One turn runs at a time: continuing here stops a turn in another chat.
        self.stop_turn();
        let Some(chat) = self.chats.get_mut(&id) else {
            return;
        };
        chat.conversation.resume_reply();
        self.persist(&id);
        self.hint.clear();
        self.begin_turn(&id);
        if !self.compact_before_send(&id) {
            self.request_round(&id);
        }
    }

    pub(super) fn request_round(&mut self, chat_id: &str) {
        let Some(chat) = self.chats.get(chat_id) else {
            return;
        };
        let Some(request) = self.chat_request(Some(chat_id), &chat.conversation) else {
            self.finish_stream(Status::Failed("Choose a model to continue.".into()));
            return;
        };
        let Some(turn) = self.turn.active().cloned() else {
            return;
        };
        self.turn.start_round();
        self.backend.send_chat(turn, request);
    }

    /// The request a model round in this chat sends now (`chat_id` is `None`
    /// for a new chat); `None` until a model is chosen. The context panel
    /// measures the same request.
    pub(super) fn chat_request(
        &self,
        chat_id: Option<&str>,
        conversation: &Conversation,
    ) -> Option<ChatRequest> {
        let model = self.current_model()?;
        let mut tools = tools::specs(model.freeform_apply_patch, self.settings.computer_use);
        task_tools::offer_models(&mut tools, self.models.list(), &model.slug);
        tools.extend(self.skill_tools());
        tools.extend(self.backend.mcp().specs());
        Some(ChatRequest {
            model: model.slug.clone(),
            effort: self.settings.effort.clone(),
            input: conversation_input(conversation),
            tools,
            parallel_tool_calls: model.parallel_tool_calls,
            environment: self.environment(&self.workdir_for(chat_id), chat_id),
        })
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
        // Every terminal path cancels foreground work, not only the Stop button.
        // Deliberate background tasks live in a separate backend registry.
        self.backend.stop_chat();
        self.reconnecting = None;
        self.streaming = None;
        let Some(owner) = self.turn.finish() else {
            return;
        };
        let id = owner.chat_id;
        self.end_turn_tasks(&id);
        self.end_turn_hooks(&id, &status);
        if let Some(chat) = self.chats.get_mut(&id) {
            chat.conversation.finish_reply(status);
            self.persist(&id);
        }
        // Messages that didn't make it into the turn go back to the user.
        self.return_queued(&id);
    }

    pub(super) fn streaming_reply(&mut self) -> Option<&mut Message> {
        let id = self.streaming.as_deref()?;
        self.chats.get_mut(id)?.conversation.streaming_reply()
    }

    fn update_tool(&mut self, call_id: &str, update: impl FnOnce(&mut ToolRun)) {
        if let Some(run) = self.streaming_reply().and_then(|r| r.tool_mut(call_id)) {
            update(run);
        }
    }

    /// Facts about this machine for the system prompt; `workdir` is the chat's folder.
    fn environment(&self, workdir: &Path, chat_id: Option<&str>) -> String {
        let approval = self.permission_mode.environment_note();
        let mut text = format!(
            "Environment:\n- Operating system: {}\n- Shell: {}\n- Default working directory: {} \
(the folder the user chose for this chat; commands and relative paths start here)\n\
- Command approval: {approval}.\n- `read_files`, `list_dir` and `grep_files` only read and never need \
approval; prefer them over shell commands for looking at files.\n{}\n{}",
            std::env::consts::OS,
            shell::shell_name(),
            workdir.display(),
            ui::GUIDANCE,
            task_tools::GUIDANCE,
        );
        if self.settings.computer_use {
            text.push('\n');
            text.push_str(computer::GUIDANCE);
        }
        if let Some(note) = chat_id.and_then(|id| self.tasks.environment_note(id)) {
            text.push('\n');
            text.push_str(&note);
        }
        if let Some(note) = self.backend.mcp().environment_note() {
            text.push('\n');
            text.push_str(&note);
        }
        text + &self.skills_environment() + &self.project_docs_section(workdir)
    }
}

/// Where a shell command or patch runs: its own `workdir`, relative to the chat's folder.
fn command_dir(run: &ToolRun, chat_dir: &Path) -> PathBuf {
    shell::resolve_dir(run.workdir.as_deref(), chat_dir)
}

/// A tool run for a `function_call` or `custom_tool_call` output item; other
/// items give `None`. Calls that can't run are marked invalid with an error
/// for the model.
fn tool_run_from(item: &Value) -> Option<ToolRun> {
    let crate::tools::call::ParsedCall {
        call_id,
        name,
        arguments,
        custom,
    } = crate::tools::call::ParsedCall::from_item(item)?;
    let mut run = ToolRun {
        call_id,
        kind: if name == patch::NAME {
            ToolKind::Patch
        } else if files::NAMES.contains(&name.as_str()) || name == skills::tool::NAME {
            ToolKind::Read
        } else {
            ui::kind_of(&name).unwrap_or(ToolKind::Shell)
        },
        custom,
        command: String::new(),
        workdir: None,
        state: ToolState::Pending,
        output: String::new(),
        exit_code: None,
        result: None,
        auto_approved: false,
        auto_check: Default::default(),
        task: None,
        image: None,
        name,
        arguments,
    };
    match prepare(&run.name, &run.arguments, custom) {
        Ok((kind, command, workdir)) => {
            run.kind = kind;
            run.command = command;
            run.workdir = workdir;
            ui::open(&mut run);
        }
        Err(error) => {
            run.command = run.arguments.clone();
            run.state = ToolState::Invalid;
            run.output = error.clone();
            run.result = Some(error);
        }
    }
    Some(run)
}

/// Checks a call and works out what it will do: the kind, the command or
/// patch to show, and its directory.
fn prepare(
    name: &str,
    arguments: &str,
    custom: bool,
) -> Result<(ToolKind, String, Option<String>), String> {
    use crate::tools::call::{NormalizedCall, normalize};
    match normalize(name, arguments, custom)? {
        NormalizedCall::Shell(call) => return Ok((ToolKind::Shell, call.cmd, call.workdir)),
        NormalizedCall::Patch { text, workdir } => return Ok((ToolKind::Patch, text, workdir)),
        NormalizedCall::File(call) => return Ok((ToolKind::Read, call.describe(), None)),
        NormalizedCall::Skill(name) => {
            return Ok((ToolKind::Read, skills::tool::describe(&name), None));
        }
        NormalizedCall::Mcp => return Ok((ToolKind::Mcp, name.to_owned(), None)),
        NormalizedCall::Other => {}
    }
    match (name, custom) {
        (name, false) if ui::NAMES.contains(&name) => {
            let (kind, line) = ui::prepare(name, arguments)?;
            Ok((kind, line, None))
        }
        (computer::NAME, false) => {
            let action = computer::Action::parse(arguments)?;
            Ok((ToolKind::Computer, action.describe(), None))
        }
        (name, false) if task_tools::NAMES.contains(&name) => {
            let (kind, line) = task_tools::prepare(name, arguments)?;
            Ok((kind, line, None))
        }
        _ => Err(format!(
            "Unknown tool `{name}`. The available tools are `{}`, `{}`, `{}`, `{}`, `{}`.",
            shell::NAME,
            patch::NAME,
            files::NAMES.join("`, `"),
            ui::NAMES.join("`, `"),
            task_tools::NAMES.join("`, `")
        )),
    }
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

        let unknown = json!({"type": "function_call", "call_id": "c2", "name": "delete_everything", "arguments": "{}"});
        let run = tool_run_from(&unknown).unwrap();
        assert_eq!(run.state, ToolState::Invalid);
        assert!(run.result.unwrap().contains("exec_command"));

        let patch = "*** Begin Patch\n*** Delete File: a.txt\n*** End Patch";
        let custom = json!({"type": "custom_tool_call", "call_id": "c3", "name": "apply_patch", "input": patch});
        let run = tool_run_from(&custom).unwrap();
        assert_eq!(
            (run.kind, run.custom, run.state),
            (ToolKind::Patch, true, ToolState::Pending)
        );
        assert_eq!(run.command, patch);

        let bad = json!({"type": "custom_tool_call", "call_id": "c4", "name": "apply_patch", "input": "nope"});
        let run = tool_run_from(&bad).unwrap();
        assert_eq!((run.kind, run.state), (ToolKind::Patch, ToolState::Invalid));
        assert!(run.result.unwrap().starts_with("Invalid patch"));

        let heredoc = json!({"type": "function_call", "call_id": "c5", "name": "exec_command",
            "arguments": json!({"cmd": format!("apply_patch <<'EOF'\n{patch}\nEOF"), "workdir": "src"}).to_string()});
        let run = tool_run_from(&heredoc).unwrap();
        assert_eq!((run.kind, run.custom), (ToolKind::Patch, false));
        assert_eq!(
            (run.command.as_str(), run.workdir.as_deref()),
            (patch, Some("src"))
        );

        let read = json!({"type": "function_call", "call_id": "c6", "name": "read_files",
                          "arguments": "{\"path\":\"src/main.rs\"}"});
        let run = tool_run_from(&read).unwrap();
        assert_eq!(
            (run.kind, run.state, run.command.as_str()),
            (ToolKind::Read, ToolState::Pending, "Read src/main.rs")
        );
        let bad_read = json!({"type": "function_call", "call_id": "c7", "name": "list_dir", "arguments": "{\"nope\":1}"});
        assert_eq!(tool_run_from(&bad_read).unwrap().state, ToolState::Invalid);

        let plan = json!({"type": "function_call", "call_id": "c8", "name": "update_plan",
            "arguments": json!({"plan": [{"step": "a", "status": "in_progress"}]}).to_string()});
        let run = tool_run_from(&plan).unwrap();
        assert_eq!((run.kind, run.state), (ToolKind::Plan, ToolState::Finished));
        assert_eq!(run.result.as_deref(), Some("Plan updated"));
        let ask = json!({"type": "function_call", "call_id": "c9", "name": "ask_user",
            "arguments": json!({"question": "Which?", "options": ["A", "B"]}).to_string()});
        let run = tool_run_from(&ask).unwrap();
        assert_eq!((run.kind, run.state), (ToolKind::Ask, ToolState::Asking));
        let bad_ask = json!({"type": "function_call", "call_id": "c10", "name": "ask_user",
            "arguments": json!({"question": "Which?", "options": ["A"]}).to_string()});
        let run = tool_run_from(&bad_ask).unwrap();
        assert_eq!((run.kind, run.state), (ToolKind::Ask, ToolState::Invalid));

        let message = json!({"type": "message", "role": "assistant", "content": []});
        assert!(tool_run_from(&message).is_none());
    }

    #[test]
    fn reads_computer_calls() {
        let item = json!({"type": "function_call", "call_id": "k1", "name": "computer",
                          "arguments": "{\"action\":\"click\",\"x\":4,\"y\":5}"});
        let run = tool_run_from(&item).unwrap();
        assert_eq!(
            (run.kind, run.state, run.command.as_str()),
            (ToolKind::Computer, ToolState::Pending, "Click at (4, 5)")
        );
        let bad = json!({"type": "function_call", "call_id": "k2", "name": "computer",
                         "arguments": "{\"action\":\"click\"}"});
        let run = tool_run_from(&bad).unwrap();
        assert_eq!(run.state, ToolState::Invalid);
        assert!(run.result.unwrap().contains("x and y"));
    }

    #[test]
    fn reads_load_skill_calls() {
        let item = json!({"type": "function_call", "call_id": "s1", "name": "load_skill",
                          "arguments": "{\"name\":\"pdf\"}"});
        let run = tool_run_from(&item).unwrap();
        assert_eq!(
            (run.kind, run.state, run.command.as_str()),
            (ToolKind::Read, ToolState::Pending, "Load skill pdf")
        );
        let bad = json!({"type": "function_call", "call_id": "s2", "name": "load_skill", "arguments": "{}"});
        let run = tool_run_from(&bad).unwrap();
        assert_eq!((run.kind, run.state), (ToolKind::Read, ToolState::Invalid));
    }

    #[test]
    fn reads_mcp_calls_from_items() {
        let call = json!({"type": "function_call", "call_id": "m1", "name": "mcp__fs__read",
                          "arguments": "{\"path\":\"a.txt\"}"});
        let run = tool_run_from(&call).unwrap();
        assert_eq!(
            (run.kind, run.state, run.custom),
            (ToolKind::Mcp, ToolState::Pending, false)
        );
        assert_eq!(run.name, "mcp__fs__read");

        let bad = json!({"type": "function_call", "call_id": "m2", "name": "mcp__fs__read",
                         "arguments": "[1, 2]"});
        let run = tool_run_from(&bad).unwrap();
        assert_eq!(run.state, ToolState::Invalid);
        assert!(run.result.unwrap().contains("JSON object"));
    }
}
