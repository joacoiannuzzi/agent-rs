//! Read-only commands: plain inspection tools and git subcommands that run
//! at once, minus their writing or command-running options.

use super::lex::{Command, RedirectKind, Word};
use super::words::{git_subcommand, long_option, positional, short_flag};

/// Plain inspection tools with no options that write files or run commands.
const READERS: &[&str] = &[
    "ls",
    "pwd",
    "cat",
    "head",
    "tail",
    "wc",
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
    "true",
    "false",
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
    "grep",
    "egrep",
    "fgrep",
    "ps",
    "nproc",
    "sw_vers",
    "uptime",
    "column",
    "rev",
    "fold",
    "tac",
    "type",
];

/// Programs whose `--version` is safe to run: they print it without reading
/// project files that could make them download or run something.
const VERSION_ONLY: &[&str] = &[
    "git", "node", "npm", "python", "python3", "ruby", "perl", "gcc", "clang", "make", "cmake",
    "java", "javac", "cargo", "rustc", "go",
];

/// Whether `word` reads to the shell exactly as its text: no expansion,
/// substitution or brace expansion, and nothing that a builtin or `(e)` flag
/// could still run (`'$(…)'` inside quotes, as `printf -v` or zsh can).
fn plain(word: &Word) -> bool {
    word.substs.is_empty()
        && !word.expands
        && !word.braces
        && !["$(", "${", "$[", "`"]
            .iter()
            .any(|s| word.text.contains(s))
}

/// Whether a command only reads or shows information. Every word must be
/// plain: an expansion can hide options and paths (`find . ${U:--exec} …`).
pub(super) fn read_only(command: &Command) -> bool {
    let redirects_ok = command.redirects.iter().all(|r| match r.kind {
        RedirectKind::Dup => true,
        RedirectKind::In => r.target.as_ref().is_some_and(plain),
        RedirectKind::Out => r
            .target
            .as_ref()
            .is_some_and(|t| plain(t) && t.text == "/dev/null"),
        RedirectKind::Heredoc => false,
    });
    let Some((first, args)) = command.words.split_first() else {
        return false;
    };
    if !redirects_ok
        || !command.words.iter().all(plain)
        || first.glob
        || first.text.contains(['/', '='])
    {
        return false;
    }
    let name = first.text.as_str();
    let has = |flag: &str| args.iter().any(|a| a.text == flag);
    let starts = |prefix: &str| args.iter().any(|a| a.text.starts_with(prefix));
    // A short option alone or in a cluster (`-o`, `-uo`).
    let short = |flag: char| args.iter().any(|a| short_flag(a, flag));
    // A long option, also abbreviated as GNU tools allow (`--out` for `--output`).
    let long = |name: &str| args.iter().any(|a| long_option(a, name));
    if args.len() == 1 && args[0].text == "--version" && VERSION_ONLY.contains(&first.text.as_str())
    {
        return true;
    }
    match name {
        // `printf -v` sets a variable, which arithmetic later evaluates.
        "printf" => !starts("-v"),
        // `-C` compiles a magic file, writing it next to the source.
        "file" => !short('C') && !long("--compile"),
        // `env` and `$ENV` print the environment, secrets included.
        "jq" => !args
            .iter()
            .any(|a| a.text.contains("env") || a.text.contains("ENV")),
        // `-v` evaluates an array subscript, which can run a command.
        "test" | "[" => !has("-v"),
        // Later reads in an unknown folder can't be checked.
        "cd" => args.iter().all(|a| !a.glob),
        _ if READERS.contains(&name) => true,
        // `-o` writes the listing to a file; `-R` writes one in every folder.
        "tree" => !short('o') && !short('R') && !long("--output"),
        "sort" => !short('o') && !long("--output") && !long("--compress-program"),
        "uniq" => positional(args).len() <= 1,
        "date" => {
            !short('s')
                && !long("--set")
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
    // `-c` and `--config-env` can set a pager, alias or hook (`core.fsmonitor`)
    // that runs anything. Every global option counts, also after the value of
    // one such as `-C dir`.
    let mut i = 0;
    while let Some(arg) = args.get(i).map(|a| a.text.as_str()) {
        if !arg.starts_with('-') {
            break;
        }
        if arg.starts_with("-c")
            || arg.starts_with("--config-env")
            || arg.starts_with("--exec-path")
        {
            return false;
        }
        i += match arg {
            "-C" | "--git-dir" | "--work-tree" | "--namespace" => 2,
            _ => 1,
        };
    }
    let Some((sub, rest)) = git_subcommand(args) else {
        return false;
    };
    let has = |flag: &str| rest.iter().any(|a| a.text == flag);
    // Options that write files or run a command; git takes long options
    // abbreviated, and `-O` (a pager for `grep`) inside a cluster.
    if rest.iter().any(|a| {
        long_option(a, "--output")
            || long_option(a, "--ext-diff")
            || long_option(a, "--open-files-in-pager")
            || short_flag(a, 'O')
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
            // Short options also count inside a cluster (`-umain`), long
            // ones when abbreviated (`--edit-desc`).
            const SHORT: &[char] = &['d', 'D', 'm', 'M', 'c', 'C', 'f', 'u', 't'];
            const LONG: &[&str] = &[
                "--delete",
                "--move",
                "--copy",
                "--force",
                "--edit-description",
                "--set-upstream-to",
                "--unset-upstream",
                "--track",
                "--no-track",
                "--create-reflog",
                "--recurse-submodules",
            ];
            let listing = has("--list") || has("-l");
            !rest.iter().any(|a| {
                SHORT.iter().any(|c| short_flag(a, *c))
                    || LONG.iter().any(|name| long_option(a, name))
                    || a.text.starts_with("--set-upstream")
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
