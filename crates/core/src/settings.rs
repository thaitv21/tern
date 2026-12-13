//! Application settings stored in the OS config directory.

use crate::error::Result;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    #[default]
    Dark,
    Light,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyMode {
    /// Never use a proxy.
    None,
    /// Use the operating system proxy settings (and HTTP(S)_PROXY environment variables).
    #[default]
    System,
    /// Use the custom proxy below.
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyKind {
    #[default]
    Http,
    Https,
    Socks5,
}

impl ProxyKind {
    pub const ALL: [ProxyKind; 3] = [ProxyKind::Http, ProxyKind::Https, ProxyKind::Socks5];
    pub fn label(self) -> &'static str {
        match self {
            ProxyKind::Http => "HTTP",
            ProxyKind::Https => "HTTPS",
            ProxyKind::Socks5 => "SOCKS5",
        }
    }
    pub fn scheme(self) -> &'static str {
        match self {
            ProxyKind::Http => "http",
            ProxyKind::Https => "https",
            // socks5h: resolve host names through the proxy.
            ProxyKind::Socks5 => "socks5h",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProxySettings {
    pub mode: ProxyMode,
    pub kind: ProxyKind,
    pub host: String,
    pub port: u16,
    /// Send `Proxy-Authorization: Basic` credentials.
    pub auth: bool,
    pub username: String,
    pub password: String,
    /// Comma separated hosts that bypass the proxy (`localhost, 127.0.0.1, .internal.example.com`).
    pub bypass: String,
}

impl Default for ProxySettings {
    fn default() -> Self {
        Self {
            mode: ProxyMode::System,
            kind: ProxyKind::Http,
            host: String::new(),
            port: 8080,
            auth: false,
            username: String::new(),
            password: String::new(),
            bypass: "localhost, 127.0.0.1, ::1".into(),
        }
    }
}

impl ProxySettings {
    /// Proxy URL without credentials, when a custom proxy is configured.
    pub fn url(&self) -> Option<String> {
        (self.mode == ProxyMode::Custom && !self.host.trim().is_empty())
            .then(|| format!("{}://{}:{}", self.kind.scheme(), self.host.trim(), self.port))
    }

    /// Whether `host` matches the bypass list (exact, `.suffix` or `*.suffix`).
    pub fn bypasses(&self, host: &str) -> bool {
        let host = host.trim().to_lowercase();
        self.bypass.split([',', ' ', ';']).map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()).any(|rule| {
            if rule == "*" {
                return true;
            }
            let suffix = rule.trim_start_matches('*');
            match suffix.strip_prefix('.') {
                Some(bare) => host.ends_with(suffix) || host == bare,
                None => host == rule,
            }
        })
    }

    /// The custom proxy to use for `host`, if any.
    pub fn for_host(&self, host: &str) -> Option<&ProxySettings> {
        (self.url().is_some() && !self.bypasses(host)).then_some(self)
    }
}

/// Accepts the legacy `"proxy": "http://host:port"` string as well as the new object.
fn de_proxy<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<ProxySettings, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Either {
        New(ProxySettings),
        Legacy(String),
    }
    Ok(match Either::deserialize(d)? {
        Either::New(p) => p,
        Either::Legacy(s) if s.trim().is_empty() => ProxySettings::default(),
        Either::Legacy(s) => {
            let mut p = ProxySettings { mode: ProxyMode::Custom, ..Default::default() };
            let rest = match s.split_once("://") {
                Some((scheme, rest)) => {
                    p.kind = if scheme.starts_with("socks") {
                        ProxyKind::Socks5
                    } else if scheme == "https" {
                        ProxyKind::Https
                    } else {
                        ProxyKind::Http
                    };
                    rest
                }
                None => s.as_str(),
            };
            let rest = rest.trim_end_matches('/');
            match rest.rsplit_once(':') {
                Some((h, port)) if port.parse::<u16>().is_ok() => {
                    p.host = h.to_string();
                    p.port = port.parse().unwrap();
                }
                _ => p.host = rest.to_string(),
            }
            p
        }
    })
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub workspace_path: Option<PathBuf>,
    /// Request timeout in milliseconds; 0 disables the timeout.
    pub timeout_ms: u64,
    pub follow_redirects: bool,
    pub max_redirects: usize,
    pub verify_tls: bool,
    #[serde(deserialize_with = "de_proxy")]
    pub proxy: ProxySettings,
    pub store_cookies: bool,
    pub history_enabled: bool,
    pub script_timeout_ms: u64,
    pub theme: Theme,
    pub ui_scale: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            workspace_path: None,
            timeout_ms: 30_000,
            follow_redirects: true,
            max_redirects: 10,
            verify_tls: true,
            proxy: ProxySettings::default(),
            store_cookies: true,
            history_enabled: true,
            script_timeout_ms: 5_000,
            theme: Theme::Dark,
            ui_scale: 1.0,
        }
    }
}

