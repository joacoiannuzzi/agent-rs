//! Slow disk, failed delete and shutdown regressions for the ordered chat worker.

use super::*;
use std::sync::mpsc;
use std::time::Duration;

fn store() -> (ChatStore, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "agent-chat-worker-{}",
        crate::fs_util::random_hex(8)
    ));
    (ChatStore::at(dir.clone()), dir)
}

#[test]
fn slow_worker_does_not_block_ui_and_latest_snapshot_wins() {
    let (store, dir) = store();
    let mut chats = Chats::load_background(Some(store.clone()), Default::default());
    let (entered, started) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    chats
        .worker
        .as_ref()
        .unwrap()
        .worker
        .submit(move |_| {
            entered.send(()).unwrap();
            blocked.recv_timeout(Duration::from_secs(5)).unwrap();
            Event::Loaded(Vec::new(), Vec::new())
        })
        .unwrap();
    started.recv_timeout(Duration::from_secs(5)).unwrap();
    let id = chats.create("old");
    chats.save(&id).unwrap();
    chats.get_mut(&id).unwrap().title = "latest".into();
    chats.save(&id).unwrap();
    // Both calls returned while disk was still blocked.
    assert!(!dir.exists());
    release.send(()).unwrap();
    chats.flush().unwrap();
    let (loaded, errors) = store.load_all();
    assert!(errors.is_empty());
    assert_eq!(loaded[0].title, "latest");
    let revisions: Vec<_> = chats
        .poll()
        .into_iter()
        .filter_map(|e| match e {
            Event::Saved {
                revision, result, ..
            } => {
                assert!(result.is_ok());
                Some(revision)
            }
            _ => None,
        })
        .collect();
    assert_eq!(revisions, vec![1, 2]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(dir.join(format!("{id}.json")))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    drop(chats);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn queued_saves_cannot_resurrect_a_deleted_chat() {
    let (store, dir) = store();
    let mut chats = Chats::load_background(Some(store.clone()), Default::default());
    let id = chats.create("one");
    chats.save(&id).unwrap();
    chats.delete(&id).unwrap();
    // The visible chat remains until the success acknowledgement.
    assert!(chats.get(&id).is_some());
    chats.save(&id).unwrap();
    chats.flush().unwrap();
    chats.poll();
    assert!(chats.get(&id).is_none());
    assert!(store.load_all().0.is_empty());
    drop(chats);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn failed_delete_keeps_memory_and_later_saves_work() {
    let (store, dir) = store();
    let mut chats = Chats::load_background(Some(store.clone()), Default::default());
    let id = chats.create("keep");
    let path = dir.join(format!("{id}.json"));
    std::fs::create_dir_all(&path).unwrap();
    chats.delete(&id).unwrap();
    chats.flush().unwrap();
    assert!(
        chats
            .poll()
            .iter()
            .any(|e| matches!(e, Event::Deleted { result: Err(_), .. }))
    );
    assert_eq!(chats.get(&id).unwrap().title, "keep");
    std::fs::remove_dir(&path).unwrap();
    chats.save(&id).unwrap();
    drop(chats); // Drop drains the save even without an explicit barrier.
    assert_eq!(store.load_all().0[0].title, "keep");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn save_failures_are_events_and_path_traversal_is_refused() {
    let (store, dir) = store();
    std::fs::write(&dir, "not a directory").unwrap();
    let mut chats = Chats::load_background(Some(store.clone()), Default::default());
    let id = chats.create("fail");
    chats.save(&id).unwrap();
    chats.flush().unwrap();
    assert!(
        chats
            .poll()
            .iter()
            .any(|e| matches!(e, Event::Saved { result: Err(_), .. }))
    );
    let mut bad = chats.get(&id).unwrap().clone();
    bad.id = "../outside".into();
    assert!(store.save(&bad).is_err());
    assert!(store.delete("../outside").is_err());
    drop(chats);
    std::fs::remove_file(dir).unwrap();
}

#[test]
fn synchronous_delete_also_preserves_chat_on_failure() {
    let (store, dir) = store();
    let (mut chats, _) = Chats::load(Some(store));
    let id = chats.create("keep");
    std::fs::create_dir_all(dir.join(format!("{id}.json"))).unwrap();
    assert!(chats.delete(&id).is_err());
    assert!(chats.get(&id).is_some());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn startup_load_merges_with_chats_created_while_loading() {
    let (store, dir) = store();
    let (mut previous, _) = Chats::load(Some(store.clone()));
    let old = previous.create("saved");
    previous.get_mut(&old).unwrap().conversation.start_reply();
    previous.save(&old).unwrap();
    let mut chats = Chats::load_background(Some(store), Default::default());
    let new = chats.create("created while loading");
    chats.save(&new).unwrap();
    chats.flush().unwrap();
    chats.poll();
    assert_eq!(chats.iter().count(), 2);
    assert!(chats.get(&new).is_some());
    assert_eq!(
        chats.get(&old).unwrap().conversation.messages()[0].status,
        crate::conversation::Status::Stopped
    );
    drop(chats);
    std::fs::remove_dir_all(dir).unwrap();
}
