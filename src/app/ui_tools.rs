//! Interface tools in the app: the plan under the latest message, and
//! questions the model waits on (answered by a click, a number key, or a
//! message from the composer).

use eframe::egui::{self, Event, Key, Modifiers};

use super::AgentApp;
use super::action::Action;
use super::views::composer;
use super::views::plan::LivePlan;
use crate::attachment::Attachment;
use crate::conversation::{ToolRun, ToolState};
use crate::tasks::TaskKind;
use crate::tools::ui;

/// Keys that pick a question's options, in order.
const OPTION_KEYS: [Key; 4] = [Key::Num1, Key::Num2, Key::Num3, Key::Num4];

impl AgentApp {
    /// Applies what an interface tool call does to its chat as it arrives.
    pub(super) fn open_ui_tool(&mut self, run: &ToolRun) {
        let Some(plan) = ui::plan_of(run) else {
            return; // A question just waits; the turn saves it.
        };
        let Some(id) = self.streaming.clone() else {
            return;
        };
        if let Some(chat) = self.chats.get_mut(&id) {
            chat.plan = Some(plan);
        }
        self.persist(&id);
    }

    /// The question the open chat's turn waits on, if any.
    pub(super) fn waiting_question(&self) -> Option<&ToolRun> {
        if !self.is_current_streaming() {
            return None;
        }
        let chat = self.chats.get(self.current.as_deref()?)?;
        let reply = chat.conversation.messages().last()?;
        reply.tools().find(|run| run.state == ToolState::Asking)
    }

    /// Answers the waiting question `call_id` and moves the turn on.
    pub(super) fn answer_question(&mut self, call_id: &str, answer: &str) {
        let answered = self
            .streaming_reply()
            .and_then(|reply| reply.tool_mut(call_id))
            .is_some_and(|run| ui::answer(run, answer));
        if answered {
            self.advance_turn();
        }
    }

    /// A message sent while the open chat waits on a question answers it.
    /// Files can't go in an answer, so a message with files stops the turn
    /// instead and is sent as usual. Returns whether the message was used up.
    pub(super) fn answer_with_message(&mut self, text: &str, attachments: &[Attachment]) -> bool {
        let Some(call_id) = self.waiting_question().map(|run| run.call_id.clone()) else {
            return false;
        };
        if !attachments.is_empty() {
            self.stop_turn();
            return false;
        }
        if text.trim().is_empty() {
            return false;
        }
        self.answer_question(&call_id, text);
        true
    }

    /// Keys 1 to 4 pick the waiting question's options while the composer is
    /// empty and nothing else has focus.
    pub(super) fn question_shortcut(&self, ctx: &egui::Context) -> Option<Action> {
        if self.dialog_open()
            || egui::Popup::is_any_open(ctx)
            || !self.composer.text.trim().is_empty()
        {
            return None;
        }
        let run = self.waiting_question()?;
        let question = ui::question_of(run)?;
        let focused = ctx.memory(|m| m.focused());
        if focused.is_some_and(|id| id != composer::input_id()) {
            return None;
        }
        ctx.input_mut(|i| {
            for (index, key) in OPTION_KEYS.iter().enumerate().take(question.options.len()) {
                if i.consume_key(Modifiers::NONE, *key) {
                    // The digit must not land in the composer too.
                    let digit = (index + 1).to_string();
                    i.events
                        .retain(|e| !matches!(e, Event::Text(text) if *text == digit));
                    return Some(Action::AnswerQuestion {
                        call_id: run.call_id.clone(),
                        answer: question.options[index].clone(),
                    });
                }
            }
            None
        })
    }

    /// The open chat's plan, unless the user closed it or it is done and the
    /// turn has ended, with how many of its sub-agents are working.
    pub(super) fn live_plan(&self) -> Option<LivePlan> {
        let chat_id = self.current.as_deref()?;
        let plan = self.chats.get(chat_id)?.plan.as_ref()?;
        let running = self.streaming.as_deref() == Some(chat_id);
        plan.is_pinned(running).then(|| LivePlan {
            chat_id: chat_id.to_owned(),
            plan: plan.clone(),
            agents: self
                .tasks
                .for_chat(chat_id)
                .filter(|t| t.kind == TaskKind::Agent && t.is_running())
                .count(),
        })
    }

    /// Hides chat `id`'s plan until the model updates it.
    pub(super) fn dismiss_plan(&mut self, id: &str) {
        if let Some(plan) = self.chats.get_mut(id).and_then(|chat| chat.plan.as_mut()) {
            plan.dismissed = true;
            self.persist(id);
        }
    }
}
