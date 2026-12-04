//! The MCP config file, `<config dir>/agent-rs/mcp.json`. It uses the
//! `{"mcpServers": {"name": {...}}}` shape other apps use, so configs can be
//! pasted from them: local servers have a `command`, remote ones a `url`.
//! `${VAR}` in a remote server's `url` and header values reads an
//! environment variable. Writing the file is in `edit.rs`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Map, Value};

/// What a new config file starts with.
pub const TEMPLATE: &str = "{\n  \"mcpServers\": {}\n}\n";

/// Where the config file lives, if the OS has a config directory.
pub fn path() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("agent-rs").join("mcp.json"))
}

/// One entry under `mcpServers`.
#[derive(Clone, Debug, PartialEq)]
pub struct ServerConfig {
    pub name: String,
    pub transport: Transport,
    /// `"disabled": true` keeps the entry without starting it.
    pub disabled: bool,
    /// Reached over the network (it has a `url`), not started as a command.
    pub remote: bool,
    /// The URL as written (variables not filled in) or the command line, for display.
    pub location: String,
}

/// How to reach a server.
#[derive(Clone, Debug, PartialEq)]
pub enum Transport {
    Stdio(StdioConfig),
    Http(HttpConfig),
    /// The entry can't be used; carries why.
    Invalid(String),
}

/// A server the app starts as a child process and talks to over stdin and stdout.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct StdioConfig {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// Added to the app's own environment.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Where the server runs; the home directory if not given.
    #[serde(default)]
    pub cwd: Option<String>,
}

/// A server reached over HTTP.
#[derive(Clone, Default, PartialEq)]
pub struct HttpConfig {
    /// The MCP endpoint, with variables filled in.
    pub url: String,
    /// Sent with every request (an API key, say), with variables filled in.
    pub headers: BTreeMap<String, String>,
    pub kind: HttpKind,
    /// How to sign in when the server asks for it.
    pub oauth: OAuthConfig,
}

impl std::fmt::Debug for HttpConfig {
    /// Header values can hold secrets; only their names are shown.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpConfig")
            .field("url", &self.url)
            .field("headers", &self.headers.keys().collect::<Vec<_>>())
            .field("kind", &self.kind)
            .field("oauth", &self.oauth)
            .finish()
    }
}

impl HttpConfig {
    /// The config sets its own `Authorization` header, so OAuth sign-in doesn't apply.
    pub fn has_static_auth(&self) -> bool {
        self.headers
            .keys()
            .any(|name| name.eq_ignore_ascii_case("authorization"))
    }
}

/// Which HTTP transport a remote server speaks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HttpKind {
    /// No `type`: Streamable HTTP, falling back to the old HTTP+SSE transport
    /// when the server turns down a POST.
    #[default]
    Auto,
    /// `"type": "http"` (or `"streamable-http"`): Streamable HTTP only.
    Streamable,
    /// `"type": "sse"`: the HTTP+SSE transport from MCP 2024-11-05.
    Sse,
}

/// The optional `oauth` object: a client registered by hand, for servers
/// that don't offer dynamic registration, and scopes to ask for.
#[derive(Clone, Default, PartialEq)]
pub struct OAuthConfig {
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub scopes: Vec<String>,
    /// The port of the redirect URI registered for `client_id`.
    pub callback_port: Option<u16>,
}

impl std::fmt::Debug for OAuthConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuthConfig")
            .field("client_id", &self.client_id)
            .field("client_secret", &self.client_secret.as_ref().map(|_| "…"))
            .field("scopes", &self.scopes)
            .field("callback_port", &self.callback_port)
            .finish()
    }
}

/// Reads the config file at `path`; a missing file means no servers.
pub fn load_from(path: &Path) -> Result<Vec<ServerConfig>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse(&text).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("Could not read {}: {e}", path.display())),
    }
}

/// Parses a config file, reading `${VAR}`s from the environment.
pub fn parse(text: &str) -> Result<Vec<ServerConfig>, String> {
    parse_with(text, &env_var)
}

