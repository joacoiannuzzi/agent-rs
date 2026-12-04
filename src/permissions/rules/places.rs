//! Where a call's paths point, without touching the disk: inside the chat
//! folder or not, broad enough to worry about, or a credentials file.

use std::path::{Component, Path, PathBuf};

use super::lex::Word;

/// Where a call runs and what is inside the chat.
#[derive(Clone)]
pub(super) struct Places {
    /// The command's directory; `None` once a `cd` went somewhere unknown.
    pub(super) dir: Option<PathBuf>,
    folder: PathBuf,
    pub(super) home: Option<PathBuf>,
}

impl Places {
    pub(super) fn new(dir: &Path, folder: &Path, home: Option<PathBuf>) -> Self {
        Self {
            dir: Some(normalize(dir)),
            folder: normalize(folder),
            home: home.as_deref().map(normalize),
        }
    }

    /// Where `word` points, if it can be worked out without running anything.
    pub(super) fn resolve(&self, word: &Word) -> Option<Resolved> {
        let path = self.absolute(word)?;
        // A glob stands for everything below its first wildcard.
        let mut glob = false;
        let mut base = PathBuf::new();
        for part in path.components() {
            if word.glob && part.as_os_str().to_string_lossy().contains(['*', '?', '[']) {
                glob = true;
                break;
            }
            base.push(part);
        }
        Some(Resolved {
            path: normalize(&base),
            glob,
        })
    }

    /// The path `word` names, wildcards and all, with `~` and the command's
    /// folder filled in; `None` when the text doesn't show it.
    fn absolute(&self, word: &Word) -> Option<PathBuf> {
        // Braces stand for several paths the text doesn't show.
        if !word.substs.is_empty() || word.braces {
            return None;
        }
        let text = word.text.as_str();
        let home_rest = ["$HOME", "${HOME}", "~"].iter().find_map(|prefix| {
            text.strip_prefix(prefix)
                .filter(|rest| rest.is_empty() || rest.starts_with('/'))
        });
        let path = match home_rest {
            Some(rest) => {
                let home = self.home.as_ref()?;
                home.join(rest.trim_start_matches('/'))
            }
            None if text.starts_with('~') => return None,
            None => PathBuf::from(text),
        };
        if word.expands && path.to_string_lossy().contains('$') {
            return None;
        }
        // A rooted path such as `/etc/hosts` doesn't depend on the command's
        // folder, even on Windows, where it has no drive and isn't absolute.
        if path.has_root() {
            Some(path)
        } else {
            Some(self.dir.as_ref()?.join(path))
        }
    }

    fn inside(&self, path: &Path) -> bool {
        path.starts_with(&self.folder)
    }

    /// Writing here needs the user: outside the chat folder, temporary
    /// folders and harmless devices aside.
    pub(super) fn write_outside(&self, path: &Path) -> bool {
        const FREE: &[&str] = &[
            "/tmp",
            "/private/tmp",
            "/var/tmp",
            "/var/folders",
            "/private/var/folders",
            "/dev/fd",
        ];
        const DEVICES: &[&str] = &["/dev/null", "/dev/stdout", "/dev/stderr", "/dev/tty"];
        !self.inside(path)
            && !FREE.iter().any(|dir| path.starts_with(dir))
            && !DEVICES.iter().any(|dev| path == Path::new(dev))
    }

    /// Removing this recursively would take far more than a project's files.
    pub(super) fn broad(&self, path: &Path) -> bool {
        let home = self.home.as_deref();
        path.components().count() <= 2
            || self.folder.starts_with(path)
            || home.is_some_and(|home| home.starts_with(path) || path.parent() == Some(home))
    }
}

impl Places {
    /// Whether reading everything under `path` would reach credentials:
    /// it is home, a folder above it, or a folder of home that holds them,
    /// however it is spelled (`/HOME/me` on a case-insensitive disk, macOS's
    /// `/System/Volumes/Data/…`, a symbolic link).
    pub(super) fn holds_credentials(&self, path: &Path) -> bool {
        let Some(home) = &self.home else {
            return true;
        };
        let path = place_key(path);
        [
            ".ssh",
            ".aws",
            ".gnupg",
            ".kube",
            ".docker",
            ".codex",
            ".config/gh",
            ".netrc",
        ]
        .iter()
        .any(|secret| {
            let secret = place_key(&home.join(secret));
            secret == path
                || path == "/"
                || secret.starts_with(&format!("{}/", path.trim_end_matches('/')))
        })
    }

