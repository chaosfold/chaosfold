//! HTTP-free `resolve_dataset` conflict-resolution use case (`--keep head` acknowledge &
//! `--keep <pub_id>` branch promotion) (`Wave 2D`).

use super::error::DatasetError;
use super::guard::guard_fields_mut;
use super::ports::{DatasetRuntimePort, LocalViewRunStatusUpdate, ViewGateCandidate};
use super::put_prepare::validate_resolve_conflicts_request;
use super::summary::{resolve_target_dataset, unique_table_name};
use kernel_core::models::{new_ulid, now_utc_rfc3339, AssetRecord};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_store::dataset::{
    build_dataset_upsert_op, BlobHash, DatasetCommand, DatasetKind, DatasetView,
    ObservedBranchPromotion, ObservedConflictAck, PublicationId, VersionLabel, WritePrecondition,
};
use kernel_store::{
    extract_head_publication_id_for_asset, next_version_label_from_asset, RevisionCheck,
    RevisionTarget, Store,
};
use serde_json::{json, Map, Value};

pub struct ResolveDatasetInput {
    pub target: Option<String>,
    pub bound_slug: Option<String>,
    pub precondition: WritePrecondition,
    pub keep: Option<String>,
    pub note: Option<String>,
    pub resolve_conflicts: Vec<String>,
}

pub struct ResolveDatasetOutcome {
    pub asset_id: String,
    pub uri: String,
    pub version: String,
    pub revision: String,
    pub head_publication_id: String,
    pub kept_publication_id: String,
    pub resolved_conflict_ids: Vec<String>,
    pub workstream_id: Option<String>,
    pub view_status_updates: Vec<LocalViewRunStatusUpdate>,
}

struct PromotedBranchMeta {
    kind: &'static str,
    mime_type: &'static str,
    row_count: usize,
    columns: Vec<String>,
    schema: Value,
    sql_table: Option<String>,
}

struct ResolvedConflictTarget {
    declared_kind: Option<DatasetKind>,
    encrypted: bool,
}

struct PreparedResolveOp {
    op: OpPayload,
    next_ver: String,
    head_pub_id: String,
    kept_pub_id: String,
    view_status_updates: Vec<LocalViewRunStatusUpdate>,
    extra_rev_checks: Vec<RevisionCheck>,
}

fn resolve_promoted_branch_kind(
    asset: &AssetRecord,
    branch: &ResolvedConflictTarget,
    branch_bytes: &[u8],
) -> Result<&'static str, DatasetError> {
    if asset.uri.starts_with("dataset://crystallized/") {
        if let Some(dk) = branch.declared_kind.filter(|&k| k != DatasetKind::Crystallized) {
            return Err(DatasetError::BadRequest(format!(
                "cannot promote non-parquet branch kind '{}' onto crystallized dataset '{}'",
                dk.as_str(),
                asset.uri
            )));
        }
        return Ok("parquet_dataset");
    }
    match branch.declared_kind {
        Some(dk) => Ok(dk.as_str()),
        None if branch_bytes.starts_with(b"PAR1") => Ok(if asset.kind == "parquet_dataset" {
            "parquet_dataset"
        } else {
            "structured_dataset"
        }),
        None if serde_json::from_slice::<Map<String, Value>>(branch_bytes).is_ok() => {
            Ok("structured_json")
        }
        None if asset.kind == "structured_json" => Ok("structured_json"),
        None => Ok("structured_dataset"),
    }
}

