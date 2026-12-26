use crate::analytical::{hydrate_cloud_asset_for_sql, infer_asset_format};
use crate::data_handlers::{
    existing_local_artifact_path, is_artifact_locally_available, materialize_data_artifact_version,
};
use crate::external_assets::resolve_confined_local_path;
use crate::state::AppState;
use anyhow::Result;
use kernel_core::models::AssetRecord;
use std::path::{Path, PathBuf};

pub struct MaterializedAccessPath {
    pub local_path: PathBuf,
    pub materialized: bool,
    pub cache_hit: bool,
}

fn try_local_fs_access_path(
    asset: &AssetRecord,
    clean_sub: &str,
) -> Result<Option<MaterializedAccessPath>> {
    if asset.mount_name != "local_fs" || asset.remote_prefix.is_empty() {
        return Ok(None);
    }
    match resolve_confined_local_path(Path::new(&asset.remote_prefix), clean_sub) {
        Ok(abs) => Ok(Some(MaterializedAccessPath {
            local_path: abs,
            materialized: false,
            cache_hit: true,
        })),
        Err(e) if e.to_string().contains("escapes registered asset root") => Err(e),
        Err(_) => Ok(None),
    }
}

fn try_managed_blob_access_path(
    state: &AppState,
    asset: &AssetRecord,
    materialized: bool,
) -> Option<MaterializedAccessPath> {
    if asset.storage_mode != "managed" || asset.local_blob_sha256.is_empty() {
        return None;
    }
    let blob = state.store.managed_blob_path(&asset.local_blob_sha256);
    blob.is_file().then_some(MaterializedAccessPath {
        local_path: blob,
        materialized,
        cache_hit: true,
    })
}

fn resolve_existing_local_asset_path(
    state: &AppState,
    asset: &AssetRecord,
    clean_sub: &str,
) -> Result<Option<MaterializedAccessPath>> {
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
    if let Some(found) = try_managed_blob_access_path(state, asset, false) {
        return Ok(Some(found));
    }
    try_local_fs_access_path(asset, clean_sub)
}

async fn materialize_asset_access_path(
    state: &AppState,
    asset: &AssetRecord,
    clean_sub: &str,
) -> Result<Option<MaterializedAccessPath>> {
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

    if let Some(found) = try_managed_blob_access_path(state, asset, true) {
        return Ok(Some(found));
    }
    if let Some(found) = try_local_fs_access_path(asset, clean_sub)? {
        return Ok(Some(found));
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

/// Resolve a verified, physically existing local file path for `chaosfold asset access`:
/// - When `materialize == false`: returns `Some(path)` ONLY if the local file/dir exists on THIS replica.
/// - When `materialize == true`: hydrates `data://`, `dataset://crystallized/`,
///   or single-file cloud datasets on demand into local cache before returning the verified path.
pub async fn resolve_local_asset_path_for_access(
    state: &AppState,
    asset: &AssetRecord,
    clean_sub: &str,
    materialize: bool,
) -> Result<Option<MaterializedAccessPath>> {
    if !materialize {
        resolve_existing_local_asset_path(state, asset, clean_sub)
    } else {
        materialize_asset_access_path(state, asset, clean_sub).await
    }
}
