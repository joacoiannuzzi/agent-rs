//! Applies checkpoint results only to their chat and request, preserving rewind safety.

use super::Event;
use crate::app::AgentApp;
use crate::app::settings_ui::Alert;

impl AgentApp {
    pub(in crate::app) fn checkpoint_chat_busy(&self, id: &str) -> bool {
        self.streaming.is_some()
            || self.backend.has_pending_effects()
            || self
                .chats
                .iter()
                .any(|chat| self.tasks.for_chat(&chat.id).any(|task| task.is_running()))
            || self.chats.is_deleting(id)
            || self.checkpoints.applying.is_some()
    }

    pub(in crate::app) fn poll_checkpoints(&mut self, closing: bool) {
        for event in self.checkpoints.worker.poll() {
            match event {
                Event::History { id, history, error } => {
                    if !self.checkpoints.forgotten.contains(&id) {
                        self.checkpoints.histories.insert(id, history);
                    }
                    if let Some(error) = error {
                        self.notice = Some(error);
                    }
                }
                Event::Review {
                    id,
                    request,
                    review,
                } => {
                    if self.accept_checkpoint(&id, request) {
                        if review.files.is_empty() {
                            if let Some(message) = review.message {
                                self.transcript.reveal(message);
                            }
                        } else {
                            self.checkpoints.review = Some(review);
                        }
                    }
                }
                Event::Plan {
                    id,
                    request,
                    dialog,
                } => {
                    if self.accept_checkpoint(&id, request) {
                        self.checkpoints.revert = dialog;
                    }
                }
                Event::Reverted {
                    id,
                    message,
                    rewind,
                    snapshot,
                    history,
                    mut errors,
                } => {
                    self.checkpoints.applying = None;
                    if !self.checkpoints.forgotten.contains(&id) {
                        self.checkpoints.histories.insert(id.clone(), history);
                    }
                    if rewind && errors.is_empty() {
                        if !self.checkpoint_chat_busy(&id)
                            && self
                                .chats
                                .get(&id)
                                .is_some_and(|chat| chat.conversation == snapshot)
                        {
                            if let Err(error) = self.rewind_chat(&id, message, closing) {
                                errors.push(error);
                            }
                        } else {
                            errors.push("Files were reverted, but the conversation changed; it was not rewound.".into());
                        }
                    }
                    if !errors.is_empty() {
                        self.settings_ui.alert = Some(Alert {
                            title: "File revert".into(),
                            message: errors.join("\n"),
                        });
                    }
                }
                Event::Deleted(Some(error)) => self.notice = Some(error),
                Event::Deleted(None) => {}
                Event::Failed { id, request, error } => {
                    if self.accept_checkpoint(&id, request) {
                        self.notice = Some(error);
                    }
                }
            }
        }
    }

    fn accept_checkpoint(&mut self, id: &str, request: u64) -> bool {
        if self
            .checkpoints
            .pending
            .as_ref()
            .is_some_and(|(chat, generation)| chat == id && *generation == request)
        {
            self.checkpoints.pending = None;
            return self.current.as_deref() == Some(id) && !self.checkpoints.forgotten.contains(id);
        }
        false
    }
}
