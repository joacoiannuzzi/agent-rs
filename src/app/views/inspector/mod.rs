//! The conversation info panel on the right of the chat: what the open
//! conversation is, how full its context is, what runs in the background,
//! and where it works. Each section lives in its own file; the building
//! blocks they share (section headings, icon rows, menus, tiles) are here.
//!
//! The look follows a quiet, flat style: no boxes around sections, a thin
//! line between them, and rows of an icon, a label and a muted value that
//! light up on hover when they do something.

mod activity;
mod context;
mod environment;
mod limits;
mod overview;
#[cfg(test)]
mod ui_tests;

use std::path::Path;

use eframe::egui::{
    self, Align, Color32, CornerRadius, Id, Layout, Rect, Response, RichText, Sense, UiBuilder,
    WidgetText, pos2, vec2,
};

use crate::app::action::Action;
use crate::app::context_analysis::Analysis;
use crate::app::git_info::GitInfo;
use crate::app::theme::{self, Icon};
use crate::app::views::context_meter::ContextMeter;
use crate::chats::Chat;
use crate::codex::{ModelInfo, RateLimits};
use crate::conversation::Conversation;
use crate::mcp::Server;
use crate::permissions::PermissionMode;
use crate::permissions::saved::{Rule, Scope};
use crate::project_docs::DocFile;
use crate::skills::Skill;
use crate::tasks::Task;
use crate::tools::plan::Plan;

/// Height of an icon row.
const ROW_HEIGHT: f32 = 30.0;
/// Where a row's label starts, after its icon.
const LABEL_X: f32 = 32.0;
/// Size of a row's icon.
const ICON_SIZE: f32 = 15.0;
/// Text sizes: row labels, values, and fine print.
const LABEL_SIZE: f32 = 13.5;
const VALUE_SIZE: f32 = 13.0;
const FINE_SIZE: f32 = 12.0;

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
    /// Every model to choose from; empty until the list loads.
    pub models: &'a [ModelInfo],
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
    /// What fills the context, by category; `None` before it's measured.
    pub analysis: Option<&'a Analysis>,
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
    /// AGENTS.md and CLAUDE.md files sent with the system prompt; `None`
    /// while they are turned off in Settings.
    pub project_docs: Option<&'a [DocFile]>,
    /// The ChatGPT plan's usage limits; `None` until a response reports them.
    pub limits: Option<&'a RateLimits>,
    /// Saved "always allow" rules that apply in `workdir`.
    pub saved_rules: Vec<(Scope, &'a Rule)>,
}

pub fn show(ui: &mut egui::Ui, props: &InspectorProps<'_>) -> Vec<Action> {
    let mut actions = Vec::new();
    egui::ScrollArea::vertical()
        .id_salt("inspector-scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // Room for the scroll bar, which floats over the content.
            ui.set_width((ui.available_width() - 10.0).max(0.0));
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.add_space(4.0);
            overview::session(ui, props, &mut actions);
            context::show(ui, props, &mut actions);
            activity::tasks(ui, props, &mut actions);
            activity::plan(ui, props);
            environment::workspace(ui, props, &mut actions);
            overview::activity(ui, props, &mut actions);
            environment::connectors(ui, props.mcp_servers, &mut actions);
            environment::skills(ui, &props.skills);
            environment::always_allowed(ui, props, &mut actions);
            ui.add_space(16.0);
        });
    actions
}

// ---------------------------------------------------------------------------
// Sections

/// A section: a heading with an optional muted `summary` on its right, then
/// `add_contents`. A thin line separates it from the section above. Clicking
/// the heading folds it away; it remembers.
pub(super) fn section(
    ui: &mut egui::Ui,
    title: &str,
    summary: Option<&str>,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    section_with_action(ui, title, summary, None, add_contents);
}

