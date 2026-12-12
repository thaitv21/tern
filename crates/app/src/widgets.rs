//! Reusable widgets: key/value tables, highlighted editors, auth editor, badges.

use crate::highlight::{Lang, highlight};
use crate::theme::{self, pal};
use egui::text::{CCursor, CCursorRange, LayoutJob};
use egui::{Align2, Color32, FontId, Margin, Rect, Response, RichText, Sense, Stroke, TextEdit, Ui, pos2, vec2};
use postman_core::model::*;
use postman_core::vars::VarScopes;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

// ---------------------------------------------------------------------------------------------
// Colors

/// Theme of the last frame, for the color helpers below that have no `Ui` to look at.
/// Updated by the widgets of this module, which are drawn every frame.
static DARK: AtomicBool = AtomicBool::new(true);

fn note_theme(ui: &Ui) {
    DARK.store(ui.visuals().dark_mode, Ordering::Relaxed);
}

fn is_dark() -> bool {
    DARK.load(Ordering::Relaxed)
}

/// Postman method color for the current theme (see [`theme::method_color`]).
pub fn method_color(method: &str) -> Color32 {
    theme::method_color(method, is_dark())
}

/// Badge color for any request kind, for the current theme (see [`theme::kind_color`]).
#[allow(dead_code)]
pub fn kind_color(kind: &RequestKind) -> Color32 {
    theme::kind_color(kind, is_dark())
}

/// HTTP status color for the current theme (see [`theme::status_color`]).
pub fn status_color(status: u16) -> Color32 {
    theme::status_color(status, is_dark())
}

/// Fixed-width colored badge (method or protocol).
pub fn badge(ui: &mut Ui, kind: &RequestKind) {
    note_theme(ui);
    let text = kind.badge();
    let short: String = if text.len() > 6 { text[..6].to_string() } else { text };
    let color = theme::kind_color(kind, ui.visuals().dark_mode);
    ui.add_sized([44.0, 14.0], egui::Label::new(RichText::new(short).size(10.5).strong().color(color)));
}

pub fn mono(ui: &Ui) -> FontId {
    egui::TextStyle::Monospace.resolve(ui.style())
}

fn body_font(ui: &Ui) -> FontId {
    egui::TextStyle::Body.resolve(ui.style())
}

// ---------------------------------------------------------------------------------------------
// Variable-aware text fields

/// Single-line text field that colors `{{variables}}` (green = defined, red = unknown).
pub fn var_line(ui: &mut Ui, text: &mut String, scopes: &VarScopes, hint: &str, width: f32) -> egui::Response {
    note_theme(ui);
    let dark = ui.visuals().dark_mode;
    let font = body_font(ui);
    let mut layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, wrap: f32| -> Arc<egui::Galley> {
        let mut job: LayoutJob = highlight(buf.as_str(), Lang::Plain, dark, font.clone(), Some(scopes));
        job.wrap.max_width = wrap;
        ui.fonts_mut(|f| f.layout_job(job))
    };
    let h = ui.spacing().interact_size.y;
    let resp = ui.add_sized(
        [width.max(40.0), h],
        TextEdit::singleline(text)
            .hint_text(RichText::new(hint).color(pal(ui).text_faint))
            .desired_width(width)
            .layouter(&mut layouter),
    );
    var_tooltip(resp, text, scopes)
}

/// Frameless, variable-highlighting single-line editor placed into `rect` (table cells, URL bar).
/// `scopes == None` disables variable coloring.
fn var_cell(
    ui: &mut Ui,
    rect: Rect,
    id: egui::Id,
    text: &mut String,
    scopes: Option<&VarScopes>,
    hint: &str,
    font: FontId,
) -> Response {
    let p = pal(ui);
    let dark = p.dark;
    let lang_font = font.clone();
    let mut layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, wrap: f32| -> Arc<egui::Galley> {
        let mut job: LayoutJob = highlight(buf.as_str(), Lang::Plain, dark, lang_font.clone(), scopes);
        job.wrap.max_width = wrap;
        ui.fonts_mut(|f| f.layout_job(job))
    };
    let edit = TextEdit::singleline(text)
        .id(id)
        .hint_text(RichText::new(hint).color(p.text_faint).font(font.clone()))
        .font(font)
        .frame(egui::Frame::NONE)
        .margin(Margin::symmetric(8, 0))
        .desired_width(rect.width())
        .layouter(&mut layouter);
    let resp = ui.place(rect, edit);
    match scopes {
        Some(s) => var_tooltip(resp, text, s),
        None => resp,
    }
}

