use super::catalog::format_extension;
use super::DEFAULT_MAX_CLOUD_FILES;
use crate::data_plane::resolve_read_data_plane;
use crate::external_assets::{build_cloud_operator, CloudOperatorResult, ReadOnlyCloudAsset};
use crate::hydrated_cache::{HydrateFetchMeta, HydratedCacheManager};
use crate::state::AppState;
use anyhow::{anyhow, Result};
use kernel_core::models::{new_ulid, AssetRecord};
use kernel_core::url_parser::{parse_external_url, ParsedAssetUrl};
use kernel_data::AnalyticalFormat;
use kernel_sync::crypto::{decrypt_segment, load_key};
use std::fs;
use std::path::{Path, PathBuf};

struct CloudHydrateCtx<'a> {
    state: &'a AppState,
    op: &'a ReadOnlyCloudAsset,
    asset: &'a AssetRecord,
    bucket: &'a str,
    max_cache_bytes: u64,
    views_root: &'a Path,
}

pub fn stage_cached_file_or_bytes(
    cached_path: &Path,
    fallback_bytes: Option<&[u8]>,
    view_path: &Path,
) -> Result<()> {
    fs::create_dir_all(view_path.parent().expect("view parent"))?;
    if view_path.exists() {
        return Ok(());
    }
    match fs::hard_link(cached_path, view_path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if view_path.exists() {
                return Ok(());
            }
            if let Some(bytes) = fallback_bytes {
                let tmp = view_path.with_extension(format!("tmp-{}", new_ulid()));
                fs::write(&tmp, bytes)?;
                if let Err(ren_err) = fs::rename(&tmp, view_path) {
                    let _ = fs::remove_file(&tmp);
                    if !view_path.exists() {
                        return Err(ren_err.into());
                    }
                }
                Ok(())
            } else {
                Err(e.into())
            }
        }
        Err(e) => Err(e.into()),
    }
}

pub(super) fn stage_cached_file(cached_path: &Path, view_path: &Path) -> Result<()> {
    stage_cached_file_or_bytes(cached_path, None, view_path)
}

async fn hydrate_object_to_disk(
    ctx: &CloudHydrateCtx<'_>,
    obj_key: &str,
    etag: &str,
) -> Result<(PathBuf, String, Vec<u8>)> {
    let cache_key = HydratedCacheManager::compute_cache_key(ctx.bucket, obj_key, etag);
    let (bytes, _) = ctx
        .state
        .hydrated_cache
        .get_or_fetch(
            &ctx.state.store,
            HydrateFetchMeta {
                asset_id: &ctx.asset.id,
                source_url: &ctx.asset.source_url,
                bucket: ctx.bucket,
                object_key: obj_key,
                etag,
            },
            ctx.max_cache_bytes,
            || async { ctx.op.read(obj_key).await },
        )
        .await?;
    Ok((
        HydratedCacheManager::cache_path_for_key(&ctx.state.store, &cache_key),
        cache_key,
        bytes,
    ))
}

async fn hydrate_data_plane_asset(
    state: &AppState,
    asset: &AssetRecord,
    ext: &str,
    max_cache_bytes: u64,
    views_root: &Path,
) -> Result<(PathBuf, bool)> {
    let Some(dp) = resolve_read_data_plane(&state.store) else {
        return Err(anyhow!(
            "personal data plane is not configured for '{}'",
            asset.source_url
        ));
    };
    let cfg = state.store.live_config();
    let etag = dp.stat_etag(&asset.remote_prefix, &asset.etag).await?;
    let encrypted = asset
        .provenance
        .get("encrypted")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
        || asset.remote_prefix.ends_with(".enc");
    let cache_key =
        HydratedCacheManager::compute_cache_key(dp.bucket(), &asset.remote_prefix, &etag);
    let (plain_bytes, _) = state
        .hydrated_cache
        .get_or_fetch(
            &state.store,
            HydrateFetchMeta {
                asset_id: &asset.id,
                source_url: &asset.source_url,
                bucket: dp.bucket(),
                object_key: &asset.remote_prefix,
                etag: &etag,
            },
            max_cache_bytes,
            || async {
                let wire = dp.read(&asset.remote_prefix).await?;
                if encrypted {
                    let key = load_key(state.store.home(), &cfg.sync)?;
                    decrypt_segment(&key, &asset.remote_prefix, &wire)
                } else {
                    Ok(wire)
                }
            },
        )
        .await?;
    let blob_sha = state.store.write_managed_blob(&plain_bytes)?;
    let blob_path = state.store.managed_blob_path(&blob_sha);
    let staged = views_root.join(format!("{}.{}", cache_key, ext));
    stage_cached_file(&blob_path, &staged)?;
    Ok((staged, false))
}

