use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    InvalidUrl,
    Dns,
    Connect,
    Tls,
    Timeout,
    Protocol,
    Io,
    Cancelled,
    Other,
}

impl ErrorKind {
    pub fn label(self) -> &'static str {
        match self {
            ErrorKind::InvalidUrl => "Invalid URL",
            ErrorKind::Dns => "DNS lookup failed",
            ErrorKind::Connect => "Connection failed",
            ErrorKind::Tls => "TLS error",
            ErrorKind::Timeout => "Timed out",
            ErrorKind::Protocol => "Protocol error",
            ErrorKind::Io => "I/O error",
            ErrorKind::Cancelled => "Cancelled",
            ErrorKind::Other => "Error",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtocolError {
    pub kind: ErrorKind,
    pub message: String,
}

impl ProtocolError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self { kind, message: message.into() }
    }
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind.label(), self.message)
    }
}

impl std::error::Error for ProtocolError {}

/// Full `source()` chain of an error, joined with ": ".
pub fn chain(err: &(dyn std::error::Error + 'static)) -> String {
    let mut parts = vec![err.to_string()];
    let mut cur = err.source();
    while let Some(e) = cur {
        let s = e.to_string();
        if !parts.iter().any(|p| p.contains(&s)) {
            parts.push(s);
        }
        cur = e.source();
    }
    parts.join(": ")
}

/// Classify a message produced by lower layers.
pub fn classify(message: &str, fallback: ErrorKind) -> ErrorKind {
    let m = message.to_lowercase();
    if m.contains("dns") || m.contains("failed to lookup address") || m.contains("nodename nor servname") {
        ErrorKind::Dns
    } else if m.contains("certificate") || m.contains("tls") || m.contains("handshake") || m.contains("ssl") {
        ErrorKind::Tls
    } else if m.contains("timed out") || m.contains("timeout") || m.contains("deadline") {
        ErrorKind::Timeout
    } else if m.contains("connection refused") || m.contains("connect") {
        ErrorKind::Connect
    } else {
        fallback
    }
}

impl From<reqwest::Error> for ProtocolError {
    fn from(e: reqwest::Error) -> Self {
        let message = chain(&e);
        let kind = if e.is_timeout() {
            ErrorKind::Timeout
        } else if e.is_builder() {
            ErrorKind::InvalidUrl
        } else if e.is_connect() {
            classify(&message, ErrorKind::Connect)
        } else if e.is_redirect() || e.is_decode() || e.is_body() {
            ErrorKind::Protocol
        } else {
            classify(&message, ErrorKind::Other)
        };
        ProtocolError { kind, message }
    }
}

impl From<std::io::Error> for ProtocolError {
    fn from(e: std::io::Error) -> Self {
        let kind = match e.kind() {
            std::io::ErrorKind::TimedOut => ErrorKind::Timeout,
            std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::ConnectionReset => ErrorKind::Connect,
            _ => ErrorKind::Io,
        };
        ProtocolError { kind, message: chain(&e) }
    }
}
