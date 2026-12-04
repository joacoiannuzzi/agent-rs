//! The chat transcript: messages, their hover actions, find in chat and the
//! jump-to-bottom button.

mod auto_note;
mod buttons;
pub mod changes;
mod find;
mod mcp_card;
mod save_rule;
pub(super) mod time;

use eframe::egui::text::LayoutJob;
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Id, Key, KeyboardShortcut, Layout, Margin,
    Modifiers, Order, Rect, RichText, Sense, Stroke, StrokeKind, TextFormat, TextStyle,
    TextWrapMode, UiBuilder, pos2, vec2,
};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};

use self::buttons::{Glyph, copy_button, glyph_button};
use super::centered_column;
use crate::app::action::Action;
use crate::app::theme::{self, CONTENT_WIDTH, Icon};
use crate::app::workspace;
use crate::checkpoints::Reverted;
use crate::conversation::{
    Conversation, Message, Part, Role, Status, ToolKind, ToolRun, ToolState, WebSearch,
};
use crate::tools::patch;

pub(super) const SUCCESS: Color32 = Color32::from_rgb(110, 170, 110);

const FIND_SHORTCUT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::F);

/// Height of the row of actions under each message.
const ACTION_ROW_HEIGHT: f32 = 28.0;

/// Size of the action buttons.
const ACTION_SIZE: f32 = 26.0;

/// How far above the bottom the chat must be scrolled for the jump button to show.
const JUMP_THRESHOLD: f32 = 80.0;

/// Code block colors (syntect themes): neutral grays to match the dark
/// palette, and a white background like the light one.
const CODE_THEME_DARK: &str = "base16-eighties.dark";
const CODE_THEME_LIGHT: &str = "InspiredGitHub";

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

/// A user message open in the inline editor.
struct Edit {
    index: usize,
    text: String,
    /// The editor takes focus on the next frame.
    focus: bool,
}

impl Edit {
    fn new(index: usize, message: &Message) -> Self {
        Self {
            index,
            text: crate::skills::prompt::command_text(&message.text(), &message.attachments),
            focus: true,
        }
    }
}

/// What a message needs to know about the transcript around it.
struct MessageCtx<'a> {
    chat_id: Option<&'a str>,
    index: usize,
    /// The chat's last message.
    last: bool,
    /// A reply is in progress in this chat.
    busy: bool,
    /// The find query, while finding.
    query: Option<&'a str>,
    /// The message holds a find match.
    matched: bool,
    /// The message holds the current find match.
    current: bool,
    /// The reply is being tried again; only set on the last message.
    reconnecting: Option<&'a Reconnecting>,
}

/// What a click in a message's action row asks for.
enum RowClick {
    Edit,
    Regenerate,
    Branch,
    /// Anything else, such as reviewing or reverting the turn's file changes.
    Action(Action),
}

