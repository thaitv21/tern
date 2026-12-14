//! Reusable widgets: key/value tables, highlighted editors, auth editor, badges.

use crate::highlight::{Lang, Spans, highlight, highlight_spans, spans_job};
use crate::theme::icon;
use crate::theme::{self, pal};
use egui::text::{CCursor, CCursorRange, LayoutJob};
use egui::{Align2, Color32, FontId, Margin, Rect, Response, RichText, Sense, Stroke, TextEdit, Ui, pos2, vec2};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tern_core::model::*;
use tern_core::vars::VarScopes;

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

/// Badge color for any request kind, for the current theme (see [`theme::kind_color`]).
#[allow(dead_code)]
pub fn kind_color(kind: &RequestKind) -> Color32 {
    theme::kind_color(kind, is_dark())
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
            .align(egui::Align2::LEFT_CENTER)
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
        .align(egui::Align2::LEFT_CENTER)
        .id(id)
        .hint_text(RichText::new(hint).color(p.text_faint).font(font.clone()))
        .font(font)
        .frame(egui::Frame::NONE.inner_margin(Margin::symmetric(8, 0)))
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
    let vars = tern_core::vars::find_vars(text);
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

/// Read-only texts up to this size use a regular `TextEdit` (keyboard selection, ...); larger ones
/// use the virtualized viewer, which only lays out the lines in view.
const SMALL_VIEW_BYTES: usize = 32 * 1024;
/// Read-only texts larger than this are shown as plain text (no colors).
const HIGHLIGHT_LIMIT: usize = 512 * 1024;
/// A line that wraps is laid out in blocks of at most about this many bytes, so that a huge
/// single-line body never becomes one giant galley.
const BLOCK_BYTES: usize = 4096;
/// Cached highlighting / line layout unused for this many passes is dropped.
const CACHE_KEEP_PASSES: u64 = 600;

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

/// Paint right-aligned line numbers next to each logical line of `galley` that is in view.
fn paint_gutter(ui: &Ui, galley: &egui::Galley, galley_pos: egui::Pos2, gutter: Rect, clip: Rect) {
    let p = pal(ui);
    let font = gutter_font(ui);
    let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(clip.expand2(vec2(gutter.width() + 8.0, 0.0))));
    // Only lay out numbers in view: inside a scroll area the text clip rect is the whole text.
    let clip = clip.intersect(ui.clip_rect());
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

/// A highlighted text of an editor / small viewer and its last layout.
struct JobEntry {
    used: u64,
    /// Content key (text, language, theme, font).
    key: u64,
    /// Distinct `{{variables}}` of the text and whether they were defined when highlighted.
    vars: Vec<(String, bool)>,
    /// Wrap width of `galley`.
    wrap: f32,
    /// The highlighted text laid out (its job is reused for other wrap widths). `None` after
    /// egui's galley cache was reset.
    galley: Option<Arc<egui::Galley>>,
}

/// Per-widget caches of the code editors and viewers (highlighted layout jobs and galleys, line
/// structure of large texts, line positions). Entries unused for [`CACHE_KEEP_PASSES`] passes
/// are dropped.
#[derive(Default)]
struct CodeCache {
    pass: u64,
    /// A tiny galley from egui's galley cache: when egui hands out a different one, its cache was
    /// reset (font atlas rebuilt, fonts or pixels-per-point changed) and the galleys kept here
    /// may point into a stale atlas.
    canary: Option<Arc<egui::Galley>>,
    jobs: HashMap<egui::Id, JobEntry>,
    docs: HashMap<egui::Id, (u64, Arc<CodeDoc>)>,
    layouts: HashMap<egui::Id, (u64, Arc<CodeLayout>)>,
}

impl egui::cache::CacheTrait for CodeCache {
    fn update(&mut self) {
        self.pass += 1;
        let pass = self.pass;
        let keep = |used: u64| used + CACHE_KEEP_PASSES >= pass;
        self.jobs.retain(|_, e| keep(e.used));
        self.docs.retain(|_, e| keep(e.0));
        self.layouts.retain(|_, e| keep(e.0));
    }

    fn len(&self) -> usize {
        self.jobs.len() + self.docs.len() + self.layouts.len()
    }
}

fn with_cache<R>(ctx: &egui::Context, f: impl FnOnce(&mut CodeCache) -> R) -> R {
    ctx.memory_mut(|m| f(m.caches.cache::<CodeCache>()))
}

/// Galley of `text` (whose content key is `key`), wrapped at `wrap`, cached under `id`.
/// `make` (highlighting) only runs when the key changes or a `{{variable}}` of the text got
/// (un)defined in `scopes`; a new wrap width only re-lays out. Unchanged text costs neither
/// highlighting nor egui hashing the whole job.
fn cached_galley(
    ui: &Ui,
    id: egui::Id,
    key: u64,
    wrap: f32,
    text: &str,
    scopes: Option<&VarScopes>,
    make: impl FnOnce() -> LayoutJob,
) -> Arc<egui::Galley> {
    let canary = ui.fonts_mut(|f| f.layout_no_wrap("tern-canary".into(), FontId::monospace(9.0), Color32::WHITE));
    let hit = with_cache(ui.ctx(), |c| {
        if !c.canary.as_ref().is_some_and(|k| Arc::ptr_eq(k, &canary)) {
            c.canary = Some(canary);
            for e in c.jobs.values_mut() {
                e.galley = None;
            }
        }
        let pass = c.pass;
        let e = c.jobs.get_mut(&id).filter(|e| {
            e.key == key && scopes.is_none_or(|s| e.vars.iter().all(|(name, def)| s.is_defined(name) == *def))
        })?;
        e.used = pass;
        let galley = e.galley.as_ref()?;
        Some(if e.wrap == wrap { Ok(Arc::clone(galley)) } else { Err(Arc::clone(&galley.job)) })
    });
    let mut job = match hit {
        Some(Ok(galley)) => return galley,
        // Same text, other wrap width: re-lay out the highlighted job.
        Some(Err(job)) => LayoutJob::clone(&job),
        None => make(),
    };
    job.wrap.max_width = wrap;
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let mut vars: Vec<(String, bool)> = Vec::new();
    if let Some(s) = scopes {
        for (_, name) in tern_core::vars::find_vars(text) {
            if !vars.iter().any(|(n, _)| *n == name) {
                let def = s.is_defined(&name);
                vars.push((name, def));
            }
        }
    }
    with_cache(ui.ctx(), |c| {
        let entry = JobEntry { used: c.pass, key, vars, wrap, galley: Some(Arc::clone(&galley)) };
        c.jobs.insert(id, entry);
    });
    galley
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
    let job_id = ui.make_persistent_id(("code_editor_job", &id));
    // Highlighting is redone only when the text, theme or a used variable's state changes.
    let mut layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, wrap: f32| -> Arc<egui::Galley> {
        let text = buf.as_str();
        let key = egui::util::hash((text, lang, dark, &font, scopes.is_some()));
        cached_galley(ui, job_id, key, wrap, text, scopes, || highlight(text, lang, dark, font.clone(), scopes))
    };
    theme::boxed(ui)
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                let (gutter, _) = ui.allocate_exact_size(vec2(gutter_w, 1.0), Sense::hover());
                let out = TextEdit::multiline(text)
                    .id_salt(id)
                    .code_editor()
                    .frame(egui::Frame::NONE.inner_margin(Margin::symmetric(4, 6)))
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
/// Large texts are virtualized: only the lines in view are laid out and painted.
pub fn code_view(ui: &mut Ui, id: impl std::hash::Hash + std::fmt::Debug, text: &str, lang: Lang) {
    code_view_keyed(ui, id, text, lang, egui::util::hash(text));
}

/// [`code_view`] for callers that know when `text` changes: `key` must change whenever the
/// text does, which saves hashing a large text every frame.
pub fn code_view_keyed(ui: &mut Ui, id: impl std::hash::Hash + std::fmt::Debug, text: &str, lang: Lang, key: u64) {
    note_theme(ui);
    if text.len() <= SMALL_VIEW_BYTES {
        small_code_view(ui, id, text, lang, key);
    } else {
        large_code_view(ui, id, text, lang, key);
    }
}

/// Read-only `TextEdit` with cached highlighting (small texts).
fn small_code_view(ui: &mut Ui, id: impl std::hash::Hash + std::fmt::Debug, text: &str, lang: Lang, key: u64) {
    let dark = ui.visuals().dark_mode;
    let font = mono(ui);
    let gutter_w = gutter_width(ui, line_count(text));
    let job_id = ui.make_persistent_id(("code_view_job", &id));
    let job_key = egui::util::hash((key, text.len(), lang, dark, &font));
    let mut layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, wrap: f32| -> Arc<egui::Galley> {
        cached_galley(ui, job_id, job_key, wrap, buf.as_str(), None, || {
            highlight(buf.as_str(), lang, dark, font.clone(), None)
        })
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
                .frame(egui::Frame::NONE.inner_margin(Margin::symmetric(4, 6)))
                .layouter(&mut layouter)
                .show(ui);
            paint_gutter(ui, &out.galley, out.galley_pos, gutter, out.text_clip_rect);
        });
    });
}

