//! The review dialog, a unified diff of the files a turn, a patch or the chat
//! changed, and the confirmation shown before reverting them.

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Layout, Margin, Rect, RichText, Sense,
    pos2, vec2,
};

use crate::app::action::Action;
use crate::app::checkpoints::{CheckpointAction, RevertDialog, Review};
use crate::app::theme;
use crate::app::views::chat::SUCCESS;
use crate::checkpoints::diff::{Body, FileDiff, FileStatus, Line, LineKind, shown_path};

/// Height of every row in the diff, headers included, so long diffs only lay
/// out the rows in view.
const ROW_HEIGHT: f32 = 19.0;
/// Width of each line number column.
const NUMBER_WIDTH: f32 = 44.0;
/// Where a line's +/- sign and its text start.
const SIGN_X: f32 = NUMBER_WIDTH * 2.0 + 8.0;
const TEXT_X: f32 = SIGN_X + 16.0;
/// Files listed in the revert dialog before "and N more".
const MAX_LISTED: usize = 8;

fn font() -> FontId {
    FontId::monospace(12.5)
}

fn checkpoint(action: CheckpointAction) -> Action {
    Action::Checkpoint(action)
}

// ---------------------------------------------------------------------------
// Review

/// One row of the diff list.
enum Row<'a> {
    /// A file's header: its status, path and counts.
    File(&'a FileDiff),
    /// Unchanged lines not shown.
    Gap(usize),
    Line(&'a Line),
    /// Why a file has no lines to show.
    Note(String),
    /// Space between files.
    Space,
}

/// The rows for every file, with unchanged stretches between hunks collapsed.
fn rows(files: &[FileDiff]) -> Vec<Row<'_>> {
    let mut rows = Vec::new();
    for (i, file) in files.iter().enumerate() {
        if i > 0 {
            rows.push(Row::Space);
        }
        rows.push(Row::File(file));
        match &file.body {
            Body::Hunks {
                hunks, old_lines, ..
            } => {
                // Old lines shown or skipped so far.
                let mut done = 0;
                for hunk in hunks {
                    let start = hunk.old_start - usize::from(hunk.old_count > 0);
                    if start > done {
                        rows.push(Row::Gap(start - done));
                    }
                    rows.extend(hunk.lines.iter().map(Row::Line));
                    done = start + hunk.old_count;
                }
                if *old_lines > done && hunks.iter().any(|h| h.old_count > 0) {
                    rows.push(Row::Gap(old_lines - done));
                }
            }
            Body::Unchanged => rows.push(Row::Note("Contents unchanged.".into())),
            Body::Binary => rows.push(Row::Note("Binary file, not shown.".into())),
            Body::Unavailable(why) => {
                rows.push(Row::Note(format!("Can't show the change: {why}.")))
            }
        }
    }
    rows
}

/// The review dialog. Returns what was clicked.
pub fn review(ctx: &egui::Context, review: &Review) -> Vec<Action> {
    let mut actions = Vec::new();
    let screen = ctx.content_rect();
    let width = (screen.width() - 80.0).clamp(320.0, 1100.0);
    let height = (screen.height() - 100.0).max(240.0);
    let style = ctx.style_of(ctx.theme());
    let frame = egui::Frame::window(&style)
        .inner_margin(Margin::same(20))
        .corner_radius(CornerRadius::same(16));
    let response = egui::Modal::new(egui::Id::unique("review-changes"))
        .frame(frame)
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.set_height(height);
            header(ui, review, &mut actions);
            ui.add_space(12.0);
            diff_list(ui, review);
        });
    if actions.is_empty() && response.should_close() {
        actions.push(checkpoint(CheckpointAction::CloseReview));
    }
    actions
}

