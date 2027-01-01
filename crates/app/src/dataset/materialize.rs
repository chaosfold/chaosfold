//! HTTP-free `materialize_query` crystallized-dataset application use case (`Wave 2D`).

use super::error::{DatasetConflict, DatasetConflictCode, DatasetError};
use super::ports::{CrystallizedUploadOutcome, DatasetRuntimePort};
use super::summary::unique_table_name;
use super::verify::{verification_status_from_assertions, AssertionFailureAlert, DEFAULT_SQL_TIMEOUT_MS};
use crate::common::{CallerReadCap, ControlPlaneError};
use crate::recipe::{build_linked_recipe_materialize_fragment, snapshot_linked_recipe_pre_eval};
use kernel_core::models::{
    new_ulid, normalize_virtual_path, now_utc_rfc3339, AssetDescriptor, AssetRecord, RecipeRecord,
};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_data::assertions::{run_assertion_suite, AssertionSuiteResult};
use kernel_data::{
    materialize_sql_to_parquet, sanitize_sql_table_name, AnalyticalFormat, AnalyticalTableSource,
    MaterializedParquetOutput,
};
use kernel_store::dataset::{
    build_dataset_upsert_op, check_asset_precondition, BlobHash, CrystallizedPublishMeta,
    DatasetCommand, DatasetKind, NewDatasetPublication, PublicationId, VersionLabel,
    WritePrecondition,
};
use kernel_store::{
    extract_asset_conflict_branches, extract_head_publication_id_for_asset,
    next_version_label_from_asset, resolve_requested_conflict_ack_tokens, RevisionCheck,
    RevisionTarget, Store,
};
use serde_json::{json, Value};

#[derive(Debug, Clone)]
pub struct MaterializeQueryInput {
    pub sql: String,
    pub slug: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub virtual_path: Option<String>,
    pub recipe_uri: Option<String>,
    pub derived_from: Vec<String>,
    pub tags: Vec<String>,
    pub assets: Vec<String>,
    pub assertions: Value,
    pub max_rows: Option<usize>,
    pub max_cloud_files: Option<usize>,
    pub precondition: WritePrecondition,
    pub resolve_conflicts: Vec<String>,
}

#[derive(Debug)]
pub struct MaterializeQueryOutcome {
    pub ok: bool,
    pub asset_id: String,
    pub asset_uri: String,
    pub version: String,
    pub revision: String,
    pub publication_id: String,
    pub storage_location: String,
    pub row_count: usize,
    pub byte_size: i64,
    pub blake3_hash: String,
    pub columns: Vec<String>,
    pub verification_status: String,
    pub assertions: AssertionSuiteResult,
    pub failure_alert: Option<AssertionFailureAlert>,
}

struct CrystallizedTargetState {
    existing: Option<AssetRecord>,
    linked_recipe: Option<RecipeRecord>,
    asset_id: String,
    next_version: String,
    expected_revision: String,
    parent_publication_id: Option<String>,
    resolved_publication_ids: Vec<String>,
}

struct CrystallizedBuildCtx<'a> {
    existing: Option<&'a AssetRecord>,
    asset_id: &'a str,
    uri: &'a str,
    slug: &'a str,
    title: &'a str,
    current_version: &'a str,
    publication_id: &'a str,
    parent_publication_id: Option<&'a str>,
    resolved_publication_ids: &'a [String],
    local_blob_sha256: String,
    storage: CrystallizedUploadOutcome,
    sql_table: String,
    ver_status: &'a str,
    assertions: &'a AssertionSuiteResult,
    now: &'a str,
    read_cap: &'a CallerReadCap,
}

