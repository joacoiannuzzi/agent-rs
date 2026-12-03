//! A small line diff (Myers' algorithm) grouped into unified-diff hunks, and
//! the per-file diffs the review dialog shows.

use std::path::{Path, PathBuf};

use super::FileState;

/// Lines of unchanged context kept around each change.
pub const CONTEXT: usize = 3;

/// Past this many differences the diff stops looking for the shortest one
/// and shows the rest as removed then added.
const MAX_EDITS: usize = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    Context,
    Removed,
    Added,
}

/// One line of a hunk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub kind: LineKind,
    /// Line number in the old file (1-based), for context and removed lines.
    pub old: Option<usize>,
    /// Line number in the new file, for context and added lines.
    pub new: Option<usize>,
    /// The text, without its line break.
    pub text: String,
    /// The line ended with a line break (only the last line may not).
    pub newline: bool,
}

/// A run of changes with the unchanged lines around them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hunk {
    pub old_start: usize,
    pub old_count: usize,
    pub new_start: usize,
    pub new_count: usize,
    pub lines: Vec<Line>,
}

/// The hunks that turn `old` into `new`, with `context` unchanged lines
/// around each change. Empty when they are the same.
pub fn hunks(old: &str, new: &str, context: usize) -> Vec<Hunk> {
    let a = split_lines(old);
    let b = split_lines(new);
    let ops = diff(&a, &b);

    // Every line, with how many old and new lines come before it.
    let mut all: Vec<(Line, usize, usize)> = Vec::with_capacity(ops.len());
    let (mut i, mut j) = (0, 0);
    for op in ops {
        let (kind, piece) = match op {
            Op::Equal => (LineKind::Context, a[i]),
            Op::Delete => (LineKind::Removed, a[i]),
            Op::Insert => (LineKind::Added, b[j]),
        };
        let line = Line {
            kind,
            old: (kind != LineKind::Added).then_some(i + 1),
            new: (kind != LineKind::Removed).then_some(j + 1),
            text: piece
                .strip_suffix('\n')
                .map(|t| t.strip_suffix('\r').unwrap_or(t))
                .unwrap_or(piece)
                .to_owned(),
            newline: piece.ends_with('\n'),
        };
        all.push((line, i, j));
        match op {
            Op::Equal => (i, j) = (i + 1, j + 1),
            Op::Delete => i += 1,
            Op::Insert => j += 1,
        }
    }

    // Ranges of `all` to show: each change widened by the context, merged
    // when they touch.
    let mut groups: Vec<(usize, usize)> = Vec::new();
    for (at, (line, ..)) in all.iter().enumerate() {
        if line.kind == LineKind::Context {
            continue;
        }
        let lo = at.saturating_sub(context);
        let hi = (at + context).min(all.len() - 1);
        match groups.last_mut() {
            Some((_, end)) if lo <= *end + 1 => *end = hi.max(*end),
            _ => groups.push((lo, hi)),
        }
    }

    groups
        .into_iter()
        .map(|(lo, hi)| {
            let lines: Vec<Line> = all[lo..=hi].iter().map(|(l, ..)| l.clone()).collect();
            let (_, old_before, new_before) = all[lo];
            let old_count = lines.iter().filter(|l| l.kind != LineKind::Added).count();
            let new_count = lines.iter().filter(|l| l.kind != LineKind::Removed).count();
            Hunk {
                // An empty side starts at the line before, as `diff -u` does.
                old_start: old_before + usize::from(old_count > 0),
                old_count,
                new_start: new_before + usize::from(new_count > 0),
                new_count,
                lines,
            }
        })
        .collect()
}

/// Lines with their line breaks, so a missing last line break shows as a change.
fn split_lines(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Equal,
    Delete,
    Insert,
}

