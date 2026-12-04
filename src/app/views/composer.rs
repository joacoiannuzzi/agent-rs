//! Draws the composer without consuming drafts while sending is unavailable.
//! While the agent works, sending queues the message to steer it, and the
//! queued messages show above the box.

#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui::{self, CornerRadius, IntoAtoms, Margin, RichText, vec2};

use super::attachments::{self, ChipClick};
use super::sidebar::title_case;
use super::{centered_column, skill_picker};
use crate::app::action::Action;
use crate::app::state::{Composer, ModelsState};
use crate::app::theme::{self, Icon};
use crate::conversation::Message;
use crate::permissions::PermissionMode;
use crate::settings::Settings;
use crate::skills::Skill;

pub struct ComposerProps<'a> {
    /// A reply is streaming: Stop shows, and sending queues the message to
    /// steer the turn at its next step.
    pub busy: bool,
    /// The open chat's messages waiting to steer its turn, oldest first.
    pub queued: Vec<String>,
    /// The reply waits on a question; sending answers it.
    pub answering: bool,
    /// Sending is possible: a model is selected and no storage operation blocks it.
    pub ready: bool,
    pub models: &'a ModelsState,
    pub settings: &'a Settings,
    pub permission_mode: PermissionMode,
    /// The guessed next message, shown dimmed while the box is empty.
    pub hint: Option<&'a str>,
    /// The open chat's messages, for prompt history.
    pub messages: &'a [Message],
    /// Skills that are on, for the `/` menu.
    pub skills: Vec<&'a Skill>,
    /// The chat folder's files and folders, for the `@` menu.
    pub files: &'a [String],
}

/// The composer's text field.
pub fn input_id() -> egui::Id {
    egui::Id::unique("composer_input")
}

pub fn show(
    ui: &mut egui::Ui,
    composer: &mut Composer,
    props: ComposerProps<'_>,
) -> Option<Action> {
    let mut action = None;
    let input_id = input_id();
    take_dropped_and_pasted(ui, composer);
    // While the skills or files menu shows, it gets the arrow keys and Enter.
    let picking = skill_picker::is_open(ui.ctx());
    if !picking {
        composer.browse_history(ui, props.messages);
    }
    let hint = props
        .hint
        .filter(|_| !props.busy && composer.text.is_empty());
    if let Some(text) = hint {
        composer.accept_hint(ui, input_id, text);
    }
    let hint = hint.filter(|_| composer.text.is_empty());

    // Enter sends; Shift+Enter falls through to the text edit as a newline.
    // `consume_key` ignores extra Shift, so Shift is checked here first.
    let has_focus = ui.memory(|m| m.has_focus(input_id));
    let enter = has_focus
        && !picking
        && ui.input_mut(|i| {
            !i.modifiers.shift && i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
        });

    centered_column(ui, |ui| {
        if let Some(index) = queued_list(ui, &props.queued) {
            action = Some(Action::Unqueue(index));
        }
        egui::Frame::new()
            .fill(theme::surface(ui.visuals()))
            .stroke(theme::border(ui.visuals()))
            .corner_radius(CornerRadius::same(16))
            .inner_margin(Margin::same(8))
            .show(ui, |ui| {
                if !composer.attachments.is_empty() {
                    match attachments::composer_chips(ui, &mut composer.attachments) {
                        Some(ChipClick::Remove(index)) => {
                            composer.attachments.remove(index);
                        }
                        Some(ChipClick::Open(index)) => {
                            if let Some(attachment) = composer.attachments[index].attachment() {
                                action = Some(Action::OpenPreview(Box::new(attachment.clone())));
                            }
                        }
                        None => {}
                    }
                }
                ui.horizontal(|ui| {
                    let button_size = 32.0;
                    if theme::icon_button(ui, Icon::Plus, button_size)
                        .on_hover_text("Attach files")
                        .clicked()
                    {
                        action = Some(Action::PickAttachments);
                    }
                    // Pad one line of text to the button's height, so the two line up.
                    // (`TextEdit::margin` is ignored once a frame is set, so the frame carries it.)
                    let row = ui.text_style_height(&egui::TextStyle::Body);
                    let pad = ((button_size - row) / 2.0).max(0.0);
                    let can_send = props.ready
                        && (!composer.text.trim().is_empty() || composer.has_attachments());
                    // While busy, Stop always shows; Send joins it once
                    // there is something to queue.
                    let buttons = if props.busy && can_send { 2.0 } else { 1.0 };
                    let text_edit = egui::TextEdit::multiline(&mut composer.text)
                        .id(input_id)
                        .frame(egui::Frame::NONE.inner_margin(Margin {
                            left: 0,
                            right: 0,
                            top: pad.round() as i8,
                            bottom: pad.round() as i8,
                        }))
                        .desired_rows(1)
                        .hint_text(placeholder(ui, hint, props.answering))
                        // Tab takes the hint instead of moving focus.
                        .lock_focus(hint.is_some())
                        .desired_width(ui.available_width() - (button_size + 8.0) * buttons);
                    let output = skill_picker::show(ui, text_edit, &props.skills, props.files);
                    composer.galley = Some(output.galley.clone());
                    let edit = output.response.response;
                    if composer.focus {
                        edit.request_focus();
                        composer.focus = false;
                    }

                    if props.busy {
                        if can_send {
                            let send = round_button(ui, "↑", button_size, true).on_hover_text(
                                "Send: the agent reads it at its next step and keeps going",
                            );
                            if send.clicked() || enter {
                                action = Some(send_action(composer));
                            }
                        }
                        if round_button(ui, "■", button_size, true)
                            .on_hover_text("Stop (Esc)")
                            .clicked()
                        {
                            action = Some(Action::Stop);
                        }
                    } else {
                        let send = round_button(ui, "↑", button_size, can_send)
                            .on_hover_text(if props.answering { "Answer" } else { "Send" });
                        if can_send && (send.clicked() || enter) {
                            action = Some(send_action(composer));
                        }
                    }
                });
            });

        ui.add_space(4.0);
        egui::containers::Sides::new()
            .shrink_left()
            .truncate()
            .show(
                ui,
                |ui| {
                    ui.add_space(8.0);
                    let keys = if hint.is_some() {
                        "Tab to use the suggestion · Enter to send"
                    } else {
                        "Enter to send · Shift+Enter for a new line"
                    };
                    ui.label(
                        RichText::new(keys)
                            .small()
                            .color(theme::muted(ui.visuals())),
                    );
                },
                |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    permissions_picker(ui, props.permission_mode, &mut action);
                    model_picker(ui, &props, &mut action);
                    super::context_meter::show(ui, &mut action);
                },
            );
    });
    action
}