fn validate_crystallized_conflicts(
    store: &Store,
    uri: &str,
    existing: Option<&AssetRecord>,
    req: &MaterializeQueryInput,
) -> Result<Vec<String>, DatasetError> {
    if let Err(mm) = check_asset_precondition(&req.precondition, existing) {
        return Err(DatasetError::conflict(DatasetConflict::from_store(
            store,
            uri,
            existing,
            DatasetConflictCode::for_asset(existing),
            format!(
                "revision conflict on '{}': expected '{}', actual '{}'",
                uri, mm.expected, mm.actual
            ),
            Some(mm.expected),
            Some(mm.actual),
        )));
    }
    let conflicts = existing
        .map(|a| extract_asset_conflict_branches(&a.provenance))
        .unwrap_or_default();
    let has_conflicts = !conflicts.is_empty();
    if has_conflicts && req.resolve_conflicts.is_empty() {
        return Err(DatasetError::conflict(DatasetConflict::from_store(
            store,
            uri,
            existing,
            DatasetConflictCode::DatasetConflict,
            format!(
                "dataset '{}' has {} unresolved conflict branch(es); inspect branches and resolve with `--expected-revision` + `--resolve-conflicts` (or `chaosfold data resolve`)",
                uri,
                conflicts.len()
            ),
            None,
            None,
        )));
    }
    if req.resolve_conflicts.is_empty() {
        return Ok(Vec::new());
    }
    if !has_conflicts {
        return Err(DatasetError::BadRequest(format!(
            "dataset '{}' has no unresolved conflict branches to resolve",
            uri
        )));
    }
    if req.precondition.require_match_revision().is_none() {
        return Err(DatasetError::BadRequest(format!(
            "`resolve_conflicts` requires `expected_revision` on '{}'",
            uri
        )));
    }
    resolve_requested_conflict_ack_tokens(
        uri,
        &existing.expect("existing asset with conflicts").provenance,
        &req.resolve_conflicts,
    )
    .map_err(DatasetError::bad_request)
}

fn map_scope_cap_err(err: ControlPlaneError) -> DatasetError {
    match err {
        ControlPlaneError::Forbidden(msg) => DatasetError::Forbidden(msg),
        ControlPlaneError::BadRequest(msg) => DatasetError::BadRequest(msg),
        other => DatasetError::Internal(other.to_string()),
    }
}

fn prepare_crystallized_target(
    store: &Store,
    uri: &str,
    scope_id: &str,
    read_cap: &CallerReadCap,
    req: &MaterializeQueryInput,
) -> Result<CrystallizedTargetState, DatasetError> {
    read_cap
        .ensure_entity_in_scope(store, "dataset", uri, scope_id)
        .map_err(map_scope_cap_err)?;
    let linked_recipe = snapshot_linked_recipe_pre_eval(store, req.recipe_uri.as_deref())
        .map_err(map_scope_cap_err)?;
    if let Some(ref rcp) = linked_recipe {
        read_cap
            .ensure_entity_in_scope(store, "recipe", &rcp.uri, &rcp.scope_id)
            .map_err(map_scope_cap_err)?;
    }
    let existing = store.get_asset_by_uri(uri).map_err(DatasetError::internal)?;
    if let Some(ex) = existing.as_ref() {
        read_cap
            .ensure_entity_in_scope(store, "dataset", &ex.uri, &ex.scope_id)
            .map_err(map_scope_cap_err)?;
        let existing_scope = store.resolve_canonical_scope(&ex.scope_id);
        let canonical_target = store.resolve_canonical_scope(scope_id);
        if existing_scope != canonical_target {
            return Err(DatasetError::ConflictMessage(format!(
                "dataset '{}' already belongs to scope '{}' (current scope '{}'); specify a distinct slug or switch scope",
                uri, existing_scope, canonical_target
            )));
        }
    }
    let resolved_publication_ids =
        validate_crystallized_conflicts(store, uri, existing.as_ref(), req)?;
    let expected_revision = existing
        .as_ref()
        .map(|a| a.revision.clone())
        .unwrap_or_default();
    let asset_id = existing
        .as_ref()
        .map(|a| a.id.clone())
        .unwrap_or_else(|| format!("ast_{}", new_ulid()));
    let next_version =
        next_version_label_from_asset(existing.as_ref(), true).map_err(DatasetError::bad_request)?;
    let parent_publication_id = existing
        .as_ref()
        .and_then(extract_head_publication_id_for_asset);
    Ok(CrystallizedTargetState {
        existing,
        linked_recipe,
        asset_id,
        next_version,
        expected_revision,
        parent_publication_id,
        resolved_publication_ids,
    })
}

