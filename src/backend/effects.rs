//! Tracks producers whose file effects must be delivered before undo storage shuts down.

use std::sync::{Arc, Condvar, Mutex};

#[derive(Default)]
struct State {
    pending: Mutex<usize>,
    drained: Condvar,
}

#[derive(Clone, Default)]
pub(super) struct Effects(Arc<State>);

/// Clones share one lease; the last owner releases it after sending its effects.
pub(super) struct Lease(Arc<State>);

impl Effects {
    pub fn track(&self) -> Arc<Lease> {
        let mut pending = self
            .0
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *pending += 1;
        Arc::new(Lease(self.0.clone()))
    }

    pub fn is_pending(&self) -> bool {
        *self
            .0
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            != 0
    }

    /// Shutdown only. Producers must already be cancelled; started file workers
    /// finish and enqueue their effects before their last lease is released.
    pub fn wait(&self) {
        let pending = self
            .0
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        drop(
            self.0
                .drained
                .wait_while(pending, |pending| *pending != 0)
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut pending = self
            .0
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *pending -= 1;
        if *pending == 0 {
            self.0.drained.notify_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn shutdown_waits_for_the_last_producer_after_it_delivers_effects() {
        let effects = Effects::default();
        let lease = effects.track();
        let worker_lease = lease.clone();
        let (release, wait) = mpsc::channel();
        let (events, received) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            events.send("patch effects").unwrap();
            drop(worker_lease);
        });
        drop(lease);
        assert!(effects.is_pending());
        let draining = effects.clone();
        let (done, drained) = mpsc::channel();
        let shutdown = std::thread::spawn(move || {
            draining.wait();
            done.send(()).unwrap();
        });
        assert!(drained.try_recv().is_err());
        release.send(()).unwrap();
        drained.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(received.try_recv().unwrap(), "patch effects");
        assert!(!effects.is_pending());
        shutdown.join().unwrap();
        worker.join().unwrap();
    }
}
