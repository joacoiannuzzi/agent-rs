//! The user's hooks in the agent loop. A call whose PreToolUse hooks match
//! waits for them before anything else decides about it, and one they block
//! never asks for approval; a call that ran waits for its PostToolUse hooks
//! before the next round. A message waits for the UserPromptSubmit hooks
//! before the turn's first round, and a turn that ends (unless the user
//! stopped it) starts the Stop hooks without waiting for them.

use std::path::Path;

use crate::app::AgentApp;
use crate::app::agent::Queued;
use crate::app::composer_state::{PendingAttachment, Thumbnail};
use crate::app::hooks::{PromptHooks, PromptUndo, Resend};
use crate::attachment::{Attachment, AttachmentContent};
use crate::backend::TaskId;
use crate::conversation::{Conversation, Status, ToolRun, ToolState};
use crate::hooks::{self, Event, HookContext, PreOutcome, PromptOutcome};

/// Pixels on the longer side of a thumbnail for a file put back in the
/// message box, as the message box makes them.
const THUMBNAIL_PIXELS: u32 = 128;

impl AgentApp {
    /// What hooks are told about where an event in `chat_id` happens.
    fn hook_context(&self, chat_id: &str) -> HookContext {
        HookContext {
            chat_id: chat_id.to_owned(),
            folder: self.workdir_for(Some(chat_id)),
            agent: None,
        }
    }

    /// Whether a call that just arrived waits for PreToolUse hooks first.
    pub(super) fn needs_pre_tool_hooks(&self, run: &ToolRun) -> bool {
        run.state == ToolState::Pending
            && self.hooks.config.any_matching(Event::PreToolUse, &run.name)
    }

    /// Starts the PreToolUse hooks for a call marked `HookCheck`.
    pub(super) fn start_pre_tool_hooks(&mut self, run: &ToolRun) {
        let Some(chat_id) = self.streaming.clone() else {
            return;
        };
        let context = self.hook_context(&chat_id);
        let Some(operation) = self.turn.operation(&run.call_id) else {
            return;
        };
        self.backend.run_pre_tool_hooks(
            operation,
            &self.hooks.config,
            context,
            run.name.clone(),
            run.arguments.clone(),
        );
    }

    /// A blocked call ends with the hook's reason; any other goes on to
    /// approval as if it had just arrived.
    pub(in crate::app) fn on_pre_tool_hooks(&mut self, call_id: &str, outcome: PreOutcome) {
        let mut checked = None;
        self.update_tool(call_id, |run| {
            if run.state != ToolState::HookCheck {
                return; // The turn ended meanwhile.
            }
            match outcome {
                PreOutcome::Allow => {
                    run.state = ToolState::Pending;
                    checked = Some(false);
                }
                PreOutcome::Block(reason) => {
                    run.state = ToolState::Denied;
                    run.result = Some(hooks::blocked_result(&reason));
                    run.output = reason;
                    checked = Some(true);
                }
            }
        });
        match checked {
            Some(true) => self.advance_turn(),
            Some(false) => self.route_call(call_id),
            None => {}
        }
    }

    /// Starts the PostToolUse hooks that match a call that just ran; the
    /// next round waits for them.
    pub(super) fn start_post_tool_hooks(&mut self, run: &ToolRun) {
        if !self
            .hooks
            .config
            .any_matching(Event::PostToolUse, &run.name)
        {
            return;
        }
        let Some(chat_id) = self.streaming.clone() else {
            return;
        };
        let context = self.hook_context(&chat_id);
        self.hooks.post_running.insert(run.call_id.clone());
        let Some(operation) = self.turn.operation(&run.call_id) else {
            return;
        };
        self.backend.run_post_tool_hooks(
            operation,
            &self.hooks.config,
            context,
            (run.name.clone(), run.arguments.clone()),
            run.result.clone().unwrap_or_default(),
        );
    }

    /// Adds the PostToolUse hooks' note to the call's result and card, then
    /// moves the turn on.
    pub(in crate::app) fn on_post_tool_hooks(&mut self, call_id: &str, note: Option<String>) {
        if !self.hooks.post_running.remove(call_id) {
            return; // The turn ended meanwhile.
        }
        if let Some(note) = note {
            self.update_tool(call_id, |run| {
                if let Some(result) = &mut run.result {
                    *result = hooks::with_note(result, &note);
                }
                run.output = hooks::with_note(&run.output, &note).trim_start().to_owned();
            });
        }
        self.advance_turn();
    }

