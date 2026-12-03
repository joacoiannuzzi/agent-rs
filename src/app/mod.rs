//! The egui app: owns UI state, applies actions from views and events from the backend.

mod action;
mod state;
mod theme;
mod views;

use eframe::egui::{self, Key, KeyboardShortcut, Margin, Modifiers};
use egui_commonmark::CommonMarkCache;

use self::action::Action;
use self::state::{Composer, LoginState, ModelsState};
use crate::auth::Account;
use crate::backend::{Backend, BackendEvent};
use crate::chats::{ChatId, ChatStore, Chats};
use crate::codex::{ChatRequest, ModelInfo, StreamEvent, TitleRequest};
use crate::conversation::{Conversation, Status};
use crate::settings::Settings;

const NEW_CHAT_SHORTCUT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::N);

pub struct AgentApp {
    backend: Backend,
    settings: Settings,
    account: Option<Account>,
    login: LoginState,
    models: ModelsState,
    chats: Chats,
    /// The open chat; `None` is a new chat that has no messages yet.
    current: Option<ChatId>,
    /// The chat receiving the reply that is streaming, if any.
    streaming: Option<ChatId>,
    /// Shown in place of a chat that doesn't exist yet.
    blank: Conversation,
    /// Problem saving or loading chats, shown in the sidebar.
    notice: Option<String>,
    composer: Composer,
    md_cache: CommonMarkCache,
}

