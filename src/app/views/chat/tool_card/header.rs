//! Labels tool cards with their kind, execution context and current result.

use eframe::egui::{self, Align, Layout, RichText};

use super::super::{SUCCESS, changes, runs_in_background};
use crate::app::theme;
use crate::checkpoints::Reverted;
use crate::conversation::{ToolKind, ToolRun, ToolState};

pub(super) fn show(ui: &mut egui::Ui, run: &ToolRun, patch: Option<&changes::PatchState>) {
    let muted = theme::muted(ui.visuals());
    ui.horizontal(|ui| {
        let title = match run.kind {
            ToolKind::Shell => "Shell",
            ToolKind::Patch => "Patch",
            ToolKind::Read => "Files",
            ToolKind::Plan => "Plan",
            ToolKind::Ask => "Question",
            ToolKind::Mcp => "MCP",
            ToolKind::Agent => "Agent",
            ToolKind::Task => "Task",
            ToolKind::Input => "Input",
            ToolKind::Computer => "Computer",
        };
        ui.label(RichText::new(title).small().strong().color(muted));
        if let Some(dir) = &run.workdir {
            ui.label(RichText::new(format!("in {dir}")).small().color(muted));
        }
        if runs_in_background(run) {
            let tty = run.kind == ToolKind::Shell
                && crate::tools::shell::ShellCall::parse(&run.arguments).is_ok_and(|call| call.tty);
            let what = if tty { "terminal" } else { "background" };
            let label = match &run.task {
                Some(id) => format!("{what} · {id}"),
                None => what.to_owned(),
            };
            let hover = match run.kind {
                ToolKind::Agent => {
                    "Keeps working after the call returns; its report comes back \
                     when it is done. Stop it from the task list above the message box."
                }
                _ if tty => {
                    "Runs in a terminal the agent can keep typing into, with no time \
                     limit. Type into it or stop it from the task list above the \
                     message box."
                }
                _ => {
                    "Keeps running after the call returns, with no time limit. \
                     Stop it from the task list above the message box."
                }
            };
            ui.label(RichText::new(label).small().color(theme::ACCENT))
                .on_hover_text(hover);
        }
        if run.auto_approved {
            ui.label(
                RichText::new("auto-approved")
                    .small()
                    .color(ui.visuals().warn_fg_color),
            )
            .on_hover_text(
                "Ran without asking: Auto mode allowed it, permissions were \
                 bypassed, or the command is always allowed in this chat or project.",
            );
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            state_badge(ui, run, patch);
        });
    });
}

fn state_badge(ui: &mut egui::Ui, run: &ToolRun, patch: Option<&changes::PatchState>) {
    let muted = theme::muted(ui.visuals());
    let error = ui.visuals().error_fg_color;
    let (text, color) = match run.state {
        ToolState::HookCheck => ("Running hooks".to_owned(), muted),
        ToolState::Pending => ("Needs approval".to_owned(), theme::ACCENT),
        ToolState::Asking => ("Waiting for you".to_owned(), theme::ACCENT),
        ToolState::Running => ("Running".to_owned(), muted),
        ToolState::Finished if run.kind == ToolKind::Patch => match run.exit_code {
            Some(0) => match changes::reverted_badge(patch) {
                Some(reverted) => (reverted.to_owned(), muted),
                None => ("Applied".to_owned(), SUCCESS),
            },
            _ => ("Failed".to_owned(), error),
        },
        ToolState::Finished
            if run.kind == ToolKind::Agent && changes::reverted_badge(patch).is_some() =>
        {
            match patch.map(|p| p.reverted) {
                Some(Reverted::All) => ("Changes reverted".to_owned(), muted),
                _ => ("Changes partly reverted".to_owned(), muted),
            }
        }
        ToolState::Finished
            if run.task.is_some() && run.exit_code == Some(0) && runs_in_background(run) =>
        {
            ("In background".to_owned(), muted)
        }
        ToolState::Finished
            if matches!(
                run.kind,
                ToolKind::Read
                    | ToolKind::Mcp
                    | ToolKind::Agent
                    | ToolKind::Task
                    | ToolKind::Input
                    | ToolKind::Computer
            ) =>
        {
            match run.exit_code {
                Some(0) => ("Done".to_owned(), SUCCESS),
                _ => ("Failed".to_owned(), error),
            }
        }
        ToolState::Finished => match run.exit_code {
            Some(0) => ("Exit 0".to_owned(), SUCCESS),
            Some(code) => (format!("Exit {code}"), error),
            None => ("Stopped".to_owned(), error),
        },
        ToolState::Denied if run.blocked_by_hook() => ("Blocked by hook".to_owned(), error),
        ToolState::Denied => ("Denied".to_owned(), muted),
        ToolState::Cancelled => ("Not run".to_owned(), muted),
        ToolState::Invalid => ("Invalid call".to_owned(), error),
    };
    ui.label(RichText::new(text).small().strong().color(color));
}
