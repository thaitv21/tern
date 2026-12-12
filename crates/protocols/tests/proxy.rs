//! Proxy tunnelling tests: fake HTTP CONNECT and SOCKS5 proxies in front of a local
//! WebSocket echo server (no internet).

use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use postman_core::settings::{ProxyKind, ProxyMode, ProxySettings};
use postman_protocols::proxy::{self, ProxyEndpoint, env_proxy_with, no_proxy_matches, parse_proxy_url};
use postman_protocols::session::{
    Direction, Message, OutMessage, Payload, SessionCommand, SessionEvent, SessionHandle, noop_waker,
};
use postman_protocols::socketio::{self, SocketIoConfig};
use postman_protocols::ws::{self, WsConfig};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::runtime::Handle;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message as WsMessage;

const WAIT: Duration = Duration::from_secs(10);

/// CONNECT targets / SOCKS5 destinations seen by a fake proxy.
type Seen = Arc<Mutex<Vec<String>>>;

// ---------------------------------------------------------------- session helpers

async fn next(h: &mut SessionHandle) -> SessionEvent {
    timeout(WAIT, h.next()).await.expect("timed out waiting for a session event").expect("session channel closed")
}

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

async fn expect_error(h: &mut SessionHandle) -> String {
    assert_eq!(next(h).await, SessionEvent::Connecting);
    let err = match next_non_system(h).await {
        SessionEvent::Error(e) => e,
        other => panic!("expected Error, got {other:?}"),
    };
    match next_non_system(h).await {
        SessionEvent::Closed { reason } => assert_eq!(reason, "connection failed"),
        other => panic!("expected Closed, got {other:?}"),
    }
    err
}

async fn expect_message(h: &mut SessionHandle) -> Message {
    match next_non_system(h).await {
        SessionEvent::Message(m) => m,
        other => panic!("expected a message, got {other:?}"),
    }
}

/// Send a text frame and check it is echoed back.
async fn assert_echo(h: &mut SessionHandle, text: &str) {
    h.send(SessionCommand::Send(OutMessage::text(text)));
    assert_eq!(expect_message(h).await.direction, Direction::Out);
    let echo = expect_message(h).await;
    assert_eq!((echo.direction, echo.payload), (Direction::In, Payload::Text(text.into())));
}

// ---------------------------------------------------------------- servers

async fn ws_echo_server() -> SocketAddr {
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
    addr
}

/// Minimal Engine.IO v4 / Socket.IO server: opens, accepts the default namespace, echoes events.
async fn socketio_server() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else { return };
                let open = r#"0{"sid":"eio1","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#;
                if ws.send(WsMessage::text(open)).await.is_err() {
                    return;
                }
                while let Some(Ok(WsMessage::Text(t))) = ws.next().await {
                    let reply = match t.as_str() {
                        "40" => r#"40{"sid":"sio1"}"#.to_string(),
                        other if other.starts_with("42") => other.to_string(),
                        _ => continue,
                    };
                    if ws.send(WsMessage::text(reply)).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    addr
}

/// Resolve a destination the way a proxy would (host names included).
async fn dial(host: &str, port: u16) -> Option<TcpStream> {
    timeout(WAIT, TcpStream::connect((host, port))).await.ok()?.ok()
}

/// Fake HTTP CONNECT proxy. `creds` = expected Basic credentials (407 when missing/wrong).
async fn http_proxy(creds: Option<(&str, &str)>) -> (SocketAddr, Seen) {
    let expected =
        creds.map(|(u, p)| format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{u}:{p}"))));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen: Seen = Arc::default();
    let seen2 = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            let expected = expected.clone();
            let seen = seen2.clone();
            tokio::spawn(async move {
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") {
                    if client.read_exact(&mut byte).await.is_err() {
                        return;
                    }
                    head.push(byte[0]);
                }
                let head = String::from_utf8_lossy(&head).to_string();
                let mut lines = head.lines();
                let request_line = lines.next().unwrap_or("").to_string();
                let headers: HashMap<String, String> = lines
                    .filter_map(|l| l.split_once(':'))
                    .map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_string()))
                    .collect();
                let mut parts = request_line.split(' ');
                let (Some("CONNECT"), Some(target)) = (parts.next(), parts.next()) else {
                    let _ = client.write_all(b"HTTP/1.1 405 Method Not Allowed\r\n\r\n").await;
                    return;
                };
                seen.lock().unwrap().push(target.to_string());
                assert_eq!(headers.get("host").map(String::as_str), Some(target), "Host header must match");
                if let Some(expected) = &expected
                    && headers.get("proxy-authorization") != Some(expected)
                {
                    let _ = client
                        .write_all(
                            b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"t\"\r\nContent-Length: 0\r\n\r\n",
                        )
                        .await;
                    return;
                }
                let Some((host, port)) = target.rsplit_once(':') else { return };
                let host = host.trim_start_matches('[').trim_end_matches(']');
                let Some(mut upstream) = dial(host, port.parse().unwrap_or(0)).await else {
                    let _ = client.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
                    return;
                };
                if client.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await.is_err() {
                    return;
                }
                let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
            });
        }
    });
    (addr, seen)
}

