//! Session protocols UI: WebSocket, SSE, Socket.IO, MQTT, TCP and UDP (also reused by gRPC streaming).
//!
//! Postman-style layout: a boxed URL bar with the protocol label and Connect/Disconnect, underline
//! pane tabs, a boxed composer with a bottom toolbar, and a dense, virtualized message list.

use crate::app::tab_context;
use crate::editor::{EditorAction, EditorCtx, header_row};
use crate::highlight::{Lang, highlight, pretty_json};
use crate::state::AppState;
use crate::tab::RequestPane;
use crate::theme::icon;
use crate::theme::{self, Palette, pal};
use crate::widgets::*;
use chrono::{DateTime, Local};
use egui::text::{LayoutJob, TextWrapping};
use egui::{
    Align, Align2, Color32, FontId, Id, Layout, Margin, Rect, Response, RichText, Sense, Stroke, TextEdit, Ui,
    UiBuilder, pos2, vec2,
};
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::SystemTime;
use tern_core::model::*;
use tern_core::resolve::{ResolvedBody, ResolvedHttpRequest, effective_auth, resolve_target};
use tern_core::vars::VarScopes;
use tern_protocols::session::{
    Direction, Message, OutMessage, Payload, SessionCommand, SessionEvent, SessionHandle, parse_hex,
};
use tern_protocols::{mqtt, raw, socketio, sse, ws};

const MAX_LOG: usize = 5000;
/// Height of a collapsed message row.
const ROW_H: f32 = 26.0;
/// Height of the URL bar and of the main action button next to it.
const BAR_H: f32 = 32.0;
/// Width of the main action button (Connect / Disconnect / Invoke).
const ACTION_W: f32 = 104.0;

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
    /// Expanded message (index into `log`).
    pub selected: Option<usize>,
    pub filter: String,
    /// WebSocket: send the composer as binary (hex).
    pub binary: bool,
    /// Pretty-printed payload of the expanded message: (timestamp, index, text, is_json).
    detail_cache: Option<(SystemTime, usize, String, bool)>,
    /// Number of messages dropped from the front of `log` so far (`MAX_LOG`), so that a message
    /// keeps a stable sequence number (`dropped + index`) while the log scrolls.
    dropped: u64,
    /// Messages matching the search / listeners, updated incrementally as messages arrive.
    visible_cache: VisibleCache,
}

/// Sequence numbers of the messages that pass the log filter, kept across frames so that only
/// newly received messages are tested (lowercasing every payload each frame is expensive).
#[derive(Default)]
struct VisibleCache {
    valid: bool,
    /// Lowercased search text the cache was built for.
    filter: String,
    /// Trimmed, non-empty Socket.IO listeners the cache was built for.
    listen: Vec<String>,
    /// Ascending sequence numbers of matching messages.
    seqs: VecDeque<u64>,
    /// Sequence number of the next message to test.
    scanned: u64,
}

/// Whether `m` is shown by the log for the given listeners and lowercased search text.
fn message_matches(m: &Message, filter: &str, listen: &[&str]) -> bool {
    let label_ok = listen.is_empty()
        || m.direction != Direction::In
        || m.label.as_deref().is_some_and(|l| listen.contains(&l) || l.starts_with("ack"));
    label_ok
        && (filter.is_empty()
            || match &m.payload {
                Payload::Text(t) => t.to_lowercase().contains(filter),
                p => p.display().to_lowercase().contains(filter),
            }
            || m.label.as_deref().is_some_and(|l| l.to_lowercase().contains(filter)))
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
            detail_cache: None,
            dropped: 0,
            visible_cache: VisibleCache::default(),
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
            self.dropped += drop as u64;
            self.selected = self.selected.and_then(|s| s.checked_sub(drop));
            self.detail_cache = None;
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

    fn clear(&mut self) {
        self.log.clear();
        self.selected = None;
        self.detail_cache = None;
        self.visible_cache = VisibleCache::default();
    }

    /// Indices into `log` of the messages shown for `filter` (lowercased) and `listen`.
    fn visible_indices(&mut self, filter: &str, listen: &[&str]) -> Vec<usize> {
        if filter.is_empty() && listen.is_empty() {
            self.visible_cache = VisibleCache::default();
            return (0..self.log.len()).collect();
        }
        let start = self.dropped;
        let end = start + self.log.len() as u64;
        let c = &mut self.visible_cache;
        if !c.valid
            || c.filter != filter
            || c.listen.iter().map(String::as_str).ne(listen.iter().copied())
            || c.scanned > end
        {
            *c = VisibleCache {
                valid: true,
                filter: filter.to_string(),
                listen: listen.iter().map(|l| l.to_string()).collect(),
                seqs: VecDeque::new(),
                scanned: start,
            };
        }
        while c.seqs.front().is_some_and(|&q| q < start) {
            c.seqs.pop_front();
        }
        for seq in c.scanned.max(start)..end {
            if message_matches(&self.log[(seq - start) as usize], filter, listen) {
                c.seqs.push_back(seq);
            }
        }
        c.scanned = end;
        c.seqs.iter().map(|&q| (q - start) as usize).collect()
    }
}

pub fn poll_sessions(state: &mut AppState) {
    for t in &mut state.tabs {
        if let Some(s) = &mut t.session {
            s.poll();
        }
    }
}

fn waker(state: &AppState) -> tern_protocols::session::Waker {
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
        s.filter = old.filter;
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

/// WebSocket composer format (kept per tab in egui memory; Binary maps to `SessionState::binary`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum WsFormat {
    #[default]
    Text,
    Json,
    Binary,
}

impl WsFormat {
    fn label(self) -> &'static str {
        match self {
            WsFormat::Text => "Text",
            WsFormat::Json => "JSON",
            WsFormat::Binary => "Binary (hex)",
        }
    }
}

/// Per-tab view state that is not part of the request model.
#[derive(Debug, Clone, Copy)]
struct ViewState {
    ws_format: WsFormat,
    show_saved: bool,
}

impl Default for ViewState {
    fn default() -> Self {
        ViewState { ws_format: WsFormat::Text, show_saved: true }
    }
}

fn view_id(tab_id: uuid::Uuid) -> Id {
    Id::unique(("session_view", tab_id))
}

/// Things the pane UI asks `show` to do once the tab borrow is released.
#[derive(Default)]
struct PaneActions {
    send: bool,
    commands: Vec<SessionCommand>,
}

