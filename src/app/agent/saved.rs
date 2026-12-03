//! Saved "always allow" rules in the agent loop: saving one from an approval
//! card, removing one in Settings, and running waiting calls a rule covers.
//! Rules apply in Ask and Auto mode before the Auto-mode checks; patches and
//! typing into commands are never saved.

use super::command_dir;
use crate::app::AgentApp;
use crate::conversation::{ToolKind, ToolRun, ToolState};
use crate::permissions::saved::{Rule, Scope, canonical_folder};

/// A change to the saved rules, from an approval card or Settings.
pub enum RuleAction {
    /// Run the waiting call now and save `rule` for the chat's folder, or for
    /// every folder.
    Allow {
        call_id: String,
        rule: Rule,
        everywhere: bool,
    },
    /// Forget a saved rule.
    Remove(Scope, Rule),
}

impl AgentApp {
    pub(in crate::app) fn on_rule_action(&mut self, action: RuleAction) {
        match action {
            RuleAction::Allow {
                call_id,
                rule,
                everywhere,
            } => self.save_rule_and_run(&call_id, rule, everywhere),
            RuleAction::Remove(scope, rule) => {
                if let Err(e) = self.saved_rules.remove(&scope, &rule) {
                    self.notice = Some(e);
                }
            }
        }
    }

    /// Saves `rule` for the streaming chat's folder (or every folder), then
    /// runs the waiting call and any others the rules now cover.
    fn save_rule_and_run(&mut self, call_id: &str, rule: Rule, everywhere: bool) {
        let Some(chat_id) = self.streaming.clone() else {
            return;
        };
        let waiting = self
            .streaming_reply()
            .and_then(|reply| reply.tool_mut(call_id))
            .is_some_and(|run| {
                run.state == ToolState::Pending
                    && matches!(run.kind, ToolKind::Shell | ToolKind::Mcp)
            });
        if !waiting {
            return;
        }
        let folder = self.workdir_for(Some(&chat_id));
        let scope = if everywhere {
            Scope::Everywhere
        } else {
            match canonical_folder(&folder) {
                Some(folder) => Scope::Folder(folder),
                None => {
                    self.notice = Some(format!("Could not find the folder {}.", folder.display()));
                    return;
                }
            }
        };
        if let Err(e) = self.saved_rules.add(scope, rule) {
            self.notice = Some(e);
        }
        self.run_tool(call_id, false);
        self.run_saved_rule_tools();
    }

    /// Runs the waiting shell commands and MCP tools that a saved rule
    /// covers, noting the rule on their card.
    pub(super) fn run_saved_rule_tools(&mut self) {
        let Some(chat_id) = self.streaming.clone() else {
            return;
        };
        let folder = self.workdir_for(Some(&chat_id));
        let covered: Vec<(String, String)> = self
            .streaming_reply()
            .map(|reply| {
                reply
                    .tools()
                    .filter(|run| run.state == ToolState::Pending)
                    .cloned()
                    .collect::<Vec<ToolRun>>()
            })
            .unwrap_or_default()
            .into_iter()
            .filter_map(|run| {
                let reason = match run.kind {
                    ToolKind::Shell => self.saved_rules.allows_command(
                        &run.command,
                        &command_dir(&run, &folder),
                        &folder,
                    ),
                    ToolKind::Mcp => self.saved_rules.allows_tool(&run.name, &folder),
                    _ => None,
                };
                reason.map(|reason| (run.call_id, reason))
            })
            .collect();
        for (call_id, reason) in covered {
            self.update_tool(&call_id, |run| run.auto_check.reason = Some(reason));
            self.run_tool(&call_id, true);
        }
    }
}
