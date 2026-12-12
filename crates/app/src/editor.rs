//! Request editors for HTTP and GraphQL tabs, plus the shared scripts pane.

use crate::highlight::{Lang, pretty_json};
use crate::tab::{GraphQlSchemaState, RequestPane, Tab};
use crate::widgets::*;
use egui::{RichText, TextEdit, Ui};
use postman_core::model::*;
use postman_core::url_util::{params_from_url, with_params};
use postman_core::vars::VarScopes;

/// Things the editor asks the app to do (applied after drawing).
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

pub fn header_row(ui: &mut Ui, tab: &mut Tab, ctx: &EditorCtx, actions: &mut Vec<EditorAction>, can_code: bool) {
    ui.horizontal(|ui| {
        if let Some(loc) = &ctx.location {
            ui.weak(format!("{loc} /"));
        } else {
            ui.weak("Unsaved /");
        }
        ui.add(
            TextEdit::singleline(&mut tab.draft.name)
                .desired_width(260.0)
                .frame(egui::Frame::NONE)
                .font(egui::TextStyle::Heading),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let save = ui.add_enabled(tab.is_dirty() || tab.source.is_none(), egui::Button::new("💾 Save"));
            if save.on_hover_text("Save (Ctrl/Cmd+S)").clicked() {
                actions.push(EditorAction::Save);
            }
            if can_code && ui.button("</>").on_hover_text("Code snippet").clicked() {
                actions.push(EditorAction::CodeSnippet);
            }
        });
    });
}

fn send_button(ui: &mut Ui, running: bool, actions: &mut Vec<EditorAction>) {
    if running {
        if ui.add_sized([80.0, 24.0], egui::Button::new("Cancel")).clicked() {
            actions.push(EditorAction::Cancel);
        }
    } else {
        let b = egui::Button::new(RichText::new("Send").strong().color(egui::Color32::WHITE))
            .fill(egui::Color32::from_rgb(40, 110, 220));
        if ui.add_sized([80.0, 24.0], b).on_hover_text("Send (Ctrl/Cmd+Enter)").clicked() {
            actions.push(EditorAction::Send);
        }
    }
}

