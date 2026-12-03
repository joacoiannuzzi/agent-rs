//! The add and edit dialog for MCP servers, as data: what the user typed,
//! filled in from an existing `mcp.json` entry, checked, and turned into the
//! entry to write.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::mcp::config::{check_url, env_var, expand, is_loopback};
use crate::mcp::edit::{LocalEntry, RemoteEntry, ServerEntry};

/// What the MCP part of the settings window shows on top of it.
pub enum McpDialog {
    Form(Box<McpForm>),
    /// Waiting for a server to connect, or for the user to sign in to it.
    Connecting {
        server: String,
    },
    /// Confirming a server's removal.
    Remove {
        server: String,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Remote,
    Local,
}

/// How a remote server knows it's the user.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AuthChoice {
    /// Sign in in the browser when the server asks.
    #[default]
    OAuth,
    /// A header with an API key, like `Authorization: Bearer …`.
    ApiKey,
    None,
}

/// What the dialog's fields hold.
#[derive(Clone, Debug, PartialEq)]
pub struct McpForm {
    /// The server being edited; `None` when adding one.
    pub original: Option<String>,
    pub kind: Kind,
    pub name: String,
    pub url: String,
    pub auth: AuthChoice,
    pub header_name: String,
    pub header_value: String,
    /// The header the entry had, replaced on save.
    pub original_header: Option<String>,
    pub client_id: String,
    pub client_secret: String,
    /// Space or comma separated.
    pub scopes: String,
    pub command: String,
    /// The arguments on one line, quoted like a shell.
    pub args: String,
    pub env: Vec<(String, String)>,
    /// The OAuth app fields are showing.
    pub advanced: bool,
    pub errors: FormErrors,
}

/// Problems shown under the fields they're about.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FormErrors {
    pub name: Option<String>,
    pub url: Option<String>,
    pub header: Option<String>,
    pub command: Option<String>,
    pub args: Option<String>,
    pub env: Option<String>,
    /// Saving failed.
    pub save: Option<String>,
}

impl FormErrors {
    pub fn any(&self) -> bool {
        *self != Self::default()
    }
}

const DEFAULT_HEADER: &str = "Authorization";

impl Default for McpForm {
    fn default() -> Self {
        Self {
            original: None,
            kind: Kind::Remote,
            name: String::new(),
            url: String::new(),
            auth: AuthChoice::OAuth,
            header_name: DEFAULT_HEADER.into(),
            header_value: String::new(),
            original_header: None,
            client_id: String::new(),
            client_secret: String::new(),
            scopes: String::new(),
            command: String::new(),
            args: String::new(),
            env: Vec::new(),
            advanced: false,
            errors: FormErrors::default(),
        }
    }
}

impl McpForm {
    pub fn add() -> Self {
        Self::default()
    }

