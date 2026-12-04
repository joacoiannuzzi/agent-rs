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
        if !word.substs.is_empty() {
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
        let path = if path.has_root() {
            path
        } else {
            self.dir.as_ref()?.join(path)
        };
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

pub(super) struct Resolved {
    pub(super) path: PathBuf,
    /// The word was a glob; `path` is the folder it matches in.
    pub(super) glob: bool,
}

/// Whether `text` names a file that holds keys, tokens or passwords.
pub(super) fn credential(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let parts: Vec<&str> = lower.split('/').collect();
    let name = parts.last().copied().unwrap_or_default();
    const DIRS: &[&str] = &[
        ".ssh",
        ".gnupg",
        ".aws",
        ".kube",
        ".password-store",
        "keychains",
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