pub fn show(ui: &mut Ui, state: &mut AppState, idx: usize) {
    let scopes = state.scopes_for(&state.tabs[idx]);
    let (location, inherited_auth) = tab_context(state, idx);
    let ectx = EditorCtx { scopes: &scopes, location, inherited_auth };
    let mut actions = vec![];
    let mut do_connect = false;
    let mut do_disconnect = false;
    let mut pane_actions = PaneActions::default();
    let avail = ui.available_height();
    {
        let tab = &mut state.tabs[idx];
        let tab_id = tab.id;
        let vid = view_id(tab_id);
        let mut view: ViewState = ui.data(|d| d.get_temp(vid)).unwrap_or_else(|| ViewState {
            // First frame for this tab: start from the session's binary flag (if any).
            ws_format: if tab.session.as_ref().is_some_and(|s| s.binary) { WsFormat::Binary } else { WsFormat::Text },
            ..Default::default()
        });
        let connected = tab.session.as_ref().is_some_and(|s| s.is_connected());
        egui::Panel::top("session_editor")
            .resizable(true)
            .default_size(avail * 0.48)
            .size_range(160.0..=(avail - 80.0).max(161.0))
            .show(ui, |ui| {
                // Scope every widget id by the tab, so editor state (cursor, undo history, scroll offsets,
                // combo boxes) is not shared between tabs of the same kind.
                ui.push_id(tab_id, |ui| {
                    header_row(ui, tab, &ectx, &mut actions, false);
                    ui.add_space(4.0);
                    // URL bar + Connect / Disconnect
                    ui.horizontal(|ui| {
                        let bar_w = (ui.available_width() - ACTION_W - ui.spacing().item_spacing.x).max(120.0);
                        url_bar(ui, bar_w, |ui| {
                            theme::method_label(ui, &tab.draft.kind, 36.0);
                            vsep(ui);
                            ui.add_enabled_ui(!connected, |ui| match &mut tab.draft.kind {
                                RequestKind::WebSocket(r) => {
                                    let w = ui.available_width();
                                    url_field(ui, &mut r.url, &scopes, "ws://localhost:8080 or wss://…", w);
                                }
                                RequestKind::Sse(r) => {
                                    let w = ui.available_width();
                                    url_field(ui, &mut r.url, &scopes, "https://host/events", w);
                                }
                                RequestKind::SocketIo(r) => {
                                    let w = ui.available_width();
                                    url_field(ui, &mut r.url, &scopes, "http://localhost:3000", w);
                                }
                                RequestKind::Mqtt(r) => {
                                    let w = ui.available_width();
                                    url_field(
                                        ui,
                                        &mut r.url,
                                        &scopes,
                                        "mqtt://host:1883 · mqtts:// · ws:// · wss://",
                                        w,
                                    );
                                }
                                RequestKind::Tcp(r) | RequestKind::Udp(r) => {
                                    let w = ui.available_width() - 100.0;
                                    url_field(ui, &mut r.host, &scopes, "host", w);
                                    vsep(ui);
                                    ui.label(RichText::new("Port").size(12.0).color(pal(ui).text_muted));
                                    ui.add(egui::DragValue::new(&mut r.port).range(1..=65535).speed(1.0));
                                }
                                _ => {}
                            });
                        });
                        if connected {
                            let b = danger_button(ui, "Disconnect");
                            if ui.add_sized([ACTION_W, BAR_H], b).clicked() {
                                do_disconnect = true;
                            }
                        } else {
                            let b = theme::primary_button(ui, "Connect");
                            if ui.add_sized([ACTION_W, BAR_H], b).clicked() {
                                do_connect = true;
                            }
                        }
                    });
                    ui.add_space(6.0);
                    editor_panes(ui, tab, &scopes, &ectx, connected, &mut view, &mut pane_actions);
                });
            });
        ui.data_mut(|d| d.insert_temp(vid, view));
        if let Some(s) = &mut tab.session {
            s.binary = view.ws_format == WsFormat::Binary;
        }
        egui::CentralPanel::default().show(ui, |ui| {
            ui.push_id(tab_id, |ui| match &mut tab.session {
                None => {
                    response_title_row(ui, |ui| {
                        connection_pill(ui, None);
                    });
                    theme::hline(ui);
                    empty_state(ui, "Connect to start sending and receiving messages.");
                }
                Some(s) => {
                    let listen = match &tab.draft.kind {
                        RequestKind::SocketIo(r) => r.listen.clone(),
                        _ => vec![],
                    };
                    message_log(ui, s, &listen)
                }
            })
        });
    }
    if do_connect {
        connect(state, idx);
    }
    if do_disconnect && let Some(s) = &mut state.tabs[idx].session {
        s.send(SessionCommand::Close);
    }
    if pane_actions.send {
        send(state, idx);
    }
    for c in pane_actions.commands {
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

/// Primary "Send"/"Emit"/"Publish" button for a composer toolbar (right aligned by the caller).
fn send_button(ui: &mut Ui, connected: bool, label: &str) -> bool {
    let b = theme::primary_button(ui, label).min_size(vec2(72.0, 26.0));
    ui.add_enabled(connected, b).on_disabled_hover_text("Connect first").clicked()
}

fn editor_panes(
    ui: &mut Ui,
    tab: &mut crate::tab::Tab,
    scopes: &VarScopes,
    ectx: &EditorCtx,
    connected: bool,
    view: &mut ViewState,
    out: &mut PaneActions,
) {
    let tui = &mut tab.ui;
    let enabled_count = |rows: &[KeyValue]| Some(rows.iter().filter(|h| h.enabled && !h.key.is_empty()).count());
    ui.spacing_mut().item_spacing.y = 0.0;
    match &mut tab.draft.kind {
        RequestKind::WebSocket(w) => {
            let panes = [
                (RequestPane::Body, "Message", None),
                (RequestPane::Headers, "Headers", enabled_count(&w.headers)),
                (RequestPane::Auth, "Authorization", None),
                (RequestPane::Settings, "Settings", None),
            ];
            pane_strip(ui, &mut tui.pane, &panes);
            match tui.pane {
                RequestPane::Body => ws_message_pane(ui, w, scopes, connected, view, out),
                RequestPane::Headers => scroll_pane(ui, "ws_headers_pane", |ui| {
                    kv_table(ui, "ws_headers", &mut w.headers, Some(scopes), false);
                }),
                RequestPane::Auth => scroll_pane(ui, "ws_auth_pane", |ui| {
                    auth_editor(ui, &mut w.auth, true, scopes, ectx.inherited_auth.as_ref());
                }),
                _ => scroll_pane(ui, "ws_settings_pane", |ui| {
                    settings_grid(ui, "ws_settings", |ui| {
                        setting_label(ui, "Subprotocols", "Sent as Sec-WebSocket-Protocol (comma separated).");
                        ui.add_enabled_ui(!connected, |ui| {
                            boxed_text(ui, &mut w.subprotocols, "e.g. graphql-ws, mqtt", 320.0);
                        });
                        ui.end_row();
                    });
                }),
            }
        }
        RequestKind::Sse(s) => {
            let panes = [
                (RequestPane::Headers, "Headers", enabled_count(&s.headers)),
                (RequestPane::Auth, "Authorization", None),
            ];
            pane_strip(ui, &mut tui.pane, &panes);
            match tui.pane {
                RequestPane::Auth => scroll_pane(ui, "sse_auth_pane", |ui| {
                    auth_editor(ui, &mut s.auth, true, scopes, ectx.inherited_auth.as_ref());
                }),
                _ => scroll_pane(ui, "sse_headers_pane", |ui| {
                    kv_table(ui, "sse_headers", &mut s.headers, Some(scopes), false);
                    ui.add_space(8.0);
                    hint(ui, "Server-Sent Events are receive-only. Accept: text/event-stream is added automatically.");
                }),
            }
        }
        RequestKind::SocketIo(s) => {
            let listeners = s.listen.iter().filter(|l| !l.trim().is_empty()).count();
            let panes = [
                (RequestPane::Body, "Message", None),
                (RequestPane::Params, "Listeners", Some(listeners)),
                (RequestPane::Headers, "Headers", enabled_count(&s.headers)),
                (RequestPane::Auth, "Authorization", None),
                (RequestPane::Settings, "Settings", None),
            ];
            pane_strip(ui, &mut tui.pane, &panes);
            match tui.pane {
                RequestPane::Body => {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        let w = (ui.available_width() - 190.0).clamp(160.0, 360.0);
                        labeled_field(ui, "Event", &mut s.event, scopes, "message", w);
                        ui.checkbox(&mut s.ack, "Acknowledgement")
                            .on_hover_text("Ask the server to acknowledge the event");
                    });
                    ui.add_space(6.0);
                    let h = ui.available_height();
                    let mut beautify = false;
                    composer(
                        ui,
                        "sio_msg",
                        &mut s.message,
                        Lang::Json,
                        Some(scopes),
                        "Arguments: a JSON value, or a JSON array to send several arguments",
                        h,
                        |ui| {
                            ui.label(RichText::new("JSON").size(12.0).color(pal(ui).text_muted));
                            beautify = link_button(ui, "Beautify", true).clicked();
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.add_space(4.0);
                                out.send |= send_button(ui, connected, "Emit");
                            });
                        },
                    );
                    if beautify && let Some(p) = pretty_json(&s.message) {
                        s.message = p;
                    }
                }
                RequestPane::Params => scroll_pane(ui, "sio_listen_pane", |ui| {
                    hint(ui, "Show only these events in the response (empty = all events).");
                    ui.add_space(6.0);
                    listeners_table(ui, &mut s.listen);
                }),
                RequestPane::Headers => scroll_pane(ui, "sio_headers_pane", |ui| {
                    kv_table(ui, "sio_headers", &mut s.headers, Some(scopes), false);
                }),
                RequestPane::Auth => scroll_pane(ui, "sio_auth_pane", |ui| {
                    auth_editor(ui, &mut s.auth, true, scopes, ectx.inherited_auth.as_ref());
                }),
                _ => scroll_pane(ui, "sio_settings_pane", |ui| {
                    ui.add_enabled_ui(!connected, |ui| {
                        settings_grid(ui, "sio_settings", |ui| {
                            setting_label(ui, "Path", "Engine.IO endpoint path.");
                            boxed_text(ui, &mut s.path, "/socket.io/", 280.0);
                            ui.end_row();
                            setting_label(ui, "Namespace", "Socket.IO namespace to join.");
                            boxed_text(ui, &mut s.namespace, "/", 280.0);
                            ui.end_row();
                            setting_label(ui, "Auth payload", "JSON sent with the CONNECT packet.");
                            theme::boxed(ui).show(ui, |ui| {
                                ui.add(
                                    TextEdit::multiline(&mut s.auth_payload)
                                        .code_editor()
                                        .frame(egui::Frame::NONE.inner_margin(Margin::symmetric(8, 6)))
                                        .desired_rows(3)
                                        .desired_width(320.0)
                                        .hint_text("{\"token\": \"{{token}}\"}"),
                                );
                            });
                            ui.end_row();
                        });
                    });
                }),
            }
        }
        RequestKind::Mqtt(m) => {
            let subs = m.subscriptions.iter().filter(|s| s.enabled && !s.topic.trim().is_empty()).count();
            let panes = [
                (RequestPane::Body, "Publish", None),
                (RequestPane::Params, "Subscriptions", Some(subs)),
                (RequestPane::Settings, "Connection", None),
            ];
            pane_strip(ui, &mut tui.pane, &panes);
            match tui.pane {
                RequestPane::Body => {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        let w = (ui.available_width() - 230.0).clamp(160.0, 420.0);
                        labeled_field(ui, "Topic", &mut m.publish_topic, scopes, "devices/42/state", w);
                        ui.label(RichText::new("QoS").size(12.0).color(pal(ui).text_muted));
                        qos_combo(ui, "pub_qos", &mut m.publish_qos);
                        ui.checkbox(&mut m.publish_retain, "Retain");
                    });
                    ui.add_space(6.0);
                    let h = ui.available_height();
                    let mut beautify = false;
                    composer(ui, "mqtt_payload", &mut m.payload, Lang::Json, Some(scopes), "Payload", h, |ui| {
                        beautify = link_button(ui, "Beautify", true).clicked();
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.add_space(4.0);
                            out.send |= send_button(ui, connected, "Publish");
                        });
                    });
                    if beautify && let Some(p) = pretty_json(&m.payload) {
                        m.payload = p;
                    }
                }
                RequestPane::Params => scroll_pane(ui, "mqtt_subs_pane", |ui| {
                    hint(
                        ui,
                        "Enabled subscriptions are applied on connect. While connected, (un)subscribe live from each row.",
                    );
                    ui.add_space(6.0);
                    subscriptions_table(ui, &mut m.subscriptions, scopes, connected, &mut out.commands);
                }),
                _ => scroll_pane(ui, "mqtt_conn_pane", |ui| {
                    ui.add_enabled_ui(!connected, |ui| {
                        settings_grid(ui, "mqtt_conn", |ui| {
                            setting_label(ui, "Client ID", "Auto-generated when empty.");
                            labeled_field(ui, "", &mut m.client_id, scopes, "auto-generated when empty", 280.0);
                            ui.end_row();
                            setting_label(ui, "Protocol version", "");
                            let mut v = m.version;
                            theme::segmented(ui, &mut v, &[(MqttVersion::V311, "3.1.1"), (MqttVersion::V5, "5.0")]);
                            m.version = v;
                            ui.end_row();
                            setting_label(ui, "Username", "");
                            labeled_field(ui, "", &mut m.username, scopes, "", 280.0);
                            ui.end_row();
                            setting_label(ui, "Password", "");
                            theme::boxed(ui).show(ui, |ui| {
                                ui.add_sized(
                                    [280.0, 26.0],
                                    TextEdit::singleline(&mut m.password)
                                        .align(egui::Align2::LEFT_CENTER)
                                        .password(true)
                                        .frame(egui::Frame::NONE.inner_margin(Margin::symmetric(8, 4))),
                                );
                            });
                            ui.end_row();
                            setting_label(ui, "Keep alive", "Seconds between pings.");
                            ui.add(egui::DragValue::new(&mut m.keep_alive_secs).range(5..=3600).suffix(" s"));
                            ui.end_row();
                            setting_label(ui, "Clean session", "Start without persisted session state.");
                            ui.checkbox(&mut m.clean_session, "");
                            ui.end_row();
                        });
                    });
                }),
            }
        }
        RequestKind::Tcp(r) | RequestKind::Udp(r) => {
            let panes = [(RequestPane::Body, "Message", None)];
            pane_strip(ui, &mut tui.pane, &panes);
            let h = ui.available_height();
            let hint_text = if r.mode == RawMode::Hex { "de ad be ef" } else { "Message" };
            let (mut mode, mut ending) = (r.mode, r.line_ending);
            composer(ui, "raw_msg", &mut r.message, Lang::Plain, Some(scopes), hint_text, h, |ui| {
                theme::segmented(ui, &mut mode, &[(RawMode::Text, "Text"), (RawMode::Hex, "Hex")]);
                if mode == RawMode::Text {
                    ui.label(RichText::new("Line ending").size(12.0).color(pal(ui).text_muted));
                    let label = |e: LineEnding| match e {
                        LineEnding::None => "None",
                        LineEnding::Lf => "\\n (LF)",
                        LineEnding::CrLf => "\\r\\n (CRLF)",
                    };
                    egui::ComboBox::from_id_salt("raw_eol")
                        .icon(crate::theme::combo_caret)
                        .selected_text(label(ending))
                        .width(100.0)
                        .show_ui(ui, |ui| {
                            for e in [LineEnding::None, LineEnding::Lf, LineEnding::CrLf] {
                                ui.selectable_value(&mut ending, e, label(e));
                            }
                        });
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_space(4.0);
                    out.send |= send_button(ui, connected, "Send");
                });
            });
            r.mode = mode;
            r.line_ending = ending;
        }
        _ => {}
    }
}

