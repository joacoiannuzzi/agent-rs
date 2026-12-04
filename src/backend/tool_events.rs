//! Carries foreground tool results together with their immutable chat and turn owner.

use super::{BackendEvent, Emitter, TaskId};
use crate::hooks::PreOutcome;
use crate::mcp::McpOutput;
use crate::permissions::Decision;
use crate::tools::{files::FileOutput, patch::PatchOutput, shell::ShellOutput};
use crate::turn::Operation;

pub enum ToolEvent {
    Output(String),
    ShellFinished(ShellOutput),
    PatchFinished(PatchOutput),
    FileFinished(FileOutput),
    McpFinished(McpOutput),
    Reviewed {
        id: TaskId,
        result: Result<Decision, String>,
    },
    WaitElapsed,
    PreHooks(PreOutcome),
    PostHooks(Option<String>),
}

/// The owner is captured by the worker, including non-cancellable blocking workers.
#[derive(Clone)]
pub(super) struct ToolEmitter {
    emitter: Emitter,
    operation: Operation,
}

impl ToolEmitter {
    pub(super) fn new(emitter: Emitter, operation: Operation) -> Self {
        Self { emitter, operation }
    }

    pub(super) fn send(&self, event: ToolEvent) {
        self.emitter.send(BackendEvent::Tool {
            operation: self.operation.clone(),
            event,
        });
    }
}
