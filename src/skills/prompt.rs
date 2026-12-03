//! How skills reach the model: the list in the environment text, and
//! `/skill-name` at the start of a message attaching a skill to it.

use crate::attachment::{Attachment, AttachmentContent};

use super::{Skill, cut_chars, tool};

/// Skills listed in the environment text; more are counted, not listed.
const MAX_LISTED: usize = 100;
/// Each description in the list is cut to this many characters.
const MAX_LISTED_DESCRIPTION: usize = 200;
/// The whole list is kept under this many bytes.
const MAX_LIST_BYTES: usize = 12 * 1024;

/// The "Available skills" part of the environment text; empty without skills.
pub fn environment(skills: &[&Skill]) -> String {
    if skills.is_empty() {
        return String::new();
    }
    let mut text = format!(
        "\n\nAvailable skills (folders of instructions and reference files the user installed). \
When a task matches a skill's description, call `{}` with its name before starting, then follow \
its instructions; read the files it points to with `read_files`. Don't load skills that don't fit \
the task. When a user message includes a skill's instructions, follow them.",
        tool::NAME
    );
    let mut listed = 0;
    for skill in skills.iter().take(MAX_LISTED) {
        let description = one_line(&skill.description);
        let line = if description.is_empty() {
            format!("\n- {}", skill.name)
        } else {
            format!(
                "\n- {}: {}",
                skill.name,
                cut_chars(&description, MAX_LISTED_DESCRIPTION)
            )
        };
        if text.len() + line.len() > MAX_LIST_BYTES {
            break;
        }
        text.push_str(&line);
        listed += 1;
    }
    let left = skills.len() - listed;
    if left > 0 {
        text.push_str(&format!(
            "\n- …and {left} more, not listed. `{}` can load them by name too.",
            tool::NAME
        ));
    }
    text
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// For a message that starts with `/name`, the name and the rest of the message.
pub fn split_command(text: &str) -> Option<(&str, &str)> {
    let rest = text.trim_start().strip_prefix('/')?;
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let name = &rest[..end];
    if name.is_empty() {
        return None;
    }
    Some((name, rest[end..].trim()))
}

/// The skill as an attachment to a user message: a "Skill" chip in the chat,
/// and its instructions for the model.
pub fn attachment(skill: &Skill, loaded: String) -> Attachment {
    Attachment {
        name: skill.name.clone(),
        path: Some(skill.file().display().to_string()),
        content: AttachmentContent::Skill(loaded),
    }
}

/// What the model sees for a skill attached to a message.
pub fn inline(name: &str, loaded: &str) -> String {
    format!(
        "The user invoked the skill `{name}` for this message. Follow its instructions:\n\
<skill name=\"{name}\">\n{}\n</skill>",
        loaded.trim_end()
    )
}

/// A sent message's text with its skills put back as `/name` commands, to send it again.
pub fn command_text(text: &str, attachments: &[Attachment]) -> String {
    let mut command: Vec<String> = attachments
        .iter()
        .filter(|a| matches!(a.content, AttachmentContent::Skill(_)))
        .map(|a| format!("/{}", a.name))
        .collect();
    if command.is_empty() {
        return text.to_owned();
    }
    if !text.is_empty() {
        command.push(text.to_owned());
    }
    command.join(" ")
}

/// Skills whose names match what was typed after `/`: names starting with it
/// first, then names containing it, each in the order given.
pub fn matching<'a>(skills: &[&'a Skill], typed: &str) -> Vec<&'a Skill> {
    let typed = typed.to_lowercase();
    let mut starts = Vec::new();
    let mut contains = Vec::new();
    for skill in skills {
        let name = skill.name.to_lowercase();
        if name.starts_with(&typed) {
            starts.push(*skill);
        } else if name.contains(&typed) {
            contains.push(*skill);
        }
    }
    starts.extend(contains);
    starts
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::super::Source;
    use super::*;

    fn skill(name: &str, description: &str) -> Skill {
        Skill {
            name: name.into(),
            description: description.into(),
            source: Source::User,
            dir: PathBuf::from(format!("/skills/{name}")),
        }
    }

    #[test]
    fn lists_skills_for_the_model() {
        assert_eq!(environment(&[]), "");
        let a = skill("pdf", "Reads\n  PDFs.");
        let b = skill("bare", "");
        let text = environment(&[&a, &b]);
        assert!(text.contains("load_skill"));
        assert!(text.ends_with("\n- pdf: Reads PDFs.\n- bare"));

        let many: Vec<Skill> = (0..150)
            .map(|i| skill(&format!("s{i}"), &"x".repeat(500)))
            .collect();
        let refs: Vec<&Skill> = many.iter().collect();
        let text = environment(&refs);
        assert!(text.len() < MAX_LIST_BYTES + 200);
        assert!(text.contains("more, not listed"));
    }

    #[test]
    fn splits_slash_commands() {
        assert_eq!(
            split_command("/pdf fill the form"),
            Some(("pdf", "fill the form"))
        );
        assert_eq!(split_command("  /pdf\n\nnext"), Some(("pdf", "next")));
        assert_eq!(split_command("/pdf"), Some(("pdf", "")));
        assert_eq!(split_command("/ nope"), None);
        assert_eq!(split_command("not /pdf"), None);
    }

    #[test]
    fn attaches_and_restores_skills() {
        let pdf = skill("pdf", "d");
        let attached = attachment(&pdf, "Skill: pdf\n…".into());
        assert_eq!(attached.path.as_deref(), Some("/skills/pdf/SKILL.md"));
        assert!(inline("pdf", "body\n").ends_with("<skill name=\"pdf\">\nbody\n</skill>"));
        assert_eq!(
            command_text("fill it", std::slice::from_ref(&attached)),
            "/pdf fill it"
        );
        assert_eq!(command_text("", std::slice::from_ref(&attached)), "/pdf");
        assert_eq!(command_text("plain", &[]), "plain");
    }

    #[test]
    fn matches_typed_names() {
        let (a, b, c) = (skill("pdf", ""), skill("docx", ""), skill("pdf-forms", ""));
        let names = |typed| -> Vec<String> {
            matching(&[&a, &b, &c], typed)
                .iter()
                .map(|s| s.name.clone())
                .collect()
        };
        assert_eq!(names(""), ["pdf", "docx", "pdf-forms"]);
        assert_eq!(names("PD"), ["pdf", "pdf-forms"]);
        assert_eq!(names("form"), ["pdf-forms"]);
        assert_eq!(names("d"), ["docx", "pdf", "pdf-forms"]);
    }
}