impl AgentApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::apply(&cc.egui_ctx);
        let backend = Backend::new(cc.egui_ctx.clone());
        let account = backend.account();
        if account.is_some() {
            backend.fetch_models();
        }
        let (chats, errors) = Chats::load(ChatStore::open_default());
        Self {
            backend,
            settings: Settings::load(cc.storage),
            account,
            login: LoginState::Idle { error: None },
            models: ModelsState::Loading,
            chats,
            current: None,
            streaming: None,
            blank: Conversation::default(),
            notice: (!errors.is_empty()).then(|| errors.join("\n")),
            composer: Composer { text: String::new(), focus: true },
            md_cache: CommonMarkCache::default(),
        }
    }

    fn handle_event(&mut self, event: BackendEvent) {
        match event {
            BackendEvent::Stream { id, event } => {
                if !self.backend.is_current_chat(id) {
                    return;
                }
                match event {
                    StreamEvent::Text(delta) => {
                        if let Some(reply) = self.streaming_reply() {
                            reply.text.push_str(&delta);
                        }
                    }
                    StreamEvent::Reasoning(delta) => {
                        if let Some(reply) = self.streaming_reply() {
                            reply.reasoning.push_str(&delta);
                        }
                    }
                    StreamEvent::Completed => {
                        self.backend.finish_chat();
                        let chat_id = self.streaming.clone();
                        self.finish_stream(Status::Done);
                        if let Some(chat_id) = chat_id {
                            self.request_title(&chat_id);
                        }
                    }
                    StreamEvent::Incomplete(reason) => {
                        self.backend.finish_chat();
                        self.finish_stream(Status::Incomplete(reason));
                    }
                }
            }
            BackendEvent::StreamFailed { id, error } => {
                if self.backend.is_current_chat(id) {
                    self.backend.finish_chat();
                    self.finish_stream(Status::Failed(error));
                }
            }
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
                    if let Some(chat) = self.chats.get_mut(&chat_id) {
                        chat.title = title;
                        self.persist(&chat_id);
                    }
                }
                // The first-message title stays; nothing for the user to do.
                Err(error) => eprintln!("Could not generate a chat title: {error}"),
            },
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
                        self.account = Some(account);
                        self.login = LoginState::Idle { error: None };
                        self.reload_models();
                        self.composer.focus = true;
                    }
                    Err(error) => self.login = LoginState::Idle { error: Some(error) },
                }
            }
            BackendEvent::SignedOut(reason) => {
                self.finish_stream(Status::Failed(reason.clone()));
                self.sign_out(Some(reason));
            }
        }
    }

    fn apply(&mut self, action: Action) {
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
            Action::DeleteChat(id) => {
                if self.streaming.as_deref() == Some(id.as_str()) {
                    self.backend.stop_chat();
                    self.streaming = None;
                }
                if self.current.as_deref() == Some(id.as_str()) {
                    self.current = None;
                }
                if let Err(e) = self.chats.delete(&id) {
                    self.notice = Some(e);
                }
            }
            Action::ToggleSidebar => self.settings.sidebar_open = !self.settings.sidebar_open,
            Action::Send(text) => self.send(text),
            Action::Stop => {
                if self.backend.stop_chat() {
                    self.finish_stream(Status::Stopped);
                }
            }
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
        }
    }

    fn open_chat(&mut self, id: Option<ChatId>) {
        self.current = id;
        self.composer.focus = true;
    }

    fn send(&mut self, text: String) {
        let text = text.trim().to_owned();
        let Some(model) = self.current_model().map(|m| m.slug.clone()) else {
            return;
        };
        if text.is_empty() || self.is_current_streaming() {
            return;
        }
        // One reply streams at a time: sending here stops a reply in another chat.
        if self.backend.stop_chat() {
            self.finish_stream(Status::Stopped);
        }

        let id = match &self.current {
            Some(id) if self.chats.get(id).is_some() => id.clone(),
            _ => self.chats.create(&text),
        };
        let Some(chat) = self.chats.get_mut(&id) else {
            return;
        };
        chat.conversation.push_user(text);
        let history = chat.conversation.history();
        chat.conversation.start_reply();
        self.chats.touch(&id);
        self.persist(&id);

        self.current = Some(id.clone());
        self.streaming = Some(id);
        self.backend.send_chat(ChatRequest {
            model,
            effort: self.settings.effort.clone(),
            history,
        });
    }

    /// Asks the model to title a chat after its first full exchange, once per chat.
    fn request_title(&mut self, chat_id: &str) {
        let Some(model) = self.current_model() else {
            return;
        };
        let (slug, effort) = (model.slug.clone(), model.lightest_effort());
        let Some(chat) = self.chats.get_mut(chat_id) else {
            return;
        };
        if chat.auto_titled {
            return;
        }
        let Some((user_message, reply)) = chat.first_exchange() else {
            return;
        };
        let request = TitleRequest {
            model: slug,
            effort,
            user_message: user_message.to_owned(),
            reply: reply.to_owned(),
        };
        chat.auto_titled = true;
        self.backend.generate_title(chat_id.to_owned(), request);
    }

    fn streaming_reply(&mut self) -> Option<&mut crate::conversation::Message> {
        let id = self.streaming.as_deref()?;
        self.chats.get_mut(id)?.conversation.streaming_reply()
    }

    /// Ends the streaming reply with `status` and saves its chat.
    fn finish_stream(&mut self, status: Status) {
        let Some(id) = self.streaming.take() else {
            return;
        };
        if let Some(chat) = self.chats.get_mut(&id) {
            chat.conversation.finish_reply(status);
            self.persist(&id);
        }
    }

    fn persist(&mut self, id: &str) {
        if let Err(e) = self.chats.save(id) {
            self.notice = Some(e);
        }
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
        self.login = LoginState::Idle { error };
    }

    fn chat_ui(&mut self, ui: &mut egui::Ui, account: &Account) -> Vec<Action> {
        let mut actions = Vec::new();
        if ui.input_mut(|i| i.consume_shortcut(&NEW_CHAT_SHORTCUT)) {
            actions.push(Action::NewChat);
        }
        let panel_fill = ui.visuals().panel_fill;

        if self.settings.sidebar_open {
            egui::Panel::left("sidebar")
                .resizable(true)
                .default_size(250.0)
                .size_range(180.0..=420.0)
                .frame(
                    egui::Frame::new()
                        .fill(ui.visuals().faint_bg_color)
                        .inner_margin(Margin::symmetric(10, 12)),
                )
                .show(ui, |ui| {
                    let props = views::sidebar::SidebarProps {
                        chats: &self.chats,
                        current: self.current.as_deref(),
                        streaming: self.streaming.as_deref(),
                        notice: self.notice.as_deref(),
                    };
                    actions.extend(views::sidebar::show(ui, props));
                });
        }

        egui::Panel::top("header")
            .frame(egui::Frame::new().fill(panel_fill).inner_margin(Margin::symmetric(16, 10)))
            .show(ui, |ui| {
                let props = views::header::HeaderProps {
                    account,
                    models: &self.models,
                    settings: &self.settings,
                    can_start_new_chat: self.current.is_some(),
                };
                actions.extend(views::header::show(ui, props));
            });

        egui::Panel::bottom("composer")
            .frame(egui::Frame::new().fill(panel_fill).inner_margin(Margin::symmetric(16, 8)))
            .show_separator_line(false)
            .show(ui, |ui| {
                let props = views::composer::ComposerProps {
                    busy: self.is_current_streaming(),
                    ready: self.current_model().is_some(),
                };
                actions.extend(views::composer::show(ui, &mut self.composer, props));
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(panel_fill).inner_margin(Margin::symmetric(16, 0)))
            .show(ui, |ui| {
                let current = self.current.as_deref();
                let conversation = current
                    .and_then(|id| self.chats.get(id))
                    .map_or(&self.blank, |chat| &chat.conversation);
                actions.extend(views::chat::show(ui, current, conversation, &mut self.md_cache));
            });

        actions
    }
}

impl eframe::App for AgentApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        for event in self.backend.poll() {
            self.handle_event(event);
        }

        let actions = match self.account.clone() {
            Some(account) => self.chat_ui(ui, &account),
            None => {
                let mut actions = Vec::new();
                egui::CentralPanel::default().show(ui, |ui| {
                    actions.extend(views::login::show(ui, &self.login));
                });
                actions
            }
        };
        for action in actions {
            self.apply(action);
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.settings.save(storage);
    }
}
