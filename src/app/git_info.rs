//! Git details of the open chat's folder for the conversation info panel:
//! branch, uncommitted changes and the latest commit. Read off the UI thread
//! and cached, so drawing the panel never waits on git.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use eframe::egui;

/// How old the details may get before they are read again.
const STALE_AFTER: Duration = Duration::from_secs(5);

/// What git says about a folder.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GitInfo {
    /// The top folder of the repository.
    pub root: PathBuf,
    /// Where the folder sits inside the repository, like `src/app`; empty
    /// at the top.
    pub subdir: String,
    /// The checked-out branch; `None` on a detached HEAD.
    pub branch: Option<String>,
    /// The branch it tracks, like `origin/main`.
    pub upstream: Option<String>,
    /// The tracked branch was deleted on the remote.
    pub upstream_gone: bool,
    /// Commits not pushed yet.
    pub ahead: u32,
    /// Commits not pulled yet.
    pub behind: u32,
    pub changes: Changes,
    /// The latest commit; `None` before the first one.
    pub last_commit: Option<Commit>,
}

/// Uncommitted changes, counted by file.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Changes {
    /// Files with any change, each counted once.
    pub files: usize,
    pub staged: usize,
    pub unstaged: usize,
    pub untracked: usize,
    /// Files with merge conflicts.
    pub conflicted: usize,
}

/// One commit, as shown in a single line.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Commit {
    /// The abbreviated hash.
    pub sha: String,
    /// The first line of the message.
    pub subject: String,
}

/// Keeps `GitInfo` per folder, refreshed in the background.
pub struct GitWatcher {
    ctx: egui::Context,
    /// What each folder looked like when last read; `None` outside a repository.
    cache: HashMap<PathBuf, Cached>,
    /// The folder being read right now; one read at a time.
    running: Option<PathBuf>,
    tx: Sender<Read>,
    rx: Receiver<Read>,
}

struct Cached {
    info: Option<GitInfo>,
    at: Instant,
}

/// A finished read.
struct Read {
    dir: PathBuf,
    info: Option<GitInfo>,
}

impl GitWatcher {
    pub fn new(ctx: egui::Context) -> Self {
        let (tx, rx) = channel();
        Self {
            ctx,
            cache: HashMap::new(),
            running: None,
            tx,
            rx,
        }
    }

    /// The latest details for `dir`: `None` while unknown or when `dir` is
    /// not in a git repository. Starts a refresh when the folder changed or
    /// the details are stale.
    pub fn get(&mut self, dir: &Path) -> Option<&GitInfo> {
        while let Ok(read) = self.rx.try_recv() {
            if self.running.as_ref() == Some(&read.dir) {
                self.running = None;
            }
            let cached = Cached {
                info: read.info,
                at: Instant::now(),
            };
            self.cache.insert(read.dir, cached);
        }
        let age = self.cache.get(dir).map(|cached| cached.at.elapsed());
        match age {
            Some(age) if age < STALE_AFTER => {
                // Look again once it goes stale, if the panel is still shown.
                self.ctx.request_repaint_after(STALE_AFTER - age);
            }
            _ if self.running.is_none() => self.refresh(dir.to_owned()),
            // Another folder is being read; this one follows when it lands.
            _ => {}
        }
        self.cache.get(dir)?.info.as_ref()
    }

    /// Reads `dir` on a background thread and repaints when done.
    fn refresh(&mut self, dir: PathBuf) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        let thread_dir = dir.clone();
        let spawned = std::thread::Builder::new()
            .name("git-info".into())
            .spawn(move || {
                let info = read(&thread_dir);
                let _ = tx.send(Read {
                    dir: thread_dir,
                    info,
                });
                ctx.request_repaint();
            });
        if spawned.is_ok() {
            self.running = Some(dir);
        }
    }
}

/// Asks git about `dir`; `None` when it isn't a repository or git is missing.
fn read(dir: &Path) -> Option<GitInfo> {
    let location = git(dir, &["rev-parse", "--show-toplevel", "--show-prefix"])?;
    let mut lines = location.lines();
    let root = PathBuf::from(lines.next()?.trim());
    let subdir = lines
        .next()
        .unwrap_or("")
        .trim()
        .trim_end_matches('/')
        .to_owned();
    let status = parse_status(&git(dir, &["status", "--porcelain=v1", "--branch"])?);
    // Fails in a repository with no commits yet.
    let last_commit = git(dir, &["log", "-1", "--format=%h%x00%s"])
        .as_deref()
        .and_then(parse_commit);
    Some(GitInfo {
        root,
        subdir,
        branch: status.branch.name,
        upstream: status.branch.upstream,
        upstream_gone: status.branch.gone,
        ahead: status.branch.ahead,
        behind: status.branch.behind,
        changes: status.changes,
        last_commit,
    })
}

/// Runs `git -C dir <args>`; its output when it succeeds.
pub(super) fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(dir)
        .args(args)
        // Never take the index lock, so a commit in a terminal can't collide.
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // No console window flashing up.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let output = command.output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// What `git status --porcelain=v1 --branch` says.
#[derive(Debug, Default, PartialEq)]
struct Status {
    branch: BranchLine,
    changes: Changes,
}

/// The `## ...` line at the top of the status.
#[derive(Debug, Default, PartialEq)]
struct BranchLine {
    /// `None` on a detached HEAD.
    name: Option<String>,
    upstream: Option<String>,
    gone: bool,
    ahead: u32,
    behind: u32,
}

