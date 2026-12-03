//! The `apply_patch` tool: edits files with Codex's patch format, which its
//! models are trained on.
//!
//! ```text
//! *** Begin Patch
//! *** Add File: hello.txt
//! +Hello world
//! *** Update File: src/app.py
//! *** Move to: src/main.py
//! @@ def greet():
//! -print("Hi")
//! +print("Hello, world!")
//! *** Delete File: obsolete.txt
//! *** End Patch
//! ```
//!
//! Changes are found by their context lines, not line numbers. Every change is
//! worked out before any file is written, so a patch that doesn't fit leaves
//! the files as they were.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::checkpoints::{FileChange, FileState};

pub const NAME: &str = "apply_patch";

const BEGIN: &str = "*** Begin Patch";
const END: &str = "*** End Patch";
const ADD: &str = "*** Add File: ";
const DELETE: &str = "*** Delete File: ";
const UPDATE: &str = "*** Update File: ";
const MOVE: &str = "*** Move to: ";
const END_OF_FILE: &str = "*** End of File";

/// The grammar the server holds the model's patch to (from Codex).
const GRAMMAR: &str = r#"start: begin_patch hunk+ end_patch
begin_patch: "*** Begin Patch" LF
end_patch: "*** End Patch" LF?

hunk: add_hunk | delete_hunk | update_hunk
add_hunk: "*** Add File: " filename LF add_line+
delete_hunk: "*** Delete File: " filename LF
update_hunk: "*** Update File: " filename LF change_move? change?

filename: /(.+)/
add_line: "+" /(.*)/ LF -> line

change_move: "*** Move to: " filename LF
change: (change_context | change_line)+ eof_line?
change_context: ("@@" | "@@ " /(.+)/) LF
change_line: ("+" | "-" | " ") /(.*)/ LF
eof_line: "*** End of File" LF

%import common.LF
"#;

const DESCRIPTION: &str = "Edits files with a patch. Use it to create, change, rename and \
delete files instead of shell commands. The patch looks like this:

*** Begin Patch
*** Add File: path/to/new.txt
+first line of the new file
*** Update File: path/to/existing.py
*** Move to: path/to/renamed.py
@@ def greet():
 context line
-old line
+new line
 context line
*** Delete File: path/to/old.txt
*** End Patch

Each file starts with an Add, Update or Delete header. Paths are relative to the default \
working directory. In an update, lines start with a space (unchanged context), - (removed) \
or + (added). Show about 3 lines of context around each change and no line numbers; add an \
@@ line naming the enclosing class or function when the context alone is ambiguous. New files \
need + before every line. The user may need to approve each patch before it is applied.";

/// The tool as a freeform (custom) tool: the model sends the raw patch.
pub fn freeform_spec() -> Value {
    json!({
        "type": "custom",
        "name": NAME,
        "description": format!("{DESCRIPTION}\n\nThis is a FREEFORM tool, so do not wrap the patch in JSON."),
        "format": { "type": "grammar", "syntax": "lark", "definition": GRAMMAR },
    })
}

/// The tool as a function tool, for models that don't take freeform tools.
pub fn function_spec() -> Value {
    json!({
        "type": "function",
        "name": NAME,
        "description": DESCRIPTION,
        "strict": false,
        "parameters": {
            "type": "object",
            "properties": {
                "input": { "type": "string", "description": "The entire patch." },
            },
            "required": ["input"],
            "additionalProperties": false,
        },
    })
}

/// The patch from a function call's JSON arguments (`{"input": "..."}`).
pub fn patch_from_arguments(arguments: &str) -> Result<String, String> {
    let value: Value = serde_json::from_str(arguments)
        .map_err(|e| format!("Invalid arguments for {NAME}: {e}"))?;
    value["input"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("Invalid arguments for {NAME}: missing `input`."))
}

/// A patch sent through the shell tool as `apply_patch <<'EOF' … EOF`, the way
/// Codex models sometimes call it. Returns the patch text.
pub fn patch_from_shell_command(cmd: &str) -> Option<String> {
    let rest = cmd.trim().strip_prefix(NAME)?;
    let rest = rest.trim_start().strip_prefix("<<")?.trim_start();
    let rest = rest.strip_prefix('-').unwrap_or(rest);
    let (first_line, body) = rest.split_once('\n')?;
    let delimiter = first_line.trim().trim_matches(['\'', '"']);
    if delimiter.is_empty() || delimiter.contains(char::is_whitespace) {
        return None;
    }
    let body = body.trim_end();
    let body = body.strip_suffix(delimiter)?;
    if !body.is_empty() && !body.ends_with('\n') {
        return None;
    }
    let patch = body.trim_end();
    patch
        .trim_start()
        .starts_with(BEGIN)
        .then(|| patch.to_owned())
}

