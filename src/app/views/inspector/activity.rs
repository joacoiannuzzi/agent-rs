//! The conversation info panel's activity pieces: a summary of the chat's
//! background tasks, its plan, and the tool calls the model made last.

use std::cmp::Reverse;
use std::time::Duration;

use eframe::egui::{self, Color32, CornerRadius, RichText, Sense};
use eframe::egui::{Stroke, vec2};

use super::{InspectorProps, Lead, empty, item, item_with, section};
use crate::app::action::Action;
use crate::app::theme::{self, Icon};
use crate::app::views::chat::{SUCCESS, runs_in_background};
use crate::app::views::tasks::first_line;
use crate::conversation::{Message, ToolKind, ToolRun, ToolState};
use crate::tasks::{Task, TaskKind, format_duration};
use crate::tools::patch;
use crate::tools::plan::{Plan, PlanStep, StepStatus};

/// Tool calls listed under "Recent".
const RECENT_TOOLS: usize = 6;
/// Size of the marker before each plan step.
const MARKER: f32 = 14.0;

// ---------------------------------------------------------------------------
// Background tasks

/// The chat's running tasks, each with its time and a stop button, then one
/// row counting the finished ones. Any row opens the background tasks pane.
/// Hidden while the chat has none the user hasn't hidden.
pub(super) fn tasks(ui: &mut egui::Ui, props: &InspectorProps<'_>, actions: &mut Vec<Action>) {
    let shown: Vec<&Task> = props
        .tasks
        .iter()
        .copied()
        .filter(|t| !t.dismissed)
        .collect();
    if shown.is_empty() {
        return;
    }
    // Newest first; `shown` comes oldest first, so ties keep the later one on top.
    let mut running: Vec<&Task> = shown
        .iter()
        .rev()
        .copied()
        .filter(|t| t.is_running())
        .collect();
    running.sort_by_key(|t| Reverse(t.started));
    if !running.is_empty() {
        // Elapsed times tick.
        ui.ctx().request_repaint_after(Duration::from_secs(1));
    }
    let summary = tasks_summary(&shown);
    section(ui, "Background tasks", summary.as_deref(), |ui| {
        for task in &running {
            if let Some(action) = task_row(ui, task) {
                actions.push(action);
            }
        }
        let finished = shown.len() - running.len();
        if finished > 0 {
            let row = item(
                ui,
                Lead::Icon(Icon::Tasks),
                format!("Finished: {finished}"),
                None,
                Sense::click(),
            )
            .on_hover_text("Show the background tasks");
            if row.clicked() {
                actions.push(Action::OpenTasks(None));
            }
        }
    });
}

/// A running task: its kind as an icon, its title, its time and a stop
/// button; click to see it in the background tasks pane.
fn task_row(ui: &mut egui::Ui, task: &Task) -> Option<Action> {
    let mut action = None;
    let muted = theme::muted(ui.visuals());
    let icon = match task.kind {
        TaskKind::Shell => Icon::Terminal,
        TaskKind::Agent => Icon::Tasks,
    };
    let title = match task.kind {
        TaskKind::Shell => RichText::new(first_line(&task.title)).monospace(),
        TaskKind::Agent => RichText::new(first_line(&task.title)),
    };
    let row = item_with(ui, Lead::Icon(icon), title, Sense::click(), |ui| {
        let (rect, stop) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
        stop.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Stop"));
        let p = theme::palette(ui.visuals());
        if stop.hovered() {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(6), p.row_selected);
        }
        theme::paint_icon(ui, Icon::Stop, rect.center(), 12.0, p.strong);
        let stop = stop
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(match task.kind {
                TaskKind::Shell => "Kill the command and what it started",
                TaskKind::Agent => "End the sub-agent",
            });
        if stop.clicked() {
            action = Some(Action::StopTask(task.id.clone()));
        }
        ui.label(
            RichText::new(format_duration(task.elapsed()))
                .size(12.0)
                .color(muted),
        );
    })
    .on_hover_text(&task.title);
    if row.clicked() && action.is_none() {
        action = Some(Action::OpenTasks(Some(task.id.clone())));
    }
    action
}