impl Settings {
    /// Settings file location. `TERN_SETTINGS` overrides it (portable mode, tests).
    pub fn config_path() -> Option<PathBuf> {
        if let Some(p) = std::env::var_os("TERN_SETTINGS") {
            return Some(PathBuf::from(p));
        }
        directories::ProjectDirs::from("dev", "tern", "Tern").map(|d| d.config_dir().join("settings.json"))
    }

    /// Settings file of the app before it was renamed to Tern ("Postman-Rust").
    fn legacy_config_path() -> Option<PathBuf> {
        directories::ProjectDirs::from("dev", "postman-rust", "PostmanRust")
            .map(|d| d.config_dir().join("settings.json"))
    }

    /// Workspace folder of the app before it was renamed (`~/PostmanRust`).
    fn legacy_workspace_path() -> Option<PathBuf> {
        directories::UserDirs::new().map(|u| u.home_dir().join("PostmanRust"))
    }

    pub fn default_workspace_path() -> PathBuf {
        directories::UserDirs::new().map(|u| u.home_dir().join("Tern")).unwrap_or_else(|| PathBuf::from("Tern"))
    }

    pub fn workspace_path(&self) -> PathBuf {
        self.workspace_path.clone().unwrap_or_else(Self::default_workspace_path)
    }

    pub fn load() -> Settings {
        let read = |p: Option<PathBuf>| -> Option<Settings> {
            p.and_then(|p| std::fs::read(p).ok()).and_then(|d| serde_json::from_slice(&d).ok())
        };
        if let Some(s) = read(Self::config_path()) {
            return s;
        }
        // First launch after the rename: keep the old settings and the old workspace folder
        // (data is never moved; the workspace simply stays where it is).
        if std::env::var_os("TERN_SETTINGS").is_some() {
            return Settings::default();
        }
        let mut s = read(Self::legacy_config_path()).unwrap_or_default();
        if s.workspace_path.is_none()
            && let Some(old) = Self::legacy_workspace_path().filter(|p| p.join("workspace.json").exists())
            && !Self::default_workspace_path().exists()
        {
            s.workspace_path = Some(old);
        }
        let _ = s.save();
        s
    }

    pub fn save(&self) -> Result<()> {
        if let Some(p) = Self::config_path() {
            crate::storage::write_json(&p, self)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_settings() {
        let s: Settings = serde_json::from_str(r#"{"proxy": "socks5://10.0.0.1:1080"}"#).unwrap();
        assert_eq!(s.proxy.mode, ProxyMode::Custom);
        assert_eq!(s.proxy.kind, ProxyKind::Socks5);
        assert_eq!(s.proxy.url().unwrap(), "socks5h://10.0.0.1:1080");
        let s: Settings = serde_json::from_str(r#"{"proxy": ""}"#).unwrap();
        assert_eq!(s.proxy.mode, ProxyMode::System);
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
        let p = ProxySettings {
            mode: ProxyMode::Custom,
            host: "proxy".into(),
            bypass: "localhost, *.corp.local".into(),
            ..Default::default()
        };
        assert!(p.bypasses("api.corp.local"));
        assert!(p.bypasses("LOCALHOST"));
        assert!(p.for_host("example.com").is_some());
        assert!(p.for_host("localhost").is_none());
    }
}