/// The edit script from `a` to `b`: shared start and end first, then Myers'
/// shortest edit script for the middle.
fn diff<T: PartialEq>(a: &[T], b: &[T]) -> Vec<Op> {
    let prefix = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let suffix = a[prefix..]
        .iter()
        .rev()
        .zip(b[prefix..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let mut ops = vec![Op::Equal; prefix];
    ops.extend(myers(
        &a[prefix..a.len() - suffix],
        &b[prefix..b.len() - suffix],
    ));
    ops.extend(std::iter::repeat_n(Op::Equal, suffix));
    ops
}

/// Myers' O((N+M)·D) algorithm, keeping each step's frontier to walk back.
fn myers<T: PartialEq>(a: &[T], b: &[T]) -> Vec<Op> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    let max = (n + m) as usize;
    let offset = max as isize;
    // v[k + offset]: the furthest x reached on diagonal k.
    let mut v = vec![0isize; 2 * max + 2];
    // trace[d]: v over diagonals -d..=d before step d.
    let mut trace: Vec<Vec<isize>> = Vec::new();
    for d in 0..=max.min(MAX_EDITS) as isize {
        trace.push(v[(offset - d) as usize..=(offset + d) as usize].to_vec());
        for k in (-d..=d).step_by(2) {
            let at = |k: isize| (k + offset) as usize;
            let mut x = if k == -d || (k != d && v[at(k - 1)] < v[at(k + 1)]) {
                v[at(k + 1)]
            } else {
                v[at(k - 1)] + 1
            };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[at(k)] = x;
            if x >= n && y >= m {
                return backtrack(&trace, n, m);
            }
        }
    }
    // Too different to be worth the search: replace it all.
    let mut ops = vec![Op::Delete; a.len()];
    ops.extend(std::iter::repeat_n(Op::Insert, b.len()));
    ops
}

/// Walks the frontiers back from the end to recover the edit script.
fn backtrack(trace: &[Vec<isize>], n: isize, m: isize) -> Vec<Op> {
    let (mut x, mut y) = (n, m);
    let mut ops = Vec::new();
    for (d, v) in trace.iter().enumerate().rev() {
        let d = d as isize;
        if d == 0 {
            ops.extend(std::iter::repeat_n(Op::Equal, x as usize));
            break;
        }
        let get = |k: isize| v[(k + d) as usize];
        let k = x - y;
        let prev_k = if k == -d || (k != d && get(k - 1) < get(k + 1)) {
            k + 1
        } else {
            k - 1
        };
        let prev_x = get(prev_k);
        let prev_y = prev_x - prev_k;
        while x > prev_x && y > prev_y {
            ops.push(Op::Equal);
            x -= 1;
            y -= 1;
        }
        ops.push(if x == prev_x { Op::Insert } else { Op::Delete });
        (x, y) = (prev_x, prev_y);
    }
    ops.reverse();
    ops
}

// ---------------------------------------------------------------------------
// File diffs

/// What happened to a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileStatus {
    Added,
    Deleted,
    Modified,
    Moved,
}

/// What the dialog shows for a file.
#[derive(Clone, Debug, PartialEq)]
pub enum Body {
    Hunks {
        hunks: Vec<Hunk>,
        /// Lines in the old and new file, to count unchanged lines after the last hunk.
        old_lines: usize,
        new_lines: usize,
    },
    /// The contents are the same (a move without changes, or changed back).
    Unchanged,
    Binary,
    /// No copy was kept, or it couldn't be read; why.
    Unavailable(String),
}

/// One file's change, ready to show.
#[derive(Clone, Debug, PartialEq)]
pub struct FileDiff {
    pub path: PathBuf,
    pub moved_from: Option<PathBuf>,
    pub status: FileStatus,
    pub body: Body,
    pub added: usize,
    pub removed: usize,
    /// The change was reverted since.
    pub reverted: bool,
}

impl FileDiff {
    /// The diff between two states of a file.
    pub fn new(
        path: PathBuf,
        moved_from: Option<PathBuf>,
        before: &FileState,
        after: &FileState,
    ) -> Self {
        let status = match (before, after) {
            (_, FileState::Missing) => FileStatus::Deleted,
            _ if moved_from.is_some() => FileStatus::Moved,
            (FileState::Missing, _) => FileStatus::Added,
            _ => FileStatus::Modified,
        };
        let body = match (text_of(before), text_of(after)) {
            (Err(why), _) | (_, Err(why)) => why,
            (Ok(old), Ok(new)) => {
                let hunks = hunks(old, new, CONTEXT);
                if hunks.is_empty() {
                    Body::Unchanged
                } else {
                    Body::Hunks {
                        hunks,
                        old_lines: split_lines(old).len(),
                        new_lines: split_lines(new).len(),
                    }
                }
            }
        };
        let count = |kind| match &body {
            Body::Hunks { hunks, .. } => hunks
                .iter()
                .flat_map(|h| &h.lines)
                .filter(|l| l.kind == kind)
                .count(),
            _ => 0,
        };
        FileDiff {
            added: count(LineKind::Added),
            removed: count(LineKind::Removed),
            path,
            moved_from,
            status,
            body,
            reverted: false,
        }
    }

