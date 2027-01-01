//! HTTP-free candidate preparation & conflict-precondition validation for `put_dataset` /
//! `put_dataset_batch` (`Wave 2D`).

use super::error::{DatasetConflict, DatasetConflictCode, DatasetError};
use super::guard::{guard_fields_mut, guard_json_value};
use super::ledger::{
    merge_rows_by_pk_with_decimals, parse_rows_for_ledger_with_decimals, DEFAULT_INGEST_MAX_ROWS,
    DEFAULT_INGEST_TIMEOUT_MS,
};
use super::ports::DatasetRuntimePort;
use super::summary::unique_table_name;
use super::uri::{json_str_vec, parse_data_uri, ParsedDataUri};
use base64::Engine;
use kernel_core::config::Config;
use kernel_core::models::{new_ulid, AssetRecord, Workstream};
use kernel_data::{
    extract_parquet_decimal_types, ingest_jsonl_bytes_preserving_decimals,
    ingest_tabular_bytes_to_parquet, materialize_sql_to_parquet, merge_preserved_decimal_types,
    parquet_satisfies_pk,
};
use kernel_store::dataset::{check_asset_precondition, DatasetView, WritePrecondition};
use kernel_store::{
    extract_asset_conflict_branches, extract_head_publication_id_for_asset,
    next_version_label_from_asset, resolve_requested_conflict_ack_tokens, Store,
};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::fs;
use std::path::Path;

#[derive(Debug, Default, Clone)]
pub struct PutDatasetItem {
    pub target: Option<String>,
    pub path: Option<String>,
    pub content: Option<String>,
    pub content_base64: Option<String>,
    pub sql: Option<String>,
    pub format: Option<String>,
    pub pk: Vec<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub note: Option<String>,
    pub derived_from: Option<Vec<String>>,
    pub workstream: Option<String>,
    pub encrypt: bool,
    pub scope: Option<String>,
    pub role: Option<String>,
    pub expected_revision: Option<String>,
    pub expected_version: Option<String>,
    pub resolve_conflicts: Vec<String>,
}

pub(crate) struct PreparePutContext<'a> {
    pub live_cfg: &'a Config,
    pub explicit_outer_ws: Option<&'a str>,
    pub default_bound_slug: Option<&'a str>,
    pub default_scope: Option<&'a str>,
}

pub(crate) struct PreparedDataPut {
    pub parsed: ParsedDataUri,
    pub owner_ws: Option<Workstream>,
    pub existing: Option<AssetRecord>,
    pub id: String,
    pub sql_table: String,
    pub title: String,
    pub description: String,
    pub note: String,
    pub target_scope: String,
    pub next_derived: Vec<String>,
    pub eff_pk_cols: Vec<String>,
    pub eff_role: Option<String>,
    pub added_cols: Vec<String>,
    pub plain_bytes: Vec<u8>,
    pub blake3_hash: String,
    pub kind: &'static str,
    pub mime_type: &'static str,
    pub ext: &'static str,
    pub row_count: usize,
    pub col_names: Vec<String>,
    pub schema_json: Value,
    pub changed: bool,
    pub version: String,
    pub publication_id: String,
    pub parent_publication_id: Option<String>,
    pub resolved_publication_ids: Vec<String>,
    pub want_encrypt: bool,
    pub source_path: Option<String>,
}

struct MaterializedPutPayload {
    plain_bytes: Vec<u8>,
    blake3_hash: String,
    kind: &'static str,
    mime_type: &'static str,
    ext: &'static str,
    row_count: usize,
    col_names: Vec<String>,
    schema_json: Value,
    added_cols: Vec<String>,
}

struct PutMetadata {
    id: String,
    title: String,
    description: String,
    note: String,
    target_scope: String,
    next_derived: Vec<String>,
    eff_role: Option<String>,
    eff_pk_cols: Vec<String>,
}

