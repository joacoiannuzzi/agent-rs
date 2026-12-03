use eframe::egui::text::LayoutJob;
use eframe::egui::{
    self, Align, Color32, CornerRadius, FontId, Layout, Margin, RichText, TextFormat,
};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};

use super::centered_column;
use crate::app::action::Action;
use crate::app::{theme, workspace};
use crate::conversation::{
    Conversation, Message, Part, Role, Status, ToolKind, ToolRun, ToolState, WebSearch,
};
use crate::tools::patch;

const SUCCESS: Color32 = Color32::from_rgb(110, 170, 110);

const SUGGESTIONS: [(&str, &str); 3] = [
    (
        "Explain a concept",
        "Explain how async/await works in Rust, with a small example.",
    ),
    (
        "Look around",
        "What's in my home directory? Give me a quick overview.",
    ),
    (
        "Review some code",
        "Review this code and point out bugs or improvements:\n\n",
    ),
];

/// Ids for widgets inside one message: chat, message index, part index.
type Key<'a> = (Option<&'a str>, usize, usize);

pub fn show(
    ui: &mut egui::Ui,
    chat_id: Option<&str>,
    conversation: &Conversation,
    cache: &mut CommonMarkCache,
) -> Option<Action> {
    let mut action = None;
    egui::ScrollArea::vertical()
        .id_salt(("chat", chat_id))
        .auto_shrink(false)
        .stick_to_bottom(true)
        .show(ui, |ui| {
            // Messages read a size up from the rest of the interface.
            let styles = &mut ui.style_mut().text_styles;
            styles.insert(egui::TextStyle::Body, FontId::proportional(16.0));
            styles.insert(egui::TextStyle::Monospace, FontId::monospace(14.0));
            ui.add_space(16.0);
            centered_column(ui, |ui| {
                if conversation.is_empty() {
                    action = empty_state(ui);
                }
                for (index, message) in conversation.messages().iter().enumerate() {
                    match message.role {
                        Role::User => user_message(ui, message),
                        Role::Assistant => {
                            if let Some(a) = assistant_message(ui, (chat_id, index), message, cache)
                            {
                                action = Some(a);
                            }
                        }
                    }
                    super::context_meter::after_message(ui, conversation, index);
                    ui.add_space(18.0);
                }
            });
        });
    action
}

fn empty_state(ui: &mut egui::Ui) -> Option<Action> {
    let mut action = None;
    ui.add_space((ui.available_height() * 0.25).max(40.0));
    ui.vertical_centered(|ui| {
        ui.label(RichText::new("What can I help with?").text_style(theme::hero()));
        ui.add_space(20.0);
        ui.horizontal(|ui| {
            let total: f32 = 3.0 * 170.0;
            ui.add_space(((ui.available_width() - total) / 2.0).max(0.0));
            for (label, prompt) in SUGGESTIONS {
                let chip = egui::Button::new(label)
                    .fill(theme::surface(ui.visuals()))
                    .stroke(theme::border(ui.visuals()))
                    .corner_radius(CornerRadius::same(18))
                    .min_size(egui::vec2(160.0, 36.0));
                if ui.add(chip).clicked() {
                    action = Some(Action::Prefill(prompt.to_owned()));
                }
            }
        });
    });
    action
}

fn user_message(ui: &mut egui::Ui, message: &Message) {
    let max_width = ui.available_width() * 0.8;
    ui.with_layout(Layout::top_down(Align::Max), |ui| {
        egui::Frame::new()
            .fill(theme::user_bubble(ui.visuals()))
            .corner_radius(CornerRadius::same(18))
            .inner_margin(Margin::symmetric(16, 11))
            .show(ui, |ui| {
                ui.set_max_width(max_width);
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    super::attachments::message_chips(ui, &message.attachments);
                    ui.add(egui::Label::new(message.text()).selectable(true).wrap());
                });
            });
    });
}

