//! User hooks: shell commands from the user's own hooks.json that run at
//! points in the agent loop, modeled on Claude Code's hooks. Only the user's
//! config folder is read, never a project's, so a cloned repository can't
//! make the app run anything.

pub mod config;
pub mod run;

pub use config::{Hook, HookConfig};
pub use run::{HookContext, PreOutcome, PromptOutcome};

/// A point in the agent loop where hooks run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Event {
    /// Before a tool call runs or asks for approval; can block it.
    PreToolUse,
    /// After a tool call ran; can add a note to its result.
    PostToolUse,
    /// When the user sends a message; can add context or block it.
    UserPromptSubmit,
    /// When a turn ends; its output is ignored.
    Stop,
}

impl Event {
    pub const ALL: [Event; 4] = [
        Event::PreToolUse,
        Event::PostToolUse,
        Event::UserPromptSubmit,
        Event::Stop,
    ];

    /// The event's name in hooks.json and in a hook's input.
    pub fn name(self) -> &'static str {
        match self {
            Event::PreToolUse => "PreToolUse",
            Event::PostToolUse => "PostToolUse",
            Event::UserPromptSubmit => "UserPromptSubmit",
            Event::Stop => "Stop",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|event| event.name() == name)
    }

    /// Whether its hooks run for tool calls, and so have a matcher.
    pub fn is_tool_event(self) -> bool {
        matches!(self, Event::PreToolUse | Event::PostToolUse)
    }
}

/// What the model is told instead of a tool's result when a hook blocks it.
pub fn blocked_result(reason: &str) -> String {
    format!("Blocked by hook: {reason}")
}

/// A PostToolUse hook's note, as added after a tool's result.
pub fn with_note(result: &str, note: &str) -> String {
    format!("{result}\n\n[PostToolUse hook]\n{note}")
}
