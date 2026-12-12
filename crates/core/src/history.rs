//! Request history stored as JSON lines in `.local/history.jsonl`.

use crate::error::Result;
use crate::model::Request;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub const MAX_ENTRIES: usize = 1000;
const COMPACT_AT: usize = 1200;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: Uuid,
    pub at: DateTime<Utc>,
    pub request: Request,
    #[serde(default)]
    pub status: Option<u16>,
    #[serde(default)]
    pub elapsed_ms: u64,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub error: Option<String>,
}

impl HistoryEntry {
    pub fn new(request: Request) -> Self {
        Self { id: Uuid::new_v4(), at: Utc::now(), request, status: None, elapsed_ms: 0, size: 0, error: None }
    }
}

#[derive(Debug, Default)]
pub struct History {
    path: PathBuf,
    entries: Vec<HistoryEntry>,
}

impl History {
    pub fn open(local_dir: &Path) -> History {
        let path = local_dir.join("history.jsonl");
        let entries = fs::read_to_string(&path)
            .map(|s| s.lines().filter_map(|l| serde_json::from_str(l).ok()).collect())
            .unwrap_or_default();
        History { path, entries }
    }

    /// Oldest first.
    pub fn entries(&self) -> &[HistoryEntry] {
        &self.entries
    }

    pub fn append(&mut self, entry: HistoryEntry) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let line = serde_json::to_string(&entry)?;
        self.entries.push(entry);
        if self.entries.len() >= COMPACT_AT {
            let drop = self.entries.len() - MAX_ENTRIES;
            self.entries.drain(..drop);
            self.rewrite()
        } else {
            let mut f = OpenOptions::new().create(true).append(true).open(&self.path)?;
            writeln!(f, "{line}")?;
            Ok(())
        }
    }

    pub fn remove(&mut self, id: Uuid) -> Result<()> {
        self.entries.retain(|e| e.id != id);
        self.rewrite()
    }

    pub fn clear(&mut self) -> Result<()> {
        self.entries.clear();
        self.rewrite()
    }

    fn rewrite(&self) -> Result<()> {
        let mut out = String::new();
        for e in &self.entries {
            out.push_str(&serde_json::to_string(e)?);
            out.push('\n');
        }
        let tmp = self.path.with_extension("tmp~");
        fs::write(&tmp, out)?;
        fs::rename(tmp, &self.path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_and_persists() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = History::open(dir.path());
        for i in 0..COMPACT_AT {
            h.append(HistoryEntry::new(Request::new_http(format!("r{i}"), "GET", "http://h"))).unwrap();
        }
        assert_eq!(h.entries().len(), MAX_ENTRIES);
        let h2 = History::open(dir.path());
        assert_eq!(h2.entries().len(), MAX_ENTRIES);
        assert_eq!(h2.entries().last().unwrap().request.name, format!("r{}", COMPACT_AT - 1));
    }
}
