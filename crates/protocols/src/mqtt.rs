//! MQTT 3.1.1 / 5 sessions on top of rumqttc.

use crate::session::{
    Direction, Message, OutMessage, Payload, SessionCommand, SessionEvent, SessionHandle, SessionSide, Waker, channel,
};
use crate::ws::rustls_config;
use postman_core::MqttVersion;
use rumqttc::{TlsConfiguration, Transport};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq)]
pub struct MqttConfig {
    /// `mqtt://host[:port]`, `mqtts://`, `tcp://`, `ssl://`, `ws://host[:port]/path`, `wss://...`.
    pub url: String,
    /// Empty generates `postman-rust-<8 hex>`.
    pub client_id: String,
    pub version: MqttVersion,
    pub username: String,
    pub password: String,
    pub keep_alive_secs: u16,
    pub clean_session: bool,
    pub subscriptions: Vec<(String, u8)>,
    pub verify_tls: bool,
}

/// Transport selected by the URL scheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MqttScheme {
    Tcp,
    Tls,
    Ws,
    Wss,
}

/// Broker address parsed from an MQTT URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrokerTarget {
    pub scheme: MqttScheme,
    pub host: String,
    pub port: u16,
    /// Full URL for websocket transports (rumqttc connects to it directly).
    pub ws_url: Option<String>,
}

impl BrokerTarget {
    pub fn is_tls(&self) -> bool {
        matches!(self.scheme, MqttScheme::Tls | MqttScheme::Wss)
    }
}

/// Maximum packet size accepted / sent (rumqttc's default of 10 KiB is too small for a client tool).
const MAX_PACKET: usize = 16 * 1024 * 1024;
/// Capacity of rumqttc's request channel.
const REQUEST_CAPACITY: usize = 256;

/// Parse a broker URL. A missing scheme means `mqtt://`.
pub fn parse_broker_url(url: &str) -> Result<BrokerTarget, String> {
    let raw = url.trim();
    if raw.is_empty() {
        return Err("broker URL is empty".into());
    }
    let raw = if raw.contains("://") { raw.to_string() } else { format!("mqtt://{raw}") };
    let parsed = url::Url::parse(&raw).map_err(|e| format!("invalid broker URL `{url}`: {e}"))?;
    let (scheme, default_port) = match parsed.scheme() {
        "mqtt" | "tcp" => (MqttScheme::Tcp, 1883),
        "mqtts" | "ssl" | "tls" => (MqttScheme::Tls, 8883),
        "ws" => (MqttScheme::Ws, 80),
        "wss" => (MqttScheme::Wss, 443),
        other => return Err(format!("unsupported scheme `{other}` (use mqtt, mqtts, ws or wss)")),
    };
    let host = parsed.host_str().filter(|h| !h.is_empty()).ok_or_else(|| format!("missing host in `{url}`"))?;
    let host = host.trim_start_matches('[').trim_end_matches(']').to_string();
    let port = parsed.port().unwrap_or(default_port);
    let ws_url = matches!(scheme, MqttScheme::Ws | MqttScheme::Wss).then(|| parsed.to_string());
    Ok(BrokerTarget { scheme, host, port, ws_url })
}

/// The configured client id, or a generated `postman-rust-<8 hex>` when empty.
pub fn effective_client_id(client_id: &str) -> String {
    let id = client_id.trim();
    if id.is_empty() {
        let hex = uuid::Uuid::new_v4().simple().to_string();
        format!("postman-rust-{}", &hex[..8])
    } else {
        id.to_string()
    }
}

/// Open an MQTT session.
pub fn connect(rt: &tokio::runtime::Handle, cfg: MqttConfig, waker: Waker) -> SessionHandle {
    let (handle, side) = channel(waker);
    rt.spawn(run(cfg, side));
    handle
}

async fn run(cfg: MqttConfig, mut side: SessionSide) {
    let reason = session(&cfg, &mut side).await;
    side.closed(reason);
}

