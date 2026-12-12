//! Realtime session tests against local servers (no internet, except the ignored MQTT test).

use futures_util::{SinkExt, StreamExt};
use postman_core::MqttVersion;
use postman_core::resolve::{ResolvedBody, ResolvedHttpRequest};
use postman_core::settings::Settings;
use postman_protocols::http::{HttpClient, new_cookie_jar};
use postman_protocols::mqtt::{self, MqttConfig, MqttScheme, effective_client_id, parse_broker_url};
use postman_protocols::raw;
use postman_protocols::session::{
    Direction, Message, OutMessage, Payload, SessionCommand, SessionEvent, SessionHandle, noop_waker,
};
use postman_protocols::socketio::{self, SocketIoConfig};
use postman_protocols::sse::{self, SseEvent, SseParser};
use postman_protocols::ws::{self, WsConfig};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, UdpSocket};
use tokio::runtime::Handle;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const WAIT: Duration = Duration::from_secs(10);

async fn next(h: &mut SessionHandle) -> SessionEvent {
    timeout(WAIT, h.next()).await.expect("timed out waiting for a session event").expect("session channel closed")
}

/// Next event that is not a System message.
async fn next_non_system(h: &mut SessionHandle) -> SessionEvent {
    loop {
        match next(h).await {
            SessionEvent::Message(Message { direction: Direction::System, .. }) => continue,
            ev => return ev,
        }
    }
}

async fn expect_connected(h: &mut SessionHandle) -> String {
    assert_eq!(next(h).await, SessionEvent::Connecting);
    match next_non_system(h).await {
        SessionEvent::Connected { info } => info,
        other => panic!("expected Connected, got {other:?}"),
    }
}

async fn expect_message(h: &mut SessionHandle) -> Message {
    match next_non_system(h).await {
        SessionEvent::Message(m) => m,
        other => panic!("expected a message, got {other:?}"),
    }
}

async fn expect_closed(h: &mut SessionHandle) -> String {
    match next_non_system(h).await {
        SessionEvent::Closed { reason } => reason,
        other => panic!("expected Closed, got {other:?}"),
    }
}

// ---------------------------------------------------------------- WebSocket

async fn ws_echo_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else { return };
                while let Some(Ok(msg)) = ws.next().await {
                    if (msg.is_text() || msg.is_binary()) && ws.send(msg).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    format!("ws://{addr}/echo")
}

#[tokio::test(flavor = "multi_thread")]
async fn websocket_echo() {
    let url = ws_echo_server().await;
    let cfg = WsConfig {
        url,
        headers: vec![("X-Test".into(), "1".into())],
        subprotocols: vec![],
        verify_tls: true,
        ..Default::default()
    };
    let mut h = ws::connect(&Handle::current(), cfg, noop_waker());
    let info = expect_connected(&mut h).await;
    assert!(info.contains("101"), "{info}");

    h.send(SessionCommand::Send(OutMessage::text("hello")));
    let out = expect_message(&mut h).await;
    assert_eq!((out.direction, out.payload), (Direction::Out, Payload::Text("hello".into())));
    let echo = expect_message(&mut h).await;
    assert_eq!((echo.direction, echo.payload), (Direction::In, Payload::Text("hello".into())));

    h.send(SessionCommand::Send(OutMessage::binary(vec![0, 1, 2, 255])));
    assert_eq!(expect_message(&mut h).await.direction, Direction::Out);
    let echo = expect_message(&mut h).await;
    assert_eq!((echo.direction, echo.payload), (Direction::In, Payload::Binary(vec![0, 1, 2, 255])));

    h.close();
    assert_eq!(expect_closed(&mut h).await, "closed by client");
}

