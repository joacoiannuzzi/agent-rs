//! Taking a snapshot: the user's shell runs once as an interactive login
//! shell and writes its environment, functions and options to files in a
//! private folder (never to stdout, where startup files print banners and
//! prompts), and those become the snapshot script.

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

use super::{ShellKind, Snapshot, is_identifier, quote};
use crate::tools::shell::ProcessGroup;

/// The most a snapshot may hold; functions are left out first to fit.
const MAX_SNAPSHOT_BYTES: usize = 2 * 1024 * 1024;
/// Names the folder the capture script writes into.
const DIR_VAR: &str = "AGENT_RS_SNAPSHOT_DIR";
/// Written last by the capture script, so a shell that exits or `exec`s
/// something else during startup isn't mistaken for an empty setup.
const DONE_FILE: &str = "done";

/// Variables never frozen into a snapshot: they belong to one terminal or
/// one shell process, or are set per command.
const SKIP_VARS: &[&str] = &[
    "PWD",
    "OLDPWD",
    "SHLVL",
    "_",
    "TERM",
    "TERM_SESSION_ID",
    "COLUMNS",
    "LINES",
    "PS1",
    "PS2",
    "PS3",
    "PS4",
    "PROMPT",
    "PROMPT2",
    "PROMPT3",
    "PROMPT4",
    "RPROMPT",
    "RPROMPT2",
    "RPS1",
    "RPS2",
    "PROMPT_COMMAND",
    "GPG_TTY",
    "LC_TERMINAL",
    "LC_TERMINAL_VERSION",
    DIR_VAR,
];
const SKIP_PREFIXES: &[&str] = &[
    "TERM_PROGRAM",
    "ITERM_",
    "ZLE",
    "P9K_",
    "POWERLEVEL9K_",
    "_P9K",
    super::KEEP_PREFIX,
];
/// zsh options a non-interactive shell can't take, or shouldn't.
const SKIP_OPTIONS: &[&str] = &[
    "interactive",
    "zle",
    "monitor",
    "shinstdin",
    "login",
    "privileged",
    "restricted",
    "singlecommand",
    "xtrace",
    "verbose",
];

/// Runs `shell` as an interactive login shell, with `env` added to its
/// environment, and writes its snapshot to `output`. Stops it after
/// `timeout`.
pub(super) async fn capture(
    shell: &str,
    output: &Path,
    env: &[(&str, &OsStr)],
    timeout: Duration,
) -> Result<Snapshot, String> {
    let kind = ShellKind::of(shell).ok_or_else(|| format!("{shell} isn't zsh or bash"))?;
    let parent = output.parent().unwrap_or(Path::new("."));
    let scratch = Scratch::create(parent)?;
    let home = env
        .iter()
        .find(|(name, _)| *name == "HOME")
        .map(|(_, value)| PathBuf::from(value))
        .or_else(dirs::home_dir);
    let script = capture_script(kind, home.as_deref());

    let mut command = Command::new(shell);
    command
        .arg("-lic")
        .arg(script)
        .env(DIR_VAR, &scratch.0)
        .env("TERM", "dumb")
        .envs(env.iter().copied())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    // SAFETY: `setsid` is async-signal-safe and touches nothing but the new
    // process. Its own session has no terminal, so startup files can't take
    // over or prompt on the terminal the app was started from.
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = command
        .spawn()
        .map_err(|e| format!("couldn't start {shell}: {e}"))?;
    // On a timeout, stop everything the startup files started too.
    let mut group = ProcessGroup::new(child.id());
    match tokio::time::timeout(timeout, child.wait()).await {
        Ok(Ok(_)) => group.disarm(),
        Ok(Err(e)) => return Err(format!("{shell} failed to run: {e}")),
        Err(_) => {
            return Err(format!(
                "{shell} took over {} seconds to read its startup files",
                timeout.as_secs()
            ));
        }
    }
    if !scratch.0.join(DONE_FILE).is_file() {
        return Err(format!(
            "{shell} exited while reading its startup files, before it could be snapshotted"
        ));
    }
    let parts = Parts {
        env: scratch.read(ENV_FILE),
        readonly: scratch.read_text(READONLY_FILE),
        functions: scratch.read_text(FUNCTIONS_FILE),
        function_names: scratch.read_text(FUNCTION_NAMES_FILE),
        options: scratch.read_text(OPTIONS_FILE),
    };
    let rendered = render(kind, shell, &parts)?;
    crate::fs_util::write_private(output, rendered.text.as_bytes())?;
    Ok(Snapshot {
        path: output.to_owned(),
        shell: shell.to_owned(),
        kind,
        vars: rendered.vars,
        functions: rendered.functions,
        dropped_functions: rendered.dropped_functions,
    })
}

