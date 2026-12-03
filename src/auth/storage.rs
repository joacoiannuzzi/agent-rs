//! Persists tokens to `<config dir>/agent-rs/auth.json`, readable only by the user.

use std::fs;
use std::path::PathBuf;

use super::tokens::Tokens;
use crate::fs_util::write_private;

fn auth_path() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("agent-rs").join("auth.json"))
}

pub fn load() -> Option<Tokens> {
    let bytes = fs::read(auth_path()?).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub fn save(tokens: &Tokens) -> Result<(), String> {
    let path = auth_path().ok_or("Could not find a config directory to store the session.")?;
    let json = serde_json::to_vec_pretty(tokens).map_err(|e| e.to_string())?;
    write_private(&path, &json)
}

pub fn delete() {
    if let Some(path) = auth_path() {
        let _ = fs::remove_file(path);
    }
}
