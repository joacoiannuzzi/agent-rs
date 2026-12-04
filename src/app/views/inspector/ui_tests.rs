//! Headless UI tests for the panel: render it with `egui_kittest`, find
//! rows, buttons and menu items by their accessibility labels, click them,
//! and check the actions the panel asks for.

use std::path::PathBuf;

use eframe::egui::{self, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

use super::{InspectorProps, show};
use crate::app::action::Action;
use crate::app::checkpoints::CheckpointAction;
use crate::app::context_analysis::{Analysis, Category, Item};
use crate::app::git_info::{Changes, Commit, GitInfo};
use crate::app::theme;
use crate::app::views::context_meter::ContextMeter;
use crate::chats::{AllowedCommand, Chat};
use crate::codex::limits::{self, LimitWindow};
use crate::codex::{ModelInfo, RateLimits, Usage};
use crate::conversation::{Conversation, Part, Status, ToolKind, ToolRun, ToolState};
use crate::mcp::{Server, ServerStatus};
use crate::permissions::PermissionMode;
use crate::permissions::saved::{Rule, Scope};
use crate::project_docs::{DocFile, Scope as DocScope};
use crate::skills::{Skill, Source};
use crate::tasks::{TaskKind, TaskStatus, Tasks};
use crate::tools::plan::{Plan, PlanStep, StepStatus};

const CHAT: &str = "chat-1";

/// Everything the panel reads, owned, plus the actions it asked for.
struct Fixture {
    chat: Option<Chat>,
    empty: Conversation,
    busy: bool,
    models: Vec<ModelInfo>,
    model_slug: String,
    effort: Option<String>,
    mode: PermissionMode,
    workdir: PathBuf,
    default_workdir: Option<PathBuf>,
    meter: Option<ContextMeter>,
    analysis: Option<Analysis>,
    tasks: Tasks,
    servers: Vec<Server>,
    skills: Vec<Skill>,
    git: Option<GitInfo>,
    project_docs: Vec<DocFile>,
    limits: Option<RateLimits>,
    saved_rules: Vec<(Scope, Rule)>,
    dark: bool,
    actions: Vec<Action>,
}

impl Fixture {
    /// A new chat: nothing sent, no git, no servers, models loaded.
    fn new() -> Self {
        Self {
            chat: None,
            empty: Conversation::default(),
            busy: false,
            models: vec![model("gpt-a", "GPT A"), model("gpt-b", "GPT B")],
            model_slug: "gpt-a".into(),
            effort: None,
            mode: PermissionMode::Ask,
            workdir: PathBuf::from("/Users/someone/dev/project"),
            default_workdir: None,
            meter: Some(ContextMeter {
                window: 200_000,
                ..ContextMeter::default()
            }),
            analysis: None,
            tasks: Tasks::default(),
            servers: Vec::new(),
            skills: Vec::new(),
            git: None,
            project_docs: Vec::new(),
            limits: None,
            saved_rules: Vec::new(),
            dark: false,
            actions: Vec::new(),
        }
    }

    /// A chat with one finished exchange that ran a shell command and
    /// edited a file.
    fn with_chat() -> Self {
        let mut conversation = Conversation::default();
        conversation.push_user("fix the build".into());
        conversation.start_reply();
        if let Some(reply) = conversation.streaming_reply() {
            reply.parts = vec![
                tool(ToolKind::Shell, "cargo build", ""),
                tool(
                    ToolKind::Patch,
                    "*** Begin Patch\n*** Update File: src/main.rs\n@@\n-a\n+b\n*** End Patch",
                    "",
                ),
            ];
            reply.usage = Some(Usage {
                input_tokens: 12_000,
                cached_input_tokens: 4_000,
                output_tokens: 800,
                reasoning_tokens: 100,
                total_tokens: 12_800,
                requests: 2,
                context_tokens: 12_800,
            });
        }
        conversation.finish_reply(Status::Done);
        let mut fixture = Self::new();
        fixture.chat = Some(Chat {
            id: CHAT.into(),
            title: "Fix the build".into(),
            created_at: 1_700_000_000,
            updated_at: 1_700_000_100,
            auto_titled: true,
            user_titled: false,
            pinned: false,
            conversation,
            workdir: None,
            allowed_commands: Vec::new(),
            plan: None,
            allowed_tools: Vec::new(),
        });
        fixture.meter = Some(ContextMeter {
            used: Some(12_800),
            window: 200_000,
            can_compact: true,
            ..ContextMeter::default()
        });
        fixture
    }

    fn harness(self) -> Harness<'static, Fixture> {
        let mut harness = Harness::builder()
            .with_size(vec2(340.0, 2400.0))
            .with_context_setup(theme::apply)
            .build_ui_state(
                |ui, fixture: &mut Fixture| {
                    let theme = if fixture.dark {
                        egui::Theme::Dark
                    } else {
                        egui::Theme::Light
                    };
                    ui.ctx().set_theme(theme);
                    let actions = show(ui, &fixture.props());
                    fixture.actions.extend(actions);
                },
                self,
            );
        harness.run_ok();
        harness
    }

    fn props(&self) -> InspectorProps<'_> {
        let conversation = self
            .chat
            .as_ref()
            .map_or(&self.empty, |chat| &chat.conversation);
        InspectorProps {
            chat: self.chat.as_ref(),
            conversation,
            busy: self.busy,
            model: self.models.iter().find(|m| m.slug == self.model_slug),
            models: &self.models,
            model_slug: &self.model_slug,
            effort: self.effort.as_deref(),
            permission_mode: self.mode,
            workdir: &self.workdir,
            default_workdir: self.default_workdir.as_deref(),
            meter: self.meter.clone(),
            analysis: self.analysis.as_ref(),
            tasks: self.tasks.for_chat(CHAT).collect(),
            plan: self.chat.as_ref().and_then(|c| c.plan.as_ref()),
            mcp_servers: &self.servers,
            skills: self.skills.iter().collect(),
            git: self.git.as_ref(),
            project_docs: Some(&self.project_docs),
            limits: self.limits.as_ref(),
            saved_rules: self
                .saved_rules
                .iter()
                .map(|(scope, rule)| (scope.clone(), rule))
                .collect(),
        }
    }
}

