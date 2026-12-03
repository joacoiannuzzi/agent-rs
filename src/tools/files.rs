//! Read-only file tools: `read_files`, `list_dir`, `grep_files` and
//! `view_image` (in `image.rs`). They only read, so they run without asking
//! the user.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Value, json};

use super::image;
use super::shell::resolve_dir;
use crate::attachment::Attachment;

pub const READ_FILES: &str = "read_files";
pub const LIST_DIR: &str = "list_dir";
pub const GREP_FILES: &str = "grep_files";
pub const VIEW_IMAGE: &str = image::NAME;
pub const NAMES: [&str; 4] = [READ_FILES, LIST_DIR, GREP_FILES, VIEW_IMAGE];

const DEFAULT_READ_LINES: usize = 1000;
/// Files one `read_files` call may read.
const MAX_READ_FILES: usize = 20;
const MAX_LINE_CHARS: usize = 2000;
/// Text the model sees from one call.
const MODEL_OUTPUT_LIMIT: usize = 48 * 1024;
/// Text kept for the chat and saved with it.
const DISPLAY_OUTPUT_LIMIT: usize = 32 * 1024;
const MAX_LIST_ENTRIES: usize = 500;
const MAX_DEPTH: usize = 4;
const DEFAULT_GREP_MATCHES: usize = 100;
const MAX_GREP_MATCHES: usize = 500;
const MAX_GREP_FILES: usize = 20_000;
const MAX_GREP_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// Directories `list_dir` and `grep_files` don't walk into (unless asked for directly).
const SKIPPED_DIRS: [&str; 5] = [".git", "node_modules", "target", ".venv", "__pycache__"];

pub fn specs() -> Vec<Value> {
    vec![
        json!({
            "type": "function",
            "name": READ_FILES,
            "description": "Reads text files on the user's computer and returns their lines, numbered \
        from 1. Runs without asking the user. Give `path` for one file or `paths` for several (up to 20), \
        which come back one after another under `==> path <==` headers. Use `offset` and `limit` to read \
        a long file in pieces.",
            "strict": false,
            "parameters": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "File to read; relative paths start at the default working directory." },
                    "paths": { "type": "array", "items": { "type": "string" }, "description": "Several files to read at once, instead of `path`." },
                    "offset": { "type": "number", "description": "First line to read in each file, counting from 1. Defaults to 1." },
                    "limit": { "type": "number", "description": "Most lines to read from each file. Defaults to 1000." },
                },
                "additionalProperties": false,
            },
        }),
        json!({
            "type": "function",
            "name": LIST_DIR,
            "description": "Lists a directory on the user's computer: directories end in `/`, files \
        show their size. Runs without asking the user. Skips .git, node_modules and target when walking deeper.",
            "strict": false,
            "parameters": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Directory to list. Defaults to the default working directory." },
                    "depth": { "type": "number", "description": "How many levels to show, 1 to 4. Defaults to 1." },
                },
                "additionalProperties": false,
            },
        }),
        json!({
            "type": "function",
            "name": GREP_FILES,
            "description": "Searches the text files under a directory for lines containing a literal \
        string (not a regex) and returns `path:line: text` for each match. Runs without asking the user. \
        Skips hidden directories, .git, node_modules, target, binary files and files over 2 MB.",
            "strict": false,
            "parameters": {
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "Text to look for." },
                    "path": { "type": "string", "description": "Directory (or file) to search. Defaults to the default working directory." },
                    "include": { "type": "string", "description": "Only search files whose name matches this glob, like `*.rs`." },
                    "case_sensitive": { "type": "boolean", "description": "Match case exactly. Defaults to false." },
                    "limit": { "type": "number", "description": "Most matches to return. Defaults to 100; at most 500." },
                },
                "required": ["pattern"],
                "additionalProperties": false,
            },
        }),
        image::spec(),
    ]
}

