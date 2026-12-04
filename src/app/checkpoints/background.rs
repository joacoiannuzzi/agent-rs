//! Ordered checkpoint jobs and correlated UI completions; no file work runs in a frame.

mod completion;
mod disk;
#[cfg(test)]
mod tests;
pub(super) use disk::Disk;

use std::path::PathBuf;

use super::{
    CheckpointsState, FileChange, FileState, History, RevertDialog, RevertPlan, RevertScope, Review,
};
use crate::chats::ChatId;
use crate::checkpoints::diff::shown_path;
use crate::conversation::Conversation;

pub(super) enum Selection {
    Calls(Vec<String>),
    File(String),
}

pub(super) struct PlanRequest {
    pub id: ChatId,
    pub calls: Vec<String>,
    pub scope: RevertScope,
    pub base: PathBuf,
    pub message: usize,
    pub rewind: bool,
    pub conversation: Conversation,
}

pub(super) enum Event {
    History {
        id: ChatId,
        history: History,
        error: Option<String>,
    },
    Review {
        id: ChatId,
        request: u64,
        review: Review,
    },
    Plan {
        id: ChatId,
        request: u64,
        dialog: Option<RevertDialog>,
    },
    Reverted {
        id: ChatId,
        message: usize,
        rewind: bool,
        snapshot: Conversation,
        history: History,
        errors: Vec<String>,
    },
    Deleted(Option<String>),
    Failed {
        id: ChatId,
        request: u64,
        error: String,
    },
}

impl CheckpointsState {
    pub fn is_applying(&self) -> bool {
        self.applying.is_some()
    }

    pub fn close_dialogs(&mut self) {
        self.request += 1;
        self.pending = None;
        self.review = None;
        self.revert = None;
    }

    fn request(&mut self, id: &str) -> u64 {
        self.close_dialogs();
        self.pending = Some((id.into(), self.request));
        self.request
    }

    pub(super) fn record(
        &self,
        id: &str,
        call: &str,
        owner: Option<&str>,
        changes: Vec<FileChange>,
    ) -> Result<(), String> {
        let (id, call, owner) = (id.to_owned(), call.to_owned(), owner.map(str::to_owned));
        self.worker.submit(move |disk| {
            let error = disk.record(&id, &call, owner.as_deref(), &changes).err();
            report(error.as_deref());
            Event::History {
                history: disk.history(&id).clone(),
                id,
                error,
            }
        })
    }

    pub(super) fn forget(&mut self, id: &str) -> Result<(), String> {
        self.histories.remove(id);
        self.forgotten.insert(id.into());
        if self.pending.as_ref().is_some_and(|(chat, _)| chat == id) {
            self.close_dialogs();
        }
        let id = id.to_owned();
        self.worker.submit(move |disk| {
            let error = disk.forget(&id).err();
            report(error.as_deref());
            Event::Deleted(error)
        })
    }

    pub(super) fn review(
        &mut self,
        id: &str,
        selection: Selection,
        mut review: Review,
    ) -> Result<(), String> {
        let request = self.request(id);
        let id = id.to_owned();
        self.worker.submit(move |disk| {
            if let Err(error) = disk.check_loaded(&id) {
                report(Some(&error));
                return Event::Failed { id, request, error };
            }
            let history = disk.history(&id);
            let changes = match selection {
                Selection::Calls(calls) => history.net_changes(calls.iter().map(String::as_str)),
                Selection::File(path) => history.file_changes(&path),
            };
            review.files = disk.diffs(&id, &changes);
            Event::Review {
                id,
                request,
                review,
            }
        })
    }

    pub(super) fn plan(&mut self, plan_request: PlanRequest) -> Result<(), String> {
        let PlanRequest {
            id,
            calls,
            scope,
            base,
            message,
            rewind,
            conversation,
        } = plan_request;
        let request = self.request(&id);
        self.worker.submit(move |disk| {
            if let Err(error) = disk.check_loaded(&id) {
                report(Some(&error));
                return Event::Failed { id, request, error };
            }
            let history = disk.history(&id).clone();
            let ids: Vec<_> = calls.iter().map(String::as_str).collect();
            let dialog = RevertPlan::new(&history, &ids, scope).map(|plan| {
                let shown = |path: &std::path::Path| shown_path(path, &base);
                let observed: Vec<_> = plan
                    .steps
                    .iter()
                    .map(|s| FileState::read(&s.path))
                    .collect();
                let conflicts = plan
                    .conflicts_in(&observed)
                    .iter()
                    .map(|p| shown(p))
                    .collect();
                RevertDialog {
                    files: plan.steps.iter().map(|s| shown(&s.path)).collect(),
                    conflicts,
                    skipped: plan
                        .skipped
                        .iter()
                        .map(|(path, why)| (shown(path), why.clone()))
                        .collect(),
                    observed,
                    history,
                    conversation,
                    plan,
                    chat_id: id.clone(),
                    message,
                    rewind,
                    can_rewind: true,
                }
            });
            Event::Plan {
                id,
                request,
                dialog,
            }
        })
    }

    pub(super) fn apply_revert(
        &mut self,
        dialog: RevertDialog,
        snapshot: Conversation,
    ) -> Result<(), String> {
        self.applying = Some(dialog.chat_id.clone());
        self.close_dialogs();
        let result = self.worker.submit(move |disk| {
            let errors = disk.revert(&dialog);
            for error in &errors {
                report(Some(error));
            }
            Event::Reverted {
                history: disk.history(&dialog.chat_id).clone(),
                id: dialog.chat_id,
                message: dialog.message,
                rewind: dialog.rewind,
                snapshot,
                errors,
            }
        });
        if result.is_err() {
            self.applying = None;
        }
        result
    }

    pub fn flush(&self) -> Result<(), String> {
        self.worker.flush()
    }
}

fn report(error: Option<&str>) {
    if let Some(error) = error {
        crate::logging::error!("Checkpoint persistence: {error}");
    }
}
