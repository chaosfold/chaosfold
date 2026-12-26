use serde::{Deserialize, Serialize};
use serde_json::Value;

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
    if parts.len() >= 2 && (parts[0] == "Users" || parts[0] == "home") {
        parts.drain(0..2);
    }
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
            if best
                .as_ref()
                .map(|b| (candidate.0, candidate.1) > (b.0, b.1))
                .unwrap_or(true)
            {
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
