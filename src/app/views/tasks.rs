//! The open chat's background tasks, above the composer: each background
//! command or sub-agent with its status, a Stop button while it runs, and
//! its output (or a sub-agent's log and report) when clicked.

use std::time::Duration;

use eframe::egui::{self, Align, Color32, CornerRadius, Id, Layout, Margin, RichText, Sense, vec2};

use super::centered_column;
use super::chat::SUCCESS;
use super::plan::{chevron, close_button};
use crate::app::action::Action;
use crate::app::theme;
use crate::tasks::{Task, TaskKind, TaskStatus, format_duration};

/// Tallest the list grows before it scrolls.
const MAX_LIST_HEIGHT: f32 = 260.0;
/// Tallest a task's output grows before it scrolls.
const MAX_OUTPUT_HEIGHT: f32 = 180.0;
/// Share of a row, right of the labels, the status may take; the title gets
/// the rest.
const STATUS_SHARE: f32 = 0.5;
/// Size of a running task's spinner.
const SPINNER_SIZE: f32 = 12.0;

/// The task list; `tasks` are the chat's tasks the user hasn't hidden.
pub fn panel(ui: &mut egui::Ui, chat_id: &str, tasks: &[&Task]) -> Option<Action> {
    let mut action = None;
    let open_id = Id::unique(("tasks-panel-open", chat_id));
    let mut open = ui.data_mut(|d| *d.get_persisted_mut_or(open_id, true));
    let running = tasks.iter().filter(|t| t.is_running()).count();
    if running > 0 {
        // Elapsed times tick.
        ui.ctx().request_repaint_after(Duration::from_secs(1));
    }
    let visuals = ui.visuals().clone();
    let muted = theme::muted(&visuals);

    centered_column(ui, |ui| {
        egui::Frame::new()
            .fill(theme::surface(&visuals))
            .stroke(theme::border(&visuals))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let header = ui.horizontal(|ui| {
                    chevron(ui, open);
                    ui.label(
                        RichText::new("Background tasks")
                            .small()
                            .strong()
                            .color(muted),
                    );
                    let summary = match running {
                        0 => "all ended".to_owned(),
                        n => format!("{n} running"),
                    };
                    ui.label(RichText::new(summary).small().color(muted));
                });
                let toggle = ui
                    .interact(header.response.rect, open_id.with("toggle"), Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                if toggle.clicked() {
                    open = !open;
                }
                if open {
                    egui::ScrollArea::vertical()
                        .id_salt(("tasks-panel-list", chat_id))
                        .max_height(MAX_LIST_HEIGHT)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            for task in tasks {
                                if let Some(a) = row(ui, task) {
                                    action = Some(a);
                                }
                            }
                        });
                }
            });
        ui.add_space(8.0);
    });
    ui.data_mut(|d| d.insert_persisted(open_id, open));
    action
}

