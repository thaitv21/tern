//! TCP connections through HTTP CONNECT and SOCKS5 proxies.
//!
//! HTTP, GraphQL and SSE use reqwest's built-in proxy support; the realtime protocols built
//! on raw sockets (WebSocket, Socket.IO) open their TCP stream here and then run TLS and the
//! WebSocket handshake over it.

use crate::error::{ErrorKind, ProtocolError, chain, classify};
use base64::Engine as _;
use postman_core::settings::{ProxyKind, ProxyMode, ProxySettings};
use std::net::IpAddr;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// Upper bound for opening the TCP connection plus the proxy handshake.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Largest proxy response head accepted for HTTP CONNECT.
const MAX_HEAD: usize = 16 * 1024;

/// A concrete proxy server to tunnel through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyEndpoint {
    /// `Http`/`Https` tunnel with HTTP CONNECT (plain TCP to the proxy), `Socks5` with SOCKS5.
    pub kind: ProxyKind,
    pub host: String,
    pub port: u16,
    /// Username and password, when the proxy needs authentication.
    pub credentials: Option<(String, String)>,
}

impl ProxyEndpoint {
    /// `host:port` of the proxy (IPv6 hosts in brackets), for display.
    pub fn address(&self) -> String {
        host_port(&self.host, self.port)
    }

    fn from_settings(p: &ProxySettings) -> Self {
        Self {
            kind: p.kind,
            host: p.host.trim().to_string(),
            port: p.port,
            credentials: p.auth.then(|| (p.username.clone(), p.password.clone())),
        }
    }
}

/// An established TCP connection to the target, possibly tunnelled.
#[derive(Debug)]
pub struct Tunnel {
    pub stream: TcpStream,
    /// The proxy used (`host:port`), or `None` for a direct connection.
    pub via: Option<String>,
}

/// Open a TCP connection to `host:port`, tunnelling through the configured proxy when one
/// applies. In system mode the HTTPS proxy environment variables are used; call
/// [`connect`] to pick the variables for a plain-text target.
pub async fn connect_tcp(host: &str, port: u16, proxy: &ProxySettings) -> Result<TcpStream, ProtocolError> {
    connect(host, port, true, proxy).await.map(|t| t.stream)
}

/// Open a TCP connection to `host:port` (`secure` = the target speaks TLS, e.g. `wss`),
/// tunnelling through the proxy selected by `proxy`.
pub async fn connect(host: &str, port: u16, secure: bool, proxy: &ProxySettings) -> Result<Tunnel, ProtocolError> {
    let host = strip_brackets(host.trim());
    if host.is_empty() {
        return Err(ProtocolError::new(ErrorKind::InvalidUrl, "missing host"));
    }
    match select_endpoint(host, secure, proxy)? {
        None => {
            let stream = with_timeout(direct(host, port), &host_port(host, port)).await?;
            Ok(Tunnel { stream, via: None })
        }
        Some(ep) => {
            let stream = with_timeout(tunnel(&ep, host, port), &ep.address()).await?;
            Ok(Tunnel { stream, via: Some(ep.address()) })
        }
    }
}

/// The proxy to use for `host`, or `None` for a direct connection.
pub fn select_endpoint(
    host: &str,
    secure: bool,
    proxy: &ProxySettings,
) -> Result<Option<ProxyEndpoint>, ProtocolError> {
    match proxy.mode {
        ProxyMode::None => Ok(None),
        ProxyMode::Custom => Ok(proxy.for_host(host).map(ProxyEndpoint::from_settings)),
        // The settings bypass list (localhost by default) applies on top of NO_PROXY.
        ProxyMode::System if proxy.bypasses(host) => Ok(None),
        ProxyMode::System => env_proxy_with(host, secure, |k| std::env::var(k).ok())
            .map_err(|e| ProtocolError::new(ErrorKind::InvalidUrl, e)),
    }
}