    /// Starts the UserPromptSubmit hooks for a message just added to
    /// `chat_id`, if there are any; `created` says this send made the chat.
    /// Returns whether the turn waits for them.
    pub(super) fn start_prompt_hooks(
        &mut self,
        chat_id: &str,
        prompt: &str,
        created: bool,
    ) -> bool {
        let resend = self.hooks.resend.take().filter(|r| r.chat_id == chat_id);
        if self
            .hooks
            .config
            .for_event(Event::UserPromptSubmit)
            .is_empty()
        {
            return false;
        }
        let undo = undo_for(resend, created);
        let context = self.hook_context(chat_id);
        let Some(turn) = self.turn.active().cloned() else {
            return false;
        };
        let task =
            self.backend
                .run_prompt_hooks(turn, &self.hooks.config, context, prompt.to_owned());
        self.hooks.prompt = Some(PromptHooks { task, undo });
        true
    }

    /// Sends the message with what the hooks added, or takes it back if a
    /// hook blocked it.
    pub(in crate::app) fn on_prompt_hooks(
        &mut self,
        id: TaskId,
        chat_id: &str,
        outcome: PromptOutcome,
    ) {
        if self.hooks.prompt.as_ref().map(|p| p.task) != Some(id) {
            return;
        }
        let Some(PromptHooks { undo, .. }) = self.hooks.prompt.take() else {
            return;
        };
        if let PromptUndo::Steer(queued) = undo {
            return match outcome {
                // Delivering checks the turn still runs, or gives it back.
                PromptOutcome::Continue(context) => self.deliver_steering(queued, context),
                PromptOutcome::Block(reason) => self.give_back_steering(queued, reason),
            };
        }
        if self.streaming.as_deref() != Some(chat_id) {
            return; // Stopped meanwhile.
        }
        match outcome {
            PromptOutcome::Continue(context) => {
                if let Some(context) = context
                    && let Some(chat) = self.chats.get_mut(chat_id)
                {
                    let conversation = &mut chat.conversation;
                    if let Some(index) = prompt_index(conversation) {
                        conversation.set_hook_context(index, context);
                    }
                    self.persist(chat_id);
                }
                if !self.compact_before_send(chat_id) {
                    self.request_round(chat_id);
                }
            }
            PromptOutcome::Block(reason) => self.take_back_message(chat_id, undo, reason),
        }
    }

    /// Starts the UserPromptSubmit hooks for a message about to steer the
    /// turn in `chat_id`; it joins the turn once they let it. Returns
    /// whether any hooks run.
    pub(super) fn start_steer_hooks(&mut self, chat_id: &str, queued: Queued) -> bool {
        // Edits to hooks.json apply from the next message, as for any send.
        self.hooks.refresh();
        if self
            .hooks
            .config
            .for_event(Event::UserPromptSubmit)
            .is_empty()
        {
            return false;
        }
        let context = self.hook_context(chat_id);
        let Some(turn) = self.turn.active().cloned() else {
            return false;
        };
        let prompt = queued.text.clone();
        let task = self
            .backend
            .run_prompt_hooks(turn, &self.hooks.config, context, prompt);
        self.hooks.prompt = Some(PromptHooks {
            task,
            undo: PromptUndo::Steer(queued),
        });
        true
    }

    /// A hook blocked a message meant to steer the turn: it goes back in
    /// the message box (or the alert, if that can't take it) with the
    /// hook's reason, and the turn goes on as if it hadn't been sent.
    fn give_back_steering(&mut self, queued: Queued, reason: String) {
        let open = self.current.as_deref() == Some(queued.chat_id.as_str());
        let mut message = reason;
        if open {
            self.composer
                .restore_submission(queued.typed, queued.typed_files);
        } else {
            message = with_unsent(message, &queued.typed, &queued.typed_files);
        }
        self.settings_ui.alert = Some(crate::app::settings_ui::Alert {
            title: "Message blocked by a hook".into(),
            message,
        });
        if self.streaming.as_deref() == Some(queued.chat_id.as_str()) {
            self.advance_turn();
        }
    }

