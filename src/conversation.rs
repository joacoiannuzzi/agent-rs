//! The chat transcript, independent of how it is drawn.

use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::attachment::Attachment;
use crate::codex::Usage;
use crate::permissions::AutoCheck;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    User,
    Assistant,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Status {
    Done,
    /// The turn is in progress: streaming, or waiting on a tool.
    Streaming,
    Stopped,
    /// Ended early; carries the reason.
    Incomplete(String),
    Failed(String),
    /// Paused after this many rounds of tool calls in a row; the user can
    /// let it continue.
    RoundLimit(usize),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ToolState {
    /// Waiting for the user's PreToolUse hooks, before it can run or ask
    /// for approval.
    HookCheck,
    /// Waiting for the user to approve it.
    Pending,
    /// Waiting for the user to answer its question (`ask_user`).
    Asking,
    Running,
    Finished,
    Denied,
    /// Never ran because the turn ended first.
    Cancelled,
    /// The call itself was malformed.
    Invalid,
}

/// What a tool call does when it runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolKind {
    /// Runs `command` in the shell.
    #[default]
    Shell,
    /// Applies the patch in `command`.
    Patch,
    /// Reads files (`read_files`, `list_dir`, `grep_files`, `view_image`);
    /// runs without asking.
    Read,
    /// Updates the task plan shown above the composer (`update_plan`).
    Plan,
    /// Asks the user a question and waits for the answer (`ask_user`).
    Ask,
    /// Calls a tool on an MCP server; `name` is its `mcp__<server>__<tool>`
    /// function and `command` shows the server and tool.
    Mcp,
    /// Hands a task to a sub-agent (`spawn_agent`); `command` is its title.
    Agent,
    /// Reads or stops a background task (`task_output`, `stop_task`, and
    /// `write_stdin` with nothing to type).
    Task,
    /// Types into an interactive command (`write_stdin`); `command` shows the
    /// task and the keys.
    Input,
    /// Looks at the screen or uses the mouse and keyboard (`computer`);
    /// `command` says what it does.
    Computer,
}

/// One tool call the model made, and what came of it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolRun {
    pub call_id: String,
    /// The tool's name, as the model called it.
    pub name: String,
    /// The model's raw arguments: JSON for function calls, text for custom ones.
    pub arguments: String,
    #[serde(default)]
    pub kind: ToolKind,
    /// A custom (freeform) tool call, answered with `custom_tool_call_output`.
    #[serde(default)]
    pub custom: bool,
    /// The command line or patch to show.
    pub command: String,
    pub workdir: Option<String>,
    pub state: ToolState,
    /// Output shown in the chat.
    #[serde(default)]
    pub output: String,
    #[serde(default)]
    pub exit_code: Option<i32>,
    /// What the model is told about the result, once there is one.
    #[serde(default)]
    pub result: Option<String>,
    /// Ran without asking: permissions were bypassed, Auto mode allowed it,
    /// or the chat always allows the command.
    #[serde(default)]
    pub auto_approved: bool,
    /// What Auto mode made of the call, if it checked it.
    #[serde(default, skip_serializing_if = "AutoCheck::is_empty")]
    pub auto_check: AutoCheck,
    /// The background task this call started or waits on (`shell-1`,
    /// `agent-2`), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    /// The image a `view_image` call read; sent to the model with the call's
    /// output (see `tools::image`) and shown on its card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<Box<Attachment>>,
}

impl ToolRun {
    /// Denied by a PreToolUse hook rather than by the user; `output` holds
    /// the hook's reason (the user's denials leave it empty).
    pub fn blocked_by_hook(&self) -> bool {
        self.state == ToolState::Denied && !self.output.is_empty()
    }

    pub fn is_open(&self) -> bool {
        matches!(
            self.state,
            ToolState::HookCheck | ToolState::Pending | ToolState::Asking | ToolState::Running
        )
    }
}

/// A web search the server ran while writing the reply.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WebSearch {
    pub id: String,
    /// What it searched for or opened; empty until the server says.
    pub detail: String,
    pub done: bool,
}