/// Reads the branch line and counts the file lines.
fn parse_status(out: &str) -> Status {
    let mut status = Status::default();
    for line in out.lines() {
        if let Some(branch) = line.strip_prefix("## ") {
            status.branch = parse_branch(branch);
            continue;
        }
        let Some(code) = line.get(..2) else {
            continue;
        };
        let changes = &mut status.changes;
        changes.files += 1;
        let (x, y) = (code.as_bytes()[0], code.as_bytes()[1]);
        if code == "??" {
            changes.untracked += 1;
        } else if is_conflict(code) {
            changes.conflicted += 1;
        } else {
            if x != b' ' {
                changes.staged += 1;
            }
            if y != b' ' {
                changes.unstaged += 1;
            }
        }
    }
    status
}

/// Status codes git uses for unmerged paths.
fn is_conflict(code: &str) -> bool {
    matches!(code, "DD" | "AU" | "UD" | "UA" | "DU" | "AA" | "UU")
}

/// Reads a branch line without its `## `, like
/// `main...origin/main [ahead 2, behind 1]` or `HEAD (no branch)`.
fn parse_branch(line: &str) -> BranchLine {
    let mut branch = BranchLine::default();
    if line.starts_with("HEAD (no branch)") {
        return branch;
    }
    // A repository with no commits yet; older git says "Initial commit on".
    let line = line
        .strip_prefix("No commits yet on ")
        .or_else(|| line.strip_prefix("Initial commit on "))
        .unwrap_or(line);
    let (refs, tracking) = match line.split_once(" [") {
        Some((refs, rest)) => (refs, rest.strip_suffix(']').unwrap_or(rest)),
        None => (line, ""),
    };
    match refs.split_once("...") {
        Some((name, upstream)) => {
            branch.name = Some(name.to_owned());
            branch.upstream = Some(upstream.to_owned());
        }
        None => branch.name = Some(refs.to_owned()),
    }
    for part in tracking.split(", ") {
        if part == "gone" {
            branch.gone = true;
        } else if let Some(n) = part.strip_prefix("ahead ") {
            branch.ahead = n.parse().unwrap_or(0);
        } else if let Some(n) = part.strip_prefix("behind ") {
            branch.behind = n.parse().unwrap_or(0);
        }
    }
    branch
}

/// Reads `git log -1 --format=%h%x00%s`.
fn parse_commit(out: &str) -> Option<Commit> {
    let line = out.trim_end_matches(['\r', '\n']);
    let (sha, subject) = line.split_once('\0')?;
    (!sha.is_empty()).then(|| Commit {
        sha: sha.to_owned(),
        subject: subject.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_without_upstream() {
        let branch = parse_branch("feature/x");
        assert_eq!(branch.name.as_deref(), Some("feature/x"));
        assert_eq!(branch.upstream, None);
        assert_eq!((branch.ahead, branch.behind, branch.gone), (0, 0, false));
    }

    #[test]
    fn branch_with_upstream_in_sync() {
        let branch = parse_branch("main...origin/main");
        assert_eq!(branch.name.as_deref(), Some("main"));
        assert_eq!(branch.upstream.as_deref(), Some("origin/main"));
        assert_eq!((branch.ahead, branch.behind), (0, 0));
    }

    #[test]
    fn branch_ahead_and_behind() {
        let branch = parse_branch("main...origin/main [ahead 2, behind 1]");
        assert_eq!(branch.upstream.as_deref(), Some("origin/main"));
        assert_eq!((branch.ahead, branch.behind), (2, 1));
        assert_eq!(parse_branch("main...origin/main [ahead 3]").ahead, 3);
        assert_eq!(parse_branch("main...origin/main [behind 4]").behind, 4);
    }

    #[test]
    fn branch_with_upstream_gone() {
        let branch = parse_branch("topic...origin/topic [gone]");
        assert_eq!(branch.name.as_deref(), Some("topic"));
        assert!(branch.gone);
    }

    #[test]
    fn detached_head_has_no_branch() {
        assert_eq!(parse_branch("HEAD (no branch)"), BranchLine::default());
    }

    #[test]
    fn branch_before_the_first_commit() {
        let branch = parse_branch("No commits yet on main");
        assert_eq!(branch.name.as_deref(), Some("main"));
        let branch = parse_branch("Initial commit on master");
        assert_eq!(branch.name.as_deref(), Some("master"));
    }

    #[test]
    fn counts_changes_by_kind() {
        let out = [
            "## main...origin/main [ahead 1]",
            "M  staged.rs",
            " M unstaged.rs",
            "MM both.rs",
            "R  old.rs -> new.rs",
            "?? new-file.txt",
            "?? new-dir/",
            "UU conflict.rs",
        ]
        .join("\n");
        let status = parse_status(&out);
        assert_eq!(status.branch.ahead, 1);
        assert_eq!(
            status.changes,
            Changes {
                files: 7,
                staged: 3,
                unstaged: 2,
                untracked: 2,
                conflicted: 1,
            }
        );
    }

    #[test]
    fn clean_tree_has_no_changes() {
        let status = parse_status("## main\n");
        assert_eq!(status.branch.name.as_deref(), Some("main"));
        assert_eq!(status.changes, Changes::default());
    }

    #[test]
    fn reads_the_latest_commit() {
        let commit = parse_commit("abc1234\0Fix the thing\n").unwrap();
        assert_eq!(commit.sha, "abc1234");
        assert_eq!(commit.subject, "Fix the thing");
        assert_eq!(parse_commit(""), None);
    }
}
