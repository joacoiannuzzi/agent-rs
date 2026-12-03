//! What the transcript shows about the files the agent's patches changed: the
//! review and revert buttons on a turn's message, the note on reverted turns
//! and the review button on a patch card.

use std::collections::HashMap;

use eframe::egui::{self, Align, Layout, RichText};

use crate::app::action::Action;
use crate::app::checkpoints::CheckpointAction;
use crate::app::theme;
use crate::checkpoints::Reverted;

/// File changes of the open chat, by turn and by patch call, gathered by the
/// app each frame.
#[derive(Default)]
pub struct TurnChanges {
    /// By the index of the user message that starts the turn.
    pub turns: HashMap<usize, TurnState>,
    /// By patch call id, for calls whose changes were recorded.
    pub patches: HashMap<String, PatchState>,
}

/// One turn's file changes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TurnState {
    /// Files it changed.
    pub files: usize,
    pub reverted: Reverted,
    /// Some of its changes can still be put back.
    pub can_revert: bool,
}

/// One patch call's recorded changes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PatchState {
    pub reverted: Reverted,
}

/// The review action for a turn's message.
pub fn review(message: usize) -> Action {
    Action::Checkpoint(CheckpointAction::ReviewTurn(message))
}

/// The revert action for a turn's message.
pub fn revert(message: usize) -> Action {
    Action::Checkpoint(CheckpointAction::AskRevert(message))
}

/// Tooltip for the review button.
pub fn review_tooltip(turn: &TurnState) -> String {
    match turn.files {
        1 => "Review changes (1 file)".into(),
        n => format!("Review changes ({n} files)"),
    }
}

/// Tooltip for the revert button.
pub const REVERT_TOOLTIP: &str = "Revert changes: put the files this turn's patches changed back \
     the way they were before it. Changes made by shell commands aren't tracked.";

/// A small line under a user message whose turn's changes were reverted.
pub fn reverted_note(ui: &mut egui::Ui, turn: &TurnState) {
    let text = match turn.reverted {
        Reverted::None => return,
        Reverted::Some => "Some file changes reverted",
        Reverted::All => "File changes reverted",
    };
    ui.with_layout(Layout::top_down(Align::Max), |ui| {
        ui.add_space(4.0);
        ui.label(
            RichText::new(text)
                .small()
                .italics()
                .color(theme::muted(ui.visuals())),
        )
        .on_hover_text("The files were put back the way they were before this message.");
    });
}

/// The badge of an applied patch whose changes were reverted since.
pub fn reverted_badge(patch: Option<&PatchState>) -> Option<&'static str> {
    match patch?.reverted {
        Reverted::All => Some("Reverted"),
        Reverted::Some => Some("Partly reverted"),
        Reverted::None => None,
    }
}

/// Under an applied patch with recorded changes: a button opening its diff.
pub fn review_patch_button(ui: &mut egui::Ui, call_id: &str) -> Option<Action> {
    ui.add_space(4.0);
    theme::soft_button(ui, "Review changes")
        .on_hover_text("Show what this patch changed, file by file")
        .clicked()
        .then(|| Action::Checkpoint(CheckpointAction::ReviewPatch(call_id.to_owned())))
}
