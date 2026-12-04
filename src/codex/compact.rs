//! Compaction: asking the model to summarize a long conversation, so the
//! summary can stand in for the older messages in later requests.
//!
//! The Codex CLI has a server-side ("remote") compaction feature, but its
//! endpoint and item format aren't documented, so this summarizes with an
//! ordinary Responses request instead, the way the CLI's local compaction does.

use serde_json::Value;

use super::input::message_item;
use crate::conversation::{Conversation, Part, Role, Status, ToolKind};

/// Developer prompt for summary requests.
pub const COMPACT_PROMPT: &str = "You compact long conversations between a user and \
agent-rs, an assistant in a desktop app that can run shell commands, edit files and search the \
web. The conversation will continue in a fresh context where your summary replaces the messages \
you are given, so write a handoff summary for the assistant that carries on. Include: the user's \
goals and requests, in order, and which are done or still open; facts, decisions, constraints and \
preferences the user stated; files, paths and commands that matter, with their important results; \
code or text that will be needed again, quoted exactly when short; what the assistant was doing \
last and the next steps. Leave out pleasantries and anything since superseded. Write in the \
language of the conversation, as concise Markdown with short headings and bullet lists. Reply \
with the summary only.";

/// How the summary is introduced to the model in later requests.
const SUMMARY_PREFIX: &str = "The earlier part of this conversation was summarized to save \
context. Summary of the earlier messages:";

/// How much of each tool result the summary request sees.
const TOOL_RESULT_CHARS: usize = 1500;

/// What a summary is generated from.
pub struct CompactRequest {
    pub model: String,
    pub effort: Option<String>,
    /// The messages to summarize, as plain text (see [`transcript`]).
    pub transcript: String,
}

impl CompactRequest {
    /// The request's input: the transcript, then the ask.
    pub fn input(&self) -> Vec<Value> {
        let text = format!(
            "<conversation>\n{}\n</conversation>\n\nSummarize the conversation above.",
            self.transcript
        );
        vec![message_item("user", &text)]
    }
}

/// The input item that stands in for the summarized messages.
pub fn summary_item(summary: &str) -> Value {
    message_item("user", &format!("{SUMMARY_PREFIX}\n\n{summary}"))
}

/// The messages before `upto` that the current summary doesn't cover yet, as
/// plain text, starting with that summary. Reasoning is left out and tool
/// results are clipped. Past `max_chars`, the oldest messages are dropped.
pub fn transcript(conversation: &Conversation, upto: usize, max_chars: usize) -> String {
    let start = conversation.summarized();
    let end = upto.min(conversation.messages().len());
    let mut blocks: Vec<String> = conversation.messages()[start.min(end)..end]
        .iter()
        .filter(|m| !matches!(m.status, Status::Failed(_)))
        .map(|message| match message.role {
            Role::User => format!("[User]\n{}", message.text()),
            Role::Assistant => format!("[Assistant]\n{}", assistant_text(&message.parts)),
        })
        .collect();

    let summary = conversation
        .compaction()
        .map(|c| format!("[Summary of everything before]\n{}", c.summary));
    let fixed = summary.as_ref().map_or(0, String::len);
    let mut dropped = false;
    while blocks.len() > 1 && fixed + blocks.iter().map(String::len).sum::<usize>() > max_chars {
        blocks.remove(0);
        dropped = true;
    }
    let mut out: Vec<String> = summary.into_iter().collect();
    if dropped {
        out.push("[Some earlier messages were left out]".into());
    }
    out.extend(blocks);
    out.join("\n\n")
}

fn assistant_text(parts: &[Part]) -> String {
    let lines: Vec<String> = parts
        .iter()
        .filter_map(|part| match part {
            Part::Text(text) if !text.trim().is_empty() => Some(text.trim().to_owned()),
            Part::Tool(run) => {
                let what = match run.kind {
                    ToolKind::Shell => format!("(ran `{}`)", run.command),
                    ToolKind::Patch => format!("(applied a patch)\n{}", run.command.trim_end()),
                    ToolKind::Read | ToolKind::Plan => format!("({})", run.command),
                    ToolKind::Ask => format!("(asked the user: {})", run.command),
                    ToolKind::Mcp => format!("(called {} with {})", run.command, run.arguments),
                    ToolKind::Agent => format!("(asked a sub-agent: {})", run.command),
                    ToolKind::Task | ToolKind::Input | ToolKind::Computer => {
                        format!("({})", run.command)
                    }
                };
                let result = run
                    .result
                    .as_deref()
                    .map(|r| format!("\nResult: {}", clip_middle(r.trim(), TOOL_RESULT_CHARS)))
                    .unwrap_or_default();
                Some(format!("{what}{result}"))
            }
            Part::Search(search) if !search.detail.is_empty() => {
                Some(format!("(searched the web: {})", search.detail))
            }
            _ => None,
        })
        .collect();
    lines.join("\n")
}

