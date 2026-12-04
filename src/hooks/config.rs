//! hooks.json: the user's hooks by event, each with a matcher over tool
//! names, a shell command and a time limit.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

use super::Event;

/// What "Open hooks file" writes when there is no file yet.
pub const TEMPLATE: &str = "{\n  \"hooks\": {\n    \"PreToolUse\": [],\n    \"PostToolUse\": [],\n    \
\"UserPromptSubmit\": [],\n    \"Stop\": []\n  }\n}\n";

/// How long a hook may run when its entry doesn't say.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
/// The longest `timeout_ms` a hook may ask for.
const MAX_TIMEOUT: Duration = Duration::from_secs(600);

/// Where the hooks file lives, if the OS has a config directory.
pub fn path() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("agent-rs").join("hooks.json"))
}

/// The configured hooks, by event.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HookConfig {
    hooks: BTreeMap<Event, Vec<Hook>>,
}

/// One command to run at an event.
#[derive(Clone, Debug, PartialEq)]
pub struct Hook {
    /// Which tools it runs for; tool events only.
    pub matcher: Matcher,
    pub command: String,
    pub timeout: Duration,
    /// Its place among its event's hooks in hooks.json, from 1, to name it
    /// in logs without its command.
    pub number: usize,
}

/// Tool names a hook runs for: `|`-separated patterns where `*` (or `.*`)
/// stands for any run of characters. Empty matches every tool.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Matcher {
    patterns: Vec<String>,
}

#[derive(Deserialize)]
struct File {
    #[serde(default)]
    hooks: BTreeMap<String, Vec<Entry>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    #[serde(default)]
    matcher: Option<String>,
    command: String,
    #[serde(default)]
    timeout_ms: Option<u64>,
}

impl HookConfig {
    /// Reads the hooks file at `path`; a missing file has no hooks.
    pub fn load(path: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => parse(&text).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("Could not read {}: {e}", path.display())),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.hooks.values().all(Vec::is_empty)
    }

    /// Every hook for `event`, in the file's order.
    pub fn for_event(&self, event: Event) -> &[Hook] {
        self.hooks.get(&event).map_or(&[], Vec::as_slice)
    }

    /// The hooks for a tool event that match `tool`.
    pub fn matching(&self, event: Event, tool: &str) -> Vec<Hook> {
        self.for_event(event)
            .iter()
            .filter(|hook| hook.matcher.matches(tool))
            .cloned()
            .collect()
    }

    /// Whether any hook for a tool event matches `tool`.
    pub fn any_matching(&self, event: Event, tool: &str) -> bool {
        self.for_event(event)
            .iter()
            .any(|hook| hook.matcher.matches(tool))
    }
}

/// Reads hooks.json text. Unknown events, unknown fields in an entry and
/// empty commands are errors, so a typo doesn't quietly turn a hook off.
pub fn parse(text: &str) -> Result<HookConfig, String> {
    let file: File = serde_json::from_str(text).map_err(|e| format!("Invalid JSON: {e}"))?;
    let mut hooks = BTreeMap::new();
    for (name, entries) in file.hooks {
        let event = Event::from_name(&name).ok_or_else(|| {
            let names: Vec<&str> = Event::ALL.iter().map(|e| e.name()).collect();
            format!(
                "Unknown hook event `{name}`. The events are {}.",
                names.join(", ")
            )
        })?;
        let mut list = Vec::new();
        for (i, entry) in entries.into_iter().enumerate() {
            let command = entry.command.trim();
            if command.is_empty() {
                return Err(format!("{name} hook {} has an empty command.", i + 1));
            }
            let timeout = entry
                .timeout_ms
                .filter(|ms| *ms > 0)
                .map_or(DEFAULT_TIMEOUT, Duration::from_millis)
                .min(MAX_TIMEOUT);
            list.push(Hook {
                matcher: Matcher::new(entry.matcher.as_deref().unwrap_or_default()),
                command: command.to_owned(),
                timeout,
                number: i + 1,
            });
        }
        hooks.insert(event, list);
    }
    Ok(HookConfig { hooks })
}

impl Matcher {
    pub fn new(text: &str) -> Self {
        let patterns = text
            .split('|')
            .map(|p| p.trim().replace(".*", "*"))
            .filter(|p| !p.is_empty())
            .collect();
        Self { patterns }
    }

    pub fn matches(&self, tool: &str) -> bool {
        self.patterns.is_empty() || self.patterns.iter().any(|p| glob(p, tool))
    }

    /// The matcher as written, for display; empty for every tool.
    pub fn describe(&self) -> String {
        self.patterns.join("|")
    }
}