fn assistant_message(
    ui: &mut egui::Ui,
    (chat_id, index): (Option<&str>, usize),
    message: &Message,
    cache: &mut CommonMarkCache,
) -> Option<Action> {
    let mut action = None;
    let muted = theme::muted(ui.visuals());
    let streaming = message.status == Status::Streaming;
    let last = message.parts.len().saturating_sub(1);
    // The approval shortcuts act on the first call waiting for approval.
    let first_pending = message.tools().find(|run| run.state == ToolState::Pending);
    let first_pending = first_pending.map(|run| run.call_id.as_str());

    for (part_index, part) in message.parts.iter().enumerate() {
        let key = (chat_id, index, part_index);
        match part {
            Part::Reasoning(text) => {
                let title = if streaming && part_index == last {
                    "Thinking…"
                } else {
                    "Thought process"
                };
                egui::CollapsingHeader::new(RichText::new(title).color(muted))
                    .id_salt(("reasoning", key))
                    .default_open(false)
                    .show(ui, |ui| {
                        ui.add(egui::Label::new(RichText::new(text).color(muted)).selectable(true));
                    });
            }
            Part::Text(text) => {
                CommonMarkViewer::new().show(ui, cache, text);
            }
            Part::Tool(run) => {
                let shortcuts = first_pending == Some(run.call_id.as_str());
                if let Some(a) = tool_card(ui, key, run, shortcuts) {
                    action = Some(a);
                }
            }
            Part::Search(search) => web_search_row(ui, search, streaming),
        }
    }

    // Something is happening that no part shows yet.
    let tool_busy = message.has_open_tools();
    let showing_text = match message.parts.last() {
        Some(Part::Text(_) | Part::Reasoning(_)) => true,
        Some(Part::Search(search)) => !search.done,
        _ => false,
    };
    if streaming && !tool_busy && !showing_text {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new("Thinking…").color(muted));
        });
    }

    match &message.status {
        Status::Failed(error) => {
            egui::Frame::new()
                .fill(ui.visuals().error_fg_color.gamma_multiply(0.12))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
                });
        }
        Status::Stopped => {
            ui.label(RichText::new("Stopped").italics().small().color(muted));
        }
        Status::Incomplete(reason) => {
            ui.label(
                RichText::new(format!("Reply cut short: {reason}"))
                    .italics()
                    .small()
                    .color(muted),
            );
        }
        Status::Done if message.parts.is_empty() => {
            ui.label(RichText::new("No reply.").italics().small().color(muted));
        }
        Status::Done | Status::Streaming => {}
    }
    action
}

/// A web search the server ran (or is running) for the reply.
fn web_search_row(ui: &mut egui::Ui, search: &WebSearch, streaming: bool) {
    let muted = theme::muted(ui.visuals());
    let running = streaming && !search.done;
    ui.horizontal_wrapped(|ui| {
        if running {
            ui.spinner();
        }
        let verb = if running {
            "Searching the web"
        } else {
            "Searched the web"
        };
        ui.label(RichText::new(verb).small().strong().color(muted));
        if !search.detail.is_empty() {
            ui.add(
                egui::Label::new(RichText::new(&search.detail).small().color(muted))
                    .selectable(true)
                    .wrap(),
            );
        }
    });
}