/// Shows resolved values of variables used in `text` on hover.
pub fn var_tooltip(resp: egui::Response, text: &str, scopes: &VarScopes) -> egui::Response {
    let vars = postman_core::vars::find_vars(text);
    if vars.is_empty() {
        return resp;
    }
    resp.on_hover_ui(|ui| {
        let p = pal(ui);
        egui::Grid::new("var_tooltip").num_columns(3).spacing([10.0, 4.0]).show(ui, |ui| {
            for (_, name) in vars {
                match scopes.lookup(&name) {
                    Some((v, scope)) => {
                        ui.label(RichText::new(&name).color(p.success));
                        ui.label(RichText::new(v).monospace());
                        ui.label(RichText::new(scope.label()).small().color(p.text_muted));
                    }
                    None if name.starts_with('$') => {
                        ui.label(RichText::new(&name).color(p.success));
                        ui.label(RichText::new("dynamic").color(p.text_muted));
                        ui.label("");
                    }
                    None => {
                        ui.label(RichText::new(&name).color(p.danger));
                        ui.label(RichText::new("not defined").color(p.danger));
                        ui.label("");
                    }
                }
                ui.end_row();
            }
        });
    })
}

// ---------------------------------------------------------------------------------------------
// Code editors

/// Width of the line-number gutter for `lines` lines.
fn gutter_width(ui: &Ui, lines: usize) -> f32 {
    let digits = lines.max(1).to_string().len().max(2);
    let font = gutter_font(ui);
    let w = ui.fonts_mut(|f| f.glyph_width(&font, '0'));
    digits as f32 * w + 18.0
}

fn gutter_font(ui: &Ui) -> FontId {
    let m = mono(ui);
    FontId::new((m.size - 1.0).max(9.0), m.family)
}

fn line_count(text: &str) -> usize {
    text.bytes().filter(|b| *b == b'\n').count() + 1
}

/// Paint right-aligned line numbers next to each logical line of `galley`.
fn paint_gutter(ui: &Ui, galley: &egui::Galley, galley_pos: egui::Pos2, gutter: Rect, clip: Rect) {
    let p = pal(ui);
    let font = gutter_font(ui);
    let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(clip.expand2(vec2(gutter.width() + 8.0, 0.0))));
    let mut line = 1usize;
    let mut starts_line = true;
    for row in &galley.rows {
        let r = row.rect();
        let top = galley_pos.y + r.top();
        let bottom = galley_pos.y + r.bottom();
        if starts_line {
            if bottom >= clip.top() && top <= clip.bottom() {
                painter.text(
                    pos2(gutter.right() - 8.0, (top + bottom) / 2.0),
                    Align2::RIGHT_CENTER,
                    line.to_string(),
                    font.clone(),
                    p.text_faint,
                );
            }
            line += 1;
        }
        if top > clip.bottom() {
            break;
        }
        starts_line = row.ends_with_newline;
    }
}

/// Multi-line code editor with highlighting and a line-number gutter, in a bordered box.
pub fn code_editor(
    ui: &mut Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    text: &mut String,
    lang: Lang,
    scopes: Option<&VarScopes>,
    rows: usize,
) -> egui::Response {
    note_theme(ui);
    let dark = ui.visuals().dark_mode;
    let font = mono(ui);
    let gutter_w = gutter_width(ui, line_count(text));
    let mut layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, wrap: f32| -> Arc<egui::Galley> {
        let mut job = highlight(buf.as_str(), lang, dark, font.clone(), scopes);
        job.wrap.max_width = wrap;
        ui.fonts_mut(|f| f.layout_job(job))
    };
    theme::boxed(ui)
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                let (gutter, _) = ui.allocate_exact_size(vec2(gutter_w, 1.0), Sense::hover());
                let out = TextEdit::multiline(text)
                    .id_salt(id)
                    .code_editor()
                    .frame(egui::Frame::NONE)
                    .margin(Margin::symmetric(4, 6))
                    .desired_rows(rows)
                    .desired_width(f32::INFINITY)
                    .lock_focus(true)
                    .layouter(&mut layouter)
                    .show(ui);
                paint_gutter(ui, &out.galley, out.galley_pos, gutter, out.text_clip_rect);
                out.response.response
            })
            .inner
        })
        .inner
}

