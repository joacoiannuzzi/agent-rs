//! Colors, fonts, spacing and small painted icons.

use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Mesh, Pos2,
    Rect, Response, RichText, Sense, Shadow, Stroke, TextStyle, Theme, Ui, Visuals, pos2, vec2,
};

/// Used sparingly: links, the streaming dot and commands waiting on approval.
pub const ACCENT: Color32 = Color32::from_rgb(217, 119, 87);

/// Background of the account avatar.
pub const AVATAR: Color32 = Color32::from_rgb(66, 133, 214);

/// Column width for messages and the composer.
pub const CONTENT_WIDTH: f32 = 760.0;

/// Height of the bar along the top of the sidebar and the main area.
pub const BAR_HEIGHT: f32 = 40.0;

/// Room left of the top bar for the window buttons drawn over the content.
pub const WINDOW_BUTTONS_WIDTH: f32 = if cfg!(target_os = "macos") { 72.0 } else { 0.0 };

/// Lets the window be moved by dragging `rect`, and zoomed by double-clicking it,
/// since the title bar is hidden. Widgets added later on top keep their clicks.
pub fn window_drag_area(ui: &Ui, rect: Rect, id_salt: &str) {
    let response = ui.interact(rect, egui::Id::unique(id_salt), Sense::click_and_drag());
    if response.drag_started() {
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
    } else if response.double_clicked() {
        let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
        ui.ctx()
            .send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
    }
}

/// Colors that egui's `Visuals` have no slot for.
pub struct Palette {
    /// Main area behind the chat.
    pub panel: Color32,
    pub sidebar: Color32,
    pub header: Color32,
    /// Lines between regions.
    pub divider: Color32,
    pub row_hover: Color32,
    pub row_selected: Color32,
    pub user_bubble: Color32,
    /// The composer box and tool cards.
    pub surface: Color32,
    pub surface_border: Color32,
    pub text: Color32,
    pub strong: Color32,
    pub muted: Color32,
}

const DARK: Palette = Palette {
    panel: gray(31),
    sidebar: gray(44),
    header: gray(36),
    divider: gray(58),
    row_hover: gray(54),
    row_selected: gray(64),
    user_bubble: gray(48),
    surface: gray(48),
    surface_border: gray(70),
    text: gray(232),
    strong: gray(250),
    muted: gray(150),
};

const LIGHT: Palette = Palette {
    panel: gray(255),
    sidebar: rgb(246, 246, 245),
    header: gray(252),
    divider: gray(228),
    row_hover: gray(236),
    row_selected: gray(228),
    user_bubble: gray(241),
    surface: gray(255),
    surface_border: gray(214),
    text: gray(34),
    strong: gray(12),
    muted: gray(115),
};

pub fn palette(v: &Visuals) -> &'static Palette {
    if v.dark_mode { &DARK } else { &LIGHT }
}

pub fn hero() -> TextStyle {
    TextStyle::Name("hero".into())
}

