use eframe::egui::{self, Align, Color32, CornerRadius, Layout, Margin, RichText, vec2};

use super::centered_column;
use crate::app::action::Action;
use crate::app::state::Composer;
use crate::app::theme;

pub struct ComposerProps {
    /// A reply is streaming; the button becomes Stop.
    pub busy: bool,
    /// Sending is possible (a model is selected).
    pub ready: bool,
}

pub fn show(ui: &mut egui::Ui, composer: &mut Composer, props: ComposerProps) -> Option<Action> {
    let mut action = None;
    let input_id = egui::Id::unique("composer_input");

    // Enter sends; Shift+Enter falls through to the text edit as a newline.
    let has_focus = ui.memory(|m| m.has_focus(input_id));
    let enter =
        has_focus && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));

    ui.add_space(4.0);
    centered_column(ui, |ui| {
        egui::Frame::new()
            .fill(theme::surface(ui.visuals()))
            .stroke(theme::border(ui.visuals()))
            .corner_radius(CornerRadius::same(18))
            .inner_margin(Margin {
                left: 16,
                right: 8,
                top: 8,
                bottom: 8,
            })
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let button_size = 34.0;
                    let edit = ui.add(
                        egui::TextEdit::multiline(&mut composer.text)
                            .id(input_id)
                            .frame(egui::Frame::NONE)
                            .desired_rows(1)
                            .hint_text("Message agent-rs")
                            .desired_width(ui.available_width() - button_size - 12.0),
                    );
                    if composer.focus {
                        edit.request_focus();
                        composer.focus = false;
                    }

                    ui.with_layout(Layout::bottom_up(Align::Max), |ui| {
                        if props.busy {
                            if round_button(ui, "■", button_size, true)
                                .on_hover_text("Stop")
                                .clicked()
                            {
                                action = Some(Action::Stop);
                            }
                        } else {
                            let can_send = props.ready && !composer.text.trim().is_empty();
                            let send =
                                round_button(ui, "↑", button_size, can_send).on_hover_text("Send");
                            if can_send && (send.clicked() || enter) {
                                action = Some(Action::Send(std::mem::take(&mut composer.text)));
                            }
                        }
                    });
                });
            });

        ui.add_space(4.0);
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new("Enter to send · Shift+Enter for a new line")
                    .small()
                    .color(theme::muted(ui.visuals())),
            );
        });
    });
    ui.add_space(6.0);
    action
}

fn round_button(ui: &mut egui::Ui, icon: &str, size: f32, enabled: bool) -> egui::Response {
    let fill = if enabled {
        theme::ACCENT
    } else {
        ui.visuals().widgets.inactive.weak_bg_fill
    };
    let text = RichText::new(icon).size(16.0).strong().color(if enabled {
        Color32::WHITE
    } else {
        theme::muted(ui.visuals())
    });
    let button = egui::Button::new(text)
        .fill(fill)
        .corner_radius(CornerRadius::same((size / 2.0) as u8))
        .min_size(vec2(size, size));
    ui.add_enabled(enabled, button)
}
