//! The conversation info panel's context section: how full the context
//! window is, whether earlier messages are summarized, the last reply's
//! tokens, and buttons to compact or open the detailed breakdown.

use eframe::egui::{self, CornerRadius, RichText, Sense, vec2};

use super::{InspectorProps, empty, row, section, subheading};
use crate::app::action::Action;
use crate::app::theme;
use crate::app::views::context_meter::{ContextMeter, format_tokens, level, level_color};
use crate::codex::Usage;
use crate::conversation::{Conversation, Role, Status};

/// How tall the fill bar is.
const BAR_HEIGHT: f32 = 8.0;

/// Draws the section.
pub(super) fn show(ui: &mut egui::Ui, props: &InspectorProps<'_>, actions: &mut Vec<Action>) {
    let summary = props.meter.as_ref().map_or_else(|| "—".to_owned(), summary);
    section(ui, "Context", Some(&summary), |ui| match &props.meter {
        Some(meter) => contents(ui, meter, props.conversation, actions),
        None => empty(ui, "Shows once the model list has loaded."),
    });
}

fn contents(
    ui: &mut egui::Ui,
    meter: &ContextMeter,
    conversation: &Conversation,
    actions: &mut Vec<Action>,
) {
    bar(ui, meter);
    ui.add_space(6.0);
    match meter.used {
        Some(used) => {
            row(ui, "Used", format!("{} tokens", format_tokens(used)));
            row(
                ui,
                "Window",
                format!("{} tokens", format_tokens(meter.window)),
            );
            row(
                ui,
                "Free",
                format!("{} tokens", format_tokens(free_tokens(used, meter.window))),
            );
        }
        None => {
            row(
                ui,
                "Window",
                format!("{} tokens", format_tokens(meter.window)),
            );
            empty(ui, "Usage shows after the next reply.");
        }
    }
    let summarized = conversation.summarized();
    if summarized > 0 {
        row(ui, "Compacted", summarized_label(summarized));
    }
    if meter.compacting {
        let muted = theme::muted(ui.visuals());
        ui.horizontal(|ui| {
            ui.label(RichText::new("State").small().color(muted));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label("Compacting…");
                ui.add(egui::Spinner::new().size(12.0));
            });
        });
    }
    if let Some(error) = &meter.error {
        let color = ui.visuals().error_fg_color;
        ui.add(
            egui::Label::new(
                RichText::new(format!("Compaction failed: {error}"))
                    .small()
                    .color(color),
            )
            .wrap(),
        );
    }

    if let Some(usage) = last_usage(conversation) {
        subheading(ui, "Last reply");
        row(
            ui,
            "Input",
            with_part(usage.input_tokens, usage.cached_input_tokens, "cached"),
        );
        row(
            ui,
            "Output",
            with_part(usage.output_tokens, usage.reasoning_tokens, "reasoning"),
        );
    }

    ui.add_space(6.0);
    ui.horizontal(|ui| {
        let compact = ui
            .add_enabled(
                meter.can_compact && !meter.compacting,
                egui::Button::new("Compact").corner_radius(CornerRadius::same(8)),
            )
            .on_hover_text(
                "Summarize the conversation so far; the summary replaces the earlier \
                 messages in the model's context.",
            )
            .on_disabled_hover_text(if meter.compacting {
                "Already summarizing."
            } else {
                "Nothing to compact yet, or a reply is in progress."
            });
        if compact.clicked() {
            actions.push(Action::CompactConversation);
        }
        let details = if meter.panel_open {
            "Hide details"
        } else {
            "Details…"
        };
        if ui
            .add(egui::Button::new(details).corner_radius(CornerRadius::same(8)))
            .on_hover_text("See what fills the context window.")
            .clicked()
        {
            actions.push(Action::ToggleContextPanel);
        }
    });
}

