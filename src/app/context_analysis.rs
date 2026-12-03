//! What fills the model's context window: token estimates per category and
//! per item, measured on the request the next model round would send (the
//! same system prompt, tool definitions and input items), then scaled to
//! match the tokens the last reply reported. The context panel shows them.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui;
use serde_json::Value;

use super::AgentApp;
use super::action::Action;
use super::views::context_panel::{self, PanelProps};
use crate::attachment::Attachment;
use crate::chats::ChatId;
use crate::codex::{ChatRequest, message_input};
use crate::conversation::{Conversation, Status};
use crate::permissions::PermissionMode;
use crate::project_docs;

/// Characters of text per token, roughly, for English prose and code.
const CHARS_PER_TOKEN: usize = 4;

/// Tokens each input item costs beyond its text (role and framing).
const ITEM_OVERHEAD: u64 = 4;

/// Tokens one image is counted as: a 1024×1024 image at high detail.
pub const IMAGE_TOKENS: u64 = 765;

/// Calibration never scales estimates by more than this factor either way,
/// so one odd report can't distort them wildly.
const MAX_SCALE: f64 = 4.0;

/// A cached analysis is redone after this long, to catch changes the cache
/// key misses (such as tools added while the panel is open).
const REFRESH_AFTER: Duration = Duration::from_secs(5);

/// Shares of the window or of the used context that prompt suggestions.
const HIGH_USAGE: f64 = 0.75;
const TOOL_RESULTS_DOMINATE: f64 = 0.4;
const ATTACHMENTS_DOMINATE: f64 = 0.3;
const BIG_ITEM: f64 = 0.1;
const BIG_TOOLS: f64 = 0.1;

/// What a piece of the context is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Category {
    System,
    /// AGENTS.md and CLAUDE.md files in the system prompt.
    Instructions,
    Tools,
    User,
    Assistant,
    Reasoning,
    ToolCalls,
    ToolResults,
    Attachments,
    Summary,
    Other,
}

impl Category {
    /// Every category, in the order the panel lists them.
    pub const ALL: [Category; 11] = [
        Category::System,
        Category::Instructions,
        Category::Tools,
        Category::Summary,
        Category::User,
        Category::Attachments,
        Category::Assistant,
        Category::Reasoning,
        Category::ToolCalls,
        Category::ToolResults,
        Category::Other,
    ];

    /// A shorter name, for tight spaces like the info panel's legend.
    pub fn short_label(self) -> &'static str {
        match self {
            Category::System => "System prompt",
            Category::Instructions => "Project instructions",
            Category::Tools => "Tool definitions",
            Category::User => "Your messages",
            Category::Assistant => "Replies",
            Category::Reasoning => "Reasoning",
            Category::ToolCalls => "Tool calls",
            Category::ToolResults => "Tool results",
            Category::Attachments => "Attachments",
            Category::Summary => "Summary",
            Category::Other => "Other",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Category::System => "System prompt and environment",
            Category::Instructions => "Project instructions (AGENTS.md, CLAUDE.md)",
            Category::Tools => "Tool definitions",
            Category::User => "Your messages",
            Category::Assistant => "Replies",
            Category::Reasoning => "Reasoning sent back",
            Category::ToolCalls => "Tool calls",
            Category::ToolResults => "Tool results",
            Category::Attachments => "Attachments",
            Category::Summary => "Summary of earlier messages",
            Category::Other => "Other",
        }
    }
}

/// One measured piece of the context.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub category: Category,
    /// Estimated tokens, calibrated when possible.
    pub tokens: u64,
    /// What it is, e.g. `exec_command output: cargo test`.
    pub label: String,
    /// The transcript message it comes from, if any.
    pub message: Option<usize>,
}

