//! Response viewer for HTTP/GraphQL tabs, styled after Postman's response pane.
//!
//! Layout: a 36px top bar (Body / Cookies / Headers / Test Results / Console tabs on the left,
//! status · time · size and save/copy icons on the right), then the selected pane.
//! View preferences that are not part of `TabUi` (Pretty/Raw/Preview, format override, find bar,
//! wrapping, test filter) live in egui temp memory keyed by the tab id.

use crate::theme::icon;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use crate::highlight::{Lang, pretty_json, pretty_xml};
use crate::tab::{ResponsePane, Tab};
use crate::theme::{self, Palette, pal};
use crate::widgets::{code_view_keyed, human_duration, human_size};
use egui::{Align, Color32, FontId, Layout, Margin, RichText, Sense, Stroke, Ui, vec2};
use tern_protocols::{ErrorKind, HttpResponse, ProtocolError};
use tern_runner::pipeline::PipelineOutput;
use tern_script::ConsoleLevel;

/// Bodies larger than this are truncated for display (the full body can still be saved).
const MAX_RENDER: usize = 2 * 1024 * 1024;
const TOP_BAR_HEIGHT: f32 = 36.0;

// ---------------------------------------------------------------------------------------------
// View state (egui memory)

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
enum BodyMode {
    #[default]
    Pretty,
    Raw,
    Preview,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
enum Format {
    #[default]
    Auto,
    Json,
    Xml,
    Html,
    Text,
}

impl Format {
    fn label(self) -> &'static str {
        match self {
            Format::Auto => "Auto",
            Format::Json => "JSON",
            Format::Xml => "XML",
            Format::Html => "HTML",
            Format::Text => "Text",
        }
    }

    fn lang(self) -> Lang {
        match self {
            Format::Json => Lang::Json,
            Format::Xml | Format::Html => Lang::Xml,
            Format::Auto | Format::Text => Lang::Plain,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum TestFilter {
    #[default]
    All,
    Passed,
    Failed,
}

#[derive(Debug, Clone, Default)]
struct ViewState {
    initialized: bool,
    mode: BodyMode,
    format: Format,
    /// Auto-detected format, cached per response generation (detection may parse the body).
    detected: Option<(u64, Format)>,
    find_open: bool,
    focus_find: bool,
    find: String,
    nowrap: bool,
    test_filter: TestFilter,
}

/// Derived data for the rendered body: longest line and the find-filtered text.
#[derive(Debug, Clone, Default)]
struct Derived {
    key: u64,
    max_cols: usize,
    query: String,
    filtered: Option<Arc<str>>,
    matches: usize,
    filtered_cols: usize,
}

fn view_id(tab: &Tab) -> egui::Id {
    egui::Id::unique(("response_view", tab.id))
}

// ---------------------------------------------------------------------------------------------
// Entry point

/// Draw the response pane. Returns true when the user clicked Cancel on a running request.
pub fn show(ui: &mut Ui, tab: &mut Tab) -> bool {
    let p = pal(ui);
    if tab.running.is_some() {
        return loading(ui, &p);
    }
    if tab.last.is_none() {
        empty_state(ui, &p);
        return false;
    }

    let id = view_id(tab);
    let mut vs: ViewState = ui.data_mut(|d| d.get_temp(id)).unwrap_or_default();
    if !vs.initialized {
        vs.initialized = true;
        vs.mode = if tab.ui.raw_response { BodyMode::Raw } else { BodyMode::Pretty };
    }

    let Tab { last, ui: tui, id: tab_id, generation, .. } = tab;
    let Some(out) = last.as_ref() else { return false };

    if let Some(err) = &out.script_error {
        script_error_banner(ui, &p, err);
    }

    match &out.result {
        Err(e) => error_view(ui, &p, out, e, *tab_id),
        Ok(resp) => {
            if tui.response_pane == ResponsePane::Console && out.console.is_empty() {
                tui.response_pane = ResponsePane::Body;
            }
            top_bar(ui, &p, &mut tui.response_pane, out, resp);
            ui.add_space(4.0);
            match tui.response_pane {
                ResponsePane::Body => {
                    body_pane(ui, &p, &mut vs, resp, *generation, *tab_id, &mut tui.pretty_cache, id);
                    tui.raw_response = vs.mode == BodyMode::Raw;
                }
                ResponsePane::Headers => headers_pane(ui, &p, resp, *tab_id),
                ResponsePane::Cookies => cookies_pane(ui, &p, resp, *tab_id),
                ResponsePane::Tests => tests_pane(ui, &p, &mut vs, out, *tab_id),
                ResponsePane::Console => console_pane(ui, &p, out, *tab_id),
            }
        }
    }

    ui.data_mut(|d| d.insert_temp(id, vs));
    false
}

// ---------------------------------------------------------------------------------------------
// Loading / empty / error states

fn loading(ui: &mut Ui, p: &Palette) -> bool {
    let mut cancel = false;
    ui.add_space((ui.available_height() * 0.25).clamp(24.0, 120.0));
    ui.vertical_centered(|ui| {
        crate::theme::spinner(ui);
        ui.add_space(8.0);
        ui.label(RichText::new("Sending request…").color(p.text_muted));
        ui.add_space(8.0);
        if ui.add(theme::secondary_button(ui, "Cancel")).clicked() {
            cancel = true;
        }
    });
    cancel
}

fn empty_state(ui: &mut Ui, p: &Palette) {
    let modifier = if cfg!(target_os = "macos") { "Cmd" } else { "Ctrl" };
    ui.add_space((ui.available_height() * 0.22).clamp(24.0, 140.0));
    ui.vertical_centered(|ui| {
        ui.scope(|ui| {
            ui.multiply_opacity(0.35);
            crate::logo::paint(ui, 48.0);
        });
        ui.add_space(14.0);
        ui.label(RichText::new("Enter the URL and click Send to get a response").color(p.text_muted));
        ui.add_space(10.0);
        for (keys, action) in [("Enter", "Send request"), ("S", "Save request"), ("T", "New tab")] {
            ui.label(RichText::new(format!("{modifier} + {keys}   {action}")).size(12.0).color(p.text_faint));
        }
    });
}

fn script_error_banner(ui: &mut Ui, p: &Palette, err: &str) {
    egui::Frame::new()
        .fill(p.danger.gamma_multiply(0.12))
        .stroke(Stroke::new(1.0, p.danger.gamma_multiply(0.5)))
        .corner_radius(4)
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Script error").strong().color(p.danger));
                ui.add(egui::Label::new(RichText::new(err).color(p.text)).wrap().selectable(true));
            });
        });
    ui.add_space(4.0);
}