pub fn show(
    ui: &mut egui::Ui,
    chat_id: Option<&str>,
    conversation: &Conversation,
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
    let busy = conversation.is_streaming();
    // A copy: messages borrow the state mutably.
    let reconnecting = state.reconnecting.clone();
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

/// One message with its find highlight and action row, or the inline editor
/// for a user message being edited.
fn message_block(
    ui: &mut egui::Ui,
    message: &Message,
    ctx: &MessageCtx<'_>,
    cache: &mut CommonMarkCache,
    state: &mut TranscriptState,
) -> Option<Action> {
    let top = ui.cursor().top();
    if let Some(edit) = state.edit.as_mut().filter(|e| e.index == ctx.index) {
        match edit_box(ui, edit, ctx, message) {
            Some(EditOutcome::Cancel) => state.edit = None,
            Some(EditOutcome::Send(text)) => {
                state.edit = None;
                state.jump = true;
                return Some(Action::EditMessage {
                    index: ctx.index,
                    text,
                });
            }
            None => {}
        }
        ui.add_space(ACTION_ROW_HEIGHT);
        return None;
    }

    if message.notice {
        notice_message(ui, message, ctx);
        return None;
    }
    // The file changes of the turn this message starts, if it is a user message.
    let turn = match message.role {
        Role::User => state.changes.turns.get(&ctx.index).copied(),
        Role::Assistant => None,
    };
    let (content, mut action) = match message.role {
        Role::User => user_message(ui, message, ctx.query),
        Role::Assistant => assistant_message(ui, message, ctx, cache, &state.changes),
    };
    if let Some(turn) = &turn {
        changes::reverted_note(ui, turn);
    }
    if ctx.matched {
        let stroke = if ctx.current {
            Stroke::new(1.5, theme::ACCENT)
        } else {
            Stroke::new(1.0, theme::muted(ui.visuals()))
        };
        ui.painter().rect_stroke(
            content.expand(6.0),
            CornerRadius::same(14),
            stroke,
            StrokeKind::Outside,
        );
    }
    if ctx.current && std::mem::take(&mut state.find.scroll) {
        ui.scroll_to_rect(content, Some(Align::Center));
    }
    if state.reveal == Some(ctx.index) {
        state.reveal = None;
        ui.scroll_to_rect(content, Some(Align::TOP));
    }

    match action_row(ui, message, ctx, top, turn.as_ref()) {
        Some(RowClick::Action(a)) => action = Some(a),
        Some(RowClick::Edit) => {
            state.edit = Some(Edit::new(ctx.index, message));
        }
        Some(RowClick::Regenerate) => {
            state.jump = true;
            action = Some(Action::Regenerate(ctx.index));
        }
        Some(RowClick::Branch) => action = Some(Action::BranchFrom(ctx.index)),
        None => {}
    }
    action
}

/// Copy, edit, regenerate and branch buttons with the message's time, and
/// review and revert for a turn that changed files. Shown while the pointer
/// is over the message (always under the last reply); the row keeps its
/// space either way, so nothing moves.
fn action_row(
    ui: &mut egui::Ui,
    message: &Message,
    ctx: &MessageCtx<'_>,
    top: f32,
    turn: Option<&changes::TurnState>,
) -> Option<RowClick> {
    let row = Rect::from_min_size(
        ui.cursor().min,
        vec2(ui.available_width(), ACTION_ROW_HEIGHT),
    );
    let block = Rect::from_min_max(pos2(row.left(), top), row.max);
    let is_user = message.role == Role::User;
    let pinned = ctx.last && !is_user;
    let visible =
        message.status != Status::Streaming && (pinned || ui.rect_contains_pointer(block));
    let mut click = None;
    if visible {
        let layout = if is_user {
            Layout::right_to_left(Align::Center)
        } else {
            Layout::left_to_right(Align::Center)
        };
        let mut row_ui = ui.new_child(UiBuilder::new().max_rect(row).layout(layout));
        let ui = &mut row_ui;
        ui.spacing_mut().item_spacing.x = 2.0;
        let copy_id = Id::unique(("copy-message", ctx.chat_id, ctx.index));
        let text = || message.text();
        if is_user {
            if !ctx.busy
                && glyph_button(ui, Glyph::Icon(Icon::Pencil), ACTION_SIZE, "Edit").clicked()
            {
                click = Some(RowClick::Edit);
            }
            copy_button(ui, copy_id, ACTION_SIZE, text);
            if let Some(turn) = turn {
                let tooltip = changes::review_tooltip(turn);
                if glyph_button(ui, Glyph::Icon(Icon::Diff), ACTION_SIZE, &tooltip).clicked() {
                    click = Some(RowClick::Action(changes::review(ctx.index)));
                }
                if turn.can_revert
                    && !ctx.busy
                    && glyph_button(ui, Glyph::Undo, ACTION_SIZE, changes::REVERT_TOOLTIP).clicked()
                {
                    click = Some(RowClick::Action(changes::revert(ctx.index)));
                }
            }
        } else {
            copy_button(ui, copy_id, ACTION_SIZE, text);
            if ctx.last
                && !ctx.busy
                && glyph_button(ui, Glyph::Retry, ACTION_SIZE, "Regenerate").clicked()
            {
                click = Some(RowClick::Regenerate);
            }
            if glyph_button(ui, Glyph::Branch, ACTION_SIZE, "Branch from here").clicked() {
                click = Some(RowClick::Branch);
            }
        }
        let when = time::short(message.created_at);
        if !when.is_empty() {
            ui.add_space(4.0);
            ui.label(
                RichText::new(when)
                    .small()
                    .color(theme::muted(ui.visuals())),
            )
            .on_hover_text(time::long(message.created_at));
        }
    }
    ui.advance_cursor_after_rect(row);
    click
}

/// News the app gave the model about background tasks: one muted line,
/// with the message itself on click.
fn notice_message(ui: &mut egui::Ui, message: &Message, ctx: &MessageCtx<'_>) {
    let muted = theme::muted(ui.visuals());
    let text = message.text();
    let body = text
        .trim()
        .strip_prefix("<task-notification>")
        .and_then(|t| t.strip_suffix("</task-notification>"))
        .unwrap_or(&text)
        .trim();
    let first = body.lines().next().unwrap_or_default();
    egui::CollapsingHeader::new(
        RichText::new(format!("Background task update · {first}"))
            .small()
            .color(muted),
    )
    .id_salt(("task-notice", ctx.chat_id, ctx.index))
    .default_open(false)
    .show(ui, |ui| {
        ui.add(
            egui::Label::new(RichText::new(body).monospace().size(13.0).color(muted))
                .selectable(true)
                .wrap(),
        );
    });
}

/// What the user did in the inline editor.
enum EditOutcome {
    Cancel,
    Send(String),
}

/// A user message open for editing: Enter or Send resends it, Escape or
/// Cancel puts it back.
fn edit_box(
    ui: &mut egui::Ui,
    edit: &mut Edit,
    ctx: &MessageCtx<'_>,
    message: &Message,
) -> Option<EditOutcome> {
    let id = Id::unique(("edit-message", ctx.chat_id, ctx.index));
    let focused = ui.memory(|m| m.has_focus(id));
    // `consume_key` ignores an extra Shift, so Shift+Enter is ruled out first.
    let (enter, escape) = if focused {
        ui.input_mut(|i| {
            let enter = !i.modifiers.shift && i.consume_key(Modifiers::NONE, Key::Enter);
            (enter, i.consume_key(Modifiers::NONE, Key::Escape))
        })
    } else {
        (false, false)
    };
    let has_files = message
        .attachments
        .iter()
        .any(|a| !matches!(a.content, crate::attachment::AttachmentContent::Skill(_)));
    let can_send = !ctx.busy && (!edit.text.trim().is_empty() || has_files);
    let mut outcome = None;
    egui::Frame::new()
        .fill(theme::user_bubble(ui.visuals()))
        .corner_radius(CornerRadius::same(18))
        .inner_margin(Margin::symmetric(16, 11))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let response = ui.add(
                egui::TextEdit::multiline(&mut edit.text)
                    .id(id)
                    .hint_text("Edit message")
                    .frame(egui::Frame::NONE)
                    .desired_rows(2)
                    .desired_width(f32::INFINITY),
            );
            if std::mem::take(&mut edit.focus) {
                response.request_focus();
            }
            ui.add_space(4.0);
            // A row of button height: a bare `with_layout` here would take all
            // the height left in the chat.
            let row = vec2(ui.available_width(), ui.spacing().interact_size.y);
            ui.allocate_ui_with_layout(row, Layout::right_to_left(Align::Center), |ui| {
                let send = ui.add_enabled(can_send, theme::primary_button(ui, "Send"));
                if can_send && (send.clicked() || enter) {
                    outcome = Some(EditOutcome::Send(edit.text.clone()));
                }
                if ui.button("Cancel").clicked() || escape {
                    outcome = Some(EditOutcome::Cancel);
                }
            });
        });
    outcome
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

