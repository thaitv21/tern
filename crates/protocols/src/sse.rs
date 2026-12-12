//! Server-Sent Events (receive-only session over a streaming HTTP response).

use crate::error::ProtocolError;
use crate::http::{HttpClient, build_request};
use crate::session::{
    Direction, Message, Payload, SessionCommand, SessionEvent, SessionHandle, SessionSide, Waker, channel,
};
use futures_util::StreamExt;
use postman_core::resolve::ResolvedHttpRequest;
use std::time::Duration;

/// Maximum number of body bytes quoted in the error for a non-2xx response.
const BODY_EXCERPT: usize = 500;

/// Per-request timeout override: the client-wide timeout would otherwise abort the stream.
const STREAM_TIMEOUT: Duration = Duration::from_secs(60 * 60 * 24 * 365);

/// One dispatched event.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SseEvent {
    /// Event type; `message` when the stream did not set one.
    pub event: String,
    /// Data lines joined with `\n`.
    pub data: String,
    /// `id` field seen in this event block, if any.
    pub id: Option<String>,
    /// `retry` field seen in this event block, if any.
    pub retry: Option<u64>,
}

/// Incremental `text/event-stream` parser (WHATWG HTML, "Parsing an event stream").
#[derive(Debug, Default)]
pub struct SseParser {
    line: String,
    data: String,
    event: String,
    id: Option<String>,
    retry: Option<u64>,
    /// Last chunk ended with `\r`; a leading `\n` in the next chunk belongs to the same line break.
    pending_cr: bool,
    started: bool,
}

impl SseParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed a chunk of decoded text; returns the events completed by it.
    pub fn push(&mut self, chunk: &str) -> Vec<SseEvent> {
        let mut out = Vec::new();
        for c in chunk.chars() {
            if !self.started {
                self.started = true;
                if c == '\u{feff}' {
                    continue;
                }
            }
            if self.pending_cr {
                self.pending_cr = false;
                if c == '\n' {
                    continue;
                }
            }
            match c {
                '\r' => {
                    self.pending_cr = true;
                    self.end_line(&mut out);
                }
                '\n' => self.end_line(&mut out),
                _ => self.line.push(c),
            }
        }
        out
    }

    fn end_line(&mut self, out: &mut Vec<SseEvent>) {
        let line = std::mem::take(&mut self.line);
        if line.is_empty() {
            self.dispatch(out);
            return;
        }
        if line.starts_with(':') {
            return;
        }
        let (field, value) = match line.split_once(':') {
            Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
            None => (line.as_str(), ""),
        };
        match field {
            "event" => self.event = value.to_string(),
            "data" => {
                self.data.push_str(value);
                self.data.push('\n');
            }
            "id" => {
                if !value.contains('\0') {
                    self.id = Some(value.to_string());
                }
            }
            "retry" if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) => {
                self.retry = value.parse().ok();
            }
            _ => {}
        }
    }

    fn dispatch(&mut self, out: &mut Vec<SseEvent>) {
        let mut data = std::mem::take(&mut self.data);
        let event = std::mem::take(&mut self.event);
        let id = self.id.take();
        let retry = self.retry.take();
        if data.is_empty() {
            return;
        }
        if data.ends_with('\n') {
            data.pop();
        }
        let event = if event.is_empty() { "message".to_string() } else { event };
        out.push(SseEvent { event, data, id, retry });
    }
}

/// Incremental UTF-8 decoder that keeps incomplete multi-byte sequences between chunks.
#[derive(Default)]
struct Utf8Decoder {
    rest: Vec<u8>,
}

impl Utf8Decoder {
    fn decode(&mut self, chunk: &[u8]) -> String {
        self.rest.extend_from_slice(chunk);
        let buf = std::mem::take(&mut self.rest);
        match std::str::from_utf8(&buf) {
            Ok(s) => s.to_string(),
            Err(e) if e.error_len().is_none() => {
                let valid = e.valid_up_to();
                self.rest = buf[valid..].to_vec();
                String::from_utf8_lossy(&buf[..valid]).into_owned()
            }
            Err(_) => String::from_utf8_lossy(&buf).into_owned(),
        }
    }
}

