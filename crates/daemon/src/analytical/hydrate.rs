use super::catalog::format_extension;
use super::DEFAULT_MAX_CLOUD_FILES;
use crate::data_plane::resolve_read_data_plane;
use crate::external_assets::{
    build_cloud_operator, CloudOperatorResult, ConfinedCloudKey, ReadOnlyCloudAsset,
};
use crate::hydrated_cache::{HydrateFetchMeta, HydratedFetchResult};
use crate::state::AppState;
use anyhow::{anyhow, Result};
use kernel_core::models::{new_ulid, AssetRecord};
use kernel_core::url_parser::{parse_external_url, ParsedAssetUrl};
use kernel_data::AnalyticalFormat;
use kernel_sync::crypto::{decrypt_segment, key_fingerprint, load_key};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

struct CloudHydrateCtx<'a> {
    state: &'a AppState,
    op: &'a ReadOnlyCloudAsset,
    asset: &'a AssetRecord,
    bucket: &'a str,
    max_cache_bytes: u64,
    views_root: &'a Path,
}

struct TempViewFileGuard {
    path: PathBuf,
    armed: bool,
}

impl TempViewFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempViewFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

struct TempViewDirGuard {
    path: PathBuf,
    armed: bool,
}

impl TempViewDirGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempViewDirGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