fn build_crystallized_descriptor(
    req: &MaterializeQueryInput,
    mat: &MaterializedParquetOutput,
    b: &CrystallizedBuildCtx<'_>,
) -> AssetDescriptor {
    let vpath = req
        .virtual_path
        .as_deref()
        .map(normalize_virtual_path)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Crystallized/Parquet".into());
    AssetDescriptor {
        granularity: "collection".into(),
        catalog_status: "described".into(),
        when_to_use: format!("Query crystallized '{}' directly via DataFusion SQL", b.title),
        not_for: String::new(),
        aliases: vec![b.slug.to_string(), b.sql_table.clone()],
        entities: Vec::new(),
        access_recipe: format!("SELECT * FROM {} LIMIT 50", b.sql_table),
        coverage: format!("{} rows ({})", mat.row_count, b.current_version),
        virtual_path: vpath,
    }
}

fn build_crystallized_asset_op(
    req: &MaterializeQueryInput,
    mat: &MaterializedParquetOutput,
    b: CrystallizedBuildCtx<'_>,
) -> Result<OpPayload, DatasetError> {
    let mut tags = req.tags.clone();
    if !tags.iter().any(|t| t == "crystallized") {
        tags.push("crystallized".into());
    }
    let description = req
        .description
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            format!(
                "Crystallized ZSTD Parquet dataset '{}' ({} rows, {})",
                b.title, mat.row_count, b.current_version
            )
        });
    let descriptor = build_crystallized_descriptor(req, mat, &b);
    let pub_id = PublicationId::new(b.publication_id).expect("valid publication id");
    let parent_pub = b.parent_publication_id.and_then(PublicationId::new);
    let resolved_acks: Vec<PublicationId> = b
        .resolved_publication_ids
        .iter()
        .filter_map(PublicationId::new)
        .collect();
    let version = VersionLabel::new(b.current_version).expect("valid version");
    let blake3 = BlobHash::new(&mat.blake3_hash).expect("valid blake3");
    build_dataset_upsert_op(
        b.existing,
        DatasetCommand::Publish(Box::new(NewDatasetPublication {
            id: b.asset_id.to_string(),
            uri: b.uri.to_string(),
            title: b.title.to_string(),
            description,
            publication_id: pub_id,
            parent_publication_id: parent_pub,
            resolved_acks,
            version,
            kind: DatasetKind::Crystallized,
            mime_type: "application/vnd.apache.parquet".into(),
            local_blob_sha256: b.local_blob_sha256,
            blake3,
            byte_size: mat.parquet_bytes.len() as i64,
            remote_prefix: b.storage.remote_prefix,
            source_url: b.storage.source_url,
            mount_name: b.storage.mount_name,
            encrypted: b.storage.want_encrypt,
            schema: mat.schema_json.clone(),
            descriptor,
            tags,
            derived_from: req.derived_from.clone(),
            row_count: mat.row_count,
            columns: mat.columns.clone(),
            note: String::new(),
            sql_table: Some(b.sql_table),
            workstream_meta: None,
            pk_columns: None,
            role: None,
            content_changed: true,
            crystallized: Some(CrystallizedPublishMeta {
                verification_status: b.ver_status.to_string(),
                assertions: json!(b.assertions),
                sql: req.sql.clone(),
                recipe_uri: req.recipe_uri.clone(),
            }),
        })),
        b.now,
    )
    .map_err(DatasetError::internal)
}

async fn materialize_and_assert_sql(
    runtime: &dyn DatasetRuntimePort,
    req: &MaterializeQueryInput,
    slug: &str,
) -> Result<(MaterializedParquetOutput, AssertionSuiteResult, String), DatasetError> {
    let max_rows = req.max_rows.unwrap_or(100_000);
    let sources = runtime
        .resolve_complete_sql_sources(&req.sql, &req.assets, req.max_cloud_files)
        .await?;
    let mat = materialize_sql_to_parquet(&sources, &req.sql, max_rows, DEFAULT_SQL_TIMEOUT_MS)
        .await
        .map_err(DatasetError::bad_request)?;
    let staged_pq = runtime.stage_temp_parquet(
        &format!("{}-{}.parquet", slug, &mat.blake3_hash[..16]),
        &mat.parquet_bytes,
    )?;
    let crystallized_source = AnalyticalTableSource {
        table_name: "crystallized_output".into(),
        asset_id: None,
        asset_uri: None,
        title: slug.to_string(),
        format: AnalyticalFormat::Parquet,
        location: staged_pq.path().to_string_lossy().to_string(),
        source_kind: "local_fs".into(),
        publication_id: None,
        content_hash: None,
        narrowed_subpath: false,
    };
    super::verify::validate_certifying_sql_assertions("crystallized_output", &req.assertions)?;
    let assertions = run_assertion_suite(
        &[crystallized_source],
        "crystallized_output",
        &req.assertions,
        DEFAULT_SQL_TIMEOUT_MS,
    )
    .await
    .map_err(DatasetError::bad_request)?;
    drop(staged_pq);
    let ver_status = verification_status_from_assertions(&assertions).to_string();
    Ok((mat, assertions, ver_status))
}

