//! The conversation info panel's overview: what the chat is and how it is
//! set up, the tokens its replies used, and what its tools did (with links
//! to the files it changed).

use std::collections::HashMap;

use eframe::egui::{self, RichText, Sense};

use super::{InspectorProps, empty, row, section, subheading};
use crate::app::action::Action;
use crate::app::theme;
use crate::app::views::chat::time;
use crate::app::views::context_meter::format_tokens;
use crate::codex::Usage;
use crate::conversation::{Message, Part, Role, Status, ToolKind, ToolState};
use crate::permissions::PermissionMode;

/// Most changed files listed before "+N more".
const MAX_FILES: usize = 12;

/// Patch lines that name a file (see `tools::patch`).
const ADD: &str = "*** Add File: ";
const DELETE: &str = "*** Delete File: ";
const UPDATE: &str = "*** Update File: ";
const MOVE: &str = "*** Move to: ";

/// Draws the Conversation, Usage and Tools sections.
pub(super) fn show(ui: &mut egui::Ui, props: &InspectorProps<'_>, actions: &mut Vec<Action>) {
    let messages = props.conversation.messages();
    conversation(ui, props, messages);
    usage(ui, messages);
    tools(ui, messages, actions);
}

// Conversation

fn conversation(ui: &mut egui::Ui, props: &InspectorProps<'_>, messages: &[Message]) {
    let state = turn_state(props.busy, messages);
    section(ui, "Conversation", Some(state), |ui| {
        match props.chat {
            Some(chat) if !messages.is_empty() => {
                row(ui, "Title", chat.title.as_str());
                let started = time::short(chat.created_at);
                if !started.is_empty() {
                    row(ui, "Started", started);
                }
                let last = messages
                    .iter()
                    .map(|m| m.created_at)
                    .max()
                    .unwrap_or(0)
                    .max(chat.updated_at);
                let last = time::short(last);
                if !last.is_empty() {
                    row(ui, "Last activity", last);
                }
                let counts = MessageCounts::of(messages);
                row(
                    ui,
                    "Messages",
                    format!("{} you · {} assistant", counts.user, counts.assistant),
                );
                if counts.notices > 0 {
                    row(ui, "Task notices", counts.notices.to_string());
                }
            }
            _ => empty(ui, "New chat: nothing sent yet."),
        }
        let model = props
            .model
            .map_or(props.model_slug, |m| m.display_name.as_str());
        row(ui, "Model", model);
        let default_effort = props.model.and_then(|m| m.default_effort.as_deref());
        row(ui, "Reasoning", effort_label(props.effort, default_effort));
        row(ui, "Permissions", mode_label(props.permission_mode));
    });
}

/// What the turn is doing: waiting on the user, working, or how it ended.
fn turn_state(busy: bool, messages: &[Message]) -> &'static str {
    let Some(last) = messages.last() else {
        return "New chat";
    };
    let waiting = last.tools().find_map(|run| match run.state {
        ToolState::Pending => Some("Needs approval"),
        ToolState::Asking => Some("Waiting for you"),
        _ => None,
    });
    if let Some(waiting) = waiting {
        return waiting;
    }
    if busy || last.status == Status::Streaming {
        return "Working…";
    }
    match (&last.role, &last.status) {
        (Role::Assistant, Status::Stopped) => "Stopped",
        (Role::Assistant, Status::Failed(_)) => "Failed",
        (Role::Assistant, Status::Incomplete(_)) => "Ended early",
        _ => "Idle",
    }
}

/// How many messages the user sent, the assistant wrote, and the app wrote
/// about background tasks.
#[derive(Debug, Default, PartialEq)]
struct MessageCounts {
    user: usize,
    assistant: usize,
    notices: usize,
}

impl MessageCounts {
    fn of(messages: &[Message]) -> Self {
        let mut counts = Self::default();
        for message in messages {
            match message.role {
                Role::User if message.notice => counts.notices += 1,
                Role::User => counts.user += 1,
                Role::Assistant => counts.assistant += 1,
            }
        }
        counts
    }
}

/// The chosen effort, or the model's default.
fn effort_label(effort: Option<&str>, default: Option<&str>) -> String {
    match (effort, default) {
        (Some(effort), _) => effort.to_owned(),
        (None, Some(default)) => format!("default ({default})"),
        (None, None) => "default".to_owned(),
    }
}

fn mode_label(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Ask => "Ask",
        PermissionMode::Auto => "Auto",
        PermissionMode::Bypass => "Bypass",
    }
}

// Usage

