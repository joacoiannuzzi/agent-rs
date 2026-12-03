//! The context panel: what fills the model's context window for the open
//! chat, as a stacked bar, a table by category, the biggest items (each can
//! be shown in the transcript), and suggestions such as compacting.

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Layout, RichText, Sense, Stroke, StrokeKind, vec2,
};

use super::context_meter::format_tokens;
use crate::app::action::Action;
use crate::app::context_analysis::{Analysis, Category};
use crate::app::theme;

const WIDTH: f32 = 440.0;

/// How many of the biggest items to list.
const LARGEST: usize = 8;

const BAR_HEIGHT: f32 = 14.0;

pub struct PanelProps<'a> {
    pub analysis: &'a Analysis,
    /// Compacting is possible now.
    pub can_compact: bool,
    /// A summary is being written.
    pub compacting: bool,
}

/// A color per category, readable on light and dark panels.
pub fn color(category: Category) -> Color32 {
    match category {
        Category::System => Color32::from_rgb(120, 132, 156),
        Category::Instructions => Color32::from_rgb(110, 150, 90),
        Category::Tools => Color32::from_rgb(139, 108, 239),
        Category::Summary => Color32::from_rgb(196, 150, 60),
        Category::User => Color32::from_rgb(59, 130, 246),
        Category::Attachments => Color32::from_rgb(232, 90, 160),
        Category::Assistant => theme::ACCENT,
        Category::Reasoning => Color32::from_rgb(234, 170, 40),
        Category::ToolCalls => Color32::from_rgb(14, 165, 200),
        Category::ToolResults => Color32::from_rgb(22, 170, 130),
        Category::Other => Color32::from_rgb(160, 160, 160),
    }
}

/// `~12k`: every count shown is an estimate.
fn approx(tokens: u64) -> String {
    format!("~{}", format_tokens(tokens))
}

fn percent(share: f64) -> String {
    if share > 0.0 && share < 0.005 {
        "<1%".to_owned()
    } else {
        format!("{:.0}%", share * 100.0)
    }
}

/// Draws the panel while `open`; the window's close button clears it.
pub fn show(ctx: &egui::Context, open: &mut bool, props: PanelProps<'_>) -> Vec<Action> {
    let mut actions = Vec::new();
    let anchor = ctx.content_rect().right_bottom() - vec2(24.0, 120.0);
    egui::Window::new("Context")
        .open(open)
        .collapsible(false)
        .resizable(false)
        .pivot(Align2::RIGHT_BOTTOM)
        .default_pos(anchor)
        .default_width(WIDTH)
        .show(ctx, |ui| {
            ui.set_width(WIDTH);
            egui::ScrollArea::vertical()
                .max_height(ctx.content_rect().height() * 0.7)
                .show(ui, |ui| contents(ui, &props, &mut actions));
        });
    actions
}

fn contents(ui: &mut egui::Ui, props: &PanelProps<'_>, actions: &mut Vec<Action>) {
    let analysis = props.analysis;
    let muted = theme::muted(ui.visuals());
    let used = analysis.used();
    ui.label(
        RichText::new(format!(
            "{} of {} tokens ({})",
            approx(used),
            format_tokens(analysis.window),
            percent(analysis.share(used))
        ))
        .strong(),
    );
    let note = match analysis.calibration {
        Some(c) => format!(
            "Estimates, scaled to match the {} tokens the last reply reported.",
            format_tokens(c.reported)
        ),
        None => "Estimates from text length (about 4 characters a token). They're scaled to \
                 real counts once a reply reports its usage."
            .to_owned(),
    };
    ui.label(RichText::new(note).small().color(muted));
    ui.add_space(8.0);
    stacked_bar(ui, analysis);
    ui.add_space(10.0);
    table(ui, analysis);

    ui.add_space(12.0);
    ui.label(RichText::new("Largest items").strong());
    ui.add_space(4.0);
    largest(ui, analysis, actions);

    ui.add_space(12.0);
    let suggestions = analysis.suggestions(props.can_compact);
    if !suggestions.is_empty() {
        ui.label(RichText::new("Suggestions").strong());
        ui.add_space(4.0);
        for suggestion in &suggestions {
            ui.horizontal_top(|ui| {
                ui.label(RichText::new("•").color(muted));
                ui.add(egui::Label::new(&suggestion.text).wrap());
            });
        }
        ui.add_space(8.0);
    }
    let recommended = suggestions.iter().any(|s| s.compact);
    ui.horizontal(|ui| {
        let button = if recommended {
            theme::primary_button(ui, "Compact now")
        } else {
            egui::Button::new("Compact now").corner_radius(CornerRadius::same(10))
        };
        let response = ui
            .add_enabled(props.can_compact, button.min_size(vec2(110.0, 28.0)))
            .on_hover_text("Summarize the conversation so far; the summary replaces it in context.")
            .on_disabled_hover_text(if props.compacting {
                "Already summarizing."
            } else {
                "Nothing to compact yet, or a reply is in progress."
            });
        if response.clicked() {
            actions.push(Action::CompactConversation);
        }
        if props.compacting {
            ui.add(egui::Spinner::new());
            ui.label(RichText::new("Summarizing…").color(muted));
        }
    });
}

