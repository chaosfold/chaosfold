//! Single total canonical projection (`HeadProjection` + `CanonicalAssetProjection`) from
//! `(AssetContentState, meta_win, meta_lose)` onto persisted `assets` columns and `provenance_json`
//! (`Wave 2B`). No `Default` and no struct-update escapes: every field must be explicitly computed.

use super::types::{AssetContentState, PublicationFacts, PublicationId, PublicationSet};
use anyhow::Result;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

fn insert_opt_str(m: &mut Map<String, Value>, key: &str, val: Option<&String>) {
    if let Some(s) = val {
        m.insert(key.into(), Value::String(s.clone()));
    }
}

/// Lossless canonical wire encoder for a single [`PublicationFacts`] into `provenance.versions[]`.
pub(crate) fn encode_publication_entry(f: &PublicationFacts) -> Map<String, Value> {
    let mut m = Map::new();
    for (k, v) in &f.extra {
        m.insert(k.clone(), v.clone());
    }
    m.insert("publication_id".into(), Value::String(f.id.as_str().to_string()));
    if let Some(parent) = &f.parent {
        m.insert("parent_publication_id".into(), Value::String(parent.as_str().to_string()));
    }
    if !f.resolved_acks.is_empty() {
        let arr: Vec<Value> = f
            .resolved_acks
            .iter()
            .map(|id| Value::String(id.as_str().to_string()))
            .collect();
        m.insert("resolved_publication_ids".into(), Value::Array(arr));
    }
    if let Some(ver) = &f.version {
        m.insert("version".into(), Value::String(ver.as_str().to_string()));
    }
    if let Some(kind) = f.kind {
        m.insert("kind".into(), Value::String(kind.as_str().to_string()));
    }
    insert_opt_str(&mut m, "mime_type", f.mime_type.as_ref());
    insert_opt_str(&mut m, "blake3", f.blake3.as_ref());
    insert_opt_str(&mut m, "local_blob_sha256", f.local_blob_sha256.as_ref());
    if let Some(bs) = f.byte_size {
        m.insert("byte_size".into(), json!(bs));
    }
    if let Some(rc) = &f.row_count {
        m.insert("row_count".into(), rc.clone());
    }
    if let Some(cols) = &f.columns {
        m.insert("columns".into(), cols.clone());
    }
    if let Some(schema) = &f.schema {
        m.insert("schema".into(), schema.clone());
    }
    insert_opt_str(&mut m, "catalog_sql_table", f.catalog_sql_table.as_ref());
    insert_opt_str(&mut m, "note", f.note.as_ref());
    insert_opt_str(&mut m, "hlc_sort", f.origin.hlc_sort.as_ref());
    insert_opt_str(&mut m, "op_id", f.origin.op_id.as_ref());
    insert_opt_str(&mut m, "replica_id", f.origin.replica_id.as_ref());
    insert_opt_str(&mut m, "created_at", f.origin.created_at.as_ref());
    insert_opt_str(&mut m, "object_key", f.location.object_key.as_ref());
    insert_opt_str(&mut m, "source_url", f.location.source_url.as_ref());
    insert_opt_str(&mut m, "mount_name", f.location.mount_name.as_ref());
    m.insert("encrypted".into(), json!(f.location.effective_encrypted()));
    insert_opt_str(&mut m, "location_hlc_sort", f.location.location_hlc_sort.as_ref());
    insert_opt_str(&mut m, "verification_status", f.verification.status.as_ref());
    insert_opt_str(&mut m, "verification_hlc_sort", f.verification.hlc_sort.as_ref());
    if let Some(assertions) = &f.verification.assertions {
        m.insert("assertions".into(), assertions.clone());
    }
    insert_opt_str(&mut m, "sql", f.lineage.sql.as_ref());
    insert_opt_str(&mut m, "recipe_uri", f.lineage.recipe_uri.as_ref());
    m
}

/// Encode the compact conflict-branch summary persisted in `provenance.conflict_branches[]`.
pub(crate) fn encode_conflict_branch_summary(f: &PublicationFacts) -> Value {
    let full = encode_publication_entry(f);
    let mut m = Map::new();
    for key in [
        "publication_id",
        "parent_publication_id",
        "version",
        "kind",
        "mime_type",
        "blake3",
        "local_blob_sha256",
        "object_key",
        "source_url",
        "mount_name",
        "encrypted",
        "byte_size",
        "row_count",
        "columns",
        "schema",
        "note",
        "created_at",
        "hlc_sort",
        "replica_id",
        "op_id",
    ] {
        if let Some(v) = full.get(key) {
            m.insert(key.into(), v.clone());
        }
    }
    Value::Object(m)
}

