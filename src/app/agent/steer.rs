//! Steering: messages the user sends while a turn runs. They wait in a queue
//! and join the turn at its next step, once the round streaming now and its
//! tool calls are done, so the model reads them alongside its tool results
//! and keeps going. A turn that would have ended picks them up instead of
//! stopping. A turn that stops, fails or pauses hands them back to the
//! message box, unsent.

use crate::app::AgentApp;
use crate::attachment::Attachment;
use crate::chats::ChatId;

/// A message waiting for its chat's turn to reach its next step.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::app) struct Queued {
    pub chat_id: ChatId,
    /// What the user typed, and the files they attached, to give back.
    pub typed: String,
    pub typed_files: Vec<Attachment>,
    /// The same with `/skill` commands expanded and `@path` files attached,
    /// as the model gets it.
    pub text: String,
    pub files: Vec<Attachment>,
}

impl Queued {
    /// Several queued messages as one, in the order they were sent.
    fn merge(items: Vec<Queued>) -> Option<Queued> {
        let mut items = items.into_iter();
        let mut merged = items.next()?;
        for next in items {
            merged.typed = join(&merged.typed, &next.typed);
            merged.text = join(&merged.text, &next.text);
            merged.typed_files.extend(next.typed_files);
            merged.files.extend(next.files);
        }
        Some(merged)
    }
}

/// Two messages' text, a blank line apart, skipping empty ones.
fn join(a: &str, b: &str) -> String {
    match (a.is_empty(), b.is_empty()) {
        (true, _) => b.to_owned(),
        (_, true) => a.to_owned(),
        _ => format!("{a}\n\n{b}"),
    }
}

/// The messages waiting to steer a turn, oldest first.
#[derive(Default)]
pub(in crate::app) struct SteerQueue {
    items: Vec<Queued>,
}

impl SteerQueue {
    pub fn push(&mut self, item: Queued) {
        self.items.push(item);
    }

    /// Puts a message back at the front, as the next to go.
    pub fn push_front(&mut self, item: Queued) {
        self.items.insert(0, item);
    }

    /// What the user typed for each message waiting in `chat_id`, oldest first.
    pub fn texts(&self, chat_id: Option<&str>) -> Vec<String> {
        self.items
            .iter()
            .filter(|q| Some(q.chat_id.as_str()) == chat_id)
            .map(|q| match (q.typed.trim().is_empty(), q.typed_files.len()) {
                (false, _) => q.typed.clone(),
                (true, 1) => q.typed_files[0].name.clone(),
                (true, n) => format!("{n} files"),
            })
            .collect()
    }

    /// Every message waiting in `chat_id`, merged into one.
    pub fn take(&mut self, chat_id: &str) -> Option<Queued> {
        let (taken, kept) = std::mem::take(&mut self.items)
            .into_iter()
            .partition(|q| q.chat_id == chat_id);
        self.items = kept;
        Queued::merge(taken)
    }

    /// The `index`th message waiting in `chat_id`, taken out of the queue.
    pub fn remove(&mut self, chat_id: &str, index: usize) -> Option<Queued> {
        let position = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, q)| q.chat_id == chat_id)
            .nth(index)?
            .0;
        Some(self.items.remove(position))
    }

    /// Drops what waits in a chat that is going away.
    pub fn forget(&mut self, chat_id: &str) {
        self.items.retain(|q| q.chat_id != chat_id);
    }
}

impl AgentApp {
    /// Queues a message sent to the open chat while its turn runs.
    /// `typed` and `typed_files` are what the user sent, before skill
    /// commands and `@path` mentions were expanded.
    pub(super) fn queue_message(
        &mut self,
        typed: String,
        typed_files: Vec<Attachment>,
        text: String,
        files: Vec<Attachment>,
    ) {
        let Some(chat_id) = self.current.clone() else {
            return;
        };
        self.steering.push(Queued {
            chat_id,
            typed,
            typed_files,
            text,
            files,
        });
    }

    /// Called between rounds: if messages wait for this chat, the turn takes
    /// them in (after the user's UserPromptSubmit hooks, if any) and goes on.
    /// Returns whether it did, so the turn neither ends nor starts the
    /// round it would have.
    pub(super) fn steer_turn(&mut self, chat_id: &str) -> bool {
        if !self.turn.between_rounds() {
            return false;
        }
        let Some(queued) = self.steering.take(chat_id) else {
            return false;
        };
        if !self.start_steer_hooks(chat_id, queued.clone()) {
            self.deliver_steering(queued, None);
        }
        true
    }

