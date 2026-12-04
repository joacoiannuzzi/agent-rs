//! Applies disk acknowledgements without losing chats or undo data on failed deletes.

use super::AgentApp;
use super::action::Action;
use crate::backend::{BackendEvent, ToolEvent};
use crate::chats::worker::Event;

impl AgentApp {
    /// Final effects are handled without starting task-news turns or network work.
    pub(super) fn shutdown_persistence(&mut self) {
        self.stop_turn();
        for event in self.backend.shutdown_work() {
            match event {
                BackendEvent::Tool {
                    operation,
                    event: ToolEvent::PatchFinished(output),
                } => self.record_patch(&operation, &output.changes),
                BackendEvent::TaskPatch {
                    operation,
                    call_id,
                    changes,
                } => {
                    self.record_task_patch(&operation, &call_id, &changes);
                }
                _ => {}
            }
        }
        self.flush_persistence();
    }

    /// Navigation stays usable while files are restored, but no new tool work starts.
    pub(super) fn persistence_busy(&self) -> bool {
        self.checkpoints.is_applying()
            || self
                .current
                .as_deref()
                .is_some_and(|id| self.chats.is_deleting(id))
    }

    pub(super) fn persistence_allows(&mut self, action: &Action) -> bool {
        let mutates = matches!(
            action,
            Action::Send(_)
                | Action::SendWithAttachments(..)
                | Action::EditMessage { .. }
                | Action::Regenerate(_)
                | Action::ContinueTurn
                | Action::ApproveTool(_)
                | Action::AlwaysAllowTool(_)
                | Action::DeleteChat(_)
                | Action::Checkpoint(_)
                | Action::CompactConversation
                | Action::SendTaskInput(..)
        );
        if self.persistence_busy() && mutates {
            self.notice = Some("Wait for the pending file operation to finish.".into());
            return false;
        }
        true
    }

    /// A send may already have consumed the composer earlier in this frame.
    pub(super) fn restore_blocked_input(&mut self, action: Action) {
        match action {
            Action::Send(text) => self.composer.restore_submission(text, Vec::new()),
            Action::SendWithAttachments(text, files) => {
                self.composer.restore_submission(text, files);
            }
            Action::EditMessage { index, text } => self.transcript.restore_edit(index, text),
            _ => {}
        }
    }

    pub(super) fn poll_persistence(&mut self) {
        for event in self.chats.poll() {
            match event {
                Event::Loaded(_, errors) if !errors.is_empty() => {
                    self.notice = Some(errors.join("\n"));
                }
                Event::Loaded(_, _) if self.notice.as_deref() == Some("Loading saved chats…") => {
                    self.notice = None;
                }
                Event::Saved {
                    id,
                    revision,
                    result: Err(error),
                } => {
                    self.notice = Some(format!(
                        "Could not save chat {id} (revision {revision}): {error}"
                    ));
                }
                Event::Deleted { id, result: Ok(()) } => {
                    if self.current.as_deref() == Some(&id) {
                        self.open_chat(None);
                    }
                    self.forget_checkpoints(&id);
                }
                Event::Deleted {
                    result: Err(error), ..
                } => self.notice = Some(error),
                _ => {}
            }
        }
    }

    /// Shutdown only: finish disk jobs, then process deletes before draining checkpoints.
    pub(super) fn flush_persistence(&mut self) {
        if let Err(error) = self.chats.flush() {
            crate::logging::error!("{error}");
        }
        self.poll_persistence();
        if let Err(error) = self.checkpoints.flush() {
            crate::logging::error!("{error}");
        }
        self.poll_checkpoints(true);
        // A completed revert may have queued the rewound chat snapshot.
        if let Err(error) = self.chats.flush() {
            crate::logging::error!("{error}");
        }
        self.poll_persistence();
    }
}
