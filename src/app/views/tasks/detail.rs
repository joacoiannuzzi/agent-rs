//! One task's page in the pane: a back button and its title, then a
//! sub-agent's prompt, model, log and report, or a command, its output and a
//! line to type into it.

use eframe::egui::{self, Align, CornerRadius, Id, Layout, Margin, RichText, Sense, vec2};
use egui_commonmark::CommonMarkCache;

use super::row::{ended_status, ended_word, stop_button, title};
use super::{first_line, top_bar};
use crate::app::action::Action;
use crate::app::theme::{self, Icon};
use crate::app::views::chat::markdown;
use crate::tasks::{Task, TaskKind, TaskStatus};

/// Lines of a sub-agent's prompt shown until "Show more".
const PROMPT_ROWS: usize = 8;

/// The page for `task`.
pub(super) fn show(ui: &mut egui::Ui, task: &Task, cache: &mut CommonMarkCache) -> Vec<Action> {
    let mut actions = Vec::new();
    top_bar(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if theme::icon_button(ui, Icon::ChevronLeft, 26.0)
            .on_hover_text("All background tasks")
            .clicked()
        {
            actions.push(Action::OpenTasks(None));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if super::close_icon(ui).clicked() {
                actions.push(Action::CloseTasks);
            }
            if task.is_running() && stop_button(ui, task).clicked() {
                actions.push(Action::StopTask(task.id.clone()));
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(egui::Label::new(title(task).strong()).truncate())
                    .on_hover_text(&task.title);
            });
        });
    });

    egui::ScrollArea::vertical()
        .id_salt(("tasks-pane-detail", &task.id))
        .auto_shrink(false)
        .stick_to_bottom(task.is_running())
        .show(ui, |ui| {
            ui.add_space(10.0);
            ui.spacing_mut().item_spacing.y = 8.0;
            // Log lines are rows of text, not buttons: no button-high rows.
            ui.spacing_mut().interact_size.y = 18.0;
            match task.kind {
                TaskKind::Agent => agent(ui, task, cache),
                TaskKind::Shell => {
                    if let Some(action) = shell(ui, task) {
                        actions.push(action);
                    }
                }
            }
            ui.add_space(8.0);
        });
    actions
}

/// A sub-agent: its prompt, model and status, what it did, and its report.
fn agent(ui: &mut egui::Ui, task: &Task, cache: &mut CommonMarkCache) {
    let p = theme::palette(ui.visuals());
    prompt(ui, task);
    if let Some(model) = &task.model {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Model").size(13.5).color(p.muted));
            ui.label(RichText::new(model).size(13.5));
        });
    }
    status(ui, task);
    let mut entries = entries(&task.output);
    // The sub-agent's last words are its report, shown under its own heading.
    if let (Some(Entry::Text(last)), Some(report)) = (entries.last(), &task.result)
        && last.trim() == report.trim()
    {
        entries.pop();
    }
    if !entries.is_empty() {
        ui.add_space(4.0);
    }
    for entry in &entries {
        entry_ui(ui, entry, cache);
    }
    if let Some(report) = &task.result {
        ui.add_space(6.0);
        ui.label(RichText::new("Report").size(13.5).strong().color(p.muted));
        markdown(ui, cache, report);
    } else if task.output.is_empty() && !task.is_running() {
        ui.label(
            RichText::new("No output.")
                .size(13.0)
                .italics()
                .color(p.muted),
        );
    }
}

/// The prompt it was given, in a bubble, cut to a few lines until "Show more".
fn prompt(ui: &mut egui::Ui, task: &Task) {
    if task.detail.trim().is_empty() {
        return;
    }
    let p = theme::palette(ui.visuals());
    let open_id = Id::unique(("tasks-pane-prompt-open", &task.id));
    let mut open = ui.data(|d| d.get_temp::<bool>(open_id).unwrap_or(false));
    egui::Frame::new()
        .fill(p.user_bubble)
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let mut job = egui::text::LayoutJob::single_section(
                task.detail.trim().to_owned(),
                egui::TextFormat {
                    font_id: egui::FontId::proportional(14.5),
                    color: p.text,
                    ..Default::default()
                },
            );
            job.wrap.max_width = ui.available_width();
            if !open {
                job.wrap.max_rows = PROMPT_ROWS;
            }
            let galley = ui.painter().layout_job(job);
            let cut = galley.elided;
            ui.add(egui::Label::new(galley).selectable(true));
            if cut || open {
                let label = if open { "Show less" } else { "Show more" };
                let toggle = ui.add(
                    egui::Label::new(RichText::new(label).size(13.0).color(p.muted))
                        .sense(Sense::click()),
                );
                if toggle
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    open = !open;
                }
            }
        });
    ui.data_mut(|d| d.insert_temp(open_id, open));
}