fn transport(target: &BrokerTarget, verify_tls: bool) -> Result<Transport, String> {
    Ok(match target.scheme {
        MqttScheme::Tcp => Transport::Tcp,
        MqttScheme::Ws => Transport::Ws,
        MqttScheme::Tls => Transport::Tls(TlsConfiguration::Rustls(rustls_config(verify_tls)?)),
        MqttScheme::Wss => Transport::Wss(TlsConfiguration::Rustls(rustls_config(verify_tls)?)),
    })
}

fn qos_label(q: u8) -> String {
    q.min(2).to_string()
}

/// Version-independent view of a rumqttc event.
enum Ev {
    ConnAck { session_present: bool, extra: String },
    Publish { topic: String, payload: Vec<u8>, qos: u8, retain: bool },
    SubAck { pkid: u16, codes: String },
    UnsubAck { pkid: u16, codes: String },
    Disconnect(String),
    OutDisconnect,
    Other,
}

enum Client {
    V4(rumqttc::AsyncClient, Box<rumqttc::EventLoop>),
    V5(rumqttc::v5::AsyncClient, Box<rumqttc::v5::EventLoop>),
}

fn qos4(q: u8) -> rumqttc::QoS {
    match q {
        0 => rumqttc::QoS::AtMostOnce,
        1 => rumqttc::QoS::AtLeastOnce,
        _ => rumqttc::QoS::ExactlyOnce,
    }
}

fn qos5(q: u8) -> rumqttc::v5::mqttbytes::QoS {
    use rumqttc::v5::mqttbytes::QoS;
    match q {
        0 => QoS::AtMostOnce,
        1 => QoS::AtLeastOnce,
        _ => QoS::ExactlyOnce,
    }
}

impl Client {
    fn new(cfg: &MqttConfig, target: &BrokerTarget, client_id: &str) -> Result<Client, String> {
        let transport = transport(target, cfg.verify_tls)?;
        let addr = target.ws_url.clone().unwrap_or_else(|| target.host.clone());
        let keep_alive = Duration::from_secs(cfg.keep_alive_secs as u64);
        let has_login = !cfg.username.is_empty() || !cfg.password.is_empty();
        Ok(match cfg.version {
            MqttVersion::V311 => {
                let mut o = rumqttc::MqttOptions::new(client_id, addr, target.port);
                o.set_transport(transport)
                    .set_keep_alive(keep_alive)
                    .set_clean_session(cfg.clean_session)
                    .set_max_packet_size(MAX_PACKET, MAX_PACKET);
                if has_login {
                    o.set_credentials(cfg.username.clone(), cfg.password.clone());
                }
                let (c, el) = rumqttc::AsyncClient::new(o, REQUEST_CAPACITY);
                Client::V4(c, Box::new(el))
            }
            MqttVersion::V5 => {
                let mut o = rumqttc::v5::MqttOptions::new(client_id, addr, target.port);
                o.set_transport(transport)
                    .set_keep_alive(keep_alive)
                    .set_clean_start(cfg.clean_session)
                    .set_max_packet_size(Some(MAX_PACKET as u32));
                if has_login {
                    o.set_credentials(cfg.username.clone(), cfg.password.clone());
                }
                let (c, el) = rumqttc::v5::AsyncClient::new(o, REQUEST_CAPACITY);
                Client::V5(c, Box::new(el))
            }
        })
    }