/// WebSocket "Message" pane: composer (left) and saved messages (right).
fn ws_message_pane(
    ui: &mut Ui,
    w: &mut WsRequest,
    scopes: &VarScopes,
    connected: bool,
    view: &mut ViewState,
    out: &mut PaneActions,
) {
    let h = ui.available_height();
    let full_w = ui.available_width();
    let side_w = if view.show_saved { (full_w * 0.28).clamp(150.0, 260.0).min(full_w * 0.45) } else { 0.0 };
    let gap = if side_w > 0.0 { 8.0 } else { 0.0 };
    let lang = if view.ws_format == WsFormat::Json { Lang::Json } else { Lang::Plain };
    let hint_text = match view.ws_format {
        WsFormat::Binary => "Hex bytes, e.g. de ad be ef",
        WsFormat::Json => "{ \"type\": \"ping\" }",
        WsFormat::Text => "Compose a message",
    };
    let mut beautify = false;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        ui.allocate_ui_with_layout(vec2(full_w - side_w - gap, h), Layout::top_down(Align::Min), |ui| {
            composer(ui, "ws_msg", &mut w.message, lang, Some(scopes), hint_text, h, |ui| {
                let mut fmt = view.ws_format;
                egui::ComboBox::from_id_salt("ws_fmt")
                    .icon(crate::theme::combo_caret)
                    .selected_text(fmt.label())
                    .width(104.0)
                    .show_ui(ui, |ui| {
                        for f in [WsFormat::Text, WsFormat::Json, WsFormat::Binary] {
                            ui.selectable_value(&mut fmt, f, f.label());
                        }
                    });
                view.ws_format = fmt;
                beautify = link_button(ui, "Beautify", fmt != WsFormat::Binary).clicked();
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_space(4.0);
                    out.send |= send_button(ui, connected, "Send");
                    let label = if view.show_saved { "Hide saved" } else { "Saved messages" };
                    if link_button(ui, label, true).clicked() {
                        view.show_saved = !view.show_saved;
                    }
                });
            });
        });
        if side_w > 0.0 {
            ui.allocate_ui_with_layout(vec2(side_w, h), Layout::top_down(Align::Min), |ui| {
                saved_messages_panel(ui, w, h);
            });
        }
    });
    if beautify && let Some(p) = pretty_json(&w.message) {
        w.message = p;
    }
}

