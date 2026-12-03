//! File checkpoints: what each file looked like before and after every patch
//! the agent applied in a chat, so a turn's changes can be shown as a diff and
//! put back.
//!
//! Only `apply_patch` is tracked. Shell commands can change files too, but
//! what they touch isn't known, so their changes are never recorded or undone.
//!
//! A chat's history is an index of [`Record`]s, one per applied patch call,
//! kept in `<data dir>/agent-rs/checkpoints/<chat id>/index.json`; file
//! contents live beside it as blobs named by their SHA-256, so the chat file
//! itself stays small (see [`store`]).

pub mod diff;
mod revert;
mod store;

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub use self::revert::{RevertPlan, RevertScope};
pub use self::store::CheckpointStore;

/// Files larger than this aren't copied: they can't be reverted or diffed.
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// A file's state at one moment, captured while a patch applied.
#[derive(Clone, Debug, PartialEq)]
pub enum FileState {
    /// The file didn't exist.
    Missing,
    /// Its whole contents.
    Contents(Vec<u8>),
    /// Not kept, with the reason (too large, unreadable).
    Skipped(String),
}

impl FileState {
    /// Reads `path` as it is now.
    pub fn read(path: &Path) -> Self {
        match std::fs::metadata(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => FileState::Missing,
            Err(e) => FileState::Skipped(format!("it couldn't be read ({e})")),
            Ok(meta) if !meta.is_file() => FileState::Skipped("it isn't a regular file".into()),
            Ok(meta) if meta.len() > MAX_FILE_BYTES => too_large(),
            Ok(_) => match std::fs::read(path) {
                Ok(bytes) => Self::of(bytes),
                Err(e) => FileState::Skipped(format!("it couldn't be read ({e})")),
            },
        }
    }

    /// Contents, unless they are over the size limit.
    pub fn of(bytes: Vec<u8>) -> Self {
        if bytes.len() as u64 > MAX_FILE_BYTES {
            too_large()
        } else {
            FileState::Contents(bytes)
        }
    }
}

fn too_large() -> FileState {
    FileState::Skipped(format!(
        "it is over {} MB, too large to keep a copy of",
        MAX_FILE_BYTES / (1024 * 1024)
    ))
}

/// One file a patch wrote, deleted or moved: its state before and after.
#[derive(Clone, Debug, PartialEq)]
pub struct FileChange {
    /// Full path.
    pub path: PathBuf,
    pub before: FileState,
    pub after: FileState,
    /// For a move's destination: the file it came from.
    pub moved_from: Option<PathBuf>,
}

/// A file state as saved in the index: contents are blobs on disk.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Stored {
    Missing,
    /// Contents saved as the blob named `hash` (SHA-256, hex).
    Blob {
        hash: String,
        size: u64,
    },
    /// Not kept, and why.
    Skipped {
        reason: String,
    },
}

impl Stored {
    pub fn is_missing(&self) -> bool {
        matches!(self, Stored::Missing)
    }
}

/// One file a patch changed, as saved.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Edit {
    pub path: PathBuf,
    pub before: Stored,
    pub after: Stored,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved_from: Option<PathBuf>,
    /// The file was put back to how it was before this edit.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reverted: bool,
}

/// The files one `apply_patch` call changed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Record {
    /// The tool call that applied the patch. A sub-agent's patch is named
    /// `<spawn_agent call id>/<its own call id>`.
    pub call_id: String,
    /// For a sub-agent's patch: the chat's `spawn_agent` call that started
    /// the sub-agent, so the patch counts toward that call's turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// Unix seconds.
    pub applied_at: u64,
    pub edits: Vec<Edit>,
}

impl Record {
    /// Whether it is one of `ids`' patches: applied by one of those calls, or
    /// by a sub-agent one of them started.
    pub fn is_from(&self, ids: &HashSet<&str>) -> bool {
        ids.contains(self.call_id.as_str())
            || self
                .owner
                .as_deref()
                .is_some_and(|owner| ids.contains(owner))
    }
}