fn error_tips(kind: ErrorKind) -> &'static [&'static str] {
    match kind {
        ErrorKind::InvalidUrl => &[
            "Check that the URL is complete, including the scheme (http:// or https://).",
            "Make sure every {{variable}} in the URL is defined in the active environment.",
        ],
        ErrorKind::Dns => &[
            "Check the host name for typos.",
            "Make sure you are connected to the internet (or VPN, for internal hosts).",
            "If you use a proxy, check the proxy settings.",
        ],
        ErrorKind::Connect => &[
            "Is the server running and listening on that port?",
            "Check firewall and proxy settings.",
            "Try http:// instead of https:// (or the other way around).",
        ],
        ErrorKind::Tls => &[
            "The server certificate may be self-signed, expired or issued for another host.",
            "You can turn off SSL certificate verification in Settings.",
            "Make sure the server actually speaks TLS on that port.",
        ],
        ErrorKind::Timeout => &[
            "The server took too long to respond.",
            "Increase the request timeout in Settings.",
            "Check whether the server is overloaded or blocked by a firewall.",
        ],
        ErrorKind::Protocol => {
            &["The server sent a response that could not be parsed.", "Check that the URL points to an HTTP server."]
        }
        ErrorKind::Io => &[
            "A network or file error occurred while sending the request.",
            "If the body references a file, make sure it still exists.",
        ],
        ErrorKind::Cancelled => &["The request was cancelled before a response arrived."],
        ErrorKind::Other => {
            &["Check the request settings and try again.", "Script output may help: see the console below."]
        }
    }
}

fn error_view(ui: &mut Ui, p: &Palette, out: &PipelineOutput, e: &ProtocolError, tab_id: uuid::Uuid) {
    egui::ScrollArea::vertical().id_salt(("resp_error", tab_id)).auto_shrink([false, false]).show(ui, |ui| {
        ui.add_space(20.0);
        let width = ui.available_width().min(620.0);
        let pad = ((ui.available_width() - width) / 2.0).max(0.0);
        ui.horizontal(|ui| {
            ui.add_space(pad);
            ui.vertical(|ui| {
                ui.set_width(width);
                ui.vertical_centered(|ui| {
                    ui.scope(|ui| {
                        ui.multiply_opacity(0.3);
                        crate::logo::paint(ui, 36.0);
                    });
                    ui.add_space(8.0);
                    let heading =
                        if e.kind == ErrorKind::Cancelled { "Request cancelled" } else { "Could not send request" };
                    ui.label(RichText::new(heading).size(16.0).strong().color(p.text));
                });
                ui.add_space(12.0);
                theme::boxed(ui).inner_margin(Margin::same(12)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Error:").strong().color(p.danger));
                        ui.label(RichText::new(e.kind.label()).strong().color(p.text));
                    });
                    if !e.message.is_empty() {
                        ui.add_space(4.0);
                        ui.add(
                            egui::Label::new(RichText::new(&e.message).monospace().color(p.text_muted))
                                .wrap()
                                .selectable(true),
                        );
                    }
                    if let Some(r) = &out.resolved {
                        ui.add_space(8.0);
                        theme::hline(ui);
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(&r.method).strong().color(theme::method_color(&r.method, p.dark)));
                            ui.add(
                                egui::Label::new(RichText::new(&r.url).monospace().color(p.text))
                                    .wrap()
                                    .selectable(true),
                            );
                        });
                    }
                });
                ui.add_space(12.0);
                theme::section_label(ui, "Tips");
                for tip in error_tips(e.kind) {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.label(RichText::new("•").color(p.text_faint));
                        ui.label(RichText::new(*tip).color(p.text_muted));
                    });
                }
                if !out.console.is_empty() || !out.tests.is_empty() {
                    ui.add_space(14.0);
                }
                if !out.console.is_empty() {
                    theme::section_label(ui, "Console");
                    console_lines(ui, p, out);
                    ui.add_space(10.0);
                }
                if !out.tests.is_empty() {
                    theme::section_label(ui, "Test Results");
                    test_rows(ui, p, out, TestFilter::All);
                }
            });
        });
    });
}