/// A user message: previews of its attachments, then its text in a bubble,
/// with find matches marked. Returns the rect they cover, and the attachment
/// to preview if one was clicked.
fn user_message(
    ui: &mut egui::Ui,
    message: &Message,
    query: Option<&str>,
) -> (Rect, Option<Action>) {
    let max_width = ui.available_width() * 0.8;
    let text = message.text();
    let ranges = query.map_or_else(Vec::new, |q| find::match_ranges(&text, q));
    // The bubble hugs its text. Its content is left-aligned inside a
    // right-aligned bubble, so the width has to be known before laying it out.
    let width = egui::WidgetText::from(text.clone())
        .into_galley(ui, Some(TextWrapMode::Wrap), max_width, TextStyle::Body)
        .size()
        .x
        .ceil()
        .min(max_width);
    let response = ui.with_layout(Layout::top_down(Align::Max), |ui| {
        let top = ui.cursor().min;
        let mut action = None;
        if !message.attachments.is_empty() {
            ui.set_max_width(max_width);
            if let Some(attachment) = super::attachments::message_previews(ui, &message.attachments)
            {
                action = Some(Action::OpenPreview(Box::new(attachment.clone())));
            }
            if !text.is_empty() {
                ui.add_space(6.0);
            }
        }
        if !text.is_empty() {
            egui::Frame::new()
                .fill(theme::user_bubble(ui.visuals()))
                .corner_radius(CornerRadius::same(18))
                .inner_margin(Margin::symmetric(16, 11))
                .show(ui, |ui| {
                    ui.set_width(width);
                    ui.with_layout(Layout::top_down(Align::Min), |ui| {
                        let label = if ranges.is_empty() {
                            egui::Label::new(text)
                        } else {
                            egui::Label::new(find::highlighted(ui, &text, &ranges))
                        };
                        ui.add(label.selectable(true).wrap());
                    });
                });
        }
        (top, action)
    });
    let (top, action) = response.inner;
    let mut rect = response.response.rect;
    // Only the content, not the full width the layout spans.
    rect.min.y = rect.min.y.max(top.y);
    (rect, action)
}