pub fn http_editor(ui: &mut Ui, tab: &mut Tab, ctx: &EditorCtx, actions: &mut Vec<EditorAction>) {
    header_row(ui, tab, ctx, actions, true);
    let running = tab.running.is_some();
    let Tab { draft, ui: tui, .. } = tab;
    let RequestKind::Http(h) = &mut draft.kind else { return };

    ui.horizontal(|ui| {
        let current = h.method.clone();
        egui::ComboBox::from_id_salt("method")
            .selected_text(RichText::new(&current).strong().color(method_color(&current)))
            .width(90.0)
            .show_ui(ui, |ui| {
                for m in HTTP_METHODS {
                    if ui.selectable_label(current == m, RichText::new(m).color(method_color(m))).clicked() {
                        h.method = m.to_string();
                    }
                }
            });
        let w = ui.available_width() - 90.0;
        let resp = var_line(ui, &mut h.url, ctx.scopes, "Enter URL or paste text", w);
        if resp.changed() {
            h.params = params_from_url(&h.url, &h.params);
        }
        send_button(ui, running, actions);
    });

    let body_label = if matches!(h.body, Body::None) { "Body".to_string() } else { "Body ●".to_string() };
    let scripts_n = [&draft.scripts.pre_request, &draft.scripts.test].iter().filter(|s| !s.trim().is_empty()).count();
    let RequestKind::Http(h) = &mut draft.kind else { return };
    ui.add_space(4.0);
    pane_tabs(
        ui,
        &mut tui.pane,
        &[
            (RequestPane::Params, count_label("Params", h.params.iter().filter(|p| p.enabled).count())),
            (RequestPane::Auth, "Authorization".into()),
            (RequestPane::Headers, count_label("Headers", h.headers.iter().filter(|p| p.enabled).count())),
            (RequestPane::Body, body_label),
            (RequestPane::PreRequest, "Pre-request Script".into()),
            (
                RequestPane::Tests,
                count_label("Tests", scripts_n.min(1) * usize::from(!draft.scripts.test.trim().is_empty())),
            ),
        ],
    );
    ui.separator();
    egui::ScrollArea::vertical().id_salt("req_scroll").auto_shrink([false, false]).show(ui, |ui| match tui.pane {
        RequestPane::Params => {
            ui.horizontal(|ui| {
                ui.strong("Query Params");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.toggle_value(&mut tui.bulk_params, "Bulk Edit");
                });
            });
            let changed = if tui.bulk_params {
                bulk_edit(ui, "params_bulk", &mut h.params)
            } else {
                kv_table(ui, "params", &mut h.params, Some(ctx.scopes), true)
            };
            if changed {
                h.url = with_params(&h.url, &h.params);
            }
        }
        RequestPane::Auth => {
            auth_editor(ui, &mut h.auth, true, ctx.scopes, ctx.inherited_auth.as_ref());
        }
        RequestPane::Headers => {
            ui.horizontal(|ui| {
                ui.strong("Headers");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.toggle_value(&mut tui.bulk_headers, "Bulk Edit");
                });
            });
            if tui.bulk_headers {
                bulk_edit(ui, "headers_bulk", &mut h.headers);
            } else {
                kv_table(ui, "headers", &mut h.headers, Some(ctx.scopes), true);
            }
            ui.add_space(6.0);
            ui.weak("Auth, Content-Type and User-Agent headers are added automatically when not set here.");
        }
        RequestPane::Body => body_editor(ui, &mut h.body, ctx.scopes),
        RequestPane::PreRequest => script_editor(ui, &mut draft.scripts.pre_request, false),
        RequestPane::Tests => script_editor(ui, &mut draft.scripts.test, true),
        _ => tui.pane = RequestPane::Params,
    });
}

fn body_editor(ui: &mut Ui, body: &mut Body, scopes: &VarScopes) {
    ui.horizontal(|ui| {
        let modes: [(&str, Body); 5] = [
            ("none", Body::None),
            ("form-data", Body::Multipart { parts: vec![] }),
            ("x-www-form-urlencoded", Body::UrlEncoded { fields: vec![] }),
            ("raw", Body::Raw { text: String::new(), lang: RawLang::Json }),
            ("binary", Body::Binary { path: String::new() }),
        ];
        for (label, value) in modes {
            let same = std::mem::discriminant(body) == std::mem::discriminant(&value);
            if ui.radio(same, label).clicked() && !same {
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
            ui.separator();
            egui::ComboBox::from_id_salt("raw_lang").selected_text(lang.label()).width(100.0).show_ui(ui, |ui| {
                for l in RawLang::ALL {
                    ui.selectable_value(lang, l, l.label());
                }
            });
            if *lang == RawLang::Json && ui.small_button("Beautify").clicked() {
                if let Some(p) = pretty_json(text) {
                    *text = p;
                }
            }
        }
    });
    ui.add_space(4.0);
    match body {
        Body::None => {
            ui.weak("This request does not have a body.");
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
                ui.add(TextEdit::singleline(path).hint_text("File path").desired_width(400.0));
                if ui.button("Select file…").clicked() {
                    if let Some(p) = rfd::FileDialog::new().pick_file() {
                        *path = p.display().to_string();
                    }
                }
            });
        }
    }
}

