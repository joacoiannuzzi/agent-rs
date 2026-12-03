//! Attachments: removable chips in the composer, previews (image
//! thumbnails, the first lines of text files) above user messages, and the
//! image a `view_image` call showed the model, on its tool card.

use eframe::egui::{
    self, Align, CornerRadius, FontId, Layout, Margin, RichText, Sense, Vec2, vec2,
};

use super::preview::{self, ImageState};
use crate::app::composer_state::{PendingAttachment, Thumbnail};
use crate::app::theme;
use crate::attachment::{Attachment, AttachmentContent};

/// Thumbnails in the composer are this tall, in points.
const THUMBNAIL_HEIGHT: f32 = 48.0;
/// Image previews in messages fit in this box, in points.
const MESSAGE_IMAGE: Vec2 = vec2(240.0, 180.0);
/// Image previews in messages are decoded at most this many pixels on a side
/// (twice the box, for sharp previews on Retina screens).
const MESSAGE_IMAGE_PIXELS: u32 = 480;
/// Text file previews in messages are this wide, in points.
const TEXT_CARD_WIDTH: f32 = 240.0;
/// Text file previews show this many lines.
const TEXT_CARD_LINES: usize = 4;

/// What a click on a composer chip asks for.
pub enum ChipClick {
    /// Show the attachment in the preview window.
    Open(usize),
    Remove(usize),
}

/// The composer's attachments as a wrapping row of chips.
pub fn composer_chips(
    ui: &mut egui::Ui,
    attachments: &mut [PendingAttachment],
) -> Option<ChipClick> {
    let mut click = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        for (index, pending) in attachments.iter_mut().enumerate() {
            match chip(ui, pending) {
                Some(ChipAction::Open) => click = Some(ChipClick::Open(index)),
                Some(ChipAction::Remove) => click = Some(ChipClick::Remove(index)),
                None => {}
            }
        }
    });
    click
}

enum ChipAction {
    Open,
    Remove,
}

/// One chip; clicking its preview or name opens it, its ✕ removes it.
fn chip(ui: &mut egui::Ui, pending: &mut PendingAttachment) -> Option<ChipAction> {
    let p = theme::palette(ui.visuals());
    let error = ui.visuals().error_fg_color;
    let failed = matches!(pending, PendingAttachment::Failed { .. });
    let stroke = if failed {
        egui::Stroke::new(1.0, error)
    } else {
        theme::border(ui.visuals())
    };
    let mut clicked = None;
    let frame = egui::Frame::new()
        .fill(p.row_hover)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(6, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                match pending {
                    PendingAttachment::Ready {
                        attachment,
                        thumbnail,
                    } => {
                        let preview = if let Some(texture) =
                            thumbnail_texture(ui, &attachment.name, thumbnail)
                        {
                            let size = texture.resolution_vec2();
                            let scale = THUMBNAIL_HEIGHT / size.y.max(1.0);
                            ui.add(
                                egui::Image::new((texture.id(), size * scale))
                                    .corner_radius(CornerRadius::same(4))
                                    .sense(Sense::click()),
                            )
                        } else {
                            ui.add(
                                egui::Label::new(RichText::new(icon(attachment)).color(p.muted))
                                    .selectable(false)
                                    .sense(Sense::click()),
                            )
                        };
                        let name = ui.add(
                            egui::Label::new(RichText::new(&attachment.name).small())
                                .selectable(false)
                                .sense(Sense::click()),
                        );
                        let open = preview.union(name);
                        if open.clicked() {
                            clicked = Some(ChipAction::Open);
                        }
                        open.on_hover_cursor(egui::CursorIcon::PointingHand);
                    }
                    PendingAttachment::Failed { name, .. } => {
                        ui.label(RichText::new(format!("⚠ {name}")).small().color(error));
                    }
                }
                if remove_button(ui).clicked() {
                    clicked = Some(ChipAction::Remove);
                }
            });
        });
    let hover = match pending {
        PendingAttachment::Ready { attachment, .. } => attachment
            .path
            .clone()
            .unwrap_or_else(|| attachment.name.clone()),
        PendingAttachment::Failed { name, error } => format!("{name}: {error}"),
    };
    frame.response.on_hover_text(hover);
    clicked
}

/// The thumbnail's texture, uploading it the first time it is drawn.
fn thumbnail_texture(
    ui: &egui::Ui,
    name: &str,
    thumbnail: &mut Thumbnail,
) -> Option<egui::TextureHandle> {
    if matches!(thumbnail, Thumbnail::Pixels(_))
        && let Thumbnail::Pixels(pixels) = std::mem::replace(thumbnail, Thumbnail::None)
    {
        let texture = ui
            .ctx()
            .load_texture(name, pixels, egui::TextureOptions::LINEAR);
        *thumbnail = Thumbnail::Texture(texture);
    }
    match thumbnail {
        Thumbnail::Texture(texture) => Some(texture.clone()),
        _ => None,
    }
}

