//! The Hooks page of the settings window: the hooks in the user's
//! hooks.json by event (read-only), any problem reading it, and buttons to
//! open and reload it.

use eframe::egui::{self, RichText};

use super::{SettingsProps, heading, hint};
use crate::app::action::Action;
use crate::app::theme;
use crate::hooks::{Event, Hook, config};

pub(super) fn show(ui: &mut egui::Ui, props: &SettingsProps<'_>, actions: &mut Vec<Action>) {
    heading(ui, "Hooks");
    hint(
        ui,
        "Shell commands that run at points in the agent loop: before and after tool calls, \
         when you send a message, and when a reply ends. Only your own hooks file is read, \
         never a project's.",
    );
    ui.add_space(6.0);

    if let Some(error) = props.hooks_error {
        ui.add(
            egui::Label::new(RichText::new(error).color(ui.visuals().error_fg_color))
                .selectable(true)
                .wrap(),
        );
        if !props.hooks.is_empty() {
            hint(
                ui,
                "The hooks read before stay in use until the file is fixed.",
            );
        }
        ui.add_space(6.0);
    }
    if props.hooks.is_empty() && props.hooks_error.is_none() {
        hint(ui, "No hooks yet. Open the hooks file to add some.");
    }
    for event in Event::ALL {
        let hooks = props.hooks.for_event(event);
        if hooks.is_empty() {
            continue;
        }
        ui.add_space(4.0);
        ui.label(RichText::new(event.name()).strong())
            .on_hover_text(describe_event(event));
        for hook in hooks {
            hook_row(ui, event, hook);
        }
    }
    ui.add_space(10.0);

    ui.horizontal(|ui| {
        if ui.button("Open hooks file").clicked() {
            actions.push(Action::OpenHooksFile);
        }
        if ui
            .button("Reload")
            .on_hover_text("Read the hooks file again now.")
            .clicked()
        {
            actions.push(Action::ReloadHooks);
        }
    });
    if let Some(path) = config::path() {
        ui.label(
            RichText::new(path.display().to_string())
                .small()
                .monospace()
                .color(theme::muted(ui.visuals())),
        );
    }
    hint(
        ui,
        "Each hook gets the event as JSON on stdin and runs in the chat's folder. Exit code 2 \
         blocks a tool call or a message, with stderr as the reason. Changes apply from the \
         next message you send.",
    );
}

/// One hook: which tools it runs for (tool events only), its command and
/// its time limit.
fn hook_row(ui: &mut egui::Ui, event: Event, hook: &Hook) {
    let muted = theme::muted(ui.visuals());
    ui.horizontal(|ui| {
        if event.is_tool_event() {
            let matcher = hook.matcher.describe();
            let tools = if matcher.is_empty() {
                "every tool".to_owned()
            } else {
                matcher
            };
            ui.label(RichText::new(tools).small().color(muted));
        }
        let command = hook.command.lines().next().unwrap_or_default();
        ui.add(egui::Label::new(RichText::new(command).monospace().size(12.0)).truncate())
            .on_hover_text(format!(
                "{}\n\nStopped after {} seconds.",
                hook.command,
                hook.timeout.as_secs_f64()
            ));
    });
}

fn describe_event(event: Event) -> &'static str {
    match event {
        Event::PreToolUse => {
            "Before a tool call runs or asks for approval. Exit code 2 blocks it, and the \
             model sees stderr as the reason."
        }
        Event::PostToolUse => {
            "After a tool call ran. What it prints is added to the result the model sees."
        }
        Event::UserPromptSubmit => {
            "When you send a message. What it prints is added for the model; exit code 2 \
             blocks the message."
        }
        Event::Stop => "When a reply ends, unless you stopped it. Its output is ignored.",
    }
}