    async fn poll(&mut self) -> Result<Ev, String> {
        match self {
            Client::V4(_, el) => {
                use rumqttc::{Event, Outgoing, Packet};
                let ev = el.poll().await.map_err(|e| crate::error::chain(&e))?;
                Ok(match ev {
                    Event::Incoming(Packet::ConnAck(c)) => {
                        Ev::ConnAck { session_present: c.session_present, extra: String::new() }
                    }
                    Event::Incoming(Packet::Publish(p)) => {
                        Ev::Publish { topic: p.topic, payload: p.payload.to_vec(), qos: p.qos as u8, retain: p.retain }
                    }
                    Event::Incoming(Packet::SubAck(s)) => {
                        Ev::SubAck { pkid: s.pkid, codes: format!("{:?}", s.return_codes) }
                    }
                    Event::Incoming(Packet::UnsubAck(u)) => Ev::UnsubAck { pkid: u.pkid, codes: String::new() },
                    Event::Incoming(Packet::Disconnect) => Ev::Disconnect("server sent DISCONNECT".into()),
                    Event::Outgoing(Outgoing::Disconnect) => Ev::OutDisconnect,
                    _ => Ev::Other,
                })
            }
            Client::V5(_, el) => {
                use rumqttc::Outgoing;
                use rumqttc::v5::Event;
                use rumqttc::v5::mqttbytes::v5::Packet;
                let ev = el.poll().await.map_err(|e| crate::error::chain(&e))?;
                Ok(match ev {
                    Event::Incoming(Packet::ConnAck(c)) => {
                        let mut extra = String::new();
                        if let Some(id) = c.properties.as_ref().and_then(|p| p.assigned_client_identifier.as_ref()) {
                            extra = format!(", assigned client id {id}");
                        }
                        Ev::ConnAck { session_present: c.session_present, extra }
                    }
                    Event::Incoming(Packet::Publish(p)) => Ev::Publish {
                        topic: String::from_utf8_lossy(&p.topic).into_owned(),
                        payload: p.payload.to_vec(),
                        qos: p.qos as u8,
                        retain: p.retain,
                    },
                    Event::Incoming(Packet::SubAck(s)) => {
                        Ev::SubAck { pkid: s.pkid, codes: format!("{:?}", s.return_codes) }
                    }
                    Event::Incoming(Packet::UnsubAck(u)) => {
                        Ev::UnsubAck { pkid: u.pkid, codes: format!("{:?}", u.reasons) }
                    }
                    Event::Incoming(Packet::Disconnect(d)) => {
                        Ev::Disconnect(format!("server sent DISCONNECT ({:?})", d.reason_code))
                    }
                    Event::Outgoing(Outgoing::Disconnect) => Ev::OutDisconnect,
                    _ => Ev::Other,
                })
            }
        }
    }

    fn subscribe(&self, topic: &str, qos: u8) -> Result<(), String> {
        match self {
            Client::V4(c, _) => c.try_subscribe(topic, qos4(qos)).map_err(|e| e.to_string()),
            Client::V5(c, _) => c.try_subscribe(topic, qos5(qos)).map_err(|e| e.to_string()),
        }
    }

    fn unsubscribe(&self, topic: &str) -> Result<(), String> {
        match self {
            Client::V4(c, _) => c.try_unsubscribe(topic).map_err(|e| e.to_string()),
            Client::V5(c, _) => c.try_unsubscribe(topic).map_err(|e| e.to_string()),
        }
    }

    fn publish(&self, topic: &str, qos: u8, retain: bool, payload: Vec<u8>) -> Result<(), String> {
        match self {
            Client::V4(c, _) => c.try_publish(topic, qos4(qos), retain, payload).map_err(|e| e.to_string()),
            Client::V5(c, _) => c.try_publish(topic, qos5(qos), retain, payload).map_err(|e| e.to_string()),
        }
    }

    fn disconnect(&self) -> Result<(), String> {
        match self {
            Client::V4(c, _) => c.try_disconnect().map_err(|e| e.to_string()),
            Client::V5(c, _) => c.try_disconnect().map_err(|e| e.to_string()),
        }
    }
}

fn subscribe(client: &Client, side: &SessionSide, topic: &str, qos: u8) {
    let topic = topic.trim();
    if topic.is_empty() {
        side.error("topic is required");
        return;
    }
    match client.subscribe(topic, qos.min(2)) {
        Ok(()) => side.system(format!("Subscribing to `{topic}` (QoS {})", qos_label(qos))),
        Err(e) => side.error(format!("subscribe `{topic}` failed: {e}")),
    }
}

