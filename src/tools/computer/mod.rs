//! `computer`: lets the model see the screen and use the mouse and keyboard.
//! Off unless turned on in Settings. Every call ends with a fresh screenshot
//! of the main display, scaled to fit `MAX_SIDE`, and the coordinates the
//! model sends are in that screenshot's pixels: they are mapped to the
//! display before the mouse moves.
//!
//! Taking a screenshot or waiting runs without asking, like the read-only
//! tools; clicking, typing and the rest follow the permission mode.

mod focus;
mod input;
mod screen;

use std::io::Cursor;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use image::{DynamicImage, imageops::FilterType};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::attachment::{Attachment, AttachmentContent};
use crate::tools::files::FileOutput;

pub const NAME: &str = "computer";

/// Screenshots fit in this many pixels on their longer side.
pub const MAX_SIDE: u32 = 1280;
/// How many of the latest screenshots stay in the conversation; older ones are dropped.
pub const KEEP_SCREENSHOTS: usize = 3;
/// The longest `wait`, in milliseconds.
const MAX_WAIT_MS: u64 = 10_000;
/// How long the screen gets to settle after an action, before the screenshot.
const SETTLE_MS: u64 = 400;
const JPEG_QUALITY: u8 = 80;

/// What the system prompt says about the tool when it is on.
pub const GUIDANCE: &str = "- `computer` lets you see the user's screen and use the mouse and \
keyboard, for tasks in desktop apps that no other tool can do. Start with `screenshot`; every \
call returns a new screenshot, and coordinates are pixels in the latest one. Click the middle \
of what you aim at, check each screenshot before the next step, and prefer keyboard shortcuts \
when they are reliable. Click, type and look through `computer`, never through scripts that \
post input or capture the screen (osascript clicks, CGEvent, xdotool, screencapture): the user \
approves and follows these calls. If a click does nothing, take a screenshot and try another \
way within `computer`, such as a keyboard shortcut. The agent-rs window is on screen too: \
leave it alone. When the user approves an action, agent-rs comes to the front and the app you \
were using is brought back before the action runs (on macOS), but passing panels (Spotlight, open menus, \
popovers) close; to open an app, prefer clicking it in the Dock or Finder. Never enter \
passwords or payment details, and ask the user before anything that sends, buys or deletes.";

pub fn spec() -> Value {
    json!({
        "type": "function",
        "name": NAME,
        "description": "Uses the user's computer: takes a screenshot of the main display, \
    moves and clicks the mouse, drags, scrolls, types text and presses keys. Every call returns a \
    screenshot taken after the action; x and y are pixels in the latest screenshot. Taking a \
    screenshot or waiting runs without asking; other actions may need the user's approval.",
        "strict": false,
        "parameters": {
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["screenshot", "click", "double_click", "move", "drag", "scroll", "type", "key", "wait"],
                    "description": "screenshot: just look. click / double_click: at x, y. move: the pointer to x, y. drag: hold the left button from x, y to to_x, to_y. scroll: at x, y by scroll_x / scroll_y notches. type: the text. key: press keys together (a shortcut). wait: ms milliseconds, then look.",
                },
                "x": { "type": "integer", "description": "Horizontal pixel in the latest screenshot." },
                "y": { "type": "integer", "description": "Vertical pixel in the latest screenshot." },
                "to_x": { "type": "integer", "description": "Where a drag ends, horizontally." },
                "to_y": { "type": "integer", "description": "Where a drag ends, vertically." },
                "button": { "type": "string", "enum": ["left", "right", "middle"], "description": "For click; left when left out." },
                "scroll_x": { "type": "integer", "description": "Notches to scroll right (negative scrolls left)." },
                "scroll_y": { "type": "integer", "description": "Notches to scroll down (negative scrolls up)." },
                "text": { "type": "string", "description": "Text to type." },
                "keys": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Keys pressed together, such as [\"cmd\", \"c\"] or [\"enter\"]: single characters, or enter, tab, esc, backspace, delete, space, up, down, left, right, home, end, pageup, pagedown, f1–f12, cmd, ctrl, alt, shift.",
                },
                "ms": { "type": "integer", "description": "For wait: milliseconds, up to 10000." },
            },
            "required": ["action"],
            "additionalProperties": false,
        },
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    action: String,
    x: Option<i64>,
    y: Option<i64>,
    to_x: Option<i64>,
    to_y: Option<i64>,
    button: Option<String>,
    scroll_x: Option<i64>,
    scroll_y: Option<i64>,
    text: Option<String>,
    keys: Option<Vec<String>>,
    ms: Option<u64>,
}

/// A pixel in the screenshot the model saw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Point {
    pub x: u32,
    pub y: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