/// A checked call to one of the file tools.
#[derive(Debug, Clone, PartialEq)]
pub enum FileCall {
    Read {
        paths: Vec<String>,
        offset: usize,
        limit: usize,
    },
    List {
        path: Option<String>,
        depth: usize,
    },
    Grep {
        pattern: String,
        path: Option<String>,
        include: Option<String>,
        case_sensitive: bool,
        limit: usize,
    },
    /// Shows the model an image (`view_image`).
    View {
        path: String,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    path: Option<String>,
    paths: Option<Vec<String>>,
    offset: Option<f64>,
    limit: Option<f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListArgs {
    path: Option<String>,
    depth: Option<f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GrepArgs {
    pattern: String,
    path: Option<String>,
    include: Option<String>,
    case_sensitive: Option<bool>,
    limit: Option<f64>,
}

/// A positive whole number from the model, or `default`.
fn count(value: Option<f64>, default: usize) -> usize {
    value
        .filter(|v| v.is_finite() && *v >= 1.0)
        .map_or(default, |v| v as usize)
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|v| !v.trim().is_empty())
}

impl FileCall {
    /// Reads a call to the tool `name` from the model's JSON arguments.
    pub fn parse(name: &str, arguments: &str) -> Result<Self, String> {
        let invalid = |e: serde_json::Error| format!("Invalid arguments for {name}: {e}");
        match name {
            READ_FILES => {
                let args: ReadArgs = serde_json::from_str(arguments).map_err(invalid)?;
                let mut paths: Vec<String> = Vec::new();
                for path in args
                    .path
                    .into_iter()
                    .chain(args.paths.into_iter().flatten())
                {
                    if !path.trim().is_empty() && !paths.contains(&path) {
                        paths.push(path);
                    }
                }
                if paths.is_empty() {
                    return Err("Give a file to read in `path` or `paths`.".into());
                }
                if paths.len() > MAX_READ_FILES {
                    return Err(format!(
                        "{} files asked for; read at most {MAX_READ_FILES} at a time.",
                        paths.len()
                    ));
                }
                Ok(Self::Read {
                    paths,
                    offset: count(args.offset, 1),
                    limit: count(args.limit, DEFAULT_READ_LINES),
                })
            }
            LIST_DIR => {
                let args: ListArgs = serde_json::from_str(arguments).map_err(invalid)?;
                Ok(Self::List {
                    path: non_empty(args.path),
                    depth: count(args.depth, 1).min(MAX_DEPTH),
                })
            }
            GREP_FILES => {
                let args: GrepArgs = serde_json::from_str(arguments).map_err(invalid)?;
                if args.pattern.is_empty() {
                    return Err("The pattern is empty.".into());
                }
                Ok(Self::Grep {
                    pattern: args.pattern,
                    path: non_empty(args.path),
                    include: non_empty(args.include),
                    case_sensitive: args.case_sensitive.unwrap_or(false),
                    limit: count(args.limit, DEFAULT_GREP_MATCHES).min(MAX_GREP_MATCHES),
                })
            }
            VIEW_IMAGE => Ok(Self::View {
                path: image::parse(arguments)?,
            }),
            _ => Err(format!("`{name}` is not a file tool.")),
        }
    }

    /// One line saying what the call does, for the chat.
    pub fn describe(&self) -> String {
        match self {
            Self::Read {
                paths,
                offset,
                limit,
            } => {
                let joined = paths.join(", ");
                let mut line = if paths.len() == 1 || joined.chars().count() <= 80 {
                    format!("Read {joined}")
                } else {
                    // Long paths: name just the files, so more of them fit.
                    let names: Vec<String> = paths
                        .iter()
                        .map(|p| {
                            Path::new(p)
                                .file_name()
                                .map_or(p.clone(), |n| n.to_string_lossy().into_owned())
                        })
                        .collect();
                    format!("Read {} files: {}", paths.len(), short_list(&names, 80))
                };
                if *offset != 1 || *limit != DEFAULT_READ_LINES {
                    line.push_str(&format!(" (lines {offset}–{})", offset + limit - 1));
                }
                line
            }
            Self::List { path, depth } => {
                let path = path.as_deref().unwrap_or(".");
                match depth {
                    1 => format!("List {path}"),
                    _ => format!("List {path} ({depth} levels)"),
                }
            }
            Self::Grep {
                pattern,
                path,
                include,
                ..
            } => {
                let mut line = format!(
                    "Search for \"{pattern}\" in {}",
                    path.as_deref().unwrap_or(".")
                );
                if let Some(include) = include {
                    line.push_str(&format!(" ({include})"));
                }
                line
            }
            Self::View { path } => format!("View image {path}"),
        }
    }

    /// Runs the call; relative paths start at `default_dir`. Blocking.
    pub fn run(&self, default_dir: &Path) -> FileOutput {
        let result = match self {
            Self::Read {
                paths,
                offset,
                limit,
            } => read_files(paths, default_dir, *offset, *limit),
            Self::List { path, depth } => {
                list_dir(&resolve_dir(path.as_deref(), default_dir), *depth)
            }
            Self::Grep {
                pattern,
                path,
                include,
                case_sensitive,
                limit,
            } => grep(
                &resolve_dir(path.as_deref(), default_dir),
                pattern,
                include.as_deref(),
                *case_sensitive,
                *limit,
            ),
            Self::View { path } => {
                return match image::load(&resolve_dir(Some(path), default_dir)) {
                    Ok(viewed) => FileOutput {
                        ok: true,
                        text: viewed.summary(),
                        image: Some(viewed.image),
                    },
                    Err(text) => FileOutput::error(text),
                };
            }
        };
        match result {
            Ok(text) => FileOutput {
                ok: true,
                text,
                image: None,
            },
            Err(error) => FileOutput::error(error),
        }
    }
}

#[derive(Debug, Clone)]
pub struct FileOutput {
    pub ok: bool,
    pub text: String,
    /// The image `view_image` read, sent to the model with the text.
    pub image: Option<Attachment>,
}

impl FileOutput {
    /// A failed call, with what went wrong.
    pub fn error(text: String) -> Self {
        Self {
            ok: false,
            text,
            image: None,
        }
    }

    pub fn for_model(&self) -> String {
        let text = cut(&self.text, MODEL_OUTPUT_LIMIT);
        if self.ok {
            text
        } else {
            format!("Error: {text}")
        }
    }

    pub fn for_display(&self) -> String {
        cut(&self.text, DISPLAY_OUTPUT_LIMIT)
    }
}

/// `text`, cut to `max` bytes with a note when longer.
fn cut(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n[… output cut: {} more bytes …]",
        &text[..end],
        text.len() - end
    )
}

/// Names from `paths`, comma-separated, cut with `…` past about `max` characters.
fn short_list(paths: &[String], max: usize) -> String {
    let mut out = String::new();
    for (index, path) in paths.iter().enumerate() {
        let sep = if index == 0 { "" } else { ", " };
        if index > 0 && out.chars().count() + sep.len() + path.chars().count() > max {
            out.push_str(", …");
            break;
        }
        out.push_str(sep);
        out.push_str(path);
    }
    out
}

/// One file as is; several under `==> path <==` headers, sharing the output
/// budget. Fails only if no file could be read.
fn read_files(
    paths: &[String],
    default_dir: &Path,
    offset: usize,
    limit: usize,
) -> Result<String, String> {
    let resolve = |path: &String| resolve_dir(Some(path), default_dir);
    if let [path] = paths {
        return read_file(&resolve(path), offset, limit, MODEL_OUTPUT_LIMIT);
    }
    let budget = MODEL_OUTPUT_LIMIT / paths.len();
    let mut out = String::new();
    let mut read_any = false;
    for path in paths {
        out.push_str(&format!("==> {path} <==\n"));
        match read_file(&resolve(path), offset, limit, budget) {
            Ok(text) => {
                read_any = true;
                out.push_str(&text);
            }
            Err(error) => out.push_str(&format!("Error: {error}\n")),
        }
        out.push('\n');
    }
    if read_any { Ok(out) } else { Err(out) }
}

/// Numbered lines of one file, stopping once the text passes `budget` bytes.
fn read_file(path: &Path, offset: usize, limit: usize, budget: usize) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    if bytes.iter().take(8000).any(|b| *b == 0) {
        return Err(format!("{} looks like a binary file.", path.display()));
    }
    let text = String::from_utf8_lossy(&bytes);
    let total = text.lines().count();
    if total == 0 {
        return Ok(format!("{} is empty.", path.display()));
    }
    if offset > total {
        return Err(format!(
            "{} has {total} lines; offset {offset} is past the end.",
            path.display()
        ));
    }
    let width = (offset + limit).min(total).to_string().len();
    let mut out = String::new();
    let mut last = offset;
    for (index, line) in text.lines().enumerate().skip(offset - 1).take(limit) {
        last = index + 1;
        let line = line.strip_suffix('\r').unwrap_or(line);
        let shown: String = line.chars().take(MAX_LINE_CHARS).collect();
        out.push_str(&format!("{last:>width$}\t{shown}"));
        if shown.len() < line.len() {
            out.push_str(" […]");
        }
        out.push('\n');
        if out.len() > budget {
            break;
        }
    }
    if last < total {
        out.push_str(&format!(
            "[Showing lines {offset}–{last} of {total}. Use offset {} to read on.]\n",
            last + 1
        ));
    }
    Ok(out)
}

