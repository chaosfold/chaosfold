use crate::analytical::{resolve_sources_for_sql_pub, unique_table_name};
use crate::data_plane::resolve_ready_data_plane;
use crate::handlers::{
    actor_from_headers, cwd_from_headers, err_resp, guard_fields_mut, guard_json_value,
    mark_persisted_from_headers, resolve_effective_session_id, resolve_read_scope,
    session_id_from_headers, workstream_matches_cwd,
};
use crate::hydrated_cache::HydrateFetchMeta;
use crate::skill_handlers::bump_version_label;
use crate::state::{AppState, SpaceState};
use crate::view_handlers::{
    apply_post_commit_view_status_updates, build_data_put_view_hint, data_shorthand_from_uri,
    pre_commit_data_put_batch_gate, InMemoryDatasetCandidate, PreCommitViewGateOutcome,
};
use anyhow::{anyhow, Result};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::Engine;
use kernel_core::models::{
    new_ulid, normalize_virtual_path, now_utc_rfc3339, AssetDescriptor, AssetRecord, Workstream,
};
use kernel_core::ops::OpPayload;
use kernel_core::scope::ScopeFilter;
use kernel_data::{
    decode_parquet_rows, diff_parquet_bytes, ingest_tabular_bytes_to_parquet,
    materialize_sql_to_parquet, preview_parquet_bytes, sanitize_sql_table_name,
};
use kernel_store::Store;
use kernel_sync::crypto::{decrypt_segment, encrypt_segment, load_key};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

const DEFAULT_INGEST_MAX_ROWS: usize = 500_000;
const DEFAULT_INGEST_TIMEOUT_MS: u64 = 15_000;
const MAX_DATA_PUT_BATCH_ITEMS: usize = 32;

#[derive(Debug, Clone)]
pub struct ParsedDataUri {
    pub base_uri: String,
    pub namespace: String, // "ws" | "shared"
    pub owner_slug: String,
    pub name: String,
    pub version: Option<String>,
    pub virtual_path: String,
    pub default_sql_table: String,
}

#[derive(Debug, Deserialize, Default, Clone)]
pub struct DataPutItemReq {
    pub target: Option<String>,
    #[serde(alias = "file")]
    pub path: Option<String>,
    pub content: Option<String>,
    pub content_base64: Option<String>,
    pub sql: Option<String>,
    pub format: Option<String>,
    #[serde(default)]
    pub pk: Vec<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub note: Option<String>,
    #[serde(default)]
    pub derived_from: Vec<String>,
    pub workstream: Option<String>,
    #[serde(default)]
    pub encrypt: bool,
    #[serde(alias = "scope_id")]
    pub scope: Option<String>,
    pub role: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
pub struct DataManageBody {
    pub action: String, // put | put_batch | ls | stat | head | get | diff
    pub target: Option<String>,
    pub right_target: Option<String>,
    pub path: Option<String>,
    pub content: Option<String>,
    pub content_base64: Option<String>,
    pub sql: Option<String>,
    pub format: Option<String>,
    #[serde(default)]
    pub pk: Vec<String>,
    #[serde(default)]
    pub on: Vec<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub note: Option<String>,
    #[serde(default)]
    pub derived_from: Vec<String>,
    pub workstream: Option<String>,
    pub version: Option<String>,
    pub limit: Option<usize>,
    #[serde(default)]
    pub encrypt: bool,
    #[serde(alias = "scope_id")]
    pub scope: Option<String>,
    pub role: Option<String>,
    #[serde(default)]
    pub items: Vec<DataPutItemReq>,
}

fn clean_segment(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_matches('/');
    if trimmed.is_empty()
        || trimmed.contains("..")
        || trimmed.contains('\0')
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        || !trimmed.chars().any(|c| c.is_ascii_alphanumeric())
    {
        return Err(anyhow!(
            "invalid data path segment '{}': use ASCII letters, digits, '-', '_', or '.' (put non-ASCII or spaced display names in --title)",
            raw
        ));
    }
    Ok(trimmed.to_string())
}

fn ws_sql_table_name(clean_ws: &str, clean_name: &str) -> String {
    let raw = format!("ws_{}_{}", clean_ws, clean_name);
    let base = sanitize_sql_table_name(&raw);
    if base.len() <= 56 {
        return base;
    }
    let suffix = &blake3::hash(raw.as_bytes()).to_hex()[..8];
    format!("{}_{}", &base[..47], suffix)
}

fn split_version_suffix(raw: &str) -> (&str, Option<String>) {
    if let Some((base, ver)) = raw.rsplit_once('@') {
        if !base.is_empty() && ver.starts_with('v') && ver[1..].chars().all(|c| c.is_ascii_digit()) {
            return (base, Some(ver.to_string()));
        }
    }
    (raw, None)
}

pub fn parse_data_uri(raw: &str, bound_ws_slug: Option<&str>) -> Result<ParsedDataUri> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(anyhow!("target URI or @ws/<name> path is required"));
    }
    let (without_ver, version) = split_version_suffix(trimmed);

    if let Some(rest) = without_ver.strip_prefix("@ws/") {
        let ws = bound_ws_slug.filter(|s| !s.is_empty()).ok_or_else(|| {
            anyhow!(
                "'@ws/{}' requires a bound Workstream (run `chaosfold ws bind <slug>`, pass `--workstream <slug>`, or use `data://ws/<slug>/{}`)",
                rest,
                rest
            )
        })?;
        let clean_ws = clean_segment(ws)?;
        let clean_name = clean_segment(rest)?;
        let sql_tbl = ws_sql_table_name(&clean_ws, &clean_name);
        return Ok(ParsedDataUri {
            base_uri: format!("data://ws/{}/{}", clean_ws, clean_name),
            namespace: "ws".into(),
            owner_slug: clean_ws.clone(),
            name: clean_name,
            version,
            virtual_path: format!("Workstreams/{}", clean_ws),
            default_sql_table: sql_tbl,
        });
    }

    if let Some(rest) = without_ver
        .strip_prefix("data://ws/")
        .or_else(|| without_ver.strip_prefix("ws/"))
    {
        let (ws_part, name_part) = rest
            .split_once('/')
            .ok_or_else(|| anyhow!("expected data://ws/<workstream_slug>/<name>, got '{}'", raw))?;
        let clean_ws = clean_segment(ws_part)?;
        let clean_name = clean_segment(name_part)?;
        let sql_tbl = ws_sql_table_name(&clean_ws, &clean_name);
        return Ok(ParsedDataUri {
            base_uri: format!("data://ws/{}/{}", clean_ws, clean_name),
            namespace: "ws".into(),
            owner_slug: clean_ws.clone(),
            name: clean_name,
            version,
            virtual_path: format!("Workstreams/{}", clean_ws),
            default_sql_table: sql_tbl,
        });
    }

    if let Some(rest) = without_ver
        .strip_prefix("data://shared/")
        .or_else(|| without_ver.strip_prefix("@shared/"))
    {
        let (domain_part, name_part) = rest
            .rsplit_once('/')
            .ok_or_else(|| anyhow!("expected data://shared/<domain>/<name>, got '{}'", raw))?;
        let norm_domain = normalize_virtual_path(domain_part);
        if norm_domain.is_empty() {
            return Err(anyhow!("shared domain folder cannot be empty"));
        }
        for seg in norm_domain.split('/') {
            clean_segment(seg)?;
        }
        let clean_name = clean_segment(name_part)?;
        let sql_tbl =
            sanitize_sql_table_name(&format!("shared_{}_{}", norm_domain, clean_name));
        return Ok(ParsedDataUri {
            base_uri: format!("data://shared/{}/{}", norm_domain, clean_name),
            namespace: "shared".into(),
            owner_slug: norm_domain.clone(),
            name: clean_name,
            version,
            virtual_path: format!("Shared/{}", norm_domain),
            default_sql_table: sql_tbl,
        });
    }

    if !without_ver.contains("://") && !without_ver.contains('/') {
        if let Some(ws) = bound_ws_slug.filter(|s| !s.is_empty()) {
            return parse_data_uri(&format!("@ws/{}", trimmed), Some(ws));
        }
    }

    Err(anyhow!(
        "unsupported data URI '{}': use `@ws/<name>`, `data://ws/<slug>/<name>`, or `data://shared/<domain>/<name>`",
        raw
    ))
}