fn saved_messages_panel(ui: &mut Ui, w: &mut WsRequest, height: f32) {
    let p = pal(ui);
    let width = ui.available_width();
    theme::boxed(ui).fill(p.canvas).show(ui, |ui| {
        ui.set_width(width - 2.0);
        ui.set_min_height(height - 2.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.allocate_ui_with_layout(vec2(width - 2.0, 30.0), Layout::left_to_right(Align::Center), |ui| {
            ui.add_space(10.0);
            ui.label(RichText::new("Saved messages").size(12.0).strong().color(p.text_muted));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(6.0);
                if link_button(ui, "Save current", !w.message.trim().is_empty()).clicked() {
                    let name: String = w.message.trim().lines().next().unwrap_or("message").chars().take(30).collect();
                    w.saved_messages.push(SavedMessage { name, body: w.message.clone() });
                }
            });
        });
        theme::hline(ui);
        if w.saved_messages.is_empty() {
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                ui.label(RichText::new("No saved messages yet.").size(12.0).color(p.text_faint));
            });
            return;
        }
        let mut load = None;
        let mut remove = None;
        egui::ScrollArea::vertical().id_salt("ws_saved_list").auto_shrink([false, false]).show(ui, |ui| {
            for (i, m) in w.saved_messages.iter().enumerate() {
                let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
                let hovered = ui.rect_contains_pointer(rect);
                if hovered {
                    ui.painter().rect_filled(rect, 0.0, p.hover);
                }
                let close_rect = Rect::from_center_size(pos2(rect.right() - 14.0, rect.center().y), vec2(18.0, 18.0));
                let name_w = rect.width() - 20.0 - if hovered { 24.0 } else { 0.0 };
                let galley = single_line(ui, &m.name, FontId::proportional(12.5), p.text, name_w);
                ui.painter().galley(pos2(rect.left() + 10.0, rect.center().y - galley.size().y / 2.0), galley, p.text);
                let mut deleted = false;
                if hovered {
                    let c = ui.interact(close_rect, ui.scope_id().with(("saved_del", i)), Sense::click());
                    let color = if c.hovered() { p.danger } else { p.text_muted };
                    ui.painter().text(
                        close_rect.center(),
                        Align2::CENTER_CENTER,
                        icon::X,
                        FontId::proportional(14.0),
                        color,
                    );
                    if c.clicked() {
                        remove = Some(i);
                        deleted = true;
                    }
                }
                if !deleted && resp.on_hover_text("Load into the composer").clicked() {
                    load = Some(i);
                }
                ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, p.border));
            }
        });
        if let Some(i) = load {
            w.message = w.saved_messages[i].body.clone();
        }
        if let Some(i) = remove {
            w.saved_messages.remove(i);
        }
    });
}

fn listeners_table(ui: &mut Ui, listen: &mut Vec<String>) {
    let mut remove = None;
    theme::boxed(ui).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let widths = [ui.available_width() - 32.0, 32.0];
        grid_header(ui, &widths, &["Event name", ""]);
        let n = listen.len();
        for (i, l) in listen.iter_mut().enumerate() {
            grid_row(ui, ("listener", i), &widths, i + 1 == n, |ui, col, hovered| match col {
                0 => {
                    let w = ui.available_width();
                    ui.add_sized(
                        [w, 24.0],
                        TextEdit::singleline(l)
                            .align(egui::Align2::LEFT_CENTER)
                            .hint_text("event")
                            .frame(egui::Frame::NONE.inner_margin(Margin::symmetric(2, 4))),
                    );
                }
                _ => {
                    if hovered && delete_button(ui) {
                        remove = Some(i);
                    }
                }
            });
        }
        if listen.is_empty() {
            empty_table_row(ui, "No listeners: all events are shown.");
        }
    });
    if let Some(i) = remove {
        listen.remove(i);
    }
    ui.add_space(4.0);
    if link_button(ui, "+ Add listener", true).clicked() {
        listen.push(String::new());
    }
}

