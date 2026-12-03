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
    pub fn find(&self, slug: &str) -> Option<&ModelInfo> {
        match self {
            ModelsState::Ready(models) => models.iter().find(|m| m.slug == slug),
            _ => None,
        }
    }
}

#[derive(Default)]
pub struct Composer {
    pub text: String,
    pub focus: bool,
}
