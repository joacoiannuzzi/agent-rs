//! Putting files back to how they were before a turn's patches.
//!
//! Reverting a turn rewinds each file it changed to its state just before the
//! turn, which also undoes later turns' changes to those files (and follows a
//! file a later patch moved). Changes already reverted are left out, so
//! reverting twice, or reverting an older turn after a newer one, works out.

use std::collections::HashSet;
use std::path::PathBuf;

use super::{CheckpointStore, FileState, History, Stored};

/// Which files a revert puts back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RevertScope {
    /// The files the turn changed, wherever later patches moved them.
    Turn,
    /// Every file changed from the turn on, as when the chat is rewound too.
    Everything,
}

/// One file to put back.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub path: PathBuf,
    /// The state to put back.
    pub restore: Stored,
    /// What the last patch left there; the file should still be this.
    pub expected: Stored,
    /// The edits this undoes: (record index, edit index).
    edits: Vec<(usize, usize)>,
}

/// What reverting some patches takes.
#[derive(Clone, Debug, PartialEq)]
pub struct RevertPlan {
    pub steps: Vec<Step>,
    /// Files that can't be put back, and why.
    pub skipped: Vec<(PathBuf, String)>,
}

impl RevertPlan {
    /// The plan for reverting the patches of `call_ids` (a turn's patch
    /// calls); `None` when none of their changes is still in place.
    pub fn new(history: &History, call_ids: &[&str], scope: RevertScope) -> Option<Self> {
        let ids: HashSet<&str> = call_ids.iter().copied().collect();
        let records = &history.records;
        let start = records
            .iter()
            .position(|r| r.is_from(&ids) && r.edits.iter().any(|e| !e.reverted))?;
        // Edits still in place from the turn on, with their indices.
        let live: Vec<(usize, usize)> = (start..records.len())
            .flat_map(|ri| (0..records[ri].edits.len()).map(move |ei| (ri, ei)))
            .filter(|&(ri, ei)| !records[ri].edits[ei].reverted)
            .collect();
        let edit = |&(ri, ei): &(usize, usize)| &records[ri].edits[ei];

        let mut paths: Vec<PathBuf> = Vec::new();
        for at in &live {
            let in_scope = match scope {
                RevertScope::Turn => records[at.0].is_from(&ids),
                RevertScope::Everything => true,
            };
            let followed = edit(at)
                .moved_from
                .as_ref()
                .is_some_and(|f| paths.contains(f));
            if (in_scope || followed) && !paths.contains(&edit(at).path) {
                paths.push(edit(at).path.clone());
            }
        }

        let mut plan = RevertPlan {
            steps: Vec::new(),
            skipped: Vec::new(),
        };
        for path in paths {
            let edits: Vec<(usize, usize)> = live
                .iter()
                .copied()
                .filter(|at| edit(at).path == path)
                .collect();
            let (Some(first), Some(last)) = (edits.first(), edits.last()) else {
                continue;
            };
            match &edit(first).before {
                Stored::Skipped { reason } => plan.skipped.push((path, reason.clone())),
                restore => plan.steps.push(Step {
                    restore: restore.clone(),
                    expected: edit(last).after.clone(),
                    path,
                    edits,
                }),
            }
        }
        Some(plan)
    }

    /// Files that changed since the patches wrote them (edited by the user or
    /// a shell command), which putting back would overwrite.
    #[cfg(test)]
    pub fn conflicts(&self) -> Vec<PathBuf> {
        let states: Vec<_> = self
            .steps
            .iter()
            .map(|s| FileState::read(&s.path))
            .collect();
        self.conflicts_in(&states)
    }

    /// Computes conflicts from the same file snapshots shown in the confirmation.
    pub fn conflicts_in(&self, states: &[FileState]) -> Vec<PathBuf> {
        self.steps
            .iter()
            .zip(states)
            .filter(|(step, state)| !match (state, &step.expected) {
                (FileState::Missing, Stored::Missing) => true,
                (FileState::Contents(bytes), Stored::Blob { hash, .. }) => {
                    super::hash(bytes) == *hash
                }
                _ => false,
            })
            .map(|(step, _)| step.path.clone())
            .collect()
    }

