//! Reusable widgets: key/value tables, highlighted editors, auth editor, badges.

use crate::highlight::{Lang, highlight};
use egui::text::LayoutJob;
use egui::{Color32, FontId, RichText, TextEdit, Ui};
use postman_core::model::*;
use postman_core::vars::VarScopes;
use std::sync::Arc;

pub fn method_color(method: &str) -> Color32 {
    match method {
        "GET" => Color32::from_rgb(80, 190, 120),
        "POST" => Color32::from_rgb(235, 170, 60),
        "PUT" => Color32::from_rgb(80, 150, 230),
        "PATCH" => Color32::from_rgb(170, 120, 230),
        "DELETE" => Color32::from_rgb(230, 90, 90),
        "HEAD" | "OPTIONS" => Color32::from_rgb(120, 180, 200),
        _ => Color32::from_rgb(150, 150, 150),
    }
}

pub fn kind_color(kind: &RequestKind) -> Color32 {
    match kind {
        RequestKind::Http(h) => method_color(&h.method.to_uppercase()),
        RequestKind::GraphQl(_) => Color32::from_rgb(225, 0, 152),
        RequestKind::WebSocket(_) | RequestKind::SocketIo(_) => Color32::from_rgb(100, 170, 255),
        RequestKind::Sse(_) => Color32::from_rgb(120, 200, 200),
        RequestKind::Mqtt(_) => Color32::from_rgb(160, 110, 230),
        RequestKind::Tcp(_) | RequestKind::Udp(_) => Color32::from_rgb(180, 180, 120),
        RequestKind::Grpc(_) => Color32::from_rgb(70, 190, 170),
    }
}

/// Fixed-width colored badge (method or protocol).
pub fn badge(ui: &mut Ui, kind: &RequestKind) {
    let text = kind.badge();
    let short: String = if text.len() > 6 { text[..6].to_string() } else { text };
    ui.add_sized(
        [44.0, 14.0],
        egui::Label::new(RichText::new(short).monospace().size(10.5).strong().color(kind_color(kind))),
    );
}

pub fn mono(ui: &Ui) -> FontId {
    egui::TextStyle::Monospace.resolve(ui.style())
}

fn body_font(ui: &Ui) -> FontId {
    egui::TextStyle::Body.resolve(ui.style())
}

/// Single-line text field that colors `{{variables}}` (green = defined, red = unknown).
pub fn var_line(ui: &mut Ui, text: &mut String, scopes: &VarScopes, hint: &str, width: f32) -> egui::Response {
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
        TextEdit::singleline(text).hint_text(hint.to_string()).desired_width(width).layouter(&mut layouter),
    );
    var_tooltip(resp, text, scopes)
}

/// Shows resolved values of variables used in `text` on hover.
pub fn var_tooltip(resp: egui::Response, text: &str, scopes: &VarScopes) -> egui::Response {
    let vars = postman_core::vars::find_vars(text);
    if vars.is_empty() {
        return resp;
    }
    resp.on_hover_ui(|ui| {
        for (_, name) in vars {
            match scopes.lookup(&name) {
                Some((v, scope)) => {
                    ui.label(format!("{name} = {v}  ({})", scope.label()));
                }
                None if name.starts_with('$') => {
                    ui.label(format!("{name}  (dynamic)"));
                }
                None => {
                    ui.colored_label(Color32::from_rgb(240, 90, 90), format!("{name} is not defined"));
                }
            }
        }
    })
}

/// Multi-line code editor with highlighting.
pub fn code_editor(
    ui: &mut Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    text: &mut String,
    lang: Lang,
    scopes: Option<&VarScopes>,
    rows: usize,
) -> egui::Response {
    let dark = ui.visuals().dark_mode;
    let font = mono(ui);
    let mut layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, wrap: f32| -> Arc<egui::Galley> {
        let mut job = highlight(buf.as_str(), lang, dark, font.clone(), scopes);
        job.wrap.max_width = wrap;
        ui.fonts_mut(|f| f.layout_job(job))
    };
    ui.add(
        TextEdit::multiline(text)
            .id_salt(id)
            .code_editor()
            .desired_rows(rows)
            .desired_width(f32::INFINITY)
            .lock_focus(true)
            .layouter(&mut layouter),
    )
}