impl WebSearch {
    /// Reads a `web_search_call` item.
    pub fn from_item(item: &Value) -> Option<Self> {
        if item["type"] != "web_search_call" {
            return None;
        }
        let action = &item["action"];
        let text = |key: &str| action[key].as_str().unwrap_or_default().to_owned();
        let detail = match action["type"].as_str().unwrap_or_default() {
            "search" => match action["query"].as_str() {
                Some(query) => query.to_owned(),
                None => action["queries"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" · "),
            },
            "open_page" => text("url"),
            "find" | "find_in_page" => format!("'{}' in {}", text("pattern"), text("url")),
            _ => String::new(),
        };
        Some(Self {
            id: item["id"].as_str().unwrap_or_default().to_owned(),
            detail,
            done: item["status"].as_str().is_some_and(|s| s != "in_progress"),
        })
    }
}

/// A piece of a message, in the order it arrived.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Part {
    Reasoning(String),
    Text(String),
    Tool(ToolRun),
    Search(WebSearch),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    #[serde(default)]
    pub parts: Vec<Part>,
    /// Responses API items to send back as context (assistant turns only).
    #[serde(default)]
    pub items: Vec<Value>,
    pub status: Status,
    /// Tokens the reply used, as the server reported (assistant turns only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    /// Files the user attached (user messages only).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    /// When the message was created, in Unix seconds; 0 for messages saved
    /// before messages had timestamps.
    #[serde(default)]
    pub created_at: u64,
    /// A user-role message the app wrote, not the user: news about
    /// background tasks (`<task-notification>`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub notice: bool,
    /// What the UserPromptSubmit hooks added for the model when the user
    /// sent this message (user messages only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hook_context: Option<String>,
    // Chats saved before messages had parts.
    #[serde(default, skip_serializing, rename = "text")]
    legacy_text: String,
    #[serde(default, skip_serializing, rename = "reasoning")]
    legacy_reasoning: String,
}

impl Message {
    fn new(role: Role, parts: Vec<Part>, status: Status) -> Self {
        Self {
            role,
            parts,
            items: Vec::new(),
            status,
            usage: None,
            attachments: Vec::new(),
            created_at: now(),
            notice: false,
            hook_context: None,
            legacy_text: String::new(),
            legacy_reasoning: String::new(),
        }
    }

    /// All text parts, joined.
    pub fn text(&self) -> String {
        let texts: Vec<&str> = self
            .parts
            .iter()
            .filter_map(|p| match p {
                Part::Text(t) if !t.is_empty() => Some(t.as_str()),
                _ => None,
            })
            .collect();
        texts.join("\n\n")
    }

    pub fn push_text(&mut self, delta: &str) {
        match self.parts.last_mut() {
            Some(Part::Text(text)) => text.push_str(delta),
            _ => self.parts.push(Part::Text(delta.to_owned())),
        }
    }

    pub fn push_reasoning(&mut self, delta: &str) {
        match self.parts.last_mut() {
            Some(Part::Reasoning(text)) => text.push_str(delta),
            _ => self.parts.push(Part::Reasoning(delta.to_owned())),
        }
    }

    pub fn tools(&self) -> impl Iterator<Item = &ToolRun> {
        self.parts.iter().filter_map(|p| match p {
            Part::Tool(run) => Some(run),
            _ => None,
        })
    }

    /// Records a web search starting (`done: false`) or finishing.
    pub fn update_search(&mut self, search: WebSearch) {
        let existing = self.parts.iter_mut().find_map(|p| match p {
            Part::Search(s) if !search.id.is_empty() && s.id == search.id => Some(s),
            _ => None,
        });
        match existing {
            Some(s) => {
                if !search.detail.is_empty() {
                    s.detail = search.detail;
                }
                s.done |= search.done;
            }
            None => self.parts.push(Part::Search(search)),
        }
    }

    pub fn tool_mut(&mut self, call_id: &str) -> Option<&mut ToolRun> {
        self.parts.iter_mut().find_map(|p| match p {
            Part::Tool(run) if run.call_id == call_id => Some(run),
            _ => None,
        })
    }

    /// A tool call is waiting for approval or still running.
    pub fn has_open_tools(&self) -> bool {
        self.tools().any(ToolRun::is_open)
    }

    /// Adds an output item for every tool that has a result the model hasn't
    /// been given yet. Returns how many were added.
    pub fn answer_tools(&mut self) -> usize {
        let answered: Vec<String> = self
            .items
            .iter()
            .filter(|item| {
                item["type"] == "function_call_output" || item["type"] == "custom_tool_call_output"
            })
            .filter_map(|item| item["call_id"].as_str().map(str::to_owned))
            .collect();
        let outputs: Vec<Value> = self
            .tools()
            .filter(|run| !answered.contains(&run.call_id))
            .filter_map(|run| {
                let result = run.result.as_ref()?;
                let kind = if run.custom {
                    "custom_tool_call_output"
                } else {
                    "function_call_output"
                };
                Some(json!({
                    "type": kind,
                    "call_id": run.call_id,
                    "output": result,
                }))
            })
            .collect();
        let added = outputs.len();
        self.items.extend(outputs);
        added
    }

