use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// How many recently used folders are remembered.
const RECENT_WORKDIRS: usize = 8;

/// User preferences saved between runs (never credentials).
#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub model: String,
    pub effort: Option<String>,
    pub sidebar_open: bool,
    /// The conversation info panel on the right is shown.
    pub inspector_open: bool,
    /// Light or dark; `None` follows the system.
    pub theme: Option<eframe::egui::Theme>,
    /// Text size, as an egui zoom factor (1.0 is 100%).
    pub zoom: f32,
    /// Notify when a reply finishes or a command needs approval while the window is in the background.
    pub notifications: bool,
    /// The folder new chats work in; `None` is the home directory.
    pub default_workdir: Option<PathBuf>,
    /// Folders chosen for chats, most recent first.
    pub recent_workdirs: Vec<PathBuf>,
    /// After a reply, guess the next message and show it in the empty message box.
    pub suggest_next: bool,
    /// Names of skills turned off in Settings; every other skill found is on.
    pub disabled_skills: Vec<String>,
    /// The model Auto mode checks calls with; `None` picks a small one.
    pub classifier_model: Option<String>,
    /// Send the AGENTS.md and CLAUDE.md files that apply to a chat's folder
    /// to the model with the system prompt.
    pub project_instructions: bool,
    /// Run commands and MCP servers with what the shell's startup files
    /// (~/.zshrc, ~/.bashrc) set up, captured once per run; off runs them in
    /// a login shell, which skips those files.
    pub load_shell_startup: bool,
    /// Offer the model the `computer` tool: screenshots of the screen, and the
    /// mouse and keyboard.
    pub computer_use: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            model: String::new(),
            effort: None,
            sidebar_open: true,
            inspector_open: false,
            theme: None,
            zoom: 1.0,
            notifications: true,
            default_workdir: None,
            recent_workdirs: Vec::new(),
            suggest_next: true,
            disabled_skills: Vec::new(),
            classifier_model: None,
            project_instructions: true,
            load_shell_startup: true,
            computer_use: false,
        }
    }
}

impl Settings {
    pub fn load(storage: Option<&dyn eframe::Storage>) -> Self {
        storage
            .and_then(|s| eframe::get_value(s, eframe::APP_KEY))
            .unwrap_or_default()
    }

    pub fn save(&self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, eframe::APP_KEY, self);
    }
}

impl Settings {
    /// Puts `dir` at the top of the recent folders.
    pub fn remember_workdir(&mut self, dir: &Path) {
        self.recent_workdirs.retain(|d| d != dir);
        self.recent_workdirs.insert(0, dir.to_owned());
        self.recent_workdirs.truncate(RECENT_WORKDIRS);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_shell_startup_files_by_default() {
        assert!(Settings::default().load_shell_startup);
        let old: Settings = serde_json::from_str("{}").unwrap();
        assert!(old.load_shell_startup);
        let off: Settings = serde_json::from_str(r#"{"load_shell_startup":false}"#).unwrap();
        assert!(!off.load_shell_startup);
    }

    #[test]
    fn computer_use_starts_off() {
        assert!(!Settings::default().computer_use);
        let old: Settings = serde_json::from_str("{}").unwrap();
        assert!(!old.computer_use);
    }

    #[test]
    fn remembers_recent_folders_newest_first() {
        let mut settings = Settings::default();
        for i in 0..10 {
            settings.remember_workdir(Path::new(&format!("/d{i}")));
        }
        settings.remember_workdir(Path::new("/d5"));
        assert_eq!(settings.recent_workdirs.len(), RECENT_WORKDIRS);
        assert_eq!(settings.recent_workdirs[0], Path::new("/d5"));
        assert_eq!(settings.recent_workdirs[1], Path::new("/d9"));
        assert_eq!(
            settings
                .recent_workdirs
                .iter()
                .filter(|d| *d == Path::new("/d5"))
                .count(),
            1
        );
    }
}
