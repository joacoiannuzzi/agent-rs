//! Attachment previews: image textures decoded in the background and cached,
//! and the window that shows one attachment at full size.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use eframe::egui::{
    self, ColorImage, CornerRadius, Id, Margin, RichText, TextureHandle, Vec2, vec2,
};

use crate::app::theme;
use crate::attachment::{Attachment, AttachmentContent};

/// The preview window decodes images at most this many pixels on a side.
const FULL_PIXELS: u32 = 2048;
/// Smaller images are enlarged to this many points on their longer side.
const MIN_PREVIEW_SIDE: f32 = 320.0;

/// An image attachment's texture at some size.
pub enum ImageState {
    Loading,
    Ready(TextureHandle),
    Failed,
}

enum Entry {
    Loading,
    Decoded(ColorImage),
    Texture(TextureHandle),
    Failed,
}

/// Decoded images by attachment and size, shared with the decoding threads.
#[derive(Default)]
struct Cache {
    entries: HashMap<(Id, u32), Entry>,
}

type SharedCache = Arc<Mutex<Cache>>;

fn cache(ctx: &egui::Context) -> SharedCache {
    ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<SharedCache>(Id::unique("attachment-previews"))
            .clone()
    })
}

fn lock(cache: &SharedCache) -> MutexGuard<'_, Cache> {
    cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Identifies an image by its name and a sample of its data, so the same image
/// shares its textures wherever it is shown, without hashing all of it each frame.
fn image_key(attachment: &Attachment) -> Option<Id> {
    let AttachmentContent::Image { data, .. } = &attachment.content else {
        return None;
    };
    // Base64 is ASCII, so any byte offset is a character boundary.
    let sample = |at: usize| &data[at.min(data.len())..(at + 64).min(data.len())];
    Some(Id::unique((
        "attachment-image",
        &attachment.name,
        data.len(),
        sample(0),
        sample(data.len() / 2),
        sample(data.len().saturating_sub(64)),
    )))
}

/// Encoded image bytes decoded and shrunk to at most `max` pixels on a side.
pub fn decode_image(bytes: &[u8], max: u32) -> Option<ColorImage> {
    let image = image::load_from_memory(bytes).ok()?;
    let image = if image.width() > max || image.height() > max {
        image.thumbnail(max, max)
    } else {
        image
    };
    let rgba = image.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Some(ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()))
}

/// The attachment's image at most `max` pixels on a side. The first call
/// starts decoding it on another thread, and the UI repaints once it is done.
pub fn image(ctx: &egui::Context, attachment: &Attachment, max: u32) -> ImageState {
    let Some(id) = image_key(attachment) else {
        return ImageState::Failed;
    };
    let key = (id, max);
    let shared = cache(ctx);
    let mut cache = lock(&shared);
    let entry = cache.entries.entry(key).or_insert_with(|| {
        let shared = shared.clone();
        let ctx = ctx.clone();
        let attachment = attachment.clone();
        std::thread::spawn(move || {
            let decoded = attachment
                .image_bytes()
                .and_then(|bytes| decode_image(&bytes, max));
            let entry = decoded.map_or(Entry::Failed, Entry::Decoded);
            lock(&shared).entries.insert(key, entry);
            ctx.request_repaint();
        });
        Entry::Loading
    });
    if let Entry::Decoded(_) = entry
        && let Entry::Decoded(image) = std::mem::replace(entry, Entry::Loading)
    {
        let name = format!("{}@{max}", attachment.name);
        *entry = Entry::Texture(ctx.load_texture(name, image, egui::TextureOptions::LINEAR));
    }
    match entry {
        Entry::Loading | Entry::Decoded(_) => ImageState::Loading,
        Entry::Texture(texture) => ImageState::Ready(texture.clone()),
        Entry::Failed => ImageState::Failed,
    }
}

/// `size` scaled to fit inside `bounds`, keeping its aspect ratio.
pub fn fit(size: Vec2, bounds: Vec2) -> Vec2 {
    let scale = (bounds.x / size.x.max(1.0)).min(bounds.y / size.y.max(1.0));
    size * scale
}

/// Frees the full-size textures once the preview window closes.
pub fn forget_full_size(ctx: &egui::Context) {
    lock(&cache(ctx))
        .entries
        .retain(|(_, max), _| *max != FULL_PIXELS);
}

