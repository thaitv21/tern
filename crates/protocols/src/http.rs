//! HTTP execution on top of reqwest, with a persistent cookie jar.

use crate::error::{ErrorKind, ProtocolError};
use bytes::Bytes;
use postman_core::resolve::{ResolvedBody, ResolvedHttpRequest, urlencode};
use postman_core::settings::{ProxyMode, ProxySettings, Settings};
use reqwest_cookie_store::{CookieStore, CookieStoreMutex};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub type CookieJar = Arc<CookieStoreMutex>;

#[derive(Clone)]
pub struct HttpClient {
    pub inner: reqwest::Client,
    pub cookies: CookieJar,
    pub timeout: Option<Duration>,
    pub verify_tls: bool,
    /// Proxy configuration, also used by WebSocket/Socket.IO tunnelling.
    pub proxy: ProxySettings,
}

impl HttpClient {
    pub fn new(settings: &Settings, cookies: CookieJar) -> Result<HttpClient, ProtocolError> {
        let mut b = reqwest::Client::builder()
            .user_agent(concat!("PostmanRust/", env!("CARGO_PKG_VERSION")))
            .danger_accept_invalid_certs(!settings.verify_tls)
            .redirect(if settings.follow_redirects {
                reqwest::redirect::Policy::limited(settings.max_redirects.max(1))
            } else {
                reqwest::redirect::Policy::none()
            });
        if settings.store_cookies {
            b = b.cookie_provider(cookies.clone());
        }
        if settings.timeout_ms > 0 {
            b = b.timeout(Duration::from_millis(settings.timeout_ms));
        }
        match settings.proxy.mode {
            ProxyMode::None => b = b.no_proxy(),
            ProxyMode::System => {}
            ProxyMode::Custom => {
                if let Some(url) = settings.proxy.url() {
                    let mut proxy = reqwest::Proxy::all(&url)
                        .map_err(|e| ProtocolError::new(ErrorKind::InvalidUrl, format!("invalid proxy {url}: {e}")))?;
                    if settings.proxy.auth {
                        proxy = proxy.basic_auth(&settings.proxy.username, &settings.proxy.password);
                    }
                    proxy = proxy.no_proxy(reqwest::NoProxy::from_string(&settings.proxy.bypass));
                    b = b.proxy(proxy);
                }
            }
        }
        let inner = b.build()?;
        Ok(HttpClient {
            inner,
            cookies,
            timeout: (settings.timeout_ms > 0).then(|| Duration::from_millis(settings.timeout_ms)),
            verify_tls: settings.verify_tls,
            proxy: settings.proxy.clone(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResponseCookie {
    pub name: String,
    pub value: String,
    pub domain: Option<String>,
    pub path: Option<String>,
    pub expires: Option<String>,
    pub http_only: bool,
    pub secure: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HttpResponse {
    pub status: u16,
    pub status_text: String,
    pub version: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub cookies: Vec<ResponseCookie>,
    #[serde(with = "bytes_b64")]
    pub body: Bytes,
    pub elapsed: Duration,
    /// Body + approximate header size in bytes.
    pub size: u64,
}

mod bytes_b64 {
    use base64::Engine;
    use bytes::Bytes;
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(b: &Bytes, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&base64::engine::general_purpose::STANDARD.encode(b))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Bytes, D::Error> {
        let s = String::deserialize(d)?;
        base64::engine::general_purpose::STANDARD.decode(s).map(Bytes::from).map_err(serde::de::Error::custom)
    }
}

impl HttpResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
    pub fn content_type(&self) -> &str {
        self.header("content-type").unwrap_or("")
    }
    pub fn is_json(&self) -> bool {
        let ct = self.content_type().to_lowercase();
        ct.contains("json") || {
            let t = self.body.iter().find(|b| !b.is_ascii_whitespace());
            matches!(t, Some(b'{') | Some(b'[')) && serde_json::from_slice::<serde_json::Value>(&self.body).is_ok()
        }
    }
    pub fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

async fn build_body(
    rb: reqwest::RequestBuilder,
    req: &ResolvedHttpRequest,
) -> Result<reqwest::RequestBuilder, ProtocolError> {
    Ok(match &req.body {
        ResolvedBody::None => rb,
        ResolvedBody::Bytes(b) => rb.body(b.clone()),
        ResolvedBody::UrlEncoded(fields) => {
            let body =
                fields.iter().map(|(k, v)| format!("{}={}", urlencode(k), urlencode(v))).collect::<Vec<_>>().join("&");
            let rb = if req.has_header("content-type") {
                rb
            } else {
                rb.header("Content-Type", "application/x-www-form-urlencoded")
            };
            rb.body(body)
        }
        ResolvedBody::Multipart(parts) => {
            let mut form = reqwest::multipart::Form::new();
            for p in parts {
                let part = if p.is_file {
                    let data = tokio::fs::read(&p.value).await.map_err(|e| {
                        ProtocolError::new(ErrorKind::Io, format!("cannot read form file `{}`: {e}", p.value))
                    })?;
                    let file_name =
                        Path::new(&p.value).file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
                    let mime = p
                        .content_type
                        .clone()
                        .unwrap_or_else(|| mime_guess::from_path(&p.value).first_or_octet_stream().to_string());
                    reqwest::multipart::Part::bytes(data).file_name(file_name).mime_str(&mime)
                } else {
                    let part = reqwest::multipart::Part::text(p.value.clone());
                    match &p.content_type {
                        Some(ct) => part.mime_str(ct),
                        None => Ok(part),
                    }
                }
                .map_err(|e| ProtocolError::new(ErrorKind::Protocol, format!("invalid content type: {e}")))?;
                form = form.part(p.name.clone(), part);
            }
            rb.multipart(form)
        }
        ResolvedBody::File(path) => {
            let data = tokio::fs::read(path).await.map_err(|e| {
                ProtocolError::new(ErrorKind::Io, format!("cannot read body file `{}`: {e}", path.display()))
            })?;
            rb.body(data)
        }
    })
}

/// Build a reqwest request (shared by plain HTTP and SSE).
pub async fn build_request(
    client: &HttpClient,
    req: &ResolvedHttpRequest,
) -> Result<reqwest::RequestBuilder, ProtocolError> {
    let method = reqwest::Method::from_bytes(req.method.as_bytes())
        .map_err(|_| ProtocolError::new(ErrorKind::Protocol, format!("invalid method `{}`", req.method)))?;
    let url = reqwest::Url::parse(&req.url)
        .map_err(|e| ProtocolError::new(ErrorKind::InvalidUrl, format!("{e}: {}", req.url)))?;
    let mut rb = client.inner.request(method, url);
    for (k, v) in &req.headers {
        let name = reqwest::header::HeaderName::from_bytes(k.as_bytes())
            .map_err(|_| ProtocolError::new(ErrorKind::Protocol, format!("invalid header name `{k}`")))?;
        let value = reqwest::header::HeaderValue::from_str(v)
            .map_err(|_| ProtocolError::new(ErrorKind::Protocol, format!("invalid value for header `{k}`")))?;
        rb = rb.header(name, value);
    }
    build_body(rb, req).await
}

pub async fn execute(client: &HttpClient, req: &ResolvedHttpRequest) -> Result<HttpResponse, ProtocolError> {
    let rb = build_request(client, req).await?;
    let start = Instant::now();
    let resp = rb.send().await?;
    let status = resp.status();
    let version = format!("{:?}", resp.version());
    let url = resp.url().to_string();
    let headers: Vec<(String, String)> = resp
        .headers()
        .iter()
        .map(|(k, v)| (k.to_string(), String::from_utf8_lossy(v.as_bytes()).into_owned()))
        .collect();
    let cookies = resp
        .cookies()
        .map(|c| ResponseCookie {
            name: c.name().to_string(),
            value: c.value().to_string(),
            domain: c.domain().map(String::from),
            path: c.path().map(String::from),
            expires: c.expires().map(|e| format!("{e:?}")),
            http_only: c.http_only(),
            secure: c.secure(),
        })
        .collect();
    let body = resp.bytes().await?;
    let elapsed = start.elapsed();
    let header_size: usize = headers.iter().map(|(k, v)| k.len() + v.len() + 4).sum();
    Ok(HttpResponse {
        status: status.as_u16(),
        status_text: status.canonical_reason().unwrap_or("").to_string(),
        version,
        url,
        headers,
        cookies,
        size: (body.len() + header_size) as u64,
        body,
        elapsed,
    })
}

pub fn new_cookie_jar() -> CookieJar {
    Arc::new(CookieStoreMutex::new(CookieStore::default()))
}

/// Load a persisted jar; returns an empty jar when missing or invalid.
pub fn load_cookies(path: &Path) -> CookieJar {
    let store = std::fs::File::open(path)
        .ok()
        .and_then(|f| cookie_store::serde::json::load_all(std::io::BufReader::new(f)).ok())
        .unwrap_or_default();
    Arc::new(CookieStoreMutex::new(store))
}

pub fn save_cookies(jar: &CookieJar, path: &Path) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut buf = Vec::new();
    {
        let store = jar.lock().map_err(|_| std::io::Error::other("cookie store poisoned"))?;
        cookie_store::serde::json::save_incl_expired_and_nonpersistent(&store, &mut buf)
            .map_err(|e| std::io::Error::other(e.to_string()))?;
    }
    std::fs::write(path, buf)
}

#[derive(Debug, Clone, PartialEq)]
pub struct StoredCookie {
    pub domain: String,
    pub path: String,
    pub name: String,
    pub value: String,
    pub expires: String,
    pub secure: bool,
    pub http_only: bool,
}

pub fn list_cookies(jar: &CookieJar) -> Vec<StoredCookie> {
    let Ok(store) = jar.lock() else { return vec![] };
    let mut out: Vec<StoredCookie> = store
        .iter_unexpired()
        .map(|c| StoredCookie {
            domain: c.domain().unwrap_or("").to_string(),
            path: c.path().unwrap_or("/").to_string(),
            name: c.name().to_string(),
            value: c.value().to_string(),
            expires: c.expires_datetime().map(|d| d.to_string()).unwrap_or_else(|| "Session".into()),
            secure: c.secure().unwrap_or(false),
            http_only: c.http_only().unwrap_or(false),
        })
        .collect();
    out.sort_by(|a, b| (&a.domain, &a.name).cmp(&(&b.domain, &b.name)));
    out
}

pub fn remove_cookie(jar: &CookieJar, domain: &str, path: &str, name: &str) {
    if let Ok(mut store) = jar.lock() {
        store.remove(domain, path, name);
    }
}

pub fn clear_cookies(jar: &CookieJar, domain: Option<&str>) {
    if let Ok(mut store) = jar.lock() {
        match domain {
            None => store.clear(),
            Some(d) => {
                let victims: Vec<(String, String, String)> = store
                    .iter_any()
                    .filter(|c| c.domain() == Some(d))
                    .map(|c| (d.to_string(), c.path().unwrap_or("/").to_string(), c.name().to_string()))
                    .collect();
                for (d, p, n) in victims {
                    store.remove(&d, &p, &n);
                }
            }
        }
    }
}
