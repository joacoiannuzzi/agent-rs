use eframe::egui::{self, Align, Color32, CornerRadius, Layout, Margin, RichText, vec2};

use crate::app::action::Action;
use crate::app::theme;
use crate::permissions::PermissionMode;

/// Asks the user to confirm before commands run without approval.
pub fn show(ctx: &egui::Context) -> Option<Action> {
    let mut action = None;
    let style = ctx.style_of(ctx.theme());
    let frame = egui::Frame::window(&style)
        .inner_margin(Margin::same(24))
        .corner_radius(CornerRadius::same(16));
    let response = egui::Modal::new(egui::Id::unique("bypass-permissions"))
        .frame(frame)
        .show(ctx, |ui| {
            ui.set_width(400.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.label(RichText::new("Bypass permissions?").size(18.0).strong());
            ui.add_space(12.0);
            ui.label(
                "The model will run shell commands as soon as it asks, without showing them \
                 to you first. A command can do anything your user account can, including \
                 changing or deleting files.",
            );
            ui.add_space(10.0);
            ui.label(
                RichText::new("This lasts until you turn it off or quit the app.")
                    .small()
                    .color(theme::muted(ui.visuals())),
            );
            ui.add_space(24.0);
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), 34.0),
                Layout::right_to_left(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let confirm = egui::Button::new(
                        RichText::new("Bypass permissions")
                            .strong()
                            .color(Color32::WHITE),
                    )
                    .fill(ui.visuals().warn_fg_color.gamma_multiply(0.85))
                    .corner_radius(CornerRadius::same(10))
                    .min_size(vec2(0.0, 34.0));
                    if ui.add(confirm).clicked() {
                        action = Some(Action::SetPermissionMode(PermissionMode::Bypass));
                    }
                    let cancel = egui::Button::new("Cancel")
                        .corner_radius(CornerRadius::same(10))
                        .min_size(vec2(80.0, 34.0));
                    if ui.add(cancel).clicked() {
                        action = Some(Action::CancelBypassPermissions);
                    }
                },
            );
        });
    // Escape or a click outside the dialog.
    if action.is_none() && response.should_close() {
        action = Some(Action::CancelBypassPermissions);
    }
    action
}
