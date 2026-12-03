//! The folder each chat works in, and keyboard shortcuts for approving tool calls.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Key, KeyboardShortcut, Modifiers};

use super::AgentApp;
use super::action::Action;
use crate::conversation::ToolState;

/// Approves the first tool call waiting for approval in the open chat.
const APPROVE_SHORTCUT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Enter);

/// The composer's text field (see `views::composer`). Escape denies a call
/// only while it, or nothing, has keyboard focus.
const COMPOSER_INPUT: &str = "composer_input";

/// The approve shortcut, as shown on the approve button.
pub fn approve_hint() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌘Enter"
    } else {
        "Ctrl+Enter"
    }
}

/// The deny shortcut, as shown on the deny button.
pub const DENY_HINT: &str = "Esc";

/// What revealing a folder is called on this system.
pub fn reveal_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "Reveal in Finder"
    } else if cfg!(windows) {
        "Show in Explorer"
    } else {
        "Open in file manager"
    }
}

/// The folder to work in: the chat's, else the default for new chats, else `home`.
pub fn effective_workdir(chat: Option<&Path>, default: Option<&Path>, home: &Path) -> PathBuf {
    chat.or(default).unwrap_or(home).to_owned()
}

impl AgentApp {
    /// The folder chat `id` works in; `None` is the new chat that has no messages yet.
    pub(super) fn workdir_for(&self, id: Option<&str>) -> PathBuf {
        let chosen = match id {
            Some(id) => self.chats.get(id).and_then(|chat| chat.workdir.clone()),
            None => self.new_chat_workdir.clone(),
        };
        effective_workdir(
            chosen.as_deref(),
            self.settings.default_workdir.as_deref(),
            &self.workdir,
        )
    }

    /// The open chat, if it exists yet.
    fn open_chat_id(&self) -> Option<&str> {
        self.current
            .as_deref()
            .filter(|id| self.chats.get(id).is_some())
    }

    /// The folder of the open chat, shown in the header.
    pub(super) fn current_workdir(&self) -> PathBuf {
        self.workdir_for(self.open_chat_id())
    }

    /// Asks for a folder with the system picker and uses it for the open chat.
    pub(super) fn choose_workdir(&mut self) {
        let picked = rfd::FileDialog::new()
            .set_title("Choose a folder for this chat")
            .set_directory(self.current_workdir())
            .pick_folder();
        if let Some(dir) = picked {
            self.set_workdir(dir);
        }
    }

    /// Works in `dir` in the open chat. Takes effect from the next command
    /// and the next request to the model.
    pub(super) fn set_workdir(&mut self, dir: PathBuf) {
        self.settings.remember_workdir(&dir);
        match self.open_chat_id().map(str::to_owned) {
            Some(id) => {
                if let Some(chat) = self.chats.get_mut(&id) {
                    chat.workdir = Some(dir);
                }
                self.persist(&id);
            }
            None => self.new_chat_workdir = Some(dir),
        }
    }

    /// Starts new chats in `dir`.
    pub(super) fn set_default_workdir(&mut self, dir: PathBuf) {
        self.settings.remember_workdir(&dir);
        self.settings.default_workdir = Some(dir);
    }

    /// Opens `dir` in the system file manager.
    pub(super) fn reveal_workdir(&mut self, dir: &Path) {
        if let Err(e) = reveal(dir) {
            self.notice = Some(format!("Could not open {}: {e}", dir.display()));
        }
    }

    /// Forgets the commands always allowed in the open chat.
    pub(super) fn clear_allowed_commands(&mut self) {
        if let Some(id) = self.open_chat_id().map(str::to_owned) {
            if let Some(chat) = self.chats.get_mut(&id) {
                chat.allowed_commands.clear();
            }
            self.persist(&id);
        }
    }

    /// Cmd/Ctrl+Enter approves, and Escape denies, the first call waiting for
    /// approval in the open chat, unless a dialog is open.
    pub(super) fn approval_shortcut(&self, ctx: &egui::Context) -> Option<Action> {
        if self.confirm_bypass || self.chat_dialog.is_some() || !self.is_current_streaming() {
            return None;
        }
        let call_id = self.first_pending_tool()?;
        if ctx.input_mut(|i| i.consume_shortcut(&APPROVE_SHORTCUT)) {
            return Some(Action::ApproveTool(call_id));
        }
        // Escape also closes menus and clears the chat search; leave it to them.
        let composer = egui::Id::unique(COMPOSER_INPUT);
        let typing_elsewhere = ctx.memory(|m| m.focused().is_some_and(|id| id != composer));
        let escape = !typing_elsewhere
            && !egui::Popup::is_any_open(ctx)
            && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        escape.then_some(Action::DenyTool(call_id))
    }

    /// The first tool call in the open chat that waits for approval.
    fn first_pending_tool(&self) -> Option<String> {
        let chat = self.chats.get(self.current.as_deref()?)?;
        let reply = chat.conversation.messages().last()?;
        reply
            .tools()
            .find(|run| run.state == ToolState::Pending)
            .map(|run| run.call_id.clone())
    }
}

/// Shows `dir` in Finder, Explorer or the desktop's file manager.
fn reveal(dir: &Path) -> std::io::Result<()> {
    let program = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(windows) {
        "explorer"
    } else {
        "xdg-open"
    };
    let mut child = std::process::Command::new(program).arg(dir).spawn()?;
    // Reap it once it exits, so it doesn't linger.
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workdir_prefers_the_chat_then_the_default_then_home() {
        let home = Path::new("/home/me");
        let chat = Path::new("/work/chat");
        let default = Path::new("/work/default");
        assert_eq!(effective_workdir(Some(chat), Some(default), home), chat);
        assert_eq!(effective_workdir(None, Some(default), home), default);
        assert_eq!(effective_workdir(Some(chat), None, home), chat);
        assert_eq!(effective_workdir(None, None, home), home);
    }
}
