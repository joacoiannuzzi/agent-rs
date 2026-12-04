mod auto_mode;
mod hooks;
pub(in crate::app::views) mod saved_rules;

use std::path::Path;

use eframe::egui::{self, Align, CornerRadius, Layout, Margin, RichText, Sense, Theme, pos2, vec2};

use super::sidebar::title_case;
use crate::app::action::Action;
use crate::app::settings_ui::{Alert, MAX_ZOOM, MIN_ZOOM, Section, SettingsUi};
use crate::app::state::ModelsState;
use crate::app::theme;
use crate::mcp::McpManager;
use crate::settings::Settings;

const NAV_WIDTH: f32 = 150.0;
const CONTENT_HEIGHT: f32 = 380.0;

pub struct SettingsProps<'a> {
    pub settings: &'a Settings,
    pub models: &'a ModelsState,
    /// Where chats are saved, if anywhere.
    pub chats_dir: Option<&'a Path>,
    /// Where logs and crash reports are saved, if anywhere.
    pub logs_dir: Option<&'a Path>,
    pub skills: super::skills_settings::SkillsProps<'a>,
    pub mcp: &'a McpManager,
    /// Commands and MCP tools always allowed in project folders.
    pub saved_rules: &'a crate::permissions::saved::SavedRules,
    /// The user's hooks, as read from hooks.json.
    pub hooks: &'a crate::hooks::HookConfig,
    /// Why hooks.json couldn't be read, if it couldn't.
    pub hooks_error: Option<&'a str>,
}

/// The settings window: a list of sections on the left, the chosen one on the right.
pub fn show(ctx: &egui::Context, state: &mut SettingsUi, props: SettingsProps<'_>) -> Vec<Action> {
    let mut actions = Vec::new();
    let style = ctx.style_of(ctx.theme());
    let frame = egui::Frame::window(&style)
        .inner_margin(Margin::same(20))
        .corner_radius(CornerRadius::same(16));
    let response = egui::Modal::new(egui::Id::unique("settings"))
        .frame(frame)
        .show(ctx, |ui| {
            ui.set_width(600.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Settings").size(18.0).strong());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let done = egui::Button::new("Done")
                        .corner_radius(CornerRadius::same(10))
                        .min_size(vec2(70.0, 30.0));
                    if ui.add(done).clicked() {
                        actions.push(Action::CloseSettings);
                    }
                });
            });
            ui.add_space(14.0);
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(NAV_WIDTH);
                    nav(ui, &mut state.section);
                });
                ui.add_space(16.0);
                ui.vertical(|ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("settings-content")
                        .max_height(CONTENT_HEIGHT)
                        .min_scrolled_height(CONTENT_HEIGHT)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 6.0;
                            match state.section {
                                Section::Appearance => appearance(ui, state, &props, &mut actions),
                                Section::Chats => chats(ui, &props, &mut actions),
                                Section::Skills => {
                                    super::skills_settings::show(ui, &props.skills, &mut actions)
                                }
                                Section::Notifications => notifications(ui, &props, &mut actions),
                                Section::Mcp => {
                                    super::mcp_settings::show(ui, props.mcp, &mut actions)
                                }
                                Section::Hooks => hooks::show(ui, &props, &mut actions),
                                Section::Shortcuts => shortcuts(ui),
                                Section::About => about(ui, &props, &mut actions),
                            }
                        });
                });
            });
        });
    // Escape or a click outside the window.
    if actions.is_empty() && response.should_close() {
        actions.push(Action::CloseSettings);
    }
    actions
}

/// The section list.
fn nav(ui: &mut egui::Ui, section: &mut Section) {
    ui.spacing_mut().item_spacing.y = 2.0;
    for (choice, label) in [
        (Section::Appearance, "Appearance"),
        (Section::Chats, "Chats"),
        (Section::Skills, "Skills"),
        (Section::Notifications, "Notifications"),
        (Section::Mcp, "MCP servers"),
        (Section::Hooks, "Hooks"),
        (Section::Shortcuts, "Keyboard shortcuts"),
        (Section::About, "About"),
    ] {
        let (rect, response) = ui.allocate_exact_size(vec2(NAV_WIDTH, 32.0), Sense::click());
        let p = theme::palette(ui.visuals());
        let selected = *section == choice;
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
        ui.painter().text(
            pos2(rect.left() + 10.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            label,
            egui::FontId::proportional(14.5),
            if selected { p.strong } else { p.text },
        );
        if response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
        {
            *section = choice;
        }
    }
}

fn heading(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(15.0).strong());
}

