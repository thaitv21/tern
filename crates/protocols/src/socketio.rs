//! Socket.IO v4 client over Engine.IO v4 (websocket transport only).

use crate::error::chain;
use crate::session::{
    Direction, Message, Payload, SessionCommand, SessionEvent, SessionHandle, SessionSide, Waker, channel,
};
use crate::ws::{WsStream, open_with_proxy, wait_close};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use std::time::Duration;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message as WsMessage;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct SocketIoConfig {
    /// `http(s)://host[:port][/namespace]` (ws/wss also accepted).
    pub url: String,
    /// Engine.IO path; empty means `/socket.io/`.
    pub path: String,
    /// Namespace; empty means the URL path, or `/`.
    pub namespace: String,
    pub headers: Vec<(String, String)>,
    pub auth: Option<Value>,
    pub verify_tls: bool,
    /// Proxy settings: custom HTTP/SOCKS5 proxies and system (environment) proxies are tunnelled.
    pub proxy: postman_core::settings::ProxySettings,
}

/// How long the server may stay silent before the handshake is considered failed.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);

/// Open a Socket.IO session.
pub fn connect(rt: &tokio::runtime::Handle, cfg: SocketIoConfig, waker: Waker) -> SessionHandle {
    let (handle, side) = channel(waker);
    rt.spawn(run(cfg, side));
    handle
}

async fn run(cfg: SocketIoConfig, mut side: SessionSide) {
    let reason = session(&cfg, &mut side).await;
    side.closed(reason);
}

/// Engine.IO websocket URL and Socket.IO namespace for a config.
pub(crate) fn engine_target(cfg: &SocketIoConfig) -> Result<(String, String), String> {
    let raw = cfg.url.trim();
    let raw = if raw.contains("://") { raw.to_string() } else { format!("http://{raw}") };
    let mut url = url::Url::parse(&raw).map_err(|e| format!("invalid URL `{}`: {e}", cfg.url))?;
    let scheme = match url.scheme() {
        "http" | "ws" => "ws",
        "https" | "wss" => "wss",
        other => return Err(format!("unsupported scheme `{other}` (use http, https, ws or wss)")),
    };
    let url_path = url.path().trim_end_matches('/').to_string();
    let namespace = match cfg.namespace.trim() {
        "" if url_path.is_empty() => "/".to_string(),
        "" => url_path,
        ns if ns.starts_with('/') => ns.to_string(),
        ns => format!("/{ns}"),
    };
    let mut path = match cfg.path.trim() {
        "" => "/socket.io/".to_string(),
        p if p.starts_with('/') => p.to_string(),
        p => format!("/{p}"),
    };
    if !path.ends_with('/') {
        path.push('/');
    }
    url.set_scheme(scheme).map_err(|_| "cannot convert URL to a WebSocket URL".to_string())?;
    url.set_path(&path);
    url.set_fragment(None);
    url.query_pairs_mut().append_pair("EIO", "4").append_pair("transport", "websocket");
    Ok((url.to_string(), namespace))
}

/// A decoded Socket.IO packet (the part after the Engine.IO `4` message type).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SioPacket {
    pub kind: u8,
    pub namespace: String,
    pub id: Option<u64>,
    pub data: Option<Value>,
}

pub(crate) fn parse_packet(s: &str) -> Option<SioPacket> {
    let mut rest = s;
    let kind = rest.chars().next()?.to_digit(10)? as u8;
    rest = &rest[1..];
    if kind == 5 || kind == 6 {
        // Binary packets: `<attachments>-` prefix.
        let dash = rest.find('-')?;
        rest = &rest[dash + 1..];
    }
    let mut namespace = "/".to_string();
    if rest.starts_with('/') {
        match rest.find(',') {
            Some(i) => {
                namespace = rest[..i].to_string();
                rest = &rest[i + 1..];
            }
            None => {
                namespace = rest.to_string();
                rest = "";
            }
        }
    }
    let digits = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    let id = if digits > 0 { rest[..digits].parse().ok() } else { None };
    rest = &rest[digits..];
    let data = if rest.is_empty() { None } else { Some(serde_json::from_str(rest).ok()?) };
    Some(SioPacket { kind, namespace, id, data })
}

