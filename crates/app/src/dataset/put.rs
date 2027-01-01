//! HTTP-free `put_dataset` & `put_dataset_batch` application use cases (`Wave 2D`).

use super::error::DatasetError;
use super::ports::{
    DatasetRuntimePort, LocalViewRunStatusUpdate, StructuredUploadPlan, UploadedLocation,
    ViewGateCandidate, ViewGateOutcome,
};
use super::put_prepare::{prepare_data_put_candidate, PreparePutContext, PreparedDataPut, PutDatasetItem};
use kernel_core::models::{now_utc_rfc3339, AssetDescriptor};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_store::dataset::{
    build_dataset_upsert_op, publication_count_from_asset_op, BlobHash, DatasetCommand,
    DatasetKind, DatasetView, NewDatasetPublication, PublicationId, VersionLabel,
};
use kernel_store::{CommitOutcome, RevisionCheck, RevisionTarget, Store};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashSet};

pub const MAX_DATA_PUT_BATCH_ITEMS: usize = 32;

pub struct PutBatchRequest<'a> {
    pub items: &'a [PutDatasetItem],
    pub explicit_outer_ws: Option<&'a str>,
    pub default_bound_slug: Option<&'a str>,
    pub default_scope: Option<&'a str>,
}

pub struct PutBatchOutcome {
    pub items: Vec<Value>,
    pub linked_views: Vec<Value>,
    pub unlinked_datasets: Vec<String>,
    pub emit_targets: Vec<(String, Option<String>)>,
    pub candidate_paths: Vec<String>,
    pub first_ws_id: Option<String>,
    pub local_view_status_updates: Vec<LocalViewRunStatusUpdate>,
}

pub struct PutDatasetOutcome {
    pub item: Value,
    pub emit_targets: Vec<(String, Option<String>)>,
    pub candidate_paths: Vec<String>,
    pub unlinked_datasets: Vec<String>,
    pub first_ws_id: Option<String>,
    pub local_view_status_updates: Vec<LocalViewRunStatusUpdate>,
}

struct StagedPutBatch {
    scoped_ops: Vec<(String, OpPayload)>,
    rev_checks: Vec<RevisionCheck>,
    item_responses: Vec<Value>,
    unlinked_to_track: Vec<String>,
    emit_targets: Vec<(String, Option<String>)>,
    candidate_paths: Vec<String>,
    first_ws_id: Option<String>,
}

struct StagePutCtx<'a> {
    store: &'a Store,
    runtime: &'a dyn DatasetRuntimePort,
    now: &'a str,
    pre_eval_views: &'a ViewGateOutcome,
    reserved_primary_tables: &'a HashSet<String>,
}

fn build_put_descriptor(p: &PreparedDataPut, kind: DatasetKind) -> (AssetDescriptor, String) {
    let recipe = if kind == DatasetKind::StructuredParquet {
        format!("SELECT * FROM {} LIMIT 50", p.sql_table)
    } else {
        format!("chaosfold data get {} --materialize-path", p.parsed.base_uri)
    };
    let desc = AssetDescriptor {
        granularity: if kind == DatasetKind::StructuredParquet {
            "collection".into()
        } else {
            "artifact".into()
        },
        catalog_status: "described".into(),
        when_to_use: if p.description.is_empty() {
            format!("Structured artifact '{}'", p.parsed.name)
        } else {
            p.description.clone()
        },
        access_recipe: recipe.clone(),
        virtual_path: p.parsed.virtual_path.clone(),
        aliases: vec![p.parsed.name.clone(), p.sql_table.clone()],
        ..Default::default()
    }
    .normalized(p.kind, 1, &p.description);
    (desc, recipe)
}

