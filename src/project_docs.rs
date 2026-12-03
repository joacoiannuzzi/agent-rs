//! Project instructions: `AGENTS.md` and `CLAUDE.md` files that tell the
//! model how to work in a repository, found the way the Codex CLI finds them.
//!
//! The user's own come first (`~/.codex/AGENTS.md`, then
//! `~/.claude/CLAUDE.md`), then the project's: from the git root (the
//! nearest folder above the chat's folder holding `.git`, else the chat's
//! folder alone) down to the chat's folder. In each folder the first of
//! `AGENTS.override.md`, `AGENTS.md` and `CLAUDE.md` is taken. All of them
//! together are capped at [`MAX_BYTES`]; what doesn't fit is cut, and the
//! model is told so.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// Most bytes of instructions sent, all files together (the Codex CLI's
/// default `project_doc_max_bytes`).
pub const MAX_BYTES: usize = 32 * 1024;

/// File names looked for in each project folder, the first found winning.
const PROJECT_NAMES: [&str; 3] = ["AGENTS.override.md", "AGENTS.md", "CLAUDE.md"];
/// File names looked for in `~/.codex`.
const CODEX_NAMES: [&str; 2] = ["AGENTS.override.md", "AGENTS.md"];

/// Marks where a file's instructions start and end in the system prompt.
const OPEN_TAG: &str = "<project_instructions path=\"";
const CLOSE_TAG: &str = "\n</project_instructions>";

/// Whose instructions a file holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// In the user's home folder; used in every chat.
    User,
    /// In the chat's folder or a folder above it in the same repository.
    Project,
}

/// One instructions file.
#[derive(Clone, Debug, PartialEq)]
pub struct DocFile {
    pub path: PathBuf,
    pub scope: Scope,
    /// Its text, cut to fit the limit; empty when it was left out.
    pub text: String,
    /// It was cut short, or left out, because the limit was reached.
    pub truncated: bool,
}

impl DocFile {
    /// Left out entirely: the limit was used up before it.
    pub fn left_out(&self) -> bool {
        self.truncated && self.text.is_empty()
    }
}

/// The instructions files that apply to one folder, in the order they are sent.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProjectDocs {
    pub files: Vec<DocFile>,
}

impl ProjectDocs {
    /// The instructions section of the system prompt, starting with a blank
    /// line; empty without files.
    pub fn prompt_section(&self) -> String {
        if self.files.is_empty() {
            return String::new();
        }
        let mut text = String::from(
            "\n\nProject instructions (AGENTS.md and CLAUDE.md files: the user's own first, then \
the project's from its root down to the working directory). Follow them while you work here. When \
they disagree, a file deeper in the folder tree wins over one above it, and the user's messages in \
this chat win over all of them.",
        );
        for file in &self.files {
            text.push_str("\n\n");
            text.push_str(OPEN_TAG);
            text.push_str(&file.path.display().to_string());
            text.push_str("\">\n");
            text.push_str(file.text.trim_end());
            if file.left_out() {
                text.push_str(&format!(
                    "(Left out: project instructions are limited to {} KiB in all.)",
                    MAX_BYTES / 1024
                ));
            } else if file.truncated {
                text.push_str(&format!(
                    "\n(Cut short here: project instructions are limited to {} KiB in all.)",
                    MAX_BYTES / 1024
                ));
            }
            text.push_str(CLOSE_TAG);
        }
        text
    }
}

/// Each file's block in a system prompt built with
/// [`ProjectDocs::prompt_section`]: its path and the block's length in
/// bytes, tags included. For measuring what fills the context.
pub fn blocks(prompt: &str) -> Vec<(String, usize)> {
    let mut found = Vec::new();
    let mut rest = prompt;
    while let Some(start) = rest.find(OPEN_TAG) {
        let block = &rest[start..];
        let Some(end) = block.find(CLOSE_TAG) else {
            break;
        };
        let header = &block[OPEN_TAG.len()..end];
        let path = header.split_once("\">").map_or(header, |(path, _)| path);
        let len = end + CLOSE_TAG.len();
        found.push((path.to_owned(), len));
        rest = &block[len..];
    }
    found
}

