//! Request editors for HTTP and GraphQL tabs, plus the shared scripts pane (Postman style).

use crate::highlight::{Lang, pretty_json, pretty_xml};
use crate::tab::{GraphQlSchemaState, RequestPane, Tab, TabUi};
use crate::theme::icon;
use crate::theme::{self, pal};
use crate::widgets::*;
use egui::text::LayoutJob;
use egui::{Align, Align2, FontId, Margin, Rect, RichText, Sense, Stroke, TextEdit, TextFormat, Ui, pos2, vec2};
use tern_core::model::*;
use tern_core::url_util::{params_from_url, path_var_names, path_vars_from_url, with_params};
use tern_core::vars::VarScopes;

/// Things the editor asks the app to do (applied after drawing).
///
/// Opening the cookie manager and the "Save as…" dialog are requested through
/// [`TabUi::open_cookies`] and [`TabUi::open_save_as`] instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorAction {
    Send,
    Cancel,
    Save,
    CodeSnippet,
    FetchSchema,
}

pub struct EditorCtx<'a> {
    pub scopes: &'a VarScopes,
    /// Breadcrumb like "Collection / Folder".
    pub location: Option<String>,
    /// Auth resolved from parents (for the "Inherit" hint).
    pub inherited_auth: Option<Auth>,
}

const BAR_H: f32 = 34.0;
const METHOD_W: f32 = 104.0;
const SEND_W: f32 = 92.0;

// ---------------------------------------------------------------------------------------------
// Header row and URL bar

/// Breadcrumb + editable request name on the left, Save (with "Save as…" menu) and code snippet
/// buttons on the right.
pub fn header_row(ui: &mut Ui, tab: &mut Tab, ctx: &EditorCtx, actions: &mut Vec<EditorAction>, can_code: bool) {
    let p = pal(ui);
    let can_save = tab.is_dirty() || tab.source.is_none();
    ui.horizontal(|ui| {
        ui.set_min_height(32.0);
        let crumb = ctx.location.clone().unwrap_or_else(|| "Unsaved".to_string());
        ui.label(RichText::new(format!("{crumb} /")).color(p.text_muted));
        ui.spacing_mut().item_spacing.x = 2.0;

        let name_font = FontId::proportional(14.0);
        let measured = ui.fonts_mut(|f| f.layout_no_wrap(tab.draft.name.clone(), name_font.clone(), p.text).size().x);
        let name_w = (measured + 20.0).clamp(80.0, (ui.available_width() - 220.0).max(80.0));
        let name = ui.add(
            TextEdit::singleline(&mut tab.draft.name)
                .align(egui::Align2::LEFT_CENTER)
                .id_salt("request_name")
                .frame(egui::Frame::NONE.inner_margin(Margin::symmetric(4, 3)))
                .font(name_font)
                .text_color(p.text)
                .desired_width(name_w),
        );
        if name.hovered() && !name.has_focus() {
            ui.painter().rect_stroke(name.rect, 4.0, Stroke::new(1.0, p.border), egui::StrokeKind::Inside);
        } else if name.has_focus() {
            ui.painter().rect_stroke(name.rect, 4.0, Stroke::new(1.0, p.border_strong), egui::StrokeKind::Inside);
        }

        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            if can_code && icon_button_text(ui, "</>", "Code snippet").clicked() {
                actions.push(EditorAction::CodeSnippet);
            }
            ui.add_space(6.0);
            ui.spacing_mut().item_spacing.x = 1.0;
            let arrow = ui.add(theme::secondary_button(ui, icon::CARET_DOWN).min_size(vec2(24.0, 28.0)));
            let arrow = arrow.on_hover_text("More save options");
            egui::Popup::menu(&arrow).show(|ui| {
                if ui.button("Save as…").clicked() {
                    tab.ui.open_save_as = true;
                    ui.close();
                }
            });
            let save = ui.add_enabled(can_save, theme::secondary_button(ui, "\u{E248} Save").min_size(vec2(0.0, 28.0)));
            if save.on_hover_text("Save (Ctrl/Cmd+S)").clicked() {
                actions.push(EditorAction::Save);
            }
        });
    });
}

/// `theme::icon_button` variant for multi-char text icons like "</>".
fn icon_button_text(ui: &mut Ui, text: &str, tooltip: &str) -> egui::Response {
    let p = pal(ui);
    let font = FontId::monospace(12.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(32.0, 26.0), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(rect, 4.0, p.hover);
    }
    let color = if resp.hovered() { p.text } else { p.text_muted };
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, text, font, color);
    resp.on_hover_text(tooltip)
}