/// Encode a Socket.IO packet as an Engine.IO message (`4` prefix included).
pub(crate) fn encode_packet(kind: u8, namespace: &str, id: Option<u64>, data: Option<&Value>) -> String {
    let mut s = format!("4{kind}");
    if namespace != "/" {
        s.push_str(namespace);
        s.push(',');
    }
    if let Some(id) = id {
        s.push_str(&id.to_string());
    }
    if let Some(d) = data {
        s.push_str(&d.to_string());
    }
    s
}

/// Event/ack arguments as shown in the UI: single arg as-is, several as an array.
fn args_text(args: &[Value]) -> String {
    match args {
        [single] => single.to_string(),
        many => Value::Array(many.to_vec()).to_string(),
    }
}

/// Composer text to argument list: JSON array spreads, other JSON is one arg, plain text is
/// one string arg, empty means no args.
pub(crate) fn composer_args(text: &str) -> Vec<Value> {
    let t = text.trim();
    if t.is_empty() {
        return vec![];
    }
    match serde_json::from_str::<Value>(t) {
        Ok(Value::Array(items)) => items,
        Ok(v) => vec![v],
        Err(_) => vec![Value::String(text.to_string())],
    }
}

struct State {
    namespace: String,
    connected: bool,
    next_ack: u64,
    ping_deadline: Duration,
    /// Proxy address when the connection is tunnelled.
    via: Option<String>,
}

async fn session(cfg: &SocketIoConfig, side: &mut SessionSide) -> String {
    side.emit(SessionEvent::Connecting);
    let (url, namespace) = match engine_target(cfg) {
        Ok(v) => v,
        Err(e) => {
            side.error(e);
            return "connection failed".into();
        }
    };
    let opened = tokio::select! {
        r = open_with_proxy(&url, &cfg.headers, &[], cfg.verify_tls, &cfg.proxy) => r,
        _ = wait_close(side) => return "cancelled".into(),
    };
    let (mut ws, via) = match opened {
        Ok((ws, _, via)) => (ws, via),
        Err(e) => {
            side.error(e);
            return "connection failed".into();
        }
    };

    let mut st = State { namespace, connected: false, next_ack: 1, ping_deadline: HANDSHAKE_TIMEOUT, via };
    let mut deadline = Instant::now() + HANDSHAKE_TIMEOUT;
    let mut opened = false;

    loop {
        tokio::select! {
            cmd = side.commands.recv() => match cmd {
                Some(SessionCommand::Send(out)) => {
                    if let Err(e) = send_event(&mut ws, side, &mut st, out).await {
                        side.error(e);
                        return "connection lost".into();
                    }
                }
                Some(SessionCommand::Subscribe { .. }) | Some(SessionCommand::Unsubscribe { .. }) => {
                    side.error("Socket.IO does not support subscriptions; all events are shown");
                }
                Some(SessionCommand::Close) | Some(SessionCommand::End) | None => {
                    if st.connected {
                        let _ = ws.send(WsMessage::text(encode_packet(1, &st.namespace, None, None))).await;
                    }
                    let _ = tokio::time::timeout(Duration::from_secs(2), ws.close(None)).await;
                    return "closed by client".into();
                }
            },
            _ = tokio::time::sleep_until(deadline) => {
                side.error(if opened { "ping timeout: server stopped responding" } else { "handshake timed out" });
                return "timeout".into();
            }
            frame = ws.next() => {
                deadline = Instant::now() + st.ping_deadline;
                match frame {
                    None => return "connection closed".into(),
                    Some(Err(e)) => {
                        side.error(format!("receive failed: {}", chain(&e)));
                        return "connection lost".into();
                    }
                    Some(Ok(WsMessage::Text(t))) => {
                        match handle_engine(t.as_str(), &mut ws, side, &mut st, &mut opened, cfg).await {
                            Ok(None) => {}
                            Ok(Some(reason)) => return reason,
                            Err(e) => {
                                side.error(e);
                                return "connection lost".into();
                            }
                        }
                    }
                    Some(Ok(WsMessage::Binary(b))) => {
                        side.message(
                            Message::new(Direction::In, Some("attachment".into()), Payload::Binary(b.to_vec())),
                        );
                    }
                    Some(Ok(WsMessage::Close(_))) => return "connection closed by server".into(),
                    Some(Ok(_)) => {}
                }
            }
        }
    }
}