const ENV_FILE: &str = "env";
const READONLY_FILE: &str = "readonly";
const FUNCTIONS_FILE: &str = "functions";
const FUNCTION_NAMES_FILE: &str = "function-names";
const OPTIONS_FILE: &str = "options";

/// The script the shell runs once its startup files are read. It writes each
/// part to its own file in `$AGENT_RS_SNAPSHOT_DIR`. Builtins are called as
/// `\builtin`, so aliases from the startup files can't change them. Aliases
/// themselves aren't captured (see the module docs of `shell_env`).
fn capture_script(kind: ShellKind, home: Option<&Path>) -> String {
    let dir = format!("\"${DIR_VAR}\"");
    let file = |name: &str| format!("{dir}/{name}");
    let env = format!(
        "{{ \\command /usr/bin/env -0 2>/dev/null || \\command env -0; }} > {} 2>/dev/null\n",
        file(ENV_FILE)
    );
    match kind {
        ShellKind::Zsh => format!(
            "{env}\
             \\builtin typeset +r > {readonly} 2>/dev/null\n\
             \\builtin zmodload zsh/parameter 2>/dev/null\n\
             for __agent_rs_f in ${{(f)\"$(\\builtin typeset +f)\"}}; do\n\
             (( ${{+builtins[$__agent_rs_f]}} )) && \\builtin continue\n\
             case $__agent_rs_f in\n\
             (_*|TRAP*|chpwd|precmd|preexec|periodic|zshexit|zshaddhistory|command_not_found_handler) ;;\n\
             (*) \\builtin typeset -f -- \"$__agent_rs_f\" >> {functions} 2>/dev/null && \
             \\builtin print -r -- \"$__agent_rs_f\" >> {names} ;;\n\
             esac\n\
             done\n\
             ( \\builtin unsetopt kshoptionprint; \\builtin setopt ) > {options} 2>/dev/null\n\
             : > {done}\n",
            readonly = file(READONLY_FILE),
            functions = file(FUNCTIONS_FILE),
            names = file(FUNCTION_NAMES_FILE),
            options = file(OPTIONS_FILE),
            done = file(DONE_FILE),
        ),
        ShellKind::Bash => format!(
            "{bashrc}{env}\
             \\builtin readonly -p > {readonly} 2>/dev/null\n\
             __agent_rs_b=$'\\n'\"$(\\builtin compgen -b)\"$'\\n'\n\
             \\builtin declare -F | while \\builtin read -r _ _ __agent_rs_f; do\n\
             case $__agent_rs_b in *$'\\n'\"$__agent_rs_f\"$'\\n'*) \\builtin continue ;; esac\n\
             case $__agent_rs_f in\n\
             _*|command_not_found_handle) ;;\n\
             *) \\builtin declare -f -- \"$__agent_rs_f\" >> {functions} 2>/dev/null && \
             \\builtin printf '%s\\n' \"$__agent_rs_f\" >> {names} ;;\n\
             esac\n\
             done\n\
             : > {done}\n",
            bashrc = bashrc_line(home),
            readonly = file(READONLY_FILE),
            functions = file(FUNCTIONS_FILE),
            names = file(FUNCTION_NAMES_FILE),
            done = file(DONE_FILE),
        ),
    }
}

/// A login bash reads ~/.bash_profile (or ~/.bash_login, or ~/.profile) but
/// not ~/.bashrc, which most profiles source themselves. When the one it
/// reads doesn't mention .bashrc, the capture script sources it.
fn bashrc_line(home: Option<&Path>) -> String {
    let Some(home) = home else {
        return String::new();
    };
    let bashrc = home.join(".bashrc");
    if !bashrc.is_file() {
        return String::new();
    }
    let profile = [".bash_profile", ".bash_login", ".profile"]
        .iter()
        .map(|name| home.join(name))
        .find(|path| path.is_file());
    let sourced = profile
        .and_then(|path| std::fs::read_to_string(path).ok())
        .is_some_and(|text| text.contains("bashrc"));
    if sourced {
        String::new()
    } else {
        format!(". {} >/dev/null 2>&1\n", quote(&bashrc.to_string_lossy()))
    }
}

