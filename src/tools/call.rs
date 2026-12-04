//! Decodes model tool calls and normalizes the tools shared by both agent loops.
//! Execution, approval and UI-only tools remain the caller's responsibility.

use serde_json::Value;

use super::{files, patch, shell};
use crate::{mcp, skills};

/// The original wire call, retained for hooks and matching its output.
pub struct ParsedCall {
    pub call_id: String,
    pub name: String,
    pub arguments: String,
    pub custom: bool,
}

impl ParsedCall {
    /// Reads function and custom calls; other output items are not tool calls.
    pub fn from_item(item: &Value) -> Option<Self> {
        let custom = match item["type"].as_str()? {
            "function_call" => false,
            "custom_tool_call" => true,
            _ => return None,
        };
        Some(Self {
            call_id: item["call_id"].as_str()?.to_owned(),
            name: item["name"].as_str().unwrap_or_default().to_owned(),
            arguments: if custom {
                item["input"].as_str().unwrap_or_default()
            } else {
                item["arguments"].as_str().unwrap_or("{}")
            }
            .to_owned(),
            custom,
        })
    }
}

/// A validated shared tool, or a call left to the loop's own tool registry.
pub enum NormalizedCall {
    Shell(shell::ShellCall),
    Patch {
        text: String,
        workdir: Option<String>,
    },
    File(files::FileCall),
    Skill(String),
    Mcp,
    Other,
}

/// Validates arguments once, including patches hidden in shell commands.
/// A relative workdir stays relative until the executing loop supplies its folder.
pub fn normalize(name: &str, arguments: &str, custom: bool) -> Result<NormalizedCall, String> {
    let checked_patch = |text: String, workdir: Option<String>| {
        patch::parse(&text).map_err(|e| format!("Invalid patch: {e}"))?;
        Ok(NormalizedCall::Patch { text, workdir })
    };
    match (name, custom) {
        (shell::NAME, false) => {
            let call = shell::ShellCall::parse(arguments)?;
            match patch::patch_from_shell_command(&call.cmd) {
                Some(text) => checked_patch(text, call.workdir),
                None => Ok(NormalizedCall::Shell(call)),
            }
        }
        (patch::NAME, true) => checked_patch(arguments.to_owned(), None),
        (patch::NAME, false) => checked_patch(patch::patch_from_arguments(arguments)?, None),
        (name, false) if files::NAMES.contains(&name) => {
            files::FileCall::parse(name, arguments).map(NormalizedCall::File)
        }
        (skills::tool::NAME, false) => skills::tool::parse(arguments).map(NormalizedCall::Skill),
        (name, false) if name.starts_with(mcp::PREFIX) => {
            mcp::parse_arguments(arguments)?;
            Ok(NormalizedCall::Mcp)
        }
        _ => Ok(NormalizedCall::Other),
    }
}

#[cfg(test)]
mod tests;