/// The instructions files that apply to a chat working in `workdir`, read
/// up to `max_bytes` in all. `home` is the user's home folder, if known.
pub fn discover(home: Option<&Path>, workdir: &Path, max_bytes: usize) -> ProjectDocs {
    let mut candidates = Vec::new();
    if let Some(home) = home {
        if let Some(path) = first_file(&home.join(".codex"), &CODEX_NAMES) {
            candidates.push((path, Scope::User));
        }
        let claude = home.join(".claude").join("CLAUDE.md");
        if claude.is_file() {
            candidates.push((claude, Scope::User));
        }
    }
    // The home folder isn't a project: chats without a folder of their own work
    // there, and files in it are often unrelated notes (user-level files live
    // in ~/.codex and ~/.claude).
    let home_dir = home.map(|home| fs::canonicalize(home).unwrap_or_else(|_| home.to_owned()));
    for dir in project_dirs(workdir) {
        let canonical = fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if home_dir.as_ref() == Some(&canonical) {
            continue;
        }
        if let Some(path) = first_file(&dir, &PROJECT_NAMES) {
            candidates.push((path, Scope::Project));
        }
    }

    let mut seen = HashSet::new();
    let mut left = max_bytes;
    let mut files = Vec::new();
    for (path, scope) in candidates {
        // The same file twice, e.g. when the chat works in ~/.codex or through a symlink.
        if !seen.insert(fs::canonicalize(&path).unwrap_or_else(|_| path.clone())) {
            continue;
        }
        if left == 0 {
            files.push(DocFile {
                path,
                scope,
                text: String::new(),
                truncated: true,
            });
            continue;
        }
        let Ok((text, truncated)) = read_capped(&path, left) else {
            continue;
        };
        if text.trim().is_empty() {
            continue;
        }
        left -= text.len();
        files.push(DocFile {
            path,
            scope,
            text,
            truncated,
        });
    }
    ProjectDocs { files }
}

/// The first of `names` that is a file in `dir`.
fn first_file(dir: &Path, names: &[&str]) -> Option<PathBuf> {
    names
        .iter()
        .map(|name| dir.join(name))
        .find(|path| path.is_file())
}

/// The folders whose instructions apply to `workdir`: from the repository
/// root down to `workdir`, or `workdir` alone outside a repository.
fn project_dirs(workdir: &Path) -> Vec<PathBuf> {
    let Some(root) = workdir.ancestors().find(|dir| dir.join(".git").exists()) else {
        return vec![workdir.to_owned()];
    };
    let mut dirs: Vec<PathBuf> = workdir
        .ancestors()
        .take_while(|dir| *dir != root)
        .map(Path::to_owned)
        .collect();
    dirs.push(root.to_owned());
    dirs.reverse();
    dirs
}

