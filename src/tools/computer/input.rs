//! Moving the mouse and typing for computer use, through enigo. Coordinates
//! here are the display's own (points on macOS), already mapped from the
//! screenshot the model saw.

use enigo::{Axis, Button, Coordinate, Direction, Enigo, Key, Keyboard, Mouse, Settings};

use super::MouseButton;

/// How often, and how many times, a move checks that the pointer arrived.
const POLL_MS: u64 = 10;
const MOVE_POLLS: u32 = 30;
/// How long the pointer rests on its target before anything else happens.
const HOVER_MS: u64 = 80;
/// How many moves a drag takes on its way.
const DRAG_STEPS: i32 = 12;

/// A connection to the system's input, made for one call.
pub struct Input {
    enigo: Enigo,
}

impl Input {
    pub fn open() -> Result<Self, String> {
        let enigo = Enigo::new(&Settings::default()).map_err(|e| {
            let mut message = format!("Could not control the mouse and keyboard: {e}");
            if cfg!(target_os = "macos") {
                message.push_str(
                    ". Allow agent-rs in System Settings → Privacy & Security → Accessibility.",
                );
            }
            message
        })?;
        Ok(Self { enigo })
    }

    /// The main display's size in the units mouse moves take.
    pub fn display_size(&self) -> Result<(i32, i32), String> {
        self.enigo
            .main_display()
            .map_err(|e| format!("Could not read the display size: {e}"))
    }

    /// Moves the pointer to `(x, y)` and waits until the system reports it
    /// there. Clicks land where the system thinks the pointer is, which
    /// trails the move on macOS; the short hover after it lets hover-only
    /// targets (Dock, Stage Manager, menus) react before a click.
    pub fn move_to(&mut self, x: i32, y: i32) -> Result<(), String> {
        self.enigo
            .move_mouse(x, y, Coordinate::Abs)
            .map_err(|e| format!("Could not move the mouse: {e}"))?;
        for _ in 0..MOVE_POLLS {
            if self
                .enigo
                .location()
                .is_ok_and(|(px, py)| (px - x).abs() <= 1 && (py - y).abs() <= 1)
            {
                break;
            }
            pause(POLL_MS);
        }
        pause(HOVER_MS);
        Ok(())
    }

    pub fn click(&mut self, button: MouseButton, count: u32) -> Result<(), String> {
        let button = match button {
            MouseButton::Left => Button::Left,
            MouseButton::Right => Button::Right,
            MouseButton::Middle => Button::Middle,
        };
        for _ in 0..count {
            self.enigo
                .button(button, Direction::Click)
                .map_err(|e| format!("Could not click: {e}"))?;
        }
        Ok(())
    }

    /// Holds the left button from where the mouse is to `(x, y)`, moving in
    /// steps so apps see a drag rather than a jump.
    pub fn drag_to(&mut self, x: i32, y: i32) -> Result<(), String> {
        let fail = |e: enigo::InputError| format!("Could not drag: {e}");
        let start = self
            .enigo
            .location()
            .map_err(|e| format!("Could not read the mouse position: {e}"))?;
        self.enigo
            .button(Button::Left, Direction::Press)
            .map_err(fail)?;
        pause(100);
        let mut moved = Ok(());
        for step in 1..=DRAG_STEPS {
            let along = |from: i32, to: i32| from + (to - from) * step / DRAG_STEPS;
            let point = (along(start.0, x), along(start.1, y));
            moved = if step == DRAG_STEPS {
                self.move_to(point.0, point.1)
            } else {
                self.enigo
                    .move_mouse(point.0, point.1, Coordinate::Abs)
                    .map_err(|e| format!("Could not move the mouse: {e}"))
            };
            if moved.is_err() {
                break;
            }
            pause(POLL_MS);
        }
        pause(100);
        let released = self.enigo.button(Button::Left, Direction::Release);
        moved?;
        released.map_err(fail)
    }

    /// Scrolls by notches: positive `down` scrolls down, positive `right` scrolls right.
    pub fn scroll(&mut self, down: i32, right: i32) -> Result<(), String> {
        let fail = |e: enigo::InputError| format!("Could not scroll: {e}");
        if down != 0 {
            self.enigo.scroll(down, Axis::Vertical).map_err(fail)?;
        }
        if right != 0 {
            self.enigo.scroll(right, Axis::Horizontal).map_err(fail)?;
        }
        Ok(())
    }

    pub fn type_text(&mut self, text: &str) -> Result<(), String> {
        self.enigo
            .text(text)
            .map_err(|e| format!("Could not type: {e}"))
    }

    /// Presses `keys` together, as a shortcut: in order down, then back up.
    pub fn press(&mut self, keys: &[Key]) -> Result<(), String> {
        let mut pressed = Vec::new();
        let mut result = Ok(());
        for key in keys {
            if let Err(e) = self.enigo.key(*key, Direction::Press) {
                result = Err(format!("Could not press the keys: {e}"));
                break;
            }
            pressed.push(*key);
        }
        // Whatever went down comes back up, even after a failure.
        for key in pressed.iter().rev() {
            let released = self.enigo.key(*key, Direction::Release);
            if result.is_ok()
                && let Err(e) = released
            {
                result = Err(format!("Could not release the keys: {e}"));
            }
        }
        result
    }
}

fn pause(ms: u64) {
    std::thread::sleep(std::time::Duration::from_millis(ms));
}

/// The key a name stands for: a single character, or a name such as
/// `enter`, `cmd`, `pagedown` or `f5`, in any case.
pub fn parse_key(name: &str) -> Result<Key, String> {
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return Ok(Key::Unicode(c.to_ascii_lowercase()));
    }
    let lower = name.trim().to_ascii_lowercase();
    let key = match lower.as_str() {
        "enter" | "return" => Key::Return,
        "tab" => Key::Tab,
        "esc" | "escape" => Key::Escape,
        "backspace" => Key::Backspace,
        "delete" | "del" => Key::Delete,
        "space" => Key::Space,
        "up" | "arrowup" => Key::UpArrow,
        "down" | "arrowdown" => Key::DownArrow,
        "left" | "arrowleft" => Key::LeftArrow,
        "right" | "arrowright" => Key::RightArrow,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "cmd" | "command" | "meta" | "super" | "win" | "windows" => Key::Meta,
        "ctrl" | "control" => Key::Control,
        "alt" | "option" | "opt" => Key::Alt,
        "shift" => Key::Shift,
        "f1" => Key::F1,
        "f2" => Key::F2,
        "f3" => Key::F3,
        "f4" => Key::F4,
        "f5" => Key::F5,
        "f6" => Key::F6,
        "f7" => Key::F7,
        "f8" => Key::F8,
        "f9" => Key::F9,
        "f10" => Key::F10,
        "f11" => Key::F11,
        "f12" => Key::F12,
        _ => return Err(format!("Unknown key `{name}`.")),
    };
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_key_names() {
        assert_eq!(parse_key("a").unwrap(), Key::Unicode('a'));
        assert_eq!(parse_key("C").unwrap(), Key::Unicode('c'));
        assert_eq!(parse_key("/").unwrap(), Key::Unicode('/'));
        assert_eq!(parse_key("Enter").unwrap(), Key::Return);
        assert_eq!(parse_key("CMD").unwrap(), Key::Meta);
        assert_eq!(parse_key("option").unwrap(), Key::Alt);
        assert_eq!(parse_key("PageDown").unwrap(), Key::PageDown);
        assert_eq!(parse_key("f11").unwrap(), Key::F11);
        assert!(parse_key("hyper").unwrap_err().contains("hyper"));
    }
}
