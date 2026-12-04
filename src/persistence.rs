//! Ordered background jobs with repaint notifications and a draining shutdown.

use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;

type Job<S, E> = Box<dyn FnOnce(&mut S) -> E + Send>;

enum Command<S, E> {
    Job(Job<S, E>),
    Flush(Sender<()>),
}

/// One owner for mutable disk state. Jobs run in submission order, never on the UI.
pub struct Worker<S, E> {
    sender: Option<Sender<Command<S, E>>>,
    events: Receiver<E>,
    thread: Option<JoinHandle<()>>,
}

impl<S: Send + 'static, E: Send + 'static> Worker<S, E> {
    pub fn new(name: &str, mut state: S, ctx: eframe::egui::Context) -> Self {
        let (sender, jobs) = mpsc::channel::<Command<S, E>>();
        let (events, receiver) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                for command in jobs {
                    match command {
                        Command::Job(job) => {
                            let event = job(&mut state);
                            // Keep draining writes even if the UI has already gone away.
                            let _ = events.send(event);
                            ctx.request_repaint();
                        }
                        Command::Flush(done) => {
                            let _ = done.send(());
                        }
                    }
                }
            })
            .expect("could not start persistence worker");
        Self {
            sender: Some(sender),
            events: receiver,
            thread: Some(thread),
        }
    }

    pub fn submit(&self, job: impl FnOnce(&mut S) -> E + Send + 'static) -> Result<(), String> {
        self.sender
            .as_ref()
            .ok_or("Persistence worker has shut down.")?
            .send(Command::Job(Box::new(job)))
            .map_err(|_| "Persistence worker stopped unexpectedly.".into())
    }

    pub fn poll(&self) -> Vec<E> {
        self.events.try_iter().collect()
    }

    /// A barrier for shutdown/tests, never for normal UI interactions.
    pub fn flush(&self) -> Result<(), String> {
        let (done, wait) = mpsc::channel();
        self.sender
            .as_ref()
            .ok_or("Persistence worker has shut down.")?
            .send(Command::Flush(done))
            .map_err(|_| "Persistence worker stopped unexpectedly.".to_owned())?;
        wait.recv()
            .map_err(|_| "Persistence worker stopped unexpectedly.".into())
    }
}

impl<S, E> Drop for Worker<S, E> {
    fn drop(&mut self) {
        self.sender.take();
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            crate::logging::error!("Persistence worker panicked during shutdown");
        }
    }
}
