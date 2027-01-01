use crate::data_plane::{resolve_read_data_plane_with_cfg, ReadDataPlane};
use crate::hydrated_cache::HydrateFetchMeta;
use crate::state::AppState;
use anyhow::{anyhow, Context, Result};
use kernel_app::dataset::DatasetError;
use kernel_core::config::{lock_config_mutation, Config, CredentialsFile};
use kernel_core::models::{new_ulid, AssetRecord};
use kernel_store::dataset::{DatasetView, PublicationId};
use kernel_store::Store;
use kernel_sync::crypto::{decrypt_segment, load_key};
use std::fs;
use std::path::{Path, PathBuf};

/// Atomic `(config, credentials, sync_key)` read snapshot captured once under
/// `lock_config_mutation` BEFORE remote Data Plane download so a mid-flight key rotation or
/// mount config update cannot break decryption of an already-downloaded blob.
pub(crate) struct DatasetReadSnapshot {
    pub(crate) cfg: Config,
    pub(crate) creds: CredentialsFile,
    pub(crate) sync_key: std::result::Result<[u8; 32], String>,
}

impl DatasetReadSnapshot {
    pub(crate) fn capture(store: &Store) -> Result<Self> {
        let _cfg_lock = lock_config_mutation(store.global_home())
            .context("failed to acquire config/key lock for dataset snapshot")?;
        let (cfg, creds) = store.live_config_and_credentials();
        let sync_key = load_key(store.home(), &cfg.sync).map_err(|e| e.to_string());
        Ok(Self {
            cfg,
            creds,
            sync_key,
        })
    }
}

/// Single semantic authority identifying managed versioned datasets (`data://...` and
/// `dataset://crystallized/*`) whose reads MUST pass strict v2 [`DatasetView::try_from_asset`]
/// decoding and unconditional 64-hex BLAKE3 verification (`S5_02`, `S5_05`).
pub(crate) fn is_managed_versioned_dataset(asset: &AssetRecord) -> bool {
    kernel_core::models::is_structured_data_uri(&asset.uri)
        || (asset.storage_mode == "managed"
            && (asset.uri.starts_with("dataset://crystallized/")
                || matches!(
                    asset.kind.as_str(),
                    "structured_dataset" | "structured_json" | "parquet_dataset"
                )))
}

fn is_valid_blake3_hex(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
}

struct TempFileGuard {
    path: PathBuf,
    armed: bool,
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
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
    let mut guard = TempFileGuard {
        path: tmp_path.clone(),
        armed: true,
    };
    fs::copy(src, &tmp_path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o444))?;
    }
    // POSIX `rename(2)` atomically replaces read-only files in a writable directory without a
    // pre-unlink ENOENT race (`S5_04`); only non-Unix platforms clear an existing read-only target.
    #[cfg(not(unix))]
    {
        let _ = fs::remove_file(staged);
    }
    fs::rename(&tmp_path, staged)?;
    guard.armed = false;
    Ok(())
}

pub(crate) struct MaterializedArtifact {
    pub path: PathBuf,
    pub mime_type: String,
    /// True strictly when the caller selected an exact immutable `PublicationId` (`S5_05`).
    pub immutable_selector: bool,
}