/// The context of one chat, measured.
#[derive(Clone, Debug, Default)]
pub struct Analysis {
    /// The model's usable context window.
    pub window: u64,
    pub items: Vec<Item>,
    /// Set when the estimates were scaled to the last reply's reported usage.
    pub calibration: Option<Calibration>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Calibration {
    /// Tokens in context the last reply reported.
    pub reported: u64,
    /// What the raw estimates were multiplied by.
    pub scale: f64,
}

/// Something the user could do about the context.
#[derive(Clone, Debug, PartialEq)]
pub struct Suggestion {
    pub text: String,
    /// Compacting would help.
    pub compact: bool,
}

/// Where an input item came from.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Source {
    Summary,
    Message(usize),
    /// Added to the request by something other than the transcript.
    Other,
}

impl Analysis {
    /// Measures `request`, the next request for `conversation`.
    pub fn new(request: &ChatRequest, conversation: &Conversation, window: u64) -> Self {
        let mut items = system_items(&request.developer_prompt());
        items.extend(request.tools.iter().map(tool_item));
        let calls = tool_calls(&request.input);
        let sources = sources(conversation);
        for (index, value) in request.input.iter().enumerate() {
            let source = sources.get(index).copied().unwrap_or(Source::Other);
            items.extend(classify(value, source, conversation, &calls));
        }
        let mut analysis = Self {
            window,
            items,
            calibration: None,
        };
        analysis.calibrate(conversation);
        analysis
    }

    /// Scales the estimates so the part of the context the last reply saw
    /// matches the tokens it reported.
    fn calibrate(&mut self, conversation: &Conversation) {
        let Some((last, reported)) = last_reported(conversation) else {
            return;
        };
        let estimated: u64 = self
            .items
            .iter()
            .filter(|item| item.message.is_none_or(|m| m <= last))
            .map(|item| item.tokens)
            .sum();
        if estimated == 0 || reported == 0 {
            return;
        }
        let scale = (reported as f64 / estimated as f64).clamp(1.0 / MAX_SCALE, MAX_SCALE);
        for item in &mut self.items {
            item.tokens = (item.tokens as f64 * scale).round() as u64;
        }
        self.calibration = Some(Calibration { reported, scale });
    }

    /// Tokens in context, all categories together.
    pub fn used(&self) -> u64 {
        self.items.iter().map(|item| item.tokens).sum()
    }

    /// Room left in the window.
    pub fn free(&self) -> u64 {
        self.window.saturating_sub(self.used())
    }

    /// Tokens in one category.
    pub fn total(&self, category: Category) -> u64 {
        self.items
            .iter()
            .filter(|item| item.category == category)
            .map(|item| item.tokens)
            .sum()
    }

    /// `tokens` as a share of the window, 0 to 1 (or more when over).
    pub fn share(&self, tokens: u64) -> f64 {
        tokens as f64 / self.window.max(1) as f64
    }

    /// The `n` biggest items, biggest first.
    pub fn largest(&self, n: usize) -> Vec<&Item> {
        let mut items: Vec<&Item> = self.items.iter().filter(|i| i.tokens > 0).collect();
        items.sort_by_key(|item| std::cmp::Reverse(item.tokens));
        items.truncate(n);
        items
    }

    /// Short advice about what fills the context; `can_compact` says whether
    /// compacting is possible now.
    pub fn suggestions(&self, can_compact: bool) -> Vec<Suggestion> {
        let mut out = Vec::new();
        let used = self.used();
        if used == 0 {
            return out;
        }
        let of_used = |tokens: u64| tokens as f64 / used as f64;
        let fill = self.share(used);
        if fill >= HIGH_USAGE {
            out.push(Suggestion {
                text: format!(
                    "The context is about {:.0}% full. Compacting replaces older messages with a \
                     summary, so the conversation can go on.",
                    fill * 100.0
                ),
                compact: can_compact,
            });
        }
        let results = self.total(Category::ToolResults);
        if of_used(results) >= TOOL_RESULTS_DOMINATE && results > 0 {
            out.push(Suggestion {
                text: format!(
                    "Tool results take {:.0}% of what's in context. Compacting summarizes old \
                     outputs; asking for shorter output (for example, piping through head) helps \
                     next time.",
                    of_used(results) * 100.0
                ),
                compact: can_compact,
            });
        }
        let attachments = self.total(Category::Attachments);
        if of_used(attachments) >= ATTACHMENTS_DOMINATE && attachments > 0 {
            out.push(Suggestion {
                text: format!(
                    "Attachments take {:.0}% of what's in context. Attach only the files or \
                     parts you need, or start a new chat once you're done with them.",
                    of_used(attachments) * 100.0
                ),
                compact: false,
            });
        }
        if let Some(big) = self.largest(1).first()
            && big.message.is_some()
            && self.share(big.tokens) >= BIG_ITEM
        {
            out.push(Suggestion {
                text: format!(
                    "One item, {}, takes {:.0}% of the window on its own.",
                    big.label,
                    self.share(big.tokens) * 100.0
                ),
                compact: can_compact,
            });
        }
        let tools = self.total(Category::Tools);
        if self.share(tools) >= BIG_TOOLS {
            out.push(Suggestion {
                text: format!(
                    "Tool definitions take {:.0}% of the window in every request.",
                    self.share(tools) * 100.0
                ),
                compact: false,
            });
        }
        out
    }
}