pub fn validate_resolve_conflicts_request(
    store: &Store,
    uri: &str,
    existing: &AssetRecord,
    expected_revision: Option<&str>,
    requested: &[String],
) -> Result<Vec<String>, DatasetError> {
    let precond = WritePrecondition::from_optional_revision(expected_revision);
    if precond.require_match_revision().is_none() {
        return Err(DatasetError::BadRequest(
            "`--resolve-conflicts` requires `--expected-revision` (or `If-Match`) matching the conflict state you inspected".into(),
        ));
    }
    if let Err(mm) = check_asset_precondition(&precond, Some(existing)) {
        let code = DatasetConflictCode::for_asset(Some(existing));
        return Err(DatasetError::conflict(DatasetConflict::from_store(
            store,
            uri,
            Some(existing),
            code,
            format!(
                "conflict state changed on '{}': expected revision '{}', current is '{}'",
                uri, mm.expected, mm.actual
            ),
            Some(mm.expected),
            Some(mm.actual),
        )));
    }
    resolve_requested_conflict_ack_tokens(uri, &existing.provenance, requested)
        .map_err(DatasetError::bad_request)
}

fn read_input_payload(req: &PutDatasetItem) -> Result<Vec<u8>, DatasetError> {
    if let Some(p) = req.path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        return fs::read(p)
            .map_err(|e| DatasetError::BadRequest(format!("failed to read '{}': {}", p, e)));
    }
    if let Some(b64) = req
        .content_base64
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| DatasetError::BadRequest(format!("invalid base64 payload: {}", e)));
    }
    if let Some(txt) = req.content.as_ref() {
        return Ok(txt.as_bytes().to_vec());
    }
    Err(DatasetError::BadRequest(
        "chaosfold data put requires `--file <path|->`, inline content, or `--sql <SELECT ...>`"
            .into(),
    ))
}

fn parse_data_role(raw: Option<&str>) -> Result<Option<String>, DatasetError> {
    let Some(r) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    match r.to_ascii_lowercase().as_str() {
        "intermediate" | "raw" => Ok(Some("intermediate".to_string())),
        "deliverable" => Ok(Some("deliverable".to_string())),
        "state" => Ok(Some("state".to_string())),
        _ => Err(DatasetError::BadRequest(format!(
            "invalid --role '{}' (expected 'intermediate', 'raw', 'deliverable', or 'state')",
            r
        ))),
    }
}

fn is_structured_json_doc_mode(req: &PutDatasetItem, raw_bytes: &[u8]) -> bool {
    let fmt = req
        .format
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    if matches!(fmt.as_str(), "json-doc" | "json_doc" | "json-object") {
        return true;
    }
    if !fmt.is_empty() {
        return false;
    }
    let is_json_ext = req
        .path
        .as_deref()
        .is_some_and(|p| p.trim().to_ascii_lowercase().ends_with(".json"));
    is_json_ext && serde_json::from_slice::<Map<String, Value>>(raw_bytes).is_ok()
}

fn ensure_compatible_data_kind(
    existing: Option<&AssetRecord>,
    target_kind: &str,
) -> Result<(), DatasetError> {
    if let Some(prev) = existing {
        if prev.kind != target_kind {
            return Err(DatasetError::BadRequest(format!(
                "cannot change dataset '{}' kind from '{}' to '{}'; use a distinct URI",
                prev.uri, prev.kind, target_kind
            )));
        }
    }
    Ok(())
}