fn model(slug: &str, name: &str) -> ModelInfo {
    ModelInfo {
        slug: slug.into(),
        display_name: name.into(),
        efforts: vec!["low".into(), "medium".into(), "high".into()],
        default_effort: Some("medium".into()),
        freeform_apply_patch: false,
        parallel_tool_calls: true,
        context_window: Some(200_000),
    }
}

fn tool(kind: ToolKind, command: &str, arguments: &str) -> Part {
    Part::Tool(ToolRun {
        call_id: format!("call-{command}"),
        name: "tool".into(),
        arguments: arguments.into(),
        kind,
        custom: false,
        command: command.into(),
        workdir: None,
        state: ToolState::Finished,
        output: String::new(),
        exit_code: Some(0),
        result: Some("done".into()),
        auto_approved: false,
        auto_check: Default::default(),
        task: None,
        image: None,
    })
}

/// The actions taken since the last call, clearing them.
fn take(harness: &mut Harness<'_, Fixture>) -> Vec<Action> {
    std::mem::take(&mut harness.state_mut().actions)
}

fn has(harness: &Harness<'_, Fixture>, label: &str) -> bool {
    harness.query_by_label(label).is_some()
}

/// Some node's label or value contains `text`.
fn shows(harness: &Harness<'_, Fixture>, text: &str) -> bool {
    harness
        .query_all_by(|n| {
            n.label().is_some_and(|l| l.contains(text))
                || n.value().is_some_and(|v| v.contains(text))
        })
        .next()
        .is_some()
}

fn click_containing(harness: &mut Harness<'_, Fixture>, text: &str) {
    harness.get_by_label_contains(text).click();
    harness.run_ok();
}

fn click(harness: &mut Harness<'_, Fixture>, label: &str) {
    harness.get_by_label(label).click();
    harness.run_ok();
}

// ---------------------------------------------------------------------------
// Session

#[test]
fn new_chat_shows_no_status_tasks_or_plan() {
    let harness = Fixture::new().harness();
    assert!(has(&harness, "New chat"));
    assert!(!shows(&harness, "Idle"));
    assert!(!has(&harness, "Background tasks section"));
    assert!(!has(&harness, "Plan section"));
    assert!(!has(&harness, "Always allowed section"));
    assert!(has(&harness, "Add a server"));
}

#[test]
fn chat_shows_its_title_status_and_usage() {
    let harness = Fixture::with_chat().harness();
    assert!(has(&harness, "Fix the build"));
    assert!(has(&harness, "Idle"));
    assert_eq!(
        harness.get_by_label("Fix the build").value().as_deref(),
        Some("2 messages")
    );
    assert!(shows(&harness, "Input: 12k"));
    assert!(shows(&harness, "Output: 800"));
    assert!(shows(&harness, "Requests: 2"));
}

#[test]
fn usage_limits_show_once_reported() {
    let harness = Fixture::new().harness();
    assert!(!has(&harness, "5-hour limit"));
    assert!(!has(&harness, "Weekly limit"));

    let now = limits::now();
    let mut fixture = Fixture::with_chat();
    fixture.limits = Some(RateLimits {
        primary: Some(LimitWindow {
            used_percent: 42.4,
            window_minutes: Some(300),
            // A little over 2h 14m, so a slow test still reads the same.
            resets_at: Some(now + 2 * 3600 + 14 * 60 + 40),
        }),
        secondary: Some(LimitWindow {
            used_percent: 93.0,
            window_minutes: Some(10_080),
            resets_at: Some(now + 3 * 86_400 + 4 * 3600 + 1800),
        }),
    });
    let harness = fixture.harness();
    assert_eq!(
        harness.get_by_label("5-hour limit").value().as_deref(),
        Some("42% · resets in 2h 14m")
    );
    assert_eq!(
        harness.get_by_label("Weekly limit").value().as_deref(),
        Some("93% · resets in 3d 4h")
    );

    // A window that has reset since the last reply no longer shows its old figure.
    let mut fixture = Fixture::new();
    fixture.limits = Some(RateLimits {
        primary: Some(LimitWindow {
            used_percent: 80.0,
            window_minutes: Some(300),
            resets_at: Some(now - 60),
        }),
        secondary: None,
    });
    let harness = fixture.harness();
    assert_eq!(
        harness.get_by_label("5-hour limit").value().as_deref(),
        Some("Reset")
    );
    assert!(!has(&harness, "Weekly limit"));
}

