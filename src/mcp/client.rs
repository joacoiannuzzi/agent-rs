//! A small MCP client: JSON-RPC 2.0 over one of two transports. Over stdio,
//! messages are newline-delimited JSON on a child process's stdin and stdout;
//! over HTTP (`http.rs`), each message is a POST and replies come back as
//! JSON or a server-sent event stream. It covers what the app needs:
//! `initialize`, `tools/list` and `tools/call`, plus answering the server's
//! `ping`.
//!
//! The JSON-RPC side (ids, waiting for replies, timeouts, cancelling) lives in
//! `Connection` and `Shared`; a transport only moves messages: it takes
//! `Outgoing` messages from a channel and hands what the server sends to
//! `Shared::dispatch`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use super::auth::RemoteAuth;
use super::config::{HttpConfig, StdioConfig};
use super::http::HttpTransport;
use super::oauth::Challenge;
use crate::tools::shell_env::Snapshot;

/// The MCP version the app speaks.
pub const PROTOCOL_VERSION: &str = "2025-06-18";

/// How much of a server's stderr is kept for error messages.
const STDERR_TAIL: usize = 2000;

/// JSON-RPC's "method not found".
const METHOD_NOT_FOUND: i64 = -32601;

pub(super) type Reply = Result<Value, String>;
type Pending = Mutex<HashMap<u64, oneshot::Sender<Reply>>>;

/// Called for each notification the server sends: method and params.
pub type OnNotification = Box<dyn Fn(&str, &Value) + Send + Sync>;
/// Called once when the connection closes, with why.
pub type OnClose = Box<dyn FnOnce(String) + Send>;

/// What happens when the server sends a notification or goes away.
pub struct Hooks {
    pub on_notification: OnNotification,
    pub on_close: OnClose,
}

impl Default for Hooks {
    fn default() -> Self {
        Self {
            on_notification: Box::new(|_, _| {}),
            on_close: Box::new(|_| {}),
        }
    }
}

/// A tool a server offers, as `tools/list` describes it.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    /// JSON Schema for the arguments, made safe to send as function parameters.
    pub input_schema: Value,
    /// The server says the tool only reads (`annotations.readOnlyHint`).
    pub read_only: bool,
}

impl ToolDef {
    /// Reads one entry of `tools/list`'s `tools`; `None` without a name.
    pub fn from_json(tool: &Value) -> Option<Self> {
        let name = tool["name"].as_str()?.to_owned();
        let title = tool["title"]
            .as_str()
            .or_else(|| tool["annotations"]["title"].as_str());
        let description = tool["description"].as_str().unwrap_or_default().trim();
        let description = match title {
            Some(title) if !description.is_empty() => format!("{title}: {description}"),
            Some(title) => title.to_owned(),
            None => description.to_owned(),
        };
        Some(Self {
            name,
            description,
            input_schema: object_schema(&tool["inputSchema"]),
            read_only: tool["annotations"]["readOnlyHint"].as_bool() == Some(true),
        })
    }
}

/// `schema` as a top-level object schema, which function parameters must be.
fn object_schema(schema: &Value) -> Value {
    let mut schema = match schema {
        Value::Object(fields) if fields.get("type").is_none_or(|t| t == "object") => fields.clone(),
        _ => serde_json::Map::new(),
    };
    schema.insert("type".into(), json!("object"));
    if !schema.get("properties").is_some_and(Value::is_object) {
        schema.insert("properties".into(), json!({}));
    }
    // Only meaningful to schema validators; the model API doesn't need it.
    schema.remove("$schema");
    Value::Object(schema)
}

/// A message on its way to the server.
pub(super) struct Outgoing {
    pub body: Value,
    /// The id of our request, so a transport that can't deliver it can fail
    /// it; `None` for notifications and replies.
    pub id: Option<u64>,
}

/// State the transport shares with requests.
pub(super) struct Shared {
    pending: Pending,
    next_id: AtomicU64,
    /// Why the connection closed, once it has.
    closed: Mutex<Option<String>>,
    /// The end of the server's stderr.
    stderr: Mutex<String>,
    /// The server turned the request down until the user signs in.
    challenge: Mutex<Option<Challenge>>,
    on_notification: OnNotification,
    on_close: Mutex<Option<OnClose>>,
}