// ---------------------------------------------------------------------------------------------
// Top bar

fn status_meaning(status: u16) -> &'static str {
    match status {
        200 => "OK: the request succeeded.",
        201 => "Created: the request succeeded and a new resource was created.",
        202 => "Accepted: the request was accepted for processing, which is not complete yet.",
        204 => "No Content: the request succeeded and there is no body to send.",
        301 => "Moved Permanently: the resource has a new permanent URL.",
        302 => "Found: the resource is temporarily at another URL.",
        304 => "Not Modified: the cached version is still valid.",
        307 | 308 => "Redirect: repeat the request at another URL with the same method.",
        400 => "Bad Request: the server could not understand the request (check syntax and body).",
        401 => "Unauthorized: authentication is required or the credentials are invalid.",
        403 => "Forbidden: the server understood the request but refuses to authorize it.",
        404 => "Not Found: the server cannot find the requested resource.",
        405 => "Method Not Allowed: the resource does not support this HTTP method.",
        408 => "Request Timeout: the server timed out waiting for the request.",
        409 => "Conflict: the request conflicts with the current state of the resource.",
        413 => "Payload Too Large: the request body is larger than the server accepts.",
        415 => "Unsupported Media Type: the server does not accept this Content-Type.",
        422 => "Unprocessable Content: the request is well formed but has semantic errors.",
        429 => "Too Many Requests: you have been rate limited; try again later.",
        500 => "Internal Server Error: the server hit an unexpected condition.",
        502 => "Bad Gateway: an upstream server returned an invalid response.",
        503 => "Service Unavailable: the server is overloaded or down for maintenance.",
        504 => "Gateway Timeout: an upstream server did not respond in time.",
        _ => match status / 100 {
            1 => "Informational: the request was received and is being processed.",
            2 => "Success: the request was received, understood and accepted.",
            3 => "Redirection: further action is needed to complete the request.",
            4 => "Client error: the request contains bad syntax or cannot be fulfilled.",
            _ => "Server error: the server failed to fulfil an apparently valid request.",
        },
    }
}

type StripItem<'a> = (ResponsePane, &'a str, Option<(String, Color32)>);

/// Underline tab strip like `theme::underline_tabs`, but the suffix can be any colored text
/// (e.g. "2/3" in red for failing tests).
fn pane_strip(ui: &mut Ui, p: &Palette, current: &mut ResponsePane, items: &[StripItem<'_>]) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 16.0;
        for (value, label, suffix) in items {
            let active = *current == *value;
            let mut job = egui::text::LayoutJob::default();
            job.append(
                label,
                0.0,
                egui::TextFormat {
                    font_id: FontId::proportional(13.0),
                    color: if active { p.text } else { p.text_muted },
                    ..Default::default()
                },
            );
            if let Some((text, color)) = suffix {
                job.append(
                    &format!(" {text}"),
                    0.0,
                    egui::TextFormat { font_id: FontId::proportional(11.5), color: *color, ..Default::default() },
                );
            }
            let galley = ui.fonts_mut(|f| f.layout_job(job));
            let (rect, resp) = ui.allocate_exact_size(vec2(galley.size().x, 28.0), Sense::click());
            let text_pos = egui::pos2(rect.left(), rect.center().y - galley.size().y / 2.0);
            ui.painter().galley(text_pos, galley, p.text);
            let underline = if active {
                Some(p.accent)
            } else if resp.hovered() {
                Some(p.border_strong)
            } else {
                None
            };
            if let Some(color) = underline {
                ui.painter().hline(rect.x_range(), rect.bottom() - 1.0, Stroke::new(2.0, color));
            }
            if resp.clicked() {
                *current = *value;
            }
        }
    });
}

fn top_bar(ui: &mut Ui, p: &Palette, pane: &mut ResponsePane, out: &PipelineOutput, resp: &HttpResponse) {
    let passed = out.tests.iter().filter(|t| t.passed).count();
    let total = out.tests.len();
    let count = |n: usize| (n > 0).then(|| (n.to_string(), p.success));
    let mut items: Vec<StripItem<'_>> = vec![
        (ResponsePane::Body, "Body", None),
        (ResponsePane::Cookies, "Cookies", count(resp.cookies.len())),
        (ResponsePane::Headers, "Headers", count(resp.headers.len())),
        (
            ResponsePane::Tests,
            "Test Results",
            (total > 0).then(|| (format!("{passed}/{total}"), if passed == total { p.success } else { p.danger })),
        ),
    ];
    if !out.console.is_empty() {
        let has_error = out.console.iter().any(|c| c.level == ConsoleLevel::Error);
        let color = if has_error { p.danger } else { p.text_muted };
        items.push((ResponsePane::Console, "Console", Some((out.console.len().to_string(), color))));
    }

    let width = ui.available_width();
    let r = ui.allocate_ui_with_layout(vec2(width, TOP_BAR_HEIGHT), Layout::left_to_right(Align::Center), |ui| {
        ui.set_min_size(vec2(width, TOP_BAR_HEIGHT));
        pane_strip(ui, p, pane, &items);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if theme::icon_button(ui, icon::COPY, "Copy response body").clicked() {
                ui.ctx().copy_text(resp.body_text());
            }
            if theme::icon_button(ui, icon::FLOPPY_DISK, "Save response body to a file").clicked() {
                save_body(resp);
            }
            ui.add_space(6.0);
            let header_bytes = resp.size.saturating_sub(resp.body.len() as u64);
            ui.label(RichText::new(human_size(resp.size)).size(12.0).color(p.success)).on_hover_text(format!(
                "Response size {}\nBody: {}\nHeaders: {}",
                human_size(resp.size),
                human_size(resp.body.len() as u64),
                human_size(header_bytes)
            ));
            dot(ui, p);
            ui.label(RichText::new(human_duration(resp.elapsed)).size(12.0).color(p.success))
                .on_hover_text(format!("Total time: {}", human_duration(resp.elapsed)));
            dot(ui, p);
            ui.label(
                RichText::new(format!("{} {}", resp.status, resp.status_text))
                    .size(12.0)
                    .strong()
                    .color(theme::status_color(resp.status, p.dark)),
            )
            .on_hover_text(format!("{}\n{}", status_meaning(resp.status), resp.version));
        });
    });
    let rect = r.response.rect;
    ui.painter().hline(rect.x_range(), rect.top(), Stroke::new(1.0, p.border));
}