/// One chat's checkpoints: every applied patch, oldest first.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct History {
    pub records: Vec<Record>,
}

/// How much of a set of changes was reverted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reverted {
    None,
    Some,
    All,
}

/// A file's net change over some patches: where it was first and last.
#[derive(Clone, Debug, PartialEq)]
pub struct NetChange {
    pub path: PathBuf,
    /// A move's source, when the file was moved here.
    pub moved_from: Option<PathBuf>,
    pub before: Stored,
    pub after: Stored,
    /// Every edit to it was reverted since.
    pub reverted: bool,
}

impl History {
    /// How much of `call_ids`' changes were reverted; `None` if they changed nothing.
    pub fn reverted<'a>(&self, call_ids: impl IntoIterator<Item = &'a str>) -> Option<Reverted> {
        let ids: HashSet<&str> = call_ids.into_iter().collect();
        let edits: Vec<&Edit> = self
            .records
            .iter()
            .filter(|r| r.is_from(&ids))
            .flat_map(|r| &r.edits)
            .collect();
        let reverted = edits.iter().filter(|e| e.reverted).count();
        match (edits.len(), reverted) {
            (0, _) => None,
            (_, 0) => Some(Reverted::None),
            (all, n) if n == all => Some(Reverted::All),
            _ => Some(Reverted::Some),
        }
    }

    /// The net change to each file over the patches of `call_ids`, in the
    /// order files were first changed. A file moved within them shows once,
    /// under its new path.
    pub fn net_changes<'a>(&self, call_ids: impl IntoIterator<Item = &'a str>) -> Vec<NetChange> {
        let ids: HashSet<&str> = call_ids.into_iter().collect();
        let edits = self
            .records
            .iter()
            .filter(|r| r.is_from(&ids))
            .flat_map(|r| &r.edits);
        net(edits)
    }

    /// The net change to every file whose path ends with `path` (a path as
    /// the patch named it), over the whole chat.
    pub fn file_changes(&self, path: &str) -> Vec<NetChange> {
        let wanted = Path::new(path);
        let edits = self.records.iter().flat_map(|r| &r.edits).filter(|e| {
            e.path.ends_with(wanted) || e.moved_from.as_ref().is_some_and(|f| f.ends_with(wanted))
        });
        net(edits)
    }
}

/// Folds edits, oldest first, into one net change per file.
fn net<'a>(edits: impl Iterator<Item = &'a Edit>) -> Vec<NetChange> {
    let mut changes: Vec<NetChange> = Vec::new();
    for edit in edits {
        match changes.iter_mut().find(|c| c.path == edit.path) {
            Some(change) => {
                change.after = edit.after.clone();
                change.reverted &= edit.reverted;
            }
            None => changes.push(NetChange {
                path: edit.path.clone(),
                moved_from: edit.moved_from.clone(),
                before: edit.before.clone(),
                after: edit.after.clone(),
                reverted: edit.reverted,
            }),
        }
    }
    // A move: the source ends missing and its destination came from it.
    // Show one change, from the source's contents to the destination's.
    let sources: Vec<(PathBuf, Stored)> = changes
        .iter()
        .filter_map(|c| c.moved_from.clone())
        .filter_map(|from| {
            let source = changes.iter().find(|c| c.path == from)?;
            source
                .after
                .is_missing()
                .then(|| (from, source.before.clone()))
        })
        .collect();
    for (from, before) in sources {
        if let Some(dest) = changes
            .iter_mut()
            .find(|c| c.moved_from.as_ref() == Some(&from))
        {
            dest.before = before;
        }
        changes.retain(|c| c.path != from);
    }
    changes
}

