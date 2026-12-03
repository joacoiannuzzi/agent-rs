use eframe::egui::{self, RichText, vec2};

use crate::app::action::Action;
use crate::app::state::LoginState;
use crate::app::theme;

pub fn show(ui: &mut egui::Ui, state: &LoginState) -> Option<Action> {
    let mut action = None;
    ui.add_space((ui.available_height() * 0.28).max(24.0));
    ui.vertical_centered(|ui| {
        ui.set_max_width(360.0);
        ui.label(RichText::new("agent-rs").text_style(theme::hero()).strong());
        ui.add_space(2.0);
        ui.label(
            RichText::new("Chat with your ChatGPT account.")
                .color(theme::muted(ui.visuals()))
                .size(16.0),
        );
        ui.add_space(28.0);

        match state {
            LoginState::Idle { error } => {
                let button =
                    theme::primary_button(ui, "Sign in with ChatGPT").min_size(vec2(260.0, 44.0));
                if ui.add(button).clicked() {
                    action = Some(Action::SignIn);
                }
                if let Some(error) = error {
                    ui.add_space(14.0);
                    ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
                }
            }
            LoginState::Waiting { url } => {
                ui.horizontal(|ui| {
                    // Center the spinner + label pair.
                    let text_width = 230.0;
                    ui.add_space(((ui.available_width() - text_width) / 2.0).max(0.0));
                    ui.spinner();
                    ui.label("Finish signing in in your browser…");
                });
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    let buttons_width = if url.is_some() { 250.0 } else { 80.0 };
                    ui.add_space(((ui.available_width() - buttons_width) / 2.0).max(0.0));
                    if let Some(url) = url
                        && ui.button("Open browser again").clicked()
                    {
                        action = Some(Action::OpenUrl(url.clone()));
                    }
                    if ui.button("Cancel").clicked() {
                        action = Some(Action::CancelSignIn);
                    }
                });
            }
        }

        ui.add_space(40.0);
        ui.label(
            RichText::new(
                "Signs in through OpenAI's Codex login. Your session stays on this computer.",
            )
            .small()
            .color(theme::muted(ui.visuals())),
        );
    });
    action
}
