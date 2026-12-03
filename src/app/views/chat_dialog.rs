use eframe::egui::{self, Align, Color32, CornerRadius, Layout, Margin, RichText, vec2};

use crate::app::action::Action;
use crate::app::state::ChatDialog;
use crate::app::theme;

/// The rename or delete dialog for a chat.
pub fn show(ctx: &egui::Context, dialog: &mut ChatDialog) -> Option<Action> {
    let mut action = None;
    let style = ctx.style_of(ctx.theme());
    let frame = egui::Frame::window(&style)
        .inner_margin(Margin::same(24))
        .corner_radius(CornerRadius::same(16));
    let response = egui::Modal::new(egui::Id::unique("chat-dialog"))
        .frame(frame)
        .show(ctx, |ui| {
            ui.set_width(380.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            match dialog {
                ChatDialog::Rename { text, .. } => {
                    ui.label(RichText::new("Rename chat").size(18.0).strong());
                    ui.add_space(14.0);
                    let edit = ui.add(
                        egui::TextEdit::singleline(text)
                            .id(egui::Id::unique("rename-chat-input"))
                            .desired_width(f32::INFINITY)
                            .margin(Margin::symmetric(10, 8)),
                    );
                    if !edit.has_focus() && !edit.lost_focus() {
                        edit.request_focus();
                    }
                    let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    ui.add_space(24.0);
                    buttons(ui, "Rename", None, !text.trim().is_empty(), |confirmed| {
                        action = Some(if confirmed {
                            Action::RenameChat(text.clone())
                        } else {
                            Action::CloseChatDialog
                        });
                    });
                    if enter && !text.trim().is_empty() {
                        action = Some(Action::RenameChat(text.clone()));
                    }
                }
                ChatDialog::Delete { id, title } => {
                    ui.label(RichText::new("Delete chat?").size(18.0).strong());
                    ui.add_space(12.0);
                    ui.label(format!("“{title}” will be deleted from this computer."));
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new("This can't be undone.")
                            .small()
                            .color(theme::muted(ui.visuals())),
                    );
                    ui.add_space(24.0);
                    let danger = ui.visuals().error_fg_color.gamma_multiply(0.85);
                    buttons(ui, "Delete", Some(danger), true, |confirmed| {
                        action = Some(if confirmed {
                            Action::DeleteChat(id.clone())
                        } else {
                            Action::CloseChatDialog
                        });
                    });
                }
            }
        });
    // Escape or a click outside the dialog.
    if action.is_none() && response.should_close() {
        action = Some(Action::CloseChatDialog);
    }
    action
}

/// Cancel and a confirm button, right-aligned. `on_click(true)` means confirm.
fn buttons(
    ui: &mut egui::Ui,
    confirm: &str,
    fill: Option<Color32>,
    enabled: bool,
    mut on_click: impl FnMut(bool),
) {
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), 34.0),
        Layout::right_to_left(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let button = match fill {
                Some(fill) => {
                    egui::Button::new(RichText::new(confirm).strong().color(Color32::WHITE))
                        .fill(fill)
                        .corner_radius(CornerRadius::same(10))
                }
                None => theme::primary_button(ui, confirm),
            }
            .min_size(vec2(80.0, 34.0));
            if ui.add_enabled(enabled, button).clicked() {
                on_click(true);
            }
            let cancel = egui::Button::new("Cancel")
                .corner_radius(CornerRadius::same(10))
                .min_size(vec2(80.0, 34.0));
            if ui.add(cancel).clicked() {
                on_click(false);
            }
        },
    );
}