/// What it is doing now while it runs; how it ended otherwise.
fn status(ui: &mut egui::Ui, task: &Task) {
    let visuals = ui.visuals().clone();
    let muted = theme::muted(&visuals);
    ui.horizontal(|ui| {
        if task.is_running() {
            ui.add(egui::Spinner::new().size(13.0).color(theme::ACCENT));
            let idle = match task.kind {
                TaskKind::Shell => "Running",
                TaskKind::Agent => "Working",
            };
            let doing = task.activity.as_deref().map_or(idle, first_line);
            ui.add(egui::Label::new(RichText::new(doing).size(13.5).color(muted)).truncate());
        } else {
            let (word, color) = ended_word(&visuals, task);
            theme::status_label(ui, word, color, true);
            let (time, _) = ended_status(&visuals, task);
            ui.label(
                RichText::new(format!("after {}", time_only(&time)))
                    .size(13.0)
                    .color(muted),
            );
        }
    });
    if let TaskStatus::Failed(reason) = &task.status {
        ui.add(
            egui::Label::new(
                RichText::new(reason)
                    .size(13.5)
                    .color(visuals.error_fg_color),
            )
            .selectable(true)
            .wrap(),
        );
    }
}

/// The time at the end of a status like "Exit 2 · 9s".
fn time_only(status: &str) -> &str {
    status.rsplit(" · ").next().unwrap_or(status)
}

/// A command: what runs where, what it printed so far, and while it takes
/// input, a line to type into it.
fn shell(ui: &mut egui::Ui, task: &Task) -> Option<Action> {
    let p = theme::palette(ui.visuals());
    code_box(ui, &task.title);
    if !task.detail.is_empty() {
        ui.label(
            RichText::new(format!("in {}", task.detail))
                .size(13.0)
                .color(p.muted),
        );
    }
    status(ui, task);
    if task.output.is_empty() {
        let note = if task.is_running() {
            "No output yet."
        } else {
            "No output."
        };
        ui.label(RichText::new(note).size(13.0).italics().color(p.muted));
    } else {
        ui.add(
            egui::Label::new(
                RichText::new(task.output.trim_end())
                    .monospace()
                    .size(13.0)
                    .color(p.text),
            )
            .selectable(true)
            .wrap(),
        );
    }
    task.takes_input().then(|| input_line(ui, task)).flatten()
}

/// A command in a bordered box, after a muted `$`.
fn code_box(ui: &mut egui::Ui, command: &str) {
    let visuals = ui.visuals().clone();
    let p = theme::palette(&visuals);
    egui::Frame::new()
        .stroke(theme::border(&visuals))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(12, 9))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.label(RichText::new("$").monospace().size(13.0).color(p.muted));
                ui.add(
                    egui::Label::new(RichText::new(command).monospace().size(13.0).color(p.text))
                        .selectable(true)
                        .wrap(),
                );
            });
        });
}