#[derive(Debug, Clone, PartialEq)]
pub enum Hunk {
    Add {
        path: String,
        contents: String,
    },
    Delete {
        path: String,
    },
    Update {
        path: String,
        move_to: Option<String>,
        chunks: Vec<Chunk>,
    },
}

impl Hunk {
    fn path(&self) -> &str {
        match self {
            Hunk::Add { path, .. } | Hunk::Delete { path } | Hunk::Update { path, .. } => path,
        }
    }
}

/// One change inside an updated file.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Chunk {
    /// `@@` lines that narrow down where the change is, outermost first.
    pub context: Vec<String>,
    /// Lines the file has now: context and removed lines, in order.
    pub old_lines: Vec<String>,
    /// Lines it should have: context and added lines, in order.
    pub new_lines: Vec<String>,
    /// The change must be at the end of the file.
    pub end_of_file: bool,
}

/// Reads a patch into its file sections.
pub fn parse(patch: &str) -> Result<Vec<Hunk>, String> {
    let lines: Vec<&str> = patch
        .trim()
        .lines()
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    let (Some(first), Some(last)) = (lines.first(), lines.last()) else {
        return Err("The patch is empty.".into());
    };
    if first.trim() != BEGIN {
        return Err(format!("The first line of the patch must be '{BEGIN}'."));
    }
    if lines.len() < 2 || last.trim() != END {
        return Err(format!("The last line of the patch must be '{END}'."));
    }

    let body = &lines[1..lines.len() - 1];
    let mut hunks = Vec::new();
    let mut i = 0;
    while i < body.len() {
        let line = body[i].trim_end();
        let at = i + 2; // Line number in the patch, for errors.
        i += 1;
        if line.trim().is_empty() {
            continue;
        }
        if let Some(path) = line.strip_prefix(ADD) {
            let mut contents = String::new();
            while i < body.len() && !body[i].starts_with("***") {
                let added = body[i].strip_prefix('+').ok_or_else(|| {
                    format!(
                        "Line {}: every line of an added file must start with '+'.",
                        i + 2
                    )
                })?;
                contents.push_str(added);
                contents.push('\n');
                i += 1;
            }
            hunks.push(Hunk::Add {
                path: file_path(path, at)?,
                contents,
            });
        } else if let Some(path) = line.strip_prefix(DELETE) {
            hunks.push(Hunk::Delete {
                path: file_path(path, at)?,
            });
        } else if let Some(path) = line.strip_prefix(UPDATE) {
            let path = file_path(path, at)?;
            let mut move_to = None;
            if let Some(dest) = body.get(i).and_then(|l| l.trim_end().strip_prefix(MOVE)) {
                move_to = Some(file_path(dest, i + 2)?);
                i += 1;
            }
            let (chunks, next) = parse_chunks(body, i)?;
            i = next;
            if chunks.is_empty() && move_to.is_none() {
                return Err(format!(
                    "Line {at}: the update of '{path}' changes nothing."
                ));
            }
            hunks.push(Hunk::Update {
                path,
                move_to,
                chunks,
            });
        } else {
            return Err(format!(
                "Line {at}: expected '{ADD}', '{UPDATE}' or '{DELETE}', found '{line}'."
            ));
        }
    }
    if hunks.is_empty() {
        return Err("The patch has no files in it.".into());
    }
    Ok(hunks)
}

fn file_path(raw: &str, line: usize) -> Result<String, String> {
    let path = raw.trim();
    if path.is_empty() {
        return Err(format!("Line {line}: the file path is missing."));
    }
    Ok(path.to_owned())
}

