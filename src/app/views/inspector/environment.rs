//! The conversation info panel's environment sections: the folder the chat
//! works in, its git state and the system commands run on; MCP servers;
//! skills; and what the chat always allows.

use std::path::Path;

use eframe::egui::{self, Color32, RichText, Sense};

use super::{
    InspectorProps, Lead, empty, item, item_with, menu_entry, menu_row, pill, pills, section,
    section_with_action,
};
use crate::app::action::Action;
use crate::app::git_info::GitInfo;
use crate::app::theme::{self, Icon};
use crate::app::views::header::folder_name;
use crate::app::views::mcp_settings::{CONNECTED, WAITING};
use crate::app::views::settings::saved_rules;
use crate::app::workspace;
use crate::mcp::{Server, ServerStatus};
use crate::permissions::saved::{Rule, Scope};
use crate::project_docs::DocFile;
use crate::skills::Skill;

/// Most skills listed before the rest are summed up.
const MAX_SKILLS: usize = 12;

/// Longest skill name shown, in characters; longer ones are cut so a name
/// always fits on a line of the panel.
const MAX_NAME_CHARS: usize = 28;

/// Longest skill description shown on hover, in characters.
const DESCRIPTION_CHARS: usize = 300;

// ---------------------------------------------------------------------------
// Environment

/// Where the chat works (a menu to show, copy or change it), its git state,
/// and the system commands run on.
pub(super) fn workspace(ui: &mut egui::Ui, props: &InspectorProps<'_>, actions: &mut Vec<Action>) {
    section(ui, "Environment", None, |ui| {
        folder_row(ui, props, actions);
        if let Some(git) = props.git {
            git_rows(ui, git);
        }
        system_row(ui);
        instructions_row(ui, props.project_docs, actions);
    });
}

fn folder_row(ui: &mut egui::Ui, props: &InspectorProps<'_>, actions: &mut Vec<Action>) {
    let dir = props.workdir;
    let value = if dir.is_dir() {
        RichText::new(parent_label(dir))
    } else {
        RichText::new("Missing").color(ui.visuals().error_fg_color)
    };
    let mut hover = dir.display().to_string();
    if !dir.is_dir() {
        hover.push_str("\nThis folder doesn't exist.");
    }
    if props.default_workdir == Some(dir) {
        hover.push_str("\nDefault for new chats");
    }
    menu_row(
        ui,
        Lead::Icon(Icon::Folder),
        folder_name(dir),
        Some(value),
        &hover,
        |ui| {
            if menu_entry(ui, Some(Icon::Folder), workspace::reveal_label()) {
                actions.push(Action::RevealWorkdir(dir.to_owned()));
            }
            if menu_entry(ui, Some(Icon::Copy), "Copy path") {
                ui.ctx().copy_text(dir.display().to_string());
            }
            ui.separator();
            if menu_entry(ui, Some(Icon::Pencil), "Change folder…") {
                actions.push(Action::ChooseWorkdir);
            }
            if props.default_workdir != Some(dir)
                && menu_entry(ui, Some(Icon::Pin), "Use for new chats")
            {
                actions.push(Action::SetDefaultWorkdir(dir.to_owned()));
            }
        },
    );
}

/// The folder a path sits in, with the home folder as `~`: `~/dev`.
fn parent_label(dir: &Path) -> String {
    let Some(parent) = dir.parent() else {
        return String::new();
    };
    if let Some(home) = dirs::home_dir()
        && let Ok(rest) = parent.strip_prefix(&home)
    {
        return if rest.as_os_str().is_empty() {
            "~".to_owned()
        } else {
            format!("~/{}", rest.display())
        };
    }
    parent.display().to_string()
}