/// Estimated tokens in `text`.
fn text_tokens(text: &str) -> u64 {
    chars_tokens(text.len())
}

fn chars_tokens(chars: usize) -> u64 {
    chars.div_ceil(CHARS_PER_TOKEN) as u64
}

/// Estimated tokens in a JSON value, measured as it is sent.
fn json_tokens(value: &Value) -> u64 {
    match value {
        Value::String(text) => text_tokens(text),
        Value::Null => 0,
        other => text_tokens(&other.to_string()),
    }
}

/// The message each input item comes from, in the order `conversation_input` adds them.
fn sources(conversation: &Conversation) -> Vec<Source> {
    let mut sources = Vec::new();
    if conversation.compaction().is_some() {
        sources.push(Source::Summary);
    }
    let messages = conversation.messages();
    let start = conversation.summarized().min(messages.len());
    for (index, message) in messages.iter().enumerate().skip(start) {
        let count = message_input(message).len();
        sources.extend(std::iter::repeat_n(Source::Message(index), count));
    }
    sources
}

/// The latest reply after the summary that reported usage: its index and
/// the tokens in context then.
fn last_reported(conversation: &Conversation) -> Option<(usize, u64)> {
    let since = conversation.summarized();
    conversation
        .messages()
        .iter()
        .enumerate()
        .rev()
        .take_while(|(index, _)| *index >= since)
        .find_map(|(index, message)| message.usage.map(|u| (index, u.context_tokens)))
}

/// A tool call's name and a few words about it.
type CallInfo = (String, Option<String>);

/// Each tool call by call id, for labeling outputs.
fn tool_calls(input: &[Value]) -> HashMap<String, CallInfo> {
    input
        .iter()
        .filter(|item| {
            matches!(
                item["type"].as_str(),
                Some("function_call" | "custom_tool_call")
            )
        })
        .filter_map(|item| Some((item["call_id"].as_str()?.to_owned(), call_info(item))))
        .collect()
}

/// `("exec_command", Some("cargo test"))`.
fn call_info(item: &Value) -> CallInfo {
    let name = item["name"].as_str().unwrap_or("tool").to_owned();
    let about = match item["type"].as_str() {
        Some("custom_tool_call") => patch_target(item["input"].as_str().unwrap_or_default()),
        _ => argument_summary(item["arguments"].as_str().unwrap_or_default()),
    };
    (name, about.map(|about| clip(&about, 48)))
}

/// `exec_command output: cargo test`, or `exec_command output`.
fn call_label((name, about): &CallInfo, what: &str) -> String {
    match about {
        Some(about) => format!("{name} {what}: {about}"),
        None => format!("{name} {what}"),
    }
}

/// The most telling argument of a function call, like its command or path.
fn argument_summary(arguments: &str) -> Option<String> {
    let args: Value = serde_json::from_str(arguments).ok()?;
    ["cmd", "command", "path", "paths", "pattern", "query", "url"]
        .iter()
        .find_map(|key| match &args[*key] {
            Value::String(s) if !s.trim().is_empty() => Some(first_line(s)),
            Value::Array(values) => {
                let parts: Vec<&str> = values.iter().filter_map(Value::as_str).collect();
                (!parts.is_empty()).then(|| parts.join(", "))
            }
            _ => None,
        })
}