/// Parses a config file. Servers are sorted by name. A malformed entry
/// becomes `Transport::Invalid` instead of failing the whole file.
pub fn parse_with(
    text: &str,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<Vec<ServerConfig>, String> {
    let Some(root) = parse_root(text)? else {
        return Ok(Vec::new());
    };
    let servers = match servers_of(&root)? {
        Some(servers) => servers,
        None => return Ok(Vec::new()),
    };
    let mut configs: Vec<ServerConfig> = servers
        .iter()
        .map(|(name, entry)| server(name, entry, env))
        .collect();
    configs.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(configs)
}

/// The file's JSON object; `None` for an empty file.
pub(super) fn parse_root(text: &str) -> Result<Option<Map<String, Value>>, String> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    let root: Value = serde_json::from_str(text).map_err(|e| format!("Invalid JSON: {e}"))?;
    match root {
        Value::Object(root) => Ok(Some(root)),
        _ => Err("The file must hold a JSON object with `mcpServers` in it.".into()),
    }
}

/// The `mcpServers` object, if there is one.
pub(super) fn servers_of(root: &Map<String, Value>) -> Result<Option<&Map<String, Value>>, String> {
    // Some apps nest servers under `mcp.servers`; this one and most others use `mcpServers`.
    match root.get("mcpServers") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(servers)) => Ok(Some(servers)),
        Some(_) => Err("`mcpServers` must be an object of servers by name.".into()),
    }
}

fn server(name: &str, entry: &Value, env: &dyn Fn(&str) -> Option<String>) -> ServerConfig {
    let mut config = ServerConfig {
        name: name.to_owned(),
        transport: Transport::Invalid(String::new()),
        disabled: false,
        remote: false,
        location: String::new(),
    };
    let Some(fields) = entry.as_object() else {
        config.transport =
            Transport::Invalid("Each server must be an object with a `command` or a `url`.".into());
        return config;
    };
    config.disabled = fields.get("disabled").and_then(Value::as_bool) == Some(true);
    if fields.get("command").is_some() {
        config.transport = match StdioConfig::deserialize(Value::Object(fields.clone())) {
            Ok(stdio) if stdio.command.trim().is_empty() => {
                Transport::Invalid("`command` is empty.".into())
            }
            Ok(stdio) => {
                config.location = command_line(&stdio);
                Transport::Stdio(stdio)
            }
            Err(e) => Transport::Invalid(format!("Invalid server: {e}")),
        };
        return config;
    }
    let url = fields.get("url").or_else(|| fields.get("serverUrl"));
    match url {
        Some(Value::String(url)) => {
            config.remote = true;
            config.location = url.clone();
            config.transport = match http_config(url, fields, env) {
                Ok(http) => Transport::Http(http),
                Err(why) => Transport::Invalid(why),
            };
        }
        Some(_) => {
            config.remote = true;
            config.transport = Transport::Invalid("`url` must be text.".into());
        }
        None => {
            config.transport =
                Transport::Invalid("The server needs a `command` to run or a `url`.".into());
        }
    }
    config
}