fn dot(ui: &mut Ui, p: &Palette) {
    ui.label(RichText::new("•").size(10.0).color(p.text_faint));
}

fn save_body(resp: &HttpResponse) {
    if let Some(path) = rfd::FileDialog::new().set_file_name(suggest_name(resp)).save_file() {
        let _ = std::fs::write(path, &resp.body);
    }
}

// ---------------------------------------------------------------------------------------------
// Body

fn detect_format(resp: &HttpResponse) -> Format {
    let ct = resp.content_type().to_ascii_lowercase();
    if ct.contains("html") {
        return Format::Html;
    }
    if ct.contains("xml") {
        return Format::Xml;
    }
    if resp.is_json() {
        return Format::Json;
    }
    let head: String = String::from_utf8_lossy(&resp.body[..resp.body.len().min(256)])
        .trim_start()
        .chars()
        .take(32)
        .collect::<String>()
        .to_ascii_lowercase();
    if head.starts_with("<!doctype html") || head.starts_with("<html") {
        Format::Html
    } else if head.starts_with("<?xml") {
        Format::Xml
    } else {
        Format::Text
    }
}

fn is_image(resp: &HttpResponse) -> bool {
    resp.content_type().to_ascii_lowercase().starts_with("image/")
}

/// Heuristic: NUL bytes in the first KB mean the body is not text.
fn is_binary(resp: &HttpResponse) -> bool {
    resp.body[..resp.body.len().min(1024)].contains(&0)
}

fn render_body(resp: &HttpResponse, mode: BodyMode, fmt: Format) -> String {
    let truncated = resp.body.len() > MAX_RENDER;
    let raw = String::from_utf8_lossy(&resp.body[..resp.body.len().min(MAX_RENDER)]).into_owned();
    let binary_note = |what: &str| format!("{what} ({} bytes) — use \u{E248} to save it", resp.body.len());
    let mut text = match mode {
        BodyMode::Raw => raw,
        BodyMode::Pretty | BodyMode::Preview if is_image(resp) => binary_note("Image"),
        BodyMode::Pretty | BodyMode::Preview if is_binary(resp) => binary_note("Binary data"),
        BodyMode::Pretty if truncated => raw,
        BodyMode::Pretty => match fmt {
            Format::Json => pretty_json(&raw).unwrap_or(raw),
            Format::Xml => pretty_xml(&raw),
            Format::Html => pretty_html(&raw),
            Format::Auto | Format::Text => raw,
        },
        BodyMode::Preview => match fmt {
            Format::Html => html_to_text(&raw),
            _ => raw,
        },
    };
    if truncated {
        text.push_str("\n\n… (truncated; use \u{E248} to save the full body)");
    }
    text
}

fn longest_line(text: &str) -> usize {
    text.lines().map(|l| l.chars().count()).max().unwrap_or(0)
}