pub fn apply(ctx: &egui::Context) {
    install_system_font(ctx);

    ctx.all_styles_mut(|style| {
        use FontFamily::{Monospace, Proportional};
        style.text_styles = [
            (TextStyle::Small, FontId::new(12.5, Proportional)),
            (TextStyle::Body, FontId::new(15.0, Proportional)),
            (TextStyle::Button, FontId::new(14.0, Proportional)),
            (TextStyle::Heading, FontId::new(18.0, Proportional)),
            (TextStyle::Monospace, FontId::new(13.0, Monospace)),
            (hero(), FontId::new(28.0, Proportional)),
        ]
        .into();

        let spacing = &mut style.spacing;
        spacing.item_spacing = vec2(8.0, 8.0);
        spacing.button_padding = vec2(12.0, 6.0);
        spacing.interact_size.y = 30.0;
        spacing.menu_margin = Margin::same(6);
        spacing.window_margin = Margin::same(20);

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
        v.window_corner_radius = CornerRadius::same(14);
        v.menu_corner_radius = CornerRadius::same(10);
        v.hyperlink_color = ACCENT;
        v.indent_has_left_vline = false;
    });

    for (theme, p) in [(Theme::Dark, &DARK), (Theme::Light, &LIGHT)] {
        ctx.style_mut_of(theme, |style| {
            let v = &mut style.visuals;
            v.override_text_color = Some(p.text);
            v.panel_fill = p.panel;
            v.window_fill = if v.dark_mode { gray(40) } else { gray(255) };
            v.window_stroke = Stroke::new(1.0, p.surface_border);
            v.window_shadow = Shadow {
                offset: [0, 8],
                blur: 28,
                spread: 0,
                color: Color32::from_black_alpha(if v.dark_mode { 110 } else { 36 }),
            };
            v.popup_shadow = Shadow {
                offset: [0, 4],
                blur: 16,
                spread: 0,
                color: Color32::from_black_alpha(if v.dark_mode { 90 } else { 28 }),
            };
            v.extreme_bg_color = p.surface;
            v.faint_bg_color = p.sidebar;
            v.weak_text_color = Some(p.muted);
            v.selection.bg_fill = p.row_selected;
            v.selection.stroke = Stroke::new(1.0, p.strong);

            let w = &mut v.widgets;
            w.noninteractive.bg_stroke = Stroke::new(1.0, p.divider);
            w.noninteractive.fg_stroke.color = p.text;
            for (state, fill) in [
                (&mut w.inactive, p.row_hover),
                (&mut w.hovered, p.row_selected),
                (&mut w.active, p.row_selected),
                (&mut w.open, p.row_selected),
            ] {
                state.bg_fill = fill;
                state.weak_bg_fill = fill;
                state.bg_stroke = Stroke::NONE;
                state.fg_stroke.color = p.text;
                state.expansion = 0.0;
            }
            w.hovered.fg_stroke.color = p.strong;
            w.active.fg_stroke.color = p.strong;
        });
    }
}

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

const fn gray(l: u8) -> Color32 {
    Color32::from_rgb(l, l, l)
}

pub fn user_bubble(v: &Visuals) -> Color32 {
    palette(v).user_bubble
}

/// Background of raised surfaces like the composer.
pub fn surface(v: &Visuals) -> Color32 {
    palette(v).surface
}

pub fn border(v: &Visuals) -> Stroke {
    Stroke::new(1.0, palette(v).surface_border)
}

pub fn muted(v: &Visuals) -> Color32 {
    palette(v).muted
}

/// Filled button for the primary action on a screen: the text color inverted.
pub fn primary_button(ui: &Ui, text: &str) -> egui::Button<'static> {
    let p = palette(ui.visuals());
    egui::Button::new(RichText::new(text.to_owned()).color(p.panel).strong())
        .fill(p.strong)
        .corner_radius(CornerRadius::same(10))
}

/// Fades the bottom `height` of `rect` into `color`, so content scrolls away softly.
pub fn bottom_fade(ui: &Ui, rect: Rect, height: f32, color: Color32) {
    let top = rect.bottom() - height;
    let mut mesh = Mesh::default();
    mesh.colored_vertex(pos2(rect.left(), top), Color32::TRANSPARENT);
    mesh.colored_vertex(pos2(rect.right(), top), Color32::TRANSPARENT);
    mesh.colored_vertex(rect.left_bottom(), color);
    mesh.colored_vertex(rect.right_bottom(), color);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
    ui.painter().add(mesh);
}

/// Draws a horizontal line across `ui` in the divider color.
pub fn divider(ui: &Ui, y: f32) {
    let rect = ui.max_rect();
    ui.painter().hline(
        rect.x_range(),
        y,
        Stroke::new(1.0, palette(ui.visuals()).divider),
    );
}

#[derive(Clone, Copy)]
pub enum Icon {
    Sidebar,
    /// A panel on the right, for the conversation info panel.
    Inspector,
    Plus,
    ChevronDown,
    Sun,
    Moon,
    Monitor,
    Check,
    /// Three dots, for a "more options" menu.
    Dots,
    Search,
    Pin,
    Pencil,
    Copy,
    Trash,
    ChevronRight,
    Folder,
    /// A git branch: two commits on a line and one forking off.
    Branch,
    /// A git commit: a dot on a line.
    Commit,
    /// Plus over minus, for uncommitted changes.
    Diff,
    Laptop,
    Terminal,
    /// A speech bubble.
    Chat,
    /// A four-pointed star, for the model.
    Sparkle,
    /// A dial, for reasoning effort.
    Gauge,
    Shield,
    /// A power plug, for MCP servers.
    Plug,
    File,
    /// Three lines with bullets, for a plan.
    List,
    /// A robot head, for sub-agents.
    Bot,
    /// A pulse line, for activity.
    Pulse,
    ChevronLeft,
    /// A filled rounded square, to stop something running.
    Stop,
    /// A diamond inside angle brackets, for background tasks.
    Tasks,
}

