//! Small icon buttons for the transcript: message actions, the find bar and
//! the jump-to-bottom button.

use std::f32::consts::PI;

use eframe::egui::{self, Color32, Pos2, Response, Sense, Stroke, Ui, pos2, vec2};

use crate::app::theme::{self, Icon};

/// How long a copy button shows a check mark after a click, in seconds.
const COPIED_FOR: f64 = 1.5;

#[derive(Clone, Copy)]
pub enum Glyph {
    Icon(Icon),
    /// A circular arrow, for regenerating a reply.
    Retry,
    /// A forking line, for branching a chat.
    Branch,
    /// An arrow turning back, for reverting file changes.
    Undo,
    ChevronUp,
    ChevronDown,
    Close,
    ArrowDown,
}

/// A frameless square button with a thin glyph that darkens on hover.
pub fn glyph_button(ui: &mut Ui, glyph: Glyph, size: f32, tooltip: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(size, size), Sense::click());
    if ui.is_rect_visible(rect) {
        let p = theme::palette(ui.visuals());
        let color = if response.hovered() {
            p.strong
        } else {
            p.muted
        };
        paint(ui, glyph, rect.center(), 14.0, color);
    }
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tooltip)
}

/// A button that copies `text` and shows a check mark for a moment after.
/// `id` tells copy buttons apart.
pub fn copy_button(ui: &mut Ui, id: egui::Id, size: f32, text: impl FnOnce() -> String) {
    let copied_id = egui::Id::unique("transcript-copied");
    let now = ui.input(|i| i.time);
    let copied_at = ui
        .data(|d| d.get_temp::<(egui::Id, f64)>(copied_id))
        .filter(|(copied, at)| *copied == id && now - at < COPIED_FOR);
    let glyph = Glyph::Icon(if copied_at.is_some() {
        Icon::Check
    } else {
        Icon::Copy
    });
    if glyph_button(ui, glyph, size, "Copy").clicked() {
        ui.ctx().copy_text(text());
        ui.data_mut(|d| d.insert_temp(copied_id, (id, now)));
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs_f64(COPIED_FOR));
    }
}

/// Paints `glyph` in a `size` square centered on `c`.
pub fn paint(ui: &Ui, glyph: Glyph, c: Pos2, size: f32, color: Color32) {
    let painter = ui.painter();
    let s = size / 2.0;
    let stroke = Stroke::new(1.4, color);
    match glyph {
        Glyph::Icon(icon) => theme::paint_icon(ui, icon, c, size, color),
        Glyph::Retry => {
            // Most of a circle, open at the top, with an arrowhead on its end.
            let r = s * 0.7;
            let (a0, a1) = (-PI / 3.0, PI * 4.0 / 3.0);
            let points: Vec<Pos2> = (0..=24)
                .map(|i| a0 + (a1 - a0) * i as f32 / 24.0)
                .map(|a| c + vec2(a.cos(), a.sin()) * r)
                .collect();
            painter.line(points, stroke);
            let tip = c + vec2(a1.cos(), a1.sin()) * r;
            let along = vec2(-a1.sin(), a1.cos());
            let head = s * 0.4;
            for turn in [0.6_f32, -0.6] {
                let back = egui::emath::Rot2::from_angle(turn) * -along;
                painter.line_segment([tip, tip + back * head], stroke);
            }
        }
        Glyph::Branch => {
            let top_left = pos2(c.x - s * 0.45, c.y - s * 0.65);
            let bottom_left = pos2(c.x - s * 0.45, c.y + s * 0.65);
            let top_right = pos2(c.x + s * 0.5, c.y - s * 0.65);
            let dot = s * 0.2;
            painter.line_segment(
                [top_left + vec2(0.0, dot), bottom_left - vec2(0.0, dot)],
                stroke,
            );
            painter.line(
                vec![
                    top_right + vec2(0.0, dot),
                    pos2(top_right.x, c.y - s * 0.1),
                    pos2(top_left.x, c.y + s * 0.4),
                ],
                stroke,
            );
            for point in [top_left, bottom_left, top_right] {
                painter.circle_stroke(point, dot, stroke);
            }
        }
        Glyph::Undo => {
            // An arrow pointing left whose tail loops down and back.
            let tip = pos2(c.x - s * 0.65, c.y - s * 0.3);
            let turn = pos2(c.x + s * 0.15, c.y + s * 0.1);
            let r = s * 0.4;
            let mut points = vec![tip];
            points.extend((0..=12).map(|i| {
                let a = -PI / 2.0 + PI * i as f32 / 12.0;
                turn + vec2(a.cos(), a.sin()) * r
            }));
            points.push(pos2(c.x - s * 0.35, turn.y + r));
            painter.line(points, stroke);
            let head = s * 0.32;
            painter.line_segment([tip, tip + vec2(head, -head)], stroke);
            painter.line_segment([tip, tip + vec2(head, head)], stroke);
        }
        Glyph::ChevronUp => theme_chevron(ui, c, s, -1.0, stroke),
        Glyph::ChevronDown => theme_chevron(ui, c, s, 1.0, stroke),
        Glyph::Close => {
            let d = s * 0.55;
            painter.line_segment([c + vec2(-d, -d), c + vec2(d, d)], stroke);
            painter.line_segment([c + vec2(-d, d), c + vec2(d, -d)], stroke);
        }
        Glyph::ArrowDown => {
            let (top, bottom) = (c.y - s * 0.7, c.y + s * 0.7);
            painter.vline(c.x, top..=bottom, stroke);
            painter.line(
                vec![
                    pos2(c.x - s * 0.5, bottom - s * 0.5),
                    pos2(c.x, bottom),
                    pos2(c.x + s * 0.5, bottom - s * 0.5),
                ],
                stroke,
            );
        }
    }
}

/// A chevron pointing down (`dir` 1) or up (`dir` -1).
fn theme_chevron(ui: &Ui, c: Pos2, s: f32, dir: f32, stroke: Stroke) {
    let (w, h) = (s * 0.55, s * 0.3 * dir);
    ui.painter().line(
        vec![
            pos2(c.x - w, c.y - h),
            pos2(c.x, c.y + h),
            pos2(c.x + w, c.y - h),
        ],
        stroke,
    );
}