#[test]
fn model_menu_selects_another_model() {
    let mut harness = Fixture::new().harness();
    click(&mut harness, "Model");
    click(&mut harness, "GPT B");
    let actions = take(&mut harness);
    assert!(
        matches!(actions.as_slice(), [Action::SelectModel(slug)] if slug == "gpt-b"),
        "{} actions",
        actions.len()
    );
}

#[test]
fn model_menu_ignores_the_current_model() {
    let mut harness = Fixture::new().harness();
    click(&mut harness, "Model");
    // The row and the menu entry both read "GPT A"; the entry is a menu item.
    harness
        .get_by(|n| {
            n.role() == egui::accesskit::Role::MenuItem && n.label().as_deref() == Some("GPT A")
        })
        .click();
    harness.run_ok();
    assert!(take(&mut harness).is_empty());
}

#[test]
fn effort_menu_selects_an_effort() {
    let mut harness = Fixture::new().harness();
    click(&mut harness, "Reasoning");
    click(&mut harness, "High");
    let actions = take(&mut harness);
    assert!(matches!(actions.as_slice(), [Action::SelectEffort(e)] if e == "high"));
}

#[test]
fn permissions_menu_sets_auto_and_asks_before_bypass() {
    let mut harness = Fixture::new().harness();
    click(&mut harness, "Permissions");
    click_containing(&mut harness, "Auto-approve");
    let actions = take(&mut harness);
    assert!(matches!(
        actions.as_slice(),
        [Action::SetPermissionMode(PermissionMode::Auto)]
    ));

    click(&mut harness, "Permissions");
    click_containing(&mut harness, "Bypass permissions");
    let actions = take(&mut harness);
    assert!(matches!(actions.as_slice(), [Action::AskBypassPermissions]));
}

#[test]
fn sections_fold_and_unfold() {
    let mut harness = Fixture::new().harness();
    assert!(has(&harness, "Model"));
    click(&mut harness, "Session section");
    assert!(!has(&harness, "Model"));
    click(&mut harness, "Session section");
    assert!(has(&harness, "Model"));
    assert!(take(&mut harness).is_empty());
}

// ---------------------------------------------------------------------------
// Context

#[test]
fn context_details_and_compact() {
    let mut harness = Fixture::with_chat().harness();
    assert!(shows(&harness, "6% · 13k / 200k"));
    assert!(shows(&harness, "Last reply 12k in · 800 out"));
    click(&mut harness, "Details");
    assert!(matches!(
        take(&mut harness).as_slice(),
        [Action::ToggleContextPanel]
    ));
    click(&mut harness, "Compact");
    assert!(matches!(
        take(&mut harness).as_slice(),
        [Action::CompactConversation]
    ));
}

#[test]
fn compact_is_disabled_when_there_is_nothing_to_compact() {
    let mut harness = Fixture::new().harness();
    assert!(shows(&harness, "Usage shows after the next reply."));
    click(&mut harness, "Compact");
    assert!(take(&mut harness).is_empty());
}

#[test]
fn context_lists_what_fills_it() {
    let mut fixture = Fixture::with_chat();
    fixture.analysis = Some(Analysis {
        window: 200_000,
        items: vec![
            Item {
                category: Category::System,
                tokens: 6_000,
                label: "system".into(),
                message: None,
            },
            Item {
                category: Category::ToolResults,
                tokens: 4_000,
                label: "cargo build".into(),
                message: Some(1),
            },
        ],
        calibration: None,
    });
    let harness = fixture.harness();
    assert!(
        harness
            .query_by_label_contains(Category::System.short_label())
            .is_some()
    );
    assert!(
        harness
            .query_by_label_contains(Category::ToolResults.short_label())
            .is_some()
    );
    assert!(has(&harness, "Free space"));
    assert!(shows(&harness, "6k · 3.0%"));
}

#[test]
fn context_waits_for_the_model_list() {
    let mut fixture = Fixture::new();
    fixture.meter = None;
    let harness = fixture.harness();
    assert!(shows(&harness, "Shows once the model list has loaded."));
    assert!(!has(&harness, "Details"));
}

// ---------------------------------------------------------------------------
// Tasks and plan