/// Read-only, selectable highlighted text (response bodies) with line numbers, in a bordered box.
/// Highlighting is cached per text.
pub fn code_view(ui: &mut Ui, id: impl std::hash::Hash + std::fmt::Debug, text: &str, lang: Lang) {
    note_theme(ui);
    let dark = ui.visuals().dark_mode;
    let font = mono(ui);
    let gutter_w = gutter_width(ui, line_count(text));
    let mut layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, wrap: f32| -> Arc<egui::Galley> {
        let mut job = cached_highlight(ui.ctx(), buf.as_str(), lang, dark, font.clone());
        job.wrap.max_width = wrap;
        ui.fonts_mut(|f| f.layout_job(job))
    };
    let mut view = text;
    theme::boxed(ui).show(ui, |ui| {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            let (gutter, _) = ui.allocate_exact_size(vec2(gutter_w, 1.0), Sense::hover());
            let out = TextEdit::multiline(&mut view)
                .id_salt(id)
                .code_editor()
                .desired_width(f32::INFINITY)
                .frame(egui::Frame::NONE)
                .margin(Margin::symmetric(4, 6))
                .layouter(&mut layouter)
                .show(ui);
            paint_gutter(ui, &out.galley, out.galley_pos, gutter, out.text_clip_rect);
        });
    });
}

#[derive(Default)]
struct Highlighter;

impl egui::cache::ComputerMut<(&str, Lang, bool, &FontId), LayoutJob> for Highlighter {
    fn compute(&mut self, (text, lang, dark, font): (&str, Lang, bool, &FontId)) -> LayoutJob {
        if text.len() > 512 * 1024 {
            // Too large to colorize cheaply: plain text.
            return LayoutJob::simple(text.to_string(), font.clone(), theme::palette(dark).text, f32::INFINITY);
        }
        highlight(text, lang, dark, font.clone(), None)
    }
}

type HighlightCache = egui::cache::FrameCache<LayoutJob, Highlighter>;

fn cached_highlight(ctx: &egui::Context, text: &str, lang: Lang, dark: bool, font: FontId) -> LayoutJob {
    ctx.memory_mut(|m| m.caches.cache::<HighlightCache>().get((text, lang, dark, &font)).clone())
}

// ---------------------------------------------------------------------------------------------
// Bordered tables (Postman style)

pub(crate) const ROW_H: f32 = 30.0;
const HEADER_H: f32 = 28.0;
pub(crate) const CHECK_W: f32 = 30.0;
/// Space reserved at the right end of a row for the hover "×".
pub(crate) const DEL_W: f32 = 26.0;

/// Header row of a bordered table. `cols` are (title, width); the optional link is drawn at the
/// right end of the header. Returns true when the link was clicked.
pub(crate) fn table_header(ui: &mut Ui, cols: &[(&str, f32)], link: Option<&str>) -> bool {
    let p = pal(ui);
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(w, HEADER_H), Sense::hover());
    let painter = ui.painter();
    let font = FontId::proportional(11.5);
    let mut x = rect.left();
    for (i, (title, cw)) in cols.iter().enumerate() {
        if i > 0 {
            painter.vline(x, rect.y_range(), Stroke::new(1.0, p.border));
        }
        if !title.is_empty() {
            painter.text(pos2(x + 8.0, rect.center().y), Align2::LEFT_CENTER, *title, font.clone(), p.text_muted);
        }
        x += cw;
    }
    painter.hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, p.border));
    let mut clicked = false;
    if let Some(link) = link {
        let galley = ui.fonts_mut(|f| f.layout_no_wrap(link.to_string(), font.clone(), p.info));
        let lw = galley.size().x + 16.0;
        let lrect = Rect::from_min_max(pos2(rect.right() - lw, rect.top()), pos2(rect.right(), rect.bottom() - 1.0));
        // `scope_id` is shared by sibling tables (frame children of one parent): use an auto id.
        let resp = ui.interact(lrect, ui.auto_id_with(("table_link", link)), Sense::click());
        ui.painter().rect_filled(lrect.shrink(1.0), 0.0, p.input);
        let color = if resp.hovered() { p.text } else { p.info };
        ui.painter().text(lrect.center(), Align2::CENTER_CENTER, link, font, color);
        clicked = resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked();
    }
    clicked
}