/// Handle one Engine.IO text packet. `Ok(Some(reason))` ends the session.
async fn handle_engine(
    text: &str,
    ws: &mut WsStream,
    side: &SessionSide,
    st: &mut State,
    opened: &mut bool,
    cfg: &SocketIoConfig,
) -> Result<Option<String>, String> {
    let Some(kind) = text.chars().next() else { return Ok(None) };
    let body = &text[kind.len_utf8()..];
    match kind {
        '0' => {
            let open: Value = serde_json::from_str(body).unwrap_or(Value::Null);
            let sid = open.get("sid").and_then(Value::as_str).unwrap_or("?");
            let interval = open.get("pingInterval").and_then(Value::as_u64).unwrap_or(25_000);
            let timeout = open.get("pingTimeout").and_then(Value::as_u64).unwrap_or(20_000);
            st.ping_deadline = Duration::from_millis(interval + timeout);
            *opened = true;
            side.system(format!("Engine.IO open (sid {sid}, ping interval {interval} ms)"));
            let packet = encode_packet(0, &st.namespace, None, cfg.auth.as_ref());
            send_text(ws, packet).await?;
        }
        '1' => return Ok(Some("closed by server".into())),
        '2' => send_text(ws, format!("3{body}")).await?,
        '3' | '5' | '6' => {}
        '4' => return Ok(handle_socketio(body, side, st)),
        _ => side.system(format!("Unknown Engine.IO packet: {text}")),
    }
    Ok(None)
}

fn handle_socketio(body: &str, side: &SessionSide, st: &mut State) -> Option<String> {
    let Some(p) = parse_packet(body) else {
        side.error(format!("malformed Socket.IO packet: {body}"));
        return None;
    };
    if p.namespace != st.namespace {
        return None;
    }
    match p.kind {
        0 => {
            let sid = p.data.as_ref().and_then(|d| d.get("sid")).and_then(Value::as_str).unwrap_or("?");
            st.connected = true;
            let mut info = format!("namespace {}, sid {sid}", st.namespace);
            if let Some(via) = &st.via {
                info.push_str(&format!(", via proxy {via}"));
            }
            side.emit(SessionEvent::Connected { info });
        }
        1 => return Some("disconnected by server".into()),
        2 | 5 => {
            let args = match p.data {
                Some(Value::Array(a)) => a,
                Some(other) => vec![other],
                None => vec![],
            };
            let (name, rest) = match args.split_first() {
                Some((Value::String(n), rest)) => (n.clone(), rest),
                _ => ("message".to_string(), args.as_slice()),
            };
            let mut m = Message::new(Direction::In, Some(name), Payload::Text(args_text(rest)));
            if let Some(id) = p.id {
                m = m.with_meta("ack_id", id.to_string());
            }
            side.message(m);
        }
        3 | 6 => {
            let args = match p.data {
                Some(Value::Array(a)) => a,
                Some(other) => vec![other],
                None => vec![],
            };
            let label = match p.id {
                Some(id) => format!("ack {id}"),
                None => "ack".to_string(),
            };
            side.message(Message::new(Direction::In, Some(label), Payload::Text(args_text(&args))));
        }
        4 => {
            let msg = match &p.data {
                Some(Value::Object(o)) => o.get("message").and_then(Value::as_str).map(String::from),
                _ => None,
            };
            let detail = msg.unwrap_or_else(|| p.data.map(|d| d.to_string()).unwrap_or_default());
            side.error(format!("connect_error: {detail}"));
            return Some("namespace connection refused".into());
        }
        _ => {}
    }
    None
}

