//! Data model shared by every crate: collections, folders, requests, environments.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Unknown fields preserved for lossless Postman round-trips.
pub type Extra = serde_json::Map<String, serde_json::Value>;

fn new_id() -> Uuid {
    Uuid::new_v4()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct KeyValue {
    pub key: String,
    pub value: String,
    pub enabled: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
}

impl Default for KeyValue {
    fn default() -> Self {
        Self { key: String::new(), value: String::new(), enabled: true, description: String::new() }
    }
}

impl KeyValue {
    pub fn new(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self { key: key.into(), value: value.into(), ..Default::default() }
    }
    pub fn is_blank(&self) -> bool {
        self.key.is_empty() && self.value.is_empty() && self.description.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Variable {
    pub key: String,
    pub value: String,
    pub enabled: bool,
    pub secret: bool,
}

impl Default for Variable {
    fn default() -> Self {
        Self { key: String::new(), value: String::new(), enabled: true, secret: false }
    }
}

impl Variable {
    pub fn new(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self { key: key.into(), value: value.into(), ..Default::default() }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Scripts {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub pre_request: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub test: String,
}

impl Scripts {
    pub fn is_empty(&self) -> bool {
        self.pre_request.trim().is_empty() && self.test.trim().is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiKeyLocation {
    #[default]
    Header,
    Query,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Auth {
    #[default]
    Inherit,
    None,
    Basic {
        #[serde(default)]
        username: String,
        #[serde(default)]
        password: String,
    },
    Bearer {
        #[serde(default)]
        token: String,
    },
    ApiKey {
        #[serde(default)]
        key: String,
        #[serde(default)]
        value: String,
        #[serde(default)]
        location: ApiKeyLocation,
    },
}

impl Auth {
    pub fn label(&self) -> &'static str {
        match self {
            Auth::Inherit => "Inherit from parent",
            Auth::None => "No Auth",
            Auth::Basic { .. } => "Basic Auth",
            Auth::Bearer { .. } => "Bearer Token",
            Auth::ApiKey { .. } => "API Key",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RawLang {
    #[default]
    Json,
    Text,
    Xml,
    Html,
    #[serde(rename = "javascript")]
    JavaScript,
}

impl RawLang {
    pub const ALL: [RawLang; 5] = [RawLang::Json, RawLang::Text, RawLang::Xml, RawLang::Html, RawLang::JavaScript];
    pub fn label(self) -> &'static str {
        match self {
            RawLang::Json => "JSON",
            RawLang::Text => "Text",
            RawLang::Xml => "XML",
            RawLang::Html => "HTML",
            RawLang::JavaScript => "JavaScript",
        }
    }
    pub fn content_type(self) -> &'static str {
        match self {
            RawLang::Json => "application/json",
            RawLang::Text => "text/plain",
            RawLang::Xml => "application/xml",
            RawLang::Html => "text/html",
            RawLang::JavaScript => "application/javascript",
        }
    }
    pub fn postman_name(self) -> &'static str {
        match self {
            RawLang::Json => "json",
            RawLang::Text => "text",
            RawLang::Xml => "xml",
            RawLang::Html => "html",
            RawLang::JavaScript => "javascript",
        }
    }
    pub fn from_postman(s: &str) -> RawLang {
        match s {
            "json" => RawLang::Json,
            "xml" => RawLang::Xml,
            "html" => RawLang::Html,
            "javascript" => RawLang::JavaScript,
            _ => RawLang::Text,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FormPartKind {
    #[default]
    Text,
    File,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FormPart {
    pub key: String,
    /// Text value, or a file path when `kind == File`.
    pub value: String,
    pub kind: FormPartKind,
    pub enabled: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub content_type: String,
}

impl Default for FormPart {
    fn default() -> Self {
        Self {
            key: String::new(),
            value: String::new(),
            kind: FormPartKind::Text,
            enabled: true,
            content_type: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum Body {
    #[default]
    None,
    Raw {
        #[serde(default)]
        text: String,
        #[serde(default)]
        lang: RawLang,
    },
    UrlEncoded {
        #[serde(default)]
        fields: Vec<KeyValue>,
    },
    Multipart {
        #[serde(default)]
        parts: Vec<FormPart>,
    },
    Binary {
        #[serde(default)]
        path: String,
    },
}

impl Body {
    pub fn label(&self) -> &'static str {
        match self {
            Body::None => "none",
            Body::Raw { .. } => "raw",
            Body::UrlEncoded { .. } => "x-www-form-urlencoded",
            Body::Multipart { .. } => "form-data",
            Body::Binary { .. } => "binary",
        }
    }
}

pub const HTTP_METHODS: [&str; 9] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS", "TRACE", "CONNECT"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HttpRequest {
    pub method: String,
    /// The URL including its enabled query string (source of truth, like Postman's `url.raw`).
    pub url: String,
    /// All query params (enabled ones mirror the URL; disabled ones are kept for the table).
    pub params: Vec<KeyValue>,
    /// REST path variables: values for `:name` segments of the URL path (Postman `url.variable`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub path_vars: Vec<KeyValue>,
    pub headers: Vec<KeyValue>,
    pub body: Body,
    pub auth: Auth,
}

impl Default for HttpRequest {
    fn default() -> Self {
        Self {
            method: "GET".into(),
            url: String::new(),
            params: vec![],
            path_vars: vec![],
            headers: vec![],
            body: Body::None,
            auth: Auth::Inherit,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GraphQlRequest {
    pub url: String,
    pub headers: Vec<KeyValue>,
    pub auth: Auth,
    pub query: String,
    /// JSON object text.
    pub variables: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub operation_name: String,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedMessage {
    pub name: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WsRequest {
    pub url: String,
    pub headers: Vec<KeyValue>,
    pub auth: Auth,
    /// Comma separated `Sec-WebSocket-Protocol` values.
    pub subprotocols: String,
    /// Composer draft.
    pub message: String,
    pub saved_messages: Vec<SavedMessage>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SseRequest {
    pub url: String,
    pub headers: Vec<KeyValue>,
    pub auth: Auth,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SocketIoRequest {
    pub url: String,
    /// Engine.IO path, default `/socket.io/`.
    pub path: String,
    pub namespace: String,
    pub headers: Vec<KeyValue>,
    pub auth: Auth,
    /// JSON sent as the Socket.IO `auth` payload on connect (optional).
    pub auth_payload: String,
    /// Composer: event name.
    pub event: String,
    /// Composer: JSON args (single value or array of args).
    pub message: String,
    pub ack: bool,
    /// Events to show; empty = all.
    pub listen: Vec<String>,
}

impl Default for SocketIoRequest {
    fn default() -> Self {
        Self {
            url: String::new(),
            path: "/socket.io/".into(),
            namespace: "/".into(),
            headers: vec![],
            auth: Auth::Inherit,
            auth_payload: String::new(),
            event: "message".into(),
            message: String::new(),
            ack: false,
            listen: vec![],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MqttVersion {
    #[default]
    V311,
    V5,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MqttSubscription {
    pub topic: String,
    pub qos: u8,
    pub enabled: bool,
}

impl Default for MqttSubscription {
    fn default() -> Self {
        Self { topic: String::new(), qos: 0, enabled: true }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MqttRequest {
    /// `mqtt://host:1883` or `mqtts://host:8883`.
    pub url: String,
    pub client_id: String,
    pub version: MqttVersion,
    pub username: String,
    pub password: String,
    pub keep_alive_secs: u16,
    pub clean_session: bool,
    pub subscriptions: Vec<MqttSubscription>,
    pub publish_topic: String,
    pub publish_qos: u8,
    pub publish_retain: bool,
    pub payload: String,
}

impl Default for MqttRequest {
    fn default() -> Self {
        Self {
            url: "mqtt://localhost:1883".into(),
            client_id: String::new(),
            version: MqttVersion::V311,
            username: String::new(),
            password: String::new(),
            keep_alive_secs: 30,
            clean_session: true,
            subscriptions: vec![],
            publish_topic: String::new(),
            publish_qos: 0,
            publish_retain: false,
            payload: String::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RawMode {
    #[default]
    Text,
    Hex,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineEnding {
    #[default]
    None,
    Lf,
    CrLf,
}

impl LineEnding {
    pub fn as_str(self) -> &'static str {
        match self {
            LineEnding::None => "",
            LineEnding::Lf => "\n",
            LineEnding::CrLf => "\r\n",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RawSocketRequest {
    pub host: String,
    pub port: u16,
    pub mode: RawMode,
    pub line_ending: LineEnding,
    pub message: String,
}

impl Default for RawSocketRequest {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".into(),
            port: 9000,
            mode: RawMode::Text,
            line_ending: LineEnding::Lf,
            message: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum ProtoSource {
    #[default]
    Reflection,
    Files {
        #[serde(default)]
        files: Vec<String>,
        #[serde(default)]
        import_paths: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GrpcRequest {
    /// `http://host:port` or `https://host:port` (https = TLS).
    pub url: String,
    pub proto: ProtoSource,
    /// Fully qualified service name, e.g. `grpc.health.v1.Health`.
    pub service: String,
    pub method: String,
    pub metadata: Vec<KeyValue>,
    pub auth: Auth,
    /// JSON message (for client streaming: one JSON value per send).
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "protocol", rename_all = "snake_case")]
pub enum RequestKind {
    Http(HttpRequest),
    #[serde(rename = "graphql")]
    GraphQl(GraphQlRequest),
    #[serde(rename = "websocket")]
    WebSocket(WsRequest),
    Sse(SseRequest),
    #[serde(rename = "socketio")]
    SocketIo(SocketIoRequest),
    Mqtt(MqttRequest),
    Tcp(RawSocketRequest),
    Udp(RawSocketRequest),
    Grpc(GrpcRequest),
}

impl Default for RequestKind {
    fn default() -> Self {
        RequestKind::Http(HttpRequest::default())
    }
}

/// Protocol identifiers, used for "new request" menus and badges.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Protocol {
    Http,
    GraphQl,
    WebSocket,
    Sse,
    SocketIo,
    Mqtt,
    Tcp,
    Udp,
    Grpc,
}

impl Protocol {
    pub const ALL: [Protocol; 9] = [
        Protocol::Http,
        Protocol::GraphQl,
        Protocol::WebSocket,
        Protocol::Sse,
        Protocol::SocketIo,
        Protocol::Mqtt,
        Protocol::Tcp,
        Protocol::Udp,
        Protocol::Grpc,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Protocol::Http => "HTTP",
            Protocol::GraphQl => "GraphQL",
            Protocol::WebSocket => "WebSocket",
            Protocol::Sse => "Server-Sent Events",
            Protocol::SocketIo => "Socket.IO",
            Protocol::Mqtt => "MQTT",
            Protocol::Tcp => "TCP",
            Protocol::Udp => "UDP",
            Protocol::Grpc => "gRPC",
        }
    }

    pub fn new_kind(self) -> RequestKind {
        match self {
            Protocol::Http => RequestKind::Http(HttpRequest::default()),
            Protocol::GraphQl => RequestKind::GraphQl(GraphQlRequest {
                query: "query {\n  \n}".into(),
                variables: "{}".into(),
                ..Default::default()
            }),
            Protocol::WebSocket => RequestKind::WebSocket(WsRequest { url: "wss://".into(), ..Default::default() }),
            Protocol::Sse => RequestKind::Sse(SseRequest::default()),
            Protocol::SocketIo => RequestKind::SocketIo(SocketIoRequest::default()),
            Protocol::Mqtt => RequestKind::Mqtt(MqttRequest::default()),
            Protocol::Tcp => RequestKind::Tcp(RawSocketRequest::default()),
            Protocol::Udp => RequestKind::Udp(RawSocketRequest::default()),
            Protocol::Grpc => RequestKind::Grpc(GrpcRequest::default()),
        }
    }

    /// Whether requests of this protocol are a long-lived message session in the UI.
    pub fn is_session(self) -> bool {
        matches!(
            self,
            Protocol::WebSocket | Protocol::Sse | Protocol::SocketIo | Protocol::Mqtt | Protocol::Tcp | Protocol::Udp
        )
    }
}

impl RequestKind {
    pub fn protocol(&self) -> Protocol {
        match self {
            RequestKind::Http(_) => Protocol::Http,
            RequestKind::GraphQl(_) => Protocol::GraphQl,
            RequestKind::WebSocket(_) => Protocol::WebSocket,
            RequestKind::Sse(_) => Protocol::Sse,
            RequestKind::SocketIo(_) => Protocol::SocketIo,
            RequestKind::Mqtt(_) => Protocol::Mqtt,
            RequestKind::Tcp(_) => Protocol::Tcp,
            RequestKind::Udp(_) => Protocol::Udp,
            RequestKind::Grpc(_) => Protocol::Grpc,
        }
    }

    /// Short badge text shown in trees and tabs (HTTP method for HTTP requests).
    pub fn badge(&self) -> String {
        match self {
            RequestKind::Http(h) => h.method.to_uppercase(),
            RequestKind::GraphQl(_) => "GQL".into(),
            RequestKind::WebSocket(_) => "WS".into(),
            RequestKind::Sse(_) => "SSE".into(),
            RequestKind::SocketIo(_) => "SIO".into(),
            RequestKind::Mqtt(_) => "MQTT".into(),
            RequestKind::Tcp(_) => "TCP".into(),
            RequestKind::Udp(_) => "UDP".into(),
            RequestKind::Grpc(_) => "gRPC".into(),
        }
    }

    /// The auth configured on the request itself, if the protocol supports auth.
    pub fn auth(&self) -> Option<&Auth> {
        match self {
            RequestKind::Http(r) => Some(&r.auth),
            RequestKind::GraphQl(r) => Some(&r.auth),
            RequestKind::WebSocket(r) => Some(&r.auth),
            RequestKind::Sse(r) => Some(&r.auth),
            RequestKind::SocketIo(r) => Some(&r.auth),
            RequestKind::Grpc(r) => Some(&r.auth),
            _ => None,
        }
    }

    pub fn auth_mut(&mut self) -> Option<&mut Auth> {
        match self {
            RequestKind::Http(r) => Some(&mut r.auth),
            RequestKind::GraphQl(r) => Some(&mut r.auth),
            RequestKind::WebSocket(r) => Some(&mut r.auth),
            RequestKind::Sse(r) => Some(&mut r.auth),
            RequestKind::SocketIo(r) => Some(&mut r.auth),
            RequestKind::Grpc(r) => Some(&mut r.auth),
            _ => None,
        }
    }

    /// A human readable target (URL or host:port).
    pub fn target(&self) -> String {
        match self {
            RequestKind::Http(r) => r.url.clone(),
            RequestKind::GraphQl(r) => r.url.clone(),
            RequestKind::WebSocket(r) => r.url.clone(),
            RequestKind::Sse(r) => r.url.clone(),
            RequestKind::SocketIo(r) => r.url.clone(),
            RequestKind::Mqtt(r) => r.url.clone(),
            RequestKind::Tcp(r) | RequestKind::Udp(r) => format!("{}:{}", r.host, r.port),
            RequestKind::Grpc(r) => r.url.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Request {
    pub id: Uuid,
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(flatten)]
    pub kind: RequestKind,
    #[serde(skip_serializing_if = "Scripts::is_empty")]
    pub scripts: Scripts,
    #[serde(skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: Extra,
}

impl Default for Request {
    fn default() -> Self {
        Self {
            id: new_id(),
            name: "New Request".into(),
            description: String::new(),
            kind: RequestKind::default(),
            scripts: Scripts::default(),
            extra: Extra::new(),
        }
    }
}

impl Request {
    pub fn new(name: impl Into<String>, kind: RequestKind) -> Self {
        Self { name: name.into(), kind, ..Default::default() }
    }

    pub fn new_http(name: impl Into<String>, method: &str, url: &str) -> Self {
        Self::new(name, RequestKind::Http(HttpRequest { method: method.into(), url: url.into(), ..Default::default() }))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Folder {
    pub id: Uuid,
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub auth: Auth,
    #[serde(skip_serializing_if = "Scripts::is_empty")]
    pub scripts: Scripts,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<Item>,
    #[serde(skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: Extra,
}

impl Default for Folder {
    fn default() -> Self {
        Self {
            id: new_id(),
            name: "New Folder".into(),
            description: String::new(),
            auth: Auth::Inherit,
            scripts: Scripts::default(),
            items: vec![],
            extra: Extra::new(),
        }
    }
}

impl Folder {
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into(), ..Default::default() }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Item {
    Folder(Folder),
    Request(Request),
}

impl Item {
    pub fn id(&self) -> Uuid {
        match self {
            Item::Folder(f) => f.id,
            Item::Request(r) => r.id,
        }
    }
    pub fn name(&self) -> &str {
        match self {
            Item::Folder(f) => &f.name,
            Item::Request(r) => &r.name,
        }
    }
    pub fn set_name(&mut self, name: String) {
        match self {
            Item::Folder(f) => f.name = name,
            Item::Request(r) => r.name = name,
        }
    }
    /// Deep copy with fresh ids everywhere.
    pub fn duplicate(&self) -> Item {
        let mut item = self.clone();
        item.regenerate_ids();
        item
    }
    fn regenerate_ids(&mut self) {
        match self {
            Item::Folder(f) => {
                f.id = new_id();
                for c in &mut f.items {
                    c.regenerate_ids();
                }
            }
            Item::Request(r) => r.id = new_id(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Collection {
    pub id: Uuid,
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub auth: Auth,
    pub variables: Vec<Variable>,
    #[serde(skip_serializing_if = "Scripts::is_empty")]
    pub scripts: Scripts,
    pub items: Vec<Item>,
    #[serde(skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: Extra,
    /// Environments that belong to this collection (stored in `<collection>/_environments/`).
    #[serde(skip)]
    pub environments: Vec<Environment>,
}

impl Default for Collection {
    fn default() -> Self {
        Self {
            id: new_id(),
            name: "New Collection".into(),
            description: String::new(),
            auth: Auth::None,
            variables: vec![],
            scripts: Scripts::default(),
            items: vec![],
            extra: Extra::new(),
            environments: vec![],
        }
    }
}

fn find_in(items: &[Item], id: Uuid) -> Option<&Item> {
    for item in items {
        if item.id() == id {
            return Some(item);
        }
        if let Item::Folder(f) = item
            && let Some(found) = find_in(&f.items, id)
        {
            return Some(found);
        }
    }
    None
}

fn find_in_mut(items: &mut [Item], id: Uuid) -> Option<&mut Item> {
    for item in items.iter_mut() {
        if item.id() == id {
            return Some(item);
        }
        if let Item::Folder(f) = item
            && let Some(found) = find_in_mut(&mut f.items, id)
        {
            return Some(found);
        }
    }
    None
}

fn ancestors_in<'a>(items: &'a [Item], id: Uuid, trail: &mut Vec<&'a Folder>) -> bool {
    for item in items {
        if item.id() == id {
            return true;
        }
        if let Item::Folder(f) = item {
            trail.push(f);
            if ancestors_in(&f.items, id, trail) {
                return true;
            }
            trail.pop();
        }
    }
    false
}

fn remove_in(items: &mut Vec<Item>, id: Uuid) -> Option<Item> {
    if let Some(pos) = items.iter().position(|i| i.id() == id) {
        return Some(items.remove(pos));
    }
    for item in items.iter_mut() {
        if let Item::Folder(f) = item
            && let Some(removed) = remove_in(&mut f.items, id)
        {
            return Some(removed);
        }
    }
    None
}

fn walk<'a>(items: &'a [Item], trail: &mut Vec<&'a Folder>, out: &mut Vec<(&'a Request, Vec<&'a Folder>)>) {
    for item in items {
        match item {
            Item::Request(r) => out.push((r, trail.clone())),
            Item::Folder(f) => {
                trail.push(f);
                walk(&f.items, trail, out);
                trail.pop();
            }
        }
    }
}

impl Collection {
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into(), ..Default::default() }
    }

    pub fn find(&self, id: Uuid) -> Option<&Item> {
        find_in(&self.items, id)
    }

    pub fn find_mut(&mut self, id: Uuid) -> Option<&mut Item> {
        find_in_mut(&mut self.items, id)
    }

    pub fn contains(&self, id: Uuid) -> bool {
        self.find(id).is_some()
    }

    pub fn find_request(&self, id: Uuid) -> Option<&Request> {
        match self.find(id) {
            Some(Item::Request(r)) => Some(r),
            _ => None,
        }
    }

    pub fn find_request_mut(&mut self, id: Uuid) -> Option<&mut Request> {
        match self.find_mut(id) {
            Some(Item::Request(r)) => Some(r),
            _ => None,
        }
    }

    pub fn find_folder(&self, id: Uuid) -> Option<&Folder> {
        match self.find(id) {
            Some(Item::Folder(f)) => Some(f),
            _ => None,
        }
    }

    /// Folders from the top level down to the direct parent of `id`.
    /// `None` when the item does not exist in this collection.
    pub fn ancestors(&self, id: Uuid) -> Option<Vec<&Folder>> {
        let mut trail = Vec::new();
        if ancestors_in(&self.items, id, &mut trail) { Some(trail) } else { None }
    }

    pub fn remove(&mut self, id: Uuid) -> Option<Item> {
        remove_in(&mut self.items, id)
    }

    /// Insert into a folder (`Some(folder_id)`) or the collection root (`None`).
    /// Returns false if the folder was not found (the item is then dropped).
    pub fn insert(&mut self, parent: Option<Uuid>, item: Item) -> bool {
        match parent {
            None => {
                self.items.push(item);
                true
            }
            Some(pid) => match self.find_mut(pid) {
                Some(Item::Folder(f)) => {
                    f.items.push(item);
                    true
                }
                _ => false,
            },
        }
    }

    /// Insert `item` right after sibling `after` (same parent). Falls back to root push.
    pub fn insert_after(&mut self, after: Uuid, item: Item) {
        fn go(items: &mut Vec<Item>, after: Uuid, item: &mut Option<Item>) {
            if let Some(pos) = items.iter().position(|i| i.id() == after) {
                if let Some(it) = item.take() {
                    items.insert(pos + 1, it);
                }
                return;
            }
            for i in items.iter_mut() {
                if item.is_none() {
                    return;
                }
                if let Item::Folder(f) = i {
                    go(&mut f.items, after, item);
                }
            }
        }
        let mut slot = Some(item);
        go(&mut self.items, after, &mut slot);
        if let Some(it) = slot {
            self.items.push(it);
        }
    }

    /// Move item one position up/down among its siblings.
    pub fn move_item(&mut self, id: Uuid, delta: i32) {
        fn go(items: &mut [Item], id: Uuid, delta: i32) -> bool {
            if let Some(pos) = items.iter().position(|i| i.id() == id) {
                let new = pos as i32 + delta;
                if new >= 0 && (new as usize) < items.len() {
                    items.swap(pos, new as usize);
                }
                return true;
            }
            for i in items.iter_mut() {
                if let Item::Folder(f) = i
                    && go(&mut f.items, id, delta)
                {
                    return true;
                }
            }
            false
        }
        go(&mut self.items, id, delta);
    }

    /// All requests in tree order with their folder trail (top-down).
    pub fn requests(&self) -> Vec<(&Request, Vec<&Folder>)> {
        let mut out = Vec::new();
        walk(&self.items, &mut Vec::new(), &mut out);
        out
    }

    /// Requests under a folder (or the whole collection), with their full folder trail.
    pub fn requests_under(&self, folder: Option<Uuid>) -> Vec<(&Request, Vec<&Folder>)> {
        let all = self.requests();
        match folder {
            None => all,
            Some(fid) => all.into_iter().filter(|(_, trail)| trail.iter().any(|f| f.id == fid)).collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Environment {
    pub id: Uuid,
    pub name: String,
    pub variables: Vec<Variable>,
}

impl Default for Environment {
    fn default() -> Self {
        Self { id: new_id(), name: "New Environment".into(), variables: vec![] }
    }
}

impl Environment {
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into(), ..Default::default() }
    }
}

/// Convert enabled variables into ordered (key, value) pairs.
pub fn vars_to_map(vars: &[Variable]) -> indexmap::IndexMap<String, String> {
    vars.iter().filter(|v| v.enabled && !v.key.is_empty()).map(|v| (v.key.clone(), v.value.clone())).collect()
}

/// Upsert a variable value into a list, keeping order and flags.
pub fn set_var(vars: &mut Vec<Variable>, key: &str, value: &str) {
    if let Some(v) = vars.iter_mut().find(|v| v.key == key) {
        v.value = value.to_string();
        v.enabled = true;
    } else {
        vars.push(Variable::new(key, value));
    }
}

pub fn unset_var(vars: &mut Vec<Variable>, key: &str) {
    vars.retain(|v| v.key != key);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> (Collection, Uuid, Uuid) {
        let mut c = Collection::new("API");
        let mut folder = Folder::new("users");
        let req = Request::new_http("Get user", "GET", "https://example.com/users/1");
        let rid = req.id;
        let fid = folder.id;
        folder.items.push(Item::Request(req));
        c.items.push(Item::Folder(folder));
        c.items.push(Item::Request(Request::new_http("Root", "POST", "https://example.com")));
        (c, fid, rid)
    }

    #[test]
    fn serde_round_trip() {
        let (c, _, _) = sample();
        let json = serde_json::to_string_pretty(&c).unwrap();
        let back: Collection = serde_json::from_str(&json).unwrap();
        assert_eq!(c, back);
    }

    #[test]
    fn request_kind_is_tagged_with_protocol() {
        let r = Request::new("ws", Protocol::WebSocket.new_kind());
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v["protocol"], "websocket");
        let back: Request = serde_json::from_value(v).unwrap();
        assert_eq!(back.kind.protocol(), Protocol::WebSocket);
    }

    #[test]
    fn find_and_ancestors() {
        let (mut c, fid, rid) = sample();
        assert_eq!(c.find_request(rid).unwrap().name, "Get user");
        let anc = c.ancestors(rid).unwrap();
        assert_eq!(anc.len(), 1);
        assert_eq!(anc[0].id, fid);
        c.find_request_mut(rid).unwrap().name = "Renamed".into();
        assert_eq!(c.find(rid).unwrap().name(), "Renamed");
        assert!(c.ancestors(Uuid::new_v4()).is_none());
    }

    #[test]
    fn remove_insert_and_walk() {
        let (mut c, fid, rid) = sample();
        let removed = c.remove(rid).unwrap();
        assert!(c.find(rid).is_none());
        assert!(c.insert(None, removed));
        assert_eq!(c.requests().len(), 2);
        assert_eq!(c.requests_under(Some(fid)).len(), 0);
        let dup = c.find(rid).unwrap().duplicate();
        assert_ne!(dup.id(), rid);
        c.insert_after(rid, dup);
        assert_eq!(c.items.len(), 4);
    }
}