    /// Ends tool calls that can no longer run, so the context stays valid.
    fn close_open_tools(&mut self, reason: &str) {
        for part in &mut self.parts {
            if let Part::Tool(run) = part
                && (run.is_open() || run.result.is_none())
            {
                let reason = if run.state == ToolState::Asking {
                    crate::tools::ask::NOT_ANSWERED
                } else {
                    reason
                };
                run.state = ToolState::Cancelled;
                run.result = Some(reason.to_owned());
            }
        }
        self.answer_tools();
    }

    fn upgrade_legacy(&mut self) {
        if !self.parts.is_empty() {
            return;
        }
        let reasoning = std::mem::take(&mut self.legacy_reasoning);
        let text = std::mem::take(&mut self.legacy_text);
        if !reasoning.is_empty() {
            self.parts.push(Part::Reasoning(reasoning));
        }
        if !text.is_empty() {
            self.parts.push(Part::Text(text));
        }
    }
}

/// A summary that stands in for the oldest messages when the model is sent
/// the conversation. The transcript keeps every message.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Compaction {
    pub summary: String,
    /// How many messages, from the start, the summary replaces.
    pub upto: usize,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Conversation {
    messages: Vec<Message>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    compaction: Option<Compaction>,
}

impl Conversation {
    pub fn messages(&self) -> &[Message] {
        &self.messages
    }

    pub fn compaction(&self) -> Option<&Compaction> {
        self.compaction.as_ref()
    }

    /// Keeps the images of the latest `keep` calls to the tool `name` and drops
    /// the older ones, so they are no longer sent or saved. Returns how many
    /// were dropped.
    pub fn drop_older_images(&mut self, name: &str, keep: usize) -> usize {
        let mut kept = 0;
        let mut dropped = 0;
        let runs = self.messages.iter_mut().rev().flat_map(|m| {
            m.parts.iter_mut().rev().filter_map(|p| match p {
                Part::Tool(run) if run.name == name && run.image.is_some() => Some(run),
                _ => None,
            })
        });
        for run in runs {
            if kept < keep {
                kept += 1;
            } else {
                run.image = None;
                dropped += 1;
            }
        }
        dropped
    }

    /// Replaces the first `upto` messages with `summary` in the model's context.
    pub fn compact(&mut self, summary: String, upto: usize) {
        let upto = upto.min(self.messages.len());
        self.compaction = Some(Compaction { summary, upto });
    }

    /// Messages the current summary replaces (0 without one).
    pub fn summarized(&self) -> usize {
        self.compaction.as_ref().map_or(0, |c| c.upto)
    }