    /// Whether the glob `word` matches a credentials file on disk now.
    /// Too many folders to look through counts as a match.
    fn glob_finds_credential(&self, word: &Word) -> bool {
        let Some(pattern) = self.absolute(word) else {
            return false;
        };
        let mut found = vec![PathBuf::new()];
        let mut budget = MAX_GLOB_VISITS;
        for part in pattern.components() {
            let part = part.as_os_str().to_string_lossy();
            if !part.contains(['*', '?', '[']) {
                for path in &mut found {
                    path.push(part.as_ref());
                }
                continue;
            }
            let mut next = Vec::new();
            for dir in &found {
                // zsh's `**` also matches folders at any depth below.
                let dirs = if part.starts_with("**") {
                    match subfolders(dir, &mut budget) {
                        Some(dirs) => dirs,
                        None => return true,
                    }
                } else {
                    vec![dir.clone()]
                };
                for dir in dirs {
                    let Ok(entries) = std::fs::read_dir(&dir) else {
                        continue;
                    };
                    for entry in entries.flatten() {
                        if budget == 0 {
                            return true;
                        }
                        budget -= 1;
                        let name = entry.file_name().to_string_lossy().into_owned();
                        if glob_match(&part, &name) {
                            next.push(dir.join(name));
                        }
                    }
                }
            }
            found = next;
        }
        found.iter().any(|path| credential(&path.to_string_lossy()))
    }
}

/// How many folder entries a glob may look at before the check gives up.
const MAX_GLOB_VISITS: usize = 5000;

/// `dir` and every folder below it (not following links), or `None` past
/// the budget.
fn subfolders(dir: &Path, budget: &mut usize) -> Option<Vec<PathBuf>> {
    let mut out = vec![dir.to_path_buf()];
    let mut i = 0;
    while let Some(dir) = out.get(i).cloned() {
        i += 1;
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            *budget = budget.checked_sub(1)?;
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                out.push(entry.path());
            }
        }
    }
    Some(out)
}

/// `path` as a key for comparing places: links resolved where it exists,
/// case folded, and macOS's data volume prefix removed.
fn place_key(path: &Path) -> String {
    let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let key = fold(&real.to_string_lossy());
    match key.strip_prefix("/system/volumes/data") {
        Some(rest) if rest.starts_with('/') => rest.to_owned(),
        _ => key,
    }
}

/// How many words a brace expansion may give before the check gives up.
const MAX_EXPANSIONS: usize = 64;

impl Places {
    /// Whether `word` may name a credentials file: as written, as the path it
    /// points to (after `cd`, with `//` and `..` worked out), for each word
    /// its braces expand to, and for any dot folder or file its wildcards
    /// could match (`~/.ss?/id_*`). A brace expansion too large to check
    /// counts as one.
    pub(super) fn touches_credential(&self, word: &Word) -> bool {
        let Some(texts) = expand_braces(&word.text, word.braces) else {
            return true;
        };
        texts.into_iter().any(|text| {
            let word = Word {
                text,
                braces: false,
                ..word.clone()
            };
            credential(&word.text)
                || (word.glob && glob_matches_secret(&word.text))
                || (word.glob && self.glob_finds_credential(&word))
                || self.resolve(&word).is_some_and(|resolved| {
                    credential(&resolved.path.to_string_lossy().replace('\\', "/"))
                })
        })
    }
}

/// The words `text` gives after brace expansion (`a{b,c}` is `ab` and `ac`),
/// or just `text` when it has none; `None` past `MAX_EXPANSIONS`.
fn expand_braces(text: &str, braces: bool) -> Option<Vec<String>> {
    if !braces {
        return Some(vec![text.to_owned()]);
    }
    let mut done = Vec::new();
    let mut todo = vec![text.to_owned()];
    while let Some(text) = todo.pop() {
        match brace_group(&text) {
            Some((open, close, items)) => {
                for item in items {
                    todo.push(format!("{}{item}{}", &text[..open], &text[close + 1..]));
                }
            }
            None => done.push(text),
        }
        if done.len() + todo.len() > MAX_EXPANSIONS {
            return None;
        }
    }
    Some(done)
}