/// The messages waiting to steer the turn, above the message box, each with
/// a button that takes it back to edit. Returns the one clicked.
fn queued_list(ui: &mut egui::Ui, queued: &[String]) -> Option<usize> {
    if queued.is_empty() {
        return None;
    }
    let muted = theme::muted(ui.visuals());
    let mut clicked = None;
    for (index, text) in queued.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            ui.label(RichText::new("Queued").small().strong().color(muted));
            let first_line = text.lines().next().unwrap_or_default();
            let edit = ui
                .small_button("Edit")
                .on_hover_text("Take it back to the message box");
            if edit.clicked() {
                clicked = Some(index);
            }
            ui.add(egui::Label::new(RichText::new(first_line).color(muted)).truncate())
                .on_hover_text(text);
        });
    }
    ui.label(
        RichText::new("Sent to the agent at its next step")
            .small()
            .color(muted),
    );
    ui.add_space(4.0);
    clicked
}

/// The dimmed text in the empty box: the hint with its key, or the usual prompt.
fn placeholder(ui: &egui::Ui, hint: Option<&str>, answering: bool) -> egui::Atoms<'static> {
    let muted = theme::muted(ui.visuals());
    match hint {
        Some(text) => (
            RichText::new(text.to_owned()).color(muted),
            RichText::new("Tab").small().color(muted),
        )
            .into_atoms(),
        None if answering => RichText::new("Type your answer, or pick an option above")
            .color(muted)
            .into_atoms(),
        None => RichText::new("Message agent-rs").color(muted).into_atoms(),
    }
}

/// Empties the composer into a send action.
fn send_action(composer: &mut Composer) -> Action {
    composer.history.reset();
    let text = std::mem::take(&mut composer.text);
    let files = composer.take_attachments();
    if files.is_empty() {
        Action::Send(text)
    } else {
        Action::SendWithAttachments(text, files)
    }
}

/// Attaches files dropped on the window and images pasted while the composer
/// (or nothing else) has focus, and shows a hint while files hover the window.
fn take_dropped_and_pasted(ui: &egui::Ui, composer: &mut Composer) {
    let (dropped, hovering): (Vec<PathBuf>, bool) = ui.input(|i| {
        (
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect(),
            !i.raw.hovered_files.is_empty(),
        )
    });
    for path in &dropped {
        composer.attach_path(path);
    }
    if !dropped.is_empty() {
        composer.focus = true;
    }

    let focused = ui.memory(|m| m.focused());
    if focused.is_none() || focused == Some(input_id()) {
        let images: Vec<Arc<egui::ColorImage>> = ui.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::PasteImage(image) => Some(image.clone()),
                    _ => None,
                })
                .collect()
        });
        for image in &images {
            composer.attach_pasted_image(image);
        }
    }

    if hovering {
        drop_hint(ui.ctx());
    }
}