    /// The fields for editing the entry `fields` of server `name`.
    /// `signed_in` says the user signed in to it before.
    pub fn edit(name: &str, fields: &Map<String, Value>, signed_in: bool) -> Self {
        let text = |key: &str| fields.get(key).and_then(Value::as_str).map(str::to_owned);
        let mut form = Self {
            original: Some(name.to_owned()),
            name: name.to_owned(),
            ..Self::default()
        };
        if let Some(url) = text("url").or_else(|| text("serverUrl")) {
            form.kind = Kind::Remote;
            form.url = url;
            let headers = fields.get("headers").and_then(Value::as_object);
            let header = headers.and_then(|headers| {
                headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(DEFAULT_HEADER))
                    .or_else(|| headers.iter().next())
            });
            let oauth = fields.get("oauth").and_then(Value::as_object);
            form.auth = if header.is_some() {
                AuthChoice::ApiKey
            } else if oauth.is_some() || signed_in {
                AuthChoice::OAuth
            } else {
                AuthChoice::None
            };
            if let Some((header, value)) = header {
                form.header_name = header.clone();
                form.header_value = value.as_str().unwrap_or_default().to_owned();
                form.original_header = Some(header.clone());
            }
            if let Some(oauth) = oauth {
                let get = |key: &str| {
                    oauth
                        .get(key)
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned()
                };
                form.client_id = get("clientId");
                form.client_secret = get("clientSecret");
                form.scopes = match oauth.get("scopes").or_else(|| oauth.get("scope")) {
                    Some(Value::Array(scopes)) => scopes
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(" "),
                    Some(Value::String(scopes)) => scopes.clone(),
                    _ => String::new(),
                };
                form.advanced = !form.client_id.is_empty() || !form.scopes.is_empty();
            }
        } else {
            form.kind = Kind::Local;
            form.command = text("command").unwrap_or_default();
            let args: Vec<String> = fields
                .get("args")
                .and_then(Value::as_array)
                .map(|args| {
                    args.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            form.args = join_args(&args);
            form.env = fields
                .get("env")
                .and_then(Value::as_object)
                .map(|env| {
                    env.iter()
                        .map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_owned()))
                        .collect()
                })
                .unwrap_or_default();
        }
        form
    }

    /// Checks the fields; `taken` says whether another server has a name.
    /// Returns the name and entry to save, or keeps the errors to show.
    pub fn validate(&mut self, taken: &dyn Fn(&str) -> bool) -> Option<(String, ServerEntry)> {
        self.errors = FormErrors::default();
        let name = self.name.trim().to_owned();
        if name.is_empty() {
            self.errors.name = Some("Give the server a name.".into());
        } else if !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            self.errors.name = Some("Use letters, digits, - and _ only (no spaces).".into());
        } else if self.original.as_deref() != Some(name.as_str()) && taken(&name) {
            self.errors.name = Some(format!("There is already a server named “{name}”."));
        }
        let entry = match self.kind {
            Kind::Remote => self.remote().map(ServerEntry::Remote),
            Kind::Local => self.local().map(ServerEntry::Local),
        };
        if self.errors.any() {
            return None;
        }
        Some((name, entry?))
    }

    fn remote(&mut self) -> Option<RemoteEntry> {
        let url = self.url.trim().to_owned();
        if let Err(error) = check_remote_url(&url) {
            self.errors.url = Some(error);
        }
        let header = match self.auth {
            AuthChoice::ApiKey => {
                let name = self.header_name.trim();
                let value = self.header_value.trim();
                if reqwest::header::HeaderName::from_bytes(name.as_bytes()).is_err() {
                    self.errors.header = Some("Enter a header name, like Authorization.".into());
                } else if value.is_empty() {
                    self.errors.header = Some("Enter the key, like Bearer ${MY_API_KEY}.".into());
                }
                Some((name.to_owned(), value.to_owned()))
            }
            _ => None,
        };
        let oauth = self.auth == AuthChoice::OAuth;
        let optional = |text: &str| Some(text.trim().to_owned()).filter(|t| oauth && !t.is_empty());
        let scopes = if oauth {
            self.scopes
                .split(|c: char| c.is_whitespace() || c == ',')
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        } else {
            Vec::new()
        };
        Some(RemoteEntry {
            url,
            header,
            replaces_header: self.original_header.clone(),
            client_id: optional(&self.client_id),
            client_secret: optional(&self.client_secret),
            scopes,
        })
    }

    fn local(&mut self) -> Option<LocalEntry> {
        let command = self.command.trim().to_owned();
        if command.is_empty() {
            self.errors.command = Some("Enter the command that starts the server.".into());
        }
        let args = match split_args(&self.args) {
            Ok(args) => args,
            Err(error) => {
                self.errors.args = Some(error);
                Vec::new()
            }
        };
        let mut env = BTreeMap::new();
        for (key, value) in &self.env {
            let key = key.trim();
            if key.is_empty() && value.trim().is_empty() {
                continue;
            }
            let valid = key
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            if !valid {
                self.errors.env = Some(format!(
                    "“{key}” isn't a variable name: use letters, digits and _, not starting with a digit."
                ));
            }
            env.insert(key.to_owned(), value.clone());
        }
        Some(LocalEntry { command, args, env })
    }
}

/// A remote server's URL: https, or http for a server on this computer.
/// `${VAR}` in it is read from the environment to check it.
pub fn check_remote_url(url: &str) -> Result<(), String> {
    if url.is_empty() {
        return Err("Enter the server's URL, like https://example.com/mcp.".into());
    }
    let expanded = expand(url, &env_var)?;
    let parsed = check_url(&expanded)?;
    if parsed.scheme() == "http" && !is_loopback(&parsed) {
        return Err("Use https:// (plain http:// is only for servers on this computer).".into());
    }
    Ok(())
}

/// Splits a line of arguments like a shell: spaces separate them, quotes
/// group them, a backslash escapes the next character (not in single quotes).
pub fn split_args(line: &str) -> Result<Vec<String>, String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut started = false;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                started = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(c) => current.push(c),
                        None => return Err("A ' quote isn't closed.".into()),
                    }
                }
            }
            '"' => {
                started = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(c) => current.push(c),
                            None => return Err("A \" quote isn't closed.".into()),
                        },
                        Some(c) => current.push(c),
                        None => return Err("A \" quote isn't closed.".into()),
                    }
                }
            }
            '\\' => {
                started = true;
                if let Some(c) = chars.next() {
                    current.push(c);
                }
            }
            c if c.is_whitespace() => {
                if started {
                    args.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            c => {
                started = true;
                current.push(c);
            }
        }
    }
    if started {
        args.push(current);
    }
    Ok(args)
}

