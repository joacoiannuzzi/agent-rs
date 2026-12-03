use eframe::egui::{self, Align, Layout, RichText};

use crate::app::action::Action;
use crate::app::state::ModelsState;
use crate::app::theme;
use crate::auth::Account;
use crate::settings::Settings;

pub struct HeaderProps<'a> {
    pub account: &'a Account,
    pub models: &'a ModelsState,
    pub settings: &'a Settings,
    pub can_start_new_chat: bool,
    pub bypass_permissions: bool,
}

pub fn show(ui: &mut egui::Ui, props: HeaderProps<'_>) -> Option<Action> {
    let mut action = None;
    ui.horizontal(|ui| {
        let open = props.settings.sidebar_open;
        let toggle = egui::Button::new(RichText::new("☰").size(16.0)).frame(false);
        if ui
            .add(toggle)
            .on_hover_text(if open { "Hide chats" } else { "Show chats" })
            .clicked()
        {
            action = Some(Action::ToggleSidebar);
        }
        ui.add_space(4.0);
        ui.label(RichText::new("●").color(theme::ACCENT));
        ui.label(RichText::new("agent-rs").strong().size(16.0));
        ui.add_space(12.0);

        model_picker(ui, &props, &mut action);

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            account_menu(ui, props.account, &mut action);
            permissions_toggle(ui, props.bypass_permissions, &mut action);
            // The sidebar has its own New chat button.
            if !props.settings.sidebar_open
                && ui
                    .add_enabled(props.can_start_new_chat, egui::Button::new("＋ New chat"))
                    .clicked()
            {
                action = Some(Action::NewChat);
            }
        });
    });
    action
}

fn model_picker(ui: &mut egui::Ui, props: &HeaderProps<'_>, action: &mut Option<Action>) {
    match props.models {
        ModelsState::Loading => {
            ui.spinner();
            ui.label(RichText::new("Loading models…").color(theme::muted(ui.visuals())));
        }
        ModelsState::Failed(error) => {
            ui.label(RichText::new("Models unavailable").color(ui.visuals().error_fg_color))
                .on_hover_text(error);
            if ui.small_button("Retry").clicked() {
                *action = Some(Action::ReloadModels);
            }
        }
        ModelsState::Ready(models) => {
            let current = props.models.find(&props.settings.model);
            let label = current.map_or("Choose a model", |m| m.display_name.as_str());
            egui::ComboBox::from_id_salt("model")
                .selected_text(RichText::new(label).strong())
                .height(360.0)
                .show_ui(ui, |ui| {
                    for model in models {
                        let selected = model.slug == props.settings.model;
                        if ui.selectable_label(selected, &model.display_name).clicked() && !selected
                        {
                            *action = Some(Action::SelectModel(model.slug.clone()));
                        }
                    }
                });

            if let Some(model) = current
                && !model.efforts.is_empty()
            {
                let effort = props.settings.effort.as_deref().unwrap_or_default();
                egui::ComboBox::from_id_salt("effort")
                    .selected_text(format!("Reasoning: {}", title_case(effort)))
                    .show_ui(ui, |ui| {
                        for level in &model.efforts {
                            if ui
                                .selectable_label(level == effort, title_case(level))
                                .clicked()
                            {
                                *action = Some(Action::SelectEffort(level.to_string()));
                            }
                        }
                    });
            }
        }
    }
}

/// Shows whether commands need approval; clicking switches modes.
fn permissions_toggle(ui: &mut egui::Ui, bypass: bool, action: &mut Option<Action>) {
    let warn = ui.visuals().warn_fg_color;
    let button = if bypass {
        egui::Button::new(RichText::new("⚠ Bypass permissions").strong().color(warn))
            .fill(warn.gamma_multiply(0.15))
            .stroke(egui::Stroke::new(1.0, warn))
    } else {
        egui::Button::new(RichText::new("Ask before commands").color(theme::muted(ui.visuals())))
    };
    let hover = if bypass {
        "Commands run without asking. Click to require approval again."
    } else {
        "You approve each command before it runs. Click to bypass."
    };
    if ui.add(button).on_hover_text(hover).clicked() {
        *action = Some(if bypass {
            Action::SetBypassPermissions(false)
        } else {
            Action::AskBypassPermissions
        });
    }
}

fn account_menu(ui: &mut egui::Ui, account: &Account, action: &mut Option<Action>) {
    let badge = RichText::new(account.initial())
        .strong()
        .color(egui::Color32::WHITE);
    let button = egui::Button::new(badge)
        .fill(theme::ACCENT)
        .corner_radius(egui::CornerRadius::same(15))
        .min_size(egui::vec2(30.0, 30.0));
    egui::containers::menu::MenuButton::from_button(button).ui(ui, |ui| {
        ui.set_min_width(220.0);
        ui.label(RichText::new(account.label()).strong());
        if let Some(plan) = &account.plan {
            ui.label(
                RichText::new(format!("ChatGPT {}", title_case(plan)))
                    .small()
                    .color(theme::muted(ui.visuals())),
            );
        }
        ui.separator();
        if ui.button("Sign out").clicked() {
            *action = Some(Action::SignOut);
        }
    });
}

fn title_case(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}
