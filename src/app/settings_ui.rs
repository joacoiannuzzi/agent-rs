//! The settings window and what it controls: text size, export and import,
//! and notifications while the window is in the background.

use std::path::Path;

use eframe::egui::{self, Key, KeyboardShortcut, Modifiers};

use super::AgentApp;
use super::action::Action;
use super::views;
use crate::chats::{ChatId, ExportFormat, read_export};
use crate::conversation::{Status, ToolState};
use crate::logging;
use crate::tasks::{TaskKind, TaskStatus};

pub const MIN_ZOOM: f32 = 0.8;
pub const MAX_ZOOM: f32 = 1.5;
const ZOOM_STEP: f32 = 0.1;

const SETTINGS_SHORTCUT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Comma);
const ZOOM_IN: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Plus);
const ZOOM_IN_EQUALS: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Equals);
const ZOOM_OUT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Minus);
const ZOOM_RESET: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Num0);

/// Notification text is cut to this many characters.
const NOTIFICATION_MAX_CHARS: usize = 120;

/// State of the settings window and the error dialog.
#[derive(Default)]
pub struct SettingsUi {
    pub open: bool,
    pub section: Section,
    /// The text size slider's value while it is being dragged, in percent.
    /// Applied on release, so the slider doesn't move under the pointer.
    pub zoom_draft: Option<i32>,
    /// An error to show in a dialog.
    pub alert: Option<Alert>,
    /// The MCP server dialog over the settings window.
    pub mcp_dialog: Option<super::mcp_form::McpDialog>,
}

/// A page of the settings window.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Section {
    #[default]
    Appearance,
    Chats,
    Skills,
    Notifications,
    /// MCP servers and their status.
    Mcp,
    /// The user's hooks, read-only.
    Hooks,
    Shortcuts,
    About,
}

pub struct Alert {
    pub title: String,
    pub message: String,
}

/// The turn in progress and how many of its tool calls wait for approval;
/// compared before and after backend events to decide what to notify about.
pub struct Attention {
    streaming: Option<ChatId>,
    pending: usize,
    /// Background tasks that ended so far.
    tasks_ended: u64,
}

/// A zoom factor within the allowed range, rounded to whole percents.
pub fn clamp_zoom(zoom: f32) -> f32 {
    if !zoom.is_finite() {
        return 1.0;
    }
    (zoom.clamp(MIN_ZOOM, MAX_ZOOM) * 100.0).round() / 100.0
}

impl AgentApp {
    /// Runs every frame, signed in or not: the settings and zoom shortcuts,
    /// the text size, and the settings and error dialogs.
    pub(super) fn settings_frame(&mut self, ctx: &egui::Context) -> Vec<Action> {
        let mut actions = Vec::new();
        // The text size shortcuts below replace egui's, which have no limits and aren't saved.
        if ctx.options(|o| o.zoom_with_keyboard) {
            ctx.options_mut(|o| o.zoom_with_keyboard = false);
        }
        let zoom = clamp_zoom(self.settings.zoom);
        if (ctx.zoom_factor() - zoom).abs() > 0.001 {
            ctx.set_zoom_factor(zoom);
        }
        ctx.input_mut(|i| {
            if i.consume_shortcut(&SETTINGS_SHORTCUT) {
                actions.push(Action::OpenSettings);
            }
            if i.consume_shortcut(&ZOOM_RESET) {
                actions.push(Action::SetZoom(1.0));
            }
            if i.consume_shortcut(&ZOOM_IN) || i.consume_shortcut(&ZOOM_IN_EQUALS) {
                actions.push(Action::SetZoom(zoom + ZOOM_STEP));
            }
            if i.consume_shortcut(&ZOOM_OUT) {
                actions.push(Action::SetZoom(zoom - ZOOM_STEP));
            }
        });

        if self.settings_ui.open {
            // The Hooks page shows the file as it is now.
            if self.settings_ui.section == Section::Hooks {
                self.hooks.refresh();
            }
            let logs_dir = logging::logs_dir();
            let props = views::settings::SettingsProps {
                settings: &self.settings,
                models: &self.models,
                chats_dir: self.chats.dir(),
                logs_dir: logs_dir.as_deref(),
                skills: views::skills_settings::SkillsProps {
                    catalog: &self.skills.catalog,
                    scanning: self.skills.scanning,
                    workdir: self.skills.scanned.as_deref(),
                    disabled: &self.settings.disabled_skills,
                },
                mcp: self.backend.mcp(),
                saved_rules: &self.saved_rules,
                hooks: &self.hooks.config,
                hooks_error: self.hooks.error.as_deref(),
            };
            actions.extend(views::settings::show(ctx, &mut self.settings_ui, props));
        }
        if let Some(dialog) = &mut self.settings_ui.mcp_dialog {
            actions.extend(views::mcp_dialog::show(ctx, dialog, self.backend.mcp()));
        }
        if let Some(alert) = &self.settings_ui.alert {
            actions.extend(views::settings::show_alert(ctx, alert));
        }
        actions
    }

