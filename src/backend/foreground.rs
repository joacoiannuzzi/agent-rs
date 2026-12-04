//! Cancels foreground futures while letting started patch workers deliver their effects.

use tokio::runtime::Handle;
use tokio::task::JoinHandle;

use super::effects::Lease;
use super::{ToolEmitter, ToolEvent};
use crate::tools::patch::PatchOutput;

pub(super) fn cancel(tasks: &mut Vec<JoinHandle<()>>) {
    for task in tasks.drain(..) {
        task.abort();
    }
}

/// Once a worker can change files, it owns reporting them. Aborting its
/// async waiter must not detach an unreported write from the undo history.
pub(super) fn patch(
    runtime: &Handle,
    emit: ToolEmitter,
    lease: std::sync::Arc<Lease>,
    apply: impl FnOnce() -> PatchOutput + Send + 'static,
) -> JoinHandle<()> {
    runtime.spawn(async move {
        let worker_emit = emit.clone();
        let result = tokio::task::spawn_blocking(move || {
            let _lease = lease;
            let output = apply();
            worker_emit.send(ToolEvent::PatchFinished(output));
        })
        .await;
        if let Err(e) = result {
            emit.send(ToolEvent::PatchFinished(PatchOutput {
                success: false,
                summary: format!("The patch could not be applied: {e}"),
                changes: Vec::new(),
            }));
        }
    })
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;
    use crate::backend::{BackendEvent, Emitter};
    use crate::checkpoints::{CheckpointStore, History};
    use crate::tools::patch;
    use crate::turn::TurnController;

    #[test]
    fn patch_effects_survive_stop_then_another_chat() {
        late_patch(true);
    }

    #[test]
    fn patch_effects_survive_stop_without_an_active_turn() {
        late_patch(false);
    }

    fn late_patch(next_turn: bool) {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let mut turns = TurnController::default();
        turns.begin("chat-a".into());
        let operation = turns.operation("call-reused-in-b").unwrap();
        let (tx, rx) = mpsc::channel();
        let emit = ToolEmitter::new(
            Emitter {
                tx,
                ctx: Default::default(),
            },
            operation.clone(),
        );
        let dir = crate::checkpoints::tests::temp_dir("late-patch");
        std::fs::write(dir.join("file"), "before\n").unwrap();
        let workdir = dir.clone();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let effects = crate::backend::effects::Effects::default();
        let task = patch(runtime.handle(), emit, effects.track(), move || {
            started_tx.send(()).unwrap();
            release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            patch::apply(
                "*** Begin Patch\n*** Update File: file\n@@\n-before\n+after\n*** End Patch",
                &workdir,
            )
        });
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        task.abort();
        assert!(runtime.block_on(task).unwrap_err().is_cancelled());
        turns.finish();
        if next_turn {
            turns.begin("chat-b".into());
            assert!(turns.operation("call-reused-in-b").is_some());
        }
        release_tx.send(()).unwrap();
        effects.wait();
        let event = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let BackendEvent::Tool {
            operation: owner,
            event: ToolEvent::PatchFinished(output),
        } = event
        else {
            panic!("expected owned patch effects");
        };
        assert_eq!(owner, operation);
        assert!(
            !turns.owns(&owner.turn),
            "a late result cannot mutate the live transcript"
        );
        assert!(output.success);
        assert_eq!(output.changes.len(), 1);
        assert_eq!(
            std::fs::read_to_string(dir.join("file")).unwrap(),
            "after\n"
        );
        // Undo persistence uses the captured owner, never the active turn.
        let store = CheckpointStore::at(dir.join("history"));
        let mut history = History::default();
        store
            .record(
                &owner.turn.chat_id,
                &mut history,
                &owner.call_id,
                None,
                &output.changes,
            )
            .unwrap();
        assert_eq!(store.load("chat-a").records.len(), 1);
        assert!(store.load("chat-b").records.is_empty());
        assert!(rx.try_recv().is_err(), "effects are delivered exactly once");
        drop(runtime);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn terminal_cleanup_cancels_foreground_but_not_deliberate_background() {
        let (mut foreground_tx, foreground_rx) = tokio::sync::oneshot::channel::<()>();
        let mut foreground = vec![tokio::spawn(async move {
            let _ = foreground_rx.await;
        })];
        let (background_tx, background_rx) = tokio::sync::oneshot::channel();
        let background = tokio::spawn(async move { background_rx.await.unwrap() });
        cancel(&mut foreground);
        assert!(foreground.is_empty());
        tokio::time::timeout(Duration::from_secs(5), foreground_tx.closed())
            .await
            .unwrap();
        background_tx.send("still running").unwrap();
        assert_eq!(background.await.unwrap(), "still running");
        cancel(&mut foreground);
    }
}
