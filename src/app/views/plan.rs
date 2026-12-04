//! The model's task plan: a checklist card under the latest message, and a
//! one-line note in the transcript wherever the model updated it.

use eframe::egui::{self, CornerRadius, Margin, Rect, RichText, Sense, Stroke, pos2, vec2};

use crate::app::action::Action;
use crate::app::theme::{self, Icon};
use crate::conversation::ToolRun;
use crate::tools::plan::{Plan, PlanStep, StepStatus};

/// Size of the marker before each step.
const MARKER: f32 = 18.0;
/// Room between the marker and the step's text.
const MARKER_GAP: f32 = 10.0;
/// Size of the steps' text.
const STEP_TEXT: f32 = 15.0;

/// The open chat's plan as the checklist under the latest message shows it.
#[derive(Clone, Debug)]
pub struct LivePlan {
    pub chat_id: String,
    pub plan: Plan,
    /// Sub-agents of the chat still working.
    pub agents: usize,
}

/// The checklist: a bordered card with a marker per step. Under the step in
/// progress, a chip says how many sub-agents work on it and opens the
/// background tasks; on hover, a × hides the plan until it changes.
pub fn checklist(ui: &mut egui::Ui, live: &LivePlan) -> Option<Action> {
    let mut action = None;
    let visuals = ui.visuals().clone();
    let muted = theme::muted(&visuals);
    ui.add_space(4.0);
    let frame = egui::Frame::new()
        .stroke(theme::border(&visuals))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin {
            left: 16,
            right: 16,
            top: 12,
            bottom: 12,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 8.0;
            if let Some(explanation) = &live.plan.explanation {
                ui.add(
                    egui::Label::new(RichText::new(explanation).size(STEP_TEXT).color(muted))
                        .wrap(),
                );
            }
            for step in &live.plan.steps {
                step_row(ui, step, STEP_TEXT);
                if step.status == StepStatus::InProgress
                    && live.agents > 0
                    && agents_chip(ui, live.agents).clicked()
                {
                    action = Some(Action::OpenTasks(None));
                }
            }
        });
    let rect = frame.response.rect;
    if ui.rect_contains_pointer(rect) {
        let close = Rect::from_min_size(
            pos2(rect.right() - 30.0, rect.top() + 8.0),
            vec2(22.0, 22.0),
        );
        let response = ui.put(close, |ui: &mut egui::Ui| {
            close_button(ui, "Hide the plan until it changes")
        });
        if response.clicked() {
            action = Some(Action::DismissPlan(live.chat_id.clone()));
        }
    }
    ui.add_space(4.0);
    action
}

/// "2 sub-agents working", under the step in progress, indented to its text.
fn agents_chip(ui: &mut egui::Ui, agents: usize) -> egui::Response {
    let text = match agents {
        1 => "1 sub-agent working".to_owned(),
        n => format!("{n} sub-agents working"),
    };
    let p = theme::palette(ui.visuals());
    ui.horizontal(|ui| {
        ui.add_space(MARKER + MARKER_GAP - 8.0);
        let galley = theme::plain_galley(ui, RichText::new(&text).size(14.0), f32::INFINITY);
        let size = galley.size() + vec2(16.0, 8.0);
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &text));
        let fill = if response.hovered() {
            p.row_selected
        } else {
            p.row_hover
        };
        ui.painter().rect_filled(rect, CornerRadius::same(7), fill);
        ui.painter()
            .galley(rect.center() - galley.size() / 2.0, galley, p.text);
        response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Show the background tasks")
    })
    .inner
}

/// A step: its marker, then its text, muted once done and strong while in
/// progress.
fn step_row(ui: &mut egui::Ui, step: &PlanStep, size: f32) {
    let p = theme::palette(ui.visuals());
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = MARKER_GAP;
        marker(ui, step.status, size);
        let text = RichText::new(&step.step).size(size);
        let text = match step.status {
            StepStatus::Completed => text.color(p.muted),
            StepStatus::InProgress => text.color(p.strong),
            StepStatus::Pending => text.color(p.text),
        };
        ui.add(egui::Label::new(text).wrap());
    });
}