    /// The change as a unified diff (`--- a/…`, `+++ b/…`, `@@` hunks), with
    /// paths shown relative to `base` when they are inside it.
    pub fn unified(&self, base: &Path) -> String {
        let shown = |path: &Path| shown_path(path, base);
        let old_name = match (self.status, &self.moved_from) {
            (FileStatus::Added, _) => "/dev/null".to_owned(),
            (_, Some(from)) => format!("a/{}", shown(from)),
            _ => format!("a/{}", shown(&self.path)),
        };
        let new_name = match self.status {
            FileStatus::Deleted => "/dev/null".to_owned(),
            _ => format!("b/{}", shown(&self.path)),
        };
        let mut out = format!("--- {old_name}\n+++ {new_name}\n");
        match &self.body {
            Body::Hunks { hunks, .. } => {
                for hunk in hunks {
                    out.push_str(&format!(
                        "@@ -{} +{} @@\n",
                        range(hunk.old_start, hunk.old_count),
                        range(hunk.new_start, hunk.new_count)
                    ));
                    for line in &hunk.lines {
                        let sign = match line.kind {
                            LineKind::Context => ' ',
                            LineKind::Removed => '-',
                            LineKind::Added => '+',
                        };
                        out.push(sign);
                        out.push_str(&line.text);
                        out.push('\n');
                        if !line.newline {
                            out.push_str("\\ No newline at end of file\n");
                        }
                    }
                }
            }
            Body::Unchanged => {}
            Body::Binary => out.push_str("Binary file not shown\n"),
            Body::Unavailable(why) => out.push_str(&format!("Not shown: {why}\n")),
        }
        out
    }
}

/// `start,count`, or just `start` for one line, as `diff -u` writes ranges.
fn range(start: usize, count: usize) -> String {
    if count == 1 {
        start.to_string()
    } else {
        format!("{start},{count}")
    }
}

/// `path` relative to `base` when inside it, else as is.
pub fn shown_path(path: &Path, base: &Path) -> String {
    path.strip_prefix(base)
        .unwrap_or(path)
        .display()
        .to_string()
}

