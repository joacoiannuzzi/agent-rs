use eframe::egui::{self, Align, Color32, CornerRadius, Layout, Margin, RichText};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};

use super::centered_column;
use crate::app::action::Action;
use crate::app::theme;
use crate::conversation::{Conversation, Message, Part, Role, Status, ToolRun, ToolState};

const SUGGESTIONS: [(&str, &str); 3] = [
    (
        "Explain a concept",
        "Explain how async/await works in Rust, with a small example.",
    ),
    (
        "Look around",
        "What's in my home directory? Give me a quick overview.",
    ),
    (
        "Review some code",
        "Review this code and point out bugs or improvements:\n\n",
    ),
];

/// Ids for widgets inside one message: chat, message index, part index.
type Key<'a> = (Option<&'a str>, usize, usize);

pub fn show(
    ui: &mut egui::Ui,
    chat_id: Option<&str>,
    conversation: &Conversation,
    cache: &mut CommonMarkCache,
) -> Option<Action> {
    let mut action = None;
    egui::ScrollArea::vertical()
        .id_salt(("chat", chat_id))
        .auto_shrink(false)
        .stick_to_bottom(true)
        .show(ui, |ui| {
            ui.add_space(16.0);
            centered_column(ui, |ui| {
                if conversation.is_empty() {
                    action = empty_state(ui);
                }
                for (index, message) in conversation.messages().iter().enumerate() {
                    match message.role {
                        Role::User => user_message(ui, message),
                        Role::Assistant => {
                            if let Some(a) = assistant_message(ui, (chat_id, index), message, cache)
                            {
                                action = Some(a);
                            }
                        }
                    }
                    ui.add_space(18.0);
                }
            });
        });
    action
}

fn empty_state(ui: &mut egui::Ui) -> Option<Action> {
    let mut action = None;
    ui.add_space((ui.available_height() * 0.25).max(40.0));
    ui.vertical_centered(|ui| {
        ui.label(RichText::new("What can I help with?").text_style(theme::hero()));
        ui.add_space(20.0);
        ui.horizontal(|ui| {
            let total: f32 = 3.0 * 170.0;
            ui.add_space(((ui.available_width() - total) / 2.0).max(0.0));
            for (label, prompt) in SUGGESTIONS {
                let chip = egui::Button::new(label)
                    .fill(theme::surface(ui.visuals()))
                    .stroke(theme::border(ui.visuals()))
                    .corner_radius(CornerRadius::same(18))
                    .min_size(egui::vec2(160.0, 36.0));
                if ui.add(chip).clicked() {
                    action = Some(Action::Prefill(prompt.to_owned()));
                }
            }
        });
    });
    action
}

fn user_message(ui: &mut egui::Ui, message: &Message) {
    let max_width = ui.available_width() * 0.8;
    ui.with_layout(Layout::top_down(Align::Max), |ui| {
        egui::Frame::new()
            .fill(theme::user_bubble(ui.visuals()))
            .corner_radius(CornerRadius::same(18))
            .inner_margin(Margin::symmetric(16, 11))
            .show(ui, |ui| {
                ui.set_max_width(max_width);
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.add(egui::Label::new(message.text()).selectable(true).wrap());
                });
            });
    });
}

