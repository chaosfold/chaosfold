use super::CatalogTableInfo;
use crate::external_assets::resolve_cloud_mount;
use anyhow::Result;
use kernel_core::config::Config;
use kernel_core::models::AssetRecord;
use kernel_core::url_parser::{parse_external_url, ExternalBackend};
use kernel_data::{detect_analytical_format, AnalyticalFormat};
use kernel_store::Store;
use std::collections::HashSet;
use std::path::Path;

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
    }
}

#[doc(hidden)]
pub use kernel_app::dataset::unique_table_name;

#[doc(hidden)]
pub fn sql_mentions_identifier(sql_lower: &str, ident: &str) -> bool {
    let needle = ident.to_ascii_lowercase();
    let bytes = sql_lower.as_bytes();
    let nlen = needle.len();
    let mut start = 0usize;
    while let Some(pos) = sql_lower[start..].find(&needle) {
        let abs = start + pos;
        let left_ok =
            abs == 0 || !(bytes[abs - 1].is_ascii_alphanumeric() || bytes[abs - 1] == b'_');
        let end = abs + nlen;
        let right_ok =
            end >= bytes.len() || !(bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_');
        if left_ok && right_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

fn classify_asset_source_kind(
    store: &Store,
    live_cfg: &Config,
    asset: &AssetRecord,
) -> Option<&'static str> {
    if asset.mount_name == "local_fs" {
        return Path::new(&asset.remote_prefix).exists().then_some("local_fs");
    }
    if asset.storage_mode == "managed"
        && !asset.local_blob_sha256.is_empty()
        && store.managed_blob_path(&asset.local_blob_sha256).exists()
    {
        return Some("managed_blob");
    }
    if kernel_core::models::is_structured_data_uri(&asset.uri) && !asset.remote_prefix.is_empty() {
        return Some("data_plane_artifact");
    }
    if (asset.source_url.starts_with("fs://")
        || asset.uri.starts_with("dataset://crystallized/"))
        && !asset.remote_prefix.is_empty()
    {
        return Some("data_plane_fs");
    }
    if let Ok(parsed) = parse_external_url(&asset.source_url) {
        let (eff_backend, _, _) = resolve_cloud_mount(live_cfg, &parsed);
        if matches!(eff_backend, ExternalBackend::S3) {
            return Some("cloud_s3");
        }
    }
    None
}

fn asset_sql_base_label(asset: &AssetRecord) -> &str {
    asset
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
        })
}

/// Single semantic authority allocating deterministic primary SQL table ownership across all
/// active analytical assets independent of local blob hydration (`P1-08`, `P1-C`).
fn allocate_authoritative_primary_sql_tables(
    store: &Store,
) -> Result<Vec<(String, AssetRecord, AnalyticalFormat)>> {
    let mut used: HashSet<String> = HashSet::new();
    let mut assets = store.list_all_active_assets()?;
    // Deterministic creation-order allocation so updating one dataset never steals another's SQL table name
    assets.sort_by(|a, b| a.created_at.cmp(&b.created_at).then_with(|| a.id.cmp(&b.id)));
    let mut allocated = Vec::new();
    for asset in assets {
        let Some(fmt) = infer_asset_format(&asset) else {
            continue;
        };
        let table_name = unique_table_name(asset_sql_base_label(&asset), &mut used);
        allocated.push((table_name, asset, fmt));
    }
    Ok(allocated)
}

pub(super) fn list_analytical_catalog_with_assets(
    store: &Store,
) -> Result<Vec<(CatalogTableInfo, Option<AssetRecord>)>> {
    let live_cfg = store.live_config();
    let mut out = Vec::new();
    for (table_name, asset, fmt) in allocate_authoritative_primary_sql_tables(store)? {
        let Some(source_kind) = classify_asset_source_kind(store, &live_cfg, &asset) else {
            continue;
        };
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

/// Build the unified analytical SQL catalog across managed Parquet datasets, registered local
/// files/folders, managed crystallized Parquet blobs, and registered cloud datasets.
pub fn list_analytical_catalog(store: &Store) -> Result<Vec<CatalogTableInfo>> {
    Ok(list_analytical_catalog_with_assets(store)?
        .into_iter()
        .map(|(info, _)| info)
        .collect())
}

pub(crate) fn collect_authoritative_primary_sql_tables(store: &Store) -> Result<HashSet<String>> {
    Ok(allocate_authoritative_primary_sql_tables(store)?
        .into_iter()
        .map(|(table_name, _, _)| table_name)
        .collect())
}

pub(crate) fn collect_catalog_sql_tables(store: &Store) -> HashSet<String> {
    collect_authoritative_primary_sql_tables(store).unwrap_or_default()
}

pub(crate) fn catalog_table_name_for_asset(store: &Store, asset_id: &str) -> Option<String> {
    allocate_authoritative_primary_sql_tables(store)
        .unwrap_or_default()
        .into_iter()
        .find_map(|(table_name, asset, _)| (asset.id == asset_id).then_some(table_name))
}