enum MethodSlot<'a> {
    Editable(&'a mut String),
    Fixed(&'a str),
}

/// Postman URL bar: one bordered box with the method selector, a divider and the URL field;
/// optional extra widgets and the Send/Cancel button on the right.
/// Returns (url changed, extra result).
#[allow(clippy::too_many_arguments)]
fn url_bar<R>(
    ui: &mut Ui,
    method: MethodSlot,
    url: &mut String,
    scopes: &VarScopes,
    hint: &str,
    running: bool,
    actions: &mut Vec<EditorAction>,
    extra_w: f32,
    extra: impl FnOnce(&mut Ui) -> R,
) -> (bool, R) {
    let p = pal(ui);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let box_w = (ui.available_width() - SEND_W - 8.0 - extra_w).max(200.0);
        let (rect, _) = ui.allocate_exact_size(vec2(box_w, BAR_H), Sense::hover());
        ui.painter().rect(rect, 4.0, p.input, Stroke::new(1.0, p.border), egui::StrokeKind::Inside);

        // Method selector.
        let mrect = Rect::from_min_size(rect.min, vec2(METHOD_W, BAR_H));
        let (label, editable) = match &method {
            MethodSlot::Editable(m) => (m.to_uppercase(), true),
            MethodSlot::Fixed(m) => (m.to_string(), false),
        };
        let mresp = ui.interact(mrect, ui.scope_id().with("method_selector"), Sense::click());
        if editable && mresp.hovered() {
            ui.painter().rect_filled(mrect.shrink(1.0), egui::CornerRadius { nw: 3, sw: 3, ne: 0, se: 0 }, p.hover);
        }
        let color = theme::method_color(&label, p.dark);
        ui.painter().text(
            pos2(mrect.left() + 12.0, mrect.center().y),
            Align2::LEFT_CENTER,
            &label,
            FontId::proportional(13.0),
            color,
        );
        if editable {
            ui.painter().text(
                pos2(mrect.right() - 10.0, mrect.center().y),
                Align2::RIGHT_CENTER,
                icon::CARET_DOWN,
                FontId::proportional(11.0),
                p.text_muted,
            );
        }
        if let MethodSlot::Editable(m) = method {
            egui::Popup::menu(&mresp).width(METHOD_W + 20.0).show(|ui| {
                for name in HTTP_METHODS {
                    let txt = RichText::new(name).color(theme::method_color(name, p.dark));
                    if ui.selectable_label(m.eq_ignore_ascii_case(name), txt).clicked() {
                        *m = name.to_string();
                        ui.close();
                    }
                }
            });
        }
        ui.painter().vline(mrect.right(), rect.y_range().shrink(6.0), Stroke::new(1.0, p.border));

        // URL field.
        let urect = Rect::from_min_max(pos2(mrect.right() + 1.0, rect.top() + 1.0), rect.max - vec2(1.0, 1.0));
        let resp = url_cell(ui, urect, ui.scope_id().with("url_field"), url, scopes, hint);
        if resp.has_focus() {
            ui.painter().rect_stroke(rect, 4.0, Stroke::new(1.0, p.border_strong), egui::StrokeKind::Inside);
        }

        let r = extra(ui);
        send_button(ui, running, actions);
        (resp.changed(), r)
    })
    .inner
}

fn send_button(ui: &mut Ui, running: bool, actions: &mut Vec<EditorAction>) {
    if running {
        if ui.add_sized([SEND_W, BAR_H], theme::secondary_button(ui, "Cancel")).clicked() {
            actions.push(EditorAction::Cancel);
        }
    } else if ui
        .add_sized([SEND_W, BAR_H], theme::primary_button(ui, "Send"))
        .on_hover_text("Send (Ctrl/Cmd+Enter)")
        .clicked()
    {
        actions.push(EditorAction::Send);
    }
}

/// Sub navigation row: underline tabs and a right-aligned "Cookies" link, then a separator.
fn sub_tabs(ui: &mut Ui, tui: &mut TabUi, items: &[(RequestPane, &str, Option<usize>)], cookies: bool) {
    ui.add_space(4.0);
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.horizontal(|ui| {
            theme::underline_tabs(ui, &mut tui.pane, items);
            if cookies {
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    if link_button(ui, "Cookies").on_hover_text("Manage cookies").clicked() {
                        tui.open_cookies = true;
                    }
                });
            }
        });
        theme::hline(ui);
    });
    ui.add_space(8.0);
}