async fn hydrate_single_cloud_object(
    ctx: &CloudHydrateCtx<'_>,
    parsed: &ParsedAssetUrl,
    explicit_subpath: Option<&str>,
    ext: &str,
) -> Result<(PathBuf, bool)> {
    let obj_key = match explicit_subpath {
        Some(sub) => {
            let clean = sub.trim().trim_start_matches('/');
            if parsed.path.is_empty() || parsed.path.ends_with('/') {
                format!("{}{}", parsed.path, clean)
            } else {
                format!("{}/{}", parsed.path, clean)
            }
        }
        None => parsed.path.clone(),
    };
    let meta = ctx.op.stat(&obj_key).await?;
    let etag = meta.etag.unwrap_or_else(|| ctx.asset.etag.clone());
    let (cached, ck, bytes) = hydrate_object_to_disk(ctx, &obj_key, &etag).await?;
    let staged = ctx.views_root.join(format!("{}.{}", ck, ext));
    stage_cached_file_or_bytes(&cached, Some(&bytes), &staged)?;
    Ok((staged, false))
}

async fn collect_cloud_prefix_matches(
    op: &ReadOnlyCloudAsset,
    parsed: &ParsedAssetUrl,
    asset: &AssetRecord,
    ext: &str,
    explicit_max_cloud_files: Option<usize>,
) -> Result<(Vec<(String, String)>, bool)> {
    let cap = explicit_max_cloud_files
        .unwrap_or(DEFAULT_MAX_CLOUD_FILES)
        .clamp(1, 64);
    let suffix = format!(".{}", ext);
    let (entries, truncated) = op
        .list_recursive_files_bounded(&parsed.path, ((cap + 1) * 4).min(260), cap, Some(&suffix))
        .await?;
    let matched: Vec<(String, String)> = entries
        .into_iter()
        .map(|e| (e.path, e.meta.etag.unwrap_or_default()))
        .collect();
    if matched.is_empty() {
        return Err(anyhow!(
            "no .{} objects found under cloud prefix '{}'",
            ext,
            asset.source_url
        ));
    }
    if truncated {
        if explicit_max_cloud_files.is_none() {
            return Err(anyhow!(
                "cloud prefix '{}' contains more than {} .{} objects (default cap); narrow the prefix via asset#subpath or pass explicit max_cloud_files (1..=64) to sample",
                asset.source_url,
                cap,
                ext
            ));
        }
        return Ok((matched, true));
    }
    Ok((matched, false))
}

