//! The MCP servers page of the settings window: a card per server with its
//! status, tools and actions, a button to add one, and the config file.

use eframe::egui::{self, Align, Color32, CornerRadius, Layout, Margin, RichText};

use crate::app::action::Action;
use crate::app::theme::{self, Icon};
use crate::app::workspace;
use crate::mcp::{McpManager, Server, ServerStatus};

pub const CONNECTED: Color32 = Color32::from_rgb(96, 168, 104);
pub const WAITING: Color32 = Color32::from_rgb(214, 150, 50);

pub fn show(ui: &mut egui::Ui, mcp: &McpManager, actions: &mut Vec<Action>) {
    let muted = theme::muted(ui.visuals());
    ui.horizontal(|ui| {
        ui.label(RichText::new("MCP servers").size(15.0).strong());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let add = theme::primary_button(ui, "Add server").min_size(egui::vec2(0.0, 28.0));
            if ui.add(add).clicked() {
                actions.push(Action::AddMcpServer);
            }
        });
    });
    ui.label(
        RichText::new(
            "Servers add tools the model can call. Calls wait for your approval like \
             commands, unless the server marks a tool as read-only.",
        )
        .small()
        .color(muted),
    );
    ui.add_space(6.0);

    if let Some(error) = mcp.config_error() {
        ui.add(
            egui::Label::new(RichText::new(error).color(ui.visuals().error_fg_color))
                .selectable(true)
                .wrap(),
        );
        ui.add_space(6.0);
    }
    if mcp.servers().is_empty() && mcp.config_error().is_none() {
        empty(ui);
    }
    for server in mcp.servers() {
        card(ui, server, actions);
    }
    ui.add_space(10.0);

    ui.horizontal(|ui| {
        if ui.button("Edit config file").clicked() {
            actions.push(Action::OpenMcpConfig);
        }
        if ui.button(workspace::reveal_label()).clicked() {
            actions.push(Action::RevealMcpConfig);
        }
        if ui
            .button("Reload")
            .on_hover_text("Stop every server and start the ones in the config file again.")
            .clicked()
        {
            actions.push(Action::ReloadMcp);
        }
    });
    if let Some(path) = mcp.config_path() {
        ui.label(
            RichText::new(path.display().to_string())
                .small()
                .monospace()
                .color(muted),
        );
    }
    ui.label(
        RichText::new(
            "Uses the same \"mcpServers\" format as other apps, so you can paste their \
             entries. Sign-ins are kept apart from it, in mcp-auth.json next to it.",
        )
        .small()
        .color(muted),
    );
}

fn empty(ui: &mut egui::Ui) {
    let muted = theme::muted(ui.visuals());
    egui::Frame::new()
        .stroke(theme::border(ui.visuals()))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(14, 14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("No servers yet").strong());
            ui.label(
                RichText::new(
                    "Add a remote server by its URL (signing in if it asks), or a local one \
                     by the command that starts it.",
                )
                .small()
                .color(muted),
            );
        });
}

/// What a status looks like.
fn status_chip(server: &Server, visuals: &egui::Visuals) -> (String, Color32) {
    let muted = theme::muted(visuals);
    match &server.status {
        ServerStatus::Starting => ("Starting…".into(), muted),
        ServerStatus::Connected => {
            let text = match server.tools.len() {
                1 => "Connected · 1 tool".to_owned(),
                n => format!("Connected · {n} tools"),
            };
            (text, CONNECTED)
        }
        ServerStatus::NeedsSignIn => ("Needs sign-in".into(), WAITING),
        ServerStatus::SigningIn => ("Signing in…".into(), WAITING),
        ServerStatus::Failed(_) => ("Failed".into(), visuals.error_fg_color),
        ServerStatus::Disabled => ("Off".into(), muted),
    }
}