/// What the capture script wrote.
#[derive(Default)]
pub(super) struct Parts {
    /// `env -0` output: `NAME=value` entries ending in NUL bytes.
    pub env: Vec<u8>,
    /// Read-only variables (`typeset +r` or `readonly -p`), which can't be set.
    pub readonly: String,
    pub functions: String,
    pub function_names: String,
    /// zsh's `setopt` output: options that differ from the defaults.
    pub options: String,
}

/// A snapshot script and what it holds.
pub(super) struct Rendered {
    pub text: String,
    /// The variables it exports, by name.
    pub vars: BTreeMap<String, String>,
    pub functions: usize,
    pub dropped_functions: bool,
}

/// Turns the captured parts into the snapshot script: first it removes any
/// aliases the command's shell defined itself (zsh reads ~/.zshenv even for
/// `-c`), so none expand in the functions or the command; then variables,
/// functions and zsh options.
pub(super) fn render(kind: ShellKind, shell: &str, parts: &Parts) -> Result<Rendered, String> {
    let readonly = readonly_names(kind, &parts.readonly);
    let vars: Vec<(String, String)> = parse_env(&parts.env)
        .into_iter()
        .filter(|(name, _)| keep_var(name) && !readonly.contains(name))
        .collect();
    if vars.is_empty() {
        return Err(format!("{shell} reported no environment variables"));
    }
    let mut head = format!(
        "# agent-rs shell snapshot of {shell}: what its startup files set up.\n\
         # Sourced before each command; deleted when agent-rs quits.\n"
    );
    head.push_str(match kind {
        ShellKind::Zsh => {
            "\\builtin unalias -m '*' 2>/dev/null\n\\builtin unalias -s -m '*' 2>/dev/null\n"
        }
        ShellKind::Bash => "\\builtin unalias -a 2>/dev/null\n",
    });
    for (name, value) in &vars {
        head.push_str(&export_line(name, value));
    }

    let functions = section("Functions", &parts.functions);
    let mut tail = String::new();
    if kind == ShellKind::Zsh {
        let options: String = option_names(&parts.options)
            .iter()
            .map(|name| format!("setopt {name} 2>/dev/null\n"))
            .collect();
        tail.push_str(&section("Options", &options));
    }

    let mut rendered = Rendered {
        text: String::new(),
        vars: vars.into_iter().collect(),
        functions: parts
            .function_names
            .lines()
            .filter(|l| !l.is_empty())
            .count(),
        dropped_functions: false,
    };
    if head.len() + functions.len() + tail.len() <= MAX_SNAPSHOT_BYTES {
        rendered.text = format!("{head}{functions}{tail}");
    } else if head.len() + tail.len() <= MAX_SNAPSHOT_BYTES {
        rendered.text = format!("{head}{tail}");
        rendered.functions = 0;
        rendered.dropped_functions = true;
    } else {
        return Err(format!(
            "its setup is over {} MB",
            MAX_SNAPSHOT_BYTES / (1024 * 1024)
        ));
    }
    Ok(rendered)
}

/// `body` under a comment heading, or nothing when it's empty.
fn section(title: &str, body: &str) -> String {
    let body = body.trim_end();
    if body.is_empty() {
        return String::new();
    }
    format!("\n# {title}\n{body}\n")
}