/// Line structure and token spans of a large read-only text.
struct CodeDoc {
    key: u64,
    /// Byte range of each line, without its line break (`\n` or `\r\n`).
    lines: Vec<(usize, usize)>,
    /// Token spans of the whole text; empty when it is shown plain.
    spans: Spans,
}

impl CodeDoc {
    fn new(text: &str, lang: Lang, key: u64) -> CodeDoc {
        let base = text.as_ptr() as usize;
        let lines = text
            .split('\n')
            .map(|l| {
                let start = l.as_ptr() as usize - base;
                (start, start + l.strip_suffix('\r').unwrap_or(l).len())
            })
            .collect();
        let spans = if text.len() <= HIGHLIGHT_LIMIT { highlight_spans(text, lang, None) } else { Vec::new() };
        CodeDoc { key, lines, spans }
    }

    /// Layout job of `text[range]`, wrapped at `wrap`.
    fn job(&self, text: &str, range: std::ops::Range<usize>, wrap: f32, dark: bool, font: &FontId) -> LayoutJob {
        let mut job = spans_job(text, &self.spans, range, dark, font);
        job.wrap.max_width = wrap;
        job
    }
}

/// A piece of a line laid out as one galley: a whole line, or a part of a long wrapping line.
#[derive(Clone, Copy)]
struct Block {
    start: usize,
    end: usize,
    line: usize,
    /// First block of its line (gets the line number).
    first: bool,
    /// Last block of its line (followed by the line break).
    last: bool,
}