fn hint(ui: &mut egui::Ui, text: &str) {
    ui.label(
        RichText::new(text)
            .small()
            .color(theme::muted(ui.visuals())),
    );
}

fn appearance(
    ui: &mut egui::Ui,
    state: &mut SettingsUi,
    props: &SettingsProps<'_>,
    actions: &mut Vec<Action>,
) {
    heading(ui, "Theme");
    ui.horizontal(|ui| {
        for (choice, label) in [
            (None, "System"),
            (Some(Theme::Light), "Light"),
            (Some(Theme::Dark), "Dark"),
        ] {
            if ui
                .selectable_label(props.settings.theme == choice, label)
                .clicked()
            {
                actions.push(Action::SetTheme(choice));
            }
        }
    });
    ui.add_space(14.0);

    heading(ui, "Text size");
    let current = (props.settings.zoom * 100.0).round() as i32;
    let mut percent = state.zoom_draft.unwrap_or(current);
    ui.horizontal(|ui| {
        let range = (MIN_ZOOM * 100.0).round() as i32..=(MAX_ZOOM * 100.0).round() as i32;
        let slider = egui::Slider::new(&mut percent, range)
            .step_by(5.0)
            .suffix("%");
        let response = ui.add(slider);
        // Zooming while dragging would move the slider under the pointer; wait for release.
        if response.dragged() {
            state.zoom_draft = Some(percent);
        } else if response.changed() || state.zoom_draft.is_some() {
            state.zoom_draft = None;
            actions.push(Action::SetZoom(percent as f32 / 100.0));
        }
        if ui
            .add_enabled(current != 100, egui::Button::new("Reset"))
            .clicked()
        {
            actions.push(Action::SetZoom(1.0));
        }
    });
    hint(
        ui,
        &format!(
            "{} and {} change the size, {} resets it.",
            shortcut("="),
            shortcut("-"),
            shortcut("0")
        ),
    );
}

