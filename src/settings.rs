use serde::{Deserialize, Serialize};

/// User preferences saved between runs (never credentials).
#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub model: String,
    pub effort: Option<String>,
    pub sidebar_open: bool,
    /// Light or dark; `None` follows the system.
    pub theme: Option<eframe::egui::Theme>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            model: String::new(),
            effort: None,
            sidebar_open: true,
            theme: None,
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
