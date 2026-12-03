use eframe::egui::{
    self, CornerRadius, RichText, Sense, TextStyle, TextWrapMode, WidgetText, pos2, vec2,
};

use crate::app::action::Action;
use crate::app::theme;
use crate::chats::Chats;

const ROW_HEIGHT: f32 = 32.0;

pub struct SidebarProps<'a> {
    pub chats: &'a Chats,
    pub current: Option<&'a str>,
    pub streaming: Option<&'a str>,
    pub notice: Option<&'a str>,
}

pub fn show(ui: &mut egui::Ui, props: SidebarProps<'_>) -> Option<Action> {
    let mut action = None;
    let muted = theme::muted(ui.visuals());

    let new_chat = egui::Button::new(RichText::new("＋  New chat").strong())
        .corner_radius(CornerRadius::same(10))
        .min_size(vec2(ui.available_width(), 36.0));
    if ui
        .add(new_chat)
        .on_hover_text(format!("New chat ({})", shortcut_label()))
        .clicked()
    {
        action = Some(Action::NewChat);
    }

    ui.add_space(10.0);
    ui.label(RichText::new("Chats").small().strong().color(muted));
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
        .show(ui, |ui| {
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
                    if ui.button("Delete chat").clicked() {
                        action = Some(Action::DeleteChat(chat.id.clone()));
                        ui.close();
                    }
                });
            }
            if empty {
                ui.add_space(6.0);
                ui.label(
                    RichText::new("Your chats will show up here.")
                        .small()
                        .color(muted),
                );
            }
        });

    action
}

/// A full-width clickable row with the chat title, truncated to fit.
fn chat_row(ui: &mut egui::Ui, title: &str, selected: bool, streaming: bool) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::click());
    if !ui.is_rect_visible(rect) {
        return response;
    }

    let visuals = ui.visuals();
    let fill = if selected {
        Some(visuals.widgets.hovered.weak_bg_fill)
    } else if response.hovered() {
        Some(visuals.widgets.inactive.weak_bg_fill)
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

    let text_color = if selected {
        visuals.strong_text_color()
    } else {
        visuals.text_color()
    };
    let galley = WidgetText::from(title).into_galley(
        ui,
        Some(TextWrapMode::Truncate),
        rect.right() - 10.0 - left,
        TextStyle::Body,
    );
    let top = rect.center().y - galley.size().y / 2.0;
    ui.painter().galley(pos2(left, top), galley, text_color);

    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn shortcut_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌘N"
    } else {
        "Ctrl+N"
    }
}
