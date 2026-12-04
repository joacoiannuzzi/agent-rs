//! Checkpoints on disk: `<data dir>/agent-rs/checkpoints/<chat id>/`, with an
//! `index.json` of the chat's [`History`] and a `blobs/` folder of file
//! contents named by their hash, all readable only by the user. Identical
//! contents (a file's state after one patch and before the next) are kept once.

use std::fs;
#[cfg(test)]
use std::path::Path;
use std::path::PathBuf;

use super::{Edit, FileChange, FileState, History, Record, Stored, hash, now};
use crate::fs_util::write_private;
#[cfg(test)]
use crate::logging;

pub struct CheckpointStore {
    root: PathBuf,
}

impl CheckpointStore {
    /// The default location, if the OS has a data directory.
    pub fn open_default() -> Option<Self> {
        dirs::data_dir().map(|dir| Self::at(dir.join("agent-rs").join("checkpoints")))
    }

    pub fn at(root: PathBuf) -> Self {
        Self { root }
    }

    /// The chat's folder; `None` for an id that isn't a plain file name.
    fn dir(&self, chat_id: &str) -> Option<PathBuf> {
        let plain = !chat_id.is_empty()
            && chat_id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        plain.then(|| self.root.join(chat_id))
    }

    fn blob_path(&self, chat_id: &str, hash: &str) -> Option<PathBuf> {
        if hash.is_empty() || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        Some(self.dir(chat_id)?.join("blobs").join(hash))
    }

    /// The chat's history; empty when it has none or it can't be read.
    #[cfg(test)]
    pub fn load(&self, chat_id: &str) -> History {
        self.try_load(chat_id).unwrap_or_else(|error| {
            logging::error!("{error}");
            History::default()
        })
    }

    /// Distinguishes absent history from damaged/unreadable history, which must not be overwritten.
    pub fn try_load(&self, chat_id: &str) -> Result<History, String> {
        let dir = self.dir(chat_id).ok_or("Invalid chat id.")?;
        match fs::read(dir.join("index.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| format!("Could not read the file history of chat {chat_id}: {e}")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(History::default()),
            Err(e) => Err(format!(
                "Could not read the file history of chat {chat_id}: {e}"
            )),
        }
    }

    pub fn save(&self, chat_id: &str, history: &History) -> Result<(), String> {
        let dir = self.dir(chat_id).ok_or("Invalid chat id.")?;
        let json = serde_json::to_vec_pretty(history).map_err(|e| e.to_string())?;
        write_private(&dir.join("index.json"), &json)
    }

    /// Saves the files `changes` describe and adds them to `history` as the
    /// record of `call_id`, then saves the index.
    pub fn record(
        &self,
        chat_id: &str,
        history: &mut History,
        call_id: &str,
        owner: Option<&str>,
        changes: &[FileChange],
    ) -> Result<(), String> {
        let mut edits = Vec::with_capacity(changes.len());
        for change in changes {
            edits.push(Edit {
                path: change.path.clone(),
                before: self.put(chat_id, &change.before)?,
                after: self.put(chat_id, &change.after)?,
                moved_from: change.moved_from.clone(),
                reverted: false,
            });
        }
        history.records.push(Record {
            call_id: call_id.to_owned(),
            owner: owner.map(str::to_owned),
            applied_at: now(),
            edits,
        });
        self.save(chat_id, history)
    }

    /// Keeps a file state, writing its contents as a blob if they are new.
    pub fn put(&self, chat_id: &str, state: &FileState) -> Result<Stored, String> {
        Ok(match state {
            FileState::Missing => Stored::Missing,
            FileState::Skipped(reason) => Stored::Skipped {
                reason: reason.clone(),
            },
            FileState::Contents(bytes) => {
                let hash = hash(bytes);
                let path = self.blob_path(chat_id, &hash).ok_or("Invalid chat id.")?;
                if !path.is_file() {
                    write_private(&path, bytes)?;
                }
                Stored::Blob {
                    hash,
                    size: bytes.len() as u64,
                }
            }
        })
    }

    /// A kept file state back; contents are read from their blob.
    pub fn get(&self, chat_id: &str, stored: &Stored) -> Result<FileState, String> {
        Ok(match stored {
            Stored::Missing => FileState::Missing,
            Stored::Skipped { reason } => FileState::Skipped(reason.clone()),
            Stored::Blob { hash: wanted, .. } => {
                let path = self
                    .blob_path(chat_id, wanted)
                    .ok_or("The saved copy has an invalid name.")?;
                let bytes = fs::read(&path)
                    .map_err(|e| format!("The saved copy is gone ({}).", brief(&e)))?;
                if hash(&bytes) != *wanted {
                    return Err("The saved copy is damaged.".into());
                }
                FileState::Contents(bytes)
            }
        })
    }

    /// Deletes everything kept for the chat.
    pub fn delete(&self, chat_id: &str) -> Result<(), String> {
        let Some(dir) = self.dir(chat_id) else {
            return Ok(());
        };
        match fs::remove_dir_all(&dir) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("Could not delete {}: {e}", dir.display())),
        }
    }

    #[cfg(test)]
    pub fn root(&self) -> &Path {
        &self.root
    }
}

/// An I/O error without the OS error code.
fn brief(error: &std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::NotFound => "not found".into(),
        _ => error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoints::tests::temp_dir;

    #[test]
    fn records_loads_and_deletes_a_history() {
        let root = temp_dir("store");
        let store = CheckpointStore::at(root.clone());
        let mut history = store.load("chat-1");
        assert!(history.records.is_empty());

        let change = FileChange {
            path: "/p/a.txt".into(),
            before: FileState::Contents(b"old\n".to_vec()),
            after: FileState::Contents(b"new\n".to_vec()),
            moved_from: None,
        };
        store
            .record("chat-1", &mut history, "call_1", None, &[change])
            .unwrap();
        let loaded = store.load("chat-1");
        assert_eq!(loaded, history);
        let edit = &loaded.records[0].edits[0];
        assert_eq!(
            store.get("chat-1", &edit.before).unwrap(),
            FileState::Contents(b"old\n".to_vec())
        );
        assert_eq!(
            store.get("chat-1", &Stored::Missing).unwrap(),
            FileState::Missing
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let Stored::Blob { hash, .. } = &edit.after else {
                panic!("expected a blob");
            };
            let blob = root.join("chat-1").join("blobs").join(hash);
            let mode = fs::metadata(blob).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        store.delete("chat-1").unwrap();
        assert!(!store.root().join("chat-1").exists());
        assert!(store.load("chat-1").records.is_empty());
        store.delete("chat-1").unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn refuses_odd_ids_and_damaged_copies() {
        let root = temp_dir("odd");
        let store = CheckpointStore::at(root.clone());
        assert!(store.save("../evil", &History::default()).is_err());
        assert!(store.delete("../evil").is_ok());
        let stored = store.put("c", &FileState::Contents(b"x".to_vec())).unwrap();
        let Stored::Blob { hash, .. } = &stored else {
            panic!("expected a blob");
        };
        fs::write(root.join("c").join("blobs").join(hash), "y").unwrap();
        assert!(store.get("c", &stored).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}
