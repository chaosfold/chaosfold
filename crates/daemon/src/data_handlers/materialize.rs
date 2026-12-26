use crate::data_plane::{resolve_read_data_plane, ReadDataPlane};
use crate::hydrated_cache::HydrateFetchMeta;
use crate::state::AppState;
use anyhow::{anyhow, Result};
use kernel_app::dataset::DatasetError;
use kernel_core::models::{new_ulid, AssetRecord};
use kernel_store::dataset::{DatasetView, ResolveError};
use kernel_store::Store;
use kernel_sync::crypto::{decrypt_segment, load_key};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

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

struct ArtifactVersionMeta<'a> {
    want_ver: &'a str,
    local_blob: String,
    object_key: String,
    blake3_hash: String,
    encrypted: bool,
    mime_type: String,
    staged: PathBuf,
}

/// Single semantic authority resolving the effective `(version_or_selector, blake3_hash, kind)`
/// for an artifact target/version via typed [`DatasetView`], shared by `materialize`, `head`,
/// `get`, and `view_handlers`.
pub(crate) fn resolve_artifact_publication_identity(
    asset: &AssetRecord,
    version: Option<&str>,
) -> (String, String, String) {
    let explicit = version.map(str::trim).filter(|s| !s.is_empty());
    let eff_ver = explicit.unwrap_or(&asset.current_version);
    let view = DatasetView::from_asset(asset);
    if let Ok(resolved) = view.resolve_tag(explicit) {
        let blake3_hash = resolved
            .content_hash()
            .map(|h| h.as_str().to_string())
            .or_else(|| resolved.effective_blob_sha256().map(ToString::to_string))
            .unwrap_or_else(|| asset.etag.clone());
        return (
            eff_ver.to_string(),
            blake3_hash,
            resolved.kind().as_str().to_string(),
        );
    }
    let fallback_hash = if !asset.local_blob_sha256.is_empty() {
        asset.local_blob_sha256.as_str()
    } else {
        asset.etag.as_str()
    };
    (
        eff_ver.to_string(),
        fallback_hash.to_string(),
        asset.kind.clone(),
    )
}

fn build_staged_view_path(store: &Store, want_ver: &str, blake3_hash: &str, is_json: bool) -> PathBuf {
    let ext = if is_json { "json" } else { "parquet" };
    let safe_sel: String = want_ver
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
        .take(36)
        .collect();
    let tag_hash: String = blake3_hash.chars().take(24).collect();
    store
        .hydrated_cache_dir()
        .join("views")
        .join(format!("v_{}_{}.{}", safe_sel, tag_hash, ext))
}

fn fallback_non_versioned_meta(asset: &AssetRecord) -> (String, String, String, bool, bool) {
    let local = if !asset.local_blob_sha256.is_empty() {
        asset.local_blob_sha256.clone()
    } else {
        asset
            .provenance
            .get("blake3_hash")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let hash = if !local.is_empty() {
        local.clone()
    } else {
        asset.etag.clone()
    };
    let enc = asset
        .provenance
        .get("encrypted")
        .and_then(Value::as_bool)
        .unwrap_or(asset.remote_prefix.ends_with(".enc"));
    (
        local,
        asset.remote_prefix.clone(),
        hash,
        enc,
        asset.kind == "structured_json",
    )
}

fn resolve_artifact_version_meta<'a>(
    store: &Store,
    asset: &'a AssetRecord,
    version: Option<&'a str>,
) -> Result<ArtifactVersionMeta<'a>> {
    let explicit_ver = version.map(str::trim).filter(|s| !s.is_empty());
    let want_ver = explicit_ver.unwrap_or(&asset.current_version);
    let view = DatasetView::from_asset(asset);
    let (local_blob, object_key, blake3_hash, encrypted, is_json, mime_type) =
        match view.resolve_tag(explicit_ver) {
            Ok(resolved) => {
                let local = resolved.effective_blob_sha256().unwrap_or("").to_string();
                let obj_key = resolved.object_key().unwrap_or("").to_string();
                let hash = resolved
                    .content_hash()
                    .map(|h| h.as_str().to_string())
                    .unwrap_or_else(|| {
                        if !local.is_empty() {
                            local.clone()
                        } else {
                            asset.etag.clone()
                        }
                    });
                let is_json = resolved.as_json().is_some();
                let mime = if !resolved.mime_type().is_empty() {
                    resolved.mime_type().to_string()
                } else if is_json {
                    "application/json".to_string()
                } else {
                    "application/vnd.apache.parquet".to_string()
                };
                (local, obj_key, hash, resolved.encrypted(), is_json, mime)
            }
            Err(ResolveError::NotVersionedDataset { .. })
                if explicit_ver.is_none() || want_ver == asset.current_version =>
            {
                let (local, obj_key, hash, enc, is_json) = fallback_non_versioned_meta(asset);
                let mime = if !asset.mime_type.is_empty() {
                    asset.mime_type.clone()
                } else if is_json {
                    "application/json".to_string()
                } else {
                    "application/vnd.apache.parquet".to_string()
                };
                (local, obj_key, hash, enc, is_json, mime)
            }
            Err(_) => {
                return Err(anyhow!(
                    "version or publication '{}' not found on artifact '{}'",
                    want_ver,
                    asset.uri
                ));
            }
        };
    let staged = build_staged_view_path(store, want_ver, &blake3_hash, is_json);
    Ok(ArtifactVersionMeta {
        want_ver,
        local_blob,
        object_key,
        blake3_hash,
        encrypted,
        mime_type,
        staged,
    })
}