/// The window showing `attachment` at full size. Returns whether it should close.
pub fn show(ctx: &egui::Context, attachment: &Attachment) -> bool {
    let style = ctx.style_of(ctx.theme());
    let frame = egui::Frame::window(&style)
        .inner_margin(Margin::same(16))
        .corner_radius(CornerRadius::same(16));
    let screen = ctx.content_rect().size();
    let bounds = vec2(screen.x * 0.85, screen.y * 0.75).max(vec2(200.0, 120.0));
    let mut close = false;
    let response = egui::Modal::new(Id::unique("attachment-preview"))
        .frame(frame)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&attachment.name).strong());
                if let Some(path) = &attachment.path {
                    ui.label(
                        RichText::new(path)
                            .small()
                            .color(theme::muted(ui.visuals())),
                    )
                    .on_hover_text(path);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    close = ui.button("Close").clicked();
                });
            });
            ui.add_space(10.0);
            match &attachment.content {
                AttachmentContent::Image { .. } => image_body(ui, attachment, bounds),
                AttachmentContent::Text(text) | AttachmentContent::Skill(text) => {
                    text_body(ui, text, bounds)
                }
            }
        });
    close || response.should_close()
}

fn image_body(ui: &mut egui::Ui, attachment: &Attachment, bounds: Vec2) {
    match image(ui.ctx(), attachment, FULL_PIXELS) {
        ImageState::Ready(texture) => {
            // Shown at its own size in points when that fits, shrunk when it
            // doesn't, and enlarged when it is tiny.
            let natural = texture.resolution_vec2() / ui.ctx().pixels_per_point();
            let size = if natural.x > bounds.x || natural.y > bounds.y {
                fit(natural, bounds)
            } else if natural.max_elem() < MIN_PREVIEW_SIDE {
                fit(natural, Vec2::splat(MIN_PREVIEW_SIDE).min(bounds))
            } else {
                natural
            };
            ui.add(egui::Image::new((texture.id(), size)).corner_radius(CornerRadius::same(8)));
        }
        ImageState::Loading => {
            ui.allocate_ui(vec2(320.0, 200.0), |ui| {
                ui.centered_and_justified(|ui| ui.spinner());
            });
        }
        ImageState::Failed => {
            ui.label("This image can't be shown.");
        }
    }
}

fn text_body(ui: &mut egui::Ui, text: &str, bounds: Vec2) {
    let width = bounds.x.min(820.0);
    ui.set_width(width);
    egui::ScrollArea::both()
        .max_height(bounds.y)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.add(
                egui::Label::new(RichText::new(text).monospace())
                    .wrap_mode(egui::TextWrapMode::Extend)
                    .selectable(true),
            );
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(width, height, image::Rgba([1, 2, 3, 255]));
        let mut bytes = Vec::new();
        image
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        bytes
    }

    #[test]
    fn decoding_shrinks_large_images_and_keeps_small_ones() {
        let large = decode_image(&png(400, 100), 200).unwrap();
        assert_eq!(large.resolution(), [200, 50]);
        let small = decode_image(&png(30, 20), 200).unwrap();
        assert_eq!(small.resolution(), [30, 20]);
        assert!(decode_image(b"not an image", 200).is_none());
    }

    #[test]
    fn fitting_keeps_the_aspect_ratio() {
        assert_eq!(
            fit(vec2(400.0, 100.0), vec2(200.0, 200.0)),
            vec2(200.0, 50.0)
        );
        assert_eq!(fit(vec2(10.0, 20.0), vec2(100.0, 100.0)), vec2(50.0, 100.0));
    }

    #[test]
    fn image_keys_tell_images_apart() {
        let image = |name: &str, data: &str| Attachment {
            name: name.into(),
            path: None,
            content: AttachmentContent::Image {
                mime: "image/png".into(),
                data: data.into(),
            },
        };
        let a = image_key(&image("a.png", "AAAA")).unwrap();
        assert_eq!(a, image_key(&image("a.png", "AAAA")).unwrap());
        assert_ne!(a, image_key(&image("a.png", "AAAB")).unwrap());
        assert_ne!(a, image_key(&image("b.png", "AAAA")).unwrap());
        let text = Attachment {
            name: "a.txt".into(),
            path: None,
            content: AttachmentContent::Text("hi".into()),
        };
        assert!(image_key(&text).is_none());
    }
}