/// Proxy from environment variables, read through `get`:
/// `https_proxy`/`HTTPS_PROXY` (secure targets) or `http_proxy`/`HTTP_PROXY` (plain targets),
/// then `all_proxy`/`ALL_PROXY`; `no_proxy`/`NO_PROXY` lists hosts that connect directly.
pub fn env_proxy_with(
    host: &str,
    secure: bool,
    get: impl Fn(&str) -> Option<String>,
) -> Result<Option<ProxyEndpoint>, String> {
    let var =
        |names: &[&str]| names.iter().filter_map(|n| get(n)).map(|v| v.trim().to_string()).find(|v| !v.is_empty());
    let primary: &[&str] = if secure { &["https_proxy", "HTTPS_PROXY"] } else { &["http_proxy", "HTTP_PROXY"] };
    let Some(url) = var(primary).or_else(|| var(&["all_proxy", "ALL_PROXY"])) else { return Ok(None) };
    if let Some(no_proxy) = var(&["no_proxy", "NO_PROXY"])
        && no_proxy_matches(&no_proxy, host)
    {
        return Ok(None);
    }
    parse_proxy_url(&url).map(Some)
}

/// Whether `host` matches a `NO_PROXY` list (`*`, exact hosts, or domain suffixes such as
/// `example.com` / `.example.com` which also match subdomains). Ports in entries are ignored.
pub fn no_proxy_matches(list: &str, host: &str) -> bool {
    let host = strip_brackets(host.trim()).trim_end_matches('.').to_lowercase();
    list.split([',', ' ', ';']).map(str::trim).filter(|s| !s.is_empty()).any(|rule| {
        if rule == "*" {
            return true;
        }
        let rule =
            strip_port(rule).trim_start_matches('*').trim_start_matches('.').trim_end_matches('.').to_lowercase();
        !rule.is_empty() && (host == rule || host.ends_with(&format!(".{rule}")))
    })
}

/// Parse a proxy URL like `http://user:pass@proxy:3128`, `socks5h://proxy:1080` or
/// `proxy:8080` (scheme defaults to `http`).
pub fn parse_proxy_url(raw: &str) -> Result<ProxyEndpoint, String> {
    let raw = raw.trim();
    let full = if raw.contains("://") { raw.to_string() } else { format!("http://{raw}") };
    let url = url::Url::parse(&full).map_err(|e| format!("invalid proxy URL `{raw}`: {e}"))?;
    let (kind, default_port) = match url.scheme() {
        "http" => (ProxyKind::Http, 80),
        "https" => (ProxyKind::Https, 443),
        "socks5" | "socks5h" | "socks" => (ProxyKind::Socks5, 1080),
        other => return Err(format!("unsupported proxy scheme `{other}` (use http, https, socks5 or socks5h)")),
    };
    let host = match url.host() {
        Some(url::Host::Domain(d)) => d.to_string(),
        Some(url::Host::Ipv4(ip)) => ip.to_string(),
        Some(url::Host::Ipv6(ip)) => ip.to_string(),
        None => return Err(format!("proxy URL `{raw}` has no host")),
    };
    if host.is_empty() {
        return Err(format!("proxy URL `{raw}` has no host"));
    }
    let credentials = (!url.username().is_empty() || url.password().is_some())
        .then(|| (percent_decode(url.username()), percent_decode(url.password().unwrap_or(""))));
    Ok(ProxyEndpoint { kind, host, port: url.port().unwrap_or(default_port), credentials })
}

// ---------------------------------------------------------------- connecting

async fn with_timeout<T>(fut: impl Future<Output = Result<T, ProtocolError>>, peer: &str) -> Result<T, ProtocolError> {
    tokio::time::timeout(CONNECT_TIMEOUT, fut).await.unwrap_or_else(|_| {
        Err(ProtocolError::new(
            ErrorKind::Timeout,
            format!("connecting to {peer} timed out after {} s", CONNECT_TIMEOUT.as_secs()),
        ))
    })
}

