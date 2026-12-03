//! Dialogs over the MCP servers page: adding or editing a server, waiting
//! for it to connect (or for the user to sign in in the browser), and
//! confirming a removal.

use eframe::egui::{self, Align, Color32, CornerRadius, Layout, Margin, RichText, vec2};

use crate::app::action::Action;
use crate::app::mcp_form::{AuthChoice, Kind, McpDialog, McpForm};
use crate::app::theme;
use crate::mcp::{McpManager, ServerStatus};

const WIDTH: f32 = 440.0;

pub fn show(ctx: &egui::Context, dialog: &mut McpDialog, mcp: &McpManager) -> Vec<Action> {
    let mut actions = Vec::new();
    let style = ctx.style_of(ctx.theme());
    let frame = egui::Frame::window(&style)
        .inner_margin(Margin::same(24))
        .corner_radius(CornerRadius::same(16));
    let response = egui::Modal::new(egui::Id::unique("mcp-dialog"))
        .frame(frame)
        .show(ctx, |ui| {
            ui.set_width(WIDTH);
            match dialog {
                McpDialog::Form(form) => form_ui(ui, form, &mut actions),
                McpDialog::Connecting { server } => connecting(ui, server, mcp, &mut actions),
                McpDialog::Remove { server } => remove(ui, server, &mut actions),
            }
        });
    // Escape or a click outside the dialog.
    if actions.is_empty() && response.should_close() {
        actions.push(Action::CloseMcpDialog);
    }
    actions
}

fn title(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(18.0).strong());
    ui.add_space(12.0);
}

fn muted_text(ui: &mut egui::Ui, text: &str) {
    ui.add(
        egui::Label::new(
            RichText::new(text)
                .small()
                .color(theme::muted(ui.visuals())),
        )
        .wrap(),
    );
}

fn error_text(ui: &mut egui::Ui, error: &Option<String>) {
    if let Some(error) = error {
        let color = ui.visuals().error_fg_color;
        ui.add(egui::Label::new(RichText::new(error).small().color(color)).wrap());
    }
}

/// A labeled one-line text field.
fn field(ui: &mut egui::Ui, label: &str, text: &mut String, hint: &str, password: bool) {
    ui.label(RichText::new(label).small().strong());
    ui.add(
        egui::TextEdit::singleline(text)
            .hint_text(hint)
            .password(password)
            .desired_width(f32::INFINITY)
            .margin(Margin::symmetric(8, 6)),
    );
}

/// Two or three choices side by side.
fn segmented<T: PartialEq + Copy>(ui: &mut egui::Ui, value: &mut T, choices: &[(T, &str)]) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for (choice, label) in choices {
            let selected = *value == *choice;
            let p = theme::palette(ui.visuals());
            let text = RichText::new(*label).color(if selected { p.panel } else { p.text });
            let button = egui::Button::new(text)
                .fill(if selected { p.strong } else { p.row_hover })
                .corner_radius(CornerRadius::same(8))
                .min_size(vec2(70.0, 28.0));
            if ui.add(button).clicked() {
                *value = *choice;
            }
        }
    });
}

fn form_ui(ui: &mut egui::Ui, form: &mut McpForm, actions: &mut Vec<Action>) {
    let heading = match &form.original {
        Some(name) => format!("Edit “{name}”"),
        None => "Add MCP server".to_owned(),
    };
    title(ui, &heading);
    ui.spacing_mut().item_spacing.y = 6.0;
    segmented(
        ui,
        &mut form.kind,
        &[(Kind::Remote, "Remote"), (Kind::Local, "Local")],
    );
    muted_text(
        ui,
        match form.kind {
            Kind::Remote => "A server on the web, reached by its URL.",
            Kind::Local => "A program on this computer that agent-rs starts.",
        },
    );
    ui.add_space(4.0);
    field(ui, "Name", &mut form.name, "docs", false);
    error_text(ui, &form.errors.name);

    match form.kind {
        Kind::Remote => remote_fields(ui, form),
        Kind::Local => local_fields(ui, form),
    }
    error_text(ui, &form.errors.save);
    ui.add_space(16.0);
    let confirm = if form.original.is_some() {
        "Save"
    } else {
        "Add"
    };
    buttons(ui, confirm, None, |confirmed| {
        actions.push(if confirmed {
            Action::SaveMcpServer
        } else {
            Action::CloseMcpDialog
        });
    });
}