fn inspect_promoted_branch_payload(
    runtime: &dyn DatasetRuntimePort,
    asset: &AssetRecord,
    branch: &ResolvedConflictTarget,
    branch_bytes: &[u8],
) -> Result<PromotedBranchMeta, DatasetError> {
    let eff_kind = resolve_promoted_branch_kind(asset, branch, branch_bytes)?;
    if eff_kind == "structured_json" {
        let obj = serde_json::from_slice::<Map<String, Value>>(branch_bytes).map_err(|e| {
            DatasetError::BadRequest(format!(
                "promoted branch bytes for '{}' are not a valid JSON object: {}",
                asset.uri, e
            ))
        })?;
        let top_keys: Vec<String> = obj.keys().cloned().collect();
        return Ok(PromotedBranchMeta {
            kind: "structured_json",
            mime_type: "application/json",
            row_count: 1,
            columns: top_keys.clone(),
            schema: json!({ "format": "json_doc", "top_keys": top_keys }),
            sql_table: None,
        });
    }

    let (row_count, columns, schema) =
        kernel_data::inspect_parquet_bytes(branch_bytes).map_err(|e| {
            DatasetError::BadRequest(format!(
                "promoted branch bytes for '{}' are not valid Parquet: {}",
                asset.uri, e
            ))
        })?;
    let existing_tbl = asset
        .provenance
        .get("sql_table")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let sql_table = existing_tbl.or_else(|| {
        let mut used = runtime.collect_catalog_sql_tables();
        let fallback = asset.uri.rsplit('/').next().unwrap_or(&asset.title);
        Some(unique_table_name(fallback, &mut used))
    });
    Ok(PromotedBranchMeta {
        kind: eff_kind,
        mime_type: "application/vnd.apache.parquet",
        row_count,
        columns,
        schema,
        sql_table,
    })
}

async fn run_promoted_branch_view_gate(
    runtime: &dyn DatasetRuntimePort,
    asset: &AssetRecord,
    meta: &PromotedBranchMeta,
    next_ver: &str,
    branch_bytes: &[u8],
) -> Result<(Vec<LocalViewRunStatusUpdate>, Vec<RevisionCheck>), DatasetError> {
    if meta.kind == "structured_dataset" {
        let blake3_hash = blake3::hash(branch_bytes).to_hex().to_string();
        let cand = ViewGateCandidate {
            base_uri: &asset.uri,
            scope_id: &asset.scope_id,
            existing_asset: Some(asset),
            plain_bytes: branch_bytes,
            next_version: next_ver,
            blake3: &blake3_hash,
            schema_json: &meta.schema,
        };
        let outcome = runtime.run_view_pre_commit_gate(&[cand]).await?;
        return Ok((outcome.local_status_updates, outcome.read_set_rev_checks));
    }
    if asset.kind == "structured_dataset" && meta.kind == "structured_json" {
        let (has_active, active_views_rev_check) =
            runtime.check_active_head_views_for_dataset(&asset.uri)?;
        if has_active {
            return Err(DatasetError::Unprocessable(format!(
                "cannot promote structured_json branch onto '{}' while active views depend on it as a tabular structured_dataset",
                asset.uri
            )));
        }
        return Ok((Vec::new(), vec![active_views_rev_check]));
    }
    Ok((Vec::new(), Vec::new()))
}

fn lookup_active_conflict_branch(
    asset: &AssetRecord,
    keep_sel: &str,
    head_pid: &str,
) -> Result<ResolvedConflictTarget, DatasetError> {
    let view = DatasetView::from_asset(asset);
    let Some(conflict) = view
        .conflict_branches()
        .into_iter()
        .find(|c| c.publication_id().as_str() == keep_sel)
    else {
        return Err(DatasetError::BadRequest(format!(
            "invalid `--keep` selector '{}': expected 'head', '{}', or an active conflict publication_id",
            keep_sel, head_pid
        )));
    };
    Ok(ResolvedConflictTarget {
        declared_kind: conflict.facts().kind(),
        encrypted: conflict.encrypted(),
    })
}