/// The first file a Codex-format patch touches, e.g. `Update File: src/main.rs`.
fn patch_target(patch: &str) -> Option<String> {
    patch
        .lines()
        .filter_map(|line| line.strip_prefix("*** "))
        .find(|rest| !rest.starts_with("Begin Patch") && !rest.starts_with("End Patch"))
        .map(str::to_owned)
}

/// The first non-blank line of `text`, trimmed.
fn first_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
        .to_owned()
}

/// `text` cut to `max` characters, with an ellipsis when cut.
fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let cut: String = text.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}

/// The system prompt, with each project instructions file in it as an item of its own.
fn system_items(prompt: &str) -> Vec<Item> {
    let files: Vec<Item> = project_docs::blocks(prompt)
        .into_iter()
        .map(|(path, len)| Item {
            category: Category::Instructions,
            tokens: chars_tokens(len),
            label: doc_label(Path::new(&path)),
            message: None,
        })
        .collect();
    let in_files: u64 = files.iter().map(|item| item.tokens).sum();
    let mut items = vec![Item {
        category: Category::System,
        tokens: text_tokens(prompt).saturating_sub(in_files) + ITEM_OVERHEAD,
        label: "System prompt and environment".to_owned(),
        message: None,
    }];
    items.extend(files);
    items
}

/// `AGENTS.md in agent-rs`: the file and the folder it is in.
fn doc_label(path: &Path) -> String {
    let name = path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    match path.parent().and_then(Path::file_name) {
        Some(dir) => format!("{name} in {}", dir.to_string_lossy()),
        None => name,
    }
}

fn tool_item(spec: &Value) -> Item {
    let name = spec["name"]
        .as_str()
        .or_else(|| spec["type"].as_str())
        .unwrap_or("tool");
    Item {
        category: Category::Tools,
        tokens: json_tokens(spec),
        label: format!("{name} definition"),
        message: None,
    }
}

/// The items one input item adds: usually one, but a user message with
/// attachments is split into its text and each attachment.
fn classify(
    value: &Value,
    source: Source,
    conversation: &Conversation,
    calls: &HashMap<String, CallInfo>,
) -> Vec<Item> {
    let message = match source {
        Source::Message(index) => Some(index),
        _ => None,
    };
    let item = |category, tokens, label: String| Item {
        category,
        tokens: tokens + ITEM_OVERHEAD,
        label,
        message,
    };
    let kind = value["type"].as_str().unwrap_or_default();
    match kind {
        "message" => {
            let text = content_text(&value["content"]);
            if source == Source::Summary {
                return vec![item(
                    Category::Summary,
                    text_tokens(&text),
                    "Summary of earlier messages".to_owned(),
                )];
            }
            match value["role"].as_str().unwrap_or_default() {
                "assistant" => vec![item(
                    Category::Assistant,
                    text_tokens(&text),
                    format!("Reply: {}", clip(&first_line(&text), 48)),
                )],
                "user" => {
                    let attachments = message
                        .and_then(|index| conversation.messages().get(index))
                        .map_or(&[][..], |m| &m.attachments[..]);
                    user_items(value, &text, attachments, message)
                }
                _ => vec![item(
                    Category::System,
                    text_tokens(&text),
                    "Instructions".to_owned(),
                )],
            }
        }
        "reasoning" => {
            let encrypted = value["encrypted_content"].as_str().map_or(0, str::len);
            let summary = content_text(&value["summary"]).len();
            vec![item(
                Category::Reasoning,
                chars_tokens(encrypted + summary),
                "Reasoning".to_owned(),
            )]
        }
        "function_call" | "custom_tool_call" => {
            let body = if kind == "custom_tool_call" {
                &value["input"]
            } else {
                &value["arguments"]
            };
            let name = value["name"].as_str().unwrap_or_default();
            vec![item(
                Category::ToolCalls,
                json_tokens(body) + text_tokens(name),
                call_label(&call_info(value), "call"),
            )]
        }
        "function_call_output" | "custom_tool_call_output" => {
            let output = &value["output"];
            let images = image_parts(output) as u64;
            let tokens = match output {
                Value::Array(_) => text_tokens(&content_text(output)) + images * IMAGE_TOKENS,
                other => json_tokens(other),
            };
            let label = match value["call_id"].as_str().and_then(|id| calls.get(id)) {
                Some(call) => call_label(call, "output"),
                None => "Tool output".to_owned(),
            };
            vec![item(Category::ToolResults, tokens, label)]
        }
        other => vec![item(
            Category::Other,
            json_tokens(value),
            if other.is_empty() {
                "Other input".to_owned()
            } else {
                other.replace('_', " ")
            },
        )],
    }
}