async fn tcp(host: &str, port: u16, what: &str) -> Result<TcpStream, ProtocolError> {
    let stream = TcpStream::connect((host, port)).await.map_err(|e| {
        let detail = chain(&e);
        // Classify on the OS error only: a host name like `tls.example.com` must not turn a
        // refused connection into a TLS error.
        let kind = match e.kind() {
            std::io::ErrorKind::TimedOut => ErrorKind::Timeout,
            _ => classify(&detail, ErrorKind::Connect),
        };
        let message = format!("cannot connect to {what} {}: {detail}", host_port(host, port));
        ProtocolError::new(kind, message)
    })?;
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

async fn direct(host: &str, port: u16) -> Result<TcpStream, ProtocolError> {
    tcp(host, port, "host").await
}

async fn tunnel(ep: &ProxyEndpoint, host: &str, port: u16) -> Result<TcpStream, ProtocolError> {
    let mut stream = tcp(&ep.host, ep.port, "proxy").await?;
    match ep.kind {
        ProxyKind::Http | ProxyKind::Https => http_connect(&mut stream, ep, host, port).await?,
        ProxyKind::Socks5 => socks5_connect(&mut stream, ep, host, port).await?,
    }
    Ok(stream)
}

fn io_err(ep: &ProxyEndpoint, e: std::io::Error) -> ProtocolError {
    let kind = if e.kind() == std::io::ErrorKind::UnexpectedEof { ErrorKind::Protocol } else { ErrorKind::Connect };
    let detail = if e.kind() == std::io::ErrorKind::UnexpectedEof {
        "proxy closed the connection".to_string()
    } else {
        chain(&e)
    };
    ProtocolError::new(kind, format!("proxy {}: {detail}", ep.address()))
}

/// HTTP/1.1 CONNECT handshake; on success the stream is a raw tunnel to `host:port`.
async fn http_connect(stream: &mut TcpStream, ep: &ProxyEndpoint, host: &str, port: u16) -> Result<(), ProtocolError> {
    let target = host_port(host, port);
    let mut req = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n");
    if let Some((user, pass)) = &ep.credentials {
        let token = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"));
        req.push_str(&format!("Proxy-Authorization: Basic {token}\r\n"));
    }
    req.push_str("Proxy-Connection: Keep-Alive\r\n\r\n");
    stream.write_all(req.as_bytes()).await.map_err(|e| io_err(ep, e))?;

    // Read the response head byte by byte so no tunnelled bytes are consumed.
    let mut head = Vec::with_capacity(256);
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() >= MAX_HEAD {
            return Err(ProtocolError::new(
                ErrorKind::Protocol,
                format!("proxy {}: response header too large", ep.address()),
            ));
        }
        stream.read_exact(&mut byte).await.map_err(|e| io_err(ep, e))?;
        head.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&head);
    let status_line = head.lines().next().unwrap_or("").trim();
    let mut parts = status_line.splitn(3, ' ');
    let version = parts.next().unwrap_or("");
    let code = parts.next().and_then(|c| c.parse::<u16>().ok());
    let reason = parts.next().unwrap_or("").trim();
    let code = match code {
        Some(c) if version.starts_with("HTTP/") => c,
        _ => {
            return Err(ProtocolError::new(
                ErrorKind::Protocol,
                format!("proxy {}: invalid CONNECT response `{status_line}`", ep.address()),
            ));
        }
    };
    match code {
        200..=299 => Ok(()),
        407 => Err(ProtocolError::new(
            ErrorKind::Connect,
            if ep.credentials.is_some() {
                format!("proxy authentication required: proxy {} rejected the credentials (407)", ep.address())
            } else {
                format!("proxy authentication required: proxy {} needs credentials (407)", ep.address())
            },
        )),
        _ => Err(ProtocolError::new(
            ErrorKind::Connect,
            format!("proxy {} refused CONNECT to {target}: {code} {reason}", ep.address()).trim_end().to_string(),
        )),
    }
}