impl Shared {
    fn new(hooks: Hooks) -> Self {
        Self {
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            closed: Mutex::new(None),
            stderr: Mutex::new(String::new()),
            challenge: Mutex::new(None),
            on_notification: hooks.on_notification,
            on_close: Mutex::new(Some(hooks.on_close)),
        }
    }

    pub(super) fn closed(&self) -> Option<String> {
        self.closed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Marks the connection closed and fails every request still waiting.
    /// Returns whether this call closed it.
    fn close(&self, reason: &str) -> bool {
        {
            let mut closed = self.closed.lock().unwrap_or_else(PoisonError::into_inner);
            if closed.is_some() {
                return false;
            }
            *closed = Some(reason.to_owned());
        }
        let waiting: Vec<_> = self
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain()
            .collect();
        for (_, reply) in waiting {
            let _ = reply.send(Err(reason.to_owned()));
        }
        true
    }

    /// Closes the connection because of the server or the transport, and
    /// says so through `Hooks::on_close`.
    pub(super) fn fail(&self, reason: &str) {
        if self.close(reason) {
            let on_close = self
                .on_close
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            if let Some(on_close) = on_close {
                on_close(reason.to_owned());
            }
        }
    }

    /// The server needs the user to sign in: remembers why and closes.
    pub(super) fn needs_sign_in(&self, challenge: Challenge) {
        *self
            .challenge
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(challenge);
        self.fail("The server needs you to sign in.");
    }

    /// Answers our request `id`, if it is still waiting.
    pub(super) fn resolve(&self, id: u64, reply: Reply) {
        let waiting = self
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&id);
        if let Some(waiting) = waiting {
            let _ = waiting.send(reply);
        }
    }

    fn stderr_tail(&self) -> String {
        self.stderr
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .trim()
            .to_owned()
    }

    /// Handles one message from the server: a response, a request or a notification.
    pub(super) fn dispatch(&self, message: Value, out: &mpsc::UnboundedSender<Outgoing>) {
        let messages = match message {
            Value::Array(batch) => batch,
            single => vec![single],
        };
        for message in messages {
            self.dispatch_one(message, out);
        }
    }

    fn dispatch_one(&self, message: Value, out: &mpsc::UnboundedSender<Outgoing>) {
        let method = message["method"].as_str();
        let id = message.get("id").filter(|id| !id.is_null());
        match (method, id) {
            (Some(method), Some(id)) => {
                let reply = if method == "ping" {
                    json!({"jsonrpc": "2.0", "id": id, "result": {}})
                } else {
                    json!({"jsonrpc": "2.0", "id": id, "error": {
                        "code": METHOD_NOT_FOUND,
                        "message": format!("agent-rs doesn't support `{method}`."),
                    }})
                };
                let _ = out.send(Outgoing {
                    body: reply,
                    id: None,
                });
            }
            (Some(method), None) => (self.on_notification)(method, &message["params"]),
            (None, Some(id)) => {
                // Not one of ours otherwise; the app only sends number ids.
                if let Some(id) = id.as_u64() {
                    self.resolve(id, response_result(&message));
                }
            }
            (None, None) => {}
        }
    }
}

/// A live connection to one server. Dropping it stops the server.
pub struct Connection {
    out: mpsc::UnboundedSender<Outgoing>,
    shared: Arc<Shared>,
    child: Mutex<Option<Child>>,
    tasks: Vec<JoinHandle<()>>,
    /// The HTTP transport, which ends its session when the connection closes.
    http: Option<Arc<HttpTransport>>,
}

