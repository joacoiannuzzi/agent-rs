//! Asking the model to guess the user's next message, shown as a hint in the
//! empty message box after a reply finishes.

use serde_json::Value;

use super::input::message_item;
use crate::conversation::{Message, Role, ToolKind, ToolState};

/// Developer prompt for hint requests.
pub const HINT_PROMPT: &str = "You predict what the user of a chat app will type next. You \
are shown the end of a conversation between the user and agent-rs, an AI assistant that can run \
commands, edit files and search the web on the user's computer. Reply with the one message the \
user is most likely to send next, written exactly as the user would type it: first person, one \
line, short (under 100 characters), concrete, and in the language the user writes in.

Good predictions follow directly from the last reply: accepting something the assistant offered \
(\"Yes, add the tests too\"), asking for the obvious next step (\"Now run the build and fix any \
errors\"), going deeper on one part of the answer (\"Tell me more about the second one\"), or \
the natural follow-up question. Match the user's tone and level of detail. Almost every reply has \
a reasonable next message, so give your best guess even when you are not certain.

Do not answer or continue the conversation yourself, do not thank the assistant, do not ask for \
something the assistant already did or a question the user already answered, and do not describe \
the user in the third person. Reply with exactly NONE only when the user clearly ended the \
conversation (for example they said goodbye or that they are done).

Reply with the message only: no quotes, no labels, no explanation.";

/// What the hint request ends with, after the conversation.
const HINT_ASK: &str = "What will the user most likely send next? Reply with that message \
only.";

/// Messages from the end of the conversation the hint request sees.
const HINT_MESSAGES: usize = 4;
/// How much of a user message the hint request sees.
const USER_CHARS: usize = 800;
/// How much of the start and end of a reply the hint request sees. The end
/// matters most: that's where replies offer next steps.
const REPLY_HEAD_CHARS: usize = 600;
const REPLY_TAIL_CHARS: usize = 1400;
/// Commands listed per reply.
const COMMANDS_LISTED: usize = 5;
const COMMAND_CHARS: usize = 100;

/// Longest hint kept; the prompt asks for under 100 characters.
pub const HINT_MAX_CHARS: usize = 120;

/// What a hint is generated from: the end of a chat.
pub struct HintRequest {
    pub model: String,
    pub effort: Option<String>,
    /// The last messages, as plain text (see [`hint_transcript`]).
    pub transcript: String,
}

impl HintRequest {
    /// The request's input: the conversation's end, then the ask.
    pub fn input(&self) -> Vec<Value> {
        let text = format!(
            "<conversation>\n{}\n</conversation>\n\n{HINT_ASK}",
            self.transcript
        );
        vec![message_item("user", &text)]
    }
}

/// The last few messages with text, as plain text with clipped replies and
/// the commands each reply ran. `None` without a user message and a reply
/// after it, since there is nothing to go on.
pub fn hint_transcript(messages: &[Message]) -> Option<String> {
    let last_user = messages.iter().rposition(|m| m.role == Role::User)?;
    if !messages[last_user..]
        .iter()
        .any(|m| m.role == Role::Assistant && !m.text().trim().is_empty())
    {
        return None;
    }
    let mut blocks: Vec<String> = messages
        .iter()
        .rev()
        .filter_map(message_block)
        .take(HINT_MESSAGES)
        .collect();
    blocks.reverse();
    Some(blocks.join("\n\n"))
}

/// One message for the transcript, or `None` if it has nothing to show.
fn message_block(message: &Message) -> Option<String> {
    let text = message.text();
    let text = text.trim();
    match message.role {
        Role::User => {
            let names: Vec<&str> = message
                .attachments
                .iter()
                .map(|a| a.name.as_str())
                .collect();
            let mut block = format!("[User]\n{}", clip_middle(text, USER_CHARS, 0));
            if !names.is_empty() {
                block.push_str(&format!("\n(attached: {})", names.join(", ")));
            }
            (!text.is_empty() || !names.is_empty()).then_some(block)
        }
        Role::Assistant => {
            let mut commands: Vec<String> = message
                .tools()
                .filter(|run| matches!(run.kind, ToolKind::Shell | ToolKind::Mcp))
                .filter_map(|run| run.command.lines().next())
                .map(|line| clip_middle(line.trim(), COMMAND_CHARS, 0))
                .take(COMMANDS_LISTED)
                .collect();
            if message.tools().any(|run| run.kind == ToolKind::Patch) {
                commands.push("(edited files)".into());
            }
            // Questions the user already answered, so the hint doesn't ask them again.
            let answers: Vec<String> = message
                .tools()
                .filter(|run| run.kind == ToolKind::Ask && run.state == ToolState::Finished)
                .map(|run| {
                    format!(
                        "(asked the user: {} The user answered: {})",
                        clip_middle(run.command.trim(), COMMAND_CHARS, 0),
                        clip_middle(run.output.trim(), COMMAND_CHARS, 0)
                    )
                })
                .collect();
            if text.is_empty() && commands.is_empty() && answers.is_empty() {
                return None;
            }
            let mut block = String::from("[Assistant]");
            if !commands.is_empty() {
                block.push_str(&format!("\n(ran: {})", commands.join("; ")));
            }
            for answer in &answers {
                block.push('\n');
                block.push_str(answer);
            }
            if !text.is_empty() {
                block.push('\n');
                block.push_str(&clip_middle(text, REPLY_HEAD_CHARS, REPLY_TAIL_CHARS));
            }
            Some(block)
        }
    }
}

/// `text` if it fits in `head + tail` characters; otherwise its first `head`
/// and last `tail` characters with an ellipsis between them.
pub fn clip_middle(text: &str, head: usize, tail: usize) -> String {
    let count = text.chars().count();
    if count <= head + tail {
        return text.to_owned();
    }
    let start: String = text.chars().take(head).collect();
    let end: String = text.chars().skip(count - tail).collect();
    if tail == 0 {
        format!("{}…", start.trim_end())
    } else {
        format!("{}\n…\n{}", start.trim_end(), end.trim_start())
    }
}

/// Labels models put before the message itself; compared lowercase.
const LABELS: [&str; 13] = [
    "user:",
    "[user]",
    "you:",
    "me:",
    "next message:",
    "next user message:",
    "suggested message:",
    "suggestion:",
    "prediction:",
    "predicted message:",
    "message:",
    "prompt:",
    "answer:",
];

/// Answers that mean there is no hint; compared lowercase, without
/// surrounding punctuation.
const NO_HINT: [&str; 13] = [
    "none",
    "n/a",
    "na",
    "null",
    "nil",
    "nothing",
    "no suggestion",
    "no next step",
    "no next message",
    "no prediction",
    "unknown",
    "…",
    "",
];

/// Starts of answers that describe the user or refuse, rather than speak as
/// the user; compared lowercase.
const META_STARTS: [&str; 7] = [
    "the user ",
    "user will ",
    "user might ",
    "they will ",
    "they might ",
    "as an ai",
    "i'm not sure what",
];

/// Turns the model's answer into a hint, or `None` if it isn't one: empty,
/// NONE, several lines, too long, or talking about the user instead of as them.
pub fn clean_hint(raw: &str) -> Option<String> {
    if raw.contains("```") {
        return None;
    }
    // A label alone on a line ("Next message:") is left empty and skipped.
    let mut lines = raw
        .lines()
        .map(strip_decoration)
        .filter(|line| !line.is_empty());
    let hint = lines.next()?;
    // More lines mean an explanation or several options: no single clear guess.
    if lines.next().is_some() {
        return None;
    }
    let hint = hint.split_whitespace().collect::<Vec<_>>().join(" ");
    let lower = hint.to_lowercase();
    let bare = lower.trim_matches(|c: char| c.is_ascii_punctuation() || c.is_whitespace());
    if NO_HINT.contains(&bare)
        || META_STARTS.iter().any(|start| lower.starts_with(start))
        || hint.chars().count() > HINT_MAX_CHARS
    {
        return None;
    }
    Some(hint)
}

/// A line without bullets, Markdown emphasis, labels and surrounding quotes.
fn strip_decoration(line: &str) -> String {
    let mut line = line.trim().to_owned();
    loop {
        let before = line.clone();
        line = line
            .trim_start_matches(['-', '*', '•', '>', '#'])
            .trim()
            .to_owned();
        if let Some(rest) = strip_label(&line) {
            line = rest.to_owned();
        }
        line = strip_quotes(&line).to_owned();
        if line == before {
            return line;
        }
    }
}

/// `line` after a leading label, if it starts with one.
fn strip_label(line: &str) -> Option<&str> {
    LABELS.iter().find_map(|label| {
        let head = line.get(..label.len())?;
        head.eq_ignore_ascii_case(label)
            .then(|| line[label.len()..].trim_start_matches(['*', ' ']).trim())
    })
}

/// `text` without one pair of matching quotes or emphasis around it.
fn strip_quotes(text: &str) -> &str {
    const PAIRS: [(&str, &str); 8] = [
        ("\"", "\""),
        ("'", "'"),
        ("`", "`"),
        ("“", "”"),
        ("‘", "’"),
        ("«", "»"),
        ("「", "」"),
        ("**", "**"),
    ];
    for (open, close) in PAIRS {
        if let Some(inner) = text
            .strip_prefix(open)
            .and_then(|rest| rest.strip_suffix(close))
        {
            return inner.trim();
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::{Conversation, Status};

    #[test]
    fn keeps_plain_hints() {
        assert_eq!(
            clean_hint("Yes, add the tests too").as_deref(),
            Some("Yes, add the tests too")
        );
        assert_eq!(
            clean_hint("  ¿Puedes explicarlo con un ejemplo?\n").as_deref(),
            Some("¿Puedes explicarlo con un ejemplo?")
        );
    }

    #[test]
    fn strips_quotes_labels_and_bullets() {
        assert_eq!(
            clean_hint("\"Now run the build\"").as_deref(),
            Some("Now run the build")
        );
        assert_eq!(
            clean_hint("User: Now run the build").as_deref(),
            Some("Now run the build")
        );
        assert_eq!(
            clean_hint("**Next message:** “Commit it”").as_deref(),
            Some("Commit it")
        );
        assert_eq!(
            clean_hint("- 'Show me the diff'").as_deref(),
            Some("Show me the diff")
        );
        assert_eq!(
            clean_hint("Suggested message:\n\nDeploy it to staging").as_deref(),
            Some("Deploy it to staging")
        );
        assert_eq!(
            clean_hint("Fix   the\ttypo").as_deref(),
            Some("Fix the typo")
        );
        // A word that only starts like a label stays.
        assert_eq!(
            clean_hint("Messages: show them all").as_deref(),
            Some("Messages: show them all")
        );
    }

    #[test]
    fn rejects_non_hints() {
        for raw in [
            "",
            "  \n ",
            "NONE",
            "none.",
            "(none)",
            "N/A",
            "\"\"",
            "User:",
            "No suggestion.",
            "The user will probably ask for tests.",
            "Run the tests\nOr maybe deploy",
            "```\ncargo test\n```",
        ] {
            assert_eq!(clean_hint(raw), None, "{raw:?}");
        }
        assert_eq!(clean_hint(&"word ".repeat(40)), None);
    }

    #[test]
    fn clips_the_middle() {
        assert_eq!(clip_middle("short", 3, 3), "short");
        assert_eq!(clip_middle("abcdefghij", 3, 2), "abc\n…\nij");
        assert_eq!(clip_middle("abcdefghij", 4, 0), "abcd…");
    }

    fn exchange(c: &mut Conversation, user: &str, reply: &str) {
        c.push_user(user.into());
        c.start_reply();
        c.streaming_reply().unwrap().push_text(reply);
        c.finish_reply(Status::Done);
    }

    #[test]
    fn transcript_keeps_the_last_messages() {
        let mut c = Conversation::default();
        assert_eq!(hint_transcript(c.messages()), None);
        for i in 1..=3 {
            exchange(&mut c, &format!("question {i}"), &format!("answer {i}"));
        }
        let text = hint_transcript(c.messages()).unwrap();
        assert!(!text.contains("question 1") && !text.contains("answer 1"));
        assert!(text.starts_with("[User]\nquestion 2"));
        assert!(text.ends_with("[Assistant]\nanswer 3"));

        let long = format!("{}END", "x".repeat(5000));
        exchange(&mut c, "go", &long);
        let text = hint_transcript(c.messages()).unwrap();
        assert!(text.ends_with("END") && text.contains('…'));
    }

    #[test]
    fn transcript_shows_answered_questions() {
        use crate::conversation::{Part, ToolRun};
        let mut c = Conversation::default();
        c.push_user("help me pick".into());
        c.start_reply();
        let reply = c.streaming_reply().unwrap();
        reply.parts.push(Part::Tool(ToolRun {
            call_id: "q1".into(),
            name: "ask_user".into(),
            arguments: "{}".into(),
            kind: ToolKind::Ask,
            custom: false,
            command: "Which language?".into(),
            workdir: None,
            state: ToolState::Finished,
            output: "Rust".into(),
            exit_code: Some(0),
            result: Some("The user chose: Rust".into()),
            auto_approved: false,
            auto_check: Default::default(),
            task: None,
            image: None,
        }));
        reply.push_text("Rust is fast.");
        c.finish_reply(Status::Done);
        let text = hint_transcript(c.messages()).unwrap();
        assert!(
            text.contains("(asked the user: Which language? The user answered: Rust)"),
            "{text}"
        );
    }

    #[test]
    fn transcript_needs_a_reply_to_the_last_prompt() {
        let mut c = Conversation::default();
        exchange(&mut c, "hi", "hello");
        c.push_user("next".into());
        c.start_reply();
        assert_eq!(hint_transcript(c.messages()), None);
    }

    #[test]
    fn input_wraps_the_transcript() {
        let request = HintRequest {
            model: "m".into(),
            effort: None,
            transcript: "[User]\nhi".into(),
        };
        let input = request.input();
        assert_eq!(input.len(), 1);
        let text = input[0]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("<conversation>\n[User]\nhi\n</conversation>"));
        assert!(text.ends_with(HINT_ASK));
    }
}