fn build_put_asset_upsert_op(
    p: &PreparedDataPut,
    local_blob_hash: String,
    uploaded: UploadedLocation,
    now: &str,
) -> Result<(OpPayload, String), DatasetError> {
    let kind = DatasetKind::parse(p.kind).expect("valid put dataset kind");
    let (desc, recipe) = build_put_descriptor(p, kind);
    let pub_id = PublicationId::new(&p.publication_id)
        .ok_or_else(|| DatasetError::Internal("prepared dataset put missing publication_id".into()))?;
    let parent_pub = p.parent_publication_id.as_deref().and_then(PublicationId::new);
    let resolved_acks: Vec<PublicationId> = p
        .resolved_publication_ids
        .iter()
        .filter_map(PublicationId::new)
        .collect();
    let version = VersionLabel::new(&p.version).expect("valid version label");
    let blake3 = BlobHash::new(&p.blake3_hash).expect("valid blake3 hash");
    let op = build_dataset_upsert_op(
        p.existing.as_ref(),
        DatasetCommand::Publish(Box::new(NewDatasetPublication {
            id: p.id.clone(),
            uri: p.parsed.base_uri.clone(),
            title: p.title.clone(),
            description: p.description.clone(),
            publication_id: pub_id,
            parent_publication_id: parent_pub,
            resolved_acks,
            version,
            kind,
            mime_type: p.mime_type.into(),
            local_blob_sha256: local_blob_hash,
            blake3,
            byte_size: p.plain_bytes.len() as i64,
            remote_prefix: uploaded.remote_prefix,
            source_url: uploaded.source_url,
            mount_name: uploaded.mount_name,
            encrypted: uploaded.encrypted,
            schema: p.schema_json.clone(),
            descriptor: desc,
            tags: vec!["structured_data".into()],
            derived_from: p.next_derived.clone(),
            row_count: p.row_count,
            columns: p.col_names.clone(),
            note: p.note.clone(),
            sql_table: (kind == DatasetKind::StructuredParquet).then(|| p.sql_table.clone()),
            workstream_meta: p.owner_ws.as_ref().map(|w| (w.id.clone(), w.slug.clone())),
            pk_columns: Some(p.eff_pk_cols.clone()),
            role: p.eff_role.clone(),
            content_changed: p.changed,
            crystallized: None,
        })),
        now,
    )
    .map_err(DatasetError::internal)?;
    Ok((op, recipe))
}

fn extract_publish_response_fields(op: &OpPayload) -> (String, bool, Option<String>, usize) {
    let OpPayload::AssetUpsert {
        mount_name,
        remote_prefix,
        source_url,
        ..
    } = op
    else {
        unreachable!("Publish always yields OpPayload::AssetUpsert");
    };
    let versions_len = publication_count_from_asset_op(op);
    let remote_synced = !remote_prefix.is_empty();
    let remote_url = (!source_url.is_empty()).then(|| source_url.clone());
    (mount_name.clone(), remote_synced, remote_url, versions_len)
}

fn build_put_item_response(
    ctx: &StagePutCtx<'_>,
    p: &PreparedDataPut,
    mount_name: &str,
    remote_synced: bool,
    remote_url: Option<String>,
    recipe: String,
    versions_len: usize,
    item_linked: Vec<Value>,
) -> Value {
    let hint = ctx.runtime.format_put_view_hint(
        &p.parsed.base_uri,
        p.kind,
        p.eff_role.as_deref(),
        versions_len,
        p.row_count,
        p.col_names.len(),
        &item_linked,
    );
    let version_sql_table = (p.kind == "structured_dataset")
        .then(|| {
            let cand = format!("{}_{}", p.sql_table, p.version);
            (!ctx.reserved_primary_tables.contains(&cand.to_ascii_lowercase())).then_some(cand)
        })
        .flatten();
    let mut resp_obj = json!({
        "status": "ok",
        "asset_id": p.id,
        "uri": p.parsed.base_uri,
        "kind": p.kind,
        "format": p.ext,
        "version": p.version,
        "publication_id": p.publication_id,
        "changed": p.changed,
        "role": p.eff_role,
        "storage_backend": mount_name,
        "remote_synced": remote_synced,
        "remote_url": remote_url,
        "row_count": p.row_count,
        "byte_size": p.plain_bytes.len(),
        "blake3": p.blake3_hash,
        "columns": p.col_names,
        "pk_columns": p.eff_pk_cols,
        "added_columns": p.added_cols,
        "sql_table": (p.kind == "structured_dataset").then_some(p.sql_table.clone()),
        "version_sql_table": version_sql_table,
        "access_recipe": recipe,
        "schema": p.schema_json,
        "linked_views": item_linked,
    });
    if let Some(h) = hint {
        resp_obj
            .as_object_mut()
            .expect("put response object")
            .insert("next_hint".into(), json!(h));
    }
    resp_obj
}

fn push_asset_revision_check(p: &PreparedDataPut, rev_checks: &mut Vec<RevisionCheck>) {
    let target = RevisionTarget::Asset(
        p.existing
            .as_ref()
            .map(|a| a.id.clone())
            .unwrap_or_else(|| p.parsed.base_uri.clone()),
    );
    if !rev_checks.iter().any(|c| c.target == target) {
        rev_checks.push(RevisionCheck {
            target,
            expected_revision: p
                .existing
                .as_ref()
                .map(|a| a.revision.clone())
                .unwrap_or_default(),
        });
    }
}