async fn materialize_pk_ledger_payload(
    runtime: &dyn DatasetRuntimePort,
    item: &PutDatasetItem,
    existing: Option<&AssetRecord>,
) -> Result<MaterializedPutPayload, DatasetError> {
    let raw_bytes = read_input_payload(item)?;
    let fmt_hint = item.format.as_deref().or_else(|| {
        item.path
            .as_deref()
            .and_then(|p| Path::new(p).extension().and_then(|e| e.to_str()))
    });
    let (inc_rows, inc_decimals) = parse_rows_for_ledger_with_decimals(&raw_bytes, fmt_hint)
        .await
        .map_err(DatasetError::bad_request)?;
    let (prev_rows, prev_decimals) = if let Some(prev_ast) = existing {
        ensure_compatible_data_kind(Some(prev_ast), "structured_dataset")?;
        let prev_bytes = runtime.read_publication_bytes(prev_ast, None).await?;
        let decimals =
            extract_parquet_decimal_types(&prev_bytes).map_err(DatasetError::internal)?;
        match kernel_data::decode_scalar_parquet_rows(&prev_bytes, DEFAULT_INGEST_MAX_ROWS)
            .map_err(DatasetError::internal)?
        {
            Ok((_, rows)) => (rows, decimals),
            Err(nested_msg) => return Err(DatasetError::BadRequest(nested_msg)),
        }
    } else {
        (Vec::new(), std::collections::BTreeMap::new())
    };
    let merged_decimals = merge_preserved_decimal_types(&prev_decimals, &inc_decimals);
    let (merged_jsonl, added_cols) =
        merge_rows_by_pk_with_decimals(prev_rows, inc_rows, &item.pk, &merged_decimals)
            .map_err(DatasetError::bad_request)?;
    let mat = ingest_jsonl_bytes_preserving_decimals(
        &merged_jsonl,
        &merged_decimals,
        DEFAULT_INGEST_MAX_ROWS,
        DEFAULT_INGEST_TIMEOUT_MS,
    )
    .await
    .map_err(DatasetError::bad_request)?;
    Ok(MaterializedPutPayload {
        plain_bytes: mat.parquet_bytes,
        blake3_hash: mat.blake3_hash,
        kind: "structured_dataset",
        mime_type: "application/vnd.apache.parquet",
        ext: "parquet",
        row_count: mat.row_count,
        col_names: mat.columns,
        schema_json: mat.schema_json,
        added_cols,
    })
}

async fn materialize_sql_payload(
    runtime: &dyn DatasetRuntimePort,
    sql_query: &str,
    scope_override: Option<&kernel_core::scope::ScopeFilter>,
) -> Result<MaterializedPutPayload, DatasetError> {
    let sources = runtime
        .resolve_complete_sql_sources_scoped(sql_query, &[], None, scope_override)
        .await?;
    let mat = materialize_sql_to_parquet(
        &sources,
        sql_query,
        DEFAULT_INGEST_MAX_ROWS,
        DEFAULT_INGEST_TIMEOUT_MS,
    )
    .await
    .map_err(DatasetError::bad_request)?;
    Ok(MaterializedPutPayload {
        plain_bytes: mat.parquet_bytes,
        blake3_hash: mat.blake3_hash,
        kind: "structured_dataset",
        mime_type: "application/vnd.apache.parquet",
        ext: "parquet",
        row_count: mat.row_count,
        col_names: mat.columns,
        schema_json: mat.schema_json,
        added_cols: Vec::new(),
    })
}

async fn materialize_raw_payload(
    store: &Store,
    item: &PutDatasetItem,
) -> Result<MaterializedPutPayload, DatasetError> {
    let raw_bytes = read_input_payload(item)?;
    if is_structured_json_doc_mode(item, &raw_bytes) {
        let parsed_obj: Map<String, Value> = serde_json::from_slice(&raw_bytes)
            .map_err(|e| DatasetError::BadRequest(format!("invalid JSON object: {}", e)))?;
        let top_keys: Vec<String> = parsed_obj.keys().cloned().collect();
        let mut json_val = Value::Object(parsed_obj);
        guard_json_value(store, &mut json_val)?;
        let canonical = serde_json::to_vec_pretty(&json_val).expect("serialize json");
        let hash = blake3::hash(&canonical).to_hex().to_string();
        let sch = json!({ "format": "json_doc", "top_keys": top_keys });
        return Ok(MaterializedPutPayload {
            plain_bytes: canonical,
            blake3_hash: hash,
            kind: "structured_json",
            mime_type: "application/json",
            ext: "json",
            row_count: 1,
            col_names: top_keys,
            schema_json: sch,
            added_cols: Vec::new(),
        });
    }
    let fmt_hint = item.format.as_deref().or_else(|| {
        item.path
            .as_deref()
            .and_then(|p| Path::new(p).extension().and_then(|e| e.to_str()))
    });
    let mat = ingest_tabular_bytes_to_parquet(
        &raw_bytes,
        fmt_hint,
        DEFAULT_INGEST_MAX_ROWS,
        DEFAULT_INGEST_TIMEOUT_MS,
    )
    .await
    .map_err(DatasetError::bad_request)?;
    Ok(MaterializedPutPayload {
        plain_bytes: mat.parquet_bytes,
        blake3_hash: mat.blake3_hash,
        kind: "structured_dataset",
        mime_type: "application/vnd.apache.parquet",
        ext: "parquet",
        row_count: mat.row_count,
        col_names: mat.columns,
        schema_json: mat.schema_json,
        added_cols: Vec::new(),
    })
}