/// Map the pre-v11 script panes onto the combined Scripts pane.
fn normalize_script_pane(tui: &mut TabUi) {
    match tui.pane {
        RequestPane::PreRequest => {
            tui.pane = RequestPane::Scripts;
            tui.script_post = false;
        }
        RequestPane::Tests => {
            tui.pane = RequestPane::Scripts;
            tui.script_post = true;
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------------------------
// HTTP

pub fn http_editor(ui: &mut Ui, tab: &mut Tab, ctx: &EditorCtx, actions: &mut Vec<EditorAction>) {
    // Scope widget state (text cursors, undo history, table ghost rows) to the tab, so switching
    // tabs never carries focus or edits over to another request.
    ui.push_id(tab.id, |ui| http_editor_inner(ui, tab, ctx, actions));
}

fn http_editor_inner(ui: &mut Ui, tab: &mut Tab, ctx: &EditorCtx, actions: &mut Vec<EditorAction>) {
    normalize_path_vars(tab);
    header_row(ui, tab, ctx, actions, true);
    let running = tab.running.is_some();
    let Tab { draft, ui: tui, .. } = tab;
    let RequestKind::Http(h) = &mut draft.kind else { return };

    ui.add_space(4.0);
    let (url_changed, ()) = url_bar(
        ui,
        MethodSlot::Editable(&mut h.method),
        &mut h.url,
        ctx.scopes,
        "Enter URL or paste text",
        running,
        actions,
        0.0,
        |_| (),
    );
    if url_changed {
        h.params = params_from_url(&h.url, &h.params);
    }
    sync_path_vars(h);

    normalize_script_pane(tui);
    if !matches!(
        tui.pane,
        RequestPane::Params | RequestPane::Auth | RequestPane::Headers | RequestPane::Body | RequestPane::Scripts
    ) {
        tui.pane = RequestPane::Params;
    }
    let n_params = h.params.iter().filter(|p| p.enabled).count();
    let n_headers = h.headers.iter().filter(|p| p.enabled).count();
    sub_tabs(
        ui,
        tui,
        &[
            (RequestPane::Params, "Params", Some(n_params)),
            (RequestPane::Auth, "Authorization", None),
            (RequestPane::Headers, "Headers", Some(n_headers)),
            (RequestPane::Body, "Body", None),
            (RequestPane::Scripts, "Scripts", None),
        ],
        true,
    );

    egui::ScrollArea::vertical().id_salt("req_scroll").auto_shrink([false, false]).show(ui, |ui| match tui.pane {
        RequestPane::Params => {
            theme::section_label(ui, "Query Params");
            ui.add_space(2.0);
            if kv_table(ui, "params", &mut h.params, Some(ctx.scopes), true) {
                h.url = with_params(&h.url, &h.params);
            }
            if !h.path_vars.is_empty() {
                ui.add_space(14.0);
                theme::section_label(ui, "Path Variables");
                ui.add_space(2.0);
                path_vars_table(ui, &mut h.path_vars, ctx.scopes);
            }
        }
        RequestPane::Auth => {
            auth_editor(ui, &mut h.auth, true, ctx.scopes, ctx.inherited_auth.as_ref());
        }
        RequestPane::Headers => {
            theme::section_label(ui, "Headers");
            ui.add_space(2.0);
            kv_table(ui, "headers", &mut h.headers, Some(ctx.scopes), true);
            ui.add_space(6.0);
            ui.label(
                RichText::new("Auth, Content-Type and User-Agent headers are added automatically when not set here.")
                    .size(12.0)
                    .color(pal(ui).text_faint),
            );
        }
        RequestPane::Body => body_editor(ui, &mut h.body, ctx.scopes),
        RequestPane::Scripts => scripts_pane(ui, tui, &mut draft.scripts, ctx.scopes),
        _ => {}
    });
}

/// Keep `path_vars` in step with the `:name` segments of the URL. Returns true when it changed.
fn sync_path_vars(h: &mut HttpRequest) -> bool {
    let names = path_var_names(&h.url);
    let same = names.len() == h.path_vars.len() && names.iter().zip(&h.path_vars).all(|(n, kv)| *n == kv.key);
    if !same {
        h.path_vars = path_vars_from_url(&h.url, &h.path_vars);
    }
    !same
}

/// Bring the path variables of a freshly opened request in step with its URL without marking
/// the tab as modified (requests saved before path variables existed have none stored).
fn normalize_path_vars(tab: &mut Tab) {
    let clean = !tab.is_dirty();
    if let RequestKind::Http(h) = &mut tab.draft.kind
        && sync_path_vars(h)
        && clean
        && let RequestKind::Http(saved) = &mut tab.saved.kind
    {
        sync_path_vars(saved);
    }
}

/// Path variables: read-only key, editable value and description.
fn path_vars_table(ui: &mut Ui, vars: &mut [KeyValue], scopes: &VarScopes) {
    let p = pal(ui);
    let base = ui.scope_id().with("path_vars");
    theme::boxed(ui).show(ui, |ui| {
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        let rest = ui.available_width().max(150.0);
        let widths = [rest * 0.3, rest * 0.4, rest * 0.3];
        crate::widgets::table_header(ui, &[("Key", widths[0]), ("Value", widths[1]), ("Description", widths[2])], None);
        let n = vars.len();
        for (i, kv) in vars.iter_mut().enumerate() {
            let (cells, _) = crate::widgets::table_row(ui, &widths, i + 1 == n);
            ui.painter().text(
                pos2(cells[0].left() + 8.0, cells[0].center().y),
                Align2::LEFT_CENTER,
                &kv.key,
                FontId::proportional(13.0),
                p.text,
            );
            table_cell_edit(ui, cells[1], base.with(("v", i)), &mut kv.value, Some(scopes), "Value");
            table_cell_edit(ui, cells[2], base.with(("d", i)), &mut kv.description, None, "Description");
        }
    });
}

fn body_editor(ui: &mut Ui, body: &mut Body, scopes: &VarScopes) {
    let p = pal(ui);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 14.0;
        let modes: [(&str, Body); 5] = [
            ("none", Body::None),
            ("form-data", Body::Multipart { parts: vec![] }),
            ("x-www-form-urlencoded", Body::UrlEncoded { fields: vec![] }),
            ("raw", Body::Raw { text: String::new(), lang: RawLang::Json }),
            ("binary", Body::Binary { path: String::new() }),
        ];
        for (label, value) in modes {
            let same = std::mem::discriminant(body) == std::mem::discriminant(&value);
            let text = RichText::new(label).size(12.5).color(if same { p.text } else { p.text_muted });
            if ui.radio(same, text).clicked() && !same {
                // Carry text over when switching between text-ish modes.
                let old_text = match body {
                    Body::Raw { text, .. } => Some(text.clone()),
                    _ => None,
                };
                *body = value;
                if let (Body::Raw { text, .. }, Some(t)) = (&mut *body, old_text) {
                    *text = t;
                }
            }
        }
        if let Body::Raw { lang, text } = body {
            let resp = link_button(ui, &format!("{} \u{E136}", lang.label()));
            egui::Popup::menu(&resp).show(|ui| {
                for l in RawLang::ALL {
                    if ui.selectable_label(*lang == l, l.label()).clicked() {
                        *lang = l;
                        ui.close();
                    }
                }
            });
            if matches!(lang, RawLang::Json | RawLang::Xml | RawLang::Html) {
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    if link_button(ui, "Beautify").clicked() {
                        match lang {
                            RawLang::Json => {
                                if let Some(pretty) = pretty_json(text) {
                                    *text = pretty;
                                }
                            }
                            _ => *text = pretty_xml(text).trim_end().to_string(),
                        }
                    }
                });
            }
        }
    });
    ui.add_space(6.0);
    match body {
        Body::None => {
            ui.add_space(12.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("This request does not have a body").color(p.text_faint));
            });
        }
        Body::Raw { text, lang } => {
            code_editor(ui, "raw_body", text, Lang::from_raw(*lang), Some(scopes), 12);
        }
        Body::UrlEncoded { fields } => {
            kv_table(ui, "urlencoded", fields, Some(scopes), true);
        }
        Body::Multipart { parts } => multipart_editor(ui, parts, scopes),
        Body::Binary { path } => {
            ui.horizontal(|ui| {
                let w = (ui.available_width() - 130.0).clamp(160.0, 520.0);
                ui.add_sized(
                    [w, 30.0],
                    TextEdit::singleline(path).align(egui::Align2::LEFT_CENTER).hint_text("Select a file"),
                );
                if ui.add(theme::secondary_button(ui, "Select file…").min_size(vec2(0.0, 30.0))).clicked()
                    && let Some(p) = rfd::FileDialog::new().pick_file()
                {
                    *path = p.display().to_string();
                }
            });
        }
    }
}

