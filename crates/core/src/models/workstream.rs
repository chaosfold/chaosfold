use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const MAX_WORKSTREAM_CAUTIONS: usize = 5;
pub const MAX_WORKSTREAM_CAUTION_CHARS: usize = 160;

/// Normalize, deduplicate (case-insensitively), cap length (`<= 160` chars), and retain
/// the latest `<= 5` non-empty workstream cautions.
pub fn normalize_workstream_cautions(items: Vec<String>) -> Vec<String> {
    let mut cleaned: Vec<String> = Vec::new();
    for raw in items {
        let trimmed = raw
            .trim()
            .trim_start_matches(['-', '*', '•', ' '])
            .trim();
        if trimmed.is_empty() {
            continue;
        }
        let capped: String = trimmed.chars().take(MAX_WORKSTREAM_CAUTION_CHARS).collect();
        let lower = capped.to_lowercase();
        cleaned.retain(|existing| existing.to_lowercase() != lower);
        cleaned.push(capped);
    }
    if cleaned.len() > MAX_WORKSTREAM_CAUTIONS {
        let drop_n = cleaned.len() - MAX_WORKSTREAM_CAUTIONS;
        cleaned.drain(0..drop_n);
    }
    cleaned
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Workstream {
    pub id: String,
    pub scope_id: String,
    pub slug: String,
    pub title: String,
    pub status: String,
    pub goal: String,
    pub current_state: String,
    #[serde(default)]
    pub cautions: Vec<String>,
    #[serde(default)]
    pub decisions: Vec<String>,
    #[serde(default)]
    pub blockers: Vec<String>,
    #[serde(default)]
    pub open_questions: Vec<String>,
    #[serde(default)]
    pub next_steps: Vec<String>,
    #[serde(default)]
    pub touched_files: Vec<String>,
    #[serde(default)]
    pub provenance: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_workstream_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_todo_id: Option<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub linked_asset_uris: Vec<String>,
    #[serde(default)]
    pub pinned: bool,
    pub repo_refs: Vec<String>,
    pub canvas_layout: Value,
    pub revision: String,
    pub created_at: String,
    pub updated_at: String,
}

pub fn is_closed_workstream_status(status: &str) -> bool {
    matches!(status, "done" | "completed" | "archived")
}

pub fn extract_ws_parent_id(prov: &Value) -> Option<String> {
    prov.get("parent_workstream_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

pub fn extract_ws_parent_todo_id(prov: &Value) -> Option<String> {
    prov.get("parent_todo_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

pub fn extract_ws_depends_on(prov: &Value) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    prov.get("depends_on")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && seen.insert((*s).to_string()))
        .map(ToString::to_string)
        .collect()
}

pub fn write_ws_dag_provenance(
    prov: &mut Value,
    parent_workstream_id: Option<&str>,
    parent_todo_id: Option<&str>,
    depends_on: &[String],
) {
    if !prov.is_object() {
        *prov = serde_json::json!({});
    }
    let obj = prov.as_object_mut().expect("provenance object");
    match parent_workstream_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(pid) => {
            obj.insert("parent_workstream_id".into(), Value::String(pid.to_string()));
        }
        None => {
            obj.remove("parent_workstream_id");
        }
    }
    match parent_todo_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(tid) => {
            obj.insert("parent_todo_id".into(), Value::String(tid.to_string()));
        }
        None => {
            obj.remove("parent_todo_id");
        }
    }
    if depends_on.is_empty() {
        obj.remove("depends_on");
    } else {
        obj.insert(
            "depends_on".into(),
            Value::Array(depends_on.iter().cloned().map(Value::String).collect()),
        );
    }
}

pub fn extract_ws_pinned(prov: &Value) -> bool {
    prov.get("pinned").and_then(Value::as_bool).unwrap_or(false)
}

pub fn normalize_ws_stage_label(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    trimmed.chars().take(64).collect()
}

pub fn extract_ws_stage(prov: &Value) -> Option<String> {
    prov.get("stage")
        .and_then(Value::as_str)
        .map(normalize_ws_stage_label)
        .filter(|s| !s.is_empty())
}

pub fn write_ws_pinned_provenance(prov: &mut Value, pinned: bool) {
    if !prov.is_object() {
        *prov = serde_json::json!({});
    }
    let obj = prov.as_object_mut().expect("provenance object");
    if pinned {
        obj.insert("pinned".into(), Value::Bool(true));
    } else {
        obj.remove("pinned");
    }
}

/// Canonical brand-neutral URI scheme for structured datasets (`data://ws/...`, `data://shared/...`).
pub const DATA_URI_SCHEME: &str = "data://";

pub fn is_structured_data_uri(uri: &str) -> bool {
    uri.starts_with(DATA_URI_SCHEME)
}

pub fn is_ws_data_uri(uri: &str) -> bool {
    uri.starts_with("data://ws/")
}

pub fn strip_structured_data_scheme(uri: &str) -> Option<&str> {
    uri.strip_prefix(DATA_URI_SCHEME)
}

pub fn extract_ws_linked_asset_uris(prov: &Value) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    prov.get("linked_asset_uris")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && seen.insert((*s).to_string()))
        .map(ToString::to_string)
        .collect()
}

pub fn write_ws_linked_assets_provenance(prov: &mut Value, linked_asset_uris: &[String]) {
    if !prov.is_object() {
        *prov = serde_json::json!({});
    }
    let obj = prov.as_object_mut().expect("provenance object");
    let mut seen = std::collections::HashSet::new();
    let normalized: Vec<Value> = linked_asset_uris
        .iter()
        .map(|u| u.trim())
        .filter(|u| !u.is_empty() && seen.insert((*u).to_string()))
        .map(|u| Value::String(u.to_string()))
        .collect();
    if normalized.is_empty() {
        obj.remove("linked_asset_uris");
    } else {
        obj.insert("linked_asset_uris".into(), Value::Array(normalized));
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkstreamRef {
    pub id: String,
    pub workstream_id: String,
    pub name: String,
    pub description: String,
    pub kind: String,
    pub content_md: String,
    #[serde(default)]
    pub metadata: Value,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TodoAttachment {
    pub blob_file: String,
    pub filename: String,
    pub mime_type: String,
    pub byte_size: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub local_path: String,
}

pub fn detect_image_mime(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some(("image/png", "png"));
    }
    if bytes.starts_with(b"\xFF\xD8\xFF") {
        return Some(("image/jpeg", "jpg"));
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(("image/webp", "webp"));
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some(("image/gif", "gif"));
    }
    None
}

pub fn mime_for_valid_image_blob_file(blob_file: &str) -> Option<&'static str> {
    let (hash, ext) = blob_file.split_once('.')?;
    if hash.len() != 64 {
        return None;
    }
    for b in hash.bytes() {
        if !matches!(b, b'0'..=b'9' | b'a'..=b'f') {
            return None;
        }
    }
    match ext {
        "png" => Some("image/png"),
        "jpg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        _ => None,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Todo {
    pub id: String,
    pub scope_id: String,
    pub workstream_id: Option<String>,
    pub title: String,
    pub description: String,
    pub status: String,
    pub priority: i32,
    pub due_at: Option<String>,
    pub source: String,
    pub blocker_reason: String,
    pub tags: Vec<String>,
    #[serde(default)]
    pub attachments: Vec<TodoAttachment>,
    pub revision: String,
    pub created_at: String,
    pub updated_at: String,
}
