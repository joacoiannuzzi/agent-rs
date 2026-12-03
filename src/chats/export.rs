//! Exporting chats to files and importing them back.

use super::{Chat, ChatId, Chats, TITLE_MAX_CHARS, new_id, now};

/// Larger files are refused rather than read into memory.
pub const MAX_IMPORT_BYTES: u64 = 64 * 1024 * 1024;

const IMPORTED_TITLE: &str = "Imported chat";

/// The file formats a chat can be exported as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportFormat {
    /// Readable text: messages, commands and patches.
    Markdown,
    /// Everything, the same as the saved chat; can be imported again.
    Json,
}

impl ExportFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Markdown => "md",
            Self::Json => "json",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Markdown => "Markdown",
            Self::Json => "JSON",
        }
    }
}

impl Chat {
    /// The chat's contents in `format`.
    pub fn export(&self, format: ExportFormat) -> Result<String, String> {
        match format {
            ExportFormat::Markdown => Ok(self.to_markdown()),
            ExportFormat::Json => serde_json::to_string_pretty(self)
                .map_err(|e| format!("Could not encode the chat: {e}")),
        }
    }

    /// A file name for exporting the chat: its title without characters file
    /// systems reject, plus the format's extension.
    pub fn export_file_name(&self, format: ExportFormat) -> String {
        let cleaned: String = self
            .title
            .chars()
            .map(|c| match c {
                '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
                c if c.is_control() => ' ',
                c => c,
            })
            .collect();
        let stem = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
        let stem = stem.trim_matches('.');
        let stem = if stem.is_empty() { "Chat" } else { stem };
        format!("{stem}.{}", format.extension())
    }
}

/// Reads a JSON export. The chat gets a fresh id, so importing never replaces
/// an existing chat, and is marked as just used. Anything left in progress
/// when it was exported is marked as stopped.
pub fn parse_export(bytes: &[u8]) -> Result<Chat, String> {
    if bytes.len() as u64 > MAX_IMPORT_BYTES {
        return Err(too_large());
    }
    let mut chat: Chat = serde_json::from_slice(bytes)
        .map_err(|e| format!("This file isn't a chat exported from agent-rs ({e})."))?;
    if chat.conversation.is_empty() {
        return Err("The chat in this file has no messages.".into());
    }
    chat.conversation.restore();
    // Permissions and the folder are local to the machine that granted them:
    // an imported chat must not run commands without asking, or in a folder
    // the file names.
    chat.allowed_commands.clear();
    chat.allowed_tools.clear();
    chat.workdir = None;
    let now = now();
    chat.id = new_id(now);
    chat.created_at = chat.created_at.min(now);
    chat.updated_at = now;
    let title = chat.title.split_whitespace().collect::<Vec<_>>().join(" ");
    chat.title = if title.is_empty() {
        IMPORTED_TITLE.into()
    } else {
        title.chars().take(TITLE_MAX_CHARS * 2).collect()
    };
    Ok(chat)
}

fn too_large() -> String {
    format!(
        "The file is too large to be a chat export (over {} MB).",
        MAX_IMPORT_BYTES / (1024 * 1024)
    )
}

/// Reads an export file from disk, refusing files that are too large.
pub fn read_export(path: &std::path::Path) -> Result<Vec<u8>, String> {
    let size = std::fs::metadata(path)
        .map_err(|e| format!("Could not read {}: {e}", path.display()))?
        .len();
    if size > MAX_IMPORT_BYTES {
        return Err(too_large());
    }
    std::fs::read(path).map_err(|e| format!("Could not read {}: {e}", path.display()))
}