/// Read-only, selectable highlighted text (response bodies). Highlighting is cached per text.
pub fn code_view(ui: &mut Ui, id: impl std::hash::Hash + std::fmt::Debug, text: &str, lang: Lang) {
    let dark = ui.visuals().dark_mode;
    let font = mono(ui);
    let mut layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, wrap: f32| -> Arc<egui::Galley> {
        let mut job = cached_highlight(ui.ctx(), buf.as_str(), lang, dark, font.clone());
        job.wrap.max_width = wrap;
        ui.fonts_mut(|f| f.layout_job(job))
    };
    let mut view = text;
    ui.add(
        TextEdit::multiline(&mut view)
            .id_salt(id)
            .code_editor()
            .desired_width(f32::INFINITY)
            .frame(egui::Frame::NONE)
            .layouter(&mut layouter),
    );
}

#[derive(Default)]
struct Highlighter;

impl egui::cache::ComputerMut<(&str, Lang, bool, &FontId), LayoutJob> for Highlighter {
    fn compute(&mut self, (text, lang, dark, font): (&str, Lang, bool, &FontId)) -> LayoutJob {
        if text.len() > 512 * 1024 {
            // Too large to colorize cheaply: plain text.
            return LayoutJob::simple(
                text.to_string(),
                font.clone(),
                if dark { Color32::LIGHT_GRAY } else { Color32::DARK_GRAY },
                f32::INFINITY,
            );
        }
        highlight(text, lang, dark, font.clone(), None)
    }
}

type HighlightCache = egui::cache::FrameCache<LayoutJob, Highlighter>;

fn cached_highlight(ctx: &egui::Context, text: &str, lang: Lang, dark: bool, font: FontId) -> LayoutJob {
    ctx.memory_mut(|m| m.caches.cache::<HighlightCache>().get((text, lang, dark, &font)).clone())
}

/// Postman-like key/value table with enable checkbox, delete button and a trailing "ghost" row.
/// Returns true when anything changed.
pub fn kv_table(ui: &mut Ui, id: &str, rows: &mut Vec<KeyValue>, scopes: Option<&VarScopes>, with_desc: bool) -> bool {
    let mut changed = false;
    let mut remove = None;
    let empty = VarScopes::default();
    let scopes = scopes.unwrap_or(&empty);
    let avail = ui.available_width();
    let col = if with_desc { (avail - 110.0) / 3.0 } else { (avail - 90.0) / 2.0 };
    egui::Grid::new(id).num_columns(if with_desc { 5 } else { 4 }).spacing([6.0, 4.0]).striped(false).show(ui, |ui| {
        ui.label("");
        ui.weak("Key");
        ui.weak("Value");
        if with_desc {
            ui.weak("Description");
        }
        ui.label("");
        ui.end_row();
        for (i, row) in rows.iter_mut().enumerate() {
            ui.push_id(i, |ui| {
                changed |= ui.checkbox(&mut row.enabled, "").changed();
            });
            changed |= var_line(ui, &mut row.key, scopes, "Key", col).changed();
            changed |= var_line(ui, &mut row.value, scopes, "Value", col).changed();
            if with_desc {
                changed |= ui
                    .add_sized([col, 20.0], TextEdit::singleline(&mut row.description).hint_text("Description"))
                    .changed();
            }
            if ui.small_button("×").on_hover_text("Remove").clicked() {
                remove = Some(i);
            }
            ui.end_row();
        }
        // Ghost row: typing into it appends a new row.
        let ghost_id = ui.scope_id().with(id).with("ghost");
        let mut ghost: (String, String) = ui.data(|d| d.get_temp(ghost_id)).unwrap_or_default();
        ui.label("");
        let h = ui.spacing().interact_size.y;
        let k = ui.add_sized([col, h], TextEdit::singleline(&mut ghost.0).hint_text("Add key"));
        let v = ui.add_sized([col, h], TextEdit::singleline(&mut ghost.1).hint_text("Value"));
        if with_desc {
            ui.label("");
        }
        ui.label("");
        ui.end_row();
        if (k.changed() || v.changed()) && (!ghost.0.is_empty() || !ghost.1.is_empty()) {
            rows.push(KeyValue::new(std::mem::take(&mut ghost.0), std::mem::take(&mut ghost.1)));
            changed = true;
            // Keep typing in the new row.
            if k.changed() {
                ui.memory_mut(|m| m.request_focus(k.id));
            }
        }
        ui.data_mut(|d| d.insert_temp(ghost_id, ghost));
    });
    if let Some(i) = remove {
        rows.remove(i);
        changed = true;
    }
    changed
}