/// One table row: allocates it, paints the hover background, column dividers and the bottom
/// separator. Returns the cell rects and whether the row is hovered.
pub(crate) fn table_row(ui: &mut Ui, widths: &[f32], last: bool) -> (Vec<Rect>, bool) {
    let p = pal(ui);
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(w, ROW_H), Sense::hover());
    let hovered = ui.rect_contains_pointer(rect);
    if hovered {
        ui.painter().rect_filled(rect.shrink(0.5), 0.0, p.hover);
    }
    let mut cells = Vec::with_capacity(widths.len());
    let mut x = rect.left();
    for (i, cw) in widths.iter().enumerate() {
        let cw = if i + 1 == widths.len() { rect.right() - x } else { *cw };
        if i > 0 {
            ui.painter().vline(x, rect.y_range(), Stroke::new(1.0, p.border));
        }
        cells.push(Rect::from_min_size(pos2(x, rect.top()), vec2(cw, ROW_H)));
        x += cw;
    }
    if !last {
        ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, p.border));
    }
    (cells, hovered)
}

/// Hover-only "×" at the right end of a row. Returns true when clicked.
pub(crate) fn row_delete(ui: &mut Ui, row_right: Rect, id: egui::Id) -> bool {
    let p = pal(ui);
    let r = Rect::from_min_max(pos2(row_right.right() - DEL_W, row_right.top()), row_right.right_bottom());
    let resp = ui.interact(r, id, Sense::click());
    let color = if resp.hovered() { p.danger } else { p.text_muted };
    ui.painter().text(r.center(), Align2::CENTER_CENTER, "×", FontId::proportional(15.0), color);
    resp.on_hover_text("Delete").clicked()
}

/// Paints a subtle focus ring inside a cell while its editor has focus.
fn focus_ring(ui: &Ui, rect: Rect, resp: &Response) {
    if resp.has_focus() {
        let p = pal(ui);
        ui.painter().rect_stroke(rect.shrink(1.5), 2.0, Stroke::new(1.0, p.border_strong), egui::StrokeKind::Inside);
    }
}

/// Move keyboard focus to the text editor `id` with the cursor at the end of its text.
pub(crate) fn focus_at_end(ui: &Ui, id: egui::Id, len: usize) {
    let mut state = egui::text_edit::TextEditState::load(ui.ctx(), id).unwrap_or_default();
    state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(len))));
    state.store(ui.ctx(), id);
    ui.memory_mut(|m| m.request_focus(id));
}

/// Column widths for a key/value table: [checkbox, key, value, (description)].
fn kv_widths(total: f32, with_desc: bool) -> Vec<f32> {
    let rest = (total - CHECK_W).max(150.0);
    if with_desc { vec![CHECK_W, rest * 0.3, rest * 0.4, rest * 0.3] } else { vec![CHECK_W, rest * 0.4, rest * 0.6] }
}

