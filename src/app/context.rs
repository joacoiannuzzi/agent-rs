//! Tokens and context: recording each reply's usage, the context meter, and
//! compaction, which asks the model to summarize older messages so a summary
//! can stand in for them in later requests (the transcript keeps them all).

use eframe::egui;

use super::AgentApp;
use super::context_analysis::ContextPanel;
use super::views::context_meter::{self, ContextMeter};
use crate::backend::TaskId;
use crate::chats::ChatId;
use crate::codex::{CompactRequest, ModelInfo, Usage, transcript};
use crate::conversation::{Compaction, Conversation, Message};
use crate::turn::TurnId;

/// Sending compacts first once the last reply filled this share of the window.
const AUTO_COMPACT_AT: f64 = 0.85;

/// Characters of transcript per token of context window the summary request
/// may use: at about 4 characters a token, half the window.
const TRANSCRIPT_CHARS_PER_TOKEN: u64 = 2;

/// A summary being written.
struct CompactJob {
    id: TaskId,
    chat_id: ChatId,
    /// Exact input prefix, checked again before accepting the result.
    source: CompactSource,
    /// Only this turn may be resumed by the result, even in the same chat.
    waiter: Option<TurnId>,
}

impl CompactJob {
    /// A completed job releases its waiting turn even if its summary is stale.
    /// A newer turn's prompt hooks must still finish before any request starts.
    fn should_resume(&self, turn: Option<&TurnId>, chatting: bool, hooks_busy: bool) -> bool {
        self.waiter.is_some() && self.waiter.as_ref() == turn && !chatting && !hooks_busy
    }
}

/// A content snapshot rather than a message count: edits, regenerated replies,
/// hook context and tool results can all change without changing the length.
/// Appending messages leaves this prefix valid.
struct CompactSource {
    messages: Vec<Message>,
    compaction: Option<Compaction>,
}

impl CompactSource {
    fn capture(conversation: &Conversation, upto: usize) -> Option<Self> {
        Some(Self {
            messages: conversation.messages().get(..upto)?.to_vec(),
            compaction: conversation.compaction().cloned(),
        })
    }

    fn apply(&self, conversation: &mut Conversation, summary: String) -> bool {
        let upto = self.messages.len();
        if upto <= conversation.summarized()
            || conversation.messages().get(..upto) != Some(self.messages.as_slice())
            || conversation.compaction() != self.compaction.as_ref()
        {
            return false;
        }
        conversation.compact(summary, upto);
        true
    }
}

/// Compaction state. One summary is written at a time.
#[derive(Default)]
pub struct ContextState {
    job: Option<CompactJob>,
    /// Why the last compaction failed, until the next one starts.
    error: Option<String>,
    /// The breakdown opened from the meter.
    pub(super) panel: ContextPanel,
}

impl AgentApp {
    /// Adds one request's usage to the reply in progress.
    pub(super) fn on_usage(&mut self, usage: Usage) {
        let Some(id) = self.streaming.as_deref() else {
            return;
        };
        if let Some(reply) = self
            .chats
            .get_mut(id)
            .and_then(|chat| chat.conversation.streaming_reply())
        {
            reply.usage.get_or_insert_default().add(&usage);
        }
    }

    /// Summarizes everything in the open chat so far (the "Compact conversation" action).
    pub(super) fn compact_current(&mut self) {
        let Some(id) = self.current.clone() else {
            return;
        };
        if self.streaming.as_deref() == Some(id.as_str()) || self.context.job.is_some() {
            return;
        }
        let Some(chat) = self.chats.get(&id) else {
            return;
        };
        let upto = chat.conversation.messages().len();
        if upto > chat.conversation.summarized() {
            self.start_compaction(&id, upto, false);
        }
    }

    /// Called as a turn starts, after the user's message and the empty reply
    /// are added: if the last reply came close to filling the window, starts
    /// summarizing the messages before this turn and returns `true`; the
    /// turn's first round then starts once the summary is in.
    pub(super) fn compact_before_send(&mut self, chat_id: &str) -> bool {
        if let Some(job) = &mut self.context.job {
            // Already summarizing this chat: wait for it rather than start another.
            if job.chat_id == chat_id {
                job.waiter = self.turn.active().cloned();
            }
            return job.chat_id == chat_id;
        }
        let Some(window) = self.current_model().map(ModelInfo::context_window) else {
            return false;
        };
        let Some(conversation) = self.chats.get(chat_id).map(|chat| &chat.conversation) else {
            return false;
        };
        let Some(upto) = auto_compact_upto(conversation, window) else {
            return false;
        };
        self.start_compaction(chat_id, upto, true)
    }