fn subscriptions_table(
    ui: &mut Ui,
    subs: &mut Vec<MqttSubscription>,
    scopes: &VarScopes,
    connected: bool,
    commands: &mut Vec<SessionCommand>,
) {
    let mut remove = None;
    theme::boxed(ui).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let total = ui.available_width();
        let fixed = 30.0 + 90.0 + 180.0 + 32.0;
        let widths = [30.0, (total - fixed).max(120.0), 90.0, 180.0, 32.0];
        grid_header(ui, &widths, &["", "Topic", "QoS", "", ""]);
        let n = subs.len();
        for (i, s) in subs.iter_mut().enumerate() {
            grid_row(ui, ("sub", i), &widths, i + 1 == n, |ui, col, hovered| match col {
                0 => {
                    ui.checkbox(&mut s.enabled, "");
                }
                1 => {
                    let w = ui.available_width();
                    url_field(ui, &mut s.topic, scopes, "topic/#", w);
                }
                2 => qos_combo(ui, ("qos", i), &mut s.qos),
                3 => {
                    if link_button(ui, "Subscribe", connected && !s.topic.trim().is_empty()).clicked() {
                        commands.push(SessionCommand::Subscribe { topic: scopes.substitute(&s.topic), qos: s.qos });
                    }
                    if link_button(ui, "Unsubscribe", connected && !s.topic.trim().is_empty()).clicked() {
                        commands.push(SessionCommand::Unsubscribe { topic: scopes.substitute(&s.topic) });
                    }
                }
                _ => {
                    if hovered && delete_button(ui) {
                        remove = Some(i);
                    }
                }
            });
        }
        if subs.is_empty() {
            empty_table_row(ui, "No subscriptions.");
        }
    });
    if let Some(i) = remove {
        subs.remove(i);
    }
    ui.add_space(4.0);
    if link_button(ui, "+ Add subscription", true).clicked() {
        subs.push(MqttSubscription::default());
    }
}

fn qos_combo(ui: &mut Ui, id: impl std::hash::Hash + std::fmt::Debug, qos: &mut u8) {
    egui::ComboBox::from_id_salt(id)
        .icon(crate::theme::combo_caret)
        .selected_text(format!("QoS {qos}"))
        .width(66.0)
        .show_ui(ui, |ui| {
            for q in 0..=2u8 {
                ui.selectable_value(qos, q, format!("QoS {q}"));
            }
        });
}

// ---------------------------------------------------------------------------------------------
// Message log

/// Response area: title, connection status, search, "Clear messages" and the message list.
/// Collapsed rows are virtualized; clicking a row expands it inline with the pretty payload.
pub fn message_log(ui: &mut Ui, s: &mut SessionState, listen: &[String]) {
    let p = pal(ui);
    let filter = s.filter.to_lowercase();
    let listen: Vec<&str> = listen.iter().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
    let visible = s.visible_indices(&filter, &listen);

    // Header
    let mut clear = false;
    let count_text = if visible.len() == s.log.len() {
        format!("{} messages", s.log.len())
    } else {
        format!("{} of {} messages", visible.len(), s.log.len())
    };
    ui.allocate_ui_with_layout(vec2(ui.available_width(), 34.0), Layout::right_to_left(Align::Center), |ui| {
        if link_button(ui, "Clear messages", !s.log.is_empty()).clicked() {
            clear = true;
        }
        search_field(ui, &mut s.filter, 180.0);
        ui.label(RichText::new(count_text).size(12.0).color(p.text_muted));
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.label(RichText::new("Response").strong());
            connection_pill(ui, Some(&s.status));
            let info = match &s.status {
                Status::Connected(i) | Status::Closed(i) => i.as_str(),
                Status::Connecting => "",
            };
            if !info.is_empty() {
                ui.add(egui::Label::new(RichText::new(info).size(12.0).color(p.text_muted)).truncate());
            }
        });
    });
    theme::hline(ui);
    if clear {
        s.clear();
        return;
    }
    if visible.is_empty() {
        empty_state(ui, if s.log.is_empty() { "No messages yet." } else { "No messages match the search." });
        return;
    }

    // Expanded row details (cached pretty payload).
    let sel_pos = s.selected.and_then(|sel| visible.iter().position(|&i| i == sel));
    if sel_pos.is_none() {
        s.detail_cache = None;
    }
    if let Some(sel) = sel_pos.map(|k| visible[k]) {
        let m = &s.log[sel];
        let fresh = s.detail_cache.as_ref().is_some_and(|(at, i, _, _)| *at == m.at && *i == sel);
        if !fresh {
            let text = m.payload.display();
            s.detail_cache = Some(match pretty_json(&text) {
                Some(pj) => (m.at, sel, pj, true),
                None => (m.at, sel, text, false),
            });
        }
    }
    let mono_font = mono(ui);
    let (line_h, glyph_w) = ui.fonts_mut(|f| (f.row_height(&mono_font), f.glyph_width(&mono_font, '0').max(1.0)));
    // Columns available to the details code view (row indent, box, text margins), so that long
    // lines which wrap are accounted for when sizing the expanded row.
    let cols = ((ui.available_width() - 32.0 - 12.0 - 24.0) / glyph_w).floor().max(8.0) as usize;
    let detail_body_h = s
        .detail_cache
        .as_ref()
        .map(|(_, _, t, _)| (wrapped_rows(t, cols) as f32 * line_h + 12.0).min(280.0))
        .unwrap_or(0.0);
    let detail_h = if sel_pos.is_some() { detail_body_h + 44.0 } else { 0.0 };

    let n = visible.len();
    let y_of = |k: usize| k as f32 * ROW_H + if sel_pos.is_some_and(|sp| k > sp) { detail_h } else { 0.0 };
    let k_at = |y: f32| -> usize {
        match sel_pos {
            Some(sp) if y >= (sp + 1) as f32 * ROW_H => {
                let after = (sp + 1) as f32 * ROW_H + detail_h;
                if y < after { sp } else { ((y - detail_h) / ROW_H).floor() as usize }
            }
            _ => (y.max(0.0) / ROW_H).floor() as usize,
        }
    };
    let mut toggle: Option<usize> = None;
    let mut collapse = false;
    let SessionState { log, selected, detail_cache, .. } = s;
    egui::ScrollArea::vertical().id_salt("msg_log").auto_shrink([false, false]).stick_to_bottom(true).show_viewport(
        ui,
        |ui, vp| {
            ui.set_height(n as f32 * ROW_H + detail_h);
            let origin = ui.max_rect().min;
            let width = ui.max_rect().width();
            let first = k_at(vp.min.y).min(n.saturating_sub(1));
            let last = (k_at(vp.max.y) + 1).min(n);
            for (k, &i) in visible.iter().enumerate().take(last).skip(first) {
                let m = &log[i];
                let rect = Rect::from_min_size(origin + vec2(0.0, y_of(k)), vec2(width, ROW_H));
                let resp = ui.interact(rect, ui.scope_id().with(("msg_row", i)), Sense::click());
                paint_message_row(ui, rect, m, *selected == Some(i), resp.hovered(), &p);
                if resp.clicked() {
                    toggle = Some(i);
                }
                if Some(k) == sel_pos
                    && let Some((_, _, text, is_json)) = detail_cache.as_ref()
                {
                    let drect = Rect::from_min_size(rect.left_bottom(), vec2(width, detail_h));
                    ui.scope_builder(UiBuilder::new().max_rect(drect).id_salt(("msg_detail", i)), |ui| {
                        collapse |= message_details(ui, m, text, *is_json, detail_body_h, &p);
                    });
                }
            }
        },
    );
    if let Some(i) = toggle {
        *selected = if *selected == Some(i) { None } else { Some(i) };
    }
    if collapse {
        *selected = None;
    }
}