struct ArtifactVersionMeta<'a> {
    want_ver: &'a str,
    local_blob: String,
    object_key: String,
    blake3_hash: String,
    encrypted: bool,
    mime_type: String,
    immutable_selector: bool,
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
    if let Ok(view) = DatasetView::try_from_asset(asset) {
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

fn resolve_artifact_version_meta<'a>(
    store: &Store,
    asset: &'a AssetRecord,
    version: Option<&'a str>,
) -> Result<ArtifactVersionMeta<'a>> {
    let explicit_ver = version.map(str::trim).filter(|s| !s.is_empty());
    let want_ver = explicit_ver.unwrap_or(&asset.current_version);
    let view = DatasetView::try_from_asset(asset)
        .map_err(|e| anyhow!("invalid v2 dataset provenance on '{}': {}", asset.uri, e))?;
    let resolved = view.resolve_tag(explicit_ver).map_err(|_| {
        anyhow!(
            "version or publication '{}' not found on artifact '{}'",
            want_ver,
            asset.uri
        )
    })?;
    let local_blob = resolved.effective_blob_sha256().unwrap_or("").to_string();
    let object_key = resolved.object_key().unwrap_or("").to_string();
    let blake3_hash = resolved
        .content_hash()
        .map(|h| h.as_str().to_string())
        .or_else(|| is_valid_blake3_hex(&local_blob).then(|| local_blob.clone()))
        .ok_or_else(|| {
            anyhow!(
                "artifact '{}@{}' is missing a valid 64-hex BLAKE3 integrity digest",
                asset.uri,
                want_ver
            )
        })?;
    if !is_valid_blake3_hex(&blake3_hash) {
        return Err(anyhow!(
            "artifact '{}@{}' has invalid BLAKE3 integrity digest '{}'",
            asset.uri,
            want_ver,
            blake3_hash
        ));
    }
    let is_json = resolved.as_json().is_some();
    let mime_type = if !resolved.mime_type().is_empty() {
        resolved.mime_type().to_string()
    } else if is_json {
        "application/json".to_string()
    } else {
        "application/vnd.apache.parquet".to_string()
    };
    let immutable_selector = explicit_ver
        .and_then(PublicationId::new)
        .is_some_and(|pid| resolved.publication_id() == &pid);
    let staged = build_staged_view_path(store, want_ver, &blake3_hash, is_json);
    Ok(ArtifactVersionMeta {
        want_ver,
        local_blob,
        object_key,
        blake3_hash,
        encrypted: resolved.encrypted(),
        mime_type,
        immutable_selector,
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
        let bytes = fs::read(&meta.staged)?;
        if blake3::hash(&bytes).to_hex().as_str() == meta.blake3_hash {
            return Ok(Some(meta.staged));
        }
        // Never unlink a staged path during a non-materializing check or read — another
        // concurrent request may have just installed a verified replacement at this exact path.
    }
    if !meta.local_blob.is_empty() {
        let blob_path = store.managed_blob_path(&meta.local_blob);
        if blob_path.is_file() {
            let bytes = fs::read(&blob_path)?;
            if blake3::hash(&bytes).to_hex().as_str() == meta.blake3_hash {
                return Ok(Some(blob_path));
            }
            return Err(anyhow!(
                "artifact '{}@{}' local managed blob failed BLAKE3 verification",
                asset.uri,
                meta.want_ver
            ));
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
        if blake3::hash(&staged_bytes).to_hex().as_str() == meta.blake3_hash {
            store.write_managed_blob(&staged_bytes)?;
            return Ok(Ok(meta.staged.clone()));
        }
        // Treat stale/corrupt staged bytes as a cache miss and atomically overwrite via
        // `stage_readonly_view_file` (temp file + rename) instead of unlinking a path a concurrent
        // request may have just repaired.
    }

    let mut local_corrupt = false;
    if !meta.local_blob.is_empty() {
        let blob_path = store.managed_blob_path(&meta.local_blob);
        if blob_path.is_file() {
            let blob_bytes = fs::read(&blob_path)?;
            if blake3::hash(&blob_bytes).to_hex().as_str() == meta.blake3_hash {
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
    snap: &DatasetReadSnapshot,
) -> Result<Vec<u8>> {
    let max_cache_bytes = snap.cfg.effective_max_cache_bytes();
    let expected_full_hash = meta.blake3_hash.to_string();
    let obj_key_owned = meta.object_key.to_string();
    let encrypted = meta.encrypted;
    let pinned_key = &snap.sync_key;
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
                    let key = pinned_key.as_ref().map_err(|_| {
                        anyhow!(
                            "encrypted artifact '{}' requires sync.key / {}",
                            obj_key_owned,
                            kernel_core::branding::ENV_SYNC_KEY
                        )
                    })?;
                    decrypt_segment(key, &obj_key_owned, &wire)?
                } else {
                    wire
                };
                if blake3::hash(&plain).to_hex().as_str() != expected_full_hash {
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
    if blake3::hash(&plain_bytes).to_hex().as_str() != expected_full_hash {
        return Err(anyhow!(
            "cached hydrated bytes for '{}' failed BLAKE3 verification against {}",
            obj_key_owned,
            expected_full_hash
        ));
    }
    Ok(plain_bytes)
}

async fn materialize_data_artifact_version_with_snapshot(
    state: &AppState,
    asset: &AssetRecord,
    version: Option<&str>,
    snap_override: Option<&DatasetReadSnapshot>,
) -> Result<MaterializedArtifact> {
    let meta = resolve_artifact_version_meta(&state.store, asset, version)?;
    let local_corrupt = match try_materialize_from_local(&state.store, &meta)? {
        Ok(staged) => {
            return Ok(MaterializedArtifact {
                path: staged,
                mime_type: meta.mime_type,
                immutable_selector: meta.immutable_selector,
            });
        }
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
    let owned_snap = match snap_override {
        Some(_) => None,
        None => Some(DatasetReadSnapshot::capture(&state.store)?),
    };
    let snap = snap_override.unwrap_or_else(|| owned_snap.as_ref().expect("captured snapshot"));
    let Some(dp) = resolve_read_data_plane_with_cfg(&snap.cfg, &snap.creds) else {
        return Err(anyhow!(
            "artifact '{}@{}' is not cached locally and Personal Data Plane is not configured",
            asset.uri,
            meta.want_ver
        ));
    };

    let plain_bytes = fetch_and_decrypt_artifact_remote(state, asset, &meta, &dp, snap).await?;
    let blob_sha = state.store.write_managed_blob(&plain_bytes)?;
    let blob_path = state.store.managed_blob_path(&blob_sha);
    stage_readonly_view_file(&blob_path, &meta.staged)?;
    Ok(MaterializedArtifact {
        path: meta.staged,
        mime_type: meta.mime_type,
        immutable_selector: meta.immutable_selector,
    })
}

/// Materialize a specific version (or `current_version` when `None`) of a managed dataset artifact
/// (`data://...` or `dataset://crystallized/*`) to a read-only `.parquet` / `.json` path under
/// `<cache_dir>/hydrated/views/`, verifying 64-hex BLAKE3 integrity unconditionally and reporting
/// whether the selector pinned an immutable `PublicationId` (`S5_02`, `S5_05`).
pub(crate) async fn materialize_data_artifact_version_resolved(
    state: &AppState,
    asset: &AssetRecord,
    version: Option<&str>,
) -> Result<MaterializedArtifact> {
    materialize_data_artifact_version_with_snapshot(state, asset, version, None).await
}

/// Materialize a specific version (or `current_version` when `None`) of a `data://` or crystallized
/// managed artifact to a real-extension `.parquet` / `.json` path under `<cache_dir>/hydrated/views/`.
pub async fn materialize_data_artifact_version(
    state: &AppState,
    asset: &AssetRecord,
    version: Option<&str>,
) -> Result<PathBuf> {
    let mat = materialize_data_artifact_version_resolved(state, asset, version).await?;
    Ok(mat.path)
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

pub(crate) async fn read_materialized_artifact_bytes_with_snapshot(
    state: &AppState,
    asset: &AssetRecord,
    version: Option<&str>,
    snap: &DatasetReadSnapshot,
) -> std::result::Result<Vec<u8>, DatasetError> {
    let mat = materialize_data_artifact_version_with_snapshot(state, asset, version, Some(snap))
        .await
        .map_err(|e| DatasetError::BadRequest(e.to_string()))?;
    fs::read(&mat.path).map_err(|e| DatasetError::Internal(e.to_string()))
}
