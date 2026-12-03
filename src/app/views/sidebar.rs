use eframe::egui::{
    self, CornerRadius, RichText, Sense, TextStyle, TextWrapMode, WidgetText, pos2, vec2,
};

use crate::app::action::Action;
use crate::app::state::Search;
use crate::app::theme::{self, Icon};
use crate::auth::Account;
use crate::chats::{Chat, Chats, ExportFormat, group_by_date, local_day, local_today};

const ROW_HEIGHT: f32 = 32.0;
const FOOTER_HEIGHT: f32 = 56.0;

pub struct SidebarProps<'a> {
    pub account: &'a Account,
    pub chats: &'a Chats,
    pub current: Option<&'a str>,
    pub streaming: Option<&'a str>,
    pub notice: Option<&'a str>,
}

pub fn show(ui: &mut egui::Ui, search: &mut Search, props: SidebarProps<'_>) -> Option<Action> {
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

    ui.add_space(4.0);
    search_field(ui, search);

    if let Some(notice) = props.notice {
        ui.add_space(6.0);
        ui.label(
            RichText::new(notice)
                .small()
                .color(ui.visuals().error_fg_color),
        );
    }

    let needle = search.query.trim().to_lowercase();
    let searching = !needle.is_empty();
    let visible: Vec<&Chat> = props.chats.iter().filter(|c| c.matches(&needle)).collect();
    let (pinned, recent): (Vec<&Chat>, Vec<&Chat>) = visible.iter().partition(|c| c.pinned);
    // Search results are grouped the same way, so matches keep their place in time.
    let dated = group_by_date(recent, local_today(), local_day);

    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .max_height((ui.available_height() - FOOTER_HEIGHT).max(0.0))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            let sections = std::iter::once(("Pinned".to_owned(), pinned)).chain(
                dated
                    .into_iter()
                    .map(|(group, chats)| (group.label(), chats)),
            );
            for (heading, chats) in sections {
                if chats.is_empty() {
                    continue;
                }
                section_heading(ui, &heading, muted);
                for chat in chats {
                    if let Some(a) = chat_entry(ui, chat, &props) {
                        action = Some(a);
                    }
                }
            }
            if visible.is_empty() {
                let text = if searching {
                    "No chats match your search."
                } else {
                    "Your chats will show up here."
                };
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    ui.add_space(10.0);
                    ui.label(RichText::new(text).small().color(muted));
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

fn section_heading(ui: &mut egui::Ui, text: &str, muted: egui::Color32) {
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        ui.label(RichText::new(text).size(13.0).color(muted));
    });
    ui.add_space(2.0);
}

/// The search box above the chat list. Escape clears it.
fn search_field(ui: &mut egui::Ui, search: &mut Search) {
    let p = theme::palette(ui.visuals());
    let id = egui::Id::unique("chat-search");
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::hover());
    let focused = ui.memory(|m| m.has_focus(id));
    let fill = if focused { p.row_selected } else { p.row_hover };
    ui.painter().rect_filled(rect, CornerRadius::same(8), fill);
    theme::paint_icon(
        ui,
        Icon::Search,
        pos2(rect.left() + 20.0, rect.center().y),
        15.0,
        p.muted,
    );
    let edit_rect = egui::Rect::from_min_max(
        pos2(rect.left() + 34.0, rect.top()),
        pos2(rect.right() - 8.0, rect.bottom()),
    );
    let hint = format!("Search chats ({})", search_shortcut_label());
    let edit = ui.put(
        edit_rect,
        egui::TextEdit::singleline(&mut search.query)
            .id(id)
            .frame(egui::Frame::NONE)
            .align(egui::Align2::LEFT_CENTER)
            .hint_text(RichText::new(hint).color(p.muted)),
    );
    if search.focus {
        edit.request_focus();
        search.focus = false;
    }
    if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        search.query.clear();
    }
}