/// `text` cut to about `max` characters, keeping its start and end.
fn clip_middle(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_owned();
    }
    let head: String = text.chars().take(max / 2).collect();
    let tail: String = text.chars().skip(count - max / 2).collect();
    format!("{head}\n…\n{tail}")
}

/// The model's summary, trimmed; `None` if it is empty.
pub fn clean_summary(raw: &str) -> Option<String> {
    let summary = raw.trim();
    (!summary.is_empty()).then(|| summary.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::{ToolRun, ToolState};

    fn exchange(c: &mut Conversation, user: &str, reply: &str) {
        c.push_user(user.into());
        c.start_reply();
        c.streaming_reply().unwrap().push_text(reply);
        c.finish_reply(Status::Done);
    }

    #[test]
    fn writes_plain_transcripts() {
        let mut c = Conversation::default();
        exchange(&mut c, "list files", "Two files.");
        c.push_user("again".into());
        c.start_reply();
        let reply = c.streaming_reply().unwrap();
        reply.push_reasoning("secret thoughts");
        reply.parts.push(Part::Tool(ToolRun {
            call_id: "c1".into(),
            name: "exec_command".into(),
            arguments: "{}".into(),
            kind: ToolKind::Shell,
            custom: false,
            command: "ls".into(),
            workdir: None,
            state: ToolState::Finished,
            output: String::new(),
            exit_code: Some(0),
            result: Some("x".repeat(5000)),
            auto_approved: false,
            auto_check: Default::default(),
            task: None,
            image: None,
        }));
        reply.push_text("Done.");
        c.finish_reply(Status::Done);

        let text = transcript(&c, 4, 100_000);
        assert!(text.starts_with("[User]\nlist files\n\n[Assistant]\nTwo files."));
        assert!(text.contains("(ran `ls`)\nResult: xxx"));
        assert!(!text.contains("secret"));
        assert!(text.len() < 2500, "tool results are clipped");
        assert!(text.ends_with("Done."));
        // Only messages before `upto`.
        assert!(!transcript(&c, 2, 100_000).contains("again"));
    }

    #[test]
    fn builds_on_the_previous_summary() {
        let mut c = Conversation::default();
        exchange(&mut c, "first", "one");
        c.compact("They said first.".into(), 2);
        exchange(&mut c, "second", "two");
        let text = transcript(&c, 4, 100_000);
        assert!(text.starts_with("[Summary of everything before]\nThey said first."));
        assert!(!text.contains("[User]\nfirst"));
        assert!(text.ends_with("[User]\nsecond\n\n[Assistant]\ntwo"));
    }

    #[test]
    fn drops_oldest_messages_past_the_limit() {
        let mut c = Conversation::default();
        exchange(&mut c, &"a".repeat(100), "old");
        exchange(&mut c, "recent", "new");
        let text = transcript(&c, 4, 60);
        assert!(text.starts_with("[Some earlier messages were left out]"));
        assert!(!text.contains("aaa"));
        assert!(text.ends_with("[Assistant]\nnew"));
    }

    #[test]
    fn wraps_the_transcript_in_one_user_message() {
        let request = CompactRequest {
            model: "m".into(),
            effort: None,
            transcript: "[User]\nhi".into(),
        };
        let input = request.input();
        assert_eq!(input.len(), 1);
        assert_eq!(input[0]["role"], "user");
        let text = input[0]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("<conversation>\n[User]\nhi\n</conversation>"));
        assert_eq!(clean_summary("  \n "), None);
        assert_eq!(
            clean_summary(" ## Goals\n- x \n").as_deref(),
            Some("## Goals\n- x")
        );
    }
}