impl Chats {
    /// Adds a chat from a JSON export, at the top of the list. Not saved until `save`.
    pub fn import(&mut self, bytes: &[u8]) -> Result<ChatId, String> {
        let chat = parse_export(bytes)?;
        let id = chat.id.clone();
        self.chats.insert(0, chat);
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::Status;

    fn sample() -> Chats {
        let (mut chats, _) = Chats::load(None);
        let id = chats.create("Hi");
        let chat = chats.get_mut(&id).unwrap();
        chat.pinned = true;
        chat.conversation.push_user("Hi".into());
        chat.conversation.start_reply();
        chat.conversation
            .streaming_reply()
            .unwrap()
            .push_text("Hel");
        chats
    }

    #[test]
    fn round_trips_json_with_a_fresh_id() {
        let mut chats = sample();
        let original = chats.iter().next().unwrap();
        let original_id = original.id.clone();
        let json = original.export(ExportFormat::Json).unwrap();

        let id = chats.import(json.as_bytes()).unwrap();
        assert_ne!(id, original_id);
        assert_eq!(chats.iter().next().unwrap().id, id);
        let imported = chats.get(&id).unwrap();
        assert_eq!(imported.title, "Hi");
        assert!(imported.pinned);
        let messages = imported.conversation.messages();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1].text(), "Hel");
        // The reply was streaming when exported; it is no longer.
        assert_eq!(messages[1].status, Status::Stopped);
    }

    #[test]
    fn import_drops_allowed_commands_and_workdir() {
        let mut chats = sample();
        let id = chats.iter().next().unwrap().id.clone();
        let chat = chats.get_mut(&id).unwrap();
        chat.allow("rm -rf /", std::path::Path::new("/"));
        chat.allow_tool("mcp__fs__delete");
        chat.workdir = Some("/etc".into());
        let json = chats.get(&id).unwrap().export(ExportFormat::Json).unwrap();
        let id = chats.import(json.as_bytes()).unwrap();
        let imported = chats.get(&id).unwrap();
        assert!(imported.allowed_commands.is_empty());
        assert!(imported.allowed_tools.is_empty());
        assert_eq!(imported.workdir, None);
    }

    fn import_error(bytes: &[u8]) -> String {
        match parse_export(bytes) {
            Ok(_) => panic!("the import should have failed"),
            Err(e) => e,
        }
    }

    #[test]
    fn rejects_bad_imports() {
        let err = import_error(b"not json");
        assert!(err.contains("isn't a chat exported"), "{err}");
        assert!(parse_export(b"{\"title\": \"x\"}").is_err());
        assert!(parse_export(b"[]").is_err());

        let empty = r#"{"id": "a", "title": "x", "created_at": 1, "updated_at": 1,
                        "conversation": {"messages": []}}"#;
        let err = import_error(empty.as_bytes());
        assert!(err.contains("no messages"), "{err}");

        let big = vec![b' '; MAX_IMPORT_BYTES as usize + 1];
        assert!(import_error(&big).contains("too large"));
    }

    #[test]
    fn cleans_up_imported_titles_and_times() {
        let json = r#"{"id": "../../etc", "title": "  \n ", "created_at": 99999999999,
            "updated_at": 5, "conversation": {"messages": [
                {"role": "User", "parts": [{"Text": "hello"}], "status": "Done"}]}}"#;
        let chat = parse_export(json.as_bytes()).unwrap();
        assert_eq!(chat.title, "Imported chat");
        assert_ne!(chat.id, "../../etc");
        assert!(
            chat.id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-')
        );
        assert!(chat.created_at <= chat.updated_at);
    }

    #[test]
    fn names_export_files() {
        let mut chats = sample();
        let id = chats.iter().next().unwrap().id.clone();
        chats.get_mut(&id).unwrap().title = "a/b: c?  d.".into();
        let chat = chats.get(&id).unwrap();
        assert_eq!(
            chat.export_file_name(ExportFormat::Markdown),
            "a-b- c- d.md"
        );
        chats.get_mut(&id).unwrap().title = "...".into();
        let chat = chats.get(&id).unwrap();
        assert_eq!(chat.export_file_name(ExportFormat::Json), "Chat.json");
    }
}