fn multipart_editor(ui: &mut Ui, parts: &mut Vec<FormPart>, scopes: &VarScopes) {
    let mut remove = None;
    let col = ((ui.available_width() - 260.0) / 2.0).max(120.0);
    egui::Grid::new("multipart").num_columns(6).spacing([6.0, 4.0]).show(ui, |ui| {
        ui.label("");
        ui.weak("Key");
        ui.weak("Type");
        ui.weak("Value");
        ui.weak("Content-Type");
        ui.label("");
        ui.end_row();
        for (i, p) in parts.iter_mut().enumerate() {
            ui.push_id(i, |ui| ui.checkbox(&mut p.enabled, ""));
            var_line(ui, &mut p.key, scopes, "Key", col * 0.7);
            ui.push_id(("kind", i), |ui| {
                egui::ComboBox::from_id_salt("kind")
                    .selected_text(if p.kind == FormPartKind::File { "File" } else { "Text" })
                    .width(60.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut p.kind, FormPartKind::Text, "Text");
                        ui.selectable_value(&mut p.kind, FormPartKind::File, "File");
                    });
            });
            if p.kind == FormPartKind::File {
                ui.horizontal(|ui| {
                    let name = if p.value.is_empty() {
                        "No file".to_string()
                    } else {
                        std::path::Path::new(&p.value)
                            .file_name()
                            .map(|f| f.to_string_lossy().to_string())
                            .unwrap_or_default()
                    };
                    ui.label(name).on_hover_text(&p.value);
                    if ui.small_button("Select…").clicked() {
                        if let Some(f) = rfd::FileDialog::new().pick_file() {
                            p.value = f.display().to_string();
                        }
                    }
                });
            } else {
                var_line(ui, &mut p.value, scopes, "Value", col);
            }
            ui.add(TextEdit::singleline(&mut p.content_type).hint_text("auto").desired_width(110.0));
            if ui.small_button("✕").clicked() {
                remove = Some(i);
            }
            ui.end_row();
        }
    });
    if let Some(i) = remove {
        parts.remove(i);
    }
    if ui.button("+ Add field").clicked() {
        parts.push(FormPart::default());
    }
}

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

pub fn script_editor(ui: &mut Ui, code: &mut String, tests: bool) {
    ui.horizontal_top(|ui| {
        let w = (ui.available_width() - 220.0).max(200.0);
        ui.vertical(|ui| {
            ui.set_width(w);
            ui.weak(if tests {
                "Test scripts run after the response is received (JavaScript, pm.* API)."
            } else {
                "Pre-request scripts run before the request is sent (JavaScript, pm.* API)."
            });
            code_editor(ui, if tests { "test_script" } else { "pre_script" }, code, Lang::JavaScript, None, 16);
        });
        ui.vertical(|ui| {
            ui.strong("Snippets");
            for (label, snippet) in if tests { TEST_SNIPPETS } else { PRE_SNIPPETS } {
                if ui.link(*label).clicked() {
                    if !code.is_empty() && !code.ends_with('\n') {
                        code.push('\n');
                    }
                    code.push_str(snippet);
                }
            }
        });
    });
}