/// Title, summary and the dialog's buttons.
fn header(ui: &mut egui::Ui, review: &Review, actions: &mut Vec<Action>) {
    let muted = theme::muted(ui.visuals());
    ui.horizontal(|ui| {
        ui.label(RichText::new(&review.title).size(18.0).strong());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if theme::soft_button(ui, "Close").clicked() {
                actions.push(checkpoint(CheckpointAction::CloseReview));
            }
            if theme::soft_button(ui, "Copy diff")
                .on_hover_text("Copy the changes as a unified diff")
                .clicked()
            {
                let text: String = review
                    .files
                    .iter()
                    .map(|f| f.unified(&review.base))
                    .collect();
                ui.ctx().copy_text(text);
            }
            if let Some(message) = review.message
                && theme::soft_button(ui, "Show in chat").clicked()
            {
                actions.push(checkpoint(CheckpointAction::CloseReview));
                actions.push(Action::ShowMessage(message));
            }
        });
    });
    if !review.subtitle.is_empty() {
        ui.add(egui::Label::new(RichText::new(&review.subtitle).color(muted)).truncate());
    }
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let files = match review.files.len() {
            1 => "1 file changed".to_owned(),
            n => format!("{n} files changed"),
        };
        ui.label(RichText::new(files).small().color(muted));
        let added: usize = review.files.iter().map(|f| f.added).sum();
        let removed: usize = review.files.iter().map(|f| f.removed).sum();
        ui.label(RichText::new(format!("+{added}")).small().color(SUCCESS));
        ui.label(
            RichText::new(format!("-{removed}"))
                .small()
                .color(ui.visuals().error_fg_color),
        );
        ui.label(
            RichText::new("· changes made by shell commands aren't tracked")
                .small()
                .color(muted),
        );
    });
}

/// Every file's diff in one scrolling list.
fn diff_list(ui: &mut egui::Ui, review: &Review) {
    let rows = rows(&review.files);
    let longest = rows
        .iter()
        .filter_map(|row| match row {
            Row::Line(line) => Some(line.text.as_str()),
            _ => None,
        })
        .max_by_key(|text| text.chars().count())
        .unwrap_or_default();
    let text_width = ui
        .painter()
        .layout_no_wrap(expand_tabs(longest), font(), Color32::WHITE)
        .size()
        .x;
    let fill = if ui.visuals().dark_mode {
        Color32::from_black_alpha(50)
    } else {
        Color32::from_black_alpha(6)
    };
    egui::Frame::new()
        .fill(fill)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(6))
        .show(ui, |ui| {
            // As wide as the longest line, so long lines scroll sideways.
            let content_width = (TEXT_X + text_width + 16.0).max(ui.available_width());
            egui::ScrollArea::both()
                .id_salt("review-changes-scroll")
                .auto_shrink(false)
                .show_rows(ui, ROW_HEIGHT, rows.len(), |ui, range| {
                    ui.set_min_width(content_width);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for row in &rows[range] {
                        let (rect, _) =
                            ui.allocate_exact_size(vec2(content_width, ROW_HEIGHT), Sense::hover());
                        if ui.is_rect_visible(rect) {
                            paint_row(ui, rect, row, &review.base);
                        }
                    }
                });
        });
}

