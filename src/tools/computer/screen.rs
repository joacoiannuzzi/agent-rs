//! Capturing the main display for computer use. macOS and Windows use xcap;
//! Linux reads the X11 root window with x11rb, so it needs an X11 session
//! (or XWayland, which only shows X11 windows).

use image::RgbaImage;

/// A screenshot of the main display, at the display's full pixel size.
#[cfg(any(target_os = "macos", windows))]
pub fn capture() -> Result<RgbaImage, String> {
    let monitors = xcap::Monitor::all().map_err(|e| format!("Could not list the displays: {e}"))?;
    let monitor = monitors
        .iter()
        .find(|m| m.is_primary().unwrap_or(false))
        .or(monitors.first())
        .ok_or("No display was found to take a screenshot of.")?;
    monitor.capture_image().map_err(|e| {
        let mut message = format!("Could not take a screenshot: {e}");
        if cfg!(target_os = "macos") {
            message.push_str(
                ". Allow agent-rs in System Settings → Privacy & Security → Screen Recording, \
                 then open it again.",
            );
        }
        message
    })
}

/// A screenshot of the X11 screen (every monitor, as one image).
#[cfg(target_os = "linux")]
pub fn capture() -> Result<RgbaImage, String> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{ConnectionExt, ImageFormat, ImageOrder};

    let failed = |e: &dyn std::fmt::Display| format!("Could not take a screenshot: {e}");
    let (conn, screen_num) = x11rb::connect(None).map_err(|e| {
        format!(
            "Could not take a screenshot: {e}. Computer use needs an X11 session \
             (DISPLAY must be set)."
        )
    })?;
    let setup = conn.setup();
    let screen = setup
        .roots
        .get(screen_num)
        .ok_or("Could not take a screenshot: the X11 screen was not found.")?;
    let (width, height) = (screen.width_in_pixels, screen.height_in_pixels);
    let reply = conn
        .get_image(ImageFormat::Z_PIXMAP, screen.root, 0, 0, width, height, !0)
        .map_err(|e| failed(&e))?
        .reply()
        .map_err(|e| failed(&e))?;
    let bits = setup
        .pixmap_formats
        .iter()
        .find(|f| f.depth == reply.depth)
        .map(|f| f.bits_per_pixel);
    if bits != Some(32) || setup.image_byte_order != ImageOrder::LSB_FIRST {
        return Err(format!(
            "Could not take a screenshot: the X11 screen's pixel format (depth {}) isn't supported.",
            reply.depth
        ));
    }
    bgrx_to_rgba(&reply.data, u32::from(width), u32::from(height))
        .ok_or_else(|| "Could not take a screenshot: the X11 image was cut short.".to_owned())
}

/// Turns 32-bit BGRX pixels, as X11 sends them, into an opaque RGBA image.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn bgrx_to_rgba(data: &[u8], width: u32, height: u32) -> Option<RgbaImage> {
    let len = width as usize * height as usize * 4;
    let pixels = data.get(..len)?;
    let mut rgba = Vec::with_capacity(len);
    for [b, g, r, _] in pixels.as_chunks::<4>().0 {
        rgba.extend_from_slice(&[*r, *g, *b, 255]);
    }
    RgbaImage::from_raw(width, height, rgba)
}

/// Screenshots are unavailable elsewhere.
#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
pub fn capture() -> Result<RgbaImage, String> {
    Err("Computer use can't take screenshots on this system.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_x11_pixels() {
        let data = [1, 2, 3, 0, 10, 20, 30, 99];
        let image = bgrx_to_rgba(&data, 2, 1).unwrap();
        assert_eq!(image.get_pixel(0, 0).0, [3, 2, 1, 255]);
        assert_eq!(image.get_pixel(1, 0).0, [30, 20, 10, 255]);
        assert!(bgrx_to_rgba(&data, 3, 1).is_none());
    }
}