/// Reads the changes of one updated file, from `start` up to the next file header.
fn parse_chunks(body: &[&str], start: usize) -> Result<(Vec<Chunk>, usize), String> {
    let mut chunks = Vec::new();
    let mut chunk = Chunk::default();
    let mut i = start;
    let has_lines = |c: &Chunk| !c.old_lines.is_empty() || !c.new_lines.is_empty();
    while i < body.len() {
        let line = body[i];
        if line.trim_end() == END_OF_FILE {
            chunk.end_of_file = true;
            i += 1;
            continue;
        }
        if line.starts_with("*** ") {
            break;
        }
        if let Some(rest) = line.trim_end().strip_prefix("@@") {
            if has_lines(&chunk) || chunk.end_of_file {
                chunks.push(std::mem::take(&mut chunk));
            }
            let context = rest.trim();
            if !context.is_empty() {
                chunk.context.push(context.to_owned());
            }
            i += 1;
            continue;
        }
        match line.chars().next() {
            Some('+') => chunk.new_lines.push(line[1..].to_owned()),
            Some('-') => chunk.old_lines.push(line[1..].to_owned()),
            Some(' ') => {
                chunk.old_lines.push(line[1..].to_owned());
                chunk.new_lines.push(line[1..].to_owned());
            }
            // A blank line is unchanged context that lost its leading space.
            None => {
                chunk.old_lines.push(String::new());
                chunk.new_lines.push(String::new());
            }
            Some(_) => {
                return Err(format!(
                    "Line {}: lines in an update must start with ' ', '-', '+' or '@@', found '{line}'.",
                    i + 2
                ));
            }
        }
        i += 1;
    }
    if has_lines(&chunk) {
        chunks.push(chunk);
    } else if !chunk.context.is_empty() {
        return Err(format!(
            "Line {}: an '@@' line must be followed by the lines it changes.",
            i + 1
        ));
    }
    Ok((chunks, i))
}

/// What applying a patch did, for the model and the chat.
#[derive(Debug, Clone, PartialEq)]
pub struct PatchOutput {
    pub success: bool,
    /// One line per file (`A path`, `M path`, `D path`), or the error.
    pub summary: String,
    /// Each file written or removed, with its contents before and after, for
    /// checkpoints. Also filled when writing failed partway.
    pub changes: Vec<FileChange>,
}

impl PatchOutput {
    pub fn for_model(&self) -> String {
        if self.success {
            format!("Success. Updated the following files:\n{}", self.summary)
        } else {
            format!("Error: {}", self.summary)
        }
    }
}

/// Applies a patch with paths relative to `dir`.
pub fn apply(patch: &str, dir: &Path) -> PatchOutput {
    let (result, changes) = match plan(patch, dir) {
        Ok(planned) => write(&planned),
        Err(error) => (Err(error), Vec::new()),
    };
    match result {
        Ok(summary) => PatchOutput {
            success: true,
            summary,
            changes,
        },
        Err(summary) => PatchOutput {
            success: false,
            summary,
            changes,
        },
    }
}

/// A file change worked out but not yet written.
enum Change {
    Write {
        path: PathBuf,
        contents: String,
        /// The file this replaces, removed after writing (a move).
        remove: Option<PathBuf>,
        line: String,
    },
    Delete {
        path: PathBuf,
        line: String,
    },
}

fn plan(patch: &str, dir: &Path) -> Result<Vec<Change>, String> {
    let resolve = |path: &str| -> PathBuf {
        let path = Path::new(path);
        if path.is_absolute() {
            path.to_owned()
        } else {
            dir.join(path)
        }
    };
    parse(patch)?
        .into_iter()
        .map(|hunk| {
            let shown = hunk.path().to_owned();
            Ok(match hunk {
                Hunk::Add { path, contents } => Change::Write {
                    path: resolve(&path),
                    contents,
                    remove: None,
                    line: format!("A {shown}"),
                },
                Hunk::Delete { path } => {
                    let path = resolve(&path);
                    if !path.is_file() {
                        return Err(format!("Cannot delete {shown}: no such file."));
                    }
                    Change::Delete {
                        path,
                        line: format!("D {shown}"),
                    }
                }
                Hunk::Update {
                    path,
                    move_to,
                    chunks,
                } => {
                    let source = resolve(&path);
                    let original = std::fs::read_to_string(&source)
                        .map_err(|e| format!("Cannot read {shown}: {e}"))?;
                    let contents = apply_chunks(&original, &chunks, &shown)?;
                    match move_to {
                        Some(dest) => Change::Write {
                            line: format!("M {dest}"),
                            path: resolve(&dest),
                            contents,
                            remove: Some(source),
                        },
                        None => Change::Write {
                            path: source,
                            contents,
                            remove: None,
                            line: format!("M {shown}"),
                        },
                    }
                }
            })
        })
        .collect()
}