/// Postman-like bordered key/value table: enable checkbox column, frameless cells, delete "×" on
/// row hover and a trailing ghost row that appends on typing. A "Bulk Edit" link in the header
/// switches to a text editor (remembered per table id). Returns true when anything changed.
pub fn kv_table(ui: &mut Ui, id: &str, rows: &mut Vec<KeyValue>, scopes: Option<&VarScopes>, with_desc: bool) -> bool {
    note_theme(ui);
    let base = ui.scope_id().with(("kv_table", id));
    let bulk_id = base.with("bulk");
    let bulk: bool = ui.data(|d| d.get_temp(bulk_id)).unwrap_or(false);
    let mut changed = false;
    let mut toggle = false;
    let font = body_font(ui);

    theme::boxed(ui).show(ui, |ui| {
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        let total = ui.available_width();
        if bulk {
            toggle = table_header(ui, &[("", total)], Some("Key-Value Edit"));
            changed |= bulk_editor(ui, id, rows, true);
            return;
        }
        let widths = kv_widths(total, with_desc);
        let mut header: Vec<(&str, f32)> = vec![("", widths[0]), ("Key", widths[1]), ("Value", widths[2])];
        if with_desc {
            header.push(("Description", widths[3]));
        }
        toggle = table_header(ui, &header, Some("Bulk Edit"));

        let mut remove = None;
        for (i, row) in rows.iter_mut().enumerate() {
            let (cells, hovered) = table_row(ui, &widths, false);
            let cb = ui.place(cells[0], egui::Checkbox::without_text(&mut row.enabled));
            changed |= cb.on_hover_text(if row.enabled { "Disable" } else { "Enable" }).changed();
            let edit = |ui: &mut Ui, c: usize, text: &mut String, hint: &str, vars: bool| {
                let mut rect = cells[c];
                if c + 1 == cells.len() {
                    rect.max.x -= DEL_W;
                }
                let resp = var_cell(
                    ui,
                    rect,
                    base.with(("cell", i, c)),
                    text,
                    if vars { scopes } else { None },
                    hint,
                    font.clone(),
                );
                focus_ring(ui, cells[c], &resp);
                resp.changed()
            };
            changed |= edit(ui, 1, &mut row.key, "Key", true);
            changed |= edit(ui, 2, &mut row.value, "Value", true);
            if with_desc {
                changed |= edit(ui, 3, &mut row.description, "Description", false);
            }
            if hovered && row_delete(ui, *cells.last().unwrap(), base.with(("del", i))) {
                remove = Some(i);
            }
        }

        // Ghost row: typing into it appends a new row and moves focus there.
        let ghost_id = base.with("ghost");
        let mut ghost: (String, String, String) = ui.data(|d| d.get_temp(ghost_id)).unwrap_or_default();
        let (cells, _) = table_row(ui, &widths, true);
        let mut typed = None;
        {
            let mut ghost_cell = |ui: &mut Ui, c: usize, text: &mut String, hint: &str| {
                let resp = var_cell(ui, cells[c], base.with(("ghost", c)), text, None, hint, font.clone());
                focus_ring(ui, cells[c], &resp);
                if resp.changed() && !text.is_empty() {
                    typed = Some(c);
                }
            };
            ghost_cell(ui, 1, &mut ghost.0, "Key");
            ghost_cell(ui, 2, &mut ghost.1, "Value");
            if with_desc {
                ghost_cell(ui, 3, &mut ghost.2, "Description");
            }
        }
        if let Some(c) = typed {
            let (k, v, d) = std::mem::take(&mut ghost);
            let len = [&k, &v, &d][c - 1].chars().count();
            let mut kv = KeyValue::new(k, v);
            kv.description = d;
            rows.push(kv);
            changed = true;
            focus_at_end(ui, base.with(("cell", rows.len() - 1, c)), len);
        }
        ui.data_mut(|d| d.insert_temp(ghost_id, ghost));

        if let Some(i) = remove {
            rows.remove(i);
            changed = true;
        }
    });
    if toggle {
        ui.data_mut(|d| d.insert_temp(bulk_id, !bulk));
    }
    changed
}

/// "key: value" per line editor. Lines starting with `//` are disabled rows.
#[allow(dead_code)]
pub fn bulk_edit(ui: &mut Ui, id: &str, rows: &mut Vec<KeyValue>) -> bool {
    note_theme(ui);
    theme::boxed(ui).show(ui, |ui| bulk_editor(ui, id, rows, false)).inner
}

/// Parse bulk-edit text into rows, keeping descriptions of keys found in `old`.
fn parse_bulk(text: &str, old: &[KeyValue]) -> Vec<KeyValue> {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let (enabled, l) = match l.trim_start().strip_prefix("//") {
                Some(rest) => (false, rest),
                None => (true, l),
            };
            let (k, v) = match l.find(':') {
                Some(i) => (l[..i].trim().to_string(), l[i + 1..].trim().to_string()),
                None => (l.trim().to_string(), String::new()),
            };
            // Keep descriptions of rows whose key survived the edit.
            let description = old.iter().find(|o| o.key == k).map(|o| o.description.clone()).unwrap_or_default();
            KeyValue { key: k, value: v, enabled, description }
        })
        .collect()
}

