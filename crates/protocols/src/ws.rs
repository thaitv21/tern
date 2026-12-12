//! WebSocket sessions on top of tokio-tungstenite (rustls).

use crate::error::chain;
use crate::session::{Direction, Message, Payload, SessionCommand, SessionHandle, SessionSide, Waker, channel};
use futures_util::{SinkExt, StreamExt};
use postman_core::settings::ProxySettings;
use rustls::ClientConfig;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use rustls_platform_verifier::BuilderVerifierExt;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::http::header::HeaderName;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::{Connector, MaybeTlsStream, WebSocketStream};

#[derive(Debug, Clone, PartialEq, Default)]
pub struct WsConfig {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub subprotocols: Vec<String>,
    pub verify_tls: bool,
    /// Proxy settings: custom HTTP/SOCKS5 proxies and system (environment) proxies are tunnelled.
    pub proxy: ProxySettings,
}

pub(crate) type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// How long to wait for the peer's close frame after we sent ours.
const CLOSE_GRACE: Duration = Duration::from_secs(2);

/// Open a WebSocket session. Events are delivered through the returned handle.
pub fn connect(rt: &tokio::runtime::Handle, cfg: WsConfig, waker: Waker) -> SessionHandle {
    let (handle, side) = channel(waker);
    rt.spawn(run(cfg, side));
    handle
}

async fn run(cfg: WsConfig, mut side: SessionSide) {
    let reason = session(&cfg, &mut side).await;
    side.closed(reason);
}

async fn session(cfg: &WsConfig, side: &mut SessionSide) -> String {
    side.emit(crate::session::SessionEvent::Connecting);
    let opened = tokio::select! {
        r = open(&cfg.url, &cfg.headers, &cfg.subprotocols, cfg.verify_tls, &cfg.proxy) => r,
        _ = wait_close(side) => return "cancelled".into(),
    };
    let (mut ws, info) = match opened {
        Ok(v) => v,
        Err(e) => {
            side.error(e);
            return "connection failed".into();
        }
    };
    side.emit(crate::session::SessionEvent::Connected { info });

    loop {
        tokio::select! {
            cmd = side.commands.recv() => match cmd {
                Some(SessionCommand::Send(out)) => {
                    let payload = out.payload.unwrap_or(Payload::Text(String::new()));
                    let frame = match &payload {
                        Payload::Text(t) => WsMessage::text(t.clone()),
                        Payload::Binary(b) => WsMessage::binary(b.clone()),
                    };
                    if let Err(e) = ws.send(frame).await {
                        side.error(format!("send failed: {}", chain(&e)));
                        return "connection lost".into();
                    }
                    side.message(Message::new(Direction::Out, None, payload));
                }
                Some(SessionCommand::Subscribe { .. }) | Some(SessionCommand::Unsubscribe { .. }) => {
                    side.error("WebSocket does not support subscriptions");
                }
                Some(SessionCommand::Close) | Some(SessionCommand::End) | None => {
                    close_gracefully(&mut ws, side).await;
                    return "closed by client".into();
                }
            },
            frame = ws.next() => match frame {
                None => return "connection closed".into(),
                Some(Err(e)) => {
                    side.error(format!("receive failed: {}", chain(&e)));
                    return "connection lost".into();
                }
                Some(Ok(msg)) => {
                    if let Some(reason) = handle_incoming(msg, side) {
                        return reason;
                    }
                }
            },
        }
    }
}

/// Emit one incoming frame; returns a close reason when the peer closed the connection.
fn handle_incoming(msg: WsMessage, side: &SessionSide) -> Option<String> {
    match msg {
        WsMessage::Text(t) => side.message(Message::new(Direction::In, None, Payload::Text(t.as_str().to_string()))),
        WsMessage::Binary(b) => side.message(Message::new(Direction::In, None, Payload::Binary(b.to_vec()))),
        WsMessage::Ping(p) => side.system(format!("Ping received ({} bytes), pong sent", p.len())),
        WsMessage::Pong(p) => side.system(format!("Pong received ({} bytes)", p.len())),
        WsMessage::Close(frame) => {
            let desc = describe_close(frame.as_ref());
            side.system(format!("Close frame received: {desc}"));
            return Some(format!("closed by server: {desc}"));
        }
        WsMessage::Frame(_) => {}
    }
    None
}

fn describe_close(frame: Option<&CloseFrame>) -> String {
    match frame {
        Some(f) if f.reason.is_empty() => format!("{}", u16::from(f.code)),
        Some(f) => format!("{} {}", u16::from(f.code), f.reason.as_str()),
        None => "no status".into(),
    }
}

