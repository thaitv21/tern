//! gRPC editor (Postman layout): URL bar, method selector grouped by service, Invoke,
//! Message / Authorization / Metadata / Service definition panes, and a response area with
//! Response / Metadata / Trailers tabs. Streaming calls reuse the session message log.

use crate::app::tab_context;
use crate::editor::{EditorAction, EditorCtx, header_row};
use crate::highlight::{Lang, pretty_json};
use crate::runtime::Pending;
use crate::session_ui::{
    SessionState, composer, danger_button, delete_button, dot_pill, empty_state, grid_header, grid_row, link_button,
    message_log, pane_strip, response_title_row, scroll_pane, single_line, url_bar, url_field, vsep,
};
use crate::state::AppState;
use crate::tab::RequestPane;
use crate::theme::icon;
use crate::theme::{self, pal};
use crate::widgets::*;
use egui::{Align, Align2, FontId, Layout, RichText, Sense, Ui, pos2, vec2};
use std::sync::Arc;
use std::time::Duration;
use tern_core::model::*;
use tern_core::resolve::{effective_auth, resolve_target};
use tern_protocols::ProtocolError;
use tern_protocols::grpc::{GrpcResponse, GrpcSchema, GrpcTarget, MethodInfo, call, stream};
use tern_protocols::session::{OutMessage, SessionCommand};

/// Width of the Invoke / Cancel button.
const ACTION_W: f32 = 112.0;
const BAR_H: f32 = 32.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum ResponseTab {
    #[default]
    Response,
    Metadata,
    Trailers,
}

#[derive(Default)]
pub struct GrpcState {
    pub schema: Option<GrpcSchema>,
    /// Proto source the schema was loaded from (to detect staleness).
    pub schema_source: Option<(String, ProtoSource)>,
    pub loading: Option<Pending<Result<GrpcSchema, String>>>,
    pub schema_error: Option<String>,
    pub call: Option<Pending<Result<GrpcResponse, ProtocolError>>>,
    pub last: Option<Result<GrpcResponse, String>>,
    /// Invoke right after the schema finishes loading.
    pub invoke_after_load: bool,
    /// Selected tab of the unary response view.
    response_tab: ResponseTab,
}

pub fn poll_grpc(state: &mut AppState) {
    let mut invoke = vec![];
    for (i, tab) in state.tabs.iter_mut().enumerate() {
        let g = &mut tab.grpc;
        if let Some(res) = g.loading.as_ref().and_then(|p| p.take()) {
            g.loading = None;
            match res {
                Ok(s) => {
                    if let RequestKind::Grpc(r) = &mut tab.draft.kind {
                        // Pick the first service/method when none (or an unknown one) is selected.
                        let services = s.services();
                        if !services.iter().any(|sv| sv.name == r.service)
                            && let Some(first) = services.first()
                        {
                            r.service = first.name.clone();
                            r.method = first.methods.first().map(|m| m.name.clone()).unwrap_or_default();
                        }
                    }
                    g.schema = Some(s);
                    g.schema_error = None;
                    if g.invoke_after_load {
                        invoke.push(i);
                    }
                }
                Err(e) => {
                    g.schema_error = Some(e);
                    g.schema = None;
                }
            }
            g.invoke_after_load = false;
        }
        if let Some(res) = g.call.as_ref().and_then(|p| p.take()) {
            g.call = None;
            g.last = Some(res.map_err(|e| e.to_string()));
        }
    }
    for i in invoke {
        invoke_call(state, i);
    }
}

fn target(state: &AppState, idx: usize) -> Option<GrpcTarget> {
    let tab = &state.tabs[idx];
    let RequestKind::Grpc(r) = &tab.draft.kind else { return None };
    let scopes = state.scopes_for(tab);
    let coll = tab.source.and_then(|s| state.workspace.collection(s.collection));
    let auth = effective_auth(coll, tab.draft.id, &r.auth);
    let (url, metadata) = resolve_target(&r.url, &r.metadata, &auth, &scopes, "http");
    let metadata = metadata.into_iter().map(|(k, v)| (k.to_lowercase(), v)).collect();
    let timeout = (state.settings.timeout_ms > 0).then(|| Duration::from_millis(state.settings.timeout_ms));
    Some(GrpcTarget { url, metadata, timeout })
}

