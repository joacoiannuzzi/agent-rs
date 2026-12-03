//! Skills in the app: scanning for them off the UI thread when the open chat's
//! folder changes, turning them on and off, `/name` commands in messages, and
//! running the `load_skill` tool.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui;
use serde_json::Value;

use super::AgentApp;
use crate::attachment::Attachment;
use crate::skills::{self, Catalog, Skill, prompt, tool};
use crate::tools::files::FileOutput;

/// Skills found for the open chat's folder, and the work in progress on them.
pub struct SkillsState {
    pub catalog: Catalog,
    /// A scan is running.
    pub scanning: bool,
    /// The chat folder the catalog, or the scan in progress, is for.
    pub scanned: Option<PathBuf>,
    /// Counts scans, so a slow, older scan can't replace a newer one.
    generation: u64,
    ctx: egui::Context,
    tx: Sender<Event>,
    rx: Receiver<Event>,
}

/// Work finished on a background thread.
enum Event {
    Scanned { generation: u64, catalog: Catalog },
    Loaded { call_id: String, output: FileOutput },
}

impl SkillsState {
    pub fn new(ctx: egui::Context) -> Self {
        let (tx, rx) = channel();
        Self {
            catalog: Catalog::default(),
            scanning: false,
            scanned: None,
            generation: 0,
            ctx,
            tx,
            rx,
        }
    }

    /// Scans for the skills a chat working in `workdir` can use.
    fn scan(&mut self, workdir: PathBuf) {
        self.generation += 1;
        self.scanning = true;
        self.scanned = Some(workdir.clone());
        let (generation, tx, ctx) = (self.generation, self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let catalog = skills::discover(dirs::home_dir().as_deref(), &workdir);
            let _ = tx.send(Event::Scanned {
                generation,
                catalog,
            });
            ctx.request_repaint();
        });
    }

    /// The skills that are turned on.
    pub fn enabled(&self, disabled: &[String]) -> Vec<&Skill> {
        self.catalog
            .skills
            .iter()
            .filter(|s| !disabled.contains(&s.name))
            .collect()
    }
}

impl AgentApp {
    /// Runs every frame: applies finished scans and skill loads, and scans
    /// again when the open chat's folder changed.
    pub(super) fn poll_skills(&mut self) {
        while let Ok(event) = self.skills.rx.try_recv() {
            match event {
                Event::Scanned {
                    generation,
                    catalog,
                } => {
                    if generation == self.skills.generation {
                        self.skills.catalog = catalog;
                        self.skills.scanning = false;
                    }
                }
                Event::Loaded { call_id, output } => self.on_file_tool_finished(&call_id, output),
            }
        }
        let dir = self.current_workdir();
        if self.skills.scanned.as_ref() != Some(&dir) {
            self.skills.scan(dir);
        }
    }

    /// Looks for skills again, e.g. after adding one.
    pub(super) fn refresh_skills(&mut self) {
        let dir = self.current_workdir();
        self.skills.scan(dir);
    }

    pub(super) fn set_skill_enabled(&mut self, name: String, on: bool) {
        let disabled = &mut self.settings.disabled_skills;
        disabled.retain(|n| *n != name);
        if !on {
            disabled.push(name);
        }
    }

    pub(super) fn enabled_skills(&self) -> Vec<&Skill> {
        self.skills.enabled(&self.settings.disabled_skills)
    }

    /// The skills list for the environment text; empty without skills.
    pub(super) fn skills_environment(&self) -> String {
        prompt::environment(&self.enabled_skills())
    }

    /// The `load_skill` tool, offered while any skill is on.
    pub(super) fn skill_tools(&self) -> Option<Value> {
        (!self.enabled_skills().is_empty()).then(tool::spec)
    }

    /// For a message starting with `/name` where `name` is a skill that is on:
    /// the rest of the message, with the skill attached. Anything else is
    /// returned as it is.
    pub(super) fn expand_skill_command(
        &mut self,
        text: String,
        mut attachments: Vec<Attachment>,
    ) -> (String, Vec<Attachment>) {
        let Some((name, rest)) = prompt::split_command(&text) else {
            return (text, attachments);
        };
        let Some(skill) = self.enabled_skills().into_iter().find(|s| s.name == name) else {
            return (text, attachments);
        };
        // One small file and a folder listing, read as the message is sent.
        match tool::load(skill) {
            Ok(loaded) => {
                attachments.insert(0, prompt::attachment(skill, loaded));
                (rest.to_owned(), attachments)
            }
            Err(e) => {
                self.notice = Some(format!("Skill {name}: {e}"));
                (text, attachments)
            }
        }
    }

    /// Runs a `load_skill` call: reads the skill on a background thread and
    /// reports back like the file tools do.
    pub(super) fn run_load_skill(&mut self, call_id: &str, arguments: &str) {
        let skill = tool::parse(arguments).and_then(|name| {
            let enabled = self.enabled_skills();
            enabled
                .iter()
                .find(|s| s.name == name)
                .map(|s| (*s).clone())
                .ok_or_else(|| {
                    let names: Vec<&str> = enabled.iter().map(|s| s.name.as_str()).collect();
                    tool::unknown(&name, &names)
                })
        });
        let skill = match skill {
            Ok(skill) => skill,
            Err(text) => {
                return self.on_file_tool_finished(call_id, FileOutput::error(text));
            }
        };
        let (call_id, tx, ctx) = (
            call_id.to_owned(),
            self.skills.tx.clone(),
            self.skills.ctx.clone(),
        );
        std::thread::spawn(move || {
            let output = match tool::load(&skill) {
                Ok(text) => FileOutput {
                    ok: true,
                    text,
                    image: None,
                },
                Err(text) => FileOutput::error(text),
            };
            let _ = tx.send(Event::Loaded { call_id, output });
            ctx.request_repaint();
        });
    }
}
