use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Align, Color32, CornerRadius, Layout, Pos2, RichText, Sense, Stroke, TextStyle, Theme,
    pos2, vec2,
};

use super::sidebar::{account_menu, chat_menu};
use crate::app::action::Action;
use crate::app::theme::{self, Icon};
use crate::app::workspace;
use crate::auth::Account;
use crate::chats::Chat;
use crate::codex::{RateLimits, limits};
use crate::settings::Settings;

/// Widest the folder button gets before its name is cut short.
const FOLDER_BUTTON_WIDTH: f32 = 200.0;

pub struct HeaderProps<'a> {
    pub account: &'a Account,
    /// The open chat; `None` for a new chat.
    pub chat: Option<&'a Chat>,
    pub sidebar_open: bool,
    pub inspector_open: bool,
    /// Whether the background tasks pane shows; `None` while the open chat
    /// has no tasks, which hides its button.
    pub tasks_open: Option<bool>,
    /// The chosen theme; `None` follows the system.
    pub theme: Option<Theme>,
    pub workspace: WorkspaceProps<'a>,
    /// MCP servers waiting for the user to sign in.
    pub mcp_sign_in: Vec<&'a str>,
    /// The ChatGPT plan's usage limits, for a warning when one is nearly used up.
    pub limits: Option<&'a RateLimits>,
}

/// The open chat's folder and the folder choices saved in settings.
pub struct WorkspaceProps<'a> {
    /// Where the open chat works.
    pub workdir: &'a Path,
    /// The default folder and the recent folders.
    pub settings: &'a Settings,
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

        let title_width = (ui.available_width() - 90.0 - FOLDER_BUTTON_WIDTH).max(60.0);
        match props.chat {
            Some(chat) => {
                let response =
                    theme::dropdown_button(ui, RichText::new(&chat.title).size(15.0), title_width);
                egui::Popup::menu(&response).show(|ui| chat_menu(ui, chat, &mut action));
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
            let hover = if props.inspector_open {
                "Hide conversation info"
            } else {
                "Show conversation info"
            };
            if theme::icon_button(ui, Icon::Inspector, 28.0)
                .on_hover_text(hover)
                .clicked()
            {
                action = Some(Action::ToggleInspector);
            }
            if let Some(open) = props.tasks_open {
                let hover = if open {
                    "Hide background tasks"
                } else {
                    "Show background tasks"
                };
                if theme::icon_button(ui, Icon::Tasks, 28.0)
                    .on_hover_text(hover)
                    .clicked()
                {
                    action = Some(Action::ToggleTasks);
                }
            }
            theme_picker(ui, props.theme, &mut action);
            mcp_sign_in(ui, &props.mcp_sign_in, &mut action);
            limit_warning(ui, props.limits, props.inspector_open, &mut action);
            let allowed = props.chat.map_or(0, |chat| {
                chat.allowed_commands.len() + chat.allowed_tools.len()
            });
            folder_picker(ui, &props.workspace, allowed, &mut action);
        });
    });
    action
}

/// The open chat's folder; its menu picks another folder, sets the default
/// for new chats or shows the folder in the file manager.
fn folder_picker(
    ui: &mut egui::Ui,
    props: &WorkspaceProps<'_>,
    allowed_commands: usize,
    action: &mut Option<Action>,
) {
    let dir = props.workdir;
    let missing = !dir.is_dir();
    let hover = if missing {
        format!("{}\nThis folder doesn't exist.", dir.display())
    } else {
        format!("Commands run in {}", dir.display())
    };
    let response = folder_button(ui, &folder_name(dir), missing).on_hover_text(hover);
    egui::Popup::menu(&response)
        .align(egui::RectAlign::BOTTOM_END)
        .show(|ui| {
            ui.set_min_width(240.0);
            ui.label(
                RichText::new(short_path(dir))
                    .small()
                    .color(theme::muted(ui.visuals())),
            );
            if theme::menu_item(ui, None, "Choose folder…", false).clicked() {
                *action = Some(Action::ChooseWorkdir);
            }
            let recent: Vec<&PathBuf> = props
                .settings
                .recent_workdirs
                .iter()
                .filter(|d| d.as_path() != dir)
                .collect();
            if !recent.is_empty() {
                ui.separator();
                for recent_dir in recent {
                    if theme::menu_item(ui, None, &short_path(recent_dir), false)
                        .on_hover_text(recent_dir.display().to_string())
                        .clicked()
                    {
                        *action = Some(Action::SetWorkdir(recent_dir.clone()));
                    }
                }
            }
            ui.separator();
            let is_default = props.settings.default_workdir.as_deref() == Some(dir);
            if theme::menu_item(ui, None, "Set as default for new chats", is_default).clicked()
                && !is_default
            {
                *action = Some(Action::SetDefaultWorkdir(dir.to_owned()));
            }
            if theme::menu_item(ui, None, workspace::reveal_label(), false).clicked() {
                *action = Some(Action::RevealWorkdir(dir.to_owned()));
            }
            if allowed_commands > 0 {
                let label = match allowed_commands {
                    1 => "Forget the always-allowed command".to_owned(),
                    n => format!("Forget {n} always-allowed commands"),
                };
                if theme::menu_item(ui, None, &label, false)
                    .on_hover_text(
                        "Ask again before running commands and MCP tools allowed in this chat.",
                    )
                    .clicked()
                {
                    *action = Some(Action::ClearAllowedCommands);
                }
            }
        });
}