fn paint_row(ui: &egui::Ui, rect: Rect, row: &Row<'_>, base: &std::path::Path) {
    let visuals = ui.visuals();
    let painter = ui.painter();
    let muted = theme::muted(visuals);
    let error = visuals.error_fg_color;
    let y = rect.center().y;
    match row {
        Row::Space => {}
        Row::File(file) => {
            painter.rect_filled(rect, CornerRadius::same(4), theme::surface(visuals));
            let (status, color) = match file.status {
                FileStatus::Added => ("Added", SUCCESS),
                FileStatus::Deleted => ("Deleted", error),
                FileStatus::Modified => ("Modified", theme::ACCENT),
                FileStatus::Moved => ("Moved", theme::ACCENT),
            };
            let mut x = rect.left() + 8.0;
            let mut text = |text: &str, font: FontId, color: Color32, gap: f32| {
                let r = painter.text(pos2(x, y), Align2::LEFT_CENTER, text, font, color);
                x = r.right() + gap;
            };
            text(status, FontId::proportional(12.0), color, 10.0);
            let path = shown_path(&file.path, base);
            text(
                &path,
                FontId::monospace(12.5),
                visuals.strong_text_color(),
                8.0,
            );
            if let Some(from) = &file.moved_from {
                let from = format!("from {}", shown_path(from, base));
                text(&from, FontId::proportional(12.0), muted, 8.0);
            }
            if file.added > 0 {
                text(&format!("+{}", file.added), font(), SUCCESS, 6.0);
            }
            if file.removed > 0 {
                text(&format!("-{}", file.removed), font(), error, 8.0);
            }
            if file.reverted {
                text("reverted since", FontId::proportional(12.0), muted, 0.0);
            }
        }
        Row::Gap(lines) => {
            let label = match lines {
                1 => "… 1 unchanged line".to_owned(),
                n => format!("… {n} unchanged lines"),
            };
            painter.text(
                pos2(rect.left() + TEXT_X, y),
                Align2::LEFT_CENTER,
                label,
                FontId::proportional(12.0),
                muted,
            );
        }
        Row::Note(note) => {
            painter.text(
                pos2(rect.left() + TEXT_X, y),
                Align2::LEFT_CENTER,
                note,
                FontId::proportional(12.5),
                muted,
            );
        }
        Row::Line(line) => {
            let (sign, tint, color) = match line.kind {
                LineKind::Context => (" ", None, visuals.text_color()),
                LineKind::Added => ("+", Some(SUCCESS), visuals.text_color()),
                LineKind::Removed => ("-", Some(error), visuals.text_color()),
            };
            if let Some(tint) = tint {
                painter.rect_filled(rect, CornerRadius::ZERO, tint.gamma_multiply(0.14));
            }
            let number = |n: Option<usize>, right: f32| {
                if let Some(n) = n {
                    painter.text(
                        pos2(rect.left() + right, y),
                        Align2::RIGHT_CENTER,
                        n.to_string(),
                        font(),
                        muted,
                    );
                }
            };
            number(line.old, NUMBER_WIDTH);
            number(line.new, NUMBER_WIDTH * 2.0);
            painter.text(
                pos2(rect.left() + SIGN_X, y),
                Align2::LEFT_CENTER,
                sign,
                font(),
                tint.unwrap_or(muted),
            );
            painter.text(
                pos2(rect.left() + TEXT_X, y),
                Align2::LEFT_CENTER,
                expand_tabs(&line.text),
                font(),
                color,
            );
        }
    }
}

fn expand_tabs(text: &str) -> String {
    text.replace('\t', "    ")
}

// ---------------------------------------------------------------------------
// Revert