impl Connection {
    /// Talks JSON-RPC over `reader` and `writer`. Must be called on a tokio runtime.
    pub fn new<R, W>(reader: R, writer: W, hooks: Hooks) -> Self
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let shared = Arc::new(Shared::new(hooks));
        let (out, rx) = mpsc::unbounded_channel();
        let writer_task = tokio::spawn(write_lines(writer, rx));
        let reader_task = tokio::spawn(read_lines(reader, out.clone(), shared.clone()));
        Self {
            out,
            shared,
            child: Mutex::new(None),
            tasks: vec![writer_task, reader_task],
            http: None,
        }
    }

    /// Starts a stdio server as a child process. Must be called on a tokio runtime.
    pub fn spawn(config: &StdioConfig, hooks: Hooks) -> Result<Self, String> {
        let snapshot = crate::tools::shell_env::current();
        let mut command = server_command(config, snapshot.as_deref());
        command
            .current_dir(server_dir(config.cwd.as_deref()))
            .envs(&config.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // Dropping the connection, or quitting, stops the server.
            .kill_on_drop(true);
        // Its own process group, so stopping it stops what it started too.
        #[cfg(unix)]
        command.process_group(0);
        let mut child = command
            .spawn()
            .map_err(|e| format!("Could not start `{}`: {e}", config.command))?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return Err("Could not connect to the server's input and output.".into());
        };
        let mut connection = Self::new(stdout, stdin, hooks);
        if let Some(stderr) = child.stderr.take() {
            let shared = connection.shared.clone();
            connection
                .tasks
                .push(tokio::spawn(keep_stderr_tail(stderr, shared)));
        }
        *connection
            .child
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(child);
        Ok(connection)
    }

    /// Connects to a remote server over HTTP; nothing is sent until the first
    /// request. `auth` signs requests in once the user has. Must be called on
    /// a tokio runtime.
    pub fn http(
        config: &HttpConfig,
        client: reqwest::Client,
        auth: Option<RemoteAuth>,
        hooks: Hooks,
    ) -> Result<Self, String> {
        let transport = Arc::new(HttpTransport::new(config, client, auth)?);
        let shared = Arc::new(Shared::new(hooks));
        let (out, rx) = mpsc::unbounded_channel();
        let task = tokio::spawn(super::http::run(
            transport.clone(),
            rx,
            shared.clone(),
            out.clone(),
        ));
        Ok(Self {
            out,
            shared,
            child: Mutex::new(None),
            tasks: vec![task],
            http: Some(transport),
        })
    }

    /// Why the connection closed, if it has.
    pub fn closed(&self) -> Option<String> {
        self.shared.closed()
    }

    /// What the server said when it asked the user to sign in, if it did.
    pub fn sign_in_challenge(&self) -> Option<Challenge> {
        self.shared
            .challenge
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Sends a request and waits up to `timeout` for its result.
    pub async fn request(&self, method: &str, params: Value, timeout: Duration) -> Reply {
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.shared
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, tx);
        // Registered first, so a close in between still answers it.
        if let Some(reason) = self.closed() {
            self.forget(id);
            return Err(reason);
        }
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let _ = self.out.send(Outgoing {
            body: message,
            id: Some(id),
        });
        // Cancels the request if this future is dropped (the turn was stopped).
        let guard = CancelOnDrop {
            connection: self,
            id,
        };
        let reply = match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(reply)) => reply,
            Ok(Err(_)) => Err(self
                .closed()
                .unwrap_or_else(|| "The server closed the connection.".into())),
            Err(_) => Err(format!(
                "The server didn't answer `{method}` within {} seconds.",
                timeout.as_secs()
            )),
        };
        drop(guard);
        reply
    }

    /// Sends a notification, which has no reply.
    pub fn notify(&self, method: &str, params: Value) {
        let message = json!({"jsonrpc": "2.0", "method": method, "params": params});
        let _ = self.out.send(Outgoing {
            body: message,
            id: None,
        });
    }

    /// Stops waiting for request `id`; returns whether it was still waiting.
    fn forget(&self, id: u64) -> bool {
        self.shared
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&id)
            .is_some()
    }

    /// The handshake: `initialize`, then `notifications/initialized`.
    pub async fn initialize(&self, timeout: Duration) -> Result<(), String> {
        let params = json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {"name": "agent-rs", "version": env!("CARGO_PKG_VERSION")},
        });
        let result = self.request("initialize", params, timeout).await?;
        if result.get("protocolVersion").is_none() {
            return Err("The server's answer to `initialize` has no protocol version.".into());
        }
        self.notify("notifications/initialized", json!({}));
        Ok(())
    }

    /// Every tool the server offers, following `nextCursor` across pages.
    pub async fn list_tools(&self, timeout: Duration) -> Result<Vec<ToolDef>, String> {
        /// A limit, in case a server keeps sending the same cursor.
        const MAX_PAGES: usize = 50;
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let params = match &cursor {
                Some(cursor) => json!({"cursor": cursor}),
                None => json!({}),
            };
            let page = self.request("tools/list", params, timeout).await?;
            let Some(list) = page["tools"].as_array() else {
                return Err("The server's tool list has no `tools`.".into());
            };
            tools.extend(list.iter().filter_map(ToolDef::from_json));
            match page["nextCursor"].as_str() {
                Some(next) if !next.is_empty() => cursor = Some(next.to_owned()),
                _ => return Ok(tools),
            }
        }
        Ok(tools)
    }

    /// Calls a tool; the raw `CallToolResult`.
    pub async fn call_tool(&self, name: &str, arguments: Value, timeout: Duration) -> Reply {
        let params = json!({"name": name, "arguments": arguments});
        self.request("tools/call", params, timeout).await
    }

    /// Stops the server: closes its input and ends its process group, or
    /// ends the HTTP session (in the background).
    pub fn close(&self) {
        self.stop();
        if let Some(http) = &self.http {
            http.end_session_in_background();
        }
    }

    /// Stops the connection and returns what ends its HTTP session, for the
    /// caller to wait on (when the app quits, nothing waits in the background).
    pub fn shutdown(&self) -> Option<impl Future<Output = ()> + Send + use<>> {
        self.stop();
        self.http
            .clone()
            .map(|http| async move { http.end_session().await })
    }

    fn stop(&self) {
        self.shared.close("The server was stopped.");
        for task in &self.tasks {
            task.abort(); // The writer drops the server's stdin.
        }
        if let Some(http) = &self.http {
            http.stop();
        }
        let child = self
            .child
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(mut child) = child {
            #[cfg(unix)]
            if let Some(pid) = child.id().and_then(|pid| i32::try_from(pid).ok()) {
                // SAFETY: `kill` has no memory-safety requirements; a negative
                // pid signals the process group the child leads.
                unsafe {
                    libc::kill(-pid, libc::SIGTERM);
                }
            }
            let _ = child.start_kill();
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.close();
    }
}