#[tokio::test(flavor = "multi_thread")]
async fn websocket_connect_failure_closes() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let cfg = WsConfig { url: format!("ws://{addr}"), ..Default::default() };
    let mut h = ws::connect(&Handle::current(), cfg, noop_waker());
    assert_eq!(next(&mut h).await, SessionEvent::Connecting);
    assert!(matches!(next(&mut h).await, SessionEvent::Error(_)));
    assert_eq!(expect_closed(&mut h).await, "connection failed");
}

// ---------------------------------------------------------------- SSE

fn ev(event: &str, data: &str, id: Option<&str>, retry: Option<u64>) -> SseEvent {
    SseEvent { event: event.into(), data: data.into(), id: id.map(String::from), retry }
}

#[test]
fn sse_parser_basics() {
    let mut p = SseParser::new();
    let evs = p.push(": comment\nevent: update\nid: 7\nretry: 3000\ndata: line1\ndata: line2\n\ndata:no-space\n\n");
    assert_eq!(evs, vec![ev("update", "line1\nline2", Some("7"), Some(3000)), ev("message", "no-space", None, None)]);
}

#[test]
fn sse_parser_chunk_splits() {
    let mut p = SseParser::new();
    let mut all = Vec::new();
    for chunk in ["\u{feff}da", "ta: hel", "lo\r", "\n", "\r\nevent", ": x\ndata\n", "\n"] {
        all.extend(p.push(chunk));
    }
    assert_eq!(all, vec![ev("message", "hello", None, None), ev("x", "", None, None)]);
}