fn load_schema(state: &mut AppState, idx: usize, then_invoke: bool) {
    let Some(t) = target(state, idx) else { return };
    let RequestKind::Grpc(r) = &state.tabs[idx].draft.kind else { return };
    let source = r.proto.clone();
    let scopes = state.scopes_for(&state.tabs[idx]);
    let pending = state.rt.spawn(&state.ctx, async move {
        match source {
            ProtoSource::Reflection => {
                GrpcSchema::from_reflection(&t.url, &t.metadata).await.map_err(|e| e.to_string())
            }
            ProtoSource::Files { files, import_paths } => {
                let files: Vec<String> = files.iter().map(|f| scopes.substitute(f)).collect();
                let imports: Vec<String> = import_paths.iter().map(|f| scopes.substitute(f)).collect();
                tokio::task::spawn_blocking(move || GrpcSchema::from_files(&files, &imports))
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r.map_err(|e| e.to_string()))
            }
        }
    });
    let RequestKind::Grpc(r) = &state.tabs[idx].draft.kind else { return };
    let key = (r.url.clone(), r.proto.clone());
    let g = &mut state.tabs[idx].grpc;
    g.loading = Some(pending);
    g.schema_source = Some(key);
    g.invoke_after_load = then_invoke;
}

fn selected_method(g: &GrpcState, r: &GrpcRequest) -> Option<MethodInfo> {
    g.schema.as_ref().and_then(|s| s.method(&r.service, &r.method))
}

fn invoke_call(state: &mut AppState, idx: usize) {
    let tab = &state.tabs[idx];
    let RequestKind::Grpc(r) = &tab.draft.kind else { return };
    let stale = tab.grpc.schema_source.as_ref() != Some(&(r.url.clone(), r.proto.clone()));
    if tab.grpc.schema.is_none() || stale {
        load_schema(state, idx, true);
        return;
    }
    let Some(t) = target(state, idx) else { return };
    let tab = &state.tabs[idx];
    let RequestKind::Grpc(r) = &tab.draft.kind else { return };
    let Some(m) = selected_method(&tab.grpc, r) else {
        state.toasts.warn("Select a service and method first.");
        return;
    };
    let schema = tab.grpc.schema.clone().unwrap();
    let scopes = state.scopes_for(tab);
    let json = scopes.substitute(&r.message);
    let (service, method) = (r.service.clone(), r.method.clone());
    if m.client_streaming || m.server_streaming {
        let ctx = state.ctx.clone();
        let handle = stream(state.rt.handle(), t, schema, service, method, Arc::new(move || ctx.request_repaint()));
        let mut session = SessionState::new(handle);
        if !m.client_streaming {
            // Server streaming: the first message starts the call.
            session.send(SessionCommand::Send(OutMessage::text(json)));
        }
        state.tabs[idx].session = Some(session);
        state.tabs[idx].grpc.last = None;
    } else {
        let pending = state.rt.spawn(&state.ctx, async move { call(&t, &schema, &service, &method, &json).await });
        state.tabs[idx].session = None;
        state.tabs[idx].grpc.call = Some(pending);
    }
}

fn kind_tag(m: &MethodInfo) -> &'static str {
    match (m.client_streaming, m.server_streaming) {
        (false, false) => "unary",
        (false, true) => "server",
        (true, false) => "client",
        (true, true) => "bidi",
    }
}

