//! The conversation info panel on the right of the chat: what the open
//! conversation is, how full its context is, what runs in the background,
//! and where it works. Each section lives in its own file.

mod activity;
mod context;
mod environment;
mod overview;

use std::path::Path;

use eframe::egui::{self, Id, RichText, Sense};

use crate::app::action::Action;
use crate::app::git_info::GitInfo;
use crate::app::theme;
use crate::app::views::context_meter::ContextMeter;
use crate::chats::Chat;
use crate::codex::ModelInfo;
use crate::conversation::Conversation;
use crate::mcp::Server;
use crate::permissions::PermissionMode;
use crate::skills::Skill;
use crate::tasks::Task;
use crate::tools::plan::Plan;

/// Everything the panel shows, gathered by the app each frame.
pub struct InspectorProps<'a> {
    /// The open chat; `None` for a new chat with no messages yet.
    pub chat: Option<&'a Chat>,
    /// The open chat's conversation (empty for a new chat).
    pub conversation: &'a Conversation,
    /// A turn is in progress in this chat.
    pub busy: bool,
    /// The selected model, once the model list has loaded.
    pub model: Option<&'a ModelInfo>,
    /// The selected model's slug, as saved in settings.
    pub model_slug: &'a str,
    /// The selected reasoning effort; `None` uses the model's default.
    pub effort: Option<&'a str>,
    pub permission_mode: PermissionMode,
    /// Where the chat's commands run.
    pub workdir: &'a Path,
    /// The folder new chats work in, if one is set.
    pub default_workdir: Option<&'a Path>,
    /// How full the context window is; `None` before the model list loads.
    pub meter: Option<ContextMeter>,
    /// The chat's background tasks since launch, oldest first (hidden ones too).
    pub tasks: Vec<&'a Task>,
    /// The chat's plan, if the model made one.
    pub plan: Option<&'a Plan>,
    /// Configured MCP servers.
    pub mcp_servers: &'a [Server],
    /// Skills that are on.
    pub skills: Vec<&'a Skill>,
    /// Git details of `workdir`; `None` while unknown or outside a repository.
    pub git: Option<&'a GitInfo>,
}

pub fn show(ui: &mut egui::Ui, props: &InspectorProps<'_>) -> Vec<Action> {
    let mut actions = Vec::new();
    ui.horizontal(|ui| {
        ui.add_space(2.0);
        ui.label(RichText::new("Conversation info").strong());
    });
    ui.add_space(4.0);
    egui::ScrollArea::vertical()
        .id_salt("inspector-scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // Room for the scroll bar, which floats over the content.
            ui.set_width((ui.available_width() - 8.0).max(0.0));
            overview::show(ui, props, &mut actions);
            context::show(ui, props, &mut actions);
            activity::show(ui, props, &mut actions);
            environment::show(ui, props, &mut actions);
        });
    actions
}

/// A collapsible section with a heading and, on its right, a short
/// `summary` (shown even when collapsed). Remembers whether it is open.
pub(super) fn section(
    ui: &mut egui::Ui,
    title: &str,
    summary: Option<&str>,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    let id = Id::unique(("inspector-section", title));
    let mut open = ui.data_mut(|d| *d.get_persisted_mut_or(id, true));
    let visuals = ui.visuals().clone();
    let muted = theme::muted(&visuals);
    ui.add_space(6.0);
    let header = ui.horizontal(|ui| {
        super::plan::chevron(ui, open);
        ui.label(RichText::new(title).small().strong().color(muted));
        if let Some(summary) = summary {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add(egui::Label::new(RichText::new(summary).small().color(muted)).truncate());
            });
        }
    });
    let toggle = ui
        .interact(header.response.rect, id.with("toggle"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if toggle.clicked() {
        open = !open;
        ui.data_mut(|d| d.insert_persisted(id, open));
    }
    if open {
        egui::Frame::new()
            .fill(theme::surface(&visuals))
            .stroke(theme::border(&visuals))
            .corner_radius(egui::CornerRadius::same(10))
            .inner_margin(egui::Margin::symmetric(10, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                add_contents(ui);
            });
    }
}

/// One `key: value` line: the key muted on the left, the value on the
/// right, cut short to fit (the full value shows on hover).
pub(super) fn row(ui: &mut egui::Ui, key: &str, value: impl Into<egui::WidgetText>) {
    let muted = theme::muted(ui.visuals());
    ui.horizontal(|ui| {
        ui.label(RichText::new(key).small().color(muted));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add(egui::Label::new(value).truncate());
        });
    });
}

/// A muted, italic line for an empty section.
pub(super) fn empty(ui: &mut egui::Ui, text: &str) {
    let muted = theme::muted(ui.visuals());
    ui.label(RichText::new(text).small().italics().color(muted));
}

/// A small muted sub-heading inside a section.
pub(super) fn subheading(ui: &mut egui::Ui, text: &str) {
    let muted = theme::muted(ui.visuals());
    ui.add_space(4.0);
    ui.label(RichText::new(text).small().strong().color(muted));
}