/// A square, frameless icon button that shows a rounded fill on hover.
pub fn icon_button(ui: &mut Ui, icon: Icon, size: f32) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(size, size), Sense::click());
    if ui.is_rect_visible(rect) {
        let p = palette(ui.visuals());
        if response.hovered() || response.is_pointer_button_down_on() {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(8), p.row_hover);
        }
        let color = if response.hovered() { p.strong } else { p.text };
        paint_icon(ui, icon, rect.center(), 16.0, color);
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Paints `icon` in a `size` square centered on `c`, as thin strokes.
pub fn paint_icon(ui: &Ui, icon: Icon, c: Pos2, size: f32, color: Color32) {
    let painter = ui.painter();
    let s = size / 2.0;
    let stroke = Stroke::new(1.4, color);
    match icon {
        Icon::Sidebar => {
            let r = Rect::from_center_size(c, vec2(size, size * 0.82));
            painter.rect_stroke(r, CornerRadius::same(3), stroke, egui::StrokeKind::Inside);
            let x = r.left() + r.width() * 0.36;
            painter.vline(x, r.y_range().shrink(1.0), stroke);
        }
        Icon::Inspector => {
            let r = Rect::from_center_size(c, vec2(size, size * 0.82));
            painter.rect_stroke(r, CornerRadius::same(3), stroke, egui::StrokeKind::Inside);
            let x = r.right() - r.width() * 0.36;
            painter.vline(x, r.y_range().shrink(1.0), stroke);
        }
        Icon::Plus => {
            let s = s * 0.85;
            painter.hline((c.x - s)..=(c.x + s), c.y, stroke);
            painter.vline(c.x, (c.y - s)..=(c.y + s), stroke);
        }
        Icon::ChevronDown => {
            let w = s * 0.55;
            let h = s * 0.3;
            painter.line(
                vec![
                    pos2(c.x - w, c.y - h),
                    pos2(c.x, c.y + h),
                    pos2(c.x + w, c.y - h),
                ],
                stroke,
            );
        }
        Icon::Sun => {
            painter.circle_stroke(c, s * 0.38, stroke);
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::FRAC_PI_4;
                let d = vec2(a.cos(), a.sin());
                painter.line_segment([c + d * s * 0.62, c + d * s * 0.9], stroke);
            }
        }
        Icon::Monitor => {
            let screen = Rect::from_center_size(c - vec2(0.0, s * 0.15), vec2(size, size * 0.66));
            painter.rect_stroke(
                screen,
                CornerRadius::same(2),
                stroke,
                egui::StrokeKind::Inside,
            );
            let foot = screen.bottom() + s * 0.35;
            painter.vline(c.x, screen.bottom()..=foot, stroke);
            painter.hline((c.x - s * 0.4)..=(c.x + s * 0.4), foot, stroke);
        }
        Icon::Check => {
            painter.line(
                vec![
                    pos2(c.x - s * 0.6, c.y),
                    pos2(c.x - s * 0.15, c.y + s * 0.45),
                    pos2(c.x + s * 0.65, c.y - s * 0.5),
                ],
                stroke,
            );
        }
        Icon::Dots => {
            for dx in [-0.55, 0.0, 0.55] {
                painter.circle_filled(c + vec2(s * dx, 0.0), 1.4, color);
            }
        }
        Icon::Search => {
            let center = c - vec2(s * 0.15, s * 0.15);
            let r = s * 0.5;
            painter.circle_stroke(center, r, stroke);
            let d = vec2(1.0, 1.0).normalized();
            painter.line_segment([center + d * r, c + d * s * 0.85], stroke);
        }
        Icon::Pin => {
            // A pushpin: head, body, and the needle.
            let top = c.y - s * 0.8;
            painter.hline((c.x - s * 0.35)..=(c.x + s * 0.35), top, stroke);
            painter.line(
                vec![
                    pos2(c.x - s * 0.25, top),
                    pos2(c.x - s * 0.25, c.y - s * 0.1),
                    pos2(c.x - s * 0.55, c.y + s * 0.2),
                    pos2(c.x + s * 0.55, c.y + s * 0.2),
                    pos2(c.x + s * 0.25, c.y - s * 0.1),
                    pos2(c.x + s * 0.25, top),
                ],
                stroke,
            );
            painter.vline(c.x, (c.y + s * 0.2)..=(c.y + s * 0.85), stroke);
        }
        Icon::Pencil => {
            // A pencil lying on the diagonal, tip at the bottom left.
            let u = vec2(1.0, -1.0).normalized();
            let n = vec2(1.0, 1.0).normalized() * s * 0.24;
            let tip = c + vec2(-s * 0.75, s * 0.75);
            let base = tip + u * s * 0.45;
            let end = c + vec2(s * 0.7, -s * 0.7);
            painter.add(egui::Shape::closed_line(
                vec![tip, base + n, end + n, end - n, base - n],
                stroke,
            ));
            painter.line_segment([base + n, base - n], stroke);
        }
        Icon::Copy => {
            let back = Rect::from_min_size(c - vec2(s * 0.75, s * 0.75), vec2(s * 1.0, s * 1.0));
            let front = back.translate(vec2(s * 0.5, s * 0.5));
            painter.rect_stroke(
                back,
                CornerRadius::same(2),
                stroke,
                egui::StrokeKind::Inside,
            );
            painter.rect_filled(front, CornerRadius::same(2), ui.visuals().panel_fill);
            painter.rect_stroke(
                front,
                CornerRadius::same(2),
                stroke,
                egui::StrokeKind::Inside,
            );
        }
        Icon::Trash => {
            let top = c.y - s * 0.55;
            painter.hline((c.x - s * 0.75)..=(c.x + s * 0.75), top, stroke);
            painter.hline((c.x - s * 0.25)..=(c.x + s * 0.25), top - s * 0.25, stroke);
            painter.line(
                vec![
                    pos2(c.x - s * 0.55, top),
                    pos2(c.x - s * 0.45, c.y + s * 0.8),
                    pos2(c.x + s * 0.45, c.y + s * 0.8),
                    pos2(c.x + s * 0.55, top),
                ],
                stroke,
            );
        }
        Icon::ChevronRight => {
            let w = s * 0.3;
            let h = s * 0.55;
            painter.line(
                vec![
                    pos2(c.x - w, c.y - h),
                    pos2(c.x + w, c.y),
                    pos2(c.x - w, c.y + h),
                ],
                stroke,
            );
        }
        Icon::Folder => {
            let top = c.y - s * 0.62;
            let body = Rect::from_min_max(
                pos2(c.x - s * 0.85, top + s * 0.28),
                pos2(c.x + s * 0.85, c.y + s * 0.7),
            );
            painter.rect_stroke(
                body,
                CornerRadius::same(2),
                stroke,
                egui::StrokeKind::Inside,
            );
            painter.line(
                vec![
                    pos2(body.left() + 0.7, body.top()),
                    pos2(body.left() + 0.7, top + 1.0),
                    pos2(c.x - s * 0.2, top + 1.0),
                    pos2(c.x, body.top()),
                ],
                stroke,
            );
        }
        Icon::Branch => {
            let r = s * 0.2;
            let a = pos2(c.x - s * 0.4, c.y - s * 0.62);
            let b = pos2(c.x - s * 0.4, c.y + s * 0.62);
            let d = pos2(c.x + s * 0.45, c.y - s * 0.38);
            painter.circle_stroke(a, r, stroke);
            painter.circle_stroke(b, r, stroke);
            painter.circle_stroke(d, r, stroke);
            painter.vline(a.x, (a.y + r)..=(b.y - r), stroke);
            let points: Vec<Pos2> = (0..=10)
                .map(|i| {
                    let t = i as f32 / 10.0;
                    let p0 = pos2(d.x, d.y + r);
                    let p1 = pos2(d.x, c.y + s * 0.25);
                    let p2 = pos2(a.x, c.y + s * 0.3);
                    let u = 1.0 - t;
                    pos2(
                        u * u * p0.x + 2.0 * u * t * p1.x + t * t * p2.x,
                        u * u * p0.y + 2.0 * u * t * p1.y + t * t * p2.y,
                    )
                })
                .collect();
            painter.line(points, stroke);
        }
        Icon::Commit => {
            let r = s * 0.36;
            painter.circle_stroke(c, r, stroke);
            painter.hline((c.x - s * 0.95)..=(c.x - r), c.y, stroke);
            painter.hline((c.x + r)..=(c.x + s * 0.95), c.y, stroke);
        }
        Icon::Diff => {
            let y = c.y - s * 0.3;
            painter.hline((c.x - s * 0.5)..=(c.x + s * 0.5), y, stroke);
            painter.vline(c.x, (y - s * 0.5)..=(y + s * 0.5), stroke);
            painter.hline((c.x - s * 0.5)..=(c.x + s * 0.5), c.y + s * 0.65, stroke);
        }
        Icon::Laptop => {
            let screen = Rect::from_min_max(
                pos2(c.x - s * 0.7, c.y - s * 0.65),
                pos2(c.x + s * 0.7, c.y + s * 0.35),
            );
            painter.rect_stroke(
                screen,
                CornerRadius::same(2),
                stroke,
                egui::StrokeKind::Inside,
            );
            painter.hline((c.x - s * 0.95)..=(c.x + s * 0.95), c.y + s * 0.65, stroke);
        }
        Icon::Terminal => {
            let r = Rect::from_center_size(c, vec2(size * 0.95, size * 0.8));
            painter.rect_stroke(r, CornerRadius::same(3), stroke, egui::StrokeKind::Inside);
            let x = r.left() + s * 0.35;
            painter.line(
                vec![
                    pos2(x, c.y - s * 0.28),
                    pos2(x + s * 0.3, c.y),
                    pos2(x, c.y + s * 0.28),
                ],
                stroke,
            );
            painter.hline((c.x)..=(c.x + s * 0.4), c.y + s * 0.28, stroke);
        }
        Icon::Chat => {
            let r = Rect::from_min_max(
                pos2(c.x - s * 0.85, c.y - s * 0.7),
                pos2(c.x + s * 0.85, c.y + s * 0.4),
            );
            painter.rect_stroke(r, CornerRadius::same(4), stroke, egui::StrokeKind::Inside);
            painter.line(
                vec![
                    pos2(c.x - s * 0.45, r.bottom() - 0.5),
                    pos2(c.x - s * 0.55, c.y + s * 0.85),
                    pos2(c.x - s * 0.05, r.bottom() - 0.5),
                ],
                stroke,
            );
        }
        Icon::Sparkle => {
            let (o, i) = (s * 0.9, s * 0.22);
            let points = vec![
                pos2(c.x, c.y - o),
                pos2(c.x + i, c.y - i),
                pos2(c.x + o, c.y),
                pos2(c.x + i, c.y + i),
                pos2(c.x, c.y + o),
                pos2(c.x - i, c.y + i),
                pos2(c.x - o, c.y),
                pos2(c.x - i, c.y - i),
            ];
            painter.add(egui::Shape::closed_line(points, stroke));
        }
        Icon::Gauge => {
            let center = c + vec2(0.0, s * 0.3);
            let r = s * 0.85;
            let points: Vec<Pos2> = (0..=16)
                .map(|i| {
                    let a = std::f32::consts::PI * (1.0 + i as f32 / 16.0);
                    center + vec2(a.cos(), a.sin()) * r
                })
                .collect();
            painter.line(points, stroke);
            let needle = vec2(0.55, -0.75).normalized() * r * 0.7;
            painter.line_segment([center, center + needle], stroke);
            painter.circle_filled(center, 1.6, color);
        }
        Icon::Shield => {
            painter.add(egui::Shape::closed_line(
                vec![
                    pos2(c.x, c.y - s * 0.85),
                    pos2(c.x + s * 0.72, c.y - s * 0.55),
                    pos2(c.x + s * 0.65, c.y + s * 0.15),
                    pos2(c.x, c.y + s * 0.85),
                    pos2(c.x - s * 0.65, c.y + s * 0.15),
                    pos2(c.x - s * 0.72, c.y - s * 0.55),
                ],
                stroke,
            ));
        }
        Icon::Plug => {
            let body = Rect::from_min_max(
                pos2(c.x - s * 0.55, c.y - s * 0.35),
                pos2(c.x + s * 0.55, c.y + s * 0.3),
            );
            painter.rect_stroke(
                body,
                CornerRadius::same(3),
                stroke,
                egui::StrokeKind::Inside,
            );
            for dx in [-0.25, 0.25] {
                painter.vline(c.x + s * dx, (c.y - s * 0.85)..=body.top(), stroke);
            }
            painter.vline(c.x, body.bottom()..=(c.y + s * 0.9), stroke);
        }
        Icon::File => {
            let (l, r) = (c.x - s * 0.6, c.x + s * 0.6);
            let (t, b) = (c.y - s * 0.85, c.y + s * 0.85);
            let fold = s * 0.4;
            painter.add(egui::Shape::closed_line(
                vec![
                    pos2(l, t),
                    pos2(r - fold, t),
                    pos2(r, t + fold),
                    pos2(r, b),
                    pos2(l, b),
                ],
                stroke,
            ));
            painter.line(
                vec![
                    pos2(r - fold, t),
                    pos2(r - fold, t + fold),
                    pos2(r, t + fold),
                ],
                stroke,
            );
        }
        Icon::List => {
            for dy in [-0.55, 0.0, 0.55] {
                let y = c.y + s * dy;
                painter.circle_filled(pos2(c.x - s * 0.7, y), 1.3, color);
                painter.hline((c.x - s * 0.3)..=(c.x + s * 0.85), y, stroke);
            }
        }
        Icon::Bot => {
            let head = Rect::from_min_max(
                pos2(c.x - s * 0.75, c.y - s * 0.4),
                pos2(c.x + s * 0.75, c.y + s * 0.75),
            );
            painter.rect_stroke(
                head,
                CornerRadius::same(4),
                stroke,
                egui::StrokeKind::Inside,
            );
            painter.vline(c.x, (c.y - s * 0.8)..=head.top(), stroke);
            painter.circle_filled(pos2(c.x, c.y - s * 0.85), 1.3, color);
            for dx in [-0.3, 0.3] {
                painter.circle_filled(pos2(c.x + s * dx, c.y + s * 0.15), 1.4, color);
            }
        }
        Icon::Pulse => {
            painter.line(
                vec![
                    pos2(c.x - s * 0.95, c.y),
                    pos2(c.x - s * 0.45, c.y),
                    pos2(c.x - s * 0.2, c.y - s * 0.65),
                    pos2(c.x + s * 0.15, c.y + s * 0.65),
                    pos2(c.x + s * 0.4, c.y),
                    pos2(c.x + s * 0.95, c.y),
                ],
                stroke,
            );
        }
        Icon::Moon => {
            // A crescent: the outer arc of one circle and the inner arc of another.
            let r = s * 0.78;
            let off = vec2(r * 0.55, -r * 0.4);
            let mut points = Vec::new();
            let steps = 24;
            // Where the two circles cross, measured on the outer circle.
            let d = off.length();
            let base = off.angle();
            let half = ((d / 2.0) / r).acos();
            let (a0, a1) = (base + half, base - half + std::f32::consts::TAU);
            for i in 0..=steps {
                let a = a0 + (a1 - a0) * i as f32 / steps as f32;
                points.push(c + vec2(a.cos(), a.sin()) * r);
            }
            let inner = c + off;
            let (b0, b1) = (
                base + std::f32::consts::PI + half,
                base + std::f32::consts::PI - half,
            );
            for i in 0..=steps {
                let a = b0 + (b1 - b0) * i as f32 / steps as f32;
                points.push(inner + vec2(a.cos(), a.sin()) * r);
            }
            painter.add(egui::Shape::closed_line(points, stroke));
        }
        Icon::ChevronLeft => {
            let w = s * 0.3;
            let h = s * 0.55;
            painter.line(
                vec![
                    pos2(c.x + w, c.y - h),
                    pos2(c.x - w, c.y),
                    pos2(c.x + w, c.y + h),
                ],
                stroke,
            );
        }
        Icon::Stop => {
            let r = Rect::from_center_size(c, vec2(s * 1.4, s * 1.4));
            painter.rect_filled(r, CornerRadius::same(2), color);
        }
        Icon::Tasks => {
            let d = s * 0.45;
            let diamond = vec![
                pos2(c.x, c.y - d),
                pos2(c.x + d, c.y),
                pos2(c.x, c.y + d),
                pos2(c.x - d, c.y),
            ];
            painter.add(egui::Shape::closed_line(diamond, stroke));
            for side in [-1.0, 1.0] {
                let (inner, outer) = (c.x + side * s * 0.62, c.x + side * s * 0.95);
                painter.line(
                    vec![
                        pos2(inner, c.y - s * 0.55),
                        pos2(outer, c.y),
                        pos2(inner, c.y + s * 0.55),
                    ],
                    stroke,
                );
            }
        }
    }
}

