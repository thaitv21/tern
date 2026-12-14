//! Postman-like look & feel: palettes (dark/light), fonts, egui visuals and small styled widgets.
//!
//! Every UI module should take colors from [`pal`] instead of hard-coding them, so both themes work.

use egui::{Color32, CornerRadius, FontFamily, FontId, Margin, Response, RichText, Sense, Stroke, TextStyle, Ui, vec2};
/// Phosphor icon codepoints (regular weight), e.g. `icon::GEAR_SIX`.
pub use egui_phosphor::regular as icon;
use tern_core::model::RequestKind;
use tern_core::settings::{Settings, Theme};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub dark: bool,
    /// Main content background (request/response area).
    pub canvas: Color32,
    /// Sidebar background.
    pub sidebar: Color32,
    /// Top header bar, icon rail, status bar.
    pub chrome: Color32,
    /// Text inputs, code editors, table cells.
    pub input: Color32,
    /// Secondary buttons.
    pub button: Color32,
    pub hover: Color32,
    pub selected: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub text: Color32,
    pub text_muted: Color32,
    pub text_faint: Color32,
    /// Postman-style orange accent: active tab indicators, focus.
    pub accent: Color32,
    /// Blue primary action (Send, Connect, Invoke, Run).
    pub primary: Color32,
    pub primary_hover: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub danger: Color32,
    pub info: Color32,
}

pub const DARK: Palette = Palette {
    dark: true,
    canvas: Color32::from_rgb(33, 33, 33),
    sidebar: Color32::from_rgb(33, 33, 33),
    chrome: Color32::from_rgb(26, 26, 26),
    input: Color32::from_rgb(28, 28, 28),
    button: Color32::from_rgb(48, 48, 48),
    hover: Color32::from_rgb(45, 45, 45),
    selected: Color32::from_rgb(56, 56, 56),
    border: Color32::from_rgb(54, 54, 54),
    border_strong: Color32::from_rgb(75, 75, 75),
    text: Color32::from_rgb(230, 230, 230),
    text_muted: Color32::from_rgb(166, 166, 166),
    text_faint: Color32::from_rgb(110, 110, 110),
    accent: Color32::from_rgb(255, 108, 55),
    primary: Color32::from_rgb(9, 123, 237),
    primary_hover: Color32::from_rgb(2, 101, 210),
    success: Color32::from_rgb(107, 221, 154),
    warning: Color32::from_rgb(255, 196, 70),
    danger: Color32::from_rgb(247, 120, 110),
    info: Color32::from_rgb(116, 174, 246),
};

pub const LIGHT: Palette = Palette {
    dark: false,
    canvas: Color32::from_rgb(255, 255, 255),
    sidebar: Color32::from_rgb(255, 255, 255),
    chrome: Color32::from_rgb(246, 246, 246),
    input: Color32::from_rgb(255, 255, 255),
    button: Color32::from_rgb(237, 237, 237),
    hover: Color32::from_rgb(242, 242, 242),
    selected: Color32::from_rgb(230, 230, 230),
    border: Color32::from_rgb(230, 230, 230),
    border_strong: Color32::from_rgb(205, 205, 205),
    text: Color32::from_rgb(33, 33, 33),
    text_muted: Color32::from_rgb(107, 107, 107),
    text_faint: Color32::from_rgb(160, 160, 160),
    accent: Color32::from_rgb(255, 108, 55),
    primary: Color32::from_rgb(9, 123, 237),
    primary_hover: Color32::from_rgb(2, 101, 210),
    success: Color32::from_rgb(0, 127, 49),
    warning: Color32::from_rgb(173, 122, 3),
    danger: Color32::from_rgb(201, 40, 30),
    info: Color32::from_rgb(0, 83, 184),
};

pub fn palette(dark: bool) -> Palette {
    if dark { DARK } else { LIGHT }
}

/// Palette of the current theme.
pub fn pal(ui: &Ui) -> Palette {
    palette(ui.visuals().dark_mode)
}

pub fn pal_ctx(ctx: &egui::Context) -> Palette {
    palette(ctx.global_style().visuals.dark_mode)
}

