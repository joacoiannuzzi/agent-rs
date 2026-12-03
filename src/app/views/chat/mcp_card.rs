//! The body of an MCP tool call's card: the server and tool, and the arguments.

use eframe::egui::{self, RichText};

use super::PartKey;
use crate::app::theme;
use crate::conversation::{ToolRun, ToolState};

/// The server and tool on one line, then the arguments, open while the call
/// waits for approval.
pub(super) fn body(ui: &mut egui::Ui, key: PartKey<'_>, run: &ToolRun) {
    let muted = theme::muted(ui.visuals());
    ui.add(
        egui::Label::new(RichText::new(&run.command).monospace())
            .selectable(true)
            .wrap(),
    );
    let arguments = pretty_arguments(&run.arguments);
    if arguments.is_empty() {
        return;
    }
    egui::CollapsingHeader::new(RichText::new("Arguments").small().color(muted))
        .id_salt(("mcp-arguments", key))
        .open(run.state.eq(&ToolState::Pending).then_some(true))
        .default_open(false)
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(("mcp-arguments-scroll", key))
                .max_height(240.0)
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(RichText::new(arguments).monospace().size(13.0))
                            .selectable(true)
                            .wrap(),
                    );
                });
        });
}

/// The arguments as indented JSON; empty when there are none.
fn pretty_arguments(arguments: &str) -> String {
    match serde_json::from_str::<serde_json::Value>(arguments) {
        Ok(serde_json::Value::Object(fields)) if fields.is_empty() => String::new(),
        Ok(value) => serde_json::to_string_pretty(&value).unwrap_or_else(|_| arguments.into()),
        Err(_) => arguments.trim().to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_arguments() {
        assert_eq!(pretty_arguments("{}"), "");
        assert_eq!(pretty_arguments(""), "");
        assert_eq!(pretty_arguments("{\"a\":1}"), "{\n  \"a\": 1\n}");
        assert_eq!(pretty_arguments(" not json "), "not json");
    }
}
