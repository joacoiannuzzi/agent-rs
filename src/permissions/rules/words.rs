//! Reading a command's words: past wrappers to the command it runs, git
//! subcommands, options and positional arguments.

use super::lex::Word;

/// The git subcommand and its arguments, skipping global options.
pub(super) fn git_subcommand(args: &[Word]) -> Option<(&str, &[Word])> {
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        match arg.text.as_str() {
            "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace" => i += 2,
            text if text.starts_with('-') => i += 1,
            sub => return Some((sub, &args[i + 1..])),
        }
    }
    None
}

/// The command a line runs, past assignments and wrappers like `env`,
/// `nohup`, `time` or `xargs`, and its arguments. The name is a basename.
pub(super) fn unwrap(words: &[Word]) -> (&str, &[Word]) {
    let assignment = |w: &Word| {
        w.text.split_once('=').is_some_and(|(name, _)| {
            !name.is_empty()
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                && !name.starts_with(|c: char| c.is_ascii_digit())
        })
    };
    let mut i = 0;
    loop {
        while words.get(i).is_some_and(assignment) {
            i += 1;
        }
        let Some(first) = words.get(i) else {
            return ("", &[]);
        };
        let name = first.text.rsplit('/').next().unwrap_or_default();
        // Options of these wrappers that take a separate value.
        let valued: &[&str] = match name {
            "env" => &["-u", "-C", "-S"],
            "nice" => &["-n"],
            "xargs" => &["-I", "-n", "-P", "-L", "-d", "-E", "-s", "-a", "-J", "-R"],
            "timeout" => &["-s", "-k", "--signal", "--kill-after"],
            "exec" => &["-a"],
            // macOS `arch` runs its argument for another CPU type.
            "arch" => &["-arch"],
            "nohup" | "time" | "builtin" | "caffeinate" | "stdbuf" | "noglob" | "nocorrect" => &[],
            // Shell words that start a command: `if rm …`, `then rm …`, `{ rm …; }`.
            "{" | "!" | "if" | "then" | "else" | "elif" | "do" | "while" | "until" => &[],
            "command"
                if !words
                    .get(i + 1)
                    .is_some_and(|w| w.text.starts_with("-v") || w.text.starts_with("-V")) =>
            {
                &[]
            }
            _ => return (name, &words[i + 1..]),
        };
        i += 1;
        while let Some(word) = words.get(i) {
            if valued.contains(&word.text.as_str()) {
                i += 2;
            } else if word.text.starts_with('-') || (name == "env" && assignment(word)) {
                i += 1;
            } else {
                break;
            }
        }
        if name == "timeout" && words.get(i).is_some() {
            i += 1; // The duration.
        }
    }
}

/// Arguments that aren't options; everything after `--` counts.
pub(super) fn positional(args: &[Word]) -> Vec<&Word> {
    let mut out = Vec::new();
    let mut options = true;
    for arg in args {
        if options && arg.text == "--" {
            options = false;
        } else if !options || !arg.text.starts_with('-') || arg.text == "-" {
            out.push(arg);
        }
    }
    out
}

/// `-x` or a cluster like `-rfx` containing `flag`.
pub(super) fn short_flag(word: &Word, flag: char) -> bool {
    word.text
        .strip_prefix('-')
        .is_some_and(|rest| !rest.starts_with('-') && rest.contains(flag))
}

/// The long option `name` (such as `--output`), with or without `=value`,
/// or an abbreviation of it (`--out`), which GNU tools and git accept.
pub(super) fn long_option(word: &Word, name: &str) -> bool {
    let given = word.text.split('=').next().unwrap_or_default();
    given.len() > 2 && given.starts_with("--") && name.starts_with(given)
}

pub(super) fn join(words: &[Word]) -> String {
    words
        .iter()
        .map(|w| w.text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}