/// Open an SSE stream. The session is receive-only.
pub fn connect(
    rt: &tokio::runtime::Handle,
    client: HttpClient,
    req: ResolvedHttpRequest,
    waker: Waker,
) -> SessionHandle {
    let (handle, side) = channel(waker);
    rt.spawn(run(client, req, side));
    handle
}

async fn run(client: HttpClient, req: ResolvedHttpRequest, mut side: SessionSide) {
    let reason = session(client, req, &mut side).await;
    side.closed(reason);
}

async fn send(client: &HttpClient, req: &ResolvedHttpRequest) -> Result<reqwest::Response, ProtocolError> {
    let rb = build_request(client, req).await?.timeout(STREAM_TIMEOUT);
    let fut = rb.send();
    match client.timeout {
        Some(t) => match tokio::time::timeout(t, fut).await {
            Ok(r) => Ok(r?),
            Err(_) => Err(ProtocolError::new(crate::error::ErrorKind::Timeout, "no response from server")),
        },
        None => Ok(fut.await?),
    }
}

async fn session(client: HttpClient, mut req: ResolvedHttpRequest, side: &mut SessionSide) -> String {
    side.emit(SessionEvent::Connecting);
    if !req.has_header("accept") {
        req.set_header("Accept", "text/event-stream");
    }
    let resp = tokio::select! {
        r = send(&client, &req) => r,
        _ = crate::ws::wait_close(side) => return "cancelled".into(),
    };
    let resp = match resp {
        Ok(r) => r,
        Err(e) => {
            side.error(e.to_string());
            return "connection failed".into();
        }
    };
    let status = resp.status();
    if !status.is_success() {
        let body = tokio::time::timeout(Duration::from_secs(5), resp.bytes()).await;
        let text = match body {
            Ok(Ok(b)) => String::from_utf8_lossy(&b[..b.len().min(BODY_EXCERPT)]).into_owned(),
            _ => String::new(),
        };
        let msg =
            if text.trim().is_empty() { format!("HTTP {status}") } else { format!("HTTP {status}: {}", text.trim()) };
        side.error(msg);
        return format!("HTTP {}", status.as_u16());
    }
    let content_type =
        resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("no content type").to_string();
    side.emit(SessionEvent::Connected { info: format!("HTTP {status}, {content_type}") });

    let mut stream = resp.bytes_stream();
    let mut decoder = Utf8Decoder::default();
    let mut parser = SseParser::new();
    loop {
        tokio::select! {
            cmd = side.commands.recv() => match cmd {
                Some(SessionCommand::Close) | Some(SessionCommand::End) | None => return "closed by client".into(),
                Some(_) => side.error("SSE is receive-only"),
            },
            chunk = stream.next() => match chunk {
                None => return "stream ended".into(),
                Some(Err(e)) => {
                    side.error(ProtocolError::from(e).to_string());
                    return "connection lost".into();
                }
                Some(Ok(bytes)) => {
                    for ev in parser.push(&decoder.decode(&bytes)) {
                        let mut m = Message::new(Direction::In, Some(ev.event), Payload::Text(ev.data));
                        if let Some(id) = ev.id {
                            m = m.with_meta("id", id);
                        }
                        if let Some(retry) = ev.retry {
                            m = m.with_meta("retry", retry.to_string());
                        }
                        side.message(m);
                    }
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_split_across_chunks() {
        let mut d = Utf8Decoder::default();
        let bytes = "héllo".as_bytes();
        let a = d.decode(&bytes[..2]);
        let b = d.decode(&bytes[2..]);
        assert_eq!(format!("{a}{b}"), "héllo");
    }
}
