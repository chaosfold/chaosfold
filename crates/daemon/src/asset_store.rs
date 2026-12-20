use crate::analytical::{hydrate_cloud_asset_for_sql, infer_asset_format};
use crate::data_handlers::{
    existing_local_artifact_path, is_artifact_locally_available, materialize_data_artifact_version,
};
use crate::data_plane::resolve_ready_data_plane;
use crate::external_assets::{
    guess_mime, inspect_asset_health, read_asset_content_preview_with_cache,
    read_bounded_local_file, resolve_confined_local_path, AssetHealth, ContentPreviewOutcome,
    MAX_REMOTE_PREVIEW_BYTES,
};
use crate::handlers::err_resp;
use crate::hydrated_cache::HydrateFetchMeta;
use crate::state::AppState;
use anyhow::{anyhow, Result};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use kernel_core::config::{Config, CredentialsFile};
use kernel_core::models::AssetRecord;
use kernel_core::skill_bundle::has_inline_skill_content;
use kernel_data::{preview_parquet_bytes, sanitize_sql_table_name, AnalyticalFormat};
use kernel_store::{Store, TableImportPrecondition};
use kernel_sync::crypto::{decrypt_segment, load_key};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

pub struct MaterializedAccessPath {
    pub local_path: PathBuf,
    pub materialized: bool,
    pub cache_hit: bool,
}

fn resolve_mime_for_path(path: &Path, explicit_mime: &str) -> String {
    if !explicit_mime.is_empty() {
        return explicit_mime.to_string();
    }
    guess_mime(&path.to_string_lossy())
}

/// Unified health check across local zero-copy paths, portable inline skill bundles,
/// cross-replica `managed` artifacts, crystallized `tables.db` snapshots, and cloud mounts.
pub fn inspect_unified_asset_health(
    store: &Store,
    config: &Config,
    creds: &CredentialsFile,
    asset: &AssetRecord,
) -> AssetHealth {
    let rep_id = store.replica().replica_id;
    if asset.storage_mode == "managed" && !has_inline_skill_content(&asset.schema) {
        let source_device = asset
            .provenance
            .get("source_device_label")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let source_replica = asset
            .provenance
            .get("source_replica_id")
            .and_then(Value::as_str)
            .unwrap_or("");

        let has_local_blob = !asset.local_blob_sha256.is_empty()
            && store.managed_blob_path(&asset.local_blob_sha256).is_file();
        let has_local_data = kernel_core::models::is_structured_data_uri(&asset.uri)
            && is_artifact_locally_available(store, asset, None);
        let has_local_tbl = if asset.uri.starts_with("table://crystallized/") {
            let raw_tbl = asset
                .provenance
                .get("table_name")
                .and_then(Value::as_str)
                .unwrap_or("");
            let tbl = if raw_tbl.is_empty() {
                asset.title.as_str()
            } else {
                raw_tbl
            };
            let mut found = false;
            for t in store.tables_db().list_tables().unwrap_or_default() {
                if t.name == tbl {
                    found = true;
                    break;
                }
            }
            found
        } else {
            false
        };
        if has_local_blob || has_local_data || has_local_tbl {
            return AssetHealth {
                status: "ready".into(),
                detail: "Available locally".into(),
                source_device,
            };
        }

        if !asset.remote_prefix.is_empty() && resolve_ready_data_plane(store).is_some() {
            return AssetHealth {
                status: "cloud_ready".into(),
                detail: "Available via Personal Data Plane".into(),
                source_device,
            };
        }
        if !source_replica.is_empty() && source_replica != rep_id {
            let label = if source_device.is_empty() {
                source_replica
            } else {
                &source_device
            };
            return AssetHealth {
                status: "other_device".into(),
                detail: format!("Authored on device '{}' (not synced to Data Plane)", label),
                source_device,
            };
        }
        return AssetHealth {
            status: "missing".into(),
            detail: "Local managed blob missing and no Data Plane configured".into(),
            source_device,
        };
    }

    inspect_asset_health(config, creds, &rep_id, asset)
}

