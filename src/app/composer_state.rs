//! Composer state beyond the text: prompt history, attachments, and the
//! keys and file picker that drive them.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Key, Modifiers};

use super::AgentApp;
use super::state::Composer;
use super::views::composer;
use crate::attachment::{self, Attachment};
use crate::conversation::{Message, Role};

/// Thumbnails are at most this many pixels on a side.
const THUMBNAIL_PIXELS: u32 = 128;

/// Walks back through the prompts sent in the current chat with Up and Down.
#[derive(Default)]
pub struct PromptHistory {
    /// The prompt shown, counting from the newest; `None` while editing the draft.
    index: Option<usize>,
    /// What was in the composer before arrowing into history.
    draft: String,
}

impl PromptHistory {
    /// Back to editing the draft, e.g. after sending or switching chats.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// The next older prompt, saving `current` as the draft when leaving it.
    /// `None` when there is nothing older.
    pub fn older(&mut self, prompts: &[String], current: &str) -> Option<String> {
        let next = self.index.map_or(0, |i| i + 1);
        let prompt = prompts.get(next)?;
        if self.index.is_none() {
            self.draft = current.to_owned();
        }
        self.index = Some(next);
        Some(prompt.clone())
    }

    /// The next newer prompt, or the draft once past the newest. `None` when
    /// already on the draft.
    pub fn newer(&mut self, prompts: &[String]) -> Option<String> {
        match self.index? {
            0 => {
                self.index = None;
                Some(std::mem::take(&mut self.draft))
            }
            i => {
                self.index = Some(i - 1);
                prompts.get(i - 1).cloned()
            }
        }
    }
}

/// The user's prompts in `messages`, newest first, without blanks or repeats in a row.
pub fn prompts(messages: &[Message]) -> Vec<String> {
    let mut prompts: Vec<String> = Vec::new();
    for message in messages
        .iter()
        .rev()
        .filter(|m| m.role == Role::User && !m.notice)
    {
        let text = message.text();
        if !text.trim().is_empty() && prompts.last() != Some(&text) {
            prompts.push(text);
        }
    }
    prompts
}

/// Whether the cursor (a char index) is on the first and on the last line of
/// `text`. Uses the laid-out `galley` when it matches the text, so wrapped
/// lines count; otherwise only newlines do.
pub fn cursor_edges(text: &str, cursor: usize, galley: Option<&egui::Galley>) -> (bool, bool) {
    if let Some(galley) = galley.filter(|g| g.text() == text) {
        let row = galley
            .layout_from_cursor(egui::text::CCursor::new(cursor))
            .row;
        return (row == 0, row + 1 >= galley.rows.len());
    }
    let first = !text.chars().take(cursor).any(|c| c == '\n');
    let last = !text.chars().skip(cursor).any(|c| c == '\n');
    (first, last)
}

/// An attachment waiting in the composer, or a file that couldn't be attached.
pub enum PendingAttachment {
    Ready {
        attachment: Attachment,
        thumbnail: Thumbnail,
    },
    Failed {
        name: String,
        error: String,
    },
}

/// An image attachment's preview: decoded when attached, uploaded when first drawn.
pub enum Thumbnail {
    None,
    Pixels(egui::ColorImage),
    Texture(egui::TextureHandle),
}

impl PendingAttachment {
    /// The attachment, unless it failed to load.
    pub fn attachment(&self) -> Option<&Attachment> {
        match self {
            Self::Ready { attachment, .. } => Some(attachment),
            Self::Failed { .. } => None,
        }
    }

    fn new(name: String, result: Result<Attachment, String>) -> Self {
        match result {
            Ok(attachment) => {
                let thumbnail = attachment
                    .image_bytes()
                    .and_then(|bytes| thumbnail(&bytes))
                    .map_or(Thumbnail::None, Thumbnail::Pixels);
                Self::Ready {
                    attachment,
                    thumbnail,
                }
            }
            Err(error) => Self::Failed { name, error },
        }
    }
}

/// A small preview of encoded image bytes, if they decode.
fn thumbnail(bytes: &[u8]) -> Option<egui::ColorImage> {
    super::views::preview::decode_image(bytes, THUMBNAIL_PIXELS)
}

impl Composer {
    /// Returns a rejected send without rereading files or replacing a newer draft.
    pub fn restore_submission(&mut self, text: String, files: Vec<Attachment>) {
        if self.text.is_empty() {
            self.text = text;
        } else if !text.is_empty() {
            self.text = format!("{text}\n\n{}", self.text);
        }
        let mut restored: Vec<_> = files
            .into_iter()
            .map(|file| PendingAttachment::new(file.name.clone(), Ok(file)))
            .collect();
        restored.append(&mut self.attachments);
        self.attachments = restored;
        self.history.reset();
        self.focus = true;
    }