/// A reply: its parts, then how it ended. Returns the rect it covers.
fn assistant_message(
    ui: &mut egui::Ui,
    message: &Message,
    ctx: &MessageCtx<'_>,
    cache: &mut CommonMarkCache,
    changes: &changes::TurnChanges,
) -> (Rect, Option<Action>) {
    let response = ui.vertical(|ui| assistant_parts(ui, message, ctx, cache, changes));
    (response.response.rect, response.inner)
}

fn assistant_parts(
    ui: &mut egui::Ui,
    message: &Message,
    ctx: &MessageCtx<'_>,
    cache: &mut CommonMarkCache,
    changes: &changes::TurnChanges,
) -> Option<Action> {
    let mut action = None;
    let muted = theme::muted(ui.visuals());
    let streaming = message.status == Status::Streaming;
    let last = message.parts.len().saturating_sub(1);
    // The approval shortcuts act on the first call waiting for approval.
    let first_pending = message.tools().find(|run| run.state == ToolState::Pending);
    let first_pending = first_pending.map(|run| run.call_id.as_str());

    for (part_index, part) in message.parts.iter().enumerate() {
        let key = (ctx.chat_id, ctx.index, part_index);
        match part {
            Part::Reasoning(text) => {
                let title = if streaming && part_index == last {
                    "Thinking…"
                } else {
                    "Thought process"
                };
                egui::CollapsingHeader::new(RichText::new(title).color(muted))
                    .id_salt(("reasoning", key))
                    .default_open(false)
                    .show(ui, |ui| {
                        ui.add(egui::Label::new(RichText::new(text).color(muted)).selectable(true));
                    });
            }
            Part::Text(text) => {
                CommonMarkViewer::new()
                    .syntax_theme_dark(CODE_THEME_DARK)
                    .syntax_theme_light(CODE_THEME_LIGHT)
                    .show(ui, cache, text);
            }
            Part::Tool(run) => {
                let shortcuts = first_pending == Some(run.call_id.as_str());
                let patch = changes.patches.get(&run.call_id);
                // Interface tools draw their own cards, unless the call was malformed.
                let card = match run.kind {
                    _ if run.state == ToolState::Invalid => {
                        tool_card(ui, key, run, shortcuts, patch)
                    }
                    ToolKind::Plan => {
                        super::plan::card(ui, run);
                        None
                    }
                    ToolKind::Ask => super::question::card(ui, run),
                    _ => tool_card(ui, key, run, shortcuts, patch),
                };
                if let Some(a) = card {
                    action = Some(a);
                }
            }
            Part::Search(search) => web_search_row(ui, search, streaming),
        }
    }

    // Something is happening that no part shows yet.
    let tool_busy = message.has_open_tools();
    let showing_text = match message.parts.last() {
        Some(Part::Text(_) | Part::Reasoning(_)) => true,
        Some(Part::Search(search)) => !search.done,
        _ => false,
    };
    if let Some(retry) = ctx.reconnecting.filter(|_| streaming) {
        ui.horizontal(|ui| {
            ui.spinner();
            let text = format!("Reconnecting… (attempt {} of {})", retry.attempt, retry.of);
            ui.label(RichText::new(text).color(muted))
                .on_hover_text(&retry.reason);
        });
    } else if streaming && !tool_busy && !showing_text {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new("Thinking…").color(muted));
        });
    }

    match &message.status {
        Status::Failed(error) => {
            egui::Frame::new()
                .fill(ui.visuals().error_fg_color.gamma_multiply(0.12))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
                    if ctx.last && ui.button("Retry").clicked() {
                        action = Some(Action::Regenerate(ctx.index));
                    }
                });
        }
        Status::Stopped => {
            ui.label(RichText::new("Stopped").italics().small().color(muted));
        }
        Status::Incomplete(reason) => {
            ui.label(
                RichText::new(format!("Reply cut short: {reason}"))
                    .italics()
                    .small()
                    .color(muted),
            );
        }
        Status::RoundLimit(rounds) => {
            egui::Frame::new()
                .fill(theme::ACCENT.gamma_multiply(0.10))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.label(format!(
                        "Paused after {rounds} rounds of tool calls in a row, so it doesn't run \
on without you."
                    ));
                    if ctx.last {
                        let button = ui
                            .button("Continue")
                            .on_hover_text(format!("Let it run up to {rounds} more rounds"));
                        if button.clicked() {
                            action = Some(Action::ContinueTurn);
                        }
                    }
                });
        }
        Status::Done if message.parts.is_empty() => {
            ui.label(RichText::new("No reply.").italics().small().color(muted));
        }
        Status::Done | Status::Streaming => {}
    }
    action
}