/// Postman method colors.
pub fn method_color(method: &str, dark: bool) -> Color32 {
    let (d, l) = match method.to_uppercase().as_str() {
        "GET" | "HEAD" => ((107, 221, 154), (0, 127, 49)),
        "POST" => ((255, 228, 126), (173, 122, 3)),
        "PUT" => ((116, 174, 246), (0, 83, 184)),
        "PATCH" => ((192, 168, 225), (98, 52, 151)),
        "DELETE" => ((247, 154, 142), (142, 26, 16)),
        "OPTIONS" => ((241, 94, 176), (166, 20, 104)),
        _ => ((166, 166, 166), (107, 107, 107)),
    };
    let c = if dark { d } else { l };
    Color32::from_rgb(c.0, c.1, c.2)
}

/// Badge color for any request kind (HTTP uses the method color).
pub fn kind_color(kind: &RequestKind, dark: bool) -> Color32 {
    let rgb = |d: (u8, u8, u8), l: (u8, u8, u8)| {
        let c = if dark { d } else { l };
        Color32::from_rgb(c.0, c.1, c.2)
    };
    match kind {
        RequestKind::Http(h) => method_color(&h.method, dark),
        RequestKind::GraphQl(_) => rgb((241, 94, 176), (166, 20, 104)),
        RequestKind::WebSocket(_) | RequestKind::SocketIo(_) => rgb((116, 174, 246), (0, 83, 184)),
        RequestKind::Sse(_) => rgb((110, 205, 205), (0, 110, 120)),
        RequestKind::Mqtt(_) => rgb((192, 168, 225), (98, 52, 151)),
        RequestKind::Tcp(_) | RequestKind::Udp(_) => rgb((210, 200, 140), (120, 100, 20)),
        RequestKind::Grpc(_) => rgb((90, 205, 180), (0, 120, 100)),
    }
}

/// HTTP status colors.
pub fn status_color(status: u16, dark: bool) -> Color32 {
    let p = palette(dark);
    match status {
        200..=299 => p.success,
        300..=399 => p.info,
        400..=499 => p.warning,
        _ => p.danger,
    }
}

fn load_system_fonts(fonts: &mut egui::FontDefinitions) {
    let proportional = [
        "/System/Library/Fonts/SFNS.ttf",
        "/System/Library/Fonts/HelveticaNeue.ttc",
        "C:\\Windows\\Fonts\\segoeui.ttf",
        "/usr/share/fonts/truetype/inter/Inter-Regular.ttf",
        "/usr/share/fonts/opentype/inter/Inter-Regular.otf",
        "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ];
    let monospace = [
        "/System/Library/Fonts/SFNSMono.ttf",
        "/System/Library/Fonts/Menlo.ttc",
        "C:\\Windows\\Fonts\\consola.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
    ];
    let mut add = |name: &str, candidates: &[&str], family: FontFamily| {
        if let Some(bytes) = candidates.iter().find_map(|p| std::fs::read(p).ok()) {
            fonts.font_data.insert(name.to_string(), std::sync::Arc::new(egui::FontData::from_owned(bytes)));
            fonts.families.entry(family).or_default().insert(0, name.to_string());
        }
    };
    add("system-ui", &proportional, FontFamily::Proportional);
    add("system-mono", &monospace, FontFamily::Monospace);
}

/// Install fonts (system UI font first, bundled fonts as fallback for symbols/emoji).
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    // Arrows and a few symbols only exist in the bundled monospace font: keep it as a fallback.
    let bundled_mono: Vec<String> = fonts.families.get(&FontFamily::Monospace).cloned().unwrap_or_default();
    load_system_fonts(&mut fonts);
    let prop = fonts.families.entry(FontFamily::Proportional).or_default();
    for m in bundled_mono {
        if !prop.contains(&m) {
            prop.push(m);
        }
    }
    // Last, so the system fonts are already at the front.
    install_phosphor(&mut fonts);
    ctx.set_fonts(fonts);
}

/// Phosphor icons live in the Private Use Area. The font goes right after the primary text font
/// of each family: not first, because Phosphor maps `a`–`z` to empty ligature glyphs, and before
/// the bundled emoji/icon fonts, which reuse some of the same PUA codepoints.
fn install_phosphor(fonts: &mut egui::FontDefinitions) {
    let data = egui::FontData::from_static(egui_phosphor::variants::bytes::regular::FONT)
        // egui puts fallback fonts on the text baseline; nudge icons to sit centered next to text.
        .tweak(egui::FontTweak { y_offset_factor: 0.1, ..Default::default() });
    fonts.font_data.insert("phosphor".into(), std::sync::Arc::new(data));
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        let list = fonts.families.entry(family).or_default();
        list.insert(1.min(list.len()), "phosphor".into());
    }
}