/// "2 running" while any run, else "3 finished"; nothing without tasks.
fn tasks_summary(tasks: &[&Task]) -> Option<String> {
    let running = tasks.iter().filter(|t| t.is_running()).count();
    match (running, tasks.len()) {
        (_, 0) => None,
        (0, ended) => Some(format!("{ended} finished")),
        (running, _) => Some(format!("{running} running")),
    }
}

// ---------------------------------------------------------------------------
// Plan

/// The plan, when the model made one: a progress bar, its explanation and
/// its steps, marked like the pinned plan.
pub(super) fn plan(ui: &mut egui::Ui, props: &InspectorProps<'_>) {
    let Some(plan) = props.plan else {
        return;
    };
    section(ui, "Plan", Some(&plan_summary(plan)), |ui| {
        progress(ui, plan);
        let p = theme::palette(ui.visuals());
        if let Some(explanation) = &plan.explanation {
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                ui.add(
                    egui::Label::new(RichText::new(explanation).size(12.5).color(p.muted)).wrap(),
                );
            });
            ui.add_space(4.0);
        }
        ui.spacing_mut().item_spacing.y = 6.0;
        for step in &plan.steps {
            step_row(ui, step, props.busy);
        }
        ui.spacing_mut().item_spacing.y = 0.0;
    });
}

/// A thin bar filled by the share of steps done.
fn progress(ui: &mut egui::Ui, plan: &Plan) {
    let p = theme::palette(ui.visuals());
    let width = ui.available_width();
    let (outer, _) = ui.allocate_exact_size(vec2(width, 4.0), Sense::hover());
    let rect = egui::Rect::from_min_max(
        egui::pos2(outer.left() + 8.0, outer.top()),
        egui::pos2(outer.right() - 4.0, outer.bottom()),
    );
    ui.painter()
        .rect_filled(rect, CornerRadius::same(2), p.divider);
    let share = plan.done() as f32 / plan.steps.len().max(1) as f32;
    if share > 0.0 {
        let mut done = rect;
        done.set_width((rect.width() * share).max(4.0));
        ui.painter()
            .rect_filled(done, CornerRadius::same(2), SUCCESS);
    }
    ui.add_space(10.0);
}

fn step_row(ui: &mut egui::Ui, step: &PlanStep, busy: bool) {
    let p = theme::palette(ui.visuals());
    ui.horizontal_top(|ui| {
        ui.add_space(9.0);
        ui.spacing_mut().item_spacing.x = 10.0;
        step_marker(ui, step.status, busy);
        let text = RichText::new(&step.step).size(13.0);
        let text = match step.status {
            StepStatus::Completed => text.color(p.muted).strikethrough(),
            StepStatus::InProgress => text.color(p.strong),
            StepStatus::Pending => text.color(p.text),
        };
        ui.add(egui::Label::new(text).wrap());
    });
}

/// A check in a filled circle when done, a spinner (or a ring with a dot
/// once the turn has ended) when in progress, an empty ring when pending.
fn step_marker(ui: &mut egui::Ui, status: StepStatus, busy: bool) {
    let p = theme::palette(ui.visuals());
    if status == StepStatus::InProgress && busy {
        ui.add_sized(
            vec2(MARKER, MARKER),
            egui::Spinner::new().size(MARKER - 4.0),
        );
        return;
    }
    let (rect, _) = ui.allocate_exact_size(vec2(MARKER, MARKER), Sense::hover());
    let c = rect.center();
    let r = MARKER / 2.0 - 2.0;
    let painter = ui.painter();
    match status {
        StepStatus::Completed => {
            painter.circle_filled(c, r, SUCCESS);
            theme::paint_icon(ui, Icon::Check, c, MARKER - 6.0, p.panel);
        }
        StepStatus::InProgress => {
            painter.circle_stroke(c, r, Stroke::new(1.4, theme::ACCENT));
            painter.circle_filled(c, r / 2.5, theme::ACCENT);
        }
        StepStatus::Pending => {
            painter.circle_stroke(c, r, Stroke::new(1.2, p.muted));
        }
    }
}

