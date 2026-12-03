//! The skills menu in the composer: typing `/` at the start of a message
//! lists the skills that are on, filtered as you type. The arrow keys move
//! through it, Enter or Tab puts `/name ` in the message, Esc hides it.

use eframe::egui::{self, CompletionPopup, CompletionQuery, Suggestion};

use super::composer;
use crate::skills::{Skill, cut_chars, prompt};

/// Most skills shown in the menu at once.
const MAX_SHOWN: usize = 50;
/// Descriptions in the menu are cut to this many characters.
const DESCRIPTION_CHARS: usize = 60;

/// Shows the composer's text field with the skills menu over it.
pub fn show(
    ui: &mut egui::Ui,
    text_edit: egui::TextEdit<'_>,
    skills: &[&Skill],
) -> egui::text_edit::TextEditOutput {
    let output = CompletionPopup::new(composer::input_id())
        .max_height(260.0)
        .show(ui, text_edit, |query| suggestions(query, skills));
    ui.data_mut(|d| d.insert_temp(open_id(), output.is_open));
    output.text_edit
}

/// Whether the menu was showing at the end of the last frame. While it is,
/// it owns Enter, Tab, Esc and the arrow keys.
pub fn is_open(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp(open_id())).unwrap_or(false)
}

fn open_id() -> egui::Id {
    composer::input_id().with("skill_picker_open")
}

fn suggestions(query: &CompletionQuery<'_>, skills: &[&Skill]) -> Vec<Suggestion> {
    if !query.is_at_start() {
        return Vec::new();
    }
    let Some(typed) = query.word.strip_prefix('/') else {
        return Vec::new();
    };
    prompt::matching(skills, typed)
        .into_iter()
        .take(MAX_SHOWN)
        .map(|skill| {
            let description = skill.description.split_whitespace().collect::<Vec<_>>();
            Suggestion::new(format!("/{} ", skill.name))
                .content(skill.name.clone())
                .description(cut_chars(&description.join(" "), DESCRIPTION_CHARS))
        })
        .collect()
}