fn resolve_put_target_context(
    store: &Store,
    item: &PutDatasetItem,
    explicit_outer_ws: Option<&str>,
    default_bound_slug: Option<&str>,
) -> Result<(ParsedDataUri, Option<Workstream>, Option<AssetRecord>), DatasetError> {
    let Some(raw_target) = item.target.as_deref() else {
        return Err(DatasetError::BadRequest(
            "target (@ws/<name> or data://...) is required".into(),
        ));
    };
    let explicit_ws = item
        .workstream
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| explicit_outer_ws.map(str::trim).filter(|s| !s.is_empty()));
    let item_bound_ws = match explicit_ws {
        Some(w) => match store
            .get_workstream_by_id_or_slug(w)
            .map_err(|e| DatasetError::Internal(e.to_string()))?
        {
            Some(ws) => Some(ws),
            None => return Err(DatasetError::BadRequest(format!("workstream '{}' not found", w))),
        },
        None => None,
    };
    let eff_bound_slug = item_bound_ws
        .as_ref()
        .map(|w| w.slug.as_str())
        .or(default_bound_slug);
    let parsed = parse_data_uri(raw_target, eff_bound_slug).map_err(DatasetError::bad_request)?;
    let owner_ws = if parsed.namespace == "ws" {
        store
            .get_workstream_by_id_or_slug(&parsed.owner_slug)
            .map_err(|e| DatasetError::Internal(e.to_string()))?
    } else {
        None
    };
    let existing = store
        .get_asset_by_uri(&parsed.base_uri)
        .map_err(|e| DatasetError::Internal(e.to_string()))?;
    Ok((parsed, owner_ws, existing))
}

fn compute_put_version_and_encryption(
    live_cfg: &Config,
    item: &PutDatasetItem,
    existing: Option<&AssetRecord>,
    blake3_hash: &str,
    resolving_conflicts: bool,
) -> Result<(bool, String, String, Option<String>, bool), DatasetError> {
    let existing_view = existing.map(DatasetView::from_asset);
    let prev_head = existing_view.as_ref().and_then(DatasetView::head);
    let prev_hash = prev_head
        .as_ref()
        .and_then(|h| h.content_hash())
        .map(|h| h.as_str().to_string())
        .unwrap_or_default();
    let changed = existing.is_none() || prev_hash != blake3_hash || resolving_conflicts;
    let version =
        next_version_label_from_asset(existing, changed).map_err(DatasetError::bad_request)?;
    let prev_head_pub_id = existing.and_then(extract_head_publication_id_for_asset);
    let (publication_id, parent_publication_id) = if changed || prev_head_pub_id.is_none() {
        (
            format!("pub_{}", new_ulid().to_ascii_lowercase()),
            prev_head_pub_id,
        )
    } else {
        (prev_head_pub_id.unwrap_or_default(), None)
    };
    let existing_cur_ver_enc = existing_view
        .as_ref()
        .and_then(|v| {
            v.resolve_tag(Some(publication_id.as_str()))
                .ok()
                .or_else(|| v.resolve_tag(Some(version.as_str())).ok())
        })
        .is_some_and(|p| p.encrypted());
    let want_encrypt =
        item.encrypt || live_cfg.data_plane.encrypt_tables || (!changed && existing_cur_ver_enc);
    Ok((changed, version, publication_id, parent_publication_id, want_encrypt))
}