/// Borrowed non-SQLite slice of a row's metadata/fallback columns used during total projection.
pub(crate) struct RowMetaSlice<'a> {
    pub kind: &'a str,
    pub mime_type: &'a str,
    pub current_version: &'a str,
    pub local_blob_sha256: &'a str,
    pub byte_size: i64,
    pub etag: &'a str,
    pub remote_prefix: &'a str,
    pub source_url: &'a str,
    pub mount_name: &'a str,
    pub schema_json: &'a str,
    pub verification_status: &'a str,
    pub provenance_json: &'a str,
}

/// Complete, intentionally non-`Default` projection of every Head-governed column on `assets`.
/// Adding a field here forces a compile error in both `project_published` and `project_empty`
/// as well as the row-application adapter in `apply::asset_row`.
pub(crate) struct HeadProjection {
    pub kind: String,
    pub mime_type: String,
    pub current_version: String,
    pub local_blob_sha256: String,
    pub byte_size: i64,
    pub etag: String,
    pub remote_prefix: String,
    pub source_url: String,
    pub mount_name: String,
    pub schema_json: String,
    pub verification_status: String,
}

/// Authoritative projected columns + canonical `provenance_json` returned by
/// [`project_content_state`].
pub(crate) struct CanonicalAssetProjection {
    pub columns: HeadProjection,
    pub provenance_json: String,
}

const EMPTY_CLEARED_PROV_KEYS: &[&str] = &[
    "head_publication_id",
    "conflict_branches",
    "latest_blake3",
    "blake3_hash",
    "row_count",
    "columns",
    "encrypted",
    "assertions",
    "sql",
    "recipe_uri",
    "sql_table",
];

