use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::preview::{format_image_preview, format_uri_preview, normalize_text_preview};

pub const MAX_CAPTURE_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_HISTORY_ITEMS: usize = 250;

#[derive(Debug, Clone)]
pub struct CapturedItem {
    pub created_at: i64,
    pub kind: String,
    pub target: String,
    pub preview: String,
    pub digest: String,
    pub size_bytes: usize,
    pub source_app: String,
    pub source_title: String,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryItem {
    pub id: i64,
    pub created_at: i64,
    pub kind: String,
    #[serde(default)]
    pub target: String,
    pub preview: String,
    pub size_bytes: usize,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub source_app: String,
    #[serde(default)]
    pub source_title: String,
    #[serde(default)]
    pub snippet_trigger: String,
    #[serde(default)]
    pub slot: Option<u8>,
}

#[derive(Debug, Clone)]
pub struct StoredItem {
    pub target: String,
    pub data: Vec<u8>,
}

impl CapturedItem {
    pub fn from_target(target: &str, data: Vec<u8>) -> Option<Self> {
        Self::from_target_with_source(target, data, "", "")
    }

    pub fn from_target_with_source(
        target: &str,
        data: Vec<u8>,
        source_app: &str,
        source_title: &str,
    ) -> Option<Self> {
        if data.is_empty() || data.len() > MAX_CAPTURE_BYTES {
            return None;
        }

        let kind = classify_kind(target).to_string();
        let preview = build_preview(&kind, target, &data);
        let digest = digest_bytes(target, &data);

        Some(Self {
            created_at: now_unix(),
            kind,
            target: target.to_string(),
            preview,
            digest,
            size_bytes: data.len(),
            source_app: source_app.to_string(),
            source_title: source_title.to_string(),
            data,
        })
    }
}

impl HistoryItem {
    pub fn menu_line(&self) -> String {
        format!("{}\t[{}] {}", self.id, kind_tag(&self.kind), self.preview)
    }
}

pub fn kind_tag(kind: &str) -> &'static str {
    match kind {
        "text" => "txt",
        "html" => "html",
        "uris" => "uri",
        "files" => "file",
        "image" => "img",
        _ => "bin",
    }
}

fn classify_kind(target: &str) -> &'static str {
    match target {
        "x-special/gnome-copied-files" => "files",
        "text/uri-list" => "uris",
        "text/html" => "html",
        _ if target.starts_with("image/") => "image",
        _ => "text",
    }
}

fn build_preview(kind: &str, target: &str, data: &[u8]) -> String {
    match kind {
        "files" | "uris" => format_uri_preview(data),
        "image" => format_image_preview(target, data.len()),
        "html" | "text" => {
            let text = String::from_utf8_lossy(data);
            normalize_text_preview(&text)
        }
        _ => format!("Binary clipboard item ({} bytes)", data.len()),
    }
}

fn digest_bytes(target: &str, data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(target.as_bytes());
    hasher.update([0]);
    hasher.update(data);
    hex::encode(hasher.finalize())
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or_default()
}
