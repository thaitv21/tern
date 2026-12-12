//! Common shape for long-lived message sessions (WebSocket, SSE, Socket.IO, MQTT, TCP/UDP,
//! gRPC streaming). The UI owns a [`SessionHandle`]; the protocol task owns a [`SessionSide`].

use std::sync::Arc;
use std::time::SystemTime;
use tokio::sync::mpsc;

/// Called after every emitted event so the UI can repaint.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

pub fn noop_waker() -> Waker {
    Arc::new(|| {})
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    In,
    Out,
    System,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Payload {
    Text(String),
    Binary(Vec<u8>),
}

impl Payload {
    pub fn len(&self) -> usize {
        match self {
            Payload::Text(t) => t.len(),
            Payload::Binary(b) => b.len(),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Text as-is; binary as UTF-8 when valid, otherwise hex.
    pub fn display(&self) -> String {
        match self {
            Payload::Text(t) => t.clone(),
            Payload::Binary(b) => match std::str::from_utf8(b) {
                Ok(s) if !s.chars().any(|c| c.is_control() && !"\r\n\t".contains(c)) => s.to_string(),
                _ => to_hex(b),
            },
        }
    }
    pub fn as_bytes(&self) -> &[u8] {
        match self {
            Payload::Text(t) => t.as_bytes(),
            Payload::Binary(b) => b,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub direction: Direction,
    pub at: SystemTime,
    /// Event name, MQTT topic, gRPC message type, ... (protocol specific).
    pub label: Option<String>,
    pub payload: Payload,
    pub meta: Vec<(String, String)>,
}

impl Message {
    pub fn new(direction: Direction, label: Option<String>, payload: Payload) -> Self {
        Self { direction, at: SystemTime::now(), label, payload, meta: vec![] }
    }
    pub fn with_meta(mut self, k: impl Into<String>, v: impl Into<String>) -> Self {
        self.meta.push((k.into(), v.into()));
        self
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct OutMessage {
    /// Event name (Socket.IO) or topic (MQTT). Ignored by protocols without labels.
    pub label: Option<String>,
    pub payload: Option<Payload>,
    pub qos: u8,
    pub retain: bool,
    /// Socket.IO: request an acknowledgement.
    pub ack: bool,
}

impl OutMessage {
    pub fn text(s: impl Into<String>) -> Self {
        Self { payload: Some(Payload::Text(s.into())), ..Default::default() }
    }
    pub fn binary(b: Vec<u8>) -> Self {
        Self { payload: Some(Payload::Binary(b)), ..Default::default() }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum SessionCommand {
    Send(OutMessage),
    Subscribe {
        topic: String,
        qos: u8,
    },
    Unsubscribe {
        topic: String,
    },
    /// Half-close the client side (gRPC client streaming); others treat it like `Close`.
    End,
    Close,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SessionEvent {
    Connecting,
    Connected { info: String },
    Message(Message),
    Error(String),
    Closed { reason: String },
}

/// UI side of a session.
pub struct SessionHandle {
    cmd: mpsc::UnboundedSender<SessionCommand>,
    events: mpsc::UnboundedReceiver<SessionEvent>,
}

impl SessionHandle {
    /// Returns false if the session task has ended.
    pub fn send(&self, cmd: SessionCommand) -> bool {
        self.cmd.send(cmd).is_ok()
    }
    pub fn close(&self) {
        let _ = self.cmd.send(SessionCommand::Close);
    }
    /// Drain all pending events without blocking.
    pub fn poll(&mut self) -> Vec<SessionEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = self.events.try_recv() {
            out.push(ev);
        }
        out
    }
    /// Await the next event (tests / runner).
    pub async fn next(&mut self) -> Option<SessionEvent> {
        self.events.recv().await
    }
}

impl Drop for SessionHandle {
    fn drop(&mut self) {
        let _ = self.cmd.send(SessionCommand::Close);
    }
}

/// Protocol-task side of a session.
pub struct SessionSide {
    pub commands: mpsc::UnboundedReceiver<SessionCommand>,
    events: mpsc::UnboundedSender<SessionEvent>,
    waker: Waker,
}

impl SessionSide {
    pub fn emit(&self, ev: SessionEvent) {
        let _ = self.events.send(ev);
        (self.waker)();
    }
    pub fn message(&self, m: Message) {
        self.emit(SessionEvent::Message(m));
    }
    pub fn system(&self, text: impl Into<String>) {
        self.message(Message::new(Direction::System, None, Payload::Text(text.into())));
    }
    pub fn error(&self, text: impl Into<String>) {
        self.emit(SessionEvent::Error(text.into()));
    }
    pub fn closed(&self, reason: impl Into<String>) {
        self.emit(SessionEvent::Closed { reason: reason.into() });
    }
    /// True when the UI dropped its handle.
    pub fn is_abandoned(&self) -> bool {
        self.events.is_closed()
    }
}

pub fn channel(waker: Waker) -> (SessionHandle, SessionSide) {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    (SessionHandle { cmd: cmd_tx, events: ev_rx }, SessionSide { commands: cmd_rx, events: ev_tx, waker })
}

pub fn to_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(" ")
}

/// Parse hex like `de ad be ef`, `0xDEADBEEF`, `de:ad`.
pub fn parse_hex(s: &str) -> Result<Vec<u8>, String> {
    let cleaned: String = s
        .split(|c: char| c.is_whitespace() || c == ':' || c == ',')
        .map(|p| p.trim_start_matches("0x").trim_start_matches("0X"))
        .collect();
    if !cleaned.len().is_multiple_of(2) {
        return Err("hex input must have an even number of digits".into());
    }
    (0..cleaned.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(&cleaned[i..i + 2], 16).map_err(|_| format!("invalid hex `{}`", &cleaned[i..i + 2]))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex() {
        assert_eq!(parse_hex("de ad 0xBE:ef").unwrap(), vec![0xde, 0xad, 0xbe, 0xef]);
        assert!(parse_hex("abc").is_err());
        assert_eq!(to_hex(&[1, 255]), "01 ff");
        assert_eq!(Payload::Binary(vec![0, 1]).display(), "00 01");
        assert_eq!(Payload::Binary(b"hi".to_vec()).display(), "hi");
    }

    #[tokio::test]
    async fn channel_round_trip() {
        let (mut handle, mut side) = channel(noop_waker());
        side.system("hello");
        assert!(handle.send(SessionCommand::Close));
        assert_eq!(side.commands.recv().await, Some(SessionCommand::Close));
        assert!(matches!(handle.poll().as_slice(), [SessionEvent::Message(_)]));
    }
}