/// Removes a request that is no longer awaited and tells the server to stop it.
struct CancelOnDrop<'a> {
    connection: &'a Connection,
    id: u64,
}

impl Drop for CancelOnDrop<'_> {
    fn drop(&mut self) {
        if self.connection.forget(self.id) && self.connection.closed().is_none() {
            self.connection.notify(
                "notifications/cancelled",
                json!({"requestId": self.id, "reason": "The user stopped the request."}),
            );
        }
    }
}

/// Writes queued messages, one per line. A failed write ends it; the reader
/// then sees the server exit and reports why, with its stderr.
async fn write_lines<W: AsyncWrite + Unpin>(
    mut writer: W,
    mut rx: mpsc::UnboundedReceiver<Outgoing>,
) {
    while let Some(message) = rx.recv().await {
        let mut line = message.body.to_string();
        line.push('\n');
        let written = async {
            writer.write_all(line.as_bytes()).await?;
            writer.flush().await
        };
        if written.await.is_err() {
            return;
        }
    }
}

/// Reads messages, one per line, until the server closes its output.
async fn read_lines<R: AsyncRead + Unpin>(
    reader: R,
    out: mpsc::UnboundedSender<Outgoing>,
    shared: Arc<Shared>,
) {
    let mut reader = BufReader::new(reader);
    let mut buf = Vec::new();
    let reason = loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf).await {
            Ok(0) => break "The server exited.".to_owned(),
            Ok(_) => {}
            Err(e) => break format!("Could not read from the server: {e}"),
        }
        // Servers sometimes print other things to stdout; skip what isn't JSON.
        if let Ok(message) = serde_json::from_slice::<Value>(&buf) {
            shared.dispatch(message, &out);
        }
    };
    // Give stderr a moment to arrive, so the reason can include it.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let tail = shared.stderr_tail();
    let reason = if tail.is_empty() {
        reason
    } else {
        format!("{reason}\n{tail}")
    };
    shared.fail(&reason);
}