#[test]
fn running_task_stops_and_expands() {
    let mut fixture = Fixture::with_chat();
    let id = fixture.tasks.start(
        CHAT,
        TaskKind::Shell,
        "npm run dev".into(),
        String::new(),
        None,
    );
    fixture.tasks.push_output(&id, "listening on 3000\n");
    let done = fixture.tasks.start(
        CHAT,
        TaskKind::Agent,
        "Review the diff".into(),
        String::new(),
        None,
    );
    fixture
        .tasks
        .finish(&done, TaskStatus::Done, Some("Looks good".into()));
    let mut harness = fixture.harness();
    assert!(has(&harness, "Background tasks section"));

    click(&mut harness, "Stop");
    let actions = take(&mut harness);
    assert!(matches!(actions.as_slice(), [Action::StopTask(t)] if *t == id));
    // Stopping doesn't also open the task.
    assert!(take(&mut harness).is_empty());

    // A running task opens its page in the background tasks pane; the
    // finished ones, counted in one row, open the pane.
    assert!(!shows(&harness, "listening on 3000"));
    click(&mut harness, "npm run dev");
    let actions = take(&mut harness);
    assert!(matches!(actions.as_slice(), [Action::OpenTasks(Some(t))] if *t == id));
    assert!(!has(&harness, "Review the diff"));
    click(&mut harness, "Finished: 1");
    let actions = take(&mut harness);
    assert!(matches!(actions.as_slice(), [Action::OpenTasks(None)]));
}

#[test]
fn plan_lists_its_steps() {
    let mut fixture = Fixture::with_chat();
    fixture.chat.as_mut().unwrap().plan = Some(Plan {
        explanation: Some("Two steps".into()),
        steps: vec![
            PlanStep {
                step: "Read the code".into(),
                status: StepStatus::Completed,
            },
            PlanStep {
                step: "Fix the bug".into(),
                status: StepStatus::InProgress,
            },
        ],
        dismissed: false,
    });
    let harness = fixture.harness();
    assert!(has(&harness, "Plan section"));
    assert!(shows(&harness, "Read the code"));
    assert!(shows(&harness, "Fix the bug"));
    assert!(shows(&harness, "Two steps"));
}

// ---------------------------------------------------------------------------
// Activity

#[test]
fn activity_rows_review_files_and_jump_to_their_message() {
    let mut harness = Fixture::with_chat().harness();
    assert!(shows(&harness, "Commands · 1"));
    assert!(shows(&harness, "File edits · 1"));
    assert!(shows(&harness, "Files changed · 1"));
    click(&mut harness, "main.rs");
    assert!(matches!(
        take(&mut harness).as_slice(),
        [Action::Checkpoint(CheckpointAction::ReviewFile { path, message: 1 })]
            if path == "src/main.rs"
    ));
    click(&mut harness, "$ cargo build");
    assert!(matches!(
        take(&mut harness).as_slice(),
        [Action::ShowMessage(1)]
    ));
}

// ---------------------------------------------------------------------------
// Environment

#[test]
fn folder_menu_reveals_changes_and_sets_the_default() {
    let mut harness = Fixture::new().harness();
    click(&mut harness, "project");
    click(&mut harness, crate::app::workspace::reveal_label());
    assert!(matches!(
        take(&mut harness).as_slice(),
        [Action::RevealWorkdir(p)] if p.ends_with("project")
    ));

    click(&mut harness, "project");
    click(&mut harness, "Change folder…");
    assert!(matches!(
        take(&mut harness).as_slice(),
        [Action::ChooseWorkdir]
    ));

    click(&mut harness, "project");
    click(&mut harness, "Use for new chats");
    assert!(matches!(
        take(&mut harness).as_slice(),
        [Action::SetDefaultWorkdir(p)] if p.ends_with("project")
    ));
}

#[test]
fn folder_menu_hides_use_for_new_chats_when_it_is_the_default() {
    let mut fixture = Fixture::new();
    fixture.default_workdir = Some(fixture.workdir.clone());
    let mut harness = fixture.harness();
    click(&mut harness, "project");
    assert!(has(&harness, "Change folder…"));
    assert!(!has(&harness, "Use for new chats"));
}

#[test]
fn git_rows_show_branch_changes_and_commit() {
    let mut fixture = Fixture::new();
    fixture.git = Some(GitInfo {
        branch: Some("feature/panel".into()),
        upstream: Some("origin/feature/panel".into()),
        ahead: 2,
        behind: 1,
        changes: Changes {
            files: 3,
            unstaged: 3,
            ..Changes::default()
        },
        last_commit: Some(Commit {
            sha: "84f8561".into(),
            subject: "Add interactive terminals".into(),
        }),
        ..GitInfo::default()
    });
    let harness = fixture.harness();
    assert!(has(&harness, "feature/panel"));
    for value in ["↑2 ↓1", "3 files", "84f8561"] {
        assert!(harness.query_by_value(value).is_some(), "missing {value}");
    }
    assert!(has(&harness, "Add interactive terminals"));
    assert!(has(&harness, "Uncommitted changes"));
}