/// The first `{…}` in `text` with a top-level comma: where it opens and
/// closes, and its items. Ranges such as `{1..3}` are left alone; they make
/// numbers or letters, not hidden names.
fn brace_group(text: &str) -> Option<(usize, usize, Vec<&str>)> {
    let mut opens = Vec::new();
    for (i, c) in text.char_indices() {
        match c {
            '{' => opens.push(i),
            '}' => {
                let open = opens.pop()?;
                let inner = &text[open + 1..i];
                let mut items = Vec::new();
                let (mut depth, mut start) = (0, 0);
                for (j, c) in inner.char_indices() {
                    match c {
                        '{' => depth += 1,
                        '}' => depth -= 1,
                        ',' if depth == 0 => {
                            items.push(&inner[start..j]);
                            start = j + 1;
                        }
                        _ => {}
                    }
                }
                if !items.is_empty() {
                    items.push(&inner[start..]);
                    return Some((open, i, items));
                }
            }
            _ => {}
        }
    }
    None
}

/// Dot folders and files that hold secrets, which a wildcard may stand for.
const SECRET_DOT_NAMES: &[&str] = &[
    ".ssh",
    ".gnupg",
    ".aws",
    ".kube",
    ".password-store",
    ".netrc",
    ".npmrc",
    ".pypirc",
    ".git-credentials",
    ".pgpass",
    ".htpasswd",
    ".docker",
    ".codex",
    ".env",
    ".env.local",
    ".env.production",
    ".env.development",
    ".env.staging",
    ".env.test",
];

/// Folders under `~/.config` that hold a command line tool's tokens.
const CONFIG_DIRS: &[&str] = &["gh", "gcloud", "hub"];

/// Whether a part of the glob `text` with a wildcard could match one of
/// `SECRET_DOT_NAMES`, or `.config/gh` and the like.
fn glob_matches_secret(text: &str) -> bool {
    let wild = |part: &str| part.contains(['*', '?', '[']);
    let parts: Vec<&str> = text.split('/').collect();
    parts
        .iter()
        .filter(|part| wild(part))
        .any(|part| SECRET_DOT_NAMES.iter().any(|name| glob_match(part, name)))
        || parts.windows(2).any(|w| {
            (wild(w[0]) || wild(w[1]))
                && glob_match(w[0], ".config")
                && CONFIG_DIRS.iter().any(|d| glob_match(w[1], d))
        })
}

/// Shell wildcard matching of one path part: `*`, `?` and `[…]`. A leading
/// dot must be matched by a dot, as shells do.
pub(super) fn glob_match(pattern: &str, name: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let name: Vec<char> = name.chars().collect();
    if name.first() == Some(&'.') && pattern.first() != Some(&'.') {
        return false;
    }
    matches_from(&pattern, &name)
}

/// Matches with backtracking only to the last `*`, so it stays fast however
/// many wildcards the pattern has.
fn matches_from(pattern: &[char], name: &[char]) -> bool {
    let (mut p, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        if pattern.get(p) == Some(&'*') {
            star = Some((p, n));
            p += 1;
            continue;
        }
        if let Some(len) = matches_one(&pattern[p..], name[n]) {
            p += len;
            n += 1;
            continue;
        }
        let Some((star_p, star_n)) = star else {
            return false;
        };
        // Let the last `*` take one more character and try again.
        p = star_p + 1;
        n = star_n + 1;
        star = Some((star_p, star_n + 1));
    }
    pattern[p..].iter().all(|c| *c == '*')
}

/// Where the `[…]` set opening `pattern` closes: past a leading `!`, `^` or
/// `]`, and past classes such as `[:lower:]`.
fn set_end(pattern: &[char]) -> Option<usize> {
    let mut i = 1;
    if matches!(pattern.get(i), Some('!' | '^')) {
        i += 1;
    }
    if pattern.get(i) == Some(&']') {
        i += 1;
    }
    while let Some(c) = pattern.get(i) {
        match c {
            ']' => return Some(i),
            '[' if pattern.get(i + 1) == Some(&':') => {
                let close = pattern[i + 2..].windows(2).position(|w| w == [':', ']'])?;
                i += close + 4;
            }
            _ => i += 1,
        }
    }
    None
}

