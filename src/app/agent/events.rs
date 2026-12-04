//! Routes tool events by their original owner; stale effects are kept, stale replies ignored.

use crate::app::AgentApp;
use crate::backend::ToolEvent;
use crate::checkpoints::FileChange;
use crate::turn::{Operation, TurnController};

/// Separates persistent effects from permission to update the live reply.
struct Delivery {
    operation: Operation,
    changes: Vec<FileChange>,
    current: Option<ToolEvent>,
}

fn route(turn: &TurnController, operation: Operation, mut event: ToolEvent) -> Delivery {
    let changes = match &mut event {
        ToolEvent::PatchFinished(output) => std::mem::take(&mut output.changes),
        _ => Vec::new(),
    };
    let current = turn.owns(&operation.turn).then_some(event);
    Delivery {
        operation,
        changes,
        current,
    }
}

impl AgentApp {
    pub(in crate::app) fn on_tool_event(&mut self, operation: Operation, event: ToolEvent) {
        // Effect delivery is independent of turn lifetime. In particular a
        // blocking patch can finish after Stop, after another turn starts, or
        // while no chat is streaming at all.
        let Delivery {
            operation,
            changes,
            current,
        } = route(&self.turn, operation, event);
        self.record_patch(&operation, &changes);
        let Some(event) = current else {
            return;
        };
        let call_id = &operation.call_id;
        match event {
            ToolEvent::Output(chunk) => self.on_tool_output(call_id, &chunk),
            ToolEvent::ShellFinished(output) => self.on_tool_finished(call_id, output),
            ToolEvent::PatchFinished(output) => self.on_patch_finished(call_id, output),
            ToolEvent::FileFinished(output) => self.on_file_tool_finished(call_id, output),
            ToolEvent::McpFinished(output) => self.on_mcp_tool_finished(call_id, output),
            ToolEvent::Reviewed { id, result } => self.on_reviewed(id, call_id, result),
            ToolEvent::WaitElapsed => self.on_task_wait_elapsed(call_id),
            ToolEvent::PreHooks(outcome) => self.on_pre_tool_hooks(call_id, outcome),
            ToolEvent::PostHooks(note) => self.on_post_tool_hooks(call_id, note),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::{files::FileOutput, patch::PatchOutput, shell::ShellOutput};

    #[test]
    fn late_patch_keeps_original_effect_owner_with_or_without_a_new_turn() {
        for next_chat in [None, Some("B"), Some("A")] {
            let mut turn = TurnController::default();
            turn.begin("A".into());
            let original = turn.operation("same-call").unwrap();
            turn.finish();
            if let Some(chat) = next_chat {
                turn.begin(chat.into());
            }
            let dir = crate::checkpoints::tests::temp_dir("route-late-effects");
            let output = crate::tools::patch::apply(
                "*** Begin Patch\n*** Add File: file\n+data\n*** End Patch",
                &dir,
            );
            assert!(output.success);
            let delivery = route(&turn, original.clone(), ToolEvent::PatchFinished(output));
            assert_eq!(delivery.operation, original);
            assert_eq!(delivery.changes.len(), 1);
            assert!(delivery.current.is_none());
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn stopped_turn_results_cannot_change_a_reused_call_in_the_next_turn() {
        let mut turn = TurnController::default();
        turn.begin("A".into());
        let original = turn.operation("same-call").unwrap();
        turn.finish();
        turn.begin("B".into());
        let events = vec![
            ToolEvent::Output("late chunk".into()),
            ToolEvent::ShellFinished(ShellOutput::error("late shell".into())),
            ToolEvent::FileFinished(FileOutput::error("late read".into())),
            ToolEvent::McpFinished(crate::mcp::McpOutput::error("late MCP")),
            ToolEvent::Reviewed {
                id: 1,
                result: Err("late review".into()),
            },
            ToolEvent::WaitElapsed,
            ToolEvent::PreHooks(crate::hooks::PreOutcome::Allow),
            ToolEvent::PostHooks(Some("late hook".into())),
        ];
        for event in events {
            let delivery = route(&turn, original.clone(), event);
            assert!(delivery.current.is_none());
            assert!(delivery.changes.is_empty());
        }
        let current = turn.operation("same-call").unwrap();
        let delivery = route(&turn, current, ToolEvent::Output("current chunk".into()));
        assert!(matches!(delivery.current, Some(ToolEvent::Output(_))));
    }

    #[test]
    fn failed_partial_patch_effects_are_preserved_too() {
        let mut turn = TurnController::default();
        turn.begin("A".into());
        let operation = turn.operation("patch").unwrap();
        let dir = crate::checkpoints::tests::temp_dir("route-partial-effects");
        let applied = crate::tools::patch::apply(
            "*** Begin Patch\n*** Add File: file\n+data\n*** End Patch",
            &dir,
        );
        let output = PatchOutput {
            success: false,
            summary: "failed after a write".into(),
            ..applied
        };
        let delivery = route(&turn, operation, ToolEvent::PatchFinished(output));
        assert_eq!(delivery.changes.len(), 1);
        assert!(matches!(
            delivery.current,
            Some(ToolEvent::PatchFinished(_))
        ));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
