use eframe::egui::{
    self, CornerRadius, RichText, Sense, TextStyle, TextWrapMode, WidgetText, pos2, vec2,
};

use crate::app::action::Action;
use crate::app::theme::{self, Icon};
use crate::auth::Account;
use crate::chats::Chats;

const ROW_HEIGHT: f32 = 32.0;
const FOOTER_HEIGHT: f32 = 56.0;

pub struct SidebarProps<'a> {
    pub account: &'a Account,
    pub chats: &'a Chats,
    pub current: Option<&'a str>,
    pub streaming: Option<&'a str>,
    pub notice: Option<&'a str>,
}

pub fn show(ui: &mut egui::Ui, props: SidebarProps<'_>) -> Option<Action> {
    let mut action = None;
    let muted = theme::muted(ui.visuals());

    // Top bar, level with the header of the main area.
    let bar = egui::Rect::from_min_size(
        ui.max_rect().min - vec2(8.0, 6.0),
        vec2(ui.max_rect().width() + 16.0, theme::BAR_HEIGHT),
    );
    theme::window_drag_area(ui, bar, "sidebar-drag");
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), theme::BAR_HEIGHT - 12.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.add_space((theme::WINDOW_BUTTONS_WIDTH - 8.0).max(0.0));
            if theme::icon_button(ui, Icon::Sidebar, 28.0)
                .on_hover_text("Hide sidebar")
                .clicked()
            {
                action = Some(Action::ToggleSidebar);
            }
            ui.add_space(2.0);
            ui.label(RichText::new("agent-rs").strong().size(14.5));
        },
    );
    ui.add_space(10.0);

    if nav_row(ui, Icon::Plus, "New chat")
        .on_hover_text(format!("New chat ({})", shortcut_label()))
        .clicked()
    {
        action = Some(Action::NewChat);
    }

    ui.add_space(14.0);
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        ui.label(RichText::new("Recents").size(13.0).color(muted));
    });
    ui.add_space(2.0);

    if let Some(notice) = props.notice {
        ui.label(
            RichText::new(notice)
                .small()
                .color(ui.visuals().error_fg_color),
        );
    }

    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .max_height((ui.available_height() - FOOTER_HEIGHT).max(0.0))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            let mut empty = true;
            for chat in props.chats.iter() {
                empty = false;
                let selected = props.current == Some(chat.id.as_str());
                let streaming = props.streaming == Some(chat.id.as_str());
                let row = chat_row(ui, &chat.title, selected, streaming);
                if row.clicked() && !selected {
                    action = Some(Action::SelectChat(chat.id.clone()));
                }
                row.context_menu(|ui| {
                    ui.set_min_width(160.0);
                    if theme::menu_item(ui, None, "Delete chat", false).clicked() {
                        action = Some(Action::DeleteChat(chat.id.clone()));
                        ui.close();
                    }
                });
            }
            if empty {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new("Your chats will show up here.")
                            .small()
                            .color(muted),
                    );
                });
            }
        });

    let top = ui.cursor().top() + 4.0;
    theme::divider(ui, top);
    ui.add_space(12.0);
    if let Some(a) = account_row(ui, props.account) {
        action = Some(a);
    }
    action
}

/// A row with an icon and a label, like the sidebar's top-level actions.
fn nav_row(ui: &mut egui::Ui, icon: Icon, label: &str) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT + 2.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let p = theme::palette(ui.visuals());
        if response.hovered() {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(8), p.row_hover);
        }
        theme::paint_icon(
            ui,
            icon,
            pos2(rect.left() + 20.0, rect.center().y),
            16.0,
            p.text,
        );
        ui.painter().text(
            pos2(rect.left() + 40.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            label,
            egui::FontId::proportional(15.0),
            p.text,
        );
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A full-width clickable row with the chat title, truncated to fit.
fn chat_row(ui: &mut egui::Ui, title: &str, selected: bool, streaming: bool) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::click());
    if !ui.is_rect_visible(rect) {
        return response;
    }

    let p = theme::palette(ui.visuals());
    let fill = if selected {
        Some(p.row_selected)
    } else if response.hovered() {
        Some(p.row_hover)
    } else {
        None
    };
    if let Some(fill) = fill {
        ui.painter().rect_filled(rect, CornerRadius::same(8), fill);
    }

    let mut left = rect.left() + 10.0;
    if streaming {
        ui.painter()
            .circle_filled(pos2(left + 3.0, rect.center().y), 3.5, theme::ACCENT);
        left += 14.0;
    }

    let text_color = if selected { p.strong } else { p.text };
    let galley = WidgetText::from(RichText::new(title).size(14.5)).into_galley(
        ui,
        Some(TextWrapMode::Truncate),
        rect.right() - 10.0 - left,
        TextStyle::Body,
    );
    let top = rect.center().y - galley.size().y / 2.0;
    ui.painter().galley(pos2(left, top), galley, text_color);

    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Avatar, email and plan; clicking opens the account menu.
fn account_row(ui: &mut egui::Ui, account: &Account) -> Option<Action> {
    let mut action = None;
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::click());
    let p = theme::palette(ui.visuals());
    let popup_open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&response));
    if response.hovered() || popup_open {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(8), p.row_hover);
    }

    let avatar_size = 26.0;
    let avatar_center = pos2(rect.left() + 8.0 + avatar_size / 2.0, rect.center().y);
    theme::paint_avatar(ui, &account.initial(), avatar_center, avatar_size);

    let left = avatar_center.x + avatar_size / 2.0 + 10.0;
    let mut text = egui::text::LayoutJob::default();
    text.wrap.max_width = (rect.right() - 30.0 - left).max(0.0);
    text.wrap.max_rows = 1;
    text.wrap.break_anywhere = true;
    let font = egui::FontId::proportional(14.5);
    text.append(
        account.label(),
        0.0,
        egui::TextFormat::simple(font.clone(), p.text),
    );
    if let Some(plan) = &account.plan {
        text.append(
            &format!(" · {}", title_case(plan)),
            0.0,
            egui::TextFormat::simple(font, p.muted),
        );
    }
    let galley = ui.painter().layout_job(text);
    let top = rect.center().y - galley.size().y / 2.0;
    ui.painter().galley(pos2(left, top), galley, p.text);
    theme::paint_icon(
        ui,
        Icon::ChevronDown,
        pos2(rect.right() - 16.0, rect.center().y),
        14.0,
        p.muted,
    );

    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    egui::Popup::menu(&response)
        .align(egui::RectAlign::TOP_START)
        .width(rect.width())
        .show(|ui| account_menu(ui, account, &mut action));
    action
}

/// Account details and Sign out, inside a popup.
pub fn account_menu(ui: &mut egui::Ui, account: &Account, action: &mut Option<Action>) {
    ui.set_min_width(220.0);
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(RichText::new(account.label()).strong());
            if let Some(plan) = &account.plan {
                ui.label(
                    RichText::new(format!("ChatGPT {}", title_case(plan)))
                        .small()
                        .color(theme::muted(ui.visuals())),
                );
            }
        });
    ui.separator();
    if theme::menu_item(ui, None, "Sign out", false).clicked() {
        *action = Some(Action::SignOut);
    }
}

pub fn title_case(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

fn shortcut_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌘N"
    } else {
        "Ctrl+N"
    }
}