fn list_dir(path: &Path, depth: usize) -> Result<String, String> {
    let meta = fs::metadata(path).map_err(|e| format!("Could not open {}: {e}", path.display()))?;
    if !meta.is_dir() {
        return Err(format!("{} is not a directory.", path.display()));
    }
    let mut out = format!("{}/\n", path.display());
    let mut shown = 0;
    let complete = list_into(path, depth, 1, &mut out, &mut shown)?;
    if !complete {
        out.push_str(&format!("[Stopped after {MAX_LIST_ENTRIES} entries.]\n"));
    } else if shown == 0 {
        out.push_str("(empty)\n");
    }
    Ok(out)
}

/// Appends the entries of `dir`, indented by `level`. Returns false once the entry limit is hit.
fn list_into(
    dir: &Path,
    depth: usize,
    level: usize,
    out: &mut String,
    shown: &mut usize,
) -> Result<bool, String> {
    let mut entries: Vec<(String, PathBuf, Option<u64>)> = fs::read_dir(dir)
        .map_err(|e| format!("Could not list {}: {e}", dir.display()))?
        .flatten()
        .map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            // `metadata` follows symlinks, so a link to a directory lists as one.
            let size = match fs::metadata(&path) {
                Ok(meta) if meta.is_dir() => None,
                Ok(meta) => Some(meta.len()),
                Err(_) => Some(0),
            };
            (name, path, size)
        })
        .collect();
    // Directories first, then by name.
    entries.sort_by(|a, b| {
        (a.2.is_some(), a.0.to_lowercase()).cmp(&(b.2.is_some(), b.0.to_lowercase()))
    });
    let indent = "  ".repeat(level);
    for (name, path, size) in entries {
        if *shown >= MAX_LIST_ENTRIES {
            return Ok(false);
        }
        *shown += 1;
        match size {
            Some(size) => out.push_str(&format!("{indent}{name}  ({})\n", human_size(size))),
            None => {
                out.push_str(&format!("{indent}{name}/\n"));
                if level < depth && !SKIPPED_DIRS.contains(&name.as_str()) {
                    // A directory we can't read is noted, not fatal.
                    match list_into(&path, depth, level + 1, out, shown) {
                        Ok(true) => {}
                        Ok(false) => return Ok(false),
                        Err(e) => out.push_str(&format!("{indent}  ({e})\n")),
                    }
                }
            }
        }
    }
    Ok(true)
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{size:.1} {}", UNITS[unit])
    }
}

