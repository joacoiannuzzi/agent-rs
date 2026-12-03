//! The small menu next to "Always allow" on an approval card: run the call
//! now and save a rule so it, or calls like it, never ask again in this
//! project (kept between launches).

use eframe::egui::{self, RichText, vec2};

use crate::app::action::Action;
use crate::app::agent::saved::RuleAction;
use crate::app::theme::{self, Icon};
use crate::conversation::{ToolKind, ToolRun};
use crate::permissions::saved::{Rule, prefix_choices};

/// What the menu's button is called, for screen readers and tests.
pub const BUTTON_LABEL: &str = "Always allow in this project";

/// The chevron button and its menu, for shell commands and MCP tools.
pub fn menu(ui: &mut egui::Ui, run: &ToolRun) -> Option<Action> {
    if !matches!(run.kind, ToolKind::Shell | ToolKind::Mcp) {
        return None;
    }
    let height = ui.spacing().interact_size.y;
    let response = ui
        .add(egui::Button::new("").min_size(vec2(22.0, height)))
        .on_hover_text("Always allow in this project, for good…");
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, BUTTON_LABEL));
    let color = theme::palette(ui.visuals()).text;
    theme::paint_icon(ui, Icon::ChevronDown, response.rect.center(), 12.0, color);

    let mut choice = None;
    egui::Popup::menu(&response)
        .align(egui::RectAlign::BOTTOM_START)
        .show(|ui| {
            ui.set_min_width(240.0);
            ui.label(
                RichText::new("Run it now, and from now on in this project:")
                    .small()
                    .color(theme::muted(ui.visuals())),
            );
            ui.add_space(2.0);
            for (label, hover, rule, everywhere) in options(run) {
                let response = theme::menu_item(ui, None, &label, false);
                if response.on_hover_text(hover).clicked() {
                    choice = Some((rule, everywhere));
                }
            }
        });
    choice.map(|(rule, everywhere)| {
        Action::SavedRule(RuleAction::Allow {
            call_id: run.call_id.clone(),
            rule,
            everywhere,
        })
    })
}

/// The menu's entries: label, hover text, the rule, and whether it applies
/// in every folder.
fn options(run: &ToolRun) -> Vec<(String, &'static str, Rule, bool)> {
    if run.kind == ToolKind::Mcp {
        let tool = || Rule::Tool {
            function: run.name.clone(),
        };
        return vec![
            (
                "This tool".to_owned(),
                "Run this tool, with any arguments, without asking in chats working in this \
                 folder, from now on.",
                tool(),
                false,
            ),
            (
                "This tool, in every folder".to_owned(),
                "Run this tool, with any arguments, without asking in every chat, from now on.",
                tool(),
                true,
            ),
        ];
    }
    let mut options = vec![(
        "This exact command".to_owned(),
        "Run this exact command without asking when it runs in this folder or inside it, \
         from now on.",
        Rule::Command {
            command: run.command.clone(),
        },
        false,
    )];
    for prefix in prefix_choices(&run.command) {
        options.push((
            format!("Commands starting with “{prefix}”"),
            "Run single commands that start with these words without asking in this folder, \
             from now on. Commands joined with ;, && or pipes, with redirects or $(…), and \
             risky ones (like force-pushing or deleting broad paths) still ask.",
            Rule::Prefix { prefix },
            false,
        ));
    }
    options
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::ToolState;

    fn run(kind: ToolKind, name: &str, command: &str) -> ToolRun {
        ToolRun {
            call_id: "c1".into(),
            name: name.into(),
            arguments: "{}".into(),
            kind,
            custom: false,
            command: command.into(),
            workdir: None,
            state: ToolState::Pending,
            output: String::new(),
            exit_code: None,
            result: None,
            auto_approved: false,
            auto_check: Default::default(),
            task: None,
            image: None,
        }
    }

    #[test]
    fn offers_exact_and_prefix_rules_for_commands() {
        let options = options(&run(ToolKind::Shell, "exec_command", "cargo test --lib"));
        let labels: Vec<&str> = options.iter().map(|o| o.0.as_str()).collect();
        assert_eq!(
            labels,
            [
                "This exact command",
                "Commands starting with “cargo test”",
                "Commands starting with “cargo”"
            ]
        );
        assert!(options.iter().all(|o| !o.3));
        let compound = options_for("cargo test && rm -rf x");
        assert_eq!(compound, ["This exact command"]);
    }

    fn options_for(command: &str) -> Vec<String> {
        options(&run(ToolKind::Shell, "exec_command", command))
            .into_iter()
            .map(|o| o.0)
            .collect()
    }

    #[test]
    fn offers_project_and_every_folder_for_tools() {
        let options = options(&run(ToolKind::Mcp, "mcp__fs__write", "{}"));
        assert_eq!(options.len(), 2);
        assert_eq!(
            options[0].2,
            Rule::Tool {
                function: "mcp__fs__write".into()
            }
        );
        assert!(!options[0].3 && options[1].3);
    }
}