/// Blocks of a [`CodeDoc`] for one wrap width, with their vertical positions.
struct CodeLayout {
    key: u64,
    /// Key of `widths` (document and font): they are reused when only the wrap width changes.
    widths_key: u64,
    /// Estimated width of each line (an upper bound, see [`TextWidths`]).
    widths: Arc<Vec<f32>>,
    blocks: Vec<Block>,
    /// Top of each block relative to the text origin, plus the total height at the end.
    tops: Vec<f32>,
}

/// Generous estimate (an upper bound) of the laid-out width of a text in a monospace font,
/// without laying it out: printable ASCII is exact, other characters use their glyph advance
/// (looked up once per character) plus a small margin, tabs and control characters count extra.
struct TextWidths<F: FnMut(char) -> f32> {
    char_w: f32,
    /// Advance of a non-ASCII character, `0.0` when unknown.
    glyph_w: F,
    known: HashMap<char, f32>,
}

impl<F: FnMut(char) -> f32> TextWidths<F> {
    fn new(char_w: f32, glyph_w: F) -> Self {
        TextWidths { char_w, glyph_w, known: HashMap::new() }
    }

    fn width(&mut self, s: &str) -> f32 {
        let cw = self.char_w;
        if s.bytes().all(|b| (0x20..0x7f).contains(&b)) {
            return s.len() as f32 * cw;
        }
        let mut w = 0.0;
        for c in s.chars() {
            w += match c {
                ' '..='~' => cw,
                '\t' => 8.0 * cw,
                c if c.is_control() => 2.5 * cw,
                c => *self.known.entry(c).or_insert_with(|| {
                    let g = (self.glyph_w)(c);
                    // Missing glyphs (tofu) and zero-width marks: assume something wide.
                    if g > 0.0 { g.max(cw) } else { 2.5 * cw }
                }),
            };
        }
        // Shaping and fallback-font metrics may differ slightly from the sum of advances.
        w * 1.03 + cw
    }
}