fn multipart_editor(ui: &mut Ui, parts: &mut Vec<FormPart>, scopes: &VarScopes) {
    let p = pal(ui);
    let base = ui.scope_id().with("multipart");
    theme::boxed(ui).show(ui, |ui| {
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        let total = ui.available_width();
        let rest = (total - CHECK_W - 70.0).max(200.0);
        let widths = [CHECK_W, rest * 0.3, 70.0, rest * 0.42, rest * 0.28];
        crate::widgets::table_header(
            ui,
            &[
                ("", widths[0]),
                ("Key", widths[1]),
                ("Type", widths[2]),
                ("Value", widths[3]),
                ("Content-Type", widths[4]),
            ],
            None,
        );
        let mut remove = None;
        for (i, part) in parts.iter_mut().enumerate() {
            let (cells, hovered) = crate::widgets::table_row(ui, &widths, false);
            ui.place(cells[0], egui::Checkbox::without_text(&mut part.enabled));
            table_cell_edit(ui, cells[1], base.with(("k", i)), &mut part.key, Some(scopes), "Key");

            // Type selector (Text / File).
            let kind_resp = ui.interact(cells[2], base.with(("kind", i)), Sense::click());
            let kind_label = if part.kind == FormPartKind::File { "File \u{E136}" } else { "Text \u{E136}" };
            ui.painter().text(
                pos2(cells[2].left() + 8.0, cells[2].center().y),
                Align2::LEFT_CENTER,
                kind_label,
                FontId::proportional(12.0),
                if kind_resp.hovered() { p.text } else { p.text_muted },
            );
            egui::Popup::menu(&kind_resp).show(|ui| {
                for (k, label) in [(FormPartKind::Text, "Text"), (FormPartKind::File, "File")] {
                    if ui.selectable_label(part.kind == k, label).clicked() {
                        part.kind = k;
                        ui.close();
                    }
                }
            });

            if part.kind == FormPartKind::File {
                let name = if part.value.is_empty() {
                    None
                } else {
                    std::path::Path::new(&part.value).file_name().map(|f| f.to_string_lossy().to_string())
                };
                let resp = ui.interact(cells[3], base.with(("file", i)), Sense::click());
                let (text, color) = match &name {
                    Some(n) => (format!("\u{E25A} {n}"), p.text),
                    None => ("Select file…".to_string(), p.info),
                };
                ui.painter().text(
                    pos2(cells[3].left() + 8.0, cells[3].center().y),
                    Align2::LEFT_CENTER,
                    text,
                    FontId::proportional(12.5),
                    color,
                );
                if resp.on_hover_text(&part.value).clicked()
                    && let Some(f) = rfd::FileDialog::new().pick_file()
                {
                    part.value = f.display().to_string();
                }
            } else {
                table_cell_edit(ui, cells[3], base.with(("v", i)), &mut part.value, Some(scopes), "Value");
            }
            let mut ct = cells[4];
            ct.max.x -= DEL_W;
            table_cell_edit(ui, ct, base.with(("ct", i)), &mut part.content_type, None, "Auto");
            if hovered && row_delete(ui, cells[4], base.with(("del", i))) {
                remove = Some(i);
            }
        }
        // Ghost row.
        let ghost_id = base.with("ghost");
        let mut ghost: (String, String) = ui.data(|d| d.get_temp(ghost_id)).unwrap_or_default();
        let (cells, _) = crate::widgets::table_row(ui, &widths, true);
        let k = table_cell_edit(ui, cells[1], base.with(("gk", 0)), &mut ghost.0, None, "Key");
        let v = table_cell_edit(ui, cells[3], base.with(("gv", 0)), &mut ghost.1, None, "Value");
        if (k.changed() || v.changed()) && (!ghost.0.is_empty() || !ghost.1.is_empty()) {
            let (key, value) = std::mem::take(&mut ghost);
            let col = if k.changed() { "k" } else { "v" };
            let len = if k.changed() { key.chars().count() } else { value.chars().count() };
            parts.push(FormPart { key, value, ..FormPart::default() });
            crate::widgets::focus_at_end(ui, base.with((col, parts.len() - 1)), len);
        }
        ui.data_mut(|d| d.insert_temp(ghost_id, ghost));
        if let Some(i) = remove {
            parts.remove(i);
        }
    });
}

