//! Undo and review for the agent's patches: records each applied patch's
//! files (see [`crate::checkpoints`]), reverts a turn's changes, optionally
//! rewinding the chat with them, and opens the diff of a turn, a patch or a
//! file.
//!
//! A turn is a user message and the replies up to the next one; its changes
//! are those of the `apply_patch` calls in those replies, and of the patches
//! of sub-agents their `spawn_agent` calls started (task news the app
//! sends counts toward the turn it arrives in).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use eframe::egui;

use super::AgentApp;
use super::action::Action;
use super::settings_ui::Alert;
use super::views;
use super::views::chat::changes::{PatchState, TurnChanges, TurnState};
use crate::chats::ChatId;
use crate::checkpoints::diff::{FileDiff, shown_path};
use crate::checkpoints::{
    CheckpointStore, FileChange, FileState, History, NetChange, RevertPlan, RevertScope,
};
use crate::conversation::{Conversation, Part, Role, ToolKind};

/// Something the user asked of the undo and review features.
#[derive(Clone, Debug, PartialEq)]
pub enum CheckpointAction {
    /// Show the changes of the turn that starts at this user message.
    ReviewTurn(usize),
    /// Show the changes of one patch call.
    ReviewPatch(String),
    /// Show a file's changes over the whole chat. `path` is as the patch
    /// named it; `message` holds its latest edit, shown instead when no
    /// changes were recorded.
    ReviewFile {
        path: String,
        message: usize,
    },
    CloseReview,
    /// Open the dialog that reverts the turn starting at this user message.
    AskRevert(usize),
    /// In that dialog, also rewind the chat to before the message.
    SetRewind(bool),
    ConfirmRevert,
    CancelRevert,
}

/// The review dialog: a list of file diffs.
pub struct Review {
    pub title: String,
    /// The user message or file it is about, on one line.
    pub subtitle: String,
    /// Paths show relative to this folder (the chat's).
    pub base: PathBuf,
    pub files: Vec<FileDiff>,
    /// The message to scroll to with "Show in chat".
    pub message: Option<usize>,
}

/// The confirmation shown before files are put back.
pub struct RevertDialog {
    chat_id: ChatId,
    /// The user message whose turn is reverted.
    message: usize,
    plan: RevertPlan,
    /// Also drop the message and everything after it.
    pub rewind: bool,
    /// Rewinding is possible: no reply is in progress.
    pub can_rewind: bool,
    /// Files put back, relative to the chat's folder where possible.
    pub files: Vec<String>,
    /// Files changed since the agent wrote them, which reverting overwrites.
    pub conflicts: Vec<String>,
    /// Files that can't be put back, with the reason.
    pub skipped: Vec<(String, String)>,
}

#[cfg(test)]
impl RevertDialog {
    /// A dialog putting back `files`, `conflicts` among them, for view tests.
    pub fn sample(files: &[&str], conflicts: &[&str], rewind: bool) -> Self {
        let owned = |list: &[&str]| list.iter().map(|s| s.to_string()).collect();
        Self {
            chat_id: "chat".into(),
            message: 0,
            plan: RevertPlan {
                steps: Vec::new(),
                skipped: Vec::new(),
            },
            rewind,
            can_rewind: true,
            files: owned(files),
            conflicts: owned(conflicts),
            skipped: Vec::new(),
        }
    }
}

/// Recorded file histories and the open dialogs.
pub struct CheckpointsState {
    store: Option<CheckpointStore>,
    /// Histories loaded so far, by chat.
    histories: HashMap<ChatId, History>,
    pub review: Option<Review>,
    pub revert: Option<RevertDialog>,
}

impl CheckpointsState {
    pub fn new() -> Self {
        Self::with_store(CheckpointStore::open_default())
    }

    pub fn with_store(store: Option<CheckpointStore>) -> Self {
        Self {
            store,
            histories: HashMap::new(),
            review: None,
            revert: None,
        }
    }

    /// A dialog of these is open, so chat shortcuts stay off.
    pub fn dialog_open(&self) -> bool {
        self.review.is_some() || self.revert.is_some()
    }

    /// The chat's history, loaded from disk the first time.
    fn history(&mut self, chat_id: &str) -> &mut History {
        self.store_and_history(chat_id).1
    }