/// Shows `popup` (built from `button`) as a sublayer of the button's layer, so a
/// menu opened inside a modal stays above it. Without this, egui keeps a popup's
/// old place in the layer order when the modal and the popup both ask to move
/// to the top in the same frame (a click whose press and release land together),
/// leaving the menu hidden behind the modal.
pub fn popup_above<R>(
    button: &Response,
    popup: egui::Popup<'_>,
    content: impl FnOnce(&mut Ui) -> R,
) -> Option<egui::InnerResponse<R>> {
    let shown = popup.show(content);
    if let Some(shown) = &shown
        && shown.response.layer_id.order == button.layer_id.order
    {
        button
            .ctx
            .set_sublayer(button.layer_id, shown.response.layer_id);
    }
    shown
}

/// A full-width row in a popup menu: optional icon, label, and a check when `selected`.
/// Clicking it closes the menu.
pub fn menu_item(ui: &mut Ui, icon: Option<Icon>, label: &str, selected: bool) -> Response {
    ui.spacing_mut().item_spacing.y = 2.0;
    let galley = egui::WidgetText::from(label).into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        TextStyle::Button,
    );
    let icon_space = if icon.is_some() { 26.0 } else { 0.0 };
    // As wide as the widest row so far (or the menu's set minimum), never wider:
    // a menu's available width is unbounded while it sizes itself.
    let width = (galley.size().x + icon_space + 44.0).max(ui.min_rect().width());
    let (rect, response) = ui.allocate_exact_size(vec2(width, 30.0), Sense::click());
    response
        .widget_info(|| egui::WidgetInfo::selected(egui::Role::MenuItem, true, selected, label));
    // Close here rather than relying on the menu's close-on-click, which only
    // sees pointer clicks and misses keyboard and accessibility activation.
    if response.clicked() {
        ui.close();
    }
    if ui.is_rect_visible(rect) {
        let p = palette(ui.visuals());
        if response.hovered() {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(6), p.row_hover);
        }
        let mut left = rect.left() + 10.0;
        if let Some(icon) = icon {
            paint_icon(ui, icon, pos2(left + 8.0, rect.center().y), 15.0, p.text);
            left += icon_space;
        }
        let top = rect.center().y - galley.size().y / 2.0;
        ui.painter().galley(pos2(left, top), galley, p.text);
        if selected {
            paint_icon(
                ui,
                Icon::Check,
                pos2(rect.right() - 16.0, rect.center().y),
                14.0,
                p.strong,
            );
        }
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A frameless text button followed by a small chevron, for dropdowns.
/// The text is cut short with an ellipsis past `max_width`.
pub fn dropdown_button(ui: &mut Ui, text: RichText, max_width: f32) -> Response {
    let pad = vec2(8.0, 5.0);
    let chevron = 14.0;
    let galley = egui::WidgetText::from(text).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        (max_width - chevron - pad.x * 2.0).max(0.0),
        TextStyle::Button,
    );
    let size = vec2(
        galley.size().x + chevron + pad.x * 2.0,
        (galley.size().y + pad.y * 2.0).max(28.0),
    );
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let p = palette(ui.visuals());
        let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&response));
        if response.hovered() || open {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(8), p.row_hover);
        }
        let color = if response.hovered() || open {
            p.strong
        } else {
            p.text
        };
        let top = rect.center().y - galley.size().y / 2.0;
        ui.painter()
            .galley(pos2(rect.left() + pad.x, top), galley, color);
        paint_icon(
            ui,
            Icon::ChevronDown,
            pos2(rect.right() - pad.x - chevron / 2.0 + 2.0, rect.center().y),
            14.0,
            p.muted,
        );
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A filled circle with the account's initial.
pub fn paint_avatar(ui: &Ui, initial: &str, center: Pos2, size: f32) {
    ui.painter().circle_filled(center, size / 2.0, AVATAR);
    ui.painter().text(
        center,
        egui::Align2::CENTER_CENTER,
        initial,
        FontId::proportional(size * 0.48),
        Color32::WHITE,
    );
}