#[test]
fn mcp_servers_buttons_and_menu() {
    let mut fixture = Fixture::new();
    fixture.servers = vec![
        Server::for_test("docs", ServerStatus::Connected),
        Server::for_test("broken", ServerStatus::Failed("exit 1".into())),
        Server::for_test("remote", ServerStatus::NeedsSignIn),
    ];
    let mut harness = fixture.harness();
    assert!(!has(&harness, "Add a server"));
    assert_eq!(
        harness
            .get_by_label("MCP servers section")
            .value()
            .as_deref(),
        Some("1/3 on")
    );

    click(&mut harness, "Retry");
    assert!(matches!(
        take(&mut harness).as_slice(),
        [Action::ReconnectMcpServer(n)] if n == "broken"
    ));
    // The button doesn't also open the row's menu.
    assert!(!has(&harness, "Turn off"));

    click(&mut harness, "Sign in");
    assert!(matches!(
        take(&mut harness).as_slice(),
        [Action::SignInMcpServer(n)] if n == "remote"
    ));

    click(&mut harness, "docs");
    click(&mut harness, "Turn off");
    assert!(matches!(
        take(&mut harness).as_slice(),
        [Action::SetMcpServerEnabled(n, false)] if n == "docs"
    ));

    click(&mut harness, "docs");
    click(&mut harness, "Edit…");
    assert!(matches!(
        take(&mut harness).as_slice(),
        [Action::EditMcpServer(n)] if n == "docs"
    ));

    click(&mut harness, "Manage");
    assert!(matches!(
        take(&mut harness).as_slice(),
        [Action::OpenMcpSettings]
    ));
}

#[test]
fn turned_off_server_offers_turn_on() {
    let mut fixture = Fixture::new();
    fixture.servers = vec![Server::for_test("docs", ServerStatus::Disabled)];
    let mut harness = fixture.harness();
    click(&mut harness, "docs");
    assert!(!has(&harness, "Reconnect"));
    click(&mut harness, "Turn on");
    assert!(matches!(
        take(&mut harness).as_slice(),
        [Action::SetMcpServerEnabled(n, true)] if n == "docs"
    ));
}

#[test]
fn add_a_server_when_there_are_none() {
    let mut harness = Fixture::new().harness();
    click(&mut harness, "Add a server");
    assert!(matches!(
        take(&mut harness).as_slice(),
        [Action::AddMcpServer]
    ));
}

#[test]
fn skills_show_as_pills_with_overflow() {
    let mut fixture = Fixture::new();
    fixture.skills = (0..15)
        .map(|i| Skill {
            name: format!("skill-{i}"),
            description: String::new(),
            source: Source::User,
            dir: PathBuf::from(format!("/skills/{i}")),
        })
        .collect();
    let harness = fixture.harness();
    assert!(shows(&harness, "skill-0"));
    assert!(shows(&harness, "skill-11"));
    assert!(!shows(&harness, "skill-12"));
    assert!(shows(&harness, "+3 more"));
}

#[test]
fn always_allowed_lists_and_clears() {
    let mut fixture = Fixture::with_chat();
    let chat = fixture.chat.as_mut().unwrap();
    chat.allowed_commands = vec![AllowedCommand {
        command: "cargo test".into(),
        dir: PathBuf::from("/Users/someone/dev/project"),
    }];
    chat.allowed_tools = vec!["docs__search".into()];
    let mut harness = fixture.harness();
    assert!(has(&harness, "Always allowed section"));
    assert!(has(&harness, "cargo test"));
    click(&mut harness, "Clear");
    assert!(matches!(
        take(&mut harness).as_slice(),
        [Action::ClearAllowedCommands]
    ));
}

#[test]
fn always_allowed_marks_saved_rules() {
    let mut fixture = Fixture::new();
    fixture.saved_rules = vec![
        (
            Scope::Folder(PathBuf::from("/Users/someone/dev/project")),
            Rule::Prefix {
                prefix: "cargo test".into(),
            },
        ),
        (
            Scope::Everywhere,
            Rule::Tool {
                function: "mcp__docs__search".into(),
            },
        ),
    ];
    let harness = fixture.harness();
    // Shown for a new chat too, without a Clear button: they're removed in Settings.
    assert!(has(&harness, "Always allowed section"));
    assert!(has(&harness, "cargo test …"));
    assert!(has(&harness, "mcp__docs__search"));
    assert!(shows(&harness, "saved"));
    assert!(harness.query_by_label("Clear").is_none());
}

// ---------------------------------------------------------------------------
// Rendering

