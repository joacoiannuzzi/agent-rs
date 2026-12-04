//! Applying what happened on the runtime: servers starting, closing and
//! changing their tools, sign-ins finishing, calls coming back.

use std::sync::Arc;

use super::McpManager;
use super::tools::tools_of;
use crate::logging;
use crate::mcp::client::{Connection, ToolDef};
use crate::mcp::server::{Server, ServerStatus};
use crate::mcp::{LIST_TIMEOUT, McpEvent, McpOutput, StartError};

impl McpManager {
    /// Applies an event. A finished call comes back to be shown and answered.
    pub fn apply(&mut self, event: McpEvent) -> Option<(String, McpOutput)> {
        match event {
            McpEvent::CallFinished { call_id, output } => return Some((call_id, output)),
            McpEvent::Started {
                generation,
                server,
                result,
            } => self.on_started(generation, &server, result),
            McpEvent::ToolsChanged { generation, server } => {
                if self.current(&server, generation).is_some() {
                    self.relist(&server);
                }
            }
            McpEvent::ToolsListed {
                generation,
                server,
                result,
            } => match result {
                Ok(tools) => {
                    if let Some(entry) = self
                        .current(&server, generation)
                        .filter(|s| s.status == ServerStatus::Connected)
                    {
                        entry.tools = tools_of(&server, tools);
                        self.name_tools();
                    }
                }
                // The old list stays.
                Err(e) => logging::warn!("Could not list the tools of MCP server {server}: {e}"),
            },
            McpEvent::Closed {
                generation,
                server,
                reason,
            } => {
                let signed_in = self.signed_in(&server);
                if let Some(entry) = self
                    .current(&server, generation)
                    .filter(|s| s.status == ServerStatus::Connected)
                {
                    let challenge = entry
                        .connection
                        .as_ref()
                        .and_then(|c| c.sign_in_challenge());
                    entry.status = match challenge {
                        Some(challenge) => {
                            entry.challenge = challenge;
                            ServerStatus::NeedsSignIn
                        }
                        None => {
                            logging::warn!("MCP server {server} disconnected: {reason}");
                            ServerStatus::Failed(reason)
                        }
                    };
                    entry.signed_in = signed_in;
                    entry.connection = None;
                    entry.tools.clear();
                    self.name_tools();
                }
            }
            McpEvent::SignInUrl {
                attempt,
                server,
                url,
            } => {
                if let Some(entry) = self.signing_in(&server, attempt) {
                    entry.sign_in_url = Some(url);
                }
            }
            McpEvent::SignInFinished {
                attempt,
                server,
                result,
            } => {
                let entry = self.signing_in(&server, attempt)?;
                entry.sign_in = None;
                entry.sign_in_url = None;
                match result {
                    Ok(()) => self.restart(&server),
                    Err(error) => {
                        logging::warn!("Sign-in to MCP server {server} failed: {error}");
                        entry.status = ServerStatus::NeedsSignIn;
                        entry.sign_in_error = Some(error);
                    }
                }
            }
        }
        None
    }

    fn on_started(
        &mut self,
        generation: u64,
        name: &str,
        result: Result<(Arc<Connection>, Vec<ToolDef>), StartError>,
    ) {
        let signed_in = self.signed_in(name);
        let Some(entry) = self.current(name, generation) else {
            // Started before a restart or reload: no longer wanted.
            if let Ok((connection, _)) = result {
                connection.close();
            }
            return;
        };
        entry.signed_in = signed_in;
        match result {
            Ok((connection, tools)) => {
                match (connection.closed(), connection.sign_in_challenge()) {
                    (Some(_), Some(challenge)) => {
                        entry.challenge = challenge;
                        entry.status = ServerStatus::NeedsSignIn;
                    }
                    (Some(reason), None) => {
                        logging::warn!("MCP server {name} closed while starting: {reason}");
                        entry.status = ServerStatus::Failed(reason);
                    }
                    (None, _) => {
                        entry.status = ServerStatus::Connected;
                        entry.connection = Some(connection);
                        entry.tools = tools_of(&entry.name, tools);
                        entry.sign_in_error = None;
                        self.auto_sign_in.remove(name);
                        self.name_tools();
                    }
                }
            }
            Err(StartError::SignIn(challenge)) => {
                entry.challenge = challenge;
                entry.status = ServerStatus::NeedsSignIn;
                if self.auto_sign_in.remove(name) {
                    self.sign_in(name);
                }
            }
            Err(StartError::Failed(error)) => {
                logging::warn!("MCP server {name} could not start: {error}");
                entry.status = ServerStatus::Failed(error);
                self.auto_sign_in.remove(name);
            }
        }
    }

    /// The server, if `generation` is its current start.
    fn current(&mut self, name: &str, generation: u64) -> Option<&mut Server> {
        self.server_mut(name).filter(|s| s.generation == generation)
    }

    /// The server, if `attempt` is its sign-in in progress.
    fn signing_in(&mut self, name: &str, attempt: u64) -> Option<&mut Server> {
        self.server_mut(name)
            .filter(|s| s.sign_in.as_ref().is_some_and(|t| t.attempt == attempt))
    }

    /// Lists a connected server's tools again, in the background.
    fn relist(&self, server: &str) {
        let Some(entry) = self.server(server) else {
            return;
        };
        let Some(connection) = entry.connection.clone() else {
            return;
        };
        let (generation, server, notify) =
            (entry.generation, server.to_owned(), self.notify.clone());
        self.rt.spawn(async move {
            let result = connection.list_tools(LIST_TIMEOUT).await;
            notify(McpEvent::ToolsListed {
                generation,
                server,
                result,
            });
        });
    }
}