/// Number of visual rows `text` takes when wrapped at `cols` characters (stops counting at 400).
fn wrapped_rows(text: &str, cols: usize) -> usize {
    let mut rows = 0;
    for line in text.lines() {
        rows += line.chars().count().div_ceil(cols).max(1);
        if rows >= 400 {
            break;
        }
    }
    rows.max(1)
}

fn direction_icon(m: &Message, p: &Palette) -> (&'static str, Color32) {
    let is_err = m.meta.iter().any(|(k, _)| k == "error");
    match m.direction {
        Direction::Out => (icon::ARROW_UP_RIGHT, p.accent),
        Direction::In => (icon::ARROW_DOWN_LEFT, p.success),
        Direction::System if is_err => (icon::WARNING_CIRCLE, p.danger),
        Direction::System => ("•", p.text_muted),
    }
}

fn paint_message_row(ui: &Ui, rect: Rect, m: &Message, selected: bool, hovered: bool, p: &Palette) {
    let painter = ui.painter_at(rect);
    if selected {
        painter.rect_filled(rect, 0.0, p.selected);
    } else if hovered {
        painter.rect_filled(rect, 0.0, p.hover);
    }
    let cy = rect.center().y;
    let (icon, color) = direction_icon(m, p);
    let is_err = m.direction == Direction::System && m.meta.iter().any(|(k, _)| k == "error");
    painter.text(pos2(rect.left() + 16.0, cy), Align2::CENTER_CENTER, icon, FontId::proportional(14.0), color);

    let time: DateTime<Local> = m.at.into();
    let tg = ui.painter().layout_no_wrap(time.format("%H:%M:%S").to_string(), FontId::proportional(11.5), p.text_muted);
    let tx = rect.right() - 12.0 - tg.size().x;
    painter.galley(pos2(tx, cy - tg.size().y / 2.0), tg, p.text_muted);

    let mut x = rect.left() + 32.0;
    let limit = tx - 12.0;
    if let Some(l) = m.label.as_deref().filter(|l| !(is_err && *l == "error")) {
        let lg = single_line(ui, l, FontId::monospace(11.0), p.text_muted, 180.0);
        let pill = Rect::from_min_size(pos2(x, cy - 9.0), vec2(lg.size().x + 12.0, 18.0));
        painter.rect_filled(pill, 4.0, p.button);
        painter.galley(pos2(x + 6.0, cy - lg.size().y / 2.0), lg, p.text_muted);
        x = pill.right() + 8.0;
    }
    if limit > x + 10.0 {
        // Borrow text payloads: cloning a large message for every painted row is wasteful.
        let preview: String = match &m.payload {
            Payload::Text(t) => t.chars().take(400).map(|c| if c.is_control() { ' ' } else { c }).collect(),
            other => other.display().chars().take(400).map(|c| if c.is_control() { ' ' } else { c }).collect(),
        };
        let pg = single_line(ui, &preview, FontId::monospace(12.0), if is_err { p.danger } else { p.text }, limit - x);
        painter.galley(pos2(x, cy - pg.size().y / 2.0), pg, p.text);
    }
    painter.hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, p.border));
}

/// Inline details of an expanded message. Returns true when "Collapse" was clicked.
fn message_details(ui: &mut Ui, m: &Message, text: &str, is_json: bool, body_h: f32, p: &Palette) -> bool {
    let mut collapse = false;
    let rect = ui.max_rect();
    ui.painter().rect_filled(rect, 0.0, p.chrome);
    ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, p.border));
    ui.spacing_mut().item_spacing.y = 0.0;
    // Actions first (right aligned) so long metadata can never push them out of the row.
    ui.allocate_ui_with_layout(vec2(rect.width(), 30.0), Layout::right_to_left(Align::Center), |ui| {
        ui.add_space(8.0);
        ui.spacing_mut().item_spacing.x = 12.0;
        if link_button(ui, "Collapse", true).clicked() {
            collapse = true;
        }
        if link_button(ui, "Copy", true).clicked() {
            ui.ctx().copy_text(text.to_string());
        }
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.add_space(32.0);
            let time: DateTime<Local> = m.at.into();
            let mut info =
                format!("{}    {}", human_size(m.payload.len() as u64), time.format("%Y-%m-%d %H:%M:%S%.3f"));
            for (k, v) in m.meta.iter().filter(|(k, _)| k != "error") {
                info.push_str(&format!("    {k}: {v}"));
            }
            ui.add(egui::Label::new(RichText::new(info).size(11.5).color(p.text_muted)).truncate());
        });
    });
    ui.horizontal(|ui| {
        ui.add_space(32.0);
        let w = ui.available_width() - 12.0;
        ui.allocate_ui_with_layout(vec2(w, body_h + 2.0), Layout::top_down(Align::Min), |ui| {
            theme::boxed(ui).show(ui, |ui| {
                ui.set_width(w - 2.0);
                egui::ScrollArea::vertical()
                    .id_salt("detail_scroll")
                    .max_height(body_h)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.add_space(4.0);
                        code_view(ui, "msg_detail_view", text, if is_json { Lang::Json } else { Lang::Plain });
                    });
            });
        });
    });
    collapse
}

// ---------------------------------------------------------------------------------------------
// Small Postman-style building blocks (also used by the gRPC editor).

/// Bordered URL bar box of a fixed width; `add` lays out its contents left to right.
pub(crate) fn url_bar<R>(ui: &mut Ui, width: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.allocate_ui_with_layout(vec2(width, BAR_H), Layout::left_to_right(Align::Center), |ui| {
        theme::boxed(ui)
            .inner_margin(Margin::symmetric(8, 3))
            .show(ui, |ui| {
                ui.set_width(width - 18.0);
                ui.set_height(BAR_H - 8.0);
                ui.spacing_mut().item_spacing.x = 8.0;
                add(ui)
            })
            .inner
    })
    .inner
}

/// Frameless single-line field that highlights `{{variables}}` (for use inside boxes and grids).
pub(crate) fn url_field(ui: &mut Ui, text: &mut String, scopes: &VarScopes, hint: &str, width: f32) -> Response {
    let dark = ui.visuals().dark_mode;
    let font = egui::TextStyle::Body.resolve(ui.style());
    let mut layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, wrap: f32| -> Arc<egui::Galley> {
        let mut job: LayoutJob = highlight(buf.as_str(), Lang::Plain, dark, font.clone(), Some(scopes));
        job.wrap.max_width = wrap;
        ui.fonts_mut(|f| f.layout_job(job))
    };
    let resp = ui.add_sized(
        [width.max(40.0), 24.0],
        TextEdit::singleline(text)
            .align(egui::Align2::LEFT_CENTER)
            .hint_text(hint.to_string())
            .frame(egui::Frame::NONE.inner_margin(Margin::symmetric(2, 4)))
            .desired_width(width)
            .layouter(&mut layouter),
    );
    var_tooltip(resp, text, scopes)
}

