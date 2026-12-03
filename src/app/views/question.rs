//! A question the model asked (`ask_user`): one button per option, an
//! optional field for another answer, and the answer once given.

use eframe::egui::{self, Align, CornerRadius, Key, Layout, Margin, RichText};

use super::chat::SUCCESS;
use crate::app::action::Action;
use crate::app::theme;
use crate::conversation::{ToolRun, ToolState};
use crate::tools::ui;

/// The question card, with its answer buttons while it waits.
pub fn card(ui: &mut egui::Ui, run: &ToolRun) -> Option<Action> {
    let mut action = None;
    let visuals = ui.visuals().clone();
    let muted = theme::muted(&visuals);
    let waiting = run.state == ToolState::Asking;
    let question = ui::question_of(run);
    let stroke = if waiting {
        egui::Stroke::new(1.0, theme::ACCENT)
    } else {
        theme::border(&visuals)
    };

    ui.add_space(4.0);
    egui::Frame::new()
        .fill(theme::surface(&visuals))
        .stroke(stroke)
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new("Question").small().strong().color(muted));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let (text, color) = match run.state {
                        ToolState::Asking => ("Waiting for you", theme::ACCENT),
                        ToolState::Finished => ("Answered", SUCCESS),
                        _ => ("Not answered", muted),
                    };
                    ui.label(RichText::new(text).small().strong().color(color));
                });
            });
            ui.add(
                egui::Label::new(RichText::new(&run.command).color(visuals.strong_text_color()))
                    .selectable(true)
                    .wrap(),
            );

            match (&question, &run.state) {
                (Some(question), ToolState::Asking) => {
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        for (index, option) in question.options.iter().enumerate() {
                            let hint = RichText::new((index + 1).to_string()).small().color(muted);
                            if ui
                                .add(egui::Button::new((RichText::new(option), hint)))
                                .clicked()
                            {
                                action = Some(answer(run, option));
                            }
                        }
                    });
                    if question.allow_other
                        && let Some(text) = other_field(ui, egui::Id::unique(("ask-other", &run.call_id)))
                    {
                        action = Some(answer(run, &text));
                    }
                    let count = question.options.len();
                    ui.label(
                        RichText::new(format!(
                            "Press 1–{count} to pick an option, or type an answer in the message box."
                        ))
                        .small()
                        .color(muted),
                    );
                }
                (_, ToolState::Finished) => {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("You answered").small().color(muted));
                        ui.add(
                            egui::Label::new(RichText::new(&run.output).strong())
                                .selectable(true)
                                .wrap(),
                        );
                    });
                }
                _ => {}
            }
        });
    ui.add_space(4.0);
    action
}

fn answer(run: &ToolRun, text: &str) -> Action {
    Action::AnswerQuestion {
        call_id: run.call_id.clone(),
        answer: text.to_owned(),
    }
}

/// The "Other…" field and its button; returns the text once submitted.
fn other_field(ui: &mut egui::Ui, id: egui::Id) -> Option<String> {
    let mut text = ui.data(|d| d.get_temp::<String>(id)).unwrap_or_default();
    let mut submitted = false;
    ui.horizontal(|ui| {
        let width = (ui.available_width() - 80.0).max(120.0);
        let edit = ui.add(
            egui::TextEdit::singleline(&mut text)
                .hint_text("Other…")
                .desired_width(width),
        );
        let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        let ready = !text.trim().is_empty();
        let send = ui.add_enabled(ready, egui::Button::new("Answer"));
        submitted = ready && (enter || send.clicked());
    });
    if submitted {
        ui.data_mut(|d| d.remove::<String>(id));
        return Some(text.trim().to_owned());
    }
    ui.data_mut(|d| d.insert_temp(id, text));
    None
}
