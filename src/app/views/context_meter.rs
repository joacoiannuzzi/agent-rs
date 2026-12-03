//! How full the model's context window is: a small ring beside the model
//! picker, token usage under finished replies, and a divider where the
//! messages a compaction summary replaced end.

use std::f32::consts::TAU;

use eframe::egui::{self, RichText, Sense, Stroke, TextStyle, pos2, vec2};

use crate::app::action::Action;
use crate::app::theme;
use crate::codex::Usage;
use crate::conversation::{Conversation, Role, Status};

/// The ring turns amber from here...
const WARN_AT: f32 = 0.75;
/// ...and red from here.
const CRITICAL_AT: f32 = 0.90;

/// How much of the summary the divider's tooltip shows.
const SUMMARY_PREVIEW_CHARS: usize = 1500;

/// What the meter shows for the open chat.
#[derive(Clone, Debug, Default)]
pub struct ContextMeter {
    /// Tokens in context at the latest reply; `None` until one reports usage.
    pub used: Option<u64>,
    /// The model's usable context window.
    pub window: u64,
    /// Some of the chat's messages are replaced by a summary.
    pub summarized: bool,
    /// A summary is being written.
    pub compacting: bool,
    /// There are messages a new summary could replace, and no turn is running.
    pub can_compact: bool,
    /// Why the last compaction failed.
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Normal,
    Warn,
    Critical,
}

/// The meter's color band for a fill `fraction` (0 to 1).
pub fn level(fraction: f32) -> Level {
    if fraction >= CRITICAL_AT {
        Level::Critical
    } else if fraction >= WARN_AT {
        Level::Warn
    } else {
        Level::Normal
    }
}

impl ContextMeter {
    /// How full the window is, 0 to 1, when known.
    pub fn fraction(&self) -> Option<f32> {
        let used = self.used?;
        Some((used as f32 / self.window.max(1) as f32).clamp(0.0, 1.0))
    }

    pub fn tooltip(&self) -> String {
        let mut lines = Vec::new();
        if self.compacting {
            lines.push("Summarizing earlier messages…".to_owned());
        }
        match self.used {
            Some(used) => lines.push(format!(
                "{} / {} tokens ({:.0}%)",
                format_tokens(used),
                format_tokens(self.window),
                self.fraction().unwrap_or(0.0) * 100.0
            )),
            None => lines.push(format!(
                "Context window: {} tokens\nUsage shows after the next reply.",
                format_tokens(self.window)
            )),
        }
        if self.summarized {
            lines.push("Earlier messages are summarized.".to_owned());
        }
        if let Some(error) = &self.error {
            lines.push(format!("Compaction failed: {error}"));
        }
        if self.can_compact {
            lines.push("Click to compact the conversation.".to_owned());
        }
        lines.join("\n")
    }

    fn color(&self, visuals: &egui::Visuals) -> egui::Color32 {
        match self.fraction().map(level) {
            Some(Level::Critical) => visuals.error_fg_color,
            Some(Level::Warn) => visuals.warn_fg_color,
            _ => theme::palette(visuals).strong,
        }
    }
}

fn store_id() -> egui::Id {
    egui::Id::unique("context_meter")
}

/// Hands this frame's meter to [`show`]; the app calls it before drawing the composer.
pub fn share(ctx: &egui::Context, meter: Option<ContextMeter>) {
    ctx.data_mut(|d| d.insert_temp(store_id(), meter));
}