/// Convert an exported `tables.db` table snapshot JSON into a bounded `vnd.kernel.table+json` preview.
pub fn table_snapshot_to_preview(snapshot: &Value, limit: usize) -> Value {
    let cap = limit.clamp(1, 200);
    let columns: Vec<String> = snapshot
        .get("columns")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|c| c.get("name").and_then(Value::as_str).map(str::to_string))
        .collect();
    let all_rows = snapshot
        .get("rows")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let total_rows = all_rows.len();
    let rows: Vec<Value> = all_rows.into_iter().take(cap).collect();
    let row_count = rows.len();
    json!({
        "preview_kind": "table",
        "format": "crystallized_table",
        "total_rows": total_rows,
        "row_count": row_count,
        "columns": columns,
        "rows": rows,
        "truncated": total_rows > row_count,
    })
}

/// Load a `table://crystallized/<name>` snapshot from local `tables.db` or hydrate on demand
/// from Personal Data Plane (`json.zst` / `json.zst.enc`), importing into local `tables.db`.
pub async fn load_crystallized_table_snapshot(state: &AppState, asset: &AssetRecord) -> Result<Value> {
    let raw_tbl = asset
        .provenance
        .get("table_name")
        .and_then(Value::as_str)
        .unwrap_or("");
    let tbl_name = if raw_tbl.is_empty() {
        asset.title.as_str()
    } else {
        raw_tbl
    };
    let mut has_local = false;
    for t in state.store.tables_db().list_tables()? {
        if t.name == tbl_name {
            has_local = true;
            break;
        }
    }
    if has_local {
        return state.store.tables_db().export_table_snapshot(tbl_name);
    }

    let raw_key = asset
        .provenance
        .get("table_snapshot_key")
        .and_then(Value::as_str)
        .unwrap_or("");
    let snap_key = if raw_key.is_empty() {
        asset.remote_prefix.as_str()
    } else {
        raw_key
    };
    if snap_key.is_empty() {
        return Err(anyhow!(
            "crystallized table '{}' has no remote snapshot key",
            asset.uri
        ));
    }
    let Some(dp) = resolve_ready_data_plane(&state.store) else {
        return Err(anyhow!(
            "crystallized table '{}' is not cached locally and Personal Data Plane is not configured",
            asset.uri
        ));
    };

    let cfg = state.store.live_config();
    let max_cache_bytes = cfg.data_plane.max_cache_bytes();
    let snap_hash = asset
        .provenance
        .get("table_snapshot_blake3")
        .and_then(Value::as_str)
        .unwrap_or(&asset.etag)
        .to_string();
    let encrypted = asset
        .provenance
        .get("table_snapshot_encrypted")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || snap_key.ends_with(".enc");
    let snap_key_owned = snap_key.to_string();

    let fetched = state
        .hydrated_cache
        .get_or_fetch(
            &state.store,
            HydrateFetchMeta {
                asset_id: &asset.id,
                source_url: &asset.source_url,
                bucket: &dp.bucket,
                object_key: &snap_key_owned,
                etag: &snap_hash,
            },
            max_cache_bytes,
            || async {
                let wire = dp.op.read(&snap_key_owned).await?.to_vec();
                let compressed = if encrypted {
                    let Ok(key) = load_key(state.store.home(), &cfg.sync) else {
                        return Err(anyhow!(
                            "encrypted table snapshot '{}' requires sync.key / {}",
                            snap_key_owned,
                            kernel_core::branding::ENV_SYNC_KEY
                        ));
                    };
                    decrypt_segment(&key, &snap_key_owned, &wire)?
                } else {
                    wire
                };
                if snap_hash.len() == 64 && blake3::hash(&compressed).to_hex().as_str() != snap_hash {
                    return Err(anyhow!(
                        "table snapshot '{}' BLAKE3 mismatch against expected {}",
                        snap_key_owned,
                        snap_hash
                    ));
                }
                Ok(compressed)
            },
        )
        .await;
    let (compressed_bytes, _) = fetched?;
    let json_bytes = zstd::decode_all(compressed_bytes.as_slice())?;
    let snapshot: Value = serde_json::from_slice(&json_bytes)?;
    let synced_hash = (!snap_hash.is_empty()).then_some(snap_hash.as_str());
    let imported = state.store.tables_db().import_table_snapshot_checked(
        &snapshot,
        synced_hash,
        &TableImportPrecondition::MustNotExist,
    )?;
    if imported.is_none() {
        return state.store.tables_db().export_table_snapshot(tbl_name);
    }
    Ok(snapshot)
}

