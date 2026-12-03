//! Permission modes, and Auto mode's checks: whether a side-effectful call
//! (a shell command, a patch, or another tool such as an MCP tool) can run
//! without asking the user. Local rules decide the obvious cases; the rest go
//! to a classifier model.

pub mod classifier;
mod lex;
mod rules;

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub use classifier::Decision;
pub use rules::Verdict;

/// How tool calls that change things get approved. Not saved: every launch
/// starts in `Ask`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PermissionMode {
    /// The user approves each call.
    #[default]
    Ask,
    /// Calls the rules or the classifier judge safe run; the rest ask.
    Auto,
    /// Every call runs without asking.
    Bypass,
}

impl PermissionMode {
    /// How the environment text describes command approval to the model.
    pub fn environment_note(self) -> &'static str {
        match self {
            PermissionMode::Ask => {
                "on. The user sees each command and patch and approves it before it runs"
            }
            PermissionMode::Auto => {
                "automatic. Read-only commands, and commands and patches a separate safety check \
judges safe and within what the user asked for, run as soon as you call the tool, without the \
user seeing them first; the rest wait for the user's approval. Be careful with anything that \
changes files or settings, and say what you are about to do"
            }
            PermissionMode::Bypass => {
                "off. Commands and patches run as soon as you call the tool, without the user \
seeing them first, so be careful with anything that changes files or settings"
            }
        }
    }
}

/// What a call to check does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallKind {
    /// A shell command line.
    Shell,
    /// A patch in Codex's `apply_patch` format.
    Patch,
    /// Any other tool (for example an MCP tool); `call` holds its arguments.
    /// Always goes to the classifier.
    #[allow(dead_code)] // No such tool yet; MCP tools will check calls this way.
    Tool,
}

/// A call waiting for Auto mode's decision, with what the checks need.
#[derive(Clone, Debug)]
pub struct CallReview {
    pub kind: CallKind,
    /// The tool's name, as the model called it.
    pub tool: String,
    /// The command line, the patch, or the tool's arguments.
    pub call: String,
    /// Where it runs.
    pub workdir: PathBuf,
    /// The chat's folder.
    pub folder: PathBuf,
    /// The user's latest messages, oldest first, for what they asked for.
    pub user_messages: Vec<String>,
}

impl CallReview {
    /// What the local rules decide; `Verdict::Classify` leaves it to the classifier.
    pub fn check_locally(&self) -> Verdict {
        check_locally(self.kind, &self.call, &self.workdir, &self.folder)
    }
}

/// What the local rules decide about a call run in `dir` for a chat working in `folder`.
pub fn check_locally(kind: CallKind, call: &str, dir: &Path, folder: &Path) -> Verdict {
    match kind {
        CallKind::Shell => rules::check_shell(call, dir, folder),
        CallKind::Patch => rules::check_patch(call, dir, folder),
        CallKind::Tool => Verdict::Classify,
    }
}

/// What Auto mode made of a tool call, kept on the call.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AutoCheck {
    /// Why it ran without asking, or why it waits for the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The classifier request in progress, by backend task id. Not saved.
    #[serde(skip)]
    pub task: Option<u64>,
}

impl AutoCheck {
    pub fn is_empty(&self) -> bool {
        self.reason.is_none() && self.task.is_none()
    }

    /// A classifier request for this call is in progress.
    pub fn checking(&self) -> bool {
        self.task.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_by_kind() {
        let dir = Path::new("/p");
        assert!(matches!(
            check_locally(CallKind::Shell, "git status", dir, dir),
            Verdict::Allow(_)
        ));
        assert!(matches!(
            check_locally(CallKind::Shell, "sudo rm -rf /", dir, dir),
            Verdict::Ask(_)
        ));
        assert_eq!(
            check_locally(
                CallKind::Patch,
                "*** Begin Patch\n*** Delete File: a\n*** End Patch",
                dir,
                dir
            ),
            Verdict::Classify
        );
        assert_eq!(
            check_locally(CallKind::Tool, "{}", dir, dir),
            Verdict::Classify
        );
    }

    #[test]
    fn saves_only_the_reason() {
        let check = AutoCheck {
            reason: Some("Runs the tests.".into()),
            task: Some(7),
        };
        let json = serde_json::to_string(&check).unwrap();
        assert_eq!(json, r#"{"reason":"Runs the tests."}"#);
        let back: AutoCheck = serde_json::from_str(&json).unwrap();
        assert_eq!(back.task, None);
        assert!(AutoCheck::default().is_empty());
    }
}