/// The meter: a ring that fills with the context, and a menu to compact the
/// conversation. Draws nothing when there is no meter to show (no model).
pub fn show(ui: &mut egui::Ui, action: &mut Option<Action>) {
    let Some(meter) = ui
        .ctx()
        .data(|d| d.get_temp::<Option<ContextMeter>>(store_id()))
        .flatten()
    else {
        return;
    };
    let size = 28.0;
    let (rect, response) = ui.allocate_exact_size(vec2(size, size), Sense::click());
    if ui.is_rect_visible(rect) {
        let p = theme::palette(ui.visuals());
        let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&response));
        if response.hovered() || open {
            ui.painter()
                .rect_filled(rect, egui::CornerRadius::same(8), p.row_hover);
        }
        if meter.compacting {
            egui::Spinner::new().paint_at(ui, rect.shrink(7.0));
        } else {
            paint_ring(ui, rect.center(), 7.0, &meter);
        }
    }
    let response = response
        .on_hover_text(meter.tooltip())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    egui::Popup::menu(&response)
        .align(egui::RectAlign::TOP_END)
        .show(|ui| {
            ui.set_min_width(220.0);
            ui.add_enabled_ui(meter.can_compact, |ui| {
                if theme::menu_item(ui, None, "Compact conversation", false).clicked() {
                    *action = Some(Action::CompactConversation);
                }
            })
            .response
            .on_disabled_hover_text(if meter.compacting {
                "Already summarizing."
            } else {
                "Nothing to compact yet, or a reply is in progress."
            });
        });
}

/// A faint full circle with an arc over it, clockwise from the top, for the used share.
fn paint_ring(ui: &egui::Ui, center: egui::Pos2, radius: f32, meter: &ContextMeter) {
    let visuals = ui.visuals();
    let painter = ui.painter();
    let width = 2.5;
    painter.circle_stroke(
        center,
        radius,
        Stroke::new(width, theme::palette(visuals).divider),
    );
    let Some(fraction) = meter.fraction().filter(|f| *f > 0.0) else {
        return;
    };
    let steps = ((fraction * 48.0).ceil() as usize).max(2);
    let points: Vec<egui::Pos2> = (0..=steps)
        .map(|i| {
            let angle = -TAU / 4.0 + TAU * fraction * i as f32 / steps as f32;
            center + radius * vec2(angle.cos(), angle.sin())
        })
        .collect();
    painter.add(egui::Shape::line(
        points,
        Stroke::new(width, meter.color(visuals)),
    ));
}

/// What goes under message `index` in the transcript: its token usage once the
/// reply is finished, and the divider if a summary replaces it and everything above.
pub fn after_message(ui: &mut egui::Ui, conversation: &Conversation, index: usize) {
    let Some(message) = conversation.messages().get(index) else {
        return;
    };
    if message.role == Role::Assistant
        && message.status != Status::Streaming
        && let Some(usage) = &message.usage
    {
        ui.label(
            RichText::new(usage_label(usage))
                .small()
                .color(theme::muted(ui.visuals())),
        )
        .on_hover_text(usage_details(usage));
    }
    if let Some(compaction) = conversation.compaction()
        && compaction.upto == index + 1
    {
        ui.add_space(12.0);
        summary_divider(ui, &compaction.summary);
    }
}

/// A line across the transcript, labeled, with the summary in its tooltip.
fn summary_divider(ui: &mut egui::Ui, summary: &str) {
    let muted = theme::muted(ui.visuals());
    let galley = egui::WidgetText::from(RichText::new("Earlier messages summarized").small())
        .into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            TextStyle::Small,
        );
    let height = galley.size().y + 8.0;
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    if ui.is_rect_visible(rect) {
        let stroke = Stroke::new(1.0, theme::palette(ui.visuals()).divider);
        let center = rect.center();
        let half = galley.size().x / 2.0;
        let painter = ui.painter();
        painter.hline(rect.left()..=center.x - half - 10.0, center.y, stroke);
        painter.hline(center.x + half + 10.0..=rect.right(), center.y, stroke);
        painter.galley(
            pos2(center.x - half, center.y - galley.size().y / 2.0),
            galley,
            muted,
        );
    }
    let preview: String = summary.chars().take(SUMMARY_PREVIEW_CHARS).collect();
    let ellipsis = if preview.len() < summary.len() {
        "…"
    } else {
        ""
    };
    response.on_hover_text(format!(
        "The model now sees this summary instead of the messages above:\n\n{preview}{ellipsis}"
    ));
}

