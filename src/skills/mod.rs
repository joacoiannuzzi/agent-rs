//! Agent skills: folders holding a SKILL.md (YAML frontmatter with a `name`
//! and `description`, then Markdown instructions) and optional reference
//! files, in the format Claude Code and Codex use.
//!
//! Skills are found one level deep in the user's `~/.agents/skills`,
//! `~/.claude/skills` and `~/.codex/skills`, and in the chat folder's
//! `.agents/skills` and `.claude/skills`. A project skill replaces a user
//! skill with the same name.

mod frontmatter;
pub mod prompt;
pub mod tool;

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

/// The file that makes a folder a skill.
pub const SKILL_FILE: &str = "SKILL.md";
/// SKILL.md files larger than this are refused.
const MAX_SKILL_BYTES: u64 = 256 * 1024;
/// Descriptions are cut to this many characters.
const MAX_DESCRIPTION_CHARS: usize = 1024;
/// Entries looked at in one skills folder.
const MAX_ENTRIES_PER_ROOT: usize = 500;

/// Where a skill was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// In the user's home folder; available in every chat.
    User,
    /// In the chat's folder.
    Project,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Source::User => "User",
            Source::Project => "Project",
        }
    }
}

/// A skill found on disk.
#[derive(Clone, Debug, PartialEq)]
pub struct Skill {
    pub name: String,
    /// What it is for and when to use it; may be empty.
    pub description: String,
    pub source: Source,
    /// The skill's folder, as found (it may be a symlink).
    pub dir: PathBuf,
}

impl Skill {
    /// The SKILL.md file.
    pub fn file(&self) -> PathBuf {
        self.dir.join(SKILL_FILE)
    }
}

/// A skill folder that couldn't be read.
#[derive(Clone, Debug, PartialEq)]
pub struct SkillError {
    pub path: PathBuf,
    pub error: String,
}

/// Everything found in one scan.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Catalog {
    /// The skills in effect, sorted by name.
    pub skills: Vec<Skill>,
    /// Skills not used because another with the same name takes priority.
    pub shadowed: Vec<Skill>,
    pub errors: Vec<SkillError>,
}

impl Catalog {
    pub fn get(&self, name: &str) -> Option<&Skill> {
        self.skills.iter().find(|s| s.name == name)
    }
}

/// The folders searched, in priority order within each source.
pub fn roots(home: Option<&Path>, workdir: &Path) -> Vec<(PathBuf, Source)> {
    let mut roots = Vec::new();
    // Project folders come first: they override user skills.
    for dir in [".agents", ".claude"] {
        roots.push((workdir.join(dir).join("skills"), Source::Project));
    }
    if let Some(home) = home {
        for dir in [".agents", ".claude", ".codex"] {
            roots.push((home.join(dir).join("skills"), Source::User));
        }
    }
    roots
}

/// Scans the skill folders for a chat working in `workdir`. Reads the disk,
/// so call it off the UI thread.
pub fn discover(home: Option<&Path>, workdir: &Path) -> Catalog {
    let mut roots = roots(home, workdir);
    // When the chat works in the home folder, its project folders are the
    // user's own: list those skills once, as user skills.
    let user_roots: HashSet<PathBuf> = roots
        .iter()
        .filter(|(_, source)| *source == Source::User)
        .filter_map(|(root, _)| fs::canonicalize(root).ok())
        .collect();
    roots.retain(|(root, source)| {
        *source == Source::User
            || fs::canonicalize(root).map_or(true, |real| !user_roots.contains(&real))
    });

    let mut catalog = Catalog::default();
    let mut seen_dirs = HashSet::new();
    for (root, source) in roots {
        for found in scan_root(&root, source) {
            match found {
                Ok(skill) => {
                    // The same folder linked from two places counts once.
                    let real = fs::canonicalize(&skill.dir).unwrap_or_else(|_| skill.dir.clone());
                    if !seen_dirs.insert(real) {
                        continue;
                    }
                    if catalog.get(&skill.name).is_some() {
                        catalog.shadowed.push(skill);
                    } else {
                        catalog.skills.push(skill);
                    }
                }
                Err(error) => catalog.errors.push(error),
            }
        }
    }
    catalog.skills.sort_by(|a, b| a.name.cmp(&b.name));
    catalog
}

