//! The conversation info panel on the right: gathers what it shows about
//! the open chat.

use eframe::egui;

use super::AgentApp;
use super::action::Action;
use super::views::inspector::{self, InspectorProps};

impl AgentApp {
    pub(super) fn inspector(&mut self, ui: &mut egui::Ui) -> Vec<Action> {
        // The panel shows what fills the context; measured only when the chat changed.
        self.refresh_analysis();
        let workdir = self.current_workdir();
        let meter = self.context_meter();
        let git = self.git.get(&workdir).cloned();
        let chat_id = self.current.as_deref();
        let chat = chat_id.and_then(|id| self.chats.get(id));
        let props = InspectorProps {
            chat,
            conversation: chat.map_or(&self.blank, |chat| &chat.conversation),
            busy: self.streaming.is_some() && self.streaming.as_deref() == chat_id,
            model: self.current_model(),
            model_slug: &self.settings.model,
            effort: self.settings.effort.as_deref(),
            permission_mode: self.permission_mode,
            workdir: &workdir,
            default_workdir: self.settings.default_workdir.as_deref(),
            meter,
            analysis: self.context.panel.analysis(),
            models: match &self.models {
                super::state::ModelsState::Ready(models) => models.as_slice(),
                _ => &[],
            },
            tasks: chat_id.map_or_else(Vec::new, |id| self.tasks.for_chat(id).collect()),
            plan: chat.and_then(|chat| chat.plan.as_ref()),
            mcp_servers: self.backend.mcp().servers(),
            skills: self.skills.enabled(&self.settings.disabled_skills),
            git: git.as_ref(),
            project_docs: self.project_doc_files(&workdir),
            limits: self.rate_limits.as_ref(),
            saved_rules: self.saved_rules.applying_to(&workdir),
        };
        inspector::show(ui, &props)
    }
}