/// A check in a filled gray circle when done, three dots in a ring while in
/// progress, an empty ring when pending. Sized to sit on the first line of
/// text `size` points high.
fn marker(ui: &mut egui::Ui, status: StepStatus, size: f32) {
    let p = theme::palette(ui.visuals());
    let height = theme::plain_galley(ui, RichText::new("X").size(size), f32::INFINITY)
        .size()
        .y;
    let (rect, _) = ui.allocate_exact_size(vec2(MARKER, height.max(MARKER)), Sense::hover());
    let c = pos2(rect.center().x, rect.top() + height.max(MARKER) / 2.0);
    let r = MARKER / 2.0 - 1.5;
    let painter = ui.painter();
    match status {
        StepStatus::Completed => {
            painter.circle_filled(c, r, p.muted);
            theme::paint_icon(ui, Icon::Check, c, MARKER - 7.0, p.panel);
        }
        StepStatus::InProgress => {
            painter.circle_stroke(c, r, Stroke::new(1.4, p.text));
            for dx in [-3.4, 0.0, 3.4] {
                painter.circle_filled(c + vec2(dx, 0.0), 1.2, p.text);
            }
        }
        StepStatus::Pending => {
            painter.circle_stroke(c, r, Stroke::new(1.4, p.muted));
        }
    }
}

/// A small × button; `hover` says what it closes.
pub(super) fn close_button(ui: &mut egui::Ui, hover: &str) -> egui::Response {
    let size = 20.0;
    let (rect, response) = ui.allocate_exact_size(vec2(size, size), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, hover));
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
            ui.spacing_mut().item_spacing.y = 6.0;
            for step in &plan.steps {
                step_row(ui, step, 13.5);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    fn live(agents: usize) -> LivePlan {
        LivePlan {
            chat_id: "chat".into(),
            plan: Plan {
                explanation: None,
                steps: vec![
                    PlanStep {
                        step: "Read the code".into(),
                        status: StepStatus::Completed,
                    },
                    PlanStep {
                        step: "Fix the bug".into(),
                        status: StepStatus::InProgress,
                    },
                    PlanStep {
                        step: "Run the tests".into(),
                        status: StepStatus::Pending,
                    },
                ],
                dismissed: false,
            },
            agents,
        }
    }

    fn harness(live: LivePlan) -> Harness<'static, (LivePlan, Vec<Action>)> {
        Harness::builder()
            .with_size(vec2(600.0, 300.0))
            .with_context_setup(theme::apply)
            .build_ui_state(
                |ui, (live, actions): &mut (LivePlan, Vec<Action>)| {
                    actions.extend(checklist(ui, live));
                },
                (live, Vec::new()),
            )
    }

    #[test]
    fn working_sub_agents_open_the_task_pane() {
        let mut harness = harness(live(2));
        harness.run_ok();
        for step in ["Read the code", "Fix the bug", "Run the tests"] {
            harness.get_by_label(step);
        }
        let chip = harness.get_by_label("2 sub-agents working");
        let fix = harness.get_by_label("Fix the bug").rect();
        assert!(
            chip.rect().top() >= fix.bottom(),
            "the chip sits under its step"
        );
        chip.click();
        harness.run_ok();
        assert!(matches!(
            harness.state().1.as_slice(),
            [Action::OpenTasks(None)]
        ));
    }

    #[test]
    fn the_close_button_shows_on_hover_and_hides_the_plan() {
        let mut harness = harness(live(0));
        harness.run_ok();
        let label = "Hide the plan until it changes";
        assert!(harness.query_by_label(label).is_none());
        harness.get_by_label("Fix the bug").hover();
        harness.run_ok();
        harness.get_by_label(label).click();
        harness.run_ok();
        assert!(matches!(
            harness.state().1.as_slice(),
            [Action::DismissPlan(id)] if id == "chat"
        ));
    }

    #[test]
    fn no_chip_without_sub_agents() {
        let mut harness = harness(live(0));
        harness.run_ok();
        assert!(harness.query_by_label_contains("sub-agent").is_none());
    }
}