/// One task: what it is and how it is doing; click to show its output.
fn row(ui: &mut egui::Ui, task: &Task) -> Option<Action> {
    let mut action = None;
    let expanded_id = Id::unique(("task-row-open", &task.id));
    let mut expanded = ui.data_mut(|d| *d.get_temp_mut_or(expanded_id, false));
    let muted = theme::muted(ui.visuals());
    ui.add_space(2.0);
    let line = ui.horizontal(|ui| {
        chevron(ui, expanded);
        let kind = match task.kind {
            TaskKind::Shell if task.interactive => "Terminal",
            TaskKind::Shell => "Shell",
            TaskKind::Agent => "Agent",
        };
        ui.label(RichText::new(kind).small().strong().color(muted));
        ui.label(RichText::new(&task.id).small().color(muted));
        if let Some(model) = &task.model {
            ui.label(RichText::new(model).small().color(muted))
                .on_hover_text("The model it runs on");
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if task.is_running() {
                let stop = ui.small_button("Stop").on_hover_text(match task.kind {
                    TaskKind::Shell => "Kill the command and what it started",
                    TaskKind::Agent => "End the sub-agent",
                });
                if stop.clicked() {
                    action = Some(Action::StopTask(task.id.clone()));
                }
            } else if close_button(ui, "Hide this task").clicked() {
                action = Some(Action::DismissTask(task.id.clone()));
            }
            // A sub-agent's step can be long: it is cut to fit, so it never
            // runs over the labels on the left or widens the panel.
            let max_width = (ui.available_width() * STATUS_SHARE).max(0.0);
            status(ui, task, max_width);
            let right = ui.min_rect().left();
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let title = match task.kind {
                    TaskKind::Shell => RichText::new(first_line(&task.title)).monospace(),
                    TaskKind::Agent => RichText::new(&task.title),
                };
                ui.add(egui::Label::new(title.small()).truncate())
                    .on_hover_text(&task.title);
            });
            right
        })
        .inner
    });
    // The line toggles the details; the buttons keep their own clicks.
    let mut toggle_rect = line.response.rect;
    toggle_rect.max.x = line.inner - 4.0;
    let toggle = ui
        .interact(toggle_rect, expanded_id.with("toggle"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if toggle.clicked() && action.is_none() {
        expanded = !expanded;
    }
    if expanded && let Some(a) = details(ui, task) {
        action = Some(a);
    }
    ui.data_mut(|d| d.insert_temp(expanded_id, expanded));
    action
}

/// How the task is doing, colored: running with its time (and a sub-agent's
/// current step, cut to fit `max_width`), or how it ended. Laid out right to
/// left.
fn status(ui: &mut egui::Ui, task: &Task, max_width: f32) {
    let visuals = ui.visuals();
    let (muted, error) = (theme::muted(visuals), visuals.error_fg_color);
    let elapsed = format_duration(task.elapsed());
    let (text, color): (String, Color32) = match &task.status {
        TaskStatus::Running => {
            let Some(activity) = &task.activity else {
                ui.label(RichText::new(elapsed).small().color(muted));
                ui.add(egui::Spinner::new().size(SPINNER_SIZE));
                return;
            };
            let time = ui.label(RichText::new(format!("· {elapsed}")).small().color(muted));
            // The step gets what the time and spinner leave of `max_width`.
            let spacing = ui.spacing().item_spacing.x;
            let room = (max_width - time.rect.width() - SPINNER_SIZE - 2.0 * spacing).max(0.0);
            ui.allocate_ui_with_layout(
                vec2(room, ui.available_height()),
                Layout::right_to_left(Align::Center),
                |ui| {
                    let step = RichText::new(first_line(activity)).small().color(muted);
                    ui.add(egui::Label::new(step).truncate())
                        .on_hover_text(activity);
                },
            );
            ui.add(egui::Spinner::new().size(SPINNER_SIZE));
            return;
        }
        TaskStatus::Exited(Some(0)) => (format!("Exit 0 · {elapsed}"), SUCCESS),
        TaskStatus::Exited(Some(code)) => (format!("Exit {code} · {elapsed}"), error),
        TaskStatus::Exited(None) => (format!("Killed · {elapsed}"), error),
        TaskStatus::Done => (format!("Done · {elapsed}"), SUCCESS),
        TaskStatus::Failed(_) => (format!("Failed · {elapsed}"), error),
        TaskStatus::Stopped { .. } => (format!("Stopped · {elapsed}"), muted),
    };
    let label = ui.label(RichText::new(text).small().strong().color(color));
    if let TaskStatus::Failed(reason) = &task.status {
        label.on_hover_text(reason);
    }
}

/// The task's folder or prompt, its output or log, a sub-agent's report, and
/// a box to type into an interactive command.
fn details(ui: &mut egui::Ui, task: &Task) -> Option<Action> {
    let muted = theme::muted(ui.visuals());
    let mut action = None;
    ui.indent(("task-details", &task.id), |ui| {
        match task.kind {
            TaskKind::Shell => {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("$ {}", task.title))
                            .monospace()
                            .small(),
                    )
                    .selectable(true)
                    .wrap(),
                );
                ui.label(
                    RichText::new(format!("in {}", task.detail))
                        .small()
                        .color(muted),
                );
            }
            TaskKind::Agent => {
                egui::CollapsingHeader::new(RichText::new("Prompt").small().color(muted))
                    .id_salt(("task-prompt", &task.id))
                    .default_open(false)
                    .show(ui, |ui| {
                        ui.add(
                            egui::Label::new(RichText::new(&task.detail).small())
                                .selectable(true)
                                .wrap(),
                        );
                    });
            }
        }
        if let TaskStatus::Failed(reason) = &task.status {
            ui.label(
                RichText::new(reason)
                    .small()
                    .color(ui.visuals().error_fg_color),
            );
        }
        if task.output.is_empty() {
            if task.result.is_none() {
                let note = if task.is_running() {
                    "No output yet."
                } else {
                    "No output."
                };
                ui.label(RichText::new(note).small().italics().color(muted));
            }
        } else {
            egui::ScrollArea::vertical()
                .id_salt(("task-output", &task.id))
                .max_height(MAX_OUTPUT_HEIGHT)
                .stick_to_bottom(task.is_running())
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(RichText::new(&task.output).monospace().size(12.0))
                            .selectable(true)
                            .wrap(),
                    );
                });
        }
        if let Some(report) = &task.result
            && task.kind == TaskKind::Agent
        {
            ui.label(RichText::new("Report").small().strong().color(muted));
            egui::ScrollArea::vertical()
                .id_salt(("task-report", &task.id))
                .max_height(MAX_OUTPUT_HEIGHT)
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(RichText::new(report))
                            .selectable(true)
                            .wrap(),
                    );
                });
        }
        if task.takes_input() {
            action = input_line(ui, task);
        }
    });
    ui.add_space(4.0);
    action
}