    /// The store, if there is one, and the chat's history, both at once.
    fn store_and_history(&mut self, chat_id: &str) -> (Option<&CheckpointStore>, &mut History) {
        let Self {
            store, histories, ..
        } = self;
        let history = histories.entry(chat_id.to_owned()).or_insert_with(|| {
            store
                .as_ref()
                .map_or_else(History::default, |s| s.load(chat_id))
        });
        (store.as_ref(), history)
    }

    /// Reads kept file states back, turning failures into a reason.
    fn read(&self, chat_id: &str, change: &NetChange) -> (FileState, FileState) {
        let get = |stored| match &self.store {
            Some(store) => store
                .get(chat_id, stored)
                .unwrap_or_else(FileState::Skipped),
            None => FileState::Skipped("file history isn't saved on this computer".into()),
        };
        (get(&change.before), get(&change.after))
    }

    fn diffs(&self, chat_id: &str, changes: &[NetChange]) -> Vec<FileDiff> {
        changes
            .iter()
            .map(|change| {
                let (before, after) = self.read(chat_id, change);
                let mut diff = FileDiff::new(
                    change.path.clone(),
                    change.moved_from.clone(),
                    &before,
                    &after,
                );
                diff.reverted = change.reverted;
                diff
            })
            .collect()
    }
}

impl AgentApp {
    /// Keeps what an applied patch changed, under the turn in progress.
    pub(super) fn record_patch(&mut self, call_id: &str, changes: &[FileChange]) {
        if let Some(chat_id) = self.streaming.clone() {
            self.record_changes(&chat_id, call_id, None, changes);
        }
    }

    /// Keeps what a sub-agent's patch changed, under the `spawn_agent` call
    /// that started it, so it shows and reverts with that call's turn even
    /// when the sub-agent ran in the background.
    pub(super) fn record_task_patch(
        &mut self,
        task_id: &str,
        call_id: &str,
        changes: &[FileChange],
    ) {
        let Some(task) = self.tasks.get(task_id) else {
            return;
        };
        let Some(spawned_by) = task.spawned_by.clone() else {
            return;
        };
        let chat_id = task.chat_id.clone();
        let id = format!("{spawned_by}/{call_id}");
        self.record_changes(&chat_id, &id, Some(&spawned_by), changes);
    }

    fn record_changes(
        &mut self,
        chat_id: &str,
        call_id: &str,
        owner: Option<&str>,
        changes: &[FileChange],
    ) {
        if changes.is_empty() {
            return;
        }
        let (store, history) = self.checkpoints.store_and_history(chat_id);
        let Some(store) = store else {
            return;
        };
        if let Err(e) = store.record(chat_id, history, call_id, owner, changes) {
            self.notice = Some(format!("Couldn't save the file history for undo: {e}"));
        }
    }

    /// Deletes a deleted chat's file history.
    pub(super) fn forget_checkpoints(&mut self, chat_id: &str) {
        let state = &mut self.checkpoints;
        state.histories.remove(chat_id);
        if let Some(store) = &state.store
            && let Err(e) = store.delete(chat_id)
        {
            self.notice = Some(e);
        }
    }

    /// What the open chat's turns and patch cards show about file changes.
    pub(super) fn turn_changes(&mut self) -> TurnChanges {
        let Some(chat_id) = self.current.clone() else {
            return TurnChanges::default();
        };
        let Some(chat) = self.chats.get(&chat_id) else {
            return TurnChanges::default();
        };
        let history = self.checkpoints.history(&chat_id);
        let mut changes = TurnChanges::default();
        if history.records.is_empty() {
            return changes;
        }
        for (message, calls) in turns(&chat.conversation) {
            let ids: Vec<&str> = calls.iter().map(String::as_str).collect();
            let Some(reverted) = history.reverted(ids.iter().copied()) else {
                continue;
            };
            let can_revert = RevertPlan::new(history, &ids, RevertScope::Turn)
                .is_some_and(|plan| !plan.steps.is_empty());
            changes.turns.insert(
                message,
                TurnState {
                    files: history.net_changes(ids.iter().copied()).len(),
                    reverted,
                    can_revert,
                },
            );
            for id in ids {
                if let Some(reverted) = history.reverted([id]) {
                    changes
                        .patches
                        .insert(id.to_owned(), PatchState { reverted });
                }
            }
        }
        changes
    }