    /// Ends a turn whose message a hook blocked: the chat is put back as
    /// `undo` says, the message goes back in the message box with its
    /// files, and the hook's reason is shown. Text that can't go back in
    /// the message box (another chat is open, or it isn't empty) is shown
    /// with the reason instead.
    fn take_back_message(&mut self, chat_id: &str, undo: PromptUndo, reason: String) {
        self.backend.stop_chat();
        self.turn.finish();
        self.streaming = None;
        let folder = self.workdir_for(Some(chat_id));
        let Some(chat) = self.chats.get_mut(chat_id) else {
            return;
        };
        let workdir = chat.workdir.clone();
        let Some(taken) = take_back(&mut chat.conversation, undo) else {
            return;
        };
        let open = self.current.as_deref() == Some(chat_id);
        // Queue the rollback before deleting a newly created chat. If deletion
        // fails, disk must not retain the prompt that the hook just rejected.
        self.persist(chat_id);
        if taken.remove_chat {
            if let Err(e) = self.chats.delete(chat_id) {
                self.notice = Some(e);
            }
            if open {
                self.new_chat_workdir = workdir;
            }
        }
        let mut message = reason;
        match taken.give_back {
            GiveBack::Compose { text, files } => {
                let files = hand_attached(&text, files, &folder);
                let composer = &mut self.composer;
                if open && composer.text.trim().is_empty() && composer.attachments.is_empty() {
                    composer.text = text;
                    composer.attachments = files.into_iter().map(pending).collect();
                    composer.focus = true;
                } else {
                    message = with_unsent(message, &text, &files);
                }
            }
            GiveBack::Edited(text) => message = with_edit(message, &text),
            GiveBack::Nothing => {}
        }
        self.settings_ui.alert = Some(crate::app::settings_ui::Alert {
            title: "Message blocked by a hook".into(),
            message,
        });
        // Messages sent while the hooks ran never reached the turn.
        self.return_queued(chat_id);
    }

    /// Whether the turn waits on hooks before its next round.
    pub(super) fn hooks_busy(&self) -> bool {
        !self.hooks.post_running.is_empty() || self.hooks.prompt.is_some()
    }

    /// Forgets the turn's hooks in progress (stopping the turn stops them)
    /// and starts the Stop hooks, unless the user stopped it.
    pub(super) fn end_turn_hooks(&mut self, chat_id: &str, status: &Status) {
        self.hooks.post_running.clear();
        // A message still waiting on its hooks to steer the turn keeps
        // waiting, unsent, with the others.
        if let Some(PromptHooks {
            undo: PromptUndo::Steer(queued),
            ..
        }) = self.hooks.prompt.take()
        {
            self.steering.push_front(queued);
        }
        let reason = match status {
            Status::Done => "done",
            Status::Incomplete(_) => "incomplete",
            Status::Failed(_) => "failed",
            Status::RoundLimit(_) => "round_limit",
            Status::Stopped | Status::Streaming => return,
        };
        if self.hooks.config.for_event(Event::Stop).is_empty() {
            return;
        }
        let context = self.hook_context(chat_id);
        self.backend
            .run_stop_hooks(&self.hooks.config, context, reason);
    }
}

/// The user message the newest reply answers.
fn prompt_index(conversation: &Conversation) -> Option<usize> {
    conversation.prompt_for(conversation.messages().len().saturating_sub(1))
}

/// How to put the chat back if a hook blocks the message being sent:
/// `resend` is what an edit or regenerate left, and `created` says the send
/// made the chat. Only a send that made the chat removes it again; an edit
/// or regenerate never deletes it.
fn undo_for(resend: Option<Resend>, created: bool) -> PromptUndo {
    match resend {
        Some(Resend {
            before: Some(before),
            at,
            edited,
            ..
        }) => PromptUndo::Restore { before, at, edited },
        Some(_) => PromptUndo::Drop,
        None if created => PromptUndo::Remove,
        None => PromptUndo::Drop,
    }
}

/// A blocked message, taken back out of its chat.
#[derive(Debug, PartialEq)]
struct TakenBack {
    give_back: GiveBack,
    /// Sending it created the chat, so the chat goes too.
    remove_chat: bool,
}

/// What of a blocked message goes back to the user.
#[derive(Debug, PartialEq)]
enum GiveBack {
    /// Its text, skills as `/name` commands, and the files sent with it, for
    /// the message box.
    Compose {
        text: String,
        files: Vec<Attachment>,
    },
    /// An edit's new text: the chat is back as it was before the edit, so
    /// the text only has the alert to go to.
    Edited(String),
    /// Nothing: a regenerated message is back in the chat as it was.
    Nothing,
}

