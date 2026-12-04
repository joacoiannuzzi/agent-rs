//! Owns turn identities and round transitions without depending on the UI or runtime.

use crate::chats::ChatId;

/// A turn stays distinct even when the same chat (or call id) is reused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnId {
    pub chat_id: ChatId,
    sequence: u64,
}

/// Captured before asynchronous work starts, never inferred from the open chat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Operation {
    pub turn: TurnId,
    pub call_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Advance {
    Wait,
    NextRound,
    Done,
    RoundLimit,
}

#[derive(Default)]
pub struct TurnController {
    next: u64,
    active: Option<TurnId>,
    rounds: usize,
    streaming: bool,
}

impl TurnController {
    pub fn begin(&mut self, chat_id: ChatId) {
        self.next = self.next.checked_add(1).expect("turn identity exhausted");
        self.active = Some(TurnId {
            chat_id,
            sequence: self.next,
        });
        self.rounds = 0;
        self.streaming = false;
    }

    pub fn active(&self) -> Option<&TurnId> {
        self.active.as_ref()
    }

    pub fn operation(&self, call_id: &str) -> Option<Operation> {
        Some(Operation {
            turn: self.active.clone()?,
            call_id: call_id.to_owned(),
        })
    }

    pub fn owns(&self, turn: &TurnId) -> bool {
        self.active.as_ref() == Some(turn)
    }

    pub fn start_round(&mut self) {
        if self.active.is_some() {
            self.streaming = true;
        }
    }

    pub fn complete_round(&mut self) {
        self.streaming = false;
    }

    pub fn advance(&mut self, waiting: bool, answered: usize, limit: usize) -> Advance {
        if self.active.is_none() || self.streaming || waiting {
            return Advance::Wait;
        }
        if answered == 0 {
            return Advance::Done;
        }
        self.rounds += 1;
        if self.rounds >= limit {
            Advance::RoundLimit
        } else {
            // Reserve the next round before its asynchronous request starts.
            self.streaming = true;
            Advance::NextRound
        }
    }

    /// Whether the turn is between rounds: started, with no round streaming.
    pub fn between_rounds(&self) -> bool {
        self.active.is_some() && !self.streaming
    }

    /// The user spoke during the turn: it gets a fresh budget of rounds.
    pub fn steer(&mut self) {
        self.rounds = 0;
    }

    /// Used for success, failure, incomplete responses and cancellation alike.
    pub fn finish(&mut self) -> Option<TurnId> {
        self.streaming = false;
        self.active.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_then_new_turn_rejects_old_operation_even_in_same_chat() {
        let mut turns = TurnController::default();
        turns.begin("A".into());
        let old = turns.operation("same-call").unwrap();
        assert!(turns.owns(&old.turn));
        assert_eq!(turns.finish(), Some(old.turn.clone()));
        assert!(!turns.owns(&old.turn));
        turns.begin("B".into());
        assert!(!turns.owns(&old.turn));
        turns.finish();
        turns.begin("A".into());
        let new = turns.operation("same-call").unwrap();
        assert_ne!(new, old);
        assert!(!turns.owns(&old.turn));
        assert!(turns.owns(&new.turn));
        assert_eq!(old.turn.chat_id, "A");
    }

    #[test]
    fn rounds_wait_for_stream_and_tools_and_stop_at_limit() {
        let mut turns = TurnController::default();
        assert_eq!(turns.advance(false, 0, 2), Advance::Wait);
        turns.begin("A".into());
        turns.start_round();
        assert_eq!(turns.advance(false, 1, 2), Advance::Wait);
        turns.complete_round();
        assert_eq!(turns.advance(true, 1, 2), Advance::Wait);
        assert_eq!(turns.advance(false, 1, 2), Advance::NextRound);
        assert_eq!(turns.advance(false, 1, 2), Advance::Wait);
        turns.complete_round();
        assert_eq!(turns.advance(false, 1, 2), Advance::RoundLimit);
        turns.finish();
        turns.begin("A".into());
        assert_eq!(turns.advance(false, 0, 2), Advance::Done);
        turns.finish();
        assert_eq!(turns.finish(), None);
    }

    #[test]
    fn steering_is_possible_only_between_rounds_and_resets_the_budget() {
        let mut turns = TurnController::default();
        assert!(!turns.between_rounds());
        turns.begin("A".into());
        assert!(turns.between_rounds());
        turns.start_round();
        assert!(!turns.between_rounds());
        turns.complete_round();
        assert_eq!(turns.advance(false, 1, 2), Advance::NextRound);
        turns.complete_round();
        // One more round would hit the limit; the user's message resets it.
        turns.steer();
        assert_eq!(turns.advance(false, 1, 2), Advance::NextRound);
        turns.complete_round();
        assert_eq!(turns.advance(false, 1, 2), Advance::RoundLimit);
    }
}