// ---------------------------------------------------------------------------------------------
// Scripts

const PRE_SNIPPETS: &[(&str, &str)] = &[
    ("Set an environment variable", "pm.environment.set(\"variable_key\", \"variable_value\");\n"),
    ("Set a collection variable", "pm.collectionVariables.set(\"variable_key\", \"variable_value\");\n"),
    ("Get a variable", "const value = pm.variables.get(\"variable_key\");\n"),
    (
        "Add a header",
        "pm.request.headers.add({ key: \"X-Request-Id\", value: pm.variables.replaceIn(\"{{$guid}}\") });\n",
    ),
    ("Log to console", "console.log(pm.request.url.toString());\n"),
];

const TEST_SNIPPETS: &[(&str, &str)] = &[
    (
        "Status code is 200",
        "pm.test(\"Status code is 200\", function () {\n    pm.response.to.have.status(200);\n});\n",
    ),
    (
        "Response time below 500ms",
        "pm.test(\"Response time is less than 500ms\", function () {\n    pm.expect(pm.response.responseTime).to.be.below(500);\n});\n",
    ),
    (
        "Body contains string",
        "pm.test(\"Body matches string\", function () {\n    pm.expect(pm.response.text()).to.include(\"string_you_want_to_search\");\n});\n",
    ),
    (
        "JSON value check",
        "pm.test(\"Your test name\", function () {\n    var jsonData = pm.response.json();\n    pm.expect(jsonData.value).to.eql(100);\n});\n",
    ),
    (
        "Content-Type header present",
        "pm.test(\"Content-Type is present\", function () {\n    pm.response.to.have.header(\"Content-Type\");\n});\n",
    ),
    ("Save JSON field to env", "const data = pm.response.json();\npm.environment.set(\"token\", data.token);\n"),
];

