//! Saved chats: each one is a conversation plus a title and timestamps.

mod store;

use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub use self::store::ChatStore;
use crate::conversation::{Conversation, Role, Status};
use crate::fs_util::random_hex;

pub type ChatId = String;

const TITLE_MAX_CHARS: usize = 48;

#[derive(Serialize, Deserialize)]
pub struct Chat {
    pub id: ChatId,
    pub title: String,
    /// Unix seconds.
    pub created_at: u64,
    pub updated_at: u64,
    /// Whether the model has been asked for a title (the first-message title is a stand-in).
    #[serde(default)]
    pub auto_titled: bool,
    pub conversation: Conversation,
}

/// All chats, most recently updated first, kept in sync with the store.
pub struct Chats {
    chats: Vec<Chat>,
    store: Option<ChatStore>,
}

impl Chat {
    /// The first user message and the first finished reply, once both exist.
    pub fn first_exchange(&self) -> Option<(String, String)> {
        let messages = self.conversation.messages();
        let user = messages.iter().find(|m| m.role == Role::User)?;
        let reply = messages
            .iter()
            .filter(|m| m.role == Role::Assistant && m.status == Status::Done)
            .map(|m| m.text())
            .find(|text| !text.is_empty())?;
        Some((user.text(), reply))
    }
}

impl Chats {
    /// Loads saved chats. Returns problems found while loading, if any.
    pub fn load(store: Option<ChatStore>) -> (Self, Vec<String>) {
        let (mut chats, errors) = match &store {
            Some(store) => store.load_all(),
            None => (
                Vec::new(),
                vec!["Could not find a data directory; chats won't be saved.".into()],
            ),
        };
        for chat in &mut chats {
            chat.conversation.restore();
        }
        chats.sort_by_key(|chat| std::cmp::Reverse(chat.updated_at));
        (Self { chats, store }, errors)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Chat> {
        self.chats.iter()
    }

    pub fn get(&self, id: &str) -> Option<&Chat> {
        self.chats.iter().find(|c| c.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Chat> {
        self.chats.iter_mut().find(|c| c.id == id)
    }

    /// Starts a chat titled after its first message. Not saved until `save`.
    pub fn create(&mut self, first_message: &str) -> ChatId {
        let now = now();
        let id = format!("{now}-{}", random_hex(4));
        self.chats.insert(
            0,
            Chat {
                id: id.clone(),
                title: title_from(first_message),
                created_at: now,
                updated_at: now,
                auto_titled: false,
                conversation: Conversation::default(),
            },
        );
        id
    }

    /// Marks a chat as just used, moving it to the top.
    pub fn touch(&mut self, id: &str) {
        if let Some(index) = self.chats.iter().position(|c| c.id == id) {
            let mut chat = self.chats.remove(index);
            chat.updated_at = now();
            self.chats.insert(0, chat);
        }
    }

    pub fn save(&self, id: &str) -> Result<(), String> {
        match (&self.store, self.get(id)) {
            (Some(store), Some(chat)) => store.save(chat),
            _ => Ok(()),
        }
    }

    pub fn delete(&mut self, id: &str) -> Result<(), String> {
        self.chats.retain(|c| c.id != id);
        match &self.store {
            Some(store) => store.delete(id),
            None => Ok(()),
        }
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// First line of the message, shortened to fit the sidebar.
fn title_from(message: &str) -> String {
    let line = message
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("New chat");
    if line.chars().count() <= TITLE_MAX_CHARS {
        return line.to_owned();
    }
    let cut: String = line.chars().take(TITLE_MAX_CHARS - 1).collect();
    format!("{}…", cut.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store() -> (ChatStore, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("agent-rs-test-{}", random_hex(8)));
        (ChatStore::at(dir.clone()), dir)
    }

    #[test]
    fn titles_use_first_line_and_truncate() {
        assert_eq!(title_from("\n  Hello there  \nmore"), "Hello there");
        let long = "a".repeat(100);
        let title = title_from(&long);
        assert_eq!(title.chars().count(), TITLE_MAX_CHARS);
        assert!(title.ends_with('…'));
        assert_eq!(title_from("   "), "New chat");
    }

    #[test]
    fn saves_loads_and_deletes_chats() {
        let (store, dir) = temp_store();
        let (mut chats, errors) = Chats::load(Some(store));
        assert!(errors.is_empty());

        let id = chats.create("First question");
        let chat = chats.get_mut(&id).unwrap();
        chat.conversation.push_user("First question".into());
        chat.conversation.start_reply();
        chat.conversation
            .streaming_reply()
            .unwrap()
            .push_text("partial");
        chats.save(&id).unwrap();

        let (reloaded, errors) = Chats::load(Some(ChatStore::at(dir.clone())));
        assert!(errors.is_empty());
        let chat = reloaded.get(&id).unwrap();
        assert_eq!(chat.title, "First question");
        assert_eq!(chat.conversation.messages()[1].text(), "partial");
        // The interrupted reply is no longer marked as streaming.
        assert_eq!(chat.conversation.messages()[1].status, Status::Stopped);

        chats.delete(&id).unwrap();
        let (reloaded, _) = Chats::load(Some(ChatStore::at(dir.clone())));
        assert!(reloaded.get(&id).is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn first_exchange_needs_a_finished_reply() {
        let (mut chats, _) = Chats::load(None);
        let id = chats.create("Hi");
        let chat = chats.get_mut(&id).unwrap();
        chat.conversation.push_user("Hi".into());
        chat.conversation.start_reply();
        chat.conversation
            .streaming_reply()
            .unwrap()
            .push_text("Hello");
        assert_eq!(chat.first_exchange(), None);
        chat.conversation.finish_reply(Status::Done);
        assert_eq!(chat.first_exchange(), Some(("Hi".into(), "Hello".into())));
    }

    #[test]
    fn touch_moves_chat_to_top() {
        let (mut chats, _) = Chats::load(None);
        let a = chats.create("a");
        let b = chats.create("b");
        assert_eq!(chats.iter().next().unwrap().id, b);
        chats.touch(&a);
        assert_eq!(chats.iter().next().unwrap().id, a);
    }
}
