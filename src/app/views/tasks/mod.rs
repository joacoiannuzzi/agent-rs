//! The background tasks pane, in place of the conversation info panel: the
//! open chat's running tasks, then the ones that finished, each a card. A
//! finished command's card opens in place to show its command and output; a
//! sub-agent, or a command still running, opens its own page.

mod detail;
mod row;

use std::time::Duration;

use eframe::egui::{self, Align, Id, Layout, RichText, Sense, vec2};
use egui_commonmark::CommonMarkCache;

use crate::app::action::Action;
use crate::app::theme::{self, Icon};
use crate::tasks::Task;

/// Finished tasks shown at first, and added by each "Show more".
const PAGE: usize = 10;
/// Height of the pane's top bar.
const BAR: f32 = 34.0;

/// What the pane shows: the list, or one task's page.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TasksPane {
    /// The task whose page shows; a task that is gone shows the list.
    pub detail: Option<String>,
}

/// The pane for chat `chat_id`, whose `tasks` the user hasn't hidden;
/// `cache` holds the Markdown of sub-agents' reports.
pub fn pane(
    ui: &mut egui::Ui,
    chat_id: &str,
    tasks: &[&Task],
    state: &TasksPane,
    cache: &mut CommonMarkCache,
) -> Vec<Action> {
    if tasks.iter().any(|t| t.is_running()) {
        // Elapsed times tick.
        ui.ctx().request_repaint_after(Duration::from_secs(1));
    }
    let shown = state
        .detail
        .as_deref()
        .and_then(|id| tasks.iter().find(|t| t.id == id));
    match shown {
        Some(task) => detail::show(ui, task, cache),
        None => list(ui, chat_id, tasks),
    }
}

/// The title bar, then running tasks and the finished ones, newest first.
fn list(ui: &mut egui::Ui, chat_id: &str, tasks: &[&Task]) -> Vec<Action> {
    let mut actions = Vec::new();
    let muted = theme::muted(ui.visuals());
    // `tasks` come oldest first: newest first is the reverse, with ties
    // keeping the later one on top.
    let mut running: Vec<&Task> = tasks
        .iter()
        .rev()
        .copied()
        .filter(|t| t.is_running())
        .collect();
    running.sort_by_key(|t| std::cmp::Reverse(t.started));
    let mut ended: Vec<&Task> = tasks
        .iter()
        .rev()
        .copied()
        .filter(|t| !t.is_running())
        .collect();
    ended.sort_by_key(|t| std::cmp::Reverse(t.ended));

    top_bar(ui, |ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
        theme::paint_icon(
            ui,
            Icon::Tasks,
            rect.center(),
            16.0,
            theme::palette(ui.visuals()).text,
        );
        ui.label(RichText::new("Background tasks").size(14.5).strong());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if close_icon(ui).clicked() {
                actions.push(Action::CloseTasks);
            }
            if !ended.is_empty()
                && theme::icon_button(ui, Icon::Trash, 26.0)
                    .on_hover_text("Clear finished tasks")
                    .clicked()
            {
                actions.push(Action::ClearEndedTasks(chat_id.to_owned()));
            }
        });
    });

    egui::ScrollArea::vertical()
        .id_salt(("tasks-pane-list", chat_id))
        .auto_shrink(false)
        .show(ui, |ui| {
            ui.add_space(8.0);
            if tasks.is_empty() {
                ui.add_space(24.0);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("No background tasks in this chat.").color(muted));
                });
                return;
            }
            ui.spacing_mut().item_spacing.y = 8.0;
            if !running.is_empty() {
                ui.label(
                    RichText::new(format!("Running {}", running.len()))
                        .size(13.0)
                        .color(muted),
                );
                for task in &running {
                    actions.extend(row::card(ui, task));
                }
                ui.add_space(16.0);
            }
            if !ended.is_empty() {
                finished(ui, chat_id, &ended, &mut actions);
            }
        });
    actions
}

/// The finished tasks under a header that folds them, a page at a time.
fn finished(ui: &mut egui::Ui, chat_id: &str, ended: &[&Task], actions: &mut Vec<Action>) {
    let muted = theme::muted(ui.visuals());
    let open_id = Id::unique(("tasks-pane-finished-open", chat_id));
    let shown_id = Id::unique(("tasks-pane-finished-shown", chat_id));
    let mut open = ui.data_mut(|d| *d.get_persisted_mut_or(open_id, true));
    let mut shown = ui.data_mut(|d| *d.get_temp_mut_or(shown_id, PAGE));
    let header = ui
        .horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
            let icon = if open {
                Icon::ChevronDown
            } else {
                Icon::ChevronRight
            };
            theme::paint_icon(ui, icon, rect.center(), 14.0, muted);
            ui.label(
                RichText::new(format!("Finished {}", ended.len()))
                    .size(13.0)
                    .color(muted),
            );
        })
        .response;
    let toggle = ui
        .interact(header.rect, open_id.with("toggle"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if toggle.clicked() {
        open = !open;
    }
    if open {
        for task in ended.iter().take(shown) {
            actions.extend(row::card(ui, task));
        }
        if ended.len() > shown {
            let more = ui.add(
                egui::Label::new(RichText::new("Show more").size(13.5).color(muted))
                    .sense(Sense::click()),
            );
            if more
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                shown += PAGE;
            }
        }
    }
    ui.data_mut(|d| {
        d.insert_persisted(open_id, open);
        d.insert_temp(shown_id, shown);
    });
}

/// A row of the pane's height for its title and buttons, then a divider.
fn top_bar(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), BAR),
        Layout::left_to_right(Align::Center),
        add,
    );
    ui.add_space(2.0);
    theme::divider(ui, ui.cursor().top());
    ui.add_space(1.0);
}

/// The × that closes the pane, bringing back the conversation info panel.
fn close_icon(ui: &mut egui::Ui) -> egui::Response {
    super::plan::close_button(ui, "Close background tasks")
}

pub(in crate::app::views) fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

#[cfg(test)]
mod tests;
