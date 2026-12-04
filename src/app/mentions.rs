//! `@` mentions in the app: the chat folder's files for the composer's `@`
//! menu, listed off the UI thread and cached per folder, and the mentioned
//! files attached when a message is sent.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use eframe::egui;

use super::AgentApp;
use super::git_info::git;
use crate::attachment::Attachment;
use crate::mentions;

/// How old a folder's list may get before the open menu lists it again.
const STALE_AFTER: Duration = Duration::from_secs(5);
/// Most paths listed for one folder.
const MAX_PATHS: usize = 20_000;
/// How deep the walk goes in folders that aren't git repositories.
const MAX_DEPTH: usize = 12;
/// Folders the walk skips: dependencies and build output.
const SKIPPED_DIRS: &[&str] = &[
    "node_modules",
    "target",
    "dist",
    "build",
    "__pycache__",
    "venv",
    "Pods",
    "DerivedData",
];

/// The files and folders of each chat folder, for the `@` menu.
pub struct FileIndex {
    ctx: egui::Context,
    cache: HashMap<PathBuf, Listed>,
    /// The folder being listed right now; one listing at a time.
    running: Option<PathBuf>,
    tx: Sender<Listing>,
    rx: Receiver<Listing>,
}

struct Listed {
    paths: Vec<String>,
    at: Instant,
}

/// A finished listing.
struct Listing {
    dir: PathBuf,
    paths: Vec<String>,
}

impl FileIndex {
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

    /// The paths last listed for `dir`, relative to it, folders ending with
    /// `/`; empty until the first listing lands. With `refresh`, lists the
    /// folder again when it is missing or stale.
    pub fn paths(&mut self, dir: &Path, refresh: bool) -> &[String] {
        while let Ok(listing) = self.rx.try_recv() {
            if self.running.as_ref() == Some(&listing.dir) {
                self.running = None;
            }
            let listed = Listed {
                paths: listing.paths,
                at: Instant::now(),
            };
            self.cache.insert(listing.dir, listed);
        }
        let stale = self
            .cache
            .get(dir)
            .is_none_or(|listed| listed.at.elapsed() >= STALE_AFTER);
        if refresh && stale && self.running.is_none() {
            self.refresh(dir.to_owned());
        }
        self.cache.get(dir).map_or(&[], |listed| &listed.paths)
    }

    /// Lists `dir` on a background thread and repaints when done.
    fn refresh(&mut self, dir: PathBuf) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        let thread_dir = dir.clone();
        let spawned = std::thread::Builder::new()
            .name("file-index".into())
            .spawn(move || {
                let paths = list(&thread_dir);
                let _ = tx.send(Listing {
                    dir: thread_dir,
                    paths,
                });
                ctx.request_repaint();
            });
        if spawned.is_ok() {
            self.running = Some(dir);
        }
    }
}

/// The files and folders in `dir`: what git tracks or would track in a
/// repository, otherwise a capped walk. Paths that can't be mentioned, those
/// with whitespace, are left out.
fn list(dir: &Path) -> Vec<String> {
    let args = [
        "ls-files",
        "-z",
        "--cached",
        "--others",
        "--exclude-standard",
    ];
    match git(dir, &args) {
        Some(out) => with_folders(out.split('\0').filter(|p| !p.is_empty())),
        None => walk(dir),
    }
}

/// `files` plus the folders they sit in, sorted, without repeats, capped.
fn with_folders<'a>(files: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut paths = BTreeSet::new();
    for file in files.filter(|file| mentions::mentionable(file)) {
        if paths.len() >= MAX_PATHS {
            break;
        }
        for (i, _) in file.match_indices('/') {
            paths.insert(file[..=i].to_owned());
        }
        paths.insert(file.to_owned());
    }
    paths.into_iter().take(MAX_PATHS).collect()
}

/// Walks `root` breadth first, so shallow paths come before the cap does.
/// Skips names with whitespace, hidden folders, dependency and build
/// folders, and doesn't follow symlinks.
fn walk(root: &Path) -> Vec<String> {
    let mut paths = Vec::new();
    let mut queue = VecDeque::from([(root.to_owned(), String::new(), 0)]);
    while let Some((dir, prefix, depth)) = queue.pop_front() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            if paths.len() >= MAX_PATHS {
                return paths;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if !mentions::mentionable(&name) {
                continue;
            }
            let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
            if !is_dir {
                paths.push(format!("{prefix}{name}"));
                continue;
            }
            if name.starts_with('.') || SKIPPED_DIRS.contains(&name.as_str()) {
                continue;
            }
            let path = format!("{prefix}{name}/");
            if depth + 1 < MAX_DEPTH {
                queue.push_back((entry.path(), path.clone(), depth + 1));
            }
            paths.push(path);
        }
    }
    paths
}

impl AgentApp {
    /// Attaches the files `text` mentions with `@path` in the open chat's
    /// folder. Says in the sidebar notice which ones couldn't be read.
    pub(super) fn attach_mentioned_files(
        &mut self,
        text: &str,
        mut attachments: Vec<Attachment>,
    ) -> Vec<Attachment> {
        let errors = mentions::attach(&self.current_workdir(), text, &mut attachments);
        if !errors.is_empty() {
            self.notice = Some(errors.join("\n"));
        }
        attachments
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_files_bring_their_folders() {
        let files = [
            "src/app/mod.rs",
            "README.md",
            "src/main.rs",
            // Paths with whitespace can't be mentioned, so they're left out.
            "my notes.md",
            "old docs/a.md",
        ];
        assert_eq!(
            with_folders(files.into_iter()),
            [
                "README.md",
                "src/",
                "src/app/",
                "src/app/mod.rs",
                "src/main.rs"
            ]
        );
    }

    #[test]
    fn walks_without_hidden_or_build_folders() {
        let root = std::env::temp_dir().join(format!(
            "agent-rs-file-index-{}",
            crate::fs_util::random_hex(8)
        ));
        for dir in ["src/app", ".git", "node_modules/x", "target", "my dir"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        for file in [
            "src/app/mod.rs",
            "src/main.rs",
            ".env",
            "node_modules/x/a.js",
            "my dir/a.rs",
            "src/my file.rs",
        ] {
            std::fs::write(root.join(file), "").unwrap();
        }
        assert_eq!(
            walk(&root),
            [".env", "src/", "src/app/", "src/main.rs", "src/app/mod.rs"]
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