/// A line to type into an interactive command: Enter or Send sends the text
/// and a newline; the buttons send Ctrl-C and Ctrl-D.
fn input_line(ui: &mut egui::Ui, task: &Task) -> Option<Action> {
    let id = Id::unique(("task-input", &task.id));
    let field_id = id.with("field");
    let mut text = ui.data_mut(|d| d.get_temp::<String>(id).unwrap_or_default());
    let mut action = None;
    let send = |text: String| Some(Action::SendTaskInput(task.id.clone(), text));
    // Taken before the field sees it, so the field keeps its focus.
    let enter = ui.memory(|m| m.has_focus(field_id))
        && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
    ui.horizontal(|ui| {
        if ui
            .small_button("^C")
            .on_hover_text("Send Ctrl-C (interrupt)")
            .clicked()
        {
            action = send("\u{3}".into());
        }
        if ui
            .small_button("^D")
            .on_hover_text("Send Ctrl-D (end of input)")
            .clicked()
        {
            action = send("\u{4}".into());
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let button = ui
                .small_button("Send")
                .on_hover_text("Type the text and press Enter");
            if button.clicked() || enter {
                action = send(format!("{}\n", std::mem::take(&mut text)));
            }
            ui.add(
                egui::TextEdit::singleline(&mut text)
                    .id(field_id)
                    .hint_text("Type into the command")
                    .font(egui::TextStyle::Monospace)
                    .desired_width(ui.available_width()),
            );
        });
    });
    ui.data_mut(|d| d.insert_temp(id, text));
    action
}

pub(super) fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::Tasks;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    const STEP: &str = "Running `CARGO_BUILD_TARGET=aarch64-apple-darwin CARGO_TARGET_DIR=/Users/someone/dev/agent-rs/target scripts/check.sh --all-targets --locked`";

    /// A running sub-agent with a model and a long current step.
    fn busy_agent() -> Tasks {
        let mut tasks = Tasks::default();
        let id = tasks.start(
            "chat",
            TaskKind::Agent,
            "Persistence outside the UI".into(),
            "Move saving off the UI thread".into(),
            None,
        );
        let task = tasks.get_mut(&id).expect("task was just started");
        task.model = Some("GPT-6-Astra · high".into());
        task.activity = Some(STEP.into());
        tasks
    }

    #[test]
    fn a_long_step_is_cut_instead_of_covering_the_row_or_widening_the_panel() {
        let width = 620.0;
        let mut harness = Harness::builder()
            .with_size(vec2(width, 300.0))
            .with_context_setup(theme::apply)
            .build_ui_state(
                |ui, (tasks, available, used): &mut (Tasks, f32, f32)| {
                    *available = ui.available_width();
                    let shown: Vec<&Task> = tasks.visible("chat").collect();
                    panel(ui, "chat", &shown);
                    *used = ui.min_rect().width();
                },
                (busy_agent(), 0.0, 0.0),
            );
        harness.run_ok();

        let (_, available, used) = *harness.state();
        assert!(
            used <= available + 1.0,
            "the panel grew to {used} in {available}"
        );
        let model = harness.get_by_label("GPT-6-Astra · high").rect();
        let step = harness.get_by_label(STEP).rect();
        let stop = harness.get_by_label("Stop").rect();
        assert!(
            model.right() <= step.left(),
            "the step {step:?} covers the model {model:?}"
        );
        assert!(step.right() <= stop.left());
        assert!(stop.right() <= width);
    }
}
