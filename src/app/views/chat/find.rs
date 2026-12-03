//! Find in chat: the floating bar, where it is in the matches, and
//! highlighting matches in plain text.

use std::ops::Range;

use eframe::egui::text::{CCursorRange, LayoutJob, TextFormat};
use eframe::egui::widgets::text_edit::TextEditState;
use eframe::egui::{
    self, Align2, Color32, CornerRadius, Id, Key, Margin, Modifiers, Order, Pos2, RichText, Sense,
    TextStyle, Ui, vec2,
};

use super::buttons::{Glyph, glyph_button};
use crate::app::theme::{self, Icon};
use crate::conversation::Conversation;

/// Background behind matched text.
const MATCH_BG: Color32 = Color32::from_rgba_unmultiplied_const(217, 119, 87, 70);

#[derive(Default)]
pub struct Find {
    pub open: bool,
    pub query: String,
    /// Position of the current match in the list of matches.
    current: usize,
    /// The field takes focus, with its text selected, on the next frame.
    focus: bool,
    /// The current match should be scrolled into view.
    pub scroll: bool,
}

impl Find {
    /// Opens the bar (or focuses it again) and shows the current match.
    pub fn open(&mut self) {
        self.open = true;
        self.focus = true;
        self.scroll = true;
    }

    /// Goes back to the first match, e.g. for another chat.
    pub fn reset(&mut self) {
        self.current = 0;
        self.scroll = true;
    }

    /// The query to highlight, while the bar is open with something typed.
    pub fn active_query(&self) -> Option<&str> {
        (self.open && !self.query.trim().is_empty()).then_some(self.query.as_str())
    }

    /// The message index of every match in `conversation`; empty while closed.
    pub fn matches(&self, conversation: &Conversation) -> Vec<usize> {
        match self.active_query() {
            Some(query) => conversation.find(query),
            None => Vec::new(),
        }
    }

    /// The message holding the current match.
    pub fn current_message(&self, matches: &[usize]) -> Option<usize> {
        matches.get(self.position(matches.len())).copied()
    }

    /// The current match, kept in range as matches come and go.
    fn position(&self, total: usize) -> usize {
        self.current.min(total.saturating_sub(1))
    }

    /// Moves to the next match (or the previous one), wrapping around.
    fn step(&mut self, total: usize, forward: bool) {
        if total == 0 {
            return;
        }
        let at = self.position(total);
        self.current = if forward {
            (at + 1) % total
        } else {
            (at + total - 1) % total
        };
        self.scroll = true;
    }
}

/// Space to leave above the first message while the bar is open, so the bar
/// (10 points below the chat's top, about 32 tall) does not cover it.
pub const CLEARANCE: f32 = 52.0;

/// Handles find keys and draws the bar with its top right corner at `anchor`.
/// `total` is the number of matches.
pub fn bar(ui: &Ui, find: &mut Find, total: usize, anchor: Pos2) {
    let input_id = Id::unique("chat-find-input");
    handle_keys(ui, find, total, input_id);
    if !find.open {
        return;
    }
    let p = theme::palette(ui.visuals());
    egui::Area::new(Id::unique("chat-find"))
        .order(Order::Middle)
        .fixed_pos(anchor)
        .pivot(Align2::RIGHT_TOP)
        .show(ui.ctx(), |ui| {
            egui::Frame::new()
                .fill(p.surface)
                .stroke(theme::border(ui.visuals()))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::symmetric(10, 4))
                .shadow(ui.visuals().popup_shadow)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let (icon, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                        theme::paint_icon(ui, Icon::Search, icon.center(), 14.0, p.muted);
                        let edit = ui.add(
                            egui::TextEdit::singleline(&mut find.query)
                                .id(input_id)
                                .frame(egui::Frame::NONE)
                                .desired_width(180.0)
                                .hint_text(RichText::new("Find in chat").color(p.muted)),
                        );
                        if std::mem::take(&mut find.focus) {
                            edit.request_focus();
                            select_all(ui, input_id, &find.query);
                        }
                        if edit.changed() {
                            find.reset();
                        }
                        ui.add_sized(
                            vec2(56.0, 20.0),
                            egui::Label::new(
                                RichText::new(count_label(find, total))
                                    .small()
                                    .color(p.muted),
                            ),
                        );
                        if glyph_button(ui, Glyph::ChevronUp, 24.0, "Previous (Shift+Enter)")
                            .clicked()
                        {
                            find.step(total, false);
                        }
                        if glyph_button(ui, Glyph::ChevronDown, 24.0, "Next (Enter)").clicked() {
                            find.step(total, true);
                        }
                        if glyph_button(ui, Glyph::Close, 24.0, "Close (Esc)").clicked() {
                            find.open = false;
                        }
                    });
                });
        });
}

