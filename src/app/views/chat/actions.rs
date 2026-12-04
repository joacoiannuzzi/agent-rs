//! Shows message hover actions and timestamps without moving the transcript.

use eframe::egui::{self, Align, Id, Layout, Rect, RichText, UiBuilder, pos2, vec2};

use super::buttons::{Glyph, copy_button, glyph_button};
use super::messages::MessageCtx;
use super::{changes, time};
use crate::app::action::Action;
use crate::app::theme::{self, Icon};
use crate::conversation::{Message, Role, Status};

/// Height of the row of actions under each message.
pub(super) const ACTION_ROW_HEIGHT: f32 = 28.0;

/// Size of the action buttons.
const ACTION_SIZE: f32 = 26.0;

/// What a click in a message's action row asks for.
pub(super) enum RowClick {
    Edit,
    Regenerate,
    Branch,
    /// Anything else, such as reviewing or reverting the turn's file changes.
    Action(Action),
}

/// Copy, edit, regenerate and branch buttons with the message's time, and
/// review and revert for a turn that changed files. Shown while the pointer
/// is over the message (always under the last reply); the row keeps its
/// space either way, so nothing moves.
pub(super) fn action_row(
    ui: &mut egui::Ui,
    message: &Message,
    ctx: &MessageCtx<'_>,
    top: f32,
    turn: Option<&changes::TurnState>,
) -> Option<RowClick> {
    let row = Rect::from_min_size(
        ui.cursor().min,
        vec2(ui.available_width(), ACTION_ROW_HEIGHT),
    );
    let block = Rect::from_min_max(pos2(row.left(), top), row.max);
    let is_user = message.role == Role::User;
    let pinned = ctx.last && !is_user;
    let visible =
        message.status != Status::Streaming && (pinned || ui.rect_contains_pointer(block));
    let mut click = None;
    if visible {
        let layout = if is_user {
            Layout::right_to_left(Align::Center)
        } else {
            Layout::left_to_right(Align::Center)
        };
        let mut row_ui = ui.new_child(UiBuilder::new().max_rect(row).layout(layout));
        let ui = &mut row_ui;
        ui.spacing_mut().item_spacing.x = 2.0;
        let copy_id = Id::unique(("copy-message", ctx.chat_id, ctx.index));
        let text = || message.text();
        if is_user {
            if !ctx.busy
                && glyph_button(ui, Glyph::Icon(Icon::Pencil), ACTION_SIZE, "Edit").clicked()
            {
                click = Some(RowClick::Edit);
            }
            copy_button(ui, copy_id, ACTION_SIZE, text);
            if let Some(turn) = turn {
                let tooltip = changes::review_tooltip(turn);
                if glyph_button(ui, Glyph::Icon(Icon::Diff), ACTION_SIZE, &tooltip).clicked() {
                    click = Some(RowClick::Action(changes::review(ctx.index)));
                }
                if turn.can_revert
                    && !ctx.busy
                    && glyph_button(ui, Glyph::Undo, ACTION_SIZE, changes::REVERT_TOOLTIP).clicked()
                {
                    click = Some(RowClick::Action(changes::revert(ctx.index)));
                }
            }
        } else {
            copy_button(ui, copy_id, ACTION_SIZE, text);
            if ctx.last
                && !ctx.busy
                && glyph_button(ui, Glyph::Retry, ACTION_SIZE, "Regenerate").clicked()
            {
                click = Some(RowClick::Regenerate);
            }
            if glyph_button(ui, Glyph::Branch, ACTION_SIZE, "Branch from here").clicked() {
                click = Some(RowClick::Branch);
            }
        }
        let when = time::short(message.created_at);
        if !when.is_empty() {
            ui.add_space(4.0);
            ui.label(
                RichText::new(when)
                    .small()
                    .color(theme::muted(ui.visuals())),
            )
            .on_hover_text(time::long(message.created_at));
        }
    }
    ui.advance_cursor_after_rect(row);
    click
}