fn resolve_put_metadata(
    store: &Store,
    item: &PutDatasetItem,
    parsed: &ParsedDataUri,
    owner_ws: Option<&Workstream>,
    existing: Option<&AssetRecord>,
    explicit_role: Option<String>,
    default_scope: Option<&str>,
) -> Result<PutMetadata, DatasetError> {
    let id = existing
        .map(|a| a.id.clone())
        .unwrap_or_else(|| format!("ast_{}", new_ulid()));
    let mut title = item
        .title
        .as_ref()
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .or_else(|| existing.map(|a| a.title.clone()))
        .unwrap_or_else(|| parsed.name.clone());
    let mut description = item
        .description
        .as_ref()
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .or_else(|| existing.map(|a| a.description.clone()))
        .unwrap_or_default();
    let mut note = item.note.clone().unwrap_or_default();
    guard_fields_mut(store, &mut [&mut title, &mut description, &mut note])?;

    let req_scope = item.scope.as_deref().or(default_scope);
    let target_scope = req_scope
        .map(str::trim)
        .filter(|s| !s.is_empty() && !kernel_core::scope::is_scope_filter_keyword(s))
        .map(ToString::to_string)
        .or_else(|| owner_ws.map(|w| w.scope_id.clone()))
        .or_else(|| existing.map(|a| a.scope_id.clone()))
        .unwrap_or_else(|| kernel_core::branding::DEFAULT_SCOPE_ID.to_string());
    let next_derived: Vec<String> = match item.derived_from {
        Some(ref list) => list.clone(),
        None => existing.map(|a| a.derived_from.clone()).unwrap_or_default(),
    };
    let eff_role = explicit_role.or_else(|| {
        existing
            .and_then(|a| a.provenance.get("role").and_then(Value::as_str))
            .map(ToString::to_string)
    });
    let eff_pk_cols: Vec<String> = if !item.pk.is_empty() {
        item.pk.clone()
    } else {
        existing
            .map(|a| json_str_vec(&a.provenance, "pk_columns"))
            .unwrap_or_default()
    };
    Ok(PutMetadata {
        id,
        title,
        description,
        note,
        target_scope,
        next_derived,
        eff_role,
        eff_pk_cols,
    })
}

fn check_expected_version_and_revision(
    store: &Store,
    item: &PutDatasetItem,
    uri: &str,
    existing: Option<&AssetRecord>,
) -> Result<(), DatasetError> {
    if let Some(exp_ver) = item.expected_version.as_deref().map(str::trim) {
        let cur_ver = existing.map(|a| a.current_version.as_str()).unwrap_or("");
        if exp_ver != cur_ver {
            return Err(DatasetError::conflict(DatasetConflict::from_store(
                store,
                uri,
                existing,
                DatasetConflictCode::RevisionConflict,
                format!("version conflict on '{}': expected '{}', current is '{}'", uri, exp_ver, cur_ver),
                None,
                None,
            )));
        }
    }
    let precond = WritePrecondition::from_optional_revision(item.expected_revision.as_deref());
    if let Err(mm) = check_asset_precondition(&precond, existing) {
        return Err(DatasetError::conflict(DatasetConflict::from_store(
            store,
            uri,
            existing,
            DatasetConflictCode::for_asset(existing),
            format!(
                "revision conflict on '{}': expected '{}', current is '{}'",
                uri, mm.expected, mm.actual
            ),
            Some(mm.expected),
            Some(mm.actual),
        )));
    }
    Ok(())
}

fn validate_data_put_preconditions(
    store: &Store,
    item: &PutDatasetItem,
    parsed: &ParsedDataUri,
    existing: Option<&AssetRecord>,
) -> Result<Vec<String>, DatasetError> {
    if parsed.namespace == "crystallized" {
        return Err(DatasetError::BadRequest(format!(
            "dataset '{}' is managed by `query materialize` (or `data resolve` for conflicts); use `data://ws/...` or `data://shared/...` for `data put`",
            parsed.base_uri
        )));
    }
    check_expected_version_and_revision(store, item, &parsed.base_uri, existing)?;
    let conflicts = existing
        .map(|a| extract_asset_conflict_branches(&a.provenance))
        .unwrap_or_default();
    if !conflicts.is_empty() && item.resolve_conflicts.is_empty() {
        return Err(DatasetError::conflict(DatasetConflict::from_store(
            store,
            &parsed.base_uri,
            existing,
            DatasetConflictCode::DatasetConflict,
            format!(
                "dataset '{}' has {} unresolved conflict branch(es); inspect branches and resolve with `--expected-revision` + `--resolve-conflicts` (or `chaosfold data resolve`)",
                parsed.base_uri,
                conflicts.len()
            ),
            None,
            None,
        )));
    }
    if !item.resolve_conflicts.is_empty() {
        let Some(ast) = existing else {
            return Err(DatasetError::BadRequest(format!(
                "dataset '{}' does not exist and has no conflict branches to resolve",
                parsed.base_uri
            )));
        };
        return validate_resolve_conflicts_request(
            store,
            &parsed.base_uri,
            ast,
            item.expected_revision.as_deref(),
            &item.resolve_conflicts,
        );
    }
    Ok(Vec::new())
}