/// Send a close frame and wait briefly for the peer's reply.
async fn close_gracefully(ws: &mut WsStream, side: &SessionSide) {
    let frame = CloseFrame { code: CloseCode::Normal, reason: "".into() };
    if ws.send(WsMessage::Close(Some(frame))).await.is_err() {
        return;
    }
    let _ = tokio::time::timeout(CLOSE_GRACE, async {
        while let Some(Ok(msg)) = ws.next().await {
            if let WsMessage::Close(frame) = msg {
                side.system(format!("Close frame received: {}", describe_close(frame.as_ref())));
                break;
            }
        }
    })
    .await;
}

/// Resolves when the UI asks to close (or drops the handle) before the connection is up.
/// Other commands received meanwhile are rejected.
pub(crate) async fn wait_close(side: &mut SessionSide) {
    loop {
        match side.commands.recv().await {
            Some(SessionCommand::Close) | Some(SessionCommand::End) | None => return,
            Some(_) => side.error("not connected yet"),
        }
    }
}

/// Open a WebSocket connection with custom headers and subprotocols, tunnelling through the
/// configured proxy when one applies.
/// Returns the stream and a human readable description of the handshake.
pub(crate) async fn open(
    url: &str,
    headers: &[(String, String)],
    subprotocols: &[String],
    verify_tls: bool,
    proxy: &ProxySettings,
) -> Result<(WsStream, String), String> {
    let (ws, info, _) = open_with_proxy(url, headers, subprotocols, verify_tls, proxy).await?;
    Ok((ws, info))
}

/// Like [`open`], also returning the proxy address (`host:port`) when the connection is tunnelled.
pub(crate) async fn open_with_proxy(
    url: &str,
    headers: &[(String, String)],
    subprotocols: &[String],
    verify_tls: bool,
    proxy: &ProxySettings,
) -> Result<(WsStream, String, Option<String>), String> {
    let mut request = url.trim().into_client_request().map_err(|e| format!("invalid WebSocket URL: {e}"))?;
    for (k, v) in headers {
        let name = HeaderName::from_bytes(k.trim().as_bytes()).map_err(|_| format!("invalid header name `{k}`"))?;
        let value = HeaderValue::from_str(v).map_err(|_| format!("invalid value for header `{k}`"))?;
        request.headers_mut().append(name, value);
    }
    let protocols: Vec<&str> = subprotocols.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
    if !protocols.is_empty() {
        let value =
            HeaderValue::from_str(&protocols.join(", ")).map_err(|_| "invalid subprotocol value".to_string())?;
        request.headers_mut().insert("Sec-WebSocket-Protocol", value);
    }
    let secure = match request.uri().scheme_str() {
        Some("wss") => true,
        Some("ws") => false,
        other => return Err(format!("invalid WebSocket URL: unsupported scheme `{}`", other.unwrap_or(""))),
    };
    let host = request.uri().host().ok_or("invalid WebSocket URL: missing host")?.to_string();
    let port = request.uri().port_u16().unwrap_or(if secure { 443 } else { 80 });
    let connector = if secure { Connector::Rustls(rustls_config(verify_tls)?) } else { Connector::Plain };

    let tunnel = crate::proxy::connect(&host, port, secure, proxy).await.map_err(|e| e.to_string())?;
    let (ws, resp) = tokio_tungstenite::client_async_tls_with_config(request, tunnel.stream, None, Some(connector))
        .await
        .map_err(|e| format!("WebSocket handshake failed: {}", chain(&e)))?;
    let mut info = format!("HTTP {}", resp.status());
    if let Some(p) = resp.headers().get("sec-websocket-protocol").and_then(|v| v.to_str().ok()) {
        info.push_str(&format!(", subprotocol: {p}"));
    }
    if let Some(via) = &tunnel.via {
        info.push_str(&format!(", via proxy {via}"));
    }
    Ok((ws, info, tunnel.via))
}

/// rustls client configuration shared by the realtime protocols. Uses the platform verifier,
/// or accepts any certificate when `verify_tls` is false.
pub(crate) fn rustls_config(verify_tls: bool) -> Result<Arc<ClientConfig>, String> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS setup failed: {e}"))?;
    let config = if verify_tls {
        builder.with_platform_verifier().map_err(|e| format!("TLS setup failed: {e}"))?.with_no_client_auth()
    } else {
        builder.dangerous().with_custom_certificate_verifier(Arc::new(NoVerify(provider))).with_no_client_auth()
    };
    Ok(Arc::new(config))
}

/// Accepts every server certificate (TLS verification disabled by the user).
#[derive(Debug)]
struct NoVerify(Arc<CryptoProvider>);

impl ServerCertVerifier for NoVerify {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}