/// Asks before files are put back, listing them and any the user changed since.
pub fn revert_dialog(ctx: &egui::Context, dialog: &RevertDialog) -> Option<Action> {
    let mut action = None;
    let style = ctx.style_of(ctx.theme());
    let frame = egui::Frame::window(&style)
        .inner_margin(Margin::same(24))
        .corner_radius(CornerRadius::same(16));
    let response = egui::Modal::new(egui::Id::unique("revert-changes"))
        .frame(frame)
        .show(ctx, |ui| {
            ui.set_width(440.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            let muted = theme::muted(ui.visuals());
            let warn = ui.visuals().warn_fg_color;
            let title = if dialog.rewind {
                "Rewind the chat and files?"
            } else {
                "Revert file changes?"
            };
            ui.label(RichText::new(title).size(18.0).strong());
            ui.add_space(12.0);
            if !dialog.files.is_empty() {
                ui.label("These files go back to how they were before this message:");
                file_list(ui, &dialog.files, None);
            }
            if !dialog.conflicts.is_empty() {
                ui.add_space(12.0);
                ui.label(
                    RichText::new(
                        "Changed since the agent edited them, by you or a command. \
                         Reverting overwrites those changes:",
                    )
                    .color(warn),
                );
                file_list(ui, &dialog.conflicts, Some(warn));
            }
            if !dialog.skipped.is_empty() {
                ui.add_space(12.0);
                ui.label("Can't be reverted, since no copy was kept:");
                let skipped: Vec<String> = dialog
                    .skipped
                    .iter()
                    .map(|(path, why)| format!("{path} ({why})"))
                    .collect();
                file_list(ui, &skipped, None);
            }
            ui.add_space(14.0);
            let mut rewind = dialog.rewind;
            let toggle = ui
                .add_enabled(
                    dialog.can_rewind,
                    egui::Checkbox::new(&mut rewind, "Also rewind the chat to before this message"),
                )
                .on_hover_text(
                    "Removes this message and everything after it, reverts every file \
                     changed since, and puts the message back in the message box to edit.",
                )
                .on_disabled_hover_text("Wait for the reply to finish first.");
            if toggle.changed() {
                action = Some(checkpoint(CheckpointAction::SetRewind(rewind)));
            }
            ui.add_space(10.0);
            ui.label(
                RichText::new(
                    "Only changes made with patches are tracked; files changed by shell \
                     commands stay as they are.",
                )
                .small()
                .color(muted),
            );
            ui.add_space(20.0);
            let confirm = if dialog.rewind { "Rewind" } else { "Revert" };
            let fill = if dialog.conflicts.is_empty() {
                None
            } else {
                Some(ui.visuals().error_fg_color.gamma_multiply(0.85))
            };
            let enabled = !dialog.files.is_empty() || dialog.rewind;
            buttons(ui, confirm, fill, enabled, |confirmed| {
                action = Some(checkpoint(if confirmed {
                    CheckpointAction::ConfirmRevert
                } else {
                    CheckpointAction::CancelRevert
                }));
            });
        });
    if action.is_none() && response.should_close() {
        action = Some(checkpoint(CheckpointAction::CancelRevert));
    }
    action
}

/// Paths in monospace, the first few, then how many more.
fn file_list(ui: &mut egui::Ui, files: &[String], color: Option<Color32>) {
    ui.add_space(6.0);
    for file in files.iter().take(MAX_LISTED) {
        let mut text = RichText::new(file).monospace().size(12.5);
        if let Some(color) = color {
            text = text.color(color);
        }
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            ui.add(egui::Label::new(text).truncate());
        });
        ui.add_space(2.0);
    }
    if files.len() > MAX_LISTED {
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            ui.label(
                RichText::new(format!("and {} more", files.len() - MAX_LISTED))
                    .small()
                    .color(theme::muted(ui.visuals())),
            );
        });
    }
}

