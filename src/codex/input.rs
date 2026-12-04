//! Turns a conversation into Responses API `input` items.

use serde_json::{Value, json};

use super::compact::summary_item;
use crate::attachment::Attachment;
use crate::conversation::{Conversation, Message, Role, Status};

/// Context for the next request: every message, with assistant turns replayed
/// from the items the API returned (reasoning, tool calls and their outputs).
/// Messages a compaction summary covers are replaced by that summary.
pub fn conversation_input(conversation: &Conversation) -> Vec<Value> {
    let mut input: Vec<Value> = conversation
        .compaction()
        .map(|c| summary_item(&c.summary))
        .into_iter()
        .collect();
    let messages = conversation.messages();
    for message in &messages[conversation.summarized().min(messages.len())..] {
        input.extend(message_input(message));
    }
    input
}

/// The input items one message adds to the context; none for a failed reply.
pub fn message_input(message: &Message) -> Vec<Value> {
    match message.role {
        Role::User => {
            let text = with_hook_context(message.text(), message.hook_context.as_deref());
            vec![user_item(&text, &message.attachments)]
        }
        Role::Assistant => {
            if matches!(message.status, Status::Failed(_)) {
                return Vec::new();
            }
            if message.items.is_empty() {
                // Saved before items were kept, or stopped before any item finished.
                let text = message.text();
                if text.is_empty() {
                    Vec::new()
                } else {
                    vec![message_item("assistant", &text)]
                }
            } else {
                message
                    .items
                    .iter()
                    .filter_map(replay_item)
                    .map(|item| crate::tools::image::with_tool_image(item, message))
                    .collect()
            }
        }
    }
}

