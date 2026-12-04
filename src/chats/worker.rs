//! Chat snapshots, startup loading and deletion on one ordered disk worker.

use std::cell::Cell;
use std::collections::HashSet;

use super::{Chat, ChatId, ChatStore, Chats};
use crate::persistence::Worker;

pub enum Event {
    Loaded(Vec<Chat>, Vec<String>),
    Saved {
        id: ChatId,
        revision: u64,
        result: Result<(), String>,
    },
    Deleted {
        id: ChatId,
        result: Result<(), String>,
    },
}

struct Disk {
    store: Option<ChatStore>,
    /// A late snapshot must never recreate a successfully deleted chat.
    deleted: HashSet<ChatId>,
}

pub(super) struct ChatWorker {
    worker: Worker<Disk, Event>,
    revision: Cell<u64>,
}

impl ChatWorker {
    fn new(store: Option<ChatStore>, ctx: eframe::egui::Context) -> Self {
        Self {
            worker: Worker::new(
                "chat-persistence",
                Disk {
                    store,
                    deleted: HashSet::new(),
                },
                ctx,
            ),
            revision: Cell::new(0),
        }
    }

    pub fn save(&self, chat: Chat) -> Result<(), String> {
        let revision = self.revision.get() + 1;
        self.revision.set(revision);
        self.worker.submit(move |disk| {
            let result = if disk.deleted.contains(&chat.id) {
                Ok(())
            } else {
                disk.store
                    .as_ref()
                    .map_or(Ok(()), |store| store.save(&chat))
            };
            report(&result);
            Event::Saved {
                id: chat.id,
                revision,
                result,
            }
        })
    }

    pub fn delete(&self, id: ChatId) -> Result<(), String> {
        self.worker.submit(move |disk| {
            let result = disk
                .store
                .as_ref()
                .map_or(Ok(()), |store| store.delete(&id));
            if result.is_ok() {
                disk.deleted.insert(id.clone());
            }
            report(&result);
            Event::Deleted { id, result }
        })
    }
}

fn report(result: &Result<(), String>) {
    if let Err(error) = result {
        crate::logging::error!("Chat persistence: {error}");
    }
}

impl Chats {
    /// Starts empty and merges restored chats when `poll` receives the startup result.
    pub fn load_background(store: Option<ChatStore>, ctx: eframe::egui::Context) -> Self {
        let worker = ChatWorker::new(store.clone(), ctx);
        // This is the first job: saves/deletes cannot race the startup scan.
        let result = worker.worker.submit(|disk| {
            let (chats, errors) = Chats::load(disk.store.clone());
            for error in &errors {
                crate::logging::warn!("Loading chats: {error}");
            }
            Event::Loaded(chats.chats, errors)
        });
        report(&result);
        Self {
            chats: Vec::new(),
            store,
            worker: Some(worker),
            pending_deletes: Default::default(),
        }
    }

    /// Applies only acknowledged deletions. Failed deletes leave memory untouched.
    pub fn poll(&mut self) -> Vec<Event> {
        let events = self
            .worker
            .as_ref()
            .map_or_else(Vec::new, |w| w.worker.poll());
        let mut notifications = Vec::new();
        for event in events {
            match event {
                Event::Loaded(chats, errors) => {
                    for chat in chats {
                        if self.get(&chat.id).is_none() {
                            self.chats.push(chat);
                        }
                    }
                    self.chats
                        .sort_by_key(|chat| std::cmp::Reverse(chat.updated_at));
                    notifications.push(Event::Loaded(Vec::new(), errors));
                }
                Event::Deleted { ref id, ref result } => {
                    self.pending_deletes.remove(id);
                    if result.is_ok() {
                        self.chats.retain(|chat| chat.id != *id);
                    }
                    notifications.push(event);
                }
                _ => notifications.push(event),
            }
        }
        notifications
    }

    /// Drains queued snapshots before shutdown; not used in a frame.
    pub fn flush(&self) -> Result<(), String> {
        self.worker.as_ref().map_or(Ok(()), |w| w.worker.flush())
    }
}

#[cfg(test)]
mod tests;