    /// The review dialog and the revert confirmation, when open.
    pub(super) fn checkpoint_dialogs(&self, ctx: &egui::Context) -> Vec<Action> {
        let mut actions = Vec::new();
        if let Some(review) = &self.checkpoints.review {
            actions.extend(views::diff::review(ctx, review));
        }
        if let Some(dialog) = &self.checkpoints.revert {
            actions.extend(views::diff::revert_dialog(ctx, dialog));
        }
        actions
    }

    pub(super) fn apply_checkpoint(&mut self, action: CheckpointAction) {
        match action {
            CheckpointAction::ReviewTurn(message) => self.review_turn(message),
            CheckpointAction::ReviewPatch(call_id) => self.review_patch(&call_id),
            CheckpointAction::ReviewFile { path, message } => self.review_file(&path, message),
            CheckpointAction::CloseReview => self.checkpoints.review = None,
            CheckpointAction::AskRevert(message) => self.ask_revert(message),
            CheckpointAction::SetRewind(on) => self.set_rewind(on),
            CheckpointAction::ConfirmRevert => self.confirm_revert(),
            CheckpointAction::CancelRevert => self.checkpoints.revert = None,
        }
    }

    fn review_turn(&mut self, message: usize) {
        let Some((chat_id, calls)) = self.turn_calls(message, false) else {
            return;
        };
        let prompt = self
            .chats
            .get(&chat_id)
            .and_then(|chat| chat.conversation.messages().get(message))
            .map(|m| first_line(&m.text()))
            .unwrap_or_default();
        let ids: Vec<&str> = calls.iter().map(String::as_str).collect();
        let changes = self.checkpoints.history(&chat_id).net_changes(ids);
        self.open_review(
            &chat_id,
            "Changes in this turn",
            prompt,
            &changes,
            Some(message),
        );
    }

    fn review_patch(&mut self, call_id: &str) {
        let Some(chat_id) = self.current.clone() else {
            return;
        };
        let changes = self.checkpoints.history(&chat_id).net_changes([call_id]);
        let message = self.chats.get(&chat_id).and_then(|chat| {
            chat.conversation
                .messages()
                .iter()
                .position(|m| m.tools().any(|run| run.call_id == call_id))
        });
        self.open_review(&chat_id, "Patch changes", String::new(), &changes, message);
    }

    fn review_file(&mut self, path: &str, message: usize) {
        let Some(chat_id) = self.current.clone() else {
            return;
        };
        let changes = self.checkpoints.history(&chat_id).file_changes(path);
        if changes.is_empty() {
            // Nothing recorded (an older chat): show where it changed instead.
            self.transcript.reveal(message);
            return;
        }
        let subtitle = "Every change the agent's patches made to it in this chat".to_owned();
        self.open_review(&chat_id, path, subtitle, &changes, Some(message));
    }

    fn open_review(
        &mut self,
        chat_id: &str,
        title: &str,
        subtitle: String,
        changes: &[NetChange],
        message: Option<usize>,
    ) {
        if changes.is_empty() {
            return;
        }
        let files = self.checkpoints.diffs(chat_id, changes);
        self.checkpoints.review = Some(Review {
            title: title.to_owned(),
            subtitle,
            base: self.workdir_for(Some(chat_id)),
            files,
            message,
        });
    }

    /// The open chat and the patch calls of the turn at user message
    /// `message`; with `later`, of every turn from it on.
    fn turn_calls(&self, message: usize, later: bool) -> Option<(ChatId, Vec<String>)> {
        let chat_id = self.current.clone()?;
        let chat = self.chats.get(&chat_id)?;
        let turns = turns(&chat.conversation);
        let at = turns.iter().position(|(start, _)| *start == message)?;
        let calls = if later {
            turns[at..].iter().flat_map(|(_, c)| c.clone()).collect()
        } else {
            turns[at].1.clone()
        };
        Some((chat_id, calls))
    }

    fn ask_revert(&mut self, message: usize) {
        self.checkpoints.revert = self.revert_dialog(message, false);
    }

