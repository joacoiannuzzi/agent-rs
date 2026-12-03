//! One configured server: where it is at, its tools and its sign-in.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};
use tokio::task::JoinHandle;

use super::client::{Connection, ToolDef};
#[cfg(test)]
use super::config::StdioConfig;
use super::config::{HttpConfig, ServerConfig, Transport};
#[cfg(test)]
use super::names::PREFIX;
use super::oauth::Challenge;

/// Where a server is at.
#[derive(Clone, Debug, PartialEq)]
pub enum ServerStatus {
    Starting,
    Connected,
    /// A remote server wants the user to sign in; it offers no tools until then.
    NeedsSignIn,
    /// Waiting for the user to finish signing in in the browser.
    SigningIn,
    Failed(String),
    /// `"disabled": true` in the config.
    Disabled,
}

/// A tool offered to the model.
#[derive(Clone, Debug, PartialEq)]
pub struct McpTool {
    /// The function name the model calls.
    pub function: String,
    pub server: String,
    pub def: ToolDef,
}

impl McpTool {
    /// The function definition the model sees.
    pub fn spec(&self) -> Value {
        let description = if self.def.description.is_empty() {
            format!("`{}` from the MCP server `{}`.", self.def.name, self.server)
        } else {
            self.def.description.clone()
        };
        json!({
            "type": "function",
            "name": self.function,
            "description": description,
            "strict": false,
            "parameters": self.def.input_schema,
        })
    }
}

/// A sign-in in progress.
pub(super) struct SignInTask {
    pub(super) attempt: u64,
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) handle: JoinHandle<()>,
}

impl SignInTask {
    pub(super) fn stop(self) {
        // The flag ends the blocking wait for the browser, which frees the port.
        self.cancel.store(true, Ordering::Relaxed);
        self.handle.abort();
    }
}

/// One configured server.
pub struct Server {
    pub name: String,
    pub status: ServerStatus,
    pub tools: Vec<McpTool>,
    pub config: ServerConfig,
    /// Has saved OAuth tokens.
    pub signed_in: bool,
    /// Why the last sign-in didn't work.
    pub sign_in_error: Option<String>,
    /// The page the sign-in in progress opened, to open again.
    pub sign_in_url: Option<String>,
    pub(super) connection: Option<Arc<Connection>>,
    pub(super) generation: u64,
    /// What the server said when it asked for sign-in.
    pub(super) challenge: Challenge,
    pub(super) sign_in: Option<SignInTask>,
}

#[cfg(test)]
impl Server {
    /// A local server in `status` with no tools, for UI tests elsewhere.
    pub fn for_test(name: &str, status: ServerStatus) -> Self {
        Self {
            name: name.into(),
            status,
            tools: Vec::new(),
            config: ServerConfig {
                name: name.into(),
                transport: Transport::Stdio(StdioConfig {
                    command: "true".into(),
                    ..StdioConfig::default()
                }),
                disabled: false,
                remote: false,
                location: "true".into(),
            },
            signed_in: false,
            sign_in_error: None,
            sign_in_url: None,
            connection: None,
            generation: 0,
            challenge: Challenge::default(),
            sign_in: None,
        }
    }

    /// Adds a tool called `name`, under its function name.
    pub fn with_tool(mut self, name: &str) -> Self {
        let function = format!("{PREFIX}{}__{name}", self.name);
        self.tools.push(McpTool {
            function,
            server: self.name.clone(),
            def: ToolDef {
                name: name.into(),
                description: String::new(),
                input_schema: serde_json::json!({"type": "object"}),
                read_only: false,
            },
        });
        self
    }
}

impl Server {
    /// Remote, without an API key of its own: OAuth sign-in applies.
    pub fn uses_oauth(&self) -> bool {
        matches!(&self.config.transport, Transport::Http(http) if !http.has_static_auth())
    }

    pub(super) fn http(&self) -> Option<&HttpConfig> {
        match &self.config.transport {
            Transport::Http(http) => Some(http),
            _ => None,
        }
    }

    pub(super) fn stop(&mut self) {
        if let Some(task) = self.sign_in.take() {
            task.stop();
        }
        self.sign_in_url = None;
        if let Some(connection) = self.connection.take() {
            connection.close();
        }
        self.tools.clear();
    }
}
