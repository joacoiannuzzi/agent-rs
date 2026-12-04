//! Transcript actions: editing a message, regenerating a reply and branching a chat.

use super::AgentApp;
use super::hooks::Resend;
use crate::attachment::Attachment;
use crate::chats::Chats;
use crate::conversation::{Message, Role};
use crate::hooks::Event;

impl AgentApp {
    /// Replaces user message `index` in the open chat with `text` and sends it
    /// again. The message and everything after it are dropped first.
    pub(super) fn edit_message(&mut self, index: usize, text: String) {
        self.resend_from(index, text, true);
    }

    /// Drops reply `index`, which must be the open chat's last message, and
    /// sends the user message it answered again.
    pub(super) fn regenerate(&mut self, index: usize) {
        let Some(chat) = self.current.as_deref().and_then(|id| self.chats.get(id)) else {
            return;
        };
        let conversation = &chat.conversation;
        let messages = conversation.messages();
        let is_last_reply = index.checked_add(1) == Some(messages.len())
            && messages
                .get(index)
                .is_some_and(|m| m.role == Role::Assistant);
        if !is_last_reply {
            return;
        }
        let Some(prompt) = conversation.prompt_for(index) else {
            return;
        };
        if messages[prompt].notice {
            return self.reanswer_notice(index);
        }
        // Commands select the saved snapshots, not today's skill catalog.
        let text = crate::skills::prompt::command_text(
            &messages[prompt].text(),
            &messages[prompt].attachments,
        );
        self.resend_from(prompt, text, false);
    }

    /// Drops reply `index` to background task news and has the model answer
    /// the news again; the news itself is the app's, so it isn't resent.
    fn reanswer_notice(&mut self, index: usize) {
        let Some(id) = self.current.clone() else {
            return;
        };
        if self.current_model().is_none() || self.is_current_streaming() {
            return;
        }
        self.stop_turn();
        let Some(chat) = self.chats.get_mut(&id) else {
            return;
        };
        chat.conversation.truncate(index);
        chat.conversation.start_reply();
        self.persist(&id);
        self.hint.clear();
        self.begin_turn(&id);
        if !self.compact_before_send(&id) {
            self.request_round(&id);
        }
    }

    /// Opens a new chat with a copy of the open chat's messages up to and
    /// including `index`.
    pub(super) fn branch_from(&mut self, index: usize) {
        let Some(source_id) = self.current.clone() else {
            return;
        };
        let folder = self.workdir_for(Some(&source_id));
        let Some(id) = create_branch(&mut self.chats, &source_id, index, folder) else {
            return;
        };
        self.persist(&id);
        self.open_chat(Some(id));
    }

    /// Drops user message `index` and everything after it, then sends `text`
    /// in its place (`edited` when it's new text). Does nothing if the
    /// message can't be sent now, so a failed send never loses messages. A
    /// UserPromptSubmit hook that blocks it puts the chat back as it was.
    fn resend_from(&mut self, index: usize, text: String, edited: bool) {
        if self.current_model().is_none() || self.is_current_streaming() {
            return;
        }
        // The send reads hooks.json again if it changed; reading it here
        // tells whether a copy of the chat is needed.
        self.hooks.refresh();
        let hooked = !self
            .hooks
            .config
            .for_event(Event::UserPromptSubmit)
            .is_empty();
        let Some(chat_id) = self.current.clone() else {
            return;
        };
        let Some(chat) = self.chats.get_mut(&chat_id) else {
            return;
        };
        let conversation = &mut chat.conversation;
        let messages = conversation.messages();
        let Some(attachments) = messages
            .get(index)
            .and_then(|m| resend_attachments(m, &text, edited))
        else {
            return;
        };
        let before = hooked.then(|| conversation.clone());
        conversation.truncate(index);
        self.hooks.resend = Some(Resend {
            chat_id,
            before,
            at: index,
            edited,
        });
        self.send_with_attachments(text, attachments);
        // Taken by the send's hooks, if it got that far.
        self.hooks.resend = None;
    }
}

