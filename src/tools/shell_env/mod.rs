//! Shell snapshots: the environment, functions and options the user's
//! interactive shell sets up in its startup files, captured once per run so
//! commands and MCP servers get them without reading those files each time.
//!
//! A login shell (`$SHELL -lc`) skips ~/.zshrc and ~/.bashrc, where nvm,
//! pyenv, asdf and the like usually add to PATH, and an app opened from the
//! Finder starts with a bare environment. So the user's shell runs once as an
//! interactive login shell (`-lic`) and writes what it ended up with to files;
//! those become a script each command sources (`$SHELL -c '. snapshot; …'`).
//! Only zsh and bash are captured; other shells, or a capture that fails, run
//! commands in a login shell as before.
//!
//! Aliases are left out, and any the shell defines itself are removed: they
//! are meant for typing, and would quietly change the agent's commands
//! (`rm='rm -i'` keeps the file when nothing answers the prompt, yet exits 0;
//! `cat=bat` and `ls=eza` change the output).

mod capture;

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::OnceCell;

/// How long the shell may take to read its startup files before it is
/// stopped and commands fall back to a login shell.
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(10);
/// Holds a variable the caller set for one command while the snapshot loads.
const KEEP_PREFIX: &str = "__agent_rs_keep_";

/// The shells a snapshot can be taken of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    Zsh,
    Bash,
}

impl ShellKind {
    /// The kind of the shell at `path`, if snapshots support it.
    pub fn of(path: &str) -> Option<Self> {
        let name = path.rsplit('/').next().unwrap_or(path);
        match name {
            "zsh" => Some(Self::Zsh),
            "bash" => Some(Self::Bash),
            _ => None,
        }
    }

    /// The startup file most PATH changes live in, for telling the user.
    pub fn rc_file(self) -> &'static str {
        match self {
            Self::Zsh => "~/.zshrc",
            Self::Bash => "~/.bashrc",
        }
    }
}

/// A captured snapshot: a script that recreates the shell's setup.
pub struct Snapshot {
    /// The script; private to the user, since variables may hold secrets.
    pub path: PathBuf,
    /// The shell it was taken of, which also runs the commands.
    pub shell: String,
    pub kind: ShellKind,
    /// The environment variables it exports, by name. Values may be secrets,
    /// so `Debug` shows only the names.
    vars: BTreeMap<String, String>,
    pub functions: usize,
    /// Functions were left out to keep the snapshot under its size limit.
    pub dropped_functions: bool,
}

impl fmt::Debug for Snapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Snapshot")
            .field("path", &self.path)
            .field("shell", &self.shell)
            .field("kind", &self.kind)
            .field("vars", &self.vars.keys().collect::<Vec<_>>())
            .field("functions", &self.functions)
            .field("dropped_functions", &self.dropped_functions)
            .finish()
    }
}

impl Snapshot {
    /// The value the snapshot exports for variable `name`, which is what a
    /// command or MCP server started with it sees (unless the caller sets
    /// that variable itself).
    pub fn var(&self, name: &str) -> Option<&str> {
        self.vars.get(name).map(String::as_str)
    }

    /// How many environment variables it exports.
    pub fn var_count(&self) -> usize {
        self.vars.len()
    }

    /// A `-c` script that loads the snapshot, then runs `body`. Variables
    /// named in `keep`, which the caller sets for this command, keep the
    /// caller's values over the snapshot's. Commands only run through a
    /// snapshot on Unix.
    #[cfg_attr(not(unix), allow(dead_code))]
    pub fn script(&self, keep: &[&str], body: &str) -> String {
        let keep: Vec<&str> = keep
            .iter()
            .copied()
            .filter(|name| is_identifier(name))
            .collect();
        let mut script = String::new();
        for (i, name) in keep.iter().enumerate() {
            script.push_str(&format!("{KEEP_PREFIX}{i}=\"${name}\"\n"));
        }
        script.push_str(&format!(
            ". {} 2>/dev/null\n",
            quote(&self.path.to_string_lossy())
        ));
        if !keep.is_empty() {
            for (i, name) in keep.iter().enumerate() {
                script.push_str(&format!("export {name}=\"${KEEP_PREFIX}{i}\"\n"));
            }
            let held: Vec<String> = (0..keep.len())
                .map(|i| format!("{KEEP_PREFIX}{i}"))
                .collect();
            script.push_str(&format!("unset {}\n", held.join(" ")));
        }
        script.push_str(body);
        script
    }
}

