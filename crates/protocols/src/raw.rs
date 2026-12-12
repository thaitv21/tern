//! Raw TCP and UDP sessions. Payloads are plain bytes; the UI handles text/hex conversion.

use crate::session::{
    Direction, Message, Payload, SessionCommand, SessionEvent, SessionHandle, SessionSide, Waker, channel,
};
use crate::ws::wait_close;
use std::net::SocketAddr;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};

const READ_BUF: usize = 64 * 1024;

/// Open a TCP connection to `host:port`.
pub fn connect_tcp(rt: &tokio::runtime::Handle, host: String, port: u16, waker: Waker) -> SessionHandle {
    let (handle, side) = channel(waker);
    rt.spawn(async move {
        let mut side = side;
        let reason = tcp_session(&host, port, &mut side).await;
        side.closed(reason);
    });
    handle
}

/// Open a connected UDP socket towards `host:port`.
pub fn connect_udp(rt: &tokio::runtime::Handle, host: String, port: u16, waker: Waker) -> SessionHandle {
    let (handle, side) = channel(waker);
    rt.spawn(async move {
        let mut side = side;
        let reason = udp_session(&host, port, &mut side).await;
        side.closed(reason);
    });
    handle
}

fn host_port(host: &str, port: u16) -> String {
    let h = host.trim().trim_start_matches('[').trim_end_matches(']');
    if h.contains(':') { format!("[{h}]:{port}") } else { format!("{h}:{port}") }
}

fn payload_of(cmd_payload: Option<Payload>) -> Payload {
    cmd_payload.unwrap_or(Payload::Binary(vec![]))
}

async fn tcp_session(host: &str, port: u16, side: &mut SessionSide) -> String {
    side.emit(SessionEvent::Connecting);
    let addr = host_port(host, port);
    let connected = tokio::select! {
        r = TcpStream::connect(addr.as_str()) => r,
        _ = wait_close(side) => return "cancelled".into(),
    };
    let mut stream = match connected {
        Ok(s) => s,
        Err(e) => {
            side.error(format!("cannot connect to {addr}: {}", crate::error::chain(&e)));
            return "connection failed".into();
        }
    };
    let _ = stream.set_nodelay(true);
    let peer = stream.peer_addr().map(|a| a.to_string()).unwrap_or(addr);
    let local = stream.local_addr().map(|a| a.to_string()).unwrap_or_default();
    side.emit(SessionEvent::Connected { info: format!("TCP {local} -> {peer}") });

    let mut buf = vec![0u8; READ_BUF];
    loop {
        tokio::select! {
            cmd = side.commands.recv() => match cmd {
                Some(SessionCommand::Send(out)) => {
                    let payload = payload_of(out.payload);
                    if let Err(e) = stream.write_all(payload.as_bytes()).await {
                        side.error(format!("write failed: {}", crate::error::chain(&e)));
                        return "connection lost".into();
                    }
                    side.message(Message::new(Direction::Out, None, payload));
                }
                Some(SessionCommand::Subscribe { .. }) | Some(SessionCommand::Unsubscribe { .. }) => {
                    side.error("TCP does not support subscriptions");
                }
                Some(SessionCommand::Close) | Some(SessionCommand::End) | None => {
                    let _ = stream.shutdown().await;
                    return "closed by client".into();
                }
            },
            read = stream.read(&mut buf) => match read {
                Ok(0) => return "connection closed by peer".into(),
                Ok(n) => side.message(Message::new(Direction::In, None, Payload::Binary(buf[..n].to_vec()))),
                Err(e) => {
                    side.error(format!("read failed: {}", crate::error::chain(&e)));
                    return "connection lost".into();
                }
            },
        }
    }
}

async fn resolve(addr: &str) -> Result<SocketAddr, String> {
    let mut addrs = tokio::net::lookup_host(addr).await.map_err(|e| format!("cannot resolve {addr}: {e}"))?;
    addrs.next().ok_or_else(|| format!("cannot resolve {addr}: no addresses"))
}

async fn udp_session(host: &str, port: u16, side: &mut SessionSide) -> String {
    side.emit(SessionEvent::Connecting);
    let addr = host_port(host, port);
    let resolved = tokio::select! {
        r = resolve(&addr) => r,
        _ = wait_close(side) => return "cancelled".into(),
    };
    let target = match resolved {
        Ok(a) => a,
        Err(e) => {
            side.error(e);
            return "connection failed".into();
        }
    };
    let bind = if target.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" };
    let socket = match UdpSocket::bind(bind).await {
        Ok(s) => s,
        Err(e) => {
            side.error(format!("cannot bind UDP socket: {e}"));
            return "connection failed".into();
        }
    };
    if let Err(e) = socket.connect(target).await {
        side.error(format!("cannot connect UDP socket to {target}: {e}"));
        return "connection failed".into();
    }
    let local = socket.local_addr().map(|a| a.to_string()).unwrap_or_default();
    side.emit(SessionEvent::Connected { info: format!("UDP {local} -> {target}") });

    let mut buf = vec![0u8; READ_BUF];
    let mut recv_errors = 0u32;
    loop {
        tokio::select! {
            cmd = side.commands.recv() => match cmd {
                Some(SessionCommand::Send(out)) => {
                    let payload = payload_of(out.payload);
                    match socket.send(payload.as_bytes()).await {
                        Ok(_) => side.message(Message::new(Direction::Out, None, payload).with_meta("to", target.to_string())),
                        Err(e) => side.error(format!("send failed: {e}")),
                    }
                }
                Some(SessionCommand::Subscribe { .. }) | Some(SessionCommand::Unsubscribe { .. }) => {
                    side.error("UDP does not support subscriptions");
                }
                Some(SessionCommand::Close) | Some(SessionCommand::End) | None => return "closed by client".into(),
            },
            recv = socket.recv_from(&mut buf) => match recv {
                Ok((n, from)) => {
                    recv_errors = 0;
                    side.message(
                        Message::new(Direction::In, None, Payload::Binary(buf[..n].to_vec()))
                            .with_meta("from", from.to_string()),
                    );
                }
                // ICMP errors (e.g. port unreachable) surface here; UDP keeps going unless the
                // socket keeps failing.
                Err(e) => {
                    side.error(format!("receive failed: {e}"));
                    recv_errors += 1;
                    if recv_errors >= 16 {
                        return "socket error".into();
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
    fn host_port_formats_ipv6() {
        assert_eq!(host_port("::1", 9), "[::1]:9");
        assert_eq!(host_port("[::1]", 9), "[::1]:9");
        assert_eq!(host_port(" example.com ", 80), "example.com:80");
    }
}
