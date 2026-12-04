//! `view_image`: shows the model an image file from disk (a screenshot it
//! took, a generated image, a rendered page). Read-only, so it runs without
//! asking, like the other file tools.
//!
//! The image goes back in the call's `function_call_output`, whose `output`
//! the Responses API accepts as an array of `input_text` and `input_image`
//! parts. It is kept on the tool run (saved with the chat) and added to the
//! output each time the conversation is sent, until a compaction summary
//! replaces the message that holds it.

use std::fs::File;
use std::io::{Cursor, Read};
use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use image::{DynamicImage, GenericImageView, ImageFormat, imageops::FilterType};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::attachment::{self, Attachment, AttachmentContent, MAX_IMAGE_BYTES};
use crate::conversation::Message;

pub const NAME: &str = "view_image";

/// Images are scaled down to at most this many pixels on their longer side.
pub const MAX_SIDE: u32 = 2048;
/// Encoded images over this size are sent as JPEG instead.
const MAX_SEND_BYTES: usize = 6 * 1024 * 1024;
const JPEG_QUALITY: u8 = 85;

pub fn spec() -> Value {
    json!({
        "type": "function",
        "name": NAME,
        "description": "Shows you an image file on the user's computer (PNG, JPEG, GIF or WebP), \
    such as a screenshot you took, an image you generated or a rendered page, so you can look at it. \
    Runs without asking the user. Images larger than 2048 pixels on a side are scaled down.",
        "strict": false,
        "parameters": {
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Image file to view; relative paths start at the default working directory." },
            },
            "required": ["path"],
            "additionalProperties": false,
        },
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
}

/// The path a `view_image` call asks for.
pub fn parse(arguments: &str) -> Result<String, String> {
    let args: Args = serde_json::from_str(arguments)
        .map_err(|e| format!("Invalid arguments for {NAME}: {e}"))?;
    if args.path.trim().is_empty() {
        return Err("Give the image to view in `path`.".into());
    }
    Ok(args.path)
}

/// An image read for the model.
#[derive(Debug, Clone)]
pub struct Viewed {
    /// The image as sent, with the file's name and path.
    pub image: Attachment,
    pub width: u32,
    pub height: u32,
    /// The file's own size, when it was scaled down.
    pub original: Option<(u32, u32)>,
}

impl Viewed {
    /// What the model and the chat are told, beside the image itself.
    pub fn summary(&self) -> String {
        let path = self.image.path.as_deref().unwrap_or(&self.image.name);
        let mut line = format!("Attached image {path}, {}×{} px", self.width, self.height);
        if let Some((w, h)) = self.original {
            line.push_str(&format!(" (scaled down from {w}×{h})"));
        }
        line.push('.');
        line
    }
}

/// Reads the image at `path`, scaling it down to fit `MAX_SIDE` and
/// re-encoding it when the model can't take it as it is. Blocking.
pub fn load(path: &Path) -> Result<Viewed, String> {
    let shown = path.display();
    // Checked before opening: Windows refuses to open a folder as a file.
    let meta = std::fs::metadata(path).map_err(|e| format!("Could not open {shown}: {e}"))?;
    if meta.is_dir() {
        return Err(format!("{shown} is a directory, not an image."));
    }
    let mut file = File::open(path).map_err(|e| format!("Could not open {shown}: {e}"))?;
    let mut header = [0u8; 32];
    let read = file.read(&mut header).unwrap_or(0);
    let format = image::guess_format(&header[..read])
        .ok()
        .filter(|f| {
            matches!(
                f,
                ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::WebP
            )
        })
        .ok_or_else(|| {
            format!("{shown} is not an image {NAME} can show: use a PNG, JPEG, GIF or WebP file.")
        })?;
    if meta.len() > MAX_IMAGE_BYTES {
        return Err(format!(
            "{shown} is too large to view ({} MB; the limit is {} MB).",
            meta.len().div_ceil(1024 * 1024),
            MAX_IMAGE_BYTES / (1024 * 1024)
        ));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("Could not read {shown}: {e}"))?;
    let decoded = image::load_from_memory_with_format(&bytes, format)
        .map_err(|e| format!("Could not read {shown} as an image: {e}"))?;
    let (width, height) = decoded.dimensions();
    let scaled = width.max(height) > MAX_SIDE;
    // GIFs are re-encoded so the model gets a still image, as it expects.
    let as_is = !scaled && format != ImageFormat::Gif && bytes.len() <= MAX_SEND_BYTES;
    let (mime, data, size) = if as_is {
        (mime_of(format), bytes, (width, height))
    } else {
        let image = if scaled {
            decoded.resize(MAX_SIDE, MAX_SIDE, FilterType::Triangle)
        } else {
            decoded
        };
        let size = image.dimensions();
        let (mime, data) = encode(&image, format == ImageFormat::Jpeg)
            .map_err(|e| format!("Could not prepare {shown}: {e}"))?;
        (mime, data, size)
    };
    Ok(Viewed {
        image: Attachment {
            name: attachment::file_name(path),
            path: Some(path.display().to_string()),
            content: AttachmentContent::Image {
                mime: mime.to_owned(),
                data: STANDARD.encode(data),
            },
        },
        width: size.0,
        height: size.1,
        original: scaled.then_some((width, height)),
    })
}

/// PNG (JPEG for photos), or JPEG when the PNG would be too large to send.
fn encode(image: &DynamicImage, photo: bool) -> image::ImageResult<(&'static str, Vec<u8>)> {
    if !photo {
        let mut png = Vec::new();
        image.write_to(&mut Cursor::new(&mut png), ImageFormat::Png)?;
        if png.len() <= MAX_SEND_BYTES {
            return Ok(("image/png", png));
        }
    }
    let mut jpeg = Vec::new();
    let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, JPEG_QUALITY);
    image.to_rgb8().write_with_encoder(encoder)?;
    Ok(("image/jpeg", jpeg))
}