fn parse_prov_map(raw: &str) -> Map<String, Value> {
    serde_json::from_str::<Value>(raw)
        .ok()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn non_empty_str_key(map: &Map<String, Value>, key: &str) -> Option<String> {
    map.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn resolve_head_storage_fields(
    meta_win: &RowMetaSlice<'_>,
    meta_lose: &RowMetaSlice<'_>,
    head: &PublicationFacts,
) -> (String, String, String) {
    let head_obj_key = head.location().object_key();
    if head_obj_key.is_empty() {
        return (String::new(), String::new(), "managed_local".into());
    }
    let src_url = head.location().source_url();
    let source_url = if !src_url.is_empty() {
        src_url.to_string()
    } else if meta_win.remote_prefix == head_obj_key {
        meta_win.source_url.to_string()
    } else if meta_lose.remote_prefix == head_obj_key {
        meta_lose.source_url.to_string()
    } else {
        String::new()
    };
    let mnt = head.location().mount_name();
    let mount_name = if !mnt.is_empty() {
        mnt.to_string()
    } else if meta_win.remote_prefix == head_obj_key {
        meta_win.mount_name.to_string()
    } else if meta_lose.remote_prefix == head_obj_key {
        meta_lose.mount_name.to_string()
    } else {
        "managed_local".into()
    };
    (head_obj_key.to_string(), source_url, mount_name)
}

fn resolve_head_schema_json(
    meta_win: &RowMetaSlice<'_>,
    meta_lose: &RowMetaSlice<'_>,
    win_prov: &Map<String, Value>,
    lose_prov: &Map<String, Value>,
    head: &PublicationFacts,
) -> String {
    if let Some(sch) = head
        .schema()
        .filter(|v| v.as_object().is_some_and(|m| !m.is_empty()))
    {
        if let Ok(s) = serde_json::to_string(sch) {
            return s;
        }
    }
    let head_pid = head.id().as_str();
    let win_has_head = non_empty_str_key(win_prov, "head_publication_id").as_deref() == Some(head_pid);
    let lose_has_head = non_empty_str_key(lose_prov, "head_publication_id").as_deref() == Some(head_pid);
    if lose_has_head && !win_has_head {
        meta_lose.schema_json.to_string()
    } else {
        meta_win.schema_json.to_string()
    }
}

fn write_resolved_acks(
    prov_map: &mut Map<String, Value>,
    resolved: &BTreeSet<PublicationId>,
    watermarks: &BTreeMap<PublicationId, (String, String)>,
) {
    if resolved.is_empty() {
        prov_map.remove("resolved_conflict_ids");
        prov_map.remove("resolved_conflict_watermarks");
    } else {
        let arr: Vec<Value> = resolved
            .iter()
            .map(|id| Value::String(id.as_str().to_string()))
            .collect();
        prov_map.insert("resolved_conflict_ids".into(), Value::Array(arr));
        let mut wm_map = Map::new();
        for (id, (h, op)) in watermarks {
            if resolved.contains(id) && !h.is_empty() {
                wm_map.insert(id.as_str().to_string(), Value::String(format!("{h}|{op}")));
            }
        }
        if wm_map.is_empty() {
            prov_map.remove("resolved_conflict_watermarks");
        } else {
            prov_map.insert("resolved_conflict_watermarks".into(), Value::Object(wm_map));
        }
    }
}

fn project_head_prov_keys(
    eff_kind: &str,
    head: &PublicationFacts,
    prov_map: &mut Map<String, Value>,
) {
    prov_map.insert(
        "head_publication_id".into(),
        Value::String(head.id().as_str().to_string()),
    );
    let head_b3 = head.content_hash_str();
    if !head_b3.is_empty() {
        prov_map.insert("latest_blake3".into(), json!(head_b3));
        if eff_kind == "parquet_dataset" || prov_map.contains_key("blake3_hash") {
            prov_map.insert("blake3_hash".into(), json!(head_b3));
        }
    } else {
        prov_map.remove("latest_blake3");
        prov_map.remove("blake3_hash");
    }
    match head.row_count() {
        Some(rc) => {
            prov_map.insert("row_count".into(), rc.clone());
        }
        None => {
            prov_map.remove("row_count");
        }
    }
    match head.columns() {
        Some(cols) => {
            prov_map.insert("columns".into(), cols.clone());
        }
        None => {
            prov_map.remove("columns");
        }
    }
    match head.verification().assertions() {
        Some(v) => {
            prov_map.insert("assertions".into(), v.clone());
        }
        None => {
            prov_map.remove("assertions");
        }
    }
    if eff_kind == "parquet_dataset" {
        match head.lineage().sql() {
            Some(s) => {
                prov_map.insert("sql".into(), Value::String(s.to_string()));
            }
            None => {
                prov_map.remove("sql");
            }
        }
        match head.lineage().recipe_uri() {
            Some(r) => {
                prov_map.insert("recipe_uri".into(), Value::String(r.to_string()));
            }
            None => {
                prov_map.remove("recipe_uri");
            }
        }
    }
    if eff_kind == "structured_json" {
        prov_map.insert("sql_table".into(), Value::Null);
    } else if let Some(tbl) = head.catalog_sql_table() {
        prov_map.insert("sql_table".into(), Value::String(tbl.to_string()));
    } else {
        prov_map.remove("sql_table");
    }
    prov_map.insert("encrypted".into(), json!(head.location().effective_encrypted()));
}

fn build_published_head_columns(
    head: &PublicationFacts,
    meta_win: &RowMetaSlice<'_>,
    meta_lose: &RowMetaSlice<'_>,
    win_prov: &Map<String, Value>,
    lose_prov: &Map<String, Value>,
) -> HeadProjection {
    let kind = head
        .kind()
        .map(|k| k.as_str())
        .unwrap_or(meta_win.kind)
        .to_string();
    let mime_type = if !head.mime_type().is_empty() {
        head.mime_type().to_string()
    } else {
        meta_win.mime_type.to_string()
    };
    let current_version = if !head.version_str().is_empty() {
        head.version_str().to_string()
    } else {
        meta_win.current_version.to_string()
    };
    let head_blob = head.effective_local_blob_str();
    let local_blob_sha256 = if !head_blob.is_empty() {
        head_blob.to_string()
    } else {
        meta_win.local_blob_sha256.to_string()
    };
    let byte_size = head.byte_size().filter(|&n| n > 0).unwrap_or(meta_win.byte_size);
    let etag = head
        .content_hash()
        .and_then(|h| h.etag_prefix().map(str::to_string))
        .unwrap_or_else(|| meta_win.etag.to_string());
    let (remote_prefix, source_url, mount_name) =
        resolve_head_storage_fields(meta_win, meta_lose, head);
    let schema_json = resolve_head_schema_json(meta_win, meta_lose, win_prov, lose_prov, head);
    let verification_status = if matches!(meta_win.verification_status, "disabled" | "deprecated") {
        meta_win.verification_status.to_string()
    } else if !head.verification().status().is_empty() {
        head.verification().status().to_string()
    } else if kind == "parquet_dataset" {
        "unverified".to_string()
    } else {
        "verified".to_string()
    };
    HeadProjection {
        kind,
        mime_type,
        current_version,
        local_blob_sha256,
        byte_size,
        etag,
        remote_prefix,
        source_url,
        mount_name,
        schema_json,
        verification_status,
    }
}

fn project_published(
    set: &PublicationSet,
    meta_win: &RowMetaSlice<'_>,
    meta_lose: &RowMetaSlice<'_>,
) -> Result<CanonicalAssetProjection> {
    let win_prov = parse_prov_map(meta_win.provenance_json);
    let lose_prov = parse_prov_map(meta_lose.provenance_json);
    let (head, conflicts) = set.head_and_conflicts();
    let columns = build_published_head_columns(head, meta_win, meta_lose, &win_prov, &lose_prov);

    let mut prov_map = win_prov;
    project_head_prov_keys(&columns.kind, head, &mut prov_map);
    if conflicts.is_empty() {
        prov_map.remove("conflict_branches");
    } else {
        let summaries: Vec<Value> = conflicts
            .iter()
            .map(|c| encode_conflict_branch_summary(c))
            .collect();
        prov_map.insert("conflict_branches".into(), Value::Array(summaries));
    }
    write_resolved_acks(&mut prov_map, set.resolved_acks(), set.ack_watermarks());
    let encoded_versions: Vec<Value> = set
        .ordered_entries()
        .into_iter()
        .map(|e| Value::Object(encode_publication_entry(e)))
        .collect();
    prov_map.insert("versions".into(), Value::Array(encoded_versions));

    Ok(CanonicalAssetProjection {
        columns,
        provenance_json: serde_json::to_string(&Value::Object(prov_map))?,
    })
}

fn project_empty(
    resolved_acks: &BTreeSet<PublicationId>,
    ack_watermarks: &BTreeMap<PublicationId, (String, String)>,
    meta_win: &RowMetaSlice<'_>,
) -> Result<CanonicalAssetProjection> {
    let kind = if meta_win.kind == "structured_json" {
        "structured_dataset".to_string()
    } else {
        meta_win.kind.to_string()
    };
    let verification_status = if matches!(meta_win.verification_status, "disabled" | "deprecated") {
        meta_win.verification_status.to_string()
    } else if kind == "parquet_dataset" {
        "unverified".to_string()
    } else {
        "verified".to_string()
    };
    let mut prov_map = parse_prov_map(meta_win.provenance_json);
    for key in EMPTY_CLEARED_PROV_KEYS {
        prov_map.remove(*key);
    }
    write_resolved_acks(&mut prov_map, resolved_acks, ack_watermarks);
    prov_map.insert("versions".into(), Value::Array(Vec::new()));

    Ok(CanonicalAssetProjection {
        columns: HeadProjection {
            kind,
            mime_type: String::new(),
            current_version: String::new(),
            local_blob_sha256: String::new(),
            byte_size: 0,
            etag: String::new(),
            remote_prefix: String::new(),
            source_url: String::new(),
            mount_name: "managed_local".to_string(),
            schema_json: "{}".to_string(),
            verification_status,
        },
        provenance_json: serde_json::to_string(&Value::Object(prov_map))?,
    })
}

/// Single total canonical projection shared across first insertion, incremental merge,
/// snapshot restore, snapshot merge, alias convergence, and tombstone re-projection.
pub(crate) fn project_content_state(
    state: &AssetContentState,
    meta_win: &RowMetaSlice<'_>,
    meta_lose: &RowMetaSlice<'_>,
) -> Result<Option<CanonicalAssetProjection>> {
    match state {
        AssetContentState::Other => Ok(None),
        AssetContentState::Empty {
            resolved_acks,
            ack_watermarks,
        } => Ok(Some(project_empty(resolved_acks, ack_watermarks, meta_win)?)),
        AssetContentState::Published(set) => {
            Ok(Some(project_published(set, meta_win, meta_lose)?))
        }
    }
}