fn visuals(p: &Palette) -> egui::Visuals {
    let mut v = if p.dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    v.panel_fill = p.canvas;
    v.window_fill = if p.dark { Color32::from_rgb(38, 38, 38) } else { Color32::WHITE };
    v.window_stroke = Stroke::new(1.0, p.border_strong);
    v.window_corner_radius = CornerRadius::same(8);
    v.menu_corner_radius = CornerRadius::same(6);
    v.extreme_bg_color = p.input;
    v.faint_bg_color = p.hover;
    v.hyperlink_color = p.info;
    v.warn_fg_color = p.warning;
    v.error_fg_color = p.danger;
    v.override_text_color = None;
    v.selection.bg_fill = if p.dark {
        Color32::from_rgba_unmultiplied(9, 123, 237, 90)
    } else {
        Color32::from_rgba_unmultiplied(9, 123, 237, 60)
    };
    v.selection.stroke = Stroke::new(1.0, p.text);
    v.text_cursor.stroke = Stroke::new(1.5, p.accent);

    let r = CornerRadius::same(4);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = p.canvas;
    w.noninteractive.weak_bg_fill = p.canvas;
    w.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
    w.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
    w.noninteractive.corner_radius = r;

    w.inactive.bg_fill = p.input;
    w.inactive.weak_bg_fill = p.button;
    w.inactive.bg_stroke = Stroke::new(1.0, p.border);
    w.inactive.fg_stroke = Stroke::new(1.0, p.text);
    w.inactive.corner_radius = r;
    w.inactive.expansion = 0.0;

    w.hovered.bg_fill = p.input;
    w.hovered.weak_bg_fill = if p.dark { Color32::from_rgb(60, 60, 60) } else { Color32::from_rgb(226, 226, 226) };
    w.hovered.bg_stroke = Stroke::new(1.0, p.border_strong);
    w.hovered.fg_stroke = Stroke::new(1.0, p.text);
    w.hovered.corner_radius = r;
    w.hovered.expansion = 0.0;

    w.active.bg_fill = p.input;
    w.active.weak_bg_fill = if p.dark { Color32::from_rgb(70, 70, 70) } else { Color32::from_rgb(215, 215, 215) };
    w.active.bg_stroke = Stroke::new(1.0, p.accent);
    w.active.fg_stroke = Stroke::new(1.0, p.text);
    w.active.corner_radius = r;
    w.active.expansion = 0.0;

    w.open.weak_bg_fill = p.selected;
    w.open.bg_fill = p.input;
    w.open.bg_stroke = Stroke::new(1.0, p.border_strong);
    w.open.fg_stroke = Stroke::new(1.0, p.text);
    w.open.corner_radius = r;
    v
}

/// Apply theme, fonts sizes, spacing and zoom from settings.
pub fn apply(ctx: &egui::Context, settings: &Settings) {
    ctx.set_visuals_of(egui::Theme::Dark, visuals(&DARK));
    ctx.set_visuals_of(egui::Theme::Light, visuals(&LIGHT));
    ctx.set_theme(match settings.theme {
        Theme::Dark => egui::Theme::Dark,
        Theme::Light => egui::Theme::Light,
    });
    ctx.all_styles_mut(|s| {
        s.text_styles = [
            (TextStyle::Small, FontId::new(11.0, FontFamily::Proportional)),
            (TextStyle::Body, FontId::new(13.0, FontFamily::Proportional)),
            (TextStyle::Button, FontId::new(13.0, FontFamily::Proportional)),
            (TextStyle::Heading, FontId::new(16.0, FontFamily::Proportional)),
            (TextStyle::Monospace, FontId::new(12.5, FontFamily::Monospace)),
        ]
        .into();
        s.spacing.item_spacing = vec2(8.0, 6.0);
        s.spacing.button_padding = vec2(10.0, 4.0);
        s.spacing.interact_size = vec2(32.0, 26.0);
        s.spacing.menu_margin = Margin::same(6);
        s.spacing.window_margin = Margin::same(16);
        s.spacing.indent = 14.0;
        s.spacing.combo_width = 120.0;
        s.spacing.scroll.bar_width = 8.0;
        s.spacing.scroll.floating = true;
        s.interaction.selectable_labels = false;
    });
    ctx.set_zoom_factor(settings.ui_scale.clamp(0.5, 2.5));
}