fn grep(
    root: &Path,
    pattern: &str,
    include: Option<&str>,
    case_sensitive: bool,
    limit: usize,
) -> Result<String, String> {
    let meta = fs::metadata(root).map_err(|e| format!("Could not open {}: {e}", root.display()))?;
    let needle = if case_sensitive {
        pattern.to_owned()
    } else {
        pattern.to_lowercase()
    };
    let mut search = Grep {
        root: if meta.is_dir() {
            root.to_owned()
        } else {
            root.parent().map(Path::to_owned).unwrap_or_default()
        },
        needle,
        include,
        case_sensitive,
        limit,
        matches: Vec::new(),
        files: 0,
    };
    if meta.is_dir() {
        search.walk(root);
    } else {
        search.file(root);
    }

    if search.matches.is_empty() {
        return Ok(format!(
            "No matches for \"{pattern}\" in {}.",
            root.display()
        ));
    }
    let mut out = search.matches.join("\n");
    out.push('\n');
    if search.matches.len() >= limit {
        out.push_str(&format!(
            "[Stopped at {limit} matches; narrow the search for more.]\n"
        ));
    } else if search.files >= MAX_GREP_FILES {
        out.push_str(&format!(
            "[Stopped after searching {MAX_GREP_FILES} files.]\n"
        ));
    }
    Ok(out)
}

struct Grep<'a> {
    root: PathBuf,
    needle: String,
    include: Option<&'a str>,
    case_sensitive: bool,
    limit: usize,
    matches: Vec<String>,
    files: usize,
}