/// [`section`] with a small text button on the heading's right, such as
/// "Manage" or "Clear". Returns whether it was clicked.
pub(super) fn section_with_action(
    ui: &mut egui::Ui,
    title: &str,
    summary: Option<&str>,
    action: Option<(&str, &str)>,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> bool {
    let id = Id::unique(("inspector-section", title));
    let mut open = ui.data_mut(|d| *d.get_persisted_mut_or(id, true));
    let p = theme::palette(ui.visuals());

    // A line above every section but the first.
    let first = ui.cursor().top() <= ui.max_rect().top() + 8.0;
    if !first {
        ui.add_space(10.0);
        let y = ui.cursor().top();
        let x = ui.max_rect().x_range();
        ui.painter().hline(
            (x.min + 8.0)..=(x.max - 4.0),
            y,
            egui::Stroke::new(1.0, p.divider),
        );
        ui.add_space(10.0);
    }

    let width = ui.available_width();
    let (rect, header) = ui.allocate_exact_size(vec2(width, 26.0), Sense::click());
    header.widget_info(|| {
        let mut info =
            egui::WidgetInfo::selected(egui::Role::Button, true, open, format!("{title} section"));
        info.current_text_value = summary.map(str::to_owned);
        info
    });
    let header = header.on_hover_cursor(egui::CursorIcon::PointingHand);
    if header.clicked() {
        open = !open;
        ui.data_mut(|d| d.insert_persisted(id, open));
    }

    // The action button first, so the summary can stop short of it.
    let mut right = rect.right() - 4.0;
    let mut action_clicked = false;
    if let Some((label, hover)) = action {
        let galley = text_galley(ui, RichText::new(label).size(FINE_SIZE), f32::INFINITY);
        let button = Rect::from_min_max(
            pos2(right - galley.size().x - 12.0, rect.top() + 2.0),
            pos2(right, rect.bottom() - 2.0),
        );
        let response = ui
            .interact(button, id.with("action"), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(hover);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
        let color = if response.hovered() {
            ui.painter()
                .rect_filled(button, CornerRadius::same(6), p.row_hover);
            p.strong
        } else {
            p.muted
        };
        let pos = button.center() - galley.size() / 2.0;
        ui.painter().galley(pos, galley, color);
        action_clicked = response.clicked();
        right = button.left() - 6.0;
    }

    let title_galley = text_galley(ui, RichText::new(title).size(LABEL_SIZE), width * 0.6);
    let title_pos = pos2(
        rect.left() + 8.0,
        rect.center().y - title_galley.size().y / 2.0,
    );
    let title_right = title_pos.x + title_galley.size().x;
    ui.painter().galley(title_pos, title_galley, p.strong);

    // A chevron after the title: always when folded, on hover when open.
    if !open || header.hovered() {
        let icon = if open {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        };
        theme::paint_icon(
            ui,
            icon,
            pos2(title_right + 10.0, rect.center().y),
            11.0,
            p.muted,
        );
    }

    if let Some(summary) = summary {
        let max = (right - title_right - 28.0).max(0.0);
        let galley = text_galley(ui, RichText::new(summary).size(FINE_SIZE), max);
        let pos = pos2(
            right - galley.size().x,
            rect.center().y - galley.size().y / 2.0,
        );
        ui.painter().galley(pos, galley, p.muted);
    }

    if open {
        ui.add_space(4.0);
        add_contents(ui);
    }
    action_clicked
}

// ---------------------------------------------------------------------------
// Rows

/// What sits on a row's left: an icon or a colored dot.
#[derive(Clone, Copy)]
pub(super) enum Lead {
    Icon(Icon),
    /// An icon in a color of its own.
    Tinted(Icon, Color32),
    Dot(Color32),
}

/// A row: `lead`, a `label`, and a muted `value` on the right, each cut
/// short to fit. With `Sense::click()` it highlights on hover.
pub(super) fn item(
    ui: &mut egui::Ui,
    lead: Lead,
    label: impl Into<WidgetText>,
    value: Option<RichText>,
    sense: Sense,
) -> Response {
    item_impl(ui, lead, label.into(), value, sense, false)
}

/// A row that opens a menu when clicked, marked with a small chevron.
pub(super) fn menu_row(
    ui: &mut egui::Ui,
    lead: Lead,
    label: impl Into<WidgetText>,
    value: Option<RichText>,
    hover: &str,
    add_menu: impl FnOnce(&mut egui::Ui),
) -> Response {
    let response = item_impl(ui, lead, label.into(), value, Sense::click(), true);
    let response = if hover.is_empty() {
        response
    } else {
        response.on_hover_text(hover)
    };
    theme::popup_above(
        &response,
        egui::Popup::menu(&response).align(egui::RectAlign::BOTTOM_END),
        |ui| {
            ui.set_min_width(200.0);
            add_menu(ui);
        },
    );
    response
}

fn item_impl(
    ui: &mut egui::Ui,
    lead: Lead,
    label: WidgetText,
    value: Option<RichText>,
    sense: Sense,
    chevron: bool,
) -> Response {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, ROW_HEIGHT), sense);
    let interactive = sense.senses_click();
    describe(
        &response,
        interactive,
        label.text(),
        value.as_ref().map(RichText::text),
    );
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let p = theme::palette(ui.visuals());
    let open =
        chevron && egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&response));
    if interactive && (response.hovered() || open) {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(7), p.row_hover);
    }
    paint_lead(ui, lead, rect);

    let mut right = rect.right() - 8.0;
    if chevron {
        theme::paint_icon(
            ui,
            Icon::ChevronDown,
            pos2(right - 5.0, rect.center().y),
            12.0,
            p.muted,
        );
        right -= 16.0;
    }
    let label_left = label_left(rect, lead);
    let available = (right - label_left).max(0.0);
    if let Some(value) = value {
        let value = value.size(VALUE_SIZE);
        let galley = text_galley(ui, value, (available * 0.62).max(40.0));
        let pos = pos2(
            right - galley.size().x,
            rect.center().y - galley.size().y / 2.0,
        );
        right = pos.x - 10.0;
        ui.painter().galley(pos, galley, p.muted);
    }
    let label = sized(label);
    let galley = text_galley(ui, label, (right - label_left).max(0.0));
    let pos = pos2(label_left, rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(pos, galley, p.text);
    if interactive {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    }
}

