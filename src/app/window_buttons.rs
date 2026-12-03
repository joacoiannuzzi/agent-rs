//! macOS: centers the close, minimize and zoom buttons in the app's top bar.
//!
//! The title bar is hidden and the content runs under it, but AppKit still places the
//! buttons for a standard title bar, higher than the middle of our taller bar. winit has
//! no setting for their position, so they are moved through AppKit directly.

use eframe::egui;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSView, NSWindowButton};
use objc2_foundation::NSPoint;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// Centers the window buttons vertically in a bar `bar_height` egui points tall.
///
/// AppKit lays the title bar out again after some window changes (resizing, leaving full
/// screen), so this runs every frame and only touches what moved.
pub fn center(ctx: &egui::Context, frame: &eframe::Frame, bar_height: f32) {
    // In full screen the buttons live in a separate title bar that slides down.
    if ctx.input(|i| i.viewport().fullscreen.unwrap_or(false)) {
        return;
    }
    if MainThreadMarker::new().is_none() {
        return;
    }
    let Ok(handle) = frame.window_handle() else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    // SAFETY: winit's AppKit handle points at the window's content view, which lives as
    // long as the window, and we are on the main thread (checked above).
    let view: &NSView = unsafe { handle.ns_view.cast().as_ref() };
    let Some(window) = view.window() else {
        return;
    };
    let buttons = [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ]
    .map(|kind| window.standardWindowButton(kind));
    let [Some(close), Some(minimize), Some(zoom)] = buttons else {
        return;
    };
    // The buttons sit in a title bar view, inside a container pinned to the window's top.
    // SAFETY: `superview` is unsafe only because the view isn't retained by its child; both
    // are owned by the window, which outlives this call.
    let Some(container) = (unsafe { close.superview().and_then(|v| v.superview()) }) else {
        return;
    };

    // egui points grow with its zoom (Cmd +/-); AppKit's don't.
    let bar_height = f64::from(bar_height * ctx.zoom_factor());
    let mut bar = container.frame();
    let top = window.frame().size.height - bar_height;
    if bar.size.height != bar_height || bar.origin.y != top {
        bar.size.height = bar_height;
        bar.origin.y = top;
        container.setFrame(bar);
    }
    for button in [close, minimize, zoom] {
        let rect = button.frame();
        let origin = NSPoint::new(
            rect.origin.x,
            ((bar_height - rect.size.height) / 2.0).round(),
        );
        if rect.origin != origin {
            button.setFrameOrigin(origin);
        }
    }
}