    /// Puts the files back, marks what was undone in `history` and saves it.
    /// Returns a line per file that couldn't be put back.
    pub fn apply(
        &self,
        store: &CheckpointStore,
        chat_id: &str,
        history: &mut History,
    ) -> Vec<String> {
        let mut errors = Vec::new();
        for step in &self.steps {
            match restore(store, chat_id, step) {
                Ok(()) => {
                    for &(ri, ei) in &step.edits {
                        if let Some(edit) = history
                            .records
                            .get_mut(ri)
                            .and_then(|r| r.edits.get_mut(ei))
                        {
                            edit.reverted = true;
                        }
                    }
                }
                Err(e) => errors.push(format!("{}: {e}", step.path.display())),
            }
        }
        if let Err(e) = store.save(chat_id, history) {
            errors.push(e);
        }
        errors
    }
}

/// Writes one file's earlier state back.
fn restore(store: &CheckpointStore, chat_id: &str, step: &Step) -> Result<(), String> {
    match store.get(chat_id, &step.restore)? {
        FileState::Missing => match std::fs::remove_file(&step.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("couldn't delete it ({e})")),
        },
        FileState::Contents(bytes) => {
            if let Some(parent) = step.path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("couldn't create its folder ({e})"))?;
            }
            std::fs::write(&step.path, bytes).map_err(|e| format!("couldn't write it ({e})"))
        }
        FileState::Skipped(reason) => Err(format!("no copy was kept: {reason}")),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::checkpoints::tests::temp_dir;
    use crate::tools::patch;

    /// A chat folder, its checkpoint store and history, applying patches like the app.
    struct Bench {
        dir: PathBuf,
        store: CheckpointStore,
        history: History,
        calls: usize,
    }

    impl Bench {
        fn new(name: &str) -> Self {
            let dir = temp_dir(name);
            let store = CheckpointStore::at(dir.join(".checkpoints"));
            Self {
                dir,
                store,
                history: History::default(),
                calls: 0,
            }
        }

        /// Applies a patch (its body, without the Begin/End lines) and
        /// records it. Returns its call id.
        fn patch(&mut self, body: &str) -> String {
            let text = format!("*** Begin Patch\n{body}\n*** End Patch");
            let output = patch::apply(&text, &self.dir);
            assert!(output.success, "{}", output.summary);
            self.calls += 1;
            let call_id = format!("call_{}", self.calls);
            self.store
                .record("chat", &mut self.history, &call_id, None, &output.changes)
                .unwrap();
            call_id
        }

        fn write(&self, name: &str, text: &str) {
            std::fs::write(self.dir.join(name), text).unwrap();
        }

        fn read(&self, name: &str) -> Option<String> {
            std::fs::read_to_string(self.dir.join(name)).ok()
        }

        fn plan(&self, calls: &[&str], scope: RevertScope) -> RevertPlan {
            RevertPlan::new(&self.history, calls, scope).expect("something to revert")
        }

        fn revert(&mut self, calls: &[&str], scope: RevertScope) {
            let plan = self.plan(calls, scope);
            assert!(plan.conflicts().is_empty(), "{:?}", plan.conflicts());
            let errors = plan.apply(&self.store, "chat", &mut self.history);
            assert!(errors.is_empty(), "{errors:?}");
        }
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn reverts_adds_updates_deletes_and_moves() {
        let mut b = Bench::new("round-trip");
        b.write("keep.txt", "one\ntwo\n");
        b.write("gone.txt", "bye\n");
        b.write("old.txt", "x\n");
        let call = b.patch(
            "*** Add File: dir/new.txt\n+hi\n\
             *** Update File: keep.txt\n@@\n one\n-two\n+2\n\
             *** Delete File: gone.txt\n\
             *** Update File: old.txt\n*** Move to: moved.txt\n@@\n-x\n+y",
        );
        assert_eq!(b.read("keep.txt").as_deref(), Some("one\n2\n"));
        assert_eq!(b.read("moved.txt").as_deref(), Some("y\n"));

        b.revert(&[&call], RevertScope::Turn);
        assert_eq!(b.read("dir/new.txt"), None);
        assert_eq!(b.read("keep.txt").as_deref(), Some("one\ntwo\n"));
        assert_eq!(b.read("gone.txt").as_deref(), Some("bye\n"));
        assert_eq!(b.read("old.txt").as_deref(), Some("x\n"));
        assert_eq!(b.read("moved.txt"), None);
        assert!(b.history.records[0].edits.iter().all(|e| e.reverted));
        assert_eq!(b.store.load("chat"), b.history, "saved as reverted");
        // Nothing is left to revert.
        assert!(RevertPlan::new(&b.history, &[&call], RevertScope::Turn).is_none());
    }

    #[test]
    fn an_earlier_turn_rewinds_later_changes_to_its_files() {
        let mut b = Bench::new("rewind");
        b.write("a.txt", "a0\n");
        b.write("other.txt", "o0\n");
        let first = b.patch("*** Update File: a.txt\n@@\n-a0\n+a1");
        let second = b.patch(
            "*** Update File: a.txt\n*** Move to: b.txt\n@@\n-a1\n+a2\n\
             *** Update File: other.txt\n@@\n-o0\n+o1",
        );

        let plan = b.plan(&[&first], RevertScope::Turn);
        let paths: Vec<&Path> = plan.steps.iter().map(|s| s.path.as_path()).collect();
        assert_eq!(paths, [b.dir.join("a.txt"), b.dir.join("b.txt")]);
        b.revert(&[&first], RevertScope::Turn);
        assert_eq!(b.read("a.txt").as_deref(), Some("a0\n"));
        assert_eq!(b.read("b.txt"), None, "the later move is undone too");
        assert_eq!(
            b.read("other.txt").as_deref(),
            Some("o1\n"),
            "other files stay"
        );
        assert_eq!(
            b.history.reverted([second.as_str()]),
            Some(crate::checkpoints::Reverted::Some)
        );

        // Rewinding everything from the second turn takes the rest back.
        b.revert(&[&second], RevertScope::Everything);
        assert_eq!(b.read("other.txt").as_deref(), Some("o0\n"));
    }

    #[test]
    fn reverting_after_a_newer_revert_uses_whats_in_place() {
        let mut b = Bench::new("twice");
        b.write("a.txt", "v0\n");
        let first = b.patch("*** Update File: a.txt\n@@\n-v0\n+v1");
        let second = b.patch("*** Update File: a.txt\n@@\n-v1\n+v2");
        b.revert(&[&second], RevertScope::Turn);
        assert_eq!(b.read("a.txt").as_deref(), Some("v1\n"));
        let third = b.patch("*** Update File: a.txt\n@@\n-v1\n+v3");
        b.revert(&[&first], RevertScope::Turn);
        assert_eq!(b.read("a.txt").as_deref(), Some("v0\n"));
        assert!(RevertPlan::new(&b.history, &[&third], RevertScope::Turn).is_none());
    }

    #[test]
    fn finds_files_changed_since_the_patch() {
        let mut b = Bench::new("conflict");
        b.write("a.txt", "a\n");
        b.write("b.txt", "b\n");
        let call = b.patch(
            "*** Update File: a.txt\n@@\n-a\n+A\n*** Update File: b.txt\n@@\n-b\n+B\n\
             *** Add File: c.txt\n+c",
        );
        assert!(b.plan(&[&call], RevertScope::Turn).conflicts().is_empty());
        b.write("a.txt", "edited by hand\n");
        std::fs::remove_file(b.dir.join("c.txt")).unwrap();
        let plan = b.plan(&[&call], RevertScope::Turn);
        assert_eq!(plan.conflicts(), [b.dir.join("a.txt"), b.dir.join("c.txt")]);
        // Reverting anyway overwrites the hand edit.
        assert!(plan.apply(&b.store, "chat", &mut b.history).is_empty());
        assert_eq!(b.read("a.txt").as_deref(), Some("a\n"));
        assert_eq!(b.read("b.txt").as_deref(), Some("b\n"));
    }

    #[test]
    fn files_without_a_copy_are_skipped() {
        let mut b = Bench::new("skipped");
        let big = "x".repeat(crate::checkpoints::MAX_FILE_BYTES as usize + 1);
        b.write("big.bin", &big);
        b.write("small.txt", "s\n");
        let call = b.patch("*** Delete File: big.bin\n*** Delete File: small.txt");
        let plan = b.plan(&[&call], RevertScope::Turn);
        assert_eq!(plan.skipped.len(), 1);
        assert_eq!(plan.skipped[0].0, b.dir.join("big.bin"));
        assert_eq!(plan.steps.len(), 1);
        b.revert(&[&call], RevertScope::Turn);
        assert_eq!(b.read("small.txt").as_deref(), Some("s\n"));
        assert_eq!(b.read("big.bin"), None);
    }
}
