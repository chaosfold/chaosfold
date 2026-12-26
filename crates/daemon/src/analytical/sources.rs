use super::catalog::{
    collect_authoritative_primary_sql_tables, format_extension,
    list_analytical_catalog_with_assets, sql_mentions_identifier,
};
use super::hydrate::{hydrate_cloud_asset_for_sql_checked, stage_cached_file};
use super::{CatalogTableInfo, UnifiedSqlRequest, DEFAULT_SQL_TIMEOUT_MS};
use crate::state::AppState;
use anyhow::{anyhow, Result};
use kernel_core::models::AssetRecord;
use kernel_data::{
    execute_analytical_sql, AnalyticalFormat, AnalyticalQueryResult, AnalyticalTableSource,
};
use kernel_store::dataset::{DatasetView, Selector};
use std::collections::{HashMap, HashSet};

struct ExplicitAssetSelection {
    refs: HashSet<String>,
    subpaths: HashMap<String, String>,
    max_cloud_files: Option<usize>,
}

fn parse_explicit_asset_selection(
    explicit_assets: &[String],
    max_cloud_files: Option<usize>,
) -> ExplicitAssetSelection {
    let mut subpaths = HashMap::new();
    let mut refs = HashSet::new();
    for raw in explicit_assets {
        if let Some((base, sub)) = raw.split_once('#') {
            refs.insert(base.to_string());
            subpaths.insert(base.to_string(), sub.to_string());
        } else {
            refs.insert(raw.clone());
        }
    }
    ExplicitAssetSelection {
        refs,
        subpaths,
        max_cloud_files,
    }
}

fn build_table_source(
    entry: &CatalogTableInfo,
    asset: &AssetRecord,
    location: String,
    source_kind: &str,
    narrowed_subpath: bool,
) -> AnalyticalTableSource {
    let (publication_id, content_hash) =
        if matches!(asset.kind.as_str(), "structured_dataset" | "parquet_dataset") {
            let view = DatasetView::from_asset(asset);
            let head = view.head();
            (
                head.map(|h| h.publication_id().as_str().to_string()),
                head.and_then(|h| h.content_hash().map(|c| c.as_str().to_string())),
            )
        } else {
            (None, None)
        };
    AnalyticalTableSource {
        table_name: entry.table_name.clone(),
        asset_id: Some(asset.id.clone()),
        asset_uri: Some(asset.uri.clone()),
        title: entry.title.clone(),
        format: entry.format.clone(),
        location,
        source_kind: source_kind.into(),
        publication_id,
        content_hash,
        narrowed_subpath,
    }
}

async fn resolve_primary_entry_source(
    state: &AppState,
    entry: &CatalogTableInfo,
    asset: &AssetRecord,
    sql_lower: &str,
    sel: &ExplicitAssetSelection,
) -> Result<(Option<AnalyticalTableSource>, bool)> {
    if entry.source_kind == "local_fs" {
        let src = build_table_source(entry, asset, asset.remote_prefix.clone(), "local_fs", false);
        return Ok((Some(src), false));
    }

    if entry.source_kind == "managed_blob" {
        let blob = state.store.managed_blob_path(&asset.local_blob_sha256);
        let ext = format_extension(&entry.format);
        let staged = state
            .store
            .hydrated_cache_dir()
            .join("views")
            .join(format!("blob_{}.{}", &asset.local_blob_sha256[..16], ext));
        stage_cached_file(&blob, &staged)?;
        let src = build_table_source(
            entry,
            asset,
            staged.to_string_lossy().to_string(),
            "managed_blob",
            false,
        );
        return Ok((Some(src), false));
    }

    let aid = &asset.id;
    let uri_match = entry
        .asset_uri
        .as_deref()
        .map(|u| sel.refs.contains(u))
        .unwrap_or(false);
    let explicitly_requested = sel.refs.contains(aid) || uri_match;
    if !explicitly_requested && !sql_mentions_identifier(sql_lower, &entry.table_name) {
        return Ok((None, false));
    }

    let sub_opt = sel
        .subpaths
        .get(aid)
        .or_else(|| entry.asset_uri.as_deref().and_then(|u| sel.subpaths.get(u)))
        .map(|s| s.as_str());
    let is_structured = kernel_core::models::is_structured_data_uri(&asset.uri);
    let (local_path, truncated) = if is_structured {
        (
            crate::data_handlers::materialize_data_artifact_version(state, asset, None).await?,
            false,
        )
    } else {
        hydrate_cloud_asset_for_sql_checked(
            state,
            asset,
            &entry.format,
            sub_opt,
            sel.max_cloud_files,
        )
        .await?
    };
    let src = build_table_source(
        entry,
        asset,
        local_path.to_string_lossy().to_string(),
        "cloud_cached",
        !is_structured && sub_opt.is_some(),
    );
    Ok((Some(src), truncated))
}