fn publish(client: &Client, side: &SessionSide, out: OutMessage) {
    let topic = out.label.as_deref().map(str::trim).unwrap_or("");
    if topic.is_empty() {
        side.error("publish topic is required");
        return;
    }
    let payload = out.payload.unwrap_or(Payload::Text(String::new()));
    let qos = out.qos.min(2);
    match client.publish(topic, qos, out.retain, payload.as_bytes().to_vec()) {
        Ok(()) => side.message(
            Message::new(Direction::Out, Some(topic.to_string()), payload)
                .with_meta("qos", qos_label(qos))
                .with_meta("retain", out.retain.to_string()),
        ),
        Err(e) => side.error(format!("publish failed: {e}")),
    }
}

async fn session(cfg: &MqttConfig, side: &mut SessionSide) -> String {
    side.emit(SessionEvent::Connecting);
    let target = match parse_broker_url(&cfg.url) {
        Ok(t) => t,
        Err(e) => {
            side.error(e);
            return "connection failed".into();
        }
    };
    let client_id = effective_client_id(&cfg.client_id);
    let mut client = match Client::new(cfg, &target, &client_id) {
        Ok(c) => c,
        Err(e) => {
            side.error(e);
            return "connection failed".into();
        }
    };
    let version = match cfg.version {
        MqttVersion::V311 => "MQTT 3.1.1",
        MqttVersion::V5 => "MQTT 5",
    };
    let mut connected = false;

    loop {
        tokio::select! {
            cmd = side.commands.recv() => match cmd {
                Some(SessionCommand::Close) | Some(SessionCommand::End) | None if !connected => {
                    return "cancelled".into();
                }
                Some(_) if !connected => side.error("not connected yet"),
                Some(SessionCommand::Send(out)) => publish(&client, side, out),
                Some(SessionCommand::Subscribe { topic, qos }) => subscribe(&client, side, &topic, qos),
                Some(SessionCommand::Unsubscribe { topic }) => match client.unsubscribe(topic.trim()) {
                    Ok(()) => side.system(format!("Unsubscribing from `{}`", topic.trim())),
                    Err(e) => side.error(format!("unsubscribe failed: {e}")),
                },
                Some(SessionCommand::Close) | Some(SessionCommand::End) | None => {
                    disconnect(&mut client).await;
                    return "disconnected by client".into();
                }
            },
            ev = client.poll() => match ev {
                Err(e) => {
                    side.error(e);
                    return if connected { "connection lost".into() } else { "connection failed".into() };
                }
                Ok(Ev::ConnAck { session_present, extra }) => {
                    connected = true;
                    side.emit(SessionEvent::Connected {
                        info: format!(
                            "{version} broker {}:{} as `{client_id}` (session present: {session_present}{extra})",
                            target.host, target.port
                        ),
                    });
                    for (topic, qos) in &cfg.subscriptions {
                        subscribe(&client, side, topic, *qos);
                    }
                }
                Ok(Ev::Publish { topic, payload, qos, retain }) => {
                    let payload = match String::from_utf8(payload) {
                        Ok(s) => Payload::Text(s),
                        Err(e) => Payload::Binary(e.into_bytes()),
                    };
                    side.message(
                        Message::new(Direction::In, Some(topic), payload)
                            .with_meta("qos", qos.to_string())
                            .with_meta("retain", retain.to_string()),
                    );
                }
                Ok(Ev::SubAck { pkid, codes }) => side.system(format!("SUBACK (packet {pkid}): {codes}")),
                Ok(Ev::UnsubAck { pkid, codes }) => {
                    side.system(format!("UNSUBACK (packet {pkid}){}", if codes.is_empty() { String::new() } else { format!(": {codes}") }))
                }
                Ok(Ev::Disconnect(reason)) => {
                    side.system(reason);
                    return "disconnected by server".into();
                }
                Ok(Ev::OutDisconnect) | Ok(Ev::Other) => {}
            },
        }
    }
}

/// Send DISCONNECT and drive the event loop until it is written (bounded).
async fn disconnect(client: &mut Client) {
    if client.disconnect().is_err() {
        return;
    }
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match client.poll().await {
                Ok(Ev::OutDisconnect) | Err(_) => break,
                Ok(_) => {}
            }
        }
    })
    .await;
}
