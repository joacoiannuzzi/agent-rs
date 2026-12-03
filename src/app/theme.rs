//! Colors, fonts and spacing.

use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, RichText,
    Stroke, TextStyle, Theme, Visuals, vec2,
};

pub const ACCENT: Color32 = Color32::from_rgb(217, 119, 87);

/// Column width for messages and the composer.
pub const CONTENT_WIDTH: f32 = 760.0;

pub fn hero() -> TextStyle {
    TextStyle::Name("hero".into())
}

pub fn apply(ctx: &egui::Context) {
    install_system_font(ctx);

    ctx.all_styles_mut(|style| {
        use FontFamily::{Monospace, Proportional};
        style.text_styles = [
            (TextStyle::Small, FontId::new(12.0, Proportional)),
            (TextStyle::Body, FontId::new(15.0, Proportional)),
            (TextStyle::Button, FontId::new(14.0, Proportional)),
            (TextStyle::Heading, FontId::new(19.0, Proportional)),
            (TextStyle::Monospace, FontId::new(13.5, Monospace)),
            (hero(), FontId::new(30.0, Proportional)),
        ]
        .into();

        let spacing = &mut style.spacing;
        spacing.item_spacing = vec2(8.0, 8.0);
        spacing.button_padding = vec2(12.0, 6.0);
        spacing.interact_size.y = 30.0;
        spacing.menu_margin = Margin::same(8);

        let v = &mut style.visuals;
        for w in [
            &mut v.widgets.noninteractive,
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
            &mut v.widgets.open,
        ] {
            w.corner_radius = CornerRadius::same(8);
        }
        v.window_corner_radius = CornerRadius::same(12);
        v.menu_corner_radius = CornerRadius::same(10);
        v.hyperlink_color = ACCENT;
        v.selection.bg_fill = ACCENT.gamma_multiply(0.4);
        v.selection.stroke = Stroke::new(1.0, ACCENT);
    });

    ctx.style_mut_of(Theme::Dark, |style| {
        let v = &mut style.visuals;
        v.panel_fill = rgb(30, 29, 27);
        v.window_fill = rgb(38, 37, 35);
        v.extreme_bg_color = rgb(40, 39, 36);
        v.faint_bg_color = rgb(36, 35, 33);
        v.widgets.inactive.weak_bg_fill = rgb(46, 45, 42);
        v.widgets.inactive.bg_fill = rgb(46, 45, 42);
        v.widgets.hovered.weak_bg_fill = rgb(58, 56, 52);
        v.widgets.hovered.bg_fill = rgb(58, 56, 52);
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, rgb(56, 54, 50));
    });

    ctx.style_mut_of(Theme::Light, |style| {
        let v = &mut style.visuals;
        v.panel_fill = rgb(250, 249, 245);
        v.window_fill = rgb(255, 255, 255);
        v.extreme_bg_color = rgb(255, 255, 255);
        v.faint_bg_color = rgb(243, 241, 234);
        v.widgets.inactive.weak_bg_fill = rgb(237, 235, 227);
        v.widgets.inactive.bg_fill = rgb(237, 235, 227);
        v.widgets.hovered.weak_bg_fill = rgb(228, 225, 215);
        v.widgets.hovered.bg_fill = rgb(228, 225, 215);
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, rgb(226, 222, 212));
    });
}

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

pub fn user_bubble(v: &Visuals) -> Color32 {
    if v.dark_mode {
        rgb(50, 48, 45)
    } else {
        rgb(238, 235, 225)
    }
}

/// Background of raised surfaces like the composer.
pub fn surface(v: &Visuals) -> Color32 {
    if v.dark_mode {
        rgb(40, 39, 36)
    } else {
        rgb(255, 255, 255)
    }
}

pub fn border(v: &Visuals) -> Stroke {
    v.widgets.noninteractive.bg_stroke
}

pub fn muted(v: &Visuals) -> Color32 {
    v.weak_text_color()
}

/// Filled accent button, for the primary action on a screen.
pub fn primary_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(
        RichText::new(text.to_owned())
            .color(Color32::WHITE)
            .strong(),
    )
    .fill(ACCENT)
    .corner_radius(CornerRadius::same(10))
}

/// Uses the platform UI font when one is found; otherwise egui's default stays.
fn install_system_font(ctx: &egui::Context) {
    const CANDIDATES: &[&str] = &[
        "/System/Library/Fonts/SFNS.ttf",
        "/System/Library/Fonts/Helvetica.ttc",
        "C:\\Windows\\Fonts\\segoeui.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ];
    let Some(bytes) = CANDIDATES.iter().find_map(|path| std::fs::read(path).ok()) else {
        return;
    };
    let mut fonts = FontDefinitions::default();
    fonts
        .font_data
        .insert("system-ui".into(), Arc::new(FontData::from_owned(bytes)));
    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, "system-ui".into());
    ctx.set_fonts(fonts);
}