fn usage(ui: &mut egui::Ui, messages: &[Message]) {
    let total = total_usage(messages);
    let summary = total.map(|u| format!("{} tokens", format_tokens(u.total_tokens)));
    section(ui, "Usage", summary.as_deref(), |ui| match total {
        Some(total) => {
            row(
                ui,
                "Input",
                with_part(total.input_tokens, total.cached_input_tokens, "cached"),
            );
            row(
                ui,
                "Output",
                with_part(total.output_tokens, total.reasoning_tokens, "reasoning"),
            );
            row(ui, "Requests", total.requests.to_string());
        }
        None => empty(ui, "No replies yet."),
    });
}

/// The usage of every reply, summed; `None` if no reply reported any.
fn total_usage(messages: &[Message]) -> Option<Usage> {
    messages
        .iter()
        .filter_map(|m| m.usage.as_ref())
        .fold(None, |total: Option<Usage>, usage| {
            let mut total = total.unwrap_or_default();
            total.add(usage);
            Some(total)
        })
}

/// "120k (80k cached)", or just "120k" when the part is zero.
fn with_part(tokens: u64, part: u64, what: &str) -> String {
    if part == 0 {
        format_tokens(tokens)
    } else {
        format!("{} ({} {what})", format_tokens(tokens), format_tokens(part))
    }
}

// Tools

fn tools(ui: &mut egui::Ui, messages: &[Message], actions: &mut Vec<Action>) {
    let stats = ToolStats::of(messages);
    let total = stats.total();
    let summary = match total {
        0 => None,
        1 => Some("1 call".to_owned()),
        n => Some(format!("{n} calls")),
    };
    section(ui, "Tools", summary.as_deref(), |ui| {
        if total == 0 {
            empty(ui, "No tool calls yet.");
            return;
        }
        for (label, count) in stats.rows() {
            row(ui, label, count.to_string());
        }
        if stats.failed > 0 {
            let error = ui.visuals().error_fg_color;
            row(
                ui,
                "Failed",
                RichText::new(stats.failed.to_string()).color(error),
            );
        }
        if stats.denied > 0 {
            row(ui, "Denied", stats.denied.to_string());
        }
        if !stats.files.is_empty() {
            subheading(ui, &format!("Files changed ({})", stats.files.len()));
            for file in stats.files.iter().take(MAX_FILES) {
                if let Some(index) = file_link(ui, file) {
                    actions.push(Action::ShowMessage(index));
                }
            }
            let more = stats.files.len().saturating_sub(MAX_FILES);
            if more > 0 {
                empty(ui, &format!("+{more} more"));
            }
        }
    });
}

/// One changed file: its name as a link, then its folder, muted. Returns
/// the message to show when clicked.
fn file_link(ui: &mut egui::Ui, file: &ChangedFile) -> Option<usize> {
    let muted = theme::muted(ui.visuals());
    let link = ui.visuals().hyperlink_color;
    let (name, dir) = split_path(&file.path);
    let edits = match file.edits {
        1 => "1 edit".to_owned(),
        n => format!("{n} edits"),
    };
    let hover = format!("{}\n{edits}. Click to show the latest one.", file.path);
    let clicked = ui
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let name = ui
                .add(
                    egui::Label::new(RichText::new(name).small().color(link)).sense(Sense::click()),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(&hover);
            if !dir.is_empty() {
                ui.add(egui::Label::new(RichText::new(dir).small().color(muted)).truncate());
            }
            name.clicked()
        })
        .inner;
    clicked.then_some(file.message)
}

/// A path's file name and its folder: `src/app/mod.rs` → (`mod.rs`, `src/app`).
fn split_path(path: &str) -> (&str, &str) {
    let path = path.trim_end_matches('/');
    match path.rfind('/') {
        Some(at) => (&path[at + 1..], &path[..at]),
        None => (path, ""),
    }
}

/// A file the chat's patches changed.
#[derive(Debug, PartialEq)]
struct ChangedFile {
    path: String,
    /// The message holding the latest patch that touched it.
    message: usize,
    /// How many applied patches touched it.
    edits: usize,
}

/// Tool calls in a conversation, by kind, and the files they changed.
#[derive(Debug, Default)]
struct ToolStats {
    commands: usize,
    edits: usize,
    reads: usize,
    searches: usize,
    mcp: usize,
    agents: usize,
    tasks: usize,
    plans: usize,
    questions: usize,
    /// Calls that ran and failed, or were malformed.
    failed: usize,
    denied: usize,
    /// Most recently changed first.
    files: Vec<ChangedFile>,
}

