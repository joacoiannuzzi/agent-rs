//! Writing `mcp.json` from the settings page: adding, changing, removing and
//! turning servers on or off. Other servers, other top-level keys and keys
//! the app doesn't know are kept as they were (object keys come out sorted).
//! Writes are atomic and leave the file readable only by the user, since
//! entries can hold API keys.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Map, Value, json};

use super::config::{parse_root, servers_of};
use crate::fs_util::write_private;

/// A server as the add and edit dialog describes it.
#[derive(Clone, Debug, PartialEq)]
pub enum ServerEntry {
    Remote(RemoteEntry),
    Local(LocalEntry),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RemoteEntry {
    pub url: String,
    /// A header to send, like `("Authorization", "Bearer ${API_KEY}")`.
    pub header: Option<(String, String)>,
    /// The header the dialog was editing, removed before `header` is added
    /// (it may have been renamed or dropped). Other headers stay.
    pub replaces_header: Option<String>,
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub scopes: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LocalEntry {
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

/// Reads the config file as a JSON object; a missing or empty file is `{}`.
pub fn read(path: &Path) -> Result<Map<String, Value>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(parse_root(&text)
            .map_err(|e| format!("{}: {e}", path.display()))?
            .unwrap_or_default()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Map::new()),
        Err(e) => Err(format!("Could not read {}: {e}", path.display())),
    }
}

/// Reads the file, changes it with `change` and writes it back.
pub fn update(
    path: &Path,
    change: impl FnOnce(&mut Map<String, Value>) -> Result<(), String>,
) -> Result<(), String> {
    let mut root = read(path)?;
    change(&mut root)?;
    let mut text = serde_json::to_string_pretty(&Value::Object(root)).map_err(|e| e.to_string())?;
    text.push('\n');
    write_private(path, text.as_bytes())
}

/// A server's entry as written, to fill in the edit dialog.
pub fn entry(root: &Map<String, Value>, name: &str) -> Option<Map<String, Value>> {
    servers_of(root).ok()??.get(name)?.as_object().cloned()
}

/// `mcpServers`, created if missing.
fn servers_mut(root: &mut Map<String, Value>) -> Result<&mut Map<String, Value>, String> {
    let servers = root
        .entry("mcpServers")
        .or_insert_with(|| Value::Object(Map::new()));
    if servers.is_null() {
        *servers = Value::Object(Map::new());
    }
    servers
        .as_object_mut()
        .ok_or_else(|| "`mcpServers` in the config file isn't an object.".to_owned())
}

/// Adds a server, or changes the one named `original` (renaming it to
/// `name` if they differ), keeping keys the dialog doesn't cover.
pub fn upsert(
    root: &mut Map<String, Value>,
    original: Option<&str>,
    name: &str,
    entry: &ServerEntry,
) -> Result<(), String> {
    let servers = servers_mut(root)?;
    if original != Some(name) && servers.contains_key(name) {
        return Err(format!("A server named “{name}” already exists."));
    }
    let mut fields = original
        .and_then(|original| servers.remove(original))
        .and_then(|value| match value {
            Value::Object(fields) => Some(fields),
            _ => None,
        })
        .unwrap_or_default();
    match entry {
        ServerEntry::Remote(remote) => apply_remote(&mut fields, remote),
        ServerEntry::Local(local) => apply_local(&mut fields, local),
    }
    servers.insert(name.to_owned(), Value::Object(fields));
    Ok(())
}

fn apply_remote(fields: &mut Map<String, Value>, remote: &RemoteEntry) {
    for key in ["command", "args", "env", "cwd", "serverUrl"] {
        fields.remove(key);
    }
    fields.insert("url".into(), json!(remote.url.trim()));
    // Other apps want a `type` for remote servers; an existing "sse" stays.
    let keep_type = matches!(
        fields.get("type").and_then(Value::as_str),
        Some("sse" | "http" | "streamable-http" | "streamable_http" | "streamableHttp")
    );
    if !keep_type {
        fields.insert("type".into(), json!("http"));
    }

    let mut headers = match fields.remove("headers") {
        Some(Value::Object(headers)) => headers,
        _ => Map::new(),
    };
    if let Some(old) = &remote.replaces_header {
        headers.remove(old);
    }
    if let Some((name, value)) = &remote.header {
        headers.insert(name.trim().to_owned(), json!(value));
    }
    if !headers.is_empty() {
        fields.insert("headers".into(), Value::Object(headers));
    }

    let mut oauth = match fields.remove("oauth") {
        Some(Value::Object(oauth)) => oauth,
        _ => Map::new(),
    };
    set_or_remove(&mut oauth, "clientId", remote.client_id.as_deref());
    set_or_remove(&mut oauth, "clientSecret", remote.client_secret.as_deref());
    oauth.remove("scope");
    if remote.scopes.is_empty() {
        oauth.remove("scopes");
    } else {
        oauth.insert("scopes".into(), json!(remote.scopes));
    }
    if !oauth.is_empty() {
        fields.insert("oauth".into(), Value::Object(oauth));
    }
}

fn apply_local(fields: &mut Map<String, Value>, local: &LocalEntry) {
    for key in ["url", "serverUrl", "headers", "oauth"] {
        fields.remove(key);
    }
    if fields.get("type").and_then(Value::as_str) != Some("stdio") {
        fields.remove("type");
    }
    fields.insert("command".into(), json!(local.command.trim()));
    if local.args.is_empty() {
        fields.remove("args");
    } else {
        fields.insert("args".into(), json!(local.args));
    }
    if local.env.is_empty() {
        fields.remove("env");
    } else {
        fields.insert("env".into(), json!(local.env));
    }
}

fn set_or_remove(map: &mut Map<String, Value>, key: &str, value: Option<&str>) {
    match value.map(str::trim).filter(|v| !v.is_empty()) {
        Some(value) => map.insert(key.into(), json!(value)),
        None => map.remove(key),
    };
}

/// Removes a server's entry.
pub fn remove(root: &mut Map<String, Value>, name: &str) -> Result<(), String> {
    servers_mut(root)?
        .remove(name)
        .map(|_| ())
        .ok_or_else(|| format!("There is no server named “{name}” in the config file."))
}

/// Turns a server on (dropping `"disabled"`) or off (`"disabled": true`).
pub fn set_disabled(
    root: &mut Map<String, Value>,
    name: &str,
    disabled: bool,
) -> Result<(), String> {
    let fields = servers_mut(root)?
        .get_mut(name)
        .and_then(Value::as_object_mut)
        .ok_or_else(|| format!("There is no server named “{name}” in the config file."))?;
    if disabled {
        fields.insert("disabled".into(), json!(true));
    } else {
        fields.remove("disabled");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::config::{self, Transport};

    fn root(text: &str) -> Map<String, Value> {
        parse_root(text).unwrap().unwrap()
    }

    const FILE: &str = r#"{
        "otherApp": {"keep": true},
        "mcpServers": {
            "fs": {"command": "npx", "args": ["-y", "fs"], "env": {"A": "1"}, "cwd": "~/x", "custom": 1},
            "web": {"type": "sse", "url": "https://w.example/sse",
                    "headers": {"Authorization": "Bearer old", "X-Team": "core"},
                    "oauth": {"callbackPort": 9000}, "note": "keep me"}
        }
    }"#;

    #[test]
    fn adds_servers_next_to_others() {
        let mut root = root(FILE);
        let remote = ServerEntry::Remote(RemoteEntry {
            url: " https://new.example/mcp ".into(),
            header: Some(("Authorization".into(), "Bearer ${KEY}".into())),
            ..RemoteEntry::default()
        });
        upsert(&mut root, None, "new", &remote).unwrap();
        assert!(upsert(&mut root, None, "fs", &remote).is_err());
        let new = entry(&root, "new").unwrap();
        assert_eq!(
            Value::Object(new),
            json!({"url": "https://new.example/mcp", "type": "http",
                   "headers": {"Authorization": "Bearer ${KEY}"}})
        );
        assert_eq!(root["otherApp"], json!({"keep": true}));
        assert_eq!(entry(&root, "fs").unwrap()["custom"], 1);
    }

    #[test]
    fn edits_keep_what_the_dialog_does_not_cover() {
        let mut root = root(FILE);
        let edited = ServerEntry::Remote(RemoteEntry {
            url: "https://w.example/sse".into(),
            header: None,
            replaces_header: Some("Authorization".into()),
            client_id: Some("cid".into()),
            scopes: vec!["read".into()],
            ..RemoteEntry::default()
        });
        upsert(&mut root, Some("web"), "web2", &edited).unwrap();
        assert!(entry(&root, "web").is_none());
        assert_eq!(
            Value::Object(entry(&root, "web2").unwrap()),
            json!({"type": "sse", "url": "https://w.example/sse", "note": "keep me",
                   "headers": {"X-Team": "core"},
                   "oauth": {"callbackPort": 9000, "clientId": "cid", "scopes": ["read"]}})
        );

        // Local to remote and back drops the other kind's keys.
        let local = ServerEntry::Local(LocalEntry {
            command: "uvx".into(),
            args: vec![],
            env: BTreeMap::new(),
        });
        upsert(&mut root, Some("web2"), "web2", &local).unwrap();
        assert_eq!(
            Value::Object(entry(&root, "web2").unwrap()),
            json!({"command": "uvx", "note": "keep me"})
        );
    }

    #[test]
    fn removes_and_toggles() {
        let mut root = root(FILE);
        set_disabled(&mut root, "fs", true).unwrap();
        assert_eq!(entry(&root, "fs").unwrap()["disabled"], true);
        set_disabled(&mut root, "fs", false).unwrap();
        assert!(!entry(&root, "fs").unwrap().contains_key("disabled"));
        remove(&mut root, "fs").unwrap();
        assert!(remove(&mut root, "fs").is_err());
        assert!(set_disabled(&mut root, "nope", true).is_err());
        assert!(entry(&root, "web").is_some());
    }

    #[test]
    fn round_trips_through_the_file() {
        let dir = std::env::temp_dir().join(format!(
            "agent-rs-mcp-edit-{}",
            crate::fs_util::random_hex(6)
        ));
        let path = dir.join("mcp.json");
        // A missing file starts empty.
        update(&path, |root| {
            upsert(
                root,
                None,
                "local",
                &ServerEntry::Local(LocalEntry {
                    command: "server".into(),
                    args: vec!["--flag".into(), "two words".into()],
                    env: [("K".to_owned(), "v".to_owned())].into(),
                }),
            )
        })
        .unwrap();
        std::fs::write(
            &path,
            std::fs::read_to_string(&path)
                .unwrap()
                .replace("\"mcpServers\"", "\"keep\": [1], \"mcpServers\""),
        )
        .unwrap();
        update(&path, |root| set_disabled(root, "local", true)).unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"keep\""), "{text}");
        let servers = config::load_from(&path).unwrap();
        assert_eq!(servers.len(), 1);
        assert!(servers[0].disabled);
        let Transport::Stdio(stdio) = &servers[0].transport else {
            panic!("expected a local server");
        };
        assert_eq!(stdio.args, ["--flag", "two words"]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // A broken file isn't overwritten.
        std::fs::write(&path, "{oops").unwrap();
        assert!(update(&path, |_| Ok(())).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{oops");
        let _ = std::fs::remove_dir_all(dir);
    }
}