/// One `computer` call.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Screenshot,
    Click {
        at: Point,
        button: MouseButton,
        count: u32,
    },
    Move(Point),
    Drag {
        from: Point,
        to: Point,
    },
    Scroll {
        at: Point,
        down: i32,
        right: i32,
    },
    Type(String),
    Key(Vec<String>),
    Wait(u64),
}

impl Action {
    /// Reads a call's arguments, checking that every field the action needs is there.
    pub fn parse(arguments: &str) -> Result<Self, String> {
        let args: Args = serde_json::from_str(arguments)
            .map_err(|e| format!("Invalid arguments for {NAME}: {e}"))?;
        let point = |x: Option<i64>, y: Option<i64>, what: &str| -> Result<Point, String> {
            match (x, y) {
                (Some(x), Some(y)) => Ok(Point {
                    x: u32::try_from(x).map_err(|_| format!("{what} must not be negative."))?,
                    y: u32::try_from(y).map_err(|_| format!("{what} must not be negative."))?,
                }),
                _ => Err(format!("`{}` needs {what}.", args.action)),
            }
        };
        let at = || point(args.x, args.y, "x and y");
        let notches = |n: Option<i64>| n.unwrap_or(0).clamp(-50, 50) as i32;
        let action = match args.action.as_str() {
            "screenshot" => Action::Screenshot,
            "click" | "double_click" => Action::Click {
                at: at()?,
                button: match args.button.as_deref() {
                    None | Some("left") => MouseButton::Left,
                    Some("right") => MouseButton::Right,
                    Some("middle") => MouseButton::Middle,
                    Some(other) => {
                        return Err(format!(
                            "Unknown button `{other}`: use left, right or middle."
                        ));
                    }
                },
                count: if args.action == "double_click" { 2 } else { 1 },
            },
            "move" => Action::Move(at()?),
            "drag" => Action::Drag {
                from: at()?,
                to: point(args.to_x, args.to_y, "to_x and to_y")?,
            },
            "scroll" => {
                let (down, right) = (notches(args.scroll_y), notches(args.scroll_x));
                if down == 0 && right == 0 {
                    return Err("`scroll` needs scroll_x or scroll_y.".into());
                }
                Action::Scroll {
                    at: at()?,
                    down,
                    right,
                }
            }
            "type" => match args.text {
                Some(text) if !text.is_empty() => Action::Type(text),
                _ => return Err("`type` needs the text to type.".into()),
            },
            "key" => {
                let keys = args.keys.unwrap_or_default();
                if keys.is_empty() {
                    return Err("`key` needs the keys to press.".into());
                }
                for key in &keys {
                    input::parse_key(key)?;
                }
                Action::Key(keys)
            }
            "wait" => Action::Wait(args.ms.unwrap_or(1000).min(MAX_WAIT_MS)),
            other => return Err(format!("Unknown action `{other}`.")),
        };
        Ok(action)
    }

    /// Looking or waiting changes nothing, so it runs without approval.
    pub fn only_looks(&self) -> bool {
        matches!(self, Action::Screenshot | Action::Wait(_))
    }

    /// The line shown on the call's card.
    pub fn describe(&self) -> String {
        let at = |p: &Point| format!("({}, {})", p.x, p.y);
        match self {
            Action::Screenshot => "Take a screenshot".into(),
            Action::Click {
                at: p,
                button,
                count,
            } => {
                let what = match (button, count) {
                    (MouseButton::Left, 1) => "Click",
                    (MouseButton::Left, _) => "Double-click",
                    (MouseButton::Right, _) => "Right-click",
                    (MouseButton::Middle, _) => "Middle-click",
                };
                format!("{what} at {}", at(p))
            }
            Action::Move(p) => format!("Move the pointer to {}", at(p)),
            Action::Drag { from, to } => format!("Drag from {} to {}", at(from), at(to)),
            Action::Scroll { at: p, down, right } => {
                let mut parts = Vec::new();
                if *down != 0 {
                    let way = if *down > 0 { "down" } else { "up" };
                    parts.push(format!("{way} {}", down.abs()));
                }
                if *right != 0 {
                    let way = if *right > 0 { "right" } else { "left" };
                    parts.push(format!("{way} {}", right.abs()));
                }
                format!("Scroll {} at {}", parts.join(", "), at(p))
            }
            Action::Type(text) => {
                let shown: String = text.chars().take(80).collect();
                let more = if text.chars().count() > 80 { "…" } else { "" };
                format!("Type “{}{more}”", shown.replace('\n', "⏎"))
            }
            Action::Key(keys) => format!("Press {}", keys.join("+")),
            Action::Wait(ms) => format!("Wait {ms} ms"),
        }
    }