/// Takes the message the newest reply answers back out of `conversation`,
/// with the reply, the way `undo` says. `None` if there is no such message
/// and nothing to put back.
fn take_back(conversation: &mut Conversation, undo: PromptUndo) -> Option<TakenBack> {
    let index = prompt_index(conversation);
    let (text, files) = match index.map(|i| &conversation.messages()[i]) {
        Some(message) => {
            let text = crate::skills::prompt::command_text(&message.text(), &message.attachments);
            let files: Vec<Attachment> = message
                .attachments
                .iter()
                .filter(|a| !matches!(a.content, AttachmentContent::Skill(_)))
                .cloned()
                .collect();
            (text, files)
        }
        None => (String::new(), Vec::new()),
    };
    match undo {
        PromptUndo::Restore { before, at, edited } => {
            // News of background tasks sent with the message stays, after
            // the messages put back.
            let news: Vec<String> = index
                .map(|i| &conversation.messages()[at.min(i)..i])
                .unwrap_or_default()
                .iter()
                .filter(|m| m.notice)
                .map(|m| m.text())
                .collect();
            *conversation = before;
            for text in news {
                conversation.push_notice(text);
            }
            let give_back = if edited && index.is_some() {
                GiveBack::Edited(text)
            } else {
                GiveBack::Nothing
            };
            Some(TakenBack {
                give_back,
                remove_chat: false,
            })
        }
        // Never in the chat, so there is nothing to take out of it.
        PromptUndo::Steer(_) => None,
        PromptUndo::Drop | PromptUndo::Remove => {
            conversation.truncate(index?);
            Some(TakenBack {
                give_back: GiveBack::Compose { text, files },
                remove_chat: matches!(undo, PromptUndo::Remove),
            })
        }
    }
}

/// The files of a blocked message to put back in the message box: those
/// the user attached, not the ones `text` mentions with `@path` in
/// `folder`, which sending the text attaches again.
fn hand_attached(text: &str, files: Vec<Attachment>, folder: &Path) -> Vec<Attachment> {
    let mentioned: Vec<String> = crate::mentions::parse(text)
        .into_iter()
        .filter_map(|mention| crate::mentions::resolve(folder, mention))
        .map(|path| path.display().to_string())
        .collect();
    files
        .into_iter()
        .filter(|file| file.path.as_ref().is_none_or(|p| !mentioned.contains(p)))
        .collect()
}

/// A sent file as a chip in the message box again.
fn pending(attachment: Attachment) -> PendingAttachment {
    let thumbnail = attachment
        .image_bytes()
        .and_then(|bytes| crate::app::views::preview::decode_image(&bytes, THUMBNAIL_PIXELS))
        .map_or(Thumbnail::None, Thumbnail::Pixels);
    PendingAttachment::Ready {
        attachment,
        thumbnail,
    }
}

/// The alert's text with a blocked message that couldn't go back in the
/// message box, so it isn't lost.
fn with_unsent(reason: String, text: &str, files: &[Attachment]) -> String {
    let mut message = reason;
    if !text.trim().is_empty() {
        message.push_str("\n\nYour message:\n");
        message.push_str(text);
    }
    if !files.is_empty() {
        let names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
        message.push_str("\n\nAttached: ");
        message.push_str(&names.join(", "));
    }
    message
}