/// A user message's text with what the UserPromptSubmit hooks added, if anything.
fn with_hook_context(text: String, context: Option<&str>) -> String {
    match context {
        Some(context) => {
            format!("{text}\n\n<user-prompt-submit-hook>\n{context}\n</user-prompt-submit-hook>")
        }
        None => text,
    }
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

/// A user message with its attachments: text files are inlined after the
/// text as fenced blocks, images follow as `input_image` parts.
pub fn user_item(text: &str, attachments: &[Attachment]) -> Value {
    if attachments.is_empty() {
        return message_item("user", text);
    }
    let mut blocks: Vec<String> = Vec::new();
    if !text.is_empty() {
        blocks.push(text.to_owned());
    }
    blocks.extend(attachments.iter().filter_map(Attachment::inline_text));
    let mut content = Vec::new();
    if !blocks.is_empty() {
        content.push(json!({ "type": "input_text", "text": blocks.join("\n\n") }));
    }
    content.extend(attachments.iter().filter_map(|a| {
        let url = a.data_url()?;
        Some(json!({ "type": "input_image", "image_url": url }))
    }));
    json!({
        "type": "message",
        "role": "user",
        "content": content,
    })
}

/// An output item in the shape the API accepts back as input. Requests are
/// sent with `store: false`, so item ids would point at nothing and are dropped.
pub fn replay_item(item: &Value) -> Option<Value> {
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
        "function_call_output" | "custom_tool_call_output" => Some(json!({
            "type": item["type"],
            "call_id": item["call_id"],
            "output": item["output"],
        })),
        "custom_tool_call" => Some(json!({
            "type": "custom_tool_call",
            "call_id": item["call_id"],
            "name": item["name"],
            "input": item["input"],
        })),
        // Web searches ran on the server; with `store: false` they can't be
        // referenced again, and the reply that used them is replayed as text.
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
            json!({"id": "ws_1", "type": "web_search_call", "status": "completed",
                   "action": {"type": "search", "query": "x"}}),
            json!({"id": "ctc_1", "type": "custom_tool_call", "status": "completed",
                   "call_id": "call_2", "name": "apply_patch", "input": "*** Begin Patch"}),
            json!({"type": "custom_tool_call_output", "call_id": "call_2", "output": "Success."}),
            json!({"id": "msg_1", "type": "message", "role": "assistant", "status": "completed",
                   "content": [{"type": "output_text", "text": "Two files.", "annotations": []}]}),
        ];

        let input = conversation_input(&c);
        // user + reasoning + call + output + custom call + output + message
        assert_eq!(input.len(), 7);
        assert_eq!(input[0]["role"], "user");
        assert_eq!(
            input[1],
            json!({"type": "reasoning", "summary": [], "encrypted_content": "enc"})
        );
        assert!(input[2].get("id").is_none() && input[2].get("status").is_none());
        assert_eq!(input[3]["output"], "a\nb");
        assert_eq!(
            input[4],
            json!({"type": "custom_tool_call", "call_id": "call_2", "name": "apply_patch",
                   "input": "*** Begin Patch"})
        );
        assert_eq!(input[5]["type"], "custom_tool_call_output");
        assert_eq!(input[6], message_item("assistant", "Two files."));
    }

    #[test]
    fn summary_replaces_older_messages() {
        let mut c = Conversation::default();
        for (question, answer) in [("one", "1"), ("two", "2")] {
            c.push_user(question.into());
            c.start_reply();
            c.streaming_reply().unwrap().push_text(answer);
            c.finish_reply(Status::Done);
        }
        c.compact("They counted to one.".into(), 2);
        c.push_user("three".into());

        let input = conversation_input(&c);
        assert_eq!(input.len(), 4);
        assert_eq!(input[0], summary_item("They counted to one."));
        assert!(
            input[0]["content"][0]["text"]
                .as_str()
                .unwrap()
                .ends_with("They counted to one.")
        );
        assert_eq!(input[1], message_item("user", "two"));
        assert_eq!(input[2], message_item("assistant", "2"));
        assert_eq!(input[3], message_item("user", "three"));
        // The transcript still has every message.
        assert_eq!(c.messages().len(), 5);
    }

    #[test]
    fn user_attachments_become_text_and_image_parts() {
        use crate::attachment::AttachmentContent;

        let file = Attachment {
            name: "main.rs".into(),
            path: Some("/src/main.rs".into()),
            content: AttachmentContent::Text("fn main() {}\n".into()),
        };
        let image = Attachment {
            name: "shot.png".into(),
            path: None,
            content: AttachmentContent::Image {
                mime: "image/png".into(),
                data: "AAAA".into(),
            },
        };
        let mut c = Conversation::default();
        c.push_user_with("what is this?".into(), vec![file, image.clone()]);
        let input = conversation_input(&c);
        assert_eq!(
            input,
            vec![json!({
                "type": "message",
                "role": "user",
                "content": [
                    {"type": "input_text",
                     "text": "what is this?\n\nFile: /src/main.rs\n```\nfn main() {}\n```"},
                    {"type": "input_image", "image_url": "data:image/png;base64,AAAA"},
                ],
            })]
        );

        // An image on its own sends no empty text part.
        assert_eq!(
            user_item("", &[image])["content"],
            json!([{"type": "input_image", "image_url": "data:image/png;base64,AAAA"}])
        );
        // Without attachments the message is unchanged.
        assert_eq!(user_item("hi", &[]), message_item("user", "hi"));
    }

    #[test]
    fn adds_hook_context_to_user_messages() {
        let mut c = Conversation::default();
        c.push_user("fix the build".into());
        c.set_hook_context(0, "Branch: main".into());
        assert_eq!(
            conversation_input(&c),
            vec![message_item(
                "user",
                "fix the build\n\n<user-prompt-submit-hook>\nBranch: main\n</user-prompt-submit-hook>"
            )]
        );
        // It survives saving the chat.
        let saved = serde_json::to_string(&c.messages()[0]).unwrap();
        let back: Message = serde_json::from_str(&saved).unwrap();
        assert_eq!(back.hook_context.as_deref(), Some("Branch: main"));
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