    fn set_rewind(&mut self, rewind: bool) {
        let Some(dialog) = &self.checkpoints.revert else {
            return;
        };
        let message = dialog.message;
        if let Some(updated) = self.revert_dialog(message, rewind) {
            self.checkpoints.revert = Some(updated);
        }
    }

    /// The confirmation for reverting the turn at `message`; with `rewind`,
    /// for rewinding the chat and every later change too.
    fn revert_dialog(&mut self, message: usize, rewind: bool) -> Option<RevertDialog> {
        let (chat_id, calls) = self.turn_calls(message, rewind)?;
        let ids: Vec<&str> = calls.iter().map(String::as_str).collect();
        let scope = if rewind {
            RevertScope::Everything
        } else {
            RevertScope::Turn
        };
        let plan = RevertPlan::new(self.checkpoints.history(&chat_id), &ids, scope)?;
        let base = self.workdir_for(Some(&chat_id));
        let shown = |path: &Path| shown_path(path, &base);
        Some(RevertDialog {
            files: plan.steps.iter().map(|s| shown(&s.path)).collect(),
            conflicts: plan.conflicts().iter().map(|p| shown(p)).collect(),
            skipped: plan
                .skipped
                .iter()
                .map(|(path, why)| (shown(path), why.clone()))
                .collect(),
            can_rewind: !self.is_current_streaming(),
            chat_id,
            message,
            plan,
            rewind,
        })
    }

    fn confirm_revert(&mut self) {
        let Some(dialog) = self.checkpoints.revert.take() else {
            return;
        };
        // The chat may have changed under the dialog.
        if self.current.as_deref() != Some(dialog.chat_id.as_str()) {
            return;
        }
        let rewind = dialog.rewind && !self.is_current_streaming();
        let (store, history) = self.checkpoints.store_and_history(&dialog.chat_id);
        let Some(store) = store else {
            return;
        };
        let errors = dialog.plan.apply(store, &dialog.chat_id, history);
        if !errors.is_empty() {
            self.settings_ui.alert = Some(Alert {
                title: "Some files couldn't be reverted".into(),
                message: errors.join("\n"),
            });
        }
        if rewind {
            self.rewind_chat(&dialog.chat_id, dialog.message);
        }
    }

    /// Drops user message `index` and everything after it, putting its text
    /// back in the message box.
    fn rewind_chat(&mut self, chat_id: &str, index: usize) {
        let Some(chat) = self.chats.get_mut(chat_id) else {
            return;
        };
        let Some(message) = chat.conversation.messages().get(index) else {
            return;
        };
        if message.role != Role::User || message.notice {
            return;
        }
        let text = crate::skills::prompt::command_text(&message.text(), &message.attachments);
        chat.conversation.truncate(index);
        self.persist(chat_id);
        self.hint.clear();
        self.composer.text = text;
        self.composer.focus = true;
    }
}

/// Each turn of a conversation: its user message's index and the patch
/// calls in its replies, in order.
pub fn turns(conversation: &Conversation) -> Vec<(usize, Vec<String>)> {
    let mut turns: Vec<(usize, Vec<String>)> = Vec::new();
    for (index, message) in conversation.messages().iter().enumerate() {
        if message.role == Role::User && !message.notice {
            turns.push((index, Vec::new()));
            continue;
        }
        let Some((_, calls)) = turns.last_mut() else {
            continue;
        };
        for part in &message.parts {
            // Sub-agents' patches are recorded under their spawn_agent call.
            if let Part::Tool(run) = part
                && matches!(run.kind, ToolKind::Patch | ToolKind::Agent)
            {
                calls.push(run.call_id.clone());
            }
        }
    }
    turns
}

