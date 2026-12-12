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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub workspace_path: Option<PathBuf>,
    /// Request timeout in milliseconds; 0 disables the timeout.
    pub timeout_ms: u64,
    pub follow_redirects: bool,
    pub max_redirects: usize,
    pub verify_tls: bool,
    /// e.g. `http://127.0.0.1:8080`; empty = system/none.
    pub proxy: String,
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
            proxy: String::new(),
            store_cookies: true,
            history_enabled: true,
            script_timeout_ms: 5_000,
            theme: Theme::Dark,
            ui_scale: 1.0,
        }
    }
}

impl Settings {
    pub fn config_path() -> Option<PathBuf> {
        directories::ProjectDirs::from("dev", "postman-rust", "PostmanRust")
            .map(|d| d.config_dir().join("settings.json"))
    }

    pub fn default_workspace_path() -> PathBuf {
        directories::UserDirs::new()
            .map(|u| u.home_dir().join("PostmanRust"))
            .unwrap_or_else(|| PathBuf::from("PostmanRust"))
    }

    pub fn workspace_path(&self) -> PathBuf {
        self.workspace_path.clone().unwrap_or_else(Self::default_workspace_path)
    }

    pub fn load() -> Settings {
        Self::config_path()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|d| serde_json::from_slice(&d).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<()> {
        if let Some(p) = Self::config_path() {
            crate::storage::write_json(&p, self)?;
        }
        Ok(())
    }
}
