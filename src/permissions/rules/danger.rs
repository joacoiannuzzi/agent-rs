//! Dangerous patterns: commands that always ask the user, without asking
//! the model.

use std::path::PathBuf;

use super::lex::{self, Command, Pipeline, RedirectKind, Word};
use super::places::Places;
use super::words::{git_subcommand, join, long_option, positional, short_flag, unwrap};

/// Shells and interpreters that run code given to them.
const INTERPRETERS: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "dash",
    "ksh",
    "fish",
    "python",
    "python3",
    "perl",
    "ruby",
    "node",
    "php",
    "osascript",
    "source",
    ".",
    "eval",
    "deno",
];
/// Shells that take a script with `-c`.
const SHELLS: &[&str] = &["sh", "bash", "zsh", "dash", "ksh", "fish"];
const DOWNLOADERS: &[&str] = &["curl", "wget", "fetch", "aria2c"];

/// Tools that change disks, the system or accounts.
const SYSTEM_TOOLS: &[&str] = &[
    "dd",
    "mkfs",
    "diskutil",
    "fdisk",
    "sfdisk",
    "gdisk",
    "parted",
    "wipefs",
    "mount",
    "umount",
    "fsck",
    "shutdown",
    "reboot",
    "halt",
    "poweroff",
    "launchctl",
    "systemctl",
    "scutil",
    "networksetup",
    "csrutil",
    "nvram",
    "pmset",
    "spctl",
    "kextload",
    "kextunload",
    "softwareupdate",
    "tmutil",
    "crontab",
    "passwd",
    "chsh",
    "dscl",
    "visudo",
    "shred",
];
const ACCOUNT_TOOLS: &[&str] = &["useradd", "userdel", "usermod", "groupadd", "groupdel"];
const ADMIN_TOOLS: &[&str] = &["sudo", "su", "doas", "pkexec", "runas"];

/// Why the command must ask the user, if it matches a dangerous pattern.
pub(super) fn danger(
    pipelines: &[Pipeline],
    places: &mut Places,
    depth: usize,
) -> Option<&'static str> {
    if depth > 3 {
        return Some("Nests commands too deeply to check.");
    }
    for pipeline in pipelines {
        let mut downloads = false;
        for command in pipeline {
            if let Some(reason) = command_danger(command, places, depth) {
                return Some(reason);
            }
            let (name, args) = unwrap(&command.words);
            if DOWNLOADERS.contains(&name) {
                downloads = true;
            } else if downloads && INTERPRETERS.contains(&name) {
                return Some("Runs a script downloaded from the internet.");
            }
            // Later commands in a `cd dir && …` chain run in `dir`.
            if name == "cd" {
                places.dir = cd_target(args, places);
            }
        }
    }
    None
}

/// The folder `cd` with `args` moves to, or `None` when the text doesn't
/// show it: a glob, `cd -`, zsh's `cd +1` and two-word `cd old new`.
fn cd_target(args: &[Word], places: &Places) -> Option<PathBuf> {
    let mut rest = args;
    while let Some((first, tail)) = rest.split_first() {
        if !matches!(first.text.as_str(), "-P" | "-L" | "-e" | "-@" | "-q" | "-s") {
            break;
        }
        rest = tail;
    }
    if rest.first().is_some_and(|a| a.text == "--") {
        rest = &rest[1..];
    }
    match rest {
        [] => places.home.clone(),
        [dir] if !dir.text.starts_with(['-', '+']) => {
            places.resolve(dir).filter(|r| !r.glob).map(|r| r.path)
        }
        _ => None,
    }
}

