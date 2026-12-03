//! Transcript actions: editing a message, regenerating a reply and branching a chat.

use super::AgentApp;
use crate::conversation::Role;

impl AgentApp {
    /// Replaces user message `index` in the open chat with `text` and sends it
    /// again. The message and everything after it are dropped first.
    pub(super) fn edit_message(&mut self, index: usize, text: String) {
        self.resend_from(index, text);
    }

    /// Drops reply `index`, which must be the open chat's last message, and
    /// sends the user message it answered again.
    pub(super) fn regenerate(&mut self, index: usize) {
        let Some(chat) = self.current.as_deref().and_then(|id| self.chats.get(id)) else {
            return;
        };
        let conversation = &chat.conversation;
        let messages = conversation.messages();
        let is_last_reply = index + 1 == messages.len() && messages[index].role == Role::Assistant;
        if !is_last_reply {
            return;
        }
        let Some(prompt) = conversation.prompt_for(index) else {
            return;
        };
        if messages[prompt].notice {
            return self.reanswer_notice(index);
        }
        // A skill attached with `/name` is attached again.
        let text = crate::skills::prompt::command_text(
            &messages[prompt].text(),
            &messages[prompt].attachments,
        );
        self.resend_from(prompt, text);
    }

    /// Drops reply `index` to background task news and has the model answer
    /// the news again; the news itself is the app's, so it isn't resent.
    fn reanswer_notice(&mut self, index: usize) {
        let Some(id) = self.current.clone() else {
            return;
        };
        if self.current_model().is_none() || self.is_current_streaming() {
            return;
        }
        self.stop_turn();
        let Some(chat) = self.chats.get_mut(&id) else {
            return;
        };
        chat.conversation.truncate(index);
        chat.conversation.start_reply();
        self.persist(&id);
        self.hint.clear();
        self.streaming = Some(id.clone());
        self.rounds = 0;
        self.request_round(&id);
    }

    /// Opens a new chat with a copy of the open chat's messages up to and
    /// including `index`.
    pub(super) fn branch_from(&mut self, index: usize) {
        let Some(source) = self.current.as_deref().and_then(|id| self.chats.get(id)) else {
            return;
        };
        if index >= source.conversation.messages().len() {
            return;
        }
        let conversation = source.conversation.clone_up_to(index);
        let title = format!("{} (branch)", source.title);
        let id = self.chats.create(&title);
        if let Some(chat) = self.chats.get_mut(&id) {
            chat.title = title;
            chat.conversation = conversation;
            // Keeps the branch's title: the model isn't asked to name it.
            chat.auto_titled = true;
        }
        self.persist(&id);
        self.open_chat(Some(id));
    }

    /// Drops user message `index` and everything after it, then sends `text`
    /// in its place. Does nothing if the message can't be sent now, so a
    /// failed send never loses messages.
    fn resend_from(&mut self, index: usize, text: String) {
        if text.trim().is_empty() || self.current_model().is_none() || self.is_current_streaming() {
            return;
        }
        let Some(chat) = self
            .current
            .as_deref()
            .and_then(|id| self.chats.get_mut(id))
        else {
            return;
        };
        let conversation = &mut chat.conversation;
        if conversation
            .messages()
            .get(index)
            .is_none_or(|m| m.role != Role::User || m.notice)
        {
            return;
        }
        conversation.truncate(index);
        self.send(text);
    }
}