/// Keeps saved file payloads, including pasted images and files no longer on
/// disk. Regeneration keeps every skill snapshot; edits keep the snapshots
/// selected by their `/commands`. Mentions are deduplicated by the send path.
fn resend_attachments(message: &Message, text: &str, edited: bool) -> Option<Vec<Attachment>> {
    if message.role != Role::User || message.notice {
        return None;
    }
    let attachments = if edited {
        crate::skills::prompt::expand_command(text.to_owned(), message.attachments.clone(), |_| {
            Ok(None)
        })
        .1
    } else {
        message.attachments.clone()
    };
    (!text.trim().is_empty() || !attachments.is_empty()).then_some(attachments)
}

/// Copies transcript and folder, not the source chat's permissions or task
/// state. Pinning the effective folder also keeps legacy chats with no stored
/// folder from following later changes to the default folder.
fn create_branch(
    chats: &mut Chats,
    source_id: &str,
    index: usize,
    folder: std::path::PathBuf,
) -> Option<String> {
    let source = chats.get(source_id)?;
    if index >= source.conversation.messages().len() {
        return None;
    }
    let conversation = source.conversation.clone_up_to(index);
    let title = format!("{} (branch)", source.title);
    let folder = source.workdir.clone().unwrap_or(folder);
    let id = chats.create(&title);
    if let Some(chat) = chats.get_mut(&id) {
        chat.title = title;
        chat.conversation = conversation;
        chat.workdir = Some(folder);
        // Keeps the branch's title: the model isn't asked to name it.
        chat.auto_titled = true;
    }
    Some(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attachment::AttachmentContent;
    use crate::conversation::{Conversation, Status};

    fn image() -> Attachment {
        Attachment {
            name: "pasted.png".into(),
            path: None,
            content: AttachmentContent::Image {
                mime: "image/png".into(),
                data: "aW1hZ2U=".into(),
            },
        }
    }

    #[test]
    fn resending_preserves_manual_payloads_and_accepts_image_only_messages() {
        let attachments = vec![
            image(),
            Attachment {
                name: "deleted.txt".into(),
                path: Some("/no-longer-present/deleted.txt".into()),
                content: AttachmentContent::Text("saved contents".into()),
            },
        ];
        let mut c = Conversation::default();
        c.push_user_with("old text".into(), attachments.clone());
        assert_eq!(
            resend_attachments(&c.messages()[0], "edited", true),
            Some(attachments.clone())
        );
        assert_eq!(
            resend_attachments(&c.messages()[0], "", true),
            Some(attachments)
        );
        c.push_user_with("".into(), vec![image()]);
        assert_eq!(
            resend_attachments(&c.messages()[1], "", true),
            Some(vec![image()])
        );
        c.push_user("text only".into());
        assert!(resend_attachments(&c.messages()[2], " ", true).is_none());
        c.push_notice("task news".into());
        assert!(resend_attachments(&c.messages()[3], "changed", true).is_none());
        c.start_reply();
        assert!(resend_attachments(&c.messages()[4], "changed", true).is_none());
    }

    #[test]
    fn skill_commands_are_reconstructed_once_and_edits_can_replace_or_remove_them() {
        let mut c = Conversation::default();
        c.push_user_with(
            "question".into(),
            vec![
                Attachment {
                    name: "review".into(),
                    path: Some("/skills/review/SKILL.md".into()),
                    content: AttachmentContent::Skill("instructions".into()),
                },
                image(),
            ],
        );
        let message = &c.messages()[0];
        let text = crate::skills::prompt::command_text(&message.text(), &message.attachments);
        assert_eq!(text, "/review question");
        assert_eq!(
            resend_attachments(message, &text, false),
            Some(message.attachments.clone())
        );
        assert_eq!(
            resend_attachments(message, "/review changed", true),
            Some(message.attachments.clone())
        );
        for text in ["/other changed", "without skill", ""] {
            assert_eq!(resend_attachments(message, text, true), Some(vec![image()]));
        }
    }

    #[test]
    fn regenerating_imported_skill_only_and_multiple_skill_messages_keeps_api_payloads() {
        use crate::skills::prompt;

        for names in [
            vec!["deleted"],
            vec!["deleted", "disabled", "replaced"],
            vec!["deleted", "deleted"],
        ] {
            for text in ["", "question", "/other question", "/deleted question"] {
                let mut c = Conversation::default();
                let attachments = names
                    .iter()
                    .enumerate()
                    .map(|(index, name)| Attachment {
                        name: (*name).into(),
                        path: Some(format!("/no-longer-present/{name}/SKILL.md")),
                        content: AttachmentContent::Skill(format!(
                            "saved {name} instructions {index}"
                        )),
                    })
                    .collect();
                c.push_user_with(text.into(), attachments);
                let imported: Conversation =
                    serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
                let message = &imported.messages()[0];
                let text = prompt::command_text(&message.text(), &message.attachments);
                let attachments = resend_attachments(message, &text, false).unwrap();
                let (text, attachments, notice) = prompt::expand_command(text, attachments, |_| {
                    panic!("regeneration must not consult the current catalog")
                });
                assert!(notice.is_none());
                let mut resent = Conversation::default();
                resent.push_user_with(text, attachments);
                assert_eq!(
                    crate::codex::conversation_input(&resent),
                    crate::codex::conversation_input(&imported)
                );
                assert!(resend_attachments(message, "", true).is_none());
                assert!(resend_attachments(message, "", false).is_some());
            }
        }
    }

    #[test]
    fn reconstructed_mentions_do_not_duplicate_saved_files() {
        let root =
            std::env::temp_dir().join(format!("agent-rs-resend-{}", crate::fs_util::random_hex(8)));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("note.txt");
        std::fs::write(&path, "original").unwrap();
        let mut files = vec![image()];
        assert!(crate::mentions::attach(&root, "@note.txt", &mut files).is_empty());
        let mut c = Conversation::default();
        c.push_user_with("see @note.txt".into(), files.clone());
        let mut resent = resend_attachments(&c.messages()[0], "see @note.txt", true).unwrap();
        std::fs::write(&path, "changed on disk").unwrap();
        assert!(crate::mentions::attach(&root, "see @note.txt @note.txt", &mut resent).is_empty());
        assert_eq!(
            resent, files,
            "resending keeps the saved payload, exactly once"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn branches_keep_the_original_or_effective_folder_but_not_permissions() {
        for explicit in [false, true] {
            let (mut chats, _) = Chats::load(None);
            let source_id = chats.create("source");
            let folder = std::path::PathBuf::from("/original");
            let fallback = std::path::PathBuf::from("/effective-default");
            let source = chats.get_mut(&source_id).unwrap();
            source.workdir = explicit.then(|| folder.clone());
            source.allow("dangerous command", &folder);
            source.allow_tool("mcp__server__write");
            source.conversation.push_user("prompt".into());
            source.conversation.start_reply();
            source
                .conversation
                .streaming_reply()
                .unwrap()
                .push_text("partial");
            let id = create_branch(&mut chats, &source_id, 1, fallback.clone()).unwrap();
            let branch = chats.get(&id).unwrap();
            assert_eq!(
                branch.workdir.as_ref(),
                Some(if explicit { &folder } else { &fallback })
            );
            assert!(branch.allowed_commands.is_empty());
            assert!(branch.allowed_tools.is_empty());
            assert!(branch.auto_titled);
            assert_eq!(branch.title, "source (branch)");
            assert_eq!(branch.conversation.messages()[1].status, Status::Stopped);
            assert!(chats.get(&source_id).unwrap().conversation.is_streaming());
            assert!(create_branch(&mut chats, &source_id, usize::MAX, fallback).is_none());
            assert_eq!(chats.iter().count(), 2);
        }
    }
}
