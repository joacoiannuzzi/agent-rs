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

/// Room kept free on each side of a column narrower than `CONTENT_WIDTH`,
/// so the chat's scroll bar never covers the edge of its cards.
const GUTTER: f32 = 10.0;

/// Lays out `add` in a column at most `CONTENT_WIDTH` wide, centered
/// horizontally, keeping `GUTTER` free on both sides when space is short.
pub fn centered_column<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let width = (ui.available_width() - 2.0 * GUTTER).clamp(0.0, CONTENT_WIDTH);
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

#[cfg(test)]
mod tests {
    use eframe::egui::{Rect, vec2};
    use egui_kittest::Harness;

    use super::{CONTENT_WIDTH, GUTTER, centered_column};

    /// The column's rect in a window `width` wide.
    fn column(width: f32) -> (Rect, Rect) {
        let mut harness = Harness::builder()
            .with_size(vec2(width, 200.0))
            .build_ui_state(
                |ui, state: &mut (Rect, Rect)| {
                    state.0 = ui.max_rect();
                    state.1 = centered_column(ui, |ui| {
                        ui.label("x");
                        ui.min_rect()
                    });
                },
                (Rect::NOTHING, Rect::NOTHING),
            );
        harness.run_ok();
        *harness.state()
    }

    #[test]
    fn a_narrow_column_keeps_clear_of_the_edges() {
        let (area, inner) = column(400.0);
        assert!(inner.left() >= area.left() + GUTTER - 0.5);
        assert!(inner.right() <= area.right() - GUTTER + 0.5);
    }

    #[test]
    fn a_wide_column_is_centered_at_its_full_width() {
        let (area, inner) = column(CONTENT_WIDTH + 400.0);
        assert!((inner.width() - CONTENT_WIDTH).abs() < 1.0);
        assert!((inner.center().x - area.center().x).abs() < 1.0);
    }
}