    pub(super) fn set_settings_open(&mut self, open: bool) {
        self.settings_ui.open = open;
        self.settings_ui.zoom_draft = None;
    }

    pub(super) fn set_zoom(&mut self, zoom: f32) {
        self.settings.zoom = clamp_zoom(zoom);
    }

    pub(super) fn set_notifications(&mut self, on: bool) {
        self.settings.notifications = on;
    }

    /// Turns the shell snapshot on or off for commands started from now on,
    /// taking it if it's turned on and wasn't taken yet.
    pub(super) fn set_shell_startup(&mut self, on: bool) {
        self.settings.load_shell_startup = on;
        crate::tools::shell_env::set_enabled(on);
        if on {
            self.backend.warm_shell_snapshot();
        }
    }

    pub(super) fn close_alert(&mut self) {
        self.settings_ui.alert = None;
    }

    fn show_alert(&mut self, title: &str, message: String) {
        self.settings_ui.alert = Some(Alert {
            title: title.into(),
            message,
        });
    }

    /// Asks where to save a chat, then writes it there in `format`.
    pub(super) fn export_chat(&mut self, id: &str, format: ExportFormat) {
        let Some(chat) = self.chats.get(id) else {
            return;
        };
        let contents = match chat.export(format) {
            Ok(contents) => contents,
            Err(e) => return self.show_alert("Couldn't export the chat", e),
        };
        let Some(path) = rfd::FileDialog::new()
            .set_title(format!("Export as {}", format.name()))
            .set_file_name(chat.export_file_name(format))
            .add_filter(format.name(), &[format.extension()])
            .save_file()
        else {
            return; // Cancelled.
        };
        if let Err(e) = std::fs::write(&path, contents) {
            self.show_alert(
                "Couldn't export the chat",
                format!("Could not write {}: {e}", path.display()),
            );
        }
    }

    /// Asks for a JSON export and opens it as a new chat.
    pub(super) fn import_chat(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .set_title("Import chat")
            .add_filter("JSON", &["json"])
            .pick_file()
        else {
            return; // Cancelled.
        };
        match read_export(&path).and_then(|bytes| self.chats.import(&bytes)) {
            Ok(id) => {
                self.persist(&id);
                self.set_settings_open(false);
                self.open_chat(Some(id));
            }
            Err(e) => self.show_alert("Couldn't import the chat", e),
        }
    }

    /// Opens the chats folder in the file manager.
    pub(super) fn reveal_chats_folder(&mut self) {
        let Some(dir) = self.chats.dir().map(Path::to_path_buf) else {
            return;
        };
        if let Err(e) = std::fs::create_dir_all(&dir).and_then(|()| reveal(&dir)) {
            self.show_alert(
                "Couldn't open the folder",
                format!("{}: {e}", dir.display()),
            );
        }
    }

    /// Opens the logs folder in the file manager.
    pub(super) fn reveal_logs_folder(&mut self) {
        let Some(dir) = logging::logs_dir() else {
            return;
        };
        if let Err(e) = std::fs::create_dir_all(&dir).and_then(|()| reveal(&dir)) {
            self.show_alert(
                "Couldn't open the folder",
                format!("{}: {e}", dir.display()),
            );
        }
    }

    pub(super) fn attention(&self) -> Attention {
        let streaming = self.streaming.clone();
        let pending = streaming
            .as_deref()
            .and_then(|id| self.chats.get(id))
            .and_then(|chat| chat.conversation.messages().last())
            .map_or(0, |reply| {
                reply
                    .tools()
                    // Calls Auto mode is still checking may run on their own.
                    .filter(|run| {
                        matches!(run.state, ToolState::Pending | ToolState::Asking)
                            && !run.auto_check.checking()
                    })
                    .count()
            });
        Attention {
            streaming,
            pending,
            tasks_ended: self.tasks.ended_count(),
        }
    }

