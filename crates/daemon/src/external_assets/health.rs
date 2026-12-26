use super::{build_cloud_operator, resolve_cloud_mount};
use super::local::local_file_etag;
use super::{AssetHealth, CloudOperatorResult};
use kernel_core::config::{Config, CredentialsFile};
use kernel_core::models::AssetRecord;
use kernel_core::skill_bundle::extract_inline_skill_files;
use kernel_core::url_parser::parse_external_url;
use std::fs;
use std::path::Path;

fn inspect_local_fs_health(
    local_replica_id: &str,
    asset: &AssetRecord,
    source_device: String,
    source_replica: &str,
) -> AssetHealth {
    let p = Path::new(&asset.remote_prefix);
    if !p.exists() {
        if let Some(files) = extract_inline_skill_files(&asset.schema) {
            let count = files.len();
            return AssetHealth {
                status: "ready".into(),
                detail: format!(
                    "Portable inline skill bundle ({} file{}) synced across replicas",
                    count,
                    if count == 1 { "" } else { "s" }
                ),
                source_device,
            };
        }
        if !source_replica.is_empty() && source_replica != local_replica_id {
            return AssetHealth {
                status: "other_device".into(),
                detail: format!(
                    "Indexed on device '{}' at {}",
                    if source_device.is_empty() {
                        source_replica
                    } else {
                        &source_device
                    },
                    asset.remote_prefix
                ),
                source_device,
            };
        }
        return AssetHealth {
            status: "missing".into(),
            detail: format!("Local path not found: {}", asset.remote_prefix),
            source_device,
        };
    }
    if p.is_file() {
        let cur_etag = fs::metadata(p)
            .map(|m| local_file_etag(&m))
            .unwrap_or_default();
        if !asset.etag.is_empty() && !cur_etag.is_empty() && asset.etag != cur_etag {
            return AssetHealth {
                status: "modified".into(),
                detail:
                    "Local file modified since last index; run refresh to update metadata".into(),
                source_device,
            };
        }
    }
    AssetHealth {
        status: "ready".into(),
        detail: "Local path available zero-copy".into(),
        source_device,
    }
}

fn inspect_cloud_health(
    config: &Config,
    creds: &CredentialsFile,
    asset: &AssetRecord,
    source_device: &str,
) -> Option<AssetHealth> {
    let parsed = parse_external_url(&asset.source_url).ok()?;
    let (eff_backend, _, _) = resolve_cloud_mount(config, &parsed);
    match build_cloud_operator(config, creds, &parsed) {
        Ok(CloudOperatorResult::Ready { .. }) => Some(AssetHealth {
            status: "cloud_ready".into(),
            detail: format!(
                "{} bucket '{}' credentials configured",
                eff_backend.as_str().to_uppercase(),
                parsed.bucket
            ),
            source_device: source_device.to_string(),
        }),
        Ok(CloudOperatorResult::CredentialsRequired { hint, .. }) => Some(AssetHealth {
            status: "credentials_required".into(),
            detail: hint,
            source_device: source_device.to_string(),
        }),
        Ok(CloudOperatorResult::NotCloud) => None,
        Err(e) => Some(AssetHealth {
            status: "credentials_required".into(),
            detail: e.to_string(),
            source_device: source_device.to_string(),
        }),
    }
}

/// Fast non-destructive health check for any local or cloud asset (stat/credential check only).
pub fn inspect_asset_health(
    config: &Config,
    creds: &CredentialsFile,
    local_replica_id: &str,
    asset: &AssetRecord,
) -> AssetHealth {
    let source_device = asset
        .provenance
        .get("source_device_label")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let source_replica = asset
        .provenance
        .get("source_replica_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");

    if asset.mount_name == "local_fs" && !asset.remote_prefix.is_empty() {
        return inspect_local_fs_health(local_replica_id, asset, source_device, source_replica);
    }

    if let Some(cloud_health) = inspect_cloud_health(config, creds, asset, &source_device) {
        return cloud_health;
    }

    AssetHealth {
        status: "ready".into(),
        detail: "Available".into(),
        source_device,
    }
}
