//! Edits a user message inline, preserving keyboard submission and cancellation.

use eframe::egui::{self, Align, CornerRadius, Id, Key, Layout, Margin, Modifiers, vec2};

use super::messages::MessageCtx;
use crate::app::theme;
use crate::conversation::Message;

/// A user message open in the inline editor.
pub(super) struct Edit {
    pub(super) index: usize,
    pub(super) text: String,
    /// The editor takes focus on the next frame.
    pub(super) focus: bool,
}

impl Edit {
    pub(super) fn new(index: usize, message: &Message) -> Self {
        Self {
            index,
            text: crate::skills::prompt::command_text(&message.text(), &message.attachments),
            focus: true,
        }
    }
}

/// What the user did in the inline editor.
pub(super) enum EditOutcome {
    Cancel,
    Send(String),
}

/// A user message open for editing: Enter or Send resends it, Escape or
/// Cancel puts it back.
pub(super) fn edit_box(
    ui: &mut egui::Ui,
    edit: &mut Edit,
    ctx: &MessageCtx<'_>,
    message: &Message,
) -> Option<EditOutcome> {
    let id = Id::unique(("edit-message", ctx.chat_id, ctx.index));
    let focused = ui.memory(|m| m.has_focus(id));
    // `consume_key` ignores an extra Shift, so Shift+Enter is ruled out first.
    let (enter, escape) = if focused {
        ui.input_mut(|i| {
            let enter = !i.modifiers.shift && i.consume_key(Modifiers::NONE, Key::Enter);
            (enter, i.consume_key(Modifiers::NONE, Key::Escape))
        })
    } else {
        (false, false)
    };
    let has_files = message
        .attachments
        .iter()
        .any(|a| !matches!(a.content, crate::attachment::AttachmentContent::Skill(_)));
    let can_send = !ctx.busy && (!edit.text.trim().is_empty() || has_files);
    let mut outcome = None;
    egui::Frame::new()
        .fill(theme::user_bubble(ui.visuals()))
        .corner_radius(CornerRadius::same(18))
        .inner_margin(Margin::symmetric(16, 11))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let response = ui.add(
                egui::TextEdit::multiline(&mut edit.text)
                    .id(id)
                    .hint_text("Edit message")
                    .frame(egui::Frame::NONE)
                    .desired_rows(2)
                    .desired_width(f32::INFINITY),
            );
            if std::mem::take(&mut edit.focus) {
                response.request_focus();
            }
            ui.add_space(4.0);
            // A row of button height: a bare `with_layout` here would take all
            // the height left in the chat.
            let row = vec2(ui.available_width(), ui.spacing().interact_size.y);
            ui.allocate_ui_with_layout(row, Layout::right_to_left(Align::Center), |ui| {
                let send = ui.add_enabled(can_send, theme::primary_button(ui, "Send"));
                if can_send && (send.clicked() || enter) {
                    outcome = Some(EditOutcome::Send(edit.text.clone()));
                }
                if ui.button("Cancel").clicked() || escape {
                    outcome = Some(EditOutcome::Cancel);
                }
            });
        });
    outcome
}