pub(crate) fn resolve_context_workstream(
    state: &AppState,
    headers: &HeaderMap,
    explicit_ws: Option<&str>,
    active_scope: &str,
    scope_filter: &ScopeFilter,
) -> Option<Workstream> {
    if let Some(w) = explicit_ws.map(str::trim).filter(|s| !s.is_empty()) {
        return state.store.get_workstream_by_id_or_slug(w).ok().flatten();
    }
    let cwd = cwd_from_headers(headers);
    let (sid, explicit_sid) =
        resolve_effective_session_id(state, headers, cwd.as_deref(), active_scope);
    let sess = state.store.get_session(&sid).ok().flatten();
    if let Some(bound) = sess
        .as_ref()
        .and_then(|s| s.bound_workstream_id.as_deref())
        .and_then(|id| state.store.get_workstream_by_id_or_slug(id).ok().flatten())
        .filter(|w| explicit_sid || workstream_matches_cwd(w, cwd.as_deref()))
    {
        return Some(bound);
    }
    cwd.as_deref().and_then(|d| {
        state
            .store
            .get_cwd_hint_workstream(d)
            .ok()
            .flatten()
            .filter(|w| scope_filter.matches(&w.scope_id))
    })
}

fn json_str_vec(obj: &Value, key: &str) -> Vec<String> {
    obj.get(key)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(ToString::to_string))
                .collect()
        })
        .unwrap_or_default()
}

pub fn format_artifact_summary(a: &AssetRecord) -> Value {
    let name = a.uri.rsplit('/').next().unwrap_or(&a.uri).to_string();
    let ws_slug = a
        .provenance
        .get("workstream_slug")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let shorthand = if !ws_slug.is_empty() && a.uri.starts_with(&format!("data://ws/{}/", ws_slug)) {
        format!("@ws/{}", name)
    } else {
        a.uri.clone()
    };
    let sql_table = a
        .provenance
        .get("sql_table")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let row_count = a
        .provenance
        .get("row_count")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let columns = json_str_vec(&a.provenance, "columns");
    let pk_columns = json_str_vec(&a.provenance, "pk_columns");
    let versions: Vec<Value> = a
        .provenance
        .get("versions")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    json!({
        "asset_id": a.id,
        "uri": a.uri,
        "shorthand": shorthand,
        "name": name,
        "title": a.title,
        "description": a.description,
        "kind": a.kind,
        "version": a.current_version,
        "sql_table": sql_table,
        "row_count": row_count,
        "byte_size": a.byte_size,
        "columns": columns,
        "pk_columns": pk_columns,
        "role": a.provenance.get("role").cloned().unwrap_or(Value::Null),
        "versions": versions,
        "derived_from": a.derived_from,
        "scope_id": a.scope_id,
        "updated_at": a.updated_at,
    })
}

pub fn list_workstream_structured_artifacts(store: &Store, ws: &Workstream) -> Vec<Value> {
    let prefix = format!("data://ws/{}/", ws.slug);
    store
        .list_assets(None, None, 500, &ScopeFilter::All)
        .unwrap_or_default()
        .into_iter()
        .filter(|a| {
            a.uri.starts_with(&prefix)
                || a.provenance
                    .get("workstream_id")
                    .and_then(|v| v.as_str())
                    == Some(ws.id.as_str())
        })
        .map(|a| format_artifact_summary(&a))
        .collect()
}

fn push_asset_relation(
    rels: &mut BTreeMap<String, Vec<&'static str>>,
    uri: &str,
    rel: &'static str,
) {
    let entry = rels.entry(uri.to_string()).or_default();
    if !entry.contains(&rel) {
        entry.push(rel);
    }
}

/// Aggregate all non-skill Data Assets associated with a Workstream from 4 sources:
/// 1. `linked` — explicit links persisted in `workstream.provenance.linked_asset_uris`
/// 2. `workstream_data` — `@ws/<slug>/*` artifacts or `provenance.workstream_id == ws.id`
/// 3. `view_input` — datasets referenced by `input_assets` of this workstream's active Views
/// 4. `upstream` — catalog assets referenced via `derived_from` on any directly associated asset
pub fn list_workstream_linked_assets(store: &Store, ws: &Workstream) -> Vec<Value> {
    let live_cfg = store.live_config();
    let live_creds = store.live_credentials();
    let active_assets: Vec<AssetRecord> = store
        .list_assets(None, None, 500, &ScopeFilter::All)
        .unwrap_or_default()
        .into_iter()
        .filter(|a| a.kind != "skill")
        .collect();

    let mut by_uri: BTreeMap<String, AssetRecord> = BTreeMap::new();
    let mut uri_by_source_url: BTreeMap<String, String> = BTreeMap::new();
    for asset in active_assets {
        if !asset.source_url.is_empty() {
            uri_by_source_url.insert(asset.source_url.clone(), asset.uri.clone());
        }
        by_uri.insert(asset.uri.clone(), asset);
    }

    let mut rels: BTreeMap<String, Vec<&'static str>> = BTreeMap::new();
    let ws_prefix = format!("data://ws/{}/", ws.slug);
    let view_prefix = format!("view://ws/{}/", ws.slug);

    for uri in &ws.linked_asset_uris {
        if by_uri.contains_key(uri) {
            push_asset_relation(&mut rels, uri, "linked");
        }
    }

    for asset in by_uri.values() {
        if asset.uri.starts_with(&ws_prefix)
            || asset.provenance.get("workstream_id").and_then(Value::as_str)
                == Some(ws.id.as_str())
        {
            push_asset_relation(&mut rels, &asset.uri, "workstream_data");
        }
    }

    for v in store.list_views(&ScopeFilter::All, false).unwrap_or_default() {
        let belongs = v.uri.starts_with(&view_prefix)
            || v.provenance.get("workstream_id").and_then(Value::as_str) == Some(ws.id.as_str());
        if belongs {
            for input_uri in &v.input_assets {
                if by_uri.contains_key(input_uri) {
                    push_asset_relation(&mut rels, input_uri, "view_input");
                }
            }
        }
    }

    let direct_uris: Vec<String> = rels.keys().cloned().collect();
    for uri in &direct_uris {
        let asset = &by_uri[uri];
        for src in &asset.derived_from {
            if by_uri.contains_key(src) {
                push_asset_relation(&mut rels, src, "upstream");
            } else if let Some(mapped_uri) = uri_by_source_url.get(src) {
                push_asset_relation(&mut rels, mapped_uri, "upstream");
            }
        }
    }

    let mut items: Vec<(u8, String, String, Value)> = Vec::with_capacity(rels.len());
    for (uri, relations) in rels {
        let asset = &by_uri[&uri];
        let explicit = relations.contains(&"linked");
        let rank = if explicit {
            0
        } else if relations.contains(&"workstream_data") {
            1
        } else if relations.contains(&"view_input") {
            2
        } else {
            3
        };
        let health =
            crate::asset_store::inspect_unified_asset_health(store, &live_cfg, &live_creds, asset);
        let sql_table = asset
            .provenance
            .get("sql_table")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let entry = json!({
            "asset": asset,
            "health": health,
            "relations": relations,
            "explicit": explicit,
            "sql_table": sql_table,
        });
        items.push((rank, asset.updated_at.clone(), asset.title.clone(), entry));
    }
    items.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then(b.1.cmp(&a.1))
            .then(a.2.cmp(&b.2))
    });
    items.into_iter().map(|(_, _, _, v)| v).collect()
}

fn stage_readonly_view_file(src: &Path, staged: &Path) -> Result<()> {
    let parent = staged.parent().expect("staged view parent");
    fs::create_dir_all(parent)?;
    let tmp_name = format!(
        ".{}.{}.tmp",
        staged
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("staged"),
        new_ulid()
    );
    let tmp_path = parent.join(tmp_name);
    fs::copy(src, &tmp_path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o444));
    }
    let _ = fs::remove_file(staged);
    fs::rename(&tmp_path, staged)?;
    Ok(())
}