async fn send_event(
    ws: &mut WsStream,
    side: &SessionSide,
    st: &mut State,
    out: crate::session::OutMessage,
) -> Result<(), String> {
    let name = out.label.as_deref().map(str::trim).unwrap_or("");
    if name.is_empty() {
        side.error("event name is required");
        return Ok(());
    }
    let text = match &out.payload {
        None => String::new(),
        Some(Payload::Text(t)) => t.clone(),
        Some(Payload::Binary(_)) => {
            side.error("binary payloads are not supported for Socket.IO events");
            return Ok(());
        }
    };
    if !st.connected {
        side.error("namespace not connected yet");
        return Ok(());
    }
    let args = composer_args(&text);
    let mut data = vec![Value::String(name.to_string())];
    data.extend(args.iter().cloned());
    let id = out.ack.then(|| {
        let id = st.next_ack;
        st.next_ack += 1;
        id
    });
    send_text(ws, encode_packet(2, &st.namespace, id, Some(&Value::Array(data)))).await?;
    let shown = if args.is_empty() { String::new() } else { args_text(&args) };
    let mut m = Message::new(Direction::Out, Some(name.to_string()), Payload::Text(shown));
    if let Some(id) = id {
        m = m.with_meta("ack_id", id.to_string());
    }
    side.message(m);
    Ok(())
}

async fn send_text(ws: &mut WsStream, text: String) -> Result<(), String> {
    ws.send(WsMessage::text(text)).await.map_err(|e| format!("send failed: {}", chain(&e)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cfg(url: &str, path: &str, ns: &str) -> SocketIoConfig {
        SocketIoConfig { url: url.into(), path: path.into(), namespace: ns.into(), ..Default::default() }
    }

    #[test]
    fn target_url() {
        let (u, ns) = engine_target(&cfg("http://localhost:3000", "", "")).unwrap();
        assert_eq!(u, "ws://localhost:3000/socket.io/?EIO=4&transport=websocket");
        assert_eq!(ns, "/");
        let (u, ns) = engine_target(&cfg("https://example.com/admin", "/custom", "")).unwrap();
        assert_eq!(u, "wss://example.com/custom/?EIO=4&transport=websocket");
        assert_eq!(ns, "/admin");
        let (_, ns) = engine_target(&cfg("localhost:1", "", "chat")).unwrap();
        assert_eq!(ns, "/chat");
        assert!(engine_target(&cfg("ftp://x", "", "")).is_err());
    }

    #[test]
    fn packets() {
        let p = parse_packet(r#"2/chat,12["ev",1]"#).unwrap();
        assert_eq!((p.kind, p.namespace.as_str(), p.id), (2, "/chat", Some(12)));
        assert_eq!(p.data, Some(json!(["ev", 1])));
        let p = parse_packet("1/chat,").unwrap();
        assert_eq!((p.kind, p.namespace.as_str(), p.data), (1, "/chat", None));
        let p = parse_packet(r#"51-["up",{"_placeholder":true,"num":0}]"#).unwrap();
        assert_eq!(p.kind, 5);
        assert_eq!(encode_packet(0, "/", None, None), "40");
        assert_eq!(encode_packet(0, "/a", None, Some(&json!({"t":1}))), r#"40/a,{"t":1}"#);
        assert_eq!(encode_packet(2, "/", Some(3), Some(&json!(["e"]))), r#"423["e"]"#);
    }

    #[test]
    fn composer() {
        assert_eq!(composer_args(""), Vec::<Value>::new());
        assert_eq!(composer_args("[1,2]"), vec![json!(1), json!(2)]);
        assert_eq!(composer_args(r#"{"a":1}"#), vec![json!({"a":1})]);
        assert_eq!(composer_args("hi there"), vec![json!("hi there")]);
    }
}