async fn prepare_promote_branch_op(
    store: &Store,
    runtime: &dyn DatasetRuntimePort,
    asset: &AssetRecord,
    keep_sel: &str,
    head_pid: &str,
    ack_tokens: Vec<PublicationId>,
    note: &str,
    now: &str,
) -> Result<PreparedResolveOp, DatasetError> {
    let branch = lookup_active_conflict_branch(asset, keep_sel, head_pid)?;
    let branch_bytes = runtime.read_publication_bytes(asset, Some(keep_sel)).await?;
    let meta = inspect_promoted_branch_payload(runtime, asset, &branch, &branch_bytes)?;
    let next_ver = next_version_label_from_asset(Some(asset), true)
        .map_err(DatasetError::bad_request)?;
    let (view_status_updates, extra_rev_checks) =
        run_promoted_branch_view_gate(runtime, asset, &meta, &next_ver, &branch_bytes).await?;
    let local_blob_sha256 = store
        .write_managed_blob(&branch_bytes)
        .map_err(|e| DatasetError::Internal(format!("write managed blob failed: {}", e)))?;
    let blake3_hash = blake3::hash(&branch_bytes).to_hex().to_string();
    let uploaded = runtime
        .upload_promoted_publication(asset, meta.kind, &next_ver, &branch_bytes, branch.encrypted)
        .await?;
    let new_pub_id = format!("pub_{}", new_ulid().to_ascii_lowercase());
    let parent_pub_id = extract_head_publication_id_for_asset(asset);
    let existing_pk_cols = super::uri::json_str_vec(&asset.provenance, "pk_columns");
    let promoted_pk_cols = if meta.kind == "structured_dataset"
        && !existing_pk_cols.is_empty()
        && kernel_data::parquet_satisfies_pk(
            &branch_bytes,
            &existing_pk_cols,
            super::ledger::DEFAULT_INGEST_MAX_ROWS,
        )
        .unwrap_or(false)
    {
        Some(existing_pk_cols)
    } else {
        None
    };
    let op = build_dataset_upsert_op(
        Some(asset),
        DatasetCommand::Promote(ObservedBranchPromotion {
            new_publication_id: PublicationId::new(&new_pub_id).expect("valid pub id"),
            parent_publication_id: parent_pub_id.as_deref().and_then(PublicationId::new),
            resolved_acks: ack_tokens,
            next_version: VersionLabel::new(&next_ver).expect("valid version"),
            kind: DatasetKind::parse(meta.kind).expect("valid dataset kind"),
            mime_type: meta.mime_type.into(),
            local_blob_sha256,
            blake3: BlobHash::new(&blake3_hash).expect("valid blake3"),
            byte_size: branch_bytes.len() as i64,
            remote_prefix: uploaded.remote_prefix,
            source_url: uploaded.source_url,
            mount_name: uploaded.mount_name,
            encrypted: uploaded.encrypted,
            row_count: meta.row_count,
            columns: meta.columns,
            schema: meta.schema,
            sql_table: meta.sql_table,
            pk_columns: promoted_pk_cols,
            note: note.to_string(),
        }),
        now,
    )
    .map_err(DatasetError::internal)?;
    Ok(PreparedResolveOp {
        op,
        next_ver,
        head_pub_id: new_pub_id,
        kept_pub_id: keep_sel.to_string(),
        view_status_updates,
        extra_rev_checks,
    })
}

fn parse_resolve_inputs(
    store: &Store,
    input: &mut ResolveDatasetInput,
) -> Result<(String, String, String), DatasetError> {
    let expected_revision = input
        .precondition
        .require_match_revision()
        .map(ToString::to_string)
        .ok_or_else(|| {
            DatasetError::BadRequest(
                "`data resolve` requires `--expected-revision` (or `If-Match`) proving which conflict state you inspected".into(),
            )
        })?;
    let keep_sel = input
        .keep
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .ok_or_else(|| {
            DatasetError::BadRequest("`data resolve` requires `--keep <head|publication_id>`".into())
        })?;
    let mut note = input
        .note
        .take()
        .unwrap_or_else(|| format!("resolved conflicts keeping {}", keep_sel));
    guard_fields_mut(store, &mut [&mut note])?;
    Ok((expected_revision, keep_sel, note))
}