pub fn show(ui: &mut Ui, state: &mut AppState, idx: usize) {
    let scopes = state.scopes_for(&state.tabs[idx]);
    let (location, inherited_auth) = tab_context(state, idx);
    let ectx = EditorCtx { scopes: &scopes, location, inherited_auth };
    let mut actions = vec![];
    let mut do_load = false;
    let mut do_invoke = false;
    let mut stream_cmd: Option<SessionCommand> = None;
    let avail = ui.available_height();
    {
        let tab = &mut state.tabs[idx];
        let tab_id = tab.id;
        let streaming = tab.session.as_ref().is_some_and(|s| s.is_connected());
        let busy = tab.grpc.call.is_some() || tab.grpc.loading.is_some();
        egui::Panel::top("grpc_editor")
            .resizable(true)
            .default_size(avail * 0.5)
            .size_range(170.0..=(avail - 80.0).max(171.0))
            .show(ui, |ui| {
                // Scope widget ids by tab so editor state (undo history, scroll, combos) is per tab.
                ui.push_id(tab_id, |ui| {
                    header_row(ui, tab, &ectx, &mut actions, false);
                    ui.add_space(4.0);
                    let p = pal(ui);
                    let label_color = theme::kind_color(&tab.draft.kind, p.dark);
                    let crate::tab::Tab { draft, ui: tui, grpc, .. } = tab;
                    let RequestKind::Grpc(r) = &mut draft.kind else { return };
                    let method = selected_method(grpc, r);

                    // URL bar · method selector · Invoke
                    ui.horizontal(|ui| {
                        let spacing = ui.spacing().item_spacing.x;
                        let picker_w = (ui.available_width() * 0.3).clamp(180.0, 320.0);
                        let bar_w = (ui.available_width() - ACTION_W - picker_w - spacing * 2.0).max(120.0);
                        url_bar(ui, bar_w, |ui| {
                            ui.label(RichText::new("gRPC").size(11.5).strong().color(label_color));
                            vsep(ui);
                            let url = r.url.trim_start().to_ascii_lowercase();
                            let tls = url.starts_with("https://") || url.starts_with("grpcs://");
                            let w = ui.available_width() - if tls { 24.0 } else { 0.0 };
                            url_field(ui, &mut r.url, &scopes, "localhost:50051 · http:// or https:// (TLS)", w);
                            if tls {
                                ui.label(RichText::new(icon::LOCK_SIMPLE).size(12.0).color(p.text_muted))
                                    .on_hover_text("TLS (https)");
                            }
                        });
                        method_picker(ui, r, grpc, picker_w, &mut do_load);
                        if streaming {
                            let b = danger_button(ui, "Cancel");
                            if ui.add_sized([ACTION_W, BAR_H], b).on_hover_text("Cancel the stream").clicked() {
                                stream_cmd = Some(SessionCommand::Close);
                            }
                        } else if busy {
                            let label = if grpc.loading.is_some() { "Loading…" } else { "Invoking…" };
                            let b = theme::primary_button(ui, label);
                            ui.add_enabled_ui(false, |ui| ui.add_sized([ACTION_W, BAR_H], b));
                        } else {
                            let label = match &method {
                                Some(m) if m.client_streaming => "Start stream",
                                _ => "Invoke",
                            };
                            let b = theme::primary_button(ui, label);
                            if ui.add_sized([ACTION_W, BAR_H], b).clicked() {
                                do_invoke = true;
                            }
                        }
                    });
                    if let Some(e) = &grpc.schema_error {
                        ui.add_space(4.0);
                        ui.label(RichText::new(e).size(12.0).color(p.danger));
                    }
                    ui.add_space(6.0);

                    // Panes
                    let metadata = r.metadata.iter().filter(|m| m.enabled && !m.key.is_empty()).count();
                    let panes = [
                        (RequestPane::Body, "Message", None),
                        (RequestPane::Auth, "Authorization", None),
                        (RequestPane::Headers, "Metadata", Some(metadata)),
                        (RequestPane::Settings, "Service definition", None),
                    ];
                    ui.spacing_mut().item_spacing.y = 0.0;
                    pane_strip(ui, &mut tui.pane, &panes);
                    match tui.pane {
                        RequestPane::Headers => scroll_pane(ui, "grpc_meta_pane", |ui| {
                            kv_table(ui, "grpc_meta", &mut r.metadata, Some(&scopes), false);
                        }),
                        RequestPane::Auth => scroll_pane(ui, "grpc_auth_pane", |ui| {
                            auth_editor(ui, &mut r.auth, true, &scopes, ectx.inherited_auth.as_ref());
                        }),
                        RequestPane::Settings => scroll_pane(ui, "grpc_def_pane", |ui| {
                            service_definition(ui, r, grpc, &mut do_load);
                        }),
                        _ => {
                            let h = ui.available_height();
                            let client_stream = streaming && method.as_ref().is_some_and(|m| m.client_streaming);
                            let can_example = grpc.schema.is_some() && method.is_some();
                            let (mut example, mut beautify) = (false, false);
                            composer(ui, "grpc_msg", &mut r.message, Lang::Json, Some(&scopes), "{ }", h, |ui| {
                                example = link_button(ui, "Generate example", can_example).clicked();
                                beautify = link_button(ui, "Beautify", true).clicked();
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.add_space(4.0);
                                    if client_stream {
                                        let end = theme::secondary_button(ui, "End stream").min_size(vec2(0.0, 26.0));
                                        if ui.add(end).clicked() {
                                            stream_cmd = Some(SessionCommand::End);
                                        }
                                        let send = theme::primary_button(ui, "Send").min_size(vec2(72.0, 26.0));
                                        if ui.add(send).clicked() {
                                            stream_cmd = Some(SessionCommand::Send(OutMessage::text(String::new())));
                                        }
                                    } else if let Some(m) = &method {
                                        let io = format!("{} → {}", short(&m.input_type), short(&m.output_type));
                                        ui.label(RichText::new(io).size(12.0).color(p.text_muted));
                                    }
                                });
                            });
                            // The message is substituted here (after the composer released the text).
                            if let Some(SessionCommand::Send(m)) = &mut stream_cmd {
                                *m = OutMessage::text(scopes.substitute(&r.message));
                            }
                            if example && let (Some(schema), Some(m)) = (&grpc.schema, &method) {
                                r.message = schema.example_json(&m.input_type);
                            }
                            if beautify && let Some(pj) = pretty_json(&r.message) {
                                r.message = pj;
                            }
                        }
                    }
                });
            });
        egui::CentralPanel::default().show(ui, |ui| {
            ui.push_id(tab_id, |ui| {
                if let Some(s) = &mut tab.session {
                    message_log(ui, s, &[]);
                    return;
                }
                let p = pal(ui);
                let GrpcState { last, call, response_tab, .. } = &mut tab.grpc;
                match last {
                    None if call.is_some() => {
                        response_title_row(ui, |ui| {
                            crate::theme::spinner(ui);
                            ui.label(RichText::new("Calling…").size(12.0).color(p.text_muted));
                        });
                        theme::hline(ui);
                    }
                    None => {
                        response_title_row(ui, |_| {});
                        theme::hline(ui);
                        empty_state(ui, "Select a method and click Invoke to see the response.");
                    }
                    Some(Err(e)) => {
                        response_title_row(ui, |ui| {
                            dot_pill(ui, "Error", p.danger, true);
                        });
                        theme::hline(ui);
                        ui.add_space(8.0);
                        egui::ScrollArea::vertical().id_salt("grpc_err").auto_shrink([false, false]).show(ui, |ui| {
                            ui.label(RichText::new(e.as_str()).color(p.danger));
                        });
                    }
                    Some(Ok(resp)) => grpc_response(ui, resp, response_tab),
                }
            })
        });
    }
    if do_load {
        load_schema(state, idx, false);
    }
    if do_invoke {
        invoke_call(state, idx);
    }
    if let Some(c) = stream_cmd
        && let Some(s) = &mut state.tabs[idx].session
    {
        s.send(c);
    }
    for a in actions {
        if a == EditorAction::Save && state.save_tab(idx) {
            state.toasts.info("Saved");
        }
    }
}

