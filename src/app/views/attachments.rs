//! Attachment chips: removable ones in the composer, plain ones in user messages.

use eframe::egui::{self, CornerRadius, Margin, RichText, Sense, vec2};

use crate::app::composer_state::{PendingAttachment, Thumbnail};
use crate::app::theme;
use crate::attachment::Attachment;

/// Thumbnails in the composer are this tall, in points.
const THUMBNAIL_HEIGHT: f32 = 48.0;

/// The composer's attachments as a wrapping row of chips. Returns the index of
/// the one whose remove button was clicked.
pub fn composer_chips(ui: &mut egui::Ui, attachments: &mut [PendingAttachment]) -> Option<usize> {
    let mut remove = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        for (index, pending) in attachments.iter_mut().enumerate() {
            if chip(ui, pending) {
                remove = Some(index);
            }
        }
    });
    remove
}

/// One chip; returns whether its remove button was clicked.
fn chip(ui: &mut egui::Ui, pending: &mut PendingAttachment) -> bool {
    let p = theme::palette(ui.visuals());
    let error = ui.visuals().error_fg_color;
    let failed = matches!(pending, PendingAttachment::Failed { .. });
    let stroke = if failed {
        egui::Stroke::new(1.0, error)
    } else {
        theme::border(ui.visuals())
    };
    let mut removed = false;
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
                        if let Some(texture) = thumbnail_texture(ui, &attachment.name, thumbnail) {
                            let size = texture.resolution_vec2();
                            let scale = THUMBNAIL_HEIGHT / size.y.max(1.0);
                            ui.add(
                                egui::Image::new((texture.id(), size * scale))
                                    .corner_radius(CornerRadius::same(4)),
                            );
                        } else {
                            ui.label(RichText::new(icon(attachment)).color(p.muted));
                        }
                        ui.label(RichText::new(&attachment.name).small());
                    }
                    PendingAttachment::Failed { name, .. } => {
                        ui.label(RichText::new(format!("⚠ {name}")).small().color(error));
                    }
                }
                removed = remove_button(ui).clicked();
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
    removed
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

/// The text of an attachment chip under a sent message.
pub fn chip_label(attachment: &Attachment) -> String {
    format!("📎 {}", attachment.name)
}

/// The files attached to a sent message, one "📎 name" line each.
pub fn message_chips(ui: &mut egui::Ui, attachments: &[Attachment]) {
    if attachments.is_empty() {
        return;
    }
    let muted = theme::muted(ui.visuals());
    for attachment in attachments {
        let response = ui.label(RichText::new(chip_label(attachment)).color(muted));
        if let Some(path) = &attachment.path {
            response.on_hover_text(path);
        }
    }
}