impl ToolStats {
    fn of(messages: &[Message]) -> Self {
        let mut stats = Self::default();
        // Path → its place in `files`.
        let mut seen: HashMap<String, usize> = HashMap::new();
        for (index, message) in messages.iter().enumerate() {
            for part in &message.parts {
                let run = match part {
                    Part::Tool(run) => run,
                    Part::Search(_) => {
                        stats.searches += 1;
                        continue;
                    }
                    _ => continue,
                };
                *match run.kind {
                    ToolKind::Shell => &mut stats.commands,
                    ToolKind::Patch => &mut stats.edits,
                    ToolKind::Read => &mut stats.reads,
                    ToolKind::Mcp => &mut stats.mcp,
                    ToolKind::Agent => &mut stats.agents,
                    ToolKind::Task | ToolKind::Input => &mut stats.tasks,
                    ToolKind::Plan => &mut stats.plans,
                    ToolKind::Ask => &mut stats.questions,
                } += 1;
                let ok = run.exit_code == Some(0);
                match run.state {
                    ToolState::Finished if !ok => stats.failed += 1,
                    ToolState::Invalid => stats.failed += 1,
                    ToolState::Denied => stats.denied += 1,
                    _ => {}
                }
                if run.kind == ToolKind::Patch && run.state == ToolState::Finished && ok {
                    for path in patch_paths(&run.command) {
                        match seen.get(&path) {
                            Some(&at) => {
                                let file = &mut stats.files[at];
                                file.message = index;
                                file.edits += 1;
                            }
                            None => {
                                seen.insert(path.clone(), stats.files.len());
                                stats.files.push(ChangedFile {
                                    path,
                                    message: index,
                                    edits: 1,
                                });
                            }
                        }
                    }
                }
            }
        }
        // Stable, so files changed in the same message keep the patch's order.
        stats
            .files
            .sort_by_key(|file| std::cmp::Reverse(file.message));
        stats
    }

    fn total(&self) -> usize {
        self.rows().iter().map(|(_, count)| count).sum()
    }

    /// The kinds that have calls, as (label, count).
    fn rows(&self) -> Vec<(&'static str, usize)> {
        [
            ("Commands", self.commands),
            ("File edits", self.edits),
            ("File reads", self.reads),
            ("Web searches", self.searches),
            ("MCP calls", self.mcp),
            ("Sub-agents", self.agents),
            ("Task checks", self.tasks),
            ("Plan updates", self.plans),
            ("Questions", self.questions),
        ]
        .into_iter()
        .filter(|(_, count)| *count > 0)
        .collect()
    }
}