/// End of the block starting at `start` of a long line ending at `end`: at most [`BLOCK_BYTES`]
/// bytes, preferably just after a space or comma.
fn block_end(text: &str, start: usize, end: usize) -> usize {
    if end - start <= BLOCK_BYTES {
        return end;
    }
    let mut cut = start + BLOCK_BYTES;
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    let window = &text.as_bytes()[cut.saturating_sub(256).max(start + 1)..cut];
    match window.iter().rposition(|b| matches!(b, b' ' | b',')) {
        Some(i) => cut - window.len() + i + 1,
        None => cut,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_layout(
    ui: &Ui,
    doc: &CodeDoc,
    text: &str,
    wrap: f32,
    row_h: f32,
    char_w: f32,
    dark: bool,
    font: &FontId,
    key: u64,
    (widths_key, widths): (u64, Option<Arc<Vec<f32>>>),
) -> CodeLayout {
    let mut est = TextWidths::new(char_w, |c| ui.fonts_mut(|f| f.glyph_width(font, c)));
    // Line widths do not depend on the wrap width: estimated once per text and font.
    let widths = widths
        .unwrap_or_else(|| Arc::new(doc.lines.iter().map(|&(start, end)| est.width(&text[start..end])).collect()));
    let mut blocks = Vec::with_capacity(doc.lines.len());
    let mut tops = Vec::with_capacity(doc.lines.len() + 1);
    // Safety margin: anything estimated within two columns of the edge is measured.
    let max_w = wrap - 2.0 * char_w;
    let mut y = 0.0;
    for (line, &(start, end)) in doc.lines.iter().enumerate() {
        if widths[line] <= max_w {
            blocks.push(Block { start, end, line, first: true, last: true });
            tops.push(y);
            y += row_h;
            continue;
        }
        // A line that wraps: split it into blocks and measure those that wrap themselves.
        let mut s = start;
        while s < end {
            let e = block_end(text, s, end);
            let h = if est.width(&text[s..e]) <= max_w {
                row_h
            } else {
                let job = doc.job(text, s..e, wrap, dark, font);
                ui.fonts_mut(|f| f.layout_job(job)).size().y.max(row_h)
            };
            blocks.push(Block { start: s, end: e, line, first: s == start, last: e == end });
            tops.push(y);
            y += h;
            s = e;
        }
    }
    tops.push(y);
    CodeLayout { key, widths_key, widths, blocks, tops }
}

/// Text selection of a large code view, as byte offsets into the text.
#[derive(Clone, Copy, Default)]
struct ViewSelection {
    doc: u64,
    anchor: usize,
    head: usize,
}

impl ViewSelection {
    fn range(&self) -> std::ops::Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }
}

fn byte_of_char(s: &str, chars: usize) -> usize {
    s.char_indices().nth(chars).map(|(i, _)| i).unwrap_or(s.len())
}

/// Byte range of the word around the cursor at byte `at` of `text` (a char boundary), as a
/// double-click selects it in a `TextEdit`: egui's word boundaries within the line.
fn word_at(text: &str, at: usize) -> std::ops::Range<usize> {
    use egui::text_selection::text_cursor_state::{ccursor_next_word, ccursor_previous_word};
    let line_start = text[..at].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let line_end = text[at..].find('\n').map(|i| at + i).unwrap_or(text.len());
    let line = &text[line_start..line_end];
    let cursor = CCursor::new(line[..at - line_start].chars().count());
    let start = byte_of_char(line, ccursor_previous_word(line, cursor).index.0);
    let end = byte_of_char(line, ccursor_next_word(line, cursor).index.0);
    line_start + start..line_start + end.max(start)
}

/// Virtualized read-only code view: lines are split and highlighted once per text, positioned
/// once per wrap width, and only the blocks in view are laid out and painted each frame.
/// Supports mouse selection (drag, shift-click, double/triple-click), select-all and copy.
fn large_code_view(ui: &mut Ui, id: impl std::hash::Hash + std::fmt::Debug, text: &str, lang: Lang, key: u64) {
    let p = pal(ui);
    let dark = p.dark;
    let font = mono(ui);
    let view_id = ui.make_persistent_id(&id);
    // A few sampled bytes guard against a caller reusing `key` for another text of the same
    // length (the cached line offsets would not match it).
    let b = text.as_bytes();
    let sample = |at: usize| &b[at.min(b.len())..(at + 32).min(b.len())];
    let doc_key =
        egui::util::hash((key, text.len(), lang, sample(0), sample(b.len() / 2), sample(b.len().saturating_sub(32))));

    let doc = with_cache(ui.ctx(), |c| {
        let pass = c.pass;
        c.docs.get_mut(&view_id).filter(|e| e.1.key == doc_key).map(|e| {
            e.0 = pass;
            Arc::clone(&e.1)
        })
    })
    .unwrap_or_else(|| {
        let doc = Arc::new(CodeDoc::new(text, lang, doc_key));
        with_cache(ui.ctx(), |c| c.docs.insert(view_id, (c.pass, Arc::clone(&doc))));
        doc
    });

    let gutter_w = gutter_width(ui, doc.lines.len());
    let margin = vec2(4.0, 6.0);
    // Row step of a laid-out text (font row height rounded to pixels), as in a `TextEdit` galley.
    let (row_h, char_w) = ui.fonts_mut(|f| {
        let row = f.layout_no_wrap("0".into(), font.clone(), Color32::WHITE).size().y;
        (row.max(1.0), f.glyph_width(&font, 'M').max(1.0))
    });

    theme::boxed(ui).show(ui, |ui| {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            let (gutter, _) = ui.allocate_exact_size(vec2(gutter_w, 1.0), Sense::hover());
            let avail_w = ui.available_width();
            // egui rounds wrap widths to whole points.
            let wrap = (avail_w - 2.0 * margin.x).max(char_w * 8.0).round();
            let layout_key = egui::util::hash((doc_key, wrap.to_bits(), row_h.to_bits(), char_w.to_bits(), &font));
            let widths_key = egui::util::hash((doc_key, char_w.to_bits(), &font));
            let cached = with_cache(ui.ctx(), |c| {
                let pass = c.pass;
                let e = c.layouts.get_mut(&view_id)?;
                if e.1.key == layout_key {
                    e.0 = pass;
                    Some(Ok(Arc::clone(&e.1)))
                } else {
                    // Other wrap width: keep the line widths if the text and font are the same.
                    Some(Err((e.1.widths_key == widths_key).then(|| Arc::clone(&e.1.widths))))
                }
            });
            let layout = match cached {
                Some(Ok(l)) => l,
                prev => {
                    let widths = (widths_key, prev.and_then(Result::err).flatten());
                    let l = build_layout(ui, &doc, text, wrap, row_h, char_w, dark, &font, layout_key, widths);
                    let l = Arc::new(l);
                    with_cache(ui.ctx(), |c| c.layouts.insert(view_id, (c.pass, Arc::clone(&l))));
                    l
                }
            };
            let total_h = layout.tops.last().copied().unwrap_or(0.0);
            let (rect, resp) = ui.allocate_exact_size(vec2(avail_w, total_h + 2.0 * margin.y), Sense::click_and_drag());
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, "Code view"));
            let resp = resp.on_hover_cursor(egui::CursorIcon::Text);
            let origin = rect.min + margin;
            let galley_of =
                |b: &Block| ui.fonts_mut(|f| f.layout_job(doc.job(text, b.start..b.end, wrap, dark, &font)));
            let block_at = |y: f32| {
                layout.tops.partition_point(|t| *t <= y - origin.y).saturating_sub(1).min(layout.blocks.len() - 1)
            };

            // Selection input.
            let sel_id = view_id.with("selection");
            let mut sel: ViewSelection = ui.data(|d| d.get_temp(sel_id)).unwrap_or_default();
            if sel.doc != doc_key || sel.anchor.max(sel.head) > text.len() {
                sel = ViewSelection { doc: doc_key, ..Default::default() };
            }
            let pointer = ui.input(|i| i.pointer.interact_pos());
            let hit = |pos: egui::Pos2| {
                let bi = block_at(pos.y);
                let b = layout.blocks[bi];
                let c = galley_of(&b).cursor_from_pos(pos - (origin + vec2(0.0, layout.tops[bi])));
                b.start + byte_of_char(&text[b.start..b.end], c.index.0)
            };
            if let Some(pos) = pointer {
                if resp.triple_clicked() {
                    let b = layout.blocks[block_at(pos.y)];
                    let (s, e) = doc.lines[b.line];
                    sel.anchor = s;
                    sel.head = e;
                } else if resp.double_clicked() {
                    let w = word_at(text, hit(pos));
                    sel.anchor = w.start;
                    sel.head = w.end;
                } else if resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()) {
                    sel.head = hit(pos);
                    if !ui.input(|i| i.modifiers.shift) {
                        sel.anchor = sel.head;
                    }
                    resp.request_focus();
                } else if resp.dragged() {
                    sel.head = hit(pos);
                    // Scroll while dragging past the visible part.
                    let clip = ui.clip_rect();
                    let dy = if pos.y < clip.top() {
                        clip.top() - pos.y
                    } else if pos.y > clip.bottom() {
                        clip.bottom() - pos.y
                    } else {
                        0.0
                    };
                    if dy != 0.0 {
                        ui.scroll_with_delta(vec2(0.0, dy.clamp(-40.0, 40.0)));
                    }
                }
            }
            if resp.clicked_elsewhere() {
                sel.anchor = sel.head;
            }
            if resp.has_focus() {
                if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::A)) {
                    sel.anchor = 0;
                    sel.head = text.len();
                }
                let copy = ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Copy | egui::Event::Cut)));
                if let Some(selected) = text.get(sel.range()).filter(|s| copy && !s.is_empty()) {
                    ui.ctx().copy_text(selected.to_owned());
                }
            }
            ui.data_mut(|d| d.insert_temp(sel_id, sel));

            // Paint the blocks in view.
            let clip = ui.clip_rect().intersect(rect);
            if clip.is_negative() || layout.blocks.is_empty() {
                return;
            }
            let gutter_font = gutter_font(ui);
            let painter = ui.painter_at(clip.expand2(vec2(gutter_w + 8.0, 0.0)));
            let selected = sel.range();
            for bi in block_at(clip.top())..layout.blocks.len() {
                let b = layout.blocks[bi];
                let top = origin.y + layout.tops[bi];
                if top > clip.bottom() {
                    break;
                }
                let pos = pos2(origin.x, top);
                let mut galley = galley_of(&b);
                if !selected.is_empty() && selected.start <= b.end && selected.end > b.start {
                    let s = selected.start.clamp(b.start, b.end);
                    let e = selected.end.clamp(b.start, b.end);
                    let line = &text[b.start..b.end];
                    let cs = text[b.start..s].chars().count();
                    let ce = cs + line[s - b.start..e - b.start].chars().count();
                    if ce > cs {
                        egui::text_selection::visuals::paint_text_selection(
                            &mut galley,
                            ui.visuals(),
                            &egui::text::CCursorRange::two(CCursor::new(cs), CCursor::new(ce)),
                            None,
                        );
                    }
                    // The line break is selected too: show it like `TextEdit` does.
                    if b.last
                        && selected.end > b.end
                        && b.end < text.len()
                        && let Some(row) = galley.rows.last()
                    {
                        let r = row.rect().translate(pos.to_vec2());
                        let nub = Rect::from_min_size(pos2(r.right(), r.top()), vec2(r.height() * 0.5, r.height()));
                        painter.rect_filled(nub, 0.0, ui.visuals().selection.bg_fill);
                    }
                }
                if b.first {
                    painter.text(
                        pos2(gutter.right() - 8.0, top + row_h / 2.0),
                        Align2::RIGHT_CENTER,
                        (b.line + 1).to_string(),
                        gutter_font.clone(),
                        p.text_faint,
                    );
                }
                painter.galley(pos, galley, p.text);
            }
        });
    });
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
    ui.painter().text(r.center(), Align2::CENTER_CENTER, icon::X, FontId::proportional(15.0), color);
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
            .frame(egui::Frame::NONE.inner_margin(Margin::symmetric(10, 8)))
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
            egui::ComboBox::from_id_salt("auth_type")
                .icon(crate::theme::combo_caret)
                .selected_text(auth.label())
                .width(left_w - 24.0)
                .show_ui(ui, |ui| {
                    for opt in options {
                        let same = std::mem::discriminant(&opt) == std::mem::discriminant(auth);
                        if ui.selectable_label(same, opt.label()).clicked() && !same {
                            *auth = opt;
                            changed = true;
                        }
                    }
                });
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
                        egui::ComboBox::from_id_salt("apikey_loc")
                            .icon(crate::theme::combo_caret)
                            .selected_text(text)
                            .width(field_w)
                            .show_ui(ui, |ui| {
                                changed |= ui.selectable_value(location, ApiKeyLocation::Header, "Header").changed();
                                changed |=
                                    ui.selectable_value(location, ApiKeyLocation::Query, "Query Params").changed();
                            });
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doc_lines_strip_line_breaks() {
        let doc = CodeDoc::new("a\r\nbc\n\nd", Lang::Plain, 0);
        assert_eq!(doc.lines, vec![(0, 1), (3, 5), (6, 6), (7, 8)]);
        assert_eq!(CodeDoc::new("x\n", Lang::Plain, 0).lines, vec![(0, 1), (2, 2)]);
    }

    #[test]
    fn long_lines_split_into_blocks() {
        let text = "ab, ".repeat(3000);
        let mut s = 0;
        let mut ends = vec![];
        while s < text.len() {
            let e = block_end(&text, s, text.len());
            assert!(e > s && e - s <= BLOCK_BYTES);
            ends.push(e);
            s = e;
        }
        assert_eq!(*ends.last().unwrap(), text.len());
        // Cut after a separator, not inside a word.
        assert!(ends[..ends.len() - 1].iter().all(|e| matches!(text.as_bytes()[e - 1], b' ' | b',')));
        // Never inside a UTF-8 character.
        let wide = "é".repeat(5000);
        assert!(wide.is_char_boundary(block_end(&wide, 0, wide.len())));
    }

    #[test]
    fn width_estimate_is_an_upper_bound() {
        egui_kittest::Harness::new_ui(|ui| check_width_estimate(ui));
    }

    fn check_width_estimate(ui: &Ui) {
        let font = FontId::monospace(12.0);
        let char_w = ui.fonts_mut(|f| f.glyph_width(&font, 'M'));
        let mut est = TextWidths::new(char_w, |c| ui.fonts_mut(|f| f.glyph_width(&font, c)));
        assert_eq!(est.width("abc"), 3.0 * char_w);
        let mut checked = 0;
        for s in [
            "  \"name\": \"Ren\u{e9}e M\u{fc}ller \u{e0} Z\u{fc}rich, \u{f1}and\u{fa} \u{e7}a va\",",
            "\u{394}\u{3bb}\u{3c6}\u{3b1} \u{416}\u{438}\u{437}\u{43d}\u{44c} \u{2192} \u{2713}",
            "tab\there\tand\tthere",
            "e\u{301}e\u{301}e\u{301} combining marks",
            "\u{1f600}\u{1f680} emoji \u{2764}",
            "\u{0}\u{1}\u{7f} control",
        ] {
            let line = s.repeat(4);
            // The test fonts lack some glyphs (laying them out would panic).
            if !ui.fonts_mut(|f| f.has_glyphs(&font, &line.replace(|c: char| c.is_control(), ""))) {
                eprintln!("skipped {line:?}");
                continue;
            }
            checked += 1;
            let actual = ui.fonts_mut(|f| f.layout_no_wrap(line.clone(), font.clone(), Color32::WHITE)).size().x;
            assert!(est.width(&line) >= actual, "{line:?}: estimated {} < {actual}", est.width(&line));
        }
        assert!(checked >= 3, "only {checked} lines checked");
    }

    #[test]
    fn word_selection() {
        let t = "{\"name_1\": 42}\nfoo bar";
        assert_eq!(&t[word_at(t, 4)], "name_1");
        // Right after a word (as when double-clicking its right half): that word, extended to
        // the next boundary like a `TextEdit` does.
        assert_eq!(&t[word_at(t, 8)], "name_1\"");
        assert_eq!(&t[word_at(t, 12)], "42");
        assert_eq!(&t[word_at(t, 13)], "42}");
        // Lines are separate: never selects across the line break.
        assert_eq!(&t[word_at(t, 14)], "42}");
        assert_eq!(&t[word_at(t, 15)], "foo");
        assert_eq!(&t[word_at(t, 16)], "foo");
        assert_eq!(&t[word_at(t, t.len())], "bar");
        // Multi-byte characters keep byte offsets on char boundaries.
        let u = "x \u{e9}t\u{e9} y";
        assert_eq!(&u[word_at(u, 4)], "\u{e9}t\u{e9}");
    }

    /// Block heights of the virtualized view match egui's own layout of each line, at several
    /// wrap widths, and line widths are reused across wrap widths.
    #[test]
    fn layout_heights_match_egui() {
        egui_kittest::Harness::new_ui(|ui| check_layout_heights(ui));
    }

    fn check_layout_heights(ui: &Ui) {
        let font = FontId::monospace(12.0);
        let (row_h, char_w) = ui.fonts_mut(|f| {
            (f.layout_no_wrap("0".into(), font.clone(), Color32::WHITE).size().y, f.glyph_width(&font, 'M'))
        });
        let mut text = String::new();
        for i in 0..40 {
            text.push_str(&"word ".repeat(i * 3));
            text.push_str(&format!("\"caf\u{e9} {i}\": \"na\u{ef}ve r\u{e9}sum\u{e9} {}\",\r\n", "\u{e9}".repeat(i)));
            text.push_str("\t{\"key\": [1, 2, 3]}\n\n");
        }
        let doc = CodeDoc::new(&text, Lang::Json, 7);
        let mut widths = None;
        for wrap in [120.0f32, 333.0, 600.0, 2000.0] {
            let l = build_layout(ui, &doc, &text, wrap, row_h, char_w, true, &font, 1, (2, widths.clone()));
            if let Some(w) = &widths {
                assert!(Arc::ptr_eq(w, &l.widths), "line widths are reused for another wrap width");
            }
            widths = Some(Arc::clone(&l.widths));
            assert_eq!(l.tops.len(), l.blocks.len() + 1);
            for (bi, b) in l.blocks.iter().enumerate() {
                let job = doc.job(&text, b.start..b.end, wrap, true, &font);
                let h = ui.fonts_mut(|f| f.layout_job(job)).size().y.max(row_h);
                assert_eq!(l.tops[bi + 1] - l.tops[bi], h, "block {bi} at wrap {wrap}");
            }
            // Blocks cover every line, in order.
            let mut covered = vec![false; doc.lines.len()];
            for b in &l.blocks {
                covered[b.line] |= b.first;
            }
            assert!(covered.iter().all(|c| *c));
        }
    }

    /// Drag-select in the virtualized view and copy: the copied text is the selected range.
    #[test]
    fn large_view_selects_and_copies() {
        use egui::{Event, PointerButton};
        let text: String = (0..5000).map(|i| format!("line {i}\n")).collect();
        assert!(text.len() > SMALL_VIEW_BYTES);
        let mut h = egui_kittest::Harness::builder().with_size([600.0, 400.0]).build_ui(move |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                code_view(ui, "big", &text, Lang::Plain);
            });
        });
        h.run();
        let press = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        // Rows are ~14 points tall and the text starts right of the ~45 point gutter: press in
        // the left text margin of line 1, release past the end of line 3.
        h.event(Event::PointerMoved(pos2(55.0, 20.0)));
        h.event(press(pos2(55.0, 20.0), true));
        h.step();
        h.event(Event::PointerMoved(pos2(200.0, 50.0)));
        h.step();
        h.event(press(pos2(200.0, 50.0), false));
        h.step();
        h.event(Event::Copy);
        h.step();
        let copied: Vec<String> = h
            .output()
            .platform_output
            .commands
            .iter()
            .filter_map(|c| match c {
                egui::OutputCommand::CopyText(t) => Some(t.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(copied, vec!["line 0\nline 1\nline 2".to_string()]);
    }
}