/// Enter and Shift+Enter (or the arrow keys) move between matches while the
/// field has focus; Escape closes the bar.
fn handle_keys(ui: &Ui, find: &mut Find, total: usize, input_id: Id) {
    if !find.open {
        return;
    }
    let focused = ui.memory(|m| m.has_focus(input_id));
    let nothing_focused = ui.memory(|m| m.focused().is_none());
    ui.input_mut(|i| {
        if (focused || nothing_focused) && i.consume_key(Modifiers::NONE, Key::Escape) {
            find.open = false;
            return;
        }
        if !focused {
            return;
        }
        // `consume_key` ignores an extra Shift, so read it first.
        let shift = i.modifiers.shift;
        if i.consume_key(Modifiers::NONE, Key::Enter) {
            find.step(total, !shift);
        }
        if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
            find.step(total, true);
        }
        if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
            find.step(total, false);
        }
    });
}

/// "3/12", "No results", or nothing before anything is typed.
fn count_label(find: &Find, total: usize) -> String {
    match (find.active_query(), total) {
        (None, _) => String::new(),
        (Some(_), 0) => "No results".to_owned(),
        (Some(_), total) => format!("{}/{total}", find.position(total) + 1),
    }
}

fn select_all(ui: &Ui, id: Id, text: &str) {
    let mut state = TextEditState::load(ui.ctx(), id).unwrap_or_default();
    state
        .cursor
        .set_char_range(Some(CCursorRange::select_all_str(text)));
    state.store(ui.ctx(), id);
}

/// Byte ranges where `query` appears in `text`, ignoring case. Empty when
/// lowercasing changes the text's length, since offsets wouldn't line up.
pub fn match_ranges(text: &str, query: &str) -> Vec<Range<usize>> {
    let needle = query.to_lowercase();
    let haystack = text.to_lowercase();
    if needle.trim().is_empty() || haystack.len() != text.len() {
        return Vec::new();
    }
    haystack
        .match_indices(&needle)
        .map(|(start, found)| start..start + found.len())
        .filter(|r| text.is_char_boundary(r.start) && text.is_char_boundary(r.end))
        .collect()
}

/// `text` in the body style with `ranges` marked.
pub fn highlighted(ui: &Ui, text: &str, ranges: &[Range<usize>]) -> LayoutJob {
    let plain = TextFormat::simple(
        TextStyle::Body.resolve(ui.style()),
        ui.visuals().text_color(),
    );
    let marked = TextFormat {
        background: MATCH_BG,
        ..plain.clone()
    };
    let mut job = LayoutJob::default();
    let mut at = 0;
    for range in ranges {
        job.append(&text[at..range.start], 0.0, plain.clone());
        job.append(&text[range.clone()], 0.0, marked.clone());
        at = range.end;
    }
    job.append(&text[at..], 0.0, plain);
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_ranges_ignoring_case() {
        assert_eq!(match_ranges("Rust and rust", "RUST"), vec![0..4, 9..13]);
        assert_eq!(match_ranges("héllo HÉLLO", "héllo"), vec![0..6, 7..13]);
        assert!(match_ranges("abc", " ").is_empty());
        assert!(match_ranges("abc", "x").is_empty());
    }

    #[test]
    fn steps_through_matches_and_wraps() {
        let mut find = Find {
            open: true,
            query: "x".into(),
            ..Find::default()
        };
        assert_eq!(count_label(&find, 3), "1/3");
        find.step(3, false);
        assert_eq!(count_label(&find, 3), "3/3");
        find.step(3, true);
        assert_eq!(count_label(&find, 3), "1/3");
        find.step(3, true);
        assert_eq!(find.current_message(&[4, 7, 7]), Some(7));
        // Fewer matches than the position: the last one is current.
        assert_eq!(find.current_message(&[4]), Some(4));
        assert_eq!(count_label(&find, 0), "No results");
        find.query.clear();
        assert_eq!(count_label(&find, 0), "");
        assert!(find.current_message(&[]).is_none());
    }
}
