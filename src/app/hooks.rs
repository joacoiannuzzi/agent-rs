//! The user's hooks file as the app has it loaded, and the settings page's
//! actions on it. Running hooks in the agent loop is in `agent/hooks.rs`.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

use super::AgentApp;
use crate::backend::TaskId;
use crate::chats::ChatId;
use crate::conversation::Conversation;
use crate::fs_util::write_private;
use crate::hooks::{HookConfig, config};

#[derive(Default)]
pub struct HooksState {
    /// The hooks in use.
    pub config: Arc<HookConfig>,
    /// Why hooks.json couldn't be read last time, if it couldn't. The hooks
    /// loaded before stay in use.
    pub error: Option<String>,
    /// hooks.json's modification time when it was last read.
    modified: Option<SystemTime>,
    /// Calls of the turn in progress whose PostToolUse hooks are running.
    pub(super) post_running: HashSet<String>,
    /// The UserPromptSubmit hooks in progress, if any.
    pub(super) prompt: Option<PromptHooks>,
    /// Left by an edit or regenerate for the send it starts.
    pub(super) resend: Option<Resend>,
}

/// UserPromptSubmit hooks running for the message just sent, or for one
/// about to steer the turn in progress.
pub(super) struct PromptHooks {
    /// The backend task running them.
    pub(super) task: TaskId,
    /// How the chat is put back if they block the message.
    pub(super) undo: PromptUndo,
}

/// How a chat is put back when a hook blocks the message just sent there.
pub(super) enum PromptUndo {
    /// The message and its reply go; the messages before them stay.
    Drop,
    /// The chat goes too: sending the message created it.
    Remove,
    /// The chat goes back to `before`, as it was until an edit or
    /// regenerate cut it at message `at`. `edited` says the message was
    /// sent with new text, which `before` doesn't have.
    Restore {
        before: Conversation,
        at: usize,
        edited: bool,
    },
    /// The message was sent while the turn ran and isn't in the chat yet:
    /// it goes back to the user and the turn goes on without it.
    Steer(super::agent::Queued),
}

/// What an edit or regenerate leaves for the UserPromptSubmit hooks of the
/// send it starts: the chat as it was before it was cut at message `at`.
pub(super) struct Resend {
    pub(super) chat_id: ChatId,
    /// A copy of the whole chat; `None` when there were no UserPromptSubmit
    /// hooks to block the message, so no copy was needed.
    pub(super) before: Option<Conversation>,
    pub(super) at: usize,
    pub(super) edited: bool,
}

impl HooksState {
    /// Reads hooks.json at launch.
    pub fn load() -> Self {
        let mut state = Self::default();
        state.reload();
        state
    }

    /// Reads hooks.json again.
    pub fn reload(&mut self) {
        let Some(path) = config::path() else {
            return;
        };
        self.modified = modified(&path);
        match HookConfig::load(&path) {
            Ok(config) => {
                self.config = Arc::new(config);
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
    }

    /// Reads hooks.json again if it changed since it was last read.
    pub fn refresh(&mut self) {
        if let Some(path) = config::path()
            && modified(&path) != self.modified
        {
            self.reload();
        }
    }
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

impl AgentApp {
    /// Opens hooks.json in the default app, creating it with empty lists of
    /// hooks first if needed.
    pub(super) fn open_hooks_file(&mut self) {
        let Some(path) = config::path() else {
            return self.hooks_alert("No config folder was found on this computer.".into());
        };
        if !path.exists()
            && let Err(e) = write_private(&path, config::TEMPLATE.as_bytes())
        {
            return self.hooks_alert(e);
        }
        if let Err(e) = super::mcp::open(&path, false) {
            self.hooks_alert(format!("{}: {e}", path.display()));
        }
    }

    fn hooks_alert(&mut self, message: String) {
        self.settings_ui.alert = Some(super::settings_ui::Alert {
            title: "Couldn't open the hooks file".into(),
            message,
        });
    }
}
