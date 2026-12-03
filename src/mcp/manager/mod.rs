//! `McpManager`: the configured servers, starting and stopping them as the
//! config changes, and quitting.

mod events;
mod sign_in;
mod tools;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::runtime::Handle;

pub use self::tools::parse_arguments;
use super::auth::{AuthStore, RemoteAuth};
use super::config::{self, ServerConfig, Transport};
use super::connect::{connect_http, connect_stdio, hooks};
use super::oauth::Challenge;
use super::server::{Server, ServerStatus};
use super::{McpEvent, Notify, OpenUrl, SHUTDOWN_TIMEOUT, Shutdown};

/// The configured servers, their connections and tools.
pub struct McpManager {
    rt: Handle,
    notify: Notify,
    open_url: OpenUrl,
    http: reqwest::Client,
    auth: Arc<AuthStore>,
    /// `mcp.json`; `None` when the OS has no config directory.
    pub(super) config_path: Option<PathBuf>,
    /// Counts server starts and sign-ins, so events can tell which they belong to.
    next_generation: u64,
    pub(super) servers: Vec<Server>,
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

    fn signed_in(&self, name: &str) -> bool {
        self.server(name)
            .and_then(Server::http)
            .is_some_and(|http| self.auth.signed_in(name, &http.url))
    }

    fn server_mut(&mut self, name: &str) -> Option<&mut Server> {
        self.servers.iter_mut().find(|s| s.name == name)
    }
}

impl Drop for McpManager {
    fn drop(&mut self) {
        self.stop_all();
    }
}