    /// Adds a queued message to its chat's turn, with what the hooks added,
    /// and starts the next round.
    pub(super) fn deliver_steering(&mut self, queued: Queued, hook_context: Option<String>) {
        let id = queued.chat_id.clone();
        if self.streaming.as_deref() != Some(id.as_str()) {
            // The turn ended meanwhile: the message goes back unsent.
            self.steering.push_front(queued);
            self.return_queued(&id);
            return;
        }
        // The user is here: the chat may wake for task news again.
        self.wakes.remove(&id);
        let news = self.tasks.take_news(&id);
        let Some(chat) = self.chats.get_mut(&id) else {
            return;
        };
        if !chat
            .conversation
            .steer(news, queued.text, queued.files, hook_context)
        {
            return;
        }
        self.chats.touch(&id);
        self.persist(&id);
        self.turn.steer();
        if !self.compact_before_send(&id) {
            self.request_round(&id);
        }
    }

    /// Puts the messages queued in `chat_id` back in the message box, if that
    /// chat is open and no turn runs there; otherwise they keep waiting.
    pub(in crate::app) fn return_queued(&mut self, chat_id: &str) {
        if self.current.as_deref() != Some(chat_id) || self.streaming.as_deref() == Some(chat_id) {
            return;
        }
        if let Some(queued) = self.steering.take(chat_id) {
            self.composer
                .restore_submission(queued.typed, queued.typed_files);
        }
    }

    /// Takes one queued message of the open chat back into the message box,
    /// to edit or drop it.
    pub(in crate::app) fn unqueue_message(&mut self, index: usize) {
        let Some(chat_id) = self.current.clone() else {
            return;
        };
        if let Some(queued) = self.steering.remove(&chat_id, index) {
            self.composer
                .restore_submission(queued.typed, queued.typed_files);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attachment::AttachmentContent;

    fn queued(chat: &str, text: &str) -> Queued {
        Queued {
            chat_id: chat.into(),
            typed: text.into(),
            typed_files: Vec::new(),
            text: format!("{text}!"),
            files: Vec::new(),
        }
    }

    fn file(name: &str) -> Attachment {
        Attachment {
            name: name.into(),
            path: None,
            content: AttachmentContent::Text("x".into()),
        }
    }

    #[test]
    fn takes_every_message_of_one_chat_merged_in_order() {
        let mut queue = SteerQueue::default();
        queue.push(queued("a", "first"));
        queue.push(queued("b", "other chat"));
        let mut second = queued("a", "second");
        second.files.push(file("notes.md"));
        queue.push(second);
        assert_eq!(queue.texts(Some("a")), ["first", "second"]);

        let merged = queue.take("a").unwrap();
        assert_eq!(merged.typed, "first\n\nsecond");
        assert_eq!(merged.text, "first!\n\nsecond!");
        assert_eq!(merged.files, [file("notes.md")]);
        assert!(queue.texts(Some("a")).is_empty());
        assert_eq!(queue.take("a"), None);
        assert_eq!(queue.texts(Some("b")), ["other chat"]);
    }

    #[test]
    fn merging_skips_empty_text_and_labels_file_only_messages() {
        let mut queue = SteerQueue::default();
        let mut files = queued("a", "");
        files.text.clear();
        files.typed_files = vec![file("a.png")];
        queue.push(files.clone());
        files.typed_files.push(file("b.png"));
        queue.push(files);
        queue.push(queued("a", "look"));
        assert_eq!(queue.texts(Some("a")), ["a.png", "2 files", "look"]);
        let merged = queue.take("a").unwrap();
        assert_eq!(merged.typed, "look");
        assert_eq!(merged.text, "look!");
        assert_eq!(merged.typed_files.len(), 3);
    }

    #[test]
    fn removes_by_position_within_the_chat_and_forgets_deleted_chats() {
        let mut queue = SteerQueue::default();
        queue.push(queued("b", "b1"));
        queue.push(queued("a", "a1"));
        queue.push(queued("a", "a2"));
        assert_eq!(queue.remove("a", 1).map(|q| q.typed), Some("a2".into()));
        assert_eq!(queue.remove("a", 1), None);
        queue.push_front(queued("a", "a0"));
        assert_eq!(queue.texts(Some("a")), ["a0", "a1"]);
        queue.forget("a");
        assert!(queue.texts(Some("a")).is_empty());
        assert_eq!(queue.texts(Some("b")), ["b1"]);
        assert!(queue.texts(None).is_empty());
    }
}
