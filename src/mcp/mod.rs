//! MCP (Model Context Protocol) servers the user connects in
//! `<config dir>/agent-rs/mcp.json`. Each stdio server runs as a child process
//! started at launch (and on reload); its tools are offered to the model as
//! functions named `mcp__<server>__<tool>`.
//!
//! `McpManager` lives on the UI thread inside `Backend`. Starting servers and
//! calling tools run on the tokio runtime and report back as `McpEvent`s.

pub mod client;
pub mod config;
mod names;
mod output;

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::runtime::Handle;
use tokio::task::JoinHandle;

use self::client::{Connection, Hooks, ToolDef};
use self::config::{ServerConfig, StdioConfig, Transport};
pub use self::names::PREFIX;
pub use self::output::McpOutput;

/// How long a server has to start and answer `initialize`.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a server has to list its tools.
const LIST_TIMEOUT: Duration = Duration::from_secs(30);
/// How long one tool call may take.
const CALL_TIMEOUT: Duration = Duration::from_secs(300);

/// Delivers events to the UI thread.
pub type Notify = Arc<dyn Fn(McpEvent) + Send + Sync>;

/// Something that happened on the runtime. Events from servers carry the
/// generation they were started in; a reload makes older ones stale.
pub enum McpEvent {
    Started {
        generation: u64,
        server: String,
        result: Result<(Arc<Connection>, Vec<ToolDef>), String>,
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
}

/// Where a server is at.
#[derive(Clone, Debug, PartialEq)]
pub enum ServerStatus {
    Starting,
    Connected,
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

/// One configured server.
pub struct Server {
    pub name: String,
    pub status: ServerStatus,
    pub tools: Vec<McpTool>,
    connection: Option<Arc<Connection>>,
}

/// The configured servers, their connections and tools.
pub struct McpManager {
    rt: Handle,
    notify: Notify,
    generation: u64,
    servers: Vec<Server>,
    /// The config file couldn't be read.
    config_error: Option<String>,
}

impl McpManager {
    /// No servers until `reload`.
    pub fn new(rt: Handle, notify: Notify) -> Self {
        Self {
            rt,
            notify,
            generation: 0,
            servers: Vec::new(),
            config_error: None,
        }
    }

    pub fn servers(&self) -> &[Server] {
        &self.servers
    }

    pub fn config_error(&self) -> Option<&str> {
        self.config_error.as_deref()
    }

    /// Stops every server, reads the config again and starts its servers.
    /// Starting happens in the background; nothing here waits on a server.
    pub fn reload(&mut self) {
        self.stop_all();
        self.generation += 1;
        self.config_error = None;
        let configs = match config::load() {
            Ok(configs) => configs,
            Err(e) => {
                self.config_error = Some(e);
                Vec::new()
            }
        };
        for config in configs {
            let status = self.start(&config);
            self.servers.push(Server {
                name: config.name,
                status,
                tools: Vec::new(),
                connection: None,
            });
        }
    }

    /// Starts a server in the background; its status until it reports back.
    fn start(&self, config: &ServerConfig) -> ServerStatus {
        if config.disabled {
            return ServerStatus::Disabled;
        }
        let stdio = match &config.transport {
            Transport::Stdio(stdio) => stdio.clone(),
            Transport::Http { .. } => {
                return ServerStatus::Failed(
                    "Servers with a `url` (HTTP) aren't supported yet; only servers \
                     started with a `command` are."
                        .into(),
                );
            }
            Transport::Invalid(why) => return ServerStatus::Failed(why.clone()),
        };
        let (generation, server, notify) =
            (self.generation, config.name.clone(), self.notify.clone());
        self.rt.spawn(async move {
            let result = connect(&stdio, hooks(&notify, generation, &server)).await;
            notify(McpEvent::Started {
                generation,
                server,
                result,
            });
        });
        ServerStatus::Starting
    }

    fn stop_all(&mut self) {
        for server in self.servers.drain(..) {
            if let Some(connection) = server.connection {
                connection.close();
            }
        }
    }

    /// Applies an event. A finished call comes back to be shown and answered.
    pub fn apply(&mut self, event: McpEvent) -> Option<(String, McpOutput)> {
        match event {
            McpEvent::CallFinished { call_id, output } => return Some((call_id, output)),
            McpEvent::Started {
                generation,
                server,
                result,
            } => {
                let current = generation == self.generation;
                match (self.server_mut(&server).filter(|_| current), result) {
                    (Some(entry), Ok((connection, tools))) => {
                        match connection.closed() {
                            Some(reason) => entry.status = ServerStatus::Failed(reason),
                            None => {
                                entry.status = ServerStatus::Connected;
                                entry.connection = Some(connection);
                                entry.tools = tools_of(&entry.name, tools);
                            }
                        }
                        self.name_tools();
                    }
                    (Some(entry), Err(error)) => entry.status = ServerStatus::Failed(error),
                    // Started before a reload: no longer wanted.
                    (None, Ok((connection, _))) => connection.close(),
                    (None, Err(_)) => {}
                }
            }
            McpEvent::ToolsChanged { generation, server } => {
                if generation == self.generation {
                    self.relist(&server);
                }
            }
            McpEvent::ToolsListed {
                generation,
                server,
                result,
            } => match result {
                Ok(tools) if generation == self.generation => {
                    if let Some(entry) = self
                        .server_mut(&server)
                        .filter(|s| s.status == ServerStatus::Connected)
                    {
                        entry.tools = tools_of(&server, tools);
                        self.name_tools();
                    }
                }
                Ok(_) => {}
                // The old list stays.
                Err(e) => eprintln!("Could not list the tools of MCP server {server}: {e}"),
            },
            McpEvent::Closed {
                generation,
                server,
                reason,
            } => {
                if generation == self.generation
                    && let Some(entry) = self
                        .server_mut(&server)
                        .filter(|s| s.status == ServerStatus::Connected)
                {
                    entry.status = ServerStatus::Failed(reason);
                    entry.connection = None;
                    entry.tools.clear();
                    self.name_tools();
                }
            }
        }
        None
    }

