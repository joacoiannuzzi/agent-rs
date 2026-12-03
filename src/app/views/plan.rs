//! The model's task plan: a collapsible checklist pinned above the composer,
//! and a one-line note in the transcript wherever the model updated it.

use eframe::egui::{self, Align, CornerRadius, Layout, Margin, RichText, Sense, Stroke, vec2};

use super::centered_column;
use super::chat::SUCCESS;
use crate::app::action::Action;
use crate::app::theme::{self, Icon};
use crate::app::ui_tools::PinnedPlan;
use crate::conversation::ToolRun;
use crate::tools::plan::{Plan, PlanStep, StepStatus};

/// Size of the marker before each step.
const MARKER: f32 = 16.0;

/// Tallest the step list grows before it scrolls.
const MAX_LIST_HEIGHT: f32 = 180.0;

/// The open chat's plan, above the composer. Click the header to fold it.
pub fn pinned(ui: &mut egui::Ui, pinned: &PinnedPlan<'_>) -> Option<Action> {
    let mut action = None;
    let plan = pinned.plan;
    let open_id = egui::Id::unique(("pinned-plan-open", pinned.chat_id));
    let mut open = ui.data_mut(|d| *d.get_persisted_mut_or(open_id, true));
    let visuals = ui.visuals().clone();
    let muted = theme::muted(&visuals);

    centered_column(ui, |ui| {
        egui::Frame::new()
            .fill(theme::surface(&visuals))
            .stroke(theme::border(&visuals))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let header = ui.horizontal(|ui| {
                    chevron(ui, open);
                    ui.label(RichText::new("Plan").small().strong().color(muted));
                    ui.label(RichText::new(plan.progress()).small().color(muted));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let close = close_button(ui, "Hide the plan until it changes");
                        if close.clicked() {
                            action = Some(Action::DismissPlan(pinned.chat_id.to_owned()));
                        }
                        // Folded, the step in progress still shows.
                        if !open && let Some(step) = plan.current() {
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                ui.add(
                                    egui::Label::new(RichText::new(&step.step).small()).truncate(),
                                );
                            });
                        }
                        close.rect.left()
                    })
                    .inner
                });
                // The header folds the list; the close button keeps its own clicks.
                let mut toggle_rect = header.response.rect;
                toggle_rect.max.x = header.inner - 4.0;
                let toggle = ui
                    .interact(toggle_rect, open_id.with("toggle"), Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                if toggle.clicked() && action.is_none() {
                    open = !open;
                }
                if open {
                    steps(ui, plan, pinned.running);
                }
            });
        ui.add_space(8.0);
    });
    ui.data_mut(|d| d.insert_persisted(open_id, open));
    action
}

/// The plan's explanation and steps.
fn steps(ui: &mut egui::Ui, plan: &Plan, running: bool) {
    let muted = theme::muted(ui.visuals());
    if let Some(explanation) = &plan.explanation {
        ui.add(egui::Label::new(RichText::new(explanation).small().color(muted)).wrap());
    }
    egui::ScrollArea::vertical()
        .id_salt("pinned-plan-steps")
        .max_height(MAX_LIST_HEIGHT)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for step in &plan.steps {
                step_row(ui, step, running);
            }
        });
}

fn step_row(ui: &mut egui::Ui, step: &PlanStep, running: bool) {
    let p = theme::palette(ui.visuals());
    ui.horizontal_top(|ui| {
        marker(ui, step.status, running);
        let text = RichText::new(&step.step);
        let text = match step.status {
            StepStatus::Completed => text.color(p.muted).strikethrough(),
            StepStatus::InProgress => text.color(p.strong),
            StepStatus::Pending => text.color(p.text),
        };
        ui.add(egui::Label::new(text).wrap());
    });
}

/// A check in a filled circle when done, a spinner (or a ring with a dot
/// once the turn has ended) when in progress, an empty ring when pending.
fn marker(ui: &mut egui::Ui, status: StepStatus, running: bool) {
    let p = theme::palette(ui.visuals());
    if status == StepStatus::InProgress && running {
        ui.add_sized(
            vec2(MARKER, MARKER),
            egui::Spinner::new().size(MARKER - 4.0),
        );
        return;
    }
    let (rect, _) = ui.allocate_exact_size(vec2(MARKER, MARKER), Sense::hover());
    let c = rect.center();
    let r = MARKER / 2.0 - 2.0;
    let painter = ui.painter();
    match status {
        StepStatus::Completed => {
            painter.circle_filled(c, r, SUCCESS);
            theme::paint_icon(ui, Icon::Check, c, MARKER - 6.0, p.panel);
        }
        StepStatus::InProgress => {
            painter.circle_stroke(c, r, Stroke::new(1.4, theme::ACCENT));
            painter.circle_filled(c, r / 2.5, theme::ACCENT);
        }
        StepStatus::Pending => {
            painter.circle_stroke(c, r, Stroke::new(1.2, p.muted));
        }
    }
}

/// A small triangle: pointing down when open, right when folded.
pub(super) fn chevron(ui: &mut egui::Ui, open: bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
    let c = rect.center();
    let s = 3.5;
    let points = if open {
        vec![
            c + vec2(-s, -s / 2.0),
            c + vec2(s, -s / 2.0),
            c + vec2(0.0, s),
        ]
    } else {
        vec![
            c + vec2(-s / 2.0, -s),
            c + vec2(s, 0.0),
            c + vec2(-s / 2.0, s),
        ]
    };
    let color = theme::muted(ui.visuals());
    ui.painter()
        .add(egui::Shape::convex_polygon(points, color, Stroke::NONE));
}

/// A small × button; `hover` says what it closes.
pub(super) fn close_button(ui: &mut egui::Ui, hover: &str) -> egui::Response {
    let size = 20.0;
    let (rect, response) = ui.allocate_exact_size(vec2(size, size), Sense::click());
    let p = theme::palette(ui.visuals());
    if response.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(6), p.row_hover);
    }
    let color = if response.hovered() {
        p.strong
    } else {
        p.muted
    };
    let (c, s) = (rect.center(), 4.0);
    let stroke = Stroke::new(1.4, color);
    ui.painter()
        .line_segment([c + vec2(-s, -s), c + vec2(s, s)], stroke);
    ui.painter()
        .line_segment([c + vec2(-s, s), c + vec2(s, -s)], stroke);
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(hover)
}

/// Where the model updated the plan: one line with its progress; the steps
/// as they were then show on hover.
pub fn card(ui: &mut egui::Ui, run: &ToolRun) {
    let muted = theme::muted(ui.visuals());
    let plan = Plan::parse(&run.arguments).ok();
    let row = ui.horizontal_wrapped(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
        theme::paint_icon(ui, Icon::Check, rect.center(), 12.0, muted);
        ui.label(RichText::new("Updated plan").small().strong().color(muted));
        if let Some(plan) = &plan {
            ui.label(RichText::new(plan.progress()).small().color(muted));
            if let Some(step) = plan.current() {
                ui.label(
                    RichText::new(format!("· Now: {}", step.step))
                        .small()
                        .color(muted),
                );
            }
        }
    });
    if let Some(plan) = plan {
        row.response.on_hover_ui(|ui| {
            ui.set_max_width(360.0);
            for step in &plan.steps {
                step_row(ui, step, false);
            }
        });
    }
}