/// The skills in one folder: each subfolder (or link to one) with a SKILL.md.
/// Hidden folders and folders without a SKILL.md are skipped.
fn scan_root(root: &Path, source: Source) -> Vec<Result<Skill, SkillError>> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new(); // Missing or unreadable: nothing to list.
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .map(|e| e.path())
        .take(MAX_ENTRIES_PER_ROOT)
        .collect();
    dirs.sort();
    dirs.into_iter()
        .filter_map(|dir| {
            // `metadata` follows links; a broken or looping link fails here.
            match fs::metadata(&dir) {
                Ok(meta) if meta.is_dir() => {}
                Ok(_) => return None, // A loose file.
                Err(e) => {
                    return Some(Err(SkillError {
                        path: dir,
                        error: format!("can't open it: {e}"),
                    }));
                }
            }
            let file = dir.join(SKILL_FILE);
            if !file.exists() {
                return None;
            }
            Some(read_skill(&dir, source).map_err(|error| SkillError { path: file, error }))
        })
        .collect()
}

/// Reads the skill in `dir`. The name defaults to the folder's, and the
/// description to the first paragraph of the instructions.
fn read_skill(dir: &Path, source: Source) -> Result<Skill, String> {
    let doc = read_document(dir)?;
    let folder = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let name = doc.field("name").unwrap_or(&folder).trim().to_owned();
    if name.is_empty() {
        return Err("it has no name".into());
    }
    if name.chars().any(char::is_whitespace) {
        return Err(format!("its name `{name}` has spaces"));
    }
    let description = doc
        .field("description")
        .map(str::to_owned)
        .unwrap_or_else(|| first_paragraph(&doc.body));
    Ok(Skill {
        name,
        description: cut_chars(description.trim(), MAX_DESCRIPTION_CHARS),
        source,
        dir: dir.to_owned(),
    })
}

/// SKILL.md in `dir`, parsed.
fn read_document(dir: &Path) -> Result<frontmatter::Document, String> {
    let file = dir.join(SKILL_FILE);
    let meta = fs::metadata(&file).map_err(|e| format!("can't read it: {e}"))?;
    if meta.len() > MAX_SKILL_BYTES {
        return Err(format!(
            "{SKILL_FILE} is too large (over {} KB)",
            MAX_SKILL_BYTES / 1024
        ));
    }
    let text = fs::read_to_string(&file).map_err(|e| format!("can't read it: {e}"))?;
    frontmatter::parse(&text)
}

/// The skill's instructions: SKILL.md without its frontmatter.
pub fn instructions(skill: &Skill) -> Result<String, String> {
    read_document(&skill.dir).map(|doc| doc.body)
}

