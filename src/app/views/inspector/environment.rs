//! The conversation info panel's environment sections: the folder the chat
//! works in and its git state, the system commands run on, MCP servers,
//! skills, and what the chat always allows.

use eframe::egui::{self, Align, Layout, RichText};

use super::{InspectorProps, empty, row, section};
use crate::app::action::Action;
use crate::app::git_info::GitInfo;
use crate::app::theme;
use crate::app::views::header::folder_name;
use crate::app::views::mcp_settings::{CONNECTED, WAITING};
use crate::app::workspace;
use crate::mcp::{Server, ServerStatus};
use crate::skills::Skill;

/// Most skills listed before the rest are summed up.
const MAX_SKILLS: usize = 10;

/// Longest skill name shown, in characters; longer ones are cut so a name
/// always fits on a line of the panel.
const MAX_NAME_CHARS: usize = 32;

/// Longest skill description shown on hover, in characters.
const DESCRIPTION_CHARS: usize = 300;

pub(super) fn show(ui: &mut egui::Ui, props: &InspectorProps<'_>, actions: &mut Vec<Action>) {
    folder(ui, props, actions);
    system(ui);
    mcp_servers(ui, props.mcp_servers, actions);
    skills(ui, &props.skills);
    always_allowed(ui, props, actions);
}

/// Where the chat works, with buttons to show or change it, and its git state.
fn folder(ui: &mut egui::Ui, props: &InspectorProps<'_>, actions: &mut Vec<Action>) {
    let dir = props.workdir;
    section(ui, "Folder", Some(&folder_name(dir)), |ui| {
        let muted = theme::muted(ui.visuals());
        ui.add(
            egui::Label::new(RichText::new(dir.display().to_string()).small().monospace())
                .selectable(true)
                .wrap(),
        );
        if !dir.is_dir() {
            let error = ui.visuals().error_fg_color;
            ui.label(
                RichText::new("This folder doesn't exist.")
                    .small()
                    .color(error),
            );
        }
        if props.default_workdir == Some(dir) {
            ui.label(RichText::new("Default for new chats").small().color(muted));
        }
        ui.horizontal(|ui| {
            if ui.small_button(workspace::reveal_label()).clicked() {
                actions.push(Action::RevealWorkdir(dir.to_owned()));
            }
            if ui
                .small_button("Change…")
                .on_hover_text("Choose another folder for this chat")
                .clicked()
            {
                actions.push(Action::ChooseWorkdir);
            }
        });
        if let Some(git) = props.git {
            ui.add_space(4.0);
            git_rows(ui, git);
        }
    });
}

/// Branch, uncommitted changes and the latest commit.
fn git_rows(ui: &mut egui::Ui, git: &GitInfo) {
    let muted = theme::muted(ui.visuals());
    if !git.subdir.is_empty() {
        ui.scope(|ui| row(ui, "Repository", folder_name(&git.root)))
            .response
            .on_hover_text(format!(
                "{}\nThis folder is {} inside it.",
                git.root.display(),
                git.subdir
            ));
    }
    match &git.branch {
        Some(branch) => {
            let (value, hover) = branch_text(branch, git);
            let response = ui.scope(|ui| row(ui, "Branch", value)).response;
            if let Some(hover) = hover {
                response.on_hover_text(hover);
            }
        }
        None => {
            let value = match &git.last_commit {
                Some(commit) => format!("Detached at {}", commit.sha),
                None => "Detached".to_owned(),
            };
            row(ui, "Branch", value);
        }
    }

    let changes = &git.changes;
    let value = if changes.files == 0 {
        RichText::new("Clean").color(muted)
    } else if changes.conflicted > 0 {
        RichText::new(format!(
            "{} changed · {} conflicted",
            changes.files, changes.conflicted
        ))
        .color(ui.visuals().error_fg_color)
    } else {
        RichText::new(format!("{} changed", changes.files))
    };
    let response = ui.scope(|ui| row(ui, "Changes", value)).response;
    if changes.files > 0 {
        let parts = [
            (changes.staged, "staged"),
            (changes.unstaged, "unstaged"),
            (changes.untracked, "untracked"),
            (changes.conflicted, "conflicted"),
        ];
        let hover: Vec<String> = parts
            .iter()
            .filter(|(n, _)| *n > 0)
            .map(|(n, kind)| format!("{n} {kind}"))
            .collect();
        response.on_hover_text(hover.join(" · "));
    }

    match &git.last_commit {
        Some(commit) => row(
            ui,
            "Last commit",
            format!("{} {}", commit.sha, commit.subject),
        ),
        None => row(ui, "Last commit", RichText::new("None yet").color(muted)),
    }
}

