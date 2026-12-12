//! Session protocols UI: WebSocket, SSE, Socket.IO, MQTT, TCP and UDP (also reused by gRPC streaming).

use crate::app::tab_context;
use crate::editor::{EditorAction, EditorCtx, header_row};
use crate::highlight::{Lang, pretty_json};
use crate::state::AppState;
use crate::tab::RequestPane;
use crate::widgets::*;
use chrono::{DateTime, Local};
use egui::{Color32, RichText, TextEdit, Ui};
use postman_core::model::*;
use postman_core::resolve::{ResolvedBody, ResolvedHttpRequest, effective_auth, resolve_target};
use postman_core::vars::VarScopes;
use postman_protocols::session::{
    Direction, Message, OutMessage, Payload, SessionCommand, SessionEvent, SessionHandle, parse_hex,
};
use postman_protocols::{mqtt, raw, socketio, sse, ws};
use std::sync::Arc;

const MAX_LOG: usize = 5000;

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Connecting,
    Connected(String),
    Closed(String),
}

pub struct SessionState {
    pub handle: Option<SessionHandle>,
    pub status: Status,
    pub log: Vec<Message>,
    pub selected: Option<usize>,
    pub filter: String,
    /// WebSocket: send the composer as binary (hex).
    pub binary: bool,
}

impl SessionState {
    pub fn new(handle: SessionHandle) -> SessionState {
        SessionState {
            handle: Some(handle),
            status: Status::Connecting,
            log: vec![],
            selected: None,
            filter: String::new(),
            binary: false,
        }
    }

    pub fn is_connected(&self) -> bool {
        matches!(self.status, Status::Connected(_) | Status::Connecting) && self.handle.is_some()
    }

    fn push(&mut self, m: Message) {
        self.log.push(m);
        if self.log.len() > MAX_LOG {
            let drop = self.log.len() - MAX_LOG;
            self.log.drain(..drop);
            self.selected = self.selected.and_then(|s| s.checked_sub(drop));
        }
    }

    pub fn system(&mut self, text: impl Into<String>, error: bool) {
        let mut m = Message::new(
            Direction::System,
            if error { Some("error".into()) } else { None },
            Payload::Text(text.into()),
        );
        if error {
            m.meta.push(("error".into(), "true".into()));
        }
        self.push(m);
    }

    /// Drain session events into the log.
    pub fn poll(&mut self) {
        let Some(h) = &mut self.handle else { return };
        let events = h.poll();
        for e in events {
            match e {
                SessionEvent::Connecting => self.status = Status::Connecting,
                SessionEvent::Connected { info } => {
                    self.system(
                        if info.is_empty() { "Connected".to_string() } else { format!("Connected · {info}") },
                        false,
                    );
                    self.status = Status::Connected(info);
                }
                SessionEvent::Message(m) => self.push(m),
                SessionEvent::Error(e) => self.system(e, true),
                SessionEvent::Closed { reason } => {
                    self.system(format!("Disconnected · {reason}"), false);
                    self.status = Status::Closed(reason);
                    self.handle = None;
                }
            }
        }
    }

    pub fn send(&mut self, cmd: SessionCommand) {
        match &self.handle {
            Some(h) if h.send(cmd) => {}
            _ => self.system("Not connected", true),
        }
    }
}

pub fn poll_sessions(state: &mut AppState) {
    for t in &mut state.tabs {
        if let Some(s) = &mut t.session {
            s.poll();
        }
    }
}

fn waker(state: &AppState) -> postman_protocols::session::Waker {
    let ctx = state.ctx.clone();
    Arc::new(move || ctx.request_repaint())
}

