use eframe::egui::{self, Align, CornerRadius, Layout, Margin, RichText};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};

use super::centered_column;
use crate::app::action::Action;
use crate::app::theme;
use crate::conversation::{Conversation, Message, Role, Status};

const SUGGESTIONS: [(&str, &str); 3] = [
    ("Explain a concept", "Explain how async/await works in Rust, with a small example."),
    ("Draft a message", "Help me write a short, friendly message to "),
    ("Review some code", "Review this code and point out bugs or improvements:\n\n"),
];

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
                        Role::Assistant => assistant_message(ui, (chat_id, index), message, cache),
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
            .corner_radius(CornerRadius::same(16))
            .inner_margin(Margin::symmetric(14, 10))
            .show(ui, |ui| {
                ui.set_max_width(max_width);
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.add(egui::Label::new(&message.text).selectable(true).wrap());
                });
            });
    });
}

fn assistant_message(
    ui: &mut egui::Ui,
    key: (Option<&str>, usize),
    message: &Message,
    cache: &mut CommonMarkCache,
) {
    let muted = theme::muted(ui.visuals());
    let streaming = message.status == Status::Streaming;

    if !message.reasoning.is_empty() {
        let title = if streaming && message.text.is_empty() { "Thinking…" } else { "Thought process" };
        egui::CollapsingHeader::new(RichText::new(title).color(muted))
            .id_salt(("reasoning", key))
            .default_open(false)
            .show(ui, |ui| {
                ui.add(egui::Label::new(RichText::new(&message.reasoning).color(muted)).selectable(true));
            });
    } else if streaming && message.text.is_empty() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new("Thinking…").color(muted));
        });
    }

    if !message.text.is_empty() {
        CommonMarkViewer::new().show(ui, cache, &message.text);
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
            ui.label(RichText::new(format!("Reply cut short: {reason}")).italics().small().color(muted));
        }
        Status::Done if message.text.is_empty() => {
            ui.label(RichText::new("No reply.").italics().small().color(muted));
        }
        Status::Done | Status::Streaming => {}
    }
}
