//! Keeps two running copies of the app off the same data folder. Each copy
//! holds chats in memory and saves them whole, so two sharing a folder would
//! overwrite each other's messages and never see each other's new chats. The
//! first copy locks `agent-rs.lock` in the data folder for as long as it runs;
//! a second one finds it locked, says so and quits.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};

use crate::app_dirs;
use crate::logging;

/// The lock file's name in the data folder.
const LOCK_FILE: &str = "agent-rs.lock";

/// The lock on a data folder, held until this is dropped (or the process ends).
#[derive(Debug)]
pub struct InstanceLock {
    _file: File,
}

/// Why a data folder could not be locked.
#[derive(Debug)]
pub enum LockError {
    /// Another running copy holds the lock.
    InUse,
    /// The lock file could not be made or locked.
    Failed(String),
}

/// What [`claim`] found.
pub enum Claim {
    /// This copy now holds the data folder.
    Held(InstanceLock),
    /// The folder could not be locked (no data folder, or the file system
    /// refused); the reason has been logged and the app runs without a lock.
    Unlocked,
    /// Another running copy holds this data folder.
    InUse(PathBuf),
}

/// Locks the app's data folder for this run.
pub fn claim() -> Claim {
    let Some(dir) = app_dirs::data_dir() else {
        logging::warn!("No data folder was found, so other running copies can't be detected");
        return Claim::Unlocked;
    };
    match lock(&dir) {
        Ok(lock) => Claim::Held(lock),
        Err(LockError::InUse) => Claim::InUse(dir),
        Err(LockError::Failed(e)) => {
            logging::warn!("{e}; other running copies can't be detected");
            Claim::Unlocked
        }
    }
}

/// Takes the lock on `dir`, making the folder if needed. Fails with
/// [`LockError::InUse`] while another lock on it is held, by this process
/// or another.
pub fn lock(dir: &Path) -> Result<InstanceLock, LockError> {
    fs::create_dir_all(dir)
        .map_err(|e| LockError::Failed(format!("Could not make {}: {e}", dir.display())))?;
    let path = dir.join(LOCK_FILE);
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|e| LockError::Failed(format!("Could not open {}: {e}", path.display())))?;
    match file.try_lock() {
        Ok(()) => Ok(InstanceLock { _file: file }),
        Err(TryLockError::WouldBlock) => Err(LockError::InUse),
        Err(TryLockError::Error(e)) => Err(LockError::Failed(format!(
            "Could not lock {}: {e}",
            path.display()
        ))),
    }
}

/// Tells the person another copy is using `dir`, in a dialog they close
/// before this copy quits.
pub fn explain_in_use(dir: &Path) {
    logging::warn!(
        "Another copy of agent-rs is using {}; this one is quitting",
        dir.display()
    );
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Warning)
        .set_title("agent-rs is already running")
        .set_description(in_use_message(dir))
        .set_buttons(rfd::MessageButtons::Ok)
        .show();
}

/// The dialog's text for a data folder `dir` that another copy holds.
fn in_use_message(dir: &Path) -> String {
    format!(
        "Another copy of agent-rs is already using the data folder\n\n{}\n\n\
         Two copies sharing one folder would overwrite each other's chats, so this \
         one will close. To run a second copy, such as a development build, start it \
         with {} set to a different folder.",
        dir.display(),
        app_dirs::DATA_DIR_VAR,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "agent-rs-instance-lock-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_second_lock_fails_while_the_first_is_held_and_works_after() {
        let dir = fresh_dir("second");
        let first = lock(&dir).expect("the first lock");
        assert!(matches!(lock(&dir), Err(LockError::InUse)));
        drop(first);
        let again = lock(&dir).expect("the lock once the first is gone");
        drop(again);
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn different_folders_lock_apart() {
        let one = fresh_dir("one");
        let two = fresh_dir("two");
        let a = lock(&one).expect("lock one");
        let b = lock(&two).expect("lock two");
        drop((a, b));
        fs::remove_dir_all(&one).expect("cleanup");
        fs::remove_dir_all(&two).expect("cleanup");
    }

    #[test]
    fn the_message_names_the_folder_and_the_variable() {
        let dir = std::env::temp_dir().join("agent-rs-shared");
        let message = in_use_message(&dir);
        assert!(message.contains(&dir.display().to_string()));
        assert!(message.contains("AGENT_RS_DATA_DIR"));
    }
}
