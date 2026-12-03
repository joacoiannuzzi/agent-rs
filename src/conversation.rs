//! The chat transcript, independent of how it is drawn.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    User,
    Assistant,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Status {
    Done,
    Streaming,
    Stopped,
    /// Ended early; carries the reason.
    Incomplete(String),
    Failed(String),
}

#[derive(Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub text: String,
    pub reasoning: String,
    pub status: Status,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Conversation {
    messages: Vec<Message>,
}

impl Conversation {
    pub fn messages(&self) -> &[Message] {
        &self.messages
    }

    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }

    pub fn push_user(&mut self, text: String) {
        self.messages.push(Message {
            role: Role::User,
            text,
            reasoning: String::new(),
            status: Status::Done,
        });
    }

    pub fn start_reply(&mut self) {
        self.messages.push(Message {
            role: Role::Assistant,
            text: String::new(),
            reasoning: String::new(),
            status: Status::Streaming,
        });
    }

    /// The reply currently being streamed, if any.
    pub fn streaming_reply(&mut self) -> Option<&mut Message> {
        self.messages
            .last_mut()
            .filter(|m| m.role == Role::Assistant && m.status == Status::Streaming)
    }

    /// Ends the streaming reply (if any) with `status`.
    pub fn finish_reply(&mut self, status: Status) {
        if let Some(reply) = self.streaming_reply() {
            reply.status = status;
        }
    }

    /// Messages to send as context: everything with text, minus failed replies.
    pub fn history(&self) -> Vec<(Role, String)> {
        self.messages
            .iter()
            .filter(|m| !m.text.is_empty() && !matches!(m.status, Status::Failed(_)))
            .map(|m| (m.role, m.text.clone()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_skips_empty_and_failed_replies() {
        let mut c = Conversation::default();
        c.push_user("one".into());
        c.start_reply();
        c.streaming_reply().unwrap().text.push_str("partial");
        c.finish_reply(Status::Failed("boom".into()));
        c.push_user("two".into());
        c.start_reply();
        assert_eq!(
            c.history(),
            vec![(Role::User, "one".into()), (Role::User, "two".into())]
        );
    }
}
