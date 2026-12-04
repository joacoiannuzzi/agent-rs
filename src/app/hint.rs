//! Next-message hints: after a reply finishes, a cheap side request guesses
//! what the user will send next, and the empty message box shows it dimmed.
//! Tab (or → in the empty box) puts it in the box; typing anything, sending,
//! switching chats or starting a turn drops it.

use eframe::egui::{self, Key, Modifiers};

use super::AgentApp;
use super::state::Composer;
use crate::chats::ChatId;
use crate::codex::{HintRequest, hint_transcript};
use crate::logging;

/// The hint for one chat: waiting for an answer, or shown.
#[derive(Default)]
pub struct HintState {
    /// Bumped every time hints are dropped, so answers to older requests are ignored.
    request: u64,
    /// The chat the latest request is for.
    chat: Option<ChatId>,
    text: Option<String>,
}

impl HintState {
    /// Drops the hint and any answer still on its way.
    pub fn clear(&mut self) {
        self.request += 1;
        self.chat = None;
        self.text = None;
    }

    /// Starts waiting for a hint for `chat`; returns the request's id.
    fn start(&mut self, chat: &str) -> u64 {
        self.clear();
        self.chat = Some(chat.to_owned());
        self.request
    }

    /// Keeps `text` if it answers the latest request, for `chat`.
    fn receive(&mut self, chat: &str, request: u64, text: String) -> bool {
        if request != self.request || self.chat.as_deref() != Some(chat) {
            return false;
        }
        self.text = Some(text);
        true
    }

    /// The hint to show while `current` is the open chat.
    pub fn visible(&self, current: Option<&str>) -> Option<&str> {
        match (&self.chat, current) {
            (Some(chat), Some(current)) if chat == current => self.text.as_deref(),
            _ => None,
        }
    }

    fn is_empty(&self) -> bool {
        self.chat.is_none() && self.text.is_none()
    }
}

impl AgentApp {
    /// After a turn in the open chat finished, asks the model for a hint,
    /// with the current model at its lightest effort and no tools.
    pub(super) fn request_hint(&mut self, chat_id: &str) {
        self.hint.clear();
        if !self.settings.suggest_next || self.current.as_deref() != Some(chat_id) {
            return;
        }
        let Some(model) = self.current_model() else {
            return;
        };
        let (model, effort) = (model.slug.clone(), model.lightest_effort());
        let Some(transcript) = self
            .chats
            .get(chat_id)
            .and_then(|chat| hint_transcript(chat.conversation.messages()))
        else {
            return;
        };
        let request = self.hint.start(chat_id);
        let hint = HintRequest {
            model,
            effort,
            transcript,
        };
        self.backend
            .generate_hint(chat_id.to_owned(), request, hint);
    }

    /// Shows a hint that arrived, unless it's stale or the user already started typing.
    pub(super) fn on_hint(
        &mut self,
        chat_id: &str,
        request: u64,
        result: Result<Option<String>, String>,
    ) {
        match result {
            Ok(Some(text)) => {
                if self.composer.text.is_empty()
                    && self.composer.attachments.is_empty()
                    && self.hint.receive(chat_id, request, text)
                {
                    return;
                }
                if request == self.hint.request {
                    self.hint.clear();
                }
            }
            // No clear next step: nothing to show.
            Ok(None) => {}
            // A hint is a nicety; nothing for the user to do.
            Err(error) => logging::warn!("Could not suggest a next message: {error}"),
        }
    }

    /// Drops the hint once the user types or attaches anything. Runs every frame.
    pub(super) fn dismiss_hint_if_typed(&mut self) {
        if !self.hint.is_empty()
            && (!self.composer.text.is_empty() || !self.composer.attachments.is_empty())
        {
            self.hint.clear();
        }
    }

    pub(super) fn set_suggest_next(&mut self, on: bool) {
        self.settings.suggest_next = on;
        if !on {
            self.hint.clear();
        }
    }
}

impl Composer {
    /// Puts `hint` in the empty message box when Tab or → is pressed in it.
    /// Returns whether it did.
    pub fn accept_hint(&mut self, ui: &egui::Ui, input_id: egui::Id, hint: &str) -> bool {
        if !self.text.is_empty() || !ui.memory(|m| m.has_focus(input_id)) {
            return false;
        }
        let accepted = ui.input_mut(|i| {
            i.consume_key(Modifiers::NONE, Key::Tab)
                || i.consume_key(Modifiers::NONE, Key::ArrowRight)
        });
        if accepted {
            self.history.reset();
            self.replace_text(ui.ctx(), hint.to_owned());
        }
        accepted
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;

    #[test]
    fn shows_the_latest_answer_for_the_open_chat() {
        let mut hints = HintState::default();
        let id = hints.start("a");
        assert_eq!(hints.visible(Some("a")), None);
        assert!(hints.receive("a", id, "Run the tests".into()));
        assert_eq!(hints.visible(Some("a")), Some("Run the tests"));
        assert_eq!(hints.visible(Some("b")), None);
        assert_eq!(hints.visible(None), None);
        hints.clear();
        assert_eq!(hints.visible(Some("a")), None);
        assert!(hints.is_empty());
    }

    #[test]
    fn drops_stale_answers() {
        let mut hints = HintState::default();
        let old = hints.start("a");
        let new = hints.start("a");
        assert!(!hints.receive("a", old, "old".into()));
        // An answer for another chat with a matching id never shows.
        assert!(!hints.receive("b", new, "other".into()));
        assert!(hints.receive("a", new, "new".into()));
        assert_eq!(hints.visible(Some("a")), Some("new"));

        let late = hints.start("a");
        hints.clear();
        assert!(!hints.receive("a", late, "late".into()));
        assert_eq!(hints.visible(Some("a")), None);
    }

    #[test]
    fn suggestions_are_on_unless_turned_off() {
        assert!(Settings::default().suggest_next);
        let saved: Settings = serde_json::from_str(r#"{"model":"m"}"#).unwrap();
        assert!(saved.suggest_next);
        let off: Settings = serde_json::from_str(r#"{"suggest_next":false}"#).unwrap();
        assert!(!off.suggest_next);
    }
}