/// The last part of `dir`, or all of it for a root.
pub(super) fn folder_name(dir: &Path) -> String {
    dir.file_name().map_or_else(
        || dir.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// `dir` with the home directory written as `~`.
fn short_path(dir: &Path) -> String {
    match dirs::home_dir().and_then(|home| dir.strip_prefix(home).ok().map(Path::to_owned)) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~/{}", rest.display()),
        None => dir.display().to_string(),
    }
}

/// A frameless button with a folder icon and the folder's name, cut short
/// past `FOLDER_BUTTON_WIDTH`. `missing` draws it in the warning color.
fn folder_button(ui: &mut egui::Ui, name: &str, missing: bool) -> egui::Response {
    let pad = vec2(8.0, 5.0);
    let icon = 16.0;
    let gap = 6.0;
    let galley = egui::WidgetText::from(name).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        FOLDER_BUTTON_WIDTH - icon - gap - pad.x * 2.0,
        TextStyle::Button,
    );
    let size = vec2(
        galley.size().x + icon + gap + pad.x * 2.0,
        (galley.size().y + pad.y * 2.0).max(28.0),
    );
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let p = theme::palette(ui.visuals());
        let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&response));
        let active = response.hovered() || open;
        if active {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(8), p.row_hover);
        }
        let color = match (missing, active) {
            (true, _) => ui.visuals().warn_fg_color,
            (false, true) => p.strong,
            (false, false) => p.text,
        };
        let icon_center = pos2(rect.left() + pad.x + icon / 2.0, rect.center().y);
        paint_folder(ui, icon_center, icon, color);
        let top = rect.center().y - galley.size().y / 2.0;
        ui.painter()
            .galley(pos2(rect.left() + pad.x + icon + gap, top), galley, color);
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A folder outline with a tab, in a `size` square centered on `c`.
fn paint_folder(ui: &egui::Ui, c: Pos2, size: f32, color: Color32) {
    let s = size / 2.0;
    let (left, right) = (c.x - s * 0.85, c.x + s * 0.85);
    let (top, bottom) = (c.y - s * 0.6, c.y + s * 0.65);
    let shoulder = top + s * 0.25;
    let points = vec![
        pos2(left, bottom),
        pos2(left, top),
        pos2(c.x - s * 0.2, top),
        pos2(c.x + s * 0.05, shoulder),
        pos2(right, shoulder),
        pos2(right, bottom),
    ];
    ui.painter()
        .add(egui::Shape::closed_line(points, Stroke::new(1.4, color)));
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
                }
            }
        });
}

/// A small pill when MCP servers wait for the user to sign in; it opens
/// their settings.
fn mcp_sign_in(ui: &mut egui::Ui, servers: &[&str], action: &mut Option<Action>) {
    let text = match servers {
        [] => return,
        [one] => format!("Sign in to {one}"),
        many => format!("{} MCP servers need sign-in", many.len()),
    };
    let color = super::mcp_settings::WAITING;
    let button = egui::Button::new(RichText::new(text).size(12.5).color(color))
        .fill(color.gamma_multiply(0.14))
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(12));
    if ui
        .add(button)
        .on_hover_text("These MCP servers offer no tools until you sign in.")
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
    {
        *action = Some(Action::OpenMcpSettings);
    }
}

/// A warning when a usage limit is at least 90% used; clicking it opens the
/// conversation info panel, which shows both limits.
fn limit_warning(
    ui: &mut egui::Ui,
    limits: Option<&RateLimits>,
    inspector_open: bool,
    action: &mut Option<Action>,
) {
    let now = limits::now();
    let Some((name, window)) = limits.and_then(|l| l.fullest(now)) else {
        return;
    };
    if window.used_percent < 90.0 {
        return;
    }
    let text = format!("{name}: {}% used", window.used_percent.round());
    let hover = match window.resets_in(now) {
        Some(when) => format!("Your ChatGPT plan's {} {when}.", name.to_lowercase()),
        None => format!(
            "Your ChatGPT plan's {} is nearly used up.",
            name.to_lowercase()
        ),
    };
    let color = ui.visuals().error_fg_color;
    let button = egui::Button::new(RichText::new(text).size(12.5).color(color))
        .fill(color.gamma_multiply(0.14))
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(12));
    let response = ui.add(button).on_hover_text(hover);
    if !inspector_open
        && response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
    {
        *action = Some(Action::ToggleInspector);
    }
}
