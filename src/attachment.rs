//! Files attached to a user message: images go to the model as images, text
//! files are inlined into the message.

use std::io::Cursor;
use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};

/// Text files larger than this are refused rather than inlined.
pub const MAX_TEXT_BYTES: u64 = 200 * 1024;
/// Images larger than this are refused.
pub const MAX_IMAGE_BYTES: u64 = 20 * 1024 * 1024;

/// A file attached to a user message, as saved with the chat.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Attachment {
    /// The file name, shown on chips.
    pub name: String,
    /// Where it was read from; `None` for pasted images.
    #[serde(default)]
    pub path: Option<String>,
    pub content: AttachmentContent,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum AttachmentContent {
    /// Base64-encoded image bytes and their MIME type.
    Image { mime: String, data: String },
    /// A text file's contents.
    Text(String),
    /// A skill the user invoked with `/name`: its instructions and files, as
    /// `load_skill` returns them. `name` is the skill's name, `path` its SKILL.md.
    Skill(String),
}

impl Attachment {
    pub fn is_image(&self) -> bool {
        matches!(self.content, AttachmentContent::Image { .. })
    }

    /// The image as a `data:` URL, for `input_image` parts.
    pub fn data_url(&self) -> Option<String> {
        match &self.content {
            AttachmentContent::Image { mime, data } => Some(format!("data:{mime};base64,{data}")),
            AttachmentContent::Text(_) | AttachmentContent::Skill(_) => None,
        }
    }

    /// The image's raw bytes, decoded from base64.
    pub fn image_bytes(&self) -> Option<Vec<u8>> {
        match &self.content {
            AttachmentContent::Image { data, .. } => STANDARD.decode(data).ok(),
            AttachmentContent::Text(_) | AttachmentContent::Skill(_) => None,
        }
    }

    /// The file inlined as a fenced block under its path, or a skill's
    /// instructions in a labeled block, for the message text.
    pub fn inline_text(&self) -> Option<String> {
        let text = match &self.content {
            AttachmentContent::Text(text) => text,
            AttachmentContent::Skill(loaded) => {
                return Some(crate::skills::prompt::inline(&self.name, loaded));
            }
            AttachmentContent::Image { .. } => return None,
        };
        let label = self.path.as_deref().unwrap_or(&self.name);
        let fence = "`".repeat(longest_backtick_run(text).max(2) + 1);
        let newline = if text.ends_with('\n') { "" } else { "\n" };
        Some(format!("File: {label}\n{fence}\n{text}{newline}{fence}"))
    }
}

/// Reads a file from disk into an attachment, or says why it can't be attached.
pub fn load_file(path: &Path) -> Result<Attachment, String> {
    let name = file_name(path);
    let meta = std::fs::metadata(path).map_err(|e| format!("can't read it: {e}"))?;
    if meta.is_dir() {
        return Err("folders can't be attached".into());
    }
    let mime = image_mime(path);
    let limit = if mime.is_some() {
        MAX_IMAGE_BYTES
    } else {
        MAX_TEXT_BYTES
    };
    if meta.len() > limit {
        return Err(format!("too large (over {})", format_size(limit)));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("can't read it: {e}"))?;
    let content = match mime {
        Some(mime) => image_content(mime, &bytes),
        None => text_content(bytes)?,
    };
    Ok(Attachment {
        name,
        path: Some(path.display().to_string()),
        content,
    })
}

/// An image pasted from the clipboard, as RGBA pixels, encoded as PNG.
pub fn from_rgba(
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    name: String,
) -> Result<Attachment, String> {
    let image = image::RgbaImage::from_raw(width, height, rgba)
        .ok_or_else(|| "the pasted image is malformed".to_owned())?;
    let mut png = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|e| format!("can't encode the pasted image: {e}"))?;
    if png.len() as u64 > MAX_IMAGE_BYTES {
        return Err(format!("too large (over {})", format_size(MAX_IMAGE_BYTES)));
    }
    Ok(Attachment {
        name,
        path: None,
        content: image_content("image/png", &png),
    })
}

/// The MIME type of an image file the model accepts, by extension.
pub fn image_mime(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => return None,
    })
}

pub fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

fn image_content(mime: &str, bytes: &[u8]) -> AttachmentContent {
    AttachmentContent::Image {
        mime: mime.to_owned(),
        data: STANDARD.encode(bytes),
    }
}

/// Text if the bytes look like text: valid UTF-8 with no NUL bytes.
fn text_content(bytes: Vec<u8>) -> Result<AttachmentContent, String> {
    if bytes.contains(&0) {
        return Err("binary files can't be attached".into());
    }
    String::from_utf8(bytes)
        .map(AttachmentContent::Text)
        .map_err(|_| "binary files can't be attached".into())
}

fn longest_backtick_run(text: &str) -> usize {
    let (mut longest, mut run) = (0, 0);
    for c in text.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    longest
}

fn format_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{} MB", bytes / (1024 * 1024))
    } else {
        format!("{} KB", bytes / 1024)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("agent-rs-attach-{}", crate::fs_util::random_hex(8)));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn loads_text_and_refuses_binary_and_large_files() {
        let dir = temp_dir();
        let text = dir.join("notes.md");
        std::fs::write(&text, "hello\n").unwrap();
        let attachment = load_file(&text).unwrap();
        assert_eq!(attachment.name, "notes.md");
        assert_eq!(
            attachment.content,
            AttachmentContent::Text("hello\n".into())
        );

        let binary = dir.join("blob.bin");
        std::fs::write(&binary, [0u8, 159, 146, 150]).unwrap();
        assert!(load_file(&binary).unwrap_err().contains("binary"));

        let large = dir.join("big.txt");
        std::fs::write(&large, "a".repeat(MAX_TEXT_BYTES as usize + 1)).unwrap();
        assert!(load_file(&large).unwrap_err().contains("too large"));

        assert!(load_file(&dir).unwrap_err().contains("folders"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn images_become_data_urls() {
        let dir = temp_dir();
        let path = dir.join("Shot.PNG");
        std::fs::write(&path, b"\x89PNG").unwrap();
        let attachment = load_file(&path).unwrap();
        assert!(attachment.is_image());
        assert_eq!(
            attachment.data_url().unwrap(),
            format!("data:image/png;base64,{}", STANDARD.encode(b"\x89PNG"))
        );
        assert_eq!(attachment.image_bytes().unwrap(), b"\x89PNG");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn pasted_pixels_encode_as_png() {
        let attachment = from_rgba(1, 1, vec![255, 0, 0, 255], "pasted.png".into()).unwrap();
        let bytes = attachment.image_bytes().unwrap();
        assert!(bytes.starts_with(b"\x89PNG"));
        assert!(from_rgba(2, 2, vec![0; 4], "bad.png".into()).is_err());
    }

    #[test]
    fn inlined_text_uses_a_fence_longer_than_its_content() {
        let attachment = Attachment {
            name: "a.md".into(),
            path: Some("/tmp/a.md".into()),
            content: AttachmentContent::Text("```rust\nfn main() {}\n```".into()),
        };
        assert_eq!(
            attachment.inline_text().unwrap(),
            "File: /tmp/a.md\n````\n```rust\nfn main() {}\n```\n````"
        );
    }
}