#[allow(clippy::too_many_arguments)]
fn body_pane(
    ui: &mut Ui,
    p: &Palette,
    vs: &mut ViewState,
    resp: &HttpResponse,
    generation: u64,
    tab_id: uuid::Uuid,
    cache: &mut Option<(u64, String)>,
    id: egui::Id,
) {
    let detected = match vs.detected {
        Some((g, f)) if g == generation => f,
        _ => {
            let f = detect_format(resp);
            vs.detected = Some((generation, f));
            f
        }
    };
    let fmt = if vs.format == Format::Auto { detected } else { vs.format };

    // Toolbar
    ui.horizontal(|ui| {
        ui.set_min_height(28.0);
        theme::segmented(
            ui,
            &mut vs.mode,
            &[(BodyMode::Pretty, "Pretty"), (BodyMode::Raw, "Raw"), (BodyMode::Preview, "Preview")],
        );
        let menu_label = RichText::new(format!("{} \u{E136}", fmt.label())).size(12.0).color(p.text);
        ui.menu_button(menu_label, |ui| {
            for f in [Format::Auto, Format::Json, Format::Xml, Format::Html, Format::Text] {
                let label =
                    if f == Format::Auto { format!("Auto ({})", detected.label()) } else { f.label().to_string() };
                if ui.selectable_label(vs.format == f, label).clicked() {
                    vs.format = f;
                    ui.close();
                }
            }
        })
        .response
        .on_hover_text("Body format (Auto = detect from Content-Type)");
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if theme::icon_button(ui, icon::COPY, "Copy response body").clicked() {
                ui.ctx().copy_text(resp.body_text());
            }
            let wrap = !vs.nowrap;
            let wrap_btn =
                egui::Button::new(RichText::new("Wrap").size(12.0).color(if wrap { p.text } else { p.text_muted }))
                    .fill(if wrap { p.selected } else { Color32::TRANSPARENT })
                    .stroke(Stroke::NONE)
                    .corner_radius(4)
                    .min_size(vec2(0.0, 22.0));
            if ui.add(wrap_btn).on_hover_text("Wrap long lines").clicked() {
                vs.nowrap = !vs.nowrap;
            }
            let find_tip = if vs.find_open { "Close search" } else { "Search in response" };
            if theme::icon_button(ui, icon::MAGNIFYING_GLASS, find_tip).clicked() {
                vs.find_open = !vs.find_open;
                vs.focus_find = vs.find_open;
            }
        });
    });

    // Rendered text (cached in TabUi::pretty_cache)
    let key = {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (generation, vs.mode, fmt).hash(&mut h);
        h.finish()
    };
    if cache.as_ref().map(|(k, _)| *k) != Some(key) {
        *cache = Some((key, render_body(resp, vs.mode, fmt)));
    }
    let Some((_, text)) = cache.as_ref() else { return };

    // Find bar
    let query = if vs.find_open { vs.find.trim().to_lowercase() } else { String::new() };
    let derived = ui.data_mut(|d| {
        let dv = d.get_temp_mut_or_default::<Derived>(id.with("derived"));
        if dv.key != key {
            *dv = Derived { key, max_cols: longest_line(text), ..Default::default() };
        }
        if dv.query != query || (dv.filtered.is_none() && !query.is_empty()) {
            dv.query = query.clone();
            if query.is_empty() {
                dv.filtered = None;
                dv.matches = 0;
                dv.filtered_cols = 0;
            } else {
                let lines: Vec<&str> = text.lines().filter(|l| l.to_lowercase().contains(&query)).collect();
                dv.matches = lines.len();
                dv.filtered_cols = lines.iter().map(|l| l.chars().count()).max().unwrap_or(0);
                dv.filtered = Some(Arc::from(lines.join("\n")));
            }
        }
        dv.clone()
    });
    if vs.find_open {
        find_bar(ui, p, vs, &derived);
    }

    if resp.body.len() > MAX_RENDER {
        ui.label(
            RichText::new(format!(
                "Response is large ({}); showing the first {}. Use \u{E248} to save the full body.",
                human_size(resp.body.len() as u64),
                human_size(MAX_RENDER as u64)
            ))
            .size(12.0)
            .color(p.warning),
        );
    }

    let lang = if vs.mode == BodyMode::Pretty { fmt.lang() } else { Lang::Plain };
    let (shown, cols): (&str, usize) = match &derived.filtered {
        Some(f) => (f, derived.filtered_cols),
        None => (text.as_str(), derived.max_cols),
    };
    if derived.filtered.is_some() && derived.matches == 0 {
        ui.add_space(12.0);
        ui.label(RichText::new("No lines match your search.").color(p.text_faint));
        return;
    }
    if shown.trim().is_empty() && derived.filtered.is_none() {
        ui.add_space(12.0);
        ui.label(RichText::new("This response has no body.").color(p.text_faint));
        return;
    }
    let area = if vs.nowrap { egui::ScrollArea::both() } else { egui::ScrollArea::vertical() };
    area.id_salt(("resp_body", tab_id)).auto_shrink([false, false]).show(ui, |ui| {
        if vs.nowrap {
            let font = crate::widgets::mono(ui);
            let char_w = ui.fonts_mut(|f| f.glyph_width(&font, 'M')).max(1.0);
            // Extra room for the line-number gutter and text margins.
            ui.set_min_width(cols as f32 * char_w + 96.0);
        }
        // The shown text only changes with the rendered body (`key`) and the search query.
        let view_key = egui::util::hash((key, &derived.query, derived.filtered.is_some()));
        code_view_keyed(ui, ("resp", tab_id), shown, lang, view_key);
    });
}

fn find_bar(ui: &mut Ui, p: &Palette, vs: &mut ViewState, derived: &Derived) {
    ui.horizontal(|ui| {
        let r = ui.add_sized(
            [260.0, 24.0],
            egui::TextEdit::singleline(&mut vs.find)
                .align(egui::Align2::LEFT_CENTER)
                .hint_text("Find in response")
                .desired_width(260.0),
        );
        if vs.focus_find {
            r.request_focus();
            vs.focus_find = false;
        }
        if (r.has_focus() || r.lost_focus()) && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            vs.find_open = false;
        }
        if !derived.query.is_empty() {
            let n = derived.matches;
            let text = if n == 1 { "1 matching line".to_string() } else { format!("{n} matching lines") };
            ui.label(RichText::new(text).size(12.0).color(if n == 0 { p.danger } else { p.text_muted }));
        }
        if theme::icon_button(ui, icon::X, "Close search").clicked() {
            vs.find_open = false;
        }
    });
}

// ---------------------------------------------------------------------------------------------
// Headers / cookies tables