#[test]
fn renders_everything_in_light_and_dark() {
    for dark in [false, true] {
        let mut fixture = Fixture::with_chat();
        fixture.dark = dark;
        fixture.mode = PermissionMode::Bypass;
        fixture.busy = true;
        fixture.tasks.start(
            CHAT,
            TaskKind::Shell,
            "sleep 100".into(),
            String::new(),
            None,
        );
        fixture.servers = vec![Server::for_test("docs", ServerStatus::Starting)];
        fixture.git = Some(GitInfo {
            branch: Some("main".into()),
            ..GitInfo::default()
        });
        let mut harness = fixture.harness();
        assert_eq!(harness.ctx.global_style().visuals.dark_mode, dark);
        harness.run_steps(3);
        assert_eq!(
            harness.get_by_label("Permissions").value().as_deref(),
            Some("Bypass")
        );
    }
}

#[test]
fn narrow_panel_with_long_names_renders() {
    let mut fixture = Fixture::with_chat();
    let chat = fixture.chat.as_mut().unwrap();
    chat.title = "A very long chat title that cannot possibly fit in the panel at all".into();
    fixture.workdir =
        PathBuf::from("/Users/someone/dev/a-folder-with-an-extremely-long-name-for-testing");
    fixture.git = Some(GitInfo {
        branch: Some("feature/a-branch-name-that-goes-on-and-on-and-on".into()),
        last_commit: Some(Commit {
            sha: "0123456".into(),
            subject: "A commit subject that is much longer than the row".into(),
        }),
        ..GitInfo::default()
    });
    fixture.servers = vec![Server::for_test(
        "a-server-with-a-long-name",
        ServerStatus::Failed("boom".into()),
    )];
    let mut harness = Harness::builder()
        .with_size(vec2(240.0, 2400.0))
        .with_context_setup(theme::apply)
        .build_ui_state(
            |ui, fixture: &mut Fixture| {
                let actions = show(ui, &fixture.props());
                fixture.actions.extend(actions);
            },
            fixture,
        );
    harness.run_ok();
    // Rows keep their full text for screen readers even when cut short.
    assert!(has(
        &harness,
        "A very long chat title that cannot possibly fit in the panel at all"
    ));
    click(&mut harness, "Retry");
    assert!(matches!(
        take(&mut harness).as_slice(),
        [Action::ReconnectMcpServer(n)] if n == "a-server-with-a-long-name"
    ));
}

#[test]
fn busy_chat_reads_working() {
    let mut fixture = Fixture::with_chat();
    fixture.busy = true;
    let harness = fixture.harness();
    assert!(has(&harness, "Working…"));
}

// ---------------------------------------------------------------------------
// States the tests above don't reach

#[test]
fn model_rows_are_plain_until_the_list_loads() {
    let mut fixture = Fixture::new();
    fixture.models.clear();
    let mut harness = fixture.harness();
    let model = harness.get_by(|n| {
        n.role() == egui::accesskit::Role::ListItem && n.label().as_deref() == Some("Model")
    });
    assert_eq!(model.value().as_deref(), Some("gpt-a"));
    click(&mut harness, "Model");
    click(&mut harness, "Reasoning");
    assert!(
        harness
            .query_by_role(egui::accesskit::Role::MenuItem)
            .is_none()
    );
    assert!(take(&mut harness).is_empty());
}

#[test]
fn reasoning_row_is_plain_for_a_model_without_efforts() {
    let mut fixture = Fixture::new();
    fixture.models[0].efforts.clear();
    fixture.models[0].default_effort = None;
    let mut harness = fixture.harness();
    assert_eq!(
        harness.get_by_label("Reasoning").value().as_deref(),
        Some("Default")
    );
    click(&mut harness, "Reasoning");
    assert!(
        harness
            .query_by_role(egui::accesskit::Role::MenuItem)
            .is_none()
    );
}

#[test]
fn menus_mark_the_current_choice() {
    let mut fixture = Fixture::new();
    fixture.effort = Some("high".into());
    let mut harness = fixture.harness();
    assert_eq!(
        harness.get_by_label("Reasoning").value().as_deref(),
        Some("High")
    );
    click(&mut harness, "Reasoning");
    let selected = harness
        .query_all_by(|n| {
            n.role() == egui::accesskit::Role::MenuItem
                && n.toggled() == Some(egui::accesskit::Toggled::True)
        })
        .count();
    assert_eq!(selected, 1);
    assert!(
        harness
            .query_by(|n| {
                n.role() == egui::accesskit::Role::MenuItem
                    && n.toggled() == Some(egui::accesskit::Toggled::True)
                    && n.label().as_deref() == Some("High")
            })
            .is_some()
    );
}

#[test]
fn context_states_read_right() {
    // The details panel is open.
    let mut fixture = Fixture::with_chat();
    fixture.meter.as_mut().unwrap().panel_open = true;
    let harness = fixture.harness();
    assert!(has(&harness, "Hide details"));
    assert!(!has(&harness, "Details"));

    // A summary is being written: Compact is off.
    let mut fixture = Fixture::with_chat();
    fixture.meter.as_mut().unwrap().compacting = true;
    let mut harness = fixture.harness();
    assert!(shows(&harness, "Summarizing…"));
    assert!(!shows(&harness, "Last reply"));
    click(&mut harness, "Compact");
    assert!(take(&mut harness).is_empty());

    // The last compaction failed, an earlier one worked.
    let mut fixture = Fixture::with_chat();
    fixture.meter.as_mut().unwrap().error = Some("timed out".into());
    let chat = fixture.chat.as_mut().unwrap();
    chat.conversation.compact("summary".into(), 2);
    let harness = fixture.harness();
    assert!(shows(&harness, "Compaction failed: timed out"));
    assert!(shows(&harness, "Compacted ·"));
}