/// "Select a method" combo box: services as muted headers, methods with a kind tag.
fn method_picker(ui: &mut Ui, r: &mut GrpcRequest, grpc: &GrpcState, width: f32, do_load: &mut bool) {
    let p = pal(ui);
    let text = if r.method.is_empty() {
        RichText::new("Select a method").color(p.text_muted)
    } else {
        RichText::new(format!("{} / {}", short(&r.service), r.method)).color(p.text)
    };
    egui::ComboBox::from_id_salt("grpc_method")
        .icon(crate::theme::combo_caret)
        .selected_text(text)
        .width(width)
        .height(420.0)
        .show_ui(ui, |ui| {
            ui.set_min_width(width.max(280.0));
            ui.spacing_mut().item_spacing.y = 0.0;
            let services = grpc.schema.as_ref().map(|s| s.services()).unwrap_or_default();
            if services.is_empty() {
                if grpc.loading.is_some() {
                    ui.horizontal(|ui| {
                        crate::theme::spinner(ui);
                        ui.label(RichText::new("Loading services…").color(p.text_muted));
                    });
                } else {
                    ui.label(RichText::new("No services loaded.").color(p.text_faint));
                    ui.add_space(4.0);
                    if link_button(ui, "Load service definition", true).clicked() {
                        *do_load = true;
                        ui.close();
                    }
                }
                return;
            }
            for (si, s) in services.iter().enumerate() {
                if si > 0 {
                    ui.add_space(4.0);
                }
                let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::hover());
                let g = single_line(ui, &s.name, FontId::proportional(11.5), p.text_muted, rect.width() - 12.0);
                ui.painter().galley(pos2(rect.left() + 6.0, rect.center().y - g.size().y / 2.0), g, p.text_muted);
                for m in &s.methods {
                    let selected = s.name == r.service && m.name == r.method;
                    if method_row(ui, m, selected).clicked() {
                        r.service = s.name.clone();
                        r.method = m.name.clone();
                        ui.close();
                    }
                }
            }
        });
}

