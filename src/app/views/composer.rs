use eframe::egui::{self, CornerRadius, Margin, RichText, vec2};

use super::centered_column;
use super::sidebar::title_case;
use crate::app::action::Action;
use crate::app::state::{Composer, ModelsState};
use crate::app::theme;
use crate::settings::Settings;

pub struct ComposerProps<'a> {
    /// A reply is streaming; the button becomes Stop.
    pub busy: bool,
    /// Sending is possible (a model is selected).
    pub ready: bool,
    pub models: &'a ModelsState,
    pub settings: &'a Settings,
    pub bypass_permissions: bool,
}

pub fn show(
    ui: &mut egui::Ui,
    composer: &mut Composer,
    props: ComposerProps<'_>,
) -> Option<Action> {
    let mut action = None;
    let input_id = egui::Id::unique("composer_input");

    // Enter sends; Shift+Enter falls through to the text edit as a newline.
    // `consume_key` ignores extra Shift, so Shift is checked here first.
    let has_focus = ui.memory(|m| m.has_focus(input_id));
    let enter = has_focus
        && ui.input_mut(|i| {
            !i.modifiers.shift && i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
        });

    centered_column(ui, |ui| {
        egui::Frame::new()
            .fill(theme::surface(ui.visuals()))
            .stroke(theme::border(ui.visuals()))
            .corner_radius(CornerRadius::same(16))
            .inner_margin(Margin {
                left: 16,
                right: 8,
                top: 8,
                bottom: 8,
            })
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let button_size = 32.0;
                    // Pad one line of text to the button's height, so the two line up.
                    // (`TextEdit::margin` is ignored once a frame is set, so the frame carries it.)
                    let row = ui.text_style_height(&egui::TextStyle::Body);
                    let pad = ((button_size - row) / 2.0).max(0.0);
                    let edit = ui.add(
                        egui::TextEdit::multiline(&mut composer.text)
                            .id(input_id)
                            .frame(egui::Frame::NONE.inner_margin(Margin {
                                left: 0,
                                right: 0,
                                top: pad.round() as i8,
                                bottom: pad.round() as i8,
                            }))
                            .desired_rows(1)
                            .hint_text(
                                RichText::new("Message agent-rs").color(theme::muted(ui.visuals())),
                            )
                            .desired_width(ui.available_width() - button_size - 8.0),
                    );
                    if composer.focus {
                        edit.request_focus();
                        composer.focus = false;
                    }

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

        ui.add_space(4.0);
        egui::containers::Sides::new()
            .shrink_left()
            .truncate()
            .show(
                ui,
                |ui| {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("Enter to send · Shift+Enter for a new line")
                            .small()
                            .color(theme::muted(ui.visuals())),
                    );
                },
                |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    permissions_picker(ui, props.bypass_permissions, &mut action);
                    model_picker(ui, &props, &mut action);
                    super::context_meter::show(ui, &mut action);
                },
            );
    });
    action
}

/// Model and reasoning effort, laid out right to left.
fn model_picker(ui: &mut egui::Ui, props: &ComposerProps<'_>, action: &mut Option<Action>) {
    match props.models {
        ModelsState::Loading => {
            ui.label(RichText::new("Loading models…").color(theme::muted(ui.visuals())));
            ui.spinner();
        }
        ModelsState::Failed(error) => {
            if ui.small_button("Retry").clicked() {
                *action = Some(Action::ReloadModels);
            }
            ui.label(RichText::new("Models unavailable").color(ui.visuals().error_fg_color))
                .on_hover_text(error);
        }
        ModelsState::Ready(models) => {
            let current = props.models.find(&props.settings.model);

            if let Some(model) = current
                && !model.efforts.is_empty()
            {
                let effort = props.settings.effort.as_deref().unwrap_or_default();
                let response = theme::dropdown_button(
                    ui,
                    RichText::new(title_case(effort)).color(theme::muted(ui.visuals())),
                    160.0,
                )
                .on_hover_text("Reasoning effort");
                egui::Popup::menu(&response)
                    .align(egui::RectAlign::TOP_END)
                    .show(|ui| {
                        ui.set_min_width(140.0);
                        for level in &model.efforts {
                            if theme::menu_item(ui, None, &title_case(level), level == effort)
                                .clicked()
                            {
                                *action = Some(Action::SelectEffort(level.to_string()));
                            }
                        }
                    });
            }

            let label = current.map_or("Choose a model", |m| m.display_name.as_str());
            let response = theme::dropdown_button(ui, RichText::new(label), 240.0);
            egui::Popup::menu(&response)
                .align(egui::RectAlign::TOP_END)
                .show(|ui| {
                    egui::ScrollArea::vertical()
                        .max_height(360.0)
                        .show(ui, |ui| {
                            ui.set_min_width(200.0);
                            for model in models {
                                let selected = model.slug == props.settings.model;
                                if theme::menu_item(ui, None, &model.display_name, selected)
                                    .clicked()
                                    && !selected
                                {
                                    *action = Some(Action::SelectModel(model.slug.clone()));
                                }
                            }
                        });
                });
        }
    }
}

/// Whether commands need approval; picking Bypass asks for confirmation first.
fn permissions_picker(ui: &mut egui::Ui, bypass: bool, action: &mut Option<Action>) {
    let warn = ui.visuals().warn_fg_color;
    let text = if bypass {
        RichText::new("⚠ Bypass permissions").strong().color(warn)
    } else {
        RichText::new("Ask before commands")
    };
    let response = theme::dropdown_button(ui, text, 220.0).on_hover_text(if bypass {
        "Commands run without asking."
    } else {
        "You approve each command before it runs."
    });
    egui::Popup::menu(&response)
        .align(egui::RectAlign::TOP_END)
        .show(|ui| {
            ui.set_min_width(200.0);
            if theme::menu_item(ui, None, "Ask before commands", !bypass).clicked() && bypass {
                *action = Some(Action::SetBypassPermissions(false));
            }
            if theme::menu_item(ui, None, "Bypass permissions", bypass).clicked() && !bypass {
                *action = Some(Action::AskBypassPermissions);
            }
        });
}

fn round_button(ui: &mut egui::Ui, icon: &str, size: f32, enabled: bool) -> egui::Response {
    let p = theme::palette(ui.visuals());
    let (fill, color) = if enabled {
        (p.strong, p.panel)
    } else {
        (p.row_hover, p.muted)
    };
    let text = RichText::new(icon).size(15.0).strong().color(color);
    let button = egui::Button::new(text)
        .fill(fill)
        .corner_radius(CornerRadius::same(10))
        .min_size(vec2(size, size));
    ui.add_enabled(enabled, button)
}