/// Runs `cmd` through `eval`, so it is parsed only once the snapshot has
/// loaded: zsh parses a whole `-c` script before running any of it, and the
/// options the snapshot sets (`rc_quotes`, `interactive_comments` and the
/// like) change how a command is read.
#[cfg_attr(not(unix), allow(dead_code))]
pub fn eval_line(cmd: &str) -> String {
    format!("eval {}", quote(cmd))
}

/// `text` as one single-quoted shell word.
pub fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// A name a shell variable can have: letters, digits and `_`, not starting
/// with a digit.
pub fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Where the snapshot stands, for the settings and the info panel.
#[derive(Debug, Clone)]
pub enum Status {
    /// Turned off in Settings.
    Off,
    /// The user's shell (named) isn't zsh or bash.
    Unsupported(String),
    /// Being captured, or not started yet.
    Loading,
    Ready(Arc<Snapshot>),
    /// The capture failed; commands use a login shell.
    Failed(String),
}

/// Why there is no snapshot.
#[derive(Debug)]
enum Failure {
    Unsupported(String),
    Error(String),
}

type Outcome = Result<Arc<Snapshot>, Failure>;

/// The snapshot shared by everything that runs commands this run.
struct Global {
    enabled: AtomicBool,
    /// Replaced by a fresh one, of the next generation, to take the snapshot
    /// again.
    capture: Mutex<Capture>,
}

/// One taking of the snapshot. Each generation writes its own file, so a
/// capture still running when it is replaced can't overwrite the new one.
#[derive(Clone)]
struct Capture {
    generation: u64,
    cell: Arc<OnceCell<Outcome>>,
}

/// Off until the app reads its settings, so tests and tools that never
/// turn it on run commands in a login shell as before.
static GLOBAL: LazyLock<Global> = LazyLock::new(|| Global {
    enabled: AtomicBool::new(false),
    capture: Mutex::new(Capture {
        generation: 0,
        cell: Arc::new(OnceCell::new()),
    }),
});

fn current_capture() -> Capture {
    GLOBAL
        .capture
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

fn cell() -> Arc<OnceCell<Outcome>> {
    current_capture().cell
}

/// Starts a new generation, so the next command takes the snapshot again
/// and a capture still running knows it was replaced. Returns the new
/// generation.
fn next_generation() -> u64 {
    let mut capture = GLOBAL
        .capture
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    *capture = Capture {
        generation: capture.generation + 1,
        cell: Arc::new(OnceCell::new()),
    };
    capture.generation
}

/// Turns snapshots on or off for commands started from now on.
pub fn set_enabled(on: bool) {
    GLOBAL.enabled.store(on, Ordering::Relaxed);
}

pub fn is_enabled() -> bool {
    GLOBAL.enabled.load(Ordering::Relaxed)
}

/// The snapshot, taking it first if no one has yet; `None` when turned off,
/// unsupported or failed, and commands should use a login shell.
pub async fn ensure() -> Option<Arc<Snapshot>> {
    if !is_enabled() {
        return None;
    }
    let Capture { generation, cell } = current_capture();
    let outcome = cell.get_or_init(|| take_snapshot(generation)).await;
    usable(outcome)
}

/// The snapshot if it is ready now, without waiting for one.
pub fn current() -> Option<Arc<Snapshot>> {
    if !is_enabled() {
        return None;
    }
    cell().get().and_then(usable)
}

/// The snapshot in `outcome`, if its script is still there.
fn usable(outcome: &Outcome) -> Option<Arc<Snapshot>> {
    outcome
        .as_ref()
        .ok()
        .filter(|snapshot| snapshot.path.is_file())
        .cloned()
}

/// Takes the snapshot in the background, so the first command needn't wait.
pub async fn warm() {
    ensure().await;
}

/// Forgets the snapshot so the next command (or `warm`) takes a new one,
/// after the user changed their startup files, and deletes the old one's
/// file. Commands already started have read it.
pub fn refresh() {
    let generation = next_generation();
    if let Some(dir) = snapshot_dir() {
        capture::remove_own(&dir, Some(generation));
    }
}

/// Deletes this run's snapshots, when the app quits. A capture still running
/// deletes its own file when it ends, as it was replaced.
pub fn discard() {
    next_generation();
    if let Some(dir) = snapshot_dir() {
        capture::remove_own(&dir, None);
    }
}

/// The startup file of the user's shell that a login shell skips, for
/// telling the user: ~/.zshrc or ~/.bashrc.
pub fn rc_file() -> &'static str {
    ShellKind::of(&user_shell()).map_or("~/.zshrc", ShellKind::rc_file)
}