    /// Does the action, then takes a screenshot. Blocking.
    pub fn run(&self) -> FileOutput {
        match self.perform() {
            Ok(output) => output,
            Err(error) => FileOutput::error(error),
        }
    }

    fn perform(&self) -> Result<FileOutput, String> {
        // Looking needs no input access, so it works before Accessibility
        // (macOS) is granted; the screenshot then takes its size from the capture.
        let (shot, settle) = match self {
            Action::Screenshot => (None, 0),
            Action::Wait(ms) => (None, *ms),
            _ => (Some(self.act()?), SETTLE_MS),
        };
        std::thread::sleep(Duration::from_millis(settle));
        let (image, shot) = screenshot(shot)?;
        focus::remember_front();
        let done = match self {
            Action::Screenshot => String::new(),
            other => format!("{}: done. ", other.describe()),
        };
        Ok(FileOutput {
            ok: true,
            text: format!(
                "{done}Screenshot of the screen, {}×{} px; x and y are pixels in it.",
                shot.0, shot.1
            ),
            image: Some(image),
        })
    }

    /// Does a mouse or keyboard action; returns the size of the screenshot
    /// its coordinates are in.
    fn act(&self) -> Result<(u32, u32), String> {
        let mut input = input::Input::open()?;
        let display = input.display_size()?;
        let shot = shot_size(display);
        let to_display = |p: &Point| -> Result<(i32, i32), String> {
            if p.x >= shot.0 || p.y >= shot.1 {
                return Err(format!(
                    "({}, {}) is outside the screenshot, which is {}×{} px.",
                    p.x, p.y, shot.0, shot.1
                ));
            }
            Ok(map_point(*p, shot, display))
        };
        // Approving this call brought agent-rs to the front; give the screen back.
        let own_window_in_front = focus::give_back_focus();
        match self {
            Action::Type(_) if own_window_in_front => {
                return Err(
                    "agent-rs is in front, so the text would go into it. Bring the \
                            app to type in forward first, for example by clicking its window."
                        .into(),
                );
            }
            Action::Screenshot | Action::Wait(_) => {}
            Action::Click { at, button, count } => {
                let (x, y) = to_display(at)?;
                input.move_to(x, y)?;
                input.click(*button, *count)?;
            }
            Action::Move(at) => {
                let (x, y) = to_display(at)?;
                input.move_to(x, y)?;
            }
            Action::Drag { from, to } => {
                let (from, to) = (to_display(from)?, to_display(to)?);
                input.move_to(from.0, from.1)?;
                input.drag_to(to.0, to.1)?;
            }
            Action::Scroll { at, down, right } => {
                let (x, y) = to_display(at)?;
                input.move_to(x, y)?;
                input.scroll(*down, *right)?;
            }
            Action::Type(text) => input.type_text(text)?,
            Action::Key(names) => {
                let keys = names
                    .iter()
                    .map(|k| input::parse_key(k))
                    .collect::<Result<Vec<_>, _>>()?;
                input.press(&keys)?;
            }
        }
        // Dropping the input waits until its events are delivered.
        drop(input);
        Ok(shot)
    }
}

/// The screenshot's size for a display of `display` units: the display's own
/// size, scaled down to fit `MAX_SIDE`.
fn shot_size(display: (i32, i32)) -> (u32, u32) {
    let (w, h) = (display.0.max(1) as u32, display.1.max(1) as u32);
    let longest = w.max(h);
    if longest <= MAX_SIDE {
        return (w, h);
    }
    let scale = |v: u32| ((u64::from(v) * u64::from(MAX_SIDE)) / u64::from(longest)).max(1) as u32;
    (scale(w), scale(h))
}

/// Where a pixel of a `shot`-sized screenshot falls on a `display`-sized display.
fn map_point(p: Point, shot: (u32, u32), display: (i32, i32)) -> (i32, i32) {
    let map = |v: u32, from: u32, to: i32| {
        // The middle of the screenshot pixel, so pixels map evenly.
        let scaled = (f64::from(v) + 0.5) * f64::from(to) / f64::from(from.max(1));
        (scaled as i32).clamp(0, (to - 1).max(0))
    };
    (map(p.x, shot.0, display.0), map(p.y, shot.1, display.1))
}