#[test]
fn ended_tasks_are_counted() {
    let mut fixture = Fixture::with_chat();
    let ok = fixture
        .tasks
        .start(CHAT, TaskKind::Shell, "true".into(), String::new(), None);
    fixture.tasks.finish(&ok, TaskStatus::Exited(Some(0)), None);
    let bad = fixture
        .tasks
        .start(CHAT, TaskKind::Shell, "false".into(), String::new(), None);
    fixture
        .tasks
        .finish(&bad, TaskStatus::Exited(Some(2)), None);
    let killed = fixture
        .tasks
        .start(CHAT, TaskKind::Shell, "yes".into(), String::new(), None);
    fixture
        .tasks
        .finish(&killed, TaskStatus::Exited(None), None);
    let stopped = fixture
        .tasks
        .start(CHAT, TaskKind::Agent, "Explore".into(), String::new(), None);
    fixture
        .tasks
        .finish(&stopped, TaskStatus::Stopped { by_model: false }, None);
    let failed = fixture.tasks.start(
        CHAT,
        TaskKind::Agent,
        "Research".into(),
        String::new(),
        None,
    );
    fixture
        .tasks
        .finish(&failed, TaskStatus::Failed("no network".into()), None);
    let harness = fixture.harness();
    // How each ended shows in the background tasks pane; here they are counted.
    assert!(shows(&harness, "Finished: 5"));
    assert!(shows(&harness, "5 finished"));
    // Nothing runs, so nothing offers Stop.
    assert!(!has(&harness, "Stop"));
    assert!(!shows(&harness, "no network"));
}

#[test]
fn tasks_from_other_chats_stay_out() {
    let mut fixture = Fixture::with_chat();
    fixture.tasks.start(
        "other-chat",
        TaskKind::Shell,
        "top".into(),
        String::new(),
        None,
    );
    let harness = fixture.harness();
    assert!(!has(&harness, "Background tasks section"));
}

#[test]
fn activity_counts_failures_and_caps_files() {
    let mut fixture = Fixture::with_chat();
    let conversation = &mut fixture.chat.as_mut().unwrap().conversation;
    conversation.push_user("more".into());
    conversation.start_reply();
    if let Some(reply) = conversation.streaming_reply() {
        let mut parts: Vec<Part> = (0..10)
            .map(|i| {
                tool(
                    ToolKind::Patch,
                    &format!("*** Begin Patch\n*** Add File: f{i}.txt\n+x\n*** End Patch"),
                    "",
                )
            })
            .collect();
        let mut failed = tool(ToolKind::Shell, "cargo test", "");
        if let Part::Tool(run) = &mut failed {
            run.exit_code = Some(101);
        }
        let mut denied = tool(ToolKind::Shell, "rm -rf target", "");
        if let Part::Tool(run) = &mut denied {
            run.state = ToolState::Denied;
            run.exit_code = None;
        }
        let mut running = tool(ToolKind::Shell, "cargo build --release", "");
        if let Part::Tool(run) = &mut running {
            run.state = ToolState::Running;
            run.exit_code = None;
        }
        parts.extend([failed, denied, running]);
        reply.parts = parts;
    }
    let harness = fixture.harness();
    assert!(shows(&harness, "1 failed"));
    assert!(shows(&harness, "1 denied"));
    assert!(shows(&harness, "Files changed · 11"));
    assert!(has(&harness, "f0.txt"));
    assert!(!has(&harness, "f9.txt"));
    assert!(shows(&harness, "3 more"));
    assert!(shows(&harness, "Exit 101"));
    assert!(shows(&harness, "Denied"));
    // Six recent calls at most, newest first.
    assert!(has(&harness, "$ cargo build --release"));
}

#[test]
fn git_edge_cases() {
    let mut fixture = Fixture::new();
    fixture.git = Some(GitInfo {
        branch: None,
        last_commit: Some(Commit {
            sha: "abc1234".into(),
            subject: "Detached work".into(),
        }),
        changes: Changes {
            files: 2,
            conflicted: 2,
            ..Changes::default()
        },
        ..GitInfo::default()
    });
    let harness = fixture.harness();
    assert!(has(&harness, "Detached at abc1234"));
    assert!(harness.query_by_value("2 conflicted").is_some());

    let mut fixture = Fixture::new();
    fixture.git = Some(GitInfo {
        branch: Some("old".into()),
        upstream: Some("origin/old".into()),
        upstream_gone: true,
        ..GitInfo::default()
    });
    let harness = fixture.harness();
    assert_eq!(
        harness.get_by_label("old").value().as_deref(),
        Some("Upstream gone")
    );
    assert!(has(&harness, "No uncommitted changes"));
}