/// A server's name, kind, location and status, its actions, and its tools or error.
fn card(ui: &mut egui::Ui, server: &Server, actions: &mut Vec<Action>) {
    let visuals = ui.visuals().clone();
    let muted = theme::muted(&visuals);
    let name = &server.name;
    egui::Frame::new()
        .fill(theme::surface(&visuals))
        .stroke(theme::border(&visuals))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.horizontal(|ui| {
                ui.label(RichText::new(name).strong());
                let kind = if server.config.remote {
                    "Remote"
                } else {
                    "Local"
                };
                theme::chip(ui, kind, muted);
                let (text, color) = status_chip(server, &visuals);
                if server.status == ServerStatus::Starting
                    || server.status == ServerStatus::SigningIn
                {
                    ui.add(egui::Spinner::new().size(12.0));
                }
                theme::chip(ui, &text, color);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let dots =
                        theme::icon_button(ui, Icon::Dots, 26.0).on_hover_text("More options");
                    theme::popup_above(
                        &dots,
                        egui::Popup::menu(&dots).align(egui::RectAlign::BOTTOM_END),
                        |ui| menu(ui, server, actions),
                    );
                    let mut on = server.status != ServerStatus::Disabled;
                    let hover = if on { "Turn off" } else { "Turn on" };
                    if theme::toggle_switch(ui, &mut on)
                        .on_hover_text(hover)
                        .changed()
                    {
                        actions.push(Action::SetMcpServerEnabled(name.clone(), on));
                    }
                });
            });
            ui.add(
                egui::Label::new(
                    RichText::new(&server.config.location)
                        .small()
                        .monospace()
                        .color(muted),
                )
                .truncate(),
            )
            .on_hover_text(&server.config.location);

            match &server.status {
                ServerStatus::Failed(error) => {
                    ui.add(
                        egui::Label::new(
                            RichText::new(error)
                                .small()
                                .monospace()
                                .color(visuals.error_fg_color),
                        )
                        .selectable(true)
                        .wrap(),
                    );
                    if ui.small_button("Reconnect").clicked() {
                        actions.push(Action::ReconnectMcpServer(name.clone()));
                    }
                }
                ServerStatus::NeedsSignIn => {
                    let note = server
                        .sign_in_error
                        .as_deref()
                        .unwrap_or("The server wants you to sign in before it offers its tools.");
                    let color = if server.sign_in_error.is_some() {
                        visuals.error_fg_color
                    } else {
                        muted
                    };
                    ui.add(egui::Label::new(RichText::new(note).small().color(color)).wrap());
                    let button = theme::primary_button(ui, "Sign in");
                    if ui.add(button).clicked() {
                        actions.push(Action::SignInMcpServer(name.clone()));
                    }
                }
                ServerStatus::SigningIn => {
                    ui.label(
                        RichText::new("Finish signing in in your browser.")
                            .small()
                            .color(muted),
                    );
                    ui.horizontal(|ui| {
                        if let Some(url) = &server.sign_in_url
                            && ui.small_button("Open the page again").clicked()
                        {
                            actions.push(Action::OpenUrl(url.clone()));
                        }
                        if ui.small_button("Cancel").clicked() {
                            actions.push(Action::CancelMcpSignIn(name.clone()));
                        }
                    });
                }
                ServerStatus::Connected if !server.tools.is_empty() => tools(ui, server),
                _ => {}
            }
        });
    ui.add_space(4.0);
}

fn menu(ui: &mut egui::Ui, server: &Server, actions: &mut Vec<Action>) {
    ui.set_min_width(170.0);
    let name = &server.name;
    if theme::menu_item(ui, Some(Icon::Pencil), "Edit", false).clicked() {
        actions.push(Action::EditMcpServer(name.clone()));
    }
    if server.status != ServerStatus::Disabled
        && theme::menu_item(ui, None, "Reconnect", false).clicked()
    {
        actions.push(Action::ReconnectMcpServer(name.clone()));
    }
    if server.uses_oauth() {
        if server.signed_in {
            if theme::menu_item(ui, None, "Sign out", false).clicked() {
                actions.push(Action::SignOutMcpServer(name.clone()));
            }
        } else if server.status != ServerStatus::Disabled
            && server.status != ServerStatus::SigningIn
            && theme::menu_item(ui, None, "Sign in", false).clicked()
        {
            actions.push(Action::SignInMcpServer(name.clone()));
        }
    }
    if theme::menu_item(ui, Some(Icon::Trash), "Remove", false).clicked() {
        actions.push(Action::AskRemoveMcpServer(name.clone()));
    }
}

fn tools(ui: &mut egui::Ui, server: &Server) {
    let muted = theme::muted(ui.visuals());
    egui::CollapsingHeader::new(RichText::new("Tools").small().color(muted))
        .id_salt(("mcp-tools", &server.name))
        .default_open(false)
        .show(ui, |ui| {
            for tool in &server.tools {
                ui.horizontal(|ui| {
                    let label = ui.label(RichText::new(&tool.def.name).monospace());
                    if tool.def.read_only {
                        theme::chip(ui, "read-only", muted);
                    }
                    let mut hover = tool.def.description.clone();
                    if tool.def.read_only {
                        hover.push_str("\n\nRead-only: runs without asking.");
                    }
                    if !hover.trim().is_empty() {
                        label.on_hover_text(hover.trim());
                    }
                });
            }
        });
}