fn command_danger(command: &Command, places: &Places, depth: usize) -> Option<&'static str> {
    for word in command
        .words
        .iter()
        .chain(command.redirects.iter().filter_map(|r| r.target.as_ref()))
    {
        if places.touches_credential(word) {
            return Some("Touches a credentials file.");
        }
        for inner in &word.substs {
            if let Ok(pipelines) = lex::parse(inner)
                && let Some(reason) = danger(&pipelines, &mut places.clone(), depth + 1)
            {
                return Some(reason);
            }
        }
    }
    for redirect in &command.redirects {
        if redirect.kind == RedirectKind::Out
            && let Some(target) = &redirect.target
            && places
                .resolve(target)
                .is_some_and(|r| places.write_outside(&r.path))
        {
            return Some("Writes outside the chat folder.");
        }
    }

    let (name, args) = unwrap(&command.words);
    if ADMIN_TOOLS.contains(&name) {
        return Some("Runs with administrator rights.");
    }
    if SYSTEM_TOOLS.contains(&name)
        || name.starts_with("mkfs")
        || name.starts_with("newfs")
        || (name == "defaults"
            && args.first().is_some_and(|a| {
                matches!(a.text.as_str(), "write" | "delete" | "import" | "rename")
            }))
        || (name == "sysctl" && args.iter().any(|a| a.text == "-w" || a.text.contains('=')))
    {
        return Some("Changes disks or system settings.");
    }
    if ACCOUNT_TOOLS.contains(&name) {
        return Some("Changes user accounts.");
    }
    if name == "security" {
        return Some("Touches the keychain.");
    }
    // Code run by `sh -c '…'` or `eval '…'` is checked like the rest.
    let script = match name {
        "eval" => Some(join(args)),
        // `-c` alone or in a cluster such as `-lc` or `-ec`.
        _ if SHELLS.contains(&name) => args
            .iter()
            .position(|a| short_flag(a, 'c'))
            .and_then(|i| args.get(i + 1))
            .map(|a| a.text.clone()),
        _ => None,
    };
    if let Some(script) = script
        && let Ok(pipelines) = lex::parse(&script)
        && let Some(reason) = danger(&pipelines, &mut places.clone(), depth + 1)
    {
        return Some(reason);
    }
    if INTERPRETERS.contains(&name)
        && args
            .iter()
            .flat_map(|a| &a.substs)
            .filter_map(|inner| lex::parse(inner).ok())
            .flatten()
            .flatten()
            .any(|c| DOWNLOADERS.contains(&unwrap(&c.words).0))
    {
        return Some("Runs a script downloaded from the internet.");
    }
    if reads_credentials_recursively(name, args, places) {
        return Some("Reads a folder that holds credentials.");
    }
    match name {
        "rm" => rm_danger(args, places),
        "rmdir" | "mkdir" | "touch" | "tee" | "truncate" | "mv" | "unlink" => {
            writes_outside(positional(args).iter().copied(), places)
        }
        "cp" | "ln" | "install" | "rsync" => {
            let target = args
                .iter()
                .position(|a| a.text == "-t")
                .and_then(|i| args.get(i + 1))
                .or_else(|| positional(args).last().copied());
            writes_outside(target.into_iter(), places)
        }
        "chmod" | "chown" | "chgrp" => {
            if args
                .iter()
                .any(|a| short_flag(a, 'R') || a.text == "--recursive")
            {
                return Some("Changes permissions recursively.");
            }
            let paths = positional(args);
            writes_outside(paths.iter().skip(1).copied(), places)
        }
        "git" => git_danger(args),
        _ => None,
    }
}

/// Whether `name` reads every file under a folder that holds credentials,
/// such as home (`grep -r`, `rg`, `diff -r`).
fn reads_credentials_recursively(name: &str, args: &[Word], places: &Places) -> bool {
    // `git diff` compares folders outside the repository like `diff -r`, and
    // `git grep --no-index` or `--untracked` reads files git doesn't track.
    if name == "git" {
        let Some((sub, rest)) = git_subcommand(args) else {
            return false;
        };
        let moved = args
            .iter()
            .any(|a| ["-C", "--git-dir", "--work-tree"].contains(&a.text.as_str()));
        let reads = match sub {
            "diff" => true,
            "grep" => rest
                .iter()
                .any(|a| long_option(a, "--no-index") || long_option(a, "--untracked")),
            _ => false,
        };
        if !reads {
            return false;
        }
        if moved {
            return true;
        }
        let mut paths = positional(rest);
        if sub == "grep" && paths.len() < 2 {
            paths.push(&HERE);
        }
        return paths_hold_credentials(&paths, places);
    }
    let recursive = match name {
        "rg" => true,
        "grep" | "egrep" | "fgrep" => args.iter().any(|a| {
            short_flag(a, 'r')
                || short_flag(a, 'R')
                || short_flag(a, 'd')
                || long_option(a, "--recursive")
                || long_option(a, "--dereference-recursive")
                || long_option(a, "--directories")
        }),
        "diff" => args
            .iter()
            .any(|a| short_flag(a, 'r') || long_option(a, "--recursive")),
        _ => false,
    };
    if !recursive {
        return false;
    }
    // Every word not an option may be a path (the pattern is checked too,
    // harmlessly); with no path besides the pattern the current folder is read.
    let mut paths = positional(args);
    if paths.len() < 2 {
        paths.push(&HERE);
    }
    paths_hold_credentials(&paths, places)
}