    /// Attaches a file from disk; a file that can't be attached shows as an error chip.
    pub fn attach_path(&mut self, path: &Path) {
        let path_text = path.display().to_string();
        let already = self.attachments.iter().any(|p| match p {
            PendingAttachment::Ready { attachment, .. } => {
                attachment.path.as_deref() == Some(path_text.as_str())
            }
            PendingAttachment::Failed { .. } => false,
        });
        if !already {
            let name = attachment::file_name(path);
            self.attachments
                .push(PendingAttachment::new(name, attachment::load_file(path)));
        }
    }

    /// Attaches an image pasted from the clipboard, as a PNG.
    pub fn attach_pasted_image(&mut self, image: &egui::ColorImage) {
        let pasted = self
            .attachments
            .iter()
            .filter(|p| matches!(p, PendingAttachment::Ready { attachment, .. } if attachment.path.is_none()))
            .count();
        let name = format!("pasted-image-{}.png", pasted + 1);
        let rgba: Vec<u8> = image
            .pixels()
            .iter()
            .flat_map(|c| c.to_srgba_unmultiplied())
            .collect();
        let result = attachment::from_rgba(
            image.width() as u32,
            image.height() as u32,
            rgba,
            name.clone(),
        );
        self.attachments.push(PendingAttachment::new(name, result));
    }

    /// Whether anything can be sent along with the text.
    pub fn has_attachments(&self) -> bool {
        self.attachments
            .iter()
            .any(|p| matches!(p, PendingAttachment::Ready { .. }))
    }

    /// Empties the composer's attachments, returning the ones that can be sent.
    pub fn take_attachments(&mut self) -> Vec<Attachment> {
        std::mem::take(&mut self.attachments)
            .into_iter()
            .filter_map(|p| match p {
                PendingAttachment::Ready { attachment, .. } => Some(attachment),
                PendingAttachment::Failed { .. } => None,
            })
            .collect()
    }

    /// Shows `text` in the composer with the cursor at its end.
    pub fn replace_text(&mut self, ctx: &egui::Context, text: String) {
        let end = egui::text::CCursor::new(text.chars().count());
        self.text = text;
        let id = composer::input_id();
        let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::one(end)));
        state.store(ctx, id);
    }

    /// Handles Up and Down for prompt history, before the text edit sees them.
    /// Up only acts with the cursor on the first line, Down on the last, so
    /// moving between lines still works.
    pub fn browse_history(&mut self, ui: &egui::Ui, messages: &[Message]) {
        let id = composer::input_id();
        if !ui.memory(|m| m.has_focus(id)) {
            return;
        }
        let (up, down) = ui.input(|i| {
            let plain = i.modifiers.is_none();
            (
                plain && i.key_pressed(Key::ArrowUp),
                plain && i.key_pressed(Key::ArrowDown),
            )
        });
        if !up && !down {
            return;
        }
        let cursor = egui::TextEdit::load_state(ui.ctx(), id)
            .and_then(|s| s.cursor.char_range())
            .map_or(self.text.chars().count(), |r| r.primary.index.0);
        let (first, last) = cursor_edges(&self.text, cursor, self.galley.as_deref());
        let prompts = prompts(messages);
        let recalled = if up && (first || self.text.is_empty()) {
            self.history.older(&prompts, &self.text)
        } else if down && last {
            self.history.newer(&prompts)
        } else {
            None
        };
        if let Some(text) = recalled {
            let key = if up { Key::ArrowUp } else { Key::ArrowDown };
            ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
            self.replace_text(ui.ctx(), text);
        }
    }
}

impl AgentApp {
    /// Opens the system file picker and attaches the chosen files.
    pub(super) fn pick_attachments(&mut self) {
        let mut dialog = rfd::FileDialog::new().set_title("Attach files");
        if self.workdir.is_dir() {
            dialog = dialog.set_directory(&self.workdir);
        }
        let paths: Vec<PathBuf> = dialog.pick_files().unwrap_or_default();
        for path in &paths {
            self.composer.attach_path(path);
        }
        self.composer.focus = true;
    }