    fn start_compaction(&mut self, chat_id: &str, upto: usize, resume: bool) -> bool {
        let Some(model) = self.current_model() else {
            return false;
        };
        let Some(chat) = self.chats.get(chat_id) else {
            return false;
        };
        let Some(source) = CompactSource::capture(&chat.conversation, upto) else {
            return false;
        };
        let max_chars = model.context_window() * TRANSCRIPT_CHARS_PER_TOKEN;
        let request = CompactRequest {
            model: model.slug.clone(),
            effort: model.compact_effort(),
            transcript: transcript(&chat.conversation, upto, max_chars as usize),
        };
        let id = self.backend.summarize_conversation(request);
        self.context.error = None;
        self.context.job = Some(CompactJob {
            id,
            chat_id: chat_id.to_owned(),
            source,
            waiter: self
                .turn
                .active()
                .filter(|turn| resume && turn.chat_id == chat_id)
                .cloned(),
        });
        true
    }

    /// A summary came back: it replaces the messages it covers, and a turn
    /// waiting on it goes ahead (with the full context if summarizing failed).
    pub(super) fn on_compacted(&mut self, id: TaskId, result: Result<String, String>) {
        let Some(job) = self.context.job.take_if(|job| job.id == id) else {
            return;
        };
        match result {
            Ok(summary) => {
                if let Some(chat) = self.chats.get_mut(&job.chat_id)
                    && job.source.apply(&mut chat.conversation, summary)
                {
                    self.persist(&job.chat_id);
                }
            }
            Err(error) => self.context.error = Some(error),
        }
        // A discarded stale result releases a waiting turn too: it continues
        // with the current full context, never with the obsolete summary.
        if job.should_resume(
            self.turn.active(),
            self.backend.is_chatting(),
            self.hooks.prompt.is_some() || !self.hooks.post_running.is_empty(),
        ) {
            self.request_round(&job.chat_id);
        }
    }

    /// Hands the composer this frame's context meter for the open chat.
    pub(super) fn share_context_meter(&self, ctx: &egui::Context) {
        context_meter::share(ctx, self.context_meter());
    }

    pub(super) fn context_meter(&self) -> Option<ContextMeter> {
        let window = self.current_model()?.context_window();
        let id = self.current.as_deref();
        let conversation = id
            .and_then(|id| self.chats.get(id))
            .map(|c| &c.conversation);
        let compacting = self
            .context
            .job
            .as_ref()
            .is_some_and(|job| Some(job.chat_id.as_str()) == id);
        let busy = self.streaming.is_some() && self.streaming.as_deref() == id;
        Some(ContextMeter {
            used: conversation.and_then(Conversation::context_tokens),
            window,
            summarized: conversation.is_some_and(|c| c.compaction().is_some()),
            compacting,
            can_compact: !busy
                && self.context.job.is_none()
                && conversation.is_some_and(|c| c.messages().len() > c.summarized()),
            error: self.context.error.clone(),
            panel_open: self.context.panel.open,
        })
    }
}