fn method_row(ui: &mut Ui, m: &MethodInfo, selected: bool) -> egui::Response {
    let p = pal(ui);
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::click());
    if selected {
        ui.painter().rect_filled(rect, 4.0, p.selected);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 4.0, p.hover);
    }
    let tag = ui.painter().layout_no_wrap(kind_tag(m).to_string(), FontId::proportional(10.5), p.text_muted);
    let tag_rect = egui::Rect::from_min_size(
        pos2(rect.right() - 8.0 - tag.size().x - 10.0, rect.center().y - 8.0),
        vec2(tag.size().x + 10.0, 16.0),
    );
    ui.painter().rect_filled(tag_rect, 3.0, p.button);
    ui.painter().galley(pos2(tag_rect.left() + 5.0, tag_rect.center().y - tag.size().y / 2.0), tag, p.text_muted);
    let name_w = tag_rect.left() - rect.left() - 24.0;
    let g = single_line(ui, &m.name, FontId::proportional(13.0), p.text, name_w);
    ui.painter().galley(pos2(rect.left() + 16.0, rect.center().y - g.size().y / 2.0), g, p.text);
    resp.on_hover_text(format!("{} → {}", short(&m.input_type), short(&m.output_type)))
}

/// "Service definition" pane: server reflection or .proto files + import paths, and a Load button.
fn service_definition(ui: &mut Ui, r: &mut GrpcRequest, grpc: &GrpcState, do_load: &mut bool) {
    let p = pal(ui);
    let mut reflection = matches!(r.proto, ProtoSource::Reflection);
    if theme::segmented(ui, &mut reflection, &[(true, "Server reflection"), (false, "Proto files")]) {
        r.proto = if reflection {
            ProtoSource::Reflection
        } else {
            ProtoSource::Files { files: vec![], import_paths: vec![] }
        };
    }
    ui.add_space(6.0);
    match &mut r.proto {
        ProtoSource::Reflection => {
            ui.label(
                RichText::new(
                    "Services and messages are discovered with the gRPC server reflection API of the URL above.",
                )
                .size(12.0)
                .color(p.text_muted),
            );
        }
        ProtoSource::Files { files, import_paths } => {
            theme::section_label(ui, "Proto files");
            path_table(ui, "proto_files", files, "No .proto files added.");
            if link_button(ui, "+ Add .proto files", true).clicked()
                && let Some(ps) = rfd::FileDialog::new().add_filter("Protocol Buffers", &["proto"]).pick_files()
            {
                files.extend(ps.into_iter().map(|p| p.display().to_string()));
            }
            ui.add_space(6.0);
            theme::section_label(ui, "Import paths");
            path_table(ui, "import_paths", import_paths, "No import paths.");
            if link_button(ui, "+ Add import path", true).clicked()
                && let Some(p) = rfd::FileDialog::new().pick_folder()
            {
                import_paths.push(p.display().to_string());
            }
        }
    }
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        let label = if grpc.schema.is_some() { "\u{E094} Reload" } else { "\u{E094} Load services" };
        let b = theme::secondary_button(ui, label).min_size(vec2(0.0, 26.0));
        if ui.add_enabled(grpc.loading.is_none(), b).clicked() {
            *do_load = true;
        }
        if grpc.loading.is_some() {
            crate::theme::spinner(ui);
            ui.label(RichText::new("Loading…").size(12.0).color(p.text_muted));
        } else if let Some(e) = &grpc.schema_error {
            ui.label(RichText::new(e).size(12.0).color(p.danger));
        } else if let Some(s) = &grpc.schema {
            let services = s.services();
            let methods: usize = services.iter().map(|s| s.methods.len()).sum();
            dot_pill(ui, &format!("{} services · {methods} methods", services.len()), p.success, true);
        }
    });
}

