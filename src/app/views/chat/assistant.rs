//! Renders reply parts, tool cards and progress or completion notices.

use eframe::egui::{self, CornerRadius, Margin, RichText};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};

use super::messages::MessageCtx;
use super::{changes, tool_card};
use crate::app::action::Action;
use crate::app::theme;
use crate::app::views::{plan, question};
use crate::conversation::{Message, Part, Status, ToolKind, ToolState, WebSearch};

/// Code block colors (syntect themes): neutral grays to match the dark
/// palette, and a white background like the light one.
const CODE_THEME_DARK: &str = "base16-eighties.dark";
const CODE_THEME_LIGHT: &str = "InspiredGitHub";

pub(super) fn parts(
    ui: &mut egui::Ui,
    message: &Message,
    ctx: &MessageCtx<'_>,
    cache: &mut CommonMarkCache,
    changes: &changes::TurnChanges,
) -> Option<Action> {
    let mut action = None;
    let muted = theme::muted(ui.visuals());
    let streaming = message.status == Status::Streaming;
    let last = message.parts.len().saturating_sub(1);
    // The approval shortcuts act on the first call waiting for approval.
    let first_pending = message.tools().find(|run| run.state == ToolState::Pending);
    let first_pending = first_pending.map(|run| run.call_id.as_str());

    for (part_index, part) in message.parts.iter().enumerate() {
        let key = (ctx.chat_id, ctx.index, part_index);
        match part {
            Part::Reasoning(text) => {
                let title = if streaming && part_index == last {
                    "Thinking…"
                } else {
                    "Thought process"
                };
                egui::CollapsingHeader::new(RichText::new(title).color(muted))
                    .id_salt(("reasoning", key))
                    .default_open(false)
                    .show(ui, |ui| {
                        ui.add(egui::Label::new(RichText::new(text).color(muted)).selectable(true));
                    });
            }
            Part::Text(text) => markdown(ui, cache, text),
            Part::Tool(run) => {
                let shortcuts = first_pending == Some(run.call_id.as_str());
                let patch = changes.patches.get(&run.call_id);
                // Interface tools draw their own cards, unless the call was malformed.
                let card = match run.kind {
                    _ if run.state == ToolState::Invalid => {
                        tool_card::show(ui, key, run, shortcuts, patch)
                    }
                    ToolKind::Plan => {
                        plan::card(ui, run);
                        None
                    }
                    ToolKind::Ask => question::card(ui, run),
                    ToolKind::Agent
                        if matches!(run.state, ToolState::Running | ToolState::Finished) =>
                    {
                        match &run.task {
                            Some(task) => tool_card::agent_link(ui, run, task, patch),
                            None => tool_card::show(ui, key, run, shortcuts, patch),
                        }
                    }
                    _ => tool_card::show(ui, key, run, shortcuts, patch),
                };
                if let Some(a) = card {
                    action = Some(a);
                }
            }
            Part::Search(search) => web_search_row(ui, search, streaming),
        }
    }

    // Something is happening that no part shows yet.
    let tool_busy = message.has_open_tools();
    let showing_text = match message.parts.last() {
        Some(Part::Text(_) | Part::Reasoning(_)) => true,
        Some(Part::Search(search)) => !search.done,
        _ => false,
    };
    if let Some(retry) = ctx.reconnecting.filter(|_| streaming) {
        ui.horizontal(|ui| {
            ui.spinner();
            let text = format!("Reconnecting… (attempt {} of {})", retry.attempt, retry.of);
            ui.label(RichText::new(text).color(muted))
                .on_hover_text(&retry.reason);
        });
    } else if streaming && !tool_busy && !showing_text {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new("Thinking…").color(muted));
        });
    }

    match &message.status {
        Status::Failed(error) => {
            egui::Frame::new()
                .fill(ui.visuals().error_fg_color.gamma_multiply(0.12))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
                    if ctx.last && ui.button("Retry").clicked() {
                        action = Some(Action::Regenerate(ctx.index));
                    }
                });
        }
        Status::Stopped => {
            ui.label(RichText::new("Stopped").italics().small().color(muted));
        }
        Status::Incomplete(reason) => {
            ui.label(
                RichText::new(format!("Reply cut short: {reason}"))
                    .italics()
                    .small()
                    .color(muted),
            );
        }
        Status::RoundLimit(rounds) => {
            egui::Frame::new()
                .fill(theme::ACCENT.gamma_multiply(0.10))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.label(format!(
                        "Paused after {rounds} rounds of tool calls in a row, so it doesn't run \
on without you."
                    ));
                    if ctx.last {
                        let button = ui
                            .button("Continue")
                            .on_hover_text(format!("Let it run up to {rounds} more rounds"));
                        if button.clicked() {
                            action = Some(Action::ContinueTurn);
                        }
                    }
                });
        }
        Status::Done if message.parts.is_empty() => {
            ui.label(RichText::new("No reply.").italics().small().color(muted));
        }
        Status::Done | Status::Streaming => {}
    }
    action
}

/// A web search the server ran (or is running) for the reply.
fn web_search_row(ui: &mut egui::Ui, search: &WebSearch, streaming: bool) {
    let muted = theme::muted(ui.visuals());
    let running = streaming && !search.done;
    ui.horizontal_wrapped(|ui| {
        if running {
            ui.spinner();
        }
        let verb = if running {
            "Searching the web"
        } else {
            "Searched the web"
        };
        ui.label(RichText::new(verb).small().strong().color(muted));
        if !search.detail.is_empty() {
            ui.add(
                egui::Label::new(RichText::new(&search.detail).small().color(muted))
                    .selectable(true)
                    .wrap(),
            );
        }
    });
}

/// Renders `text` as Markdown, with code in the transcript's colors.
pub(in crate::app::views) fn markdown(ui: &mut egui::Ui, cache: &mut CommonMarkCache, text: &str) {
    CommonMarkViewer::new()
        .syntax_theme_dark(CODE_THEME_DARK)
        .syntax_theme_light(CODE_THEME_LIGHT)
        .show(ui, cache, text);
}