/// A command or patch the model wants to run, with its approval buttons or its result.
/// `shortcuts` shows the approval shortcuts on its buttons.
fn tool_card(ui: &mut egui::Ui, key: Key<'_>, run: &ToolRun, shortcuts: bool) -> Option<Action> {
    let mut action = None;
    let visuals = ui.visuals().clone();
    let muted = theme::muted(&visuals);
    let stroke = if run.state == ToolState::Pending {
        egui::Stroke::new(1.0, theme::ACCENT)
    } else {
        theme::border(&visuals)
    };

    ui.add_space(4.0);
    egui::Frame::new()
        .fill(theme::surface(&visuals))
        .stroke(stroke)
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());

            let is_patch = run.kind == ToolKind::Patch;
            let is_read = run.kind == ToolKind::Read;
            ui.horizontal(|ui| {
                let title = match run.kind {
                    ToolKind::Shell => "Shell",
                    ToolKind::Patch => "Patch",
                    ToolKind::Read => "Files",
                };
                ui.label(RichText::new(title).small().strong().color(muted));
                if let Some(dir) = &run.workdir {
                    ui.label(RichText::new(format!("in {dir}")).small().color(muted));
                }
                if run.auto_approved {
                    ui.label(
                        RichText::new("auto-approved")
                            .small()
                            .color(ui.visuals().warn_fg_color),
                    )
                    .on_hover_text(
                        "Ran without asking: permissions were bypassed, \
                         or the command is always allowed in this chat.",
                    );
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    state_badge(ui, run);
                });
            });
            if is_patch {
                patch_body(ui, key, run);
            } else if is_read {
                ui.add(
                    egui::Label::new(RichText::new(&run.command).monospace())
                        .selectable(true)
                        .wrap(),
                );
            } else {
                ui.add(
                    egui::Label::new(RichText::new(format!("$ {}", run.command)).monospace())
                        .selectable(true)
                        .wrap(),
                );
            }

            match run.state {
                ToolState::Pending => {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        let label = if is_patch { "Apply" } else { "Run" };
                        let hint = shortcuts.then(workspace::approve_hint);
                        if ui.add(approve_button(ui, label, hint)).clicked() {
                            action = Some(Action::ApproveTool(run.call_id.clone()));
                        }
                        let deny = if shortcuts {
                            let hint = RichText::new(workspace::DENY_HINT).small().color(muted);
                            egui::Button::new(("Deny", hint))
                        } else {
                            egui::Button::new("Deny")
                        };
                        if ui.add(deny).clicked() {
                            action = Some(Action::DenyTool(run.call_id.clone()));
                        }
                        // Patches are never allowed for good.
                        if run.kind == ToolKind::Shell
                            && ui
                                .button("Always allow")
                                .on_hover_text(
                                    "Run it now, and run this exact command in this folder \
                                     without asking for the rest of this chat.",
                                )
                                .clicked()
                        {
                            action = Some(Action::AlwaysAllowTool(run.call_id.clone()));
                        }
                    });
                }
                ToolState::Running => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        let label = if is_patch {
                            "Applying…"
                        } else {
                            "Running…"
                        };
                        ui.label(RichText::new(label).color(muted));
                    });
                    // Output so far, following the end as it grows.
                    if !run.output.is_empty() {
                        output_scroll(ui, key, &run.output, true);
                    }
                }
                // The file list above already says what an applied patch did.
                ToolState::Finished if is_patch && run.exit_code == Some(0) => {}
                ToolState::Finished if is_patch => {
                    ui.add(
                        egui::Label::new(
                            RichText::new(&run.output).color(ui.visuals().error_fg_color),
                        )
                        .selectable(true)
                        .wrap(),
                    );
                }
                // Stopped commands keep the output they printed before.
                ToolState::Finished | ToolState::Invalid | ToolState::Cancelled
                    if !run.output.is_empty() =>
                {
                    egui::CollapsingHeader::new(RichText::new("Output").small().color(muted))
                        .id_salt(("tool-output", key))
                        .default_open(false)
                        .show(ui, |ui| output_scroll(ui, key, &run.output, false));
                }
                ToolState::Finished => {
                    ui.label(RichText::new("No output.").small().italics().color(muted));
                }
                ToolState::Invalid | ToolState::Denied | ToolState::Cancelled => {}
            }
        });
    ui.add_space(4.0);
    action
}

/// A tool's output in a scrolling box; `follow` keeps the end in view as it grows.
fn output_scroll(ui: &mut egui::Ui, key: Key<'_>, output: &str, follow: bool) {
    egui::ScrollArea::vertical()
        .id_salt(("tool-output-scroll", key))
        .max_height(260.0)
        // Near the bottom of the chat the space left is small;
        // don't shrink below the content (or this height).
        .min_scrolled_height(260.0)
        .stick_to_bottom(follow)
        .show(ui, |ui| {
            ui.add(
                egui::Label::new(RichText::new(output).monospace().size(13.0))
                    .selectable(true)
                    .wrap(),
            );
        });
}

