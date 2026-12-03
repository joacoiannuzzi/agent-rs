//! Tools the model can call.

pub mod files;
pub mod patch;
pub mod shell;

use serde_json::{Value, json};

/// Tool definitions sent with every chat request. `freeform` sends
/// `apply_patch` as a custom tool (raw patch text) instead of a function.
pub fn specs(freeform: bool) -> Vec<Value> {
    let apply_patch = if freeform {
        patch::freeform_spec()
    } else {
        patch::function_spec()
    };
    let mut specs = vec![shell::spec(), apply_patch];
    specs.extend(files::specs());
    specs.push(web_search_spec());
    specs
}

/// The Responses API's built-in web search; the server runs it, not the app.
fn web_search_spec() -> Value {
    json!({ "type": "web_search", "external_web_access": true })
}