/// One chat in the list: click to open, right-click or the dots for its menu.
fn chat_entry(ui: &mut egui::Ui, chat: &Chat, props: &SidebarProps<'_>) -> Option<Action> {
    let mut action = None;
    let selected = props.current == Some(chat.id.as_str());
    let streaming = props.streaming == Some(chat.id.as_str());

    let (rect, row) =
        ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::click());
    let dots_rect =
        egui::Rect::from_center_size(pos2(rect.right() - 18.0, rect.center().y), vec2(26.0, 24.0));
    // Registered after the row, so it gets the clicks over it.
    let dots = ui.interact(
        dots_rect,
        ui.scope_id().with(("chat-dots", &chat.id)),
        Sense::click(),
    );
    let menu_open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&dots));
    let show_dots = row.hovered() || dots.hovered() || menu_open;
    paint_chat_row(
        ui,
        rect,
        &chat.title,
        selected || menu_open,
        row.hovered() || dots.hovered(),
        streaming,
        show_dots,
    );
    if show_dots {
        let p = theme::palette(ui.visuals());
        if dots.hovered() {
            ui.painter()
                .rect_filled(dots_rect, CornerRadius::same(6), p.row_selected);
        }
        theme::paint_icon(ui, Icon::Dots, dots_rect.center(), 16.0, p.text);
    }

    if row.clicked() && !selected {
        action = Some(Action::SelectChat(chat.id.clone()));
    }
    row.on_hover_cursor(egui::CursorIcon::PointingHand)
        .context_menu(|ui| chat_menu(ui, chat, &mut action));
    let dots = dots
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("More options");
    egui::Popup::menu(&dots)
        .align(egui::RectAlign::BOTTOM_START)
        .show(|ui| chat_menu(ui, chat, &mut action));
    action
}

/// Pin, rename, copy, export and delete; shared by the sidebar and the header.
pub fn chat_menu(ui: &mut egui::Ui, chat: &Chat, action: &mut Option<Action>) {
    ui.set_min_width(190.0);
    let id = &chat.id;
    let pin_label = if chat.pinned { "Unpin" } else { "Pin" };
    if theme::menu_item(ui, Some(Icon::Pin), pin_label, false).clicked() {
        *action = Some(Action::SetPinned(id.clone(), !chat.pinned));
        ui.close();
    }
    if theme::menu_item(ui, Some(Icon::Pencil), "Rename", false).clicked() {
        *action = Some(Action::AskRenameChat(id.clone()));
        ui.close();
    }
    if theme::menu_item(ui, Some(Icon::Copy), "Copy as Markdown", false).clicked() {
        ui.ctx().copy_text(chat.to_markdown());
        ui.close();
    }
    for (format, label) in [
        (ExportFormat::Markdown, "Export as Markdown…"),
        (ExportFormat::Json, "Export as JSON…"),
    ] {
        if theme::menu_item(ui, None, label, false).clicked() {
            *action = Some(Action::ExportChat(id.clone(), format));
            ui.close();
        }
    }
    ui.separator();
    if theme::menu_item(ui, Some(Icon::Trash), "Delete", false).clicked() {
        *action = Some(Action::AskDeleteChat(id.clone()));
        ui.close();
    }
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

/// Paints a chat row: its fill, the streaming dot, and the title cut to fit
/// (leaving room for the dots button when it shows).
fn paint_chat_row(
    ui: &egui::Ui,
    rect: egui::Rect,
    title: &str,
    selected: bool,
    hovered: bool,
    streaming: bool,
    show_dots: bool,
) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    let p = theme::palette(ui.visuals());
    let fill = if selected {
        Some(p.row_selected)
    } else if hovered {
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

    let right = rect.right() - if show_dots { 36.0 } else { 10.0 };
    let text_color = if selected { p.strong } else { p.text };
    let galley = WidgetText::from(RichText::new(title).size(14.5)).into_galley(
        ui,
        Some(TextWrapMode::Truncate),
        (right - left).max(0.0),
        TextStyle::Body,
    );
    let top = rect.center().y - galley.size().y / 2.0;
    ui.painter().galley(pos2(left, top), galley, text_color);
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

/// Account details, Settings, Import and Sign out, inside a popup.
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
    let settings = format!("Settings ({})", settings_shortcut_label());
    if theme::menu_item(ui, None, &settings, false).clicked() {
        *action = Some(Action::OpenSettings);
        ui.close();
    }
    if theme::menu_item(ui, None, "Import chat…", false).clicked() {
        *action = Some(Action::ImportChat);
        ui.close();
    }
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

fn search_shortcut_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌘K"
    } else {
        "Ctrl+K"
    }
}

fn settings_shortcut_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌘,"
    } else {
        "Ctrl+,"
    }
}

fn shortcut_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌘N"
    } else {
        "Ctrl+N"
    }
}
