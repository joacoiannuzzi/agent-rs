//! Auto mode's local rules, applied before any model is asked.
//!
//! Commands that only read run at once. These are plain inspection tools
//! (`ls`, `cat`, `grep`, `rg`, `find`, `wc`, `diff`, …, minus their writing or
//! command-running options such as `find -exec` or `sort -o`) and read-only git
//! subcommands (`status`, `diff`, `log`, `show`, `blame`, listing branches, …).
//! A command only counts as reading when every part of it does: no command
//! substitutions, no environment assignments, no redirects except to
//! `/dev/null`. Build and test commands (`cargo build`/`check`/`test`, `npm
//! test`, `make`) are not on the list: they run build scripts and test code
//! from the project and its dependencies, so they go to the classifier, which
//! usually allows them when they fit what the user asked for.
//!
//! Commands and patches that match a dangerous pattern always ask, without
//! asking the model: `sudo`; disk, system and account tools; recursive `rm` of
//! a broad path (`/`, home, the chat folder itself or a folder above it, `*` at
//! its top) or of a path that can't be worked out; deleting or writing files
//! outside the chat folder (temporary folders and `/dev/null` aside);
//! recursive `chmod`/`chown`; downloading a script into a shell (`curl … | sh`);
//! history-destroying git commands (`push --force`, `reset --hard`, `clean -f`,
//! `branch -D`, …); and anything naming a credentials file (`~/.ssh`, `.env`,
//! `.aws`, `.netrc`, keys, the app's own session…).
//!
//! Everything else goes to the classifier.

mod danger;
mod places;
mod read_only;
#[cfg(test)]
mod tests;
mod words;

use std::path::Path;

use self::danger::danger;
use self::places::{Places, credential};
use self::read_only::read_only;
use super::lex::{self, Word};
use crate::tools::patch::{self, Hunk};

/// What the rules decided before any model is asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Runs without asking, for this reason.
    Allow(String),
    /// Waits for the user, for this reason.
    Ask(String),
    /// The rules don't decide; ask the classifier.
    Classify,
}

const READ_ONLY: &str = "Only reads files or shows information.";

/// Checks a shell command run in `dir` for a chat working in `folder`.
pub fn check_shell(command: &str, dir: &Path, folder: &Path) -> Verdict {
    check_shell_in(command, &Places::new(dir, folder, dirs::home_dir()))
}

/// Checks a patch applied in `dir` for a chat working in `folder`.
pub fn check_patch(patch_text: &str, dir: &Path, folder: &Path) -> Verdict {
    check_patch_in(patch_text, &Places::new(dir, folder, dirs::home_dir()))
}

fn check_shell_in(command: &str, places: &Places) -> Verdict {
    let Ok(pipelines) = lex::parse(command) else {
        return Verdict::Classify;
    };
    if pipelines.is_empty() {
        return Verdict::Classify;
    }
    if let Some(reason) = danger(&pipelines, &mut places.clone(), 0) {
        return Verdict::Ask(reason.into());
    }
    if pipelines.iter().flatten().all(read_only) {
        Verdict::Allow(READ_ONLY.into())
    } else {
        Verdict::Classify
    }
}

fn check_patch_in(patch_text: &str, places: &Places) -> Verdict {
    let Ok(hunks) = patch::parse(patch_text) else {
        return Verdict::Classify;
    };
    for hunk in &hunks {
        let (path, move_to) = match hunk {
            Hunk::Add { path, .. } | Hunk::Delete { path } => (path, None),
            Hunk::Update { path, move_to, .. } => (path, move_to.as_ref()),
        };
        for path in std::iter::once(path).chain(move_to) {
            if credential(path) {
                return Verdict::Ask("Changes a credentials file.".into());
            }
            let word = Word {
                text: path.clone(),
                ..Word::default()
            };
            match places.resolve(&word) {
                Some(target) if !places.write_outside(&target.path) => {}
                _ => return Verdict::Ask("Changes files outside the chat folder.".into()),
            }
        }
    }
    Verdict::Classify
}