pub(crate) fn existing_local_artifact_path(
    store: &Store,
    asset: &AssetRecord,
    version: Option<&str>,
) -> Result<Option<PathBuf>> {
    let explicit_ver = version.map(str::trim).filter(|s| !s.is_empty());
    let want_ver = explicit_ver.unwrap_or(&asset.current_version);
    let ver_entry = asset
        .provenance
        .get("versions")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|item| item.get("version").and_then(Value::as_str) == Some(want_ver))
        });
    if explicit_ver.is_some() && ver_entry.is_none() && want_ver != asset.current_version {
        return Err(anyhow!(
            "version '{}' not found on artifact '{}'",
            want_ver,
            asset.uri
        ));
    }
    let (local_blob, ver_blake3) = if let Some(item) = ver_entry {
        (
            item.get("local_blob_sha256")
                .and_then(Value::as_str)
                .unwrap_or(""),
            item.get("blake3").and_then(Value::as_str),
        )
    } else {
        (asset.local_blob_sha256.as_str(), None)
    };
    let blake3_hash = match ver_blake3 {
        Some(h) if !h.is_empty() => h,
        _ if !local_blob.is_empty() => local_blob,
        _ => &asset.etag,
    };
    let ext = if asset.kind == "structured_json" {
        "json"
    } else {
        "parquet"
    };
    let tag_hash: String = blake3_hash.chars().take(24).collect();
    let staged = store
        .hydrated_cache_dir()
        .join("views")
        .join(format!("v_{}_{}.{}", want_ver, tag_hash, ext));
    if staged.is_file() {
        return Ok(Some(staged));
    }
    if !local_blob.is_empty() {
        let blob_path = store.managed_blob_path(local_blob);
        if blob_path.is_file() {
            return Ok(Some(blob_path));
        }
    }
    Ok(None)
}

pub(crate) fn is_artifact_locally_available(
    store: &Store,
    asset: &AssetRecord,
    version: Option<&str>,
) -> bool {
    existing_local_artifact_path(store, asset, version)
        .ok()
        .flatten()
        .is_some()
}

/// Materialize a specific version (or `current_version` when `None`) of a `data://` managed artifact
/// to a real-extension `.parquet` / `.json` path under `<cache_dir>/hydrated/views/`.
pub async fn materialize_data_artifact_version(
    state: &AppState,
    asset: &AssetRecord,
    version: Option<&str>,
) -> Result<PathBuf> {
    let want_ver = version
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&asset.current_version);
    let ver_entry = asset
        .provenance
        .get("versions")
        .and_then(|v| v.as_array())
        .and_then(|arr| {
            arr.iter()
                .find(|item| item.get("version").and_then(|x| x.as_str()) == Some(want_ver))
        });
    if version.is_some() && ver_entry.is_none() && want_ver != asset.current_version {
        return Err(anyhow!(
            "version '{}' not found on artifact '{}'",
            want_ver,
            asset.uri
        ));
    }

    let local_blob = ver_entry
        .and_then(|e| e.get("local_blob_sha256").and_then(|x| x.as_str()))
        .unwrap_or(&asset.local_blob_sha256);
    let object_key = ver_entry
        .and_then(|e| e.get("object_key").and_then(|x| x.as_str()))
        .unwrap_or(&asset.remote_prefix);
    let blake3_hash = ver_entry
        .and_then(|e| e.get("blake3").and_then(|x| x.as_str()))
        .filter(|s| !s.is_empty())
        .unwrap_or(if !local_blob.is_empty() {
            local_blob
        } else {
            &asset.etag
        });
    let encrypted = ver_entry
        .and_then(|e| e.get("encrypted").and_then(|x| x.as_bool()))
        .unwrap_or(object_key.ends_with(".enc"));

    let ext = if asset.kind == "structured_json" {
        "json"
    } else {
        "parquet"
    };
    let tag_hash: String = blake3_hash.chars().take(24).collect();
    let staged = state
        .store
        .hydrated_cache_dir()
        .join("views")
        .join(format!("v_{}_{}.{}", want_ver, tag_hash, ext));
    if staged.is_file() {
        let staged_bytes = fs::read(&staged)?;
        let hash_ok = blake3_hash.len() != 64
            || blake3::hash(&staged_bytes).to_hex().as_str() == blake3_hash;
        if hash_ok {
            state.store.write_managed_blob(&staged_bytes)?;
            return Ok(staged);
        }
        let _ = fs::remove_file(&staged);
    }

    let mut local_corrupt = false;
    if !local_blob.is_empty() {
        let blob_path = state.store.managed_blob_path(local_blob);
        if blob_path.is_file() {
            let blob_bytes = fs::read(&blob_path)?;
            let hash_ok = blake3_hash.len() != 64
                || blake3::hash(&blob_bytes).to_hex().as_str() == blake3_hash;
            if hash_ok {
                stage_readonly_view_file(&blob_path, &staged)?;
                return Ok(staged);
            }
            // Managed blob failed verification: keep the existing local copy untouched on disk
            // until a verified remote Data Plane replacement is downloaded (never destroy the
            // user's last local copy during a read operation).
            local_corrupt = true;
        }
    }

    if object_key.is_empty() {
        let reason = if local_corrupt {
            "local managed blob failed BLAKE3 verification (left untouched on disk) and has no remote Data Plane copy"
        } else {
            "has neither local blob nor remote Data Plane key"
        };
        return Err(anyhow!("artifact '{}@{}' {}", asset.uri, want_ver, reason));
    }
    let Some(dp) = resolve_ready_data_plane(&state.store) else {
        return Err(anyhow!(
            "artifact '{}@{}' is not cached locally and Personal Data Plane is not configured",
            asset.uri,
            want_ver
        ));
    };

    let cfg = state.store.live_config();
    let max_cache_bytes = cfg.data_plane.max_cache_bytes();
    let expected_full_hash = blake3_hash.to_string();
    let obj_key_owned = object_key.to_string();
    let _cache_key = crate::hydrated_cache::HydratedCacheManager::compute_cache_key(
        &dp.bucket,
        &obj_key_owned,
        &expected_full_hash,
    );
    let fetch_res = state
        .hydrated_cache
        .get_or_fetch(
            &state.store,
            HydrateFetchMeta {
                asset_id: &asset.id,
                source_url: &asset.source_url,
                bucket: &dp.bucket,
                object_key: &obj_key_owned,
                etag: &expected_full_hash,
            },
            max_cache_bytes,
            || async {
                let wire = dp.op.read(&obj_key_owned).await?.to_vec();
                let plain = if encrypted {
                    let key = load_key(state.store.home(), &cfg.sync).map_err(|_| {
                        anyhow!(
                            "encrypted artifact '{}' requires sync.key / {}",
                            obj_key_owned,
                            kernel_core::branding::ENV_SYNC_KEY
                        )
                    })?;
                    decrypt_segment(&key, &obj_key_owned, &wire)?
                } else {
                    wire
                };
                if expected_full_hash.len() == 64
                    && blake3::hash(&plain).to_hex().as_str() != expected_full_hash
                {
                    return Err(anyhow!(
                        "artifact '{}' BLAKE3 mismatch against expected {}",
                        obj_key_owned,
                        expected_full_hash
                    ));
                }
                Ok(plain)
            },
        )
        .await;
    let (plain_bytes, _) = fetch_res?;
    let blob_sha = state.store.write_managed_blob(&plain_bytes)?;
    let blob_path = state.store.managed_blob_path(&blob_sha);
    stage_readonly_view_file(&blob_path, &staged)?;
    Ok(staged)
}

fn resolve_target_artifact(
    store: &Store,
    raw_target: Option<&str>,
    bound_slug: Option<&str>,
    op_name: &str,
) -> std::result::Result<(ParsedDataUri, AssetRecord), Response> {
    let Some(raw) = raw_target else {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            format!("target is required for {}", op_name),
        ));
    };
    let parsed = parse_data_uri(raw, bound_slug)
        .map_err(|e| err_resp(StatusCode::BAD_REQUEST, e.to_string()))?;
    let asset = store
        .get_asset(&parsed.base_uri)
        .ok()
        .flatten()
        .ok_or_else(|| {
            err_resp(
                StatusCode::NOT_FOUND,
                format!("structured artifact not found: {}", parsed.base_uri),
            )
        })?;
    Ok((parsed, asset))
}