/// A response's `result`, or its `error` as a message.
pub(super) fn response_result(message: &Value) -> Reply {
    if let Some(error) = message.get("error").filter(|e| !e.is_null()) {
        let text = error["message"].as_str().unwrap_or("Unknown error");
        return Err(match error["code"].as_i64() {
            Some(code) => format!("{text} (error {code})"),
            None => text.to_owned(),
        });
    }
    Ok(message.get("result").cloned().unwrap_or(Value::Null))
}

/// Keeps the last `STDERR_TAIL` bytes the server writes to stderr.
async fn keep_stderr_tail<R: AsyncRead + Unpin>(stderr: R, shared: Arc<Shared>) {
    let mut lines = BufReader::new(stderr).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let mut tail = shared.stderr.lock().unwrap_or_else(PoisonError::into_inner);
        tail.push_str(&line);
        tail.push('\n');
        if tail.len() > STDERR_TAIL {
            let mut cut = tail.len() - STDERR_TAIL;
            while !tail.is_char_boundary(cut) {
                cut += 1;
            }
            tail.drain(..cut);
        }
    }
}

/// The command that starts a server. On Unix it goes through the user's
/// shell, with the shell snapshot (or as a login shell without one), so `npx`
/// and friends are on PATH even when the app was opened from the Dock;
/// `exec` makes the server replace the shell. The server's own `env` keeps
/// its values over the snapshot's.
#[cfg(unix)]
fn server_command(config: &StdioConfig, snapshot: Option<&Snapshot>) -> Command {
    const EXEC: &str = "exec \"$0\" \"$@\"";
    let mut command = match snapshot {
        Some(snapshot) => {
            let keep: Vec<&str> = config.env.keys().map(String::as_str).collect();
            let mut command = Command::new(&snapshot.shell);
            command.arg("-c").arg(snapshot.script(&keep, EXEC));
            command
        }
        None => {
            let mut command = Command::new(crate::tools::shell::user_shell());
            command.arg("-lc").arg(EXEC);
            command
        }
    };
    command.arg(&config.command).args(&config.args);
    command
}

/// On Windows, `cmd /C` finds `npx.cmd` and other scripts.
#[cfg(windows)]
fn server_command(config: &StdioConfig, _snapshot: Option<&Snapshot>) -> Command {
    let mut command = Command::new("cmd");
    command.arg("/C").arg(&config.command).args(&config.args);
    command
}

