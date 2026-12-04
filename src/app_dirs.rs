//! Where the app keeps its files. By default each kind of file goes in the
//! OS's own folder for it (`<data dir>/agent-rs`, `<config dir>/agent-rs`,
//! `<cache dir>/agent-rs`); setting `AGENT_RS_DATA_DIR` puts all of them in
//! that one folder instead, so a second build can run apart from the first.
//! Every store asks here, so none can drift to a folder of its own.

use std::ffi::OsString;
use std::path::PathBuf;

/// The environment variable that moves every file the app keeps into one folder.
pub const DATA_DIR_VAR: &str = "AGENT_RS_DATA_DIR";

/// The name of the app's folder inside each OS folder.
const APP_FOLDER: &str = "agent-rs";

/// A kind of file the app keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Chats, checkpoints, the window state and the instance lock.
    Data,
    /// Sign-ins, MCP and hook settings, saved permission rules and logs.
    Config,
    /// Files that can be made again, like shell snapshots.
    Cache,
}

/// The folder for chats, checkpoints and the window state, if there is one.
pub fn data_dir() -> Option<PathBuf> {
    dir(Kind::Data)
}

/// The folder for sign-ins and settings files, if there is one.
pub fn config_dir() -> Option<PathBuf> {
    dir(Kind::Config)
}

/// The folder for files that can be made again, if there is one.
pub fn cache_dir() -> Option<PathBuf> {
    dir(Kind::Cache)
}

/// The folder set by `AGENT_RS_DATA_DIR`, if it is set and not empty. A
/// relative path is taken from the current folder.
pub fn override_dir() -> Option<PathBuf> {
    absolute(std::env::var_os(DATA_DIR_VAR)?)
}

/// The folder for `kind`, following `AGENT_RS_DATA_DIR` when it is set.
fn dir(kind: Kind) -> Option<PathBuf> {
    resolve(kind, override_dir(), system_dir)
}

/// The folder for `kind`: `override_dir` when given, else the app's folder
/// inside the OS folder `system` gives for `kind`.
fn resolve(
    kind: Kind,
    override_dir: Option<PathBuf>,
    system: impl FnOnce(Kind) -> Option<PathBuf>,
) -> Option<PathBuf> {
    match override_dir {
        Some(dir) => Some(dir),
        None => system(kind).map(|dir| dir.join(APP_FOLDER)),
    }
}

/// The OS folder for `kind`.
fn system_dir(kind: Kind) -> Option<PathBuf> {
    match kind {
        Kind::Data => dirs::data_dir(),
        Kind::Config => dirs::config_dir(),
        Kind::Cache => dirs::cache_dir(),
    }
}

/// `value` as an absolute path; `None` when it is empty.
fn absolute(value: OsString) -> Option<PathBuf> {
    if value.is_empty() {
        return None;
    }
    let path = PathBuf::from(value);
    Some(std::path::absolute(&path).unwrap_or(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn system(kind: Kind) -> Option<PathBuf> {
        let name = match kind {
            Kind::Data => "data",
            Kind::Config => "config",
            Kind::Cache => "cache",
        };
        Some(std::env::temp_dir().join("agent-rs-dirs-test").join(name))
    }

    #[test]
    fn without_an_override_each_kind_has_the_app_folder_in_its_os_folder() {
        let base = std::env::temp_dir().join("agent-rs-dirs-test");
        assert_eq!(
            resolve(Kind::Data, None, system),
            Some(base.join("data").join("agent-rs"))
        );
        assert_eq!(
            resolve(Kind::Config, None, system),
            Some(base.join("config").join("agent-rs"))
        );
        assert_eq!(
            resolve(Kind::Cache, None, system),
            Some(base.join("cache").join("agent-rs"))
        );
    }

    #[test]
    fn an_override_puts_every_kind_in_that_folder() {
        let custom = std::env::temp_dir().join("agent-rs-dirs-test-custom");
        for kind in [Kind::Data, Kind::Config, Kind::Cache] {
            assert_eq!(
                resolve(kind, Some(custom.clone()), system),
                Some(custom.clone())
            );
        }
    }

    #[test]
    fn no_os_folder_and_no_override_is_no_folder() {
        assert_eq!(resolve(Kind::Data, None, |_| None), None);
    }

    #[test]
    fn an_empty_override_is_ignored_and_a_relative_one_is_made_absolute() {
        assert_eq!(absolute(OsString::new()), None);
        let relative = absolute(OsString::from("dev-data")).expect("a path");
        assert!(relative.is_absolute());
        assert!(relative.ends_with("dev-data"));
    }
}