/// Cancel and a confirm button, right-aligned. `on_click(true)` means confirm.
fn buttons(
    ui: &mut egui::Ui,
    confirm: &str,
    fill: Option<Color32>,
    enabled: bool,
    mut on_click: impl FnMut(bool),
) {
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), 34.0),
        Layout::right_to_left(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let button = match fill {
                Some(fill) => {
                    egui::Button::new(RichText::new(confirm).strong().color(Color32::WHITE))
                        .fill(fill)
                        .corner_radius(CornerRadius::same(10))
                }
                None => theme::primary_button(ui, confirm),
            }
            .min_size(vec2(80.0, 34.0));
            if ui.add_enabled(enabled, button).clicked() {
                on_click(true);
            }
            let cancel = egui::Button::new("Cancel")
                .corner_radius(CornerRadius::same(10))
                .min_size(vec2(80.0, 34.0));
            if ui.add(cancel).clicked() {
                on_click(false);
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoints::FileState;

    fn contents(text: &str) -> FileState {
        FileState::Contents(text.as_bytes().to_vec())
    }

    #[test]
    fn collapses_unchanged_lines_between_hunks() {
        let old: String = (1..=30).map(|i| format!("{i}\n")).collect();
        let new: String = (1..=30)
            .map(|i| match i {
                5 | 25 => format!("changed {i}\n"),
                _ => format!("{i}\n"),
            })
            .collect();
        let file = FileDiff::new("/p/a".into(), None, &contents(&old), &contents(&new));
        let added = FileDiff::new("/p/b".into(), None, &FileState::Missing, &contents("x\n"));
        let files = [file, added];
        let rows = rows(&files);
        let gaps: Vec<usize> = rows
            .iter()
            .filter_map(|r| match r {
                Row::Gap(n) => Some(*n),
                _ => None,
            })
            .collect();
        // Lines 1, 9–21 and 29–30 aren't shown: 3 lines of context around each change.
        assert_eq!(gaps, [1, 13, 2]);
        let lines = rows.iter().filter(|r| matches!(r, Row::Line(_))).count();
        assert_eq!(lines, 8 + 8 + 1);
        assert!(matches!(rows.last(), Some(Row::Line(_))));
    }

    // -----------------------------------------------------------------------
    // Dialogs, through egui_kittest

    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    /// Shows a dialog each frame, collecting the actions it returns.
    fn harness<S: 'static>(
        state: S,
        show: fn(&egui::Context, &S) -> Vec<Action>,
    ) -> Harness<'static, (S, Vec<Action>)> {
        let mut harness = Harness::builder()
            .with_size(vec2(900.0, 700.0))
            .with_context_setup(theme::apply)
            .build_ui_state(
                move |ui, (state, actions): &mut (S, Vec<Action>)| {
                    actions.extend(show(ui.ctx(), state));
                },
                (state, Vec::new()),
            );
        harness.run_ok();
        harness
    }

    fn take<S>(harness: &mut Harness<'_, (S, Vec<Action>)>) -> Vec<Action> {
        std::mem::take(&mut harness.state_mut().1)
    }

    fn sample_review() -> Review {
        Review {
            title: "Changes in this turn".into(),
            subtitle: "Fix the bug".into(),
            base: "/p".into(),
            files: vec![
                FileDiff::new(
                    "/p/a.txt".into(),
                    None,
                    &contents("one\ntwo\n"),
                    &contents("one\n2\n"),
                ),
                FileDiff::new(
                    "/p/b.txt".into(),
                    None,
                    &FileState::Missing,
                    &contents("x\n"),
                ),
            ],
            message: Some(4),
        }
    }

    #[test]
    fn review_dialog_sums_up_and_jumps_to_the_message() {
        let mut harness = harness(sample_review(), review);
        assert!(harness.query_by_label("Changes in this turn").is_some());
        assert!(harness.query_by_label("2 files changed").is_some());
        assert!(harness.query_by_label("+2").is_some());
        assert!(harness.query_by_label("-1").is_some());
        harness.get_by_label("Show in chat").click();
        harness.run_ok();
        assert!(matches!(
            take(&mut harness).as_slice(),
            [
                Action::Checkpoint(CheckpointAction::CloseReview),
                Action::ShowMessage(4)
            ]
        ));
        harness.get_by_label("Close").click();
        harness.run_ok();
        assert!(matches!(
            take(&mut harness).as_slice(),
            [Action::Checkpoint(CheckpointAction::CloseReview)]
        ));
    }

    fn show_revert(ctx: &egui::Context, dialog: &RevertDialog) -> Vec<Action> {
        revert_dialog(ctx, dialog).into_iter().collect()
    }

    #[test]
    fn revert_dialog_lists_files_and_warns_about_conflicts() {
        let dialog = RevertDialog::sample(&["a.txt", "b.txt"], &["a.txt"], false);
        let mut harness = harness(dialog, show_revert);
        assert!(harness.query_by_label("Revert file changes?").is_some());
        assert!(harness.query_by_label("b.txt").is_some());
        assert!(
            harness
                .query_by_label_contains("Reverting overwrites those changes")
                .is_some()
        );
        harness
            .get_by_label("Also rewind the chat to before this message")
            .click();
        harness.run_ok();
        assert!(matches!(
            take(&mut harness).as_slice(),
            [Action::Checkpoint(CheckpointAction::SetRewind(true))]
        ));
        harness.get_by_label("Revert").click();
        harness.run_ok();
        assert!(matches!(
            take(&mut harness).as_slice(),
            [Action::Checkpoint(CheckpointAction::ConfirmRevert)]
        ));
    }

    #[test]
    fn rewinding_needs_no_files_and_says_so() {
        let dialog = RevertDialog::sample(&[], &[], true);
        let mut harness = harness(dialog, show_revert);
        assert!(
            harness
                .query_by_label("Rewind the chat and files?")
                .is_some()
        );
        harness.get_by_label("Cancel").click();
        harness.run_ok();
        assert!(matches!(
            take(&mut harness).as_slice(),
            [Action::Checkpoint(CheckpointAction::CancelRevert)]
        ));
    }
}