fn connect(state: &mut AppState, idx: usize) {
    let tab = &state.tabs[idx];
    let scopes = state.scopes_for(tab);
    let coll = tab.source.and_then(|s| state.workspace.collection(s.collection));
    let auth_of = |a: &Auth| effective_auth(coll, tab.draft.id, a);
    let rt = state.rt.handle().clone();
    let wk = waker(state);
    let verify_tls = state.settings.verify_tls;
    let handle = match &tab.draft.kind {
        RequestKind::WebSocket(w) => {
            let (url, headers) = resolve_target(&w.url, &w.headers, &auth_of(&w.auth), &scopes, "ws");
            let subprotocols = scopes
                .substitute(&w.subprotocols)
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            ws::connect(
                &rt,
                ws::WsConfig { url, headers, subprotocols, verify_tls, proxy: state.settings.proxy.clone() },
                wk,
            )
        }
        RequestKind::Sse(s) => {
            let (url, headers) = resolve_target(&s.url, &s.headers, &auth_of(&s.auth), &scopes, "http");
            let req = ResolvedHttpRequest { method: "GET".into(), url, headers, body: ResolvedBody::None };
            sse::connect(&rt, state.client.clone(), req, wk)
        }
        RequestKind::SocketIo(s) => {
            let (url, headers) = resolve_target(&s.url, &s.headers, &auth_of(&s.auth), &scopes, "http");
            let payload = scopes.substitute(&s.auth_payload);
            let auth = if payload.trim().is_empty() {
                None
            } else {
                match serde_json::from_str(&payload) {
                    Ok(v) => Some(v),
                    Err(e) => {
                        state.toasts.error(format!("Socket.IO auth payload is not valid JSON: {e}"));
                        return;
                    }
                }
            };
            socketio::connect(
                &rt,
                socketio::SocketIoConfig {
                    url,
                    path: s.path.clone(),
                    namespace: s.namespace.clone(),
                    headers,
                    auth,
                    verify_tls,
                    proxy: state.settings.proxy.clone(),
                },
                wk,
            )
        }
        RequestKind::Mqtt(m) => mqtt::connect(
            &rt,
            mqtt::MqttConfig {
                url: scopes.substitute(&m.url),
                client_id: scopes.substitute(&m.client_id),
                version: m.version,
                username: scopes.substitute(&m.username),
                password: scopes.substitute(&m.password),
                keep_alive_secs: m.keep_alive_secs.max(5),
                clean_session: m.clean_session,
                subscriptions: m
                    .subscriptions
                    .iter()
                    .filter(|s| s.enabled && !s.topic.trim().is_empty())
                    .map(|s| (scopes.substitute(&s.topic), s.qos.min(2)))
                    .collect(),
                verify_tls,
            },
            wk,
        ),
        RequestKind::Tcp(r) => raw::connect_tcp(&rt, scopes.substitute(&r.host), r.port, wk),
        RequestKind::Udp(r) => raw::connect_udp(&rt, scopes.substitute(&r.host), r.port, wk),
        _ => return,
    };
    let mut s = SessionState::new(handle);
    if let Some(old) = state.tabs[idx].session.take() {
        s.log = old.log;
        s.binary = old.binary;
    }
    state.tabs[idx].session = Some(s);
}

fn raw_bytes(r: &RawSocketRequest, scopes: &VarScopes) -> Result<Vec<u8>, String> {
    let text = scopes.substitute(&r.message);
    match r.mode {
        RawMode::Text => Ok(format!("{text}{}", r.line_ending.as_str()).into_bytes()),
        RawMode::Hex => parse_hex(&text),
    }
}

fn send(state: &mut AppState, idx: usize) {
    let scopes = state.scopes_for(&state.tabs[idx]);
    let tab = &mut state.tabs[idx];
    let Some(session) = &mut tab.session else { return };
    let msg = match &tab.draft.kind {
        RequestKind::WebSocket(w) => {
            let text = scopes.substitute(&w.message);
            if session.binary {
                match parse_hex(&text) {
                    Ok(b) => OutMessage::binary(b),
                    Err(e) => return session.system(e, true),
                }
            } else {
                OutMessage::text(text)
            }
        }
        RequestKind::SocketIo(s) => OutMessage {
            label: Some(scopes.substitute(&s.event)),
            payload: Some(Payload::Text(scopes.substitute(&s.message))),
            ack: s.ack,
            ..Default::default()
        },
        RequestKind::Mqtt(m) => {
            if m.publish_topic.trim().is_empty() {
                return session.system("Enter a topic to publish to", true);
            }
            OutMessage {
                label: Some(scopes.substitute(&m.publish_topic)),
                payload: Some(Payload::Text(scopes.substitute(&m.payload))),
                qos: m.publish_qos.min(2),
                retain: m.publish_retain,
                ack: false,
            }
        }
        RequestKind::Tcp(r) | RequestKind::Udp(r) => match raw_bytes(r, &scopes) {
            Ok(b) => OutMessage::binary(b),
            Err(e) => return session.system(e, true),
        },
        _ => return,
    };
    session.send(SessionCommand::Send(msg));
}

