//! Saved chats: each one is a conversation plus a title and timestamps.

mod export;
mod groups;
mod store;
pub mod worker;

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub use self::export::{ExportFormat, read_export};
pub use self::groups::{group_by_date, local_day, local_today};
pub use self::store::ChatStore;
use crate::conversation::{Conversation, Part, Role, Status, ToolKind, ToolState};
use crate::fs_util::random_hex;
use crate::tools::plan::Plan;

pub type ChatId = String;

const TITLE_MAX_CHARS: usize = 48;

#[derive(Clone, Serialize, Deserialize)]
pub struct Chat {
    pub id: ChatId,
    pub title: String,
    /// Unix seconds.
    pub created_at: u64,
    pub updated_at: u64,
    /// Whether the model has been asked for a title (the first-message title is a stand-in).
    #[serde(default)]
    pub auto_titled: bool,
    /// The user renamed the chat; the model's title no longer replaces it.
    #[serde(default)]
    pub user_titled: bool,
    /// Shown above the other chats in the sidebar.
    #[serde(default)]
    pub pinned: bool,
    pub conversation: Conversation,
    /// The folder the chat works in; `None` uses the default folder.
    #[serde(default)]
    pub workdir: Option<PathBuf>,
    /// Shell commands the user chose to always allow in this chat.
    #[serde(default)]
    pub allowed_commands: Vec<AllowedCommand>,
    /// The model's latest task plan (`update_plan`), if it made one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<Plan>,
    /// MCP tools, by function name, the user chose to always allow in this chat.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_tools: Vec<String>,
}

/// A shell command that runs without asking, as long as it is exactly the
/// same command in the same folder.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AllowedCommand {
    pub command: String,
    /// Where the command runs, resolved to a full path.
    pub dir: PathBuf,
}

/// All chats, most recently updated first, kept in sync with the store.
pub struct Chats {
    chats: Vec<Chat>,
    store: Option<ChatStore>,
    worker: Option<worker::ChatWorker>,
    pending_deletes: std::collections::HashSet<ChatId>,
}

impl Chat {
    /// Whether `command` in `dir` was always allowed.
    pub fn allows(&self, command: &str, dir: &Path) -> bool {
        self.allowed_commands
            .iter()
            .any(|allowed| allowed.command == command && allowed.dir == dir)
    }

    /// Always allows `command` in `dir` from now on.
    pub fn allow(&mut self, command: &str, dir: &Path) {
        if !self.allows(command, dir) {
            self.allowed_commands.push(AllowedCommand {
                command: command.to_owned(),
                dir: dir.to_owned(),
            });
        }
    }

    /// Whether the MCP tool called `function` was always allowed.
    pub fn allows_tool(&self, function: &str) -> bool {
        self.allowed_tools.iter().any(|allowed| allowed == function)
    }

    /// Always allows the MCP tool called `function` from now on.
    pub fn allow_tool(&mut self, function: &str) {
        if !self.allows_tool(function) {
            self.allowed_tools.push(function.to_owned());
        }
    }

    /// The first user message and the first finished reply, once both exist.
    pub fn first_exchange(&self) -> Option<(String, String)> {
        let messages = self.conversation.messages();
        let user = messages
            .iter()
            .find(|m| m.role == Role::User && !m.notice)?;
        let reply = messages
            .iter()
            .filter(|m| m.role == Role::Assistant && m.status == Status::Done)
            .map(|m| m.text())
            .find(|text| !text.is_empty())?;
        Some((user.text(), reply))
    }

    /// Whether the title or any message contains `needle`, which must be lowercase.
    pub fn matches(&self, needle: &str) -> bool {
        if needle.is_empty() || self.title.to_lowercase().contains(needle) {
            return true;
        }
        self.conversation.messages().iter().any(|message| {
            message.parts.iter().any(|part| match part {
                Part::Text(text) => text.to_lowercase().contains(needle),
                _ => false,
            })
        })
    }