fn mime_of(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Jpeg => "image/jpeg",
        ImageFormat::Gif => "image/gif",
        ImageFormat::WebP => "image/webp",
        _ => "image/png",
    }
}

/// A tool output that carries an image: its text, then the image.
pub fn output_with_image(text: &str, image: &Attachment) -> Value {
    let mut parts = vec![json!({ "type": "input_text", "text": text })];
    if let Some(url) = image.data_url() {
        parts.push(json!({ "type": "input_image", "image_url": url }));
    }
    Value::Array(parts)
}

/// A replayed `function_call_output` item from `message`, with the image its
/// `view_image` call read added to the output. Other items pass through.
pub fn with_tool_image(mut item: Value, message: &Message) -> Value {
    if item["type"] != "function_call_output" {
        return item;
    }
    let call_id = item["call_id"].as_str().unwrap_or_default();
    let image = message
        .tools()
        .find(|run| run.call_id == call_id)
        .and_then(|run| run.image.as_deref());
    if let (Some(image), Some(text)) = (image, item["output"].as_str()) {
        item["output"] = output_with_image(text, image);
    }
    item
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codex::message_input;
    use crate::conversation::{Conversation, Part, ToolKind, ToolRun, ToolState};

    fn temp_dir() -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("agent-rs-image-{}", crate::fs_util::random_hex(8)));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_image(path: &Path, width: u32, height: u32, format: ImageFormat) {
        image::RgbImage::from_pixel(width, height, image::Rgb([200, 30, 30]))
            .save_with_format(path, format)
            .unwrap();
    }

    #[test]
    fn parses_the_path() {
        assert_eq!(parse(r#"{"path":"shot.png"}"#).unwrap(), "shot.png");
        assert!(parse(r#"{"path":"  "}"#).unwrap_err().contains("path"));
        assert!(parse("{}").unwrap_err().starts_with("Invalid arguments"));
        assert!(parse(r#"{"path":"a","x":1}"#).is_err());
    }

    #[test]
    fn relative_paths_start_at_the_chat_folder() {
        use crate::tools::files::FileCall;

        let dir = temp_dir();
        std::fs::create_dir_all(dir.join("shots")).unwrap();
        let file = dir.join("shots").join("a.png");
        write_image(&file, 3, 2, ImageFormat::Png);

        let call = FileCall::parse(NAME, r#"{"path":"shots/a.png"}"#).unwrap();
        assert_eq!(call.describe(), "View image shots/a.png");
        let output = call.run(&dir);
        assert!(output.ok, "{}", output.text);
        let image = output.image.unwrap();
        // Compared as paths: on Windows the folder and `shots/a.png` join
        // with mixed separators.
        assert_eq!(image.path.as_deref().map(Path::new), Some(file.as_path()));

        let absolute = json!({ "path": file.display().to_string() }).to_string();
        let output = FileCall::parse(NAME, &absolute)
            .unwrap()
            .run(Path::new("/no/such/folder"));
        assert!(output.ok && output.image.is_some());

        let missing = FileCall::parse(NAME, r#"{"path":"nope.png"}"#)
            .unwrap()
            .run(&dir);
        assert!(!missing.ok && missing.image.is_none());
        assert!(missing.for_model().starts_with("Error: Could not open"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn small_images_are_sent_as_they_are() {
        let dir = temp_dir();
        let path = dir.join("shot.png");
        write_image(&path, 40, 20, ImageFormat::Png);
        let viewed = load(&path).unwrap();
        assert_eq!(
            (viewed.width, viewed.height, viewed.original),
            (40, 20, None)
        );
        assert_eq!(viewed.image.name, "shot.png");
        assert_eq!(
            viewed.image.image_bytes().unwrap(),
            std::fs::read(&path).unwrap()
        );
        assert!(
            viewed
                .image
                .data_url()
                .unwrap()
                .starts_with("data:image/png;base64,")
        );
        assert_eq!(
            viewed.summary(),
            format!("Attached image {}, 40×20 px.", path.display())
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn large_images_are_scaled_down_and_gifs_become_pngs() {
        let dir = temp_dir();
        let big = dir.join("big.jpg");
        write_image(&big, 4096, 1024, ImageFormat::Jpeg);
        let viewed = load(&big).unwrap();
        assert_eq!((viewed.width, viewed.height), (MAX_SIDE, 512));
        assert_eq!(viewed.original, Some((4096, 1024)));
        assert!(
            viewed
                .image
                .data_url()
                .unwrap()
                .starts_with("data:image/jpeg;")
        );
        assert!(viewed.summary().contains("(scaled down from 4096×1024)"));

        // The extension doesn't matter; the contents do.
        let gif = dir.join("anim.bin");
        write_image(&gif, 10, 10, ImageFormat::Gif);
        let viewed = load(&gif).unwrap();
        assert!(
            viewed
                .image
                .data_url()
                .unwrap()
                .starts_with("data:image/png;")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn explains_what_it_cant_show() {
        let dir = temp_dir();
        let missing = load(&dir.join("nope.png")).unwrap_err();
        assert!(missing.starts_with("Could not open"), "{missing}");
        assert!(load(&dir).unwrap_err().contains("is a directory"));

        let text = dir.join("notes.png");
        std::fs::write(&text, "just text").unwrap();
        assert!(load(&text).unwrap_err().contains("is not an image"));

        let broken = dir.join("broken.png");
        std::fs::write(&broken, b"\x89PNG\r\n\x1a\n garbage").unwrap();
        assert!(load(&broken).unwrap_err().contains("as an image"));

        let huge = dir.join("huge.png");
        std::fs::write(&huge, b"\x89PNG\r\n\x1a\n").unwrap();
        File::options()
            .write(true)
            .open(&huge)
            .unwrap()
            .set_len(MAX_IMAGE_BYTES + 1)
            .unwrap();
        assert!(load(&huge).unwrap_err().contains("too large"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn replayed_outputs_carry_the_image() {
        let image = Attachment {
            name: "shot.png".into(),
            path: Some("/tmp/shot.png".into()),
            content: AttachmentContent::Image {
                mime: "image/png".into(),
                data: "AAAA".into(),
            },
        };
        let mut c = Conversation::default();
        c.push_user("look".into());
        c.start_reply();
        let reply = c.streaming_reply().unwrap();
        reply.parts.push(Part::Tool(ToolRun {
            call_id: "c1".into(),
            name: NAME.into(),
            arguments: r#"{"path":"shot.png"}"#.into(),
            kind: ToolKind::Read,
            custom: false,
            command: "View shot.png".into(),
            workdir: None,
            state: ToolState::Finished,
            output: String::new(),
            exit_code: Some(0),
            result: Some("Attached image /tmp/shot.png, 1×1 px.".into()),
            auto_approved: false,
            auto_check: Default::default(),
            task: None,
            image: Some(Box::new(image)),
        }));
        reply.items = vec![
            json!({"type": "function_call", "call_id": "c1", "name": NAME,
                                  "arguments": "{\"path\":\"shot.png\"}"}),
        ];
        reply.answer_tools();
        // The saved item holds only the text; the image is added when sent.
        assert!(reply.items[1]["output"].is_string());

        let input = message_input(&c.messages()[1]);
        assert_eq!(
            input[1],
            json!({"type": "function_call_output", "call_id": "c1", "output": [
                {"type": "input_text", "text": "Attached image /tmp/shot.png, 1×1 px."},
                {"type": "input_image", "image_url": "data:image/png;base64,AAAA"},
            ]})
        );
        // It survives saving and loading the chat.
        let saved = serde_json::to_string(&c).unwrap();
        let restored: Conversation = serde_json::from_str(&saved).unwrap();
        assert_eq!(message_input(&restored.messages()[1]), input);
    }
}
