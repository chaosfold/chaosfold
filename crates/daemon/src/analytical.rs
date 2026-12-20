use crate::data_plane::resolve_ready_data_plane;
use crate::external_assets::{build_cloud_operator, resolve_cloud_mount, CloudOperatorResult};
use crate::hydrated_cache::{HydrateFetchMeta, HydratedCacheManager};
use crate::state::AppState;
use anyhow::{anyhow, Result};
use futures_util::TryStreamExt;
use kernel_core::models::{
    new_ulid, normalize_virtual_path, now_utc_rfc3339, AssetDescriptor, AssetRecord,
};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::url_parser::{parse_external_url, ExternalBackend};
use kernel_data::assertions::{run_assertion_suite, AssertionSuiteResult};
use kernel_data::{
    detect_analytical_format, execute_analytical_sql, materialize_sql_to_parquet,
    sanitize_sql_table_name, AnalyticalFormat, AnalyticalQueryResult, AnalyticalTableSource,
};
use kernel_store::Store;
use kernel_sync::crypto::{decrypt_segment, encrypt_segment, load_key};
use opendal::Operator;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

const DEFAULT_SQL_TIMEOUT_MS: u64 = 15_000;
const DEFAULT_MAX_CLOUD_FILES: usize = 16;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogTableInfo {
    pub table_name: String,
    pub title: String,
    pub format: AnalyticalFormat,
    pub source_kind: String, // tables_db | local_fs | managed_blob | data_plane_artifact | data_plane_fs | cloud_s3
    pub asset_id: Option<String>,
    pub asset_uri: Option<String>,
    pub source_url: String,
    pub sample_sql: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct UnifiedSqlRequest {
    pub sql: String,
    pub limit: Option<usize>,
    pub engine: Option<String>, // auto | datafusion | sqlite
    #[serde(default)]
    pub assets: Vec<String>,
    pub max_cloud_files: Option<usize>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct MaterializeRequest {
    pub sql: String,
    pub slug: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub virtual_path: Option<String>,
    pub recipe_uri: Option<String>,
    #[serde(default)]
    pub derived_from: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub assets: Vec<String>,
    #[serde(default)]
    pub assertions: Value,
    pub max_rows: Option<usize>,
    pub max_cloud_files: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MaterializeReport {
    pub ok: bool,
    pub asset_id: String,
    pub asset_uri: String,
    pub storage_location: String,
    pub row_count: usize,
    pub byte_size: i64,
    pub blake3_hash: String,
    pub columns: Vec<String>,
    pub verification_status: String,
    pub assertions: AssertionSuiteResult,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct RunAssertionsRequest {
    pub target_table: Option<String>,
    pub sql: Option<String>,
    pub asset_id: Option<String>,
    pub recipe_uri: Option<String>,
    #[serde(default)]
    pub assets: Vec<String>,
    #[serde(default)]
    pub assertions: Value,
    pub max_cloud_files: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunAssertionsReport {
    pub ok: bool,
    pub target_table: String,
    pub verification_status: String,
    pub assertions: AssertionSuiteResult,
}

#[doc(hidden)]
pub fn infer_asset_format(asset: &AssetRecord) -> Option<AnalyticalFormat> {
    if matches!(
        asset.kind.as_str(),
        "structured_dataset" | "crystallized_parquet" | "parquet_dataset"
    ) {
        return Some(AnalyticalFormat::Parquet);
    }
    if let Some(fmt) = detect_analytical_format(&asset.source_url, &asset.kind) {
        return Some(fmt);
    }
    if let Some(fmt) = detect_analytical_format(&asset.remote_prefix, &asset.kind) {
        return Some(fmt);
    }
    if let Some(exts) = asset
        .schema
        .get("extension_counts")
        .and_then(|v| v.as_object())
    {
        return if exts.contains_key("parquet") {
            Some(AnalyticalFormat::Parquet)
        } else if exts.contains_key("csv") {
            Some(AnalyticalFormat::Csv)
        } else if exts.contains_key("tsv") {
            Some(AnalyticalFormat::Tsv)
        } else if exts.contains_key("jsonl") || exts.contains_key("ndjson") {
            Some(AnalyticalFormat::Jsonl)
        } else {
            None
        };
    }
    None
}

#[doc(hidden)]
pub fn format_extension(fmt: &AnalyticalFormat) -> &'static str {
    match fmt {
        AnalyticalFormat::Parquet => "parquet",
        AnalyticalFormat::Csv => "csv",
        AnalyticalFormat::Tsv => "tsv",
        AnalyticalFormat::Jsonl => "jsonl",
        AnalyticalFormat::SqliteTable => "db",
    }
}

#[doc(hidden)]
pub fn unique_table_name(base: &str, used: &mut HashSet<String>) -> String {
    let clean = sanitize_sql_table_name(base);
    if used.insert(clean.clone()) {
        return clean;
    }
    let mut idx = 2usize;
    loop {
        let cand = format!("{}_{}", clean, idx);
        if used.insert(cand.clone()) {
            return cand;
        }
        idx += 1;
    }
}

#[doc(hidden)]
pub fn sql_mentions_identifier(sql_lower: &str, ident: &str) -> bool {
    let needle = ident.to_ascii_lowercase();
    let bytes = sql_lower.as_bytes();
    let nlen = needle.len();
    let mut start = 0usize;
    while let Some(pos) = sql_lower[start..].find(&needle) {
        let abs = start + pos;
        let left_ok = abs == 0
            || !(bytes[abs - 1].is_ascii_alphanumeric() || bytes[abs - 1] == b'_');
        let end = abs + nlen;
        let right_ok = end >= bytes.len()
            || !(bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_');
        if left_ok && right_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

fn list_analytical_catalog_with_assets(
    store: &Store,
) -> Result<Vec<(CatalogTableInfo, Option<AssetRecord>)>> {
    let mut out = Vec::new();
    let mut used: HashSet<String> = HashSet::new();

    for tbl in store.tables_db().list_tables()? {
        used.insert(tbl.name.clone());
        out.push((
            CatalogTableInfo {
                sample_sql: format!("SELECT * FROM {} LIMIT 50", tbl.name),
                table_name: tbl.name.clone(),
                title: tbl.name,
                format: AnalyticalFormat::SqliteTable,
                source_kind: "tables_db".into(),
                asset_id: None,
                asset_uri: None,
                source_url: String::new(),
            },
            None,
        ));
    }

    let live_cfg = store.live_config();
    let mut assets = store.list_all_active_assets()?;
    // Deterministic creation-order allocation so updating one dataset never steals another's SQL table name
    assets.sort_by(|a, b| a.created_at.cmp(&b.created_at).then_with(|| a.id.cmp(&b.id)));
    for asset in assets {
        let Some(fmt) = infer_asset_format(&asset) else {
            continue;
        };
        let source_kind = if asset.mount_name == "local_fs" {
            if !Path::new(&asset.remote_prefix).exists() {
                continue;
            }
            "local_fs"
        } else if asset.storage_mode == "managed"
            && !asset.local_blob_sha256.is_empty()
            && store.managed_blob_path(&asset.local_blob_sha256).exists()
        {
            "managed_blob"
        } else if kernel_core::models::is_structured_data_uri(&asset.uri)
            && !asset.remote_prefix.is_empty()
        {
            "data_plane_artifact"
        } else if (asset.source_url.starts_with("fs://")
            || asset.uri.starts_with("dataset://crystallized/"))
            && !asset.remote_prefix.is_empty()
        {
            "data_plane_fs"
        } else if let Ok(parsed) = parse_external_url(&asset.source_url) {
            let (eff_backend, _, _) = resolve_cloud_mount(&live_cfg, &parsed);
            match eff_backend {
                ExternalBackend::S3 => "cloud_s3",
                _ => continue,
            }
        } else {
            continue;
        };

        let base_label = asset
            .provenance
            .get("sql_table")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                if !asset.title.trim().is_empty() {
                    asset.title.as_str()
                } else {
                    asset.uri.as_str()
                }
            });
        let table_name = unique_table_name(base_label, &mut used);
        let info = CatalogTableInfo {
            sample_sql: format!("SELECT * FROM {} LIMIT 50", table_name),
            table_name,
            title: asset.title.clone(),
            format: fmt,
            source_kind: source_kind.into(),
            asset_id: Some(asset.id.clone()),
            asset_uri: Some(asset.uri.clone()),
            source_url: asset.source_url.clone(),
        };
        out.push((info, Some(asset)));
    }

    Ok(out)
}

/// Build the unified analytical SQL catalog across `tables.db`, registered local files/folders,
/// managed crystallized Parquet blobs, and registered cloud object-storage datasets.
pub fn list_analytical_catalog(store: &Store) -> Result<Vec<CatalogTableInfo>> {
    Ok(list_analytical_catalog_with_assets(store)?
        .into_iter()
        .map(|(info, _)| info)
        .collect())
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
    match (cached_path.exists(), fallback_bytes) {
        (false, Some(bytes)) => {
            let tmp = view_path.with_extension(format!("tmp-{}", new_ulid()));
            fs::write(&tmp, bytes)?;
            fs::rename(&tmp, view_path)?;
        }
        _ => {
            fs::hard_link(cached_path, view_path)?;
        }
    }
    Ok(())
}

fn stage_cached_file(cached_path: &Path, view_path: &Path) -> Result<()> {
    stage_cached_file_or_bytes(cached_path, None, view_path)
}

async fn hydrate_object_to_disk(
    store: &Store,
    cache: &HydratedCacheManager,
    op: &Operator,
    asset: &AssetRecord,
    bucket: &str,
    obj_key: &str,
    etag: &str,
    max_cache_bytes: u64,
) -> Result<(PathBuf, String, Vec<u8>)> {
    let cache_key = HydratedCacheManager::compute_cache_key(bucket, obj_key, etag);
    let (bytes, _) = cache
        .get_or_fetch(
            store,
            HydrateFetchMeta {
                asset_id: &asset.id,
                source_url: &asset.source_url,
                bucket,
                object_key: obj_key,
                etag,
            },
            max_cache_bytes,
            || async {
                op.read(obj_key)
                    .await
                    .map(|b| b.to_vec())
                    .map_err(Into::into)
            },
        )
        .await?;
    Ok((
        HydratedCacheManager::cache_path_for_key(store, &cache_key),
        cache_key,
        bytes,
    ))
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

async fn hydrate_cloud_asset_for_sql_checked(
    state: &AppState,
    asset: &AssetRecord,
    fmt: &AnalyticalFormat,
    explicit_subpath: Option<&str>,
    explicit_max_cloud_files: Option<usize>,
) -> Result<(PathBuf, bool)> {
    let cfg = state.store.live_config();
    let creds = state.store.live_credentials();
    let max_cache_bytes = cfg.data_plane.max_cache_bytes();
    let ext = format_extension(fmt);
    let views_root = state.store.hydrated_cache_dir().join("views");

    // Personal Data Plane managed Parquet (fs or cloud, plaintext or XChaCha20-Poly1305 encrypted)
    if (asset.source_url.starts_with("fs://")
        || asset.uri.starts_with("dataset://crystallized/"))
        && !asset.remote_prefix.is_empty()
    {
        let Some(dp) = resolve_ready_data_plane(&state.store) else {
            return Err(anyhow!("personal data plane is not configured for '{}'", asset.source_url));
        };
        let meta = dp.op.stat(&asset.remote_prefix).await?;
        let etag = meta.etag().unwrap_or(&asset.etag).to_string();
        let encrypted = asset
            .provenance
            .get("encrypted")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            || asset.remote_prefix.ends_with(".enc");
        let cache_key = HydratedCacheManager::compute_cache_key(&dp.bucket, &asset.remote_prefix, &etag);
        let fetched = state
            .hydrated_cache
            .get_or_fetch(
                &state.store,
                HydrateFetchMeta {
                    asset_id: &asset.id,
                    source_url: &asset.source_url,
                    bucket: &dp.bucket,
                    object_key: &asset.remote_prefix,
                    etag: &etag,
                },
                max_cache_bytes,
                || async {
                    let wire = dp.op.read(&asset.remote_prefix).await?.to_vec();
                    if encrypted {
                        let key = load_key(state.store.home(), &cfg.sync)?;
                        decrypt_segment(&key, &asset.remote_prefix, &wire)
                    } else {
                        Ok(wire)
                    }
                },
            )
            .await;
        let (plain_bytes, _) = fetched?;
        let blob_sha = state.store.write_managed_blob(&plain_bytes)?;
        let blob_path = state.store.managed_blob_path(&blob_sha);
        let staged = views_root.join(format!("{}.{}", cache_key, ext));
        stage_cached_file(&blob_path, &staged)?;
        return Ok((staged, false));
    }

    let parsed = parse_external_url(&asset.source_url)?;
    let op = match build_cloud_operator(&cfg, &creds, &parsed)? {
        CloudOperatorResult::Ready { op, .. } => op,
        CloudOperatorResult::CredentialsRequired { hint, .. } => return Err(anyhow!(hint)),
        CloudOperatorResult::NotCloud => {
            return Err(anyhow!("unsupported cloud URL for SQL: {}", asset.source_url))
        }
    };

    if !parsed.is_prefix || explicit_subpath.is_some() {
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
        let meta = op.stat(&obj_key).await?;
        let etag = meta.etag().unwrap_or(&asset.etag).to_string();
        let hydrated = hydrate_object_to_disk(
            &state.store,
            &state.hydrated_cache,
            &op,
            asset,
            &parsed.bucket,
            &obj_key,
            &etag,
            max_cache_bytes,
        )
        .await;
        let (cached, ck, bytes) = hydrated?;
        let staged = views_root.join(format!("{}.{}", ck, ext));
        stage_cached_file_or_bytes(&cached, Some(&bytes), &staged)?;
        return Ok((staged, false));
    }

    // Cloud prefix: probe up to cap + 1 matching objects so truncation is never silent.
    let cap = explicit_max_cloud_files
        .unwrap_or(DEFAULT_MAX_CLOUD_FILES)
        .clamp(1, 64);
    let lister_res = op
        .lister_with(&parsed.path)
        .recursive(true)
        .limit(((cap + 1) * 4).min(260))
        .await;
    let mut lister = lister_res?;
    let mut matched: Vec<(String, String)> = Vec::new();
    let suffix = format!(".{}", ext);
    while let Some(entry) = lister.try_next().await? {
        if entry.metadata().is_dir() {
            continue;
        }
        let p = entry.path().to_string();
        if p.to_ascii_lowercase().ends_with(&suffix) {
            matched.push((p, entry.metadata().etag().unwrap_or_default().to_string()));
            if matched.len() > cap {
                break;
            }
        }
    }
    if matched.is_empty() {
        return Err(anyhow!(
            "no .{} objects found under cloud prefix '{}'",
            ext,
            asset.source_url
        ));
    }
    let mut input_truncated = false;
    if matched.len() > cap {
        if explicit_max_cloud_files.is_none() {
            return Err(anyhow!(
                "cloud prefix '{}' contains more than {} .{} objects (default cap); narrow the prefix via asset#subpath or pass explicit max_cloud_files (1..=64) to sample",
                asset.source_url,
                cap,
                ext
            ));
        }
        matched.truncate(cap);
        input_truncated = true;
    }

    let mut view_hasher = blake3::Hasher::new();
    view_hasher.update(asset.id.as_bytes());
    let mut hydrated_files = Vec::with_capacity(matched.len());
    for (obj_key, etag) in &matched {
        let hydrated = hydrate_object_to_disk(
            &state.store,
            &state.hydrated_cache,
            &op,
            asset,
            &parsed.bucket,
            obj_key,
            etag,
            max_cache_bytes,
        )
        .await;
        let (cached, ck, bytes) = hydrated?;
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

    let view_dir = views_root.join(&view_hasher.finalize().to_hex()[..24]);
    fs::create_dir_all(&view_dir)?;
    for (idx, (cached, _, bytes)) in hydrated_files.iter().enumerate() {
        let dst = view_dir.join(format!("part_{:04}.{}", idx, ext));
        stage_cached_file_or_bytes(cached, Some(bytes), &dst)?;
    }
    Ok((view_dir, input_truncated))
}

pub(crate) fn collect_catalog_sql_tables(store: &Store) -> HashSet<String> {
    list_analytical_catalog_with_assets(store)
        .unwrap_or_default()
        .into_iter()
        .map(|(entry, _)| entry.table_name)
        .collect()
}

pub(crate) fn catalog_table_name_for_asset(store: &Store, asset_id: &str) -> Option<String> {
    list_analytical_catalog_with_assets(store)
        .unwrap_or_default()
        .into_iter()
        .find_map(|(entry, _)| (entry.asset_id.as_deref() == Some(asset_id)).then_some(entry.table_name))
}

pub(crate) async fn resolve_sources_for_sql_pub(
    state: &AppState,
    sql: &str,
) -> Result<Vec<AnalyticalTableSource>> {
    resolve_complete_sources_for_sql(state, sql, &[], None).await
}

async fn resolve_complete_sources_for_sql(
    state: &AppState,
    sql: &str,
    explicit_assets: &[String],
    explicit_max_cloud_files: Option<usize>,
) -> Result<Vec<AnalyticalTableSource>> {
    let (sources, any_input_truncated) =
        resolve_sources_for_sql(state, sql, explicit_assets, explicit_max_cloud_files).await?;
    if any_input_truncated {
        return Err(anyhow!(
            "cannot materialize from truncated or heterogeneous cloud prefix input; narrow the prefix via asset#subpath or query a complete dataset"
        ));
    }
    Ok(sources)
}

async fn resolve_sources_for_sql(
    state: &AppState,
    sql: &str,
    explicit_assets: &[String],
    explicit_max_cloud_files: Option<usize>,
) -> Result<(Vec<AnalyticalTableSource>, bool)> {
    let catalog = list_analytical_catalog_with_assets(&state.store)?;
    let sql_lower = sql.to_ascii_lowercase();
    let mut sources = Vec::new();
    let mut any_input_truncated = false;
    let mut explicit_subpaths: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    let mut explicit_refs: HashSet<String> = HashSet::new();
    for raw in explicit_assets {
        if let Some((base, sub)) = raw.split_once('#') {
            explicit_refs.insert(base.to_string());
            explicit_subpaths.insert(base.to_string(), sub.to_string());
        } else {
            explicit_refs.insert(raw.clone());
        }
    }

    for (entry, asset_opt) in catalog {
        let Some(asset) = asset_opt else {
            continue;
        };
        let aid = &asset.id;
        let uri_match = entry
            .asset_uri
            .as_deref()
            .map(|u| explicit_refs.contains(u))
            .unwrap_or(false);
        let explicitly_requested = explicit_refs.contains(aid) || uri_match;
        let sub_opt = explicit_subpaths
            .get(aid)
            .or_else(|| {
                entry
                    .asset_uri
                    .as_deref()
                    .and_then(|u| explicit_subpaths.get(u))
            })
            .map(|s| s.as_str());

        if entry.source_kind == "local_fs" {
            sources.push(AnalyticalTableSource {
                table_name: entry.table_name.clone(),
                asset_id: Some(asset.id.clone()),
                asset_uri: Some(asset.uri.clone()),
                title: entry.title.clone(),
                format: entry.format.clone(),
                location: asset.remote_prefix.clone(),
                source_kind: "local_fs".into(),
            });
        } else if entry.source_kind == "managed_blob" {
            let blob = state.store.managed_blob_path(&asset.local_blob_sha256);
            let ext = format_extension(&entry.format);
            let staged = state
                .store
                .hydrated_cache_dir()
                .join("views")
                .join(format!("blob_{}.{}", &asset.local_blob_sha256[..16], ext));
            stage_cached_file(&blob, &staged)?;
            sources.push(AnalyticalTableSource {
                table_name: entry.table_name.clone(),
                asset_id: Some(asset.id.clone()),
                asset_uri: Some(asset.uri.clone()),
                title: entry.title.clone(),
                format: entry.format.clone(),
                location: staged.to_string_lossy().to_string(),
                source_kind: "managed_blob".into(),
            });
        } else if explicitly_requested || sql_mentions_identifier(&sql_lower, &entry.table_name) {
            let local_path = if kernel_core::models::is_structured_data_uri(&asset.uri) {
                crate::data_handlers::materialize_data_artifact_version(state, &asset, None).await?
            } else {
                let (p, trunc) = hydrate_cloud_asset_for_sql_checked(
                    state,
                    &asset,
                    &entry.format,
                    sub_opt,
                    explicit_max_cloud_files,
                )
                .await?;
                if trunc {
                    any_input_truncated = true;
                }
                p
            };
            sources.push(AnalyticalTableSource {
                table_name: entry.table_name.clone(),
                asset_id: Some(asset.id.clone()),
                asset_uri: Some(asset.uri.clone()),
                title: entry.title.clone(),
                format: entry.format.clone(),
                location: local_path.to_string_lossy().to_string(),
                source_kind: "cloud_cached".into(),
            });
        }

        // Expose up to the 10 most recent historical versions (`<sql_table>_v1`..`_v10`) on demand
        let hist_versions = (asset.kind == "structured_dataset")
            .then(|| asset.provenance.get("versions").and_then(|v| v.as_array()))
            .flatten();
        if let Some(vers) = hist_versions {
            let skip_n = vers.len().saturating_sub(10);
            for ver_tag in vers
                .iter()
                .skip(skip_n)
                .filter_map(|v| v.get("version").and_then(|x| x.as_str()))
            {
                let ver_tbl = format!("{}_{}", entry.table_name, ver_tag);
                if sql_mentions_identifier(&sql_lower, &ver_tbl) {
                    let ver_path = crate::data_handlers::materialize_data_artifact_version(
                        state,
                        &asset,
                        Some(ver_tag),
                    )
                    .await?;
                    sources.push(AnalyticalTableSource {
                        table_name: ver_tbl,
                        asset_id: Some(asset.id.clone()),
                        asset_uri: Some(format!("{}@{}", asset.uri, ver_tag)),
                        title: format!("{} ({})", entry.title, ver_tag),
                        format: AnalyticalFormat::Parquet,
                        location: ver_path.to_string_lossy().to_string(),
                        source_kind: "managed_version".into(),
                    });
                }
            }
        }
    }

    Ok((sources, any_input_truncated))
}

/// Run a strictly read-only SQL query via embedded Apache DataFusion across `tables.db`,
/// local registered Parquet/CSV/TSV/JSONL assets, and L3-cached cloud object-storage datasets.
pub async fn run_unified_sql(
    state: &AppState,
    req: &UnifiedSqlRequest,
) -> Result<AnalyticalQueryResult> {
    let limit = req.limit.unwrap_or(200);
    let (sources, any_input_truncated) =
        resolve_sources_for_sql(state, &req.sql, &req.assets, req.max_cloud_files).await?;
    let mut res = execute_analytical_sql(
        state.store.tables_db(),
        &sources,
        &req.sql,
        limit,
        DEFAULT_SQL_TIMEOUT_MS,
    )
    .await?;
    if any_input_truncated {
        res.truncated = true;
    }
    Ok(res)
}

fn verification_status_from_assertions(suite: &AssertionSuiteResult) -> &'static str {
    if suite.failed_count > 0 {
        "failed"
    } else if suite.total > 0 {
        "verified"
    } else {
        "draft"
    }
}

fn record_assertion_failure_alert(
    state: &AppState,
    actor: ActorRef,
    scope_id: &str,
    entity_ref: &str,
    title: &str,
    suite: &AssertionSuiteResult,
) {
    let failed_details: Vec<String> = suite
        .checks
        .iter()
        .filter(|c| !c.passed)
        .map(|c| format!("[{}] {}", c.rule_type, c.detail))
        .collect();
    let op = OpPayload::TimelineAppend {
        id: format!("evt_{}", new_ulid()),
        timestamp: now_utc_rfc3339(),
        workstream_id: None,
        todo_id: None,
        kind: "assertion_failed".into(),
        summary: format!(
            "Data assertion failed on '{}': {}/{} check(s) failed",
            title, suite.failed_count, suite.total
        ),
        details: failed_details.join("\n"),
        files: Vec::new(),
        commit_sha: String::new(),
        metadata: json!({
            "entity_ref": entity_ref,
            "failed_count": suite.failed_count,
            "total": suite.total,
        }),
    };
    let _ = state.store.commit_ops(actor, Some(scope_id), vec![op]);
    state.emit("assertion_failed", entity_ref, None, None);
}

/// Materialize a read-only analytical SQL query into an immutable ZSTD Parquet artifact,
/// run deterministic CPU assertions to gate `draft -> verified` promotion, upload to the
/// OpenDAL Data Plane (`crystallized/<slug>/v<N>-<blake3_16>.parquet`) when enabled
/// (or local managed blob otherwise), and register the crystallized Asset + lineage.
pub async fn materialize_and_verify(
    state: &AppState,
    actor: ActorRef,
    scope_id: &str,
    req: &MaterializeRequest,
) -> Result<MaterializeReport> {
    let max_rows = req.max_rows.unwrap_or(100_000);
    let mut sources =
        resolve_complete_sources_for_sql(state, &req.sql, &req.assets, req.max_cloud_files).await?;
    let mat = materialize_sql_to_parquet(
        state.store.tables_db(),
        &sources,
        &req.sql,
        max_rows,
        DEFAULT_SQL_TIMEOUT_MS,
    )
    .await?;

    let raw_slug = req
        .slug
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or(req.title.as_deref().filter(|s| !s.trim().is_empty()))
        .unwrap_or("crystallized_dataset");
    let slug = sanitize_sql_table_name(raw_slug);
    let short_hash = &mat.blake3_hash[..16];

    // Stage materialized Parquet locally to run CPU assertions against `crystallized_output`
    let staged_dir = state.store.hydrated_cache_dir().join("materialized");
    fs::create_dir_all(&staged_dir)?;
    let staged_pq = staged_dir.join(format!("{}-{}.parquet", slug, short_hash));
    fs::write(&staged_pq, &mat.parquet_bytes)?;

    sources.retain(|s| s.table_name != "crystallized_output");
    sources.push(AnalyticalTableSource {
        table_name: "crystallized_output".into(),
        asset_id: None,
        asset_uri: None,
        title: slug.clone(),
        format: AnalyticalFormat::Parquet,
        location: staged_pq.to_string_lossy().to_string(),
        source_kind: "local_fs".into(),
    });
    let assertions_res = run_assertion_suite(
        state.store.tables_db(),
        &sources,
        "crystallized_output",
        &req.assertions,
        DEFAULT_SQL_TIMEOUT_MS,
    )
    .await;
    let assertions = assertions_res?;
    let ver_status = verification_status_from_assertions(&assertions).to_string();

    let uri = format!("dataset://crystallized/{}", slug);
    let existing = state.store.get_asset(&uri)?;
    let asset_id = existing
        .as_ref()
        .map(|a| a.id.clone())
        .unwrap_or_else(|| format!("ast_{}", new_ulid()));
    let next_ver_num = existing
        .as_ref()
        .and_then(|a| a.current_version.strip_prefix('v'))
        .and_then(|s| s.parse::<u32>().ok())
        .map(|n| n + 1)
        .unwrap_or(1);
    let current_version = format!("v{}", next_ver_num);
    let byte_size = mat.parquet_bytes.len() as i64;

    // Always retain a local managed blob (for offline queries and `--rekey` migration)
    // and upload to Personal Data Plane (honoring `data_plane.encrypt_tables`) when configured.
    let local_blob_sha256 = state.store.write_managed_blob(&mat.parquet_bytes)?;
    let live_cfg = state.store.live_config();
    let want_encrypt = live_cfg.data_plane.encrypt_tables;
    let (source_url, mount_name, remote_prefix, storage_location) =
        if let Some(dp) = resolve_ready_data_plane(&state.store) {
            let remote_key = format!(
                "{}crystallized/{}/{}-{}.parquet{}",
                dp.key_prefix,
                slug,
                current_version,
                short_hash,
                if want_encrypt { ".enc" } else { "" }
            );
            let wire_bytes = if want_encrypt {
                let key = load_key(state.store.home(), &live_cfg.sync)?;
                encrypt_segment(&key, &remote_key, &mat.parquet_bytes)?
            } else {
                mat.parquet_bytes.clone()
            };
            let wire_sz = wire_bytes.len() as i64;
            dp.op.write(&remote_key, wire_bytes).await?;
            let rec = state.store.record_data_plane_upload(
                &dp.upload_marker("crystallized", &format!("{}:{}", uri, remote_key)),
                &remote_key,
                "crystallized_parquet",
                &mat.blake3_hash,
                wire_sz,
                want_encrypt,
            );
            rec?;
            let src_url = if dp.bucket.is_empty() {
                format!("fs://{}/{}", dp.root, remote_key)
            } else {
                format!("{}://{}/{}", dp.provider, dp.bucket, remote_key)
            };
            (src_url.clone(), dp.mount_name, remote_key, src_url)
        } else {
            let loc = state
                .store
                .managed_blob_path(&local_blob_sha256)
                .to_string_lossy()
                .to_string();
            (String::new(), "managed_local".into(), String::new(), loc)
        };

    let title = req
        .title
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&slug)
        .to_string();
    let vpath = req
        .virtual_path
        .as_deref()
        .map(normalize_virtual_path)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Crystallized/Parquet".into());
    let mut tags = req.tags.clone();
    if !tags.iter().any(|t| t == "crystallized") {
        tags.push("crystallized".into());
    }
    let sql_table = catalog_table_name_for_asset(&state.store, &asset_id).unwrap_or_else(|| {
        let mut used = collect_catalog_sql_tables(&state.store);
        unique_table_name(&title, &mut used)
    });
    let now = now_utc_rfc3339();
    let op = OpPayload::AssetUpsert {
        id: asset_id.clone(),
        uri: uri.clone(),
        title: title.clone(),
        description: req
            .description
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                format!(
                    "Crystallized ZSTD Parquet dataset '{}' ({} rows, {})",
                    title, mat.row_count, current_version
                )
            }),
        kind: "parquet_dataset".into(),
        storage_mode: "managed".into(),
        source_url,
        mount_name,
        remote_prefix,
        local_blob_sha256,
        mime_type: "application/vnd.apache.parquet".into(),
        byte_size,
        object_count: 1,
        etag: short_hash.to_string(),
        schema: mat.schema_json,
        descriptor: AssetDescriptor {
            granularity: "collection".into(),
            catalog_status: "described".into(),
            when_to_use: format!("Query crystallized '{}' directly via DataFusion SQL", title),
            not_for: String::new(),
            aliases: vec![slug.clone(), sql_table.clone()],
            entities: Vec::new(),
            access_recipe: format!("SELECT * FROM {} LIMIT 50", sql_table),
            coverage: format!("{} rows ({})", mat.row_count, current_version),
            virtual_path: vpath,
        },
        current_version,
        tags,
        derived_from: req.derived_from.clone(),
        provenance: json!({
            "sql": req.sql,
            "sql_table": sql_table,
            "blake3_hash": mat.blake3_hash,
            "row_count": mat.row_count,
            "encrypted": want_encrypt,
            "assertions": assertions,
            "recipe_uri": req.recipe_uri,
        }),
        verification_status: ver_status.clone(),
        timestamp: now.clone(),
    };
    let mut ops = vec![op];

    // If linked to an existing recipe URI, record last_run_status & verification gate outcome
    if let Some(ref r_uri) = req.recipe_uri {
        let recipes = state.store.list_recipes(500)?;
        if let Some(rcp) = recipes.into_iter().find(|r| r.uri == *r_uri) {
            ops.push(OpPayload::RecipeUpsert {
                id: rcp.id,
                uri: rcp.uri,
                title: rcp.title,
                description: rcp.description,
                tier: rcp.tier,
                version: rcp.version,
                body: rcp.body,
                input_assets: rcp.input_assets,
                output_asset: uri.clone(),
                assertions: if req.assertions.is_null() {
                    rcp.assertions
                } else {
                    req.assertions.clone()
                },
                provenance: json!({
                    "last_run_at": now,
                    "last_run_status": ver_status,
                    "assertions": assertions,
                }),
                verification_status: ver_status.clone(),
                timestamp: now,
            });
        }
    }

    let commit_res = state.store.commit_ops(actor.clone(), Some(scope_id), ops);
    commit_res?;
    state.emit("asset_materialized", &asset_id, None, None);

    if ver_status == "failed" {
        record_assertion_failure_alert(state, actor, scope_id, &asset_id, &title, &assertions);
    }

    Ok(MaterializeReport {
        ok: ver_status != "failed",
        asset_id,
        asset_uri: uri,
        storage_location,
        row_count: mat.row_count,
        byte_size,
        blake3_hash: mat.blake3_hash,
        columns: mat.columns,
        verification_status: ver_status,
        assertions,
    })
}

/// Run deterministic CPU assertions on any table or SQL output and update asset/recipe status.
pub async fn run_recipe_assertions(
    state: &AppState,
    actor: ActorRef,
    scope_id: &str,
    req: &RunAssertionsRequest,
) -> Result<RunAssertionsReport> {
    let mut target = req
        .target_table
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("")
        .to_string();

    let mut sources = if let Some(ref sql) = req.sql.as_deref().filter(|s| !s.trim().is_empty()) {
        let mut base =
            resolve_complete_sources_for_sql(state, sql, &req.assets, req.max_cloud_files).await?;
        let mat_res = materialize_sql_to_parquet(
            state.store.tables_db(),
            &base,
            sql,
            100_000,
            DEFAULT_SQL_TIMEOUT_MS,
        )
        .await;
        let mat = mat_res?;
        let staged_dir = state.store.hydrated_cache_dir().join("materialized");
        fs::create_dir_all(&staged_dir)?;
        let staged_pq = staged_dir.join(format!("assert-{}.parquet", &mat.blake3_hash[..16]));
        fs::write(&staged_pq, &mat.parquet_bytes)?;
        target = "crystallized_output".into();
        base.retain(|s| s.table_name != "crystallized_output");
        base.push(AnalyticalTableSource {
            table_name: target.clone(),
            asset_id: None,
            asset_uri: None,
            title: target.clone(),
            format: AnalyticalFormat::Parquet,
            location: staged_pq.to_string_lossy().to_string(),
            source_kind: "local_fs".into(),
        });
        base
    } else {
        if target.is_empty() {
            return Err(anyhow!(
                "either target_table or sql is required for run_assertions"
            ));
        }
        resolve_complete_sources_for_sql(
            state,
            &format!("SELECT * FROM {}", target),
            &req.assets,
            req.max_cloud_files,
        )
        .await?
    };

    // Ensure target table is visible even if referenced only inside sql_scalar_assert rules
    if let Some(arr) = req.assertions.as_array() {
        for r in arr {
            if let Some(rule_sql) = r.get("sql").and_then(|v| v.as_str()) {
                let extra = resolve_complete_sources_for_sql(
                    state,
                    rule_sql,
                    &req.assets,
                    req.max_cloud_files,
                )
                .await?;
                for s in extra {
                    if !sources.iter().any(|x| x.table_name == s.table_name) {
                        sources.push(s);
                    }
                }
            }
        }
    }

    let assertions_res = run_assertion_suite(
        state.store.tables_db(),
        &sources,
        &target,
        &req.assertions,
        DEFAULT_SQL_TIMEOUT_MS,
    )
    .await;
    let assertions = assertions_res?;
    let ver_status = verification_status_from_assertions(&assertions).to_string();

    if let Some(ref aid) = req.asset_id {
        if let Some(ast) = state.store.get_asset(aid)? {
            let mut prov = ast.provenance.as_object().cloned().unwrap_or_default();
            prov.insert("assertions".into(), json!(assertions));
            let op = OpPayload::AssetUpsert {
                id: ast.id.clone(),
                uri: ast.uri,
                title: ast.title.clone(),
                description: ast.description,
                kind: ast.kind,
                storage_mode: ast.storage_mode,
                source_url: ast.source_url,
                mount_name: ast.mount_name,
                remote_prefix: ast.remote_prefix,
                local_blob_sha256: ast.local_blob_sha256,
                mime_type: ast.mime_type,
                byte_size: ast.byte_size,
                object_count: ast.object_count,
                etag: ast.etag,
                schema: ast.schema,
                descriptor: ast.descriptor,
                current_version: ast.current_version,
                tags: ast.tags,
                derived_from: ast.derived_from,
                provenance: Value::Object(prov),
                verification_status: ver_status.clone(),
                timestamp: now_utc_rfc3339(),
            };
            let res = state.store.commit_ops(actor.clone(), Some(scope_id), vec![op]);
            res?;
            if ver_status == "failed" {
                record_assertion_failure_alert(
                    state,
                    actor.clone(),
                    scope_id,
                    &ast.id,
                    &ast.title,
                    &assertions,
                );
            }
        }
    } else if ver_status == "failed" {
        let entity_ref = req.recipe_uri.as_deref().unwrap_or(&target);
        record_assertion_failure_alert(state, actor, scope_id, entity_ref, &target, &assertions);
    }

    Ok(RunAssertionsReport {
        ok: ver_status != "failed",
        target_table: target,
        verification_status: ver_status,
        assertions,
    })
}