/// "key: value" per line editor. Lines starting with `//` are disabled rows.
pub fn bulk_edit(ui: &mut Ui, id: &str, rows: &mut Vec<KeyValue>) -> bool {
    let mut text: String = rows
        .iter()
        .map(|r| format!("{}{}: {}", if r.enabled { "" } else { "//" }, r.key, r.value))
        .collect::<Vec<_>>()
        .join("\n");
    let resp =
        ui.add(TextEdit::multiline(&mut text).id_salt(id).code_editor().desired_rows(6).desired_width(f32::INFINITY));
    if resp.changed() {
        *rows = text
            .lines()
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
                KeyValue { key: k, value: v, enabled, description: String::new() }
            })
            .collect();
        true
    } else {
        false
    }
}

/// Auth type selector + fields. Returns true when changed.
pub fn auth_editor(
    ui: &mut Ui,
    auth: &mut Auth,
    allow_inherit: bool,
    scopes: &VarScopes,
    effective: Option<&Auth>,
) -> bool {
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
    ui.horizontal(|ui| {
        ui.label("Type");
        egui::ComboBox::from_id_salt("auth_type").selected_text(auth.label()).width(180.0).show_ui(ui, |ui| {
            for opt in options {
                let same = std::mem::discriminant(&opt) == std::mem::discriminant(auth);
                if ui.selectable_label(same, opt.label()).clicked() && !same {
                    *auth = opt;
                    changed = true;
                }
            }
        });
    });
    ui.add_space(6.0);
    let w = 320.0;
    match auth {
        Auth::Inherit => {
            let text = match effective {
                Some(Auth::None) | None => "No auth configured on parent folders or collection.".to_string(),
                Some(a) => format!("Using {} from parent.", a.label()),
            };
            ui.weak(text);
        }
        Auth::None => {
            ui.weak("This request does not use any authorization.");
        }
        Auth::Basic { username, password } => {
            egui::Grid::new("basic").num_columns(2).show(ui, |ui| {
                ui.label("Username");
                changed |= var_line(ui, username, scopes, "", w).changed();
                ui.end_row();
                ui.label("Password");
                changed |= var_line(ui, password, scopes, "", w).changed();
                ui.end_row();
            });
        }
        Auth::Bearer { token } => {
            ui.horizontal(|ui| {
                ui.label("Token");
                changed |= var_line(ui, token, scopes, "", w * 1.5).changed();
            });
        }
        Auth::ApiKey { key, value, location } => {
            egui::Grid::new("apikey").num_columns(2).show(ui, |ui| {
                ui.label("Key");
                changed |= var_line(ui, key, scopes, "X-API-Key", w).changed();
                ui.end_row();
                ui.label("Value");
                changed |= var_line(ui, value, scopes, "", w).changed();
                ui.end_row();
                ui.label("Add to");
                ui.horizontal(|ui| {
                    changed |= ui.radio_value(location, ApiKeyLocation::Header, "Header").changed();
                    changed |= ui.radio_value(location, ApiKeyLocation::Query, "Query Params").changed();
                });
                ui.end_row();
            });
        }
    }
    changed
}

/// Horizontal tab strip; returns true if selection changed.
pub fn pane_tabs<T: PartialEq + Copy>(ui: &mut Ui, current: &mut T, items: &[(T, String)]) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        for (value, label) in items {
            if ui.selectable_label(*current == *value, label.as_str()).clicked() && *current != *value {
                *current = *value;
                changed = true;
            }
        }
    });
    changed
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

pub fn status_color(status: u16) -> Color32 {
    match status {
        200..=299 => Color32::from_rgb(80, 190, 120),
        300..=399 => Color32::from_rgb(80, 150, 230),
        400..=499 => Color32::from_rgb(235, 150, 60),
        _ => Color32::from_rgb(230, 80, 80),
    }
}

pub fn count_label(name: &str, n: usize) -> String {
    if n == 0 { name.to_string() } else { format!("{name} ({n})") }
}