    /// How full the context was at the latest reply, in tokens. Unknown when no
    /// reply since the last compaction has reported usage.
    pub fn context_tokens(&self) -> Option<u64> {
        let since = self.summarized();
        self.messages
            .iter()
            .enumerate()
            .rev()
            .take_while(|(index, _)| *index >= since)
            .find_map(|(_, message)| message.usage.map(|u| u.context_tokens))
    }

    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }

    pub fn push_user(&mut self, text: String) {
        self.messages.push(Message::new(
            Role::User,
            vec![Part::Text(text)],
            Status::Done,
        ));
    }

    /// A message from the app to the model, such as background task news.
    pub fn push_notice(&mut self, text: String) {
        self.push_user(text);
        if let Some(message) = self.messages.last_mut() {
            message.notice = true;
        }
    }

    /// A user message with files attached.
    pub fn push_user_with(&mut self, text: String, attachments: Vec<Attachment>) {
        self.push_user(text);
        if let Some(message) = self.messages.last_mut() {
            message.attachments = attachments;
        }
    }

    /// Records what the UserPromptSubmit hooks added to user message `index`.
    pub fn set_hook_context(&mut self, index: usize, context: String) {
        if let Some(message) = self.messages.get_mut(index)
            && message.role == Role::User
        {
            message.hook_context = Some(context);
        }
    }

    pub fn start_reply(&mut self) {
        self.messages
            .push(Message::new(Role::Assistant, Vec::new(), Status::Streaming));
    }

    /// The reply currently in progress, if any.
    pub fn streaming_reply(&mut self) -> Option<&mut Message> {
        self.messages
            .last_mut()
            .filter(|m| m.role == Role::Assistant && m.status == Status::Streaming)
    }

    /// Ends the reply in progress (if any) with `status`.
    pub fn finish_reply(&mut self, status: Status) {
        let Some(reply) = self.streaming_reply() else {
            return;
        };
        let reason = match status {
            Status::Stopped => "The tool call was not run: the user stopped the reply.",
            _ => "The tool call was not run: the reply ended early.",
        };
        reply.close_open_tools(reason);
        reply.status = status;
    }

    /// Brings a message the user sent mid-turn into the turn: the reply in
    /// progress ends (its tool results stay, for the model to see), `news`
    /// of background tasks and the user's message follow, and a new reply
    /// starts. Returns whether a reply was in progress to steer.
    pub fn steer(
        &mut self,
        news: Option<String>,
        text: String,
        attachments: Vec<Attachment>,
        hook_context: Option<String>,
    ) -> bool {
        if self.streaming_reply().is_none() {
            return false;
        }
        self.finish_reply(Status::Done);
        if let Some(news) = news {
            self.push_notice(news);
        }
        self.push_user_with(text, attachments);
        if let Some(message) = self.messages.last_mut() {
            message.hook_context = hook_context;
        }
        self.start_reply();
        true
    }

    /// Reopens the last reply if it paused at the round limit, so the turn
    /// can go on. A summary covering that reply is invalidated, so new items
    /// added to the reopened message reach the model. Returns whether it did.
    pub fn resume_reply(&mut self) -> bool {
        match self.messages.last_mut() {
            Some(reply)
                if reply.role == Role::Assistant
                    && matches!(reply.status, Status::RoundLimit(_)) =>
            {
                reply.status = Status::Streaming;
                if self
                    .compaction
                    .as_ref()
                    .is_some_and(|c| c.upto >= self.messages.len())
                {
                    self.compaction = None;
                }
                true
            }
            _ => false,
        }
    }

    /// Whether the last message is a reply still in progress.
    pub fn is_streaming(&self) -> bool {
        self.messages
            .last()
            .is_some_and(|m| m.status == Status::Streaming)
    }

    /// Drops message `index` and every message after it.
    pub fn truncate(&mut self, index: usize) {
        self.messages.truncate(index);
        // A summary of messages that are gone no longer matches the chat.
        if self.compaction.as_ref().is_some_and(|c| c.upto > index) {
            self.compaction = None;
        }
    }

    /// A copy of the messages up to and including `index`, with a reply that
    /// was still in progress marked as stopped.
    pub fn clone_up_to(&self, index: usize) -> Conversation {
        let end = index.saturating_add(1).min(self.messages.len());
        let mut copy = Conversation {
            messages: self.messages[..end].to_vec(),
            // The summary carries over when every message it replaces is copied.
            compaction: self.compaction.clone().filter(|c| c.upto <= end),
        };
        copy.restore();
        copy
    }

    /// The user message that reply `index` answers: the closest one before it.
    pub fn prompt_for(&self, index: usize) -> Option<usize> {
        self.messages
            .get(..index)?
            .iter()
            .rposition(|m| m.role == Role::User)
    }

    /// The message index of every place `query` appears in message text,
    /// ignoring case, in order. Empty for a blank query.
    pub fn find(&self, query: &str) -> Vec<usize> {
        let needle = query.to_lowercase();
        if needle.trim().is_empty() {
            return Vec::new();
        }
        self.messages
            .iter()
            .enumerate()
            .flat_map(|(index, message)| {
                let count = message.text().to_lowercase().matches(&needle).count();
                std::iter::repeat_n(index, count)
            })
            .collect()
    }

    /// Fixes up a conversation read from disk: old message format, and a turn
    /// that was in progress when the app quit.
    pub fn restore(&mut self) {
        for message in &mut self.messages {
            message.upgrade_legacy();
        }
        self.finish_reply(Status::Stopped);
    }
}

