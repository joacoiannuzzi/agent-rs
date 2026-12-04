//! Coordinates transcript state, message rendering, find and scrolling.

mod actions;
mod assistant;
mod auto_note;
mod buttons;
pub mod changes;
mod editor;
mod find;
mod mcp_card;
mod messages;
mod save_rule;
pub(super) mod time;
mod tool_card;

#[cfg(test)]
mod ui_tests;

pub(super) use assistant::markdown;

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Id, Key, KeyboardShortcut, Modifiers,
    Order, Rect, RichText, Sense, pos2, vec2,
};
use egui_commonmark::CommonMarkCache;

use self::buttons::Glyph;
use self::editor::Edit;
use self::messages::{MessageCtx, message_block};
use super::centered_column;
use crate::app::action::Action;
use crate::app::theme::{self, CONTENT_WIDTH};
use crate::conversation::{Conversation, Message, Role, Status, ToolKind, ToolRun};

pub(super) const SUCCESS: Color32 = Color32::from_rgb(110, 170, 110);

const FIND_SHORTCUT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::F);

/// How far above the bottom the chat must be scrolled for the jump button to show.
const JUMP_THRESHOLD: f32 = 80.0;

const SUGGESTIONS: [(&str, &str); 3] = [
    (
        "Explain a concept",
        "Explain how async/await works in Rust, with a small example.",
    ),
    (
        "Look around",
        "What's in my home directory? Give me a quick overview.",
    ),
    (
        "Review some code",
        "Review this code and point out bugs or improvements:\n\n",
    ),
];

/// Ids for widgets inside one message: chat, message index, part index.
type PartKey<'a> = (Option<&'a str>, usize, usize);

/// Chat view state that lasts between frames.
#[derive(Default)]
pub struct TranscriptState {
    /// The chat this state belongs to; switching chats resets it.
    chat: Option<String>,
    /// Messages in the chat last frame, to notice new ones.
    messages: usize,
    /// The user message being edited, if any.
    edit: Option<Edit>,
    find: find::Find,
    /// Scroll to the bottom, until it gets there.
    jump: bool,
    /// The chat was scrolled up from the bottom last frame.
    scrolled_up: bool,
    /// A message to scroll into view on the next frame.
    reveal: Option<usize>,
    /// The open chat's file changes, set by the app before each frame.
    pub changes: changes::TurnChanges,
    /// The open chat's reply is being tried again, set by the app before
    /// each frame.
    pub reconnecting: Option<Reconnecting>,
    /// The open chat's plan for the checklist under the latest message, set
    /// by the app before each frame.
    pub plan: Option<super::plan::LivePlan>,
}

/// A model request that failed before any output, about to be tried again.
#[derive(Clone, Debug, PartialEq)]
pub struct Reconnecting {
    /// The coming try; the first try is 1.
    pub attempt: u32,
    /// Tries in all.
    pub of: u32,
    /// Why the last try failed.
    pub reason: String,
}

impl TranscriptState {
    /// Restores an inline draft rejected after the view already emitted its action.
    pub fn restore_edit(&mut self, index: usize, text: String) {
        self.edit = Some(Edit {
            index,
            text,
            focus: true,
        });
    }

    /// Scrolls the message at `index` into view.
    pub fn reveal(&mut self, index: usize) {
        self.reveal = Some(index);
        self.jump = false;
    }

    /// Resets per-chat state when the chat changes, and scrolls to the bottom
    /// when a message is sent while scrolled up (at the bottom, the scroll
    /// area follows new messages by itself).
    fn sync(&mut self, chat_id: Option<&str>, conversation: &Conversation) {
        let count = conversation.messages().len();
        if self.chat.as_deref() != chat_id {
            self.chat = chat_id.map(str::to_owned);
            self.edit = None;
            self.reveal = None;
            self.find.reset();
        } else if self.scrolled_up
            && count > self.messages
            && conversation
                .messages()
                .last()
                .is_some_and(|m| m.role == Role::User || m.status == Status::Streaming)
        {
            self.jump = true;
        }
        self.messages = count;
        let editable = |index| {
            conversation
                .messages()
                .get(index)
                .is_some_and(|m: &Message| m.role == Role::User && !m.notice)
        };
        if self.edit.as_ref().is_some_and(|e| !editable(e.index)) {
            self.edit = None;
        }
    }
}