/// A content hash, as lowercase hex.
pub fn hash(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The current time in Unix seconds.
fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "agent-rs-checkpoints-{name}-{}",
            crate::fs_util::random_hex(6)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn blob(text: &str) -> Stored {
        Stored::Blob {
            hash: hash(text.as_bytes()),
            size: text.len() as u64,
        }
    }

    fn edit(path: &str, before: Stored, after: Stored) -> Edit {
        Edit {
            path: path.into(),
            before,
            after,
            moved_from: None,
            reverted: false,
        }
    }

    fn history() -> History {
        let mut moved = edit("/p/b.txt", Stored::Missing, blob("a2"));
        moved.moved_from = Some("/p/a.txt".into());
        History {
            records: vec![
                Record {
                    call_id: "c1".into(),
                    owner: None,
                    applied_at: 1,
                    edits: vec![edit("/p/a.txt", blob("a0"), blob("a1"))],
                },
                Record {
                    call_id: "c2".into(),
                    owner: None,
                    applied_at: 2,
                    edits: vec![moved, edit("/p/a.txt", blob("a1"), Stored::Missing)],
                },
            ],
        }
    }

    #[test]
    fn reads_file_states() {
        let dir = temp_dir("read");
        assert_eq!(FileState::read(&dir.join("none")), FileState::Missing);
        std::fs::write(dir.join("a"), "hi").unwrap();
        assert_eq!(
            FileState::read(&dir.join("a")),
            FileState::Contents(b"hi".to_vec())
        );
        assert!(matches!(FileState::read(&dir), FileState::Skipped(_)));
        let big = vec![b'x'; MAX_FILE_BYTES as usize + 1];
        assert!(matches!(FileState::of(big), FileState::Skipped(_)));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn folds_edits_into_net_changes_and_moves() {
        let h = history();
        let one = h.net_changes(["c1"]);
        assert_eq!(one.len(), 1);
        assert_eq!(
            (one[0].before.clone(), one[0].after.clone()),
            (blob("a0"), blob("a1"))
        );

        let both = h.net_changes(["c1", "c2"]);
        assert_eq!(both.len(), 1, "the move shows once, under its new path");
        assert_eq!(both[0].path, PathBuf::from("/p/b.txt"));
        assert_eq!(both[0].moved_from, Some(PathBuf::from("/p/a.txt")));
        assert_eq!(
            (both[0].before.clone(), both[0].after.clone()),
            (blob("a0"), blob("a2"))
        );

        assert_eq!(h.file_changes("b.txt").len(), 1);
        assert!(h.file_changes("c.txt").is_empty());
    }

    #[test]
    fn tells_what_was_reverted() {
        let mut h = history();
        assert_eq!(h.reverted(["nope"]), None);
        assert_eq!(h.reverted(["c1", "c2"]), Some(Reverted::None));
        h.records[1].edits[0].reverted = true;
        assert_eq!(h.reverted(["c2"]), Some(Reverted::Some));
        h.records[1].edits[1].reverted = true;
        assert_eq!(h.reverted(["c2"]), Some(Reverted::All));
    }

    #[test]
    fn a_sub_agents_patches_count_toward_the_call_that_started_it() {
        let mut h = history();
        h.records.push(Record {
            call_id: "spawn/s1".into(),
            owner: Some("spawn".into()),
            applied_at: 3,
            edits: vec![edit("/p/c.txt", Stored::Missing, blob("c1"))],
        });
        // By the spawn_agent call's id, or by the patch's own.
        for id in ["spawn", "spawn/s1"] {
            let changes = h.net_changes([id]);
            assert_eq!(changes.len(), 1, "{id}");
            assert_eq!(changes[0].path, PathBuf::from("/p/c.txt"));
        }
        assert_eq!(h.reverted(["c1", "spawn"]), Some(Reverted::None));
        assert_eq!(h.net_changes(["c1", "spawn"]).len(), 2);
        let plan = RevertPlan::new(&h, &["spawn"], RevertScope::Turn).unwrap();
        assert_eq!(plan.steps.len(), 1);
    }
}
