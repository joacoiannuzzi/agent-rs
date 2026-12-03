//! MCP servers in the app: their events, reloading, the config file, and
//! naming MCP tool calls as they arrive.

use std::path::Path;

use super::AgentApp;
use crate::conversation::{ToolKind, ToolRun, ToolState};
use crate::fs_util::write_private;
use crate::mcp::{McpEvent, config};

impl AgentApp {
    pub(super) fn on_mcp_event(&mut self, event: McpEvent) {
        if let Some((call_id, output)) = self.backend.mcp_mut().apply(event) {
            self.on_mcp_tool_finished(&call_id, output);
        }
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
        self.settings_ui.alert = Some(super::settings_ui::Alert {
            title: "Couldn't open the MCP config".into(),
            message,
        });
    }
}

/// Opens `path` with the system's default app; `select` shows it selected
/// in its folder instead (on macOS and Windows).
fn open(path: &Path, select: bool) -> std::io::Result<()> {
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