/// The folder a server runs in: `cwd` (with `~` for home), else home.
fn server_dir(cwd: Option<&str>) -> PathBuf {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    crate::tools::shell::resolve_dir(cwd, &home)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{DuplexStream, ReadHalf, WriteHalf};

    const WAIT: Duration = Duration::from_secs(5);

    /// The server's side of an in-process connection.
    struct FakeServer {
        lines: tokio::io::Lines<BufReader<ReadHalf<DuplexStream>>>,
        writer: WriteHalf<DuplexStream>,
    }

    impl FakeServer {
        async fn next(&mut self) -> Value {
            let line = self.lines.next_line().await.unwrap().unwrap();
            serde_json::from_str(&line).unwrap()
        }

        async fn send(&mut self, message: Value) {
            self.send_raw(&message.to_string()).await;
        }

        async fn send_raw(&mut self, line: &str) {
            self.writer.write_all(line.as_bytes()).await.unwrap();
            self.writer.write_all(b"\n").await.unwrap();
        }

        async fn reply(&mut self, request: &Value, result: Value) {
            self.send(json!({"jsonrpc": "2.0", "id": request["id"], "result": result}))
                .await;
        }
    }

    fn connect(hooks: Hooks) -> (Connection, FakeServer) {
        let (client, server) = tokio::io::duplex(64 * 1024);
        let (client_read, client_write) = tokio::io::split(client);
        let (server_read, server_write) = tokio::io::split(server);
        let connection = Connection::new(client_read, client_write, hooks);
        let server = FakeServer {
            lines: BufReader::new(server_read).lines(),
            writer: server_write,
        };
        (connection, server)
    }

    #[tokio::test]
    async fn initializes_and_lists_tools_across_pages() {
        let (connection, mut server) = connect(Hooks::default());
        let fake = tokio::spawn(async move {
            let init = server.next().await;
            assert_eq!(init["method"], "initialize");
            assert_eq!(init["jsonrpc"], "2.0");
            assert_eq!(init["params"]["protocolVersion"], PROTOCOL_VERSION);
            assert_eq!(init["params"]["clientInfo"]["name"], "agent-rs");
            // Stray output a server printed is skipped.
            server.send_raw("Starting server...").await;
            server
                .reply(
                    &init,
                    json!({"protocolVersion": PROTOCOL_VERSION, "capabilities": {}}),
                )
                .await;
            let initialized = server.next().await;
            assert_eq!(initialized["method"], "notifications/initialized");
            assert!(initialized.get("id").is_none());

            let first = server.next().await;
            assert_eq!(first["method"], "tools/list");
            assert!(first["params"].get("cursor").is_none());
            server
                .reply(
                    &first,
                    json!({"tools": [{"name": "read", "inputSchema": {"type": "object"},
                                       "annotations": {"readOnlyHint": true}}],
                           "nextCursor": "page2"}),
                )
                .await;
            let second = server.next().await;
            assert_eq!(second["params"]["cursor"], "page2");
            server
                .reply(
                    &second,
                    json!({"tools": [{"name": "write", "description": "Writes.",
                                       "inputSchema": {"type": "object", "properties": {"x": {"type": "string"}}}},
                                      {"description": "no name, skipped"}]}),
                )
                .await;
            server
        });
        connection.initialize(WAIT).await.unwrap();
        let tools = connection.list_tools(WAIT).await.unwrap();
        fake.await.unwrap();
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0].name, "read");
        assert!(tools[0].read_only);
        assert_eq!(tools[0].input_schema["properties"], json!({}));
        assert_eq!(tools[1].description, "Writes.");
        assert!(!tools[1].read_only);
        assert_eq!(tools[1].input_schema["properties"]["x"]["type"], "string");
    }

    #[tokio::test]
    async fn calls_tools_and_reports_errors() {
        let (connection, mut server) = connect(Hooks::default());
        let fake = tokio::spawn(async move {
            let call = server.next().await;
            assert_eq!(call["method"], "tools/call");
            assert_eq!(call["params"]["name"], "echo");
            assert_eq!(call["params"]["arguments"]["text"], "hi");
            // The server asks something of its own before answering.
            server
                .send(json!({"jsonrpc": "2.0", "id": "s1", "method": "ping"}))
                .await;
            let pong = server.next().await;
            assert_eq!((&pong["id"], &pong["result"]), (&json!("s1"), &json!({})));
            server
                .send(json!({"jsonrpc": "2.0", "id": 7, "method": "roots/list"}))
                .await;
            let refused = server.next().await;
            assert_eq!(refused["error"]["code"], METHOD_NOT_FOUND);
            server
                .reply(&call, json!({"content": [{"type": "text", "text": "hi"}]}))
                .await;

            let bad = server.next().await;
            server
                .send(json!({"jsonrpc": "2.0", "id": bad["id"],
                             "error": {"code": -32602, "message": "Unknown tool"}}))
                .await;
            server
        });
        let result = connection
            .call_tool("echo", json!({"text": "hi"}), WAIT)
            .await
            .unwrap();
        assert_eq!(result["content"][0]["text"], "hi");
        let error = connection
            .call_tool("nope", json!({}), WAIT)
            .await
            .unwrap_err();
        assert_eq!(error, "Unknown tool (error -32602)");
        fake.await.unwrap();
    }

    #[tokio::test]
    async fn times_out_and_cancels() {
        let (connection, mut server) = connect(Hooks::default());
        let error = connection
            .request("slow", json!({}), Duration::from_millis(50))
            .await
            .unwrap_err();
        assert!(error.contains("didn't answer `slow`"), "{error}");
        let request = server.next().await;
        let cancelled = server.next().await;
        assert_eq!(cancelled["method"], "notifications/cancelled");
        assert_eq!(cancelled["params"]["requestId"], request["id"]);
        // A late answer is ignored.
        server.reply(&request, json!({})).await;
    }

    #[tokio::test]
    async fn passes_on_notifications_and_reports_closing() {
        let (notified_tx, mut notified) = mpsc::unbounded_channel();
        let (closed_tx, closed) = oneshot::channel();
        let hooks = Hooks {
            on_notification: Box::new(move |method, _| {
                let _ = notified_tx.send(method.to_owned());
            }),
            on_close: Box::new(move |reason| {
                let _ = closed_tx.send(reason);
            }),
        };
        let (connection, mut server) = connect(hooks);
        server
            .send(json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"}))
            .await;
        assert_eq!(
            notified.recv().await.unwrap(),
            "notifications/tools/list_changed"
        );

        let waiting = tokio::spawn(async move {
            let reply = connection.request("tools/list", json!({}), WAIT).await;
            (reply, connection)
        });
        let _request = server.next().await;
        drop(server); // The server exits without answering.
        let (reply, connection) = waiting.await.unwrap();
        assert_eq!(reply.unwrap_err(), "The server exited.");
        assert_eq!(closed.await.unwrap(), "The server exited.");
        assert!(connection.closed().is_some());
        // Requests after closing fail right away.
        assert!(connection.request("x", json!({}), WAIT).await.is_err());
    }

    #[test]
    fn makes_schemas_objects() {
        assert_eq!(
            object_schema(&Value::Null),
            json!({"type": "object", "properties": {}})
        );
        assert_eq!(
            object_schema(&json!({"type": "string"})),
            json!({"type": "object", "properties": {}})
        );
        let schema = json!({"$schema": "http://json-schema.org/draft-07/schema#",
                            "properties": {"a": {"type": "number"}}, "required": ["a"]});
        assert_eq!(
            object_schema(&schema),
            json!({"type": "object", "properties": {"a": {"type": "number"}}, "required": ["a"]})
        );
    }

    #[test]
    fn titles_lead_descriptions() {
        let tool = ToolDef::from_json(
            &json!({"name": "t", "title": "Search", "description": " Finds things. "}),
        )
        .unwrap();
        assert_eq!(tool.description, "Search: Finds things.");
    }

    /// A real child process: a shell script that answers the handshake.
    #[cfg(unix)]
    #[tokio::test]
    async fn runs_a_stdio_server_process() {
        let script = r#"
read line
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"fake","version":"1"}}}'
read line
read line
printf '%s\n' "{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[{\"name\":\"$GREETING\",\"inputSchema\":{\"type\":\"object\"}}]}}"
echo 'about to wait' >&2
while read line; do :; done
"#;
        let config = StdioConfig {
            command: "sh".into(),
            args: vec!["-c".into(), script.into()],
            env: [("GREETING".to_owned(), "hello".to_owned())].into(),
            cwd: None,
        };
        let connection = Connection::spawn(&config, Hooks::default()).unwrap();
        connection.initialize(WAIT).await.unwrap();
        let tools = connection.list_tools(WAIT).await.unwrap();
        assert_eq!(tools[0].name, "hello");
        connection.close();
        assert!(connection.closed().is_some());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn reports_servers_that_exit_at_once() {
        let config = StdioConfig {
            command: "sh".into(),
            args: vec!["-c".into(), "echo 'missing API key' >&2; exit 3".into()],
            ..StdioConfig::default()
        };
        let connection = Connection::spawn(&config, Hooks::default()).unwrap();
        let error = connection.initialize(WAIT).await.unwrap_err();
        assert!(error.starts_with("The server exited."), "{error}");
        assert!(error.contains("missing API key"), "{error}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn reports_commands_that_dont_exist() {
        let config = StdioConfig {
            command: "agent-rs-no-such-command".into(),
            ..StdioConfig::default()
        };
        let connection = Connection::spawn(&config, Hooks::default()).unwrap();
        let error = connection.initialize(WAIT).await.unwrap_err();
        assert!(error.contains("agent-rs-no-such-command"), "{error}");
    }
}