/// The arguments on one line, quoted so `split_args` gives them back.
pub fn join_args(args: &[String]) -> String {
    args.iter()
        .map(|arg| {
            let plain = !arg.is_empty()
                && arg
                    .chars()
                    .all(|c| !c.is_whitespace() && !matches!(c, '"' | '\'' | '\\'));
            if plain {
                arg.clone()
            } else {
                format!("\"{}\"", arg.replace('\\', "\\\\").replace('"', "\\\""))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn splits_and_joins_arguments() {
        let args = split_args(r#"-y "@scope/pkg" '/a b' c\ d "q\"x" ''"#).unwrap();
        assert_eq!(args, ["-y", "@scope/pkg", "/a b", "c d", "q\"x", ""]);
        assert_eq!(split_args(&join_args(&args)).unwrap(), args);
        assert_eq!(join_args(&["-y".into(), "pkg".into()]), "-y pkg");
        assert!(split_args("\"open").is_err());
        assert_eq!(split_args("  ").unwrap(), Vec::<String>::new());
    }

    #[test]
    fn checks_remote_urls() {
        assert!(check_remote_url("https://example.com/mcp").is_ok());
        assert!(check_remote_url("http://localhost:3000/mcp").is_ok());
        assert!(check_remote_url("http://127.0.0.1/mcp").is_ok());
        assert!(check_remote_url("http://example.com/mcp").is_err());
        assert!(check_remote_url("example.com").is_err());
        assert!(check_remote_url("").is_err());
        assert!(check_remote_url("https://${AGENT_RS_TEST_UNSET_HOST}/mcp").is_err());
    }

    #[test]
    fn validates_and_builds_entries() {
        let taken = |name: &str| name == "taken";
        let mut form = McpForm {
            name: "my server".into(),
            url: "http://example.com".into(),
            auth: AuthChoice::ApiKey,
            header_value: " ".into(),
            ..McpForm::add()
        };
        assert!(form.validate(&taken).is_none());
        assert!(form.errors.name.is_some());
        assert!(form.errors.url.is_some());
        assert!(form.errors.header.is_some());

        form.name = "taken".into();
        form.url = "https://example.com/mcp".into();
        form.header_value = "Bearer ${KEY}".into();
        assert!(form.validate(&taken).is_none());
        assert!(form.errors.name.as_deref().unwrap().contains("already"));

        form.name = "docs".into();
        let (name, entry) = form.validate(&taken).unwrap();
        assert_eq!(name, "docs");
        assert_eq!(
            entry,
            ServerEntry::Remote(RemoteEntry {
                url: "https://example.com/mcp".into(),
                header: Some(("Authorization".into(), "Bearer ${KEY}".into())),
                ..RemoteEntry::default()
            })
        );

        let mut local = McpForm {
            kind: Kind::Local,
            name: "fs".into(),
            command: "npx".into(),
            args: "-y server /tmp".into(),
            env: vec![("TOKEN".into(), "x".into()), (String::new(), String::new())],
            ..McpForm::add()
        };
        let (_, entry) = local.validate(&taken).unwrap();
        let ServerEntry::Local(entry) = entry else {
            panic!()
        };
        assert_eq!(entry.args, ["-y", "server", "/tmp"]);
        assert_eq!(entry.env.len(), 1);
        local.env.push(("1BAD".into(), "x".into()));
        assert!(local.validate(&taken).is_none());
        assert!(local.errors.env.is_some());
    }

    #[test]
    fn fills_in_from_entries() {
        let remote = json!({
            "url": "https://x.example/mcp",
            "headers": {"X-Other": "1", "authorization": "Bearer ${K}"},
        });
        let form = McpForm::edit("x", remote.as_object().unwrap(), false);
        assert_eq!(form.kind, Kind::Remote);
        assert_eq!(form.auth, AuthChoice::ApiKey);
        assert_eq!(form.header_name, "authorization");
        assert_eq!(form.original_header.as_deref(), Some("authorization"));

        let oauth = json!({"url": "https://y.example/mcp", "oauth": {"clientId": "c", "scopes": ["a", "b"]}});
        let form = McpForm::edit("y", oauth.as_object().unwrap(), false);
        assert_eq!(form.auth, AuthChoice::OAuth);
        assert_eq!(
            (form.client_id.as_str(), form.scopes.as_str()),
            ("c", "a b")
        );
        assert!(form.advanced);
        let plain = json!({"url": "https://z.example/mcp"});
        let plain = plain.as_object().unwrap();
        assert_eq!(McpForm::edit("z", plain, false).auth, AuthChoice::None);
        assert_eq!(McpForm::edit("z", plain, true).auth, AuthChoice::OAuth);

        let local = json!({"command": "npx", "args": ["-y", "a b"], "env": {"K": "v"}});
        let mut form = McpForm::edit("l", local.as_object().unwrap(), false);
        assert_eq!(form.kind, Kind::Local);
        assert_eq!(form.args, "-y \"a b\"");
        assert_eq!(form.env, [("K".to_owned(), "v".to_owned())]);
        // Unchanged, it saves the same entry.
        let (_, entry) = form.validate(&|_| true).unwrap();
        assert_eq!(
            entry,
            ServerEntry::Local(LocalEntry {
                command: "npx".into(),
                args: vec!["-y".into(), "a b".into()],
                env: [("K".to_owned(), "v".to_owned())].into(),
            })
        );
    }
}