impl Grep<'_> {
    fn done(&self) -> bool {
        self.matches.len() >= self.limit || self.files >= MAX_GREP_FILES
    }

    fn walk(&mut self, dir: &Path) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            if self.done() {
                return;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            // `file_type` doesn't follow symlinks, so linked directories can't loop.
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if !name.starts_with('.') && !SKIPPED_DIRS.contains(&name.as_str()) {
                    self.walk(&entry.path());
                }
            } else if kind.is_file() && self.include.is_none_or(|glob| glob_match(glob, &name)) {
                self.file(&entry.path());
            }
        }
    }

    fn file(&mut self, path: &Path) {
        self.files += 1;
        if fs::metadata(path).is_ok_and(|m| m.len() > MAX_GREP_FILE_BYTES) {
            return;
        }
        let Ok(bytes) = fs::read(path) else {
            return;
        };
        if bytes.iter().take(8000).any(|b| *b == 0) {
            return; // Binary.
        }
        let text = String::from_utf8_lossy(&bytes);
        let shown = path
            .strip_prefix(&self.root)
            .unwrap_or(path)
            .display()
            .to_string();
        for (index, line) in text.lines().enumerate() {
            let hit = if self.case_sensitive {
                line.contains(&self.needle)
            } else {
                line.to_lowercase().contains(&self.needle)
            };
            if hit {
                let line: String = line.trim().chars().take(300).collect();
                self.matches.push(format!("{shown}:{}: {line}", index + 1));
                if self.matches.len() >= self.limit {
                    return;
                }
            }
        }
    }
}