pub fn show(
    ui: &mut egui::Ui,
    chat_id: Option<&str>,
    conversation: &Conversation,
    storage_busy: bool,
    cache: &mut CommonMarkCache,
    state: &mut TranscriptState,
) -> Option<Action> {
    state.sync(chat_id, conversation);
    if ui.input_mut(|i| i.consume_shortcut(&FIND_SHORTCUT)) {
        state.find.open();
    }
    let area = ui.available_rect_before_wrap();
    let matches = state.find.matches(conversation);
    find::bar(ui, &mut state.find, matches.len(), find_anchor(area));
    let current = state.find.current_message(&matches);
    let query = state.find.active_query().map(str::to_owned);
    let busy = conversation.is_streaming() || storage_busy;
    // A copy: messages borrow the state mutably.
    let reconnecting = state.reconnecting.clone();
    let plan = state.plan.clone().filter(|_| !conversation.is_empty());
    let top_space = if state.find.open {
        find::CLEARANCE
    } else {
        16.0
    };

    let mut action = None;
    let output = egui::ScrollArea::vertical()
        .id_salt(("chat", chat_id))
        .auto_shrink(false)
        .stick_to_bottom(true)
        .show(ui, |ui| {
            // Messages read a size up from the rest of the interface.
            let styles = &mut ui.style_mut().text_styles;
            styles.insert(egui::TextStyle::Body, FontId::proportional(16.0));
            styles.insert(egui::TextStyle::Monospace, FontId::monospace(14.0));
            ui.add_space(top_space);
            centered_column(ui, |ui| {
                if conversation.is_empty() {
                    action = empty_state(ui);
                }
                let count = conversation.messages().len();
                for (index, message) in conversation.messages().iter().enumerate() {
                    let ctx = MessageCtx {
                        chat_id,
                        index,
                        last: index + 1 == count,
                        busy,
                        query: query.as_deref(),
                        matched: matches.binary_search(&index).is_ok(),
                        current: current == Some(index),
                        reconnecting: reconnecting.as_ref().filter(|_| index + 1 == count),
                        plan: plan.as_ref().filter(|_| index + 1 == count),
                    };
                    if let Some(a) = message_block(ui, message, &ctx, cache, state) {
                        action = Some(a);
                    }
                    super::context_meter::after_message(ui, conversation, index);
                    ui.add_space(6.0);
                }
            });
            // Asked again each frame: the reply can grow while the scroll animates.
            if state.jump {
                ui.scroll_to_cursor(Some(Align::BOTTOM));
            }
        });
    let below = distance_to_bottom(&output);
    state.scrolled_up = below >= 1.0;
    if below < 1.0 {
        // At the bottom, the scroll area sticks to it again by itself.
        state.jump = false;
    }
    if !state.jump && below >= JUMP_THRESHOLD {
        jump_button(ui, &output, state);
    }
    action
}

/// How far the chat is scrolled above its bottom, in points.
fn distance_to_bottom(output: &egui::scroll_area::ScrollAreaOutput<()>) -> f32 {
    let max_offset = output.content_size.y - output.inner_rect.height();
    max_offset - output.state.clamped_offset().y
}

/// Where the find bar's top right corner goes: the top right of the message column.
fn find_anchor(area: Rect) -> egui::Pos2 {
    let width = area.width().min(CONTENT_WIDTH);
    pos2(area.center().x + width / 2.0, area.top() + 10.0)
}

/// A round button over the bottom of the chat, shown while it is scrolled up,
/// that scrolls back down (sticking to the bottom again) when clicked.
fn jump_button(
    ui: &egui::Ui,
    output: &egui::scroll_area::ScrollAreaOutput<()>,
    state: &mut TranscriptState,
) {
    let size = 34.0;
    let anchor = pos2(
        output.inner_rect.center().x,
        output.inner_rect.bottom() - 14.0,
    );
    egui::Area::new(Id::unique("chat-jump-to-bottom"))
        .order(Order::Middle)
        .fixed_pos(anchor)
        .pivot(Align2::CENTER_BOTTOM)
        .show(ui.ctx(), |ui| {
            let (rect, response) = ui.allocate_exact_size(vec2(size, size), Sense::click());
            let p = theme::palette(ui.visuals());
            let painter = ui.painter();
            let shadow = ui.visuals().popup_shadow.as_shape(rect, size / 2.0);
            painter.add(shadow);
            let fill = if response.hovered() {
                p.row_hover
            } else {
                p.surface
            };
            painter.circle(rect.center(), size / 2.0, fill, theme::border(ui.visuals()));
            let color = if response.hovered() { p.strong } else { p.text };
            buttons::paint(ui, Glyph::ArrowDown, rect.center(), 16.0, color);
            if response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text("Scroll to bottom")
                .clicked()
            {
                state.jump = true;
                ui.ctx().request_repaint();
            }
        });
}

fn empty_state(ui: &mut egui::Ui) -> Option<Action> {
    let mut action = None;
    ui.add_space((ui.available_height() * 0.25).max(40.0));
    ui.vertical_centered(|ui| {
        ui.label(RichText::new("What can I help with?").text_style(theme::hero()));
        ui.add_space(20.0);
        ui.horizontal(|ui| {
            let total: f32 = 3.0 * 170.0;
            ui.add_space(((ui.available_width() - total) / 2.0).max(0.0));
            for (label, prompt) in SUGGESTIONS {
                let chip = egui::Button::new(label)
                    .fill(theme::surface(ui.visuals()))
                    .stroke(theme::border(ui.visuals()))
                    .corner_radius(CornerRadius::same(18))
                    .min_size(egui::vec2(160.0, 36.0));
                if ui.add(chip).clicked() {
                    action = Some(Action::Prefill(prompt.to_owned()));
                }
            }
        });
    });
    action
}

/// Whether a shell command or sub-agent was started in the background, to
/// keep going after its call returned.
pub(super) fn runs_in_background(run: &ToolRun) -> bool {
    match run.kind {
        ToolKind::Shell => {
            run.task.is_some()
                || crate::tools::shell::ShellCall::parse(&run.arguments)
                    .is_ok_and(|call| call.run_in_background || call.tty)
        }
        ToolKind::Agent => crate::tools::tasks::SpawnCall::parse(&run.arguments)
            .is_ok_and(|call| call.run_in_background),
        _ => false,
    }
}