fn guard_unchanged_encrypt_without_upload_plane(
    p: &PreparedDataPut,
    can_upload: bool,
) -> Result<(), DatasetError> {
    if !p.changed && !can_upload && p.want_encrypt {
        if let Some(ex) = p.existing.as_ref().filter(|a| !a.remote_prefix.is_empty()) {
            let prev_enc = DatasetView::from_asset(ex)
                .head()
                .map(|h| h.encrypted())
                .unwrap_or_else(|| ex.remote_prefix.ends_with(".enc"));
            if !prev_enc {
                return Err(DatasetError::BadRequest(format!(
                    "cannot mark existing plaintext remote artifact '{}' as encrypted while data_plane.sync_tables is disabled; enable sync_tables or run `chaosfold data-plane sync --tables-only --rekey`",
                    p.parsed.base_uri
                )));
            }
        }
    }
    Ok(())
}

async fn stage_single_prepared_put(
    ctx: &StagePutCtx<'_>,
    p: PreparedDataPut,
    staged: &mut StagedPutBatch,
) -> Result<(), DatasetError> {
    guard_unchanged_encrypt_without_upload_plane(&p, ctx.runtime.can_upload_data_plane())?;
    let local_blob_hash = ctx
        .store
        .write_managed_blob(&p.plain_bytes)
        .map_err(|e| DatasetError::Internal(format!("write managed blob failed: {}", e)))?;
    let uploaded = ctx
        .runtime
        .upload_structured_publication(StructuredUploadPlan {
            parsed: &p.parsed,
            existing: p.existing.as_ref(),
            changed: p.changed,
            version: &p.version,
            blake3_hash: &p.blake3_hash,
            ext: p.ext,
            kind: p.kind,
            want_encrypt: p.want_encrypt,
            plain_bytes: &p.plain_bytes,
        })
        .await?;
    let ws_id = p.owner_ws.as_ref().map(|w| w.id.clone());
    if staged.first_ws_id.is_none() {
        staged.first_ws_id = ws_id.clone();
    }
    let (op, recipe) = build_put_asset_upsert_op(&p, local_blob_hash, uploaded, ctx.now)?;
    let (eff_mount, remote_synced, remote_url, versions_len) = extract_publish_response_fields(&op);
    push_asset_revision_check(&p, &mut staged.rev_checks);
    staged.scoped_ops.push((p.target_scope.clone(), op));
    staged.emit_targets.push((p.id.clone(), ws_id));
    if let Some(sp) = p.source_path.clone() {
        staged.candidate_paths.push(sp);
    }
    let item_linked = ctx
        .pre_eval_views
        .per_dataset_linked_views
        .get(&p.parsed.base_uri)
        .cloned()
        .unwrap_or_default();
    if p.kind == "structured_dataset"
        && item_linked.is_empty()
        && p.eff_role.as_deref() != Some("intermediate")
        && (p.parsed.namespace == "ws"
            || matches!(p.eff_role.as_deref(), Some("deliverable" | "state")))
    {
        staged.unlinked_to_track.push(p.parsed.base_uri.clone());
    }
    staged.item_responses.push(build_put_item_response(
        ctx,
        &p,
        &eff_mount,
        remote_synced,
        remote_url,
        recipe,
        versions_len,
        item_linked,
    ));
    Ok(())
}

fn apply_canonical_asset_ids(staged: &mut StagedPutBatch, outcome: &CommitOutcome) {
    for (resp, (asset_id, _)) in staged
        .item_responses
        .iter_mut()
        .zip(staged.emit_targets.iter_mut())
    {
        if let Some(ast_out) = outcome
            .assets
            .iter()
            .rev()
            .find(|a| a.requested_id == *asset_id || a.canonical_id == *asset_id)
        {
            *asset_id = ast_out.canonical_id.clone();
            if let Some(obj) = resp.as_object_mut() {
                obj.insert("asset_id".into(), json!(ast_out.canonical_id));
                obj.insert("revision".into(), json!(ast_out.revision));
            }
        }
    }
}

fn build_view_gate_candidates(prepared: &[PreparedDataPut]) -> Vec<ViewGateCandidate<'_>> {
    prepared
        .iter()
        .filter(|p| p.kind == "structured_dataset")
        .map(|p| ViewGateCandidate {
            base_uri: &p.parsed.base_uri,
            scope_id: &p.target_scope,
            existing_asset: p.existing.as_ref(),
            plain_bytes: &p.plain_bytes,
            next_version: &p.version,
            blake3: &p.blake3_hash,
            schema_json: &p.schema_json,
        })
        .collect()
}