/// How many messages to summarize before the turn just started (its user
/// message and empty reply are the last two), or `None` if the last known
/// usage is under the threshold or there's nothing new to summarize.
fn auto_compact_upto(conversation: &Conversation, window: u64) -> Option<usize> {
    let used = conversation.context_tokens()?;
    if (used as f64) < window as f64 * AUTO_COMPACT_AT {
        return None;
    }
    let upto = conversation.messages().len().checked_sub(2)?;
    (upto > conversation.summarized()).then_some(upto)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::Status;

    fn reply(c: &mut Conversation, context_tokens: u64) {
        c.push_user("question".into());
        c.start_reply();
        let reply = c.streaming_reply().unwrap();
        reply.push_text("answer");
        reply.usage = Some(Usage {
            context_tokens,
            requests: 1,
            ..Default::default()
        });
        c.finish_reply(Status::Done);
    }

    fn start_turn(c: &mut Conversation) {
        c.push_user("next".into());
        c.start_reply();
    }

    #[test]
    fn compacts_only_near_the_limit() {
        let mut c = Conversation::default();
        reply(&mut c, 80_000);
        start_turn(&mut c);
        assert_eq!(auto_compact_upto(&c, 100_000), None);

        let mut c = Conversation::default();
        reply(&mut c, 86_000);
        start_turn(&mut c);
        // Everything before the new user message.
        assert_eq!(auto_compact_upto(&c, 100_000), Some(2));
    }

    #[test]
    fn usage_before_a_summary_does_not_count() {
        let mut c = Conversation::default();
        reply(&mut c, 95_000);
        c.compact("summary".into(), 2);
        assert_eq!(c.context_tokens(), None);
        start_turn(&mut c);
        assert_eq!(auto_compact_upto(&c, 100_000), None);

        // A newer reply near the limit compacts again, up to the new turn.
        let mut c = Conversation::default();
        reply(&mut c, 50_000);
        c.compact("summary".into(), 2);
        reply(&mut c, 90_000);
        assert_eq!(c.context_tokens(), Some(90_000));
        start_turn(&mut c);
        assert_eq!(auto_compact_upto(&c, 100_000), Some(4));
    }

    #[test]
    fn summary_accepts_appends_but_not_an_edited_prefix_of_the_same_length() {
        let mut c = Conversation::default();
        reply(&mut c, 90_000);
        let source = CompactSource::capture(&c, 2).unwrap();
        start_turn(&mut c);
        assert!(source.apply(&mut c, "valid".into()));
        assert_eq!(c.summarized(), 2);
        assert_eq!(c.messages().len(), 4);

        let mut c = Conversation::default();
        reply(&mut c, 90_000);
        let source = CompactSource::capture(&c, 2).unwrap();
        c.truncate(0);
        c.push_user("edited question".into());
        c.start_reply();
        assert_eq!(source.messages.len(), c.messages().len());
        assert!(!source.apply(&mut c, "old question".into()));
        assert!(c.compaction().is_none());
    }

    #[test]
    fn regenerated_reply_and_rewound_prefix_reject_the_old_summary() {
        let mut c = Conversation::default();
        reply(&mut c, 90_000);
        let source = CompactSource::capture(&c, 2).unwrap();
        c.truncate(1);
        assert!(!source.apply(&mut c, "rewound".into()));
        c.start_reply();
        c.streaming_reply().unwrap().push_text("different answer");
        c.finish_reply(Status::Done);
        assert_eq!(c.messages().len(), 2);
        assert!(!source.apply(&mut c, "previous answer".into()));
        // Regrowing beyond the old count must not make it valid again.
        start_turn(&mut c);
        assert!(!source.apply(&mut c, "previous answer".into()));
        assert!(c.compaction().is_none());
    }

    #[test]
    fn summary_checks_content_not_only_message_text_and_count() {
        let mut c = Conversation::default();
        reply(&mut c, 90_000);
        let source = CompactSource::capture(&c, 2).unwrap();
        c.set_hook_context(0, "new instructions".into());
        assert!(!source.apply(&mut c, "old instructions".into()));

        let mut c = Conversation::default();
        c.start_reply();
        let source = CompactSource::capture(&c, 1).unwrap();
        c.streaming_reply().unwrap().items.push(serde_json::json!({
            "type": "function_call_output", "call_id": "c1", "output": "changed"
        }));
        assert!(!source.apply(&mut c, "old tools".into()));
    }

    #[test]
    fn summary_checks_the_summary_it_was_based_on() {
        let mut c = Conversation::default();
        reply(&mut c, 90_000);
        c.compact("first summary".into(), 2);
        reply(&mut c, 90_000);
        let source = CompactSource::capture(&c, 4).unwrap();
        c.compact("replacement summary".into(), 2);
        assert!(!source.apply(&mut c, "based on first summary".into()));
        assert_eq!(c.compaction().unwrap().summary, "replacement summary");
        assert!(CompactSource::capture(&c, 5).is_none());
    }

    #[test]
    fn discarded_summary_releases_waiter_without_bypassing_new_hooks() {
        let mut c = Conversation::default();
        reply(&mut c, 90_000);
        let mut turns = crate::turn::TurnController::default();
        turns.begin("chat".into());
        let job = CompactJob {
            id: 1,
            chat_id: "chat".into(),
            source: CompactSource::capture(&c, 2).unwrap(),
            waiter: turns.active().cloned(),
        };
        c.truncate(0);
        start_turn(&mut c);
        assert!(!job.source.apply(&mut c, "obsolete".into()));
        assert!(job.should_resume(turns.active(), false, false));
        assert!(!job.should_resume(turns.active(), false, true));
        assert!(!job.should_resume(turns.active(), true, false));
        assert!(!job.should_resume(None, false, false));
        turns.finish();
        turns.begin("chat".into());
        // A new turn in the same chat may be waiting on tools, not on this
        // summary. The old result must not start a request and cancel its tools.
        assert!(!job.should_resume(turns.active(), false, false));
        turns.finish();
        turns.begin("other".into());
        assert!(!job.should_resume(turns.active(), false, false));
        assert!(c.compaction().is_none());
    }
}