async fn read_materialized_artifact_bytes(
    state: &AppState,
    asset: &AssetRecord,
    version: Option<&str>,
) -> std::result::Result<Vec<u8>, Response> {
    let local_path = materialize_data_artifact_version(state, asset, version)
        .await
        .map_err(|e| err_resp(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(fs::read(&local_path).expect("read materialized artifact view"))
}

fn read_input_payload(req: &DataPutItemReq) -> Result<Vec<u8>> {
    if let Some(p) = req.path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        return fs::read(p).map_err(|e| anyhow!("failed to read '{}': {}", p, e));
    }
    if let Some(b64) = req
        .content_base64
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| anyhow!("invalid base64 payload: {}", e));
    }
    if let Some(txt) = req.content.as_ref() {
        return Ok(txt.as_bytes().to_vec());
    }
    Err(anyhow!(
        "chaosfold data put requires `--file <path|->`, inline content, or `--sql <SELECT ...>`"
    ))
}

fn parse_data_role(raw: Option<&str>) -> std::result::Result<Option<String>, Response> {
    let Some(r) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    match r.to_ascii_lowercase().as_str() {
        "intermediate" | "raw" => Ok(Some("intermediate".to_string())),
        "deliverable" => Ok(Some("deliverable".to_string())),
        "state" => Ok(Some("state".to_string())),
        _ => Err(err_resp(
            StatusCode::BAD_REQUEST,
            format!(
                "invalid --role '{}' (expected 'intermediate', 'raw', 'deliverable', or 'state')",
                r
            ),
        )),
    }
}

async fn parse_rows_for_ledger(
    raw_bytes: &[u8],
    format_hint: Option<&str>,
) -> Result<Vec<Map<String, Value>>> {
    let hint = format_hint
        .map(|s| s.trim().trim_start_matches('.').to_ascii_lowercase())
        .unwrap_or_default();
    let trimmed_opt = (matches!(hint.as_str(), "" | "json" | "jsonl" | "ndjson")
        && !raw_bytes.starts_with(b"PAR1"))
    .then(|| std::str::from_utf8(raw_bytes).ok())
    .flatten()
    .map(str::trim);
    if let Some(trimmed) = trimmed_opt {
        if trimmed.starts_with('[') {
            let arr: Vec<Map<String, Value>> = serde_json::from_str(trimmed)
                .map_err(|e| anyhow!("invalid JSON object array for ledger: {}", e))?;
            return Ok(arr);
        }
        if trimmed.starts_with('{') {
            let mut rows = Vec::new();
            for line in trimmed.lines().map(str::trim).filter(|l| !l.is_empty()) {
                let obj: Map<String, Value> = serde_json::from_str(line)
                    .map_err(|e| anyhow!("invalid JSONL row: {}", e))?;
                rows.push(obj);
            }
            return Ok(rows);
        }
    }
    let mat = ingest_tabular_bytes_to_parquet(
        raw_bytes,
        format_hint,
        DEFAULT_INGEST_MAX_ROWS,
        DEFAULT_INGEST_TIMEOUT_MS,
    )
    .await?;
    let (_, rows) = decode_parquet_rows(&mat.parquet_bytes, DEFAULT_INGEST_MAX_ROWS)?;
    Ok(rows)
}

fn pk_tuple_for_row(row: &Map<String, Value>, pk_cols: &[String]) -> Result<Vec<String>> {
    let mut key = Vec::with_capacity(pk_cols.len());
    for pk in pk_cols {
        let val = row
            .get(pk)
            .filter(|v| !v.is_null())
            .ok_or_else(|| anyhow!("every row must contain non-null --pk column '{}'", pk))?;
        let token = match val {
            Value::String(t) => t.clone(),
            other => other.to_string(),
        };
        key.push(token);
    }
    Ok(key)
}

fn merge_rows_by_pk(
    mut merged: Vec<Map<String, Value>>,
    incoming: Vec<Map<String, Value>>,
    pk_cols: &[String],
) -> Result<(Vec<u8>, Vec<String>)> {
    for pk in pk_cols {
        let valid = pk.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && pk.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid {
            return Err(anyhow!("invalid --pk column identifier '{}'", pk));
        }
    }
    if incoming.is_empty() {
        return Err(anyhow!("--pk merge requires at least one incoming row"));
    }
    let had_prev = !merged.is_empty();
    let mut all_cols: Vec<String> = Vec::new();
    let mut col_set: HashSet<String> = HashSet::new();
    let mut pk_index: HashMap<Vec<String>, usize> = HashMap::with_capacity(merged.len());
    for (idx, r) in merged.iter().enumerate() {
        for k in r.keys() {
            if col_set.insert(k.clone()) {
                all_cols.push(k.clone());
            }
        }
        let key = pk_tuple_for_row(r, pk_cols)?;
        if pk_index.insert(key, idx).is_some() {
            return Err(anyhow!(
                "existing dataset contains duplicate --pk key; rewrite without --pk to deduplicate first"
            ));
        }
    }
    let mut added_cols: Vec<String> = Vec::new();
    for inc in incoming {
        for (k, v) in &inc {
            if v.is_object() || v.is_array() {
                return Err(anyhow!(
                    "--pk merge only supports scalar columns; incoming column '{}' has a nested value. Rewrite without --pk instead.",
                    k
                ));
            }
        }
        let target_key = pk_tuple_for_row(&inc, pk_cols)?;
        for k in inc.keys() {
            if col_set.insert(k.clone()) {
                all_cols.push(k.clone());
                if had_prev {
                    added_cols.push(k.clone());
                }
            }
        }
        if let Some(&pos) = pk_index.get(&target_key) {
            for (k, v) in inc {
                merged[pos].insert(k, v);
            }
        } else {
            let pos = merged.len();
            merged.push(inc);
            pk_index.insert(target_key, pos);
        }
    }
    let mut jsonl = Vec::new();
    for mut row in merged {
        for c in &all_cols {
            row.entry(c.clone()).or_insert(Value::Null);
        }
        let line = serde_json::to_vec(&row).expect("serialize merged row");
        jsonl.extend_from_slice(&line);
        jsonl.push(b'\n');
    }
    Ok((jsonl, added_cols))
}

fn is_structured_json_doc_mode(req: &DataPutItemReq, raw_bytes: &[u8]) -> bool {
    let fmt = req
        .format
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    if matches!(fmt.as_str(), "json-doc" | "json_doc" | "json-object") {
        return true;
    }
    if !fmt.is_empty() {
        return false;
    }
    let is_json_ext = req
        .path
        .as_deref()
        .is_some_and(|p| p.trim().to_ascii_lowercase().ends_with(".json"));
    is_json_ext
        && serde_json::from_slice::<Map<String, Value>>(raw_bytes).is_ok()
}

struct PreparedDataPut {
    parsed: ParsedDataUri,
    owner_ws: Option<Workstream>,
    existing: Option<AssetRecord>,
    id: String,
    sql_table: String,
    title: String,
    description: String,
    note: String,
    target_scope: String,
    next_derived: Vec<String>,
    eff_pk_cols: Vec<String>,
    eff_role: Option<String>,
    added_cols: Vec<String>,
    plain_bytes: Vec<u8>,
    blake3_hash: String,
    kind: &'static str,
    mime_type: &'static str,
    ext: &'static str,
    row_count: usize,
    col_names: Vec<String>,
    schema_json: Value,
    changed: bool,
    version: String,
    want_encrypt: bool,
    source_path: Option<String>,
}

fn ensure_compatible_data_kind(
    existing: Option<&AssetRecord>,
    target_kind: &str,
) -> std::result::Result<(), Response> {
    if let Some(prev) = existing {
        if prev.kind != target_kind {
            return Err(err_resp(
                StatusCode::BAD_REQUEST,
                format!(
                    "cannot change dataset '{}' kind from '{}' to '{}'; use a distinct URI",
                    prev.uri, prev.kind, target_kind
                ),
            ));
        }
    }
    Ok(())
}

fn collect_active_sql_tables(store: &Store) -> HashSet<String> {
    crate::analytical::collect_catalog_sql_tables(store)
}

