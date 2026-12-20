use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum EdgeKind {
    LoadNext,
    Related,
    Supersedes,
    Abstracts,
    SubsumedBy,
    GovernsAsset,
    RoutesSkill,
}

impl EdgeKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::LoadNext => "load_next",
            Self::Related => "related",
            Self::Supersedes => "supersedes",
            Self::Abstracts => "abstracts",
            Self::SubsumedBy => "subsumed_by",
            Self::GovernsAsset => "governs_asset",
            Self::RoutesSkill => "routes_skill",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "load_next" => Some(Self::LoadNext),
            "related" => Some(Self::Related),
            "supersedes" => Some(Self::Supersedes),
            "abstracts" => Some(Self::Abstracts),
            "subsumed_by" => Some(Self::SubsumedBy),
            "governs_asset" => Some(Self::GovernsAsset),
            "routes_skill" => Some(Self::RoutesSkill),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum MemorySetField {
    Tags,
    Aliases,
    RelatedFiles,
    RelatedSymbols,
    SourceLearningIds,
    RecentConfirmationIds,
    WhenCues,
}

impl MemorySetField {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Tags => "tags",
            Self::Aliases => "aliases",
            Self::RelatedFiles => "related_files",
            Self::RelatedSymbols => "related_symbols",
            Self::SourceLearningIds => "source_learning_ids",
            Self::RecentConfirmationIds => "recent_confirmation_ids",
            Self::WhenCues => "when_cues",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "tags" => Some(Self::Tags),
            "aliases" => Some(Self::Aliases),
            "related_files" => Some(Self::RelatedFiles),
            "related_symbols" => Some(Self::RelatedSymbols),
            "source_learning_ids" => Some(Self::SourceLearningIds),
            "recent_confirmation_ids" => Some(Self::RecentConfirmationIds),
            "when_cues" => Some(Self::WhenCues),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FreshnessAssessment {
    pub profile: String,
    pub window: String,
    pub age_hours: Option<f64>,
    pub freshness: String,   // fresh | contextual | stale
    pub use_posture: String, // normal | skeptical
    pub guidance: String,
}

pub fn assess_freshness(profile: &str, last_updated_at: &str, now: DateTime<Utc>) -> FreshnessAssessment {
    let parsed = DateTime::parse_from_rfc3339(last_updated_at)
        .ok()
        .map(|dt| dt.with_timezone(&Utc));
    let age_hours = parsed.map(|dt| {
        let secs = (now - dt).num_seconds().max(0) as f64;
        (secs / 3600.0 * 10.0).round() / 10.0
    });

    match profile {
        "conceptual" => FreshnessAssessment {
            profile: "conceptual".to_string(),
            window: "on-suspicion".to_string(),
            age_hours,
            freshness: "contextual".to_string(),
            use_posture: "normal".to_string(),
            guidance: "conceptual memories do not expire by age alone; use normally and correct only on contradiction".to_string(),
        },
        "code-env" => {
            let stale = age_hours.map(|h| h > 24.0).unwrap_or(true);
            FreshnessAssessment {
                profile: "code-env".to_string(),
                window: "24h".to_string(),
                age_hours,
                freshness: if stale { "stale" } else { "fresh" }.to_string(),
                use_posture: if stale { "skeptical" } else { "normal" }.to_string(),
                guidance: if stale {
                    "older than 24h; verify against live code or runtime before relying on it".to_string()
                } else {
                    "within 24h code-env window; spot-check if high stakes".to_string()
                },
            }
        }
        _ => {
            let stale = age_hours.map(|h| h > 168.0).unwrap_or(true);
            FreshnessAssessment {
                profile: "workflow".to_string(),
                window: "7d".to_string(),
                age_hours,
                freshness: if stale { "stale" } else { "fresh" }.to_string(),
                use_posture: if stale { "skeptical" } else { "normal" }.to_string(),
                guidance: if stale {
                    "older than 7d; use with skepticism and correct if current workflow disagrees".to_string()
                } else {
                    "within 7d workflow window; use normally".to_string()
                },
            }
        }
    }
}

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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryEdge {
    pub src_id: String,
    pub kind: EdgeKind,
    pub dst_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryConflictBranch {
    pub op_id: String,
    pub replica_id: String,
    pub hlc_sort: String,
    pub base_op_id: String,
    pub updated_at: String,
    pub title: String,
    pub description: String,
    pub body: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryRecord {
    pub id: String,
    pub scope_id: String,
    pub key: String,
    pub name: String,
    pub title: String,
    pub layer: String,
    pub status: String,
    pub is_init: bool,
    pub freshness_profile: String,
    pub description: String,
    pub body: String,
    pub pattern_key: String,
    pub component: String,
    pub kind: String,
    pub stage: String,
    pub actionability: String,
    pub recurrence_count: i64,
    pub last_updated_at: String,
    pub last_confirmed_at: Option<String>,
    pub verification_status: String,
    pub provenance: Value,
    pub tags: Vec<String>,
    pub aliases: Vec<String>,
    pub related_files: Vec<String>,
    pub related_symbols: Vec<String>,
    pub source_learning_ids: Vec<String>,
    pub recent_confirmation_ids: Vec<String>,
    pub edges: Vec<MemoryEdge>,
    #[serde(default)]
    pub conflict_branches: Vec<MemoryConflictBranch>,
    pub revision: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LearningRecord {
    pub id: String,
    pub scope_id: String,
    pub external_dl_id: Option<String>,
    pub timestamp: String,
    pub source_workstream_id: Option<String>,
    pub source_slug: String,
    pub source_sections: String,
    pub learning_type: String,
    pub pattern_key: String,
    pub summary: String,
    pub details: String,
    pub why_reusable: String,
    pub suggested_targets: Vec<String>,
    pub related_files: Vec<String>,
    pub see_also: String,
    pub status: String,
    pub promoted_memory_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineEvent {
    pub id: String,
    pub scope_id: String,
    pub timestamp: String,
    pub workstream_id: Option<String>,
    pub todo_id: Option<String>,
    pub kind: String,
    pub summary: String,
    pub details: String,
    pub files: Vec<String>,
    pub commit_sha: String,
    pub metadata: Value,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct AssetDescriptor {
    /// "collection" (homogeneous partitioned dataset) | "artifact" (standalone file/doc)
    #[serde(default)]
    pub granularity: String,
    /// "auto_indexed" (CPU probe only) | "described" (semantic Data Card populated)
    #[serde(default)]
    pub catalog_status: String,
    /// Positive routing hint telling agents WHEN to cite or query this asset
    #[serde(default)]
    pub when_to_use: String,
    /// Negative boundary telling agents when NOT to use this asset
    #[serde(default)]
    pub not_for: String,
    /// Multilingual white-box search aliases (e.g. ["metrics-summary", "1min metrics"])
    #[serde(default)]
    pub aliases: Vec<String>,
    /// Domain entities / services / topics linked to this asset
    #[serde(default)]
    pub entities: Vec<String>,
    /// Cheapest recommended read/query pattern (e.g. "query_sql on service_metrics")
    #[serde(default)]
    pub access_recipe: String,
    /// Data span / partition coverage note (e.g. "2025-01..2026-01, 128 services")
    #[serde(default)]
    pub coverage: String,
    /// Multi-level logical category path in the Data Panel Virtual Tree
    /// (e.g. "Analytics/Telemetry/Minute Rollups"). Purely logical — never moves physical files.
    #[serde(default)]
    pub virtual_path: String,
}

/// Normalize a multi-level logical virtual folder path (e.g. " / Analytics // Series / " -> "Analytics/Series").
pub fn normalize_virtual_path(raw: &str) -> String {
    raw.split(['/', '\\'])
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "." && *s != "..")
        .collect::<Vec<_>>()
        .join("/")
}

/// Return `true` when an asset or skill `verification_status` represents an inactive lifecycle
/// state (`"disabled"` or `"deprecated"`).
pub fn is_asset_inactive(verification_status: &str) -> bool {
    matches!(verification_status, "disabled" | "deprecated")
}

impl AssetDescriptor {
    pub fn normalized(mut self, kind: &str, object_count: i64, description: &str) -> Self {
        let g = self.granularity.trim().to_ascii_lowercase();
        self.granularity = if g == "collection" || g == "artifact" {
            g
        } else if matches!(kind, "parquet_dataset" | "external_prefix" | "sqlite_table")
            || object_count > 1
        {
            "collection".to_string()
        } else {
            "artifact".to_string()
        };

        let has_semantic = !self.when_to_use.trim().is_empty()
            || !self.access_recipe.trim().is_empty()
            || !self.aliases.is_empty()
            || !self.entities.is_empty()
            || (kind == "skill" && !description.trim().is_empty());

        let cs = self.catalog_status.trim().to_ascii_lowercase();
        self.catalog_status = if cs == "described" || cs == "auto_indexed" {
            cs
        } else if has_semantic {
            "described".to_string()
        } else {
            "auto_indexed".to_string()
        };
        self.virtual_path = normalize_virtual_path(&self.virtual_path);
        self
    }
}

/// Recursive virtual directory node synthesized from logical `virtual_path` metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VirtualTreeNode {
    pub name: String,
    pub path: String,
    pub asset_count: usize,
    pub described_count: usize,
    pub children: Vec<VirtualTreeNode>,
    pub assets: Vec<AssetRecord>,
}

/// Local ephemeral record of an unindexed data file touched by an agent via PostToolUse hooks.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AssetCandidateRecord {
    pub path: String,
    pub kind_hint: String,
    pub ext: String,
    pub byte_size: i64,
    pub first_seen_at: String,
    pub last_seen_at: String,
    pub seen_count: i64,
    pub session_id: String,
    pub cwd: String,
    pub suggested_virtual_path: String,
    pub status: String,
}

/// Derive a human-friendly fallback virtual folder path when an asset has not yet been
/// explicitly assigned a `virtual_path`. Avoids collapsing macOS local paths into `"file / Users"`.
pub fn fallback_virtual_path(
    uri: &str,
    kind: &str,
    mount_name: &str,
    source_url: &str,
    remote_prefix: &str,
    tags: &[String],
    entities: &[String],
) -> String {
    if kind == "skill" {
        let rest = uri.strip_prefix("skill://").unwrap_or("");
        let ns = rest.split('/').find(|s| !s.is_empty()).unwrap_or("");
        return if ns.is_empty() {
            "Skills".to_string()
        } else {
            format!("Skills/{}", ns)
        };
    }
    if kind == "sqlite_table" {
        return "Crystallized Tables".to_string();
    }
    if let Some(tag) = tags.iter().find(|t| !t.trim().is_empty()) {
        return normalize_virtual_path(&format!("Tagged/{}", tag));
    }
    if let Some(ent) = entities.iter().find(|e| !e.trim().is_empty()) {
        return normalize_virtual_path(&format!("Entities/{}", ent));
    }
    let lower_src = source_url.to_lowercase();
    if lower_src.starts_with("s3://") || lower_src.contains(".s3.") {
        let top = remote_prefix
            .split('/')
            .find(|s| !s.is_empty())
            .unwrap_or("");
        return if top.is_empty() {
            "Cloud S3".to_string()
        } else {
            normalize_virtual_path(&format!("Cloud S3/{}", top))
        };
    }
    if mount_name == "local_fs" || !remote_prefix.is_empty() {
        let raw_path = if !remote_prefix.is_empty() {
            remote_prefix
        } else {
            source_url.strip_prefix("file://").unwrap_or(source_url)
        };
        let parent = meaningful_local_parent(raw_path);
        return if parent.is_empty() {
            "Uncategorized/Local".to_string()
        } else {
            normalize_virtual_path(&format!("Uncategorized/Local/{}", parent))
        };
    }
    "Uncategorized".to_string()
}

fn meaningful_local_parent(raw_path: &str) -> String {
    let trimmed = raw_path.trim().trim_end_matches('/');
    let mut parts: Vec<&str> = trimmed
        .split(['/', '\\'])
        .filter(|s| !s.is_empty())
        .collect();
    // Strip leading `/Users/<name>` or `/home/<name>` so local folders never collapse under `Users`.
    if parts.len() >= 2 && (parts[0] == "Users" || parts[0] == "home") {
        parts.drain(0..2);
    }
    // Drop the final filename when it looks like a file (has an extension) and at least one parent exists.
    if parts.len() >= 2 && parts.last().map(|s| s.contains('.')).unwrap_or(false) {
        parts.pop();
    }
    let start = parts.len().saturating_sub(2);
    parts[start..].join("/")
}

/// Effective logical virtual path for an asset (explicit `virtual_path` or clean fallback).
pub fn effective_virtual_path(asset: &AssetRecord) -> String {
    let norm = normalize_virtual_path(&asset.descriptor.virtual_path);
    if !norm.is_empty() {
        return norm;
    }
    fallback_virtual_path(
        &asset.uri,
        &asset.kind,
        &asset.mount_name,
        &asset.source_url,
        &asset.remote_prefix,
        &asset.tags,
        &asset.descriptor.entities,
    )
}

fn tokenize_path_hints(raw: &str) -> Vec<String> {
    raw.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| s.chars().count() >= 2)
        .map(|s| s.to_string())
        .collect()
}

/// Suggest a virtual directory path by matching against existing folders first, then falling back
/// to a clean path-derived classification.
pub fn suggest_virtual_path(
    source_url: &str,
    kind: &str,
    tags: &[String],
    existing_folders: &[String],
) -> String {
    let mut needle_tokens = tokenize_path_hints(source_url);
    for t in tags {
        needle_tokens.extend(tokenize_path_hints(t));
    }
    let mut best: Option<(usize, usize, String)> = None;
    for folder in existing_folders {
        let norm = normalize_virtual_path(folder);
        if norm.is_empty() || norm.starts_with("Uncategorized") {
            continue;
        }
        let f_tokens = tokenize_path_hints(&norm);
        let hits = f_tokens
            .iter()
            .filter(|ft| needle_tokens.iter().any(|nt| nt == *ft))
            .count();
        if hits > 0 {
            let depth = norm.split('/').count();
            let candidate = (hits, depth, norm);
            if best.as_ref().map(|b| (candidate.0, candidate.1) > (b.0, b.1)).unwrap_or(true) {
                best = Some(candidate);
            }
        }
    }
    if let Some((_, _, matched)) = best {
        return matched;
    }
    let prefix = source_url.strip_prefix("file://").unwrap_or(source_url);
    fallback_virtual_path("", kind, "local_fs", source_url, prefix, tags, &[])
}

#[derive(Default)]
struct TreeBuilder {
    children: std::collections::BTreeMap<String, TreeBuilder>,
    assets: Vec<AssetRecord>,
}

impl TreeBuilder {
    fn insert(&mut self, segments: &[&str], asset: AssetRecord) {
        if let Some((first, rest)) = segments.split_first() {
            self.children
                .entry((*first).to_string())
                .or_default()
                .insert(rest, asset);
        } else {
            self.assets.push(asset);
        }
    }

    fn finish(self, name: String, path: String, folders: &mut Vec<String>) -> VirtualTreeNode {
        if !path.is_empty() {
            folders.push(path.clone());
        }
        let mut child_nodes = Vec::with_capacity(self.children.len());
        let mut asset_count = self.assets.len();
        let mut described_count = self
            .assets
            .iter()
            .filter(|a| a.descriptor.catalog_status == "described")
            .count();
        for (child_name, child_builder) in self.children {
            let child_path = if path.is_empty() {
                child_name.clone()
            } else {
                format!("{}/{}", path, child_name)
            };
            let node = child_builder.finish(child_name, child_path, folders);
            asset_count += node.asset_count;
            described_count += node.described_count;
            child_nodes.push(node);
        }
        let mut assets = self.assets;
        assets.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase()));
        VirtualTreeNode {
            name,
            path,
            asset_count,
            described_count,
            children: child_nodes,
            assets,
        }
    }
}

