//! Dynamic gRPC client: descriptors come from `.proto` files compiled at runtime (protox) or from
//! server reflection; messages are `prost_reflect::DynamicMessage`s converted from/to JSON.
//!
//! - [`call`] runs a unary or server-streaming call to completion.
//! - [`stream`] exposes any method kind as a [`SessionHandle`].

mod codec;
mod descriptors;
mod example;
mod reflection;

use std::sync::Arc;
use std::time::{Duration, Instant};

use ::http::uri::PathAndQuery;
use base64::Engine as _;
use prost_reflect::{DynamicMessage, MessageDescriptor, MethodDescriptor, SerializeOptions};
use tokio::sync::mpsc;
use tokio_stream::Stream;
use tokio_stream::wrappers::UnboundedReceiverStream;
use tonic::metadata::{KeyAndValueRef, MetadataKey, MetadataMap, MetadataValue};
use tonic::transport::{Channel, ClientTlsConfig, Endpoint};
use tonic::{Code, Status};

use self::codec::DynamicCodec;
use self::descriptors::request_path;
pub use self::descriptors::{GrpcSchema, MethodInfo, ServiceInfo};
use crate::error::{ErrorKind, ProtocolError, chain, classify};
use crate::session::{
    Direction, Message, Payload, SessionCommand, SessionEvent, SessionHandle, SessionSide, Waker, channel,
};

/// Default connect timeout when the target sets none.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Where and how to call.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GrpcTarget {
    /// `http://host:port` (plaintext) or `https://host:port` (TLS). `grpc://` / `grpcs://` and
    /// a bare `host:port` (plaintext) are accepted too.
    pub url: String,
    pub metadata: Vec<(String, String)>,
    /// Whole-call deadline for [`call`] (also sent as `grpc-timeout`); connect timeout for [`stream`].
    pub timeout: Option<Duration>,
}

/// Result of [`call`]. A non-OK gRPC status is a normal response, not an error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrpcResponse {
    pub status_code: i32,
    /// Canonical status name, e.g. `OK`, `NOT_FOUND`.
    pub status_name: String,
    pub status_message: String,
    pub headers: Vec<(String, String)>,
    pub trailers: Vec<(String, String)>,
    /// Pretty JSON, one entry per response message.
    pub messages: Vec<String>,
    pub elapsed: Duration,
}

impl GrpcSchema {
    /// Discover services via server reflection (v1, falling back to v1alpha). The reflection
    /// service itself is not listed.
    pub async fn from_reflection(url: &str, metadata: &[(String, String)]) -> Result<GrpcSchema, ProtocolError> {
        let channel = connect(url, None).await?;
        let pool = reflection::fetch_pool(channel, metadata).await?;
        Ok(GrpcSchema::from_pool(pool))
    }
}

/// Canonical upper-case name of a gRPC status code.
pub fn status_name(code: i32) -> &'static str {
    match code {
        0 => "OK",
        1 => "CANCELLED",
        2 => "UNKNOWN",
        3 => "INVALID_ARGUMENT",
        4 => "DEADLINE_EXCEEDED",
        5 => "NOT_FOUND",
        6 => "ALREADY_EXISTS",
        7 => "PERMISSION_DENIED",
        8 => "RESOURCE_EXHAUSTED",
        9 => "FAILED_PRECONDITION",
        10 => "ABORTED",
        11 => "OUT_OF_RANGE",
        12 => "UNIMPLEMENTED",
        13 => "INTERNAL",
        14 => "UNAVAILABLE",
        15 => "DATA_LOSS",
        16 => "UNAUTHENTICATED",
        _ => "UNKNOWN",
    }
}

/// Unary or server-streaming call collected to completion (for client-streaming methods use
/// [`stream`]; here they receive exactly one request message).
pub async fn call(
    target: &GrpcTarget,
    schema: &GrpcSchema,
    service: &str,
    method: &str,
    json: &str,
) -> Result<GrpcResponse, ProtocolError> {
    let desc = find_method(schema, service, method)?;
    let msg = parse_request(&desc.input(), json)?;
    let start = Instant::now();
    let fut = call_collect(target, &desc, msg, start);
    match target.timeout {
        Some(t) => tokio::time::timeout(t, fut)
            .await
            .map_err(|_| ProtocolError::new(ErrorKind::Timeout, format!("no response within {} ms", t.as_millis())))?,
        None => fut.await,
    }
}