fn view_file_matches_expected(
    view_path: &Path,
    cached_path: Option<&Path>,
    fallback_bytes: Option<&[u8]>,
) -> bool {
    let Ok(view_meta) = fs::symlink_metadata(view_path) else {
        return false;
    };
    if !view_meta.file_type().is_file() {
        return false;
    }
    let cached_meta = cached_path
        .and_then(|p| fs::symlink_metadata(p).ok())
        .filter(|m| m.file_type().is_file());
    let expected_len = match (fallback_bytes, cached_meta.as_ref()) {
        (Some(bytes), _) => Some(bytes.len() as u64),
        (None, Some(cm)) => Some(cm.len()),
        (None, None) => None,
    };
    let Some(exp_len) = expected_len else {
        return false;
    };
    if view_meta.len() != exp_len {
        return false;
    }
    #[cfg(unix)]
    if let Some(cm) = cached_meta {
        if cm.len() == exp_len && (view_meta.dev(), view_meta.ino()) == (cm.dev(), cm.ino()) {
            return true;
        }
    }
    if let Some(bytes) = fallback_bytes {
        return fs::read(view_path)
            .ok()
            .is_some_and(|existing| existing.len() == bytes.len() && blake3::hash(&existing) == blake3::hash(bytes));
    }
    #[cfg(unix)]
    {
        false
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn make_sibling_temp_path(target: &Path) -> PathBuf {
    let parent = target.parent().expect("view parent");
    let fname = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("view");
    parent.join(format!(
        ".{}.tmp-{}",
        fname,
        new_ulid().to_ascii_lowercase()
    ))
}

fn non_empty_cached_path(cached_path: &Path) -> Option<&Path> {
    (!cached_path.as_os_str().is_empty()).then_some(cached_path)
}

pub fn stage_cached_file_or_bytes(
    cached_path: &Path,
    fallback_bytes: Option<&[u8]>,
    view_path: &Path,
) -> Result<()> {
    fs::create_dir_all(view_path.parent().expect("view parent"))?;
    let opt_cached = non_empty_cached_path(cached_path);
    if view_file_matches_expected(view_path, opt_cached, fallback_bytes) {
        return Ok(());
    }
    let mut guard: Option<TempViewFileGuard> = None;
    if let Some(cp) = opt_cached {
        let len_matches = fs::symlink_metadata(cp)
            .ok()
            .filter(|m| m.file_type().is_file())
            .is_some_and(|m| fallback_bytes.is_none_or(|b| m.len() == b.len() as u64));
        if len_matches || fallback_bytes.is_none() {
            let tmp = make_sibling_temp_path(view_path);
            match fs::hard_link(cp, &tmp) {
                Ok(()) => guard = Some(TempViewFileGuard::new(tmp)),
                Err(_) if fallback_bytes.is_some() => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
    let mut guard = match guard {
        Some(g) => g,
        None => {
            let bytes = fallback_bytes.ok_or_else(|| {
                anyhow!("cannot stage view '{}': cached source missing", view_path.display())
            })?;
            let mut opts = OpenOptions::new();
            opts.write(true).create_new(true);
            let (tmp, mut file) = (0..4)
                .find_map(|_| {
                    let cand = make_sibling_temp_path(view_path);
                    match opts.open(&cand) {
                        Ok(f) => Some(Ok((cand, f))),
                        Err(e) if e.kind() == ErrorKind::AlreadyExists => None,
                        Err(e) => Some(Err(e)),
                    }
                })
                .transpose()?
                .ok_or_else(|| anyhow!("exhausted view temp filename attempts"))?;
            let g = TempViewFileGuard::new(tmp);
            let write_res = file.write_all(bytes);
            drop(file);
            write_res?;
            g
        }
    };
    match fs::rename(&guard.path, view_path) {
        Ok(()) => {
            // On POSIX/Linux, renaming a hard link onto the same inode is a silent no-op that
            // leaves `tmp` behind; always remove any leftover sibling link before disarming.
            let _ = fs::remove_file(&guard.path);
            guard.disarm();
            Ok(())
        }
        Err(ren_err) => {
            drop(guard);
            if view_file_matches_expected(view_path, opt_cached, fallback_bytes) {
                Ok(())
            } else {
                Err(ren_err.into())
            }
        }
    }
}

async fn hydrate_object_to_disk(
    ctx: &CloudHydrateCtx<'_>,
    obj_key: &str,
    etag: &str,
) -> Result<HydratedFetchResult> {
    ctx.state
        .hydrated_cache
        .get_or_fetch_with_path(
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
        .await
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
    let etag = dp.stat_etag(&asset.remote_prefix, "").await?;
    let encrypted = asset
        .provenance
        .get("encrypted")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
        || asset.remote_prefix.ends_with(".enc");
    let dec_key = if encrypted {
        Some(load_key(state.store.home(), &cfg.sync)?)
    } else {
        None
    };
    let cache_etag = match &dec_key {
        Some(key) if !etag.trim().is_empty() => format!("dec:{}:{}", key_fingerprint(key), etag),
        _ => etag,
    };
    let (plain_bytes, _) = state
        .hydrated_cache
        .get_or_fetch(
            &state.store,
            HydrateFetchMeta {
                asset_id: &asset.id,
                source_url: &asset.source_url,
                bucket: dp.bucket(),
                object_key: &asset.remote_prefix,
                etag: &cache_etag,
            },
            max_cache_bytes,
            || async {
                let wire = dp.read(&asset.remote_prefix).await?;
                if let Some(key) = dec_key {
                    decrypt_segment(&key, &asset.remote_prefix, &wire)
                } else {
                    Ok(wire)
                }
            },
        )
        .await?;
    let blob_sha = state.store.write_managed_blob(&plain_bytes)?;
    let blob_path = state.store.managed_blob_path(&blob_sha);
    let staged = views_root.join(format!("{}.{}", blob_sha, ext));
    stage_cached_file_or_bytes(&blob_path, Some(&plain_bytes), &staged)?;
    Ok((staged, false))
}

async fn hydrate_single_cloud_object(
    ctx: &CloudHydrateCtx<'_>,
    parsed: &ParsedAssetUrl,
    explicit_subpath: Option<&str>,
    ext: &str,
) -> Result<(PathBuf, bool)> {
    let confined = ConfinedCloudKey::join(&parsed.path, explicit_subpath)?;
    let obj_key = confined.as_str();
    if parsed.is_prefix && obj_key == parsed.path.trim().trim_start_matches('/') {
        return Err(anyhow!(
            "cloud prefix asset '{}' requires a non-empty relative subpath after '#'",
            ctx.asset.source_url
        ));
    }
    let meta = ctx.op.stat(obj_key).await?;
    let etag = meta.etag.unwrap_or_default();
    let hydrated = hydrate_object_to_disk(ctx, obj_key, &etag).await?;
    let staged = ctx
        .views_root
        .join(format!("{}.{}", hydrated.content_blake3, ext));
    stage_cached_file_or_bytes(
        hydrated.cached_path.as_deref().unwrap_or(Path::new("")),
        Some(&hydrated.bytes),
        &staged,
    )?;
    Ok((staged, false))
}

async fn collect_cloud_prefix_matches(
    op: &ReadOnlyCloudAsset,
    parsed: &ParsedAssetUrl,
    asset: &AssetRecord,
    fmt: &AnalyticalFormat,
    explicit_max_cloud_files: Option<usize>,
) -> Result<(Vec<(String, String)>, bool)> {
    let cap = explicit_max_cloud_files
        .unwrap_or(DEFAULT_MAX_CLOUD_FILES)
        .clamp(1, 64);
    let suffixes: &[&str] = match fmt {
        AnalyticalFormat::Parquet => &[".parquet"],
        AnalyticalFormat::Csv => &[".csv"],
        AnalyticalFormat::Tsv => &[".tsv"],
        AnalyticalFormat::Jsonl => &[".jsonl", ".ndjson"],
    };
    let (entries, truncated) = op
        .list_recursive_files_bounded(&parsed.path, ((cap + 1) * 4).min(260), cap, suffixes)
        .await?;
    let matched: Vec<(String, String)> = entries
        .into_iter()
        .map(|e| (e.path, e.meta.etag.unwrap_or_default()))
        .collect();
    if matched.is_empty() {
        return Err(anyhow!(
            "no {} objects found under cloud prefix '{}'",
            suffixes.join("/"),
            asset.source_url
        ));
    }
    if truncated {
        if explicit_max_cloud_files.is_none() {
            return Err(anyhow!(
                "cloud prefix '{}' contains more than {} {} objects (default cap); narrow the prefix via asset#subpath or pass explicit max_cloud_files (1..=64) to sample",
                asset.source_url,
                cap,
                suffixes.join("/")
            ));
        }
        return Ok((matched, true));
    }
    Ok((matched, false))
}

fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_dir())
}

fn prefix_view_lock(views_root: &Path, dir_hash: &str) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<(PathBuf, String), Weak<Mutex<()>>>>> = OnceLock::new();
    let canon_root = fs::canonicalize(views_root).unwrap_or_else(|_| views_root.to_path_buf());
    let key = (canon_root, dir_hash.to_string());
    let mut map = LOCKS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    if map.len() > 64 {
        map.retain(|_, w| w.strong_count() > 0);
    }
    if let Some(existing) = map.get(&key).and_then(Weak::upgrade) {
        return existing;
    }
    let lock = Arc::new(Mutex::new(()));
    map.insert(key, Arc::downgrade(&lock));
    lock
}

fn prefix_view_dir_is_ready(
    view_dir: &Path,
    ext: &str,
    files: &[(String, HydratedFetchResult)],
) -> bool {
    if !is_real_dir(view_dir) {
        return false;
    }
    let expected_names: std::collections::HashSet<String> = (0..files.len())
        .map(|idx| format!("part_{:04}.{}", idx, ext))
        .collect();
    let Ok(entries) = fs::read_dir(view_dir) else {
        return false;
    };
    let mut seen = 0usize;
    for entry in entries {
        let Ok(ent) = entry else {
            return false;
        };
        let name = ent.file_name().to_string_lossy().to_string();
        if !expected_names.contains(&name) {
            return false;
        }
        seen += 1;
    }
    if seen != expected_names.len() {
        return false;
    }
    files.iter().enumerate().all(|(idx, (_, res))| {
        let part = view_dir.join(format!("part_{:04}.{}", idx, ext));
        view_file_matches_expected(&part, res.cached_path.as_deref(), Some(&res.bytes))
    })
}

fn prune_unexpected_prefix_view_entries(view_dir: &Path, ext: &str, count: usize) -> Result<()> {
    let expected_names: std::collections::HashSet<String> = (0..count)
        .map(|idx| format!("part_{:04}.{}", idx, ext))
        .collect();
    for entry in fs::read_dir(view_dir)? {
        let ent = entry?;
        let name = ent.file_name().to_string_lossy().to_string();
        if !expected_names.contains(&name) {
            let p = ent.path();
            let ft = match ent.file_type() {
                Ok(ft) => ft,
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            let rm_res = if ft.is_dir() {
                fs::remove_dir_all(&p)
            } else {
                fs::remove_file(&p)
            };
            if let Err(e) = rm_res {
                if e.kind() != ErrorKind::NotFound {
                    return Err(e.into());
                }
            }
        }
    }
    Ok(())
}

fn stage_prefix_view_dir(
    views_root: &Path,
    ext: &str,
    hydrated_files: &[(String, HydratedFetchResult)],
) -> Result<PathBuf> {
    let mut view_hasher = blake3::Hasher::new();
    view_hasher.update(ext.as_bytes());
    view_hasher.update(b"\0");
    for (obj_key, res) in hydrated_files {
        view_hasher.update(obj_key.as_bytes());
        view_hasher.update(b"\0");
        view_hasher.update(res.content_blake3.as_bytes());
        view_hasher.update(b"\0");
    }
    let dir_hash = view_hasher.finalize().to_hex()[..32].to_string();
    let view_dir = views_root.join(&dir_hash);
    if prefix_view_dir_is_ready(&view_dir, ext, hydrated_files) {
        return Ok(view_dir);
    }

    fs::create_dir_all(views_root)?;
    let view_lock = prefix_view_lock(views_root, &dir_hash);
    let _view_guard = view_lock.lock().unwrap_or_else(|p| p.into_inner());
    if prefix_view_dir_is_ready(&view_dir, ext, hydrated_files) {
        return Ok(view_dir);
    }
    let stage_dir = views_root.join(format!(
        ".stage-{}-{}",
        dir_hash,
        new_ulid().to_ascii_lowercase()
    ));
    fs::create_dir_all(&stage_dir)?;
    let mut stage_guard = TempViewDirGuard::new(stage_dir.clone());
    for (idx, (_, res)) in hydrated_files.iter().enumerate() {
        let dst = stage_dir.join(format!("part_{:04}.{}", idx, ext));
        stage_cached_file_or_bytes(
            res.cached_path.as_deref().unwrap_or(Path::new("")),
            Some(&res.bytes),
            &dst,
        )?;
    }
    match fs::rename(&stage_dir, &view_dir) {
        Ok(()) => {
            stage_guard.disarm();
            Ok(view_dir)
        }
        Err(err) => {
            drop(stage_guard);
            if prefix_view_dir_is_ready(&view_dir, ext, hydrated_files) {
                return Ok(view_dir);
            }
            if is_real_dir(&view_dir) {
                prune_unexpected_prefix_view_entries(&view_dir, ext, hydrated_files.len())?;
                for (idx, (_, res)) in hydrated_files.iter().enumerate() {
                    let dst = view_dir.join(format!("part_{:04}.{}", idx, ext));
                    stage_cached_file_or_bytes(
                        res.cached_path.as_deref().unwrap_or(Path::new("")),
                        Some(&res.bytes),
                        &dst,
                    )?;
                }
                if prefix_view_dir_is_ready(&view_dir, ext, hydrated_files) {
                    return Ok(view_dir);
                }
            }
            Err(err.into())
        }
    }
}

async fn hydrate_cloud_prefix_objects(
    ctx: &CloudHydrateCtx<'_>,
    fmt: &AnalyticalFormat,
    ext: &str,
    matched: &[(String, String)],
    mut input_truncated: bool,
) -> Result<(PathBuf, bool)> {
    let mut hydrated_files = Vec::with_capacity(matched.len());
    for (obj_key, etag) in matched {
        let res = hydrate_object_to_disk(ctx, obj_key, etag).await?;
        hydrated_files.push((obj_key.clone(), res));
    }

    // For CSV/TSV prefixes, only group files sharing the first file's header line to avoid
    // schema mismatches on heterogeneous metadata folders, and surface exclusion via input_truncated.
    if matches!(fmt, AnalyticalFormat::Csv | AnalyticalFormat::Tsv) && hydrated_files.len() > 1 {
        let before = hydrated_files.len();
        let first_hdr = String::from_utf8_lossy(&hydrated_files[0].1.bytes)
            .lines()
            .next()
            .unwrap_or_default()
            .to_string();
        hydrated_files.retain(|(_, res)| {
            String::from_utf8_lossy(&res.bytes)
                .lines()
                .next()
                .unwrap_or_default()
                == first_hdr
        });
        if hydrated_files.len() < before {
            input_truncated = true;
        }
    }

    let view_dir = stage_prefix_view_dir(ctx.views_root, ext, &hydrated_files)?;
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

    // Personal Data Plane managed datasets (`data://...` and `dataset://crystallized/*`) MUST
    // route through the strict v2 BLAKE3-verified materializer (`S5_02`).
    if crate::data_handlers::is_managed_versioned_dataset(asset) {
        let path = crate::data_handlers::materialize_data_artifact_version(state, asset, None).await?;
        return Ok((path, false));
    }

    // Personal Data Plane raw fs:// blobs (non-versioned)
    if asset.source_url.starts_with("fs://") && !asset.remote_prefix.is_empty() {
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
        collect_cloud_prefix_matches(&op, &parsed, asset, fmt, explicit_max_cloud_files).await?;
    hydrate_cloud_prefix_objects(&ctx, fmt, ext, &matched, input_truncated).await
}