/// A state's text: empty for a missing file; the reason it can't be shown otherwise.
fn text_of(state: &FileState) -> Result<&str, Body> {
    match state {
        FileState::Missing => Ok(""),
        FileState::Skipped(reason) => Err(Body::Unavailable(format!("no copy was kept: {reason}"))),
        FileState::Contents(bytes) if bytes.contains(&0) => Err(Body::Binary),
        FileState::Contents(bytes) => std::str::from_utf8(bytes).map_err(|_| Body::Binary),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(lines: &[&str]) -> String {
        lines.iter().map(|l| format!("{l}\n")).collect()
    }

    fn contents(text: &str) -> FileState {
        FileState::Contents(text.as_bytes().to_vec())
    }

    /// Applies an edit script, to check it turns `a` into `b`.
    fn replay<'a>(a: &[&'a str], b: &[&'a str], ops: &[Op]) -> Vec<&'a str> {
        let (mut i, mut j, mut out) = (0, 0, Vec::new());
        for op in ops {
            match op {
                Op::Equal => {
                    assert_eq!(a[i], b[j]);
                    out.push(a[i]);
                    i += 1;
                    j += 1;
                }
                Op::Delete => i += 1,
                Op::Insert => {
                    out.push(b[j]);
                    j += 1;
                }
            }
        }
        assert_eq!((i, j), (a.len(), b.len()));
        out
    }

    #[test]
    fn finds_a_shortest_edit_script() {
        let a: Vec<&str> = "ABCABBA".split("").filter(|s| !s.is_empty()).collect();
        let b: Vec<&str> = "CBABAC".split("").filter(|s| !s.is_empty()).collect();
        let ops = diff(&a, &b);
        assert_eq!(replay(&a, &b, &ops), b);
        let edits = ops.iter().filter(|op| **op != Op::Equal).count();
        assert_eq!(edits, 5, "the classic example takes 5 edits");
        assert!(diff::<&str>(&[], &[]).is_empty());
        assert_eq!(diff(&["x"], &[]), [Op::Delete]);
        assert_eq!(diff(&[], &["x"]), [Op::Insert]);
    }

    #[test]
    fn very_different_inputs_still_diff_correctly() {
        let a: Vec<String> = (0..1500).map(|i| format!("a{i}")).collect();
        let b: Vec<String> = (0..1500).map(|i| format!("b{i}")).collect();
        let ops = diff(&a, &b);
        assert_eq!(ops.iter().filter(|op| **op == Op::Delete).count(), 1500);
        assert_eq!(ops.iter().filter(|op| **op == Op::Insert).count(), 1500);
    }

    #[test]
    fn groups_changes_into_hunks_with_context() {
        let old: Vec<String> = (1..=20).map(|i| format!("line {i}")).collect();
        let mut new = old.clone();
        new[1] = "changed 2".into();
        new[17] = "changed 18".into();
        new.insert(3, "inserted".into());
        let old_refs: Vec<&str> = old.iter().map(String::as_str).collect();
        let new_refs: Vec<&str> = new.iter().map(String::as_str).collect();
        let hunks = hunks(&text(&old_refs), &text(&new_refs), 3);
        assert_eq!(hunks.len(), 2, "far apart changes make separate hunks");
        assert_eq!(
            (
                hunks[0].old_start,
                hunks[0].old_count,
                hunks[0].new_start,
                hunks[0].new_count
            ),
            (1, 6, 1, 7)
        );
        assert_eq!(
            (
                hunks[1].old_start,
                hunks[1].old_count,
                hunks[1].new_start,
                hunks[1].new_count
            ),
            (15, 6, 16, 6)
        );
        let removed = &hunks[0].lines[1];
        assert_eq!(
            (
                removed.kind,
                removed.old,
                removed.new,
                removed.text.as_str()
            ),
            (LineKind::Removed, Some(2), None, "line 2")
        );
    }

    #[test]
    fn writes_a_unified_diff() {
        let base = Path::new("/p");
        let diff = FileDiff::new(
            "/p/src/a.txt".into(),
            None,
            &contents("one\ntwo\nthree\n"),
            &contents("one\n2\nthree\nfour"),
        );
        assert_eq!(
            (diff.status, diff.added, diff.removed),
            (FileStatus::Modified, 2, 1)
        );
        assert_eq!(
            diff.unified(base),
            "--- a/src/a.txt\n+++ b/src/a.txt\n@@ -1,3 +1,4 @@\n one\n-two\n+2\n three\n+four\n\
             \\ No newline at end of file\n"
        );

        let added = FileDiff::new(
            "/p/new.txt".into(),
            None,
            &FileState::Missing,
            &contents("hi\n"),
        );
        assert_eq!(added.status, FileStatus::Added);
        assert_eq!(
            added.unified(base),
            "--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1 @@\n+hi\n"
        );

        let deleted = FileDiff::new(
            "/p/old.txt".into(),
            None,
            &contents("a\nb\n"),
            &FileState::Missing,
        );
        assert_eq!(deleted.status, FileStatus::Deleted);
        assert_eq!(
            deleted.unified(base),
            "--- a/old.txt\n+++ /dev/null\n@@ -1,2 +0,0 @@\n-a\n-b\n"
        );

        let moved = FileDiff::new(
            "/p/b.txt".into(),
            Some("/p/a.txt".into()),
            &contents("same\n"),
            &contents("same\n"),
        );
        assert_eq!(
            (moved.status, &moved.body),
            (FileStatus::Moved, &Body::Unchanged)
        );
        assert_eq!(moved.unified(base), "--- a/a.txt\n+++ b/b.txt\n");
    }

    #[test]
    fn binary_and_missing_copies_are_not_shown() {
        let binary = FileDiff::new(
            "/p/x.bin".into(),
            None,
            &FileState::Contents(vec![0, 1, 2]),
            &FileState::Missing,
        );
        assert_eq!(binary.body, Body::Binary);
        let skipped = FileDiff::new(
            "/p/big".into(),
            None,
            &FileState::Skipped("too large".into()),
            &contents("x"),
        );
        assert!(matches!(skipped.body, Body::Unavailable(_)));
    }
}
