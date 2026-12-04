//! The egui app: owns UI state, applies actions from views and events from the backend.

mod action;
mod agent;
mod checkpoints;
mod composer_state;
mod context;
mod context_analysis;
mod git_info;
mod hint;
mod hooks;
mod inspector;
mod mcp;
mod mcp_form;
mod mentions;
mod persistence;
mod project_docs;
mod settings_ui;
mod skills;
mod state;
mod theme;
mod transcript;
mod ui_tools;
mod views;
#[cfg(target_os = "macos")]
mod window_buttons;
mod workspace;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use eframe::egui::{self, Key, KeyboardShortcut, Margin, Modifiers};
use egui_commonmark::CommonMarkCache;

use self::action::Action;
use self::state::{ChatDialog, Composer, LoginState, ModelsState, Search};
use crate::auth::Account;
use crate::backend::{Backend, BackendEvent};
use crate::chats::{ChatId, ChatStore, Chats};
use crate::codex::ModelInfo;
use crate::conversation::{Conversation, Status};
use crate::logging;
use crate::permissions::PermissionMode;
use crate::settings::Settings;

const NEW_CHAT_SHORTCUT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::N);
const SEARCH_SHORTCUT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::K);

pub struct AgentApp {
    backend: Backend,
    settings: Settings,
    account: Option<Account>,
    login: LoginState,
    models: ModelsState,
    chats: Chats,
    /// The open chat; `None` is a new chat that has no messages yet.
    current: Option<ChatId>,
    /// Read-only UI projection of `turn.active()`; changed only by lifecycle helpers.
    streaming: Option<ChatId>,
    /// Pure lifecycle state; the UI projection is retained during gradual extraction.
    turn: crate::turn::TurnController,
    /// Where commands run when neither the chat nor the settings pick a folder: home.
    workdir: PathBuf,
    /// The folder picked for the chat that has no messages yet, if any.
    new_chat_workdir: Option<PathBuf>,
    /// How commands and patches get approved. Not saved: every launch starts by asking.
    permission_mode: PermissionMode,
    /// The same, shared with running sub-agents.
    shared_mode: crate::tasks::agent::SharedMode,
    /// Commands and MCP tools always allowed in project folders, kept between launches.
    saved_rules: crate::permissions::saved::SavedRules,
    /// Background commands and sub-agents started since launch.
    tasks: crate::tasks::Tasks,
    /// Messages sent while their chat's turn runs, waiting to steer it.
    steering: agent::SteerQueue,
    /// `task_output` calls waiting for a task to end.
    task_waits: Vec<agent::TaskWait>,
    /// Turns each chat started by itself for task news since the user last
    /// sent a message there.
    wakes: HashMap<ChatId, u32>,
    /// The dialog confirming bypass mode is open.
    confirm_bypass: bool,
    /// The open rename or delete dialog, if any.
    chat_dialog: Option<ChatDialog>,
    /// The attachment shown in the preview window, if open.
    preview: Option<Box<crate::attachment::Attachment>>,
    search: Search,
    /// Shown in place of a chat that doesn't exist yet.
    blank: Conversation,
    /// Problem saving or loading chats, shown in the sidebar.
    notice: Option<String>,
    composer: Composer,
    md_cache: CommonMarkCache,
    settings_ui: settings_ui::SettingsUi,
    /// Compaction in progress, if any.
    context: context::ContextState,
    /// Find bar, message being edited and scrolling in the chat view.
    transcript: views::chat::TranscriptState,
    /// The background tasks pane, shown on the right instead of the
    /// conversation info panel while open.
    tasks_pane: Option<views::tasks::TasksPane>,
    /// The guessed next message shown in the empty message box.
    hint: hint::HintState,
    /// Skills found for the open chat's folder.
    skills: skills::SkillsState,
    project_docs: project_docs::ProjectDocsState,
    /// Git details of the open chat's folder, refreshed in the background.
    git: git_info::GitWatcher,
    /// The chat folders' files for `@` mentions, listed in the background.
    files: mentions::FileIndex,
    /// The ChatGPT plan's usage limits from the latest response. Not saved.
    rate_limits: Option<crate::codex::RateLimits>,
    /// What the agent's patches changed, for review and undo.
    checkpoints: checkpoints::CheckpointsState,
    /// The user's hooks and the ones the turn in progress waits for.
    hooks: hooks::HooksState,
    /// The streaming chat's request failed and is about to be tried again.
    reconnecting: Option<views::chat::Reconnecting>,
}

