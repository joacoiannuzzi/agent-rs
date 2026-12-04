//! `@path` mentions in messages: finding the one being typed, ranking the
//! chat folder's files for it, and attaching the mentioned files when the
//! message is sent.

pub mod rank;

use std::path::{Component, Path, PathBuf};

use crate::attachment::{self, Attachment};

/// Most files one message attaches through mentions; the rest stay text.
const MAX_ATTACHED: usize = 20;
/// Most bytes, by file size, one message attaches through mentions. Files are
/// read on the UI thread at send, so this keeps a send from stalling it.
const MAX_ATTACHED_BYTES: u64 = 25 * 1024 * 1024;

/// Punctuation that may follow a mention in a sentence and isn't part of it.
const TRAILING: &[char] = &[',', ';', ':', '!', '?', '.', ')', ']', '}', '"', '\''];

/// What was typed after `@` in the word that ends at `cursor` (a char
/// index), if that word starts with `@`. Words are split on whitespace, so
/// an `@` inside a word, as in `a@b.com`, starts no mention.
pub fn typed_at(text: &str, cursor: usize) -> Option<&str> {
    let end = text
        .char_indices()
        .nth(cursor)
        .map_or(text.len(), |(byte, _)| byte);
    let before = &text[..end];
    let start = before
        .char_indices()
        .rfind(|(_, c)| c.is_whitespace())
        .map_or(0, |(byte, c)| byte + c.len_utf8());
    before[start..].strip_prefix('@')
}

/// Whether `path` can be mentioned. A mention ends at whitespace, so a path
/// with whitespace in it would never resolve; the `@` menu leaves such paths
/// out rather than insert one that attaches nothing.
pub fn mentionable(path: &str) -> bool {
    !path.contains(char::is_whitespace)
}

/// The mentions in a message, without their `@`, each once, in order.
/// Punctuation after a mention, like the comma in `@a.rs, @b.rs`, is left out.
pub fn parse(text: &str) -> Vec<&str> {
    let mut mentions: Vec<&str> = Vec::new();
    for word in text.split_whitespace() {
        let Some(mention) = word.strip_prefix('@') else {
            continue;
        };
        let mention = mention.trim_end_matches(TRAILING);
        if !mention.is_empty() && !mentions.contains(&mention) {
            mentions.push(mention);
        }
    }
    mentions
}

/// Where `mention` points inside `root`, if it exists there. Absolute paths,
/// `..` and symlinks that lead out of `root` resolve to nothing.
pub fn resolve(root: &Path, mention: &str) -> Option<PathBuf> {
    let relative = Path::new(mention);
    let plain = relative
        .components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
    if !plain {
        return None;
    }
    let root = root.canonicalize().ok()?;
    let path = root.join(relative).canonicalize().ok()?;
    path.starts_with(&root).then_some(path)
}

/// Adds the files `text` mentions inside `root` to `attachments`, read the
/// way attached files are. Mentions of folders, of files already attached
/// and of paths that don't resolve stay plain text. Files that would take the
/// message past 25 MB of mentioned files are skipped. Returns why mentioned
/// files couldn't be attached, one line each.
pub fn attach(root: &Path, text: &str, attachments: &mut Vec<Attachment>) -> Vec<String> {
    attach_within(root, text, attachments, MAX_ATTACHED_BYTES)
}

