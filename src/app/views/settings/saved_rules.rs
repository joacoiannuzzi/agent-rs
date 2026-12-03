//! The saved "always allow" rules in Settings → Chats: each folder's rules,
//! with a button to remove each one.

use std::path::Path;

use eframe::egui::{self, Align, Layout, RichText};

use super::{SettingsProps, heading, hint};
use crate::app::action::Action;
use crate::app::agent::saved::RuleAction;
use crate::mcp::Server;
use crate::permissions::saved::{Rule, SavedRules, Scope};

pub(super) fn show(ui: &mut egui::Ui, props: &SettingsProps<'_>, actions: &mut Vec<Action>) {
    heading(ui, "Always allowed in projects");
    let rules: &SavedRules = props.saved_rules;
    if rules.is_empty() {
        hint(
            ui,
            "Nothing saved yet. On a command or MCP tool waiting for approval, open the menu \
             next to Always allow to run it without asking in that project from now on.",
        );
    }
    for (scope, list) in rules.groups() {
        ui.add_space(4.0);
        let (title, hover) = scope_text(&scope);
        ui.label(RichText::new(title).strong()).on_hover_text(hover);
        for rule in list {
            ui.horizontal(|ui| {
                let (label, hover) = describe(rule, props.mcp.servers());
                ui.add(egui::Label::new(label).truncate())
                    .on_hover_text(hover);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .small_button("Remove")
                        .on_hover_text("Ask again before running this")
                        .clicked()
                    {
                        actions.push(Action::SavedRule(RuleAction::Remove(
                            scope.clone(),
                            rule.clone(),
                        )));
                    }
                });
            });
        }
    }
    hint(
        ui,
        "A folder's rules also apply in the folders inside it. Commands joined with ;, && or \
         pipes never match a prefix, and risky commands (like force-pushing or deleting broad \
         paths) still ask. Patches always ask.",
    );
    if let Some(path) = SavedRules::default_path() {
        hint(ui, &format!("Saved in {}", path.display()));
    }
}

/// A scope's title and hover text.
pub(in crate::app::views) fn scope_text(scope: &Scope) -> (String, String) {
    match scope {
        Scope::Everywhere => (
            "Every folder".to_owned(),
            "These apply in every chat.".to_owned(),
        ),
        Scope::Folder(folder) => (short_path(folder), folder.display().to_string()),
    }
}

/// A rule as a short label and a longer hover text. MCP tools are named
/// `server › tool` when their server is configured.
pub(in crate::app::views) fn describe(rule: &Rule, servers: &[Server]) -> (RichText, String) {
    match rule {
        Rule::Command { command } => (
            RichText::new(command).monospace().size(12.0),
            format!("This exact command:\n{command}"),
        ),
        Rule::Prefix { prefix } => (
            RichText::new(format!("{prefix} …")).monospace().size(12.0),
            format!("Single commands starting with `{prefix}`"),
        ),
        Rule::Tool { function } => {
            let name = servers
                .iter()
                .flat_map(|s| &s.tools)
                .find(|t| t.function == *function)
                .map(|t| format!("{} › {}", t.server, t.def.name));
            match name {
                Some(name) => (RichText::new(&name), format!("MCP tool {name}")),
                None => (
                    RichText::new(function).monospace().size(12.0),
                    "MCP tool (its server isn't connected)".to_owned(),
                ),
            }
        }
    }
}

/// `dir` with the home directory written as `~`.
fn short_path(dir: &Path) -> String {
    let rest = dirs::home_dir().and_then(|home| dir.strip_prefix(home).ok().map(Path::to_owned));
    match rest {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~/{}", rest.display()),
        None => dir.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_rules() {
        let (label, hover) = describe(
            &Rule::Prefix {
                prefix: "cargo test".into(),
            },
            &[],
        );
        assert_eq!(label.text(), "cargo test …");
        assert!(hover.contains("cargo test"));
        let (label, _) = describe(
            &Rule::Tool {
                function: "mcp__fs__write".into(),
            },
            &[],
        );
        assert_eq!(label.text(), "mcp__fs__write");
        assert_eq!(scope_text(&Scope::Everywhere).0, "Every folder");
    }
}