/// The command and its arguments on one line, for display.
fn command_line(stdio: &StdioConfig) -> String {
    std::iter::once(stdio.command.as_str())
        .chain(stdio.args.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ")
}

fn http_config(
    url: &str,
    fields: &Map<String, Value>,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<HttpConfig, String> {
    let kind = match fields.get("type").and_then(Value::as_str) {
        None => HttpKind::Auto,
        Some("http" | "streamable-http" | "streamable_http" | "streamableHttp") => {
            HttpKind::Streamable
        }
        Some("sse") => HttpKind::Sse,
        Some(other) => {
            return Err(format!(
                "Unknown `type` \"{other}\" for a server with a `url`; use \"http\" or \"sse\"."
            ));
        }
    };
    let url = expand(url, env).map_err(|e| format!("{e} (in `url`)"))?;
    check_url(&url)?;
    let mut headers = BTreeMap::new();
    match fields.get("headers") {
        None | Some(Value::Null) => {}
        Some(Value::Object(map)) => {
            for (name, value) in map {
                let Some(value) = value.as_str() else {
                    return Err(format!("The header `{name}` must be text."));
                };
                let value = expand(value, env).map_err(|e| format!("{e} (in header `{name}`)"))?;
                headers.insert(name.clone(), value);
            }
        }
        Some(_) => return Err("`headers` must be an object of header names and values.".into()),
    }
    let oauth = match fields.get("oauth") {
        None | Some(Value::Null) => OAuthConfig::default(),
        Some(Value::Object(map)) => oauth_config(map, env)?,
        Some(_) => return Err("`oauth` must be an object.".into()),
    };
    Ok(HttpConfig {
        url,
        headers,
        kind,
        oauth,
    })
}

fn oauth_config(
    map: &Map<String, Value>,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<OAuthConfig, String> {
    let text = |key: &str| -> Result<Option<String>, String> {
        match map.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) if s.trim().is_empty() => Ok(None),
            Some(Value::String(s)) => expand(s, env)
                .map(Some)
                .map_err(|e| format!("{e} (in `oauth.{key}`)")),
            Some(_) => Err(format!("`oauth.{key}` must be text.")),
        }
    };
    let scopes = match map.get("scopes").or_else(|| map.get("scope")) {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::String(s)) => s.split_whitespace().map(str::to_owned).collect(),
        Some(Value::Array(list)) => list
            .iter()
            .map(|s| s.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()
            .ok_or("`oauth.scopes` must be a list of text.")?,
        Some(_) => return Err("`oauth.scopes` must be a list of text.".into()),
    };
    let callback_port = match map.get("callbackPort") {
        None | Some(Value::Null) => None,
        Some(port) => Some(
            port.as_u64()
                .and_then(|p| u16::try_from(p).ok())
                .filter(|p| *p > 0)
                .ok_or("`oauth.callbackPort` must be a port number.")?,
        ),
    };
    Ok(OAuthConfig {
        client_id: text("clientId")?,
        client_secret: text("clientSecret")?,
        scopes,
        callback_port,
    })
}

/// Checks that `url` is an absolute http(s) URL.
pub fn check_url(url: &str) -> Result<reqwest::Url, String> {
    let parsed = reqwest::Url::parse(url.trim()).map_err(|e| format!("Invalid URL: {e}."))?;
    match parsed.scheme() {
        "http" | "https" if parsed.host_str().is_some() => Ok(parsed),
        _ => Err("The URL must start with https:// (or http:// for a local server).".into()),
    }
}

/// The URL points at this computer, where plain http is fine.
pub fn is_loopback(url: &reqwest::Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    match host.parse::<std::net::IpAddr>() {
        Ok(ip) => ip.is_loopback(),
        Err(_) => host.eq_ignore_ascii_case("localhost") || host.ends_with(".localhost"),
    }
}

/// Fills in `${VAR}` and `${VAR:-default}` from `env`. `$$` is a literal `$`;
/// any other `$` stays as written.
pub fn expand(text: &str, env: &dyn Fn(&str) -> Option<String>) -> Result<String, String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        if let Some(after) = rest.strip_prefix("$$") {
            out.push('$');
            rest = after;
            continue;
        }
        let Some(inner) = rest.strip_prefix("${") else {
            out.push('$');
            rest = &rest[1..];
            continue;
        };
        let Some(end) = inner.find('}') else {
            return Err("A `${` has no closing `}`".into());
        };
        let (name, default) = match inner[..end].split_once(":-") {
            Some((name, default)) => (name, Some(default)),
            None => (&inner[..end], None),
        };
        let valid = !name.is_empty()
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            && !name.starts_with(|c: char| c.is_ascii_digit());
        if !valid {
            return Err(format!("`${{{name}}}` isn't a valid variable name"));
        }
        match env(name)
            .filter(|v| !v.is_empty())
            .or(default.map(str::to_owned))
        {
            Some(value) => out.push_str(&value),
            None => return Err(format!("The environment variable `{name}` isn't set")),
        }
        rest = &inner[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// An environment variable as a server would see it: the shell snapshot's
/// when one is ready (it includes what ~/.zshrc or ~/.bashrc export, and
/// servers start with it), else the app's own, else the login shell's, since
/// an app opened from the Dock or a launcher doesn't see what the shell
/// profile exports.
pub fn env_var(name: &str) -> Option<String> {
    if let Some(snapshot) = crate::tools::shell_env::current()
        && let Some(value) = snapshot.var(name)
    {
        return Some(value.to_owned());
    }
    std::env::var(name)
        .ok()
        .or_else(|| login_shell_env().get(name).cloned())
}

/// The login shell's environment, read once. Empty if the shell can't be run.
fn login_shell_env() -> &'static BTreeMap<String, String> {
    static ENV: std::sync::OnceLock<BTreeMap<String, String>> = std::sync::OnceLock::new();
    ENV.get_or_init(read_login_shell_env)
}

#[cfg(unix)]
fn read_login_shell_env() -> BTreeMap<String, String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let Some(shell) = std::env::var("SHELL").ok().filter(|s| !s.is_empty()) else {
        return BTreeMap::new();
    };
    let Ok(mut child) = Command::new(shell)
        .args(["-lc", "env"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return BTreeMap::new();
    };
    // A slow or stuck profile shouldn't hold the app up for long.
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if started.elapsed() < Duration::from_secs(3) => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return BTreeMap::new();
            }
        }
    }
    let mut text = String::new();
    if let Some(mut out) = child.stdout.take() {
        let _ = out.read_to_string(&mut text);
    }
    text.lines()
        .filter_map(|line| line.split_once('='))
        .filter(|(name, _)| !name.is_empty() && !name.contains(' '))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