/// One short line about a reply's tokens, e.g. `12k in · 840 out`.
pub fn usage_label(usage: &Usage) -> String {
    let mut label = format!(
        "{} in · {} out",
        format_tokens(usage.input_tokens),
        format_tokens(usage.output_tokens)
    );
    if usage.requests > 1 {
        label.push_str(&format!(" · {} requests", usage.requests));
    }
    label
}

/// The full breakdown, for the label's tooltip.
fn usage_details(usage: &Usage) -> String {
    let mut lines = vec![format!(
        "Input: {} tokens ({} cached)",
        usage.input_tokens, usage.cached_input_tokens
    )];
    lines.push(format!(
        "Output: {} tokens ({} reasoning)",
        usage.output_tokens, usage.reasoning_tokens
    ));
    lines.push(format!("Total: {} tokens", usage.total_tokens));
    if usage.requests > 1 {
        lines.push(format!("Over {} requests", usage.requests));
    }
    lines.push(format!(
        "In context afterwards: {} tokens",
        usage.context_tokens
    ));
    lines.join("\n")
}

/// A token count in a few characters: `950`, `4.2k`, `42k`, `1.2M`.
pub fn format_tokens(tokens: u64) -> String {
    match tokens {
        0..1_000 => tokens.to_string(),
        1_000..10_000 => trim_zero(format!("{:.1}", tokens as f64 / 1_000.0)) + "k",
        10_000..1_000_000 => format!("{}k", (tokens as f64 / 1_000.0).round()),
        _ => trim_zero(format!("{:.1}", tokens as f64 / 1_000_000.0)) + "M",
    }
}

/// `4.0` to `4`, leaving `4.2` alone.
fn trim_zero(number: String) -> String {
    number
        .strip_suffix(".0")
        .map_or(number.clone(), str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_by_threshold() {
        assert_eq!(level(0.0), Level::Normal);
        assert_eq!(level(0.74), Level::Normal);
        assert_eq!(level(0.75), Level::Warn);
        assert_eq!(level(0.89), Level::Warn);
        assert_eq!(level(0.90), Level::Critical);
        assert_eq!(level(1.0), Level::Critical);
    }

    #[test]
    fn describes_usage() {
        let meter = ContextMeter {
            used: Some(42_000),
            window: 272_000,
            ..Default::default()
        };
        assert_eq!(meter.tooltip(), "42k / 272k tokens (15%)");
        assert!((meter.fraction().unwrap() - 0.154).abs() < 0.001);

        let over = ContextMeter {
            used: Some(300_000),
            window: 272_000,
            ..Default::default()
        };
        assert_eq!(over.fraction(), Some(1.0));

        let unknown = ContextMeter {
            window: 258_400,
            summarized: true,
            can_compact: true,
            ..Default::default()
        };
        assert_eq!(unknown.fraction(), None);
        assert!(unknown.tooltip().contains("258k tokens"));
        assert!(unknown.tooltip().contains("summarized"));
        assert!(
            unknown
                .tooltip()
                .ends_with("Click to compact the conversation.")
        );
    }

    #[test]
    fn formats_token_counts() {
        assert_eq!(format_tokens(950), "950");
        assert_eq!(format_tokens(4_000), "4k");
        assert_eq!(format_tokens(4_249), "4.2k");
        assert_eq!(format_tokens(42_400), "42k");
        assert_eq!(format_tokens(258_400), "258k");
        assert_eq!(format_tokens(1_047_576), "1M");
        assert_eq!(format_tokens(1_240_000), "1.2M");
    }

    #[test]
    fn labels_reply_usage() {
        let mut usage = Usage {
            input_tokens: 12_345,
            output_tokens: 840,
            requests: 1,
            ..Default::default()
        };
        assert_eq!(usage_label(&usage), "12k in · 840 out");
        usage.requests = 3;
        assert_eq!(usage_label(&usage), "12k in · 840 out · 3 requests");
        assert!(usage_details(&usage).contains("Over 3 requests"));
    }
}