/// Bordered list of file system paths (name + full path) with hover delete.
fn path_table(ui: &mut Ui, id: &str, paths: &mut Vec<String>, empty: &str) {
    let p = pal(ui);
    let mut remove = None;
    theme::boxed(ui).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let total = ui.available_width();
        let widths = [200.0_f32.min(total * 0.35), total - 200.0_f32.min(total * 0.35) - 32.0, 32.0];
        grid_header(ui, &widths, &["Name", "Path", ""]);
        let n = paths.len();
        for (i, f) in paths.iter().enumerate() {
            grid_row(ui, (id, i), &widths, i + 1 == n, |ui, col, hovered| match col {
                0 => {
                    let name = std::path::Path::new(f)
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| f.clone());
                    let w = ui.available_width();
                    ui.add(egui::Label::new(single_line(ui, &name, FontId::proportional(13.0), p.text, w)));
                }
                1 => {
                    let w = ui.available_width();
                    ui.add(egui::Label::new(single_line(ui, f, FontId::proportional(12.0), p.text_muted, w)))
                        .on_hover_text(f.as_str());
                }
                _ => {
                    if hovered && delete_button(ui) {
                        remove = Some(i);
                    }
                }
            });
        }
        if paths.is_empty() {
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
            ui.painter().text(
                pos2(rect.left() + 10.0, rect.center().y),
                Align2::LEFT_CENTER,
                empty,
                FontId::proportional(12.0),
                p.text_faint,
            );
        }
    });
    if let Some(i) = remove {
        paths.remove(i);
    }
}

fn short(name: &str) -> String {
    name.rsplit('.').next().unwrap_or(name).to_string()
}

fn grpc_response(ui: &mut Ui, resp: &GrpcResponse, tab: &mut ResponseTab) {
    let p = pal(ui);
    let ok = resp.status_code == 0;
    ui.allocate_ui_with_layout(vec2(ui.available_width(), 34.0), Layout::right_to_left(Align::Center), |ui| {
        ui.label(RichText::new(format!("{} message(s)", resp.messages.len())).size(12.0).color(p.text_muted));
        ui.label(RichText::new(human_duration(resp.elapsed)).size(12.0).color(p.text_muted));
        dot_pill(
            ui,
            &format!("{} {}", resp.status_code, resp.status_name),
            if ok { p.success } else { p.danger },
            true,
        );
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            theme::underline_tabs(
                ui,
                tab,
                &[
                    (ResponseTab::Response, "Response", None),
                    (ResponseTab::Metadata, "Metadata", Some(resp.headers.len())),
                    (ResponseTab::Trailers, "Trailers", Some(resp.trailers.len())),
                ],
            );
        });
    });
    theme::hline(ui);
    if !ok && !resp.status_message.is_empty() {
        ui.add_space(6.0);
        ui.label(RichText::new(&resp.status_message).color(p.danger));
    }
    ui.add_space(6.0);
    match tab {
        ResponseTab::Response => {
            if resp.messages.is_empty() {
                empty_state(ui, "No response messages.");
                return;
            }
            egui::ScrollArea::vertical().id_salt("grpc_resp").auto_shrink([false, false]).show(ui, |ui| {
                for (i, m) in resp.messages.iter().enumerate() {
                    if resp.messages.len() > 1 {
                        ui.label(RichText::new(format!("Message {}", i + 1)).size(11.5).color(p.text_muted));
                    }
                    code_view(ui, ("grpc_msg_view", i), m, Lang::Json);
                    if i + 1 < resp.messages.len() {
                        theme::hline(ui);
                    }
                }
            });
        }
        ResponseTab::Metadata => meta_table(ui, "grpc_resp_headers", &resp.headers, "No response metadata."),
        ResponseTab::Trailers => meta_table(ui, "grpc_resp_trailers", &resp.trailers, "No trailers."),
    }
}

/// Read-only key/value grid.
fn meta_table(ui: &mut Ui, id: &str, rows: &[(String, String)], empty: &str) {
    if rows.is_empty() {
        empty_state(ui, empty);
        return;
    }
    let p = pal(ui);
    egui::ScrollArea::vertical().id_salt(id).auto_shrink([false, false]).show(ui, |ui| {
        theme::boxed(ui).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let total = ui.available_width();
            let key_w = (total * 0.3).clamp(120.0, 260.0);
            let widths = [key_w, total - key_w];
            grid_header(ui, &widths, &["Key", "Value"]);
            let n = rows.len();
            for (i, (k, v)) in rows.iter().enumerate() {
                grid_row(ui, (id, i), &widths, i + 1 == n, |ui, col, _| {
                    let w = ui.available_width();
                    if col == 0 {
                        ui.add(egui::Label::new(single_line(ui, k, FontId::proportional(13.0), p.text, w)));
                    } else {
                        let r = ui.add(
                            egui::Label::new(single_line(ui, v, FontId::proportional(13.0), p.text_muted, w))
                                .sense(Sense::click()),
                        );
                        if r.on_hover_text("Click to copy").clicked() {
                            ui.ctx().copy_text(v.clone());
                        }
                    }
                });
            }
        });
    });
}
