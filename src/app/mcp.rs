//! MCP servers in the app: their events, reloading, adding, editing and
//! removing them, signing in, the config file, and naming MCP tool calls as
//! they arrive.

use std::path::Path;

use super::AgentApp;
use super::mcp_form::{AuthChoice, McpDialog, McpForm};
use super::settings_ui::Section;
use crate::conversation::{ToolKind, ToolRun, ToolState};
use crate::fs_util::write_private;
use crate::logging;
use crate::mcp::edit::{self, ServerEntry};
use crate::mcp::{McpEvent, ServerStatus, config};

impl AgentApp {
    pub(super) fn on_mcp_event(&mut self, event: McpEvent) {
        if let Some((call_id, output)) = self.backend.mcp_mut().apply(event) {
            self.on_mcp_tool_finished(&call_id, output);
        }
        self.settle_mcp_dialog();
    }

    /// Stops every MCP server and starts the ones in the config file again.
    pub(super) fn reload_mcp(&mut self) {
        self.backend.mcp_mut().reload();
    }

    /// Shows a waiting MCP call's server and tool, or marks it invalid if no
    /// connected server has that tool. Other calls pass through unchanged.
    pub(super) fn check_mcp_call(&self, mut run: ToolRun) -> ToolRun {
        if run.kind != ToolKind::Mcp || run.state != ToolState::Pending {
            return run;
        }
        match self.backend.mcp().tool(&run.name) {
            Some(tool) => run.command = format!("{} › {}", tool.server, tool.def.name),
            None => {
                let error = format!(
                    "Unknown tool `{}`: no connected MCP server offers it.",
                    run.name
                );
                run.command = run.name.clone();
                run.state = ToolState::Invalid;
                run.output = error.clone();
                run.result = Some(error);
            }
        }
        run
    }

    /// Opens the MCP config file in the default app, creating it first if needed.
    pub(super) fn open_mcp_config(&mut self) {
        let Some(path) = config::path() else {
            return self.mcp_alert("No config folder was found on this computer.".into());
        };
        if !path.exists()
            && let Err(e) = write_private(&path, config::TEMPLATE.as_bytes())
        {
            return self.mcp_alert(e);
        }
        if let Err(e) = open(&path, false) {
            self.mcp_alert(format!("{}: {e}", path.display()));
        }
    }

    /// Shows the MCP config file in Finder or Explorer (its folder elsewhere).
    pub(super) fn reveal_mcp_config(&mut self) {
        let Some(path) = config::path() else {
            return;
        };
        let shown = match path.parent() {
            Some(dir) if !path.exists() => {
                std::fs::create_dir_all(dir).and_then(|()| open(dir, false))
            }
            _ => open(&path, true),
        };
        if let Err(e) = shown {
            self.mcp_alert(format!("{}: {e}", path.display()));
        }
    }

    fn mcp_alert(&mut self, message: String) {
        self.alert("Couldn't open the MCP config", message);
    }

    fn alert(&mut self, title: &str, message: String) {
        self.settings_ui.alert = Some(super::settings_ui::Alert {
            title: title.into(),
            message,
        });
    }

    pub(super) fn open_mcp_settings(&mut self) {
        self.set_settings_open(true);
        self.settings_ui.section = Section::Mcp;
    }

    pub(super) fn add_mcp_server(&mut self) {
        self.settings_ui.mcp_dialog = Some(McpDialog::Form(Box::new(McpForm::add())));
    }

    /// Opens the edit dialog with the server's entry as written in the file.
    pub(super) fn edit_mcp_server(&mut self, name: &str) {
        let Some(path) = self.backend.mcp().config_path().map(Path::to_path_buf) else {
            return;
        };
        let entry = edit::read(&path).map(|root| edit::entry(&root, name));
        match entry {
            Ok(Some(fields)) => {
                let signed_in = self.backend.mcp().server(name).is_some_and(|s| s.signed_in);
                let form = McpForm::edit(name, &fields, signed_in);
                self.settings_ui.mcp_dialog = Some(McpDialog::Form(Box::new(form)));
            }
            Ok(None) => self.alert(
                "Couldn't edit the server",
                format!("“{name}” is no longer in the config file."),
            ),
            Err(e) => self.alert("Couldn't edit the server", e),
        }
    }