/// Boxed field with an optional muted label in front ("Topic | devices/42").
fn labeled_field(ui: &mut Ui, label: &str, text: &mut String, scopes: &VarScopes, hint: &str, width: f32) {
    let p = pal(ui);
    ui.allocate_ui_with_layout(vec2(width, 28.0), Layout::left_to_right(Align::Center), |ui| {
        theme::boxed(ui).inner_margin(Margin::symmetric(8, 1)).show(ui, |ui| {
            ui.set_width(width - 18.0);
            ui.spacing_mut().item_spacing.x = 8.0;
            if !label.is_empty() {
                ui.label(RichText::new(label).size(12.0).color(p.text_muted));
                vsep(ui);
            }
            let w = ui.available_width();
            url_field(ui, text, scopes, hint, w);
        });
    });
}

/// Boxed plain single-line text field of a fixed width.
fn boxed_text(ui: &mut Ui, text: &mut String, hint: &str, width: f32) {
    theme::boxed(ui).show(ui, |ui| {
        ui.add_sized(
            [width, 26.0],
            TextEdit::singleline(text)
                .align(egui::Align2::LEFT_CENTER)
                .hint_text(hint.to_string())
                .frame(egui::Frame::NONE.inner_margin(Margin::symmetric(8, 4))),
        );
    });
}

/// 1px vertical divider in the border color.
pub(crate) fn vsep(ui: &mut Ui) {
    let p = pal(ui);
    let (r, _) = ui.allocate_exact_size(vec2(1.0, 18.0), Sense::hover());
    ui.painter().vline(r.center().x, r.y_range(), Stroke::new(1.0, p.border));
}

/// Neutral button with danger-colored text (Disconnect / Cancel).
pub(crate) fn danger_button(ui: &Ui, text: &str) -> egui::Button<'static> {
    let p = pal(ui);
    egui::Button::new(RichText::new(text.to_string()).color(p.danger))
        .fill(p.button)
        .stroke(Stroke::NONE)
        .corner_radius(4)
}

/// Text-only link button: muted, brighter on hover, faint when disabled.
pub(crate) fn link_button(ui: &mut Ui, text: &str, enabled: bool) -> Response {
    let p = pal(ui);
    let galley = ui.painter().layout_no_wrap(text.to_string(), FontId::proportional(12.5), Color32::PLACEHOLDER);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(vec2(galley.size().x + 4.0, 22.0), sense);
    let color = if !enabled {
        p.text_faint
    } else if resp.hovered() {
        p.text
    } else {
        p.text_muted
    };
    ui.painter().galley(pos2(rect.left() + 2.0, rect.center().y - galley.size().y / 2.0), galley, color);
    if enabled { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp }
}

/// Rounded pill with a leading dot (filled = active, ring = inactive) and colored text.
pub(crate) fn dot_pill(ui: &mut Ui, text: &str, color: Color32, filled: bool) -> Response {
    let galley = ui.painter().layout_no_wrap(text.to_string(), FontId::proportional(12.0), color);
    let (rect, resp) = ui.allocate_exact_size(vec2(galley.size().x + 28.0, 20.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 10.0, color.gamma_multiply(0.14));
    let c = pos2(rect.left() + 11.0, rect.center().y);
    if filled {
        painter.circle_filled(c, 3.5, color);
    } else {
        painter.circle_stroke(c, 3.2, Stroke::new(1.3, color));
    }
    painter.galley(pos2(rect.left() + 19.0, rect.center().y - galley.size().y / 2.0), galley, color);
    resp
}

/// Connection status pill: Connected (success) / Connecting… (warning, pulsing) / Disconnected (muted).
fn connection_pill(ui: &mut Ui, status: Option<&Status>) {
    let p = pal(ui);
    match status {
        Some(Status::Connected(_)) => {
            dot_pill(ui, "Connected", p.success, true);
        }
        Some(Status::Connecting) => {
            let t = ui.input(|i| i.time);
            let a = 0.55 + 0.45 * ((t * 4.0).sin() as f32).abs();
            dot_pill(ui, "Connecting…", p.warning.gamma_multiply(a), false);
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
        }
        Some(Status::Closed(_)) | None => {
            dot_pill(ui, "Disconnected", p.text_muted, false);
        }
    }
}

/// "Response" title row with extra contents after it.
pub(crate) fn response_title_row(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(vec2(ui.available_width(), 34.0), Layout::left_to_right(Align::Center), |ui| {
        ui.label(RichText::new("Response").strong());
        add(ui);
    });
}

/// Centered faint hint in an empty area.
pub(crate) fn empty_state(ui: &mut Ui, text: &str) {
    let p = pal(ui);
    ui.add_space(36.0);
    ui.vertical_centered(|ui| ui.label(RichText::new(text).color(p.text_faint)));
}

/// Small muted helper text.
fn hint(ui: &mut Ui, text: &str) {
    let p = pal(ui);
    ui.label(RichText::new(text).size(12.0).color(p.text_muted));
}

/// Boxed search field with a magnifier hint.
fn search_field(ui: &mut Ui, text: &mut String, width: f32) {
    theme::boxed(ui).show(ui, |ui| {
        ui.add_sized(
            [width, 24.0],
            TextEdit::singleline(text)
                .align(egui::Align2::LEFT_CENTER)
                .hint_text("\u{E30C} Search")
                .frame(egui::Frame::NONE.inner_margin(Margin::symmetric(8, 4))),
        );
    });
}

/// Underline tabs followed by the separator line and a little spacing.
pub(crate) fn pane_strip(ui: &mut Ui, pane: &mut RequestPane, panes: &[(RequestPane, &str, Option<usize>)]) {
    if !panes.iter().any(|(p, _, _)| p == pane) {
        *pane = panes[0].0;
    }
    theme::underline_tabs(ui, pane, panes);
    theme::hline(ui);
    ui.add_space(8.0);
}

/// Vertical scroll area filling the rest of a pane.
pub(crate) fn scroll_pane(ui: &mut Ui, id: &str, add: impl FnOnce(&mut Ui)) {
    egui::ScrollArea::vertical().id_salt(id).auto_shrink([false, false]).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        add(ui);
    });
}

fn settings_grid(ui: &mut Ui, id: &str, add: impl FnOnce(&mut Ui)) {
    egui::Grid::new(id).num_columns(2).spacing([24.0, 12.0]).min_col_width(160.0).show(ui, add);
}

fn setting_label(ui: &mut Ui, title: &str, help: &str) {
    let p = pal(ui);
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.label(RichText::new(title).color(p.text));
        if !help.is_empty() {
            ui.label(RichText::new(help).size(11.5).color(p.text_muted));
        }
    });
}