/// Matches `name` against a glob with `*` (any run) and `?` (one character).
fn glob_match(glob: &str, name: &str) -> bool {
    let glob: Vec<char> = glob.chars().collect();
    let name: Vec<char> = name.chars().collect();
    let (mut g, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        if g < glob.len() && (glob[g] == '?' || glob[g] == name[n]) {
            g += 1;
            n += 1;
        } else if g < glob.len() && glob[g] == '*' {
            star = Some((g, n));
            g += 1;
        } else if let Some((sg, sn)) = star {
            g = sg + 1;
            n = sn + 1;
            star = Some((sg, sn + 1));
        } else {
            return false;
        }
    }
    glob[g..].iter().all(|c| *c == '*')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_util::random_hex;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("agent-rs-files-{}", random_hex(8)));
        fs::create_dir_all(dir.join("src/nested")).unwrap();
        fs::create_dir_all(dir.join("target")).unwrap();
        fs::write(dir.join("README.md"), "Hello\nworld\nHELLO again\n").unwrap();
        fs::write(
            dir.join("src/main.rs"),
            "fn main() {\n    println!(\"hello\");\n}\n",
        )
        .unwrap();
        fs::write(dir.join("src/nested/lib.rs"), "// nothing here\n").unwrap();
        fs::write(dir.join("target/out.rs"), "hello from build output\n").unwrap();
        fs::write(dir.join("blob.bin"), [0u8, 1, 2, 3]).unwrap();
        dir
    }

    #[test]
    fn parses_calls() {
        let read =
            FileCall::parse(READ_FILES, r#"{"path":"a.txt","offset":5,"limit":10}"#).unwrap();
        assert_eq!(
            read,
            FileCall::Read {
                paths: vec!["a.txt".into()],
                offset: 5,
                limit: 10
            }
        );
        assert_eq!(read.describe(), "Read a.txt (lines 5–14)");
        assert!(FileCall::parse(READ_FILES, r#"{"path":" "}"#).is_err());
        assert!(FileCall::parse(READ_FILES, "{}").is_err());
        let many = FileCall::parse(READ_FILES, r#"{"path":"a","paths":["b","a",""]}"#).unwrap();
        assert!(matches!(&many, FileCall::Read { paths, .. } if paths == &["a", "b"]));
        assert_eq!(many.describe(), "Read a, b");
        let deep = FileCall::parse(
            READ_FILES,
            r#"{"paths":["/Users/someone/dev/some-project/README.md","/Users/someone/dev/some-project/Cargo.toml"]}"#,
        )
        .unwrap();
        assert_eq!(deep.describe(), "Read 2 files: README.md, Cargo.toml");
        let names: Vec<String> = (0..21).map(|i| format!("file{i}.rs")).collect();
        let too_many = json!({ "paths": names }).to_string();
        assert!(FileCall::parse(READ_FILES, &too_many).is_err());
        let long = json!({ "paths": &names[..12] }).to_string();
        let line = FileCall::parse(READ_FILES, &long).unwrap().describe();
        assert!(
            line.starts_with("Read 12 files: file0.rs, ") && line.ends_with(", …"),
            "{line}"
        );
        assert!(FileCall::parse(READ_FILES, r#"{"path":"a","bogus":1}"#).is_err());

        let list = FileCall::parse(LIST_DIR, r#"{"depth":99}"#).unwrap();
        assert_eq!(
            list,
            FileCall::List {
                path: None,
                depth: MAX_DEPTH
            }
        );

        let grep = FileCall::parse(GREP_FILES, r#"{"pattern":"x","limit":100000}"#).unwrap();
        assert!(matches!(
            grep,
            FileCall::Grep {
                limit: MAX_GREP_MATCHES,
                case_sensitive: false,
                ..
            }
        ));
        assert!(FileCall::parse(GREP_FILES, r#"{"pattern":""}"#).is_err());
    }

    #[test]
    fn reads_files_with_line_numbers() {
        let dir = temp_dir();
        let out = FileCall::parse(READ_FILES, r#"{"path":"README.md"}"#)
            .unwrap()
            .run(&dir);
        assert!(out.ok);
        assert_eq!(out.text, "1\tHello\n2\tworld\n3\tHELLO again\n");

        let part = FileCall::parse(READ_FILES, r#"{"path":"README.md","offset":2,"limit":1}"#)
            .unwrap()
            .run(&dir);
        assert!(part.text.starts_with("2\tworld\n"));
        assert!(part.text.contains("Use offset 3"));

        let binary = FileCall::parse(READ_FILES, r#"{"path":"blob.bin"}"#)
            .unwrap()
            .run(&dir);
        assert!(!binary.ok && binary.for_model().starts_with("Error:"));
        let both = FileCall::parse(
            READ_FILES,
            r#"{"paths":["README.md","nope.txt","src/nested/lib.rs"]}"#,
        )
        .unwrap()
        .run(&dir);
        assert!(both.ok);
        assert!(
            both.text.starts_with("==> README.md <==\n1\tHello\n"),
            "{}",
            both.text
        );
        assert!(
            both.text
                .contains("==> nope.txt <==\nError: Could not read")
        );
        assert!(
            both.text
                .contains("==> src/nested/lib.rs <==\n1\t// nothing here\n")
        );
        let none = FileCall::parse(READ_FILES, r#"{"paths":["nope.txt","gone.txt"]}"#)
            .unwrap()
            .run(&dir);
        assert!(!none.ok);

        let missing = FileCall::parse(READ_FILES, r#"{"path":"nope.txt"}"#)
            .unwrap()
            .run(&dir);
        assert!(!missing.ok);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn lists_directories() {
        let dir = temp_dir();
        let out = FileCall::parse(LIST_DIR, r#"{"depth":2}"#)
            .unwrap()
            .run(&dir);
        assert!(out.ok, "{}", out.text);
        assert!(
            out.text.contains("  src/\n    nested/\n    main.rs"),
            "{}",
            out.text
        );
        // Walks into src but not target.
        assert!(out.text.contains("  target/\n"));
        assert!(!out.text.contains("out.rs"));
        assert!(out.text.contains("README.md  (24 B)"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn greps_text_files() {
        let dir = temp_dir();
        let out = FileCall::parse(GREP_FILES, r#"{"pattern":"hello"}"#)
            .unwrap()
            .run(&dir);
        assert!(out.ok);
        let lines: Vec<&str> = out.text.lines().collect();
        assert_eq!(
            lines,
            [
                "README.md:1: Hello",
                "README.md:3: HELLO again",
                &format!(
                    "src{}main.rs:2: println!(\"hello\");",
                    std::path::MAIN_SEPARATOR
                ),
            ]
        );

        let exact = FileCall::parse(GREP_FILES, r#"{"pattern":"HELLO","case_sensitive":true}"#)
            .unwrap()
            .run(&dir);
        assert_eq!(exact.text, "README.md:3: HELLO again\n");

        let only_rs = FileCall::parse(GREP_FILES, r#"{"pattern":"hello","include":"*.rs"}"#)
            .unwrap()
            .run(&dir);
        assert_eq!(only_rs.text.lines().count(), 1);

        let none = FileCall::parse(GREP_FILES, r#"{"pattern":"zzz"}"#)
            .unwrap()
            .run(&dir);
        assert!(none.ok && none.text.starts_with("No matches"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn matches_globs() {
        assert!(glob_match("*.rs", "main.rs"));
        assert!(!glob_match("*.rs", "main.rsx"));
        assert!(glob_match("ma?n.*", "main.rs"));
        assert!(glob_match("*", "anything"));
        assert!(glob_match("*test*", "my_test_file.py"));
        assert!(!glob_match("a*b", "acd"));
    }
}
