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
pub mod edit;
mod http;
#[cfg(test)]
mod mock;
mod names;
pub mod oauth;
mod output;
mod shared;
mod signin;

use std::collections::HashSet;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::runtime::Handle;
use tokio::task::JoinHandle;

use self::auth::{AuthStore, RemoteAuth};
use self::client::{Connection, Hooks, ToolDef};
use self::config::{HttpConfig, ServerConfig, StdioConfig, Transport};
pub use self::names::PREFIX;
use self::oauth::Challenge;
pub use self::output::McpOutput;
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
struct SignInTask {
    attempt: u64,
    cancel: Arc<AtomicBool>,
    handle: JoinHandle<()>,
}

impl SignInTask {
    fn stop(self) {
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
    connection: Option<Arc<Connection>>,
    generation: u64,
    /// What the server said when it asked for sign-in.
    challenge: Challenge,
    sign_in: Option<SignInTask>,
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

    fn http(&self) -> Option<&HttpConfig> {
        match &self.config.transport {
            Transport::Http(http) => Some(http),
            _ => None,
        }
    }

    fn stop(&mut self) {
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

/// The configured servers, their connections and tools.
pub struct McpManager {
    rt: Handle,
    notify: Notify,
    open_url: OpenUrl,
    http: reqwest::Client,
    auth: Arc<AuthStore>,
    /// `mcp.json`; `None` when the OS has no config directory.
    config_path: Option<PathBuf>,
    /// Counts server starts and sign-ins, so events can tell which they belong to.
    next_generation: u64,
    servers: Vec<Server>,
    /// The config file couldn't be read.
    config_error: Option<String>,
    /// Servers to sign in to as soon as they ask (just added in settings).
    auto_sign_in: HashSet<String>,
}

impl McpManager {
    /// No servers until `reload`. Sign-ins are read from `mcp-auth.json`.
    pub fn new(rt: Handle, notify: Notify, http: reqwest::Client) -> Self {
        Self::with(
            rt,
            notify,
            http,
            Arc::new(AuthStore::load()),
            config::path(),
            Arc::new(|url| {
                let _ = webbrowser::open(url);
            }),
        )
    }

    /// A manager with its own config file, sign-in store and browser.
    pub fn with(
        rt: Handle,
        notify: Notify,
        http: reqwest::Client,
        auth: Arc<AuthStore>,
        config_path: Option<PathBuf>,
        open_url: OpenUrl,
    ) -> Self {
        Self {
            rt,
            notify,
            open_url,
            http,
            auth,
            config_path,
            next_generation: 0,
            servers: Vec::new(),
            config_error: None,
            auto_sign_in: HashSet::new(),
        }
    }

    pub fn servers(&self) -> &[Server] {
        &self.servers
    }

    pub fn server(&self, name: &str) -> Option<&Server> {
        self.servers.iter().find(|s| s.name == name)
    }

    pub fn config_error(&self) -> Option<&str> {
        self.config_error.as_deref()
    }

    pub fn config_path(&self) -> Option<&std::path::Path> {
        self.config_path.as_deref()
    }

    /// Saved sign-ins, for renaming or forgetting a server's.
    pub fn auth(&self) -> &AuthStore {
        &self.auth
    }

    /// Names of servers waiting for the user to sign in.
    pub fn needing_sign_in(&self) -> Vec<&str> {
        self.servers
            .iter()
            .filter(|s| s.status == ServerStatus::NeedsSignIn)
            .map(|s| s.name.as_str())
            .collect()
    }

    fn load_configs(&mut self) -> Vec<ServerConfig> {
        self.config_error = None;
        let loaded = match &self.config_path {
            Some(path) => config::load_from(path),
            None => Ok(Vec::new()),
        };
        loaded.unwrap_or_else(|e| {
            self.config_error = Some(e);
            Vec::new()
        })
    }

    /// Stops every server, reads the config again and starts its servers.
    /// Starting happens in the background; nothing here waits on a server.
    pub fn reload(&mut self) {
        self.stop_all();
        for config in self.load_configs() {
            let server = self.start(config);
            self.servers.push(server);
        }
    }

    /// Reads the config again, restarting only servers whose entry changed
    /// (or that are new) and stopping removed ones. Others keep running.
    pub fn sync(&mut self) {
        let configs = self.load_configs();
        if self.config_error.is_some() {
            return; // Keep what runs until the file is fixed.
        }
        let mut old: Vec<Server> = std::mem::take(&mut self.servers);
        for config in configs {
            let kept = old
                .iter()
                .position(|s| s.name == config.name && s.config == config)
                .map(|i| old.remove(i));
            let server = match kept {
                Some(server) => server,
                None => {
                    if let Some(i) = old.iter().position(|s| s.name == config.name) {
                        old.remove(i).stop();
                    }
                    self.start(config)
                }
            };
            self.servers.push(server);
        }
        for mut server in old {
            self.auto_sign_in.remove(&server.name);
            server.stop();
        }
    }

    fn generation(&mut self) -> u64 {
        self.next_generation += 1;
        self.next_generation
    }

    /// A server entry, starting it in the background if it can run.
    fn start(&mut self, config: ServerConfig) -> Server {
        let generation = self.generation();
        let signed_in = match &config.transport {
            Transport::Http(http) => self.auth.signed_in(&config.name, &http.url),
            _ => false,
        };
        let mut server = Server {
            name: config.name.clone(),
            status: ServerStatus::Starting,
            tools: Vec::new(),
            config,
            signed_in,
            sign_in_error: None,
            sign_in_url: None,
            connection: None,
            generation,
            challenge: Challenge::default(),
            sign_in: None,
        };
        if server.config.disabled {
            server.status = ServerStatus::Disabled;
            return server;
        }
        let (name, notify) = (server.name.clone(), self.notify.clone());
        let hooks = hooks(&notify, generation, &name);
        match server.config.transport.clone() {
            Transport::Invalid(why) => server.status = ServerStatus::Failed(why),
            Transport::Stdio(stdio) => {
                self.rt.spawn(async move {
                    let result = connect_stdio(&stdio, hooks).await;
                    notify(McpEvent::Started {
                        generation,
                        server: name,
                        result,
                    });
                });
            }
            Transport::Http(http_config) => {
                let auth = RemoteAuth {
                    store: self.auth.clone(),
                    server: name.clone(),
                    url: http_config.url.clone(),
                    http: self.http.clone(),
                };
                let http = self.http.clone();
                self.rt.spawn(async move {
                    let result = connect_http(&http_config, http, auth, hooks).await;
                    notify(McpEvent::Started {
                        generation,
                        server: name,
                        result,
                    });
                });
            }
        }
        server
    }

    /// Stops a server and starts it again from its config.
    pub fn restart(&mut self, name: &str) {
        let Some(i) = self.servers.iter().position(|s| s.name == name) else {
            return;
        };
        self.servers[i].stop();
        let config = self.servers[i].config.clone();
        self.servers[i] = self.start(config);
    }

    /// Signs in to a remote server when it next asks (right after adding it).
    pub fn sign_in_when_asked(&mut self, name: &str) {
        self.auto_sign_in.insert(name.to_owned());
    }

    /// Starts signing in to a remote server: opens its sign-in page in the
    /// browser and waits for the user to finish there.
    pub fn sign_in(&mut self, name: &str) {
        self.auto_sign_in.remove(name);
        let attempt = self.generation();
        let (http, store, notify, open_url) = (
            self.http.clone(),
            self.auth.clone(),
            self.notify.clone(),
            self.open_url.clone(),
        );
        let Some(server) = self.servers.iter_mut().find(|s| s.name == name) else {
            return;
        };
        let Some(config) = server.http().filter(|_| server.uses_oauth()).cloned() else {
            return;
        };
        if let Some(task) = server.sign_in.take() {
            task.stop();
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let request = signin::SignIn {
            server: name.to_owned(),
            url: config.url.clone(),
            oauth: config.oauth.clone(),
            challenge: server.challenge.clone(),
        };
        let flag = cancel.clone();
        let server_name = name.to_owned();
        let handle = self.rt.spawn(async move {
            let url_notify = notify.clone();
            let url_server = server_name.clone();
            let result = signin::sign_in(&http, &store, request, flag, move |url| {
                open_url(url);
                url_notify(McpEvent::SignInUrl {
                    attempt,
                    server: url_server,
                    url: url.to_owned(),
                });
            })
            .await;
            notify(McpEvent::SignInFinished {
                attempt,
                server: server_name,
                result,
            });
        });
        server.sign_in = Some(SignInTask {
            attempt,
            cancel,
            handle,
        });
        server.status = ServerStatus::SigningIn;
        server.sign_in_error = None;
        server.sign_in_url = None;
    }

    /// Stops waiting for a sign-in.
    pub fn cancel_sign_in(&mut self, name: &str) {
        self.auto_sign_in.remove(name);
        if let Some(server) = self.server_mut(name)
            && let Some(task) = server.sign_in.take()
        {
            task.stop();
            server.sign_in_url = None;
            if server.status == ServerStatus::SigningIn {
                server.status = ServerStatus::NeedsSignIn;
            }
        }
    }

    /// Deletes a remote server's tokens and reconnects without them.
    pub fn sign_out(&mut self, name: &str) -> Result<(), String> {
        self.auto_sign_in.remove(name);
        let result = self.auth.sign_out(name);
        self.restart(name);
        result
    }

    fn stop_all(&mut self) {
        for mut server in self.servers.drain(..) {
            server.stop();
        }
        self.auto_sign_in.clear();
    }

    /// Stops every server for quitting; returns what ends remote sessions,
    /// to wait on before the runtime goes away.
    pub fn shutdown(&mut self) -> Vec<Shutdown> {
        let mut ends: Vec<Shutdown> = Vec::new();
        for mut server in self.servers.drain(..) {
            if let Some(task) = server.sign_in.take() {
                task.stop();
            }
            if let Some(end) = server.connection.take().and_then(|c| c.shutdown()) {
                ends.push(Box::pin(end));
            }
        }
        ends
    }

    /// How long `shutdown`'s work may take.
    pub const SHUTDOWN_TIMEOUT: Duration = SHUTDOWN_TIMEOUT;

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
                Err(e) => eprintln!("Could not list the tools of MCP server {server}: {e}"),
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
                        None => ServerStatus::Failed(reason),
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
                    (Some(reason), None) => entry.status = ServerStatus::Failed(reason),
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
                entry.status = ServerStatus::Failed(error);
                self.auto_sign_in.remove(name);
            }
        }
    }

    fn signed_in(&self, name: &str) -> bool {
        self.server(name)
            .and_then(Server::http)
            .is_some_and(|http| self.auth.signed_in(name, &http.url))
    }

    fn server_mut(&mut self, name: &str) -> Option<&mut Server> {
        self.servers.iter_mut().find(|s| s.name == name)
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

    /// Gives every tool a unique function name, in server order.
    fn name_tools(&mut self) {
        let mut taken = HashSet::new();
        for server in &mut self.servers {
            for tool in &mut server.tools {
                tool.function = names::function_name(&server.name, &tool.def.name, &mut taken);
            }
        }
    }

    fn tools(&self) -> impl Iterator<Item = &McpTool> {
        self.servers
            .iter()
            .filter(|s| s.status == ServerStatus::Connected)
            .flat_map(|s| &s.tools)
    }

    /// The connected tool the model calls `function`.
    pub fn tool(&self, function: &str) -> Option<&McpTool> {
        self.tools().find(|tool| tool.function == function)
    }

    /// The server says the tool only reads, so it may run without asking.
    pub fn is_read_only(&self, function: &str) -> bool {
        self.tool(function).is_some_and(|tool| tool.def.read_only)
    }

    /// Function definitions for every connected tool, sent with each request.
    pub fn specs(&self) -> Vec<Value> {
        self.tools().map(McpTool::spec).collect()
    }

    /// Lines for the model's environment text about the servers: the
    /// connected ones, and those that need the user to sign in.
    pub fn environment_note(&self) -> Option<String> {
        let connected: Vec<String> = self
            .servers
            .iter()
            .filter(|s| s.status == ServerStatus::Connected && !s.tools.is_empty())
            .map(|s| match s.tools.len() {
                1 => format!("{} (1 tool)", s.name),
                n => format!("{} ({n} tools)", s.name),
            })
            .collect();
        let signed_out: Vec<&str> = self
            .servers
            .iter()
            .filter(|s| {
                matches!(
                    s.status,
                    ServerStatus::NeedsSignIn | ServerStatus::SigningIn
                )
            })
            .map(|s| s.name.as_str())
            .collect();
        let mut lines = Vec::new();
        if !connected.is_empty() {
            lines.push(format!(
                "- MCP servers the user connected: {}. Their tools are the functions named \
`{PREFIX}<server>__<tool>`. They act through those servers, so like commands they wait for the \
user's approval unless approval is off or the tool only reads.",
                connected.join(", ")
            ));
        }
        if !signed_out.is_empty() {
            lines.push(format!(
                "- MCP servers waiting for the user to sign in, so their tools aren't available: \
{}. If the user wants them, tell them to sign in under Settings → MCP servers.",
                signed_out.join(", ")
            ));
        }
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    /// Calls a tool in the background; `CallFinished` brings the result.
    /// Fails right away if the tool is gone or the arguments are malformed.
    pub fn call(
        &self,
        call_id: String,
        function: &str,
        arguments: &str,
    ) -> Result<JoinHandle<()>, String> {
        let arguments = parse_arguments(arguments)?;
        let tool = self.tool(function).ok_or_else(|| {
            format!(
                "The tool `{function}` is no longer available: its MCP server stopped or was reloaded."
            )
        })?;
        let connection = self
            .server(&tool.server)
            .and_then(|s| s.connection.clone())
            .ok_or_else(|| format!("The MCP server `{}` isn't connected.", tool.server))?;
        let (name, notify) = (tool.def.name.clone(), self.notify.clone());
        Ok(self.rt.spawn(async move {
            let output = match connection.call_tool(&name, arguments, CALL_TIMEOUT).await {
                Ok(result) => McpOutput::from_result(&result),
                Err(error) => McpOutput::error(error),
            };
            notify(McpEvent::CallFinished { call_id, output });
        }))
    }
}

impl Drop for McpManager {
    fn drop(&mut self) {
        self.stop_all();
    }
}

/// The arguments the model sent: a JSON object (empty text counts as `{}`).
pub fn parse_arguments(arguments: &str) -> Result<Value, String> {
    if arguments.trim().is_empty() {
        return Ok(json!({}));
    }
    match serde_json::from_str::<Value>(arguments) {
        Ok(value @ Value::Object(_)) => Ok(value),
        Ok(_) => Err("The arguments must be a JSON object.".into()),
        Err(e) => Err(format!("Invalid arguments: {e}")),
    }
}

fn tools_of(server: &str, defs: Vec<ToolDef>) -> Vec<McpTool> {
    defs.into_iter()
        .map(|def| McpTool {
            function: String::new(), // Named by `name_tools`.
            server: server.to_owned(),
            def,
        })
        .collect()
}

/// Reports tool list changes and the server going away.
fn hooks(notify: &Notify, generation: u64, server: &str) -> Hooks {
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
async fn connect_stdio(
    config: &StdioConfig,
    hooks: Hooks,
) -> Result<(Arc<Connection>, Vec<ToolDef>), StartError> {
    let connection = Connection::spawn(config, hooks).map_err(StartError::Failed)?;
    handshake(Arc::new(connection)).await
}

/// Connects to a remote server, shakes hands and lists its tools.
async fn connect_http(
    config: &HttpConfig,
    http: reqwest::Client,
    auth: RemoteAuth,
    hooks: Hooks,
) -> Result<(Arc<Connection>, Vec<ToolDef>), StartError> {
    let connection =
        Connection::http(config, http, Some(auth), hooks).map_err(StartError::Failed)?;
    handshake(Arc::new(connection)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::mpsc;

    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use sha2::{Digest, Sha256};

    use super::mock::{MockServer, Request, Response, finish_authorization};

    type Events = mpsc::Receiver<McpEvent>;

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap()
    }

    fn manager_with(
        rt: &tokio::runtime::Runtime,
        config_path: Option<PathBuf>,
        open_url: OpenUrl,
    ) -> (McpManager, Events) {
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let notify: Notify = Arc::new(move |event| {
            let _ = tx.lock().unwrap().send(event);
        });
        let manager = McpManager::with(
            rt.handle().clone(),
            notify,
            reqwest::Client::new(),
            Arc::new(AuthStore::in_memory()),
            config_path,
            open_url,
        );
        (manager, rx)
    }

    fn manager() -> (McpManager, Events, tokio::runtime::Runtime) {
        let rt = runtime();
        let (manager, rx) = manager_with(&rt, None, Arc::new(|_| {}));
        (manager, rx, rt)
    }

    fn def(name: &str, read_only: bool) -> ToolDef {
        ToolDef {
            name: name.into(),
            description: String::new(),
            input_schema: json!({"type": "object", "properties": {}}),
            read_only,
        }
    }

    /// Adds a local server as if it had just been started in `generation`.
    fn add_server(manager: &mut McpManager, name: &str, generation: u64) {
        manager.servers.push(Server {
            name: name.into(),
            status: ServerStatus::Starting,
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
            generation,
            challenge: Challenge::default(),
            sign_in: None,
        });
    }

    /// An in-process connection and the server's end of it; dropping that
    /// end closes the connection.
    fn connection(rt: &tokio::runtime::Runtime) -> (Arc<Connection>, tokio::io::DuplexStream) {
        let _guard = rt.enter();
        let (client, server) = tokio::io::duplex(64);
        let (read, write) = tokio::io::split(client);
        let connection = Arc::new(Connection::new(read, write, Hooks::default()));
        (connection, server)
    }

    /// Applies events until `done` holds; panics after ten seconds.
    fn pump(manager: &mut McpManager, rx: &Events, done: impl Fn(&McpManager) -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !done(manager) {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match rx.recv_timeout(left) {
                Ok(event) => {
                    manager.apply(event);
                }
                Err(_) => panic!(
                    "timed out; statuses: {:?}",
                    manager
                        .servers
                        .iter()
                        .map(|s| (&s.name, &s.status, &s.sign_in_error))
                        .collect::<Vec<_>>()
                ),
            }
        }
    }

    #[test]
    fn offers_tools_of_connected_servers() {
        let (mut manager, _rx, rt) = manager();
        add_server(&mut manager, "fs", 1);
        add_server(&mut manager, "web", 2);
        let (connection, peer) = connection(&rt);
        manager.apply(McpEvent::Started {
            generation: 1,
            server: "fs".into(),
            result: Ok((connection, vec![def("read", true), def("write", false)])),
        });
        manager.apply(McpEvent::Started {
            generation: 2,
            server: "web".into(),
            result: Err(StartError::Failed("Could not start `web`".into())),
        });
        assert_eq!(manager.servers[0].status, ServerStatus::Connected);
        assert_eq!(
            manager.servers[1].status,
            ServerStatus::Failed("Could not start `web`".into())
        );

        let names: Vec<String> = manager
            .specs()
            .iter()
            .map(|s| s["name"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(names, ["mcp__fs__read", "mcp__fs__write"]);
        assert!(manager.is_read_only("mcp__fs__read"));
        assert!(!manager.is_read_only("mcp__fs__write"));
        assert!(!manager.is_read_only("mcp__fs__nope"));
        let note = manager.environment_note().unwrap();
        assert!(note.contains("fs (2 tools)"), "{note}");
        assert!(!note.contains("sign in"), "{note}");

        // Unknown tools and bad arguments fail before anything is sent.
        assert!(manager.call("c1".into(), "mcp__web__x", "{}").is_err());
        assert!(manager.call("c2".into(), "mcp__fs__read", "[1]").is_err());

        // A stale event from an earlier start is ignored.
        manager.apply(McpEvent::Closed {
            generation: 0,
            server: "fs".into(),
            reason: "old".into(),
        });
        assert_eq!(manager.servers[0].status, ServerStatus::Connected);
        manager.apply(McpEvent::Closed {
            generation: 1,
            server: "fs".into(),
            reason: "The server exited.".into(),
        });
        assert_eq!(
            manager.servers[0].status,
            ServerStatus::Failed("The server exited.".into())
        );
        assert!(manager.specs().is_empty());
        assert!(manager.environment_note().is_none());
        drop(peer);
    }

    #[test]
    fn closed_before_reporting_counts_as_failed() {
        let (mut manager, _rx, rt) = manager();
        add_server(&mut manager, "s", 1);
        let (connection, peer) = connection(&rt);
        drop(peer); // The server goes away; the reader closes the connection shortly.
        for _ in 0..100 {
            if connection.closed().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        manager.apply(McpEvent::Started {
            generation: 1,
            server: "s".into(),
            result: Ok((connection, vec![def("t", false)])),
        });
        assert!(matches!(manager.servers[0].status, ServerStatus::Failed(_)));
        assert!(manager.specs().is_empty());
    }

    #[test]
    fn mentions_servers_that_need_sign_in() {
        let (mut manager, _rx, _rt) = manager();
        add_server(&mut manager, "docs", 1);
        manager.apply(McpEvent::Started {
            generation: 1,
            server: "docs".into(),
            result: Err(StartError::SignIn(Challenge::default())),
        });
        assert_eq!(manager.servers[0].status, ServerStatus::NeedsSignIn);
        assert_eq!(manager.needing_sign_in(), ["docs"]);
        let note = manager.environment_note().unwrap();
        assert!(note.contains("available: docs."), "{note}");
        assert!(manager.specs().is_empty());
    }

    #[test]
    fn passes_finished_calls_through() {
        let (mut manager, _rx, _rt) = manager();
        let output = McpOutput::error("x");
        let finished = manager.apply(McpEvent::CallFinished {
            call_id: "c".into(),
            output: output.clone(),
        });
        assert_eq!(finished, Some(("c".into(), output)));
    }

    #[test]
    fn parses_arguments() {
        assert_eq!(parse_arguments("").unwrap(), json!({}));
        assert_eq!(parse_arguments("{\"a\":1}").unwrap(), json!({"a": 1}));
        assert!(parse_arguments("1").is_err());
        assert!(parse_arguments("{").is_err());
    }

    /// A remote MCP server that is its own authorization server, as many are.
    /// It wants the token `at-1`, issued for code `code-1` after the client
    /// registers itself and proves the PKCE verifier.
    fn protected_server(challenge: Arc<Mutex<Option<String>>>) -> impl Fn(&Request) -> Response {
        move |request: &Request| {
            let base = &request.base;
            match (request.method.as_str(), request.path()) {
                ("GET", "/.well-known/oauth-protected-resource/mcp") => Response::json(&json!({
                    "resource": format!("{base}/mcp"),
                    "authorization_servers": [base],
                    "scopes_supported": ["read"],
                })),
                ("GET", "/.well-known/oauth-authorization-server") => Response::json(&json!({
                    "issuer": base,
                    "authorization_endpoint": format!("{base}/authorize"),
                    "token_endpoint": format!("{base}/token"),
                    "registration_endpoint": format!("{base}/register"),
                    "code_challenge_methods_supported": ["S256"],
                    "token_endpoint_auth_methods_supported": ["none"],
                })),
                ("POST", "/register") => {
                    let body = request.json();
                    assert_eq!(body["client_name"], "agent-rs");
                    assert_eq!(body["token_endpoint_auth_method"], "none");
                    let uri = body["redirect_uris"][0].as_str().unwrap();
                    assert!(uri.starts_with("http://127.0.0.1:"), "{uri}");
                    Response::json(&json!({"client_id": "client-1"})).status_code(201)
                }
                ("POST", "/token") => {
                    let expected = challenge.lock().unwrap().clone().unwrap();
                    let verifier = request.form("code_verifier").unwrap_or_default();
                    let proved = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
                    if request.form("grant_type").as_deref() != Some("authorization_code")
                        || request.form("code").as_deref() != Some("code-1")
                        || request.form("client_id").as_deref() != Some("client-1")
                        || request.form("resource") != Some(format!("{base}/mcp"))
                        || proved != expected
                    {
                        return Response::json(&json!({"error": "invalid_grant"})).status_code(400);
                    }
                    Response::json(&json!({
                        "access_token": "at-1",
                        "token_type": "Bearer",
                        "expires_in": 3600,
                        "refresh_token": "rt-1",
                    }))
                }
                ("POST", "/mcp") => {
                    if request.header("authorization") != Some("Bearer at-1") {
                        return Response::status(401).header(
                            "WWW-Authenticate",
                            &format!(
                                "Bearer resource_metadata=\"{base}/.well-known/oauth-protected-resource/mcp\""
                            ),
                        );
                    }
                    let id = request.json()["id"].clone();
                    match request.rpc().as_deref() {
                        Some("initialize") => Response::json(&json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "protocolVersion": "2025-06-18",
                                "capabilities": {"tools": {}},
                                "serverInfo": {"name": "mock", "version": "1"},
                            },
                        }))
                        .header("Mcp-Session-Id", "session-1"),
                        Some("tools/list") => Response::json(&json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {"tools": [{
                                "name": "search",
                                "inputSchema": {"type": "object"},
                                "annotations": {"readOnlyHint": true},
                            }]},
                        })),
                        _ => Response::status(202),
                    }
                }
                ("GET", "/mcp") => Response::status(405),
                ("DELETE", "/mcp") => Response::status(200),
                _ => Response::status(404),
            }
        }
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("test-{name}-{}", crate::fs_util::random_hex(6)));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn signs_in_to_a_remote_server() {
        let rt = runtime();
        let challenge = Arc::new(Mutex::new(None));
        let mock = rt.block_on(MockServer::start(protected_server(challenge.clone())));
        let dir = temp_dir("mcp-sign-in");
        let config = dir.join("mcp.json");
        std::fs::write(
            &config,
            json!({"mcpServers": {"docs": {"url": mock.url("/mcp")}}}).to_string(),
        )
        .unwrap();

        // The "browser": approves at once by calling the redirect URI.
        let opened = Arc::new(Mutex::new(Vec::<String>::new()));
        let (seen, pkce) = (opened.clone(), challenge.clone());
        let open_url: OpenUrl = Arc::new(move |url: &str| {
            seen.lock().unwrap().push(url.to_owned());
            let parsed = reqwest::Url::parse(url).unwrap();
            let param = |name: &str| {
                parsed
                    .query_pairs()
                    .find(|(k, _)| k == name)
                    .map(|(_, v)| v.into_owned())
            };
            assert_eq!(param("code_challenge_method").as_deref(), Some("S256"));
            assert_eq!(param("client_id").as_deref(), Some("client-1"));
            assert_eq!(param("scope").as_deref(), Some("read"));
            assert!(param("resource").unwrap().ends_with("/mcp"));
            *pkce.lock().unwrap() = param("code_challenge");
            let url = url.to_owned();
            std::thread::spawn(move || finish_authorization(&url, "code-1"));
        });
        let (mut manager, rx) = manager_with(&rt, Some(config), open_url);

        manager.reload();
        pump(&mut manager, &rx, |m| {
            m.servers[0].status == ServerStatus::NeedsSignIn
        });
        assert!(!manager.servers[0].signed_in);
        assert!(manager.specs().is_empty());

        manager.sign_in("docs");
        assert_eq!(manager.servers[0].status, ServerStatus::SigningIn);
        pump(&mut manager, &rx, |m| {
            m.servers[0].status == ServerStatus::Connected
        });
        assert!(manager.servers[0].signed_in);
        assert_eq!(opened.lock().unwrap().len(), 1);
        assert!(manager.is_read_only("mcp__docs__search"));
        let auth = manager.auth().get("docs").unwrap();
        assert_eq!(auth.client_id, "client-1");
        assert!(auth.registered);
        assert_eq!(auth.tokens.unwrap().refresh_token.as_deref(), Some("rt-1"));

        // Signing out drops the tokens; the server asks again.
        manager.sign_out("docs").unwrap();
        pump(&mut manager, &rx, |m| {
            m.servers[0].status == ServerStatus::NeedsSignIn
        });
        assert!(!manager.servers[0].signed_in);
        assert!(manager.specs().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn signs_in_right_away_when_added() {
        let rt = runtime();
        let challenge = Arc::new(Mutex::new(None));
        let mock = rt.block_on(MockServer::start(protected_server(challenge.clone())));
        let dir = temp_dir("mcp-auto-sign-in");
        let config = dir.join("mcp.json");
        std::fs::write(&config, "{\"mcpServers\": {}}").unwrap();
        let pkce = challenge.clone();
        let open_url: OpenUrl = Arc::new(move |url: &str| {
            let parsed = reqwest::Url::parse(url).unwrap();
            *pkce.lock().unwrap() = parsed
                .query_pairs()
                .find(|(k, _)| k == "code_challenge")
                .map(|(_, v)| v.into_owned());
            let url = url.to_owned();
            std::thread::spawn(move || finish_authorization(&url, "code-1"));
        });
        let (mut manager, rx) = manager_with(&rt, Some(config.clone()), open_url);
        manager.reload();
        assert!(manager.servers.is_empty());

        // What the settings page does when the user adds a server.
        edit::update(&config, |root| {
            edit::upsert(
                root,
                None,
                "docs",
                &edit::ServerEntry::Remote(edit::RemoteEntry {
                    url: mock.url("/mcp"),
                    ..edit::RemoteEntry::default()
                }),
            )
        })
        .unwrap();
        manager.sign_in_when_asked("docs");
        manager.sync();
        pump(&mut manager, &rx, |m| {
            m.servers[0].status == ServerStatus::Connected
        });
        assert_eq!(manager.tool("mcp__docs__search").unwrap().server, "docs");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn sync_keeps_unchanged_servers() {
        let (mut manager, _rx, _rt) = manager();
        let dir = temp_dir("mcp-sync");
        let config = dir.join("mcp.json");
        manager.config_path = Some(config.clone());
        std::fs::write(
            &config,
            r#"{"mcpServers": {"a": {"command": "true", "disabled": true}, "b": {"command": "true", "disabled": true}}}"#,
        )
        .unwrap();
        manager.sync();
        let generations: Vec<u64> = manager.servers.iter().map(|s| s.generation).collect();
        assert_eq!(manager.servers.len(), 2);

        std::fs::write(
            &config,
            r#"{"mcpServers": {"a": {"command": "true", "disabled": true}, "b": {"command": "other", "disabled": true}, "c": {"url": "ftp://x"}}}"#,
        )
        .unwrap();
        manager.sync();
        assert_eq!(
            manager.servers[0].generation, generations[0],
            "a is untouched"
        );
        assert_ne!(manager.servers[1].generation, generations[1], "b changed");
        assert!(matches!(manager.servers[2].status, ServerStatus::Failed(_)));

        // A broken file leaves things as they were.
        std::fs::write(&config, "{").unwrap();
        manager.sync();
        assert_eq!(manager.servers.len(), 3);
        assert!(manager.config_error().is_some());

        let _ = std::fs::remove_dir_all(dir);
    }
}