/// An avatar that opens a menu when clicked.
pub fn avatar_button(ui: &mut Ui, initial: &str, size: f32) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(size, size), Sense::click());
    paint_avatar(ui, initial, rect.center(), size);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// An on/off switch. Clicking it flips `on`; the response says it changed.
pub fn toggle_switch(ui: &mut Ui, on: &mut bool) -> Response {
    let size = vec2(34.0, 20.0);
    let (rect, mut response) = ui.allocate_exact_size(size, Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Switch, true, *on, ""));
    if ui.is_rect_visible(rect) {
        let p = palette(ui.visuals());
        let t = ui.ctx().animate_bool_responsive(response.id, *on);
        let off = if ui.visuals().dark_mode {
            gray(80)
        } else {
            gray(200)
        };
        let fill = lerp_color(off, p.strong, t);
        let radius = rect.height() / 2.0;
        ui.painter()
            .rect_filled(rect, CornerRadius::same(radius as u8), fill);
        let x = egui::lerp((rect.left() + radius)..=(rect.right() - radius), t);
        ui.painter()
            .circle_filled(pos2(x, rect.center().y), radius - 3.0, p.panel);
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}

/// Lays out `text` on one line (cut short with an ellipsis past
/// `max_width`), leaving uncolored text for the painter to color: the
/// theme's text color override would otherwise win over it.
pub fn plain_galley(
    ui: &Ui,
    text: impl Into<egui::WidgetText>,
    max_width: f32,
) -> Arc<egui::Galley> {
    let mut style = (**ui.style()).clone();
    style.visuals.override_text_color = None;
    text.into().into_galley_impl(
        ui.ctx(),
        &style,
        egui::text::TextWrapping::from_wrap_mode_and_width(egui::TextWrapMode::Truncate, max_width),
        TextStyle::Body.into(),
        egui::Align::Center,
    )
}