/// A row with `lead` and `label` on the left and widgets of its own on the
/// right (buttons, a status), laid out right to left. With `Sense::click()`
/// the whole row highlights on hover; the widgets keep their own clicks.
pub(super) fn item_with(
    ui: &mut egui::Ui,
    lead: Lead,
    label: impl Into<WidgetText>,
    sense: Sense,
    add_right: impl FnOnce(&mut egui::Ui),
) -> Response {
    let width = ui.available_width();
    // Reserved now so the hover fill lands under the row's widgets.
    let background = ui.painter().add(egui::Shape::Noop);
    let (rect, response) = ui.allocate_exact_size(vec2(width, ROW_HEIGHT), sense);
    let label = label.into();
    describe(&response, sense.senses_click(), label.text(), None);
    let p = theme::palette(ui.visuals());
    let inner = Rect::from_min_max(
        pos2(rect.left() + 8.0, rect.top()),
        pos2(rect.right() - 6.0, rect.bottom()),
    );
    let mut right_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::right_to_left(Align::Center)),
    );
    right_ui.spacing_mut().item_spacing.x = 8.0;
    add_right(&mut right_ui);
    let used = right_ui.min_rect().width();
    let interactive = sense.senses_click();
    // Stays lit while a menu it opened is showing.
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&response));
    if interactive && (response.hovered() || open) {
        ui.painter().set(
            background,
            egui::epaint::RectShape::filled(rect, CornerRadius::same(7), p.row_hover),
        );
    }
    paint_lead(ui, lead, rect);
    let label_left = label_left(rect, lead);
    let right = inner.right() - used - 10.0;
    let label = sized(label);
    let galley = text_galley(ui, label, (right - label_left).max(0.0));
    let pos = pos2(label_left, rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(pos, galley, p.text);
    if interactive {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    }
}

/// Tells assistive tech (and UI tests) what a painted row is: its label,
/// with its value as the current text, as a button when it does something.
fn describe(response: &Response, clickable: bool, label: &str, value: Option<&str>) {
    let role = if clickable {
        egui::Role::Button
    } else {
        // Not `Label`: egui would put the label in the value slot, where the
        // row's value then replaces it.
        egui::Role::ListItem
    };
    let label = label.to_owned();
    let value = value.map(str::to_owned);
    response.widget_info(move || {
        let mut info = egui::WidgetInfo::labeled(role, true, &label);
        info.current_text_value = value.clone();
        info
    });
}

/// A row label at the row text size.
fn sized(label: WidgetText) -> WidgetText {
    match label {
        WidgetText::Text(text) => RichText::new(text).size(LABEL_SIZE).into(),
        WidgetText::RichText(text) => (*text).clone().size(LABEL_SIZE).into(),
        other => other,
    }
}

fn label_left(rect: Rect, _lead: Lead) -> f32 {
    rect.left() + LABEL_X
}