    /// Esc stops the reply streaming in the open chat, like the Stop button,
    /// unless a dialog or popup is open or another text field has focus
    /// (those use Esc themselves).
    pub(super) fn escape_stops_reply(&self, ctx: &egui::Context) -> bool {
        if !self.is_current_streaming()
            || self.dialog_open()
            || egui::Popup::is_any_open(ctx)
            || super::views::skill_picker::is_open(ctx)
        {
            return false;
        }
        let focused = ctx.memory(|m| m.focused());
        if focused.is_some_and(|id| id != composer::input_id()) {
            return false;
        }
        ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::Conversation;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn history_walks_back_and_restores_the_draft() {
        let prompts = strings(&["third", "second", "first"]);
        let mut history = PromptHistory::default();

        assert_eq!(history.newer(&prompts), None);
        assert_eq!(history.older(&prompts, "draft").as_deref(), Some("third"));
        assert_eq!(history.older(&prompts, "third").as_deref(), Some("second"));
        assert_eq!(history.older(&prompts, "second").as_deref(), Some("first"));
        // Nothing older: stays on the oldest.
        assert_eq!(history.older(&prompts, "first"), None);
        assert_eq!(history.newer(&prompts).as_deref(), Some("second"));
        assert_eq!(history.newer(&prompts).as_deref(), Some("third"));
        assert_eq!(history.newer(&prompts).as_deref(), Some("draft"));
        assert_eq!(history.newer(&prompts), None);

        // Leaving the draft again saves whatever it is now.
        assert_eq!(history.older(&prompts, "new").as_deref(), Some("third"));
        history.reset();
        assert_eq!(history.newer(&prompts), None);
    }

    #[test]
    fn history_with_no_prompts_does_nothing() {
        let mut history = PromptHistory::default();
        assert_eq!(history.older(&[], "draft"), None);
        assert_eq!(history.newer(&[]), None);
    }

    #[test]
    fn prompts_are_newest_first_without_repeats() {
        let mut c = Conversation::default();
        for text in ["a", "b", "b", "  ", "c"] {
            c.push_user(text.into());
            c.start_reply();
            c.streaming_reply().unwrap().push_text("reply");
        }
        assert_eq!(prompts(c.messages()), strings(&["c", "b", "a"]));
    }

    #[test]
    fn cursor_edges_follow_newlines() {
        assert_eq!(cursor_edges("", 0, None), (true, true));
        assert_eq!(cursor_edges("one line", 3, None), (true, true));
        let text = "first\nmiddle\nlast";
        assert_eq!(cursor_edges(text, 2, None), (true, false));
        assert_eq!(cursor_edges(text, 8, None), (false, false));
        assert_eq!(cursor_edges(text, 15, None), (false, true));
        // Right after a newline is the next line.
        assert_eq!(cursor_edges("a\n", 2, None), (false, true));
    }

    #[test]
    fn rejected_submission_restores_saved_attachments_and_preserves_a_newer_draft() {
        let mut composer = Composer {
            text: "send this".into(),
            ..Default::default()
        };
        composer.attach_pasted_image(&egui::ColorImage::filled([2, 2], egui::Color32::RED));
        let text = std::mem::take(&mut composer.text);
        let files = composer.take_attachments();
        let expected = files[0].clone();
        composer.text = "newer draft".into();
        composer.restore_submission(text, files);
        assert_eq!(composer.text, "send this\n\nnewer draft");
        assert_eq!(composer.attachments[0].attachment(), Some(&expected));
        assert!(matches!(
            &composer.attachments[0],
            PendingAttachment::Ready {
                thumbnail: Thumbnail::Pixels(_),
                ..
            }
        ));
        assert!(composer.focus);

        let mut composer = Composer::default();
        composer.restore_submission("text only".into(), Vec::new());
        assert_eq!(composer.text, "text only");
        assert!(composer.attachments.is_empty());
        composer.text.clear();
        composer.restore_submission(String::new(), vec![expected.clone()]);
        assert!(composer.text.is_empty());
        assert_eq!(composer.take_attachments(), vec![expected]);
    }

    #[test]
    fn composer_drops_failed_attachments_when_sending() {
        let mut composer = Composer::default();
        composer.attach_path(Path::new("/definitely/not/here.txt"));
        assert!(matches!(
            composer.attachments[0],
            PendingAttachment::Failed { .. }
        ));
        assert!(!composer.has_attachments());

        composer.attach_pasted_image(&egui::ColorImage::filled([2, 2], egui::Color32::RED));
        assert!(composer.has_attachments());
        assert!(matches!(
            &composer.attachments[1],
            PendingAttachment::Ready {
                attachment,
                thumbnail: Thumbnail::Pixels(_),
            } if attachment.name == "pasted-image-1.png"
        ));
        let sent = composer.take_attachments();
        assert_eq!(sent.len(), 1);
        assert!(sent[0].is_image());
        assert!(composer.attachments.is_empty());
    }
}