fn commit_crystallized_ops(
    store: &Store,
    actor: ActorRef,
    scope_id: &str,
    req: &MaterializeQueryInput,
    mat: &MaterializedParquetOutput,
    ctx: CrystallizedBuildCtx<'_>,
    expected_revision: String,
    linked_recipe: Option<RecipeRecord>,
) -> Result<(String, String), DatasetError> {
    let asset_id = ctx.asset_id.to_string();
    let uri = ctx.uri.to_string();
    let ver_status = ctx.ver_status.to_string();
    let assertions = ctx.assertions;
    let now = ctx.now;
    let read_cap = ctx.read_cap;
    let mut scoped_ops = vec![(scope_id.to_string(), build_crystallized_asset_op(req, mat, ctx)?)];
    let mut rev_checks = vec![RevisionCheck {
        target: RevisionTarget::Asset(uri.clone()),
        expected_revision,
    }];
    if let Some(rcp) = linked_recipe {
        let (rcp_scope, rcp_op, rcp_chk) = build_linked_recipe_materialize_fragment(
            rcp,
            &uri,
            &req.assertions,
            &ver_status,
            json!(assertions),
            now,
        );
        scoped_ops.push((rcp_scope, rcp_op));
        rev_checks.push(rcp_chk);
    }
    let outcome = store
        .commit_scoped_ops_checked_many_with_outcome(actor, scoped_ops, &rev_checks)
        .map_err(|e| DatasetError::from_commit_error_scoped(store, e, None, read_cap))?;
    let canonical_id = outcome
        .canonical_asset_id(&asset_id)
        .unwrap_or(&asset_id)
        .to_string();
    let revision = outcome
        .assets
        .last()
        .map(|a| a.revision.clone())
        .unwrap_or_default();
    Ok((canonical_id, revision))
}

struct PreparedMaterializedResult {
    uri: String,
    slug: String,
    target: CrystallizedTargetState,
    mat: MaterializedParquetOutput,
    assertions: AssertionSuiteResult,
    ver_status: String,
    local_blob_sha256: String,
    storage: CrystallizedUploadOutcome,
}

fn commit_crystallized_result(
    store: &Store,
    runtime: &dyn DatasetRuntimePort,
    actor: ActorRef,
    scope_id: &str,
    read_cap: &CallerReadCap,
    req: &MaterializeQueryInput,
    prep: PreparedMaterializedResult,
) -> Result<MaterializeQueryOutcome, DatasetError> {
    let byte_size = prep.mat.parquet_bytes.len() as i64;
    let storage_location = prep.storage.storage_location.clone();
    let title = req
        .title
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&prep.slug)
        .to_string();
    let sql_table = runtime
        .catalog_table_name_for_asset(&prep.target.asset_id)
        .unwrap_or_else(|| {
            let mut used = runtime.collect_catalog_sql_tables();
            unique_table_name(&title, &mut used)
        });
    let now = now_utc_rfc3339();
    let publication_id = format!("pub_{}", new_ulid().to_ascii_lowercase());
    let build = CrystallizedBuildCtx {
        existing: prep.target.existing.as_ref(),
        asset_id: &prep.target.asset_id,
        uri: &prep.uri,
        slug: &prep.slug,
        title: &title,
        current_version: &prep.target.next_version,
        publication_id: &publication_id,
        parent_publication_id: prep.target.parent_publication_id.as_deref(),
        resolved_publication_ids: &prep.target.resolved_publication_ids,
        local_blob_sha256: prep.local_blob_sha256,
        storage: prep.storage,
        sql_table,
        ver_status: &prep.ver_status,
        assertions: &prep.assertions,
        now: &now,
        read_cap,
    };
    let (canonical_id, revision) = commit_crystallized_ops(
        store,
        actor,
        scope_id,
        req,
        &prep.mat,
        build,
        prep.target.expected_revision,
        prep.target.linked_recipe,
    )?;
    let failure_alert = (prep.ver_status == "failed").then(|| AssertionFailureAlert {
        entity_ref: canonical_id.clone(),
        title,
    });
    Ok(MaterializeQueryOutcome {
        ok: prep.ver_status != "failed",
        asset_id: canonical_id,
        asset_uri: prep.uri,
        version: prep.target.next_version,
        revision,
        publication_id,
        storage_location,
        row_count: prep.mat.row_count,
        byte_size,
        blake3_hash: prep.mat.blake3_hash,
        columns: prep.mat.columns,
        verification_status: prep.ver_status,
        assertions: prep.assertions,
        failure_alert,
    })
}