/// A small ✕ that turns strong on hover.
fn remove_button(ui: &mut egui::Ui) -> egui::Response {
    let p = theme::palette(ui.visuals());
    let size = 16.0;
    let (rect, response) = ui.allocate_exact_size(vec2(size, size), Sense::click());
    if response.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(4), p.row_selected);
    }
    let color = if response.hovered() {
        p.strong
    } else {
        p.muted
    };
    let s = size * 0.22;
    let c = rect.center();
    let stroke = egui::Stroke::new(1.4, color);
    ui.painter()
        .line_segment([c + vec2(-s, -s), c + vec2(s, s)], stroke);
    ui.painter()
        .line_segment([c + vec2(-s, s), c + vec2(s, -s)], stroke);
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("Remove")
}

fn icon(attachment: &Attachment) -> &'static str {
    if attachment.is_image() {
        "🖼"
    } else {
        "📄"
    }
}

/// Previews of the files attached to a sent message, right-aligned in a
/// wrapping row. Returns the one clicked, to show in the preview window.
pub fn message_previews<'a>(
    ui: &mut egui::Ui,
    attachments: &'a [Attachment],
) -> Option<&'a Attachment> {
    let mut clicked = None;
    ui.with_layout(
        Layout::right_to_left(Align::Min).with_main_wrap(true),
        |ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            // Laid out from the right, so in reverse to read in order.
            for attachment in attachments.iter().rev() {
                let response = match &attachment.content {
                    AttachmentContent::Image { .. } => image_preview(ui, attachment),
                    AttachmentContent::Text(text) => text_card(ui, attachment, text),
                    AttachmentContent::Skill(_) => skill_chip(ui, attachment),
                };
                let hover = attachment.path.as_deref().unwrap_or(&attachment.name);
                let response = response
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(hover);
                if response.clicked() {
                    clicked = Some(attachment);
                }
            }
        },
    );
    clicked
}

/// The image a `view_image` call read, as a thumbnail on its tool card.
/// Returns whether it was clicked, to show it in the preview window.
pub fn tool_image(ui: &mut egui::Ui, image: &Attachment) -> bool {
    let hover = image.path.as_deref().unwrap_or(&image.name);
    image_preview(ui, image)
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(hover)
        .clicked()
}

/// A skill invoked with `/name`: a compact chip; clicking it shows the instructions.
fn skill_chip(ui: &mut egui::Ui, attachment: &Attachment) -> egui::Response {
    let p = theme::palette(ui.visuals());
    egui::Frame::new()
        .fill(p.surface)
        .stroke(theme::border(ui.visuals()))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(10, 5))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.add(
                    egui::Label::new(RichText::new("Skill:").small().color(p.muted))
                        .selectable(false),
                );
                ui.add(
                    egui::Label::new(RichText::new(&attachment.name).small().strong())
                        .selectable(false),
                );
            });
        })
        .response
        .interact(Sense::click())
}

/// The image fitted to `MESSAGE_IMAGE`, or a placeholder while it decodes.
fn image_preview(ui: &mut egui::Ui, attachment: &Attachment) -> egui::Response {
    match preview::image(ui.ctx(), attachment, MESSAGE_IMAGE_PIXELS) {
        ImageState::Ready(texture) => ui.add(
            egui::Image::new((
                texture.id(),
                preview::fit(texture.resolution_vec2(), MESSAGE_IMAGE),
            ))
            .corner_radius(CornerRadius::same(12))
            .sense(Sense::click()),
        ),
        ImageState::Loading => {
            let (rect, response) = ui.allocate_exact_size(vec2(160.0, 120.0), Sense::click());
            let p = theme::palette(ui.visuals());
            ui.painter()
                .rect_filled(rect, CornerRadius::same(12), p.row_hover);
            egui::Spinner::new().paint_at(
                ui,
                egui::Rect::from_center_size(rect.center(), vec2(16.0, 16.0)),
            );
            response
        }
        ImageState::Failed => file_card(ui, attachment, None),
    }
}

/// A text file: its name, line count and first lines.
fn text_card(ui: &mut egui::Ui, attachment: &Attachment, text: &str) -> egui::Response {
    file_card(ui, attachment, Some(text))
}

/// A card with the file's name and, for text, its first lines.
fn file_card(ui: &mut egui::Ui, attachment: &Attachment, text: Option<&str>) -> egui::Response {
    let p = theme::palette(ui.visuals());
    egui::Frame::new()
        .fill(p.surface)
        .stroke(theme::border(ui.visuals()))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(TEXT_CARD_WIDTH);
            // The row of previews lays out right to left; the card reads left to right.
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.add(
                        egui::Label::new(RichText::new(icon(attachment)).color(p.muted))
                            .selectable(false),
                    );
                    ui.add(
                        egui::Label::new(RichText::new(&attachment.name).strong())
                            .selectable(false)
                            .truncate(),
                    );
                });
                let Some(text) = text else {
                    return;
                };
                let lines = text.lines().count();
                let size = if lines == 1 {
                    "1 line".to_owned()
                } else {
                    format!("{lines} lines")
                };
                ui.add(
                    egui::Label::new(RichText::new(size).small().color(p.muted)).selectable(false),
                );
                ui.add_space(4.0);
                for line in text
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .take(TEXT_CARD_LINES)
                {
                    ui.add(
                        egui::Label::new(
                            RichText::new(line)
                                .font(FontId::monospace(12.0))
                                .color(p.muted),
                        )
                        .selectable(false)
                        .truncate(),
                    );
                }
            });
        })
        .response
        .interact(Sense::click())
}
