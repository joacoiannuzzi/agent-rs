use eframe::egui::{self, Align, Layout, RichText, Theme};

use super::sidebar::account_menu;
use crate::app::action::Action;
use crate::app::theme::{self, Icon};
use crate::auth::Account;

pub struct HeaderProps<'a> {
    pub account: &'a Account,
    /// The open chat and its title; `None` for a new chat.
    pub chat: Option<(&'a str, &'a str)>,
    pub sidebar_open: bool,
    /// The chosen theme; `None` follows the system.
    pub theme: Option<Theme>,
}

pub fn show(ui: &mut egui::Ui, props: HeaderProps<'_>) -> Option<Action> {
    let mut action = None;
    ui.set_height(theme::BAR_HEIGHT - 12.0);
    let bar = ui.max_rect().expand2(egui::vec2(12.0, 6.0));
    theme::window_drag_area(ui, bar, "header-drag");
    ui.painter().hline(
        bar.x_range(),
        bar.bottom() - 0.5,
        egui::Stroke::new(1.0, theme::palette(ui.visuals()).divider),
    );
    ui.horizontal_centered(|ui| {
        // With the sidebar hidden, its toggle and New chat move up here.
        if !props.sidebar_open {
            ui.add_space((theme::WINDOW_BUTTONS_WIDTH - 12.0).max(0.0));
            if theme::icon_button(ui, Icon::Sidebar, 28.0)
                .on_hover_text("Show sidebar")
                .clicked()
            {
                action = Some(Action::ToggleSidebar);
            }
            if theme::icon_button(ui, Icon::Plus, 28.0)
                .on_hover_text("New chat")
                .clicked()
            {
                action = Some(Action::NewChat);
            }
            ui.add_space(6.0);
        }

        let title_width = (ui.available_width() - 90.0).max(60.0);
        match props.chat {
            Some((id, title)) => {
                let response =
                    theme::dropdown_button(ui, RichText::new(title).size(15.0), title_width);
                egui::Popup::menu(&response).show(|ui| {
                    ui.set_min_width(160.0);
                    if theme::menu_item(ui, None, "Delete chat", false).clicked() {
                        action = Some(Action::DeleteChat(id.to_owned()));
                    }
                });
            }
            None => {
                ui.add_space(8.0);
                ui.label(RichText::new("New chat").size(15.0));
            }
        }

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if !props.sidebar_open {
                let response = theme::avatar_button(ui, &props.account.initial(), 28.0);
                egui::Popup::menu(&response)
                    .align(egui::RectAlign::BOTTOM_END)
                    .show(|ui| account_menu(ui, props.account, &mut action));
                ui.add_space(4.0);
            }
            theme_picker(ui, props.theme, &mut action);
        });
    });
    action
}

/// An icon for the current theme that opens a System / Light / Dark menu.
fn theme_picker(ui: &mut egui::Ui, current: Option<Theme>, action: &mut Option<Action>) {
    let icon = match current {
        None => Icon::Monitor,
        Some(Theme::Light) => Icon::Sun,
        Some(Theme::Dark) => Icon::Moon,
    };
    let response = theme::icon_button(ui, icon, 28.0).on_hover_text("Appearance");
    egui::Popup::menu(&response)
        .align(egui::RectAlign::BOTTOM_END)
        .show(|ui| {
            ui.set_min_width(150.0);
            for (choice, icon, label) in [
                (None, Icon::Monitor, "System"),
                (Some(Theme::Light), Icon::Sun, "Light"),
                (Some(Theme::Dark), Icon::Moon, "Dark"),
            ] {
                if theme::menu_item(ui, Some(icon), label, choice == current).clicked() {
                    *action = Some(Action::SetTheme(choice));
                    ui.close();
                }
            }
        });
}