/// A piece of a sub-agent's log.
#[derive(Debug, PartialEq)]
enum Entry<'a> {
    /// A command it ran.
    Command(&'a str),
    /// A file it read, a folder it listed or a search, in its words.
    Step(&'a str),
    /// Files a patch changes, one "M path" a line.
    Patch(Vec<&'a str>),
    /// Why a command or patch was not run.
    Refused(&'a str),
    /// Something it wrote.
    Text(String),
}

/// Splits a sub-agent's log into what it said and what it did; lines it
/// wrote between calls join into one piece of text.
fn entries(log: &str) -> Vec<Entry<'_>> {
    let mut entries = Vec::new();
    let mut text: Vec<&str> = Vec::new();
    let mut lines = log.lines().peekable();
    let flush = |text: &mut Vec<&str>, entries: &mut Vec<Entry<'_>>| {
        let joined = text.join("\n");
        if !joined.trim().is_empty() {
            entries.push(Entry::Text(joined.trim().to_owned()));
        }
        text.clear();
    };
    while let Some(line) = lines.next() {
        let special = if let Some(command) = line.strip_prefix("$ ") {
            Some(Entry::Command(command))
        } else if let Some(step) = line.strip_prefix("› ") {
            Some(Entry::Step(step))
        } else if let Some(reason) = line.trim_start().strip_prefix("refused: ") {
            Some(Entry::Refused(reason))
        } else if line == "Patch:" {
            let mut files = Vec::new();
            while let Some(file) = lines.next_if(|l| is_patch_line(l)) {
                files.push(file);
            }
            Some(Entry::Patch(files))
        } else {
            None
        };
        match special {
            Some(entry) => {
                flush(&mut text, &mut entries);
                entries.push(entry);
            }
            None => text.push(line),
        }
    }
    flush(&mut text, &mut entries);
    entries
}

/// A line of a patch's summary: "A path", "D path" or "M path".
fn is_patch_line(line: &str) -> bool {
    matches!(line.get(..2), Some("A " | "D " | "M "))
}

fn entry_ui(ui: &mut egui::Ui, entry: &Entry<'_>, cache: &mut CommonMarkCache) {
    let visuals = ui.visuals().clone();
    let muted = theme::muted(&visuals);
    match entry {
        Entry::Command(command) => code_box(ui, command),
        Entry::Step(step) => {
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
                theme::paint_icon(ui, Icon::File, rect.center(), 13.0, muted);
                ui.add(egui::Label::new(RichText::new(*step).size(13.5).color(muted)).truncate())
                    .on_hover_text(*step);
            });
        }
        Entry::Patch(files) => {
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
                theme::paint_icon(ui, Icon::Pencil, rect.center(), 13.0, muted);
                ui.label(RichText::new("Edited files").size(13.5).color(muted));
            });
            for file in files {
                ui.horizontal(|ui| {
                    ui.add_space(22.0);
                    ui.add(
                        egui::Label::new(RichText::new(*file).monospace().size(12.5).color(muted))
                            .truncate(),
                    );
                });
            }
        }
        Entry::Refused(reason) => {
            ui.add(
                egui::Label::new(
                    RichText::new(format!("Not run: {reason}"))
                        .size(13.0)
                        .color(visuals.error_fg_color),
                )
                .wrap(),
            );
        }
        Entry::Text(text) => markdown(ui, cache, text),
    }
}

/// A line to type into an interactive command: Enter or Send sends the text
/// and a newline; the buttons send Ctrl-C and Ctrl-D.
fn input_line(ui: &mut egui::Ui, task: &Task) -> Option<Action> {
    let id = Id::unique(("task-input", &task.id));
    let field_id = id.with("field");
    let mut text = ui.data_mut(|d| d.get_temp::<String>(id).unwrap_or_default());
    let mut action = None;
    let send = |text: String| Some(Action::SendTaskInput(task.id.clone(), text));
    // Taken before the field sees it, so the field keeps its focus.
    let enter = ui.memory(|m| m.has_focus(field_id))
        && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        if theme::soft_button(ui, "^C")
            .on_hover_text("Send Ctrl-C (interrupt)")
            .clicked()
        {
            action = send("\u{3}".into());
        }
        if theme::soft_button(ui, "^D")
            .on_hover_text("Send Ctrl-D (end of input)")
            .clicked()
        {
            action = send("\u{4}".into());
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let button =
                theme::soft_button(ui, "Send").on_hover_text("Type the text and press Enter");
            if button.clicked() || enter {
                action = send(format!("{}\n", std::mem::take(&mut text)));
            }
            let visuals = ui.visuals().clone();
            egui::Frame::new()
                .stroke(theme::border(&visuals))
                .corner_radius(CornerRadius::same(7))
                .inner_margin(Margin::symmetric(8, 3))
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut text)
                            .id(field_id)
                            .frame(egui::Frame::NONE)
                            .hint_text("Type into the command")
                            .font(egui::TextStyle::Monospace)
                            .desired_width(ui.available_width()),
                    );
                });
        });
    });
    ui.data_mut(|d| d.insert_temp(id, text));
    action
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_splits_into_what_it_said_and_did() {
        let log = "Looking at the lexer first.\n\
                   It has two parts.\n\
                   › Read src/lex.rs\n\
                   $ cargo test lex\n\
                   \x20\x20refused: the user approves each command\n\
                   Patch:\n\
                   M src/lex.rs\n\
                   A src/lex/tests.rs\n\
                   Done.\n";
        assert_eq!(
            entries(log),
            vec![
                Entry::Text("Looking at the lexer first.\nIt has two parts.".into()),
                Entry::Step("Read src/lex.rs"),
                Entry::Command("cargo test lex"),
                Entry::Refused("the user approves each command"),
                Entry::Patch(vec!["M src/lex.rs", "A src/lex/tests.rs"]),
                Entry::Text("Done.".into()),
            ]
        );
    }

    #[test]
    fn blank_lines_make_no_text() {
        assert_eq!(entries("\n\n$ ls\n\n"), vec![Entry::Command("ls")]);
    }
}
