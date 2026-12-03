//! One JSON file per chat in `<data dir>/agent-rs/chats/`, readable only by the user.

use std::fs;
use std::path::{Path, PathBuf};

use super::Chat;
use crate::fs_util::write_private;

pub struct ChatStore {
    dir: PathBuf,
}

impl ChatStore {
    /// The default location, if the OS has a data directory.
    pub fn open_default() -> Option<Self> {
        dirs::data_dir().map(|dir| Self::at(dir.join("agent-rs").join("chats")))
    }

    pub fn at(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    /// Every chat that can be read. Unreadable files are skipped and reported.
    pub fn load_all(&self) -> (Vec<Chat>, Vec<String>) {
        let mut chats = Vec::new();
        let mut errors = Vec::new();
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return (chats, errors); // No chats saved yet.
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|ext| ext != "json") {
                continue;
            }
            match fs::read(&path)
                .map_err(|e| e.to_string())
                .and_then(|bytes| serde_json::from_slice::<Chat>(&bytes).map_err(|e| e.to_string()))
            {
                Ok(chat) => chats.push(chat),
                Err(e) => errors.push(format!("Skipped {}: {e}", path.display())),
            }
        }
        (chats, errors)
    }

    pub fn save(&self, chat: &Chat) -> Result<(), String> {
        let json = serde_json::to_vec_pretty(chat).map_err(|e| e.to_string())?;
        write_private(&self.path(&chat.id), &json)
    }

    pub fn delete(&self, id: &str) -> Result<(), String> {
        match fs::remove_file(self.path(id)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("Could not delete the chat: {e}")),
        }
    }
}