// ---------------------------------------------------------------------------------------------
// Styled widgets

/// Blue filled primary button (Send / Connect / Invoke / Run).
pub fn primary_button(ui: &Ui, text: &str) -> egui::Button<'static> {
    let p = pal(ui);
    egui::Button::new(RichText::new(text.to_string()).strong().color(Color32::WHITE))
        .fill(p.primary)
        .stroke(Stroke::NONE)
        .corner_radius(4)
}

/// Neutral filled secondary button (Save, Import, ...).
pub fn secondary_button(ui: &Ui, text: &str) -> egui::Button<'static> {
    let p = pal(ui);
    egui::Button::new(RichText::new(text.to_string()).color(p.text))
        .fill(p.button)
        .stroke(Stroke::NONE)
        .corner_radius(4)
}

/// Frameless icon/text button with hover background (toolbar icons).
pub fn icon_button(ui: &mut Ui, icon: &str, tooltip: &str) -> Response {
    let p = pal(ui);
    let b =
        egui::Button::new(RichText::new(icon).color(p.text_muted).size(14.0)).frame(false).min_size(vec2(26.0, 24.0));
    let r = ui.add(b);
    if r.hovered() {
        ui.painter().rect_filled(r.rect, 4.0, p.hover.gamma_multiply(0.9));
        ui.painter().text(r.rect.center(), egui::Align2::CENTER_CENTER, icon, FontId::proportional(14.0), p.text);
    }
    r.on_hover_text(tooltip)
}

/// Postman-style tab strip: plain text labels, the active one bright with a 2px orange underline.
/// Optional counts are shown after the label in the success color (e.g. "Headers 9").
pub fn underline_tabs<T: PartialEq + Copy>(ui: &mut Ui, current: &mut T, items: &[(T, &str, Option<usize>)]) -> bool {
    let p = pal(ui);
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 16.0;
        for (value, label, count) in items {
            let active = *current == *value;
            let mut job = egui::text::LayoutJob::default();
            let font = FontId::proportional(13.0);
            job.append(
                label,
                0.0,
                egui::TextFormat {
                    font_id: font.clone(),
                    color: if active { p.text } else { p.text_muted },
                    ..Default::default()
                },
            );
            if let Some(n) = count.filter(|n| *n > 0) {
                job.append(
                    &format!(" {n}"),
                    0.0,
                    egui::TextFormat { font_id: FontId::proportional(11.5), color: p.success, ..Default::default() },
                );
            }
            let galley = ui.fonts_mut(|f| f.layout_job(job));
            let (rect, resp) = ui.allocate_exact_size(vec2(galley.size().x, 28.0), Sense::click());
            let text_pos = egui::pos2(rect.left(), rect.center().y - galley.size().y / 2.0);
            ui.painter().galley(text_pos, galley, p.text);
            if active {
                ui.painter().line_segment(
                    [egui::pos2(rect.left(), rect.bottom() - 1.0), egui::pos2(rect.right(), rect.bottom() - 1.0)],
                    Stroke::new(2.0, p.accent),
                );
            } else if resp.hovered() {
                ui.painter().line_segment(
                    [egui::pos2(rect.left(), rect.bottom() - 1.0), egui::pos2(rect.right(), rect.bottom() - 1.0)],
                    Stroke::new(2.0, p.border_strong),
                );
            }
            if resp.clicked() && !active {
                *current = *value;
                changed = true;
            }
        }
    });
    changed
}

/// Segmented control (Pretty | Raw | Preview).
pub fn segmented<T: PartialEq + Copy>(ui: &mut Ui, current: &mut T, items: &[(T, &str)]) -> bool {
    let p = pal(ui);
    let mut changed = false;
    egui::Frame::new().fill(p.button).corner_radius(4).inner_margin(Margin::same(2)).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for (value, label) in items {
                let active = *current == *value;
                let b = egui::Button::new(RichText::new(*label).size(12.0).color(if active {
                    p.text
                } else {
                    p.text_muted
                }))
                .fill(if active { p.canvas } else { Color32::TRANSPARENT })
                .stroke(Stroke::NONE)
                .corner_radius(3)
                .min_size(vec2(0.0, 22.0));
                if ui.add(b).clicked() && !active {
                    *current = *value;
                    changed = true;
                }
            }
        });
    });
    changed
}