    /// The chat as Markdown: messages, plus the commands and patches the model ran.
    pub fn to_markdown(&self) -> String {
        let mut out = format!("# {}\n\n", self.title);
        for message in self.conversation.messages() {
            let who = match message.role {
                Role::User => "You",
                Role::Assistant => "Assistant",
            };
            out.push_str(&format!("**{who}**\n\n"));
            for part in &message.parts {
                match part {
                    Part::Text(text) if !text.trim().is_empty() => {
                        out.push_str(text.trim_end());
                        out.push_str("\n\n");
                    }
                    Part::Tool(run) => {
                        let block = match run.kind {
                            ToolKind::Shell => format!("```sh\n$ {}\n```", run.command),
                            ToolKind::Patch => format!("```diff\n{}\n```", run.command.trim_end()),
                            ToolKind::Read | ToolKind::Plan => format!("> {}", run.command),
                            ToolKind::Ask if run.state == ToolState::Finished => {
                                format!("> Asked: {}\n>\n> Answer: {}", run.command, run.output)
                            }
                            ToolKind::Ask => format!("> Asked: {}", run.command),
                            ToolKind::Mcp => format!("> {} `{}`", run.command, run.arguments),
                            ToolKind::Agent => format!("> Sub-agent: {}", run.command),
                            ToolKind::Task | ToolKind::Input | ToolKind::Computer => {
                                format!("> {}", run.command)
                            }
                        };
                        out.push_str(&block);
                        out.push_str("\n\n");
                    }
                    Part::Search(search) if !search.detail.is_empty() => {
                        out.push_str(&format!("> Searched the web: {}\n\n", search.detail));
                    }
                    _ => {}
                }
            }
        }
        out.truncate(out.trim_end().len());
        out.push('\n');
        out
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
        (
            Self {
                chats,
                store,
                worker: None,
                pending_deletes: Default::default(),
            },
            errors,
        )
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
        let id = new_id(now);
        self.chats.insert(
            0,
            Chat {
                id: id.clone(),
                title: title_from(first_message),
                created_at: now,
                updated_at: now,
                auto_titled: false,
                user_titled: false,
                pinned: false,
                conversation: Conversation::default(),
                workdir: None,
                allowed_commands: Vec::new(),
                plan: None,
                allowed_tools: Vec::new(),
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

    /// Renames a chat by hand. Returns false if the name is blank or the chat is gone.
    pub fn rename(&mut self, id: &str, title: &str) -> bool {
        let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
        match self.get_mut(id) {
            Some(chat) if !title.is_empty() => {
                chat.title = title.chars().take(TITLE_MAX_CHARS * 2).collect();
                chat.user_titled = true;
                chat.auto_titled = true;
                true
            }
            _ => false,
        }
    }

    /// The folder chats are saved in, if they are saved at all.
    pub fn dir(&self) -> Option<&Path> {
        self.store.as_ref().map(ChatStore::dir)
    }

    pub fn save(&self, id: &str) -> Result<(), String> {
        if let Some(worker) = &self.worker {
            return self
                .get(id)
                .map_or(Ok(()), |chat| worker.save(chat.clone()));
        }
        match (&self.store, self.get(id)) {
            (Some(store), Some(chat)) => store.save(chat),
            _ => Ok(()),
        }
    }

    pub fn delete(&mut self, id: &str) -> Result<(), String> {
        if let Some(worker) = &self.worker {
            if !self.pending_deletes.contains(id) {
                worker.delete(id.to_owned())?;
                self.pending_deletes.insert(id.to_owned());
            }
            return Ok(());
        }
        if let Some(store) = &self.store {
            store.delete(id)?;
        }
        self.chats.retain(|c| c.id != id);
        Ok(())
    }

    pub fn is_deleting(&self, id: &str) -> bool {
        self.pending_deletes.contains(id)
    }
}

/// A new chat id: the creation time plus random hex, safe as a file name.
fn new_id(now: u64) -> ChatId {
    format!("{now}-{}", random_hex(4))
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
    fn renames_and_searches_chats() {
        let (mut chats, _) = Chats::load(None);
        let id = chats.create("Hello");
        let chat = chats.get_mut(&id).unwrap();
        chat.conversation
            .push_user("How do I parse JSON in Rust?".into());
        assert!(chats.get(&id).unwrap().matches("json"));
        assert!(chats.get(&id).unwrap().matches("hello"));
        assert!(!chats.get(&id).unwrap().matches("python"));

        assert!(!chats.rename(&id, "   "));
        assert!(chats.rename(&id, "  Serde\n notes "));
        let chat = chats.get(&id).unwrap();
        assert_eq!(chat.title, "Serde notes");
        assert!(chat.user_titled && chat.auto_titled);
    }

    #[test]
    fn exports_markdown() {
        let (mut chats, _) = Chats::load(None);
        let id = chats.create("Hi");
        let chat = chats.get_mut(&id).unwrap();
        chat.conversation.push_user("Hi".into());
        chat.conversation.start_reply();
        let reply = chat.conversation.streaming_reply().unwrap();
        reply.push_reasoning("hidden");
        reply.push_text("Hello!");
        chat.conversation.finish_reply(Status::Done);
        assert_eq!(
            chats.get(&id).unwrap().to_markdown(),
            "# Hi\n\n**You**\n\nHi\n\n**Assistant**\n\nHello!\n"
        );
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

    #[test]
    fn allows_only_the_exact_command_in_the_same_folder() {
        let (mut chats, _) = Chats::load(None);
        let id = chats.create("a");
        let chat = chats.get_mut(&id).unwrap();
        assert!(!chat.allows("cargo test", Path::new("/p")));
        chat.allow("cargo test", Path::new("/p"));
        chat.allow("cargo test", Path::new("/p"));
        assert_eq!(chat.allowed_commands.len(), 1);
        assert!(chat.allows("cargo test", Path::new("/p")));
        assert!(!chat.allows("cargo test ", Path::new("/p")));
        assert!(!chat.allows("cargo test", Path::new("/q")));
        assert!(!chat.allows("cargo test --release", Path::new("/p")));
    }

    #[test]
    fn allows_mcp_tools_by_name() {
        let (mut chats, _) = Chats::load(None);
        let id = chats.create("a");
        let chat = chats.get_mut(&id).unwrap();
        assert!(!chat.allows_tool("mcp__fs__write"));
        chat.allow_tool("mcp__fs__write");
        chat.allow_tool("mcp__fs__write");
        assert_eq!(chat.allowed_tools, ["mcp__fs__write"]);
        assert!(chat.allows_tool("mcp__fs__write"));
        assert!(!chat.allows_tool("mcp__fs__delete"));
    }

    #[test]
    fn reads_chats_saved_without_a_folder() {
        let json = r#"{"id":"1","title":"t","created_at":0,"updated_at":0,
                       "conversation":{"messages":[]}}"#;
        let chat: Chat = serde_json::from_str(json).unwrap();
        assert_eq!(chat.workdir, None);
        assert!(chat.allowed_commands.is_empty());
        assert_eq!(chat.plan, None);
    }

    #[test]
    fn saves_the_plan() {
        let (store, dir) = temp_store();
        let (mut chats, _) = Chats::load(Some(store));
        let id = chats.create("a");
        let plan = Plan::parse(r#"{"plan":[{"step":"Look","status":"in_progress"}]}"#).unwrap();
        chats.get_mut(&id).unwrap().plan = Some(plan.clone());
        chats.save(&id).unwrap();
        let (reloaded, _) = Chats::load(Some(ChatStore::at(dir.clone())));
        assert_eq!(reloaded.get(&id).unwrap().plan, Some(plan));
        let _ = std::fs::remove_dir_all(dir);
    }
}
