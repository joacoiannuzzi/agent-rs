//! The MCP servers page of the settings window: each server's status, and
//! buttons to edit the config file and reload it.

use eframe::egui::{self, Color32, CornerRadius, Margin, RichText};

use crate::app::action::Action;
use crate::app::{theme, workspace};
use crate::mcp::{McpManager, Server, ServerStatus, config};

const CONNECTED: Color32 = Color32::from_rgb(110, 170, 110);

/// An example entry, shown while no servers are configured.
const EXAMPLE: &str = r#"{
  "mcpServers": {
    "filesystem": {
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-filesystem", "/path/to/folder"]
    }
  }
}"#;

pub fn show(ui: &mut egui::Ui, mcp: &McpManager, actions: &mut Vec<Action>) {
    let muted = theme::muted(ui.visuals());
    ui.label(RichText::new("MCP servers").size(15.0).strong());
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
    if mcp.servers().is_empty() {
        if mcp.config_error().is_none() {
            ui.label("No servers yet. Add them to the config file, for example:");
            ui.add(
                egui::Label::new(RichText::new(EXAMPLE).monospace().size(12.0)).selectable(true),
            );
        }
    } else {
        for server in mcp.servers() {
            server_row(ui, server);
        }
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
    if let Some(path) = config::path() {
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
             entries. Add \"disabled\": true to keep a server without starting it. \
             Only servers started with a \"command\" are supported.",
        )
        .small()
        .color(muted),
    );
}

/// A server's name and status, with its tools or its error.
fn server_row(ui: &mut egui::Ui, server: &Server) {
    let visuals = ui.visuals().clone();
    let muted = theme::muted(&visuals);
    egui::Frame::new()
        .fill(theme::surface(&visuals))
        .stroke(theme::border(&visuals))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(&server.name).strong());
                match &server.status {
                    ServerStatus::Starting => {
                        ui.spinner();
                        ui.label(RichText::new("Starting…").small().color(muted));
                    }
                    ServerStatus::Connected => {
                        let text = match server.tools.len() {
                            1 => "Connected · 1 tool".to_owned(),
                            n => format!("Connected · {n} tools"),
                        };
                        ui.label(RichText::new(text).small().color(CONNECTED));
                    }
                    ServerStatus::Failed(_) => {
                        ui.label(
                            RichText::new("Failed")
                                .small()
                                .color(visuals.error_fg_color),
                        );
                    }
                    ServerStatus::Disabled => {
                        ui.label(RichText::new("Disabled").small().color(muted));
                    }
                }
            });
            match &server.status {
                ServerStatus::Failed(error) => {
                    ui.add(
                        egui::Label::new(RichText::new(error).small().monospace())
                            .selectable(true)
                            .wrap(),
                    );
                }
                ServerStatus::Connected if !server.tools.is_empty() => {
                    egui::CollapsingHeader::new(RichText::new("Tools").small().color(muted))
                        .id_salt(("mcp-tools", &server.name))
                        .default_open(false)
                        .show(ui, |ui| {
                            for tool in &server.tools {
                                let mut name = RichText::new(&tool.def.name).monospace();
                                if tool.def.read_only {
                                    name = name.strong();
                                }
                                let label = ui.label(name);
                                let mut hover = tool.def.description.clone();
                                if tool.def.read_only {
                                    hover.push_str("\n\nRead-only: runs without asking.");
                                }
                                if !hover.trim().is_empty() {
                                    label.on_hover_text(hover.trim());
                                }
                            }
                        });
                }
                _ => {}
            }
        });
    ui.add_space(4.0);
}