/// Icon rail entry (icon above a small label), used for the far-left navigation.
pub fn rail_button(ui: &mut Ui, icon: &str, label: &str, selected: bool) -> Response {
    let p = pal(ui);
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width().max(64.0), 54.0), Sense::click());
    if selected {
        ui.painter().rect_filled(rect.shrink2(vec2(8.0, 2.0)), 6.0, p.selected);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect.shrink2(vec2(8.0, 2.0)), 6.0, p.hover);
    }
    let color = if selected { p.text } else { p.text_muted };
    ui.painter().text(
        rect.center() - vec2(0.0, 8.0),
        egui::Align2::CENTER_CENTER,
        icon,
        FontId::proportional(17.0),
        color,
    );
    ui.painter().text(
        rect.center() + vec2(0.0, 13.0),
        egui::Align2::CENTER_CENTER,
        label,
        FontId::proportional(10.5),
        color,
    );
    resp
}

/// Small colored method/protocol label, fixed width, right-aligned like Postman's sidebar.
pub fn method_label(ui: &mut Ui, kind: &RequestKind, width: f32) {
    let p = pal(ui);
    let text = kind.badge();
    let short: String = if text.len() > 6 { text[..6].to_string() } else { text };
    let (rect, _) = ui.allocate_exact_size(vec2(width, 16.0), Sense::hover());
    ui.painter().text(
        rect.right_center(),
        egui::Align2::RIGHT_CENTER,
        short,
        FontId::proportional(10.5),
        kind_color(kind, p.dark),
    );
}

/// A full-width 1px horizontal line in the border color.
pub fn hline(ui: &mut Ui) {
    let p = pal(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(rect.x_range(), rect.center().y, Stroke::new(1.0, p.border));
}

/// Muted section label ("Query Params", "Headers", ...).
pub fn section_label(ui: &mut Ui, text: &str) -> Response {
    let p = pal(ui);
    ui.label(RichText::new(text).size(12.0).color(p.text_muted))
}

/// Frame for chrome areas (header, rail, status bar).
pub fn chrome_frame(ui: &Ui) -> egui::Frame {
    let p = pal(ui);
    egui::Frame::new().fill(p.chrome).inner_margin(Margin::symmetric(8, 4))
}

/// Bordered box used around tables, code editors and URL bars.
pub fn boxed(ui: &Ui) -> egui::Frame {
    let p = pal(ui);
    egui::Frame::new().fill(p.input).stroke(Stroke::new(1.0, p.border)).corner_radius(4).inner_margin(Margin::same(0))
}

/// Phosphor caret for combo boxes, replacing egui's filled triangle (`ComboBox::icon`).
pub fn combo_caret(ui: &Ui, rect: egui::Rect, visuals: &egui::style::WidgetVisuals, _open: bool) {
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        icon::CARET_DOWN,
        FontId::proportional(rect.height().clamp(10.0, 14.0)),
        visuals.fg_stroke.color,
    );
}

/// Loading spinner that repaints at ~20 fps instead of egui's every-frame spinner: a spinner is
/// often on screen for seconds (requests, schema fetches, runs) and 60 fps burns ~25% CPU.
pub fn spinner(ui: &mut Ui) -> Response {
    let p = pal(ui);
    let size = ui.spacing().interact_size.y * 0.7;
    let (rect, resp) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    if ui.is_rect_visible(rect) {
        let t = ui.input(|i| i.time);
        let start = (t * std::f64::consts::TAU * 0.9) as f32;
        let radius = size / 2.0 - 1.5;
        let points: Vec<egui::Pos2> = (0..=24)
            .map(|i| {
                let a = start + i as f32 / 24.0 * std::f32::consts::TAU * 0.75;
                rect.center() + radius * vec2(a.cos(), a.sin())
            })
            .collect();
        ui.painter().add(egui::Shape::line(points, Stroke::new(2.0, p.text_muted)));
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
    }
    resp
}
