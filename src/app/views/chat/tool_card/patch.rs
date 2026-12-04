//! Shows the file summary and colored diff of a patch tool call.

use eframe::egui::text::LayoutJob;
use eframe::egui::{self, FontId, RichText, TextFormat};

use super::super::{PartKey, SUCCESS};
use crate::app::theme;
use crate::conversation::{ToolRun, ToolState};
use crate::tools::patch;

/// The files a patch touches and its diff, open while it waits for approval.
pub(super) fn body(ui: &mut egui::Ui, key: PartKey<'_>, run: &ToolRun) {
    let muted = theme::muted(ui.visuals());
    match patch::parse(&run.command) {
        Ok(hunks) => {
            ui.add(
                egui::Label::new(RichText::new(patch::summary(&hunks)).monospace())
                    .selectable(true)
                    .wrap(),
            );
        }
        // Invalid patches show their error below; the raw text is in the diff.
        Err(_) => {
            ui.label(RichText::new("Malformed patch").small().color(muted));
        }
    }
    egui::CollapsingHeader::new(RichText::new("Diff").small().color(muted))
        .id_salt(("patch-diff", key))
        .open(run.state.eq(&ToolState::Pending).then_some(true))
        .default_open(false)
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(("patch-diff-scroll", key))
                .max_height(320.0)
                // Near the bottom of the chat the space left is small; don't
                // shrink below the content (or this height).
                .min_scrolled_height(320.0)
                .show(ui, |ui| {
                    ui.add(egui::Label::new(diff_layout(ui, &run.command)).selectable(true));
                });
        });
}

/// The patch text colored like a diff: additions green, removals red.
fn diff_layout(ui: &egui::Ui, patch_text: &str) -> LayoutJob {
    let visuals = ui.visuals();
    let font = FontId::monospace(13.0);
    let mut job = LayoutJob::default();
    for line in patch_text.lines() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if matches!(line.trim(), "*** Begin Patch" | "*** End Patch") {
            continue;
        }
        let color = if line.starts_with("***") {
            visuals.strong_text_color()
        } else if line.starts_with('+') {
            SUCCESS
        } else if line.starts_with('-') {
            visuals.error_fg_color
        } else if line.starts_with("@@") {
            theme::ACCENT
        } else {
            theme::muted(visuals)
        };
        let format = TextFormat::simple(font.clone(), color);
        job.append(line, 0.0, format.clone());
        job.append("\n", 0.0, format);
    }
    job
}