/// "2/5 done".
fn plan_summary(plan: &Plan) -> String {
    format!("{}/{} done", plan.done(), plan.steps.len())
}

// ---------------------------------------------------------------------------
// Recent tools

/// The last tool calls in the conversation, newest first; click one to
/// scroll the chat to it.
pub(super) fn recent_tools_list(
    ui: &mut egui::Ui,
    messages: &[Message],
    actions: &mut Vec<Action>,
) {
    let recent = recent_tools(messages, RECENT_TOOLS);
    if recent.is_empty() {
        empty(ui, "No tool calls yet.");
        return;
    }
    for (index, run) in recent {
        if tool_row(ui, run) {
            actions.push(Action::ShowMessage(index));
        }
    }
}

/// One tool call: an icon for its kind, what it ran, and its state. Returns
/// whether it was clicked.
fn tool_row(ui: &mut egui::Ui, run: &ToolRun) -> bool {
    let line = tool_line(run);
    let line = if line.is_empty() {
        tool_title(run.kind).to_owned()
    } else {
        line
    };
    let text = match run.kind {
        ToolKind::Shell | ToolKind::Patch | ToolKind::Read => {
            RichText::new(line).monospace().size(12.0)
        }
        _ => RichText::new(line),
    };
    let (state, tone) = tool_state(run);
    item_with(
        ui,
        Lead::Icon(tool_icon(run.kind)),
        text,
        Sense::click(),
        |ui| {
            let visuals = ui.visuals().clone();
            if run.state == ToolState::Running {
                ui.add(egui::Spinner::new().size(11.0));
            } else {
                theme::status_label(
                    ui,
                    &state,
                    tone.color(&visuals),
                    matches!(tone, Tone::Error | Tone::Accent),
                );
            }
        },
    )
    .on_hover_text(format!(
        "{}: {state}\nShow it in the chat",
        tool_title(run.kind)
    ))
    .clicked()
}

/// The icon for a kind of tool.
fn tool_icon(kind: ToolKind) -> Icon {
    match kind {
        ToolKind::Shell | ToolKind::Input => Icon::Terminal,
        ToolKind::Patch => Icon::Pencil,
        ToolKind::Read => Icon::File,
        ToolKind::Plan => Icon::List,
        ToolKind::Ask => Icon::Chat,
        ToolKind::Mcp => Icon::Plug,
        ToolKind::Agent => Icon::Bot,
        ToolKind::Task => Icon::Pulse,
        ToolKind::Computer => Icon::Monitor,
    }
}

/// The last `n` tool calls across `messages`, newest first, each with the
/// index of the message that holds it.
fn recent_tools(messages: &[Message], n: usize) -> Vec<(usize, &ToolRun)> {
    messages
        .iter()
        .enumerate()
        .rev()
        .flat_map(|(i, m)| {
            m.tools()
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .map(move |run| (i, run))
        })
        .take(n)
        .collect()
}

/// The tool's card title, as the chat names it.
fn tool_title(kind: ToolKind) -> &'static str {
    match kind {
        ToolKind::Shell => "Shell",
        ToolKind::Patch => "Patch",
        ToolKind::Read => "Files",
        ToolKind::Plan => "Plan",
        ToolKind::Ask => "Question",
        ToolKind::Mcp => "MCP",
        ToolKind::Agent => "Agent",
        ToolKind::Task => "Task",
        ToolKind::Input => "Input",
        ToolKind::Computer => "Computer",
    }
}