async fn hydrate_cloud_prefix_objects(
    ctx: &CloudHydrateCtx<'_>,
    fmt: &AnalyticalFormat,
    ext: &str,
    matched: &[(String, String)],
    mut input_truncated: bool,
) -> Result<(PathBuf, bool)> {
    let mut view_hasher = blake3::Hasher::new();
    view_hasher.update(ctx.asset.id.as_bytes());
    let mut hydrated_files = Vec::with_capacity(matched.len());
    for (obj_key, etag) in matched {
        let (cached, ck, bytes) = hydrate_object_to_disk(ctx, obj_key, etag).await?;
        view_hasher.update(ck.as_bytes());
        hydrated_files.push((cached, ck, bytes));
    }

    // For CSV/TSV prefixes, only group files sharing the first file's header line to avoid
    // schema mismatches on heterogeneous metadata folders, and surface exclusion via input_truncated.
    if matches!(fmt, AnalyticalFormat::Csv | AnalyticalFormat::Tsv) && hydrated_files.len() > 1 {
        let before = hydrated_files.len();
        let first_hdr = String::from_utf8_lossy(&hydrated_files[0].2)
            .lines()
            .next()
            .unwrap_or_default()
            .to_string();
        hydrated_files.retain(|(_, _, b)| {
            String::from_utf8_lossy(b).lines().next().unwrap_or_default() == first_hdr
        });
        if hydrated_files.len() < before {
            input_truncated = true;
        }
    }

    let view_dir = ctx.views_root.join(&view_hasher.finalize().to_hex()[..24]);
    fs::create_dir_all(&view_dir)?;
    for (idx, (cached, _, bytes)) in hydrated_files.iter().enumerate() {
        let dst = view_dir.join(format!("part_{:04}.{}", idx, ext));
        stage_cached_file_or_bytes(cached, Some(bytes), &dst)?;
    }
    Ok((view_dir, input_truncated))
}

#[doc(hidden)]
pub async fn hydrate_cloud_asset_for_sql(
    state: &AppState,
    asset: &AssetRecord,
    fmt: &AnalyticalFormat,
    explicit_subpath: Option<&str>,
    max_cloud_files: usize,
) -> Result<PathBuf> {
    let (path, _) = hydrate_cloud_asset_for_sql_checked(
        state,
        asset,
        fmt,
        explicit_subpath,
        Some(max_cloud_files),
    )
    .await?;
    Ok(path)
}

pub(super) async fn hydrate_cloud_asset_for_sql_checked(
    state: &AppState,
    asset: &AssetRecord,
    fmt: &AnalyticalFormat,
    explicit_subpath: Option<&str>,
    explicit_max_cloud_files: Option<usize>,
) -> Result<(PathBuf, bool)> {
    let (cfg, creds) = state.store.live_config_and_credentials();
    let max_cache_bytes = cfg.effective_max_cache_bytes();
    let ext = format_extension(fmt);
    let views_root = state.store.hydrated_cache_dir().join("views");

    // Personal Data Plane managed Parquet (fs or cloud, plaintext or XChaCha20-Poly1305 encrypted)
    if (asset.source_url.starts_with("fs://")
        || asset.uri.starts_with("dataset://crystallized/"))
        && !asset.remote_prefix.is_empty()
    {
        return hydrate_data_plane_asset(state, asset, ext, max_cache_bytes, &views_root).await;
    }

    let parsed = parse_external_url(&asset.source_url)?;
    let op = match build_cloud_operator(&cfg, &creds, &parsed)? {
        CloudOperatorResult::Ready { op, .. } => op,
        CloudOperatorResult::CredentialsRequired { hint, .. } => return Err(anyhow!(hint)),
        CloudOperatorResult::NotCloud => {
            return Err(anyhow!(
                "unsupported cloud URL for SQL: {}",
                asset.source_url
            ))
        }
    };

    let ctx = CloudHydrateCtx {
        state,
        op: &op,
        asset,
        bucket: &parsed.bucket,
        max_cache_bytes,
        views_root: &views_root,
    };
    if !parsed.is_prefix || explicit_subpath.is_some() {
        return hydrate_single_cloud_object(&ctx, &parsed, explicit_subpath, ext).await;
    }

    let (matched, input_truncated) =
        collect_cloud_prefix_matches(&op, &parsed, asset, ext, explicit_max_cloud_files).await?;
    hydrate_cloud_prefix_objects(&ctx, fmt, ext, &matched, input_truncated).await
}