pub fn graphql_editor(ui: &mut Ui, tab: &mut Tab, ctx: &EditorCtx, actions: &mut Vec<EditorAction>) {
    header_row(ui, tab, ctx, actions, true);
    let running = tab.running.is_some();
    let Tab { draft, ui: tui, schema, .. } = tab;
    let RequestKind::GraphQl(g) = &mut draft.kind else { return };
    ui.horizontal(|ui| {
        ui.label(RichText::new("POST").strong().color(method_color("POST")));
        let w = ui.available_width() - 200.0;
        var_line(ui, &mut g.url, ctx.scopes, "GraphQL endpoint URL", w);
        let loading = matches!(schema, GraphQlSchemaState::Loading(_));
        if ui
            .add_enabled(!loading, egui::Button::new("⟳ Schema"))
            .on_hover_text("Fetch schema (introspection)")
            .clicked()
        {
            actions.push(EditorAction::FetchSchema);
            tui.show_schema = true;
        }
        send_button(ui, running, actions);
    });
    ui.add_space(4.0);
    if !matches!(
        tui.pane,
        RequestPane::Query | RequestPane::Auth | RequestPane::Headers | RequestPane::PreRequest | RequestPane::Tests
    ) {
        tui.pane = RequestPane::Query;
    }
    pane_tabs(
        ui,
        &mut tui.pane,
        &[
            (RequestPane::Query, "Query".into()),
            (RequestPane::Auth, "Authorization".into()),
            (RequestPane::Headers, count_label("Headers", g.headers.iter().filter(|h| h.enabled).count())),
            (RequestPane::PreRequest, "Pre-request Script".into()),
            (RequestPane::Tests, "Tests".into()),
        ],
    );
    ui.separator();
    let show_schema = tui.show_schema && !matches!(schema, GraphQlSchemaState::None);
    if show_schema && tui.pane == RequestPane::Query {
        egui::Panel::right("gql_schema").resizable(true).default_size(260.0).show(ui, |ui| {
            schema_panel(ui, schema, &mut tui.schema_filter, &mut tui.show_schema);
        });
    }
    egui::ScrollArea::vertical().id_salt("gql_scroll").auto_shrink([false, false]).show(ui, |ui| match tui.pane {
        RequestPane::Query => {
            ui.columns(2, |cols| {
                cols[0].strong("Query");
                code_editor(&mut cols[0], "gql_query", &mut g.query, Lang::GraphQl, Some(ctx.scopes), 16);
                cols[1].horizontal(|ui| {
                    ui.strong("Variables");
                    if ui.small_button("Beautify").clicked() {
                        if let Some(p) = pretty_json(&g.variables) {
                            g.variables = p;
                        }
                    }
                });
                code_editor(&mut cols[1], "gql_vars", &mut g.variables, Lang::Json, Some(ctx.scopes), 16);
                cols[1].horizontal(|ui| {
                    ui.weak("Operation name");
                    ui.add(TextEdit::singleline(&mut g.operation_name).hint_text("optional").desired_width(160.0));
                });
            });
        }
        RequestPane::Auth => {
            auth_editor(ui, &mut g.auth, true, ctx.scopes, ctx.inherited_auth.as_ref());
        }
        RequestPane::Headers => {
            kv_table(ui, "gql_headers", &mut g.headers, Some(ctx.scopes), true);
        }
        RequestPane::PreRequest => script_editor(ui, &mut draft.scripts.pre_request, false),
        RequestPane::Tests => script_editor(ui, &mut draft.scripts.test, true),
        _ => {}
    });
}

fn schema_panel(ui: &mut Ui, schema: &GraphQlSchemaState, filter: &mut String, show: &mut bool) {
    ui.horizontal(|ui| {
        ui.strong("Schema");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("✕").clicked() {
                *show = false;
            }
        });
    });
    match schema {
        GraphQlSchemaState::None => {}
        GraphQlSchemaState::Loading(_) => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Fetching schema…");
            });
        }
        GraphQlSchemaState::Failed(e) => {
            ui.colored_label(egui::Color32::from_rgb(230, 90, 90), e);
        }
        GraphQlSchemaState::Loaded(s) => {
            ui.add(TextEdit::singleline(filter).hint_text("Filter types/fields"));
            let f = filter.to_lowercase();
            egui::ScrollArea::vertical().id_salt("schema_scroll").show(ui, |ui| {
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
                    egui::CollapsingHeader::new(
                        RichText::new(format!("{} ({})", t.name, t.kind.to_lowercase())).monospace(),
                    )
                    .id_salt(&t.name)
                    .default_open(roots.contains(&Some(t.name.as_str())))
                    .show(ui, |ui| {
                        if !t.description.is_empty() {
                            ui.weak(&t.description);
                        }
                        for fl in &t.fields {
                            let args = if fl.args.is_empty() {
                                String::new()
                            } else {
                                format!(
                                    "({})",
                                    fl.args
                                        .iter()
                                        .map(|a| format!("{}: {}", a.name, a.type_name))
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                )
                            };
                            ui.label(
                                RichText::new(format!("{}{}: {}", fl.name, args, fl.type_name)).monospace().size(11.5),
                            )
                            .on_hover_text(&fl.description);
                        }
                        for v in &t.enum_values {
                            ui.label(RichText::new(v).monospace().size(11.5));
                        }
                    });
                }
            });
        }
    }
}
