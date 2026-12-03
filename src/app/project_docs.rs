//! Project instructions in the app: the `AGENTS.md` and `CLAUDE.md` files
//! for each chat folder, read off the UI thread and kept per folder, looked
//! for again every few seconds while a chat in that folder is open or
//! running, and added to the system prompt of the chat and its sub-agents.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use eframe::egui;

use super::AgentApp;
use crate::project_docs::{self, DocFile, ProjectDocs};

/// A folder's files are read again once they are this old, so edits reach
/// the next request without blocking a frame on disk.
const RESCAN_AFTER: Duration = Duration::from_secs(10);

/// The instructions found per folder, and the reads in progress.
pub struct ProjectDocsState {
    found: HashMap<PathBuf, (Instant, ProjectDocs)>,
    scanning: HashSet<PathBuf>,
    ctx: egui::Context,
    tx: Sender<(PathBuf, ProjectDocs)>,
    rx: Receiver<(PathBuf, ProjectDocs)>,
}

impl ProjectDocsState {
    pub fn new(ctx: egui::Context) -> Self {
        let (tx, rx) = channel();
        Self {
            found: HashMap::new(),
            scanning: HashSet::new(),
            ctx,
            tx,
            rx,
        }
    }

    /// Reads `dir`'s instructions on a background thread unless they are
    /// fresh or already being read.
    fn ensure(&mut self, dir: PathBuf) {
        let fresh = self
            .found
            .get(&dir)
            .is_some_and(|(at, _)| at.elapsed() < RESCAN_AFTER);
        if fresh || self.scanning.contains(&dir) {
            return;
        }
        self.scanning.insert(dir.clone());
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let docs =
                project_docs::discover(dirs::home_dir().as_deref(), &dir, project_docs::MAX_BYTES);
            let _ = tx.send((dir, docs));
            ctx.request_repaint();
        });
    }

    fn get(&self, dir: &Path) -> Option<&ProjectDocs> {
        self.found.get(dir).map(|(_, docs)| docs)
    }
}

impl AgentApp {
    /// Runs every frame: keeps what finished reading, and reads again the
    /// folders of the open chat and of the chat with a turn in progress.
    pub(super) fn poll_project_docs(&mut self) {
        while let Ok((dir, docs)) = self.project_docs.rx.try_recv() {
            self.project_docs.scanning.remove(&dir);
            self.project_docs.found.insert(dir, (Instant::now(), docs));
        }
        if !self.settings.project_instructions {
            return;
        }
        let open = self.current_workdir();
        self.project_docs.ensure(open);
        if let Some(id) = self.streaming.clone() {
            let dir = self.workdir_for(Some(&id));
            self.project_docs.ensure(dir);
        }
    }

    /// The instructions files for a chat working in `workdir`; `None` while
    /// they are turned off (an empty list until the first read finishes).
    pub(super) fn project_doc_files(&self, workdir: &Path) -> Option<&[DocFile]> {
        if !self.settings.project_instructions {
            return None;
        }
        Some(self.project_docs.get(workdir).map_or(&[], |d| &d.files))
    }

    /// The instructions section of the system prompt for a chat working in
    /// `workdir`; empty when there are none or they are turned off.
    pub(super) fn project_docs_section(&self, workdir: &Path) -> String {
        if !self.settings.project_instructions {
            return String::new();
        }
        self.project_docs
            .get(workdir)
            .map(ProjectDocs::prompt_section)
            .unwrap_or_default()
    }

    pub(super) fn set_project_instructions(&mut self, on: bool) {
        self.settings.project_instructions = on;
    }
}

#[cfg(test)]
mod tests {
    use crate::settings::Settings;

    #[test]
    fn project_instructions_are_on_by_default_and_saved() {
        assert!(Settings::default().project_instructions);
        let off: Settings = serde_json::from_str(r#"{"project_instructions":false}"#).unwrap();
        assert!(!off.project_instructions);
        let old: Settings = serde_json::from_str("{}").unwrap();
        assert!(old.project_instructions);
    }
}