fn remote_fields(ui: &mut egui::Ui, form: &mut McpForm) {
    field(ui, "URL", &mut form.url, "https://example.com/mcp", false);
    error_text(ui, &form.errors.url);
    ui.add_space(4.0);
    ui.label(RichText::new("Authentication").small().strong());
    segmented(
        ui,
        &mut form.auth,
        &[
            (AuthChoice::OAuth, "Sign in"),
            (AuthChoice::ApiKey, "API key"),
            (AuthChoice::None, "None"),
        ],
    );
    match form.auth {
        AuthChoice::OAuth => {
            muted_text(
                ui,
                "You sign in in your browser when the server asks. Tokens are kept in \
                 mcp-auth.json, not in mcp.json.",
            );
            egui::CollapsingHeader::new(RichText::new("OAuth app (optional)").small())
                .id_salt("mcp-oauth-app")
                .open(Some(form.advanced))
                .show(ui, |ui| {
                    muted_text(
                        ui,
                        "Only needed when the server doesn't let apps register themselves.",
                    );
                    field(ui, "Client ID", &mut form.client_id, "", false);
                    field(ui, "Client secret", &mut form.client_secret, "", true);
                    field(ui, "Scopes", &mut form.scopes, "read write", false);
                })
                .header_response
                .clicked()
                .then(|| form.advanced = !form.advanced);
        }
        AuthChoice::ApiKey => {
            field(ui, "Header", &mut form.header_name, "Authorization", false);
            field(
                ui,
                "Value",
                &mut form.header_value,
                "Bearer ${MY_API_KEY}",
                false,
            );
            error_text(ui, &form.errors.header);
            muted_text(
                ui,
                "Write ${NAME} to read the key from an environment variable rather than \
                 saving it in mcp.json.",
            );
        }
        AuthChoice::None => muted_text(ui, "The server is open to anyone."),
    }
}

fn local_fields(ui: &mut egui::Ui, form: &mut McpForm) {
    field(ui, "Command", &mut form.command, "npx", false);
    error_text(ui, &form.errors.command);
    field(
        ui,
        "Arguments",
        &mut form.args,
        "-y @modelcontextprotocol/server-filesystem ~/Documents",
        false,
    );
    error_text(ui, &form.errors.args);
    muted_text(
        ui,
        "Separated by spaces; quote an argument that has spaces in it.",
    );
    ui.add_space(4.0);
    ui.label(RichText::new("Environment variables").small().strong());
    let mut removed = None;
    for (i, (key, value)) in form.env.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 40.0) / 2.0;
            ui.add(
                egui::TextEdit::singleline(key)
                    .hint_text("NAME")
                    .desired_width(width)
                    .margin(Margin::symmetric(8, 6)),
            );
            ui.add(
                egui::TextEdit::singleline(value)
                    .hint_text("value")
                    .desired_width(width)
                    .margin(Margin::symmetric(8, 6)),
            );
            if theme::icon_button(ui, theme::Icon::Trash, 26.0)
                .on_hover_text("Remove")
                .clicked()
            {
                removed = Some(i);
            }
        });
    }
    if let Some(i) = removed {
        form.env.remove(i);
    }
    if ui.small_button("Add variable").clicked() {
        form.env.push((String::new(), String::new()));
    }
    error_text(ui, &form.errors.env);
}