pub(crate) fn existing_local_artifact_path(
    store: &Store,
    asset: &AssetRecord,
    version: Option<&str>,
) -> Result<Option<PathBuf>> {
    let meta = resolve_artifact_version_meta(store, asset, version)?;
    if meta.staged.is_file() {
        return Ok(Some(meta.staged));
    }
    if !meta.local_blob.is_empty() {
        let blob_path = store.managed_blob_path(&meta.local_blob);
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

fn try_materialize_from_local(
    store: &Store,
    meta: &ArtifactVersionMeta<'_>,
) -> Result<std::result::Result<PathBuf, bool>> {
    if meta.staged.is_file() {
        let staged_bytes = fs::read(&meta.staged)?;
        let hash_ok = meta.blake3_hash.len() != 64
            || blake3::hash(&staged_bytes).to_hex().as_str() == meta.blake3_hash;
        if hash_ok {
            store.write_managed_blob(&staged_bytes)?;
            return Ok(Ok(meta.staged.clone()));
        }
        let _ = fs::remove_file(&meta.staged);
    }

    let mut local_corrupt = false;
    if !meta.local_blob.is_empty() {
        let blob_path = store.managed_blob_path(&meta.local_blob);
        if blob_path.is_file() {
            let blob_bytes = fs::read(&blob_path)?;
            let hash_ok = meta.blake3_hash.len() != 64
                || blake3::hash(&blob_bytes).to_hex().as_str() == meta.blake3_hash;
            if hash_ok {
                stage_readonly_view_file(&blob_path, &meta.staged)?;
                return Ok(Ok(meta.staged.clone()));
            }
            // Managed blob failed verification: keep the existing local copy untouched on disk
            // until a verified remote Data Plane replacement is downloaded (never destroy the
            // user's last local copy during a read operation).
            local_corrupt = true;
        }
    }
    Ok(Err(local_corrupt))
}

async fn fetch_and_decrypt_artifact_remote(
    state: &AppState,
    asset: &AssetRecord,
    meta: &ArtifactVersionMeta<'_>,
    dp: &ReadDataPlane,
) -> Result<Vec<u8>> {
    let cfg = state.store.live_config();
    let max_cache_bytes = cfg.data_plane.max_cache_bytes();
    let expected_full_hash = meta.blake3_hash.to_string();
    let obj_key_owned = meta.object_key.to_string();
    let encrypted = meta.encrypted;
    let _cache_key = crate::hydrated_cache::HydratedCacheManager::compute_cache_key(
        dp.bucket(),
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
                bucket: dp.bucket(),
                object_key: &obj_key_owned,
                etag: &expected_full_hash,
            },
            max_cache_bytes,
            || async {
                let wire = dp.read(&obj_key_owned).await?;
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
    Ok(plain_bytes)
}

/// Materialize a specific version (or `current_version` when `None`) of a `data://` managed artifact
/// to a real-extension `.parquet` / `.json` path under `<cache_dir>/hydrated/views/`, returning both
/// the materialized path and the selected publication's resolved MIME type (`P2-07`).
pub async fn materialize_data_artifact_version_with_mime(
    state: &AppState,
    asset: &AssetRecord,
    version: Option<&str>,
) -> Result<(PathBuf, String)> {
    let meta = resolve_artifact_version_meta(&state.store, asset, version)?;
    let local_corrupt = match try_materialize_from_local(&state.store, &meta)? {
        Ok(staged) => return Ok((staged, meta.mime_type)),
        Err(corrupt) => corrupt,
    };

    if meta.object_key.is_empty() {
        let reason = if local_corrupt {
            "local managed blob failed BLAKE3 verification (left untouched on disk) and has no remote Data Plane copy"
        } else {
            "has neither local blob nor remote Data Plane key"
        };
        return Err(anyhow!(
            "artifact '{}@{}' {}",
            asset.uri,
            meta.want_ver,
            reason
        ));
    }
    let Some(dp) = resolve_read_data_plane(&state.store) else {
        return Err(anyhow!(
            "artifact '{}@{}' is not cached locally and Personal Data Plane is not configured",
            asset.uri,
            meta.want_ver
        ));
    };

    let plain_bytes = fetch_and_decrypt_artifact_remote(state, asset, &meta, &dp).await?;
    let blob_sha = state.store.write_managed_blob(&plain_bytes)?;
    let blob_path = state.store.managed_blob_path(&blob_sha);
    stage_readonly_view_file(&blob_path, &meta.staged)?;
    Ok((meta.staged, meta.mime_type))
}

/// Materialize a specific version (or `current_version` when `None`) of a `data://` managed artifact
/// to a real-extension `.parquet` / `.json` path under `<cache_dir>/hydrated/views/`.
pub async fn materialize_data_artifact_version(
    state: &AppState,
    asset: &AssetRecord,
    version: Option<&str>,
) -> Result<PathBuf> {
    let (path, _) = materialize_data_artifact_version_with_mime(state, asset, version).await?;
    Ok(path)
}

pub(crate) async fn read_materialized_artifact_bytes(
    state: &AppState,
    asset: &AssetRecord,
    version: Option<&str>,
) -> std::result::Result<Vec<u8>, DatasetError> {
    let local_path = materialize_data_artifact_version(state, asset, version)
        .await
        .map_err(|e| DatasetError::BadRequest(e.to_string()))?;
    fs::read(&local_path).map_err(|e| DatasetError::Internal(e.to_string()))
}
