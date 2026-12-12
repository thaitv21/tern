//! gRPC editor: proto source (reflection or .proto files), service/method pickers,
//! unary calls and streaming sessions.

use crate::app::tab_context;
use crate::editor::{EditorAction, EditorCtx, header_row};
use crate::highlight::{Lang, pretty_json};
use crate::runtime::Pending;
use crate::session_ui::{SessionState, message_log};
use crate::state::AppState;
use crate::tab::RequestPane;
use crate::widgets::*;
use egui::{Color32, RichText, Ui};
use postman_core::model::*;
use postman_core::resolve::{effective_auth, resolve_target};
use postman_protocols::ProtocolError;
use postman_protocols::grpc::{GrpcResponse, GrpcSchema, GrpcTarget, MethodInfo, call, stream};
use postman_protocols::session::{OutMessage, SessionCommand};
use std::sync::Arc;
use std::time::Duration;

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
        let streaming = tab.session.as_ref().is_some_and(|s| s.is_connected());
        let busy = tab.grpc.call.is_some() || tab.grpc.loading.is_some();
        egui::Panel::top("grpc_editor")
            .resizable(true)
            .default_size(avail * 0.5)
            .size_range(140.0..=avail - 80.0)
            .show(ui, |ui| {
                header_row(ui, tab, &ectx, &mut actions, false);
                let crate::tab::Tab { draft, ui: tui, grpc, session, .. } = tab;
                let RequestKind::Grpc(r) = &mut draft.kind else { return };
                let method = selected_method(grpc, r);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("gRPC").strong().color(Color32::from_rgb(70, 190, 170)));
                    let w = ui.available_width() - 120.0;
                    var_line(ui, &mut r.url, &scopes, "http://localhost:50051 (https:// = TLS)", w);
                    if streaming {
                        if ui.add_sized([110.0, 24.0], egui::Button::new("Cancel")).clicked() {
                            stream_cmd = Some(SessionCommand::Close);
                        }
                    } else if busy {
                        ui.add_sized([110.0, 24.0], egui::Spinner::new());
                    } else {
                        let label = match &method {
                            Some(m) if m.client_streaming => "Start stream",
                            _ => "Invoke",
                        };
                        let b = egui::Button::new(RichText::new(label).strong().color(Color32::WHITE))
                            .fill(Color32::from_rgb(40, 110, 220));
                        if ui.add_sized([110.0, 24.0], b).clicked() {
                            do_invoke = true;
                        }
                    }
                });
                // Proto source + method selection
                ui.horizontal(|ui| {
                    let reflection = matches!(r.proto, ProtoSource::Reflection);
                    if ui.radio(reflection, "Server reflection").clicked() && !reflection {
                        r.proto = ProtoSource::Reflection;
                    }
                    if ui.radio(!reflection, "Proto files").clicked() && reflection {
                        r.proto = ProtoSource::Files { files: vec![], import_paths: vec![] };
                    }
                    if ui
                        .add_enabled(grpc.loading.is_none(), egui::Button::new("⟳ Load"))
                        .on_hover_text("Load services")
                        .clicked()
                    {
                        do_load = true;
                    }
                    if grpc.loading.is_some() {
                        ui.spinner();
                    }
                    ui.separator();
                    let services = grpc.schema.as_ref().map(|s| s.services()).unwrap_or_default();
                    egui::ComboBox::from_id_salt("grpc_service")
                        .selected_text(if r.service.is_empty() { "Service".to_string() } else { short(&r.service) })
                        .width(200.0)
                        .show_ui(ui, |ui| {
                            if services.is_empty() {
                                ui.weak("Load the schema first");
                            }
                            for s in &services {
                                if ui.selectable_label(s.name == r.service, &s.name).clicked() {
                                    r.service = s.name.clone();
                                    r.method = s.methods.first().map(|m| m.name.clone()).unwrap_or_default();
                                }
                            }
                        });
                    let methods =
                        services.iter().find(|s| s.name == r.service).map(|s| s.methods.clone()).unwrap_or_default();
                    egui::ComboBox::from_id_salt("grpc_method")
                        .selected_text(if r.method.is_empty() { "Method".to_string() } else { r.method.clone() })
                        .width(200.0)
                        .show_ui(ui, |ui| {
                            for m in &methods {
                                let kind = match (m.client_streaming, m.server_streaming) {
                                    (false, false) => "unary",
                                    (false, true) => "server stream",
                                    (true, false) => "client stream",
                                    (true, true) => "bidi stream",
                                };
                                if ui.selectable_label(m.name == r.method, format!("{}  ({kind})", m.name)).clicked() {
                                    r.method = m.name.clone();
                                }
                            }
                        });
                    if let Some(m) = &method {
                        ui.weak(format!("{} → {}", short(&m.input_type), short(&m.output_type)));
                    }
                });
                if let ProtoSource::Files { files, import_paths } = &mut r.proto {
                    ui.horizontal_wrapped(|ui| {
                        ui.weak("Files:");
                        let mut remove = None;
                        for (i, f) in files.iter().enumerate() {
                            let name = std::path::Path::new(f)
                                .file_name()
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or_else(|| f.clone());
                            if ui.small_button(format!("{name} ×")).on_hover_text(f).clicked() {
                                remove = Some(i);
                            }
                        }
                        if let Some(i) = remove {
                            files.remove(i);
                        }
                        if ui.small_button("+ .proto").clicked()
                            && let Some(ps) =
                                rfd::FileDialog::new().add_filter("Protocol Buffers", &["proto"]).pick_files()
                        {
                            files.extend(ps.into_iter().map(|p| p.display().to_string()));
                        }
                        ui.weak("Import paths:");
                        let mut remove = None;
                        for (i, f) in import_paths.iter().enumerate() {
                            if ui.small_button(format!("{f} ×")).clicked() {
                                remove = Some(i);
                            }
                        }
                        if let Some(i) = remove {
                            import_paths.remove(i);
                        }
                        if ui.small_button("+ folder").clicked()
                            && let Some(p) = rfd::FileDialog::new().pick_folder()
                        {
                            import_paths.push(p.display().to_string());
                        }
                    });
                }
                if let Some(e) = &grpc.schema_error {
                    ui.colored_label(Color32::from_rgb(230, 90, 90), e);
                }
                let panes = [
                    (RequestPane::Body, "Message".to_string()),
                    (RequestPane::Headers, count_label("Metadata", r.metadata.iter().filter(|m| m.enabled).count())),
                    (RequestPane::Auth, "Authorization".into()),
                ];
                if !panes.iter().any(|(p, _)| *p == tui.pane) {
                    tui.pane = RequestPane::Body;
                }
                pane_tabs(ui, &mut tui.pane, &panes);
                ui.separator();
                egui::ScrollArea::vertical().id_salt("grpc_panes").auto_shrink([false, false]).show(ui, |ui| match tui
                    .pane
                {
                    RequestPane::Headers => {
                        kv_table(ui, "grpc_meta", &mut r.metadata, Some(&scopes), false);
                    }
                    RequestPane::Auth => {
                        auth_editor(ui, &mut r.auth, true, &scopes, ectx.inherited_auth.as_ref());
                    }
                    _ => {
                        ui.horizontal(|ui| {
                            if let (Some(schema), Some(m)) = (&grpc.schema, &method)
                                && ui.small_button("Generate example").clicked()
                            {
                                r.message = schema.example_json(&m.input_type);
                            }
                            if ui.small_button("Beautify").clicked()
                                && let Some(p) = pretty_json(&r.message)
                            {
                                r.message = p;
                            }
                            if streaming && method.as_ref().is_some_and(|m| m.client_streaming) {
                                ui.separator();
                                if ui.button("Send message").clicked() {
                                    stream_cmd =
                                        Some(SessionCommand::Send(OutMessage::text(scopes.substitute(&r.message))));
                                }
                                if ui.button("End stream").clicked() {
                                    stream_cmd = Some(SessionCommand::End);
                                }
                            }
                        });
                        code_editor(ui, "grpc_msg", &mut r.message, Lang::Json, Some(&scopes), 8);
                    }
                });
                let _ = session;
            });
        egui::CentralPanel::default().show(ui, |ui| {
            if let Some(s) = &mut tab.session {
                message_log(ui, s, &[]);
                return;
            }
            match &tab.grpc.last {
                None if tab.grpc.call.is_some() => {
                    ui.add_space(30.0);
                    ui.vertical_centered(|ui| {
                        ui.spinner();
                        ui.label("Calling…");
                    });
                }
                None => {
                    ui.add_space(30.0);
                    ui.vertical_centered(|ui| ui.weak("Load the schema, pick a method and click Invoke."));
                }
                Some(Err(e)) => {
                    ui.colored_label(Color32::from_rgb(230, 90, 90), e);
                }
                Some(Ok(resp)) => grpc_response(ui, resp),
            }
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

fn short(name: &str) -> String {
    name.rsplit('.').next().unwrap_or(name).to_string()
}

fn grpc_response(ui: &mut Ui, resp: &GrpcResponse) {
    ui.horizontal(|ui| {
        let color =
            if resp.status_code == 0 { Color32::from_rgb(80, 190, 120) } else { Color32::from_rgb(230, 90, 90) };
        ui.label(RichText::new(format!("{} {}", resp.status_code, resp.status_name)).strong().color(color));
        if !resp.status_message.is_empty() {
            ui.label(&resp.status_message);
        }
        ui.separator();
        ui.label(human_duration(resp.elapsed));
        ui.separator();
        ui.weak(format!("{} message(s)", resp.messages.len()));
    });
    ui.separator();
    egui::ScrollArea::vertical().id_salt("grpc_resp").auto_shrink([false, false]).show(ui, |ui| {
        for (i, m) in resp.messages.iter().enumerate() {
            if resp.messages.len() > 1 {
                ui.weak(format!("Message {}", i + 1));
            }
            code_view(ui, ("grpc_msg_view", i), m, Lang::Json);
        }
        if !resp.headers.is_empty() || !resp.trailers.is_empty() {
            ui.add_space(8.0);
            egui::CollapsingHeader::new("Metadata").show(ui, |ui| {
                egui::Grid::new("grpc_meta_view").num_columns(3).striped(true).show(ui, |ui| {
                    for (k, v) in &resp.headers {
                        ui.weak("header");
                        ui.label(RichText::new(k).strong());
                        ui.label(v);
                        ui.end_row();
                    }
                    for (k, v) in &resp.trailers {
                        ui.weak("trailer");
                        ui.label(RichText::new(k).strong());
                        ui.label(v);
                        ui.end_row();
                    }
                });
            });
        }
    });
}