fn chats(ui: &mut egui::Ui, props: &SettingsProps<'_>, actions: &mut Vec<Action>) {
    heading(ui, "Model");
    match props.models {
        ModelsState::Loading => hint(ui, "Loading models…"),
        ModelsState::Failed(error) => {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Models unavailable").color(ui.visuals().error_fg_color))
                    .on_hover_text(error);
                if ui.small_button("Retry").clicked() {
                    actions.push(Action::ReloadModels);
                }
            });
        }
        ModelsState::Ready(models) => {
            let current = props.models.find(&props.settings.model);
            ui.horizontal(|ui| {
                let label = current.map_or("Choose a model", |m| m.display_name.as_str());
                let response = theme::dropdown_button(ui, RichText::new(label), 240.0);
                theme::popup_above(&response, egui::Popup::menu(&response), |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(300.0)
                        .show(ui, |ui| {
                            ui.set_min_width(200.0);
                            for model in models {
                                let selected = model.slug == props.settings.model;
                                if theme::menu_item(ui, None, &model.display_name, selected)
                                    .clicked()
                                    && !selected
                                {
                                    actions.push(Action::SelectModel(model.slug.clone()));
                                }
                            }
                        });
                });
                if let Some(model) = current
                    && !model.efforts.is_empty()
                {
                    let effort = props.settings.effort.as_deref().unwrap_or_default();
                    let response = theme::dropdown_button(
                        ui,
                        RichText::new(format!("{} effort", title_case(effort))),
                        180.0,
                    );
                    theme::popup_above(&response, egui::Popup::menu(&response), |ui| {
                        ui.set_min_width(140.0);
                        for level in &model.efforts {
                            if theme::menu_item(ui, None, &title_case(level), level == effort)
                                .clicked()
                            {
                                actions.push(Action::SelectEffort(level.clone()));
                            }
                        }
                    });
                }
            });
        }
    }
    hint(
        ui,
        "Used for new messages in every chat. You can also change it next to the message box.",
    );
    ui.add_space(14.0);

    heading(ui, "Suggestions");
    let mut on = props.settings.suggest_next;
    if ui.checkbox(&mut on, "Suggest next message").changed() {
        actions.push(Action::SetSuggestNext(on));
    }
    hint(
        ui,
        "After a reply, shows a likely next message in the empty message box. \
         Press Tab to use it.",
    );
    ui.add_space(14.0);

    heading(ui, "Project instructions");
    let mut on = props.settings.project_instructions;
    if ui.checkbox(&mut on, "Use AGENTS.md / CLAUDE.md").changed() {
        actions.push(Action::SetProjectInstructions(on));
    }
    hint(
        ui,
        "Sends your own ~/.codex/AGENTS.md and ~/.claude/CLAUDE.md, and the project's \
         AGENTS.md or CLAUDE.md files from the repository root down to the chat's folder, \
         to the model with every request (up to 32 KiB in all).",
    );
    ui.add_space(14.0);

    if cfg!(unix) {
        shell(ui, props, actions);
        ui.add_space(14.0);
    }

    computer_use(ui, props, actions);
    ui.add_space(14.0);

    auto_mode::show(ui, props, actions);
    ui.add_space(14.0);

    saved_rules::show(ui, props, actions);
    ui.add_space(14.0);

    heading(ui, "Import and export");
    if ui.button("Import chat…").clicked() {
        actions.push(Action::ImportChat);
    }
    hint(
        ui,
        "Imports a chat exported as JSON. To export a chat, open its menu \
         (right-click it in the sidebar) and choose Export.",
    );
}

/// Letting the model see the screen and use the mouse and keyboard.
fn computer_use(ui: &mut egui::Ui, props: &SettingsProps<'_>, actions: &mut Vec<Action>) {
    heading(ui, "Computer use");
    let mut on = props.settings.computer_use;
    if ui
        .checkbox(
            &mut on,
            "Let the agent see the screen and use the mouse and keyboard",
        )
        .changed()
    {
        actions.push(Action::SetComputerUse(on));
    }
    let permissions = if cfg!(target_os = "macos") {
        " macOS asks once for Screen Recording and Accessibility access for agent-rs."
    } else if cfg!(target_os = "linux") {
        " On Linux it needs an X11 session; under Wayland only X11 apps can be seen."
    } else {
        ""
    };
    hint(
        ui,
        &format!(
            "Offers the model a computer tool for desktop apps. Screenshots of the main \
             display are sent to the model and run without asking; clicks, typing and key \
             presses follow the permission mode.{permissions}"
        ),
    );
}

/// Loading the shell's startup files into commands, how that went, and
/// reading them again.
fn shell(ui: &mut egui::Ui, props: &SettingsProps<'_>, actions: &mut Vec<Action>) {
    use crate::tools::shell_env::{self, Status};

    heading(ui, "Shell");
    let mut on = props.settings.load_shell_startup;
    let label = format!("Load shell startup files ({})", shell_env::rc_file());
    if ui.checkbox(&mut on, label).changed() {
        actions.push(Action::SetShellStartup(on));
    }
    hint(
        ui,
        "Commands and MCP servers get the PATH, variables and functions your startup \
         files set up (nvm, pyenv and the like), read once when agent-rs starts. Aliases, \
         and functions that replace shell builtins such as cd, are left out so commands \
         behave as written.",
    );
    let status = shell_env::status();
    ui.horizontal_wrapped(|ui| {
        hint(ui, &shell_env::describe(&status));
        if matches!(status, Status::Ready(_) | Status::Failed(_))
            && ui
                .small_button("Reload")
                .on_hover_text("Read your startup files again, after changing them")
                .clicked()
        {
            actions.push(Action::RefreshShellSnapshot);
        }
    });
}