/// A web search the server ran (or is running) for the reply.
fn web_search_row(ui: &mut egui::Ui, search: &WebSearch, streaming: bool) {
    let muted = theme::muted(ui.visuals());
    let running = streaming && !search.done;
    ui.horizontal_wrapped(|ui| {
        if running {
            ui.spinner();
        }
        let verb = if running {
            "Searching the web"
        } else {
            "Searched the web"
        };
        ui.label(RichText::new(verb).small().strong().color(muted));
        if !search.detail.is_empty() {
            ui.add(
                egui::Label::new(RichText::new(&search.detail).small().color(muted))
                    .selectable(true)
                    .wrap(),
            );
        }
    });
}

/// A command or patch the model wants to run, with its approval buttons or its result.
/// `shortcuts` shows the approval shortcuts on its buttons; `patch` is what
/// was recorded of an applied patch's changes, if anything.
fn tool_card(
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
                };
                ui.label(RichText::new(title).small().strong().color(muted));
                if let Some(dir) = &run.workdir {
                    ui.label(RichText::new(format!("in {dir}")).small().color(muted));
                }
                if runs_in_background(run) {
                    let tty = run.kind == ToolKind::Shell
                        && crate::tools::shell::ShellCall::parse(&run.arguments)
                            .is_ok_and(|call| call.tty);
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
            if is_patch {
                patch_body(ui, key, run);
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
                if super::attachments::tool_image(ui, image) {
                    action = Some(Action::OpenPreview(image.clone()));
                }
            }

            match run.state {
                ToolState::Pending => {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        let label = if is_patch { "Apply" } else { "Run" };
                        let hint = shortcuts.then(workspace::approve_hint);
                        if ui.add(approve_button(ui, label, hint)).clicked() {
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
                            ToolKind::Patch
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

/// A shell call asking to run in the background.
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
                ToolKind::Read | ToolKind::Mcp | ToolKind::Agent | ToolKind::Task | ToolKind::Input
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

/// The files a patch touches and its diff, open while it waits for approval.
fn patch_body(ui: &mut egui::Ui, key: PartKey<'_>, run: &ToolRun) {
    let muted = theme::muted(ui.visuals());
    match patch::parse(&run.command) {
        Ok(hunks) => {
            ui.add(
                egui::Label::new(RichText::new(patch::summary(&hunks)).monospace())
                    .selectable(true)
                    .wrap(),
            );
        }
        // Invalid patches show their error below; the raw text is in the diff.
        Err(_) => {
            ui.label(RichText::new("Malformed patch").small().color(muted));
        }
    }
    egui::CollapsingHeader::new(RichText::new("Diff").small().color(muted))
        .id_salt(("patch-diff", key))
        .open(run.state.eq(&ToolState::Pending).then_some(true))
        .default_open(false)
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(("patch-diff-scroll", key))
                .max_height(320.0)
                // Near the bottom of the chat the space left is small; don't
                // shrink below the content (or this height).
                .min_scrolled_height(320.0)
                .show(ui, |ui| {
                    ui.add(egui::Label::new(diff_layout(ui, &run.command)).selectable(true));
                });
        });
}

/// The patch text colored like a diff: additions green, removals red.
fn diff_layout(ui: &egui::Ui, patch_text: &str) -> LayoutJob {
    let visuals = ui.visuals();
    let font = FontId::monospace(13.0);
    let mut job = LayoutJob::default();
    for line in patch_text.lines() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if matches!(line.trim(), "*** Begin Patch" | "*** End Patch") {
            continue;
        }
        let color = if line.starts_with("***") {
            visuals.strong_text_color()
        } else if line.starts_with('+') {
            SUCCESS
        } else if line.starts_with('-') {
            visuals.error_fg_color
        } else if line.starts_with("@@") {
            theme::ACCENT
        } else {
            theme::muted(visuals)
        };
        let format = TextFormat::simple(font.clone(), color);
        job.append(line, 0.0, format.clone());
        job.append("\n", 0.0, format);
    }
    job
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;
    use crate::attachment::Attachment;

    #[test]
    fn editing_a_skill_message_exposes_the_command_for_removal_or_replacement() {
        let mut c = Conversation::default();
        c.push_user_with(
            "question".into(),
            vec![Attachment {
                name: "review".into(),
                path: None,
                content: crate::attachment::AttachmentContent::Skill("instructions".into()),
            }],
        );
        assert_eq!(Edit::new(0, &c.messages()[0]).text, "/review question");
    }

    #[test]
    fn inline_editor_sends_an_image_without_text_but_not_an_empty_message() {
        for image in [true, false] {
            let mut c = Conversation::default();
            let files = if image {
                vec![Attachment {
                    name: "pasted.png".into(),
                    path: None,
                    content: crate::attachment::AttachmentContent::Image {
                        mime: "image/png".into(),
                        data: "aW1hZ2U=".into(),
                    },
                }]
            } else {
                Vec::new()
            };
            c.push_user_with("".into(), files);
            let edit = Edit::new(0, &c.messages()[0]);
            let mut harness = Harness::builder()
                .with_size(vec2(500.0, 300.0))
                .with_context_setup(theme::apply)
                .build_ui_state(
                    |ui, (c, edit, sent): &mut (Conversation, Edit, Vec<String>)| {
                        let ctx = MessageCtx {
                            chat_id: Some("chat"),
                            index: 0,
                            last: true,
                            busy: false,
                            query: None,
                            matched: false,
                            current: false,
                            reconnecting: None,
                        };
                        if let Some(EditOutcome::Send(text)) =
                            edit_box(ui, edit, &ctx, &c.messages()[0])
                        {
                            sent.push(text);
                        }
                    },
                    (c, edit, Vec::new()),
                );
            harness.run_ok();
            harness.get_by_label("Send").click();
            harness.run_ok();
            assert_eq!(harness.state().2.len(), usize::from(image));
            assert!(harness.state().2.iter().all(String::is_empty));
        }
    }

    /// A reply that paused at the round limit offers Continue while it is the
    /// chat's last message.
    #[test]
    fn a_paused_reply_offers_continue() {
        let paused = || {
            let mut conversation = Conversation::default();
            conversation.push_user("go".into());
            conversation.start_reply();
            conversation.finish_reply(Status::RoundLimit(50));
            conversation
        };
        for last in [true, false] {
            let mut harness = Harness::builder()
                .with_size(vec2(500.0, 300.0))
                .with_context_setup(theme::apply)
                .build_ui_state(
                    move |ui, (conversation, actions): &mut (Conversation, Vec<Action>)| {
                        let ctx = MessageCtx {
                            chat_id: Some("chat"),
                            index: 1,
                            last,
                            busy: false,
                            query: None,
                            matched: false,
                            current: false,
                            reconnecting: None,
                        };
                        let mut cache = CommonMarkCache::default();
                        let message = &conversation.messages()[1];
                        actions.extend(assistant_parts(
                            ui,
                            message,
                            &ctx,
                            &mut cache,
                            &Default::default(),
                        ));
                    },
                    (paused(), Vec::new()),
                );
            harness.run_ok();
            assert!(
                harness
                    .query_by_label_contains("Paused after 50 rounds")
                    .is_some()
            );
            let button = harness.query_by_label("Continue");
            assert_eq!(button.is_some(), last);
            if let Some(button) = button {
                button.click();
                harness.run_ok();
                assert!(matches!(
                    harness.state().1.as_slice(),
                    [Action::ContinueTurn]
                ));
            }
        }
    }
}