/// A small, quiet button: a soft rounded fill that darkens on hover. For
/// secondary actions inside panels (Compact, Stop, Sign in…).
pub fn soft_button(ui: &mut Ui, text: &str) -> Response {
    soft_button_enabled(ui, text, true)
}

/// [`soft_button`] that can be greyed out.
pub fn soft_button_enabled(ui: &mut Ui, text: &str, enabled: bool) -> Response {
    let galley = plain_galley(ui, RichText::new(text).size(12.5), f32::INFINITY);
    let size = vec2(galley.size().x + 20.0, 24.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, text));
    if ui.is_rect_visible(rect) {
        let p = palette(ui.visuals());
        let fill = if !enabled {
            p.row_hover.gamma_multiply(0.6)
        } else if response.is_pointer_button_down_on() || response.hovered() {
            p.row_selected
        } else {
            p.row_hover
        };
        ui.painter().rect_filled(rect, CornerRadius::same(7), fill);
        let color = if enabled {
            p.strong
        } else {
            p.muted.gamma_multiply(0.55)
        };
        let pos = rect.center() - galley.size() / 2.0;
        ui.painter().galley(pos, galley, color);
    }
    if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    }
}

/// A small colored dot then `text`, as one widget: a status at a glance.
/// The text is `color` when `tint_text`, otherwise muted.
pub fn status_label(ui: &mut Ui, text: &str, color: Color32, tint_text: bool) -> Response {
    let p = palette(ui.visuals());
    let text_color = if tint_text { color } else { p.muted };
    let galley = plain_galley(ui, RichText::new(text).size(12.0), f32::INFINITY);
    let dot = 6.0;
    let gap = 6.0;
    let size = vec2(dot + gap + galley.size().x, galley.size().y.max(dot));
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
    if ui.is_rect_visible(rect) {
        ui.painter().circle_filled(
            pos2(rect.left() + dot / 2.0, rect.center().y),
            dot / 2.0,
            color,
        );
        let pos = pos2(
            rect.left() + dot + gap,
            rect.center().y - galley.size().y / 2.0,
        );
        ui.painter().galley(pos, galley, text_color);
    }
    response
}

/// A small rounded label with a tinted background, for statuses and kinds.
pub fn chip(ui: &mut Ui, text: &str, color: Color32) -> Response {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.16))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(7, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(11.5).color(color));
        })
        .response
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