fn assistant_message(
    ui: &mut egui::Ui,
    (chat_id, index): (Option<&str>, usize),
    message: &Message,
    cache: &mut CommonMarkCache,
) -> Option<Action> {
    let mut action = None;
    let muted = theme::muted(ui.visuals());
    let streaming = message.status == Status::Streaming;
    let last = message.parts.len().saturating_sub(1);

    for (part_index, part) in message.parts.iter().enumerate() {
        let key = (chat_id, index, part_index);
        match part {
            Part::Reasoning(text) => {
                let title = if streaming && part_index == last {
                    "Thinking…"
                } else {
                    "Thought process"
                };
                egui::CollapsingHeader::new(RichText::new(title).color(muted))
                    .id_salt(("reasoning", key))
                    .default_open(false)
                    .show(ui, |ui| {
                        ui.add(egui::Label::new(RichText::new(text).color(muted)).selectable(true));
                    });
            }
            Part::Text(text) => {
                CommonMarkViewer::new().show(ui, cache, text);
            }
            Part::Tool(run) => {
                if let Some(a) = tool_card(ui, key, run) {
                    action = Some(a);
                }
            }
        }
    }

    // Something is happening that no part shows yet.
    let tool_busy = message.has_open_tools();
    let showing_text = matches!(
        message.parts.last(),
        Some(Part::Text(_) | Part::Reasoning(_))
    );
    if streaming && !tool_busy && !showing_text {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new("Thinking…").color(muted));
        });
    }

    match &message.status {
        Status::Failed(error) => {
            egui::Frame::new()
                .fill(ui.visuals().error_fg_color.gamma_multiply(0.12))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
                });
        }
        Status::Stopped => {
            ui.label(RichText::new("Stopped").italics().small().color(muted));
        }
        Status::Incomplete(reason) => {
            ui.label(
                RichText::new(format!("Reply cut short: {reason}"))
                    .italics()
                    .small()
                    .color(muted),
            );
        }
        Status::Done if message.parts.is_empty() => {
            ui.label(RichText::new("No reply.").italics().small().color(muted));
        }
        Status::Done | Status::Streaming => {}
    }
    action
}

/// A command the model wants to run, with its approval buttons or its result.
fn tool_card(ui: &mut egui::Ui, key: Key<'_>, run: &ToolRun) -> Option<Action> {
    let mut action = None;
    let visuals = ui.visuals().clone();
    let muted = theme::muted(&visuals);
    let stroke = if run.state == ToolState::Pending {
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
                ui.label(RichText::new("Shell").small().strong().color(muted));
                if let Some(dir) = &run.workdir {
                    ui.label(RichText::new(format!("in {dir}")).small().color(muted));
                }
                if run.auto_approved {
                    ui.label(
                        RichText::new("auto-approved")
                            .small()
                            .color(ui.visuals().warn_fg_color),
                    )
                    .on_hover_text("Ran without asking because permissions were bypassed.");
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    state_badge(ui, run);
                });
            });
            ui.add(
                egui::Label::new(RichText::new(format!("$ {}", run.command)).monospace())
                    .selectable(true)
                    .wrap(),
            );

            match run.state {
                ToolState::Pending => {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui.add(theme::primary_button(ui, "Run")).clicked() {
                            action = Some(Action::ApproveTool(run.call_id.clone()));
                        }
                        if ui.button("Deny").clicked() {
                            action = Some(Action::DenyTool(run.call_id.clone()));
                        }
                    });
                }
                ToolState::Running => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new("Running…").color(muted));
                    });
                }
                ToolState::Finished | ToolState::Invalid if !run.output.is_empty() => {
                    egui::CollapsingHeader::new(RichText::new("Output").small().color(muted))
                        .id_salt(("tool-output", key))
                        .default_open(false)
                        .show(ui, |ui| {
                            egui::ScrollArea::vertical()
                                .id_salt(("tool-output-scroll", key))
                                .max_height(260.0)
                                .show(ui, |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&run.output).monospace().size(12.5),
                                        )
                                        .selectable(true)
                                        .wrap(),
                                    );
                                });
                        });
                }
                ToolState::Finished => {
                    ui.label(RichText::new("No output.").small().italics().color(muted));
                }
                ToolState::Invalid | ToolState::Denied | ToolState::Cancelled => {}
            }
        });
    ui.add_space(4.0);
    action
}

fn state_badge(ui: &mut egui::Ui, run: &ToolRun) {
    let muted = theme::muted(ui.visuals());
    let error = ui.visuals().error_fg_color;
    let (text, color) = match run.state {
        ToolState::Pending => ("Needs approval".to_owned(), theme::ACCENT),
        ToolState::Running => ("Running".to_owned(), muted),
        ToolState::Finished => match run.exit_code {
            Some(0) => ("Exit 0".to_owned(), Color32::from_rgb(110, 170, 110)),
            Some(code) => (format!("Exit {code}"), error),
            None => ("Stopped".to_owned(), error),
        },
        ToolState::Denied => ("Denied".to_owned(), muted),
        ToolState::Cancelled => ("Not run".to_owned(), muted),
        ToolState::Invalid => ("Invalid call".to_owned(), error),
    };
    ui.label(RichText::new(text).small().strong().color(color));
}