/// Whether `text` matches `pattern` in full, `*` standing for any run of
/// characters (none included).
fn glob(pattern: &str, text: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or_default();
    let Some(mut rest) = text.strip_prefix(first) else {
        return false;
    };
    let parts: Vec<&str> = parts.collect();
    let Some((last, middle)) = parts.split_last() else {
        return rest.is_empty(); // No `*`: the whole text must match.
    };
    for part in middle {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    rest.ends_with(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_file() {
        let config = parse(
            r#"{"hooks": {
                "PreToolUse": [
                    {"matcher": "exec_command|apply_patch", "command": "check.sh", "timeout_ms": 5000},
                    {"command": "  log.sh  "}
                ],
                "Stop": [{"command": "say done"}]
            }}"#,
        )
        .unwrap();
        let pre = config.for_event(Event::PreToolUse);
        assert_eq!(pre.len(), 2);
        assert_eq!(pre[0].command, "check.sh");
        assert_eq!(pre[0].timeout, Duration::from_millis(5000));
        assert_eq!(pre[0].matcher.describe(), "exec_command|apply_patch");
        assert_eq!(pre[1].command, "log.sh");
        assert_eq!((pre[0].number, pre[1].number), (1, 2));
        assert_eq!(pre[1].timeout, DEFAULT_TIMEOUT);
        assert!(config.for_event(Event::PostToolUse).is_empty());
        assert_eq!(config.for_event(Event::Stop).len(), 1);
        assert!(!config.is_empty());

        assert_eq!(
            config
                .matching(Event::PreToolUse, "apply_patch")
                .iter()
                .map(|h| h.command.as_str())
                .collect::<Vec<_>>(),
            ["check.sh", "log.sh"]
        );
        assert_eq!(config.matching(Event::PreToolUse, "read_files").len(), 1);
        assert!(!config.any_matching(Event::PostToolUse, "read_files"));

        let huge = parse(r#"{"hooks": {"Stop": [{"command": "x", "timeout_ms": 99999999}]}}"#);
        assert_eq!(huge.unwrap().for_event(Event::Stop)[0].timeout, MAX_TIMEOUT);
    }

    #[test]
    fn empty_files_have_no_hooks() {
        assert!(parse(TEMPLATE).unwrap().is_empty());
        assert!(parse("{}").unwrap().is_empty());
        let missing = std::env::temp_dir().join("agent-rs-no-such-hooks.json");
        assert!(HookConfig::load(&missing).unwrap().is_empty());
    }

    #[test]
    fn reports_bad_files() {
        assert!(parse("{not json").unwrap_err().starts_with("Invalid JSON"));
        let unknown = parse(r#"{"hooks": {"PreTool": []}}"#).unwrap_err();
        assert!(
            unknown.contains("Unknown hook event `PreTool`"),
            "{unknown}"
        );
        assert!(unknown.contains("PreToolUse, PostToolUse, UserPromptSubmit, Stop"));
        let typo = parse(r#"{"hooks": {"Stop": [{"comand": "x"}]}}"#).unwrap_err();
        assert!(typo.contains("comand"), "{typo}");
        let empty = parse(r#"{"hooks": {"Stop": [{"command": " "}]}}"#).unwrap_err();
        assert_eq!(empty, "Stop hook 1 has an empty command.");
        let wrong_type = parse(r#"{"hooks": {"Stop": {"command": "x"}}}"#);
        assert!(wrong_type.is_err());
    }

    #[test]
    fn matches_tool_names() {
        let all = Matcher::new("");
        assert!(all.matches("exec_command") && all.matches("mcp__a__b"));
        assert!(Matcher::new("*").matches("anything"));
        assert!(Matcher::new(".*").matches("anything"));

        let list = Matcher::new("exec_command | apply_patch");
        assert!(list.matches("exec_command") && list.matches("apply_patch"));
        assert!(!list.matches("exec_command2") && !list.matches("read_files"));

        let mcp = Matcher::new("mcp__github__*");
        assert!(mcp.matches("mcp__github__create_issue"));
        assert!(mcp.matches("mcp__github__"));
        assert!(!mcp.matches("mcp__gitlab__create_issue"));
        let regexish = Matcher::new("mcp__.*__search");
        assert!(regexish.matches("mcp__docs__search"));
        assert!(!regexish.matches("mcp__docs__search_all"));

        assert!(glob("*_files", "read_files"));
        assert!(glob("a*b*c", "aXbYc") && glob("a*b*c", "abc"));
        assert!(!glob("a*b*c", "aXcYb"));
        assert!(!glob("ab*ba", "aba")); // The ends can't overlap.
    }
}
