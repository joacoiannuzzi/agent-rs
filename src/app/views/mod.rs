pub mod attachments;
pub mod bypass_dialog;
pub mod chat;
pub mod chat_dialog;
pub mod composer;
pub mod context_meter;
pub mod context_panel;
pub mod diff;
pub mod file_picker;
pub mod header;
pub mod inspector;
pub mod login;
pub mod mcp_dialog;
pub mod mcp_settings;
pub mod plan;
pub mod preview;
pub mod question;
pub mod settings;
pub mod sidebar;
pub mod skill_picker;
pub mod skills_settings;
pub mod tasks;

use eframe::egui;

use super::theme::CONTENT_WIDTH;

/// Lays out `add` in a column at most `CONTENT_WIDTH` wide, centered horizontally.
pub fn centered_column<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let width = ui.available_width().min(CONTENT_WIDTH);
    let margin = ((ui.available_width() - width) / 2.0).max(0.0);
    ui.horizontal_top(|ui| {
        ui.add_space(margin);
        ui.vertical(|ui| {
            ui.set_width(width);
            add(ui)
        })
        .inner
    })
    .inner
}