async fn materialize_put_payload(
    store: &Store,
    runtime: &dyn DatasetRuntimePort,
    item: &PutDatasetItem,
    existing: Option<&AssetRecord>,
    sql_scope_override: Option<&kernel_core::scope::ScopeFilter>,
) -> Result<MaterializedPutPayload, DatasetError> {
    if !item.pk.is_empty() {
        materialize_pk_ledger_payload(runtime, item, existing).await
    } else if let Some(sql_query) = item.sql.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        materialize_sql_payload(runtime, sql_query, sql_scope_override).await
    } else {
        materialize_raw_payload(store, item).await
    }
}

fn resolve_item_sql_scope_override(
    store: &Store,
    ctx: &PreparePutContext<'_>,
    item: &PutDatasetItem,
    has_scoped_owner: bool,
    target_scope: &str,
) -> Option<kernel_core::scope::ScopeFilter> {
    let req_scope = item
        .scope
        .as_deref()
        .or(ctx.default_scope)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(req_sc) = req_scope {
        let base = if kernel_core::scope::is_scope_filter_keyword(req_sc) {
            target_scope
        } else {
            req_sc
        };
        let filter = kernel_core::scope::build_scope_filter(
            &store.resolve_canonical_scope(base),
            ctx.live_cfg.scope_mode,
            Some(req_sc),
        );
        return Some(store.resolve_scope_filter(filter));
    }
    if has_scoped_owner {
        let filter = kernel_core::scope::build_scope_filter(
            &store.resolve_canonical_scope(target_scope),
            ctx.live_cfg.scope_mode,
            None,
        );
        return Some(store.resolve_scope_filter(filter));
    }
    None
}

fn resolve_effective_pk_columns(
    explicit_pk: &[String],
    inherited_pk: Vec<String>,
    payload: &MaterializedPutPayload,
) -> Vec<String> {
    if !explicit_pk.is_empty() {
        return inherited_pk;
    }
    if payload.kind == "structured_dataset"
        && !inherited_pk.is_empty()
        && parquet_satisfies_pk(
            &payload.plain_bytes,
            &inherited_pk,
            DEFAULT_INGEST_MAX_ROWS,
        )
        .unwrap_or(false)
    {
        return inherited_pk;
    }
    Vec::new()
}

struct FinalizePreparedPutArgs {
    parsed: ParsedDataUri,
    owner_ws: Option<Workstream>,
    existing: Option<AssetRecord>,
    meta: PutMetadata,
    payload: MaterializedPutPayload,
    resolved_publication_ids: Vec<String>,
}

fn finalize_prepared_data_put(
    runtime: &dyn DatasetRuntimePort,
    ctx: &PreparePutContext<'_>,
    item: &PutDatasetItem,
    used_sql_tables: &mut HashSet<String>,
    args: FinalizePreparedPutArgs,
) -> Result<PreparedDataPut, DatasetError> {
    let FinalizePreparedPutArgs {
        parsed,
        owner_ws,
        existing,
        meta,
        payload,
        resolved_publication_ids,
    } = args;
    ensure_compatible_data_kind(existing.as_ref(), payload.kind)?;
    let eff_pk_cols = resolve_effective_pk_columns(&item.pk, meta.eff_pk_cols, &payload);
    let sql_table = if payload.kind == "structured_dataset" {
        existing
            .as_ref()
            .and_then(|a| runtime.catalog_table_name_for_asset(&a.id))
            .unwrap_or_else(|| unique_table_name(&parsed.default_sql_table, used_sql_tables))
    } else {
        parsed.default_sql_table.clone()
    };
    let (changed, version, publication_id, parent_publication_id, want_encrypt) =
        compute_put_version_and_encryption(
            ctx.live_cfg,
            item,
            existing.as_ref(),
            &payload.blake3_hash,
            !resolved_publication_ids.is_empty(),
        )?;
    Ok(PreparedDataPut {
        parsed,
        owner_ws,
        existing,
        id: meta.id,
        sql_table,
        title: meta.title,
        description: meta.description,
        note: meta.note,
        target_scope: meta.target_scope,
        next_derived: meta.next_derived,
        eff_pk_cols,
        eff_role: meta.eff_role,
        added_cols: payload.added_cols,
        plain_bytes: payload.plain_bytes,
        blake3_hash: payload.blake3_hash,
        kind: payload.kind,
        mime_type: payload.mime_type,
        ext: payload.ext,
        row_count: payload.row_count,
        col_names: payload.col_names,
        schema_json: payload.schema_json,
        changed,
        version,
        publication_id,
        parent_publication_id,
        resolved_publication_ids,
        want_encrypt,
        source_path: item.path.clone(),
    })
}