const SNIPPETS_W: f32 = 210.0;

fn script_hint(tests: bool) -> &'static str {
    if tests {
        "Runs after the response is received. Use pm.test() and pm.expect() to write tests."
    } else {
        "Runs before the request is sent. Use pm.* to set variables or change the request."
    }
}

/// Snippet list; clicking one appends it to `code`.
fn snippets_list(ui: &mut Ui, code: &mut String, tests: bool) {
    let p = pal(ui);
    for (label, snippet) in if tests { TEST_SNIPPETS } else { PRE_SNIPPETS } {
        let resp = ui.add(egui::Label::new(RichText::new(*label).size(12.5).color(p.info)).sense(Sense::click()));
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Insert snippet");
        if resp.clicked() {
            if !code.is_empty() && !code.ends_with('\n') {
                code.push('\n');
            }
            code.push_str(snippet);
        }
        ui.add_space(2.0);
    }
}

/// Left list entry of the Scripts pane ("Pre-request" / "Post-response").
fn script_list_item(ui: &mut Ui, label: &str, selected: bool, has_code: bool, width: f32) -> bool {
    let p = pal(ui);
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 30.0), Sense::click());
    if selected {
        ui.painter().rect_filled(rect, 4.0, p.selected);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 4.0, p.hover);
    }
    ui.painter().text(
        pos2(rect.left() + 10.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(13.0),
        if selected { p.text } else { p.text_muted },
    );
    if has_code {
        ui.painter().circle_filled(pos2(rect.right() - 12.0, rect.center().y), 3.0, p.success);
    }
    resp.clicked()
}

/// Postman v11 Scripts pane: script list | editor | snippets.
fn scripts_pane(ui: &mut Ui, tui: &mut TabUi, scripts: &mut Scripts, scopes: &VarScopes) {
    let p = pal(ui);
    let list_w = 150.0;
    let snip_w = if tui.hide_snippets { 30.0 } else { SNIPPETS_W };
    let editor_w = (ui.available_width() - list_w - snip_w - 32.0).max(200.0);
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_width(list_w);
            ui.spacing_mut().item_spacing.y = 2.0;
            if script_list_item(ui, "Pre-request", !tui.script_post, !scripts.pre_request.trim().is_empty(), list_w) {
                tui.script_post = false;
            }
            if script_list_item(ui, "Post-response", tui.script_post, !scripts.test.trim().is_empty(), list_w) {
                tui.script_post = true;
            }
        });
        let (r, _) = ui.allocate_exact_size(vec2(1.0, 300.0), Sense::hover());
        ui.painter().vline(r.center().x, r.y_range(), Stroke::new(1.0, p.border));
        let tests = tui.script_post;
        let code = if tests { &mut scripts.test } else { &mut scripts.pre_request };
        ui.vertical(|ui| {
            ui.set_width(editor_w);
            ui.label(RichText::new(script_hint(tests)).size(12.0).color(p.text_muted));
            ui.add_space(4.0);
            let id = if tests { "test_script" } else { "pre_script" };
            crate::completion::script_editor(ui, id, code, Some(scopes), 16);
        });
        ui.vertical(|ui| {
            if tui.hide_snippets {
                if theme::icon_button(ui, icon::COPY, "Show snippets").clicked() {
                    tui.hide_snippets = false;
                }
                return;
            }
            ui.set_width(SNIPPETS_W);
            ui.horizontal(|ui| {
                theme::section_label(ui, "Snippets");
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    if theme::icon_button(ui, icon::CARET_RIGHT, "Hide snippets").clicked() {
                        tui.hide_snippets = true;
                    }
                });
            });
            ui.add_space(4.0);
            snippets_list(ui, code, tests);
        });
    });
}

/// Script editor with a snippets column (collection/folder dialog).
pub fn script_editor(ui: &mut Ui, code: &mut String, tests: bool) {
    let p = pal(ui);
    ui.horizontal_top(|ui| {
        let w = (ui.available_width() - SNIPPETS_W - 16.0).max(200.0);
        ui.vertical(|ui| {
            ui.set_width(w);
            ui.label(RichText::new(script_hint(tests)).size(12.0).color(p.text_muted));
            ui.add_space(4.0);
            crate::completion::script_editor(ui, if tests { "test_script" } else { "pre_script" }, code, None, 16);
        });
        ui.vertical(|ui| {
            ui.set_width(SNIPPETS_W);
            theme::section_label(ui, "Snippets");
            ui.add_space(4.0);
            snippets_list(ui, code, tests);
        });
    });
}

