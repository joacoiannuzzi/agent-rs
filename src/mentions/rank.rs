//! Ranking the folder's paths for what was typed after `@`: the typed
//! letters must appear in order, ignoring case. Matches in the file name
//! beat matches that need the folders; within each, a prefix beats a
//! substring, which beats scattered letters. Ties go to shorter paths, then
//! alphabetical order.

/// How well a path matches, best first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Match {
    NamePrefix,
    NameSubstring,
    NameLetters,
    PathPrefix,
    PathSubstring,
    PathLetters,
}

/// The best `limit` paths for `typed`, best first. Folders end with `/`.
pub fn matching<'a>(paths: &'a [String], typed: &str, limit: usize) -> Vec<&'a str> {
    let typed = typed.to_lowercase();
    let mut ranked: Vec<(Match, usize, &str)> = paths
        .iter()
        .filter_map(|path| {
            let quality = quality(&path.to_lowercase(), &typed)?;
            Some((quality, path.chars().count(), path.as_str()))
        })
        .collect();
    if ranked.len() > limit && limit > 0 {
        // Only the best `limit` need sorting.
        ranked.select_nth_unstable(limit - 1);
    }
    ranked.truncate(limit);
    ranked.sort_unstable();
    ranked.into_iter().map(|(_, _, path)| path).collect()
}

/// How `path` (lowercased) matches `typed` (lowercased); `None` when it doesn't.
fn quality(path: &str, typed: &str) -> Option<Match> {
    let name = file_name(path);
    if name.starts_with(typed) {
        Some(Match::NamePrefix)
    } else if name.contains(typed) {
        Some(Match::NameSubstring)
    } else if has_letters(name, typed) {
        Some(Match::NameLetters)
    } else if path.starts_with(typed) {
        Some(Match::PathPrefix)
    } else if path.contains(typed) {
        Some(Match::PathSubstring)
    } else if has_letters(path, typed) {
        Some(Match::PathLetters)
    } else {
        None
    }
}

/// The last part of a path; a folder's name without its `/`.
fn file_name(path: &str) -> &str {
    let path = path.strip_suffix('/').unwrap_or(path);
    path.rsplit('/').next().unwrap_or(path)
}

/// Whether every char of `typed` appears in `text`, in order.
fn has_letters(text: &str, typed: &str) -> bool {
    let mut chars = text.chars();
    typed.chars().all(|wanted| chars.any(|c| c == wanted))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn file_names_beat_folders() {
        let files = paths(&[
            "src/main/helpers.rs",
            "docs/main.md",
            "src/app/main.rs",
            "main.rs",
            "Makefile",
        ]);
        assert_eq!(
            matching(&files, "main", 10),
            [
                "main.rs",
                "docs/main.md",
                "src/app/main.rs",
                "src/main/helpers.rs"
            ]
        );
    }

    #[test]
    fn prefixes_beat_substrings_beat_scattered_letters() {
        let files = paths(&["a/composer.rs", "a/decompose.rs", "a/cmp.rs", "a/x.rs"]);
        assert_eq!(
            matching(&files, "comp", 10),
            ["a/composer.rs", "a/decompose.rs"]
        );
        assert_eq!(
            matching(&files, "cmp", 10),
            ["a/cmp.rs", "a/composer.rs", "a/decompose.rs"]
        );
    }

    #[test]
    fn paths_match_across_folders() {
        let files = paths(&[
            "src/app/views/composer.rs",
            "src/app/state.rs",
            "src/",
            "src/app/",
            "tests/app.rs",
        ]);
        assert_eq!(
            matching(&files, "src/app/", 10),
            ["src/app/", "src/app/state.rs", "src/app/views/composer.rs"]
        );
        assert_eq!(
            matching(&files, "savcomp", 10),
            ["src/app/views/composer.rs"]
        );
        // A folder's own name counts as a name match.
        assert_eq!(matching(&files, "app", 2), ["src/app/", "tests/app.rs"]);
    }

    #[test]
    fn ignores_case_and_keeps_short_paths_first() {
        let files = paths(&["b/README.md", "readme.txt", "a/b/c/ReadMe.md"]);
        assert_eq!(
            matching(&files, "READ", 10),
            ["readme.txt", "b/README.md", "a/b/c/ReadMe.md"]
        );
    }

    #[test]
    fn empty_query_lists_shallow_paths_first_up_to_the_limit() {
        let files = paths(&["z.rs", "a/b.rs", "c.rs", "a/"]);
        assert_eq!(matching(&files, "", 3), ["a/", "c.rs", "z.rs"]);
        assert!(matching(&files, "", 0).is_empty());
        assert!(matching(&files, "qqq", 5).is_empty());
    }
}