async fn call_collect(
    target: &GrpcTarget,
    desc: &MethodDescriptor,
    msg: DynamicMessage,
    start: Instant,
) -> Result<GrpcResponse, ProtocolError> {
    let channel = connect(&target.url, target.timeout).await?;
    let mut grpc = tonic::client::Grpc::new(channel);
    grpc.ready().await.map_err(|e| transport_error(&e))?;
    let mut req = tonic::Request::new(tokio_stream::once(msg));
    apply_metadata(req.metadata_mut(), &target.metadata)?;
    if let Some(t) = target.timeout {
        req.set_timeout(t);
    }

    let mut headers = Vec::new();
    let mut trailers = Vec::new();
    let mut messages = Vec::new();
    let status = match grpc.streaming(req, path_of(desc)?, DynamicCodec::new(desc.output())).await {
        Ok(resp) => {
            headers = metadata_pairs(resp.metadata(), false);
            let mut stream = resp.into_inner();
            loop {
                match stream.message().await {
                    Ok(Some(m)) => messages.push(pretty_json(&m)),
                    Ok(None) => match stream.trailers().await {
                        Ok(t) => {
                            trailers = t.map(|t| metadata_pairs(&t, true)).unwrap_or_default();
                            break Status::ok("");
                        }
                        Err(s) => break s,
                    },
                    Err(s) => break s,
                }
            }
        }
        Err(s) => s,
    };
    if let Some(e) = transport_status(&status) {
        return Err(e);
    }
    if status.code() != Code::Ok {
        // Trailers-only responses carry everything in the status metadata.
        trailers = metadata_pairs(status.metadata(), true);
    }
    let code = status.code() as i32;
    Ok(GrpcResponse {
        status_code: code,
        status_name: status_name(code).to_string(),
        status_message: status.message().to_string(),
        headers,
        trailers,
        messages,
        elapsed: start.elapsed(),
    })
}

/// Any method kind as a session.
///
/// - `Send(OutMessage { payload: Text(json), .. })` sends a request message; for unary and
///   server-streaming methods the first `Send` starts the call.
/// - `End` half-closes the client stream; `Close` cancels the call.
/// - Responses arrive as `Message { In, label: Some(<output type short name>), Text(pretty json) }`,
///   response headers as a `System` message, the final status as a `System` message
///   (`Status: OK`) or an `Error` (non-OK), followed by `Closed`.
pub fn stream(
    rt: &tokio::runtime::Handle,
    target: GrpcTarget,
    schema: GrpcSchema,
    service: String,
    method: String,
    waker: Waker,
) -> SessionHandle {
    let (handle, side) = channel(waker);
    rt.spawn(run_session(side, target, schema, service, method));
    handle
}

async fn run_session(mut side: SessionSide, target: GrpcTarget, schema: GrpcSchema, service: String, method: String) {
    // Commands are read here while the call task emits events through a shared side.
    let mut commands = std::mem::replace(&mut side.commands, mpsc::unbounded_channel().1);
    let side = Arc::new(side);
    side.emit(SessionEvent::Connecting);

    let desc = match find_method(&schema, &service, &method) {
        Ok(d) => d,
        Err(e) => {
            side.error(e.to_string());
            side.closed("Method not found");
            return;
        }
    };
    let channel = match connect(&target.url, Some(target.timeout.unwrap_or(CONNECT_TIMEOUT))).await {
        Ok(c) => c,
        Err(e) => {
            side.error(e.to_string());
            side.closed(e.kind.label());
            return;
        }
    };
    side.emit(SessionEvent::Connected { info: format!("{} {}", target.url.trim(), request_path(&desc)) });

    let input = desc.input();
    let client_streaming = desc.is_client_streaming();
    let (done_tx, mut done_rx) = mpsc::unbounded_channel::<()>();
    let mut call: Option<tokio::task::JoinHandle<()>> = None;
    let mut req_tx: Option<mpsc::UnboundedSender<DynamicMessage>> = None;
    let start_call = |requests| {
        let task = run_call(side.clone(), channel.clone(), desc.clone(), requests, target.metadata.clone());
        let done = done_tx.clone();
        tokio::spawn(async move {
            task.await;
            let _ = done.send(());
        })
    };

    if client_streaming {
        let (tx, rx) = mpsc::unbounded_channel();
        req_tx = Some(tx);
        call = Some(start_call(RequestStream::Many(UnboundedReceiverStream::new(rx))));
    }

    loop {
        tokio::select! {
            cmd = commands.recv() => match cmd {
                None | Some(SessionCommand::Close) => {
                    if let Some(task) = call.take() {
                        task.abort();
                    }
                    side.closed("Closed by user");
                    return;
                }
                Some(SessionCommand::End) => {
                    if req_tx.take().is_some() {
                        side.system("Client stream ended");
                    }
                }
                Some(SessionCommand::Send(out)) => {
                    let text = out.payload.map(|p| p.display()).unwrap_or_default();
                    let msg = match parse_request(&input, &text) {
                        Ok(m) => m,
                        Err(e) => {
                            side.error(e.message);
                            continue;
                        }
                    };
                    let echo = Message::new(Direction::Out, Some(input.name().to_string()), Payload::Text(pretty_json(&msg)));
                    if client_streaming {
                        match &req_tx {
                            Some(tx) => {
                                side.message(echo);
                                let _ = tx.send(msg);
                            }
                            None => side.error("client stream already ended"),
                        }
                    } else if call.is_none() {
                        side.message(echo);
                        call = Some(start_call(RequestStream::One(tokio_stream::once(msg))));
                    } else {
                        side.error("this method takes a single request message; it was already sent");
                    }
                }
                Some(_) => {}
            },
            _ = done_rx.recv() => {
                side.closed("Call completed");
                return;
            }
        }
    }
}