/// Waiting for a server just added or signed in to.
fn connecting(ui: &mut egui::Ui, name: &str, mcp: &McpManager, actions: &mut Vec<Action>) {
    let Some(server) = mcp.server(name) else {
        title(ui, name);
        muted_text(ui, "This server is no longer in the config file.");
        ui.add_space(16.0);
        close_button(ui, actions);
        return;
    };
    title(ui, name);
    match &server.status {
        ServerStatus::Starting | ServerStatus::Connected | ServerStatus::Disabled => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Connecting…");
            });
            ui.add_space(16.0);
            close_button(ui, actions);
        }
        ServerStatus::SigningIn => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.add(
                    egui::Label::new("Waiting for you to finish signing in in your browser…")
                        .wrap(),
                );
            });
            ui.add_space(6.0);
            if let Some(url) = &server.sign_in_url {
                muted_text(ui, "Didn't see a browser window?");
                if ui.link("Open the sign-in page again").clicked() {
                    actions.push(Action::OpenUrl(url.clone()));
                }
            }
            ui.add_space(16.0);
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), 34.0),
                Layout::right_to_left(Align::Center),
                |ui| {
                    if ui.add(plain_button("Cancel")).clicked() {
                        actions.push(Action::CancelMcpSignIn(name.to_owned()));
                        actions.push(Action::CloseMcpDialog);
                    }
                },
            );
        }
        ServerStatus::NeedsSignIn => {
            match &server.sign_in_error {
                Some(error) => {
                    ui.label("Signing in didn't work.");
                    error_text(ui, &Some(error.clone()));
                }
                None => {
                    ui.label("The server wants you to sign in.");
                }
            }
            ui.add_space(16.0);
            let again = if server.sign_in_error.is_some() {
                "Try again"
            } else {
                "Sign in"
            };
            buttons(ui, again, None, |confirmed| {
                actions.push(if confirmed {
                    Action::SignInMcpServer(name.to_owned())
                } else {
                    Action::CloseMcpDialog
                });
            });
        }
        ServerStatus::Failed(error) => {
            ui.label("Couldn't connect to the server.");
            ui.add(
                egui::Label::new(
                    RichText::new(error)
                        .small()
                        .monospace()
                        .color(ui.visuals().error_fg_color),
                )
                .selectable(true)
                .wrap(),
            );
            ui.add_space(16.0);
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), 34.0),
                Layout::right_to_left(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if ui.add(plain_button("Close")).clicked() {
                        actions.push(Action::CloseMcpDialog);
                    }
                    if ui.add(plain_button("Edit")).clicked() {
                        actions.push(Action::EditMcpServer(name.to_owned()));
                    }
                    if ui.add(plain_button("Retry")).clicked() {
                        actions.push(Action::ReconnectMcpServer(name.to_owned()));
                    }
                },
            );
        }
    }
}

fn remove(ui: &mut egui::Ui, name: &str, actions: &mut Vec<Action>) {
    title(ui, &format!("Remove “{name}”?"));
    ui.label("The server will be removed from mcp.json, and its sign-in forgotten.");
    ui.add_space(24.0);
    let danger = ui.visuals().error_fg_color.gamma_multiply(0.85);
    buttons(ui, "Remove", Some(danger), |confirmed| {
        actions.push(if confirmed {
            Action::RemoveMcpServer(name.to_owned())
        } else {
            Action::CloseMcpDialog
        });
    });
}

fn plain_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(text.to_owned())
        .corner_radius(CornerRadius::same(10))
        .min_size(vec2(80.0, 34.0))
}

fn close_button(ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), 34.0),
        Layout::right_to_left(Align::Center),
        |ui| {
            if ui.add(plain_button("Close")).clicked() {
                actions.push(Action::CloseMcpDialog);
            }
        },
    );
}

/// Cancel and a confirm button, right-aligned. `on_click(true)` means confirm.
fn buttons(
    ui: &mut egui::Ui,
    confirm: &str,
    fill: Option<Color32>,
    mut on_click: impl FnMut(bool),
) {
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), 34.0),
        Layout::right_to_left(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let button = match fill {
                Some(fill) => {
                    egui::Button::new(RichText::new(confirm).strong().color(Color32::WHITE))
                        .fill(fill)
                        .corner_radius(CornerRadius::same(10))
                }
                None => theme::primary_button(ui, confirm),
            }
            .min_size(vec2(80.0, 34.0));
            if ui.add(button).clicked() {
                on_click(true);
            }
            if ui.add(plain_button("Cancel")).clicked() {
                on_click(false);
            }
        },
    );
}
