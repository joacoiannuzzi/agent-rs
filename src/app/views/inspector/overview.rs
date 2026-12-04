//! The conversation info panel's overview: what the chat is and how it is
//! set up (with menus to change the model, effort and permissions), the
//! tokens its replies used, and what its tools did (with links to the files
//! it changed).

use std::collections::HashMap;

use eframe::egui::{self, Color32, RichText, Sense};

use super::{
    InspectorProps, Lead, activity, empty, item, menu_row, pill, pills, section, subheading, tiles,
    title_case,
};
use crate::app::action::Action;
use crate::app::checkpoints::CheckpointAction;
use crate::app::theme::{self, Icon};
use crate::app::views::chat::{SUCCESS, time};
use crate::app::views::context_meter::format_tokens;
use crate::app::views::mcp_settings::WAITING;
use crate::codex::Usage;
use crate::conversation::{Message, Part, Role, Status, ToolKind, ToolState};
use crate::permissions::PermissionMode;

/// Most changed files listed before "+N more".
const MAX_FILES: usize = 8;

/// Patch lines that name a file (see `tools::patch`).
const ADD: &str = "*** Add File: ";
const DELETE: &str = "*** Delete File: ";
const UPDATE: &str = "*** Update File: ";
const MOVE: &str = "*** Move to: ";

/// The approval modes, with what each does.
const MODES: [(PermissionMode, &str, &str); 3] = [
    (
        PermissionMode::Ask,
        "Ask before commands",
        "You approve each command before it runs.",
    ),
    (
        PermissionMode::Auto,
        "Auto-approve safe commands",
        "Read-only commands run at once; a fast model checks the rest.",
    ),
    (
        PermissionMode::Bypass,
        "Bypass permissions",
        "Commands run without asking.",
    ),
];

// ---------------------------------------------------------------------------
// Session

/// The chat, how its turn is going, the model, effort and approval mode
/// (each a menu), and the tokens its replies used.
pub(super) fn session(ui: &mut egui::Ui, props: &InspectorProps<'_>, actions: &mut Vec<Action>) {
    let messages = props.conversation.messages();
    section(ui, "Session", None, |ui| {
        match props.chat {
            Some(chat) if !messages.is_empty() => {
                let counts = MessageCounts::of(messages);
                let value = match counts.user + counts.assistant {
                    1 => "1 message".to_owned(),
                    n => format!("{n} messages"),
                };
                let mut hover = vec![chat.title.clone()];
                let started = time::short(chat.created_at);
                if !started.is_empty() {
                    hover.push(format!("Started {started}"));
                }
                hover.push(format!(
                    "{} from you · {} replies",
                    counts.user, counts.assistant
                ));
                if counts.notices > 0 {
                    hover.push(format!("{} task notices", counts.notices));
                }
                item(
                    ui,
                    Lead::Icon(Icon::Chat),
                    chat.title.as_str(),
                    Some(RichText::new(value)),
                    Sense::hover(),
                )
                .on_hover_text(hover.join("\n"));
            }
            _ => {
                item(
                    ui,
                    Lead::Icon(Icon::Chat),
                    "New chat",
                    Some(RichText::new("Nothing sent yet")),
                    Sense::hover(),
                );
            }
        }

        if !messages.is_empty() {
            status_row(ui, props, messages);
        }
        model_row(ui, props, actions);
        effort_row(ui, props, actions);
        permissions_row(ui, props.permission_mode, actions);
        super::limits::rows(ui, props.limits);

        if let Some(total) = total_usage(messages) {
            tiles(
                ui,
                &[
                    (
                        "Input",
                        format_tokens(total.input_tokens),
                        format!(
                            "Input tokens: {}",
                            with_part(total.input_tokens, total.cached_input_tokens, "cached")
                        ),
                    ),
                    (
                        "Output",
                        format_tokens(total.output_tokens),
                        format!(
                            "Output tokens: {}",
                            with_part(total.output_tokens, total.reasoning_tokens, "reasoning")
                        ),
                    ),
                    (
                        "Requests",
                        total.requests.to_string(),
                        "Requests sent to the model".to_owned(),
                    ),
                ],
            );
        }
    });
}

