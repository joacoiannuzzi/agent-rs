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

/// Expands saved skill commands without consulting the catalog. Only a new
/// command calls `load`; removed commands discard their snapshots. Multiple
/// saved skills (including imported messages) keep their original payloads.
pub fn expand_command(
    text: String,
    mut attachments: Vec<Attachment>,
    mut load: impl FnMut(&str) -> Result<Option<Attachment>, String>,
) -> (String, Vec<Attachment>, Option<String>) {
    let mut rest = text.as_str();
    let mut selected = Vec::new();
    let mut notice = None;
    while let Some((name, tail)) = split_command(rest) {
        // A repeated name belongs to the saved prompt, not another invocation.
        // For example `/review /review question` stores `/review question`.
        if selected.contains(&name) {
            break;
        }
        let saved = attachments
            .iter()
            .any(|a| a.name == name && matches!(a.content, AttachmentContent::Skill(_)));
        if !saved {
            // After restored commands, the rest is the original prompt, not
            // another request to load a skill that happens to be installed now.
            if !selected.is_empty() {
                break;
            }
            match load(name) {
                Ok(Some(attachment)) => attachments.insert(0, attachment),
                Ok(None) => break,
                Err(error) => {
                    notice = Some(format!("Skill {name}: {error}"));
                    break;
                }
            }
        }
        selected.push(name);
        rest = tail;
        // Ordinary sends expand one new command, as before. Further saved
        // commands can be consumed without loading files or changing payloads.
        if !saved {
            break;
        }
    }
    attachments.retain(|a| {
        !matches!(a.content, AttachmentContent::Skill(_)) || selected.contains(&a.name.as_str())
    });
    (rest.to_owned(), attachments, notice)
}

/// Prepends each saved skill name once, without interpreting the original
/// message text: a leading slash in that text must survive regeneration.
pub fn command_text(text: &str, attachments: &[Attachment]) -> String {
    let mut names = Vec::new();
    for attachment in attachments
        .iter()
        .filter(|a| matches!(a.content, AttachmentContent::Skill(_)))
    {
        if !names.contains(&attachment.name.as_str()) {
            names.push(attachment.name.as_str());
        }
    }
    if names.is_empty() {
        return text.to_owned();
    }
    let mut command: Vec<String> = names.iter().map(|name| format!("/{name}")).collect();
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
    use std::path::{Path, PathBuf};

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
        let file = Path::new("/skills/pdf").join("SKILL.md");
        assert_eq!(attached.path, Some(file.display().to_string()));
        assert!(inline("pdf", "body\n").ends_with("<skill name=\"pdf\">\nbody\n</skill>"));
        assert_eq!(
            command_text("fill it", std::slice::from_ref(&attached)),
            "/pdf fill it"
        );
        assert_eq!(command_text("", std::slice::from_ref(&attached)), "/pdf");
        assert_eq!(command_text("plain", &[]), "plain");
    }

    #[test]
    fn saved_skills_do_not_depend_on_an_empty_disabled_deleted_or_replaced_catalog() {
        let original = skill("review", "original");
        let saved = attachment(&original, "original instructions".into());
        let replacement = skill("review", "replacement, whose file is no longer present");
        for catalog in [vec![], vec![&replacement]] {
            for disabled in [false, true] {
                let enabled: Vec<_> = catalog.iter().copied().filter(|_| !disabled).collect();
                let (text, attachments, notice) = expand_command(
                    "/review changed question".into(),
                    vec![saved.clone()],
                    |name| {
                        assert_ne!(name, "review", "a snapshot must bypass catalog lookup");
                        enabled
                            .iter()
                            .find(|s| s.name == name)
                            .map(|s| tool::load(s).map(|loaded| attachment(s, loaded)))
                            .transpose()
                    },
                );
                assert_eq!(text, "changed question");
                assert_eq!(attachments, vec![saved.clone()]);
                assert!(notice.is_none());
            }
        }
    }

    #[test]
    fn edits_remove_or_replace_snapshots_and_unknown_commands_stay_text() {
        let saved = attachment(&skill("old", ""), "saved".into());
        let replacement = attachment(&skill("new", ""), "new instructions".into());
        for (text, expected_text, expected) in [
            ("without skill", "without skill", vec![]),
            ("", "", vec![]),
            ("/unknown question", "/unknown question", vec![]),
            ("/new question", "question", vec![replacement.clone()]),
        ] {
            let (text, attachments, notice) =
                expand_command(text.into(), vec![saved.clone()], |name| {
                    Ok((name == "new").then(|| replacement.clone()))
                });
            assert_eq!(text, expected_text);
            assert_eq!(attachments, expected);
            assert!(notice.is_none());
        }
        let (text, attachments, notice) =
            expand_command("/new question".into(), vec![saved], |_| {
                Err("deleted".into())
            });
        assert_eq!(text, "/new question");
        assert!(attachments.is_empty());
        assert_eq!(notice.as_deref(), Some("Skill new: deleted"));
    }

    #[test]
    fn restoring_multiple_skills_preserves_original_text_without_duplicate_attachments() {
        let files = vec![
            attachment(&skill("one", ""), "first snapshot".into()),
            attachment(&skill("two", ""), "second snapshot".into()),
            Attachment {
                name: "note.txt".into(),
                path: None,
                content: AttachmentContent::Text("saved file".into()),
            },
        ];
        for original in [
            "question",
            "/one question",
            "/one /two question",
            "/two /one question",
        ] {
            let command = command_text(original, &files);
            assert_eq!(command, format!("/one /two {original}"));
            let (text, attachments, notice) =
                expand_command(command.clone(), files.clone(), |_| {
                    panic!("all skills already attached")
                });
            assert_eq!(text, original);
            assert_eq!(command_text(&text, &attachments), command);
            assert_eq!(attachments, files);
            assert!(notice.is_none());
        }
        let (text, attachments, notice) =
            expand_command("/one /one /two".into(), files.clone(), |_| {
                panic!("repeated commands must not reload skills")
            });
        assert_eq!(text, "/one /two");
        assert_eq!(attachments, vec![files[0].clone(), files[2].clone()]);
        assert!(notice.is_none());
    }

    #[test]
    fn restoring_a_skill_does_not_expand_slashes_in_the_original_prompt() {
        let saved = attachment(&skill("one", ""), "saved instructions".into());
        let files = vec![saved];
        let command = command_text("/new question", &files);
        assert_eq!(command, "/one /new question");
        let (text, attachments, notice) = expand_command(command, files.clone(), |_| {
            panic!("the saved prompt's slash text must not load another skill")
        });
        assert_eq!(text, "/new question");
        assert_eq!(attachments, files);
        assert!(notice.is_none());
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