/// Dims the window and says files will be attached.
fn drop_hint(ctx: &egui::Context) {
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::unique("composer_drop_hint"),
    ));
    let rect = ctx.content_rect();
    let p = theme::palette(&ctx.global_style().visuals);
    painter.rect_filled(rect, CornerRadius::ZERO, p.panel.gamma_multiply(0.85));
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        "Drop files to attach",
        egui::FontId::proportional(20.0),
        p.strong,
    );
}

/// Model and reasoning effort, laid out right to left.
fn model_picker(ui: &mut egui::Ui, props: &ComposerProps<'_>, action: &mut Option<Action>) {
    match props.models {
        ModelsState::Loading => {
            ui.label(RichText::new("Loading models…").color(theme::muted(ui.visuals())));
            ui.spinner();
        }
        ModelsState::Failed(error) => {
            if ui.small_button("Retry").clicked() {
                *action = Some(Action::ReloadModels);
            }
            ui.label(RichText::new("Models unavailable").color(ui.visuals().error_fg_color))
                .on_hover_text(error);
        }
        ModelsState::Ready(models) => {
            let current = props.models.find(&props.settings.model);

            if let Some(model) = current
                && !model.efforts.is_empty()
            {
                let effort = props.settings.effort.as_deref().unwrap_or_default();
                let response = theme::dropdown_button(
                    ui,
                    RichText::new(title_case(effort)).color(theme::muted(ui.visuals())),
                    160.0,
                )
                .on_hover_text("Reasoning effort");
                egui::Popup::menu(&response)
                    .align(egui::RectAlign::TOP_END)
                    .show(|ui| {
                        ui.set_min_width(140.0);
                        for level in &model.efforts {
                            if theme::menu_item(ui, None, &title_case(level), level == effort)
                                .clicked()
                            {
                                *action = Some(Action::SelectEffort(level.to_string()));
                            }
                        }
                    });
            }

            let label = current.map_or("Choose a model", |m| m.display_name.as_str());
            let response = theme::dropdown_button(ui, RichText::new(label), 240.0);
            egui::Popup::menu(&response)
                .align(egui::RectAlign::TOP_END)
                .show(|ui| {
                    egui::ScrollArea::vertical()
                        .max_height(360.0)
                        .show(ui, |ui| {
                            ui.set_min_width(200.0);
                            for model in models {
                                let selected = model.slug == props.settings.model;
                                if theme::menu_item(ui, None, &model.display_name, selected)
                                    .clicked()
                                    && !selected
                                {
                                    *action = Some(Action::SelectModel(model.slug.clone()));
                                }
                            }
                        });
                });
        }
    }
}

/// How commands get approved; picking Bypass asks for confirmation first.
fn permissions_picker(ui: &mut egui::Ui, mode: PermissionMode, action: &mut Option<Action>) {
    const MODES: [(PermissionMode, &str, &str); 3] = [
        (
            PermissionMode::Ask,
            "Ask before commands",
            "You approve each command before it runs.",
        ),
        (
            PermissionMode::Auto,
            "Auto-approve safe commands",
            "Read-only commands run at once. A fast model checks the rest: what looks safe \
             and fits your request runs, everything else waits for you.",
        ),
        (
            PermissionMode::Bypass,
            "Bypass permissions",
            "Commands run without asking.",
        ),
    ];
    let warn = ui.visuals().warn_fg_color;
    let text = match mode {
        PermissionMode::Ask => RichText::new("Ask before commands"),
        PermissionMode::Auto => RichText::new("Auto-approve"),
        PermissionMode::Bypass => RichText::new("⚠ Bypass permissions").strong().color(warn),
    };
    let hover = MODES.iter().find(|(m, ..)| *m == mode).map_or("", |m| m.2);
    let response = theme::dropdown_button(ui, text, 220.0).on_hover_text(hover);
    egui::Popup::menu(&response)
        .align(egui::RectAlign::TOP_END)
        .show(|ui| {
            ui.set_min_width(220.0);
            for (choice, label, hint) in MODES {
                let selected = choice == mode;
                if theme::menu_item(ui, None, label, selected)
                    .on_hover_text(hint)
                    .clicked()
                    && !selected
                {
                    *action = Some(match choice {
                        PermissionMode::Bypass => Action::AskBypassPermissions,
                        choice => Action::SetPermissionMode(choice),
                    });
                }
            }
        });
}

fn round_button(ui: &mut egui::Ui, icon: &str, size: f32, enabled: bool) -> egui::Response {
    let p = theme::palette(ui.visuals());
    let (fill, color) = if enabled {
        (p.strong, p.panel)
    } else {
        (p.row_hover, p.muted)
    };
    let text = RichText::new(icon).size(15.0).strong().color(color);
    let button = egui::Button::new(text)
        .fill(fill)
        .corner_radius(CornerRadius::same(10))
        .min_size(vec2(size, size));
    ui.add_enabled(enabled, button)
}