    /// Saves the add or edit dialog, then connects. A remote server that
    /// signs in with OAuth starts signing in as soon as it asks.
    pub(super) fn save_mcp_server(&mut self) {
        let Some(McpDialog::Form(form)) = &mut self.settings_ui.mcp_dialog else {
            return;
        };
        let Some(path) = self.backend.mcp().config_path().map(Path::to_path_buf) else {
            form.errors.save = Some("No config folder was found on this computer.".into());
            return;
        };
        let mcp = self.backend.mcp();
        let taken = |name: &str| mcp.server(name).is_some();
        let Some((name, entry)) = form.validate(&taken) else {
            return;
        };
        let original = form.original.clone();
        let saved = edit::update(&path, |root| {
            edit::upsert(root, original.as_deref(), &name, &entry)
        });
        if let Err(e) = saved {
            form.errors.save = Some(e);
            return;
        }
        let sign_in = matches!(entry, ServerEntry::Remote(_)) && form.auth == AuthChoice::OAuth;
        let mcp = self.backend.mcp_mut();
        if let Some(original) = original.filter(|original| *original != name)
            && let Err(e) = mcp.auth().rename(&original, &name)
        {
            logging::error!("Could not save MCP sign-ins: {e}");
        }
        let signed_in = mcp.server(&name).is_some_and(|s| s.signed_in);
        if sign_in && !signed_in {
            mcp.sign_in_when_asked(&name);
        }
        mcp.sync();
        if let Some(error) = mcp.config_error() {
            let error = error.to_owned();
            self.alert("The MCP config file has a problem", error);
        }
        let mcp = self.backend.mcp_mut();
        let needs_sign_in = mcp
            .server(&name)
            .is_some_and(|s| s.status == ServerStatus::NeedsSignIn);
        if sign_in && !signed_in && needs_sign_in {
            // Unchanged, so not restarted: it already asked.
            mcp.sign_in(&name);
        }
        self.settings_ui.mcp_dialog = Some(McpDialog::Connecting { server: name });
    }

    /// Closes the MCP dialog; one waiting on a sign-in stops waiting.
    pub(super) fn close_mcp_dialog(&mut self) {
        if let Some(McpDialog::Connecting { server }) = self.settings_ui.mcp_dialog.take()
            && self
                .backend
                .mcp()
                .server(&server)
                .is_some_and(|s| s.status == ServerStatus::SigningIn)
        {
            self.backend.mcp_mut().cancel_sign_in(&server);
        }
    }

    pub(super) fn ask_remove_mcp_server(&mut self, server: String) {
        self.settings_ui.mcp_dialog = Some(McpDialog::Remove { server });
    }

    /// Removes a server from the config file and forgets its sign-in.
    pub(super) fn remove_mcp_server(&mut self, name: &str) {
        self.settings_ui.mcp_dialog = None;
        if let Err(e) = self.change_mcp_config(|root| edit::remove(root, name)) {
            return self.alert("Couldn't remove the server", e);
        }
        if let Err(e) = self.backend.mcp().auth().forget(name) {
            logging::error!("Could not save MCP sign-ins: {e}");
        }
    }

    pub(super) fn set_mcp_server_enabled(&mut self, name: &str, on: bool) {
        if let Err(e) = self.change_mcp_config(|root| edit::set_disabled(root, name, !on)) {
            self.alert("Couldn't change the server", e);
        }
    }

    pub(super) fn sign_in_mcp_server(&mut self, server: String) {
        self.backend.mcp_mut().sign_in(&server);
        self.settings_ui.mcp_dialog = Some(McpDialog::Connecting { server });
    }

    pub(super) fn sign_out_mcp_server(&mut self, name: &str) {
        if let Err(e) = self.backend.mcp_mut().sign_out(name) {
            self.alert("Couldn't sign out", e);
        }
    }

    /// Changes the config file, then applies it to the running servers.
    fn change_mcp_config(
        &mut self,
        change: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>) -> Result<(), String>,
    ) -> Result<(), String> {
        let path = self
            .backend
            .mcp()
            .config_path()
            .map(Path::to_path_buf)
            .ok_or("No config folder was found on this computer.")?;
        edit::update(&path, change)?;
        self.backend.mcp_mut().sync();
        match self.backend.mcp().config_error() {
            Some(error) => Err(error.to_owned()),
            None => Ok(()),
        }
    }

    /// Closes the waiting dialog once its server is connected.
    pub(super) fn settle_mcp_dialog(&mut self) {
        if let Some(McpDialog::Connecting { server }) = &self.settings_ui.mcp_dialog {
            let connected = self.backend.mcp().server(server).is_none_or(|s| {
                matches!(s.status, ServerStatus::Connected | ServerStatus::Disabled)
            });
            if connected {
                self.settings_ui.mcp_dialog = None;
            }
        }
    }
}

/// Opens `path` with the system's default app; `select` shows it selected
/// in its folder instead (on macOS and Windows).
pub(super) fn open(path: &Path, select: bool) -> std::io::Result<()> {
    let mut command = if cfg!(target_os = "macos") {
        let mut command = std::process::Command::new("open");
        if select {
            command.arg("-R");
        }
        command.arg(path);
        command
    } else if cfg!(windows) {
        let mut command = std::process::Command::new("explorer");
        if select {
            let mut arg = std::ffi::OsString::from("/select,");
            arg.push(path);
            command.arg(arg);
        } else {
            command.arg(path);
        }
        command
    } else {
        let target = match path.parent() {
            Some(dir) if select => dir,
            _ => path,
        };
        let mut command = std::process::Command::new("xdg-open");
        command.arg(target);
        command
    };
    let mut child = command.spawn()?;
    // Reap it once it exits.
    std::thread::spawn(move || child.wait());
    Ok(())
}