fn notifications(ui: &mut egui::Ui, props: &SettingsProps<'_>, actions: &mut Vec<Action>) {
    heading(ui, "Notifications");
    let mut on = props.settings.notifications;
    if ui
        .checkbox(&mut on, "Notify me when agent-rs is in the background")
        .changed()
    {
        actions.push(Action::SetNotifications(on));
    }
    hint(
        ui,
        "Shows a system notification when a reply finishes or a command needs your \
         approval, and asks for attention in the Dock or taskbar.",
    );
}

fn shortcuts(ui: &mut egui::Ui) {
    heading(ui, "Keyboard shortcuts");
    ui.add_space(4.0);
    egui::Grid::new("shortcuts")
        .num_columns(2)
        .spacing(vec2(24.0, 8.0))
        .show(ui, |ui| {
            for (what, keys) in shortcut_list() {
                ui.label(what);
                ui.label(RichText::new(keys).monospace());
                ui.end_row();
            }
        });
}

/// Every keyboard shortcut in the app, for display.
fn shortcut_list() -> Vec<(&'static str, String)> {
    vec![
        ("New chat", shortcut("N")),
        ("Search chats", shortcut("K")),
        ("Find in chat", shortcut("F")),
        ("Settings", shortcut(",")),
        ("Larger text", shortcut("=")),
        ("Smaller text", shortcut("-")),
        ("Reset text size", shortcut("0")),
        ("Send message", "Enter".into()),
        ("New line in message", "Shift+Enter".into()),
        ("Previous or next sent message", "↑ / ↓".into()),
        ("Use the suggested message", "Tab".into()),
        ("Stop the reply", "Esc".into()),
        ("Approve command", shortcut("Enter")),
        ("Deny command", "Esc".into()),
        ("Clear search", "Esc".into()),
    ]
}

/// `key` with the platform's command modifier, as shown in menus.
fn shortcut(key: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("⌘{key}")
    } else {
        format!("Ctrl+{key}")
    }
}

fn about(ui: &mut egui::Ui, props: &SettingsProps<'_>, actions: &mut Vec<Action>) {
    heading(ui, "agent-rs");
    hint(ui, &format!("Version {}", env!("CARGO_PKG_VERSION")));
    ui.add_space(14.0);
    heading(ui, "Chats");
    match props.chats_dir {
        Some(dir) => {
            ui.label("Chats are saved on this computer, in:");
            ui.label(RichText::new(dir.display().to_string()).monospace());
            let label = if cfg!(target_os = "macos") {
                "Show in Finder"
            } else {
                "Open folder"
            };
            if ui.button(label).clicked() {
                actions.push(Action::RevealChatsFolder);
            }
        }
        None => hint(ui, "No data folder was found, so chats aren't saved."),
    }
    ui.add_space(14.0);
    heading(ui, "Logs");
    match props.logs_dir {
        Some(dir) => {
            ui.label("Errors and crash reports are written to:");
            ui.label(RichText::new(dir.display().to_string()).monospace());
            if ui.button("Open logs folder").clicked() {
                actions.push(Action::RevealLogsFolder);
            }
        }
        None => hint(ui, "No config folder was found, so logs aren't saved."),
    }
}

/// An error message with an OK button.
pub fn show_alert(ctx: &egui::Context, alert: &Alert) -> Option<Action> {
    let mut action = None;
    let style = ctx.style_of(ctx.theme());
    let frame = egui::Frame::window(&style)
        .inner_margin(Margin::same(24))
        .corner_radius(CornerRadius::same(16));
    let response = egui::Modal::new(egui::Id::unique("settings-alert"))
        .frame(frame)
        .show(ctx, |ui| {
            ui.set_width(380.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.label(RichText::new(&alert.title).size(18.0).strong());
            ui.add_space(12.0);
            ui.label(&alert.message);
            ui.add_space(24.0);
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), 34.0),
                Layout::right_to_left(Align::Center),
                |ui| {
                    let ok = theme::primary_button(ui, "OK").min_size(vec2(80.0, 34.0));
                    if ui.add(ok).clicked() {
                        action = Some(Action::CloseAlert);
                    }
                },
            );
        });
    if action.is_none() && response.should_close() {
        action = Some(Action::CloseAlert);
    }
    action
}