/// The current time in Unix seconds.
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(call_id: &str, state: ToolState, result: Option<&str>) -> Part {
        Part::Tool(ToolRun {
            call_id: call_id.into(),
            name: "exec_command".into(),
            arguments: "{}".into(),
            kind: ToolKind::Shell,
            custom: call_id.starts_with("custom"),
            command: "ls".into(),
            workdir: None,
            state,
            output: String::new(),
            exit_code: None,
            result: result.map(str::to_owned),
            auto_approved: false,
            auto_check: Default::default(),
            task: None,
            image: None,
        })
    }

    #[test]
    fn drops_all_but_the_latest_images_of_a_tool() {
        let shot = || {
            Box::new(Attachment {
                name: "screenshot.jpg".into(),
                path: None,
                content: crate::attachment::AttachmentContent::Image {
                    mime: "image/jpeg".into(),
                    data: "AAAA".into(),
                },
            })
        };
        let run = |id: &str, name: &str| match tool(id, ToolState::Finished, Some("ok")) {
            Part::Tool(mut run) => {
                run.name = name.into();
                run.image = Some(shot());
                Part::Tool(run)
            }
            _ => unreachable!(),
        };
        let mut c = Conversation::default();
        for turn in 0..2 {
            c.push_user("go".into());
            c.start_reply();
            let reply = c.streaming_reply().unwrap();
            for i in 0..2 {
                reply.parts.push(run(&format!("c{turn}{i}"), "computer"));
            }
            reply.parts.push(run(&format!("v{turn}"), "view_image"));
            c.finish_reply(Status::Done);
        }
        assert_eq!(c.drop_older_images("computer", 3), 1);
        let images: Vec<(String, bool)> = c
            .messages()
            .iter()
            .flat_map(|m| m.tools())
            .map(|run| (run.call_id.clone(), run.image.is_some()))
            .collect();
        assert_eq!(
            images,
            [
                ("c00", false),
                ("c01", true),
                ("v0", true),
                ("c10", true),
                ("c11", true),
                ("v1", true)
            ]
            .map(|(id, kept)| (id.to_owned(), kept))
        );
        assert_eq!(c.drop_older_images("computer", 0), 3);
        assert_eq!(c.drop_older_images("computer", 0), 0);
    }

    #[test]
    fn calls_waiting_for_hooks_are_open() {
        let mut c = Conversation::default();
        c.push_user("go".into());
        c.start_reply();
        let reply = c.streaming_reply().unwrap();
        reply.parts.push(tool("call_1", ToolState::HookCheck, None));
        assert!(reply.has_open_tools());
        c.finish_reply(Status::Stopped);
        let run = c.messages()[1].tools().next().unwrap();
        assert_eq!(run.state, ToolState::Cancelled);
        assert!(!run.blocked_by_hook());

        let mut blocked = match tool("call_2", ToolState::Denied, Some("Blocked by hook: no")) {
            Part::Tool(run) => run,
            _ => unreachable!(),
        };
        assert!(!blocked.blocked_by_hook()); // The user's denials say nothing on the card.
        blocked.output = "no".into();
        assert!(blocked.blocked_by_hook());
    }

    #[test]
    fn reads_chats_saved_before_parts() {
        let json = r#"{"messages":[
            {"role":"User","text":"hi","reasoning":"","status":"Done"},
            {"role":"Assistant","text":"hello","reasoning":"thinking","status":"Streaming"}
        ]}"#;
        let mut c: Conversation = serde_json::from_str(json).unwrap();
        c.restore();
        assert_eq!(c.messages()[0].text(), "hi");
        assert_eq!(
            c.messages()[1].parts,
            vec![
                Part::Reasoning("thinking".into()),
                Part::Text("hello".into())
            ]
        );
        assert_eq!(c.messages()[1].status, Status::Stopped);
    }

    #[test]
    fn resumes_only_a_reply_paused_at_the_round_limit() {
        let mut c = Conversation::default();
        c.push_user("go".into());
        assert!(!c.resume_reply());
        c.start_reply();
        c.finish_reply(Status::RoundLimit(50));
        // It is kept across a restart.
        c.restore();
        assert_eq!(c.messages()[1].status, Status::RoundLimit(50));
        assert!(c.resume_reply());
        assert!(c.is_streaming());
        c.finish_reply(Status::Done);
        assert!(!c.resume_reply());
    }

    #[test]
    fn resumed_tool_calls_reach_the_api_with_only_unaffected_summaries_kept() {
        for upto in [2, 3, 4] {
            let mut c = exchange(&["old"]);
            c.push_user("continue".into());
            c.start_reply();
            c.streaming_reply().unwrap().push_text("before pause");
            c.finish_reply(Status::RoundLimit(50));
            c.compact("saved summary".into(), upto);
            let summary = c.compaction().cloned();

            assert!(c.resume_reply());
            assert_eq!(c.compaction(), summary.as_ref().filter(|s| s.upto < 4));
            let reply = c.streaming_reply().unwrap();
            let call = json!({
                "type": "function_call", "call_id": "resumed",
                "name": "exec_command", "arguments": "{}"
            });
            reply.items.push(call.clone());
            reply
                .parts
                .push(tool("resumed", ToolState::Finished, Some("new result")));
            assert_eq!(reply.answer_tools(), 1);
            let input = crate::codex::conversation_input(&c);
            assert_eq!(
                &input[input.len() - 2..],
                &[
                    call,
                    json!({
                        "type": "function_call_output",
                        "call_id": "resumed", "output": "new result"
                    })
                ]
            );
            if upto < 4 {
                assert!(input[0].to_string().contains("saved summary"));
                assert!(
                    !input
                        .iter()
                        .any(|item| item == &crate::codex::message_item("user", "old"))
                );
            } else {
                assert_eq!(input[0], crate::codex::message_item("user", "old"));
            }
        }
    }

    #[test]
    fn unsuccessful_resume_keeps_the_summary() {
        let mut c = exchange(&["done"]);
        c.compact("still valid".into(), 2);
        let summary = c.compaction().cloned();
        assert!(!c.resume_reply());
        assert_eq!(c.compaction(), summary.as_ref());
    }

    #[test]
    fn streams_text_and_reasoning_into_parts() {
        let mut c = Conversation::default();
        c.start_reply();
        let reply = c.streaming_reply().unwrap();
        reply.push_reasoning("a");
        reply.push_reasoning("b");
        reply.push_text("x");
        reply.push_text("y");
        assert_eq!(
            reply.parts,
            vec![Part::Reasoning("ab".into()), Part::Text("xy".into())]
        );
    }

    #[test]
    fn answers_each_finished_tool_once() {
        let mut c = Conversation::default();
        c.start_reply();
        let reply = c.streaming_reply().unwrap();
        reply
            .parts
            .push(tool("call_1", ToolState::Finished, Some("ok")));
        reply.parts.push(tool("call_2", ToolState::Pending, None));
        assert!(reply.has_open_tools());
        assert_eq!(reply.answer_tools(), 1);
        assert_eq!(reply.answer_tools(), 0);
        assert_eq!(reply.items[0]["call_id"], "call_1");

        reply
            .parts
            .push(tool("custom_1", ToolState::Finished, Some("done")));
        assert_eq!(reply.answer_tools(), 1);
        assert_eq!(reply.items[1]["type"], "custom_tool_call_output");
        assert_eq!(reply.answer_tools(), 0);
    }

    #[test]
    fn tracks_web_searches() {
        let mut c = Conversation::default();
        c.start_reply();
        let reply = c.streaming_reply().unwrap();
        let started = json!({"type": "web_search_call", "id": "ws_1", "status": "in_progress"});
        reply.update_search(WebSearch::from_item(&started).unwrap());
        let done = json!({"type": "web_search_call", "id": "ws_1", "status": "completed",
                          "action": {"type": "search", "query": "rust egui"}});
        reply.update_search(WebSearch::from_item(&done).unwrap());
        assert_eq!(
            reply.parts,
            vec![Part::Search(WebSearch {
                id: "ws_1".into(),
                detail: "rust egui".into(),
                done: true
            })]
        );
    }

    /// Finished exchanges: each prompt, answered with `Re: <prompt>`.
    fn exchange(prompts: &[&str]) -> Conversation {
        let mut c = Conversation::default();
        for prompt in prompts {
            c.push_user((*prompt).into());
            c.start_reply();
            c.streaming_reply()
                .unwrap()
                .push_text(&format!("Re: {prompt}"));
            c.finish_reply(Status::Done);
        }
        c
    }

    #[test]
    fn stamps_new_messages_and_loads_old_ones() {
        let c = exchange(&["hi"]);
        assert!(c.messages().iter().all(|m| m.created_at > 1_700_000_000));
        let json = r#"{"messages":[{"role":"User","parts":[],"status":"Done"}]}"#;
        let old: Conversation = serde_json::from_str(json).unwrap();
        assert_eq!(old.messages()[0].created_at, 0);
    }

    #[test]
    fn truncates_and_finds_prompts() {
        let mut c = exchange(&["one", "two", "three"]);
        assert_eq!(c.prompt_for(5), Some(4));
        assert_eq!(c.prompt_for(1), Some(0));
        assert_eq!(c.prompt_for(0), None);
        assert_eq!(c.prompt_for(99), None);
        c.truncate(2);
        assert_eq!(c.messages().len(), 2);
        assert_eq!(c.messages()[1].text(), "Re: one");
    }

    #[test]
    fn clones_up_to_a_message() {
        let mut c = exchange(&["one", "two"]);
        c.push_user("three".into());
        c.start_reply();
        c.streaming_reply().unwrap().push_text("partial");
        assert!(c.is_streaming());

        let branch = c.clone_up_to(1);
        assert_eq!(branch.messages().len(), 2);
        assert_eq!(branch.messages()[1].text(), "Re: one");
        assert_eq!(branch.messages()[0].created_at, c.messages()[0].created_at);

        // A copy taken mid-reply doesn't keep streaming; the original does.
        let whole = c.clone_up_to(usize::MAX);
        assert_eq!(whole.messages().len(), 6);
        assert_eq!(whole.messages()[5].status, Status::Stopped);
        assert_eq!(whole.messages()[5].text(), "partial");
        assert!(c.is_streaming());
    }

    #[test]
    fn direct_clone_keeps_every_field_and_does_not_normalize_the_original() {
        let mut c = exchange(&["one"]);
        c.compact("summary".into(), 2);
        c.push_user_with(
            "".into(),
            vec![Attachment {
                name: "pasted.png".into(),
                path: None,
                content: crate::attachment::AttachmentContent::Image {
                    mime: "image/png".into(),
                    data: "aW1hZ2U=".into(),
                },
            }],
        );
        c.set_hook_context(2, "hook instructions".into());
        c.start_reply();
        let reply = c.streaming_reply().unwrap();
        reply
            .items
            .push(json!({"type": "function_call", "call_id": "call_1"}));
        reply.parts.push(tool("call_1", ToolState::Running, None));
        reply.usage = Some(Usage::default());

        let copy = c.clone();
        assert_eq!(copy.messages(), c.messages());
        assert_eq!(copy.compaction(), c.compaction());
        assert!(copy.is_streaming());

        let branch = c.clone_up_to(usize::MAX);
        assert_eq!(&branch.messages()[..3], &c.messages()[..3]);
        assert_eq!(branch.compaction(), c.compaction());
        assert_eq!(branch.messages()[3].status, Status::Stopped);
        assert_eq!(
            branch.messages()[3].tools().next().unwrap().state,
            ToolState::Cancelled
        );
        assert_eq!(branch.messages()[3].items.len(), 2);
        assert_eq!(branch.messages()[3].usage, c.messages()[3].usage);
        assert!(c.is_streaming());
        assert_eq!(
            c.messages()[3].tools().next().unwrap().state,
            ToolState::Running
        );
        assert!(c.clone_up_to(0).compaction().is_none());
        assert_eq!(c.clone_up_to(1).compaction(), c.compaction());
    }

    #[test]
    fn branching_upgrades_legacy_text_without_a_lossy_serialization_roundtrip() {
        let c: Conversation = serde_json::from_value(json!({
            "messages": [
                {"role": "User", "text": "legacy prompt", "status": "Done"},
                {"role": "Assistant", "text": "legacy answer",
                 "reasoning": "legacy reasoning", "status": "Streaming"}
            ]
        }))
        .unwrap();
        let branch = c.clone_up_to(1);
        assert_eq!(branch.messages()[0].text(), "legacy prompt");
        assert_eq!(branch.messages()[1].text(), "legacy answer");
        assert_eq!(
            branch.messages()[1].parts[0],
            Part::Reasoning("legacy reasoning".into())
        );
        assert_eq!(branch.messages()[1].status, Status::Stopped);
        assert!(c.messages()[0].parts.is_empty());
        assert!(Conversation::default().clone_up_to(usize::MAX).is_empty());
    }

    #[test]
    fn finds_text_in_messages() {
        let c = exchange(&["Rust or rust?", "Go"]);
        assert_eq!(c.find("RUST"), vec![0, 0, 1, 1]);
        assert_eq!(c.find("go"), vec![2, 3]);
        assert!(c.find("python").is_empty());
        assert!(c.find("  ").is_empty());
    }

    #[test]
    fn keeps_usage_and_summary_when_saved() {
        let mut c = Conversation::default();
        c.push_user("hi".into());
        c.start_reply();
        c.streaming_reply().unwrap().usage = Some(Usage {
            input_tokens: 10,
            output_tokens: 2,
            context_tokens: 12,
            requests: 1,
            ..Default::default()
        });
        c.finish_reply(Status::Done);
        assert_eq!(c.context_tokens(), Some(12));
        c.compact("They said hi.".into(), 99);
        assert_eq!(c.summarized(), 2, "clamped to the message count");

        let saved = serde_json::to_string(&c).unwrap();
        let restored: Conversation = serde_json::from_str(&saved).unwrap();
        assert_eq!(restored.compaction(), c.compaction());
        assert_eq!(restored.messages()[1].usage, c.messages()[1].usage);
        // Chats saved before usage and compaction existed still load.
        let old: Conversation =
            serde_json::from_str(r#"{"messages":[{"role":"User","status":"Done"}]}"#).unwrap();
        assert!(old.compaction().is_none() && old.messages()[0].usage.is_none());
    }

    #[test]
    fn stopping_closes_open_tools() {
        let mut c = Conversation::default();
        c.start_reply();
        c.streaming_reply()
            .unwrap()
            .parts
            .push(tool("call_1", ToolState::Running, None));
        c.finish_reply(Status::Stopped);
        let reply = &c.messages()[0];
        assert_eq!(reply.tools().next().unwrap().state, ToolState::Cancelled);
        assert_eq!(reply.items.len(), 1);
        assert_eq!(reply.items[0]["type"], "function_call_output");
    }

    #[test]
    fn a_waiting_question_holds_the_turn_and_stopping_leaves_it_unanswered() {
        let mut c = Conversation::default();
        c.start_reply();
        let reply = c.streaming_reply().unwrap();
        reply.parts.push(tool("call_1", ToolState::Asking, None));
        assert!(reply.has_open_tools());
        assert_eq!(reply.answer_tools(), 0);
        c.finish_reply(Status::Stopped);
        let run = c.messages()[0].tools().next().unwrap();
        assert_eq!(run.state, ToolState::Cancelled);
        assert_eq!(run.result.as_deref(), Some(crate::tools::ask::NOT_ANSWERED));
        assert_eq!(
            c.messages()[0].items[0]["output"],
            crate::tools::ask::NOT_ANSWERED
        );
    }

    #[test]
    fn steering_ends_the_reply_and_puts_the_message_after_its_tool_results() {
        let mut c = Conversation::default();
        assert!(!c.steer(None, "late".into(), Vec::new(), None));
        c.push_user("build it".into());
        c.start_reply();
        let reply = c.streaming_reply().unwrap();
        reply
            .items
            .push(json!({"type": "function_call", "call_id": "call_1",
                                "name": "exec_command", "arguments": "{}"}));
        reply
            .parts
            .push(tool("call_1", ToolState::Finished, Some("ok")));
        assert_eq!(reply.answer_tools(), 1);

        let news = Some("<task-notification>done</task-notification>".to_owned());
        assert!(c.steer(news, "use tabs".into(), Vec::new(), Some("ctx".into())));
        let messages = c.messages();
        assert_eq!(messages.len(), 5);
        assert_eq!(messages[1].status, Status::Done);
        assert!(messages[2].notice);
        assert_eq!(messages[3].text(), "use tabs");
        assert_eq!(messages[3].hook_context.as_deref(), Some("ctx"));
        assert!(c.is_streaming());

        let input = crate::codex::conversation_input(&c);
        let kinds: Vec<&str> = input
            .iter()
            .map(|item| item["role"].as_str().or(item["type"].as_str()).unwrap())
            .collect();
        assert_eq!(
            kinds,
            [
                "user",
                "function_call",
                "function_call_output",
                "user",
                "user"
            ]
        );
        assert!(
            input[4]["content"][0]["text"]
                .as_str()
                .unwrap()
                .starts_with("use tabs")
        );
    }

    #[test]
    fn loads_tool_kinds_and_states_from_older_chats() {
        let json = r#"{"messages":[{"role":"Assistant","status":"Done","parts":[{"Tool":
            {"call_id":"c","name":"exec_command","arguments":"{}","command":"ls",
             "workdir":null,"state":"Finished"}}]}]}"#;
        let c: Conversation = serde_json::from_str(json).unwrap();
        let run = c.messages()[0].tools().next().unwrap();
        assert_eq!(
            (run.kind, &run.state),
            (ToolKind::Shell, &ToolState::Finished)
        );
    }
}