/// Request body for a session call: one message or a client stream.
enum RequestStream {
    One(tokio_stream::Once<DynamicMessage>),
    Many(UnboundedReceiverStream<DynamicMessage>),
}

impl Stream for RequestStream {
    type Item = DynamicMessage;

    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        match self.get_mut() {
            RequestStream::One(s) => std::pin::Pin::new(s).poll_next(cx),
            RequestStream::Many(s) => std::pin::Pin::new(s).poll_next(cx),
        }
    }
}

async fn run_call(
    side: Arc<SessionSide>,
    channel: Channel,
    desc: MethodDescriptor,
    requests: RequestStream,
    metadata: Vec<(String, String)>,
) {
    let out_label = Some(desc.output().name().to_string());
    let mut grpc = tonic::client::Grpc::new(channel);
    if let Err(e) = grpc.ready().await {
        side.error(transport_error(&e).to_string());
        return;
    }
    let mut req = tonic::Request::new(requests);
    if let Err(e) = apply_metadata(req.metadata_mut(), &metadata) {
        side.error(e.to_string());
        return;
    }
    let path = match path_of(&desc) {
        Ok(p) => p,
        Err(e) => {
            side.error(e.to_string());
            return;
        }
    };
    let status = match grpc.streaming(req, path, DynamicCodec::new(desc.output())).await {
        Ok(resp) => {
            let headers = metadata_pairs(resp.metadata(), false);
            side.message(meta_message("Response headers", headers));
            let mut stream = resp.into_inner();
            loop {
                match stream.message().await {
                    Ok(Some(m)) => {
                        side.message(Message::new(Direction::In, out_label.clone(), Payload::Text(pretty_json(&m))))
                    }
                    Ok(None) => match stream.trailers().await {
                        Ok(t) => {
                            let trailers = t.map(|t| metadata_pairs(&t, true)).unwrap_or_default();
                            if !trailers.is_empty() {
                                side.message(meta_message("Response trailers", trailers));
                            }
                            break Status::ok("");
                        }
                        Err(s) => break s,
                    },
                    Err(s) => break s,
                }
            }
        }
        Err(s) => s,
    };
    if let Some(e) = transport_status(&status) {
        side.error(e.to_string());
    } else if status.code() == Code::Ok {
        side.system("Status: OK");
    } else {
        let code = status.code() as i32;
        let mut text = format!("Status: {}", status_name(code));
        if !status.message().is_empty() {
            text.push_str(&format!(" ({})", status.message()));
        }
        side.error(text);
    }
}

fn meta_message(title: &str, pairs: Vec<(String, String)>) -> Message {
    let mut text = title.to_string();
    for (k, v) in &pairs {
        text.push_str(&format!("\n{k}: {v}"));
    }
    let mut m = Message::new(Direction::System, None, Payload::Text(text));
    m.meta = pairs;
    m
}