/// Writes the planned changes in order. Returns the summary (or the first
/// error) and what each file looked like before and after, as far as it got.
fn write(changes: &[Change]) -> (Result<String, String>, Vec<FileChange>) {
    let mut lines = Vec::new();
    let mut recorded = Vec::new();
    for change in changes {
        if let Err(error) = write_one(change, &mut recorded) {
            return (Err(error), recorded);
        }
        lines.push(match change {
            Change::Write { line, .. } | Change::Delete { line, .. } => line.clone(),
        });
    }
    (Ok(lines.join("\n")), recorded)
}

/// Writes one change, adding each file it touched to `recorded`. A move
/// records its destination (with where it came from) before its source.
fn write_one(change: &Change, recorded: &mut Vec<FileChange>) -> Result<(), String> {
    match change {
        Change::Write {
            path,
            contents,
            remove,
            ..
        } => {
            let before = FileState::read(path);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("Cannot create {}: {e}", parent.display()))?;
            }
            std::fs::write(path, contents)
                .map_err(|e| format!("Cannot write {}: {e}", path.display()))?;
            let moved_from = remove.as_ref().filter(|old| *old != path);
            recorded.push(FileChange {
                path: path.clone(),
                before,
                after: FileState::of(contents.clone().into_bytes()),
                moved_from: moved_from.cloned(),
            });
            if let Some(old) = moved_from {
                let before = FileState::read(old);
                std::fs::remove_file(old)
                    .map_err(|e| format!("Cannot remove {}: {e}", old.display()))?;
                recorded.push(FileChange {
                    path: old.clone(),
                    before,
                    after: FileState::Missing,
                    moved_from: None,
                });
            }
        }
        Change::Delete { path, .. } => {
            let before = FileState::read(path);
            std::fs::remove_file(path)
                .map_err(|e| format!("Cannot delete {}: {e}", path.display()))?;
            recorded.push(FileChange {
                path: path.clone(),
                before,
                after: FileState::Missing,
                moved_from: None,
            });
        }
    }
    Ok(())
}

/// The file's new contents after its chunks are applied in order.
fn apply_chunks(original: &str, chunks: &[Chunk], shown: &str) -> Result<String, String> {
    let crlf = original.contains("\r\n");
    let text = if crlf {
        original.replace("\r\n", "\n")
    } else {
        original.to_owned()
    };
    let mut lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
    if lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }

    // (start, lines removed, lines inserted), found top to bottom.
    let mut replacements: Vec<(usize, usize, Vec<String>)> = Vec::new();
    let mut cursor = 0;
    for chunk in chunks {
        for context in &chunk.context {
            let found = seek(&lines, std::slice::from_ref(context), cursor, false)
                .ok_or_else(|| format!("Cannot find '{context}' in {shown}."))?;
            cursor = found + 1;
        }
        if chunk.old_lines.is_empty() {
            // Only additions: right after the `@@` context, or else at the end.
            let at = if chunk.context.is_empty() {
                lines.len()
            } else {
                cursor
            };
            replacements.push((at, 0, chunk.new_lines.clone()));
            continue;
        }
        let mut old = chunk.old_lines.as_slice();
        let mut new = chunk.new_lines.as_slice();
        let mut found = seek(&lines, old, cursor, chunk.end_of_file);
        // A trailing blank line in the patch often stands for the file's end.
        if found.is_none() && old.last().is_some_and(String::is_empty) {
            old = &old[..old.len() - 1];
            if new.last().is_some_and(String::is_empty) {
                new = &new[..new.len() - 1];
            }
            found = seek(&lines, old, cursor, chunk.end_of_file);
        }
        let start = found.ok_or_else(|| {
            format!(
                "Cannot find these lines in {shown}:\n{}",
                chunk.old_lines.join("\n")
            )
        })?;
        replacements.push((start, old.len(), new.to_vec()));
        cursor = start + old.len();
    }

    replacements.sort_by_key(|(start, _, _)| *start);
    for (start, removed, inserted) in replacements.into_iter().rev() {
        lines.splice(start..start + removed, inserted);
    }
    let mut result = lines.join("\n");
    result.push('\n');
    if crlf {
        result = result.replace('\n', "\r\n");
    }
    Ok(result)
}