/// Branch, uncommitted changes and the latest commit.
fn git_rows(ui: &mut egui::Ui, git: &GitInfo) {
    let visuals = ui.visuals().clone();
    let error = visuals.error_fg_color;
    let repo_note = (!git.subdir.is_empty()).then(|| {
        format!(
            "\nIn repository {} ({})",
            folder_name(&git.root),
            git.subdir
        )
    });

    let (label, value, hover) = match &git.branch {
        Some(branch) => {
            let (_, hover) = branch_text(branch, git);
            (branch.clone(), branch_sync(git), hover.unwrap_or_default())
        }
        None => {
            let label = match &git.last_commit {
                Some(commit) => format!("Detached at {}", commit.sha),
                None => "Detached".to_owned(),
            };
            (label, None, "Not on a branch".to_owned())
        }
    };
    let value = value.map(|v| {
        if git.upstream_gone {
            RichText::new(v).color(error)
        } else {
            RichText::new(v)
        }
    });
    item(ui, Lead::Icon(Icon::Branch), label, value, Sense::hover())
        .on_hover_text(format!("{hover}{}", repo_note.unwrap_or_default()));

    let changes = &git.changes;
    let (label, value) = if changes.files == 0 {
        ("No uncommitted changes", None)
    } else if changes.conflicted > 0 {
        (
            "Uncommitted changes",
            Some(RichText::new(format!("{} conflicted", changes.conflicted)).color(error)),
        )
    } else {
        (
            "Uncommitted changes",
            Some(RichText::new(plural_files(changes.files))),
        )
    };
    let response = item(ui, Lead::Icon(Icon::Diff), label, value, Sense::hover());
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
        Some(commit) => {
            item(
                ui,
                Lead::Icon(Icon::Commit),
                commit.subject.as_str(),
                Some(RichText::new(&commit.sha).monospace()),
                Sense::hover(),
            )
            .on_hover_text(format!("Last commit\n{} {}", commit.sha, commit.subject));
        }
        None => {
            item(
                ui,
                Lead::Icon(Icon::Commit),
                "No commits yet",
                None,
                Sense::hover(),
            );
        }
    }
}

/// How the branch stands against its upstream, for the row's right side:
/// `↑2 ↓1`, `Up to date`, `Local only`, `Upstream gone`.
fn branch_sync(git: &GitInfo) -> Option<String> {
    if git.upstream.is_none() {
        return Some("Local only".to_owned());
    }
    if git.upstream_gone {
        return Some("Upstream gone".to_owned());
    }
    let mut parts = Vec::new();
    if git.ahead > 0 {
        parts.push(format!("↑{}", git.ahead));
    }
    if git.behind > 0 {
        parts.push(format!("↓{}", git.behind));
    }
    Some(if parts.is_empty() {
        "Up to date".to_owned()
    } else {
        parts.join(" ")
    })
}

