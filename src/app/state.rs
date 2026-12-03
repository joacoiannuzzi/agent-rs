use std::sync::Arc;

use eframe::egui;

use super::composer_state::{PendingAttachment, PromptHistory};
use crate::codex::ModelInfo;

pub enum LoginState {
    Idle {
        error: Option<String>,
    },
    /// Waiting for the browser; `url` arrives once the callback server is up.
    Waiting {
        url: Option<String>,
    },
}

pub enum ModelsState {
    Loading,
    Ready(Vec<ModelInfo>),
    Failed(String),
}

impl ModelsState {
    /// The models offered, once loaded.
    pub fn list(&self) -> &[ModelInfo] {
        match self {
            ModelsState::Ready(models) => models,
            _ => &[],
        }
    }

    pub fn find(&self, slug: &str) -> Option<&ModelInfo> {
        match self {
            ModelsState::Ready(models) => models.iter().find(|m| m.slug == slug),
            _ => None,
        }
    }
}

/// A dialog about one chat.
pub enum ChatDialog {
    Rename { id: String, text: String },
    Delete { id: String, title: String },
}

/// The sidebar's chat search.
#[derive(Default)]
pub struct Search {
    pub query: String,
    pub focus: bool,
}

#[derive(Default)]
pub struct Composer {
    pub text: String,
    pub focus: bool,
    pub history: PromptHistory,
    pub attachments: Vec<PendingAttachment>,
    /// The text as last laid out, to tell which line the cursor is on.
    pub galley: Option<Arc<egui::Galley>>,
}