/// The files a patch touches, in order, each once; a moved file counts
/// under its new path.
fn patch_paths(patch: &str) -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    for line in patch.lines() {
        let line = line.trim_end();
        if let Some(dest) = line.strip_prefix(MOVE) {
            // Replaces the `Update File` line just before it.
            paths.pop();
            paths.push(dest.trim().to_owned());
            continue;
        }
        let path = [ADD, DELETE, UPDATE]
            .iter()
            .find_map(|prefix| line.strip_prefix(prefix));
        if let Some(path) = path.map(str::trim).filter(|p| !p.is_empty()) {
            paths.push(path.to_owned());
        }
    }
    let mut unique = Vec::with_capacity(paths.len());
    for path in paths {
        if !unique.contains(&path) {
            unique.push(path);
        }
    }
    unique
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::{Conversation, ToolRun};

    fn run(kind: ToolKind, state: ToolState, exit_code: Option<i32>, command: &str) -> Part {
        Part::Tool(ToolRun {
            call_id: "call".into(),
            name: "tool".into(),
            arguments: String::new(),
            kind,
            custom: false,
            command: command.into(),
            workdir: None,
            state,
            output: String::new(),
            exit_code,
            // Ending the reply cancels calls with no result.
            result: Some("done".into()),
            auto_approved: false,
            auto_check: Default::default(),
            task: None,
        })
    }

    /// Adds a user message, then an assistant reply holding `parts` that
    /// used `usage`; the reply is left in progress unless `finish`.
    fn reply(
        conversation: &mut Conversation,
        parts: Vec<Part>,
        usage: Option<Usage>,
        finish: bool,
    ) {
        conversation.push_user("hi".into());
        conversation.start_reply();
        if let Some(reply) = conversation.streaming_reply() {
            reply.parts = parts;
            reply.usage = usage;
        }
        if finish {
            conversation.finish_reply(Status::Done);
        }
    }

    /// A finished exchange for each entry of `replies`.
    fn conversation(replies: Vec<Vec<Part>>) -> Conversation {
        let mut conversation = Conversation::default();
        for parts in replies {
            reply(&mut conversation, parts, None, true);
        }
        conversation
    }

    #[test]
    fn labels_effort_and_mode() {
        assert_eq!(effort_label(Some("high"), Some("medium")), "high");
        assert_eq!(effort_label(None, Some("medium")), "default (medium)");
        assert_eq!(effort_label(None, None), "default");
        assert_eq!(mode_label(PermissionMode::Bypass), "Bypass");
    }

    #[test]
    fn counts_messages_and_notices() {
        let mut conversation = conversation(vec![vec![], vec![]]);
        conversation.push_notice("<task-notification>".into());
        assert_eq!(
            MessageCounts::of(conversation.messages()),
            MessageCounts {
                user: 2,
                assistant: 2,
                notices: 1
            }
        );
    }

    #[test]
    fn turn_state_follows_the_last_message() {
        assert_eq!(turn_state(false, &[]), "New chat");
        let done = conversation(vec![vec![]]);
        assert_eq!(turn_state(false, done.messages()), "Idle");
        assert_eq!(turn_state(true, done.messages()), "Working…");
        let mut pending = Conversation::default();
        let call = run(ToolKind::Shell, ToolState::Pending, None, "ls");
        reply(&mut pending, vec![call], None, false);
        assert_eq!(turn_state(true, pending.messages()), "Needs approval");
    }

    #[test]
    fn sums_usage_over_replies() {
        let one = Usage {
            input_tokens: 1_000,
            cached_input_tokens: 400,
            output_tokens: 200,
            reasoning_tokens: 50,
            total_tokens: 1_200,
            requests: 2,
            context_tokens: 1_200,
        };
        let mut conversation = conversation(vec![vec![]]);
        assert_eq!(total_usage(conversation.messages()), None);
        reply(&mut conversation, vec![], Some(one), true);
        reply(&mut conversation, vec![], Some(one), true);
        let total = total_usage(conversation.messages()).unwrap();
        assert_eq!(total.input_tokens, 2_000);
        assert_eq!(total.cached_input_tokens, 800);
        assert_eq!(total.total_tokens, 2_400);
        assert_eq!(total.requests, 4);
        assert_eq!(with_part(2_000, 800, "cached"), "2k (800 cached)");
        assert_eq!(with_part(200, 0, "reasoning"), "200");
    }

    #[test]
    fn reads_the_paths_a_patch_touches() {
        let patch = "*** Begin Patch\n\
*** Add File: new.txt\n\
+*** Add File: not-a-file.txt\n\
*** Update File: src/app.py\n\
*** Move to: src/main.py\n\
@@\n\
-a\n\
+b\n\
*** Update File: README.md\n\
@@\n\
-x\n\
+y\n\
*** Delete File: old.txt\n\
*** Update File: README.md\n\
@@\n\
-y\n\
+z\n\
*** End Patch";
        assert_eq!(
            patch_paths(patch),
            ["new.txt", "src/main.py", "README.md", "old.txt"]
        );
        assert!(patch_paths("not a patch").is_empty());
    }

    #[test]
    fn counts_tools_and_lists_changed_files() {
        let edit = |path: &str| {
            format!("*** Begin Patch\n*** Update File: {path}\n@@\n-a\n+b\n*** End Patch")
        };
        let conversation = conversation(vec![
            vec![
                run(ToolKind::Shell, ToolState::Finished, Some(0), "ls"),
                run(ToolKind::Shell, ToolState::Finished, Some(2), "false"),
                run(ToolKind::Patch, ToolState::Finished, Some(0), &edit("a.rs")),
                run(ToolKind::Patch, ToolState::Finished, Some(0), &edit("b.rs")),
            ],
            vec![
                run(ToolKind::Patch, ToolState::Denied, None, &edit("c.rs")),
                run(ToolKind::Patch, ToolState::Finished, Some(1), &edit("d.rs")),
                run(ToolKind::Patch, ToolState::Finished, Some(0), &edit("a.rs")),
                run(ToolKind::Read, ToolState::Invalid, None, ""),
            ],
        ]);
        let stats = ToolStats::of(conversation.messages());
        assert_eq!(stats.commands, 2);
        assert_eq!(stats.edits, 5);
        assert_eq!(stats.reads, 1);
        assert_eq!(stats.total(), 8);
        assert_eq!(stats.failed, 3);
        assert_eq!(stats.denied, 1);
        assert_eq!(
            stats.files,
            [
                ChangedFile {
                    path: "a.rs".into(),
                    message: 3,
                    edits: 2
                },
                ChangedFile {
                    path: "b.rs".into(),
                    message: 1,
                    edits: 1
                },
            ]
        );
        assert_eq!(
            stats.rows(),
            [("Commands", 2), ("File edits", 5), ("File reads", 1)]
        );
    }

    #[test]
    fn splits_paths_into_name_and_folder() {
        assert_eq!(split_path("src/app/mod.rs"), ("mod.rs", "src/app"));
        assert_eq!(split_path("README.md"), ("README.md", ""));
        assert_eq!(split_path("/abs/dir/"), ("dir", "/abs"));
    }
}