async fn prepare_data_put_candidate(
    state: &AppState,
    item: &DataPutItemReq,
    explicit_outer_ws: Option<&str>,
    default_bound_slug: Option<&str>,
    default_scope: Option<&str>,
    used_sql_tables: &mut HashSet<String>,
) -> std::result::Result<PreparedDataPut, Response> {
    let Some(raw_target) = item.target.as_deref() else {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "target (@ws/<name> or data://...) is required",
        ));
    };
    let explicit_role = parse_data_role(item.role.as_deref())?;
    let explicit_ws = item
        .workstream
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| explicit_outer_ws.map(str::trim).filter(|s| !s.is_empty()));
    let item_bound_ws = match explicit_ws {
        Some(w) => match state.store.get_workstream_by_id_or_slug(w).ok().flatten() {
            Some(ws) => Some(ws),
            None => {
                return Err(err_resp(
                    StatusCode::BAD_REQUEST,
                    format!("workstream '{}' not found", w),
                ))
            }
        },
        None => None,
    };
    let eff_bound_slug = item_bound_ws
        .as_ref()
        .map(|w| w.slug.as_str())
        .or(default_bound_slug);
    let parsed = match parse_data_uri(raw_target, eff_bound_slug) {
        Ok(p) => p,
        Err(e) => return Err(err_resp(StatusCode::BAD_REQUEST, e.to_string())),
    };
    let owner_ws = if parsed.namespace == "ws" {
        state
            .store
            .get_workstream_by_id_or_slug(&parsed.owner_slug)
            .ok()
            .flatten()
    } else {
        None
    };
    let existing = state.store.get_asset(&parsed.base_uri).ok().flatten();
    let id = existing
        .as_ref()
        .map(|a| a.id.clone())
        .unwrap_or_else(|| format!("ast_{}", new_ulid()));
    let mut title = item
        .title
        .as_ref()
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .or_else(|| existing.as_ref().map(|a| a.title.clone()))
        .unwrap_or_else(|| parsed.name.clone());
    let mut description = item
        .description
        .as_ref()
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .or_else(|| existing.as_ref().map(|a| a.description.clone()))
        .unwrap_or_default();
    let mut note = item.note.clone().unwrap_or_default();
    guard_fields_mut(state, &mut [&mut title, &mut description, &mut note])?;
    let req_scope = item.scope.as_deref().or(default_scope);
    let target_scope = req_scope
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "all")
        .map(ToString::to_string)
        .or_else(|| owner_ws.as_ref().map(|w| w.scope_id.clone()))
        .or_else(|| existing.as_ref().map(|a| a.scope_id.clone()))
        .unwrap_or_else(|| kernel_core::branding::DEFAULT_SCOPE_ID.to_string());
    let next_derived: Vec<String> = if !item.derived_from.is_empty() {
        item.derived_from.clone()
    } else {
        existing
            .as_ref()
            .map(|a| a.derived_from.clone())
            .unwrap_or_default()
    };
    let eff_role = explicit_role.or_else(|| {
        existing
            .as_ref()
            .and_then(|a| a.provenance.get("role").and_then(Value::as_str))
            .map(ToString::to_string)
    });
    let eff_pk_cols: Vec<String> = if !item.pk.is_empty() {
        item.pk.clone()
    } else {
        existing
            .as_ref()
            .map(|a| json_str_vec(&a.provenance, "pk_columns"))
            .unwrap_or_default()
    };
    let mut added_cols: Vec<String> = Vec::new();

    // Pure ZSTD Parquet (`structured_dataset`) or Structured JSON Doc (`structured_json`) — NEVER SQLite!
    let (plain_bytes, blake3_hash, kind, mime_type, ext, row_count, col_names, schema_json) =
        if !item.pk.is_empty() {
            let raw_bytes = match read_input_payload(item) {
                Ok(b) => b,
                Err(e) => return Err(err_resp(StatusCode::BAD_REQUEST, e.to_string())),
            };
            let fmt_hint = item.format.as_deref().or_else(|| {
                item.path
                    .as_deref()
                    .and_then(|p| Path::new(p).extension().and_then(|e| e.to_str()))
            });
            let inc_rows = match parse_rows_for_ledger(&raw_bytes, fmt_hint).await {
                Ok(r) => r,
                Err(e) => return Err(err_resp(StatusCode::BAD_REQUEST, e.to_string())),
            };
            let prev_rows = if let Some(prev_ast) = existing.as_ref() {
                ensure_compatible_data_kind(Some(prev_ast), "structured_dataset")?;
                let prev_bytes = read_materialized_artifact_bytes(state, prev_ast, None).await?;
                match kernel_data::decode_scalar_parquet_rows(&prev_bytes, DEFAULT_INGEST_MAX_ROWS)
                    .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
                {
                    Ok((_, rows)) => rows,
                    Err(nested_msg) => return Err(err_resp(StatusCode::BAD_REQUEST, nested_msg)),
                }
            } else {
                Vec::new()
            };
            let (merged_jsonl, newly_added) = match merge_rows_by_pk(prev_rows, inc_rows, &item.pk) {
                Ok(res) => res,
                Err(e) => return Err(err_resp(StatusCode::BAD_REQUEST, e.to_string())),
            };
            added_cols = newly_added;
            let mat = match ingest_tabular_bytes_to_parquet(
                &merged_jsonl,
                Some("jsonl"),
                DEFAULT_INGEST_MAX_ROWS,
                DEFAULT_INGEST_TIMEOUT_MS,
            )
            .await
            {
                Ok(m) => m,
                Err(e) => return Err(err_resp(StatusCode::BAD_REQUEST, e.to_string())),
            };
            (
                mat.parquet_bytes,
                mat.blake3_hash,
                "structured_dataset",
                "application/vnd.apache.parquet",
                "parquet",
                mat.row_count,
                mat.columns,
                mat.schema_json,
            )
        } else if let Some(sql_query) = item.sql.as_deref().map(str::trim).filter(|s| !s.is_empty())
        {
            let sources = match resolve_sources_for_sql_pub(state, sql_query).await {
                Ok(s) => s,
                Err(e) => return Err(err_resp(StatusCode::BAD_REQUEST, e.to_string())),
            };
            let mat = match materialize_sql_to_parquet(
                state.store.tables_db(),
                &sources,
                sql_query,
                DEFAULT_INGEST_MAX_ROWS,
                DEFAULT_INGEST_TIMEOUT_MS,
            )
            .await
            {
                Ok(m) => m,
                Err(e) => return Err(err_resp(StatusCode::BAD_REQUEST, e.to_string())),
            };
            (
                mat.parquet_bytes,
                mat.blake3_hash,
                "structured_dataset",
                "application/vnd.apache.parquet",
                "parquet",
                mat.row_count,
                mat.columns,
                mat.schema_json,
            )
        } else {
            let raw_bytes = match read_input_payload(item) {
                Ok(b) => b,
                Err(e) => return Err(err_resp(StatusCode::BAD_REQUEST, e.to_string())),
            };
            if is_structured_json_doc_mode(item, &raw_bytes) {
                let parsed_obj: Map<String, Value> = match serde_json::from_slice(&raw_bytes) {
                    Ok(o) => o,
                    Err(e) => {
                        return Err(err_resp(
                            StatusCode::BAD_REQUEST,
                            format!("invalid JSON object: {}", e),
                        ))
                    }
                };
                let top_keys: Vec<String> = parsed_obj.keys().cloned().collect();
                let mut json_val = Value::Object(parsed_obj);
                guard_json_value(state, &mut json_val)?;
                let canonical = serde_json::to_vec_pretty(&json_val).expect("serialize json");
                let hash = blake3::hash(&canonical).to_hex().to_string();
                let sch = json!({
                    "format": "json_doc",
                    "top_keys": top_keys,
                });
                (
                    canonical,
                    hash,
                    "structured_json",
                    "application/json",
                    "json",
                    1usize,
                    top_keys,
                    sch,
                )
            } else {
                let fmt_hint = item.format.as_deref().or_else(|| {
                    item.path
                        .as_deref()
                        .and_then(|p| Path::new(p).extension().and_then(|e| e.to_str()))
                });
                let mat = match ingest_tabular_bytes_to_parquet(
                    &raw_bytes,
                    fmt_hint,
                    DEFAULT_INGEST_MAX_ROWS,
                    DEFAULT_INGEST_TIMEOUT_MS,
                )
                .await
                {
                    Ok(m) => m,
                    Err(e) => return Err(err_resp(StatusCode::BAD_REQUEST, e.to_string())),
                };
                (
                    mat.parquet_bytes,
                    mat.blake3_hash,
                    "structured_dataset",
                    "application/vnd.apache.parquet",
                    "parquet",
                    mat.row_count,
                    mat.columns,
                    mat.schema_json,
                )
            }
        };

    ensure_compatible_data_kind(existing.as_ref(), kind)?;
    let sql_table = if kind == "structured_dataset" {
        existing
            .as_ref()
            .and_then(|a| crate::analytical::catalog_table_name_for_asset(&state.store, &a.id))
            .unwrap_or_else(|| unique_table_name(&parsed.default_sql_table, used_sql_tables))
    } else {
        parsed.default_sql_table.clone()
    };

    let prev_hash = existing
        .as_ref()
        .and_then(|a| a.provenance.get("latest_blake3").and_then(|v| v.as_str()))
        .unwrap_or_default();
    let changed = existing.is_none() || prev_hash != blake3_hash;
    let version = bump_version_label(
        existing.as_ref().map(|a| a.current_version.as_str()),
        changed,
    );
    let live_cfg = state.store.live_config();
    let existing_cur_ver_enc = existing
        .as_ref()
        .and_then(|a| a.provenance.get("versions").and_then(|v| v.as_array()))
        .and_then(|arr| {
            arr.iter()
                .rev()
                .find(|e| e.get("version").and_then(|x| x.as_str()) == Some(version.as_str()))
        })
        .and_then(|e| e.get("encrypted").and_then(|x| x.as_bool()))
        .unwrap_or(false);
    let want_encrypt =
        item.encrypt || live_cfg.data_plane.encrypt_tables || (!changed && existing_cur_ver_enc);

    Ok(PreparedDataPut {
        parsed,
        owner_ws,
        existing,
        id,
        sql_table,
        title,
        description,
        note,
        target_scope,
        next_derived,
        eff_pk_cols,
        eff_role,
        added_cols,
        plain_bytes,
        blake3_hash,
        kind,
        mime_type,
        ext,
        row_count,
        col_names,
        schema_json,
        changed,
        version,
        want_encrypt,
        source_path: item.path.clone(),
    })
}