fn is_active_web_mime(mime: &str) -> bool {
    let base = mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    matches!(
        base.as_str(),
        "text/html"
            | "application/xhtml+xml"
            | "image/svg+xml"
            | "text/xml"
            | "application/xml"
            | "text/javascript"
            | "application/javascript"
            | "application/ecmascript"
    )
}

fn format_bytes_preview_response(
    bytes: Vec<u8>,
    mime_type: String,
    cache_control: &'static str,
    want_preview: bool,
) -> Response {
    if want_preview {
        if bytes.starts_with(b"PAR1") || mime_type.contains("parquet") {
            if let Ok(tbl) = preview_parquet_bytes(&bytes, 50) {
                return (
                    StatusCode::OK,
                    [
                        (
                            header::CONTENT_TYPE,
                            kernel_core::protocol::MIME_TABLE_PREVIEW.to_string(),
                        ),
                        (header::CACHE_CONTROL, cache_control.to_string()),
                        (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
                    ],
                    serde_json::to_vec(&tbl).unwrap_or_default(),
                )
                    .into_response();
            }
        }
        if std::str::from_utf8(&bytes).is_err() || bytes.contains(&0) {
            let meta = json!({
                "preview_kind": "binary",
                "mime_type": mime_type,
                "byte_size": bytes.len(),
            });
            return (
                StatusCode::OK,
                [
                    (
                        header::CONTENT_TYPE,
                        kernel_core::protocol::MIME_BINARY_PREVIEW.to_string(),
                    ),
                    (header::CACHE_CONTROL, cache_control.to_string()),
                    (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
                ],
                serde_json::to_vec(&meta).unwrap_or_default(),
            )
                .into_response();
        }
    }
    let mut resp = (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, mime_type.clone()),
            (header::CACHE_CONTROL, cache_control.to_string()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; sandbox".to_string(),
            ),
        ],
        bytes,
    )
        .into_response();
    if is_active_web_mime(&mime_type) {
        resp.headers_mut().insert(
            header::CONTENT_DISPOSITION,
            header::HeaderValue::from_static("attachment"),
        );
    }
    resp
}

