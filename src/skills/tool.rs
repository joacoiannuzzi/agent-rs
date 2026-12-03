//! `load_skill`: a read-only tool that gives the model a skill's instructions
//! and the files in its folder. Runs without asking the user.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Value, json};

use super::Skill;

pub const NAME: &str = "load_skill";

/// Files listed from one skill folder.
const MAX_FILES: usize = 200;
/// How deep the file list goes below the skill folder.
const MAX_DEPTH: usize = 4;
/// Folders not listed.
const SKIPPED_DIRS: [&str; 4] = [".git", "node_modules", "__pycache__", ".venv"];

pub fn spec() -> Value {
    json!({
        "type": "function",
        "name": NAME,
        "description": "Loads one of the available skills listed in the environment: returns its \
    instructions (SKILL.md) and the absolute paths of the other files in its folder, which you can \
    then read with `read_files` when the instructions point to them. Runs without asking the user.",
        "strict": false,
        "parameters": {
            "type": "object",
            "properties": {
                "name": { "type": "string", "description": "The skill's name, exactly as listed." },
            },
            "required": ["name"],
            "additionalProperties": false,
        },
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    name: String,
}

/// The skill name from the model's JSON arguments.
pub fn parse(arguments: &str) -> Result<String, String> {
    let args: Args = serde_json::from_str(arguments)
        .map_err(|e| format!("Invalid arguments for {NAME}: {e}"))?;
    let name = args.name.trim().trim_start_matches('/').to_owned();
    if name.is_empty() {
        return Err("Give the name of a skill to load.".into());
    }
    Ok(name)
}

/// What the call does, for its card in the chat.
pub fn describe(name: &str) -> String {
    format!("Load skill {name}")
}

/// The answer when no enabled skill is called `name`.
pub fn unknown(name: &str, available: &[&str]) -> String {
    if available.is_empty() {
        format!("There is no skill named `{name}`; no skills are available.")
    } else {
        format!(
            "There is no skill named `{name}`. Available skills: {}.",
            available.join(", ")
        )
    }
}

/// The skill's instructions with the files in its folder. Reads the disk.
pub fn load(skill: &Skill) -> Result<String, String> {
    let body = super::instructions(skill).map_err(|e| format!("Couldn't load the skill: {e}"))?;
    let dir = absolute(&skill.dir);
    let (files, more) = list_files(&dir);
    let mut text = format!(
        "Skill: {}\nFolder: {}\n\nFiles in the skill folder (paths in the instructions are relative to it):\n",
        skill.name,
        dir.display()
    );
    for file in &files {
        text.push_str(&format!("- {}\n", file.display()));
    }
    if more {
        text.push_str(&format!("- … (only the first {MAX_FILES} are listed)\n"));
    }
    text.push_str("\nInstructions (SKILL.md):\n\n");
    text.push_str(body.trim_end());
    text.push('\n');
    Ok(text)
}

/// `path` made absolute, without resolving links (so paths stay as the user sees them).
fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_owned())
}

/// The files under `dir`, sorted, and whether some were left out.
/// Links are followed, but no folder is walked twice.
fn list_files(dir: &Path) -> (Vec<PathBuf>, bool) {
    let mut files = Vec::new();
    let mut seen = HashSet::new();
    let mut more = false;
    walk(dir, 0, &mut files, &mut seen, &mut more);
    files.sort();
    (files, more)
}

fn walk(
    dir: &Path,
    depth: usize,
    files: &mut Vec<PathBuf>,
    seen: &mut HashSet<PathBuf>,
    more: &mut bool,
) {
    let Ok(real) = fs::canonicalize(dir) else {
        return;
    };
    if !seen.insert(real) {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if name == ".DS_Store" {
            continue;
        }
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            if depth + 1 < MAX_DEPTH && !SKIPPED_DIRS.contains(&name.as_str()) {
                walk(&path, depth + 1, files, seen, more);
            }
        } else if files.len() < MAX_FILES {
            files.push(path);
        } else {
            *more = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::Source;
    use super::super::tests::{temp_dir, write_skill};
    use super::*;

    #[test]
    fn parses_calls() {
        assert_eq!(parse(r#"{"name":"pdf"}"#).unwrap(), "pdf");
        assert_eq!(parse(r#"{"name":" /pdf "}"#).unwrap(), "pdf");
        assert!(parse(r#"{"name":""}"#).is_err());
        assert!(parse(r#"{"nope":1}"#).is_err());
        assert_eq!(describe("pdf"), "Load skill pdf");
        assert!(unknown("x", &["a", "b"]).contains("a, b"));
    }

    #[test]
    fn loads_instructions_and_lists_files() {
        let base = temp_dir();
        let dir = write_skill(
            &base,
            "pdf",
            "---\nname: pdf\ndescription: d\n---\n# PDF\n\nSee references/forms.md.\n",
        );
        fs::create_dir_all(dir.join("references/deep")).unwrap();
        fs::write(dir.join("references/forms.md"), "forms").unwrap();
        fs::write(dir.join("references/deep/x.txt"), "x").unwrap();
        fs::create_dir_all(dir.join(".git")).unwrap();
        fs::write(dir.join(".git/HEAD"), "ref").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&dir, dir.join("references/self")).unwrap();

        let skill = Skill {
            name: "pdf".into(),
            description: "d".into(),
            source: Source::User,
            dir: dir.clone(),
        };
        let text = load(&skill).unwrap();
        assert!(text.starts_with(&format!("Skill: pdf\nFolder: {}\n", dir.display())));
        assert!(text.contains(&format!("- {}\n", dir.join("SKILL.md").display())));
        assert!(text.contains(&format!(
            "- {}\n",
            dir.join("references/forms.md").display()
        )));
        assert!(text.contains(&format!(
            "- {}\n",
            dir.join("references/deep/x.txt").display()
        )));
        assert!(!text.contains(".git"));
        assert!(!text.contains("self"));
        assert!(text.ends_with("Instructions (SKILL.md):\n\n# PDF\n\nSee references/forms.md.\n"));

        fs::remove_file(dir.join("SKILL.md")).unwrap();
        assert!(load(&skill).unwrap_err().contains("Couldn't load"));
        fs::remove_dir_all(base).unwrap();
    }
}