async fn append_historical_version_sources(
    state: &AppState,
    entry: &CatalogTableInfo,
    asset: &AssetRecord,
    sql_lower: &str,
    reserved_names: &HashSet<String>,
    sources: &mut Vec<AnalyticalTableSource>,
) -> Result<()> {
    if !matches!(asset.kind.as_str(), "structured_dataset" | "parquet_dataset") {
        return Ok(());
    }
    let view = DatasetView::from_asset(asset);
    let pubs = view.all_publications();
    if pubs.is_empty() {
        return Ok(());
    }
    let skip_n = pubs.len().saturating_sub(10);
    let mut emitted_names = HashSet::new();
    for pub_ref in pubs.iter().skip(skip_n) {
        let Some(ver_label) = pub_ref.version() else {
            continue;
        };
        let ver_tag = ver_label.as_str();
        let ver_tbl = format!("{}_{}", entry.table_name, ver_tag);
        let ver_tbl_lower = ver_tbl.to_ascii_lowercase();
        if reserved_names.contains(&ver_tbl_lower) || !emitted_names.insert(ver_tbl_lower) {
            continue;
        }
        // Single semantic authority: resolve `@ver_tag` with Head-preferred precedence and
        // require typed `ResolvedParquet` so JSON publications can never reach DataFusion SQL.
        let Ok(resolved) = view.resolve(&Selector::Version(ver_label.clone())) else {
            continue;
        };
        let Some(pq) = resolved.as_parquet() else {
            continue;
        };
        if sql_mentions_identifier(sql_lower, &ver_tbl) {
            let selector = pq.publication().publication_id().as_str();
            let ver_path =
                crate::data_handlers::materialize_data_artifact_version(state, asset, Some(selector))
                    .await?;
            sources.push(AnalyticalTableSource {
                table_name: ver_tbl,
                asset_id: Some(asset.id.clone()),
                asset_uri: Some(format!("{}@{}", asset.uri, ver_tag)),
                title: format!("{} ({})", entry.title, ver_tag),
                format: AnalyticalFormat::Parquet,
                location: ver_path.to_string_lossy().to_string(),
                source_kind: "managed_version".into(),
                publication_id: Some(pq.publication().publication_id().as_str().to_string()),
                content_hash: pq
                    .publication()
                    .content_hash()
                    .map(|c| c.as_str().to_string()),
                narrowed_subpath: false,
            });
        }
    }
    Ok(())
}

pub(super) async fn resolve_sources_for_sql(
    state: &AppState,
    sql: &str,
    explicit_assets: &[String],
    explicit_max_cloud_files: Option<usize>,
) -> Result<(Vec<AnalyticalTableSource>, bool)> {
    let catalog = list_analytical_catalog_with_assets(&state.store)?;
    let reserved_names: HashSet<String> = collect_authoritative_primary_sql_tables(&state.store)?
        .into_iter()
        .map(|name| name.to_ascii_lowercase())
        .collect();
    let sql_lower = sql.to_ascii_lowercase();
    let sel = parse_explicit_asset_selection(explicit_assets, explicit_max_cloud_files);
    let mut sources = Vec::new();
    let mut any_input_truncated = false;

    for (entry, asset_opt) in catalog {
        let Some(asset) = asset_opt else {
            continue;
        };
        let (source_opt, trunc) =
            resolve_primary_entry_source(state, &entry, &asset, &sql_lower, &sel).await?;
        if trunc {
            any_input_truncated = true;
        }
        if let Some(src) = source_opt {
            sources.push(src);
        }
        append_historical_version_sources(
            state,
            &entry,
            &asset,
            &sql_lower,
            &reserved_names,
            &mut sources,
        )
        .await?;
    }

    Ok((sources, any_input_truncated))
}

pub(crate) async fn resolve_complete_sources_for_sql(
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

/// Run a strictly read-only SQL query via embedded Apache DataFusion across managed Parquet
/// datasets, local registered Parquet/CSV/TSV/JSONL assets, and L3-cached cloud datasets.
pub async fn run_unified_sql(
    state: &AppState,
    req: &UnifiedSqlRequest,
) -> Result<AnalyticalQueryResult> {
    if let Some(engine) = req.engine.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if !engine.eq_ignore_ascii_case("datafusion") {
            return Err(anyhow!(
                "unsupported SQL engine '{}'; only 'datafusion' is supported",
                engine
            ));
        }
    }
    let limit = req.limit.unwrap_or(200);
    let (sources, any_input_truncated) =
        resolve_sources_for_sql(state, &req.sql, &req.assets, req.max_cloud_files).await?;
    let mut res = execute_analytical_sql(&sources, &req.sql, limit, DEFAULT_SQL_TIMEOUT_MS).await?;
    if any_input_truncated {
        res.truncated = true;
    }
    Ok(res)
}