/// The first paragraph of Markdown that isn't a heading, on one line.
fn first_paragraph(body: &str) -> String {
    body.split("\n\n")
        .map(str::trim)
        .find(|p| !p.is_empty() && !p.starts_with('#') && !p.starts_with("```"))
        .map(|p| p.split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_default()
}

/// `text` cut to `max` characters, with an ellipsis when cut.
pub fn cut_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let cut: String = text.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn temp_dir() -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("agent-rs-skills-{}", crate::fs_util::random_hex(8)));
        fs::create_dir_all(&dir).unwrap();
        // Canonical, so paths compare equal to what the scan sees on macOS (/private/var).
        fs::canonicalize(dir).unwrap()
    }

    pub fn write_skill(root: &Path, folder: &str, text: &str) -> PathBuf {
        let dir = root.join(folder);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(SKILL_FILE), text).unwrap();
        dir
    }

    #[test]
    fn finds_skills_and_project_overrides_user() {
        let base = temp_dir();
        let home = base.join("home");
        let work = base.join("work");
        let user = home.join(".claude/skills");
        let codex = home.join(".codex/skills");
        let project = work.join(".agents/skills");
        write_skill(
            &user,
            "pdf",
            "---\nname: pdf\ndescription: User PDF skill\n---\nUse it.",
        );
        write_skill(
            &user,
            "review",
            "---\nname: review\ndescription: Reviews code\n---\n",
        );
        write_skill(
            &codex,
            "review",
            "---\nname: review\ndescription: Shadowed\n---\n",
        );
        write_skill(
            &project,
            "pdf-local",
            "---\nname: pdf\ndescription: Project PDF skill\n---\n",
        );
        // No frontmatter: named after the folder, described by the first paragraph.
        write_skill(
            &project,
            "notes",
            "# Notes\n\nTakes notes\nneatly.\n\nMore.",
        );
        // Ignored: hidden folders, loose files, folders without SKILL.md.
        write_skill(&project, ".hidden", "---\nname: hidden\n---\n");
        fs::write(project.join("README.md"), "hi").unwrap();
        fs::create_dir_all(project.join("empty")).unwrap();
        // Errors are kept for the settings page.
        write_skill(&project, "broken", "---\nname: broken\n");
        write_skill(&project, "spaced", "---\nname: two words\n---\n");

        let catalog = discover(Some(&home), &work);
        let names: Vec<(&str, Source, &str)> = catalog
            .skills
            .iter()
            .map(|s| (s.name.as_str(), s.source, s.description.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                ("notes", Source::Project, "Takes notes neatly."),
                ("pdf", Source::Project, "Project PDF skill"),
                ("review", Source::User, "Reviews code"),
            ]
        );
        let shadowed: Vec<&str> = catalog
            .shadowed
            .iter()
            .map(|s| s.description.as_str())
            .collect();
        assert_eq!(shadowed, ["User PDF skill", "Shadowed"]);
        assert_eq!(catalog.errors.len(), 2);
        assert!(
            catalog
                .errors
                .iter()
                .any(|e| e.error.contains("never ends"))
        );
        assert!(catalog.errors.iter().any(|e| e.error.contains("spaces")));
        assert_eq!(
            instructions(catalog.get("review").unwrap()).unwrap(),
            String::new()
        );
        fs::remove_dir_all(base).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn follows_links_once_and_reports_broken_ones() {
        let base = temp_dir();
        let home = base.join("home");
        let shared = base.join("shared");
        let skill = write_skill(
            &shared,
            "lint",
            "---\nname: lint\ndescription: Lints\n---\n",
        );
        let agents = home.join(".agents/skills");
        let claude = home.join(".claude/skills");
        fs::create_dir_all(&agents).unwrap();
        fs::create_dir_all(&claude).unwrap();
        std::os::unix::fs::symlink(&skill, agents.join("lint")).unwrap();
        std::os::unix::fs::symlink(&skill, claude.join("lint")).unwrap();
        std::os::unix::fs::symlink(base.join("missing"), claude.join("gone")).unwrap();
        let looped = claude.join("loop");
        std::os::unix::fs::symlink(&looped, &looped).unwrap();

        // Working in the home folder: its project folders are the user's.
        let catalog = discover(Some(&home), &home);
        assert_eq!(catalog.skills.len(), 1);
        assert_eq!(catalog.skills[0].source, Source::User);
        assert_eq!(catalog.skills[0].dir, agents.join("lint"));
        assert!(catalog.shadowed.is_empty());
        assert_eq!(catalog.errors.len(), 2);
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn cuts_long_text() {
        assert_eq!(cut_chars("short", 10), "short");
        assert_eq!(cut_chars("abcdefghij", 5), "abcd…");
    }
}
