//! The conversation info panel's context section: how full the context
//! window is, as a bar split by what fills it with a color legend, whether
//! earlier messages are summarized, and buttons to compact or open the
//! detailed breakdown.

use eframe::egui::{self, Color32, CornerRadius, Rect, RichText, Sense, pos2, vec2};

use super::{InspectorProps, empty, note, section_with_action, text_galley};
use crate::app::action::Action;
use crate::app::context_analysis::{Analysis, Category};
use crate::app::theme;
use crate::app::views::context_meter::{ContextMeter, format_tokens, level, level_color};
use crate::app::views::context_panel;
use crate::codex::Usage;
use crate::conversation::{Conversation, Role, Status};

/// How tall the fill bar is.
const BAR_HEIGHT: f32 = 7.0;
/// Room between the bar's segments.
const GAP: f32 = 2.0;
/// Height of a legend row.
const LEGEND_ROW: f32 = 24.0;

/// Draws the section.
pub(super) fn show(ui: &mut egui::Ui, props: &InspectorProps<'_>, actions: &mut Vec<Action>) {
    let details = match &props.meter {
        Some(meter) if meter.panel_open => Some(("Hide details", "Close the context breakdown")),
        Some(_) => Some(("Details", "See the largest items and suggestions")),
        None => None,
    };
    let clicked = section_with_action(ui, "Context", None, details, |ui| match &props.meter {
        Some(meter) => contents(ui, meter, props.analysis, props.conversation, actions),
        None => empty(ui, "Shows once the model list has loaded."),
    });
    if clicked {
        actions.push(Action::ToggleContextPanel);
    }
}

fn contents(
    ui: &mut egui::Ui,
    meter: &ContextMeter,
    analysis: Option<&Analysis>,
    conversation: &Conversation,
    actions: &mut Vec<Action>,
) {
    let analysis = analysis.filter(|a| a.used() > 0 && a.window == meter.window);
    headline(ui, meter, analysis);
    ui.add_space(6.0);
    bar(ui, meter, analysis);
    ui.add_space(8.0);
    if let Some(analysis) = analysis {
        legend(ui, analysis, meter);
    } else if meter.used.is_none() {
        note(ui, "Usage shows after the next reply.");
    }

    let summarized = conversation.summarized();
    if summarized > 0 {
        note(ui, format!("Compacted · {}", summarized_label(summarized)));
    }
    if let Some(error) = &meter.error {
        let color = ui.visuals().error_fg_color;
        note(
            ui,
            RichText::new(format!("Compaction failed: {error}")).color(color),
        );
    }

    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        if meter.compacting {
            ui.add(egui::Spinner::new().size(12.0));
            ui.label(
                RichText::new("Summarizing…")
                    .size(12.0)
                    .color(theme::muted(ui.visuals())),
            );
        } else if let Some(usage) = last_usage(conversation) {
            ui.label(
                RichText::new(format!(
                    "Last reply {} in · {} out",
                    format_tokens(usage.input_tokens),
                    format_tokens(usage.output_tokens)
                ))
                .size(12.0)
                .color(theme::muted(ui.visuals())),
            )
            .on_hover_text(format!(
                "Input {}\nOutput {}",
                with_part(usage.input_tokens, usage.cached_input_tokens, "cached"),
                with_part(usage.output_tokens, usage.reasoning_tokens, "reasoning")
            ));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(4.0);
            let compact =
                theme::soft_button_enabled(ui, "Compact", meter.can_compact && !meter.compacting);
            let compact = if meter.can_compact && !meter.compacting {
                compact.on_hover_text(
                    "Summarize the conversation so far; the summary replaces the earlier \
                     messages in the model's context.",
                )
            } else {
                compact.on_hover_text(if meter.compacting {
                    "Already summarizing."
                } else {
                    "Nothing to compact yet, or a reply is in progress."
                })
            };
            if compact.clicked() {
                actions.push(Action::CompactConversation);
            }
        });
    });
}

/// `42% used` on the left, `115k / 272k` on the right.
fn headline(ui: &mut egui::Ui, meter: &ContextMeter, analysis: Option<&Analysis>) {
    let p = theme::palette(ui.visuals());
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, 24.0), Sense::hover());
    let text = summary(meter);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &text));
    response.on_hover_text(text);
    let used = meter.used.or(analysis.map(Analysis::used));
    let (big, small) = match used {
        Some(used) => (
            format!("{} used", percent(used, meter.window)),
            format!("{} / {}", format_tokens(used), format_tokens(meter.window)),
        ),
        None => (
            "Not measured yet".to_owned(),
            format!("— / {}", format_tokens(meter.window)),
        ),
    };
    let small = text_galley(ui, RichText::new(small).size(12.5), width * 0.5);
    let small_pos = pos2(
        rect.right() - 4.0 - small.size().x,
        rect.center().y - small.size().y / 2.0,
    );
    let big = text_galley(
        ui,
        RichText::new(big).size(15.0),
        (small_pos.x - rect.left() - 16.0).max(0.0),
    );
    ui.painter().galley(
        pos2(rect.left() + 8.0, rect.center().y - big.size().y / 2.0),
        big,
        p.strong,
    );
    ui.painter().galley(small_pos, small, p.muted);
}