/// The branch with how far it is from its upstream, like `main ↑2 ↓1`, and
/// a hover note about the upstream.
fn branch_text(branch: &str, git: &GitInfo) -> (String, Option<String>) {
    let Some(upstream) = &git.upstream else {
        return (branch.to_owned(), Some("No upstream branch".to_owned()));
    };
    if git.upstream_gone {
        return (
            format!("{branch} (upstream gone)"),
            Some(format!("{upstream} no longer exists")),
        );
    }
    let mut text = branch.to_owned();
    let mut notes = vec![format!("Tracks {upstream}")];
    if git.ahead > 0 {
        text.push_str(&format!(" ↑{}", git.ahead));
        notes.push(plural(git.ahead, "commit", "to push"));
    }
    if git.behind > 0 {
        text.push_str(&format!(" ↓{}", git.behind));
        notes.push(plural(git.behind, "commit", "to pull"));
    }
    (text, Some(notes.join("\n")))
}

/// `1 commit to push`, `2 commits to push`.
fn plural(n: u32, noun: &str, rest: &str) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{n} {noun}{s} {rest}")
}

/// The system commands run on and the shell that runs them.
fn system(ui: &mut egui::Ui) {
    let os = os_name();
    section(ui, "Environment", Some(os), |ui| {
        row(ui, "System", format!("{os} · {}", std::env::consts::ARCH));
        let shell = crate::tools::shell::shell_name();
        let hover = if cfg!(windows) {
            "Commands run with cmd /C."
        } else {
            "Commands run in a login shell, so PATH matches your terminal."
        };
        ui.scope(|ui| row(ui, "Shell", shell))
            .response
            .on_hover_text(hover);
    });
}

/// This system's name, as people write it.
fn os_name() -> &'static str {
    match std::env::consts::OS {
        "macos" => "macOS",
        "linux" => "Linux",
        "windows" => "Windows",
        "freebsd" => "FreeBSD",
        other => other,
    }
}

/// Each MCP server with its status and tool count.
fn mcp_servers(ui: &mut egui::Ui, servers: &[Server], actions: &mut Vec<Action>) {
    let connected = servers
        .iter()
        .filter(|s| s.status == ServerStatus::Connected)
        .count();
    let summary = (!servers.is_empty()).then(|| format!("{connected} connected"));
    section(ui, "MCP servers", summary.as_deref(), |ui| {
        if servers.is_empty() {
            empty(ui, "No MCP servers");
        }
        for server in servers {
            server_row(ui, server, actions);
        }
        ui.add_space(2.0);
        if ui
            .small_button("Manage…")
            .on_hover_text("Open the MCP servers settings")
            .clicked()
        {
            actions.push(Action::OpenMcpSettings);
        }
    });
}

/// A server's name on the left; its status, and a button when it needs one,
/// on the right.
fn server_row(ui: &mut egui::Ui, server: &Server, actions: &mut Vec<Action>) {
    let visuals = ui.visuals().clone();
    let muted = theme::muted(&visuals);
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let (text, color) = match &server.status {
                ServerStatus::Connected => (plural_tools(server.tools.len()), CONNECTED),
                ServerStatus::Starting => ("Starting…".to_owned(), muted),
                ServerStatus::NeedsSignIn => ("Needs sign-in".to_owned(), WAITING),
                ServerStatus::SigningIn => ("Signing in…".to_owned(), WAITING),
                ServerStatus::Failed(_) => ("Failed".to_owned(), visuals.error_fg_color),
                ServerStatus::Disabled => ("Off".to_owned(), muted),
            };
            let button = match &server.status {
                ServerStatus::NeedsSignIn => Some((
                    "Sign in",
                    "Sign in to this server in the browser",
                    Action::SignInMcpServer(server.name.clone()),
                )),
                ServerStatus::Failed(_) => Some((
                    "Retry",
                    "Stop the server and start it again",
                    Action::ReconnectMcpServer(server.name.clone()),
                )),
                _ => None,
            };
            if let Some((label, hover, action)) = button
                && ui.small_button(label).on_hover_text(hover).clicked()
            {
                actions.push(action);
            }
            let chip = theme::chip(ui, &text, color);
            if let ServerStatus::Failed(error) = &server.status {
                chip.on_hover_text(error);
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(egui::Label::new(RichText::new(&server.name).small()).truncate());
            });
        });
    });
}