#[test]
fn project_instructions_row_counts_files_and_opens_one() {
    let harness = Fixture::new().harness();
    assert_eq!(
        harness
            .get_by_label("Project instructions")
            .value()
            .as_deref(),
        Some("None")
    );

    let doc = |path: &str| DocFile {
        path: PathBuf::from(path),
        scope: DocScope::Project,
        text: "Run the checks.".into(),
        truncated: false,
    };
    let mut fixture = Fixture::new();
    fixture.project_docs = vec![
        doc("/Users/someone/.codex/AGENTS.md"),
        doc("/repo/CLAUDE.md"),
    ];
    let mut harness = fixture.harness();
    assert_eq!(
        harness
            .get_by_label("Project instructions")
            .value()
            .as_deref(),
        Some("2 files")
    );
    click(&mut harness, "Project instructions");
    click(&mut harness, "Open CLAUDE.md in repo");
    let actions = take(&mut harness);
    assert!(
        matches!(&actions[..], [Action::RevealWorkdir(path)] if path == &PathBuf::from("/repo/CLAUDE.md"))
    );
}

#[test]
fn existing_folder_shows_its_parent_and_copies_its_path() {
    let dir = std::env::temp_dir().join("agent-rs-inspector-test");
    std::fs::create_dir_all(&dir).unwrap();
    let mut fixture = Fixture::new();
    fixture.workdir = dir.clone();
    let mut harness = fixture.harness();
    let row = harness.get_by_label("agent-rs-inspector-test");
    assert_ne!(row.value().as_deref(), Some("Missing"));
    row.click();
    harness.run_ok();
    harness.get_by_label("Copy path").click();
    harness.step();
    let copied = harness.output().platform_output.commands.iter().any(
        |c| matches!(c, egui::OutputCommand::CopyText(text) if *text == dir.display().to_string()),
    );
    assert!(copied, "path not copied");
    harness.run_ok();
    assert!(!has(&harness, "Copy path"), "menu stays open");
    assert!(take(&mut harness).is_empty());
}

#[test]
fn server_states_read_right() {
    let mut fixture = Fixture::new();
    fixture.servers = vec![
        Server::for_test("a", ServerStatus::Starting),
        Server::for_test("b", ServerStatus::SigningIn),
        Server::for_test("c", ServerStatus::Connected),
        Server::for_test("d", ServerStatus::Disabled),
    ];
    let harness = fixture.harness();
    for text in ["Starting…", "Signing in…", "0 tools", "Off"] {
        assert!(shows(&harness, text), "missing {text}");
    }
    assert!(!has(&harness, "Retry"));
    assert!(!has(&harness, "Sign in"));
}

#[test]
fn menus_stay_inside_a_short_window() {
    let mut fixture = Fixture::with_chat();
    fixture.servers = vec![Server::for_test("docs", ServerStatus::Connected)];
    let height = 520.0;
    let mut harness = Harness::builder()
        .with_size(vec2(340.0, height))
        .with_context_setup(theme::apply)
        .build_ui_state(
            |ui, fixture: &mut Fixture| {
                let actions = show(ui, &fixture.props());
                fixture.actions.extend(actions);
            },
            fixture,
        );
    harness.run_ok();
    for row in ["Permissions", "project", "docs"] {
        harness.get_by_label(row).scroll_to_me();
        harness.run_ok();
        let rect = harness.get_by_label(row).rect();
        assert!(
            rect.bottom() <= height + 1.0,
            "{row} not scrolled into view"
        );
        click(&mut harness, row);
        let items: Vec<egui::Rect> = harness
            .query_all_by_role(egui::accesskit::Role::MenuItem)
            .map(|n| n.rect())
            .collect();
        assert!(!items.is_empty(), "{row} menu didn't open");
        for item in items {
            assert!(
                item.top() >= 0.0 && item.bottom() <= height,
                "{row} menu item off screen: {item:?}"
            );
        }
        harness.key_press(egui::Key::Escape);
        harness.run_ok();
        assert!(
            harness
                .query_by_role(egui::accesskit::Role::MenuItem)
                .is_none()
        );
    }
}

#[test]
fn always_allowed_mcp_tools_read_as_server_and_tool() {
    let mut fixture = Fixture::with_chat();
    fixture.servers =
        vec![Server::for_test("notes", ServerStatus::Connected).with_tool("add_note")];
    let chat = fixture.chat.as_mut().unwrap();
    chat.allowed_tools = vec!["mcp__notes__add_note".into(), "mcp__gone__x".into()];
    let harness = fixture.harness();
    assert!(has(&harness, "notes › add_note"));
    // A tool whose server is gone keeps its function name.
    assert!(has(&harness, "mcp__gone__x"));
}