/// A rounded bar, filled by the used share. Split by category (in their
/// legend colors) once the context is measured; one color, by how full it
/// is, until then.
fn bar(ui: &mut egui::Ui, meter: &ContextMeter, analysis: Option<&Analysis>) {
    let p = theme::palette(ui.visuals());
    let full = ui.available_width();
    let (outer, response) = ui.allocate_exact_size(vec2(full, BAR_HEIGHT), Sense::hover());
    let rect = Rect::from_min_max(
        pos2(outer.left() + 8.0, outer.top()),
        pos2(outer.right() - 4.0, outer.bottom()),
    );
    let width = rect.width();
    let radius = (BAR_HEIGHT / 2.0) as u8;
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(radius), p.divider);

    let fraction = meter
        .fraction()
        .or_else(|| analysis.map(|a| (a.share(a.used()) as f32).clamp(0.0, 1.0)))
        .unwrap_or(0.0);
    let filled = (width * fraction).min(width);
    let mut segments: Vec<(Color32, f32, String)> = Vec::new();
    match analysis {
        Some(analysis) => {
            let used = analysis.used().max(1) as f32;
            for category in Category::ALL {
                let tokens = analysis.total(category);
                if tokens > 0 {
                    segments.push((
                        context_panel::color(category),
                        filled * tokens as f32 / used,
                        format!("{}: ~{}", category.label(), format_tokens(tokens)),
                    ));
                }
            }
        }
        None if fraction > 0.0 => {
            segments.push((
                level_color(ui.visuals(), level(fraction)),
                filled.max(BAR_HEIGHT),
                String::new(),
            ));
        }
        None => {}
    }

    let mut x = rect.left();
    let last = segments.iter().rposition(|(_, w, _)| *w >= 0.5);
    let mut hovered = None;
    for (i, (color, w, label)) in segments.iter().enumerate() {
        if *w < 0.5 {
            continue;
        }
        let end = (x + w).min(rect.right());
        let first = x <= rect.left() + 0.01;
        let is_last = Some(i) == last;
        let gap = if is_last { 0.0 } else { GAP.min(w * 0.5) };
        let segment = Rect::from_min_max(pos2(x, rect.top()), pos2(end - gap, rect.bottom()));
        let corners = CornerRadius {
            nw: if first { radius } else { 1 },
            sw: if first { radius } else { 1 },
            ne: if is_last { radius } else { 1 },
            se: if is_last { radius } else { 1 },
        };
        painter.rect_filled(segment, corners, *color);
        if response
            .hover_pos()
            .is_some_and(|pos| segment.contains(pos))
        {
            hovered = Some(label.clone());
        }
        x = end;
    }
    let tip = hovered
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| match meter.used {
            Some(used) => format!(
                "{} of {} tokens used",
                format_tokens(used),
                format_tokens(meter.window)
            ),
            None => "Usage shows after the next reply.".to_owned(),
        });
    response.on_hover_text(tip);
}

/// A row per category in context, then free space: a color swatch, the
/// name, its tokens and its share of the window.
fn legend(ui: &mut egui::Ui, analysis: &Analysis, meter: &ContextMeter) {
    let p = theme::palette(ui.visuals());
    for category in Category::ALL {
        let tokens = analysis.total(category);
        if tokens == 0 {
            continue;
        }
        legend_row(
            ui,
            context_panel::color(category),
            category.short_label(),
            tokens,
            analysis.share(tokens),
        )
        .on_hover_text(category.label());
    }
    let used = meter.used.unwrap_or_else(|| analysis.used());
    let free = free_tokens(used, meter.window);
    legend_row(
        ui,
        p.divider,
        "Free space",
        free,
        free as f64 / meter.window.max(1) as f64,
    );
    ui.add_space(4.0);
}

fn legend_row(
    ui: &mut egui::Ui,
    swatch: Color32,
    label: &str,
    tokens: u64,
    share: f64,
) -> egui::Response {
    let p = theme::palette(ui.visuals());
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, LEGEND_ROW), Sense::hover());
    let value = format!("{} · {}", format_tokens(tokens), share_label(share));
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::ListItem, true, label);
        info.current_text_value = Some(value.clone());
        info
    });
    if !ui.is_rect_visible(rect) {
        return response;
    }
    if response.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(6), p.row_hover);
    }
    let y = rect.center().y;
    ui.painter().rect_filled(
        Rect::from_center_size(pos2(rect.left() + 16.0, y), vec2(9.0, 9.0)),
        CornerRadius::same(3),
        swatch,
    );
    let pct = text_galley(ui, RichText::new(share_label(share)).size(12.5), 60.0);
    let pct_right = rect.right() - 4.0;
    ui.painter().galley(
        pos2(pct_right - pct.size().x, y - pct.size().y / 2.0),
        pct,
        p.muted,
    );
    let count = text_galley(ui, RichText::new(format_tokens(tokens)).size(12.5), 80.0);
    let count_right = pct_right - 48.0;
    ui.painter().galley(
        pos2(count_right - count.size().x, y - count.size().y / 2.0),
        count.clone(),
        p.text,
    );
    let name = text_galley(
        ui,
        RichText::new(label).size(13.0),
        (count_right - count.size().x - 10.0 - (rect.left() + 32.0)).max(0.0),
    );
    ui.painter().galley(
        pos2(rect.left() + 32.0, y - name.size().y / 2.0),
        name,
        p.text,
    );
    response
}

/// A share as a percent with one decimal under 10%: `4.2%`, `48%`.
fn share_label(share: f64) -> String {
    let pct = share * 100.0;
    if pct > 0.0 && pct < 0.1 {
        "<0.1%".to_owned()
    } else if pct < 10.0 {
        format!("{pct:.1}%")
    } else {
        format!("{pct:.0}%")
    }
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
    fn formats_shares() {
        assert_eq!(share_label(0.0), "0.0%");
        assert_eq!(share_label(0.0004), "<0.1%");
        assert_eq!(share_label(0.042), "4.2%");
        assert_eq!(share_label(0.483), "48%");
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