/// `1 tool`, `3 tools`.
fn plural_tools(n: usize) -> String {
    if n == 1 {
        "1 tool".to_owned()
    } else {
        format!("{n} tools")
    }
}

/// The skills that are on, by name; the description shows on hover.
fn skills(ui: &mut egui::Ui, skills: &[&Skill]) {
    let summary = (!skills.is_empty()).then(|| skills.len().to_string());
    section(ui, "Skills", summary.as_deref(), |ui| {
        if skills.is_empty() {
            empty(ui, "No skills");
            return;
        }
        let muted = theme::muted(ui.visuals());
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
            for skill in skills.iter().take(MAX_SKILLS) {
                // A single label, not `theme::chip`'s frame: only whole
                // widgets move to the next line, and a frame would overflow.
                let name = RichText::new(format!(" {} ", cut_chars(&skill.name, MAX_NAME_CHARS)))
                    .size(11.5)
                    .color(muted)
                    .background_color(muted.gamma_multiply(0.16));
                let chip = ui.add(egui::Label::new(name).wrap_mode(egui::TextWrapMode::Extend));
                let description = skill.description.split_whitespace().collect::<Vec<_>>();
                if !description.is_empty() {
                    chip.on_hover_text(cut_chars(&description.join(" "), DESCRIPTION_CHARS));
                }
            }
            let rest = &skills[skills.len().min(MAX_SKILLS)..];
            if !rest.is_empty() {
                let names: Vec<&str> = rest.iter().map(|s| s.name.as_str()).collect();
                let more = RichText::new(format!("+{} more", rest.len()))
                    .small()
                    .color(muted);
                ui.add(egui::Label::new(more).wrap_mode(egui::TextWrapMode::Extend))
                    .on_hover_text(names.join(", "));
            }
        });
    });
}

/// `text` cut to `max` characters, with an ellipsis when cut.
fn cut_chars(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", text[..end].trim_end()),
        None => text.to_owned(),
    }
}

/// Commands and MCP tools this chat runs without asking, with a button to
/// forget them. Hidden when there are none.
fn always_allowed(ui: &mut egui::Ui, props: &InspectorProps<'_>, actions: &mut Vec<Action>) {
    let Some(chat) = props.chat else {
        return;
    };
    let count = chat.allowed_commands.len() + chat.allowed_tools.len();
    if count == 0 {
        return;
    }
    let summary = count.to_string();
    section(ui, "Always allowed", Some(&summary), |ui| {
        for allowed in &chat.allowed_commands {
            ui.add(
                egui::Label::new(RichText::new(&allowed.command).small().monospace()).truncate(),
            )
            .on_hover_text(format!(
                "{}\nin {}",
                allowed.command,
                allowed.dir.display()
            ));
        }
        for function in &chat.allowed_tools {
            ui.add(egui::Label::new(RichText::new(function).small().monospace()).truncate())
                .on_hover_text("MCP tool");
        }
        ui.add_space(2.0);
        if ui
            .small_button("Clear")
            .on_hover_text("Ask again before running these in this chat")
            .clicked()
        {
            actions.push(Action::ClearAllowedCommands);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuts_long_text() {
        assert_eq!(cut_chars("short", 10), "short");
        assert_eq!(cut_chars("one two three", 7), "one two…");
    }

    #[test]
    fn branch_shows_ahead_and_behind() {
        let git = GitInfo {
            upstream: Some("origin/main".into()),
            ahead: 2,
            behind: 1,
            ..GitInfo::default()
        };
        let (text, hover) = branch_text("main", &git);
        assert_eq!(text, "main ↑2 ↓1");
        assert_eq!(
            hover.as_deref(),
            Some("Tracks origin/main\n2 commits to push\n1 commit to pull")
        );
    }
}