/// Captures the main display as a JPEG for the model, at `size`, or when
/// that is unknown, at the capture's own size scaled to fit `MAX_SIDE`.
fn screenshot(size: Option<(u32, u32)>) -> Result<(Attachment, (u32, u32)), String> {
    let captured = DynamicImage::ImageRgba8(screen::capture()?);
    let size = size.unwrap_or_else(|| {
        let side = |v: u32| i32::try_from(v).unwrap_or(i32::MAX);
        shot_size((side(captured.width()), side(captured.height())))
    });
    let image = if (captured.width(), captured.height()) == size {
        captured
    } else {
        captured.resize_exact(size.0, size.1, FilterType::Triangle)
    };
    let mut jpeg = Vec::new();
    let encoder =
        image::codecs::jpeg::JpegEncoder::new_with_quality(Cursor::new(&mut jpeg), JPEG_QUALITY);
    image
        .to_rgb8()
        .write_with_encoder(encoder)
        .map_err(|e| format!("Could not encode the screenshot: {e}"))?;
    let attachment = Attachment {
        name: "screenshot.jpg".into(),
        path: None,
        content: AttachmentContent::Image {
            mime: "image/jpeg".into(),
            data: STANDARD.encode(jpeg),
        },
    };
    Ok((attachment, size))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_actions() {
        assert_eq!(
            Action::parse(r#"{"action":"screenshot"}"#).unwrap(),
            Action::Screenshot
        );
        assert_eq!(
            Action::parse(r#"{"action":"double_click","x":10,"y":20}"#).unwrap(),
            Action::Click {
                at: Point { x: 10, y: 20 },
                button: MouseButton::Left,
                count: 2
            }
        );
        assert_eq!(
            Action::parse(r#"{"action":"click","x":1,"y":2,"button":"right"}"#)
                .unwrap()
                .describe(),
            "Right-click at (1, 2)"
        );
        assert_eq!(
            Action::parse(r#"{"action":"drag","x":1,"y":2,"to_x":3,"to_y":4}"#)
                .unwrap()
                .describe(),
            "Drag from (1, 2) to (3, 4)"
        );
        assert_eq!(
            Action::parse(r#"{"action":"scroll","x":5,"y":5,"scroll_y":-3}"#)
                .unwrap()
                .describe(),
            "Scroll up 3 at (5, 5)"
        );
        assert_eq!(
            Action::parse(r#"{"action":"key","keys":["cmd","c"]}"#)
                .unwrap()
                .describe(),
            "Press cmd+c"
        );
        assert_eq!(
            Action::parse(r#"{"action":"type","text":"hi\nthere"}"#)
                .unwrap()
                .describe(),
            "Type “hi⏎there”"
        );
        assert_eq!(
            Action::parse(r#"{"action":"wait","ms":999999}"#).unwrap(),
            Action::Wait(MAX_WAIT_MS)
        );
    }

    #[test]
    fn explains_bad_calls() {
        let err = |args: &str| Action::parse(args).unwrap_err();
        assert!(err(r#"{"action":"click"}"#).contains("x and y"));
        assert!(err(r#"{"action":"click","x":-1,"y":0}"#).contains("negative"));
        assert!(err(r#"{"action":"click","x":1,"y":1,"button":"side"}"#).contains("side"));
        assert!(err(r#"{"action":"drag","x":1,"y":1}"#).contains("to_x"));
        assert!(err(r#"{"action":"scroll","x":1,"y":1}"#).contains("scroll_y"));
        assert!(err(r#"{"action":"type"}"#).contains("text"));
        assert!(err(r#"{"action":"key","keys":["hyper"]}"#).contains("hyper"));
        assert!(err(r#"{"action":"fly"}"#).contains("fly"));
        assert!(err(r#"{"action":"screenshot","z":1}"#).starts_with("Invalid arguments"));
    }

    #[test]
    fn only_looking_needs_no_approval() {
        assert!(Action::Screenshot.only_looks());
        assert!(Action::Wait(10).only_looks());
        assert!(!Action::Type("x".into()).only_looks());
    }

    #[test]
    fn sizes_screenshots_and_maps_points() {
        assert_eq!(shot_size((1280, 800)), (1280, 800));
        assert_eq!(shot_size((2560, 1440)), (1280, 720));
        assert_eq!(shot_size((1512, 982)), (1280, 831));
        assert_eq!(shot_size((0, 0)), (1, 1));

        let shot = (1280, 720);
        let display = (2560, 1440);
        assert_eq!(map_point(Point { x: 0, y: 0 }, shot, display), (1, 1));
        assert_eq!(
            map_point(Point { x: 640, y: 360 }, shot, display),
            (1281, 721)
        );
        assert_eq!(
            map_point(Point { x: 1279, y: 719 }, shot, display),
            (2559, 1439)
        );
        // Same size: pixels map to themselves.
        assert_eq!(
            map_point(Point { x: 10, y: 20 }, (100, 100), (100, 100)),
            (10, 20)
        );
    }
}