fn ensure_put_within_caller_scope(
    store: &Store,
    runtime: &dyn DatasetRuntimePort,
    uri: &str,
    target_scope: &str,
    owner_ws: Option<&Workstream>,
    existing: Option<&AssetRecord>,
) -> Result<(), DatasetError> {
    let Some(cap) = runtime.caller_read_cap() else {
        return Ok(());
    };
    let canon_target = store
        .try_resolve_canonical_scope(target_scope)
        .map_err(DatasetError::internal)?;
    if !cap.matches(&canon_target) {
        return Err(DatasetError::Forbidden(format!(
            "cannot write dataset '{}' into scope '{}' outside caller scope",
            uri, canon_target
        )));
    }
    if let Some(ws) = owner_ws {
        let canon_ws = store
            .try_resolve_canonical_scope(&ws.scope_id)
            .map_err(DatasetError::internal)?;
        if !cap.matches(&canon_ws) {
            return Err(DatasetError::Forbidden(format!(
                "cannot attach dataset '{}' to workstream '{}' in scope '{}' outside caller scope",
                uri, ws.slug, canon_ws
            )));
        }
    }
    if let Some(ex) = existing {
        let canon_ex = store
            .try_resolve_canonical_scope(&ex.scope_id)
            .map_err(DatasetError::internal)?;
        if !cap.matches(&canon_ex) {
            return Err(DatasetError::Forbidden(format!(
                "cannot overwrite dataset '{}' owned by scope '{}' outside caller scope",
                uri, canon_ex
            )));
        }
    }
    Ok(())
}

pub(crate) async fn prepare_data_put_candidate(
    store: &Store,
    runtime: &dyn DatasetRuntimePort,
    ctx: &PreparePutContext<'_>,
    item: &PutDatasetItem,
    used_sql_tables: &mut HashSet<String>,
) -> Result<PreparedDataPut, DatasetError> {
    let explicit_role = parse_data_role(item.role.as_deref())?;
    let (parsed, owner_ws, existing) = resolve_put_target_context(
        store,
        item,
        ctx.explicit_outer_ws,
        ctx.default_bound_slug,
    )?;
    let meta = resolve_put_metadata(
        store,
        item,
        &parsed,
        owner_ws.as_ref(),
        existing.as_ref(),
        explicit_role,
        ctx.default_scope,
    )?;
    ensure_put_within_caller_scope(
        store,
        runtime,
        &parsed.base_uri,
        &meta.target_scope,
        owner_ws.as_ref(),
        existing.as_ref(),
    )?;
    let resolved_publication_ids =
        validate_data_put_preconditions(store, item, &parsed, existing.as_ref())?;
    let has_scoped_owner = owner_ws.is_some()
        || existing
            .as_ref()
            .is_some_and(|a| a.scope_id != kernel_core::branding::DEFAULT_SCOPE_ID);
    let item_sql_scope = resolve_item_sql_scope_override(
        store,
        ctx,
        item,
        has_scoped_owner,
        &meta.target_scope,
    );
    let payload = materialize_put_payload(
        store,
        runtime,
        item,
        existing.as_ref(),
        item_sql_scope.as_ref(),
    )
    .await?;
    finalize_prepared_data_put(
        runtime,
        ctx,
        item,
        used_sql_tables,
        FinalizePreparedPutArgs {
            parsed,
            owner_ws,
            existing,
            meta,
            payload,
            resolved_publication_ids,
        },
    )
}
