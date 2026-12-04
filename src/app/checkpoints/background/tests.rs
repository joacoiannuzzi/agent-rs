//! Checkpoint jobs preserve order, undo state, correlation and failure safety.

use super::*;
use crate::checkpoints::{CheckpointStore, Reverted};
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

fn setup() -> (CheckpointsState, PathBuf) {
    let dir = crate::checkpoints::tests::temp_dir("worker");
    let state = CheckpointsState::with_store(
        Some(CheckpointStore::at(dir.join("history"))),
        Default::default(),
    );
    (state, dir)
}

fn change(dir: &Path, before: &str, after: &str) -> FileChange {
    std::fs::write(dir.join("file.txt"), after).unwrap();
    FileChange {
        path: dir.join("file.txt"),
        before: FileState::Contents(before.as_bytes().into()),
        after: FileState::Contents(after.as_bytes().into()),
        moved_from: None,
    }
}

fn plan(state: &mut CheckpointsState, dir: &Path) -> RevertDialog {
    state
        .plan(PlanRequest {
            id: "chat".into(),
            calls: vec!["call".into()],
            scope: RevertScope::Turn,
            base: dir.into(),
            message: 0,
            rewind: false,
            conversation: Conversation::default(),
        })
        .unwrap();
    state.flush().unwrap();
    state
        .worker
        .poll()
        .into_iter()
        .find_map(|event| match event {
            Event::Plan { dialog, .. } => dialog,
            _ => None,
        })
        .unwrap()
}

#[test]
fn slow_disk_queues_record_review_and_revert_in_order() {
    let (mut state, dir) = setup();
    let (release, wait) = mpsc::channel();
    let (entered, started) = mpsc::channel();
    state
        .worker
        .submit(move |_| {
            entered.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            Event::Deleted(None)
        })
        .unwrap();
    started.recv_timeout(Duration::from_secs(5)).unwrap();
    state
        .record("chat", "call", None, vec![change(&dir, "one\n", "two\n")])
        .unwrap();
    state
        .review(
            "chat",
            Selection::Calls(vec!["call".into()]),
            Review {
                title: "Review".into(),
                subtitle: String::new(),
                base: dir.clone(),
                message: Some(0),
                files: Vec::new(),
            },
        )
        .unwrap();
    assert!(state.pending.is_some());
    assert!(!dir.join("history").exists());
    release.send(()).unwrap();
    state.flush().unwrap();
    let events = state.worker.poll();
    assert!(
        events
            .iter()
            .any(|event| matches!(event, Event::Review { review, .. }
        if review.files.len() == 1 && review.files[0].added == 1 && review.files[0].removed == 1))
    );
    let dialog = plan(&mut state, &dir);
    assert!(dialog.conflicts.is_empty());
    state.apply_revert(dialog, Conversation::default()).unwrap();
    assert!(state.is_applying());
    state.flush().unwrap();
    assert!(
        state
            .worker
            .poll()
            .iter()
            .any(|event| matches!(event, Event::Reverted { errors, .. } if errors.is_empty()))
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("file.txt")).unwrap(),
        "one\n"
    );
    let history = CheckpointStore::at(dir.join("history")).load("chat");
    assert_eq!(history.reverted(["call"]), Some(Reverted::All));
    drop(state);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn confirmation_rejects_changed_files_and_changed_history() {
    let (mut state, dir) = setup();
    state
        .record("chat", "call", None, vec![change(&dir, "one", "two")])
        .unwrap();
    let dialog = plan(&mut state, &dir);
    std::fs::write(dir.join("file.txt"), "user edit").unwrap();
    state.apply_revert(dialog, Conversation::default()).unwrap();
    state.flush().unwrap();
    assert!(
        state
            .worker
            .poll()
            .iter()
            .any(|event| matches!(event, Event::Reverted { errors, .. } if !errors.is_empty()))
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("file.txt")).unwrap(),
        "user edit"
    );
    // New patches invalidate a confirmation even if the current file bytes agree.
    let dialog = plan(&mut state, &dir);
    state
        .record(
            "chat",
            "later",
            None,
            vec![change(&dir, "two", "user edit")],
        )
        .unwrap();
    state.apply_revert(dialog, Conversation::default()).unwrap();
    state.flush().unwrap();
    assert!(
        state
            .worker
            .poll()
            .iter()
            .any(|event| matches!(event, Event::Reverted { errors, .. } if !errors.is_empty()))
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("file.txt")).unwrap(),
        "user edit"
    );
    drop(state);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cancellation_invalidates_results_and_deleted_histories_never_return() {
    let (mut state, dir) = setup();
    state
        .record("chat", "call", None, vec![change(&dir, "one", "two")])
        .unwrap();
    state
        .review(
            "chat",
            Selection::File("file.txt".into()),
            Review {
                title: "Review".into(),
                subtitle: String::new(),
                base: dir.clone(),
                files: Vec::new(),
                message: None,
            },
        )
        .unwrap();
    let request = state.request;
    state.close_dialogs();
    assert!(state.pending.is_none());
    assert_ne!(state.request, request);
    state.forget("chat").unwrap();
    state
        .record(
            "chat",
            "late-call",
            None,
            vec![change(&dir, "two", "three")],
        )
        .unwrap();
    state.flush().unwrap();
    assert!(!dir.join("history/chat").exists());
    assert!(state.forgotten.contains("chat"));
    assert!(
        state
            .worker
            .poll()
            .iter()
            .any(|event| matches!(event, Event::Review { request: old, .. } if *old == request))
    );
    drop(state);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn failed_cleanup_still_rejects_late_patch_effects() {
    let (mut state, dir) = setup();
    let path = dir.join("history/chat");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "cannot remove as a directory").unwrap();
    state.forget("chat").unwrap();
    state
        .record("chat", "late-call", None, vec![change(&dir, "one", "two")])
        .unwrap();
    state.flush().unwrap();
    assert!(
        state
            .worker
            .poll()
            .iter()
            .any(|event| matches!(event, Event::Deleted(Some(_))))
    );
    assert!(state.forgotten.contains("chat"));
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "cannot remove as a directory"
    );
    drop(state);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn corrupt_index_is_reported_without_overwriting_undo() {
    let (state, dir) = setup();
    let path = dir.join("history/chat/index.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "broken index").unwrap();
    state
        .record("chat", "call", None, vec![change(&dir, "one", "two")])
        .unwrap();
    state.flush().unwrap();
    assert!(
        state
            .worker
            .poll()
            .iter()
            .any(|event| matches!(event, Event::History { error: Some(_), .. }))
    );
    assert_eq!(std::fs::read_to_string(path).unwrap(), "broken index");
    drop(state);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn failed_checkpoint_write_is_reported_and_drop_drains_successful_writes() {
    let (state, dir) = setup();
    std::fs::write(dir.join("history"), "blocked").unwrap();
    state
        .record("chat", "call", None, vec![change(&dir, "one", "two")])
        .unwrap();
    state.flush().unwrap();
    assert!(
        state
            .worker
            .poll()
            .iter()
            .any(|event| matches!(event, Event::History { error: Some(_), .. }))
    );
    drop(state);
    std::fs::remove_dir_all(dir).unwrap();

    let (state, dir) = setup();
    state
        .record("chat", "call", None, vec![change(&dir, "one", "two")])
        .unwrap();
    drop(state);
    assert_eq!(
        CheckpointStore::at(dir.join("history"))
            .load("chat")
            .records
            .len(),
        1
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(dir.join("history/chat/index.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}
