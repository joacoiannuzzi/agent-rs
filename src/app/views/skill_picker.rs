//! The composer's menus. Typing `/` at the start of a message lists the
//! skills that are on; typing `@` at the start of a word lists the chat
//! folder's files and folders. Both filter as you type. The arrow keys move
//! through the menu, Enter or Tab puts the pick in the message, Esc hides it.

use std::cell::Cell;

use eframe::egui::{self, CompletionPopup, CompletionQuery, Suggestion};

use super::{composer, file_picker};
use crate::mentions;
use crate::skills::{Skill, cut_chars, prompt};

/// Most skills shown in the menu at once.
const MAX_SHOWN: usize = 50;
/// Descriptions in the menu are cut to this many characters.
const DESCRIPTION_CHARS: usize = 60;

/// Shows the composer's text field with the skills and files menus over it.
pub fn show(
    ui: &mut egui::Ui,
    text_edit: egui::TextEdit<'_>,
    skills: &[&Skill],
    files: &[String],
) -> egui::text_edit::TextEditOutput {
    let mentioning = Cell::new(false);
    let output = CompletionPopup::new(composer::input_id())
        .max_height(260.0)
        .show(ui, text_edit, |query| {
            let cursor = query.word_range.end.0;
            match mentions::typed_at(query.text, cursor) {
                Some(typed) => {
                    mentioning.set(true);
                    file_picker::suggestions(typed, files)
                }
                None => suggestions(query, skills),
            }
        });
    let mentioning = mentioning.get();
    if mentioning && !wants_files(ui.ctx()) {
        // Another frame, so the app sees the wish and lists the folder.
        ui.ctx().request_repaint();
    }
    ui.data_mut(|d| {
        d.insert_temp(open_id(), output.is_open);
        d.insert_temp(files_id(), mentioning);
    });
    output.text_edit
}

/// Whether a menu was showing at the end of the last frame. While it is,
/// it owns Enter, Tab, Esc and the arrow keys.
pub fn is_open(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp(open_id())).unwrap_or(false)
}

/// Whether an `@` mention was being typed in the last frame, so the files
/// menu wants the folder's files.
pub fn wants_files(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp(files_id())).unwrap_or(false)
}

fn open_id() -> egui::Id {
    composer::input_id().with("skill_picker_open")
}

fn files_id() -> egui::Id {
    composer::input_id().with("file_picker_wanted")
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
