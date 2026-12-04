//! Starting a server's connection: spawning or reaching it, the handshake,
//! and the hooks that report its notifications and closing.

use std::sync::Arc;

use super::auth::RemoteAuth;
use super::client::{Connection, Hooks, ToolDef};
use super::config::{HttpConfig, StdioConfig};
use super::{LIST_TIMEOUT, McpEvent, Notify, STARTUP_TIMEOUT, StartError};

/// Reports tool list changes and the server going away.
pub(super) fn hooks(notify: &Notify, generation: u64, server: &str) -> Hooks {
    let (on_change, on_close) = (notify.clone(), notify.clone());
    let (change_server, close_server) = (server.to_owned(), server.to_owned());
    Hooks {
        on_notification: Box::new(move |method, _| {
            if method == "notifications/tools/list_changed" {
                on_change(McpEvent::ToolsChanged {
                    generation,
                    server: change_server.clone(),
                });
            }
        }),
        on_close: Box::new(move |reason| {
            on_close(McpEvent::Closed {
                generation,
                server: close_server,
                reason,
            });
        }),
    }
}

/// Shakes hands with a server and lists its tools; closes it on failure.
async fn handshake(
    connection: Arc<Connection>,
) -> Result<(Arc<Connection>, Vec<ToolDef>), StartError> {
    let tools = async {
        connection.initialize(STARTUP_TIMEOUT).await?;
        connection.list_tools(LIST_TIMEOUT).await
    };
    match tools.await {
        Ok(tools) => Ok((connection, tools)),
        Err(error) => {
            let challenge = connection.sign_in_challenge();
            connection.close();
            Err(match challenge {
                Some(challenge) => StartError::SignIn(challenge),
                None => StartError::Failed(error),
            })
        }
    }
}

/// Starts a local server, shakes hands and lists its tools.
pub(super) async fn connect_stdio(
    config: &StdioConfig,
    hooks: Hooks,
) -> Result<(Arc<Connection>, Vec<ToolDef>), StartError> {
    // Servers start with the shell snapshot, so wait for it if it's coming.
    crate::tools::shell_env::ensure().await;
    let connection = Connection::spawn(config, hooks).map_err(StartError::Failed)?;
    handshake(Arc::new(connection)).await
}

/// Connects to a remote server, shakes hands and lists its tools.
pub(super) async fn connect_http(
    config: &HttpConfig,
    http: reqwest::Client,
    auth: RemoteAuth,
    hooks: Hooks,
) -> Result<(Arc<Connection>, Vec<ToolDef>), StartError> {
    let connection =
        Connection::http(config, http, Some(auth), hooks).map_err(StartError::Failed)?;
    handshake(Arc::new(connection)).await
}
