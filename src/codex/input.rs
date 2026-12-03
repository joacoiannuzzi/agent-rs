//! Turns a conversation into Responses API `input` items.

use serde_json::{Value, json};

use crate::conversation::{Conversation, Role, Status};

/// Context for the next request: every message, with assistant turns replayed
/// from the items the API returned (reasoning, tool calls and their outputs).
pub fn conversation_input(conversation: &Conversation) -> Vec<Value> {
    let mut input = Vec::new();
    for message in conversation.messages() {
        match message.role {
            Role::User => input.push(message_item("user", &message.text())),
            Role::Assistant => {
                if matches!(message.status, Status::Failed(_)) {
                    continue;
                }
                if message.items.is_empty() {
                    // Saved before items were kept, or stopped before any item finished.
                    let text = message.text();
                    if !text.is_empty() {
                        input.push(message_item("assistant", &text));
                    }
                } else {
                    input.extend(message.items.iter().filter_map(replay_item));
                }
            }
        }
    }
    input
}

pub fn message_item(role: &str, text: &str) -> Value {
    let kind = if role == "assistant" {
        "output_text"
    } else {
        "input_text"
    };
    json!({
        "type": "message",
        "role": role,
        "content": [{ "type": kind, "text": text }],
    })
}

/// An output item in the shape the API accepts back as input. Requests are
/// sent with `store: false`, so item ids would point at nothing and are dropped.
fn replay_item(item: &Value) -> Option<Value> {
    match item["type"].as_str()? {
        "message" => {
            let text: Vec<&str> = item["content"]
                .as_array()?
                .iter()
                .filter_map(|part| part["text"].as_str())
                .collect();
            let role = item["role"].as_str().unwrap_or("assistant");
            Some(message_item(role, &text.join("")))
        }
        // Reasoning can only be replayed with its encrypted content.
        "reasoning" => {
            let encrypted = item["encrypted_content"].as_str()?;
            Some(json!({
                "type": "reasoning",
                "summary": item.get("summary").cloned().unwrap_or_else(|| json!([])),
                "encrypted_content": encrypted,
            }))
        }
        "function_call" => Some(json!({
            "type": "function_call",
            "call_id": item["call_id"],
            "name": item["name"],
            "arguments": item["arguments"],
        })),
        "function_call_output" => Some(json!({
            "type": "function_call_output",
            "call_id": item["call_id"],
            "output": item["output"],
        })),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replays_items_without_ids() {
        let mut c = Conversation::default();
        c.push_user("list files".into());
        c.start_reply();
        let reply = c.streaming_reply().unwrap();
        reply.items = vec![
            json!({"id": "rs_1", "type": "reasoning", "summary": [], "encrypted_content": "enc"}),
            json!({"id": "rs_2", "type": "reasoning", "summary": []}),
            json!({"id": "fc_1", "type": "function_call", "status": "completed",
                   "call_id": "call_1", "name": "exec_command", "arguments": "{\"cmd\":\"ls\"}"}),
            json!({"type": "function_call_output", "call_id": "call_1", "output": "a\nb"}),
            json!({"id": "msg_1", "type": "message", "role": "assistant", "status": "completed",
                   "content": [{"type": "output_text", "text": "Two files.", "annotations": []}]}),
        ];

        let input = conversation_input(&c);
        assert_eq!(input.len(), 5); // user + reasoning + call + output + message
        assert_eq!(input[0]["role"], "user");
        assert_eq!(
            input[1],
            json!({"type": "reasoning", "summary": [], "encrypted_content": "enc"})
        );
        assert!(input[2].get("id").is_none() && input[2].get("status").is_none());
        assert_eq!(input[3]["output"], "a\nb");
        assert_eq!(input[4], message_item("assistant", "Two files."));
    }

    #[test]
    fn skips_failed_replies() {
        let mut c = Conversation::default();
        c.push_user("hi".into());
        c.start_reply();
        c.streaming_reply().unwrap().push_text("partial");
        c.finish_reply(Status::Failed("boom".into()));
        assert_eq!(conversation_input(&c), vec![message_item("user", "hi")]);
    }
}