/// Boxed, frameless code editor filling `height`, with a bottom toolbar row.
#[allow(clippy::too_many_arguments)]
pub(crate) fn composer(
    ui: &mut Ui,
    id: &str,
    text: &mut String,
    lang: Lang,
    scopes: Option<&VarScopes>,
    hint: &str,
    height: f32,
    toolbar: impl FnOnce(&mut Ui),
) {
    let width = ui.available_width();
    let toolbar_h = 36.0;
    let dark = ui.visuals().dark_mode;
    let font = mono(ui);
    theme::boxed(ui).show(ui, |ui| {
        ui.set_width(width - 2.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        let editor_h = (height - toolbar_h - 4.0).max(60.0);
        egui::ScrollArea::vertical()
            .id_salt((id, "scroll"))
            .max_height(editor_h)
            .min_scrolled_height(editor_h)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let mut layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, wrap: f32| -> Arc<egui::Galley> {
                    let mut job = highlight(buf.as_str(), lang, dark, font.clone(), scopes);
                    job.wrap.max_width = wrap;
                    ui.fonts_mut(|f| f.layout_job(job))
                };
                let row_h = ui.fonts_mut(|f| f.row_height(&font));
                let rows = ((editor_h - 14.0) / row_h).floor().max(3.0) as usize;
                ui.add(
                    TextEdit::multiline(text)
                        .id_salt(id)
                        .code_editor()
                        .frame(egui::Frame::NONE.inner_margin(Margin::symmetric(10, 7)))
                        .desired_rows(rows)
                        .desired_width(f32::INFINITY)
                        .lock_focus(true)
                        .hint_text(hint.to_string())
                        .layouter(&mut layouter),
                );
            });
        theme::hline(ui);
        ui.allocate_ui_with_layout(vec2(width - 2.0, toolbar_h), Layout::left_to_right(Align::Center), |ui| {
            ui.add_space(8.0);
            ui.spacing_mut().item_spacing.x = 10.0;
            toolbar(ui);
        });
    });
}

/// Lays out `text` on one line, truncated with "…" to `max_width`.
pub(crate) fn single_line(ui: &Ui, text: &str, font: FontId, color: Color32, max_width: f32) -> Arc<egui::Galley> {
    let mut job = LayoutJob::simple_singleline(text.to_string(), font, color);
    job.wrap = TextWrapping::truncate_at_width(max_width.max(1.0));
    ui.fonts_mut(|f| f.layout_job(job))
}

/// Header row of a bordered grid table (muted small labels, column dividers, bottom line).
pub(crate) fn grid_header(ui: &mut Ui, widths: &[f32], labels: &[&str]) {
    let p = pal(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::hover());
    let painter = ui.painter_at(rect);
    let mut x = rect.left();
    for (i, w) in widths.iter().enumerate() {
        let w = if i + 1 == widths.len() { rect.right() - x } else { *w };
        if let Some(l) = labels.get(i).filter(|l| !l.is_empty()) {
            painter.text(
                pos2(x + 8.0, rect.center().y),
                Align2::LEFT_CENTER,
                *l,
                FontId::proportional(11.5),
                p.text_muted,
            );
        }
        x += w;
        if i + 1 < widths.len() {
            painter.vline(x, rect.y_range(), Stroke::new(1.0, p.border));
        }
    }
    painter.hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, p.border));
}

/// One body row of a bordered grid table. `cell(ui, column, row_hovered)` fills each cell.
pub(crate) fn grid_row(
    ui: &mut Ui,
    key: impl std::hash::Hash + std::fmt::Debug + Copy,
    widths: &[f32],
    last: bool,
    mut cell: impl FnMut(&mut Ui, usize, bool),
) {
    let p = pal(ui);
    let height = 30.0;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let hovered = ui.rect_contains_pointer(rect);
    if hovered {
        ui.painter().rect_filled(rect, 0.0, p.hover);
    }
    let mut x = rect.left();
    for (i, w) in widths.iter().enumerate() {
        let w = if i + 1 == widths.len() { rect.right() - x } else { *w };
        let cell_rect = Rect::from_min_size(pos2(x, rect.top()), vec2(w, height)).shrink2(vec2(6.0, 0.0));
        let mut child = ui.new_child(
            UiBuilder::new().id_salt((key, i)).max_rect(cell_rect).layout(Layout::left_to_right(Align::Center)),
        );
        child.set_clip_rect(cell_rect.intersect(ui.clip_rect()));
        cell(&mut child, i, hovered);
        x += w;
        if i + 1 < widths.len() {
            ui.painter().vline(x, rect.y_range(), Stroke::new(1.0, p.border));
        }
    }
    if !last {
        ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, p.border));
    }
}

fn empty_table_row(ui: &mut Ui, text: &str) {
    let p = pal(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
    ui.painter().text(
        pos2(rect.left() + 10.0, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        FontId::proportional(12.0),
        p.text_faint,
    );
}

/// Small "×" delete button for table rows.
pub(crate) fn delete_button(ui: &mut Ui) -> bool {
    let p = pal(ui);
    let (rect, resp) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::click());
    let color = if resp.hovered() { p.danger } else { p.text_muted };
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, icon::X, FontId::proportional(14.0), color);
    resp.on_hover_text("Delete").clicked()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_protocols::session::{channel, noop_waker};

    fn brute(s: &SessionState, filter: &str, listen: &[&str]) -> Vec<usize> {
        (0..s.log.len()).filter(|&i| message_matches(&s.log[i], filter, listen)).collect()
    }

    fn msg(i: usize) -> Message {
        let dir = if i.is_multiple_of(3) { Direction::In } else { Direction::Out };
        let label = if i.is_multiple_of(5) { Some("news".to_string()) } else { None };
        Message::new(dir, label, Payload::Text(format!("Hello World {i}")))
    }

    #[test]
    fn visible_indices_follow_appends_drops_and_filter_changes() {
        let (handle, _side) = channel(noop_waker());
        let mut s = SessionState::new(handle);
        for i in 0..100 {
            s.push(msg(i));
        }
        assert_eq!(s.visible_indices("", &[]), (0..100).collect::<Vec<_>>());
        assert_eq!(s.visible_indices("world 1", &[]), brute(&s, "world 1", &[]));
        // Appends past MAX_LOG drop old messages; the cached result stays exact.
        for i in 100..MAX_LOG + 300 {
            s.push(msg(i));
            if i % 97 == 0 {
                assert_eq!(s.visible_indices("world 1", &[]), brute(&s, "world 1", &[]));
            }
        }
        assert_eq!(s.log.len(), MAX_LOG);
        assert_eq!(s.visible_indices("world 1", &[]), brute(&s, "world 1", &[]));
        // Filter / listener changes rebuild.
        assert_eq!(s.visible_indices("world 2", &[]), brute(&s, "world 2", &[]));
        assert_eq!(s.visible_indices("", &["news"]), brute(&s, "", &["news"]));
        assert_eq!(s.visible_indices("news", &["news"]), brute(&s, "news", &["news"]));
        // More than a whole log arrives between two frames (tab not shown): nothing stale.
        for i in 0..2 * MAX_LOG + 7 {
            s.push(msg(i * 7));
        }
        assert_eq!(s.visible_indices("news", &["news"]), brute(&s, "news", &["news"]));
        // Turning the filter off and on again.
        assert_eq!(s.visible_indices("", &[]).len(), MAX_LOG);
        assert_eq!(s.visible_indices("world 3", &[]), brute(&s, "world 3", &[]));
        // Clearing resets.
        s.clear();
        assert!(s.visible_indices("world", &[]).is_empty());
        s.push(msg(1));
        assert_eq!(s.visible_indices("world", &[]), vec![0]);
    }
}