/// SOCKS5 (RFC 1928) handshake with optional username/password auth (RFC 1929).
async fn socks5_connect(
    stream: &mut TcpStream,
    ep: &ProxyEndpoint,
    host: &str,
    port: u16,
) -> Result<(), ProtocolError> {
    let proto = |msg: String| ProtocolError::new(ErrorKind::Protocol, format!("SOCKS5 proxy {}: {msg}", ep.address()));
    let refused = |msg: String| ProtocolError::new(ErrorKind::Connect, format!("SOCKS5 proxy {}: {msg}", ep.address()));

    // Greeting: offer no-auth, plus username/password when configured.
    let greeting: &[u8] = if ep.credentials.is_some() { &[5, 2, 0, 2] } else { &[5, 1, 0] };
    stream.write_all(greeting).await.map_err(|e| io_err(ep, e))?;
    let mut choice = [0u8; 2];
    stream.read_exact(&mut choice).await.map_err(|e| io_err(ep, e))?;
    if choice[0] != 5 {
        return Err(proto(format!("unexpected version {} in method selection", choice[0])));
    }
    match choice[1] {
        0 => {}
        2 => {
            let Some((user, pass)) = &ep.credentials else {
                return Err(refused("proxy authentication required (username/password)".into()));
            };
            if user.len() > 255 || pass.len() > 255 {
                return Err(refused("username and password must be at most 255 bytes".into()));
            }
            let mut msg = vec![1, user.len() as u8];
            msg.extend_from_slice(user.as_bytes());
            msg.push(pass.len() as u8);
            msg.extend_from_slice(pass.as_bytes());
            stream.write_all(&msg).await.map_err(|e| io_err(ep, e))?;
            let mut status = [0u8; 2];
            stream.read_exact(&mut status).await.map_err(|e| io_err(ep, e))?;
            if status[1] != 0 {
                return Err(refused("proxy authentication failed: invalid username or password".into()));
            }
        }
        0xFF if ep.credentials.is_none() => {
            return Err(refused("proxy authentication required: no acceptable authentication method".into()));
        }
        0xFF => return Err(refused("no acceptable authentication method".into())),
        other => return Err(proto(format!("proxy selected unsupported authentication method {other}"))),
    }

    // CONNECT request. Host names go as ATYP 3 so DNS is resolved by the proxy.
    let mut req = vec![5, 1, 0];
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => {
            req.push(1);
            req.extend_from_slice(&ip.octets());
        }
        Ok(IpAddr::V6(ip)) => {
            req.push(4);
            req.extend_from_slice(&ip.octets());
        }
        Err(_) => {
            if host.len() > 255 {
                return Err(ProtocolError::new(ErrorKind::InvalidUrl, "host name longer than 255 bytes"));
            }
            req.push(3);
            req.push(host.len() as u8);
            req.extend_from_slice(host.as_bytes());
        }
    }
    req.extend_from_slice(&port.to_be_bytes());
    stream.write_all(&req).await.map_err(|e| io_err(ep, e))?;

    let mut reply = [0u8; 4];
    stream.read_exact(&mut reply).await.map_err(|e| io_err(ep, e))?;
    if reply[0] != 5 {
        return Err(proto(format!("unexpected version {} in CONNECT reply", reply[0])));
    }
    if reply[1] != 0 {
        return Err(refused(format!("CONNECT to {} failed: {}", host_port(host, port), socks5_reply(reply[1]))));
    }
    // Skip the bound address and port.
    let addr_len = match reply[3] {
        1 => 4,
        4 => 16,
        3 => {
            let mut len = [0u8; 1];
            stream.read_exact(&mut len).await.map_err(|e| io_err(ep, e))?;
            len[0] as usize
        }
        other => return Err(proto(format!("unknown address type {other} in CONNECT reply"))),
    };
    let mut rest = vec![0u8; addr_len + 2];
    stream.read_exact(&mut rest).await.map_err(|e| io_err(ep, e))?;
    Ok(())
}

fn socks5_reply(code: u8) -> String {
    match code {
        1 => "general SOCKS server failure".into(),
        2 => "connection not allowed by ruleset".into(),
        3 => "network unreachable".into(),
        4 => "host unreachable".into(),
        5 => "connection refused".into(),
        6 => "TTL expired".into(),
        7 => "command not supported".into(),
        8 => "address type not supported".into(),
        other => format!("error code {other}"),
    }
}

// ---------------------------------------------------------------- helpers

fn strip_brackets(host: &str) -> &str {
    host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host)
}

/// Remove a trailing `:port` from a NO_PROXY entry (IPv6 entries without brackets are kept).
fn strip_port(rule: &str) -> &str {
    if let Some(inner) = rule.strip_prefix('[') {
        return inner.split_once(']').map(|(h, _)| h).unwrap_or(inner);
    }
    match rule.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') && p.chars().all(|c| c.is_ascii_digit()) => h,
        _ => rule,
    }
}

fn host_port(host: &str, port: u16) -> String {
    if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") }
}

fn percent_decode(s: &str) -> String {
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push(hi << 4 | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode() {
        assert_eq!(percent_decode("a%40b%3Ac"), "a@b:c");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%4"), "%4");
    }

    #[test]
    fn ports() {
        assert_eq!(strip_port("example.com:8080"), "example.com");
        assert_eq!(strip_port("[::1]:80"), "::1");
        assert_eq!(strip_port("::1"), "::1");
        assert_eq!(host_port("::1", 80), "[::1]:80");
    }
}