pub fn show(ui: &mut Ui, state: &mut AppState, idx: usize) {
    let scopes = state.scopes_for(&state.tabs[idx]);
    let (location, inherited_auth) = tab_context(state, idx);
    let ectx = EditorCtx { scopes: &scopes, location, inherited_auth };
    let mut actions = vec![];
    let mut do_connect = false;
    let mut do_disconnect = false;
    let mut do_send = false;
    let mut sub_cmds: Vec<SessionCommand> = vec![];
    let avail = ui.available_height();
    {
        let tab = &mut state.tabs[idx];
        let connected = tab.session.as_ref().is_some_and(|s| s.is_connected());
        egui::Panel::top("session_editor")
            .resizable(true)
            .default_size(avail * 0.45)
            .size_range(120.0..=avail - 80.0)
            .show(ui, |ui| {
                header_row(ui, tab, &ectx, &mut actions, false);
                // Connection bar
                ui.horizontal(|ui| {
                    badge(ui, &tab.draft.kind);
                    let w = ui.available_width() - 110.0;
                    ui.add_enabled_ui(!connected, |ui| match &mut tab.draft.kind {
                        RequestKind::WebSocket(r) => {
                            var_line(ui, &mut r.url, &scopes, "ws://localhost:8080 or wss://…", w);
                        }
                        RequestKind::Sse(r) => {
                            var_line(ui, &mut r.url, &scopes, "https://host/events", w);
                        }
                        RequestKind::SocketIo(r) => {
                            var_line(ui, &mut r.url, &scopes, "http://localhost:3000", w);
                        }
                        RequestKind::Mqtt(r) => {
                            var_line(ui, &mut r.url, &scopes, "mqtt://host:1883 · mqtts:// · ws:// · wss://", w);
                        }
                        RequestKind::Tcp(r) | RequestKind::Udp(r) => {
                            var_line(ui, &mut r.host, &scopes, "host", w - 110.0);
                            ui.add(egui::DragValue::new(&mut r.port).range(1..=65535).prefix("port "));
                        }
                        _ => {}
                    });
                    if connected {
                        if ui.add_sized([100.0, 24.0], egui::Button::new("Disconnect")).clicked() {
                            do_disconnect = true;
                        }
                    } else {
                        let b = egui::Button::new(RichText::new("Connect").strong().color(Color32::WHITE))
                            .fill(Color32::from_rgb(40, 140, 90));
                        if ui.add_sized([100.0, 24.0], b).clicked() {
                            do_connect = true;
                        }
                    }
                });
                if let Some(s) = &tab.session {
                    ui.horizontal(|ui| match &s.status {
                        Status::Connecting => {
                            ui.spinner();
                            ui.weak("Connecting…");
                        }
                        Status::Connected(info) => {
                            ui.colored_label(Color32::from_rgb(80, 190, 120), "● Connected");
                            ui.weak(info);
                        }
                        Status::Closed(reason) => {
                            ui.colored_label(Color32::GRAY, "○ Disconnected");
                            ui.weak(reason);
                        }
                    });
                }
                ui.add_space(2.0);
                editor_panes(ui, tab, &scopes, &ectx, connected, &mut do_send, &mut sub_cmds);
            });
        egui::CentralPanel::default().show(ui, |ui| match &mut tab.session {
            None => {
                ui.add_space(30.0);
                ui.vertical_centered(|ui| ui.weak("Connect to start sending and receiving messages."));
            }
            Some(s) => {
                let listen = match &tab.draft.kind {
                    RequestKind::SocketIo(r) => r.listen.clone(),
                    _ => vec![],
                };
                message_log(ui, s, &listen)
            }
        });
    }
    if do_connect {
        connect(state, idx);
    }
    if do_disconnect && let Some(s) = &mut state.tabs[idx].session {
        s.send(SessionCommand::Close);
    }
    if do_send {
        send(state, idx);
    }
    for c in sub_cmds {
        if let Some(s) = &mut state.tabs[idx].session {
            s.send(c);
        }
    }
    for a in actions {
        if a == EditorAction::Save && state.save_tab(idx) {
            state.toasts.info("Saved");
        }
    }
}

