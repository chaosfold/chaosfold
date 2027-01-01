use super::build_cloud_operator;
use super::local::{
    guess_mime, read_bounded_local_file, resolve_confined_local_path, validate_relative_subpath,
    ConfinedCloudKey,
};
use super::{
    CloudOperatorResult, ContentPreviewOutcome, ReadOnlyCloudAsset, MAX_REMOTE_PREVIEW_BYTES,
};
use crate::hydrated_cache::{HydrateFetchMeta, HydratedCacheManager};
use anyhow::{anyhow, Result};
use kernel_core::config::{Config, CredentialsFile};
use kernel_core::models::AssetRecord;
use kernel_core::skill_bundle::extract_inline_skill_files;
use kernel_core::url_parser::{parse_external_url, ParsedAssetUrl};
use kernel_store::Store;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Zero-copy content preview reader for managed blobs, local files (or subpaths inside indexed
/// local folders), and bounded (<= 5 MiB) on-demand cloud object reads.
pub async fn read_asset_content_preview(
    config: &Config,
    creds: &CredentialsFile,
    asset: &AssetRecord,
    subpath: Option<&str>,
    managed_blob_path: Option<PathBuf>,
) -> ContentPreviewOutcome {
    read_asset_content_preview_with_cache(config, creds, asset, subpath, managed_blob_path, None)
        .await
}

async fn read_managed_blob_preview(
    asset: &AssetRecord,
    blob: PathBuf,
) -> ContentPreviewOutcome {
    let blob_read = blob.clone();
    match tokio::task::spawn_blocking(move || {
        read_bounded_local_file(&blob_read, MAX_REMOTE_PREVIEW_BYTES)
    })
    .await
    .expect("managed blob bounded preview task")
    {
        Ok(bytes) => ContentPreviewOutcome::Bytes {
            mime_type: if !asset.mime_type.is_empty() {
                asset.mime_type.clone()
            } else {
                guess_mime(&blob.to_string_lossy())
            },
            cache_control: "public, max-age=31536000, immutable",
            bytes,
        },
        Err(e) => {
            let msg = e.to_string();
            let status_code = if msg.contains("inline preview limit") {
                413
            } else {
                404
            };
            ContentPreviewOutcome::Error {
                status_code,
                message: msg,
            }
        }
    }
}

fn map_local_fs_preview_error(
    asset: &AssetRecord,
    clean_sub: &str,
    msg: String,
) -> ContentPreviewOutcome {
    if msg.contains("escapes registered asset root") {
        return ContentPreviewOutcome::Error {
            status_code: 403,
            message: msg,
        };
    }
    if msg.contains("inline preview limit") {
        return ContentPreviewOutcome::Error {
            status_code: 413,
            message: msg,
        };
    }
    if msg.contains("points to a directory") {
        return ContentPreviewOutcome::Error {
            status_code: 400,
            message: msg,
        };
    }
    if let Some(files) = extract_inline_skill_files(&asset.schema) {
        let key = if clean_sub.is_empty() {
            "SKILL.md"
        } else {
            clean_sub
        };
        if let Some(text) = files.get(key) {
            return ContentPreviewOutcome::Bytes {
                bytes: text.as_bytes().to_vec(),
                mime_type: guess_mime(key),
                cache_control: "no-cache",
            };
        }
    }
    ContentPreviewOutcome::Error {
        status_code: 404,
        message: msg,
    }
}

async fn read_local_fs_preview(asset: &AssetRecord, clean_sub: &str) -> ContentPreviewOutcome {
    let base = PathBuf::from(&asset.remote_prefix);
    let probe_path = if clean_sub.is_empty() {
        base.clone()
    } else {
        base.join(clean_sub)
    };
    let sub_owned = clean_sub.to_string();
    let is_skill = asset.kind == "skill";
    match crate::fs_probe::default_fs_probe_guard()
        .run_probe_result(
            &probe_path,
            crate::fs_probe::EXPLICIT_FS_PROBE_TIMEOUT,
            move || {
                let mut target = resolve_confined_local_path(&base, &sub_owned)?;
                if target.is_dir() && sub_owned.is_empty() && is_skill {
                    target = resolve_confined_local_path(&base, "SKILL.md")?;
                }
                if target.is_dir() {
                    return Err(anyhow!(
                        "asset points to a directory; pass ?subpath=<relative_file> or use list_objects"
                    ));
                }
                let bytes = read_bounded_local_file(&target, MAX_REMOTE_PREVIEW_BYTES)?;
                Ok((target, bytes))
            },
        )
        .await
    {
        Ok((target, bytes)) => {
            let mime = if clean_sub.is_empty() && !asset.mime_type.is_empty() {
                asset.mime_type.clone()
            } else {
                guess_mime(&target.to_string_lossy())
            };
            ContentPreviewOutcome::Bytes {
                bytes,
                mime_type: mime,
                cache_control: "no-cache",
            }
        }
        Err(e) => map_local_fs_preview_error(asset, clean_sub, e.to_string()),
    }
}

fn read_inline_skill_preview(
    files: &BTreeMap<String, String>,
    clean_sub: &str,
) -> ContentPreviewOutcome {
    let key = if clean_sub.is_empty() {
        "SKILL.md"
    } else {
        clean_sub
    };
    match files.get(key) {
        Some(text) => ContentPreviewOutcome::Bytes {
            bytes: text.as_bytes().to_vec(),
            mime_type: guess_mime(key),
            cache_control: "no-cache",
        },
        None => ContentPreviewOutcome::Error {
            status_code: 404,
            message: format!("file '{}' not found in inline skill bundle", key),
        },
    }
}

async fn fetch_cloud_preview_bytes(
    config: &Config,
    asset: &AssetRecord,
    parsed: &ParsedAssetUrl,
    op: &ReadOnlyCloudAsset,
    obj_key: &str,
    etag: &str,
    cache_ctx: Option<(&Store, &HydratedCacheManager)>,
) -> Result<Vec<u8>> {
    if let Some((store, cache)) = cache_ctx {
        let max_bytes = config.effective_max_cache_bytes();
        cache
            .get_or_fetch(
                store,
                HydrateFetchMeta {
                    asset_id: &asset.id,
                    source_url: &asset.source_url,
                    bucket: &parsed.bucket,
                    object_key: obj_key,
                    etag,
                },
                max_bytes,
                || async { op.read(obj_key).await },
            )
            .await
            .map(|(bytes, _hit)| bytes)
    } else {
        op.read(obj_key).await
    }
}

fn resolve_cloud_preview_target(
    config: &Config,
    creds: &CredentialsFile,
    asset: &AssetRecord,
    clean_sub: &str,
) -> std::result::Result<(ParsedAssetUrl, ReadOnlyCloudAsset, String), ContentPreviewOutcome> {
    let Ok(parsed) = parse_external_url(&asset.source_url) else {
        return Err(ContentPreviewOutcome::Error {
            status_code: 501,
            message: "remote content streaming not yet hydrated".into(),
        });
    };

    let op = match build_cloud_operator(config, creds, &parsed) {
        Ok(CloudOperatorResult::Ready { op, .. }) => op,
        Ok(CloudOperatorResult::NotCloud) => {
            return Err(ContentPreviewOutcome::Error {
                status_code: 501,
                message: "remote content streaming not yet hydrated".into(),
            })
        }
        Ok(CloudOperatorResult::CredentialsRequired { hint, .. }) => {
            return Err(ContentPreviewOutcome::Error {
                status_code: 403,
                message: hint,
            })
        }
        Err(e) => {
            return Err(ContentPreviewOutcome::Error {
                status_code: 500,
                message: e.to_string(),
            })
        }
    };
    if clean_sub.is_empty() && parsed.is_prefix {
        return Err(ContentPreviewOutcome::Error {
            status_code: 400,
            message: "cloud prefix asset requires ?subpath=<relative_key> to preview an object"
                .into(),
        });
    }
    let obj_key = match ConfinedCloudKey::join(
        &parsed.path,
        (!clean_sub.is_empty()).then_some(clean_sub),
    ) {
        Ok(k) => k.into_string(),
        Err(e) => {
            return Err(ContentPreviewOutcome::Error {
                status_code: 400,
                message: e.to_string(),
            })
        }
    };
    Ok((parsed, op, obj_key))
}

async fn read_cloud_preview(
    config: &Config,
    creds: &CredentialsFile,
    asset: &AssetRecord,
    clean_sub: &str,
    cache_ctx: Option<(&Store, &HydratedCacheManager)>,
) -> ContentPreviewOutcome {
    let (parsed, op, obj_key) = match resolve_cloud_preview_target(config, creds, asset, clean_sub)
    {
        Ok(target) => target,
        Err(outcome) => return outcome,
    };

    match op.stat(&obj_key).await {
        Ok(meta) => {
            if meta.content_length > MAX_REMOTE_PREVIEW_BYTES {
                return ContentPreviewOutcome::Error {
                    status_code: 413,
                    message: format!(
                        "remote object '{}' is {} bytes, exceeding {} MiB inline preview limit",
                        obj_key,
                        meta.content_length,
                        MAX_REMOTE_PREVIEW_BYTES / (1024 * 1024)
                    ),
                };
            }
            let etag = meta.etag.unwrap_or_default();
            match fetch_cloud_preview_bytes(config, asset, &parsed, &op, &obj_key, &etag, cache_ctx)
                .await
            {
                Ok(bytes) => ContentPreviewOutcome::Bytes {
                    bytes,
                    mime_type: meta
                        .content_type
                        .unwrap_or_else(|| guess_mime(&obj_key)),
                    cache_control: "no-cache",
                },
                Err(e) => ContentPreviewOutcome::Error {
                    status_code: 502,
                    message: e.to_string(),
                },
            }
        }
        Err(e) => ContentPreviewOutcome::Error {
            status_code: 404,
            message: e.to_string(),
        },
    }
}

/// Content preview reader that additionally caches remote cloud object reads in the L3 bounded
/// disk LRU cache (`~/.chaosfold/cache/hydrated/`) when `cache_ctx` is supplied.
pub async fn read_asset_content_preview_with_cache(
    config: &Config,
    creds: &CredentialsFile,
    asset: &AssetRecord,
    subpath: Option<&str>,
    managed_blob_path: Option<PathBuf>,
    cache_ctx: Option<(&Store, &HydratedCacheManager)>,
) -> ContentPreviewOutcome {
    let clean_sub = match validate_relative_subpath(subpath.unwrap_or("")) {
        Ok(s) => s,
        Err(e) => {
            return ContentPreviewOutcome::Error {
                status_code: 400,
                message: e.to_string(),
            }
        }
    };

    if let Some(blob) = managed_blob_path {
        return read_managed_blob_preview(asset, blob).await;
    }

    if asset.mount_name == "local_fs" {
        return read_local_fs_preview(asset, &clean_sub).await;
    }

    if let Some(files) = extract_inline_skill_files(&asset.schema) {
        return read_inline_skill_preview(&files, &clean_sub);
    }

    read_cloud_preview(config, creds, asset, &clean_sub, cache_ctx).await
}
