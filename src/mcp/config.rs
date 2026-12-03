//! The MCP config file, `<config dir>/agent-rs/mcp.json`. It uses the
//! `{"mcpServers": {"name": {...}}}` shape other apps use, so configs can be
//! pasted from them.

use std::collections::BTreeMap;
use std::path::PathBuf;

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
}

/// How to reach a server.
#[derive(Clone, Debug, PartialEq)]
pub enum Transport {
    Stdio(StdioConfig),
    /// A Streamable HTTP server; listed, but not supported yet.
    Http {
        url: String,
    },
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

/// Reads the config file. A missing file means no servers.
pub fn load() -> Result<Vec<ServerConfig>, String> {
    let Some(path) = path() else {
        return Ok(Vec::new());
    };
    match std::fs::read_to_string(&path) {
        Ok(text) => parse(&text).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("Could not read {}: {e}", path.display())),
    }
}

/// Parses a config file. Servers are sorted by name. A malformed entry
/// becomes `Transport::Invalid` instead of failing the whole file.
pub fn parse(text: &str) -> Result<Vec<ServerConfig>, String> {
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    let root: Value = serde_json::from_str(text).map_err(|e| format!("Invalid JSON: {e}"))?;
    let Some(root) = root.as_object() else {
        return Err("The file must hold a JSON object with `mcpServers` in it.".into());
    };
    // Some apps nest servers under `mcp.servers`; this one and most others use `mcpServers`.
    let servers = match root.get("mcpServers") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Object(servers)) => servers,
        Some(_) => return Err("`mcpServers` must be an object of servers by name.".into()),
    };
    let mut configs: Vec<ServerConfig> = servers
        .iter()
        .map(|(name, entry)| server(name, entry))
        .collect();
    configs.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(configs)
}

fn server(name: &str, entry: &Value) -> ServerConfig {
    let invalid = |why: &str| ServerConfig {
        name: name.to_owned(),
        transport: Transport::Invalid(why.to_owned()),
        disabled: false,
    };
    let Some(fields) = entry.as_object() else {
        return invalid("Each server must be an object with a `command`.");
    };
    let disabled = fields.get("disabled").and_then(Value::as_bool) == Some(true);
    let transport = transport(fields);
    ServerConfig {
        name: name.to_owned(),
        transport,
        disabled,
    }
}

fn transport(fields: &Map<String, Value>) -> Transport {
    if fields.get("command").is_some() {
        return match StdioConfig::deserialize(Value::Object(fields.clone())) {
            Ok(config) if config.command.trim().is_empty() => {
                Transport::Invalid("`command` is empty.".into())
            }
            Ok(config) => Transport::Stdio(config),
            Err(e) => Transport::Invalid(format!("Invalid server: {e}")),
        };
    }
    match fields.get("url").and_then(Value::as_str) {
        Some(url) => Transport::Http {
            url: url.to_owned(),
        },
        None => Transport::Invalid("The server needs a `command` to run.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let servers = parse(text).unwrap();
        let names: Vec<&str> = servers.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(
            names,
            ["broken", "fs", "github", "remote", "typed", "weird"]
        );

        let fs = &servers[1];
        assert!(!fs.disabled);
        let Transport::Stdio(stdio) = &fs.transport else {
            panic!("fs should be a stdio server");
        };
        assert_eq!(stdio.command, "npx");
        assert_eq!(stdio.args.len(), 3);
        assert_eq!(stdio.env.get("DEBUG").map(String::as_str), Some("1"));

        assert!(servers[2].disabled);
        assert!(matches!(servers[3].transport, Transport::Http { .. }));
        assert!(matches!(servers[0].transport, Transport::Invalid(_)));
        assert!(matches!(servers[4].transport, Transport::Invalid(_)));
        assert!(matches!(servers[5].transport, Transport::Invalid(_)));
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