fn bulk_editor(ui: &mut Ui, id: &str, rows: &mut Vec<KeyValue>, in_box: bool) -> bool {
    let p = pal(ui);
    let edit_id = ui.make_persistent_id(("bulk_edit", id, in_box));
    // Keep the text being typed (blank lines, a key without ":" yet, ...) as long as it still
    // describes the current rows; regenerate it when the rows were changed elsewhere.
    let buf_id = edit_id.with("buffer");
    let stored: Option<String> = ui.data(|d| d.get_temp(buf_id));
    let mut text = match stored {
        Some(t) if parse_bulk(&t, rows) == *rows => t,
        _ => rows
            .iter()
            .map(|r| format!("{}{}: {}", if r.enabled { "" } else { "//" }, r.key, r.value))
            .collect::<Vec<_>>()
            .join("\n"),
    };
    let resp = ui.add(
        TextEdit::multiline(&mut text)
            .id(edit_id)
            .code_editor()
            .frame(egui::Frame::NONE)
            .margin(Margin::symmetric(10, 8))
            .hint_text(RichText::new("Rows are separated by new lines\nKeys and values are separated by :\nPrepend // to any row you want to add but keep disabled").color(p.text_faint))
            .desired_rows(6)
            .desired_width(f32::INFINITY),
    );
    let changed = resp.changed();
    if changed {
        *rows = parse_bulk(&text, rows);
    }
    ui.data_mut(|d| d.insert_temp(buf_id, text));
    changed
}

// ---------------------------------------------------------------------------------------------
// Authorization

fn auth_help(auth: &Auth) -> &'static str {
    match auth {
        Auth::Inherit => "This request uses the authorization of its parent folder or collection.",
        Auth::None => "This request does not use any authorization.",
        Auth::Basic { .. } => {
            "The Authorization header will be generated from the username and password when you send the request."
        }
        Auth::Bearer { .. } => "The Authorization header will be generated from the token when you send the request.",
        Auth::ApiKey { .. } => "The key/value pair is added as a header or query parameter when you send the request.",
    }
}

/// Auth type selector (left) + fields (right). Returns true when changed.
pub fn auth_editor(
    ui: &mut Ui,
    auth: &mut Auth,
    allow_inherit: bool,
    scopes: &VarScopes,
    effective: Option<&Auth>,
) -> bool {
    note_theme(ui);
    let p = pal(ui);
    let mut changed = false;
    let options: Vec<Auth> = {
        let mut v = vec![];
        if allow_inherit {
            v.push(Auth::Inherit);
        }
        v.extend([
            Auth::None,
            Auth::Basic { username: String::new(), password: String::new() },
            Auth::Bearer { token: String::new() },
            Auth::ApiKey { key: String::new(), value: String::new(), location: ApiKeyLocation::Header },
        ]);
        v
    };
    let avail = ui.available_width();
    let left_w = (avail * 0.32).clamp(200.0, 300.0);
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_width(left_w - 16.0);
            ui.add_space(4.0);
            theme::section_label(ui, "Auth Type");
            ui.add_space(2.0);
            egui::ComboBox::from_id_salt("auth_type").selected_text(auth.label()).width(left_w - 24.0).show_ui(
                ui,
                |ui| {
                    for opt in options {
                        let same = std::mem::discriminant(&opt) == std::mem::discriminant(auth);
                        if ui.selectable_label(same, opt.label()).clicked() && !same {
                            *auth = opt;
                            changed = true;
                        }
                    }
                },
            );
            ui.add_space(8.0);
            ui.add(egui::Label::new(RichText::new(auth_help(auth)).size(12.0).color(p.text_muted)).wrap());
        });
        // Vertical divider between the two columns.
        let (r, _) = ui.allocate_exact_size(vec2(1.0, 120.0), Sense::hover());
        ui.painter().vline(r.center().x, r.y_range(), Stroke::new(1.0, p.border));
        ui.add_space(12.0);
        ui.vertical(|ui| {
            ui.add_space(4.0);
            let label_w = 90.0;
            let field_w = (ui.available_width() - label_w - 16.0).clamp(160.0, 420.0);
            let label = |ui: &mut Ui, text: &str| {
                ui.add_sized([label_w, 26.0], egui::Label::new(RichText::new(text).color(p.text_muted)));
            };
            match auth {
                Auth::Inherit => {
                    let text = match effective {
                        Some(Auth::None) | None => "No auth configured on parent folders or collection.".to_string(),
                        Some(a) => format!("Using {} from parent.", a.label()),
                    };
                    ui.label(RichText::new(text).color(p.text_muted));
                }
                Auth::None => {
                    ui.label(RichText::new("No authorization will be sent.").color(p.text_faint));
                }
                Auth::Basic { username, password } => {
                    egui::Grid::new("basic").num_columns(2).spacing([8.0, 8.0]).show(ui, |ui| {
                        label(ui, "Username");
                        changed |= var_line(ui, username, scopes, "Username", field_w).changed();
                        ui.end_row();
                        label(ui, "Password");
                        changed |= var_line(ui, password, scopes, "Password", field_w).changed();
                        ui.end_row();
                    });
                }
                Auth::Bearer { token } => {
                    egui::Grid::new("bearer").num_columns(2).spacing([8.0, 8.0]).show(ui, |ui| {
                        label(ui, "Token");
                        changed |= var_line(ui, token, scopes, "Token", field_w).changed();
                        ui.end_row();
                    });
                }
                Auth::ApiKey { key, value, location } => {
                    egui::Grid::new("apikey").num_columns(2).spacing([8.0, 8.0]).show(ui, |ui| {
                        label(ui, "Key");
                        changed |= var_line(ui, key, scopes, "X-API-Key", field_w).changed();
                        ui.end_row();
                        label(ui, "Value");
                        changed |= var_line(ui, value, scopes, "Value", field_w).changed();
                        ui.end_row();
                        label(ui, "Add to");
                        let text = match location {
                            ApiKeyLocation::Header => "Header",
                            ApiKeyLocation::Query => "Query Params",
                        };
                        egui::ComboBox::from_id_salt("apikey_loc").selected_text(text).width(field_w).show_ui(
                            ui,
                            |ui| {
                                changed |= ui.selectable_value(location, ApiKeyLocation::Header, "Header").changed();
                                changed |=
                                    ui.selectable_value(location, ApiKeyLocation::Query, "Query Params").changed();
                            },
                        );
                        ui.end_row();
                    });
                }
            }
        });
    });
    changed
}