impl AgentApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::apply(&cc.egui_ctx);
        let settings = Settings::load(cc.storage);
        cc.egui_ctx.set_theme(theme_preference(settings.theme));
        // Before the backend starts, which takes the shell snapshot if it's on.
        crate::tools::shell_env::set_enabled(settings.load_shell_startup);
        let backend = Backend::new(cc.egui_ctx.clone());
        let account = backend.account();
        if account.is_some() {
            backend.fetch_models();
        }
        let chats = Chats::load_background(ChatStore::open_default(), cc.egui_ctx.clone());
        let (saved_rules, rules_error) = crate::permissions::saved::SavedRules::load_default();
        Self {
            backend,
            settings,
            account,
            login: LoginState::Idle { error: None },
            models: ModelsState::Loading,
            chats,
            current: None,
            streaming: None,
            turn: Default::default(),
            permission_mode: PermissionMode::Ask,
            saved_rules,
            shared_mode: Arc::new(RwLock::new(PermissionMode::Ask)),
            tasks: Default::default(),
            steering: Default::default(),
            task_waits: Vec::new(),
            wakes: HashMap::new(),
            confirm_bypass: false,
            chat_dialog: None,
            preview: None,
            search: Search::default(),
            workdir: dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")),
            new_chat_workdir: None,
            blank: Conversation::default(),
            notice: rules_error.or_else(|| Some("Loading saved chats…".into())),
            composer: Composer {
                focus: true,
                ..Composer::default()
            },
            md_cache: CommonMarkCache::default(),
            settings_ui: settings_ui::SettingsUi::default(),
            context: context::ContextState::default(),
            transcript: Default::default(),
            tasks_pane: None,
            hint: Default::default(),
            skills: skills::SkillsState::new(cc.egui_ctx.clone()),
            project_docs: project_docs::ProjectDocsState::new(cc.egui_ctx.clone()),
            git: git_info::GitWatcher::new(cc.egui_ctx.clone()),
            files: mentions::FileIndex::new(cc.egui_ctx.clone()),
            rate_limits: None,
            checkpoints: checkpoints::CheckpointsState::new(cc.egui_ctx.clone()),
            hooks: hooks::HooksState::load(),
            reconnecting: None,
        }
    }

    fn handle_event(&mut self, event: BackendEvent) {
        match event {
            BackendEvent::Stream { id, turn, event } => {
                if self.turn.owns(&turn) && self.backend.is_current_chat(id) {
                    self.on_stream_event(event);
                }
            }
            BackendEvent::StreamFailed { id, turn, error } => {
                if self.turn.owns(&turn) && self.backend.is_current_chat(id) {
                    self.on_stream_failed(error);
                }
            }
            BackendEvent::StreamSignedOut { id, turn, reason } => {
                if self.turn.owns(&turn) && self.backend.is_current_chat(id) {
                    self.handle_event(BackendEvent::SignedOut(reason));
                }
            }
            BackendEvent::Tool { operation, event } => self.on_tool_event(operation, event),
            BackendEvent::Models(Ok(models)) => {
                if !models.iter().any(|m| m.slug == self.settings.model)
                    && let Some(first) = models.first()
                {
                    self.settings.model = first.slug.clone();
                }
                if let Some(model) = models.iter().find(|m| m.slug == self.settings.model) {
                    self.settings.effort = model.effort_or_default(self.settings.effort.as_deref());
                }
                self.models = ModelsState::Ready(models);
            }
            BackendEvent::Models(Err(error)) => self.models = ModelsState::Failed(error),
            BackendEvent::Title { chat_id, result } => match result {
                Ok(title) => {
                    if let Some(chat) = self.chats.get_mut(&chat_id)
                        && !chat.user_titled
                    {
                        chat.title = title;
                        self.persist(&chat_id);
                    }
                }
                // The first-message title stays; nothing for the user to do.
                Err(error) => logging::warn!("Could not generate a chat title: {error}"),
            },
            BackendEvent::Hint {
                chat_id,
                request,
                result,
            } => self.on_hint(&chat_id, request, result),
            BackendEvent::LoginUrl { id, url } => {
                if self.backend.is_current_login(id) {
                    self.login = LoginState::Waiting { url: Some(url) };
                }
            }
            BackendEvent::LoginFinished { id, result } => {
                if !self.backend.is_current_login(id) {
                    return;
                }
                self.backend.finish_login();
                match result {
                    Ok(account) => {
                        logging::info!("Signed in to ChatGPT");
                        self.account = Some(account);
                        self.login = LoginState::Idle { error: None };
                        self.reload_models();
                        self.composer.focus = true;
                    }
                    Err(error) => {
                        logging::warn!("Sign-in failed: {error}");
                        self.login = LoginState::Idle { error: Some(error) };
                    }
                }
            }
            BackendEvent::SignedOut(reason) => {
                logging::warn!("Signed out: {reason}");
                self.finish_stream(Status::Failed(reason.clone()));
                self.sign_out(Some(reason));
            }
            BackendEvent::Compacted { id, result } => self.on_compacted(id, result),
            BackendEvent::TaskOutput {
                operation,
                task_id,
                chunk,
            } => self.on_task_output(&operation, &task_id, &chunk),
            BackendEvent::TaskActivity {
                operation,
                task_id,
                activity,
            } => self.on_task_activity(&operation, &task_id, activity),
            BackendEvent::TaskPatch {
                operation,
                call_id,
                changes,
            } => self.record_task_patch(&operation, &call_id, &changes),
            BackendEvent::TaskFinished {
                operation,
                task_id,
                outcome,
            } => self.on_task_finished(&operation, &task_id, outcome),
            BackendEvent::Mcp(event) => self.on_mcp_event(event),
            BackendEvent::Limits(limits) => self.rate_limits = Some(limits),
            BackendEvent::PromptHooks { id, turn, outcome } => {
                if self.turn.owns(&turn) {
                    self.on_prompt_hooks(id, &turn.chat_id, outcome);
                }
            }
        }
    }

    fn apply(&mut self, action: Action) {
        if !self.persistence_allows(&action) {
            self.restore_blocked_input(action);
            return;
        }
        match action {
            Action::SignIn => {
                self.backend.start_login();
                self.login = LoginState::Waiting { url: None };
            }
            Action::CancelSignIn => {
                self.backend.cancel_login();
                self.login = LoginState::Idle { error: None };
            }
            Action::OpenUrl(url) => self.backend.open_url(&url),
            Action::SignOut => {
                self.finish_stream(Status::Stopped);
                self.current = None;
                self.sign_out(None);
            }
            Action::NewChat => self.open_chat(None),
            Action::SelectChat(id) => self.open_chat(Some(id)),
            Action::AskDeleteChat(id) => {
                if let Some(chat) = self.chats.get(&id) {
                    self.chat_dialog = Some(ChatDialog::Delete {
                        title: chat.title.clone(),
                        id,
                    });
                }
            }
            Action::AskRenameChat(id) => {
                if let Some(chat) = self.chats.get(&id) {
                    self.chat_dialog = Some(ChatDialog::Rename {
                        text: chat.title.clone(),
                        id,
                    });
                }
            }
            Action::RenameChat(title) => {
                if let Some(ChatDialog::Rename { id, .. }) = self.chat_dialog.take()
                    && self.chats.rename(&id, &title)
                {
                    self.persist(&id);
                }
            }
            Action::SetPinned(id, pinned) => {
                if let Some(chat) = self.chats.get_mut(&id) {
                    chat.pinned = pinned;
                    self.persist(&id);
                }
            }
            Action::CloseChatDialog => self.chat_dialog = None,
            Action::OpenPreview(attachment) => self.preview = Some(attachment),
            Action::ClosePreview => self.preview = None,
            Action::FocusSearch => {
                self.settings.sidebar_open = true;
                self.search.focus = true;
            }
            Action::DeleteChat(id) => {
                self.chat_dialog = None;
                if self.streaming.as_deref() == Some(id.as_str()) {
                    self.stop_turn();
                }
                self.stop_chat_tasks(&id);
                self.steering.forget(&id);
                if let Err(e) = self.chats.delete(&id) {
                    self.notice = Some(e);
                }
            }
            Action::ToggleSidebar => self.settings.sidebar_open = !self.settings.sidebar_open,
            Action::ToggleInspector => {
                // The tasks pane takes the inspector's place; this brings it back.
                if self.tasks_pane.take().is_some() {
                    self.settings.inspector_open = true;
                } else {
                    self.settings.inspector_open = !self.settings.inspector_open;
                }
            }
            Action::OpenTasks(detail) => {
                self.tasks_pane = Some(views::tasks::TasksPane { detail });
            }
            Action::CloseTasks => self.tasks_pane = None,
            Action::ToggleTasks => {
                self.tasks_pane = match self.tasks_pane {
                    Some(_) => None,
                    None => Some(views::tasks::TasksPane::default()),
                };
            }
            Action::Send(text) => self.send(text),
            Action::Stop => self.stop_turn(),
            Action::Unqueue(index) => self.unqueue_message(index),
            Action::ApproveTool(call_id) => self.approve_tool(&call_id),
            Action::DenyTool(call_id) => self.deny_tool(&call_id),
            Action::AskBypassPermissions => self.confirm_bypass = true,
            Action::SetPermissionMode(mode) => {
                self.confirm_bypass = false;
                self.set_permission_mode(mode);
            }
            Action::SetClassifierModel(slug) => self.settings.classifier_model = slug,
            Action::CancelBypassPermissions => self.confirm_bypass = false,
            Action::Prefill(text) => {
                self.composer.text = text;
                self.composer.focus = true;
            }
            Action::SelectModel(slug) => {
                if let Some(model) = self.models.find(&slug) {
                    self.settings.effort = model.effort_or_default(self.settings.effort.as_deref());
                }
                self.settings.model = slug;
            }
            Action::SelectEffort(effort) => self.settings.effort = Some(effort),
            Action::ReloadModels => self.reload_models(),
            Action::SetTheme(theme) => self.settings.theme = theme,
            Action::OpenSettings => self.set_settings_open(true),
            Action::CloseSettings => self.set_settings_open(false),
            Action::SetZoom(zoom) => self.set_zoom(zoom),
            Action::SetNotifications(on) => self.set_notifications(on),
            Action::SetSuggestNext(on) => self.set_suggest_next(on),
            Action::ExportChat(id, format) => self.export_chat(&id, format),
            Action::ImportChat => self.import_chat(),
            Action::RevealChatsFolder => self.reveal_chats_folder(),
            Action::RevealLogsFolder => self.reveal_logs_folder(),
            Action::CloseAlert => self.close_alert(),
            Action::ReloadHooks => self.hooks.reload(),
            Action::OpenHooksFile => self.open_hooks_file(),
            Action::ReloadMcp => self.reload_mcp(),
            Action::OpenMcpConfig => self.open_mcp_config(),
            Action::RevealMcpConfig => self.reveal_mcp_config(),
            Action::OpenMcpSettings => self.open_mcp_settings(),
            Action::AddMcpServer => self.add_mcp_server(),
            Action::EditMcpServer(name) => self.edit_mcp_server(&name),
            Action::SaveMcpServer => self.save_mcp_server(),
            Action::CloseMcpDialog => self.close_mcp_dialog(),
            Action::AskRemoveMcpServer(name) => self.ask_remove_mcp_server(name),
            Action::RemoveMcpServer(name) => self.remove_mcp_server(&name),
            Action::SetMcpServerEnabled(name, on) => self.set_mcp_server_enabled(&name, on),
            Action::ReconnectMcpServer(name) => self.backend.mcp_mut().restart(&name),
            Action::SignInMcpServer(name) => self.sign_in_mcp_server(name),
            Action::CancelMcpSignIn(name) => self.backend.mcp_mut().cancel_sign_in(&name),
            Action::SignOutMcpServer(name) => self.sign_out_mcp_server(&name),
            Action::CompactConversation => self.compact_current(),
            Action::ToggleContextPanel => self.toggle_context_panel(),
            Action::ShowMessage(index) => self.transcript.reveal(index),
            // Workspace & tools
            Action::ChooseWorkdir => self.choose_workdir(),
            Action::SetWorkdir(dir) => self.set_workdir(dir),
            Action::SetDefaultWorkdir(dir) => self.set_default_workdir(dir),
            Action::RevealWorkdir(dir) => self.reveal_workdir(&dir),
            Action::AlwaysAllowTool(call_id) => self.always_allow_tool(&call_id),
            Action::ClearAllowedCommands => self.clear_allowed_commands(),
            Action::SavedRule(change) => self.on_rule_action(change),
            Action::SendWithAttachments(text, files) => self.send_with_attachments(text, files),
            Action::PickAttachments => self.pick_attachments(),
            Action::EditMessage { index, text } => self.edit_message(index, text),
            Action::Regenerate(index) => self.regenerate(index),
            Action::ContinueTurn => self.continue_turn(),
            Action::BranchFrom(index) => self.branch_from(index),
            Action::Checkpoint(action) => self.apply_checkpoint(action),
            Action::AnswerQuestion { call_id, answer } => self.answer_question(&call_id, &answer),
            Action::DismissPlan(id) => self.dismiss_plan(&id),
            Action::StopTask(id) => self.stop_task_by_user(&id),
            Action::DismissTask(id) => self.tasks.dismiss(&id),
            Action::ClearEndedTasks(chat_id) => self.tasks.dismiss_ended(&chat_id),
            Action::SendTaskInput(id, text) => self.send_task_input_by_user(&id, &text),
            Action::RefreshSkills => self.refresh_skills(),
            Action::SetProjectInstructions(on) => self.set_project_instructions(on),
            Action::SetShellStartup(on) => self.set_shell_startup(on),
            Action::SetComputerUse(on) => self.settings.computer_use = on,
            Action::RefreshShellSnapshot => self.backend.refresh_shell_snapshot(),
            Action::SetSkillEnabled(name, on) => self.set_skill_enabled(name, on),
        }
    }

    fn open_chat(&mut self, id: Option<ChatId>) {
        self.checkpoints.close_dialogs();
        self.current = id;
        self.composer.focus = true;
        self.composer.history.reset();
        self.hint.clear();
        // Messages left waiting when this chat's turn ended elsewhere.
        if let Some(id) = self.current.clone() {
            self.return_queued(&id);
        }
    }

    fn persist(&mut self, id: &str) {
        if let Err(e) = self.chats.save(id) {
            self.notice = Some(e);
        }
    }

    /// A modal dialog or the settings window is open, so chat shortcuts stay off.
    fn dialog_open(&self) -> bool {
        self.confirm_bypass
            || self.chat_dialog.is_some()
            || self.preview.is_some()
            || self.settings_ui.open
            || self.settings_ui.alert.is_some()
            || self.settings_ui.mcp_dialog.is_some()
            || self.checkpoints.dialog_open()
    }

    fn is_current_streaming(&self) -> bool {
        self.streaming.is_some() && self.streaming == self.current
    }

    fn current_model(&self) -> Option<&ModelInfo> {
        self.models.find(&self.settings.model)
    }

    fn reload_models(&mut self) {
        self.models = ModelsState::Loading;
        self.backend.fetch_models();
    }

    fn sign_out(&mut self, error: Option<String>) {
        self.backend.sign_out();
        self.account = None;
        self.models = ModelsState::Loading;
        self.rate_limits = None;
        self.login = LoginState::Idle { error };
    }

    fn chat_ui(&mut self, ui: &mut egui::Ui, account: &Account) -> Vec<Action> {
        let mut actions = Vec::new();
        if ui.input_mut(|i| i.consume_shortcut(&NEW_CHAT_SHORTCUT)) {
            actions.push(Action::NewChat);
        }
        if ui.input_mut(|i| i.consume_shortcut(&SEARCH_SHORTCUT)) {
            actions.push(Action::FocusSearch);
        }
        actions.extend(self.approval_shortcut(ui.ctx()));
        actions.extend(self.question_shortcut(ui.ctx()));
        if self.escape_stops_reply(ui.ctx()) {
            actions.push(Action::Stop);
        }
        let palette = theme::palette(ui.visuals());

        if self.settings.sidebar_open {
            egui::Panel::left("sidebar")
                .resizable(true)
                .default_size(260.0)
                .size_range(200.0..=420.0)
                .frame(
                    egui::Frame::new()
                        .fill(palette.sidebar)
                        .inner_margin(Margin::symmetric(8, 6)),
                )
                .show(ui, |ui| {
                    let props = views::sidebar::SidebarProps {
                        account,
                        chats: &self.chats,
                        current: self.current.as_deref(),
                        streaming: self.streaming.as_deref(),
                        notice: self.notice.as_deref(),
                    };
                    actions.extend(views::sidebar::show(ui, &mut self.search, props));
                });
        }

        egui::Panel::top("header")
            .frame(
                egui::Frame::new()
                    .fill(palette.header)
                    .inner_margin(Margin::symmetric(12, 6)),
            )
            .show_separator_line(false)
            .show(ui, |ui| {
                let chat = self.current.as_deref().and_then(|id| self.chats.get(id));
                let workdir = self.current_workdir();
                let props = views::header::HeaderProps {
                    account,
                    chat,
                    sidebar_open: self.settings.sidebar_open,
                    inspector_open: self.settings.inspector_open && self.tasks_pane.is_none(),
                    tasks_open: self
                        .current
                        .as_deref()
                        .filter(|id| self.tasks.visible(id).next().is_some())
                        .map(|_| self.tasks_pane.is_some()),
                    theme: self.settings.theme,
                    workspace: views::header::WorkspaceProps {
                        workdir: &workdir,
                        settings: &self.settings,
                    },
                    mcp_sign_in: self.backend.mcp().needing_sign_in(),
                    limits: self.rate_limits.as_ref(),
                };
                actions.extend(views::header::show(ui, props));
            });

        if let (Some(pane), Some(chat_id)) = (&self.tasks_pane, self.current.as_deref()) {
            egui::Panel::right("tasks-pane")
                .resizable(true)
                .default_size(400.0)
                .size_range(300.0..=600.0)
                .frame(egui::Frame::new().fill(palette.panel).inner_margin(Margin {
                    left: 12,
                    right: 8,
                    top: 6,
                    bottom: 8,
                }))
                .show(ui, |ui| {
                    let tasks: Vec<&crate::tasks::Task> = self.tasks.visible(chat_id).collect();
                    actions.extend(views::tasks::pane(
                        ui,
                        chat_id,
                        &tasks,
                        pane,
                        &mut self.md_cache,
                    ));
                });
        } else if self.settings.inspector_open {
            egui::Panel::right("inspector")
                .resizable(true)
                .default_size(320.0)
                .size_range(260.0..=480.0)
                .frame(egui::Frame::new().fill(palette.panel).inner_margin(Margin {
                    left: 10,
                    right: 4,
                    top: 6,
                    bottom: 6,
                }))
                .show(ui, |ui| actions.extend(self.inspector(ui)));
        }

        self.share_context_meter(ui.ctx());
        self.dismiss_hint_if_typed();
        self.transcript.changes = self.turn_changes();
        self.transcript.plan = self.live_plan();
        self.transcript.reconnecting = self
            .reconnecting
            .clone()
            .filter(|_| self.streaming.is_some() && self.streaming == self.current);
        let workdir = self.current_workdir();
        egui::Panel::bottom("composer")
            .frame(egui::Frame::new().fill(palette.panel).inner_margin(Margin {
                left: 16,
                right: 16,
                top: 10,
                bottom: 10,
            }))
            .show_separator_line(false)
            .show(ui, |ui| {
                let answering = self.waiting_question().is_some();
                let props = views::composer::ComposerProps {
                    busy: self.is_current_streaming() && !answering,
                    queued: self.steering.texts(self.current.as_deref()),
                    answering,
                    ready: self.current_model().is_some() && !self.persistence_busy(),
                    models: &self.models,
                    settings: &self.settings,
                    permission_mode: self.permission_mode,
                    hint: self.hint.visible(self.current.as_deref()),
                    messages: self
                        .current
                        .as_deref()
                        .and_then(|id| self.chats.get(id))
                        .map_or(&[], |chat| chat.conversation.messages()),
                    skills: self.skills.enabled(&self.settings.disabled_skills),
                    // Listed again while the `@` menu shows, if stale.
                    files: self
                        .files
                        .paths(&workdir, views::skill_picker::wants_files(ui.ctx())),
                };
                actions.extend(views::composer::show(ui, &mut self.composer, props));
            });

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(palette.panel)
                    .inner_margin(Margin::symmetric(16, 0)),
            )
            .show(ui, |ui| {
                // The panel's own area: its clip rect can reach past it, over the composer.
                let rect = ui.max_rect().expand2(egui::vec2(16.0, 0.0));
                let current = self.current.as_deref();
                let conversation = current
                    .and_then(|id| self.chats.get(id))
                    .map_or(&self.blank, |chat| &chat.conversation);
                actions.extend(views::chat::show(
                    ui,
                    current,
                    conversation,
                    self.persistence_busy(),
                    &mut self.md_cache,
                    &mut self.transcript,
                ));
                // Messages fade out as they scroll under the composer.
                let fade = egui::Rect::from_min_max(
                    rect.min,
                    egui::pos2(rect.right() - 14.0, rect.bottom()),
                );
                theme::bottom_fade(ui, fade, 28.0, palette.panel);
            });

        actions
    }
}