#[cfg(not(unix))]
fn read_login_shell_env() -> BTreeMap<String, String> {
    BTreeMap::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_env(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn parses_servers_in_the_common_shape() {
        let text = r#"{
            "mcpServers": {
                "fs": {
                    "command": "npx",
                    "args": ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"],
                    "env": {"DEBUG": "1"}
                },
                "github": {"command": "gh-mcp", "disabled": true, "type": "stdio"},
                "remote": {"url": "https://example.com/mcp"},
                "broken": {"args": []},
                "weird": 3,
                "typed": {"command": "x", "args": "not a list"}
            },
            "otherApp": {"ignored": true}
        }"#;
        let servers = parse_with(text, &no_env).unwrap();
        let names: Vec<&str> = servers.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(
            names,
            ["broken", "fs", "github", "remote", "typed", "weird"]
        );

        let fs = &servers[1];
        assert!(!fs.disabled && !fs.remote);
        assert_eq!(
            fs.location,
            "npx -y @modelcontextprotocol/server-filesystem /tmp"
        );
        let Transport::Stdio(stdio) = &fs.transport else {
            panic!("fs should be a stdio server");
        };
        assert_eq!(stdio.command, "npx");
        assert_eq!(stdio.args.len(), 3);
        assert_eq!(stdio.env.get("DEBUG").map(String::as_str), Some("1"));

        assert!(servers[2].disabled);
        assert!(servers[3].remote);
        assert!(matches!(servers[3].transport, Transport::Http(_)));
        assert!(matches!(servers[0].transport, Transport::Invalid(_)));
        assert!(matches!(servers[4].transport, Transport::Invalid(_)));
        assert!(matches!(servers[5].transport, Transport::Invalid(_)));
    }

    #[test]
    fn parses_remote_servers() {
        let text = r#"{"mcpServers": {
            "a": {"url": "https://a.example/mcp", "type": "http",
                  "headers": {"Authorization": "Bearer ${TOKEN}", "X-Team": "core"}},
            "b": {"type": "sse", "url": "https://b.example/sse"},
            "c": {"url": "https://c.example/mcp", "unknownKey": [1, 2],
                  "oauth": {"clientId": "abc", "clientSecret": "${SECRET:-none}",
                            "scopes": ["read", "write"], "callbackPort": 8765}},
            "d": {"url": "https://d.example/mcp", "headers": {"X": "${MISSING}"}},
            "e": {"url": "ftp://e.example"},
            "f": {"serverUrl": "http://localhost:3000/mcp", "type": "streamable-http"},
            "g": {"url": "https://g.example", "type": "websocket"}
        }}"#;
        let env = |name: &str| (name == "TOKEN").then(|| "t0k".to_owned());
        let servers = parse_with(text, &env).unwrap();
        let http = |i: usize| match &servers[i].transport {
            Transport::Http(http) => http.clone(),
            other => panic!("{} should be remote: {other:?}", servers[i].name),
        };
        let a = http(0);
        assert_eq!(a.kind, HttpKind::Streamable);
        assert_eq!(a.headers["Authorization"], "Bearer t0k");
        assert!(a.has_static_auth());
        // Secrets stay out of debug output.
        assert!(!format!("{a:?}").contains("t0k"));
        assert_eq!(servers[0].location, "https://a.example/mcp");

        assert_eq!(http(1).kind, HttpKind::Sse);
        let c = http(2);
        assert_eq!(c.kind, HttpKind::Auto);
        assert_eq!(c.oauth.client_id.as_deref(), Some("abc"));
        assert_eq!(c.oauth.client_secret.as_deref(), Some("none"));
        assert_eq!(c.oauth.scopes, ["read", "write"]);
        assert_eq!(c.oauth.callback_port, Some(8765));
        assert!(!c.has_static_auth());

        let Transport::Invalid(why) = &servers[3].transport else {
            panic!("d needs MISSING");
        };
        assert!(why.contains("`MISSING` isn't set"), "{why}");
        assert!(servers[3].remote);
        assert!(matches!(servers[4].transport, Transport::Invalid(_)));
        assert_eq!(http(5).url, "http://localhost:3000/mcp");
        assert!(matches!(servers[6].transport, Transport::Invalid(_)));
    }

    #[test]
    fn expands_variables() {
        let env = |name: &str| match name {
            "HOST" => Some("example.com".to_owned()),
            "EMPTY" => Some(String::new()),
            _ => None,
        };
        assert_eq!(
            expand("https://${HOST}/mcp", &env).unwrap(),
            "https://example.com/mcp"
        );
        assert_eq!(expand("${NOPE:-x}-${EMPTY:-y}", &env).unwrap(), "x-y");
        assert_eq!(expand("$HOME costs $$5", &env).unwrap(), "$HOME costs $5");
        assert!(expand("${NOPE}", &env).is_err());
        assert!(expand("${HOST", &env).is_err());
        assert!(expand("${1X}", &env).is_err());
    }

    #[test]
    fn checks_urls() {
        assert!(check_url("https://example.com/mcp").is_ok());
        assert!(check_url("example.com").is_err());
        assert!(check_url("file:///tmp").is_err());
        let local = |u: &str| is_loopback(&check_url(u).unwrap());
        assert!(local("http://localhost:3000"));
        assert!(local("http://127.0.0.1/mcp"));
        assert!(local("http://[::1]:8080"));
        assert!(!local("http://example.com"));
    }

    #[test]
    fn empty_or_missing_servers_mean_none() {
        assert!(parse("").unwrap().is_empty());
        assert!(parse("{}").unwrap().is_empty());
        assert!(parse(TEMPLATE).unwrap().is_empty());
        assert!(parse("{\"mcpServers\": null}").unwrap().is_empty());
    }

    #[test]
    fn reports_bad_files() {
        assert!(parse("{nope").unwrap_err().starts_with("Invalid JSON"));
        assert!(parse("[]").is_err());
        assert!(parse("{\"mcpServers\": []}").is_err());
    }
}