/// Fake SOCKS5 proxy. `creds` = required username/password (RFC 1929).
async fn socks5_proxy(creds: Option<(&str, &str)>) -> (SocketAddr, Seen) {
    let creds = creds.map(|(u, p)| (u.to_string(), p.to_string()));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen: Seen = Arc::default();
    let seen2 = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut c, _)) = listener.accept().await {
            let creds = creds.clone();
            let seen = seen2.clone();
            tokio::spawn(async move {
                let _ = socks5_session(&mut c, creds, seen).await;
            });
        }
    });
    (addr, seen)
}

async fn socks5_session(c: &mut TcpStream, creds: Option<(String, String)>, seen: Seen) -> std::io::Result<()> {
    let mut hdr = [0u8; 2];
    c.read_exact(&mut hdr).await?;
    assert_eq!(hdr[0], 5);
    let mut methods = vec![0u8; hdr[1] as usize];
    c.read_exact(&mut methods).await?;
    let wanted = if creds.is_some() { 2 } else { 0 };
    if !methods.contains(&wanted) {
        c.write_all(&[5, 0xFF]).await?;
        return Ok(());
    }
    c.write_all(&[5, wanted]).await?;
    if let Some((user, pass)) = creds {
        let mut v = [0u8; 2];
        c.read_exact(&mut v).await?;
        let mut u = vec![0u8; v[1] as usize];
        c.read_exact(&mut u).await?;
        let mut plen = [0u8; 1];
        c.read_exact(&mut plen).await?;
        let mut p = vec![0u8; plen[0] as usize];
        c.read_exact(&mut p).await?;
        if u != user.as_bytes() || p != pass.as_bytes() {
            c.write_all(&[1, 1]).await?;
            return Ok(());
        }
        c.write_all(&[1, 0]).await?;
    }
    let mut req = [0u8; 4];
    c.read_exact(&mut req).await?;
    assert_eq!(&req[..3], &[5, 1, 0]);
    let host = match req[3] {
        1 => {
            let mut a = [0u8; 4];
            c.read_exact(&mut a).await?;
            std::net::Ipv4Addr::from(a).to_string()
        }
        3 => {
            let mut len = [0u8; 1];
            c.read_exact(&mut len).await?;
            let mut name = vec![0u8; len[0] as usize];
            c.read_exact(&mut name).await?;
            String::from_utf8(name).unwrap()
        }
        4 => {
            let mut a = [0u8; 16];
            c.read_exact(&mut a).await?;
            std::net::Ipv6Addr::from(a).to_string()
        }
        _ => return Ok(()),
    };
    let mut port = [0u8; 2];
    c.read_exact(&mut port).await?;
    let port = u16::from_be_bytes(port);
    seen.lock().unwrap().push(format!("atyp{}:{host}:{port}", req[3]));
    let Some(mut upstream) = dial(&host, port).await else {
        c.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        return Ok(());
    };
    c.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 0]).await?;
    let _ = tokio::io::copy_bidirectional(c, &mut upstream).await;
    Ok(())
}

fn custom(kind: ProxyKind, addr: SocketAddr, creds: Option<(&str, &str)>) -> ProxySettings {
    ProxySettings {
        mode: ProxyMode::Custom,
        kind,
        host: addr.ip().to_string(),
        port: addr.port(),
        auth: creds.is_some(),
        username: creds.map(|c| c.0.to_string()).unwrap_or_default(),
        password: creds.map(|c| c.1.to_string()).unwrap_or_default(),
        // Proxy local targets too (the default list bypasses localhost).
        bypass: String::new(),
    }
}

fn ws_cfg(url: String, proxy: ProxySettings) -> WsConfig {
    WsConfig { url, verify_tls: true, proxy, ..Default::default() }
}