async fn commit_prepared_data_puts(
    state: &AppState,
    headers: &HeaderMap,
    prepared: Vec<PreparedDataPut>,
) -> std::result::Result<(Vec<Value>, Vec<Value>, Vec<String>), Response> {
    let gate_candidates: Vec<InMemoryDatasetCandidate<'_>> = prepared
        .iter()
        .filter(|p| p.kind == "structured_dataset")
        .map(|p| InMemoryDatasetCandidate {
            base_uri: &p.parsed.base_uri,
            existing_asset: p.existing.as_ref(),
            plain_bytes: &p.plain_bytes,
            next_version: &p.version,
            blake3: &p.blake3_hash,
            schema_json: &p.schema_json,
        })
        .collect();
    let pre_eval_views = if gate_candidates.is_empty() {
        PreCommitViewGateOutcome::default()
    } else {
        pre_commit_data_put_batch_gate(state, &gate_candidates).await?
    };

    let live_cfg = state.store.live_config();
    let ready_dp = resolve_ready_data_plane(&state.store);
    let now = now_utc_rfc3339();
    let mut scoped_ops: Vec<(String, OpPayload)> = Vec::with_capacity(prepared.len());
    let mut item_responses: Vec<Value> = Vec::with_capacity(prepared.len());
    let mut unlinked_to_track: Vec<String> = Vec::new();
    let mut emit_targets: Vec<(String, Option<String>)> = Vec::with_capacity(prepared.len());
    let mut candidate_paths: Vec<String> = Vec::new();
    let mut first_ws_id: Option<String> = None;

    for p in prepared {
        let local_blob_hash = state
            .store
            .write_managed_blob(&p.plain_bytes)
            .map_err(|e| {
                err_resp(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("write managed blob failed: {}", e),
                )
            })?;
        let rel_art_key = format!(
            "artifacts/{}/{}/{}/{}-{}.{}{}",
            p.parsed.namespace,
            p.parsed.owner_slug,
            p.parsed.name,
            p.version,
            &p.blake3_hash[..16],
            p.ext,
            if p.want_encrypt { ".enc" } else { "" }
        );
        let (source_url, mount_name, remote_prefix) = if let Some(ref dp) = ready_dp {
            let remote_key = format!("{}{}", dp.key_prefix, rel_art_key);
            let wire_bytes = if p.want_encrypt {
                let key = match load_key(state.store.home(), &live_cfg.sync) {
                    Ok(k) => k,
                    Err(_) => {
                        return Err(err_resp(
                            StatusCode::BAD_REQUEST,
                            format!(
                                "encrypted {} data put requires ~/{}/sync.key or {}",
                                kernel_core::branding::CLI_BIN,
                                kernel_core::branding::DEFAULT_HOME_DIR_NAME,
                                kernel_core::branding::ENV_SYNC_KEY
                            ),
                        ))
                    }
                };
                encrypt_segment(&key, &remote_key, &p.plain_bytes).expect("encrypt artifact")
            } else {
                p.plain_bytes.clone()
            };
            if let Err(e) = dp.op.write(&remote_key, wire_bytes.clone()).await {
                return Err(err_resp(
                    StatusCode::BAD_GATEWAY,
                    format!("Data Plane upload failed: {}", e),
                ));
            }
            let _ = state.store.record_data_plane_upload(
                &dp.upload_marker("data_artifact", &format!("{}:{}", p.parsed.base_uri, remote_key)),
                &remote_key,
                p.kind,
                &p.blake3_hash,
                wire_bytes.len() as i64,
                p.want_encrypt,
            );
            let src = if dp.bucket.is_empty() {
                format!("fs://{}/{}", dp.root, remote_key)
            } else {
                format!("{}://{}/{}", dp.provider, dp.bucket, remote_key)
            };
            (src, dp.mount_name.clone(), remote_key)
        } else {
            (String::new(), "managed_local".into(), String::new())
        };

        let mut versions_arr: Vec<Value> = p
            .existing
            .as_ref()
            .and_then(|a| a.provenance.get("versions").and_then(|v| v.as_array()))
            .cloned()
            .unwrap_or_default();
        if p.changed || versions_arr.is_empty() {
            versions_arr.push(json!({
                "version": p.version,
                "sql_table": format!("{}_{}", p.sql_table, p.version),
                "object_key": remote_prefix,
                "local_blob_sha256": local_blob_hash,
                "blake3": p.blake3_hash,
                "byte_size": p.plain_bytes.len(),
                "row_count": p.row_count,
                "columns": p.col_names,
                "encrypted": p.want_encrypt,
                "note": p.note,
                "created_at": now,
            }));
        } else {
            for cur_obj in versions_arr.iter_mut().filter_map(Value::as_object_mut) {
                if cur_obj.get("version").and_then(Value::as_str) == Some(p.version.as_str()) {
                    cur_obj.insert("local_blob_sha256".into(), json!(local_blob_hash));
                    cur_obj.insert("encrypted".into(), json!(p.want_encrypt));
                    if !remote_prefix.is_empty() {
                        cur_obj.insert("object_key".into(), json!(remote_prefix));
                    }
                }
            }
        }

        let recipe = if p.kind == "structured_dataset" {
            format!("SELECT * FROM {} LIMIT 50", p.sql_table)
        } else {
            format!("chaosfold data get {} --materialize-path", p.parsed.base_uri)
        };
        let desc = AssetDescriptor {
            granularity: if p.kind == "structured_dataset" {
                "collection".into()
            } else {
                "artifact".into()
            },
            catalog_status: "described".into(),
            when_to_use: if p.description.is_empty() {
                format!("Structured artifact '{}'", p.parsed.name)
            } else {
                p.description.clone()
            },
            access_recipe: recipe.clone(),
            virtual_path: p.parsed.virtual_path.clone(),
            aliases: vec![p.parsed.name.clone(), p.sql_table.clone()],
            ..Default::default()
        }
        .normalized(p.kind, 1, &p.description);

        let prov = json!({
            "workstream_id": p.owner_ws.as_ref().map(|w| &w.id),
            "workstream_slug": p.owner_ws.as_ref().map(|w| &w.slug),
            "sql_table": if p.kind == "structured_dataset" { Value::String(p.sql_table.clone()) } else { Value::Null },
            "pk_columns": p.eff_pk_cols,
            "role": p.eff_role,
            "latest_blake3": p.blake3_hash,
            "row_count": p.row_count,
            "columns": p.col_names,
            "encrypted": p.want_encrypt,
            "versions": versions_arr,
        });
        let remote_synced = !remote_prefix.is_empty();
        let remote_url = (!source_url.is_empty()).then(|| source_url.clone());
        let ws_id = p.owner_ws.as_ref().map(|w| w.id.clone());
        if first_ws_id.is_none() {
            first_ws_id = ws_id.clone();
        }
        let op = OpPayload::AssetUpsert {
            id: p.id.clone(),
            uri: p.parsed.base_uri.clone(),
            title: p.title,
            description: p.description,
            kind: p.kind.into(),
            storage_mode: "managed".into(),
            source_url,
            mount_name: mount_name.clone(),
            remote_prefix,
            local_blob_sha256: local_blob_hash,
            mime_type: p.mime_type.into(),
            byte_size: p.plain_bytes.len() as i64,
            object_count: 1,
            etag: p.blake3_hash[..16].to_string(),
            schema: p.schema_json.clone(),
            descriptor: desc,
            current_version: p.version.clone(),
            tags: vec!["structured_data".into()],
            derived_from: p.next_derived,
            provenance: prov,
            verification_status: "verified".into(),
            timestamp: now.clone(),
        };
        scoped_ops.push((p.target_scope, op));
        emit_targets.push((p.id.clone(), ws_id));
        if let Some(sp) = p.source_path {
            candidate_paths.push(sp);
        }

        let item_linked = pre_eval_views
            .per_dataset_linked_views
            .get(&p.parsed.base_uri)
            .cloned()
            .unwrap_or_default();
        if p.kind == "structured_dataset"
            && item_linked.is_empty()
            && p.eff_role.as_deref() != Some("intermediate")
            && (p.parsed.namespace == "ws"
                || matches!(p.eff_role.as_deref(), Some("deliverable" | "state")))
        {
            unlinked_to_track.push(p.parsed.base_uri.clone());
        }
        let hint = build_data_put_view_hint(
            &p.parsed.base_uri,
            p.kind,
            p.eff_role.as_deref(),
            versions_arr.len(),
            p.row_count,
            p.col_names.len(),
            &item_linked,
        );
        let mut resp_obj = json!({
            "status": "ok",
            "asset_id": p.id,
            "uri": p.parsed.base_uri,
            "kind": p.kind,
            "format": p.ext,
            "version": p.version,
            "changed": p.changed,
            "role": p.eff_role,
            "storage_backend": mount_name,
            "remote_synced": remote_synced,
            "remote_url": remote_url,
            "row_count": p.row_count,
            "byte_size": p.plain_bytes.len(),
            "blake3": p.blake3_hash,
            "columns": p.col_names,
            "pk_columns": p.eff_pk_cols,
            "added_columns": p.added_cols,
            "sql_table": (p.kind == "structured_dataset").then_some(p.sql_table.clone()),
            "version_sql_table": (p.kind == "structured_dataset").then(|| format!("{}_{}", p.sql_table, p.version)),
            "access_recipe": recipe,
            "schema": p.schema_json,
            "linked_views": item_linked,
        });
        if let Some(h) = hint {
            resp_obj
                .as_object_mut()
                .expect("put response object")
                .insert("next_hint".into(), json!(h));
        }
        item_responses.push(resp_obj);
    }

    state
        .store
        .commit_scoped_ops(actor_from_headers(headers, "api"), scoped_ops)
        .map_err(|e| {
            err_resp(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("commit data put ops failed: {}", e),
            )
        })?;
    for path in candidate_paths {
        let _ = state.store.mark_candidates_indexed_for_source(&path);
    }
    mark_persisted_from_headers(state, headers);
    if !unlinked_to_track.is_empty() {
        let _ = state.store.record_session_unlinked_datasets(
            session_id_from_headers(headers).as_deref(),
            cwd_from_headers(headers).as_deref(),
            &unlinked_to_track,
        );
    }
    for (asset_id, ws_id) in emit_targets {
        state.emit("asset_registered", &asset_id, ws_id, None);
    }
    apply_post_commit_view_status_updates(state, first_ws_id, pre_eval_views.local_status_updates);

    Ok((item_responses, pre_eval_views.linked_views, unlinked_to_track))
}