// ---------------------------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------------------------

/// A failed gRPC exchange: either a transport problem or a status from the server.
pub(crate) enum Failure {
    Transport(ProtocolError),
    Status(Status),
}

impl Failure {
    pub(crate) fn from_status(s: Status) -> Self {
        match transport_status(&s) {
            Some(e) => Failure::Transport(e),
            None => Failure::Status(s),
        }
    }

    pub(crate) fn into_error(self, context: &str) -> ProtocolError {
        match self {
            Failure::Transport(e) => e,
            Failure::Status(s) => ProtocolError::new(
                ErrorKind::Protocol,
                format!("{context}: {} {}", status_name(s.code() as i32), s.message()).trim_end().to_string(),
            ),
        }
    }
}

fn find_method(schema: &GrpcSchema, service: &str, method: &str) -> Result<MethodDescriptor, ProtocolError> {
    schema.method_descriptor(service, method).ok_or_else(|| {
        ProtocolError::new(ErrorKind::Protocol, format!("method `{service}/{method}` not found in schema"))
    })
}

fn path_of(desc: &MethodDescriptor) -> Result<PathAndQuery, ProtocolError> {
    PathAndQuery::try_from(request_path(desc))
        .map_err(|e| ProtocolError::new(ErrorKind::Protocol, format!("invalid method path: {e}")))
}

/// Parse a JSON request (proto3 JSON mapping; field names or JSON names). Empty input means `{}`.
fn parse_request(desc: &MessageDescriptor, json: &str) -> Result<DynamicMessage, ProtocolError> {
    let text = if json.trim().is_empty() { "{}" } else { json };
    let invalid = |e: serde_json::Error| ProtocolError::new(ErrorKind::Protocol, format!("invalid request JSON: {e}"));
    let mut de = serde_json::Deserializer::from_str(text);
    let msg = DynamicMessage::deserialize(desc.clone(), &mut de).map_err(invalid)?;
    de.end().map_err(invalid)?;
    Ok(msg)
}

/// Pretty JSON with every field present (proto field names).
fn pretty_json(msg: &DynamicMessage) -> String {
    let opts = SerializeOptions::new().skip_default_fields(false).use_proto_field_name(true);
    let mut buf = Vec::new();
    let mut ser = serde_json::Serializer::pretty(&mut buf);
    match msg.serialize_with_options(&mut ser, &opts) {
        Ok(()) => String::from_utf8(buf).unwrap_or_default(),
        Err(e) => format!("<failed to render message as JSON: {e}>"),
    }
}