fn guard_materialize_input(
    store: &Store,
    req: &MaterializeQueryInput,
) -> Result<MaterializeQueryInput, DatasetError> {
    let mut guarded = req.clone();
    super::guard::guard_fields_mut(store, &mut [&mut guarded.sql])?;
    super::guard::guard_opt_mut(store, &mut guarded.slug)?;
    super::guard::guard_opt_mut(store, &mut guarded.title)?;
    super::guard::guard_opt_mut(store, &mut guarded.description)?;
    super::guard::guard_opt_mut(store, &mut guarded.virtual_path)?;
    super::guard::guard_opt_mut(store, &mut guarded.recipe_uri)?;
    super::guard::guard_vec_mut(store, &mut guarded.derived_from)?;
    super::guard::guard_vec_mut(store, &mut guarded.tags)?;
    super::guard::guard_json_value(store, &mut guarded.assertions)?;
    Ok(guarded)
}

/// Scope-authorized analytical SQL materialization & verification use case.
/// Enforces `SecretGuard` and `CallerReadCap` (target scope, linked recipe, and existing dataset)
/// inside the app layer on the exact CAS-pinned snapshot before SQL execution or upload.
pub async fn materialize_query_with_cap(
    store: &Store,
    runtime: &dyn DatasetRuntimePort,
    actor: ActorRef,
    scope_id: &str,
    read_cap: &CallerReadCap,
    req: &MaterializeQueryInput,
) -> Result<MaterializeQueryOutcome, DatasetError> {
    let guarded = guard_materialize_input(store, req)?;
    let req = &guarded;
    let raw_slug = req
        .slug
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or(req.title.as_deref().filter(|s| !s.trim().is_empty()))
        .unwrap_or("crystallized_dataset");
    let slug = sanitize_sql_table_name(raw_slug);
    let uri = format!("dataset://crystallized/{}", slug);
    let target = prepare_crystallized_target(store, &uri, scope_id, read_cap, req)?;
    let (mat, assertions, ver_status) = materialize_and_assert_sql(runtime, req, &slug).await?;
    let local_blob_sha256 = store
        .write_managed_blob(&mat.parquet_bytes)
        .map_err(DatasetError::internal)?;
    let storage = runtime
        .upload_crystallized_publication(
            &uri,
            &slug,
            &target.next_version,
            &mat.blake3_hash,
            &mat.parquet_bytes,
            &local_blob_sha256,
        )
        .await?;
    commit_crystallized_result(
        store,
        runtime,
        actor,
        scope_id,
        read_cap,
        req,
        PreparedMaterializedResult {
            uri,
            slug,
            target,
            mat,
            assertions,
            ver_status,
            local_blob_sha256,
            storage,
        },
    )
}

/// HTTP-free analytical SQL materialization & verification use case (unscoped wrapper).
pub async fn materialize_query(
    store: &Store,
    runtime: &dyn DatasetRuntimePort,
    actor: ActorRef,
    scope_id: &str,
    req: &MaterializeQueryInput,
) -> Result<MaterializeQueryOutcome, DatasetError> {
    let all_cap = CallerReadCap::from_canonical_filter(ScopeFilter::All);
    materialize_query_with_cap(store, runtime, actor, scope_id, &all_cap, req).await
}
