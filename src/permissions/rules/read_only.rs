//! Read-only commands: plain inspection tools and git subcommands that run
//! at once, minus their writing or command-running options.

use super::lex::{Command, RedirectKind, Word};
use super::words::{git_subcommand, positional, short_flag};

/// Plain inspection tools with no options that write files or run commands.
const READERS: &[&str] = &[
    "ls",
    "pwd",
    "cat",
    "head",
    "tail",
    "wc",
    "file",
    "stat",
    "du",
    "df",
    "basename",
    "dirname",
    "realpath",
    "readlink",
    "which",
    "whoami",
    "id",
    "uname",
    "echo",
    "printf",
    "true",
    "false",
    "test",
    "[",
    "cd",
    "diff",
    "cmp",
    "comm",
    "cut",
    "tr",
    "nl",
    "od",
    "hexdump",
    "strings",
    "md5",
    "md5sum",
    "shasum",
    "sha1sum",
    "sha256sum",
    "cksum",
    "jq",
    "grep",
    "egrep",
    "fgrep",
    "ps",
    "nproc",
    "sw_vers",
    "arch",
    "uptime",
    "column",
    "rev",
    "fold",
    "tac",
    "type",
];

/// Whether a command only reads or shows information.
pub(super) fn read_only(command: &Command) -> bool {
    let redirects_ok = command.redirects.iter().all(|r| match r.kind {
        RedirectKind::Dup | RedirectKind::In => true,
        RedirectKind::Out => r.target.as_ref().is_some_and(|t| t.text == "/dev/null"),
        RedirectKind::Heredoc => false,
    });
    let Some((first, args)) = command.words.split_first() else {
        return false;
    };
    if !redirects_ok
        || command.words.iter().any(|w| !w.substs.is_empty())
        || first.expands
        || first.glob
        || first.text.contains(['/', '='])
    {
        return false;
    }
    let name = first.text.as_str();
    let has = |flag: &str| args.iter().any(|a| a.text == flag);
    let starts = |prefix: &str| args.iter().any(|a| a.text.starts_with(prefix));
    if args.len() == 1 && args[0].text == "--version" {
        return true;
    }
    match name {
        _ if READERS.contains(&name) => true,
        "tree" => !starts("-o"),
        "sort" => !starts("-o") && !starts("--output") && !starts("--compress-program"),
        "uniq" => positional(args).len() <= 1,
        "date" => {
            !has("-s")
                && !starts("--set")
                && positional(args).iter().all(|a| a.text.starts_with('+'))
        }
        "hostname" => positional(args).is_empty(),
        "find" => !args.iter().any(|a| {
            matches!(
                a.text.as_str(),
                "-exec"
                    | "-execdir"
                    | "-ok"
                    | "-okdir"
                    | "-delete"
                    | "-fls"
                    | "-fprint"
                    | "-fprint0"
                    | "-fprintf"
            )
        }),
        "rg" => {
            !starts("--pre")
                && !starts("--hostname-bin")
                && !has("--search-zip")
                && !args.iter().any(|a| short_flag(a, 'z'))
        }
        "git" => git_read_only(args),
        _ => false,
    }
}

fn git_read_only(args: &[Word]) -> bool {
    // `-c` can set a pager or alias that runs anything.
    if args
        .iter()
        .take_while(|a| a.text.starts_with('-'))
        .any(|a| {
            a.text == "-c"
                || a.text.starts_with("--exec-path")
                || a.text.starts_with("--config-env")
        })
    {
        return false;
    }
    let Some((sub, rest)) = git_subcommand(args) else {
        return false;
    };
    let has = |flag: &str| rest.iter().any(|a| a.text == flag);
    if rest.iter().any(|a| {
        a.text.starts_with("--output")
            || a.text == "--ext-diff"
            || a.text.starts_with("--open-files-in-pager")
            || a.text.starts_with("-O")
    }) {
        return false;
    }
    let first = rest.first().map(|a| a.text.as_str());
    match sub {
        "status" | "diff" | "log" | "show" | "blame" | "annotate" | "rev-parse" | "ls-files"
        | "ls-tree" | "describe" | "shortlog" | "cat-file" | "grep" | "merge-base" | "rev-list"
        | "whatchanged" | "diff-tree" | "diff-index" | "diff-files" | "show-ref"
        | "count-objects" | "check-ignore" | "name-rev" | "for-each-ref" => true,
        "branch" => {
            const WRITES: &[&str] = &[
                "-d",
                "-D",
                "-m",
                "-M",
                "-c",
                "-C",
                "-f",
                "-u",
                "-t",
                "--delete",
                "--move",
                "--copy",
                "--force",
                "--edit-description",
            ];
            let listing = has("--list") || has("-l");
            !rest.iter().any(|a| {
                WRITES.contains(&a.text.as_str())
                    || a.text.starts_with("--set-upstream")
                    || a.text.starts_with("--unset-upstream")
                    || a.text.starts_with("--track")
            }) && (listing || rest.iter().all(|a| a.text.starts_with('-')))
        }
        "tag" => rest.is_empty() || matches!(first, Some("-l" | "--list")),
        "remote" => {
            rest.is_empty() || (rest.len() == 1 && matches!(first, Some("-v" | "--verbose")))
        }
        "stash" => matches!(first, Some("list" | "show")),
        "config" => matches!(
            first,
            Some("--get" | "--get-all" | "--get-regexp" | "--list" | "-l")
        ),
        "reflog" => rest.is_empty() || first == Some("show"),
        "worktree" => first == Some("list"),
        _ => false,
    }
}
