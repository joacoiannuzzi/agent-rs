//! Recovers a rewound prompt only when its text and attachments can be kept safely.

use crate::app::state::Composer;
use crate::conversation::{Conversation, Role};

/// Navigation, a newer draft or shutdown must never discard the removed prompt.
/// In those cases the files may already be restored, but the transcript stays intact.
pub(super) fn restore_prompt(
    conversation: &mut Conversation,
    composer: &mut Composer,
    index: usize,
    chat_is_open: bool,
) -> Result<(), String> {
    if !chat_is_open || !composer.text.is_empty() || !composer.attachments.is_empty() {
        return Err(
            "Files were reverted, but the conversation was kept because its prompt could not \
             safely return to the composer. Its original messages and attachments are still \
             available in the chat; use Edit or Regenerate there when ready."
                .into(),
        );
    }
    let Some(message) = conversation.messages().get(index) else {
        return Err("Files were reverted, but the original message is no longer available.".into());
    };
    if message.role != Role::User || message.notice {
        return Err(
            "Files were reverted, but the message cannot be restored to the composer.".into(),
        );
    }
    let text = crate::skills::prompt::command_text(&message.text(), &message.attachments);
    let attachments = message.attachments.clone();
    conversation.truncate(index);
    composer.restore_submission(text, attachments);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attachment::{Attachment, AttachmentContent};
    use crate::conversation::Status;

    fn conversation() -> Conversation {
        let mut conversation = Conversation::default();
        conversation.push_user_with(
            "original prompt".into(),
            vec![Attachment {
                name: "missing.txt".into(),
                path: Some("/no-longer-present/missing.txt".into()),
                content: AttachmentContent::Text("saved file contents".into()),
            }],
        );
        conversation.start_reply();
        conversation.finish_reply(Status::Done);
        conversation
    }

    #[test]
    fn navigation_or_shutdown_keeps_the_original_chat_and_other_composer() {
        for draft in ["", "draft in another chat"] {
            let mut chat = conversation();
            let original = chat.clone();
            let mut composer = Composer {
                text: draft.into(),
                ..Default::default()
            };
            assert!(restore_prompt(&mut chat, &mut composer, 0, false).is_err());
            assert!(chat == original);
            assert_eq!(composer.text, draft);
            assert!(composer.attachments.is_empty());
        }
    }

    #[test]
    fn a_draft_typed_while_files_are_restored_is_not_overwritten() {
        let mut chat = conversation();
        let original = chat.clone();
        let mut composer = Composer {
            text: "new draft".into(),
            ..Default::default()
        };
        assert!(restore_prompt(&mut chat, &mut composer, 0, true).is_err());
        assert!(chat == original);
        assert_eq!(composer.text, "new draft");
        composer.text.clear();
        composer.restore_submission(String::new(), original.messages()[0].attachments.clone());
        assert!(restore_prompt(&mut chat, &mut composer, 0, true).is_err());
        assert!(chat == original);
        assert_eq!(composer.attachments.len(), 1);
    }

    #[test]
    fn an_open_empty_composer_recovers_the_original_payload_before_truncation() {
        let mut chat = conversation();
        let expected = chat.messages()[0].attachments.clone();
        let mut composer = Composer::default();
        restore_prompt(&mut chat, &mut composer, 0, true).unwrap();
        assert!(chat.is_empty());
        assert_eq!(composer.text, "original prompt");
        assert_eq!(composer.take_attachments(), expected);
        assert!(composer.focus);
    }
}