fn send_row(ui: &mut Ui, connected: bool, do_send: &mut bool, label: &str) {
    ui.horizontal(|ui| {
        let b = egui::Button::new(RichText::new(label).strong().color(Color32::WHITE))
            .fill(Color32::from_rgb(40, 110, 220));
        if ui.add_enabled(connected, b).on_disabled_hover_text("Connect first").clicked() {
            *do_send = true;
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn editor_panes(
    ui: &mut Ui,
    tab: &mut crate::tab::Tab,
    scopes: &VarScopes,
    ectx: &EditorCtx,
    connected: bool,
    do_send: &mut bool,
    sub_cmds: &mut Vec<SessionCommand>,
) {
    let tui = &mut tab.ui;
    let session = &mut tab.session;
    match &mut tab.draft.kind {
        RequestKind::WebSocket(w) => {
            let panes = [
                (RequestPane::Body, "Message".to_string()),
                (RequestPane::Headers, count_label("Headers", w.headers.iter().filter(|h| h.enabled).count())),
                (RequestPane::Auth, "Authorization".into()),
                (RequestPane::Settings, "Settings".into()),
            ];
            fix_pane(&mut tui.pane, &panes);
            pane_tabs(ui, &mut tui.pane, &panes);
            ui.separator();
            egui::ScrollArea::vertical().id_salt("ws_panes").auto_shrink([false, false]).show(ui, |ui| {
                match tui.pane {
                    RequestPane::Body => {
                        ui.horizontal(|ui| {
                            if let Some(s) = session.as_mut() {
                                ui.selectable_value(&mut s.binary, false, "Text");
                                ui.selectable_value(&mut s.binary, true, "Binary (hex)");
                            }
                            if ui.small_button("Beautify").clicked()
                                && let Some(p) = pretty_json(&w.message)
                            {
                                w.message = p;
                            }
                            ui.menu_button("Saved ▾", |ui| {
                                if w.saved_messages.is_empty() {
                                    ui.weak("No saved messages");
                                }
                                let mut remove = None;
                                for (i, m) in w.saved_messages.iter().enumerate() {
                                    ui.horizontal(|ui| {
                                        if ui.button(&m.name).clicked() {
                                            w.message = m.body.clone();
                                            ui.close();
                                        }
                                        if ui.small_button("×").clicked() {
                                            remove = Some(i);
                                        }
                                    });
                                }
                                if let Some(i) = remove {
                                    w.saved_messages.remove(i);
                                }
                                ui.separator();
                                if ui.button("Save current message").clicked() {
                                    let name: String =
                                        w.message.lines().next().unwrap_or("message").chars().take(30).collect();
                                    w.saved_messages.push(SavedMessage { name, body: w.message.clone() });
                                    ui.close();
                                }
                            });
                        });
                        code_editor(ui, "ws_msg", &mut w.message, Lang::Json, Some(scopes), 5);
                        send_row(ui, connected, do_send, "Send");
                    }
                    RequestPane::Headers => {
                        kv_table(ui, "ws_headers", &mut w.headers, Some(scopes), false);
                    }
                    RequestPane::Auth => {
                        auth_editor(ui, &mut w.auth, true, scopes, ectx.inherited_auth.as_ref());
                    }
                    _ => {
                        ui.horizontal(|ui| {
                            ui.label("Subprotocols");
                            ui.add(
                                TextEdit::singleline(&mut w.subprotocols)
                                    .hint_text("e.g. graphql-ws, mqtt")
                                    .desired_width(300.0),
                            );
                        });
                    }
                }
            });
        }
        RequestKind::Sse(s) => {
            let panes = [
                (RequestPane::Headers, count_label("Headers", s.headers.iter().filter(|h| h.enabled).count())),
                (RequestPane::Auth, "Authorization".into()),
            ];
            fix_pane(&mut tui.pane, &panes);
            pane_tabs(ui, &mut tui.pane, &panes);
            ui.separator();
            egui::ScrollArea::vertical().id_salt("sse_panes").auto_shrink([false, false]).show(ui, |ui| {
                match tui.pane {
                    RequestPane::Auth => {
                        auth_editor(ui, &mut s.auth, true, scopes, ectx.inherited_auth.as_ref());
                    }
                    _ => {
                        kv_table(ui, "sse_headers", &mut s.headers, Some(scopes), false);
                        ui.weak(
                            "Server-Sent Events are receive-only. Accept: text/event-stream is added automatically.",
                        );
                    }
                }
            });
        }
        RequestKind::SocketIo(s) => {
            let panes = [
                (RequestPane::Body, "Message".to_string()),
                (RequestPane::Params, count_label("Listeners", s.listen.len())),
                (RequestPane::Headers, count_label("Headers", s.headers.iter().filter(|h| h.enabled).count())),
                (RequestPane::Auth, "Authorization".into()),
                (RequestPane::Settings, "Settings".into()),
            ];
            fix_pane(&mut tui.pane, &panes);
            pane_tabs(ui, &mut tui.pane, &panes);
            ui.separator();
            egui::ScrollArea::vertical().id_salt("sio_panes").auto_shrink([false, false]).show(ui, |ui| {
                match tui.pane {
                    RequestPane::Body => {
                        ui.horizontal(|ui| {
                            ui.label("Event");
                            var_line(ui, &mut s.event, scopes, "message", 200.0);
                            ui.checkbox(&mut s.ack, "Request acknowledgement");
                        });
                        ui.weak("Arguments: a JSON value, or a JSON array to send several arguments.");
                        code_editor(ui, "sio_msg", &mut s.message, Lang::Json, Some(scopes), 5);
                        send_row(ui, connected, do_send, "Emit");
                    }
                    RequestPane::Params => {
                        ui.weak("Show only these events in the log (empty = all events).");
                        let mut remove = None;
                        for (i, l) in s.listen.iter_mut().enumerate() {
                            ui.horizontal(|ui| {
                                ui.add_sized([240.0, 20.0], TextEdit::singleline(l));
                                if ui.small_button("×").clicked() {
                                    remove = Some(i);
                                }
                            });
                        }
                        if let Some(i) = remove {
                            s.listen.remove(i);
                        }
                        if ui.button("+ Add listener").clicked() {
                            s.listen.push(String::new());
                        }
                    }
                    RequestPane::Headers => {
                        kv_table(ui, "sio_headers", &mut s.headers, Some(scopes), false);
                    }
                    RequestPane::Auth => {
                        auth_editor(ui, &mut s.auth, true, scopes, ectx.inherited_auth.as_ref());
                    }
                    _ => {
                        egui::Grid::new("sio_settings").num_columns(2).show(ui, |ui| {
                            ui.label("Path");
                            ui.add_sized([240.0, 20.0], TextEdit::singleline(&mut s.path).hint_text("/socket.io/"));
                            ui.end_row();
                            ui.label("Namespace");
                            ui.add_sized([240.0, 20.0], TextEdit::singleline(&mut s.namespace).hint_text("/"));
                            ui.end_row();
                            ui.label("Auth payload (JSON)");
                            ui.add(
                                TextEdit::multiline(&mut s.auth_payload)
                                    .code_editor()
                                    .desired_rows(3)
                                    .desired_width(320.0)
                                    .hint_text("{\"token\": \"{{token}}\"}"),
                            );
                            ui.end_row();
                        });
                    }
                }
            });
        }
        RequestKind::Mqtt(m) => {
            let panes = [
                (RequestPane::Body, "Publish".to_string()),
                (RequestPane::Params, count_label("Subscriptions", m.subscriptions.len())),
                (RequestPane::Settings, "Connection".into()),
            ];
            fix_pane(&mut tui.pane, &panes);
            pane_tabs(ui, &mut tui.pane, &panes);
            ui.separator();
            egui::ScrollArea::vertical().id_salt("mqtt_panes").auto_shrink([false, false]).show(ui, |ui| match tui.pane {
                RequestPane::Body => {
                    ui.horizontal(|ui| {
                        ui.label("Topic");
                        var_line(ui, &mut m.publish_topic, scopes, "devices/42/state", 260.0);
                        ui.label("QoS");
                        egui::ComboBox::from_id_salt("pub_qos").selected_text(m.publish_qos.to_string()).width(40.0).show_ui(ui, |ui| {
                            for q in 0..=2u8 {
                                ui.selectable_value(&mut m.publish_qos, q, q.to_string());
                            }
                        });
                        ui.checkbox(&mut m.publish_retain, "Retain");
                    });
                    code_editor(ui, "mqtt_payload", &mut m.payload, Lang::Json, Some(scopes), 5);
                    send_row(ui, connected, do_send, "Publish");
                }
                RequestPane::Params => {
                    ui.weak("Enabled subscriptions are applied on connect. While connected, use the buttons to (un)subscribe live.");
                    let mut remove = None;
                    egui::Grid::new("mqtt_subs").num_columns(5).spacing([6.0, 4.0]).show(ui, |ui| {
                        for (i, s) in m.subscriptions.iter_mut().enumerate() {
                            ui.push_id(i, |ui| ui.checkbox(&mut s.enabled, ""));
                            var_line(ui, &mut s.topic, scopes, "topic/#", 260.0);
                            ui.push_id(("q", i), |ui| {
                                egui::ComboBox::from_id_salt("qos").selected_text(format!("QoS {}", s.qos)).width(60.0).show_ui(ui, |ui| {
                                    for q in 0..=2u8 {
                                        ui.selectable_value(&mut s.qos, q, format!("QoS {q}"));
                                    }
                                });
                            });
                            ui.horizontal(|ui| {
                                if ui.add_enabled(connected, egui::Button::new("Subscribe").small()).clicked() {
                                    sub_cmds.push(SessionCommand::Subscribe { topic: scopes.substitute(&s.topic), qos: s.qos });
                                }
                                if ui.add_enabled(connected, egui::Button::new("Unsubscribe").small()).clicked() {
                                    sub_cmds.push(SessionCommand::Unsubscribe { topic: scopes.substitute(&s.topic) });
                                }
                            });
                            if ui.small_button("×").clicked() {
                                remove = Some(i);
                            }
                            ui.end_row();
                        }
                    });
                    if let Some(i) = remove {
                        m.subscriptions.remove(i);
                    }
                    if ui.button("+ Add subscription").clicked() {
                        m.subscriptions.push(MqttSubscription::default());
                    }
                }
                _ => {
                    ui.add_enabled_ui(!connected, |ui| {
                        egui::Grid::new("mqtt_conn").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                            ui.label("Client ID");
                            var_line(ui, &mut m.client_id, scopes, "auto-generated when empty", 260.0);
                            ui.end_row();
                            ui.label("Protocol version");
                            ui.horizontal(|ui| {
                                ui.radio_value(&mut m.version, MqttVersion::V311, "3.1.1");
                                ui.radio_value(&mut m.version, MqttVersion::V5, "5.0");
                            });
                            ui.end_row();
                            ui.label("Username");
                            var_line(ui, &mut m.username, scopes, "", 260.0);
                            ui.end_row();
                            ui.label("Password");
                            ui.add_sized([260.0, 20.0], TextEdit::singleline(&mut m.password).password(true));
                            ui.end_row();
                            ui.label("Keep alive (s)");
                            ui.add(egui::DragValue::new(&mut m.keep_alive_secs).range(5..=3600));
                            ui.end_row();
                            ui.label("Clean session");
                            ui.checkbox(&mut m.clean_session, "");
                            ui.end_row();
                        });
                    });
                }
            });
        }
        RequestKind::Tcp(r) | RequestKind::Udp(r) => {
            ui.horizontal(|ui| {
                ui.label("Format");
                ui.selectable_value(&mut r.mode, RawMode::Text, "Text");
                ui.selectable_value(&mut r.mode, RawMode::Hex, "Hex");
                if r.mode == RawMode::Text {
                    ui.separator();
                    ui.label("Line ending");
                    ui.selectable_value(&mut r.line_ending, LineEnding::None, "None");
                    ui.selectable_value(&mut r.line_ending, LineEnding::Lf, "\\n");
                    ui.selectable_value(&mut r.line_ending, LineEnding::CrLf, "\\r\\n");
                }
            });
            let hint = if r.mode == RawMode::Hex { "de ad be ef" } else { "Message" };
            ui.add(
                TextEdit::multiline(&mut r.message)
                    .code_editor()
                    .desired_rows(5)
                    .desired_width(f32::INFINITY)
                    .hint_text(hint),
            );
            send_row(ui, connected, do_send, "Send");
        }
        _ => {}
    }
}

fn fix_pane(pane: &mut RequestPane, panes: &[(RequestPane, String)]) {
    if !panes.iter().any(|(p, _)| p == pane) {
        *pane = panes[0].0;
    }
}

/// Message log with filter, details view and clear button.
pub fn message_log(ui: &mut Ui, s: &mut SessionState, listen: &[String]) {
    ui.horizontal(|ui| {
        ui.strong("Messages");
        ui.weak(format!("({})", s.log.len()));
        ui.add_sized([200.0, 20.0], TextEdit::singleline(&mut s.filter).hint_text("🔍 Filter"));
        if ui.button("Clear").clicked() {
            s.log.clear();
            s.selected = None;
        }
    });
    ui.separator();
    let filter = s.filter.to_lowercase();
    let listen: Vec<&str> = listen.iter().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
    let visible: Vec<usize> = s
        .log
        .iter()
        .enumerate()
        .filter(|(_, m)| {
            let label_ok = listen.is_empty()
                || m.direction != Direction::In
                || m.label.as_deref().is_some_and(|l| listen.contains(&l) || l.starts_with("ack"));
            label_ok
                && (filter.is_empty()
                    || m.payload.display().to_lowercase().contains(&filter)
                    || m.label.as_deref().is_some_and(|l| l.to_lowercase().contains(&filter)))
        })
        .map(|(i, _)| i)
        .collect();

    let details_h = if s.selected.is_some() { ui.available_height() * 0.4 } else { 0.0 };
    let row_h = 20.0;
    egui::ScrollArea::vertical()
        .id_salt("msg_log")
        .auto_shrink([false, false])
        .max_height(ui.available_height() - details_h)
        .stick_to_bottom(true)
        .show_rows(ui, row_h, visible.len(), |ui, range| {
            for &i in &visible[range] {
                let m = &s.log[i];
                let is_err = m.meta.iter().any(|(k, _)| k == "error");
                let (arrow, color) = match m.direction {
                    Direction::In => ("↓", Color32::from_rgb(80, 190, 120)),
                    Direction::Out => ("↑", Color32::from_rgb(100, 160, 240)),
                    Direction::System if is_err => ("!", Color32::from_rgb(230, 90, 90)),
                    Direction::System => ("•", Color32::GRAY),
                };
                let time: DateTime<Local> = m.at.into();
                let preview: String = m.payload.display().replace('\n', " ").chars().take(200).collect();
                let resp = ui
                    .horizontal(|ui| {
                        ui.set_height(row_h);
                        ui.label(RichText::new(arrow).strong().color(color));
                        ui.weak(RichText::new(time.format("%H:%M:%S%.3f").to_string()).monospace().size(11.0));
                        if let Some(l) = &m.label {
                            ui.label(RichText::new(l).monospace().size(11.0).color(Color32::from_rgb(200, 150, 255)));
                        }
                        let text = RichText::new(preview).monospace().size(12.0);
                        let text = if is_err { text.color(Color32::from_rgb(230, 90, 90)) } else { text };
                        ui.add(egui::Button::selectable(s.selected == Some(i), text).truncate())
                    })
                    .inner;
                if resp.clicked() {
                    s.selected = if s.selected == Some(i) { None } else { Some(i) };
                }
            }
        });
    if let Some(sel) = s.selected.and_then(|i| s.log.get(i)) {
        ui.separator();
        ui.horizontal(|ui| {
            ui.strong("Details");
            ui.weak(format!("{} bytes", sel.payload.len()));
            for (k, v) in &sel.meta {
                ui.weak(format!("{k}={v}"));
            }
            if ui.small_button("Copy").clicked() {
                ui.ctx().copy_text(sel.payload.display());
            }
            if ui.small_button("×").clicked() {
                s.selected = None;
            }
        });
        let text = sel.payload.display();
        let (text, lang) = match pretty_json(&text) {
            Some(p) => (p, Lang::Json),
            None => (text, Lang::Plain),
        };
        egui::ScrollArea::vertical().id_salt("msg_detail").auto_shrink([false, false]).show(ui, |ui| {
            code_view(ui, "msg_detail_view", &text, lang);
        });
    }
}
