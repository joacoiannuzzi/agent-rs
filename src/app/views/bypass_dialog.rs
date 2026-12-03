use eframe::egui::{self, Color32, CornerRadius, RichText};

use crate::app::action::Action;
use crate::app::theme;

/// Asks the user to confirm before commands run without approval.
pub fn show(ctx: &egui::Context) -> Option<Action> {
    let mut action = None;
    let response = egui::Modal::new(egui::Id::unique("bypass-permissions")).show(ctx, |ui| {
        ui.set_max_width(400.0);
        ui.label(RichText::new("Bypass permissions?").heading().strong());
        ui.add_space(6.0);
        ui.label(
            "The model will run shell commands as soon as it asks, without showing them to \
             you first. A command can do anything your user account can, including changing \
             or deleting files.",
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new("This lasts until you turn it off or quit the app.")
                .small()
                .color(theme::muted(ui.visuals())),
        );
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            let confirm = egui::Button::new(
                RichText::new("Bypass permissions")
                    .strong()
                    .color(Color32::WHITE),
            )
            .fill(ui.visuals().warn_fg_color.gamma_multiply(0.85))
            .corner_radius(CornerRadius::same(8));
            if ui.add(confirm).clicked() {
                action = Some(Action::SetBypassPermissions(true));
            }
            if ui.button("Cancel").clicked() {
                action = Some(Action::CancelBypassPermissions);
            }
        });
    });
    // Escape or a click outside the dialog.
    if action.is_none() && response.should_close() {
        action = Some(Action::CancelBypassPermissions);
    }
    action
}