/// The alert's text with an edit's new text, so it isn't lost.
fn with_edit(reason: String, text: &str) -> String {
    format!("{reason}\n\nThe chat is as it was before your edit. Your edit:\n{text}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attachment::AttachmentContent;

    fn file(name: &str, path: Option<&str>) -> Attachment {
        Attachment {
            name: name.into(),
            path: path.map(Into::into),
            content: AttachmentContent::Text("contents".into()),
        }
    }

    fn texts(conversation: &Conversation) -> Vec<String> {
        conversation.messages().iter().map(|m| m.text()).collect()
    }

    /// A chat with one exchange: "hi", answered "hello".
    fn chat() -> Conversation {
        let mut conversation = Conversation::default();
        conversation.push_user("hi".into());
        conversation.start_reply();
        conversation.streaming_reply().unwrap().push_text("hello");
        conversation.finish_reply(Status::Done);
        conversation
    }

    /// What an edit or regenerate of message `at` does before sending
    /// `text`: copies the chat, cuts it, and sends.
    fn resend(conversation: &mut Conversation, at: usize, text: &str, edited: bool) -> Resend {
        let before = conversation.clone_up_to(conversation.messages().len() - 1);
        conversation.truncate(at);
        conversation.push_user(text.into());
        conversation.start_reply();
        Resend {
            chat_id: "c1".into(),
            before: Some(before),
            at,
            edited,
        }
    }

    #[test]
    fn a_blocked_regenerate_keeps_the_chat() {
        let mut conversation = chat();
        let resend = resend(&mut conversation, 0, "hi", false);
        // The message is the chat's first, but the chat isn't new.
        let undo = undo_for(Some(resend), true);
        let taken = take_back(&mut conversation, undo).unwrap();
        assert_eq!(
            taken,
            TakenBack {
                give_back: GiveBack::Nothing,
                remove_chat: false,
            }
        );
        assert_eq!(texts(&conversation), ["hi", "hello"]);
        assert_eq!(conversation.messages()[1].status, Status::Done);
    }

    #[test]
    fn a_blocked_edit_keeps_the_chat_and_hands_back_the_edit() {
        let mut conversation = chat();
        conversation.push_user("and then?".into());
        conversation.start_reply();
        conversation.finish_reply(Status::Done);
        let resend = resend(&mut conversation, 0, "hi there", true);
        let taken = take_back(&mut conversation, undo_for(Some(resend), true)).unwrap();
        assert_eq!(taken.give_back, GiveBack::Edited("hi there".into()));
        assert!(!taken.remove_chat);
        assert_eq!(texts(&conversation), ["hi", "hello", "and then?", ""]);
    }

    #[test]
    fn a_resend_without_a_copy_never_deletes_the_chat() {
        let resend = Resend {
            chat_id: "c1".into(),
            before: None,
            at: 0,
            edited: true,
        };
        assert!(matches!(undo_for(Some(resend), true), PromptUndo::Drop));
        assert!(matches!(undo_for(None, false), PromptUndo::Drop));
    }

    #[test]
    fn a_new_chat_whose_first_message_is_blocked_goes() {
        let mut conversation = Conversation::default();
        let skill = Attachment {
            name: "review".into(),
            path: Some("/skills/review/SKILL.md".into()),
            content: AttachmentContent::Skill("Review the diff.".into()),
        };
        let dropped = file("notes.txt", Some("/tmp/notes.txt"));
        conversation.push_user_with("look".into(), vec![skill, dropped.clone()]);
        conversation.start_reply();
        let taken = take_back(&mut conversation, undo_for(None, true)).unwrap();
        assert!(taken.remove_chat);
        assert!(conversation.is_empty());
        // The skill goes back as its command, the file as a file.
        assert_eq!(
            taken.give_back,
            GiveBack::Compose {
                text: "/review look".into(),
                files: vec![dropped],
            }
        );
    }

    #[test]
    fn a_blocked_message_leaves_the_messages_before_it() {
        let mut conversation = chat();
        conversation.push_notice("<task-notification>done</task-notification>".into());
        conversation.push_user("next".into());
        conversation.start_reply();
        let taken = take_back(&mut conversation, undo_for(None, false)).unwrap();
        assert!(!taken.remove_chat);
        assert_eq!(
            texts(&conversation),
            ["hi", "hello", "<task-notification>done</task-notification>"]
        );
    }

    #[test]
    fn task_news_sent_with_a_resend_stays() {
        let mut conversation = chat();
        let undo = {
            let before = conversation.clone_up_to(1);
            conversation.truncate(0);
            conversation.push_notice("news".into());
            conversation.push_user("hi".into());
            conversation.start_reply();
            undo_for(
                Some(Resend {
                    chat_id: "c1".into(),
                    before: Some(before),
                    at: 0,
                    edited: false,
                }),
                false,
            )
        };
        take_back(&mut conversation, undo).unwrap();
        assert_eq!(texts(&conversation), ["hi", "hello", "news"]);
        assert!(conversation.messages()[2].notice);
    }

    #[test]
    fn files_the_text_mentions_are_attached_again_not_put_back() {
        let folder =
            std::env::temp_dir().join(format!("agent-rs-hooks-{}", crate::fs_util::random_hex(8)));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("a.rs"), "").unwrap();
        let mentioned = folder.canonicalize().unwrap().join("a.rs");
        let mentioned = file("a.rs", Some(&mentioned.display().to_string()));
        let dropped = file("b.rs", Some("/elsewhere/b.rs"));
        let pasted = file("pasted-image-1.png", None);
        let files = vec![mentioned, dropped.clone(), pasted.clone()];
        assert_eq!(
            hand_attached("see @a.rs and @missing.rs", files, &folder),
            [dropped, pasted]
        );
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn the_alert_keeps_what_couldnt_go_back() {
        let files = [file("a.png", None), file("b.txt", None)];
        assert_eq!(
            with_unsent("no secrets".into(), "my secret", &files),
            "no secrets\n\nYour message:\nmy secret\n\nAttached: a.png, b.txt"
        );
        assert_eq!(with_unsent("no".into(), "  ", &[]), "no");
        assert!(with_edit("no".into(), "new text").ends_with("Your edit:\nnew text"));
    }
}
