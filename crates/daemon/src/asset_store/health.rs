use crate::data_handlers::is_artifact_locally_available;
use crate::data_plane::resolve_read_data_plane;
use crate::external_assets::{inspect_asset_health, AssetHealth};
use kernel_core::config::{Config, CredentialsFile};
use kernel_core::models::AssetRecord;
use kernel_core::skill_bundle::has_inline_skill_content;
use kernel_store::Store;
use serde_json::Value;

fn inspect_managed_asset_health(
    store: &Store,
    rep_id: &str,
    asset: &AssetRecord,
) -> AssetHealth {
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
    if has_local_blob || has_local_data {
        return AssetHealth {
            status: "ready".into(),
            detail: "Available locally".into(),
            source_device,
        };
    }

    if !asset.remote_prefix.is_empty() && resolve_read_data_plane(store).is_some() {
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
            detail: format!(
                "Authored on device '{}' (not synced to Data Plane)",
                label
            ),
            source_device,
        };
    }
    AssetHealth {
        status: "missing".into(),
        detail: "Local managed blob missing and no Data Plane configured".into(),
        source_device,
    }
}

/// Unified health check across local zero-copy paths, portable inline skill bundles,
/// cross-replica `managed` artifacts, and cloud mounts.
pub fn inspect_unified_asset_health(
    store: &Store,
    config: &Config,
    creds: &CredentialsFile,
    asset: &AssetRecord,
) -> AssetHealth {
    let rep_id = store.replica().replica_id;
    if asset.storage_mode == "managed" && !has_inline_skill_content(&asset.schema) {
        return inspect_managed_asset_health(store, &rep_id, asset);
    }
    inspect_asset_health(config, creds, &rep_id, asset)
}