// ---------------------------------------------------------------- WebSocket through proxies

#[tokio::test(flavor = "multi_thread")]
async fn websocket_through_http_connect_proxy() {
    let echo = ws_echo_server().await;
    let (paddr, seen) = http_proxy(None).await;
    let cfg = ws_cfg(format!("ws://{echo}/echo"), custom(ProxyKind::Http, paddr, None));
    let mut h = ws::connect(&Handle::current(), cfg, noop_waker());
    let info = expect_connected(&mut h).await;
    assert!(info.contains("101"), "{info}");
    assert!(info.contains(&format!("via proxy {paddr}")), "{info}");
    assert_echo(&mut h, "through http proxy").await;
    assert_eq!(*seen.lock().unwrap(), vec![echo.to_string()]);
    h.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn websocket_through_http_connect_proxy_with_auth() {
    let echo = ws_echo_server().await;
    let (paddr, seen) = http_proxy(Some(("alice", "s3cret:x"))).await;
    let cfg = ws_cfg(format!("ws://{echo}/echo"), custom(ProxyKind::Https, paddr, Some(("alice", "s3cret:x"))));
    let mut h = ws::connect(&Handle::current(), cfg, noop_waker());
    let info = expect_connected(&mut h).await;
    assert!(info.contains("via proxy"), "{info}");
    assert_echo(&mut h, "authenticated").await;
    assert_eq!(seen.lock().unwrap().len(), 1);
    h.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn websocket_http_proxy_wrong_credentials_is_407() {
    let echo = ws_echo_server().await;
    let (paddr, _) = http_proxy(Some(("alice", "right"))).await;
    let cfg = ws_cfg(format!("ws://{echo}/echo"), custom(ProxyKind::Http, paddr, Some(("alice", "wrong"))));
    let mut h = ws::connect(&Handle::current(), cfg, noop_waker());
    let err = expect_error(&mut h).await;
    assert!(err.contains("proxy authentication required"), "{err}");

    // No credentials at all is also a 407.
    let cfg = ws_cfg(format!("ws://{echo}/echo"), custom(ProxyKind::Http, paddr, None));
    let mut h = ws::connect(&Handle::current(), cfg, noop_waker());
    let err = expect_error(&mut h).await;
    assert!(err.contains("proxy authentication required"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn websocket_http_proxy_bad_gateway() {
    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
    let (paddr, _) = http_proxy(None).await;
    let cfg = ws_cfg(format!("ws://{closed}/"), custom(ProxyKind::Http, paddr, None));
    let mut h = ws::connect(&Handle::current(), cfg, noop_waker());
    let err = expect_error(&mut h).await;
    assert!(err.contains("502"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn websocket_through_socks5_proxy() {
    let echo = ws_echo_server().await;
    let (paddr, seen) = socks5_proxy(None).await;
    // Host name target: sent as ATYP 3 so the proxy resolves it.
    let cfg = ws_cfg(format!("ws://localhost:{}/echo", echo.port()), custom(ProxyKind::Socks5, paddr, None));
    let mut h = ws::connect(&Handle::current(), cfg, noop_waker());
    let info = expect_connected(&mut h).await;
    assert!(info.contains(&format!("via proxy {paddr}")), "{info}");
    assert_echo(&mut h, "through socks").await;
    assert_eq!(*seen.lock().unwrap(), vec![format!("atyp3:localhost:{}", echo.port())]);
    h.close();

    // IP literal target: ATYP 1.
    let cfg = ws_cfg(format!("ws://{echo}/echo"), custom(ProxyKind::Socks5, paddr, None));
    let mut h = ws::connect(&Handle::current(), cfg, noop_waker());
    expect_connected(&mut h).await;
    assert_echo(&mut h, "ip literal").await;
    assert_eq!(seen.lock().unwrap()[1], format!("atyp1:{echo}"));
    h.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn websocket_through_socks5_proxy_with_auth() {
    let echo = ws_echo_server().await;
    let (paddr, seen) = socks5_proxy(Some(("bob", "pw"))).await;
    let cfg = ws_cfg(format!("ws://{echo}/echo"), custom(ProxyKind::Socks5, paddr, Some(("bob", "pw"))));
    let mut h = ws::connect(&Handle::current(), cfg, noop_waker());
    let info = expect_connected(&mut h).await;
    assert!(info.contains("via proxy"), "{info}");
    assert_echo(&mut h, "socks auth").await;
    assert_eq!(seen.lock().unwrap().len(), 1);
    h.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn websocket_socks5_auth_failures() {
    let echo = ws_echo_server().await;
    let (paddr, seen) = socks5_proxy(Some(("bob", "pw"))).await;
    let cfg = ws_cfg(format!("ws://{echo}/echo"), custom(ProxyKind::Socks5, paddr, Some(("bob", "nope"))));
    let mut h = ws::connect(&Handle::current(), cfg, noop_waker());
    let err = expect_error(&mut h).await;
    assert!(err.contains("authentication failed"), "{err}");

    let cfg = ws_cfg(format!("ws://{echo}/echo"), custom(ProxyKind::Socks5, paddr, None));
    let mut h = ws::connect(&Handle::current(), cfg, noop_waker());
    let err = expect_error(&mut h).await;
    assert!(err.contains("proxy authentication required"), "{err}");
    assert!(seen.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn websocket_bypassed_host_connects_directly() {
    let echo = ws_echo_server().await;
    let (paddr, seen) = http_proxy(None).await;
    let mut proxy = custom(ProxyKind::Http, paddr, None);
    proxy.bypass = "example.com, 127.0.0.1".into();
    let mut h = ws::connect(&Handle::current(), ws_cfg(format!("ws://{echo}/echo"), proxy), noop_waker());
    let info = expect_connected(&mut h).await;
    assert!(!info.contains("via proxy"), "{info}");
    assert_echo(&mut h, "direct").await;
    assert!(seen.lock().unwrap().is_empty(), "proxy must not be used for a bypassed host");
    h.close();

    // Mode None ignores the proxy entirely.
    let mut proxy = custom(ProxyKind::Http, paddr, None);
    proxy.mode = ProxyMode::None;
    let mut h = ws::connect(&Handle::current(), ws_cfg(format!("ws://{echo}/echo"), proxy), noop_waker());
    let info = expect_connected(&mut h).await;
    assert!(!info.contains("via proxy"), "{info}");
    assert!(seen.lock().unwrap().is_empty());
    h.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn proxy_unreachable_is_an_error() {
    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
    let echo = ws_echo_server().await;
    let cfg = ws_cfg(format!("ws://{echo}/echo"), custom(ProxyKind::Http, closed, None));
    let mut h = ws::connect(&Handle::current(), cfg, noop_waker());
    let err = expect_error(&mut h).await;
    assert!(err.contains("cannot connect to proxy"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn connect_tcp_direct_and_tunnelled() {
    let echo = ws_echo_server().await;
    let (paddr, seen) = http_proxy(None).await;
    let direct = ProxySettings { mode: ProxyMode::None, ..Default::default() };
    let s = timeout(WAIT, proxy::connect_tcp("127.0.0.1", echo.port(), &direct)).await.unwrap().unwrap();
    assert_eq!(s.peer_addr().unwrap(), echo);
    let via = custom(ProxyKind::Http, paddr, None);
    let s = timeout(WAIT, proxy::connect_tcp("127.0.0.1", echo.port(), &via)).await.unwrap().unwrap();
    assert_eq!(s.peer_addr().unwrap(), paddr);
    assert_eq!(*seen.lock().unwrap(), vec![echo.to_string()]);
}

// ---------------------------------------------------------------- Socket.IO through a proxy

#[tokio::test(flavor = "multi_thread")]
async fn socketio_through_http_connect_proxy() {
    let server = socketio_server().await;
    let (paddr, seen) = http_proxy(Some(("u", "p"))).await;
    let cfg = SocketIoConfig {
        url: format!("http://{server}"),
        proxy: custom(ProxyKind::Http, paddr, Some(("u", "p"))),
        ..Default::default()
    };
    let mut h = socketio::connect(&Handle::current(), cfg, noop_waker());
    let info = expect_connected(&mut h).await;
    assert!(info.contains("sid sio1"), "{info}");
    assert!(info.contains(&format!("via proxy {paddr}")), "{info}");
    let mut out = OutMessage::text("[1]");
    out.label = Some("ping".into());
    h.send(SessionCommand::Send(out));
    assert_eq!(expect_message(&mut h).await.direction, Direction::Out);
    let echo = expect_message(&mut h).await;
    assert_eq!((echo.direction, echo.label.as_deref()), (Direction::In, Some("ping")));
    assert_eq!(seen.lock().unwrap().len(), 1);
    h.close();
}

// ---------------------------------------------------------------- environment parsing

fn env<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
    move |k| vars.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string())
}

fn ep(kind: ProxyKind, host: &str, port: u16, creds: Option<(&str, &str)>) -> ProxyEndpoint {
    ProxyEndpoint { kind, host: host.into(), port, credentials: creds.map(|(u, p)| (u.into(), p.into())) }
}

#[test]
fn parse_proxy_urls() {
    assert_eq!(parse_proxy_url("http://proxy:3128").unwrap(), ep(ProxyKind::Http, "proxy", 3128, None));
    assert_eq!(parse_proxy_url("proxy.local:8080").unwrap(), ep(ProxyKind::Http, "proxy.local", 8080, None));
    assert_eq!(parse_proxy_url("http://proxy").unwrap(), ep(ProxyKind::Http, "proxy", 80, None));
    assert_eq!(parse_proxy_url("https://proxy").unwrap(), ep(ProxyKind::Https, "proxy", 443, None));
    assert_eq!(
        parse_proxy_url("http://us%40r:p%3Ass@10.0.0.1:8888/").unwrap(),
        ep(ProxyKind::Http, "10.0.0.1", 8888, Some(("us@r", "p:ss")))
    );
    assert_eq!(parse_proxy_url("socks5://s:1081").unwrap(), ep(ProxyKind::Socks5, "s", 1081, None));
    assert_eq!(
        parse_proxy_url("socks5h://u:p@socks.example").unwrap(),
        ep(ProxyKind::Socks5, "socks.example", 1080, Some(("u", "p")))
    );
    assert_eq!(parse_proxy_url("http://[::1]:9000").unwrap(), ep(ProxyKind::Http, "::1", 9000, None));
    assert!(parse_proxy_url("socks4://x:1").is_err());
    assert!(parse_proxy_url("ftp://x").is_err());
}

#[test]
fn env_proxy_selection() {
    let vars = [("HTTPS_PROXY", "http://secure:1"), ("http_proxy", "http://plain:2"), ("ALL_PROXY", "socks5h://all:3")];
    assert_eq!(env_proxy_with("example.com", true, env(&vars)).unwrap().unwrap().host, "secure");
    assert_eq!(env_proxy_with("example.com", false, env(&vars)).unwrap().unwrap().host, "plain");

    // Lowercase wins over uppercase.
    let vars = [("https_proxy", "http://lower:1"), ("HTTPS_PROXY", "http://upper:1")];
    assert_eq!(env_proxy_with("example.com", true, env(&vars)).unwrap().unwrap().host, "lower");

    // ALL_PROXY is the fallback for both schemes.
    let vars = [("all_proxy", "socks5://all:3"), ("HTTPS_PROXY", "  ")];
    let p = env_proxy_with("example.com", true, env(&vars)).unwrap().unwrap();
    assert_eq!((p.kind, p.host.as_str(), p.port), (ProxyKind::Socks5, "all", 3));
    assert_eq!(env_proxy_with("example.com", false, env(&vars)).unwrap().unwrap().host, "all");

    // Nothing set: direct.
    assert_eq!(env_proxy_with("example.com", true, env(&[])).unwrap(), None);

    // NO_PROXY.
    let vars = [("HTTPS_PROXY", "http://p:1"), ("NO_PROXY", "localhost,.internal.net, example.org:443")];
    assert_eq!(env_proxy_with("localhost", true, env(&vars)).unwrap(), None);
    assert_eq!(env_proxy_with("api.internal.net", true, env(&vars)).unwrap(), None);
    assert_eq!(env_proxy_with("example.org", true, env(&vars)).unwrap(), None);
    assert_eq!(env_proxy_with("www.example.org", true, env(&vars)).unwrap(), None);
    assert!(env_proxy_with("example.com", true, env(&vars)).unwrap().is_some());

    // Invalid proxy URL is reported.
    assert!(env_proxy_with("example.com", true, env(&[("HTTPS_PROXY", "gopher://x")])).is_err());
}

#[test]
fn no_proxy_rules() {
    assert!(no_proxy_matches("*", "anything"));
    assert!(no_proxy_matches("example.com", "example.com"));
    assert!(no_proxy_matches("example.com", "a.b.example.com"));
    assert!(!no_proxy_matches("example.com", "notexample.com"));
    assert!(no_proxy_matches("*.corp", "host.corp"));
    assert!(no_proxy_matches("127.0.0.1, ::1", "[::1]"));
    assert!(no_proxy_matches("[::1]:8080", "::1"));
    assert!(!no_proxy_matches("", "example.com"));
}