/// A rounded bar across the section, filled by the used share and colored
/// like the meter ring.
fn bar(ui: &mut egui::Ui, meter: &ContextMeter) {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, BAR_HEIGHT), Sense::hover());
    if ui.is_rect_visible(rect) {
        let visuals = ui.visuals();
        let radius = CornerRadius::same((BAR_HEIGHT / 2.0) as u8);
        let painter = ui.painter();
        painter.rect_filled(rect, radius, theme::palette(visuals).divider);
        if let Some(fraction) = meter.fraction().filter(|f| *f > 0.0) {
            // At least as wide as it is tall, so a sliver still looks round.
            let fill = (width * fraction).max(BAR_HEIGHT).min(width);
            let filled = egui::Rect::from_min_size(rect.min, vec2(fill, BAR_HEIGHT));
            painter.rect_filled(filled, radius, level_color(visuals, level(fraction)));
        }
    }
    response.on_hover_text(match meter.used {
        Some(used) => format!(
            "{} of {} tokens used",
            format_tokens(used),
            format_tokens(meter.window)
        ),
        None => "Usage shows after the next reply.".to_owned(),
    });
}

/// The section's header summary, e.g. `42% · 115k / 272k`, or `— / 272k`
/// before any reply has reported usage.
fn summary(meter: &ContextMeter) -> String {
    match meter.used {
        Some(used) => format!(
            "{} · {} / {}",
            percent(used, meter.window),
            format_tokens(used),
            format_tokens(meter.window)
        ),
        None => format!("— / {}", format_tokens(meter.window)),
    }
}

/// `used` as a share of `window`: `42%`, `<1%` for a sliver, at most `100%`.
fn percent(used: u64, window: u64) -> String {
    let share = (used as f64 / window.max(1) as f64).min(1.0);
    if share > 0.0 && share < 0.005 {
        "<1%".to_owned()
    } else {
        format!("{:.0}%", share * 100.0)
    }
}

/// Tokens left in the window; zero when it's over full.
fn free_tokens(used: u64, window: u64) -> u64 {
    window.saturating_sub(used)
}

/// `1 message summarized`, `12 messages summarized`.
fn summarized_label(count: usize) -> String {
    let noun = if count == 1 { "message" } else { "messages" };
    format!("{count} {noun} summarized")
}

/// A count with a part of it in brackets when there is one: `12k (8k cached)`.
fn with_part(total: u64, part: u64, label: &str) -> String {
    if part == 0 {
        format_tokens(total)
    } else {
        format!("{} ({} {label})", format_tokens(total), format_tokens(part))
    }
}

/// The usage of the latest finished reply that reported one.
fn last_usage(conversation: &Conversation) -> Option<&Usage> {
    conversation
        .messages()
        .iter()
        .rev()
        .filter(|m| m.role == Role::Assistant && m.status != Status::Streaming)
        .find_map(|m| m.usage.as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarizes_usage() {
        let meter = ContextMeter {
            used: Some(115_000),
            window: 272_000,
            ..Default::default()
        };
        assert_eq!(summary(&meter), "42% · 115k / 272k");
        let unknown = ContextMeter {
            window: 272_000,
            ..Default::default()
        };
        assert_eq!(summary(&unknown), "— / 272k");
    }

    #[test]
    fn formats_percent() {
        assert_eq!(percent(0, 272_000), "0%");
        assert_eq!(percent(100, 272_000), "<1%");
        assert_eq!(percent(136_000, 272_000), "50%");
        assert_eq!(percent(300_000, 272_000), "100%");
        assert_eq!(percent(5, 0), "100%");
    }

    #[test]
    fn counts_free_tokens() {
        assert_eq!(free_tokens(115_000, 272_000), 157_000);
        assert_eq!(free_tokens(300_000, 272_000), 0);
    }

    #[test]
    fn labels_parts() {
        assert_eq!(summarized_label(1), "1 message summarized");
        assert_eq!(summarized_label(12), "12 messages summarized");
        assert_eq!(with_part(12_345, 0, "cached"), "12k");
        assert_eq!(with_part(12_345, 8_000, "cached"), "12k (8k cached)");
    }
}
