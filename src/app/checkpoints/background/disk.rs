//! Worker-owned checkpoint histories, blobs and guarded file restoration.

use std::collections::{HashMap, HashSet};

use super::super::RevertDialog;
use crate::checkpoints::diff::FileDiff;
use crate::checkpoints::{CheckpointStore, FileChange, FileState, History, NetChange};

pub(in crate::app::checkpoints) struct Disk {
    store: Option<CheckpointStore>,
    histories: HashMap<String, History>,
    deleted: HashSet<String>,
    load_errors: HashMap<String, String>,
}

impl Disk {
    pub fn new(store: Option<CheckpointStore>) -> Self {
        Self {
            store,
            histories: HashMap::new(),
            deleted: HashSet::new(),
            load_errors: HashMap::new(),
        }
    }

    pub fn history(&mut self, id: &str) -> &mut History {
        self.store_and_history(id).1
    }

    pub fn store_and_history(&mut self, id: &str) -> (Option<&CheckpointStore>, &mut History) {
        let history = self.histories.entry(id.into()).or_insert_with(|| {
            if self.deleted.contains(id) {
                return History::default();
            }
            match self
                .store
                .as_ref()
                .map_or(Ok(History::default()), |s| s.try_load(id))
            {
                Ok(history) => history,
                Err(error) => {
                    self.load_errors.insert(id.into(), error);
                    History::default()
                }
            }
        });
        (self.store.as_ref(), history)
    }

    pub fn record(
        &mut self,
        id: &str,
        call: &str,
        owner: Option<&str>,
        changes: &[FileChange],
    ) -> Result<(), String> {
        if self.deleted.contains(id) {
            return Ok(());
        }
        self.check_loaded(id)?;
        let (store, history) = self.store_and_history(id);
        let store = store.ok_or("File history isn't saved on this computer.")?;
        store.record(id, history, call, owner, changes)
    }

    pub fn forget(&mut self, id: &str) -> Result<(), String> {
        // The chat deletion already committed. Never accept late patch events again,
        // even if removing orphaned checkpoint files itself fails.
        self.deleted.insert(id.into());
        self.histories.remove(id);
        self.load_errors.remove(id);
        self.store.as_ref().map_or(Ok(()), |store| store.delete(id))
    }

    pub fn diffs(&self, id: &str, changes: &[NetChange]) -> Vec<FileDiff> {
        let get = |stored| match &self.store {
            Some(store) => store.get(id, stored).unwrap_or_else(FileState::Skipped),
            None => FileState::Skipped("file history isn't saved on this computer".into()),
        };
        changes
            .iter()
            .map(|change| {
                let mut diff = FileDiff::new(
                    change.path.clone(),
                    change.moved_from.clone(),
                    &get(&change.before),
                    &get(&change.after),
                );
                diff.reverted = change.reverted;
                diff
            })
            .collect()
    }

    pub fn revert(&mut self, dialog: &RevertDialog) -> Vec<String> {
        if self.deleted.contains(&dialog.chat_id) {
            return vec!["The chat was deleted; no files were reverted.".into()];
        }
        if let Err(error) = self.check_loaded(&dialog.chat_id) {
            return vec![error];
        }
        let (store, history) = self.store_and_history(&dialog.chat_id);
        let Some(store) = store else {
            return vec!["File history isn't saved on this computer.".into()];
        };
        if *history != dialog.history
            || dialog
                .plan
                .steps
                .iter()
                .zip(&dialog.observed)
                .any(|(step, state)| FileState::read(&step.path) != *state)
            || dialog.observed.len() != dialog.plan.steps.len()
        {
            return vec!["Files or their history changed since confirmation. Review the changes and try again; no files were reverted.".into()];
        }
        dialog.plan.apply(store, &dialog.chat_id, history)
    }

    pub fn check_loaded(&mut self, id: &str) -> Result<(), String> {
        self.history(id);
        self.load_errors.get(id).cloned().map_or(Ok(()), Err)
    }
}
