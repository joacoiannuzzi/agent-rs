//! Tools the model can call.

pub mod ask;
pub mod call;
pub mod computer;
pub mod files;
pub mod image;
pub mod patch;
pub mod plan;
pub mod shell;
pub mod shell_env;
pub mod tasks;
pub mod terminal;
pub mod ui;

use serde_json::{Value, json};

/// Tool definitions sent with every chat request. `freeform` sends
/// `apply_patch` as a custom tool (raw patch text) instead of a function;
/// `computer` adds the `computer` tool, when computer use is on.
pub fn specs(freeform: bool, computer: bool) -> Vec<Value> {
    let apply_patch = if freeform {
        patch::freeform_spec()
    } else {
        patch::function_spec()
    };
    let mut specs = vec![shell::spec(true), apply_patch];
    specs.extend(files::specs());
    specs.push(web_search_spec());
    specs.extend(ui::specs());
    specs.extend(tasks::specs());
    if computer {
        specs.push(computer::spec());
    }
    specs
}

/// Tool definitions for a sub-agent: reading files and searching the web,
/// plus commands and patches when `can_change` (they may still be refused
/// when called). No background tasks, sub-agents or interface tools.
pub fn agent_specs(freeform: bool, can_change: bool) -> Vec<Value> {
    let mut specs = files::specs();
    specs.push(web_search_spec());
    if can_change {
        specs.push(shell::spec(false));
        specs.push(if freeform {
            patch::freeform_spec()
        } else {
            patch::function_spec()
        });
    }
    specs
}

/// The Responses API's built-in web search; the server runs it, not the app.
fn web_search_spec() -> Value {
    json!({ "type": "web_search", "external_web_access": true })
}