fn theme_preference(theme: Option<egui::Theme>) -> egui::ThemePreference {
    theme.map_or(egui::ThemePreference::System, Into::into)
}

impl eframe::App for AgentApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        #[cfg(target_os = "macos")]
        window_buttons::center(ui.ctx(), frame, theme::BAR_HEIGHT);
        #[cfg(not(target_os = "macos"))]
        let _ = frame;
        let attention = self.attention();
        for event in self.backend.poll() {
            self.handle_event(event);
        }
        self.poll_skills();
        self.poll_project_docs();
        self.poll_persistence();
        self.poll_checkpoints(false);
        self.notify_changes(ui.ctx(), attention);
        let preference = theme_preference(self.settings.theme);
        if ui.ctx().options(|o| o.theme_preference) != preference {
            ui.ctx().set_theme(preference);
        }

        let mut actions = match self.account.clone() {
            Some(account) => {
                let mut actions = self.chat_ui(ui, &account);
                actions.extend(self.context_panel(ui.ctx()));
                if self.confirm_bypass {
                    actions.extend(views::bypass_dialog::show(ui.ctx()));
                }
                if let Some(dialog) = &mut self.chat_dialog {
                    actions.extend(views::chat_dialog::show(ui.ctx(), dialog));
                }
                actions.extend(self.checkpoint_dialogs(ui.ctx()));
                if let Some(attachment) = &self.preview
                    && views::preview::show(ui.ctx(), attachment)
                {
                    views::preview::forget_full_size(ui.ctx());
                    actions.push(Action::ClosePreview);
                }
                actions
            }
            None => {
                let mut actions = Vec::new();
                egui::CentralPanel::default().show(ui, |ui| {
                    actions.extend(views::login::show(ui, &self.login));
                });
                actions
            }
        };
        actions.extend(self.settings_frame(ui.ctx()));
        for action in actions {
            self.apply(action);
        }
    }

    /// Matches the panels, so no dark seam shows where they meet.
    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        visuals.panel_fill.to_normalized_gamma_f32()
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.settings.save(storage);
    }

    fn on_exit(&mut self) {
        self.shutdown_persistence();
    }
}