/// One bar across the panel: a segment per category, then free space.
fn stacked_bar(ui: &mut egui::Ui, analysis: &Analysis) {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, BAR_HEIGHT), Sense::hover());
    let p = theme::palette(ui.visuals());
    let radius = CornerRadius::same(4);
    let painter = ui.painter().with_clip_rect(rect);
    painter.rect_filled(rect, radius, p.divider);
    let window = analysis.window.max(1) as f32;
    let mut x = rect.left();
    let mut hovered = None;
    for category in Category::ALL {
        let tokens = analysis.total(category);
        if tokens == 0 {
            continue;
        }
        let w = (tokens as f32 / window * width).min(rect.right() - x);
        if w <= 0.0 {
            break;
        }
        let segment = egui::Rect::from_min_size(egui::pos2(x, rect.top()), vec2(w, BAR_HEIGHT));
        painter.rect_filled(segment, CornerRadius::ZERO, color(category));
        if response
            .hover_pos()
            .is_some_and(|pos| segment.contains(pos))
        {
            hovered = Some((category, tokens));
        }
        x += w;
    }
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, p.divider),
        StrokeKind::Inside,
    );
    let tip = match hovered {
        Some((category, tokens)) => format!(
            "{}: {} ({})",
            category.label(),
            approx(tokens),
            percent(analysis.share(tokens))
        ),
        None => format!("Free: {}", approx(analysis.free())),
    };
    response.on_hover_text(tip);
}

/// The legend and numbers: a row per category in context, then free space.
fn table(ui: &mut egui::Ui, analysis: &Analysis) {
    let muted = theme::muted(ui.visuals());
    egui::Grid::new("context-table")
        .num_columns(3)
        .spacing(vec2(16.0, 4.0))
        .striped(false)
        .show(ui, |ui| {
            ui.label(RichText::new("Category").small().color(muted));
            ui.label(RichText::new("Tokens").small().color(muted));
            ui.label(RichText::new("Of window").small().color(muted));
            ui.end_row();
            for category in Category::ALL {
                let tokens = analysis.total(category);
                if tokens == 0 {
                    continue;
                }
                row(ui, color(category), category.label(), tokens, analysis);
            }
            let free = theme::palette(ui.visuals()).divider;
            row(ui, free, "Free space", analysis.free(), analysis);
        });
}

fn row(ui: &mut egui::Ui, swatch: Color32, label: &str, tokens: u64, analysis: &Analysis) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
        ui.painter()
            .rect_filled(rect, CornerRadius::same(2), swatch);
        ui.label(label);
    });
    ui.label(approx(tokens));
    ui.label(percent(analysis.share(tokens)));
    ui.end_row();
}

/// The biggest single items, with a button to show each one's message.
fn largest(ui: &mut egui::Ui, analysis: &Analysis, actions: &mut Vec<Action>) {
    let items = analysis.largest(LARGEST);
    if items.is_empty() {
        ui.label(RichText::new("Nothing yet.").color(theme::muted(ui.visuals())));
        return;
    }
    for item in items {
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
            ui.painter()
                .rect_filled(rect, CornerRadius::same(2), color(item.category));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let slot = vec2(44.0, 20.0);
                match item.message {
                    Some(index) => {
                        let show = ui
                            .add_sized(slot, egui::Button::new("Show").small())
                            .on_hover_text("Scroll the chat to this message.");
                        if show.clicked() {
                            actions.push(Action::ShowMessage(index));
                        }
                    }
                    // Keeps the counts lined up with rows that have a button.
                    None => {
                        ui.allocate_exact_size(slot, Sense::hover());
                    }
                }
                ui.label(approx(item.tokens));
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(egui::Label::new(&item.label).truncate())
                        .on_hover_text(item.category.label());
                });
            });
        });
    }
}