async fn prepare_resolve_op(
    store: &Store,
    runtime: &dyn DatasetRuntimePort,
    asset: &AssetRecord,
    keep_sel: &str,
    resolved_ids: &[String],
    note: &str,
    now: &str,
) -> Result<PreparedResolveOp, DatasetError> {
    let head_pid = extract_head_publication_id_for_asset(asset).unwrap_or_default();
    let ack_tokens: Vec<PublicationId> = resolved_ids
        .iter()
        .filter_map(PublicationId::new)
        .collect();
    if keep_sel.eq_ignore_ascii_case("head") || (!head_pid.is_empty() && keep_sel == head_pid) {
        let op = build_dataset_upsert_op(
            Some(asset),
            DatasetCommand::Acknowledge(ObservedConflictAck {
                ack_tokens,
                note: Some(note.to_string()),
            }),
            now,
        )
        .map_err(DatasetError::internal)?;
        return Ok(PreparedResolveOp {
            op,
            next_ver: asset.current_version.clone(),
            head_pub_id: head_pid.clone(),
            kept_pub_id: if head_pid.is_empty() {
                keep_sel.to_string()
            } else {
                head_pid
            },
            view_status_updates: Vec::new(),
            extra_rev_checks: Vec::new(),
        });
    }
    prepare_promote_branch_op(store, runtime, asset, keep_sel, &head_pid, ack_tokens, note, now)
        .await
}

fn commit_resolve_op(
    store: &Store,
    actor: ActorRef,
    asset: &AssetRecord,
    expected_revision: String,
    op: OpPayload,
    extra_rev_checks: Vec<RevisionCheck>,
) -> Result<(String, String), DatasetError> {
    let mut checks = vec![RevisionCheck {
        target: RevisionTarget::Asset(asset.id.clone()),
        expected_revision,
    }];
    for chk in extra_rev_checks {
        if !checks.iter().any(|existing| existing.target == chk.target) {
            checks.push(chk);
        }
    }
    let outcome = store
        .commit_ops_checked_many_with_outcome(actor, Some(&asset.scope_id), vec![op], &checks)
        .map_err(|e| DatasetError::from_commit_error(store, e, None))?;
    let final_rev = outcome
        .assets
        .last()
        .map(|a| a.revision.clone())
        .unwrap_or_default();
    let canon_id = outcome
        .canonical_asset_id(&asset.id)
        .unwrap_or(&asset.id)
        .to_string();
    Ok((canon_id, final_rev))
}

/// HTTP-free dataset conflict resolution use case (`--keep head` or `--keep <pub_id>`).
pub async fn resolve_dataset(
    store: &Store,
    runtime: &dyn DatasetRuntimePort,
    actor: ActorRef,
    mut input: ResolveDatasetInput,
) -> Result<ResolveDatasetOutcome, DatasetError> {
    let (expected_revision, keep_sel, note) = parse_resolve_inputs(store, &mut input)?;
    let (_, asset) = resolve_target_dataset(
        store,
        input.target.as_deref(),
        input.bound_slug.as_deref(),
        "resolve",
    )?;
    if let Some(cap) = runtime.caller_read_cap() {
        let canon_scope = store
            .try_resolve_canonical_scope(&asset.scope_id)
            .map_err(DatasetError::internal)?;
        if !cap.matches(&canon_scope) {
            return Err(DatasetError::Forbidden(format!(
                "cannot resolve dataset '{}' owned by scope '{}' outside caller scope",
                asset.uri, canon_scope
            )));
        }
    }
    let resolve_req = if input.resolve_conflicts.is_empty() {
        vec!["all".to_string()]
    } else {
        input.resolve_conflicts
    };
    let resolved_ids = validate_resolve_conflicts_request(
        store,
        &asset.uri,
        &asset,
        Some(&expected_revision),
        &resolve_req,
    )?;
    let now = now_utc_rfc3339();
    let prepared =
        prepare_resolve_op(store, runtime, &asset, &keep_sel, &resolved_ids, &note, &now).await?;
    let (canon_id, final_rev) = commit_resolve_op(
        store,
        actor,
        &asset,
        expected_revision,
        prepared.op,
        prepared.extra_rev_checks,
    )?;
    let workstream_id = asset
        .provenance
        .get("workstream_id")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    Ok(ResolveDatasetOutcome {
        asset_id: canon_id,
        uri: asset.uri,
        version: prepared.next_ver,
        revision: final_rev,
        head_publication_id: prepared.head_pub_id,
        kept_publication_id: prepared.kept_pub_id,
        resolved_conflict_ids: resolved_ids,
        workstream_id,
        view_status_updates: prepared.view_status_updates,
    })
}