#[test]
fn sse_parser_edge_cases() {
    let mut p = SseParser::new();
    // Event without data is not dispatched; bad retry ignored; unknown fields ignored; CR line endings.
    let evs = p.push("event: empty\n\nretry: abc\nfoo: bar\ndata: x\r\rdata: tail-without-blank-line\n");
    assert_eq!(evs, vec![ev("message", "x", None, None)]);
    // Incomplete event at the end stays pending.
    assert_eq!(p.push("\n"), vec![ev("message", "tail-without-blank-line", None, None)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn sse_stream_from_server() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/events"))
        .and(header("accept", "text/event-stream"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string("event: greet\nid: 1\ndata: hi\n\ndata: {\"n\":2}\n\n"),
        )
        .mount(&server)
        .await;
    let client = HttpClient::new(&Settings::default(), new_cookie_jar()).unwrap();
    let req = ResolvedHttpRequest {
        method: "GET".into(),
        url: format!("{}/events", server.uri()),
        headers: vec![],
        body: ResolvedBody::None,
    };
    let mut h = sse::connect(&Handle::current(), client, req, noop_waker());
    let info = expect_connected(&mut h).await;
    assert!(info.contains("200"), "{info}");
    let m = expect_message(&mut h).await;
    assert_eq!(m.direction, Direction::In);
    assert_eq!(m.label.as_deref(), Some("greet"));
    assert_eq!(m.payload, Payload::Text("hi".into()));
    assert_eq!(m.meta, vec![("id".to_string(), "1".to_string())]);
    let m = expect_message(&mut h).await;
    assert_eq!(m.label.as_deref(), Some("message"));
    assert_eq!(m.payload, Payload::Text("{\"n\":2}".into()));
    assert_eq!(expect_closed(&mut h).await, "stream ended");
}

#[tokio::test(flavor = "multi_thread")]
async fn sse_http_error() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).respond_with(ResponseTemplate::new(404).set_body_string("nope")).mount(&server).await;
    let client = HttpClient::new(&Settings::default(), new_cookie_jar()).unwrap();
    let req =
        ResolvedHttpRequest { method: "GET".into(), url: server.uri(), headers: vec![], body: ResolvedBody::None };
    let mut h = sse::connect(&Handle::current(), client, req, noop_waker());
    assert_eq!(next(&mut h).await, SessionEvent::Connecting);
    match next(&mut h).await {
        SessionEvent::Error(e) => assert!(e.contains("404") && e.contains("nope"), "{e}"),
        other => panic!("expected Error, got {other:?}"),
    }
    assert_eq!(expect_closed(&mut h).await, "HTTP 404");
}

// ---------------------------------------------------------------- Socket.IO

/// Fake Socket.IO server; returns its URL and a receiver of the steps it verified.
async fn socketio_server() -> (String, tokio::sync::mpsc::UnboundedReceiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        let Ok((stream, _)) = listener.accept().await else { return };
        let mut uri = String::new();
        let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(
            stream,
            |req: &tokio_tungstenite::tungstenite::handshake::server::Request,
             resp: tokio_tungstenite::tungstenite::handshake::server::Response| {
                uri = req.uri().to_string();
                Ok(resp)
            },
        )
        .await
        else {
            return;
        };
        let _ = tx.send(format!("uri {uri}"));
        let _ = ws.send(WsMessage::text(r#"0{"sid":"x","pingInterval":25000,"pingTimeout":20000}"#)).await;
        while let Some(Ok(msg)) = ws.next().await {
            let WsMessage::Text(t) = msg else { continue };
            let t = t.as_str().to_string();
            let _ = tx.send(t.clone());
            match t.as_str() {
                "40" => {
                    let _ = ws.send(WsMessage::text(r#"40{"sid":"y"}"#)).await;
                    let _ = ws.send(WsMessage::text("2")).await;
                }
                "3" => {
                    let _ = ws.send(WsMessage::text(r#"42["hello",{"a":1}]"#)).await;
                }
                r#"421["echo","hi"]"# => {
                    let _ = ws.send(WsMessage::text(r#"431["hi"]"#)).await;
                }
                "41" => {
                    let _ = ws.close(None).await;
                    break;
                }
                _ => {}
            }
        }
    });
    (format!("http://{addr}"), rx)
}

#[tokio::test(flavor = "multi_thread")]
async fn socketio_handshake_events_and_acks() {
    let (url, mut steps) = socketio_server().await;
    let cfg = SocketIoConfig { url, ..Default::default() };
    let mut h = socketio::connect(&Handle::current(), cfg, noop_waker());
    let info = expect_connected(&mut h).await;
    assert!(info.contains("sid y"), "{info}");

    let m = expect_message(&mut h).await;
    assert_eq!(m.direction, Direction::In);
    assert_eq!(m.label.as_deref(), Some("hello"));
    assert_eq!(m.payload, Payload::Text(r#"{"a":1}"#.into()));

    h.send(SessionCommand::Send(OutMessage {
        label: Some("echo".into()),
        payload: Some(Payload::Text("\"hi\"".into())),
        ack: true,
        ..Default::default()
    }));
    let out = expect_message(&mut h).await;
    assert_eq!((out.direction, out.label.as_deref()), (Direction::Out, Some("echo")));
    assert_eq!(out.meta, vec![("ack_id".to_string(), "1".to_string())]);
    let ack = expect_message(&mut h).await;
    assert_eq!((ack.direction, ack.label.as_deref()), (Direction::In, Some("ack 1")));
    assert_eq!(ack.payload, Payload::Text("\"hi\"".into()));

    h.close();
    assert_eq!(expect_closed(&mut h).await, "closed by client");

    let mut seen = Vec::new();
    while let Ok(Some(s)) = timeout(Duration::from_secs(2), steps.recv()).await {
        seen.push(s);
    }
    assert_eq!(seen[0], "uri /socket.io/?EIO=4&transport=websocket");
    assert_eq!(&seen[1..], ["40", "3", r#"421["echo","hi"]"#, "41"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn socketio_connect_error() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let Ok((stream, _)) = listener.accept().await else { return };
        let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else { return };
        let _ = ws.send(WsMessage::text(r#"0{"sid":"x","pingInterval":25000,"pingTimeout":20000}"#)).await;
        while let Some(Ok(WsMessage::Text(t))) = ws.next().await {
            if t.as_str().starts_with("40/admin,") {
                let _ = ws.send(WsMessage::text(r#"44/admin,{"message":"not authorized"}"#)).await;
            }
        }
    });
    let cfg = SocketIoConfig {
        url: format!("http://{addr}"),
        namespace: "admin".into(),
        auth: Some(serde_json::json!({"token": "t"})),
        ..Default::default()
    };
    let mut h = socketio::connect(&Handle::current(), cfg, noop_waker());
    assert_eq!(next(&mut h).await, SessionEvent::Connecting);
    match next_non_system(&mut h).await {
        SessionEvent::Error(e) => assert!(e.contains("not authorized"), "{e}"),
        other => panic!("expected Error, got {other:?}"),
    }
    expect_closed(&mut h).await;
}

// ---------------------------------------------------------------- TCP / UDP

#[tokio::test(flavor = "multi_thread")]
async fn tcp_echo() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let Ok((mut s, _)) = listener.accept().await else { return };
        let mut buf = [0u8; 1024];
        while let Ok(n) = s.read(&mut buf).await {
            if n == 0 || s.write_all(&buf[..n]).await.is_err() {
                break;
            }
        }
    });
    let mut h = raw::connect_tcp(&Handle::current(), "127.0.0.1".into(), port, noop_waker());
    expect_connected(&mut h).await;
    h.send(SessionCommand::Send(OutMessage::binary(b"ping\n".to_vec())));
    assert_eq!(expect_message(&mut h).await.direction, Direction::Out);
    let m = expect_message(&mut h).await;
    assert_eq!((m.direction, m.payload), (Direction::In, Payload::Binary(b"ping\n".to_vec())));
    h.close();
    assert_eq!(expect_closed(&mut h).await, "closed by client");
}

#[tokio::test(flavor = "multi_thread")]
async fn tcp_peer_close() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        if let Ok((mut s, _)) = listener.accept().await {
            let _ = s.write_all(b"bye").await;
        }
    });
    let mut h = raw::connect_tcp(&Handle::current(), "127.0.0.1".into(), port, noop_waker());
    expect_connected(&mut h).await;
    assert_eq!(expect_message(&mut h).await.payload, Payload::Binary(b"bye".to_vec()));
    assert_eq!(expect_closed(&mut h).await, "connection closed by peer");
}

#[tokio::test(flavor = "multi_thread")]
async fn udp_echo() {
    let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let port = server.local_addr().unwrap().port();
    tokio::spawn(async move {
        let mut buf = [0u8; 1024];
        while let Ok((n, from)) = server.recv_from(&mut buf).await {
            let _ = server.send_to(&buf[..n], from).await;
        }
    });
    let mut h = raw::connect_udp(&Handle::current(), "127.0.0.1".into(), port, noop_waker());
    expect_connected(&mut h).await;
    h.send(SessionCommand::Send(OutMessage::binary(vec![1, 2, 3])));
    assert_eq!(expect_message(&mut h).await.direction, Direction::Out);
    let m = expect_message(&mut h).await;
    assert_eq!((m.direction, m.payload), (Direction::In, Payload::Binary(vec![1, 2, 3])));
    assert_eq!(m.meta, vec![("from".to_string(), format!("127.0.0.1:{port}"))]);
    drop(h);
}

// ---------------------------------------------------------------- MQTT

#[test]
fn mqtt_url_mapping() {
    let t = parse_broker_url("mqtt://broker.local").unwrap();
    assert_eq!((t.scheme, t.host.as_str(), t.port, t.is_tls()), (MqttScheme::Tcp, "broker.local", 1883, false));
    let t = parse_broker_url("mqtts://broker.local").unwrap();
    assert_eq!((t.scheme, t.port, t.is_tls()), (MqttScheme::Tls, 8883, true));
    let t = parse_broker_url("ssl://10.0.0.1:9999").unwrap();
    assert_eq!((t.scheme, t.host.as_str(), t.port), (MqttScheme::Tls, "10.0.0.1", 9999));
    let t = parse_broker_url("localhost:1884").unwrap();
    assert_eq!((t.scheme, t.host.as_str(), t.port), (MqttScheme::Tcp, "localhost", 1884));
    let t = parse_broker_url("ws://broker.local:8080/mqtt").unwrap();
    assert_eq!((t.scheme, t.port), (MqttScheme::Ws, 8080));
    assert_eq!(t.ws_url.as_deref(), Some("ws://broker.local:8080/mqtt"));
    let t = parse_broker_url("wss://broker.local/mqtt").unwrap();
    assert_eq!((t.scheme, t.port, t.is_tls()), (MqttScheme::Wss, 443, true));
    assert_eq!(t.ws_url.as_deref(), Some("wss://broker.local/mqtt"));
    let t = parse_broker_url("mqtt://[::1]:1883").unwrap();
    assert_eq!(t.host, "::1");
    assert!(parse_broker_url("http://x").is_err());
    assert!(parse_broker_url("").is_err());
}

#[test]
fn mqtt_default_client_id() {
    let id = effective_client_id("  ");
    assert!(id.starts_with("postman-rust-"), "{id}");
    let suffix = &id["postman-rust-".len()..];
    assert_eq!(suffix.len(), 8);
    assert!(suffix.chars().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(effective_client_id(""), effective_client_id(""));
    assert_eq!(effective_client_id("me"), "me");
}

#[tokio::test(flavor = "multi_thread")]
async fn mqtt_connection_refused_closes() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let cfg = MqttConfig {
        url: format!("mqtt://127.0.0.1:{port}"),
        client_id: String::new(),
        version: MqttVersion::V311,
        username: String::new(),
        password: String::new(),
        keep_alive_secs: 30,
        clean_session: true,
        subscriptions: vec![],
        verify_tls: true,
    };
    let mut h = mqtt::connect(&Handle::current(), cfg, noop_waker());
    assert_eq!(next(&mut h).await, SessionEvent::Connecting);
    assert!(matches!(next(&mut h).await, SessionEvent::Error(_)));
    assert_eq!(expect_closed(&mut h).await, "connection failed");
}

async fn mosquitto_round_trip(version: MqttVersion) {
    let topic = format!("postman-rust/test/{}", uuid::Uuid::new_v4().simple());
    let cfg = MqttConfig {
        url: "mqtt://test.mosquitto.org:1883".into(),
        client_id: String::new(),
        version,
        username: String::new(),
        password: String::new(),
        keep_alive_secs: 30,
        clean_session: true,
        subscriptions: vec![(topic.clone(), 1)],
        verify_tls: true,
    };
    let mut h = mqtt::connect(&Handle::current(), cfg, noop_waker());
    expect_connected(&mut h).await;
    // Wait for the SUBACK before publishing.
    loop {
        match next(&mut h).await {
            SessionEvent::Message(m) if m.direction == Direction::System && m.payload.display().contains("SUBACK") => {
                break;
            }
            SessionEvent::Message(_) => {}
            other => panic!("unexpected {other:?}"),
        }
    }
    h.send(SessionCommand::Send(OutMessage {
        label: Some(topic.clone()),
        payload: Some(Payload::Text("hello".into())),
        qos: 1,
        ..Default::default()
    }));
    assert_eq!(expect_message(&mut h).await.direction, Direction::Out);
    let m = expect_message(&mut h).await;
    assert_eq!((m.direction, m.label.as_deref()), (Direction::In, Some(topic.as_str())));
    assert_eq!(m.payload, Payload::Text("hello".into()));
    h.close();
    assert_eq!(expect_closed(&mut h).await, "disconnected by client");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs internet access to test.mosquitto.org"]
async fn mqtt_mosquitto_v311() {
    mosquitto_round_trip(MqttVersion::V311).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs internet access to test.mosquitto.org"]
async fn mqtt_mosquitto_v5() {
    mosquitto_round_trip(MqttVersion::V5).await;
}
