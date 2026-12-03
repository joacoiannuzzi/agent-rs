//! MCP (Model Context Protocol) servers the user connects in
//! `<config dir>/agent-rs/mcp.json`. Local servers run as child processes
//! over stdio; remote ones are reached over HTTP, signing in with OAuth when
//! they ask. All are started at launch (and on reload); their tools are
//! offered to the model as functions named `mcp__<server>__<tool>`.
//!
//! `McpManager` lives on the UI thread inside `Backend`. Starting servers,
//! signing in and calling tools run on the tokio runtime and report back as
//! `McpEvent`s.

pub mod auth;
pub mod client;
pub mod config;
mod connect;
pub mod edit;
mod http;
mod manager;
#[cfg(test)]
mod mock;
mod names;
pub mod oauth;
mod output;
mod server;
mod shared;
mod signin;
#[cfg(test)]
mod tests;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use self::client::{Connection, ToolDef};
pub use self::manager::{McpManager, parse_arguments};
pub use self::names::PREFIX;
use self::oauth::Challenge;
pub use self::output::McpOutput;
pub use self::server::{McpTool, Server, ServerStatus};
pub use self::shared::SharedTools;

/// How long a server has to start and answer `initialize`.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a server has to list its tools.
const LIST_TIMEOUT: Duration = Duration::from_secs(30);
/// How long one tool call may take.
const CALL_TIMEOUT: Duration = Duration::from_secs(300);
/// How long quitting waits for remote sessions to end.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);

/// Delivers events to the UI thread.
pub type Notify = Arc<dyn Fn(McpEvent) + Send + Sync>;
/// Opens a sign-in page in the browser.
pub type OpenUrl = Arc<dyn Fn(&str) + Send + Sync>;
/// Work that ends a remote session, for quitting.
pub type Shutdown = Pin<Box<dyn Future<Output = ()> + Send>>;

/// Something that happened on the runtime. Events from servers carry the
/// generation they were started in; restarting a server makes older ones stale.
pub enum McpEvent {
    Started {
        generation: u64,
        server: String,
        result: Result<(Arc<Connection>, Vec<ToolDef>), StartError>,
    },
    /// The server says its tools changed.
    ToolsChanged {
        generation: u64,
        server: String,
    },
    ToolsListed {
        generation: u64,
        server: String,
        result: Result<Vec<ToolDef>, String>,
    },
    /// The server exited or its connection broke.
    Closed {
        generation: u64,
        server: String,
        reason: String,
    },
    CallFinished {
        call_id: String,
        output: McpOutput,
    },
    /// A sign-in opened this page in the browser.
    SignInUrl {
        attempt: u64,
        server: String,
        url: String,
    },
    SignInFinished {
        attempt: u64,
        server: String,
        result: Result<(), String>,
    },
}

/// Why a server didn't start.
#[derive(Debug)]
pub enum StartError {
    Failed(String),
    /// A remote server wants the user to sign in first.
    SignIn(Challenge),
}