/// A user message split into its own text and each attachment. Text files
/// are inlined after the text (joined by blank lines); images are parts.
fn user_items(
    value: &Value,
    text: &str,
    attachments: &[Attachment],
    message: Option<usize>,
) -> Vec<Item> {
    let mut items = Vec::new();
    let mut inlined = 0;
    for attachment in attachments {
        if let Some(block) = attachment.inline_text() {
            inlined += block.len() + 2;
            items.push(Item {
                category: Category::Attachments,
                tokens: text_tokens(&block),
                label: format!("File: {}", attachment.name),
                message,
            });
        }
    }
    let images: Vec<&Attachment> = attachments.iter().filter(|a| a.is_image()).collect();
    for index in 0..image_parts(&value["content"]) {
        let name = images.get(index).map_or("image", |a| a.name.as_str());
        items.push(Item {
            category: Category::Attachments,
            tokens: IMAGE_TOKENS,
            label: format!("Image: {name}"),
            message,
        });
    }
    let own = text.len().saturating_sub(inlined);
    let own_text = &text[..text.floor_char_boundary(own)];
    items.insert(
        0,
        Item {
            category: Category::User,
            tokens: chars_tokens(own) + ITEM_OVERHEAD,
            label: format!("Your message: {}", clip(&first_line(own_text), 48)),
            message,
        },
    );
    items
}

/// The text of a content array (or a plain string), parts joined.
fn content_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

/// How many image parts a content array holds.
fn image_parts(content: &Value) -> usize {
    content.as_array().map_or(0, |parts| {
        parts
            .iter()
            .filter(|part| part["type"] == "input_image")
            .count()
    })
}

/// What decides whether a cached analysis still holds.
#[derive(Clone, Debug, PartialEq)]
struct Key {
    chat: Option<ChatId>,
    model: String,
    window: u64,
    messages: usize,
    summarized: usize,
    /// The last message's items and status, which change as a turn goes on.
    last_items: usize,
    last_streaming: bool,
    reported: Option<u64>,
    /// What the environment in the system prompt depends on.
    workdir: PathBuf,
    permission_mode: PermissionMode,
}

/// The context panel: whether it's open, and its last analysis.
#[derive(Default)]
pub struct ContextPanel {
    pub open: bool,
    cache: Option<(Key, Instant, Analysis)>,
}

impl ContextPanel {
    /// The open chat's latest measured context, if any.
    pub fn analysis(&self) -> Option<&Analysis> {
        self.cache.as_ref().map(|(_, _, analysis)| analysis)
    }
}

impl AgentApp {
    /// Opens or closes the context panel.
    pub(super) fn toggle_context_panel(&mut self) {
        let panel = &mut self.context.panel;
        panel.open = !panel.open;
        if panel.open {
            // Measure afresh each time it opens.
            panel.cache = None;
        }
    }

    /// Draws the context panel for the open chat while it's open. The chat is
    /// measured again only when it changed (or every few seconds), not every frame.
    pub(super) fn context_panel(&mut self, ctx: &egui::Context) -> Vec<Action> {
        if !self.context.panel.open {
            return Vec::new();
        }
        self.refresh_analysis();
        let meter = self.context_meter().unwrap_or_default();
        let panel = &mut self.context.panel;
        let Some((_, _, analysis)) = &panel.cache else {
            // No model to measure against.
            panel.open = false;
            return Vec::new();
        };
        let props = PanelProps {
            analysis,
            can_compact: meter.can_compact,
            compacting: meter.compacting,
        };
        context_panel::show(ctx, &mut panel.open, props)
    }