/// How much of `pattern` (`?`, a `[…]` set or a plain character) matches
/// `c`, if it does.
fn matches_one(pattern: &[char], c: char) -> Option<usize> {
    match pattern.first()? {
        '?' => Some(1),
        '[' => {
            let Some(end) = set_end(pattern) else {
                return (c == '[').then_some(1);
            };
            let set = &pattern[1..end];
            let (negated, set) = match set.split_first() {
                Some(('!' | '^', set)) => (true, set),
                _ => (false, set),
            };
            // A class such as `[:lower:]` is taken to match anything: this
            // only has to tell whether a secret name could be matched.
            if set.windows(2).any(|w| w == ['[', ':']) {
                return Some(end + 1);
            }
            let mut hit = false;
            let mut i = 0;
            while i < set.len() {
                if i + 2 < set.len() && set[i + 1] == '-' {
                    hit |= (set[i]..=set[i + 2]).contains(&c);
                    i += 3;
                } else {
                    hit |= set[i] == c;
                    i += 1;
                }
            }
            (hit != negated).then_some(end + 1)
        }
        literal => (*literal == c).then_some(1),
    }
}

pub(super) struct Resolved {
    pub(super) path: PathBuf,
    /// The word was a glob; `path` is the folder it matches in.
    pub(super) glob: bool,
}

/// `text` in lower case as a case-insensitive file system compares names:
/// `ſ` is `s`, `ß` is `ss`, ligatures such as `ﬁ` are their letters, and
/// `\` separates folders.
fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars().flat_map(char::to_lowercase) {
        match c {
            'ſ' => out.push('s'),
            '\u{212a}' => out.push('k'),
            'ß' | 'ẞ' => out.push_str("ss"),
            'ﬀ' => out.push_str("ff"),
            'ﬁ' => out.push_str("fi"),
            'ﬂ' => out.push_str("fl"),
            'ﬃ' => out.push_str("ffi"),
            'ﬄ' => out.push_str("ffl"),
            'ﬅ' | 'ﬆ' => out.push_str("st"),
            '\\' => out.push('/'),
            c => out.push(c),
        }
    }
    out
}

/// Whether `text` names a file that holds keys, tokens or passwords. Case
/// is folded as case-insensitive file systems do (`ſ` opens `s`), and
/// `rev:path` (as in `git show HEAD:.env`) counts as a path.
pub(super) fn credential(text: &str) -> bool {
    let lower = fold(text);
    let parts: Vec<&str> = lower.split(['/', ':']).collect();
    let name = parts.last().copied().unwrap_or_default();
    const DIRS: &[&str] = &[
        ".ssh",
        ".gnupg",
        ".aws",
        ".kube",
        ".password-store",
        "keychains",
        ".docker",
        ".codex",
    ];
    const FILES: &[&str] = &[
        ".netrc",
        ".npmrc",
        ".pypirc",
        ".git-credentials",
        ".pgpass",
        ".htpasswd",
    ];
    const KEYS: &[&str] = &["id_rsa", "id_ed25519", "id_ecdsa", "id_dsa"];
    const EXTENSIONS: &[&str] = &[".pem", ".p12", ".pfx", ".keystore", ".jks"];
    const PATHS: &[&str] = &[
        ".docker/config.json",
        "gh/hosts.yml",
        ".config/gcloud",
        ".codex/auth.json",
        "agent-rs/auth.json",
    ];
    parts.iter().any(|p| DIRS.contains(p))
        || parts
            .windows(2)
            .any(|w| w[0] == ".config" && CONFIG_DIRS.contains(&w[1]))
        || FILES.contains(&name)
        || KEYS.iter().any(|k| name.starts_with(k))
        || EXTENSIONS.iter().any(|e| name.ends_with(e))
        || PATHS.iter().any(|p| lower.contains(p))
        || name == ".env"
        || (name.starts_with(".env.")
            && !["example", "sample", "template", "dist"]
                .iter()
                .any(|s| name.ends_with(s)))
}

/// `path` with `.` and `..` worked out, without touching the disk.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(part);
                }
            }
            part => out.push(part),
        }
    }
    out
}