/// What `status` means for commands, in a sentence for the user.
pub fn describe(status: &Status) -> String {
    let rc = rc_file();
    match status {
        Status::Off => format!(
            "Off: commands run in a login shell, which reads your login files but not {rc}."
        ),
        Status::Unsupported(shell) => format!(
            "Commands run in a login shell: startup files are only loaded for zsh and bash, \
             not {shell}."
        ),
        Status::Loading => format!("Reading {rc} and your login files…"),
        Status::Ready(snapshot) => {
            let mut text = format!(
                "Commands run with what {} and your login files set up: {} variables \
                 and {} functions (not aliases), read when agent-rs started or you last \
                 reloaded.",
                snapshot.kind.rc_file(),
                snapshot.var_count(),
                snapshot.functions
            );
            if snapshot.dropped_functions {
                text.push_str(" Functions were left out, as there were too many.");
            }
            text
        }
        Status::Failed(error) => format!(
            "Couldn't load {rc} ({error}), so commands run in a login shell, which skips it."
        ),
    }
}

/// Where the snapshot stands now.
pub fn status() -> Status {
    if !is_enabled() {
        return Status::Off;
    }
    match cell().get() {
        None => match ShellKind::of(&user_shell()) {
            Some(_) => Status::Loading,
            None => Status::Unsupported(shell_label(&user_shell())),
        },
        Some(Ok(snapshot)) if snapshot.path.is_file() => Status::Ready(snapshot.clone()),
        Some(Ok(_)) => Status::Failed("the snapshot file was deleted".to_owned()),
        Some(Err(Failure::Unsupported(shell))) => Status::Unsupported(shell.clone()),
        Some(Err(Failure::Error(error))) => Status::Failed(error.clone()),
    }
}

/// The shell commands run in.
fn user_shell() -> String {
    #[cfg(unix)]
    {
        super::shell::user_shell()
    }
    #[cfg(not(unix))]
    {
        String::from("cmd")
    }
}

fn shell_label(shell: &str) -> String {
    shell.rsplit('/').next().unwrap_or(shell).to_owned()
}

/// Captures the user's shell into the snapshot file of `generation`.
async fn take_snapshot(generation: u64) -> Outcome {
    let shell = user_shell();
    if ShellKind::of(&shell).is_none() {
        return Err(Failure::Unsupported(shell_label(&shell)));
    }
    let Some(dir) = snapshot_dir() else {
        return Err(warn("there is no cache folder to keep it in".to_owned()));
    };
    capture::clean_stale(&dir);
    let path = snapshot_path(&dir, generation);
    match capture::capture(&shell, &path, &[], CAPTURE_TIMEOUT).await {
        // Replaced while it ran: `refresh` may already have swept the folder,
        // so the file this capture wrote is deleted here.
        Ok(_) if current_capture().generation != generation => {
            let _ = std::fs::remove_file(&path);
            Err(Failure::Error("a newer snapshot replaced it".to_owned()))
        }
        Ok(snapshot) => Ok(Arc::new(snapshot)),
        Err(error) => Err(warn(error)),
    }
}

/// Reports a failed capture once and turns it into a `Failure`.
fn warn(error: String) -> Failure {
    crate::logging::warn!(
        "Couldn't load your shell startup files ({error}); commands run in a login shell instead"
    );
    Failure::Error(error)
}

/// The folder snapshots are kept in.
fn snapshot_dir() -> Option<PathBuf> {
    Some(dirs::cache_dir()?.join("agent-rs").join("shell-snapshots"))
}

/// The snapshot file of `generation` in this run. Named after the process,
/// so two running copies of the app don't write over each other's.
fn snapshot_path(dir: &Path, generation: u64) -> PathBuf {
    dir.join(capture::snapshot_name(std::process::id(), generation))
}

#[cfg(test)]
mod tests;
