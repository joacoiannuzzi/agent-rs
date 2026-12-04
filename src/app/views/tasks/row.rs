//! One task's card in the pane: its title and time, a stop button while it
//! runs. A finished command's card opens in place to show the command and
//! its output; any other card opens the task's page.

use eframe::egui::{self, Align, Color32, CornerRadius, Id, Layout, Margin, RichText, Sense, vec2};

use super::first_line;
use crate::app::action::Action;
use crate::app::theme::{self, Icon};
use crate::app::views::chat::SUCCESS;
use crate::tasks::{Task, TaskKind, TaskStatus, format_duration};

/// Tallest a finished command's output grows in its card before it scrolls.
const MAX_OUTPUT_HEIGHT: f32 = 300.0;

/// The card for `task`; returns what a click on it asks for.
pub(super) fn card(ui: &mut egui::Ui, task: &Task) -> Option<Action> {
    let mut action = None;
    let p = theme::palette(ui.visuals());
    let id = Id::unique(("tasks-pane-card", &task.id));
    let hovered_id = id.with("hovered");
    let expanded_id = id.with("open");
    let was_hovered = ui.data(|d| d.get_temp::<bool>(hovered_id).unwrap_or(false));
    // Only a finished command opens in place; the rest have a page.
    let inline = task.kind == TaskKind::Shell && !task.is_running();
    let mut expanded = inline && ui.data(|d| d.get_temp::<bool>(expanded_id).unwrap_or(false));

    let frame = egui::Frame::new()
        .fill(if was_hovered && !expanded {
            p.row_hover
        } else {
            p.user_bubble
        })
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(14, 11))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let (head, buttons_left) = head(ui, task, inline, expanded, &mut action);
            if expanded {
                ui.add_space(6.0);
                output(ui, task);
            }
            (head, buttons_left)
        });
    let (head, buttons_left) = frame.inner;
    // The head line opens the task; its buttons keep their own clicks.
    let mut click_rect = head;
    click_rect.max.x = buttons_left - 4.0;
    let click = ui
        .interact(click_rect, id.with("click"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if click.clicked() && action.is_none() {
        if inline {
            expanded = !expanded;
        } else {
            action = Some(Action::OpenTasks(Some(task.id.clone())));
        }
    }
    if !task.is_running() {
        click.context_menu(|ui| {
            if ui.button("Hide").clicked() {
                action = Some(Action::DismissTask(task.id.clone()));
            }
        });
    }
    let hovered = ui.rect_contains_pointer(frame.response.rect);
    if hovered != was_hovered {
        ui.ctx().request_repaint();
    }
    ui.data_mut(|d| {
        d.insert_temp(hovered_id, hovered);
        d.insert_temp(expanded_id, expanded);
    });
    action
}

/// The card's first lines: a chevron when it opens in place, the title (with
/// a chevron after it when it opens a page), and on the right the time or
/// how it ended, and a stop button while it runs. A running sub-agent's
/// current step shows under the title. Returns the lines' rect and where the
/// buttons on the right begin.
fn head(
    ui: &mut egui::Ui,
    task: &Task,
    inline: bool,
    expanded: bool,
    action: &mut Option<Action>,
) -> (egui::Rect, f32) {
    let p = theme::palette(ui.visuals());
    let top = ui.cursor().top();
    let line = ui.horizontal(|ui| {
        if inline {
            let icon = if expanded {
                Icon::ChevronDown
            } else {
                Icon::ChevronRight
            };
            let (rect, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
            theme::paint_icon(ui, icon, rect.center(), 13.0, p.muted);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if task.is_running() {
                if stop_button(ui, task).clicked() {
                    *action = Some(Action::StopTask(task.id.clone()));
                }
                ui.label(
                    RichText::new(format_duration(task.elapsed()))
                        .size(13.5)
                        .color(p.muted),
                );
            } else {
                let (text, color) = ended_status(ui.visuals(), task);
                let label = ui.label(RichText::new(text).size(13.5).color(color));
                if let TaskStatus::Failed(reason) = &task.status {
                    label.on_hover_text(reason);
                }
            }
            let buttons_left = ui.min_rect().left();
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let width = (ui.available_width() - if inline { 0.0 } else { 18.0 }).max(0.0);
                ui.scope(|ui| {
                    ui.set_max_width(width);
                    ui.add(egui::Label::new(title(task)).truncate())
                        .on_hover_text(&task.title);
                });
                if !inline {
                    let (rect, _) = ui.allocate_exact_size(vec2(12.0, 14.0), Sense::hover());
                    theme::paint_icon(ui, Icon::ChevronRight, rect.center(), 13.0, p.muted);
                }
            });
            buttons_left
        })
        .inner
    });
    if task.is_running()
        && let Some(activity) = &task.activity
    {
        ui.add(
            egui::Label::new(
                RichText::new(first_line(activity))
                    .size(12.5)
                    .color(p.muted),
            )
            .truncate(),
        )
        .on_hover_text(activity);
    }
    let rect = egui::Rect::from_min_max(
        egui::pos2(line.response.rect.left(), top),
        egui::pos2(line.response.rect.right(), ui.cursor().top()),
    );
    (rect, line.inner)
}