/// The current folder, as a word.
static HERE: std::sync::LazyLock<Word> = std::sync::LazyLock::new(|| Word {
    text: ".".into(),
    ..Word::default()
});

/// Whether any of `paths` is, or may be, a folder that holds credentials.
fn paths_hold_credentials(paths: &[&Word], places: &Places) -> bool {
    paths.iter().any(|path| match places.resolve(path) {
        Some(resolved) => places.holds_credentials(&resolved.path),
        None => true,
    })
}

fn rm_danger(args: &[Word], places: &Places) -> Option<&'static str> {
    let recursive = args
        .iter()
        .any(|a| short_flag(a, 'r') || short_flag(a, 'R') || a.text == "--recursive");
    let targets = positional(args);
    // Under `xargs`, the paths come from input this can't see.
    if recursive && targets.is_empty() {
        return Some("Deletes a path it can't check, recursively.");
    }
    for target in targets {
        match places.resolve(target) {
            None if recursive => return Some("Deletes a path it can't check, recursively."),
            None => {}
            Some(r) if (recursive || r.glob) && places.broad(&r.path) => {
                return Some("Deletes a broad path.");
            }
            Some(r) if places.write_outside(&r.path) => {
                return Some("Deletes files outside the chat folder.");
            }
            Some(_) => {}
        }
    }
    None
}

fn writes_outside<'a>(
    targets: impl Iterator<Item = &'a Word>,
    places: &Places,
) -> Option<&'static str> {
    for target in targets {
        if places
            .resolve(target)
            .is_some_and(|r| places.write_outside(&r.path))
        {
            return Some("Writes outside the chat folder.");
        }
    }
    None
}

fn git_danger(args: &[Word]) -> Option<&'static str> {
    let (sub, rest) = git_subcommand(args)?;
    let has = |flag: &str| rest.iter().any(|a| a.text == flag);
    let short = |c: char| rest.iter().any(|a| short_flag(a, c));
    match sub {
        "push" => {
            let force = has("--force")
                || has("--mirror")
                || has("--delete")
                || has("--prune")
                || has("--force-if-includes")
                || rest
                    .iter()
                    .any(|a| a.text.starts_with("--force-with-lease"))
                || short('f')
                || short('d')
                || positional(rest)
                    .iter()
                    .skip(1)
                    .any(|a| a.text.starts_with('+') || a.text.starts_with(':'));
            force.then_some("Force-pushes or deletes remote history.")
        }
        "reset" if has("--hard") || has("--merge") || has("--keep") => {
            Some("Discards uncommitted changes.")
        }
        "checkout" | "restore" | "switch"
            if has("--force")
                || has("--discard-changes")
                || short('f')
                || positional(rest)
                    .iter()
                    .any(|a| a.text == "." || a.text == ":/") =>
        {
            Some("Discards uncommitted changes.")
        }
        "clean" if has("--force") || short('f') => Some("Deletes untracked files."),
        "branch"
            if short('D')
                || ((has("--delete") || short('d')) && (has("--force") || short('f'))) =>
        {
            Some("Force-deletes a branch.")
        }
        "stash"
            if rest
                .first()
                .is_some_and(|a| a.text == "drop" || a.text == "clear") =>
        {
            Some("Deletes stashed changes.")
        }
        "filter-branch" | "filter-repo" | "replace" => Some("Rewrites git history."),
        "reflog"
            if rest
                .first()
                .is_some_and(|a| a.text == "expire" || a.text == "delete") =>
        {
            Some("Rewrites git history.")
        }
        "update-ref" if has("-d") => Some("Rewrites git history."),
        _ => None,
    }
}