async fn commit_prepared_puts(
    store: &Store,
    runtime: &dyn DatasetRuntimePort,
    actor: ActorRef,
    prepared: Vec<PreparedDataPut>,
) -> Result<PutBatchOutcome, DatasetError> {
    let gate_candidates = build_view_gate_candidates(&prepared);
    let pre_eval_views = if gate_candidates.is_empty() {
        ViewGateOutcome::default()
    } else {
        runtime.run_view_pre_commit_gate(&gate_candidates).await?
    };

    let now = now_utc_rfc3339();
    let mut reserved_primary_tables: HashSet<String> = runtime
        .collect_catalog_sql_tables()
        .into_iter()
        .map(|t| t.to_ascii_lowercase())
        .collect();
    for p in &prepared {
        if p.kind == "structured_dataset" {
            reserved_primary_tables.insert(p.sql_table.to_ascii_lowercase());
        }
    }
    let stage_ctx = StagePutCtx {
        store,
        runtime,
        now: &now,
        pre_eval_views: &pre_eval_views,
        reserved_primary_tables: &reserved_primary_tables,
    };
    let mut staged = StagedPutBatch {
        scoped_ops: Vec::with_capacity(prepared.len()),
        rev_checks: Vec::with_capacity(prepared.len()),
        item_responses: Vec::with_capacity(prepared.len()),
        unlinked_to_track: Vec::new(),
        emit_targets: Vec::with_capacity(prepared.len()),
        candidate_paths: Vec::new(),
        first_ws_id: None,
    };
    for p in prepared {
        stage_single_prepared_put(&stage_ctx, p, &mut staged).await?;
    }
    for chk in pre_eval_views.read_set_rev_checks {
        if !staged.rev_checks.iter().any(|existing| existing.target == chk.target) {
            staged.rev_checks.push(chk);
        }
    }

    let scoped_ops = std::mem::take(&mut staged.scoped_ops);
    let outcome = store
        .commit_scoped_ops_checked_many_with_outcome(actor, scoped_ops, &staged.rev_checks)
        .map_err(|e| {
            DatasetError::from_commit_error(store, e, Some("commit data put ops failed"))
        })?;
    apply_canonical_asset_ids(&mut staged, &outcome);
    Ok(PutBatchOutcome {
        items: staged.item_responses,
        linked_views: pre_eval_views.linked_views,
        unlinked_datasets: staged.unlinked_to_track,
        emit_targets: staged.emit_targets,
        candidate_paths: staged.candidate_paths,
        first_ws_id: staged.first_ws_id,
        local_view_status_updates: pre_eval_views.local_status_updates,
    })
}

/// HTTP-free single-dataset publish use case.
pub async fn put_dataset(
    store: &Store,
    runtime: &dyn DatasetRuntimePort,
    actor: ActorRef,
    item: &PutDatasetItem,
    default_bound_slug: Option<&str>,
    default_scope: Option<&str>,
) -> Result<PutDatasetOutcome, DatasetError> {
    let live_cfg = runtime.live_config();
    let mut used_sql_tables = runtime.collect_catalog_sql_tables();
    let put_ctx = PreparePutContext {
        live_cfg: &live_cfg,
        explicit_outer_ws: None,
        default_bound_slug,
        default_scope,
    };
    let prepared =
        prepare_data_put_candidate(store, runtime, &put_ctx, item, &mut used_sql_tables).await?;
    let mut batch = commit_prepared_puts(store, runtime, actor, vec![prepared]).await?;
    Ok(PutDatasetOutcome {
        item: batch.items.pop().expect("single put item"),
        emit_targets: batch.emit_targets,
        candidate_paths: batch.candidate_paths,
        unlinked_datasets: batch.unlinked_datasets,
        first_ws_id: batch.first_ws_id,
        local_view_status_updates: batch.local_view_status_updates,
    })
}

/// HTTP-free atomic multi-dataset batch publish use case.
pub async fn put_dataset_batch(
    store: &Store,
    runtime: &dyn DatasetRuntimePort,
    actor: ActorRef,
    req: PutBatchRequest<'_>,
) -> Result<PutBatchOutcome, DatasetError> {
    if req.items.is_empty() || req.items.len() > MAX_DATA_PUT_BATCH_ITEMS {
        return Err(DatasetError::BadRequest(format!(
            "`put_batch` requires 1..={} items (got {})",
            MAX_DATA_PUT_BATCH_ITEMS,
            req.items.len()
        )));
    }
    let live_cfg = runtime.live_config();
    let mut used_sql_tables = runtime.collect_catalog_sql_tables();
    let mut prepared = Vec::with_capacity(req.items.len());
    let mut seen_uris = BTreeSet::new();
    let put_ctx = PreparePutContext {
        live_cfg: &live_cfg,
        explicit_outer_ws: req.explicit_outer_ws,
        default_bound_slug: req.default_bound_slug,
        default_scope: req.default_scope,
    };
    for item in req.items {
        let cand =
            prepare_data_put_candidate(store, runtime, &put_ctx, item, &mut used_sql_tables)
                .await?;
        if !seen_uris.insert(cand.parsed.base_uri.clone()) {
            return Err(DatasetError::BadRequest(format!(
                "duplicate target '{}' inside a single `put_batch` request",
                cand.parsed.base_uri
            )));
        }
        prepared.push(cand);
    }
    commit_prepared_puts(store, runtime, actor, prepared).await
}