    fn server_mut(&mut self, name: &str) -> Option<&mut Server> {
        self.servers.iter_mut().find(|s| s.name == name)
    }

    /// Lists a connected server's tools again, in the background.
    fn relist(&self, server: &str) {
        let Some(connection) = self
            .servers
            .iter()
            .find(|s| s.name == server)
            .and_then(|s| s.connection.clone())
        else {
            return;
        };
        let (generation, server, notify) =
            (self.generation, server.to_owned(), self.notify.clone());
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
        self.tools()
            .map(|tool| {
                let description = if tool.def.description.is_empty() {
                    format!("`{}` from the MCP server `{}`.", tool.def.name, tool.server)
                } else {
                    tool.def.description.clone()
                };
                json!({
                    "type": "function",
                    "name": tool.function,
                    "description": description,
                    "strict": false,
                    "parameters": tool.def.input_schema,
                })
            })
            .collect()
    }

    /// A line for the model's environment text about the connected servers.
    pub fn environment_note(&self) -> Option<String> {
        let servers: Vec<String> = self
            .servers
            .iter()
            .filter(|s| s.status == ServerStatus::Connected && !s.tools.is_empty())
            .map(|s| match s.tools.len() {
                1 => format!("{} (1 tool)", s.name),
                n => format!("{} ({n} tools)", s.name),
            })
            .collect();
        if servers.is_empty() {
            return None;
        }
        Some(format!(
            "- MCP servers the user connected: {}. Their tools are the functions named \
`{PREFIX}<server>__<tool>`. They act through those servers, so like commands they wait for the \
user's approval unless approval is off or the tool only reads.",
            servers.join(", ")
        ))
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
            .servers
            .iter()
            .find(|s| s.name == tool.server)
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

/// Starts a server, shakes hands and lists its tools.
async fn connect(
    config: &StdioConfig,
    hooks: Hooks,
) -> Result<(Arc<Connection>, Vec<ToolDef>), String> {
    let connection = Arc::new(Connection::spawn(config, hooks)?);
    let tools = async {
        connection.initialize(STARTUP_TIMEOUT).await?;
        connection.list_tools(LIST_TIMEOUT).await
    };
    match tools.await {
        Ok(tools) => Ok((connection, tools)),
        Err(error) => {
            connection.close();
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::mpsc;

    fn manager() -> (
        McpManager,
        mpsc::Receiver<McpEvent>,
        tokio::runtime::Runtime,
    ) {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let notify: Notify = Arc::new(move |event| {
            let _ = tx.lock().unwrap().send(event);
        });
        (McpManager::new(rt.handle().clone(), notify), rx, rt)
    }

    fn def(name: &str, read_only: bool) -> ToolDef {
        ToolDef {
            name: name.into(),
            description: String::new(),
            input_schema: json!({"type": "object", "properties": {}}),
            read_only,
        }
    }

    fn add_server(manager: &mut McpManager, name: &str) {
        manager.servers.push(Server {
            name: name.into(),
            status: ServerStatus::Starting,
            tools: Vec::new(),
            connection: None,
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

    #[test]
    fn offers_tools_of_connected_servers() {
        let (mut manager, _rx, rt) = manager();
        manager.generation = 1;
        add_server(&mut manager, "fs");
        add_server(&mut manager, "web");
        let (connection, peer) = connection(&rt);
        manager.apply(McpEvent::Started {
            generation: 1,
            server: "fs".into(),
            result: Ok((connection, vec![def("read", true), def("write", false)])),
        });
        manager.apply(McpEvent::Started {
            generation: 1,
            server: "web".into(),
            result: Err("Could not start `web`".into()),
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

        // Unknown tools and bad arguments fail before anything is sent.
        assert!(manager.call("c1".into(), "mcp__web__x", "{}").is_err());
        assert!(manager.call("c2".into(), "mcp__fs__read", "[1]").is_err());

        // A stale event from before a reload is ignored.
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
        add_server(&mut manager, "s");
        let (connection, peer) = connection(&rt);
        drop(peer); // The server goes away; the reader closes the connection shortly.
        for _ in 0..100 {
            if connection.closed().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        manager.apply(McpEvent::Started {
            generation: 0,
            server: "s".into(),
            result: Ok((connection, vec![def("t", false)])),
        });
        assert!(matches!(manager.servers[0].status, ServerStatus::Failed(_)));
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
}