/// Where `pattern` first appears in `lines` at or after `start`. Tries an exact
/// match first, then ever looser ones (trailing spaces, all surrounding spaces,
/// typographic punctuation), since models often get whitespace slightly wrong.
/// With `end_of_file`, the pattern must end the file.
fn seek(lines: &[String], pattern: &[String], start: usize, end_of_file: bool) -> Option<usize> {
    if pattern.is_empty() {
        return Some(start.min(lines.len()));
    }
    if pattern.len() > lines.len() {
        return None;
    }
    let last = lines.len() - pattern.len();
    let first = if end_of_file { last } else { start };
    if first > last {
        return None;
    }
    let passes: [fn(&str) -> String; 4] = [
        |s| s.to_owned(),
        |s| s.trim_end().to_owned(),
        |s| s.trim().to_owned(),
        |s| normalize_punctuation(s.trim()),
    ];
    passes.iter().find_map(|norm| {
        (first..=last).find(|&i| {
            pattern
                .iter()
                .zip(&lines[i..])
                .all(|(p, l)| norm(p) == norm(l))
        })
    })
}

fn normalize_punctuation(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\u{2010}'..='\u{2015}' | '\u{2212}' => '-',
            '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' => '\'',
            '\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{201F}' => '"',
            '\u{00A0}' | '\u{2002}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}' => ' ',
            c => c,
        })
        .collect()
}