/// Up to `limit` bytes of the file at `path`, and whether there was more.
fn read_capped(path: &Path, limit: usize) -> io::Result<(String, bool)> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    let cut = bytes.len() > limit;
    bytes.truncate(limit);
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    if cut {
        // A character split by the cut decodes as a replacement character.
        while text.ends_with('\u{FFFD}') {
            text.pop();
        }
        // Replacement characters take more bytes than the bytes they replace.
        while text.len() > limit {
            text.pop();
        }
    }
    Ok((text, cut))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::tests::temp_dir;

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn paths(docs: &ProjectDocs) -> Vec<PathBuf> {
        docs.files.iter().map(|f| f.path.clone()).collect()
    }

    #[test]
    fn user_files_then_repository_root_down_to_the_folder() {
        let base = temp_dir();
        let home = base.join("home");
        let repo = base.join("repo");
        let work = repo.join("crates/app");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::create_dir_all(&work).unwrap();
        write(&home.join(".codex/AGENTS.md"), "codex user");
        write(&home.join(".claude/CLAUDE.md"), "claude user");
        write(&base.join("AGENTS.md"), "above the repository");
        write(&repo.join("AGENTS.md"), "root");
        write(&repo.join("crates/CLAUDE.md"), "crates");
        write(&work.join("AGENTS.md"), "app");

        let docs = discover(Some(&home), &work, MAX_BYTES);
        assert_eq!(
            paths(&docs),
            [
                home.join(".codex/AGENTS.md"),
                home.join(".claude/CLAUDE.md"),
                repo.join("AGENTS.md"),
                repo.join("crates/CLAUDE.md"),
                work.join("AGENTS.md"),
            ]
        );
        let scopes: Vec<Scope> = docs.files.iter().map(|f| f.scope).collect();
        assert_eq!(scopes[..2], [Scope::User, Scope::User]);
        assert!(scopes[2..].iter().all(|s| *s == Scope::Project));
        assert_eq!(docs.files[4].text, "app");
        assert!(docs.files.iter().all(|f| !f.truncated));
    }

    #[test]
    fn outside_a_repository_only_the_folder_counts() {
        let base = temp_dir();
        let work = base.join("work");
        write(&base.join("AGENTS.md"), "parent");
        write(&work.join("AGENTS.md"), "here");
        let docs = discover(None, &work, MAX_BYTES);
        assert_eq!(paths(&docs), [work.join("AGENTS.md")]);
    }

    #[test]
    fn override_then_agents_then_claude_in_each_folder() {
        let base = temp_dir();
        let home = base.join("home");
        let work = base.join("work");
        write(&work.join("CLAUDE.md"), "claude");
        assert_eq!(discover(None, &work, MAX_BYTES).files[0].text, "claude");
        write(&work.join("AGENTS.md"), "agents");
        assert_eq!(discover(None, &work, MAX_BYTES).files[0].text, "agents");
        write(&work.join("AGENTS.override.md"), "override");
        let docs = discover(None, &work, MAX_BYTES);
        assert_eq!(docs.files.len(), 1);
        assert_eq!(docs.files[0].text, "override");

        // ~/.codex takes no CLAUDE.md, and its override replaces its AGENTS.md.
        write(&home.join(".codex/CLAUDE.md"), "ignored");
        assert!(
            discover(Some(&home), &base.join("empty"), MAX_BYTES)
                .files
                .is_empty()
        );
        write(&home.join(".codex/AGENTS.md"), "user");
        write(&home.join(".codex/AGENTS.override.md"), "user override");
        let docs = discover(Some(&home), &base.join("empty"), MAX_BYTES);
        assert_eq!(paths(&docs), [home.join(".codex/AGENTS.override.md")]);
    }

    #[test]
    fn skips_blank_files_and_the_same_file_twice() {
        let base = temp_dir();
        let home = base.join("home");
        write(&home.join(".codex/AGENTS.md"), "user");
        write(&base.join("blank/AGENTS.md"), "  \n\n");
        assert!(
            discover(None, &base.join("blank"), MAX_BYTES)
                .files
                .is_empty()
        );
        // Working in ~/.codex itself finds its AGENTS.md once.
        let docs = discover(Some(&home), &home.join(".codex"), MAX_BYTES);
        assert_eq!(paths(&docs), [home.join(".codex/AGENTS.md")]);
    }

    #[test]
    fn the_home_folder_is_not_a_project() {
        let base = temp_dir();
        let home = base.join("home");
        write(&home.join("AGENTS.md"), "notes, not project rules");
        write(&home.join("code/AGENTS.md"), "project");
        assert!(discover(Some(&home), &home, MAX_BYTES).files.is_empty());
        // A folder under home that isn't in a repo still finds its own file.
        let docs = discover(Some(&home), &home.join("code"), MAX_BYTES);
        assert_eq!(paths(&docs), [home.join("code/AGENTS.md")]);
    }

    #[test]
    fn cuts_at_the_limit_and_leaves_out_the_rest() {
        let base = temp_dir();
        let home = base.join("home");
        let work = base.join("work");
        write(&home.join(".codex/AGENTS.md"), "user rules");
        // "é" is two bytes: a cut through it must not leave half a character.
        write(&work.join("AGENTS.md"), &"é".repeat(20));
        let docs = discover(Some(&home), &work, 15);
        assert_eq!(docs.files[0].text, "user rules");
        assert!(!docs.files[0].truncated);
        assert_eq!(docs.files[1].text, "éé");
        assert!(docs.files[1].truncated && !docs.files[1].left_out());

        let docs = discover(Some(&home), &work, 10);
        assert_eq!(docs.files[0].text, "user rules");
        assert!(docs.files[1].left_out());
        let section = docs.prompt_section();
        assert!(section.contains("(Left out: project instructions are limited to 32 KiB"));

        let docs = discover(Some(&home), &work, 4);
        assert_eq!(docs.files[0].text, "user");
        assert!(docs.files[0].truncated);
        assert!(docs.prompt_section().contains("(Cut short here"));
    }

    #[test]
    fn prompt_section_names_each_file_and_blocks_find_them_again() {
        assert_eq!(ProjectDocs::default().prompt_section(), "");
        let docs = ProjectDocs {
            files: vec![
                DocFile {
                    path: PathBuf::from("/home/me/.codex/AGENTS.md"),
                    scope: Scope::User,
                    text: "Be brief.\n".into(),
                    truncated: false,
                },
                DocFile {
                    path: PathBuf::from("/work/AGENTS.md"),
                    scope: Scope::Project,
                    text: "Run scripts/check.sh.".into(),
                    truncated: false,
                },
            ],
        };
        let section = docs.prompt_section();
        assert!(section.starts_with("\n\nProject instructions"));
        assert!(section.contains(
            "<project_instructions path=\"/work/AGENTS.md\">\nRun scripts/check.sh.\n\
             </project_instructions>"
        ));
        let prompt = format!("System prompt.\n\nEnvironment: x{section}");
        let found = blocks(&prompt);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].0, "/home/me/.codex/AGENTS.md");
        assert_eq!(found[1].0, "/work/AGENTS.md");
        let total: usize = found.iter().map(|(_, len)| len).sum();
        let header = section.find(OPEN_TAG).unwrap();
        // Everything but the header and the blank lines between blocks.
        assert_eq!(total, section.len() - header - 2);
    }
}
