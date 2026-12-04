//! Lays out message blocks, user bubbles and notices, and routes their actions.

use eframe::egui::{
    self, Align, CornerRadius, Layout, Margin, Rect, RichText, Stroke, StrokeKind, TextStyle,
    TextWrapMode,
};
use egui_commonmark::CommonMarkCache;

use super::actions::{ACTION_ROW_HEIGHT, RowClick, action_row};
use super::editor::{Edit, EditOutcome, edit_box};
use super::{Reconnecting, TranscriptState, assistant, changes, find};
use crate::app::action::Action;
use crate::app::theme;
use crate::app::views::attachments;
use crate::app::views::plan::{self, LivePlan};
use crate::conversation::{Message, Role};

/// What a message needs to know about the transcript around it.
pub(super) struct MessageCtx<'a> {
    pub(super) chat_id: Option<&'a str>,
    pub(super) index: usize,
    /// The chat's last message.
    pub(super) last: bool,
    /// A reply is in progress in this chat.
    pub(super) busy: bool,
    /// The find query, while finding.
    pub(super) query: Option<&'a str>,
    /// The message holds a find match.
    pub(super) matched: bool,
    /// The message holds the current find match.
    pub(super) current: bool,
    /// The reply is being tried again; only set on the last message.
    pub(super) reconnecting: Option<&'a Reconnecting>,
    /// The chat's plan, drawn under this message's content and above its
    /// action row; only set on the last message.
    pub(super) plan: Option<&'a LivePlan>,
}

/// One message with its find highlight and action row, or the inline editor
/// for a user message being edited.
pub(super) fn message_block(
    ui: &mut egui::Ui,
    message: &Message,
    ctx: &MessageCtx<'_>,
    cache: &mut CommonMarkCache,
    state: &mut TranscriptState,
) -> Option<Action> {
    let top = ui.cursor().top();
    if let Some(edit) = state.edit.as_mut().filter(|e| e.index == ctx.index) {
        match edit_box(ui, edit, ctx, message) {
            Some(EditOutcome::Cancel) => state.edit = None,
            Some(EditOutcome::Send(text)) => {
                state.edit = None;
                state.jump = true;
                return Some(Action::EditMessage {
                    index: ctx.index,
                    text,
                });
            }
            None => {}
        }
        let action = checklist(ui, ctx);
        ui.add_space(ACTION_ROW_HEIGHT);
        return action;
    }

    if message.notice {
        notice_message(ui, message, ctx);
        return checklist(ui, ctx);
    }
    // The file changes of the turn this message starts, if it is a user message.
    let turn = match message.role {
        Role::User => state.changes.turns.get(&ctx.index).copied(),
        Role::Assistant => None,
    };
    let (content, mut action) = match message.role {
        Role::User => user_message(ui, message, ctx.query),
        Role::Assistant => {
            let response =
                ui.vertical(|ui| assistant::parts(ui, message, ctx, cache, &state.changes));
            (response.response.rect, response.inner)
        }
    };
    if let Some(turn) = &turn {
        changes::reverted_note(ui, turn);
    }
    if ctx.matched {
        let stroke = if ctx.current {
            Stroke::new(1.5, theme::ACCENT)
        } else {
            Stroke::new(1.0, theme::muted(ui.visuals()))
        };
        ui.painter().rect_stroke(
            content.expand(6.0),
            CornerRadius::same(14),
            stroke,
            StrokeKind::Outside,
        );
    }
    if ctx.current && std::mem::take(&mut state.find.scroll) {
        ui.scroll_to_rect(content, Some(Align::Center));
    }
    if state.reveal == Some(ctx.index) {
        state.reveal = None;
        ui.scroll_to_rect(content, Some(Align::TOP));
    }

    if let Some(a) = checklist(ui, ctx) {
        action = Some(a);
    }
    match action_row(ui, message, ctx, top, turn.as_ref()) {
        Some(RowClick::Action(a)) => action = Some(a),
        Some(RowClick::Edit) => {
            state.edit = Some(Edit::new(ctx.index, message));
        }
        Some(RowClick::Regenerate) => {
            state.jump = true;
            action = Some(Action::Regenerate(ctx.index));
        }
        Some(RowClick::Branch) => action = Some(Action::BranchFrom(ctx.index)),
        None => {}
    }
    action
}

/// The plan's checklist, when this is the message it goes under.
fn checklist(ui: &mut egui::Ui, ctx: &MessageCtx<'_>) -> Option<Action> {
    ctx.plan.and_then(|live| plan::checklist(ui, live))
}

/// News the app gave the model about background tasks: one muted line,
/// with the message itself on click.
fn notice_message(ui: &mut egui::Ui, message: &Message, ctx: &MessageCtx<'_>) {
    let muted = theme::muted(ui.visuals());
    let text = message.text();
    let body = text
        .trim()
        .strip_prefix("<task-notification>")
        .and_then(|t| t.strip_suffix("</task-notification>"))
        .unwrap_or(&text)
        .trim();
    let first = body.lines().next().unwrap_or_default();
    egui::CollapsingHeader::new(
        RichText::new(format!("Background task update · {first}"))
            .small()
            .color(muted),
    )
    .id_salt(("task-notice", ctx.chat_id, ctx.index))
    // A long command would widen the chat column past its edge.
    .wrap_mode(egui::TextWrapMode::Truncate)
    .default_open(false)
    .show(ui, |ui| {
        ui.add(
            egui::Label::new(RichText::new(body).monospace().size(13.0).color(muted))
                .selectable(true)
                .wrap(),
        );
    });
}

/// A user message: previews of its attachments, then its text in a bubble,
/// with find matches marked. Returns the rect they cover, and the attachment
/// to preview if one was clicked.
fn user_message(
    ui: &mut egui::Ui,
    message: &Message,
    query: Option<&str>,
) -> (Rect, Option<Action>) {
    let max_width = ui.available_width() * 0.8;
    let text = message.text();
    let ranges = query.map_or_else(Vec::new, |q| find::match_ranges(&text, q));
    // The bubble hugs its text. Its content is left-aligned inside a
    // right-aligned bubble, so the width has to be known before laying it out.
    let width = egui::WidgetText::from(text.clone())
        .into_galley(ui, Some(TextWrapMode::Wrap), max_width, TextStyle::Body)
        .size()
        .x
        .ceil()
        .min(max_width);
    let response = ui.with_layout(Layout::top_down(Align::Max), |ui| {
        let top = ui.cursor().min;
        let mut action = None;
        if !message.attachments.is_empty() {
            ui.set_max_width(max_width);
            if let Some(attachment) = attachments::message_previews(ui, &message.attachments) {
                action = Some(Action::OpenPreview(Box::new(attachment.clone())));
            }
            if !text.is_empty() {
                ui.add_space(6.0);
            }
        }
        if !text.is_empty() {
            egui::Frame::new()
                .fill(theme::user_bubble(ui.visuals()))
                .corner_radius(CornerRadius::same(18))
                .inner_margin(Margin::symmetric(16, 11))
                .show(ui, |ui| {
                    ui.set_width(width);
                    ui.with_layout(Layout::top_down(Align::Min), |ui| {
                        let label = if ranges.is_empty() {
                            egui::Label::new(text)
                        } else {
                            egui::Label::new(find::highlighted(ui, &text, &ranges))
                        };
                        ui.add(label.selectable(true).wrap());
                    });
                });
        }
        (top, action)
    });
    let (top, action) = response.inner;
    let mut rect = response.response.rect;
    // Only the content, not the full width the layout spans.
    rect.min.y = rect.min.y.max(top.y);
    (rect, action)
}