/// The `NAME=value` entries of `env -0` output, skipping any that aren't
/// valid UTF-8 (the app passes those on unchanged anyway).
pub(super) fn parse_env(bytes: &[u8]) -> Vec<(String, String)> {
    bytes
        .split(|&b| b == 0)
        .filter_map(|entry| std::str::from_utf8(entry).ok())
        .filter_map(|entry| entry.split_once('='))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

/// Whether variable `name` belongs in a snapshot.
pub(super) fn keep_var(name: &str) -> bool {
    is_identifier(name)
        && !SKIP_VARS.contains(&name)
        && !SKIP_PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

/// A line that exports `name` with `value`, quoted so nothing in it expands.
pub(super) fn export_line(name: &str, value: &str) -> String {
    format!("export {name}={}\n", quote(value))
}

/// The names of read-only variables: one per line from zsh's `typeset +r`,
/// or `declare -r NAME=…` lines from bash's `readonly -p`.
fn readonly_names(kind: ShellKind, text: &str) -> HashSet<String> {
    text.lines()
        .filter_map(|line| match kind {
            ShellKind::Zsh => line.split_whitespace().last(),
            ShellKind::Bash => line
                .strip_prefix("declare -")
                .and_then(|rest| rest.split_whitespace().nth(1))
                .and_then(|word| word.split('=').next()),
        })
        .map(str::to_owned)
        .collect()
}

/// The options in zsh's `setopt` output that a command's shell can take.
pub(super) fn option_names(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|name| {
            !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
        .filter(|name| {
            let normal = name.to_ascii_lowercase().replace('_', "");
            let bare = normal.strip_prefix("no").unwrap_or(&normal);
            !SKIP_OPTIONS.contains(&normal.as_str()) && !SKIP_OPTIONS.contains(&bare)
        })
        .map(str::to_owned)
        .collect()
}

/// A private folder the capture script writes into, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn create(parent: &Path) -> Result<Self, String> {
        let path = parent.join(format!(
            ".capture-{}-{}",
            std::process::id(),
            crate::fs_util::random_hex(4)
        ));
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder
            .create(&path)
            .map_err(|e| format!("couldn't create {}: {e}", path.display()))?;
        Ok(Self(path))
    }

    fn read(&self, name: &str) -> Vec<u8> {
        std::fs::read(self.0.join(name)).unwrap_or_default()
    }

    fn read_text(&self, name: &str) -> String {
        String::from_utf8_lossy(&self.read(name)).into_owned()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The name of snapshot file `generation` of process `pid`.
pub(super) fn snapshot_name(pid: u32, generation: u64) -> String {
    format!("snapshot-{pid}-{generation}.sh")
}

/// The process and generation of a snapshot file named by `snapshot_name`.
/// Older runs named theirs `snapshot-<pid>.sh`, with no generation.
fn parse_snapshot_name(name: &str) -> Option<(u32, Option<u64>)> {
    let rest = name.strip_prefix("snapshot-")?.strip_suffix(".sh")?;
    match rest.split_once('-') {
        Some((pid, generation)) => Some((pid.parse().ok()?, Some(generation.parse().ok()?))),
        None => Some((rest.parse().ok()?, None)),
    }
}

/// Deletes snapshots and capture folders left by runs of the app that are
/// no longer running.
pub(super) fn clean_stale(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = owner_pid(&name.to_string_lossy()) else {
            continue;
        };
        if pid != std::process::id() && !process_alive(pid) {
            let path = entry.path();
            let _ = if path.is_dir() {
                std::fs::remove_dir_all(&path)
            } else {
                std::fs::remove_file(&path)
            };
        }
    }
}

/// Deletes this process's snapshot files in `dir` from generations before
/// `keep`, or all of them when `keep` is `None`. Capture folders are left to
/// the captures, which remove their own.
pub(super) fn remove_own(dir: &Path, keep: Option<u64>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Some((pid, generation)) = parse_snapshot_name(&entry.file_name().to_string_lossy())
        else {
            continue;
        };
        let superseded = match (keep, generation) {
            (Some(keep), Some(generation)) => generation < keep,
            _ => true,
        };
        if pid == std::process::id() && superseded {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// The process a snapshot file (`snapshot-<pid>-<generation>.sh`) or
/// capture folder (`.capture-<pid>-<hex>`) belongs to.
pub(super) fn owner_pid(name: &str) -> Option<u32> {
    if let Some((pid, _)) = parse_snapshot_name(name) {
        return Some(pid);
    }
    name.strip_prefix(".capture-")?
        .split('-')
        .next()?
        .parse()
        .ok()
}

fn process_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        let Ok(pid) = i32::try_from(pid) else {
            return false;
        };
        // SAFETY: signal 0 only checks that the process exists.
        let found = unsafe { libc::kill(pid, 0) } == 0;
        found || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        true
    }
}