/// `1 file`, `3 files`.
fn plural_files(n: usize) -> String {
    if n == 1 {
        "1 file".to_owned()
    } else {
        format!("{n} files")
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

/// The system commands run on, and the shell that runs them.
fn system_row(ui: &mut egui::Ui) {
    let os = os_name();
    let shell = crate::tools::shell::shell_name();
    let hover = if cfg!(windows) {
        "Commands run with cmd /C.".to_owned()
    } else {
        let status = crate::tools::shell_env::status();
        crate::tools::shell_env::describe(&status)
    };
    item(
        ui,
        Lead::Icon(Icon::Laptop),
        format!("{os} · {}", std::env::consts::ARCH),
        Some(RichText::new(shell)),
        Sense::hover(),
    )
    .on_hover_text(hover);
}

/// The AGENTS.md and CLAUDE.md files the model gets: how many, each path on
/// hover, and a menu that opens one.
fn instructions_row(ui: &mut egui::Ui, files: Option<&[DocFile]>, actions: &mut Vec<Action>) {
    const LABEL: &str = "Project instructions";
    let (files, value, hover) = match files {
        None => (
            &[][..],
            "Off".to_owned(),
            "AGENTS.md and CLAUDE.md files are turned off in Settings → Chats.".to_owned(),
        ),
        Some([]) => (
            &[][..],
            "None".to_owned(),
            "No AGENTS.md or CLAUDE.md applies to this folder: none in ~/.codex or ~/.claude, \
             or from the repository root down to here."
                .to_owned(),
        ),
        Some(files) => (files, files_value(files), files_hover(files)),
    };
    if files.is_empty() {
        item(
            ui,
            Lead::Icon(Icon::File),
            LABEL,
            Some(RichText::new(value)),
            Sense::hover(),
        )
        .on_hover_text(hover);
        return;
    }
    menu_row(
        ui,
        Lead::Icon(Icon::File),
        LABEL,
        Some(RichText::new(value)),
        &hover,
        |ui| {
            for file in files {
                let folder = file
                    .path
                    .parent()
                    .map_or_else(String::new, |dir| format!(" in {}", folder_name(dir)));
                let label = format!("Open {}{folder}", file_name(&file.path));
                // Opening the path opens the file in the system's default app.
                if menu_entry(ui, Some(Icon::File), &label) {
                    actions.push(Action::RevealWorkdir(file.path.clone()));
                }
            }
        },
    );
}

/// `AGENTS.md` for one file, `3 files` for more.
fn files_value(files: &[DocFile]) -> String {
    match files {
        [file] => file_name(&file.path),
        _ => format!("{} files", files.len()),
    }
}

/// Each file's path, with a note on those cut by the size limit.
fn files_hover(files: &[DocFile]) -> String {
    let lines: Vec<String> = files
        .iter()
        .map(|file| {
            let note = if file.left_out() {
                " (left out: over the size limit)"
            } else if file.truncated {
                " (cut short: over the size limit)"
            } else {
                ""
            };
            format!("{}{note}", file.path.display())
        })
        .collect();
    format!(
        "Sent to the model with the system prompt:\n{}",
        lines.join("\n")
    )
}

/// A path's last part, like `AGENTS.md`.
fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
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

// ---------------------------------------------------------------------------
// MCP servers

/// Each MCP server with its status and tool count; click one for a menu.
pub(super) fn connectors(ui: &mut egui::Ui, servers: &[Server], actions: &mut Vec<Action>) {
    let connected = servers
        .iter()
        .filter(|s| s.status == ServerStatus::Connected)
        .count();
    let summary = (!servers.is_empty()).then(|| format!("{connected}/{} on", servers.len()));
    let manage = section_with_action(
        ui,
        "MCP servers",
        summary.as_deref(),
        Some(("Manage", "Open the MCP server settings")),
        |ui| {
            if servers.is_empty() {
                let add = item(
                    ui,
                    Lead::Icon(Icon::Plus),
                    "Add a server",
                    None,
                    Sense::click(),
                );
                if add.clicked() {
                    actions.push(Action::AddMcpServer);
                }
            }
            for server in servers {
                server_row(ui, server, actions);
            }
        },
    );
    if manage {
        actions.push(Action::OpenMcpSettings);
    }
}

/// A server: a status dot, its name, its status or tool count and, when it
/// needs one, a button. Clicking it opens a menu.
fn server_row(ui: &mut egui::Ui, server: &Server, actions: &mut Vec<Action>) {
    let visuals = ui.visuals().clone();
    let muted = theme::muted(&visuals);
    let (text, color): (String, Color32) = match &server.status {
        ServerStatus::Connected => (plural_tools(server.tools.len()), CONNECTED),
        ServerStatus::Starting => ("Starting…".to_owned(), muted),
        ServerStatus::NeedsSignIn => ("Needs sign-in".to_owned(), WAITING),
        ServerStatus::SigningIn => ("Signing in…".to_owned(), WAITING),
        ServerStatus::Failed(_) => ("Failed".to_owned(), visuals.error_fg_color),
        ServerStatus::Disabled => ("Off".to_owned(), muted.gamma_multiply(0.6)),
    };
    let row = item_with(
        ui,
        Lead::Dot(color),
        server.name.as_str(),
        Sense::click(),
        |ui| {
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
                && theme::soft_button(ui, label).on_hover_text(hover).clicked()
            {
                actions.push(action);
            }
            let status = ui.label(RichText::new(&text).size(12.0).color(muted));
            if let ServerStatus::Failed(error) = &server.status {
                status.on_hover_text(error);
            }
        },
    );
    let enabled = server.status != ServerStatus::Disabled;
    theme::popup_above(
        &row,
        egui::Popup::menu(&row).align(egui::RectAlign::BOTTOM_END),
        |ui| {
            ui.set_min_width(200.0);
            if enabled && menu_entry(ui, None, "Reconnect") {
                actions.push(Action::ReconnectMcpServer(server.name.clone()));
            }
            if server.status == ServerStatus::NeedsSignIn && menu_entry(ui, None, "Sign in…") {
                actions.push(Action::SignInMcpServer(server.name.clone()));
            }
            let toggle = if enabled { "Turn off" } else { "Turn on" };
            if menu_entry(ui, None, toggle) {
                actions.push(Action::SetMcpServerEnabled(server.name.clone(), !enabled));
            }
            ui.separator();
            if menu_entry(ui, Some(Icon::Pencil), "Edit…") {
                actions.push(Action::EditMcpServer(server.name.clone()));
            }
        },
    );
}

/// `server › tool` for an MCP function name, when a server has that tool.
fn mcp_tool_name(servers: &[Server], function: &str) -> Option<String> {
    servers
        .iter()
        .flat_map(|s| &s.tools)
        .find(|t| t.function == function)
        .map(|t| format!("{} › {}", t.server, t.def.name))
}

/// `1 tool`, `3 tools`.
fn plural_tools(n: usize) -> String {
    if n == 1 {
        "1 tool".to_owned()
    } else {
        format!("{n} tools")
    }
}

// ---------------------------------------------------------------------------
// Skills

/// The skills that are on, as tags; the description shows on hover.
pub(super) fn skills(ui: &mut egui::Ui, skills: &[&Skill]) {
    let summary = (!skills.is_empty()).then(|| skills.len().to_string());
    section(ui, "Skills", summary.as_deref(), |ui| {
        if skills.is_empty() {
            empty(ui, "No skills are on.");
            return;
        }
        pills(ui, |ui| {
            for skill in skills.iter().take(MAX_SKILLS) {
                let tag = pill(ui, &cut_chars(&skill.name, MAX_NAME_CHARS));
                let description = skill.description.split_whitespace().collect::<Vec<_>>();
                if !description.is_empty() {
                    tag.on_hover_text(cut_chars(&description.join(" "), DESCRIPTION_CHARS));
                }
            }
            let rest = &skills[skills.len().min(MAX_SKILLS)..];
            if !rest.is_empty() {
                let names: Vec<&str> = rest.iter().map(|s| s.name.as_str()).collect();
                pill(ui, &format!("+{} more", rest.len())).on_hover_text(names.join(", "));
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

// ---------------------------------------------------------------------------
// Always allowed

/// Commands and MCP tools this chat runs without asking: the chat's own, with
/// a button to forget them, then the rules saved for its folder (marked
/// saved; removed in Settings). Hidden when there are none.
pub(super) fn always_allowed(
    ui: &mut egui::Ui,
    props: &InspectorProps<'_>,
    actions: &mut Vec<Action>,
) {
    let (commands, tools) = props.chat.map_or((&[][..], &[][..]), |chat| {
        (
            chat.allowed_commands.as_slice(),
            chat.allowed_tools.as_slice(),
        )
    });
    let in_chat = commands.len() + tools.len();
    let count = in_chat + props.saved_rules.len();
    if count == 0 {
        return;
    }
    let summary = count.to_string();
    let clear = section_with_action(
        ui,
        "Always allowed",
        Some(&summary),
        (in_chat > 0).then_some(("Clear", "Ask again before running these in this chat")),
        |ui| {
            for allowed in commands {
                item(
                    ui,
                    Lead::Icon(Icon::Terminal),
                    RichText::new(&allowed.command).monospace().size(12.0),
                    None,
                    Sense::hover(),
                )
                .on_hover_text(format!(
                    "{}\nin {}",
                    allowed.command,
                    allowed.dir.display()
                ));
            }
            for function in tools {
                let (label, hover) = match mcp_tool_name(props.mcp_servers, function) {
                    Some(name) => (RichText::new(&name), format!("MCP tool {name}")),
                    None => (
                        RichText::new(function).monospace().size(12.0),
                        "MCP tool (its server isn't connected)".to_owned(),
                    ),
                };
                item(ui, Lead::Icon(Icon::Plug), label, None, Sense::hover()).on_hover_text(hover);
            }
            for (scope, rule) in &props.saved_rules {
                let (label, hover) = saved_rules::describe(rule, props.mcp_servers);
                let icon = match rule {
                    Rule::Tool { .. } => Icon::Plug,
                    Rule::Command { .. } | Rule::Prefix { .. } => Icon::Terminal,
                };
                let place = match scope {
                    Scope::Everywhere => "every folder".to_owned(),
                    Scope::Folder(folder) => folder.display().to_string(),
                };
                let muted = theme::muted(ui.visuals());
                item(
                    ui,
                    Lead::Icon(icon),
                    label,
                    Some(RichText::new("saved").small().color(muted)),
                    Sense::hover(),
                )
                .on_hover_text(format!(
                    "{hover}\nSaved for {place}. Remove it in Settings → Chats."
                ));
            }
        },
    );
    if clear {
        actions.push(Action::ClearAllowedCommands);
    }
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

    #[test]
    fn describes_branch_sync() {
        let mut git = GitInfo::default();
        assert_eq!(branch_sync(&git).as_deref(), Some("Local only"));
        git.upstream = Some("origin/main".into());
        assert_eq!(branch_sync(&git).as_deref(), Some("Up to date"));
        git.ahead = 2;
        assert_eq!(branch_sync(&git).as_deref(), Some("↑2"));
        git.behind = 1;
        assert_eq!(branch_sync(&git).as_deref(), Some("↑2 ↓1"));
        git.ahead = 0;
        assert_eq!(branch_sync(&git).as_deref(), Some("↓1"));
        git.upstream_gone = true;
        assert_eq!(branch_sync(&git).as_deref(), Some("Upstream gone"));
    }

    #[test]
    fn counts_files() {
        assert_eq!(plural_files(1), "1 file");
        assert_eq!(plural_files(0), "0 files");
        assert_eq!(plural_files(3), "3 files");
    }

    #[test]
    fn labels_the_parent_folder() {
        assert_eq!(parent_label(Path::new("/")), "");
        assert_eq!(parent_label(Path::new("/srv/app")), "/srv");
        if let Some(home) = dirs::home_dir() {
            assert_eq!(parent_label(&home.join("project")), "~");
            assert_eq!(parent_label(&home.join("dev/project")), "~/dev");
        }
    }
}