// ---------------------------------------------------------------------------------------------
// GraphQL

/// Small muted uppercase pane header ("QUERY", "GRAPHQL VARIABLES").
fn pane_header(ui: &mut Ui, text: &str) {
    let p = pal(ui);
    ui.label(RichText::new(text).size(11.0).color(p.text_muted));
}

pub fn graphql_editor(ui: &mut Ui, tab: &mut Tab, ctx: &EditorCtx, actions: &mut Vec<EditorAction>) {
    // Per-tab widget state, see `http_editor`.
    ui.push_id(tab.id, |ui| graphql_editor_inner(ui, tab, ctx, actions));
}

fn graphql_editor_inner(ui: &mut Ui, tab: &mut Tab, ctx: &EditorCtx, actions: &mut Vec<EditorAction>) {
    header_row(ui, tab, ctx, actions, true);
    let running = tab.running.is_some();
    let Tab { draft, ui: tui, schema, .. } = tab;
    let RequestKind::GraphQl(g) = &mut draft.kind else { return };
    let loading = matches!(schema, GraphQlSchemaState::Loading(_));

    ui.add_space(4.0);
    let (_, fetch) = url_bar(
        ui,
        MethodSlot::Fixed("POST"),
        &mut g.url,
        ctx.scopes,
        "GraphQL endpoint URL",
        running,
        actions,
        100.0,
        |ui| {
            let b = theme::secondary_button(ui, "\u{E094} Schema");
            ui.add_enabled_ui(!loading, |ui| ui.add_sized([92.0, BAR_H], b))
                .inner
                .on_hover_text("Fetch schema (introspection)")
                .clicked()
        },
    );
    if fetch {
        actions.push(EditorAction::FetchSchema);
        tui.show_schema = true;
        tui.schema_fetched_url = Some(g.url.clone());
    } else if auto_introspect(ui, tui, &g.url, loading) {
        // Postman fetches the schema on its own once the endpoint URL settles.
        actions.push(EditorAction::FetchSchema);
        tui.show_schema = true;
    }

    normalize_script_pane(tui);
    if !matches!(tui.pane, RequestPane::Query | RequestPane::Auth | RequestPane::Headers | RequestPane::Scripts) {
        tui.pane = RequestPane::Query;
    }
    let n_headers = g.headers.iter().filter(|h| h.enabled).count();
    sub_tabs(
        ui,
        tui,
        &[
            (RequestPane::Query, "Query", None),
            (RequestPane::Auth, "Authorization", None),
            (RequestPane::Headers, "Headers", Some(n_headers)),
            (RequestPane::Scripts, "Scripts", None),
        ],
        true,
    );

    let show_schema = tui.show_schema && !matches!(schema, GraphQlSchemaState::None);
    if show_schema && tui.pane == RequestPane::Query {
        egui::Panel::right("gql_schema").resizable(true).default_size(280.0).show(ui, |ui| {
            schema_panel(ui, schema, &mut tui.schema_filter, &mut tui.show_schema);
        });
    }
    egui::ScrollArea::vertical().id_salt("gql_scroll").auto_shrink([false, false]).show(ui, |ui| match tui.pane {
        RequestPane::Query => {
            ui.columns(2, |cols| {
                pane_header(&mut cols[0], "QUERY");
                code_editor(&mut cols[0], "gql_query", &mut g.query, Lang::GraphQl, Some(ctx.scopes), 16);

                cols[1].horizontal(|ui| {
                    pane_header(ui, "GRAPHQL VARIABLES");
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        if link_button(ui, "Beautify").clicked()
                            && let Some(p) = pretty_json(&g.variables)
                        {
                            g.variables = p;
                        }
                    });
                });
                code_editor(&mut cols[1], "gql_vars", &mut g.variables, Lang::Json, Some(ctx.scopes), 12);
                cols[1].add_space(6.0);
                cols[1].horizontal(|ui| {
                    ui.label(RichText::new("Operation name").size(12.0).color(pal(ui).text_muted));
                    ui.add_sized(
                        [180.0, 26.0],
                        TextEdit::singleline(&mut g.operation_name)
                            .align(egui::Align2::LEFT_CENTER)
                            .hint_text("optional"),
                    );
                });
            });
        }
        RequestPane::Auth => {
            auth_editor(ui, &mut g.auth, true, ctx.scopes, ctx.inherited_auth.as_ref());
        }
        RequestPane::Headers => {
            theme::section_label(ui, "Headers");
            ui.add_space(2.0);
            kv_table(ui, "gql_headers", &mut g.headers, Some(ctx.scopes), true);
        }
        RequestPane::Scripts => scripts_pane(ui, tui, &mut draft.scripts, ctx.scopes),
        _ => {}
    });
}