/// How the latest turn is going, and when the chat last changed.
fn status_row(ui: &mut egui::Ui, props: &InspectorProps<'_>, messages: &[Message]) {
    let state = turn_state(props.busy, messages);
    let last = messages
        .iter()
        .map(|m| m.created_at)
        .max()
        .unwrap_or(0)
        .max(props.chat.map_or(0, |c| c.updated_at));
    let last = Some(time::short(last)).filter(|t| !t.is_empty());
    item(
        ui,
        Lead::Dot(state_color(ui.visuals(), state)),
        state,
        last.map(RichText::new),
        Sense::hover(),
    )
    .on_hover_text("How the latest turn is going, and when the chat last changed");
}

/// The model, a menu of every model once the list has loaded.
fn model_row(ui: &mut egui::Ui, props: &InspectorProps<'_>, actions: &mut Vec<Action>) {
    let text = theme::palette(ui.visuals()).text;
    let name = props
        .model
        .map_or(props.model_slug, |m| m.display_name.as_str());
    let value = RichText::new(name).color(text);
    if props.models.is_empty() {
        item(
            ui,
            Lead::Icon(Icon::Sparkle),
            "Model",
            Some(value),
            Sense::hover(),
        );
        return;
    }
    menu_row(
        ui,
        Lead::Icon(Icon::Sparkle),
        "Model",
        Some(value),
        "Choose the model for this chat",
        |ui| {
            egui::ScrollArea::vertical()
                .max_height(320.0)
                .show(ui, |ui| {
                    // The scroll area starts narrow; without this the check
                    // marks sit beside the names instead of on the right.
                    ui.set_min_width(200.0);
                    for model in props.models {
                        let selected = model.slug == props.model_slug;
                        if theme::menu_item(ui, None, &model.display_name, selected).clicked()
                            && !selected
                        {
                            actions.push(Action::SelectModel(model.slug.clone()));
                        }
                    }
                });
        },
    );
}

/// The reasoning effort, a menu of the levels the model takes. Hidden for
/// models without reasoning control.
fn effort_row(ui: &mut egui::Ui, props: &InspectorProps<'_>, actions: &mut Vec<Action>) {
    let text = theme::palette(ui.visuals()).text;
    let default = props.model.and_then(|m| m.default_effort.as_deref());
    let value = RichText::new(title_case(&effort_label(props.effort, default))).color(text);
    let Some(model) = props.model.filter(|m| !m.efforts.is_empty()) else {
        item(
            ui,
            Lead::Icon(Icon::Gauge),
            "Reasoning",
            Some(value),
            Sense::hover(),
        );
        return;
    };
    let current = props.effort.or(default).unwrap_or_default();
    menu_row(
        ui,
        Lead::Icon(Icon::Gauge),
        "Reasoning",
        Some(value),
        "How long the model thinks before it answers",
        |ui| {
            for level in &model.efforts {
                let selected = level == current;
                if theme::menu_item(ui, None, &title_case(level), selected).clicked() && !selected {
                    actions.push(Action::SelectEffort(level.clone()));
                }
            }
        },
    );
}

/// How commands get approved; picking Bypass asks for confirmation first.
fn permissions_row(ui: &mut egui::Ui, mode: PermissionMode, actions: &mut Vec<Action>) {
    let visuals = ui.visuals();
    let (value, lead) = match mode {
        PermissionMode::Bypass => {
            let warn = visuals.warn_fg_color;
            (
                RichText::new(mode_label(mode)).color(warn),
                Lead::Tinted(Icon::Shield, warn),
            )
        }
        _ => (
            RichText::new(mode_label(mode)).color(theme::palette(visuals).text),
            Lead::Icon(Icon::Shield),
        ),
    };
    let hover = MODES.iter().find(|(m, ..)| *m == mode).map_or("", |m| m.2);
    menu_row(ui, lead, "Permissions", Some(value), hover, |ui| {
        ui.set_min_width(230.0);
        for (choice, label, hint) in MODES {
            let selected = choice == mode;
            if theme::menu_item(ui, None, label, selected)
                .on_hover_text(hint)
                .clicked()
                && !selected
            {
                actions.push(match choice {
                    PermissionMode::Bypass => Action::AskBypassPermissions,
                    choice => Action::SetPermissionMode(choice),
                });
            }
        }
    });
}

