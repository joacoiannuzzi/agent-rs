//! The ChatGPT plan's usage limits, in the Session section: a row for each
//! window (5-hour, weekly) with how much is used, when it resets, and a thin
//! bar that turns amber and then red as it fills, like the context ring.

use std::time::Duration;

use eframe::egui::{self, CornerRadius, Rect, RichText, Sense, pos2, vec2};

use super::{LABEL_SIZE, LABEL_X, Lead, VALUE_SIZE, describe, paint_lead, text_galley, title_case};
use crate::app::theme;
use crate::app::views::chat::time;
use crate::app::views::context_meter::{Level, level, level_color};
use crate::codex::limits::{self, LimitWindow, RateLimits};

/// A limit row is taller than the others, to fit its bar.
const ROW_HEIGHT: f32 = 38.0;
const BAR_HEIGHT: f32 = 4.0;

/// A row per window; nothing until a response has reported the limits.
pub(super) fn rows(ui: &mut egui::Ui, limits: Option<&RateLimits>) {
    let Some(limits) = limits else {
        return;
    };
    let now = limits::now();
    for (name, window) in limits.windows() {
        row(ui, &name, window, now);
    }
    // Keeps "resets in" current while nothing else repaints.
    ui.ctx().request_repaint_after(Duration::from_secs(30));
}

/// What a window's row says: its value, its hover text, and how full it is
/// (0 once the window has reset, since the old figure no longer holds).
fn describe_window(name: &str, window: &LimitWindow, now: i64) -> (String, String, f32) {
    if window.has_reset(now) {
        return (
            "Reset".to_owned(),
            format!(
                "The {} has started over since the last reply.\n\
                 The next request shows how much is used.",
                name.to_lowercase()
            ),
            0.0,
        );
    }
    let percent = format!("{}%", window.used_percent.round());
    let mut hover = vec![format!("{percent} of the {} used", name.to_lowercase())];
    let value = match (window.resets_in(now), window.resets_at) {
        (Some(when), Some(at)) => {
            let clock = time::short(u64::try_from(at).unwrap_or(0));
            hover.push(format!("{} ({clock})", title_case(&when)));
            format!("{percent} · {when}")
        }
        _ => format!("{percent} used"),
    };
    hover.push("Shared by every chat on this ChatGPT account.".to_owned());
    (value, hover.join("\n"), window.fraction())
}

fn row(ui: &mut egui::Ui, name: &str, window: &LimitWindow, now: i64) {
    let (value, hover, fraction) = describe_window(name, window, now);
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, ROW_HEIGHT), Sense::hover());
    describe(&response, false, name, Some(&value));
    if ui.is_rect_visible(rect) {
        paint_row(ui, rect, name, &value, fraction);
    }
    response.on_hover_text(hover);
}

fn paint_row(ui: &egui::Ui, rect: Rect, name: &str, value: &str, fraction: f32) {
    let p = theme::palette(ui.visuals());
    let band = level(fraction);
    let color = level_color(ui.visuals(), band);
    let tint = match band {
        Level::Normal => None,
        _ => Some(color),
    };

    // The label line sits where a normal row's would; the bar goes under it.
    let line = Rect::from_min_size(rect.min, vec2(rect.width(), 30.0));
    paint_lead(ui, Lead::Dot(tint.unwrap_or(p.muted)), line);
    let left = rect.left() + LABEL_X;
    let right = rect.right() - 8.0;

    let value_galley = text_galley(
        ui,
        RichText::new(value).size(VALUE_SIZE),
        ((right - left) * 0.7).max(40.0),
    );
    let value_pos = pos2(
        right - value_galley.size().x,
        line.center().y - value_galley.size().y / 2.0,
    );
    ui.painter()
        .galley(value_pos, value_galley, tint.unwrap_or(p.muted));

    let label = text_galley(
        ui,
        RichText::new(name).size(LABEL_SIZE),
        (value_pos.x - 10.0 - left).max(0.0),
    );
    let label_pos = pos2(left, line.center().y - label.size().y / 2.0);
    ui.painter().galley(label_pos, label, p.text);

    let track = Rect::from_min_max(
        pos2(left, line.bottom() - 2.0),
        pos2(right, line.bottom() - 2.0 + BAR_HEIGHT),
    );
    let radius = CornerRadius::same(2);
    ui.painter().rect_filled(track, radius, p.row_hover);
    if fraction > 0.0 {
        let fill = Rect::from_min_size(
            track.min,
            vec2((track.width() * fraction).max(BAR_HEIGHT), BAR_HEIGHT),
        );
        ui.painter().rect_filled(fill, radius, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    fn window(used: f64, resets_at: Option<i64>) -> LimitWindow {
        LimitWindow {
            used_percent: used,
            window_minutes: Some(300),
            resets_at,
        }
    }

    #[test]
    fn values_read_right() {
        let (value, hover, fraction) =
            describe_window("5-hour limit", &window(42.4, Some(NOW + 8_040)), NOW);
        assert_eq!(value, "42% · resets in 2h 14m");
        assert!(hover.starts_with("42% of the 5-hour limit used\nResets in 2h 14m ("));
        assert!((fraction - 0.424).abs() < 1e-6);

        let (value, ..) = describe_window("Weekly limit", &window(7.0, None), NOW);
        assert_eq!(value, "7% used");

        let (value, hover, fraction) =
            describe_window("Weekly limit", &window(95.0, Some(NOW - 5)), NOW);
        assert_eq!(value, "Reset");
        assert!(hover.contains("weekly limit has started over"));
        assert_eq!(fraction, 0.0);
    }
}
