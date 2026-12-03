//! Tools the model can call.

pub mod shell;

use serde_json::Value;

/// Tool definitions sent with every chat request.
pub fn specs() -> Vec<Value> {
    vec![shell::spec()]
}