    /// While the window is in the background, notifies about a turn that
    /// ended or a tool call that now waits for approval since `before`.
    pub(super) fn notify_changes(&self, ctx: &egui::Context, before: Attention) {
        if !self.settings.notifications || ctx.input(|i| i.focused) {
            return;
        }
        let after = self.attention();
        let notice = match (&before.streaming, &after.streaming) {
            (Some(id), None) => self.turn_ended_notice(id),
            (Some(a), Some(b)) if a == b && after.pending > before.pending => {
                self.approval_notice(b)
            }
            _ => None,
        };
        let notice = notice.or_else(|| {
            (after.tasks_ended > before.tasks_ended)
                .then(|| self.task_ended_notice())
                .flatten()
        });
        if let Some((summary, body)) = notice {
            send_notification(summary, body);
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
                egui::UserAttentionType::Informational,
            ));
        }
    }

    fn turn_ended_notice(&self, id: &str) -> Option<(String, String)> {
        let chat = self.chats.get(id)?;
        let reply = chat.conversation.messages().last()?;
        let summary = match &reply.status {
            Status::Done => "Reply finished",
            Status::Incomplete(_) => "Reply ended early",
            Status::RoundLimit(_) => "Reply paused: click Continue to let it go on",
            Status::Failed(_) => "Reply failed",
            // Stopped by the user, or still going.
            Status::Stopped | Status::Streaming => return None,
        };
        let text = reply.text();
        let body = if text.trim().is_empty() {
            chat.title.clone()
        } else {
            format!("{}: {}", chat.title, text.trim())
        };
        Some((summary.into(), shorten(&body)))
    }

    fn task_ended_notice(&self) -> Option<(String, String)> {
        let task = self.tasks.last_ended()?;
        // The user stopped it themselves.
        if matches!(task.status, TaskStatus::Stopped { by_model: false }) {
            return None;
        }
        let title = self
            .chats
            .get(&task.chat_id)
            .map_or("", |chat| chat.title.as_str());
        let summary = match task.kind {
            TaskKind::Shell => "Background command ended",
            TaskKind::Agent => "Sub-agent finished",
        };
        let body = format!("{title}: {} {}", task.id, task.status_text());
        Some((summary.into(), shorten(&body)))
    }

    fn approval_notice(&self, id: &str) -> Option<(String, String)> {
        let chat = self.chats.get(id)?;
        let run = chat
            .conversation
            .messages()
            .last()?
            .tools()
            .filter(|run| matches!(run.state, ToolState::Pending | ToolState::Asking))
            .last()?;
        let what = run.command.lines().next().unwrap_or_default();
        let summary = if run.state == ToolState::Asking {
            "Question for you"
        } else {
            "Approval needed"
        };
        Some((summary.into(), shorten(&format!("{}: {what}", chat.title))))
    }
}

/// `text` on one line, cut to fit a notification.
fn shorten(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= NOTIFICATION_MAX_CHARS {
        return line;
    }
    let cut: String = line.chars().take(NOTIFICATION_MAX_CHARS - 1).collect();
    format!("{}…", cut.trim_end())
}

/// Shows a native notification. Sent from a thread, since looking up how to
/// send it can take a moment on some systems.
fn send_notification(summary: String, body: String) {
    std::thread::spawn(move || {
        let result = notify_rust::Notification::new()
            .appname("agent-rs")
            .summary(&summary)
            .body(&body)
            .show();
        if let Err(e) = result {
            logging::warn!("Could not show a notification: {e}");
        }
    });
}

/// Opens `dir` in the system file manager.
fn reveal(dir: &Path) -> std::io::Result<()> {
    let program = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(windows) {
        "explorer"
    } else {
        "xdg-open"
    };
    let mut child = std::process::Command::new(program).arg(dir).spawn()?;
    // Reap it once it exits.
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_zoom() {
        assert_eq!(clamp_zoom(1.0), 1.0);
        assert_eq!(clamp_zoom(0.5), MIN_ZOOM);
        assert_eq!(clamp_zoom(3.0), MAX_ZOOM);
        assert_eq!(clamp_zoom(1.1 + 0.1), 1.2);
        assert_eq!(clamp_zoom(f32::NAN), 1.0);
    }

    #[test]
    fn shortens_notification_text() {
        assert_eq!(shorten("a\n  b"), "a b");
        let long = shorten(&"x".repeat(500));
        assert_eq!(long.chars().count(), NOTIFICATION_MAX_CHARS);
        assert!(long.ends_with('…'));
    }
}