fn first_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or_default()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoints::Reverted;
    use crate::conversation::{Status, ToolRun, ToolState};

    fn patch_call(call_id: &str) -> Part {
        Part::Tool(ToolRun {
            call_id: call_id.into(),
            name: "apply_patch".into(),
            arguments: String::new(),
            kind: ToolKind::Patch,
            custom: true,
            command: "*** Begin Patch".into(),
            workdir: None,
            state: ToolState::Finished,
            output: String::new(),
            exit_code: Some(0),
            result: Some("ok".into()),
            auto_approved: false,
            auto_check: Default::default(),
            task: None,
            image: None,
        })
    }

    fn reply(c: &mut Conversation, calls: &[&str]) {
        c.start_reply();
        let reply = c.streaming_reply().unwrap();
        for call in calls {
            reply.parts.push(patch_call(call));
        }
        c.finish_reply(Status::Done);
    }

    #[test]
    fn groups_patch_calls_by_turn() {
        let mut c = Conversation::default();
        reply(&mut c, &["orphan"]);
        c.push_user("one".into());
        reply(&mut c, &["a", "b"]);
        reply(&mut c, &["c"]);
        c.push_notice("<task-notification>done</task-notification>".into());
        reply(&mut c, &["d"]);
        c.push_user("two".into());
        reply(&mut c, &[]);
        assert_eq!(
            turns(&c),
            vec![
                (1, vec!["a".into(), "b".into(), "c".into(), "d".into()]),
                (6, vec![]),
            ]
        );
    }

    #[test]
    fn counts_spawn_agent_calls_toward_their_turn() {
        let mut c = Conversation::default();
        c.push_user("one".into());
        c.start_reply();
        let mut spawn = patch_call("spawn");
        if let Part::Tool(run) = &mut spawn {
            run.kind = ToolKind::Agent;
            run.name = "spawn_agent".into();
        }
        c.streaming_reply().unwrap().parts.push(spawn);
        c.finish_reply(Status::Done);
        assert_eq!(turns(&c), vec![(0, vec!["spawn".into()])]);
    }

    #[test]
    fn reverts_a_sub_agents_patch_with_the_call_that_started_it() {
        let dir = crate::checkpoints::tests::temp_dir("app-subagent");
        let mut state =
            CheckpointsState::with_store(Some(CheckpointStore::at(dir.join("checkpoints"))));
        std::fs::write(dir.join("b.txt"), "one\n").unwrap();
        let output = crate::tools::patch::apply(
            "*** Begin Patch\n*** Update File: b.txt\n@@\n-one\n+two\n*** End Patch",
            &dir,
        );
        let (store, history) = state.store_and_history("chat");
        store
            .unwrap()
            .record("chat", history, "spawn/s1", Some("spawn"), &output.changes)
            .unwrap();

        // The turn lists the spawn_agent call, not the sub-agent's own one.
        assert_eq!(state.history("chat").net_changes(["spawn"]).len(), 1);
        let plan = RevertPlan::new(state.history("chat"), &["spawn"], RevertScope::Turn).unwrap();
        let (store, history) = state.store_and_history("chat");
        assert!(plan.apply(store.unwrap(), "chat", history).is_empty());
        assert_eq!(std::fs::read_to_string(dir.join("b.txt")).unwrap(), "one\n");
        assert_eq!(
            state.history("chat").reverted(["spawn"]),
            Some(Reverted::All)
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn records_reviews_and_reverts_a_turn() {
        let dir = crate::checkpoints::tests::temp_dir("app");
        let mut state =
            CheckpointsState::with_store(Some(CheckpointStore::at(dir.join("checkpoints"))));
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        let output = crate::tools::patch::apply(
            "*** Begin Patch\n*** Update File: a.txt\n@@\n-one\n+two\n*** End Patch",
            &dir,
        );
        let (store, history) = state.store_and_history("chat");
        let store = store.unwrap();
        store
            .record("chat", history, "a", None, &output.changes)
            .unwrap();

        let changes = state.history("chat").net_changes(["a"]);
        let diffs = state.diffs("chat", &changes);
        assert_eq!((diffs[0].added, diffs[0].removed), (1, 1));

        let plan = RevertPlan::new(state.history("chat"), &["a"], RevertScope::Turn).unwrap();
        let (store, history) = state.store_and_history("chat");
        assert!(plan.apply(store.unwrap(), "chat", history).is_empty());
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "one\n");
        assert_eq!(state.history("chat").reverted(["a"]), Some(Reverted::All));
        // A fresh state reads the same history back from disk.
        let store = CheckpointStore::at(dir.join("checkpoints"));
        let mut reloaded = CheckpointsState::with_store(Some(store));
        assert_eq!(
            reloaded.history("chat").reverted(["a"]),
            Some(Reverted::All)
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