/// Build a deterministic multi-level Virtual Directory Tree from a flat list of assets.
/// Returns `(root_node, sorted_folder_paths, unclassified_count)`.
pub fn build_virtual_tree(assets: &[AssetRecord]) -> (VirtualTreeNode, Vec<String>, usize) {
    let mut root_builder = TreeBuilder::default();
    let mut unclassified_count = 0usize;
    for asset in assets {
        if asset.descriptor.virtual_path.trim().is_empty() {
            unclassified_count += 1;
        }
        let eff = effective_virtual_path(asset);
        let segs: Vec<&str> = eff.split('/').filter(|s| !s.is_empty()).collect();
        root_builder.insert(&segs, asset.clone());
    }
    let mut folders = Vec::new();
    let root = root_builder.finish("/".to_string(), String::new(), &mut folders);
    folders.sort();
    folders.dedup();
    (root, folders, unclassified_count)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssetRecord {
    pub id: String,
    pub scope_id: String,
    pub uri: String,
    pub title: String,
    pub description: String,
    pub kind: String,
    pub storage_mode: String,
    pub source_url: String,
    pub mount_name: String,
    pub remote_prefix: String,
    pub local_blob_sha256: String,
    pub mime_type: String,
    pub byte_size: i64,
    pub object_count: i64,
    pub etag: String,
    pub schema: Value,
    #[serde(default)]
    pub descriptor: AssetDescriptor,
    pub current_version: String,
    pub tags: Vec<String>,
    pub derived_from: Vec<String>,
    pub provenance: Value,
    pub verification_status: String,
    pub revision: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecipeRecord {
    pub id: String,
    pub scope_id: String,
    pub uri: String,
    pub title: String,
    pub description: String,
    pub tier: String,
    pub version: i32,
    pub body: String,
    pub input_assets: Vec<String>,
    pub output_asset: String,
    pub assertions: Value,
    pub last_run_at: Option<String>,
    pub last_run_status: String,
    pub provenance: Value,
    pub verification_status: String,
    pub revision: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HydratedCacheEntry {
    pub cache_key: String,
    pub asset_id: String,
    pub source_url: String,
    pub bucket: String,
    pub object_key: String,
    pub etag: String,
    pub rel_path: String,
    pub byte_size: i64,
    pub pinned: bool,
    pub created_at: String,
    pub last_accessed_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TranscriptChunkSyncRecord {
    pub chunk_id: String,
    pub session_id: String,
    pub blob_rel_path: String,
    pub blake3_hash: String,
    pub indexed_local: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvalCaseRecord {
    pub id: String,
    pub scope_id: String,
    pub case_id: String,
    pub suite: String,
    pub case_type: String,
    pub status: String,
    pub description: String,
    pub question: String,
    pub active_answer_id: String,
    pub current_answer: Value,
    pub answer_history: Value,
    pub evidence: Value,
    pub diagnostics: Value,
    pub tags: Vec<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecallTraceRecord {
    pub trace_id: String,
    pub session_id: Option<String>,
    pub question: String,
    pub steps: Vec<Value>,
    pub outcome: String,
    pub notes: String,
    pub missing_target: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReflectionProposal {
    pub id: String,
    pub scope_id: String,
    pub kind: String, // add_alias | add_edge | update_description | promote_learning | merge_memory | fix_stale | supersede_memory | prune_memory
    pub status: String, // pending | applied | rejected
    pub title: String,
    pub rationale: String,
    pub target_memory_key: String,
    pub payload: Value,
    pub source_trace_ids: Vec<String>,
    pub source_learning_ids: Vec<String>,
    #[serde(default)]
    pub source_turn_refs: Vec<String>,
    #[serde(default)]
    pub dream_run_id: Option<String>,
    pub created_at: String,
    pub resolved_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CompactToolCall {
    pub name: String,
    pub target: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptTurn {
    pub turn_id: String,
    pub session_id: String,
    pub workstream_id: Option<String>,
    pub host: String,
    pub turn_index: i64,
    pub source_seq: i64,
    pub role: String,  // user | assistant
    pub phase: String, // "" | commentary | final_answer
    pub timestamp: String,
    pub content: String,
    #[serde(default)]
    pub tool_calls: Vec<CompactToolCall>,
    #[serde(default)]
    pub signal_tags: Vec<String>,
    #[serde(default)]
    pub redacted: bool,
    pub char_len: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptSessionSummary {
    pub session_id: String,
    pub scope_id: String,
    pub host: String,
    pub cwd: String,
    pub repo_root: String,
    pub workstream_id: Option<String>,
    pub turn_count: i64,
    pub user_turn_count: i64,
    pub signal_count: i64,
    pub dreamed_up_to_turn: i64,
    pub first_ts: String,
    pub last_ts: String,
    pub purged: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DreamRun {
    pub run_id: String,
    pub scope_id: String,
    pub mode: String,     // cpu_only | host_cli | cli | direct_llm
    pub status: String,   // running | completed | aborted
    pub executor: String, // antigravity | codex | claude-code | cpu
    pub lease_expires_at: String,
    pub sessions_covered: Vec<String>,
    #[serde(default)]
    pub session_watermarks: std::collections::BTreeMap<String, i64>,
    pub turns_scanned: i64,
    pub proposals_created: i64,
    pub notes: String,
    pub started_at: String,
    pub completed_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionRecord {
    pub session_id: String,
    pub client_name: String,
    #[serde(default)]
    pub scope_id: String,
    pub cwd: String,
    pub repo_root: String,
    pub bound_workstream_id: Option<String>,
    #[serde(default)]
    pub transcript_path: String,
    pub touched_files: Vec<String>,
    #[serde(default)]
    pub exploration_count: i64,
    #[serde(default)]
    pub chat_turns_since_persist: i64,
    #[serde(default)]
    pub chat_chars_since_persist: i64,
    #[serde(default)]
    pub chat_total_turns: i64,
    #[serde(default)]
    pub chat_nudge_cooldown_until: i64,
    #[serde(default)]
    pub chat_transcript_byte_off: i64,
    #[serde(default)]
    pub unbound_nudge_sent: bool,
    #[serde(default)]
    pub last_reminded_touch_count: i64,
    #[serde(default)]
    pub recalled_conceptual_keys: Vec<String>,
    pub last_persisted_at: Option<String>,
    pub started_at: String,
    pub last_seen_at: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScopeSummary {
    pub scope_id: String,
    pub memory_count: i64,
    pub workstream_count: i64,
    pub todo_count: i64,
    pub learning_count: i64,
    pub eval_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerEvent {
    pub event_type: String,
    pub entity_id: String,
    pub workstream_id: Option<String>,
    pub revision: Option<String>,
    pub timestamp: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailyNote {
    pub date: String,
    #[serde(default)]
    pub scope_id: String,
    pub headline: String,
    pub summary: String,
    pub user_notes: String,
    #[serde(default)]
    pub highlights: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub revision: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailyEventItem {
    pub id: String,
    pub source_type: String, // timeline | workstream | workstream_ref | todo | learning | memory | asset | session
    pub kind: String,
    pub timestamp: String,
    pub local_date: String,
    pub local_time: String,
    pub title: String,
    pub summary: String,
    pub entity_ref: String,
    pub workstream_id: Option<String>,
    pub workstream_slug: String,
    #[serde(default)]
    pub scope_id: String,
    pub status: String,
    pub is_imported: bool,
    #[serde(default)]
    pub meta: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailyWorkstreamGroup {
    pub workstream_id: String,
    pub workstream_slug: String,
    pub workstream_title: String,
    pub scope_id: String,
    pub item_count: usize,
    pub items: Vec<DailyEventItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailySessionSummary {
    pub session_id: String,
    pub host: String,
    pub scope_id: String,
    pub cwd: String,
    pub repo_root: String,
    pub workstream_id: Option<String>,
    pub workstream_slug: String,
    pub turn_count: i64,
    #[serde(default)]
    pub session_turn_count: i64,
    pub user_turn_count: i64,
    pub signal_count: i64,
    #[serde(default)]
    pub total_chars: i64,
    #[serde(default)]
    pub deep_discussion: bool,
    #[serde(default)]
    pub first_turn_index: i64,
    #[serde(default)]
    pub last_turn_index: i64,
    pub first_ts: String,
    pub last_ts: String,
    pub local_time: String,
    pub preview: String,
    #[serde(default)]
    pub latest_preview: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailyDaySummary {
    pub date: String,
    pub weekday: String,
    pub headline: String,
    pub has_note: bool,
    pub total_events: usize,
    pub imported_events: usize,
    pub session_count: usize,
    pub counts: BTreeMap<String, usize>,
    pub workstreams: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailyDetailResponse {
    pub from_date: String,
    pub to_date: String,
    pub weekday: String,
    pub tz_offset_minutes: i32,
    pub note: Option<DailyNote>,
    pub total_events: usize,
    pub imported_events_hidden: usize,
    pub counts: BTreeMap<String, usize>,
    pub workstream_groups: Vec<DailyWorkstreamGroup>,
    pub unassigned_items: Vec<DailyEventItem>,
    pub sessions: Vec<DailySessionSummary>,
    pub items: Vec<DailyEventItem>,
}

pub fn compute_revision(parts: &[&str]) -> String {
    let mut hasher = blake3::Hasher::new();
    for p in parts {
        hasher.update(p.as_bytes());
        hasher.update(b"\x1f");
    }
    hasher.finalize().to_hex()[..16].to_string()
}

pub fn now_utc_rfc3339() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub fn new_ulid() -> String {
    ulid::Ulid::new().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    #[test]
    fn edge_kind_and_set_field_roundtrips() {
        let edges = [
            (EdgeKind::LoadNext, "load_next"),
            (EdgeKind::Related, "related"),
            (EdgeKind::Supersedes, "supersedes"),
            (EdgeKind::Abstracts, "abstracts"),
            (EdgeKind::SubsumedBy, "subsumed_by"),
            (EdgeKind::GovernsAsset, "governs_asset"),
            (EdgeKind::RoutesSkill, "routes_skill"),
        ];
        for (k, s) in edges {
            assert_eq!(k.as_str(), s);
            assert_eq!(EdgeKind::parse(s), Some(k));
        }
        assert_eq!(EdgeKind::parse("unknown_edge"), None);

        let fields = [
            (MemorySetField::Tags, "tags"),
            (MemorySetField::Aliases, "aliases"),
            (MemorySetField::RelatedFiles, "related_files"),
            (MemorySetField::RelatedSymbols, "related_symbols"),
            (MemorySetField::SourceLearningIds, "source_learning_ids"),
            (MemorySetField::RecentConfirmationIds, "recent_confirmation_ids"),
            (MemorySetField::WhenCues, "when_cues"),
        ];
        for (f, s) in fields {
            assert_eq!(f.as_str(), s);
            assert_eq!(MemorySetField::parse(s), Some(f));
        }
        assert_eq!(MemorySetField::parse("unknown_field"), None);
    }

    #[test]
    fn assesses_freshness_across_all_profiles_and_utilities() {
        let now = Utc::now();
        let two_hours_ago = (now - Duration::hours(2)).to_rfc3339();
        let two_days_ago = (now - Duration::hours(48)).to_rfc3339();
        let ten_days_ago = (now - Duration::days(10)).to_rfc3339();

        let conceptual = assess_freshness("conceptual", &ten_days_ago, now);
        assert_eq!(conceptual.freshness, "contextual");
        assert_eq!(conceptual.use_posture, "normal");

        let code_fresh = assess_freshness("code-env", &two_hours_ago, now);
        assert_eq!(code_fresh.freshness, "fresh");
        assert_eq!(code_fresh.use_posture, "normal");

        let code_stale = assess_freshness("code-env", &two_days_ago, now);
        assert_eq!(code_stale.freshness, "stale");
        assert_eq!(code_stale.use_posture, "skeptical");

        let code_invalid = assess_freshness("code-env", "not-rfc3339", now);
        assert_eq!(code_invalid.freshness, "stale");
        assert!(code_invalid.age_hours.is_none());

        let wf_fresh = assess_freshness("workflow", &two_days_ago, now);
        assert_eq!(wf_fresh.freshness, "fresh");
        assert_eq!(wf_fresh.use_posture, "normal");

        let wf_stale = assess_freshness("other", &ten_days_ago, now);
        assert_eq!(wf_stale.freshness, "stale");
        assert_eq!(wf_stale.use_posture, "skeptical");

        let rev1 = compute_revision(&["a", "b"]);
        let rev2 = compute_revision(&["a", "c"]);
        assert_eq!(rev1.len(), 16);
        assert_ne!(rev1, rev2);

        let ts = now_utc_rfc3339();
        assert!(DateTime::parse_from_rfc3339(&ts).is_ok());

        let u1 = new_ulid();
        let u2 = new_ulid();
        assert_ne!(u1, u2);

        let long_caution = format!("- {}", "x".repeat(200));
        let norm_cautions = normalize_workstream_cautions(vec![
            "   ".into(),
            "-   ".into(),
            "• First rule".into(),
            "first RULE".into(),
            "* Second rule".into(),
            "Third rule".into(),
            "Fourth rule".into(),
            "Fifth rule".into(),
            long_caution,
        ]);
        assert_eq!(norm_cautions.len(), MAX_WORKSTREAM_CAUTIONS);
        assert_eq!(norm_cautions[0], "Second rule");
        assert_eq!(norm_cautions[4].chars().count(), MAX_WORKSTREAM_CAUTION_CHARS);
        assert_eq!(
            normalize_workstream_cautions(vec!["Single caution".into()]),
            vec!["Single caution"]
        );

        let legacy_ws: Workstream = serde_json::from_str(
            r#"{"id":"w1","scope_id":"s","slug":"sl","title":"T","status":"active","goal":"","current_state":"","repo_refs":[],"canvas_layout":{},"revision":"r","created_at":"t","updated_at":"t"}"#,
        )
        .unwrap();
        assert!(legacy_ws.cautions.is_empty());
    }

    #[test]
    fn normalizes_asset_descriptor_granularity_and_catalog_status() {
        let col_auto = AssetDescriptor::default().normalized("parquet_dataset", 1, "");
        assert_eq!(col_auto.granularity, "collection");
        assert_eq!(col_auto.catalog_status, "auto_indexed");

        let multi_obj = AssetDescriptor::default().normalized("raw_blob", 5, "");
        assert_eq!(multi_obj.granularity, "collection");
        assert_eq!(multi_obj.catalog_status, "auto_indexed");

        let art_auto = AssetDescriptor::default().normalized("raw_blob", 1, "plain note");
        assert_eq!(art_auto.granularity, "artifact");
        assert_eq!(art_auto.catalog_status, "auto_indexed");

        let skill_desc = AssetDescriptor::default().normalized("skill", 1, "Skill docs");
        assert_eq!(skill_desc.granularity, "artifact");
        assert_eq!(skill_desc.catalog_status, "described");

        let explicit = AssetDescriptor {
            granularity: "ARTIFACT".into(),
            catalog_status: "AUTO_INDEXED".into(),
            when_to_use: "Use for 1min telemetry rollups".into(),
            ..Default::default()
        }
        .normalized("parquet_dataset", 10, "");
        assert_eq!(explicit.granularity, "artifact");
        assert_eq!(explicit.catalog_status, "auto_indexed");

        let auto_desc = AssetDescriptor {
            when_to_use: "Use for 1min telemetry rollups".into(),
            virtual_path: " / Analytics // Telemetry / ../ 1min \\ ".into(),
            ..Default::default()
        }
        .normalized("raw_blob", 1, "");
        assert_eq!(auto_desc.catalog_status, "described");
        assert_eq!(auto_desc.virtual_path, "Analytics/Telemetry/1min");
    }

    #[test]
    fn builds_smart_virtual_tree_fallbacks_and_suggestions() {
        assert_eq!(normalize_virtual_path(" / A // . / .. / B \\ C "), "A/B/C");
        assert_eq!(normalize_virtual_path("///"), "");

        let mk_asset = |id: &str,
                        uri: &str,
                        kind: &str,
                        mount: &str,
                        src: &str,
                        prefix: &str,
                        vp: &str,
                        tags: Vec<&str>,
                        entities: Vec<&str>,
                        described: bool| AssetRecord {
            id: id.into(),
            scope_id: "personal".into(),
            uri: uri.into(),
            title: format!("Title {}", id),
            description: String::new(),
            kind: kind.into(),
            storage_mode: "external".into(),
            source_url: src.into(),
            mount_name: mount.into(),
            remote_prefix: prefix.into(),
            local_blob_sha256: String::new(),
            mime_type: String::new(),
            byte_size: 100,
            object_count: 1,
            etag: String::new(),
            schema: Value::Object(Default::default()),
            descriptor: AssetDescriptor {
                catalog_status: if described { "described" } else { "auto_indexed" }.into(),
                entities: entities.into_iter().map(String::from).collect(),
                virtual_path: vp.into(),
                ..Default::default()
            },
            current_version: "v1".into(),
            tags: tags.into_iter().map(String::from).collect(),
            derived_from: Vec::new(),
            provenance: Value::Object(Default::default()),
            verification_status: "verified".into(),
            revision: "r1".into(),
            created_at: String::new(),
            updated_at: String::new(),
        };

        let a_explicit = mk_asset(
            "a1",
            "asset://fs/metrics_a.parquet",
            "parquet_dataset",
            "local_fs",
            "/Users/alice/Downloads/metrics_a.parquet",
            "/Users/alice/Downloads/metrics_a.parquet",
            "Analytics/Series/Core",
            vec![],
            vec![],
            true,
        );
        let a_skill = mk_asset("a2", "skill://workspace/cf", "skill", "local_fs", "", "", "", vec![], vec![], true);
        let a_skill_bare = mk_asset("a3", "skill://", "skill", "local_fs", "", "", "", vec![], vec![], false);
        let a_tbl = mk_asset("a4", "table://local/kpi", "sqlite_table", "tables_db", "", "kpi", "", vec![], vec![], false);
        let a_tag = mk_asset("a5", "asset://fs/x.csv", "raw_blob", "local_fs", "", "", "", vec!["ops"], vec![], false);
        let a_ent = mk_asset("a6", "asset://fs/y.csv", "raw_blob", "local_fs", "", "", "", vec![], vec!["SVC-A"], false);
        let a_s3_tel = mk_asset("a7", "dataset://bkt/telemetry", "parquet_dataset", "s3:bkt", "s3://bkt/telemetry/events/", "telemetry/events/", "", vec![], vec![], false);
        let a_s3_root = mk_asset("a8", "dataset://bkt/root", "external_prefix", "s3:bkt", "s3://bkt/", "", "", vec![], vec![], false);
        let a_s3 = mk_asset("a10", "dataset://s3/raw", "external_prefix", "s3:bkt", "s3://bkt/raw/", "raw/", "", vec![], vec![], false);
        let a_local = mk_asset("a11", "asset://fs/report.pdf", "raw_blob", "local_fs", "file:///Users/alice/Documents/Reports/report.pdf", "/Users/alice/Documents/Reports/report.pdf", "", vec![], vec![], false);
        let a_local_root = mk_asset("a12", "asset://fs/root", "raw_blob", "local_fs", "file:///", "", "", vec![], vec![], false);
        let a_other = mk_asset("a13", "asset://http/doc", "raw_blob", "http", "https://example.com/a.pdf", "", "", vec![], vec![], false);

        assert_eq!(effective_virtual_path(&a_explicit), "Analytics/Series/Core");
        assert_eq!(effective_virtual_path(&a_skill), "Skills/workspace");
        assert_eq!(effective_virtual_path(&a_skill_bare), "Skills");
        assert_eq!(effective_virtual_path(&a_tbl), "Crystallized Tables");
        assert_eq!(effective_virtual_path(&a_tag), "Tagged/ops");
        assert_eq!(effective_virtual_path(&a_ent), "Entities/SVC-A");
        assert_eq!(effective_virtual_path(&a_s3_tel), "Cloud S3/telemetry");
        assert_eq!(effective_virtual_path(&a_s3_root), "Cloud S3");
        assert_eq!(effective_virtual_path(&a_s3), "Cloud S3/raw");
        assert_eq!(effective_virtual_path(&a_local), "Uncategorized/Local/Documents/Reports");
        assert_eq!(effective_virtual_path(&a_local_root), "Uncategorized/Local");
        assert_eq!(effective_virtual_path(&a_other), "Uncategorized");

        // build_virtual_tree (include two assets in same folder to exercise sorting)
        let a_explicit_2 = mk_asset(
            "a1b",
            "asset://fs/metrics_b.parquet",
            "parquet_dataset",
            "local_fs",
            "/Users/alice/Downloads/metrics_b.parquet",
            "/Users/alice/Downloads/metrics_b.parquet",
            "Analytics/Series/Core",
            vec![],
            vec![],
            false,
        );
        let all = vec![a_explicit_2, a_explicit, a_skill, a_s3_tel, a_local];
        let (root, folders, unclassified) = build_virtual_tree(&all);
        assert_eq!(root.name, "/");
        assert_eq!(root.asset_count, 5);
        assert_eq!(root.described_count, 2);
        assert_eq!(unclassified, 3);
        assert!(folders.contains(&"Analytics/Series/Core".to_string()));
        assert!(folders.contains(&"Cloud S3/telemetry".to_string()));

        // suggest_virtual_path: matches existing folder by keyword overlap & prefers deeper/higher-hit match
        let existing = vec![
            "".to_string(),
            "Uncategorized/Local/tmp".to_string(),
            "Analytics".to_string(),
            "Analytics/Series/Core".to_string(),
            "Analytics/Other".to_string(),
            "Research/Reports".to_string(),
        ];
        assert_eq!(
            suggest_virtual_path(
                "/Users/alice/Downloads/analytics_core_series_2026.parquet",
                "parquet_dataset",
                &[],
                &existing
            ),
            "Analytics/Series/Core"
        );
        assert_eq!(
            suggest_virtual_path(
                "/Users/alice/Desktop/notes/random.csv",
                "raw_blob",
                &["reports".into()],
                &existing
            ),
            "Research/Reports"
        );
        assert_eq!(
            suggest_virtual_path(
                "/Users/alice/Desktop/misc/data.csv",
                "raw_blob",
                &[],
                &existing
            ),
            "Uncategorized/Local/Desktop/misc"
        );

        // Workstream linked_asset_uris provenance helpers (non-object init, trim, dedup, and removal)
        let mut prov = Value::Null;
        assert!(extract_ws_linked_asset_uris(&prov).is_empty());
        write_ws_linked_assets_provenance(
            &mut prov,
            &[
                "dataset://s3/series".to_string(),
                "  dataset://s3/series  ".to_string(),
                "data://shared/ops/service_metrics".to_string(),
                "  data://shared/ops/service_metrics ".to_string(),
                "asset://local/doc".to_string(),
                "".to_string(),
            ],
        );
        assert_eq!(
            extract_ws_linked_asset_uris(&prov),
            vec![
                "dataset://s3/series".to_string(),
                "data://shared/ops/service_metrics".to_string(),
                "asset://local/doc".to_string()
            ]
        );
        write_ws_linked_assets_provenance(&mut prov, &[]);
        assert!(extract_ws_linked_asset_uris(&prov).is_empty());
        assert!(prov.get("linked_asset_uris").is_none());

        // Structured data URI scheme helpers (`data://` only)
        assert!(is_structured_data_uri("data://shared/ops/m"));
        assert!(!is_structured_data_uri("view://shared/ops/m"));
        assert!(is_ws_data_uri("data://ws/demo/m"));
        assert!(!is_ws_data_uri("data://shared/ops/m"));
        assert_eq!(strip_structured_data_scheme("data://shared/ops/m"), Some("shared/ops/m"));
        assert_eq!(strip_structured_data_scheme("view://shared/ops/m"), None);

        // Workstream pinned provenance helpers (non-object init, pin true, unpin removal)
        let mut pin_prov = Value::Null;
        assert!(!extract_ws_pinned(&pin_prov));
        write_ws_pinned_provenance(&mut pin_prov, true);
        assert!(extract_ws_pinned(&pin_prov));
        write_ws_pinned_provenance(&mut pin_prov, false);
        assert!(!extract_ws_pinned(&pin_prov));
        assert!(pin_prov.get("pinned").is_none());
    }
}