/// Bordered grid: muted header row, 1px row separators and column dividers, hover highlight.
/// Column widths are fractions of the available width.
fn table(ui: &mut Ui, p: &Palette, headers: &[&str], fracs: &[f32], rows: &[Vec<String>]) {
    let total = (ui.available_width() - 2.0).max(fracs.len() as f32 * 70.0);
    let widths: Vec<f32> = fracs.iter().map(|f| f * total).collect();
    egui::Frame::new().stroke(Stroke::new(1.0, p.border)).corner_radius(4).show(ui, |ui| {
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        let head: Vec<String> = headers.iter().map(|h| h.to_string()).collect();
        table_row(ui, p, &widths, &head, true, rows.is_empty());
        for (i, row) in rows.iter().enumerate() {
            table_row(ui, p, &widths, row, false, i + 1 == rows.len());
        }
    });
}

fn table_row(ui: &mut Ui, p: &Palette, widths: &[f32], cells: &[String], header: bool, last: bool) {
    let bg = ui.painter().add(egui::Shape::Noop);
    let r = ui.horizontal_top(|ui| {
        for (i, (w, text)) in widths.iter().zip(cells).enumerate() {
            ui.allocate_ui_with_layout(vec2(*w, 0.0), Layout::top_down(Align::Min), |ui| {
                ui.set_width(*w);
                egui::Frame::new().inner_margin(Margin::symmetric(8, 5)).show(ui, |ui| {
                    ui.set_width((*w - 16.0).max(10.0));
                    if header {
                        ui.label(RichText::new(text).size(11.5).color(p.text_muted));
                    } else {
                        let rich = RichText::new(text).color(p.text);
                        ui.add(egui::Label::new(if i == 0 { rich.strong() } else { rich }).wrap().selectable(true));
                    }
                });
            });
        }
    });
    let rect = r.response.rect;
    if !header && ui.rect_contains_pointer(rect) {
        ui.painter().set(bg, egui::Shape::rect_filled(rect, 0.0, p.hover));
    }
    let stroke = Stroke::new(1.0, p.border);
    let mut x = rect.left();
    for w in &widths[..widths.len().saturating_sub(1)] {
        x += w;
        ui.painter().vline(x, rect.y_range(), stroke);
    }
    if !last {
        ui.painter().hline(rect.x_range(), rect.bottom(), stroke);
    }
}

fn headers_pane(ui: &mut Ui, p: &Palette, resp: &HttpResponse, tab_id: uuid::Uuid) {
    egui::ScrollArea::vertical().id_salt(("resp_headers", tab_id)).auto_shrink([false, false]).show(ui, |ui| {
        if resp.headers.is_empty() {
            ui.label(RichText::new("No headers were returned.").color(p.text_faint));
            return;
        }
        let rows: Vec<Vec<String>> = resp.headers.iter().map(|(k, v)| vec![k.clone(), v.clone()]).collect();
        table(ui, p, &["Key", "Value"], &[0.32, 0.68], &rows);
    });
}

fn cookies_pane(ui: &mut Ui, p: &Palette, resp: &HttpResponse, tab_id: uuid::Uuid) {
    egui::ScrollArea::both().id_salt(("resp_cookies", tab_id)).auto_shrink([false, false]).show(ui, |ui| {
        if resp.cookies.is_empty() {
            ui.add_space(12.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("No cookies received from the server").color(p.text_muted));
                ui.label(
                    RichText::new("Cookies set with Set-Cookie headers will show up here.")
                        .size(12.0)
                        .color(p.text_faint),
                );
            });
            return;
        }
        let yes_no = |b: bool| if b { "true" } else { "false" }.to_string();
        let rows: Vec<Vec<String>> = resp
            .cookies
            .iter()
            .map(|c| {
                vec![
                    c.name.clone(),
                    c.value.clone(),
                    c.domain.clone().unwrap_or_default(),
                    c.path.clone().unwrap_or_default(),
                    c.expires.clone().unwrap_or_else(|| "Session".into()),
                    yes_no(c.http_only),
                    yes_no(c.secure),
                ]
            })
            .collect();
        table(
            ui,
            p,
            &["Name", "Value", "Domain", "Path", "Expires", "HttpOnly", "Secure"],
            &[0.15, 0.27, 0.15, 0.08, 0.17, 0.09, 0.09],
            &rows,
        );
    });
}

// ---------------------------------------------------------------------------------------------
// Tests / console

fn pill(ui: &mut Ui, text: &str, fill: Color32) {
    let galley = ui.painter().layout_no_wrap(text.to_string(), FontId::proportional(10.5), Color32::WHITE);
    let size = vec2((galley.size().x + 12.0).max(40.0), 18.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(rect, 3.0, fill);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, Color32::WHITE);
}

fn test_rows(ui: &mut Ui, p: &Palette, out: &PipelineOutput, filter: TestFilter) {
    // The light palette's saturated success/danger keep white text readable in both themes.
    let (ok, bad) = (theme::LIGHT.success, theme::LIGHT.danger);
    let visible: Vec<_> = out
        .tests
        .iter()
        .filter(|t| match filter {
            TestFilter::All => true,
            TestFilter::Passed => t.passed,
            TestFilter::Failed => !t.passed,
        })
        .collect();
    if visible.is_empty() {
        ui.label(RichText::new("No tests match this filter.").color(p.text_faint));
        return;
    }
    for (i, t) in visible.iter().enumerate() {
        ui.add_space(5.0);
        ui.horizontal_wrapped(|ui| {
            if t.passed {
                pill(ui, "PASS", ok);
            } else {
                pill(ui, "FAIL", bad);
            }
            ui.add_space(4.0);
            ui.add(egui::Label::new(RichText::new(&t.name).color(p.text)).wrap().selectable(true));
            if let Some(e) = &t.error {
                ui.label(RichText::new("|").color(p.text_faint));
                ui.add(egui::Label::new(RichText::new(e).color(p.text_muted)).wrap().selectable(true));
            }
        });
        ui.add_space(5.0);
        if i + 1 < visible.len() {
            theme::hline(ui);
        }
    }
}