/// What the call ran, on one line: the files a patch touches, or the
/// first line of its command.
fn tool_line(run: &ToolRun) -> String {
    if run.kind == ToolKind::Patch
        && let Ok(hunks) = patch::parse(&run.command)
    {
        return patch::summary(&hunks).replace('\n', ", ");
    }
    let line = run
        .command
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or_default()
        .trim();
    if run.kind == ToolKind::Shell && !line.is_empty() {
        format!("$ {line}")
    } else {
        line.to_owned()
    }
}

/// How a state word is colored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tone {
    Muted,
    Accent,
    Success,
    Error,
}

impl Tone {
    fn color(self, visuals: &egui::Visuals) -> Color32 {
        match self {
            Tone::Muted => theme::muted(visuals),
            Tone::Accent => theme::ACCENT,
            Tone::Success => SUCCESS,
            Tone::Error => visuals.error_fg_color,
        }
    }
}

/// The call's state in the chat's words and colors.
fn tool_state(run: &ToolRun) -> (String, Tone) {
    let (text, tone) = match run.state {
        ToolState::HookCheck => ("Running hooks", Tone::Muted),
        ToolState::Pending => ("Needs approval", Tone::Accent),
        ToolState::Asking => ("Waiting for you", Tone::Accent),
        ToolState::Running => ("Running", Tone::Muted),
        ToolState::Finished if run.kind == ToolKind::Patch => match run.exit_code {
            Some(0) => ("Applied", Tone::Success),
            _ => ("Failed", Tone::Error),
        },
        ToolState::Finished
            if run.task.is_some() && run.exit_code == Some(0) && runs_in_background(run) =>
        {
            ("In background", Tone::Muted)
        }
        ToolState::Finished
            if matches!(
                run.kind,
                ToolKind::Read
                    | ToolKind::Mcp
                    | ToolKind::Agent
                    | ToolKind::Task
                    | ToolKind::Input
                    | ToolKind::Plan
                    | ToolKind::Ask
                    | ToolKind::Computer
            ) =>
        {
            match run.exit_code {
                Some(0) => ("Done", Tone::Success),
                _ => ("Failed", Tone::Error),
            }
        }
        ToolState::Finished => match run.exit_code {
            Some(0) => ("Exit 0", Tone::Success),
            Some(code) => return (format!("Exit {code}"), Tone::Error),
            None => ("Stopped", Tone::Error),
        },
        ToolState::Denied if run.blocked_by_hook() => ("Blocked by hook", Tone::Error),
        ToolState::Denied => ("Denied", Tone::Muted),
        ToolState::Cancelled => ("Not run", Tone::Muted),
        ToolState::Invalid => ("Invalid call", Tone::Error),
    };
    (text.to_owned(), tone)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::{Conversation, Part, Status};
    use crate::tasks::{TaskStatus, Tasks};

    fn run(call_id: &str, kind: ToolKind, state: ToolState, exit_code: Option<i32>) -> ToolRun {
        ToolRun {
            call_id: call_id.into(),
            name: "exec_command".into(),
            arguments: "{}".into(),
            kind,
            custom: false,
            command: "ls -la\nsecond line".into(),
            workdir: None,
            state,
            output: String::new(),
            exit_code,
            result: None,
            auto_approved: false,
            auto_check: Default::default(),
            task: None,
            image: None,
        }
    }

    /// A reply holding these tool calls.
    fn reply(conversation: &mut Conversation, calls: &[&str]) {
        conversation.start_reply();
        let message = conversation.streaming_reply().unwrap();
        for id in calls {
            let tool = run(id, ToolKind::Shell, ToolState::Finished, Some(0));
            message.parts.push(Part::Tool(tool));
        }
        conversation.finish_reply(Status::Done);
    }

    #[test]
    fn summarizes_tasks() {
        let mut tasks = Tasks::default();
        assert_eq!(tasks_summary(&[]), None);
        let a = tasks.start("c", TaskKind::Shell, "a".into(), String::new(), None);
        tasks.finish(&a, TaskStatus::Done, None);
        let all: Vec<&Task> = tasks.for_chat("c").collect();
        assert_eq!(tasks_summary(&all).as_deref(), Some("1 finished"));
        tasks.start("c", TaskKind::Agent, "b".into(), String::new(), None);
        let all: Vec<&Task> = tasks.for_chat("c").collect();
        assert_eq!(tasks_summary(&all).as_deref(), Some("1 running"));
    }

    #[test]
    fn counts_plan_progress() {
        let step = |status| PlanStep {
            step: "x".into(),
            status,
        };
        let plan = Plan {
            explanation: None,
            steps: vec![
                step(StepStatus::Completed),
                step(StepStatus::Completed),
                step(StepStatus::InProgress),
                step(StepStatus::Pending),
                step(StepStatus::Pending),
            ],
            dismissed: false,
        };
        assert_eq!(plan_summary(&plan), "2/5 done");
    }

    #[test]
    fn lists_the_newest_tool_calls_with_their_message() {
        let mut conversation = Conversation::default();
        conversation.push_user("hi".into());
        reply(&mut conversation, &["a", "b"]);
        conversation.push_user("more".into());
        reply(&mut conversation, &["c", "d", "e"]);
        let recent: Vec<(usize, &str)> = recent_tools(conversation.messages(), 4)
            .into_iter()
            .map(|(i, run)| (i, run.call_id.as_str()))
            .collect();
        assert_eq!(recent, [(3, "e"), (3, "d"), (3, "c"), (1, "b")]);
        assert!(recent_tools(&[], 8).is_empty());
    }

    #[test]
    fn names_tool_states_like_the_chat() {
        let state = |kind, state, code| tool_state(&run("x", kind, state, code));
        assert_eq!(
            state(ToolKind::Shell, ToolState::Pending, None),
            ("Needs approval".to_owned(), Tone::Accent)
        );
        assert_eq!(
            state(ToolKind::Shell, ToolState::Finished, Some(2)),
            ("Exit 2".to_owned(), Tone::Error)
        );
        assert_eq!(
            state(ToolKind::Patch, ToolState::Finished, Some(0)),
            ("Applied".to_owned(), Tone::Success)
        );
        assert_eq!(
            state(ToolKind::Mcp, ToolState::Finished, Some(1)),
            ("Failed".to_owned(), Tone::Error)
        );
        assert_eq!(
            state(ToolKind::Shell, ToolState::Denied, None),
            ("Denied".to_owned(), Tone::Muted)
        );
        let mut background = run("x", ToolKind::Shell, ToolState::Finished, Some(0));
        background.task = Some("shell-1".into());
        assert_eq!(tool_state(&background).0, "In background");
    }

    #[test]
    fn shows_the_first_line_of_a_command() {
        let shell = run("x", ToolKind::Shell, ToolState::Running, None);
        assert_eq!(tool_line(&shell), "$ ls -la");
        let mut mcp = run("x", ToolKind::Mcp, ToolState::Running, None);
        mcp.command = "\n  server · tool  \n".into();
        assert_eq!(tool_line(&mcp), "server · tool");
    }

    #[test]
    fn plan_and_question_calls_read_as_done() {
        for kind in [ToolKind::Plan, ToolKind::Ask] {
            let call = run("c", kind, ToolState::Finished, Some(0));
            assert_eq!(tool_state(&call).0, "Done");
        }
    }

    #[test]
    fn each_tool_kind_has_an_icon() {
        assert!(matches!(tool_icon(ToolKind::Shell), Icon::Terminal));
        assert!(matches!(tool_icon(ToolKind::Patch), Icon::Pencil));
        assert!(matches!(tool_icon(ToolKind::Mcp), Icon::Plug));
        assert!(matches!(tool_icon(ToolKind::Agent), Icon::Bot));
    }
}