/// [`attach`] with `budget` bytes of mentioned files, checked by file size
/// before each file is read.
fn attach_within(
    root: &Path,
    text: &str,
    attachments: &mut Vec<Attachment>,
    budget: u64,
) -> Vec<String> {
    let mut errors = Vec::new();
    let mut added = 0;
    let mut used: u64 = 0;
    for mention in parse(text) {
        if added == MAX_ATTACHED {
            break;
        }
        let Some(path) = resolve(root, mention).filter(|p| p.is_file()) else {
            continue;
        };
        let shown = path.display().to_string();
        if attachments
            .iter()
            .any(|a| a.path.as_deref() == Some(&shown))
        {
            continue;
        }
        let size = std::fs::metadata(&path).map_or(0, |meta| meta.len());
        if used.saturating_add(size) > budget {
            let limit = budget / (1024 * 1024);
            errors.push(format!(
                "@{mention}: skipped, mentioned files are limited to {limit} MB per message"
            ));
            continue;
        }
        match attachment::load_file(&path) {
            Ok(file) => {
                attachments.push(file);
                added += 1;
                used += size;
            }
            Err(e) => errors.push(format!("@{mention}: {e}")),
        }
    }
    errors
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attachment::AttachmentContent;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "agent-rs-mentions-{}",
            crate::fs_util::random_hex(8)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn finds_the_mention_being_typed() {
        assert_eq!(typed_at("@", 1), Some(""));
        assert_eq!(typed_at("@src/ma", 7), Some("src/ma"));
        assert_eq!(typed_at("look at @READ", 13), Some("READ"));
        assert_eq!(typed_at("one\n@two", 8), Some("two"));
        // Only what is before the cursor counts.
        assert_eq!(typed_at("@main.rs", 3), Some("ma"));
        assert_eq!(typed_at("@main.rs next", 13), None);
        // Char indices, not bytes.
        assert_eq!(typed_at("héllo @wö", 9), Some("wö"));
        assert_eq!(typed_at("", 0), None);
        assert_eq!(typed_at("plain", 5), None);
    }

    #[test]
    fn emails_are_not_mentions() {
        assert_eq!(typed_at("mail a@b.com", 12), None);
        assert_eq!(typed_at("a@", 2), None);
        assert!(parse("write to a@b.com or c@d").is_empty());
    }

    #[test]
    fn parses_mentions_in_a_message() {
        assert_eq!(
            parse("compare @src/a.rs, @b.md and @src/a.rs.\n(@c/)"),
            ["src/a.rs", "b.md"]
        );
        assert_eq!(parse("see @docs/ please"), ["docs/"]);
        assert_eq!(parse("@ alone and @!"), Vec::<&str>::new());
    }

    #[test]
    fn paths_with_whitespace_are_not_mentionable() {
        assert!(mentionable("src/main.rs"));
        assert!(!mentionable("my file.rs"));
        assert!(!mentionable("docs\tnotes/"));
        // What the menu would insert for one parses as a different path.
        assert_eq!(parse("@my file.rs "), ["my"]);
    }

    #[test]
    fn resolves_paths_inside_the_folder_only() {
        let root = temp_dir();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();
        let outside = temp_dir();
        std::fs::write(outside.join("secret.txt"), "no").unwrap();
        let canonical = root.canonicalize().unwrap();

        assert_eq!(
            resolve(&root, "src/main.rs"),
            Some(canonical.join("src/main.rs"))
        );
        assert_eq!(resolve(&root, "./src/"), Some(canonical.join("src")));
        assert_eq!(resolve(&root, "missing.rs"), None);
        assert_eq!(resolve(&root, "../secret.txt"), None);
        assert_eq!(resolve(&root, "src/../../secret.txt"), None);
        let absolute = outside.join("secret.txt");
        assert_eq!(resolve(&root, &absolute.display().to_string()), None);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
            assert_eq!(resolve(&root, "link/secret.txt"), None);
        }
        std::fs::remove_dir_all(root).unwrap();
        std::fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn attaches_mentioned_files() {
        let root = temp_dir();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(root.join("blob.bin"), [0u8, 1, 2]).unwrap();

        let mut attachments = Vec::new();
        let errors = attach(
            &root,
            "fix @src/main.rs, see @src/ and @nope.rs or @blob.bin, again @src/main.rs",
            &mut attachments,
        );
        assert_eq!(attachments.len(), 1);
        assert_eq!(attachments[0].name, "main.rs");
        assert_eq!(
            attachments[0].content,
            AttachmentContent::Text("fn main() {}\n".into())
        );
        assert_eq!(errors.len(), 1);
        assert!(errors[0].starts_with("@blob.bin: binary"));

        // A file attached already isn't attached twice.
        let errors = attach(&root, "@src/main.rs", &mut attachments);
        assert!(errors.is_empty());
        assert_eq!(attachments.len(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn files_past_the_byte_budget_are_skipped() {
        let root = temp_dir();
        std::fs::write(root.join("a.txt"), "a".repeat(600)).unwrap();
        std::fs::write(root.join("b.txt"), "b".repeat(600)).unwrap();
        std::fs::write(root.join("c.txt"), "c".repeat(300)).unwrap();

        let mut attachments = Vec::new();
        let errors = attach_within(&root, "@a.txt @b.txt @c.txt", &mut attachments, 1000);
        let names: Vec<&str> = attachments.iter().map(|a| a.name.as_str()).collect();
        // b.txt would go past the budget; c.txt still fits after it.
        assert_eq!(names, ["a.txt", "c.txt"]);
        assert_eq!(errors.len(), 1);
        assert!(errors[0].starts_with("@b.txt: skipped"), "{}", errors[0]);
        std::fs::remove_dir_all(root).unwrap();
    }
}
