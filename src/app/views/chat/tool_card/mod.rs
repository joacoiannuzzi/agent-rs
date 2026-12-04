//! Shows tool call bodies, approval controls and output inside transcript cards.

mod header;
mod patch;

use eframe::egui::{self, CornerRadius, Margin, RichText, Sense, vec2};

use super::{PartKey, auto_note, changes, mcp_card, save_rule};
use crate::app::action::Action;
use crate::app::theme::{self, Icon};
use crate::app::views::attachments;
use crate::app::workspace;
use crate::conversation::{ToolKind, ToolRun, ToolState};

/// A command or patch the model wants to run, with its approval buttons or its result.
/// `shortcuts` shows the approval shortcuts on its buttons; `patch` is what
/// was recorded of an applied patch's changes, if anything.
pub(super) fn show(
    ui: &mut egui::Ui,
    key: PartKey<'_>,
    run: &ToolRun,
    shortcuts: bool,
    patch: Option<&changes::PatchState>,
) -> Option<Action> {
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
            header::show(ui, run, patch);
            if is_patch {
                patch::body(ui, key, run);
            } else if run.kind == ToolKind::Mcp {
                mcp_card::body(ui, key, run);
            } else if is_read || run.kind != ToolKind::Shell {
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
            auto_note::show(ui, run);
            if let Some(image) = &run.image {
                ui.add_space(6.0);
                if attachments::tool_image(ui, image) {
                    action = Some(Action::OpenPreview(image.clone()));
                }
            }

            match run.state {
                ToolState::Pending => {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        let computer = run.kind == ToolKind::Computer;
                        let label = match () {
                            _ if is_patch => "Apply",
                            _ if computer => "Allow",
                            _ => "Run",
                        };
                        let hint = shortcuts.then(workspace::approve_hint);
                        let approve = ui.add(approve_button(ui, label, hint));
                        let approve = if computer {
                            approve.on_hover_text(
                                "Do it now, and let the agent use the mouse and keyboard \
                                 without asking for the rest of this chat. Stop ends it.",
                            )
                        } else {
                            approve
                        };
                        if approve.clicked() {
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
                        let always = match run.kind {
                            ToolKind::Shell => Some(
                                "Run it now, and run this exact command in this folder \
                                 without asking for the rest of this chat.",
                            ),
                            ToolKind::Mcp => Some(
                                "Run it now, and run this tool, with any arguments, \
                                 without asking for the rest of this chat.",
                            ),
                            ToolKind::Input => Some(
                                "Send it now, and let the agent type anything into this \
                                 command without asking while it runs.",
                            ),
                            // Allow already covers the rest of the chat.
                            ToolKind::Computer
                            | ToolKind::Patch
                            | ToolKind::Read
                            | ToolKind::Plan
                            | ToolKind::Ask
                            | ToolKind::Agent
                            | ToolKind::Task => None,
                        };
                        if let Some(hover) = always
                            && ui.button("Always allow").on_hover_text(hover).clicked()
                        {
                            action = Some(Action::AlwaysAllowTool(run.call_id.clone()));
                        }
                        if let Some(saved) = save_rule::menu(ui, run) {
                            action = Some(saved);
                        }
                    });
                }
                ToolState::Running => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        let label = match run.kind {
                            ToolKind::Patch => "Applying…",
                            ToolKind::Agent => "Working…",
                            ToolKind::Task | ToolKind::Input => "Waiting…",
                            _ => "Running…",
                        };
                        ui.label(RichText::new(label).color(muted));
                    });
                    // Output so far, following the end as it grows.
                    if !run.output.is_empty() {
                        output_scroll(ui, key, &run.output, true);
                    }
                }
                ToolState::HookCheck => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new("Running your PreToolUse hooks…").color(muted));
                    });
                }
                ToolState::Denied if run.blocked_by_hook() => {
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("Blocked by hook: {}", run.output))
                                .color(ui.visuals().error_fg_color),
                        )
                        .selectable(true)
                        .wrap(),
                    );
                }
                // The file list above already says what an applied patch did.
                ToolState::Finished if is_patch && run.exit_code == Some(0) => {
                    if patch.is_some()
                        && let Some(a) = changes::review_patch_button(ui, &run.call_id)
                    {
                        action = Some(a);
                    }
                }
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
                ToolState::Asking
                | ToolState::Invalid
                | ToolState::Denied
                | ToolState::Cancelled => {}
            }
            // A sub-agent's patches, recorded under its spawn_agent call.
            if run.kind == ToolKind::Agent
                && patch.is_some()
                && let Some(a) = changes::review_patch_button(ui, &run.call_id)
            {
                action = Some(a);
            }
        });
    ui.add_space(4.0);
    action
}

/// A sub-agent's call once it started: its description as a quiet link with a
/// chevron, which opens its page in the background tasks pane, and a spinner
/// while the turn waits for it. `task` is the sub-agent's task id.
pub(super) fn agent_link(
    ui: &mut egui::Ui,
    run: &ToolRun,
    task: &str,
    patch: Option<&changes::PatchState>,
) -> Option<Action> {
    let mut action = None;
    let p = theme::palette(ui.visuals());
    let title = crate::tools::tasks::SpawnCall::parse(&run.arguments)
        .map(|call| call.description)
        .unwrap_or_else(|_| run.command.clone());
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        let galley = theme::plain_galley(
            ui,
            RichText::new(&title).size(15.5),
            ui.available_width() - 60.0,
        );
        let size = vec2(galley.size().x + 18.0, galley.size().y.max(20.0));
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, true, &title));
        let color = if response.hovered() { p.text } else { p.muted };
        let text_pos = egui::pos2(rect.left(), rect.center().y - galley.size().y / 2.0);
        let chevron = egui::pos2(rect.left() + galley.size().x + 10.0, rect.center().y);
        ui.painter().galley(text_pos, galley, color);
        theme::paint_icon(ui, Icon::ChevronRight, chevron, 13.0, color);
        if response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Show this sub-agent in the background tasks")
            .clicked()
        {
            action = Some(Action::OpenTasks(Some(task.to_owned())));
        }
        if run.state == ToolState::Running {
            ui.add(egui::Spinner::new().size(13.0));
        } else if run.exit_code.is_some_and(|code| code != 0) {
            ui.label(
                RichText::new("Failed")
                    .small()
                    .color(ui.visuals().error_fg_color),
            );
        }
    });
    if patch.is_some()
        && let Some(a) = changes::review_patch_button(ui, &run.call_id)
    {
        action = Some(a);
    }
    ui.add_space(2.0);
    action
}

/// A tool's output in a scrolling box; `follow` keeps the end in view as it grows.
fn output_scroll(ui: &mut egui::Ui, key: PartKey<'_>, output: &str, follow: bool) {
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