/// Seconds the URL must stay unchanged before the schema is fetched automatically.
const INTROSPECT_DEBOUNCE: f64 = 0.8;

/// Whether to fetch the schema now: the URL looks complete, has not changed for
/// [`INTROSPECT_DEBOUNCE`] seconds and differs from the URL the schema was last fetched for.
fn auto_introspect(ui: &Ui, tui: &mut TabUi, url: &str, loading: bool) -> bool {
    let now = ui.input(|i| i.time);
    if tui.schema_url_seen != url {
        tui.schema_url_seen = url.to_string();
        tui.schema_url_changed_at = now;
    }
    let url_ready = {
        let u = url.trim();
        !u.is_empty() && (u.contains("://") || u.starts_with("{{") || u.contains('.') || u.contains("localhost"))
    };
    if loading || !url_ready || tui.schema_fetched_url.as_deref() == Some(url) {
        return false;
    }
    let waited = now - tui.schema_url_changed_at;
    if waited < INTROSPECT_DEBOUNCE {
        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(INTROSPECT_DEBOUNCE - waited + 0.05));
        return false;
    }
    tui.schema_fetched_url = Some(url.to_string());
    true
}

fn schema_panel(ui: &mut Ui, schema: &GraphQlSchemaState, filter: &mut String, show: &mut bool) {
    let p = pal(ui);
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        pane_header(ui, "SCHEMA");
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            if theme::icon_button(ui, icon::X, "Close schema").clicked() {
                *show = false;
            }
        });
    });
    match schema {
        GraphQlSchemaState::None => {}
        GraphQlSchemaState::Loading(_) => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("Fetching schema…").color(p.text_muted));
            });
        }
        GraphQlSchemaState::Failed(e) => {
            ui.label(RichText::new(e).color(p.danger));
        }
        GraphQlSchemaState::Loaded(s) => {
            ui.add_sized(
                [ui.available_width(), 28.0],
                TextEdit::singleline(filter)
                    .align(egui::Align2::LEFT_CENTER)
                    .hint_text("\u{E30C} Search types and fields"),
            );
            ui.add_space(4.0);
            let f = filter.to_lowercase();
            let mono = FontId::monospace(11.5);
            egui::ScrollArea::vertical().id_salt("schema_scroll").auto_shrink([false, false]).show(ui, |ui| {
                let roots = [s.query_type.as_deref(), s.mutation_type.as_deref(), s.subscription_type.as_deref()];
                let mut types: Vec<_> = s.user_types().collect();
                types.sort_by_key(|t| (!roots.contains(&Some(t.name.as_str())), t.name.clone()));
                for t in types {
                    let matches = f.is_empty()
                        || t.name.to_lowercase().contains(&f)
                        || t.fields.iter().any(|fl| fl.name.to_lowercase().contains(&f));
                    if !matches {
                        continue;
                    }
                    let mut title = LayoutJob::default();
                    title.append(
                        &t.name,
                        0.0,
                        TextFormat { font_id: FontId::proportional(13.0), color: p.text, ..Default::default() },
                    );
                    title.append(
                        &t.kind.to_lowercase(),
                        8.0,
                        TextFormat { font_id: FontId::proportional(11.0), color: p.text_faint, ..Default::default() },
                    );
                    egui::CollapsingHeader::new(title)
                        .id_salt(&t.name)
                        .default_open(roots.contains(&Some(t.name.as_str())))
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 3.0;
                            if !t.description.is_empty() {
                                ui.label(RichText::new(&t.description).size(11.5).color(p.text_muted));
                            }
                            for fl in &t.fields {
                                let mut job = LayoutJob::default();
                                let fmt = |c| TextFormat { font_id: mono.clone(), color: c, ..Default::default() };
                                job.append(&fl.name, 0.0, fmt(p.text));
                                if !fl.args.is_empty() {
                                    let args = fl
                                        .args
                                        .iter()
                                        .map(|a| format!("{}: {}", a.name, a.type_name))
                                        .collect::<Vec<_>>()
                                        .join(", ");
                                    job.append(&format!("({args})"), 0.0, fmt(p.text_muted));
                                }
                                job.append(": ", 0.0, fmt(p.text_faint));
                                job.append(&fl.type_name, 0.0, fmt(p.info));
                                let resp = ui.add(egui::Label::new(job).wrap());
                                if !fl.description.is_empty() {
                                    resp.on_hover_text(&fl.description);
                                }
                            }
                            for v in &t.enum_values {
                                ui.label(RichText::new(v).font(mono.clone()).color(p.success));
                            }
                        });
                }
            });
        }
    }
}