/// The files a patch touches, one `A`/`M`/`D` line each, for showing before it runs.
pub fn summary(hunks: &[Hunk]) -> String {
    hunks
        .iter()
        .map(|hunk| match hunk {
            Hunk::Add { path, .. } => format!("A {path}"),
            Hunk::Delete { path } => format!("D {path}"),
            Hunk::Update {
                path,
                move_to: Some(dest),
                ..
            } => format!("M {path} → {dest}"),
            Hunk::Update { path, .. } => format!("M {path}"),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "agent-rs-patch-{name}-{}",
            crate::fs_util::random_hex(6)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parses_every_kind_of_section() {
        let patch = "*** Begin Patch
*** Add File: hello.txt
+Hello
+world
*** Update File: src/app.py
*** Move to: src/main.py
@@ def greet():
-print(\"Hi\")
+print(\"Hello\")
*** Delete File: old.txt
*** End Patch";
        let hunks = parse(patch).unwrap();
        assert_eq!(
            hunks,
            vec![
                Hunk::Add {
                    path: "hello.txt".into(),
                    contents: "Hello\nworld\n".into()
                },
                Hunk::Update {
                    path: "src/app.py".into(),
                    move_to: Some("src/main.py".into()),
                    chunks: vec![Chunk {
                        context: vec!["def greet():".into()],
                        old_lines: vec!["print(\"Hi\")".into()],
                        new_lines: vec!["print(\"Hello\")".into()],
                        end_of_file: false,
                    }],
                },
                Hunk::Delete {
                    path: "old.txt".into()
                },
            ]
        );
        assert_eq!(
            summary(&hunks),
            "A hello.txt\nM src/app.py → src/main.py\nD old.txt"
        );
    }

    #[test]
    fn rejects_malformed_patches() {
        assert!(parse("").is_err());
        assert!(parse("*** Update File: a\n-x\n*** End Patch").is_err());
        assert!(parse("*** Begin Patch\n*** Add File: a\n+x").is_err());
        assert!(parse("*** Begin Patch\n*** End Patch").is_err());
        assert!(parse("*** Begin Patch\n*** Add File: a\nx\n*** End Patch").is_err());
        assert!(parse("*** Begin Patch\n*** Frobnicate: a\n*** End Patch").is_err());
        assert!(parse("*** Begin Patch\n*** Update File: a\n*** End Patch").is_err());
    }

    #[test]
    fn updates_by_context() {
        let original = "fn a() {\n    1\n}\n\nfn b() {\n    1\n}\n";
        let chunks = vec![Chunk {
            context: vec!["fn b() {".into()],
            old_lines: vec!["    1".into(), "}".into()],
            new_lines: vec!["    2".into(), "}".into()],
            end_of_file: false,
        }];
        assert_eq!(
            apply_chunks(original, &chunks, "f").unwrap(),
            "fn a() {\n    1\n}\n\nfn b() {\n    2\n}\n"
        );
    }

    #[test]
    fn tolerates_whitespace_and_punctuation_drift() {
        let original = "say(“hi”)   \nend\n";
        let chunks = vec![Chunk {
            old_lines: vec!["say(\"hi\")".into()],
            new_lines: vec!["say(\"bye\")".into()],
            ..Chunk::default()
        }];
        assert_eq!(
            apply_chunks(original, &chunks, "f").unwrap(),
            "say(\"bye\")\nend\n"
        );
    }

    #[test]
    fn keeps_crlf_line_endings() {
        let chunks = vec![Chunk {
            old_lines: vec!["b".into()],
            new_lines: vec!["B".into()],
            ..Chunk::default()
        }];
        assert_eq!(
            apply_chunks("a\r\nb\r\n", &chunks, "f").unwrap(),
            "a\r\nB\r\n"
        );
    }

    #[test]
    fn end_of_file_matches_the_last_occurrence() {
        let chunks = vec![Chunk {
            old_lines: vec!["x".into()],
            new_lines: vec!["y".into()],
            end_of_file: true,
            ..Chunk::default()
        }];
        assert_eq!(apply_chunks("x\nx\n", &chunks, "f").unwrap(), "x\ny\n");
    }

    #[test]
    fn missing_lines_fail_without_writing() {
        let dir = temp_dir("fail");
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        let out = apply(
            "*** Begin Patch
*** Add File: new.txt
+hi
*** Update File: a.txt
-two
+three
*** End Patch",
            &dir,
        );
        assert!(!out.success);
        assert!(out.for_model().contains("Cannot find these lines in a.txt"));
        assert!(!dir.join("new.txt").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn applies_patches_to_disk() {
        let dir = temp_dir("apply");
        std::fs::write(dir.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        std::fs::write(dir.join("gone.txt"), "bye\n").unwrap();
        let out = apply(
            "*** Begin Patch
*** Add File: nested/new.txt
+hi
*** Update File: a.txt
*** Move to: b.txt
@@
 one
-two
+2
 three
*** Delete File: gone.txt
*** End Patch",
            &dir,
        );
        assert!(out.success, "{}", out.summary);
        assert_eq!(
            out.for_model(),
            "Success. Updated the following files:\nA nested/new.txt\nM b.txt\nD gone.txt"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("nested/new.txt")).unwrap(),
            "hi\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("b.txt")).unwrap(),
            "one\n2\nthree\n"
        );
        assert!(!dir.join("a.txt").exists() && !dir.join("gone.txt").exists());

        // Each file it touched, as it was before and after, for undo.
        let text = |s: &str| FileState::Contents(s.as_bytes().to_vec());
        let seen: Vec<(PathBuf, FileState, FileState, Option<PathBuf>)> = out
            .changes
            .into_iter()
            .map(|c| (c.path, c.before, c.after, c.moved_from))
            .collect();
        assert_eq!(
            seen,
            vec![
                (
                    dir.join("nested/new.txt"),
                    FileState::Missing,
                    text("hi\n"),
                    None
                ),
                (
                    dir.join("b.txt"),
                    FileState::Missing,
                    text("one\n2\nthree\n"),
                    Some(dir.join("a.txt"))
                ),
                (
                    dir.join("a.txt"),
                    text("one\ntwo\nthree\n"),
                    FileState::Missing,
                    None
                ),
                (
                    dir.join("gone.txt"),
                    text("bye\n"),
                    FileState::Missing,
                    None
                ),
            ]
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn reads_patches_sent_through_the_shell() {
        let cmd = "apply_patch <<'EOF'\n*** Begin Patch\n*** Delete File: a\n*** End Patch\nEOF\n";
        assert_eq!(
            patch_from_shell_command(cmd).as_deref(),
            Some("*** Begin Patch\n*** Delete File: a\n*** End Patch")
        );
        assert!(patch_from_shell_command("apply_patch").is_none());
        assert!(patch_from_shell_command("echo apply_patch <<EOF\nx\nEOF").is_none());
        assert!(patch_from_shell_command("apply_patch <<EOF\n*** Begin Patch\n").is_none());
    }

    #[test]
    fn reads_function_arguments() {
        assert_eq!(patch_from_arguments(r#"{"input":"p"}"#).unwrap(), "p");
        assert!(patch_from_arguments("{}").is_err());
    }
}
