//! Auto mode's note on a tool card: the check in progress, why it asks, or
//! why it ran the call without asking.

use eframe::egui::{self, RichText};

use crate::app::theme;
use crate::conversation::{ToolRun, ToolState};

/// Shows what Auto mode made of `run`, if anything.
pub fn show(ui: &mut egui::Ui, run: &ToolRun) {
    let muted = theme::muted(ui.visuals());
    let check = &run.auto_check;
    if run.state == ToolState::Pending && check.checking() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(
                RichText::new("Checking whether this can run without asking…")
                    .small()
                    .color(muted),
            );
        });
        return;
    }
    let Some(reason) = &check.reason else {
        return;
    };
    let text = match run.state {
        ToolState::Pending => RichText::new(format!("Auto mode asks you: {reason}")).color(muted),
        _ if run.auto_approved => {
            RichText::new(format!("Auto-approved: {reason}")).color(ui.visuals().warn_fg_color)
        }
        _ => return,
    };
    ui.add(egui::Label::new(text.small()).selectable(true).wrap());
}