fn paint_lead(ui: &egui::Ui, lead: Lead, rect: Rect) {
    let p = theme::palette(ui.visuals());
    let center = pos2(rect.left() + 16.0, rect.center().y);
    match lead {
        Lead::Icon(icon) => theme::paint_icon(ui, icon, center, ICON_SIZE, p.muted),
        Lead::Tinted(icon, color) => theme::paint_icon(ui, icon, center, ICON_SIZE, color),
        Lead::Dot(color) => {
            ui.painter().circle_filled(center, 3.5, color);
        }
    }
}

/// A row in a menu that opened from a panel row.
pub(super) fn menu_entry(ui: &mut egui::Ui, icon: Option<Icon>, label: &str) -> bool {
    theme::menu_item(ui, icon, label, false).clicked()
}

/// A muted line of fine print, indented to line up with row labels.
pub(super) fn note(ui: &mut egui::Ui, text: impl Into<RichText>) {
    let p = theme::palette(ui.visuals());
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        ui.add(egui::Label::new(text.into().size(FINE_SIZE).color(p.muted)).wrap());
    });
    ui.add_space(4.0);
}

/// A muted line for an empty section.
pub(super) fn empty(ui: &mut egui::Ui, text: &str) {
    ui.add_space(2.0);
    note(ui, text);
}

/// A small muted sub-heading inside a section.
pub(super) fn subheading(ui: &mut egui::Ui, text: &str) {
    let p = theme::palette(ui.visuals());
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        ui.label(RichText::new(text).size(11.5).color(p.muted));
    });
    ui.add_space(2.0);
}

/// Small tiles side by side, each a big value over a muted caption, with a
/// tooltip. For a few headline numbers.
pub(super) fn tiles(ui: &mut egui::Ui, tiles: &[(&str, String, String)]) {
    if tiles.is_empty() {
        return;
    }
    let p = theme::palette(ui.visuals());
    let gap = 6.0;
    let width = ui.available_width() - 8.0;
    let tile_width = (width - gap * (tiles.len() as f32 - 1.0)) / tiles.len() as f32;
    let fill = if ui.visuals().dark_mode {
        Color32::from_white_alpha(10)
    } else {
        Color32::from_black_alpha(9)
    };
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.add_space(4.0);
        ui.spacing_mut().item_spacing.x = gap;
        for (caption, value, hover) in tiles {
            let label = format!("{caption}: {value}");
            let (rect, response) = ui.allocate_exact_size(vec2(tile_width, 50.0), Sense::hover());
            ui.painter().rect_filled(rect, CornerRadius::same(9), fill);
            let value = text_galley(ui, RichText::new(value).size(16.0), tile_width - 16.0);
            ui.painter()
                .galley(pos2(rect.left() + 10.0, rect.top() + 8.0), value, p.strong);
            let caption = text_galley(ui, RichText::new(*caption).size(11.5), tile_width - 16.0);
            ui.painter().galley(
                pos2(rect.left() + 10.0, rect.bottom() - 8.0 - caption.size().y),
                caption,
                p.muted,
            );
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &label));
            if !hover.is_empty() {
                response.on_hover_text(hover);
            }
        }
    });
    ui.add_space(4.0);
}

/// Rounded tags that wrap onto more lines, every line lined up with the
/// rows' left edge.
pub(super) fn pills(ui: &mut egui::Ui, add_pills: impl FnOnce(&mut egui::Ui)) {
    ui.add_space(2.0);
    egui::Frame::new()
        .inner_margin(egui::Margin {
            left: 6,
            right: 4,
            top: 0,
            bottom: 0,
        })
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
                add_pills(ui);
            });
        });
    ui.add_space(4.0);
}

/// A rounded tag, laid out as one widget so it can wrap to the next line.
pub(super) fn pill(ui: &mut egui::Ui, text: &str) -> Response {
    let p = theme::palette(ui.visuals());
    let galley = text_galley(ui, RichText::new(text).size(12.0), 220.0);
    let size = galley.size() + vec2(16.0, 8.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
    let fill = if response.hovered() {
        p.row_selected
    } else {
        p.row_hover
    };
    ui.painter().rect_filled(rect, CornerRadius::same(7), fill);
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, p.text);
    response
}

/// Lays out `text` on one line, cut short with an ellipsis past `max_width`;
/// uncolored parts take the color it's painted with.
pub(super) fn text_galley(
    ui: &egui::Ui,
    text: impl Into<WidgetText>,
    max_width: f32,
) -> std::sync::Arc<egui::Galley> {
    theme::plain_galley(ui, text, max_width)
}

/// `text` with its first letter upper case.
pub(super) fn title_case(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}