/// `(scheme://authority, tls)` from a user-entered URL.
fn normalize_url(url: &str) -> Result<(String, bool), ProtocolError> {
    let url = url.trim();
    let invalid = |m: String| ProtocolError::new(ErrorKind::InvalidUrl, m);
    if url.is_empty() {
        return Err(invalid("URL is empty".into()));
    }
    let (scheme, rest) = match url.split_once("://") {
        Some((s, r)) => (s.to_ascii_lowercase(), r),
        None => ("http".to_string(), url),
    };
    let tls = match scheme.as_str() {
        "https" | "grpcs" => true,
        "http" | "grpc" => false,
        other => return Err(invalid(format!("unsupported scheme `{other}` (use http:// or https://)"))),
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() {
        return Err(invalid(format!("missing host in `{url}`")));
    }
    Ok((format!("{}://{authority}", if tls { "https" } else { "http" }), tls))
}

pub(crate) async fn connect(url: &str, timeout: Option<Duration>) -> Result<Channel, ProtocolError> {
    let (url, tls) = normalize_url(url)?;
    let mut endpoint = Endpoint::from_shared(url.clone())
        .map_err(|e| ProtocolError::new(ErrorKind::InvalidUrl, format!("{url}: {}", chain(&e))))?
        .connect_timeout(timeout.unwrap_or(CONNECT_TIMEOUT))
        .tcp_nodelay(true);
    if tls {
        endpoint = endpoint
            .tls_config(ClientTlsConfig::new().with_native_roots().with_webpki_roots())
            .map_err(|e| ProtocolError::new(ErrorKind::Tls, chain(&e)))?;
    }
    endpoint.connect().await.map_err(|e| {
        let mut err = transport_error(&e);
        // With TLS on, anything past the TCP connect is a handshake failure (rustls messages such
        // as "received corrupt message" do not mention TLS).
        if tls && err.kind == ErrorKind::Connect && !err.message.contains("tcp connect") {
            err.kind = ErrorKind::Tls;
        }
        err
    })
}

pub(crate) fn transport_error(e: &(dyn std::error::Error + 'static)) -> ProtocolError {
    let message = chain(e);
    ProtocolError::new(classify(&message, ErrorKind::Connect), message)
}

/// Statuses synthesized by tonic from a local/transport failure carry a source error; statuses
/// sent by the server do not.
fn transport_status(status: &Status) -> Option<ProtocolError> {
    let source = std::error::Error::source(status)?;
    let message = format!("{}: {}", status.message(), chain(source));
    let kind = if status.code() == Code::DeadlineExceeded { ErrorKind::Timeout } else { ErrorKind::Connect };
    Some(ProtocolError::new(classify(&message, kind), message))
}

pub(crate) fn apply_metadata(map: &mut MetadataMap, metadata: &[(String, String)]) -> Result<(), ProtocolError> {
    let bad = |k: &str, e: &dyn std::fmt::Display| {
        ProtocolError::new(ErrorKind::Protocol, format!("invalid metadata `{k}`: {e}"))
    };
    for (key, value) in metadata {
        let key = key.trim().to_ascii_lowercase();
        if key.is_empty() {
            continue;
        }
        if key.ends_with("-bin") {
            let name = MetadataKey::from_bytes(key.as_bytes()).map_err(|e| bad(&key, &e))?;
            // Binary values are entered base64-encoded; fall back to the raw bytes.
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(value.trim())
                .unwrap_or_else(|_| value.as_bytes().to_vec());
            map.append_bin(name, MetadataValue::from_bytes(&bytes));
        } else {
            let name = MetadataKey::from_bytes(key.as_bytes()).map_err(|e| bad(&key, &e))?;
            let val = MetadataValue::try_from(value.as_str()).map_err(|e| bad(&key, &e))?;
            map.append(name, val);
        }
    }
    Ok(())
}

/// Metadata as display pairs; binary values are shown base64-encoded. `skip_status` drops the
/// `grpc-status` / `grpc-message` entries already reported as the status.
fn metadata_pairs(map: &MetadataMap, skip_status: bool) -> Vec<(String, String)> {
    map.iter()
        .map(|kv| match kv {
            KeyAndValueRef::Ascii(k, v) => {
                (k.as_str().to_string(), String::from_utf8_lossy(v.as_encoded_bytes()).into_owned())
            }
            KeyAndValueRef::Binary(k, v) => {
                (k.as_str().to_string(), String::from_utf8_lossy(v.as_encoded_bytes()).into_owned())
            }
        })
        .filter(|(k, _)| !(skip_status && (k == "grpc-status" || k == "grpc-message")))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        assert_eq!(normalize_url("localhost:50051").unwrap(), ("http://localhost:50051".into(), false));
        assert_eq!(normalize_url("grpcs://api.example.com/x").unwrap(), ("https://api.example.com".into(), true));
        assert_eq!(normalize_url(" https://h:443 ").unwrap(), ("https://h:443".into(), true));
        assert_eq!(normalize_url("ftp://h").unwrap_err().kind, ErrorKind::InvalidUrl);
        assert_eq!(normalize_url("").unwrap_err().kind, ErrorKind::InvalidUrl);
    }

    #[test]
    fn status_names() {
        assert_eq!(status_name(0), "OK");
        assert_eq!(status_name(5), "NOT_FOUND");
        assert_eq!(status_name(12), "UNIMPLEMENTED");
    }

    #[test]
    fn metadata_round_trip() {
        let mut map = MetadataMap::new();
        apply_metadata(
            &mut map,
            &[("Authorization".into(), "Bearer x".into()), ("trace-bin".into(), "AQI=".into()), ("".into(), "".into())],
        )
        .unwrap();
        let pairs = metadata_pairs(&map, false);
        assert!(pairs.contains(&("authorization".into(), "Bearer x".into())));
        assert!(pairs.iter().any(|(k, v)| k == "trace-bin" && v.starts_with("AQI")));
        assert!(apply_metadata(&mut map, &[("bad key".into(), "v".into())]).is_err());
    }
}