// ---------------------------------------------------------------------------------------------
// Misc

/// Split "Headers (9)" into ("Headers", Some(9)).
fn split_count(label: &str) -> (&str, Option<usize>) {
    if let Some(rest) = label.strip_suffix(')')
        && let Some(i) = rest.rfind(" (")
        && let Ok(n) = rest[i + 2..].parse::<usize>()
    {
        return (&rest[..i], Some(n));
    }
    (label, None)
}

/// Postman-style tab strip (plain labels, orange underline on the active one). Labels built with
/// [`count_label`] show their count in green. Returns true if the selection changed.
pub fn pane_tabs<T: PartialEq + Copy>(ui: &mut Ui, current: &mut T, items: &[(T, String)]) -> bool {
    note_theme(ui);
    let parsed: Vec<(T, &str, Option<usize>)> = items
        .iter()
        .map(|(v, l)| {
            let (name, n) = split_count(l);
            (*v, name, n)
        })
        .collect();
    theme::underline_tabs(ui, current, &parsed)
}

pub fn human_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.2} MB", bytes as f64 / 1024.0 / 1024.0)
    }
}

pub fn human_duration(d: std::time::Duration) -> String {
    let ms = d.as_secs_f64() * 1000.0;
    if ms < 1000.0 { format!("{ms:.0} ms") } else { format!("{:.2} s", ms / 1000.0) }
}

pub fn count_label(name: &str, n: usize) -> String {
    if n == 0 { name.to_string() } else { format!("{name} ({n})") }
}

/// Frameless link-styled button (info color, text color on hover).
pub(crate) fn link_button(ui: &mut Ui, text: &str) -> Response {
    let p = pal(ui);
    let font = FontId::proportional(12.5);
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(text.to_string(), font.clone(), p.info));
    let (rect, resp) = ui.allocate_exact_size(galley.size() + vec2(4.0, 6.0), Sense::click());
    let color = if resp.hovered() { p.text } else { p.info };
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, text, font, color);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Frameless editor in a table cell (exposed for other editors of this crate).
pub(crate) fn table_cell_edit(
    ui: &mut Ui,
    rect: Rect,
    id: egui::Id,
    text: &mut String,
    scopes: Option<&VarScopes>,
    hint: &str,
) -> Response {
    let font = body_font(ui);
    let resp = var_cell(ui, rect, id, text, scopes, hint, font);
    focus_ring(ui, rect, &resp);
    resp
}

/// Frameless variable-highlighting URL field placed in `rect` (URL bars).
pub(crate) fn url_cell(
    ui: &mut Ui,
    rect: Rect,
    id: egui::Id,
    text: &mut String,
    scopes: &VarScopes,
    hint: &str,
) -> Response {
    note_theme(ui);
    let font = FontId::proportional(13.5);
    var_cell(ui, rect, id, text, Some(scopes), hint, font)
}