/// The dot before the turn's state.
fn state_color(visuals: &egui::Visuals, state: &str) -> Color32 {
    match state {
        "Working…" => theme::ACCENT,
        "Needs approval" | "Waiting for you" => WAITING,
        "Failed" => visuals.error_fg_color,
        "Idle" => SUCCESS,
        _ => theme::muted(visuals),
    }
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
        (Role::Assistant, Status::RoundLimit(_)) => "Paused",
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

// Activity

/// What the chat's tools did: calls by kind, the files they changed (each
/// a link to its latest edit) and the latest calls.
pub(super) fn activity(ui: &mut egui::Ui, props: &InspectorProps<'_>, actions: &mut Vec<Action>) {
    let messages = props.conversation.messages();
    let stats = ToolStats::of(messages);
    let total = stats.total();
    let summary = match total {
        0 => None,
        1 => Some("1 tool call".to_owned()),
        n => Some(format!("{n} tool calls")),
    };
    section(ui, "Activity", summary.as_deref(), |ui| {
        if total == 0 {
            empty(ui, "No tool calls yet.");
            return;
        }
        pills(ui, |ui| {
            for (label, count) in stats.rows() {
                pill(ui, &format!("{label} · {count}"));
            }
        });
        if stats.failed > 0 || stats.denied > 0 {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                if stats.failed > 0 {
                    theme::status_label(
                        ui,
                        &format!("{} failed", stats.failed),
                        ui.visuals().error_fg_color,
                        true,
                    );
                }
                if stats.denied > 0 {
                    ui.add_space(8.0);
                    theme::status_label(
                        ui,
                        &format!("{} denied", stats.denied),
                        theme::muted(ui.visuals()),
                        false,
                    );
                }
            });
        }
        if !stats.files.is_empty() {
            subheading(ui, &format!("Files changed · {}", stats.files.len()));
            for file in stats.files.iter().take(MAX_FILES) {
                if file_row(ui, file) {
                    actions.push(Action::Checkpoint(CheckpointAction::ReviewFile {
                        path: file.path.clone(),
                        message: file.message,
                    }));
                }
            }
            let more = stats.files.len().saturating_sub(MAX_FILES);
            if more > 0 {
                empty(ui, &format!("+{more} more"));
            }
        }
        subheading(ui, "Recent");
        activity::recent_tools_list(ui, messages, actions);
    });
}

/// One changed file: its name, then its folder, muted. Returns whether it
/// was clicked (to show its changes).
fn file_row(ui: &mut egui::Ui, file: &ChangedFile) -> bool {
    let (name, dir) = split_path(&file.path);
    let edits = match file.edits {
        1 => "1 edit".to_owned(),
        n => format!("{n} edits"),
    };
    let hover = format!("{}\n{edits}. Click to review the changes.", file.path);
    let value = (!dir.is_empty()).then(|| RichText::new(dir));
    item(ui, Lead::Icon(Icon::File), name, value, Sense::click())
        .on_hover_text(hover)
        .clicked()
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
    computer: usize,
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
                    ToolKind::Computer => &mut stats.computer,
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
            ("Computer actions", self.computer),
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
            image: None,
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

    #[test]
    fn colors_turn_states() {
        let visuals = egui::Visuals::light();
        assert_eq!(state_color(&visuals, "Working…"), theme::ACCENT);
        assert_eq!(state_color(&visuals, "Needs approval"), WAITING);
        assert_eq!(state_color(&visuals, "Waiting for you"), WAITING);
        assert_eq!(state_color(&visuals, "Failed"), visuals.error_fg_color);
        assert_eq!(state_color(&visuals, "Idle"), SUCCESS);
        assert_eq!(state_color(&visuals, "Stopped"), theme::muted(&visuals));
    }
}