/// The filled approve button, with the shortcut after its label when given.
fn approve_button(ui: &egui::Ui, label: &str, hint: Option<&str>) -> egui::Button<'static> {
    let Some(hint) = hint else {
        return theme::primary_button(ui, label);
    };
    let p = theme::palette(ui.visuals());
    let label = RichText::new(label).color(p.panel).strong();
    let hint = RichText::new(hint)
        .small()
        .color(p.panel.gamma_multiply(0.7));
    egui::Button::new((label, hint))
        .fill(p.strong)
        .corner_radius(CornerRadius::same(10))
}

fn state_badge(ui: &mut egui::Ui, run: &ToolRun) {
    let muted = theme::muted(ui.visuals());
    let error = ui.visuals().error_fg_color;
    let (text, color) = match run.state {
        ToolState::Pending => ("Needs approval".to_owned(), theme::ACCENT),
        ToolState::Running => ("Running".to_owned(), muted),
        ToolState::Finished if run.kind == ToolKind::Patch => match run.exit_code {
            Some(0) => ("Applied".to_owned(), SUCCESS),
            _ => ("Failed".to_owned(), error),
        },
        ToolState::Finished if run.kind == ToolKind::Read => match run.exit_code {
            Some(0) => ("Done".to_owned(), SUCCESS),
            _ => ("Failed".to_owned(), error),
        },
        ToolState::Finished => match run.exit_code {
            Some(0) => ("Exit 0".to_owned(), SUCCESS),
            Some(code) => (format!("Exit {code}"), error),
            None => ("Stopped".to_owned(), error),
        },
        ToolState::Denied => ("Denied".to_owned(), muted),
        ToolState::Cancelled => ("Not run".to_owned(), muted),
        ToolState::Invalid => ("Invalid call".to_owned(), error),
    };
    ui.label(RichText::new(text).small().strong().color(color));
}

/// The files a patch touches and its diff, open while it waits for approval.
fn patch_body(ui: &mut egui::Ui, key: Key<'_>, run: &ToolRun) {
    let muted = theme::muted(ui.visuals());
    match patch::parse(&run.command) {
        Ok(hunks) => {
            ui.add(
                egui::Label::new(RichText::new(patch::summary(&hunks)).monospace())
                    .selectable(true)
                    .wrap(),
            );
        }
        // Invalid patches show their error below; the raw text is in the diff.
        Err(_) => {
            ui.label(RichText::new("Malformed patch").small().color(muted));
        }
    }
    egui::CollapsingHeader::new(RichText::new("Diff").small().color(muted))
        .id_salt(("patch-diff", key))
        .open(run.state.eq(&ToolState::Pending).then_some(true))
        .default_open(false)
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(("patch-diff-scroll", key))
                .max_height(320.0)
                // Near the bottom of the chat the space left is small; don't
                // shrink below the content (or this height).
                .min_scrolled_height(320.0)
                .show(ui, |ui| {
                    ui.add(egui::Label::new(diff_layout(ui, &run.command)).selectable(true));
                });
        });
}

/// The patch text colored like a diff: additions green, removals red.
fn diff_layout(ui: &egui::Ui, patch_text: &str) -> LayoutJob {
    let visuals = ui.visuals();
    let font = FontId::monospace(13.0);
    let mut job = LayoutJob::default();
    for line in patch_text.lines() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if matches!(line.trim(), "*** Begin Patch" | "*** End Patch") {
            continue;
        }
        let color = if line.starts_with("***") {
            visuals.strong_text_color()
        } else if line.starts_with('+') {
            SUCCESS
        } else if line.starts_with('-') {
            visuals.error_fg_color
        } else if line.starts_with("@@") {
            theme::ACCENT
        } else {
            theme::muted(visuals)
        };
        let format = TextFormat::simple(font.clone(), color);
        job.append(line, 0.0, format.clone());
        job.append("\n", 0.0, format);
    }
    job
}