    /// Measures the open chat's context again when it changed (or every few
    /// seconds); the context panel and the info panel read the result.
    pub(super) fn refresh_analysis(&mut self) {
        let Some((slug, window)) = self
            .current_model()
            .map(|m| (m.slug.clone(), m.context_window()))
        else {
            self.context.panel.cache = None;
            return;
        };
        let id = self.current.as_deref();
        let conversation = id
            .and_then(|id| self.chats.get(id))
            .map_or(&self.blank, |chat| &chat.conversation);
        let last = conversation.messages().last();
        let key = Key {
            chat: id.map(str::to_owned),
            model: slug,
            window,
            messages: conversation.messages().len(),
            summarized: conversation.summarized(),
            last_items: last.map_or(0, |m| m.items.len()),
            last_streaming: last.is_some_and(|m| m.status == Status::Streaming),
            reported: last_reported(conversation).map(|(_, tokens)| tokens),
            workdir: self.workdir_for(id),
            permission_mode: self.permission_mode,
        };
        let fresh = self
            .context
            .panel
            .cache
            .as_ref()
            .is_some_and(|(k, at, _)| *k == key && at.elapsed() < REFRESH_AFTER);
        if fresh {
            return;
        }
        // Building the request copies the whole conversation, so only now.
        let Some(request) = self.chat_request(id, conversation) else {
            self.context.panel.cache = None;
            return;
        };
        let analysis = Analysis::new(&request, conversation, window);
        self.context.panel.cache = Some((key, Instant::now(), analysis));
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::attachment::AttachmentContent;
    use crate::codex::{Usage, conversation_input};

    fn request(conversation: &Conversation, tools: Vec<Value>) -> ChatRequest {
        ChatRequest {
            model: "test".into(),
            effort: None,
            input: conversation_input(conversation),
            tools,
            parallel_tool_calls: false,
            environment: "Environment: test".into(),
        }
    }

    /// A finished reply that ran `cargo test` and answered, reporting
    /// `context_tokens` if given.
    fn tool_reply(c: &mut Conversation, output: &str, context_tokens: Option<u64>) {
        c.start_reply();
        let reply = c.streaming_reply().unwrap();
        reply.usage = context_tokens.map(|context_tokens| Usage {
            context_tokens,
            requests: 1,
            ..Default::default()
        });
        reply.items = vec![
            json!({"type": "reasoning", "summary": [], "encrypted_content": "x".repeat(40)}),
            json!({"type": "function_call", "call_id": "c1", "name": "exec_command",
                   "arguments": "{\"cmd\":\"cargo test\"}"}),
            json!({"type": "function_call_output", "call_id": "c1", "output": output}),
            json!({"type": "message", "role": "assistant",
                   "content": [{"type": "output_text", "text": "All tests pass."}]}),
        ];
        reply.push_text("All tests pass.");
        c.finish_reply(Status::Done);
    }

    #[test]
    fn sorts_every_item_into_a_category() {
        let mut c = Conversation::default();
        c.push_user("run the tests".into());
        tool_reply(&mut c, &"ok\n".repeat(400), None);
        let tools = vec![json!({"type": "function", "name": "exec_command"})];
        let analysis = Analysis::new(&request(&c, tools), &c, 100_000);

        assert!(analysis.calibration.is_none());
        let categories: Vec<Category> = analysis.items.iter().map(|i| i.category).collect();
        assert_eq!(
            categories,
            vec![
                Category::System,
                Category::Tools,
                Category::User,
                Category::Reasoning,
                Category::ToolCalls,
                Category::ToolResults,
                Category::Assistant,
            ]
        );
        // 1200 characters of output, about 300 tokens, plus framing.
        assert_eq!(analysis.total(Category::ToolResults), 300 + ITEM_OVERHEAD);
        assert_eq!(analysis.total(Category::Reasoning), 10 + ITEM_OVERHEAD);

        let largest = analysis.largest(1)[0];
        assert_eq!(largest.label, "exec_command output: cargo test");
        assert_eq!(largest.message, Some(1));
        assert_eq!(analysis.items[4].label, "exec_command call: cargo test");
        assert_eq!(analysis.items[2].label, "Your message: run the tests");
        assert_eq!(analysis.items[6].label, "Reply: All tests pass.");
        assert_eq!(analysis.free(), 100_000 - analysis.used());
    }

    #[test]
    fn project_instructions_are_items_of_their_own() {
        use crate::project_docs::{DocFile, ProjectDocs, Scope};

        let c = Conversation::default();
        let docs = ProjectDocs {
            files: vec![DocFile {
                path: "/work/agent-rs/AGENTS.md".into(),
                scope: Scope::Project,
                text: "x".repeat(4000),
                truncated: false,
            }],
        };
        let mut with_docs = request(&c, Vec::new());
        with_docs.environment.push_str(&docs.prompt_section());
        let plain = Analysis::new(&request(&c, Vec::new()), &c, 100_000);
        let analysis = Analysis::new(&with_docs, &c, 100_000);

        let item = &analysis.items[1];
        assert_eq!(item.category, Category::Instructions);
        assert_eq!(item.label, "AGENTS.md in agent-rs");
        assert!(item.tokens > 1000);
        // What isn't in the file (the section's header) stays with the system prompt.
        let system = analysis.total(Category::System);
        assert!(system > plain.total(Category::System));
        assert!(system < plain.total(Category::System) + 100);
        assert_eq!(analysis.used(), system + item.tokens);
    }

    #[test]
    fn splits_attachments_from_the_message() {
        let file = Attachment {
            name: "main.rs".into(),
            path: Some("/src/main.rs".into()),
            content: AttachmentContent::Text("x".repeat(800)),
        };
        let image = Attachment {
            name: "shot.png".into(),
            path: None,
            content: AttachmentContent::Image {
                mime: "image/png".into(),
                data: "AAAA".into(),
            },
        };
        let mut c = Conversation::default();
        c.push_user_with("what is this?".into(), vec![file, image]);
        let analysis = Analysis::new(&request(&c, Vec::new()), &c, 100_000);

        let user = &analysis.items[1];
        assert_eq!(user.category, Category::User);
        // "what is this?" alone: 13 characters.
        assert_eq!(user.tokens, chars_tokens(13) + ITEM_OVERHEAD);
        let labels: Vec<&str> = analysis.items[2..]
            .iter()
            .map(|i| i.label.as_str())
            .collect();
        assert_eq!(labels, vec!["File: main.rs", "Image: shot.png"]);
        assert!(analysis.total(Category::Attachments) > 200 + IMAGE_TOKENS);
        assert!(
            analysis
                .items
                .iter()
                .all(|i| i.message.is_none_or(|m| m == 0))
        );
    }

    #[test]
    fn counts_viewed_images_as_tool_results() {
        let mut c = Conversation::default();
        c.push_user("look at the screenshot".into());
        c.start_reply();
        let reply = c.streaming_reply().unwrap();
        reply.items = vec![json!({"type": "function_call", "call_id": "c1",
                                  "name": "view_image", "arguments": "{\"path\":\"shot.png\"}"})];
        reply.parts = serde_json::from_value(json!([{"Tool": {
            "call_id": "c1", "name": "view_image", "arguments": "{}", "kind": "Read",
            "command": "View image shot.png", "workdir": null, "state": "Finished",
            "result": "Attached image /tmp/shot.png, 2×1 px.",
            "image": {"name": "shot.png", "path": "/tmp/shot.png",
                      "content": {"Image": {"mime": "image/png", "data": "AAAA"}}}}}]))
        .unwrap();
        reply.answer_tools();
        c.finish_reply(Status::Done);
        let analysis = Analysis::new(&request(&c, Vec::new()), &c, 100_000);

        let output = analysis
            .items
            .iter()
            .find(|i| i.category == Category::ToolResults)
            .unwrap();
        assert_eq!(output.label, "view_image output: shot.png");
        assert!(output.tokens >= IMAGE_TOKENS);
        assert_eq!(analysis.total(Category::Attachments), 0);
    }

    #[test]
    fn counts_the_summary_not_the_messages_it_replaces() {
        let mut c = Conversation::default();
        c.push_user("one".into());
        tool_reply(&mut c, &"y".repeat(4000), None);
        c.compact("They ran the tests.".into(), 2);
        c.push_user("two".into());
        let analysis = Analysis::new(&request(&c, Vec::new()), &c, 100_000);

        assert_eq!(analysis.total(Category::ToolResults), 0);
        assert!(analysis.total(Category::Summary) > 0);
        let user = analysis
            .items
            .iter()
            .find(|i| i.category == Category::User)
            .unwrap();
        // The new message keeps its place in the transcript.
        assert_eq!(user.message, Some(2));
    }

    #[test]
    fn calibrates_to_the_reported_usage() {
        let chat = |context_tokens| {
            let mut c = Conversation::default();
            c.push_user("run the tests".into());
            tool_reply(&mut c, &"ok\n".repeat(400), context_tokens);
            c
        };
        let c = chat(None);
        let raw = Analysis::new(&request(&c, Vec::new()), &c, 100_000).used();

        // The reply reports twice what the text suggests.
        let c = chat(Some(raw * 2));
        let analysis = Analysis::new(&request(&c, Vec::new()), &c, 100_000);
        let calibration = analysis.calibration.unwrap();
        assert_eq!(calibration.reported, raw * 2);
        assert!((calibration.scale - 2.0).abs() < 0.01);
        assert!(analysis.used().abs_diff(raw * 2) <= analysis.items.len() as u64);

        // A later message isn't part of what the reply saw.
        let mut c = c;
        c.push_user("x".repeat(4000));
        let later = Analysis::new(&request(&c, Vec::new()), &c, 100_000);
        assert!((later.calibration.unwrap().scale - 2.0).abs() < 0.01);

        // A wild report is capped.
        let c = chat(Some(raw * 100));
        let analysis = Analysis::new(&request(&c, Vec::new()), &c, 100_000);
        assert_eq!(analysis.calibration.unwrap().scale, MAX_SCALE);
    }

    #[test]
    fn suggests_compacting_when_full_or_tool_heavy() {
        let item = |category, tokens, message| Item {
            category,
            tokens,
            label: "exec_command output: cargo test".into(),
            message,
        };
        let analysis = Analysis {
            window: 100_000,
            items: vec![
                item(Category::System, 2_000, None),
                item(Category::ToolResults, 78_000, Some(1)),
            ],
            calibration: None,
        };
        let suggestions = analysis.suggestions(true);
        assert_eq!(suggestions.len(), 3);
        assert!(suggestions[0].text.contains("80% full"));
        assert!(suggestions[1].text.starts_with("Tool results take 98%"));
        assert!(
            suggestions[2]
                .text
                .contains("exec_command output: cargo test, takes 78%")
        );
        assert!(suggestions.iter().all(|s| s.compact));
        assert!(analysis.suggestions(false).iter().all(|s| !s.compact));

        let light = Analysis {
            window: 100_000,
            items: vec![item(Category::User, 1_000, Some(0))],
            calibration: None,
        };
        assert!(light.suggestions(true).is_empty());
    }

    #[test]
    fn labels_calls_by_their_main_argument() {
        let call = |name: &str, args: &str| json!({"type": "function_call", "call_id": "c", "name": name, "arguments": args});
        let label = |item: &Value| call_label(&call_info(item), "call");
        assert_eq!(
            label(&call("read_files", r#"{"paths":["a.rs","b.rs"]}"#)),
            "read_files call: a.rs, b.rs"
        );
        assert_eq!(label(&call("list_dir", "{}")), "list_dir call");
        let patch = json!({"type": "custom_tool_call", "call_id": "c", "name": "apply_patch",
            "input": "*** Begin Patch\n*** Update File: src/main.rs\n@@\n*** End Patch"});
        assert_eq!(label(&patch), "apply_patch call: Update File: src/main.rs");
        assert_eq!(clip("abcdef", 4), "abc…");
        assert_eq!(clip("abc", 4), "abc");
    }
}