/// What the card calls the task: a command's first line in monospace, or a
/// sub-agent's description.
pub(super) fn title(task: &Task) -> RichText {
    match task.kind {
        TaskKind::Shell => RichText::new(first_line(&task.title))
            .monospace()
            .size(13.5),
        TaskKind::Agent => RichText::new(&task.title).size(14.5),
    }
}

/// A finished command's command and what it printed, split by a line.
fn output(ui: &mut egui::Ui, task: &Task) {
    let p = theme::palette(ui.visuals());
    ui.add(
        egui::Label::new(
            RichText::new(format!("$ {}", task.title))
                .monospace()
                .size(13.0)
                .color(p.text),
        )
        .selectable(true)
        .wrap(),
    );
    ui.add_space(4.0);
    theme::divider(ui, ui.cursor().top());
    ui.add_space(6.0);
    if let TaskStatus::Failed(reason) = &task.status {
        ui.label(
            RichText::new(reason)
                .size(13.0)
                .color(ui.visuals().error_fg_color),
        );
    }
    if task.output.is_empty() {
        ui.label(
            RichText::new("No output.")
                .size(13.0)
                .italics()
                .color(p.muted),
        );
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt(("tasks-pane-output", &task.id))
        .max_height(MAX_OUTPUT_HEIGHT)
        .show(ui, |ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(task.output.trim_end())
                        .monospace()
                        .size(13.0)
                        .color(p.text),
                )
                .selectable(true)
                .wrap(),
            );
        });
}

/// How an ended task finished, with its time: just the time when it went
/// well, the reason in color otherwise.
pub(super) fn ended_status(visuals: &egui::Visuals, task: &Task) -> (String, Color32) {
    let (muted, error) = (theme::muted(visuals), visuals.error_fg_color);
    let elapsed = format_duration(task.elapsed());
    match &task.status {
        TaskStatus::Running => (elapsed, muted),
        TaskStatus::Exited(Some(0)) | TaskStatus::Done => (elapsed, muted),
        TaskStatus::Exited(Some(code)) => (format!("Exit {code} · {elapsed}"), error),
        TaskStatus::Exited(None) => (format!("Killed · {elapsed}"), error),
        TaskStatus::Failed(_) => (format!("Failed · {elapsed}"), error),
        TaskStatus::Stopped { .. } => (format!("Stopped · {elapsed}"), muted),
    }
}

/// How an ended task finished, in a word and its color, for its page.
pub(super) fn ended_word(visuals: &egui::Visuals, task: &Task) -> (&'static str, Color32) {
    let error = visuals.error_fg_color;
    match &task.status {
        TaskStatus::Running => ("Running", theme::muted(visuals)),
        TaskStatus::Exited(Some(0)) => ("Exited 0", SUCCESS),
        TaskStatus::Done => ("Done", SUCCESS),
        TaskStatus::Exited(Some(_)) => ("Failed", error),
        TaskStatus::Exited(None) => ("Killed", error),
        TaskStatus::Failed(_) => ("Failed", error),
        TaskStatus::Stopped { .. } => ("Stopped", theme::muted(visuals)),
    }
}

/// A round button with a filled square, to stop a running task.
pub(super) fn stop_button(ui: &mut egui::Ui, task: &Task) -> egui::Response {
    let size = 26.0;
    let (rect, response) = ui.allocate_exact_size(vec2(size, size), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Stop"));
    let p = theme::palette(ui.visuals());
    if response.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(8), p.row_selected);
    }
    theme::paint_icon(ui, Icon::Stop, rect.center(), 14.0, p.strong);
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(match task.kind {
            TaskKind::Shell => "Kill the command and what it started",
            TaskKind::Agent => "End the sub-agent",
        })
}