/// Unified longitudinal content & preview resolver for `GET /api/v1/assets/{id}/content`.
/// Transparently bridges local managed blobs, `data://` Data Plane artifacts, `table://crystallized/`
/// ZSTD snapshots, portable inline skill bundles, and L3-cached object-storage files.
pub async fn resolve_asset_content_response(
    state: &AppState,
    asset: &AssetRecord,
    subpath: Option<&str>,
    want_preview: bool,
) -> Response {
    if asset.uri.starts_with("table://crystallized/") {
        return match load_crystallized_table_snapshot(state, asset).await {
            Ok(snap) => {
                if want_preview {
                    let tbl = table_snapshot_to_preview(&snap, 50);
                    (
                        StatusCode::OK,
                        [
                            (
                                header::CONTENT_TYPE,
                                kernel_core::protocol::MIME_TABLE_PREVIEW.to_string(),
                            ),
                            (header::CACHE_CONTROL, "no-cache".to_string()),
                        ],
                        serde_json::to_vec(&tbl).unwrap_or_default(),
                    )
                        .into_response()
                } else {
                    (
                        StatusCode::OK,
                        [
                            (header::CONTENT_TYPE, "application/json".to_string()),
                            (header::CACHE_CONTROL, "no-cache".to_string()),
                        ],
                        serde_json::to_vec_pretty(&snap).unwrap_or_default(),
                    )
                        .into_response()
                }
            }
            Err(e) => err_resp(StatusCode::NOT_FOUND, e.to_string()),
        };
    }

    if kernel_core::models::is_structured_data_uri(&asset.uri) {
        let trimmed_sub = subpath.unwrap_or("").trim();
        let ver_opt = (!trimmed_sub.is_empty()).then_some(trimmed_sub);
        return match materialize_data_artifact_version(state, asset, ver_opt).await {
            Ok(path) => match read_bounded_local_file(&path, MAX_REMOTE_PREVIEW_BYTES) {
                Ok(bytes) => {
                    let mime = resolve_mime_for_path(&path, &asset.mime_type);
                    format_bytes_preview_response(
                        bytes,
                        mime,
                        "public, max-age=31536000, immutable",
                        want_preview,
                    )
                }
                Err(e) => err_resp(StatusCode::PAYLOAD_TOO_LARGE, e.to_string()),
            },
            Err(e) => err_resp(StatusCode::NOT_FOUND, e.to_string()),
        };
    }

    let existing_managed = if asset.storage_mode == "managed" && !asset.local_blob_sha256.is_empty()
    {
        let p = state.store.managed_blob_path(&asset.local_blob_sha256);
        p.is_file().then_some(p)
    } else {
        None
    };

    if existing_managed.is_none()
        && (asset.source_url.starts_with("fs://")
            || asset.uri.starts_with("dataset://crystallized/"))
        && !asset.remote_prefix.is_empty()
    {
        let fmt = infer_asset_format(asset).unwrap_or(AnalyticalFormat::Parquet);
        return match hydrate_cloud_asset_for_sql(state, asset, &fmt, None, 1).await {
            Ok(staged) => match read_bounded_local_file(&staged, MAX_REMOTE_PREVIEW_BYTES) {
                Ok(bytes) => {
                    let mime = resolve_mime_for_path(&staged, &asset.mime_type);
                    format_bytes_preview_response(
                        bytes,
                        mime,
                        "public, max-age=31536000, immutable",
                        want_preview,
                    )
                }
                Err(e) => err_resp(StatusCode::PAYLOAD_TOO_LARGE, e.to_string()),
            },
            Err(e) => err_resp(StatusCode::NOT_FOUND, e.to_string()),
        };
    }

    if existing_managed.is_none()
        && asset.storage_mode == "managed"
        && asset.source_url.is_empty()
        && !has_inline_skill_content(&asset.schema)
    {
        return err_resp(
            StatusCode::NOT_FOUND,
            "local managed blob is not present on this device and no remote Data Plane URL is configured",
        );
    }

    let live_cfg = state.store.live_config();
    let live_creds = state.store.live_credentials();
    match read_asset_content_preview_with_cache(
        &live_cfg,
        &live_creds,
        asset,
        subpath,
        existing_managed,
        Some((state.store.as_ref(), state.hydrated_cache.as_ref())),
    )
    .await
    {
        ContentPreviewOutcome::Bytes {
            bytes,
            mime_type,
            cache_control,
        } => format_bytes_preview_response(bytes, mime_type, cache_control, want_preview),
        ContentPreviewOutcome::Error {
            status_code,
            message,
        } => err_resp(
            StatusCode::from_u16(status_code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            message,
        ),
    }
}

/// Resolve a verified, physically existing local file path for `chaosfold asset access`:
/// - When `materialize == false`: returns `Some(path)` ONLY if the local file/dir exists on THIS replica.
/// - When `materialize == true`: hydrates `data://`, `table://crystallized/`, `dataset://crystallized/`,
///   or single-file cloud datasets on demand into local cache before returning the verified path.
pub async fn resolve_local_asset_path_for_access(
    state: &AppState,
    asset: &AssetRecord,
    clean_sub: &str,
    materialize: bool,
) -> Result<Option<MaterializedAccessPath>> {
    if !materialize {
        if kernel_core::models::is_structured_data_uri(&asset.uri) {
            let ver_opt = (!clean_sub.is_empty()).then_some(clean_sub);
            return Ok(
                existing_local_artifact_path(&state.store, asset, ver_opt)?.map(|staged| {
                    MaterializedAccessPath {
                        local_path: staged,
                        materialized: false,
                        cache_hit: true,
                    }
                }),
            );
        }
        if asset.storage_mode == "managed" && !asset.local_blob_sha256.is_empty() {
            let blob = state.store.managed_blob_path(&asset.local_blob_sha256);
            if blob.is_file() {
                return Ok(Some(MaterializedAccessPath {
                    local_path: blob,
                    materialized: false,
                    cache_hit: true,
                }));
            }
        }
        if asset.mount_name == "local_fs" && !asset.remote_prefix.is_empty() {
            match resolve_confined_local_path(Path::new(&asset.remote_prefix), clean_sub) {
                Ok(abs) => {
                    return Ok(Some(MaterializedAccessPath {
                        local_path: abs,
                        materialized: false,
                        cache_hit: true,
                    }));
                }
                Err(e) if e.to_string().contains("escapes registered asset root") => return Err(e),
                Err(_) => {}
            }
        }
        return Ok(None);
    }

    // `materialize == true`
    if kernel_core::models::is_structured_data_uri(&asset.uri) {
        let ver_opt = (!clean_sub.is_empty()).then_some(clean_sub);
        let was_cached = is_artifact_locally_available(&state.store, asset, ver_opt);
        let staged = materialize_data_artifact_version(state, asset, ver_opt).await?;
        return Ok(Some(MaterializedAccessPath {
            local_path: staged,
            materialized: true,
            cache_hit: was_cached,
        }));
    }

    if asset.uri.starts_with("table://crystallized/") {
        let snap = load_crystallized_table_snapshot(state, asset).await?;
        let views_dir = state.store.hydrated_cache_dir().join("views");
        fs::create_dir_all(&views_dir)?;
        let slug = sanitize_sql_table_name(&asset.title);
        let out_path = views_dir.join(format!("table_{}.json", slug));
        fs::write(&out_path, serde_json::to_vec_pretty(&snap)?)?;
        return Ok(Some(MaterializedAccessPath {
            local_path: out_path,
            materialized: true,
            cache_hit: false,
        }));
    }

    if asset.storage_mode == "managed" && !asset.local_blob_sha256.is_empty() {
        let blob = state.store.managed_blob_path(&asset.local_blob_sha256);
        if blob.is_file() {
            return Ok(Some(MaterializedAccessPath {
                local_path: blob,
                materialized: true,
                cache_hit: true,
            }));
        }
    }

    if asset.mount_name == "local_fs" && !asset.remote_prefix.is_empty() {
        match resolve_confined_local_path(Path::new(&asset.remote_prefix), clean_sub) {
            Ok(abs) => {
                return Ok(Some(MaterializedAccessPath {
                    local_path: abs,
                    materialized: false,
                    cache_hit: true,
                }));
            }
            Err(e) if e.to_string().contains("escapes registered asset root") => return Err(e),
            Err(_) => {}
        }
    }

    if !asset.source_url.is_empty() && (!asset.source_url.ends_with('/') || !clean_sub.is_empty()) {
        if let Some(fmt) = infer_asset_format(asset) {
            let sub_opt = (!clean_sub.is_empty()).then_some(clean_sub);
            let staged = hydrate_cloud_asset_for_sql(state, asset, &fmt, sub_opt, 1).await?;
            return Ok(Some(MaterializedAccessPath {
                local_path: staged,
                materialized: true,
                cache_hit: false,
            }));
        }
    }

    Ok(None)
}