fn tests_pane(ui: &mut Ui, p: &Palette, vs: &mut ViewState, out: &PipelineOutput, tab_id: uuid::Uuid) {
    if out.tests.is_empty() {
        ui.add_space(12.0);
        ui.vertical_centered(|ui| {
            ui.label(RichText::new("There are no tests for this request").color(p.text_muted));
            ui.label(
                RichText::new("Write a test script in the Tests tab using pm.test() to automate debugging.")
                    .size(12.0)
                    .color(p.text_faint),
            );
        });
        return;
    }
    let passed = out.tests.iter().filter(|t| t.passed).count();
    let failed = out.tests.len() - passed;
    let all = format!("All {}", out.tests.len());
    let pass = format!("Passed {passed}");
    let fail = format!("Failed {failed}");
    ui.horizontal(|ui| {
        ui.set_min_height(28.0);
        theme::segmented(
            ui,
            &mut vs.test_filter,
            &[(TestFilter::All, &all), (TestFilter::Passed, &pass), (TestFilter::Failed, &fail)],
        );
    });
    ui.add_space(2.0);
    egui::ScrollArea::vertical().id_salt(("resp_tests", tab_id)).auto_shrink([false, false]).show(ui, |ui| {
        test_rows(ui, p, out, vs.test_filter);
    });
}

fn console_lines(ui: &mut Ui, p: &Palette, out: &PipelineOutput) {
    for c in &out.console {
        let (tag, color) = match c.level {
            ConsoleLevel::Error => ("error", p.danger),
            ConsoleLevel::Warn => ("warn", p.warning),
            ConsoleLevel::Info => ("info", p.info),
            ConsoleLevel::Log => ("log", p.text),
        };
        ui.horizontal_top(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(40.0, 16.0), Sense::hover());
            ui.painter().text(
                rect.left_center(),
                egui::Align2::LEFT_CENTER,
                tag,
                FontId::proportional(11.0),
                if c.level == ConsoleLevel::Log { p.text_faint } else { color },
            );
            ui.add(egui::Label::new(RichText::new(&c.text).monospace().color(color)).wrap().selectable(true));
        });
    }
}

fn console_pane(ui: &mut Ui, p: &Palette, out: &PipelineOutput, tab_id: uuid::Uuid) {
    egui::ScrollArea::vertical().id_salt(("resp_console", tab_id)).auto_shrink([false, false]).show(ui, |ui| {
        console_lines(ui, p, out);
    });
}

// ---------------------------------------------------------------------------------------------
// Text helpers

fn suggest_name(resp: &HttpResponse) -> String {
    let ct = resp.content_type();
    let ext = if ct.contains("json") {
        "json"
    } else if ct.contains("html") {
        "html"
    } else if ct.contains("xml") {
        "xml"
    } else if ct.contains("png") {
        "png"
    } else if ct.contains("jpeg") {
        "jpg"
    } else if ct.contains("gif") {
        "gif"
    } else if ct.contains("svg") {
        "svg"
    } else if ct.contains("webp") {
        "webp"
    } else if ct.contains("pdf") {
        "pdf"
    } else if ct.contains("csv") {
        "csv"
    } else {
        "txt"
    };
    format!("response.{ext}")
}

const VOID_TAGS: &[&str] =
    &["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track", "wbr"];

fn tag_name(tag: &str) -> String {
    tag.trim_start_matches('<')
        .trim_start_matches('/')
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect::<String>()
        .to_ascii_lowercase()
}

/// Indent HTML for viewing: void elements do not open a level and `<script>`/`<style>` bodies
/// are kept verbatim.
fn pretty_html(text: &str) -> String {
    let mut out = String::new();
    let mut depth: usize = 0;
    let text = text.trim();
    // Lowercased once (same byte offsets: ASCII-only lowercasing) to find closing script/style tags.
    let lower = text.to_ascii_lowercase();
    let mut rest = text;
    let indent = |out: &mut String, depth: usize, s: &str| {
        out.push_str(&"  ".repeat(depth));
        out.push_str(s);
        out.push('\n');
    };
    while !rest.is_empty() {
        let Some(start) = rest.find('<') else {
            indent(&mut out, depth, rest.trim());
            break;
        };
        let before = rest[..start].trim();
        if !before.is_empty() {
            indent(&mut out, depth, before);
        }
        let Some(end) = rest[start..].find('>') else {
            indent(&mut out, depth, &rest[start..]);
            break;
        };
        let tag = &rest[start..start + end + 1];
        rest = &rest[start + end + 1..];
        let name = tag_name(tag);
        if tag.starts_with("</") {
            // A stray closing tag of a void element (`</br>`) never opened a level.
            if !VOID_TAGS.contains(&name.as_str()) {
                depth = depth.saturating_sub(1);
            }
            indent(&mut out, depth, tag);
        } else if tag.starts_with("<!")
            || tag.starts_with("<?")
            || tag.ends_with("/>")
            || VOID_TAGS.contains(&name.as_str())
        {
            indent(&mut out, depth, tag);
        } else if name == "script" || name == "style" {
            // Opens a level like any other element (its closing tag decrements it), but the body
            // is copied line by line instead of being parsed as markup.
            indent(&mut out, depth, tag);
            depth += 1;
            let close = format!("</{name}");
            let offset = text.len() - rest.len();
            let body_end = lower[offset..].find(&close).unwrap_or(rest.len());
            for line in rest[..body_end].lines().map(str::trim).filter(|l| !l.is_empty()) {
                indent(&mut out, depth, line);
            }
            rest = &rest[body_end..];
        } else {
            indent(&mut out, depth, tag);
            depth += 1;
        }
    }
    out
}

fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let end = rest.find(';').filter(|e| *e <= 10);
        let decoded = end.and_then(|e| {
            let ent = &rest[1..e];
            let c = match ent {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" | "#39" => Some('\''),
                "nbsp" => Some(' '),
                "copy" => Some('©'),
                "mdash" => Some('—'),
                "ndash" => Some('–'),
                "hellip" => Some('…'),
                _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                    u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32)
                }
                _ if ent.starts_with('#') => ent[1..].parse::<u32>().ok().and_then(char::from_u32),
                _ => None,
            };
            c.map(|c| (c, e))
        });
        match decoded {
            Some((c, e)) => {
                out.push(c);
                rest = &rest[e + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Readable text from HTML: drops `<head>`, scripts and styles, turns block elements into line
/// breaks, strips the remaining tags and decodes common entities.
fn html_to_text(html: &str) -> String {
    const BLOCK: &[&str] = &[
        "p",
        "div",
        "br",
        "li",
        "ul",
        "ol",
        "tr",
        "table",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "section",
        "article",
        "header",
        "footer",
        "pre",
        "blockquote",
        "hr",
        "title",
        "form",
        "nav",
        "main",
    ];
    let mut raw = String::with_capacity(html.len());
    let lower = html.to_ascii_lowercase();
    let mut i = 0;
    while i < html.len() {
        let Some(off) = html[i..].find('<') else {
            raw.push_str(&html[i..]);
            break;
        };
        raw.push_str(&html[i..i + off]);
        let start = i + off;
        let Some(end_off) = html[start..].find('>') else {
            break;
        };
        let end = start + end_off + 1;
        let tag = &html[start..end];
        let name = tag_name(tag);
        let closing = tag.starts_with("</");
        if !closing && matches!(name.as_str(), "script" | "style" | "head" | "noscript") {
            let close = format!("</{name}");
            i = match lower[end..].find(&close) {
                Some(c) => lower[end + c..].find('>').map(|g| end + c + g + 1).unwrap_or(html.len()),
                None => html.len(),
            };
            continue;
        }
        if tag.starts_with("<!--") {
            i = html[start..].find("-->").map(|c| start + c + 3).unwrap_or(html.len());
            continue;
        }
        if BLOCK.contains(&name.as_str()) && !(closing && name == "li") {
            raw.push('\n');
            if name == "li" && !closing {
                raw.push_str("• ");
            }
        } else if name == "td" || name == "th" {
            raw.push(' ');
        }
        i = end;
    }
    let decoded = decode_entities(&raw);
    let mut out = String::new();
    let mut blank = 0;
    for line in decoded.lines() {
        let collapsed = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if collapsed.is_empty() {
            blank += 1;
            if blank == 1 && !out.is_empty() {
                out.push('\n');
            }
        } else {
            blank = 0;
            out.push_str(&collapsed);
            out.push('\n');
        }
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_preview_strips_tags_and_scripts() {
        let html = "<html><head><title>T</title><style>p{}</style></head><body><h1>Hello &amp; welcome</h1>\
                    <script>alert(1)</script><p>One<br>Two</p><ul><li>A</li><li>B</li></ul><!-- c --></body></html>";
        let text = html_to_text(html);
        assert_eq!(text, "Hello & welcome\n\nOne\nTwo\n\n• A\n• B");
        assert!(!text.contains("alert"));
    }

    #[test]
    fn entities_decode() {
        assert_eq!(decode_entities("a &lt;b&gt; &#65;&#x42; &unknown; & x"), "a <b> AB &unknown; & x");
    }

    #[test]
    fn pretty_html_handles_void_elements() {
        let out = pretty_html("<div><br><img src=x><p>hi</p></div>");
        assert_eq!(out, "<div>\n  <br>\n  <img src=x>\n  <p>\n    hi\n  </p>\n</div>\n");
    }

    #[test]
    fn pretty_html_keeps_depth_balanced_around_scripts() {
        let out = pretty_html("<head><SCRIPT>a<b;\n c()</SCRIPT><style></style></head><p>x</br></p>");
        assert_eq!(
            out,
            "<head>\n  <SCRIPT>\n    a<b;\n    c()\n  </SCRIPT>\n  <style>\n  </style>\n</head>\n<p>\n  x\n  </br>\n</p>\n"
        );
    }

    #[test]
    fn status_meanings() {
        assert!(status_meaning(404).starts_with("Not Found"));
        assert!(status_meaning(299).starts_with("Success"));
        assert!(status_meaning(599).starts_with("Server error"));
    }
}