pub async fn data_manage(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Json(req): Json<DataManageBody>,
) -> Response {
    let (mut active_scope, mut scope_filter) =
        resolve_read_scope(&state, &headers, req.scope.as_deref(), false);
    if req.scope.as_deref().map(str::trim).filter(|s| !s.is_empty()).is_none() {
        if let Some(cwd_str) = cwd_from_headers(&headers) {
            active_scope =
                kernel_core::scope::resolve_project_scope(Path::new(&cwd_str), None).scope_id;
            scope_filter = kernel_core::scope::build_scope_filter(
                &active_scope,
                state.store.config().scope_mode,
                None,
            );
        }
    }
    let ctx_ws = resolve_context_workstream(
        &state,
        &headers,
        req.workstream.as_deref(),
        &active_scope,
        &scope_filter,
    );
    let bound_slug = ctx_ws.as_ref().map(|w| w.slug.as_str());

    match req.action.as_str() {
        "ls" | "list" => {
            let raw_target = req.target.as_deref().map(str::trim).unwrap_or("");
            let prefix = if raw_target.is_empty() || raw_target == "@ws" || raw_target == "@ws/" {
                match bound_slug {
                    Some(ws) => format!("data://ws/{}/", ws),
                    None => "data://".to_string(),
                }
            } else if kernel_core::models::is_structured_data_uri(raw_target) {
                if raw_target.ends_with('/') {
                    raw_target.to_string()
                } else {
                    format!("{}/", raw_target)
                }
            } else if let Some(rest) = raw_target.strip_prefix("@shared/") {
                format!("data://shared/{}/", rest.trim_matches('/'))
            } else {
                match parse_data_uri(raw_target, bound_slug) {
                    Ok(p) => p.base_uri,
                    Err(e) => return err_resp(StatusCode::BAD_REQUEST, e.to_string()),
                }
            };
            let exact = prefix.trim_end_matches('/');
            let effective_filter = if kernel_core::models::is_ws_data_uri(&prefix) {
                &ScopeFilter::All
            } else {
                &scope_filter
            };
            let items: Vec<Value> = state
                .store
                .list_assets_by_uri_prefix(exact, &prefix, effective_filter)
                .unwrap_or_default()
                .into_iter()
                .map(|a| format_artifact_summary(&a))
                .collect();
            Json(json!({
                "status": "ok",
                "prefix": prefix,
                "total": items.len(),
                "items": items,
            }))
            .into_response()
        }
        "put" => {
            let _put_guard = state.data_put_lock.lock().await;
            let mut used_sql_tables = collect_active_sql_tables(&state.store);
            let item = DataPutItemReq {
                target: req.target,
                path: req.path,
                content: req.content,
                content_base64: req.content_base64,
                sql: req.sql,
                format: req.format,
                pk: req.pk,
                title: req.title,
                description: req.description,
                note: req.note,
                derived_from: req.derived_from,
                workstream: req.workstream,
                encrypt: req.encrypt,
                scope: req.scope.clone(),
                role: req.role,
            };
            let prepared = match prepare_data_put_candidate(
                &state,
                &item,
                None,
                bound_slug,
                req.scope.as_deref(),
                &mut used_sql_tables,
            )
            .await
            {
                Ok(p) => p,
                Err(resp) => return resp,
            };
            match commit_prepared_data_puts(&state, &headers, vec![prepared]).await {
                Ok((mut items, _, _)) => Json(items.pop().expect("single put item")).into_response(),
                Err(resp) => resp,
            }
        }
        "put_batch" => {
            if req.items.is_empty() || req.items.len() > MAX_DATA_PUT_BATCH_ITEMS {
                return err_resp(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "`put_batch` requires 1..={} items (got {})",
                        MAX_DATA_PUT_BATCH_ITEMS,
                        req.items.len()
                    ),
                );
            }
            let _put_guard = state.data_put_lock.lock().await;
            let mut used_sql_tables = collect_active_sql_tables(&state.store);
            let mut prepared = Vec::with_capacity(req.items.len());
            let mut seen_uris = BTreeSet::new();
            for item in &req.items {
                let cand = match prepare_data_put_candidate(
                    &state,
                    item,
                    req.workstream.as_deref(),
                    bound_slug,
                    req.scope.as_deref(),
                    &mut used_sql_tables,
                )
                .await
                {
                    Ok(p) => p,
                    Err(resp) => return resp,
                };
                if !seen_uris.insert(cand.parsed.base_uri.clone()) {
                    return err_resp(
                        StatusCode::BAD_REQUEST,
                        format!(
                            "duplicate target '{}' inside a single `put_batch` request",
                            cand.parsed.base_uri
                        ),
                    );
                }
                prepared.push(cand);
            }
            match commit_prepared_data_puts(&state, &headers, prepared).await {
                Ok((items, linked_views, unlinked)) => {
                    let mut resp_obj = json!({
                        "status": "ok",
                        "total": items.len(),
                        "items": items,
                        "linked_views": linked_views,
                    });
                    if !unlinked.is_empty() {
                        let shorthands: Vec<String> = unlinked
                            .iter()
                            .map(|u| data_shorthand_from_uri(u))
                            .collect();
                        let mount = if kernel_core::models::is_ws_data_uri(&unlinked[0]) {
                            "ws"
                        } else {
                            "nav"
                        };
                        let name = unlinked[0].rsplit('/').next().unwrap_or("report");
                        let suggested = if mount == "ws" {
                            format!("@ws/{}_view", name)
                        } else {
                            let rest = kernel_core::models::strip_structured_data_scheme(&unlinked[0])
                                .and_then(|s| s.strip_prefix("shared/"))
                                .unwrap_or(name);
                            format!("@shared/{}_view", rest)
                        };
                        resp_obj
                            .as_object_mut()
                            .expect("batch response object")
                            .insert(
                                "next_hint".into(),
                                json!(format!(
                                    "Batch saved {} dataset(s) with 0 linked views ({}). Keep pure lookup/audit tables in `chaosfold data` (browsable via Workbench DataTableExplorer); if visual charts or a standing cockpit are needed, draft via `chaosfold view scaffold {} --mount {}`, refine its title/SQL/charts, then publish with `chaosfold view put {} --mount {} --file <spec.json>`.",
                                    unlinked.len(),
                                    shorthands.join(", "),
                                    shorthands.join(" "),
                                    mount,
                                    suggested,
                                    mount
                                )),
                            );
                    }
                    Json(resp_obj).into_response()
                }
                Err(resp) => resp,
            }
        }
        "stat" => {
            let (_, asset) =
                match resolve_target_artifact(&state.store, req.target.as_deref(), bound_slug, "stat")
                {
                    Ok(pair) => pair,
                    Err(resp) => return resp,
                };
            let mut summary = format_artifact_summary(&asset);
            let obj = summary.as_object_mut().expect("summary object");
            obj.insert("schema".into(), asset.schema);
            obj.insert("storage_backend".into(), json!(asset.mount_name));
            obj.insert("remote_synced".into(), json!(!asset.remote_prefix.is_empty()));
            Json(summary).into_response()
        }
        "head" => {
            let (parsed, asset) =
                match resolve_target_artifact(&state.store, req.target.as_deref(), bound_slug, "head")
                {
                    Ok(pair) => pair,
                    Err(resp) => return resp,
                };
            let want_ver = req.version.as_deref().or(parsed.version.as_deref());
            let limit = req.limit.unwrap_or(20).clamp(1, 200);
            let bytes = match read_materialized_artifact_bytes(&state, &asset, want_ver).await {
                Ok(b) => b,
                Err(resp) => return resp,
            };
            let eff_ver = want_ver.unwrap_or(&asset.current_version);
            if asset.kind == "structured_json" {
                let val: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                return Json(json!({
                    "status": "ok",
                    "uri": asset.uri,
                    "kind": asset.kind,
                    "version": eff_ver,
                    "value": val,
                }))
                .into_response();
            }
            match preview_parquet_bytes(&bytes, limit) {
                Ok(mut prev) => {
                    let obj = prev.as_object_mut().expect("preview object");
                    obj.insert("status".into(), json!("ok"));
                    obj.insert("uri".into(), json!(asset.uri));
                    obj.insert("version".into(), json!(eff_ver));
                    obj.insert(
                        "sql_table".into(),
                        asset.provenance.get("sql_table").cloned().unwrap_or(Value::Null),
                    );
                    Json(prev).into_response()
                }
                Err(e) => err_resp(StatusCode::BAD_REQUEST, e.to_string()),
            }
        }
        "get" | "materialize" => {
            let (parsed, asset) =
                match resolve_target_artifact(&state.store, req.target.as_deref(), bound_slug, "get")
                {
                    Ok(pair) => pair,
                    Err(resp) => return resp,
                };
            let want_ver = req.version.as_deref().or(parsed.version.as_deref());
            let local_path = match materialize_data_artifact_version(&state, &asset, want_ver).await {
                Ok(p) => p,
                Err(e) => return err_resp(StatusCode::BAD_REQUEST, e.to_string()),
            };
            let eff_ver = want_ver.unwrap_or(&asset.current_version);
            Json(json!({
                "status": "ok",
                "uri": asset.uri,
                "kind": asset.kind,
                "version": eff_ver,
                "sql_table": asset.provenance.get("sql_table").cloned().unwrap_or(Value::Null),
                "local_path": local_path,
            }))
            .into_response()
        }
        "diff" => {
            let (parsed_left, left_asset) =
                match resolve_target_artifact(&state.store, req.target.as_deref(), bound_slug, "diff")
                {
                    Ok(pair) => pair,
                    Err(resp) => return resp,
                };
            let (right_asset, left_ver, right_ver) =
                if let Some(raw_right) = req.right_target.as_deref().filter(|s| !s.trim().is_empty()) {
                    let (pr, ra) =
                        match resolve_target_artifact(&state.store, Some(raw_right), bound_slug, "diff")
                        {
                            Ok(pair) => pair,
                            Err(resp) => return resp,
                        };
                    let lv = parsed_left
                        .version
                        .unwrap_or_else(|| left_asset.current_version.clone());
                    let rv = pr.version.unwrap_or_else(|| ra.current_version.clone());
                    (ra, lv, rv)
                } else {
                    let vers = left_asset
                        .provenance
                        .get("versions")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    if vers.len() < 2 {
                        return err_resp(
                            StatusCode::BAD_REQUEST,
                            format!(
                                "artifact '{}' has only {} version(s); pass two targets or evolve v2 first",
                                left_asset.uri,
                                vers.len()
                            ),
                        );
                    }
                    let lv = parsed_left.version.unwrap_or_else(|| {
                        vers[vers.len() - 2]
                            .get("version")
                            .and_then(|x| x.as_str())
                            .unwrap_or("v1")
                            .to_string()
                    });
                    let rv = left_asset.current_version.clone();
                    (left_asset.clone(), lv, rv)
                };

            let l_bytes = match read_materialized_artifact_bytes(&state, &left_asset, Some(&left_ver)).await {
                Ok(b) => b,
                Err(resp) => return resp,
            };
            let r_bytes = match read_materialized_artifact_bytes(&state, &right_asset, Some(&right_ver)).await {
                Ok(b) => b,
                Err(resp) => return resp,
            };
            match diff_parquet_bytes(&l_bytes, &r_bytes, &req.on) {
                Ok(mut d) => {
                    let obj = d.as_object_mut().expect("diff object");
                    obj.insert("status".into(), json!("ok"));
                    obj.insert("left_uri".into(), json!(format!("{}@{}", left_asset.uri, left_ver)));
                    obj.insert("right_uri".into(), json!(format!("{}@{}", right_asset.uri, right_ver)));
                    Json(d).into_response()
                }
                Err(e) => err_resp(StatusCode::BAD_REQUEST, e.to_string()),
            }
        }
        other => err_resp(
            StatusCode::BAD_REQUEST,
            format!("unknown data action: {}", other),
        ),
    }
}
