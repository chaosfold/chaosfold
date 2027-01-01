use super::asset_commands::AssetClassifyCommand;
use super::request_ctx::{
    control_plane_err_resp, err_resp, guard_opt_mut, guard_text, DaemonRequestContext,
    HandlerResult,
};
use crate::state::AppState;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_app::common::{CallerReadCap, ControlPlaneError};
use kernel_app::dataset::{build_asset_tree_core, list_existing_virtual_folders};
use kernel_core::models::{
    effective_virtual_path, normalize_virtual_path, now_utc_rfc3339, AssetRecord, EdgeKind,
};
use kernel_core::ops::OpPayload;
use kernel_core::protocol::WritePrecondition;
use kernel_core::scope::ScopeFilter;
use kernel_core::skill_bundle::resolve_materialized_skill_dir;
use kernel_store::dataset::{
    build_dataset_upsert_op, DatasetCommand, DatasetDescribePatch, DatasetLifecycleChange,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;

#[derive(Deserialize, Clone)]
pub struct AssetClassifyItem {
    pub asset_id: String,
    pub virtual_path: String,
}

#[derive(Deserialize, Clone)]
pub struct RenameFolderSpec {
    pub from: String,
    pub to: String,
}

#[derive(Deserialize, Clone)]
pub struct AssetManageBody {
    #[serde(default = "default_asset_register")]
    pub action: String, // register | describe | discover | access | refresh | tree | classify | candidates | dismiss_candidate | list_objects
    pub source_url: Option<String>,
    pub uri: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub kind: Option<String>,
    pub granularity: Option<String>,
    pub when_to_use: Option<String>,
    pub not_for: Option<String>,
    pub aliases: Option<Vec<String>>,
    pub entities: Option<Vec<String>>,
    pub access_recipe: Option<String>,
    pub coverage: Option<String>,
    pub virtual_path: Option<String>,
    pub derived_from: Option<Vec<String>>,
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub link_memory_ids: Vec<String>,
    pub query: Option<String>,
    pub asset_id: Option<String>,
    #[serde(default)]
    pub items: Vec<AssetClassifyItem>,
    pub rename_folder: Option<RenameFolderSpec>,
    pub subpath: Option<String>,
    pub prefix: Option<String>,
    pub limit: Option<usize>,
    pub path: Option<String>,
    pub status: Option<String>,
    pub object_count: Option<i64>,
    pub byte_size: Option<i64>,
    pub schema: Option<Value>,
    pub allow_unverified: Option<bool>,
    pub materialize: Option<bool>,
    pub inline_bundle: Option<bool>,
    #[serde(default)]
    pub exclude_skills: bool,
    #[serde(default)]
    pub include_inactive: bool,
    pub reason: Option<String>,
    pub replaced_by: Option<String>,
    pub expected_revision: Option<String>,
    pub scope: Option<String>,
    pub scope_id: Option<String>,
}

#[derive(Deserialize)]
pub struct AssetClassifyBody {
    #[serde(default)]
    pub items: Vec<AssetClassifyItem>,
    pub asset_id: Option<String>,
    pub uri: Option<String>,
    pub virtual_path: Option<String>,
    pub rename_folder: Option<RenameFolderSpec>,
    pub expected_revision: Option<String>,
    pub scope: Option<String>,
    pub scope_id: Option<String>,
}

#[derive(Deserialize)]
pub struct DismissCandidateBody {
    pub path: String,
    pub expected_revision: Option<String>,
}

fn default_asset_register() -> String {
    "register".into()
}

pub(super) fn is_active_asset_target(store: &kernel_store::store::Store, dst: &str) -> bool {
    store
        .get_asset(dst)
        .ok()
        .flatten()
        .is_none_or(|a| !kernel_core::models::is_asset_inactive(&a.verification_status))
}

pub(crate) use crate::skill_push::inactive_asset_error_message;

pub(super) fn authorize_asset_in_scope(
    state: &AppState,
    auth_cap: &CallerReadCap,
    asset: &AssetRecord,
) -> HandlerResult<()> {
    auth_cap
        .ensure_entity_in_scope(&state.store, "asset", &asset.id, &asset.scope_id)
        .map_err(|e| Box::new(control_plane_err_resp(e)))
}

pub(super) fn authorize_memory_links(
    state: &AppState,
    auth_cap: &CallerReadCap,
    link_memory_ids: &[String],
) -> HandlerResult<()> {
    for mem_ref in link_memory_ids {
        let trimmed = mem_ref.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mem = state
            .store
            .get_memory(trimmed)
            .map_err(|e| Box::new(err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())))?;
        if let Some(m) = mem {
            auth_cap
                .ensure_entity_in_scope(&state.store, "memory", trimmed, &m.scope_id)
                .map_err(|e| Box::new(control_plane_err_resp(e)))?;
        }
    }
    Ok(())
}

pub(super) fn filter_linked_memory_keys(
    state: &AppState,
    graph: &kernel_store::graph::MemoryGraph,
    keys: &[String],
    scope_filter: &ScopeFilter,
) -> Vec<String> {
    if matches!(scope_filter, ScopeFilter::All) {
        return keys.to_vec();
    }
    keys.iter()
        .filter(|k| {
            graph.nodes_by_key.get(*k).is_some_and(|n| {
                scope_filter.matches(&state.store.resolve_canonical_scope(&n.scope_id))
            })
        })
        .cloned()
        .collect()
}

pub(crate) struct AssetLifecycleParams<'a> {
    pub next_status: &'a str,
    pub reason: Option<&'a str>,
    pub replaced_by: Option<&'a str>,
    pub precond: &'a WritePrecondition,
}

fn build_asset_lifecycle_upsert_op(
    fresh: AssetRecord,
    next_status: &str,
    clean_reason: Option<&str>,
    clean_replaced: Option<&str>,
    explicit_rev: Option<&str>,
) -> anyhow::Result<(String, kernel_store::RevisionCheck, OpPayload)> {
    let now = now_utc_rfc3339();
    let expected_revision = explicit_rev
        .map(ToString::to_string)
        .unwrap_or_else(|| fresh.revision.clone());
    let chk = kernel_store::RevisionCheck {
        target: kernel_store::RevisionTarget::Asset(fresh.id.clone()),
        expected_revision,
    };
    let op = build_dataset_upsert_op(
        Some(&fresh),
        DatasetCommand::SetLifecycle(DatasetLifecycleChange {
            next_status: next_status.to_string(),
            reason: clean_reason.map(ToString::to_string),
            replaced_by: clean_replaced.map(ToString::to_string),
        }),
        &now,
    )?;
    Ok((fresh.scope_id, chk, op))
}

fn commit_asset_lifecycle_once(
    state: &AppState,
    actor: kernel_core::ops::ActorRef,
    asset_id: &str,
    auth_cap: &CallerReadCap,
    next_status: &str,
    clean_reason: Option<&str>,
    clean_replaced: Option<&str>,
    exp_rev: Option<&str>,
) -> anyhow::Result<(AssetRecord, bool)> {
    let fresh = state
        .store
        .get_asset(asset_id)?
        .ok_or_else(|| anyhow::anyhow!("asset not found during lifecycle transition: {asset_id}"))?;
    auth_cap
        .ensure_entity_in_scope(&state.store, "asset", asset_id, &fresh.scope_id)
        .map_err(|e| match e {
            ControlPlaneError::Forbidden(msg) => {
                anyhow::Error::new(kernel_core::error::CoreError::Forbidden(msg))
            }
            other => anyhow::anyhow!("{}", other),
        })?;
    let (scope_id, chk, op) =
        build_asset_lifecycle_upsert_op(fresh, next_status, clean_reason, clean_replaced, exp_rev)?;
    let mut outcome =
        state
            .store
            .commit_ops_checked_with_outcome(actor, Some(&scope_id), vec![op], &chk)?;
    let changed = outcome.assets.iter().any(|a| a.changed);
    let canonical_id = outcome
        .canonical_asset_id(asset_id)
        .unwrap_or(asset_id)
        .to_string();
    let committed = outcome
        .asset_records
        .remove(&canonical_id)
        .or_else(|| outcome.asset_records.remove(asset_id))
        .filter(|_| changed)
        .ok_or_else(|| {
            kernel_core::error::CoreError::Conflict(format!(
                "lifecycle transition for '{asset_id}' was superseded by a newer revision or tombstone"
            ))
        })?;
    Ok((committed, changed))
}

pub(super) fn map_asset_commit_err(
    store: &kernel_store::Store,
    auth_cap: &CallerReadCap,
    asset_id: &str,
    err: anyhow::Error,
) -> Response {
    if err
        .downcast_ref::<kernel_store::RevisionConflictError>()
        .is_some()
    {
        return match store.get_asset(asset_id) {
            Ok(Some(a)) => {
                if let Err(forb) =
                    auth_cap.ensure_entity_in_scope(store, "asset", asset_id, &a.scope_id)
                {
                    return control_plane_err_resp(forb);
                }
                control_plane_err_resp(ControlPlaneError::from_commit_error(err, json!(Some(a))))
            }
            Ok(None) => control_plane_err_resp(ControlPlaneError::from_commit_error(
                err,
                json!(None::<AssetRecord>),
            )),
            Err(lookup_err) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, lookup_err.to_string()),
        };
    }
    control_plane_err_resp(ControlPlaneError::from_commit_error(
        err,
        serde_json::Value::Null,
    ))
}

pub(crate) fn apply_asset_lifecycle_transition(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    asset: AssetRecord,
    auth_cap: &CallerReadCap,
    params: AssetLifecycleParams<'_>,
) -> HandlerResult<(AssetRecord, bool)> {
    authorize_asset_in_scope(state, auth_cap, &asset)?;
    let mut clean_reason = params
        .reason
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let mut clean_replaced = params
        .replaced_by
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    guard_opt_mut(state, &mut clean_reason)?;
    guard_opt_mut(state, &mut clean_replaced)?;
    let explicit_rev = params.precond.to_optional_revision();

    let asset_id = asset.id.clone();
    let actor = req_ctx.actor("api");
    let _skill_guard = state
        .skill_fs_lock
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (updated, changed) =
        super::request_ctx::commit_with_implicit_cas(explicit_rev.as_deref(), |exp_rev| {
            commit_asset_lifecycle_once(
                state,
                actor.clone(),
                &asset_id,
                auth_cap,
                params.next_status,
                clean_reason.as_deref(),
                clean_replaced.as_deref(),
                exp_rev,
            )
        })
        .map_err(|e| Box::new(map_asset_commit_err(&state.store, auth_cap, &asset_id, e)))?;
    let cache_purged = maybe_purge_inactive_skill_cache(state, &updated);
    if changed {
        req_ctx.mark_persisted(state);
        state.emit(
            "asset_updated",
            &updated.id,
            None,
            Some(updated.revision.clone()),
        );
    }
    Ok((updated, cache_purged))
}

fn maybe_purge_inactive_skill_cache(state: &AppState, updated: &AssetRecord) -> bool {
    if !kernel_core::models::is_asset_inactive(&updated.verification_status)
        || (updated.kind != "skill" && !updated.uri.starts_with("skill://"))
    {
        return false;
    }
    let mat_dir = resolve_materialized_skill_dir(state.store.cache_dir(), &updated.uri, &updated.id);
    if !kernel_core::skill_bundle::is_owned_skill_cache_dir(&mat_dir, &updated.uri) {
        return false;
    }
    match kernel_core::skill_bundle::ensure_skill_cache_writable(
        state.store.cache_dir(),
        &updated.uri,
        &updated.id,
        &updated.schema,
    ) {
        Ok(()) => std::fs::remove_dir_all(&mat_dir).is_ok(),
        Err(err) => {
            let reason = match err {
                kernel_core::error::CoreError::Conflict(_) => "dirty_or_duplicate_cache",
                kernel_core::error::CoreError::Validation(_) => "non_inline_skill",
                _ => "io_error",
            };
            tracing::warn!(
                "preserving local skill cache for '{}' during lifecycle transition to '{}' (reason={})",
                updated.id,
                updated.verification_status,
                reason
            );
            false
        }
    }
}

pub(super) fn asset_link_edge_kind(kind: &str, uri: &str) -> EdgeKind {
    if kind == "skill" || uri.starts_with("skill://") {
        EdgeKind::RoutesSkill
    } else {
        EdgeKind::GovernsAsset
    }
}

pub(super) const MAX_CLASSIFY_BATCH_ASSETS: usize = 500;

pub(super) fn existing_virtual_folders(
    state: &AppState,
    scope_filter: &ScopeFilter,
) -> Vec<String> {
    list_existing_virtual_folders(&state.store, scope_filter).unwrap_or_default()
}

pub(super) fn build_asset_tree_payload(
    state: &AppState,
    query: Option<&str>,
    kind: Option<&str>,
    exclude_skills: bool,
    include_inactive: bool,
    scope_filter: &ScopeFilter,
) -> HandlerResult<Value> {
    let core = build_asset_tree_core(
        &state.store,
        query,
        kind,
        exclude_skills,
        include_inactive,
        scope_filter,
    )
    .map_err(|e| Box::new(control_plane_err_resp(e)))?;
    let graph = state.store.graph();
    let (live_cfg, live_creds) = state.store.live_config_and_credentials();
    let mut linked_by_uri: HashMap<String, Vec<String>> = HashMap::new();
    let mut health_by_id: HashMap<String, Value> = HashMap::new();
    for a in &core.assets {
        if let Some(mems) = graph.by_asset_uri.get(&a.uri.to_lowercase()) {
            let filtered = filter_linked_memory_keys(state, &graph, mems, scope_filter);
            if !filtered.is_empty() {
                linked_by_uri.insert(a.uri.clone(), filtered);
            }
        }
        let health =
            crate::asset_store::inspect_unified_asset_health(&state.store, &live_cfg, &live_creds, a);
        health_by_id.insert(a.id.clone(), json!(health));
    }
    let pending_candidates_count = kernel_app::dataset::list_asset_candidates_with_folders(
        &state.store,
        Some("pending"),
        200,
        scope_filter,
    )
    .map_err(|e| Box::new(control_plane_err_resp(e)))?
    .total;
    Ok(json!({
        "root": core.root,
        "folders": core.folders,
        "total_assets": core.total_assets,
        "unclassified_count": core.unclassified_count,
        "pending_candidates_count": pending_candidates_count,
        "linked_memories_by_uri": linked_by_uri,
        "health_by_id": health_by_id,
    }))
}

struct PreparedRenameFolder {
    from: String,
    to: String,
}

fn prepare_rename_folder(
    state: &AppState,
    rf: RenameFolderSpec,
) -> HandlerResult<Option<PreparedRenameFolder>> {
    let from = normalize_virtual_path(&rf.from);
    let to = normalize_virtual_path(&rf.to);
    if from.is_empty() || to.is_empty() {
        return Err(Box::new(err_resp(
            StatusCode::BAD_REQUEST,
            "rename_folder requires non-empty 'from' and 'to' paths",
        )));
    }
    let to = guard_text(state, &to)?;
    if from == to {
        return Ok(None);
    }
    Ok(Some(PreparedRenameFolder { from, to }))
}

fn prepare_classify_items(items: Vec<AssetClassifyItem>) -> HandlerResult<Vec<(String, String)>> {
    if items.len() > MAX_CLASSIFY_BATCH_ASSETS {
        return Err(Box::new(err_resp(
            StatusCode::BAD_REQUEST,
            format!(
                "classify accepts at most {} items per request",
                MAX_CLASSIFY_BATCH_ASSETS
            ),
        )));
    }
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let trimmed_id = item.asset_id.trim();
        if trimmed_id.is_empty() {
            return Err(Box::new(err_resp(
                StatusCode::BAD_REQUEST,
                "asset_id is required for classify items",
            )));
        }
        let norm_vp = normalize_virtual_path(&item.virtual_path);
        out.push((trimmed_id.to_string(), norm_vp));
    }
    Ok(out)
}

async fn resolve_classify_write_scope(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    requested_scope: Option<&str>,
    default_all_when_unscoped: bool,
) -> HandlerResult<ScopeFilter> {
    let req_clean = requested_scope.map(str::trim).filter(|s| !s.is_empty());
    let preset = if default_all_when_unscoped {
        kernel_app::common::ScopePreset::CollectionRead
    } else {
        kernel_app::common::ScopePreset::ScopedAction
    };
    let cap = req_ctx.resolve_scope_cap(state, preset, req_clean).await?;
    let ambient_cap = cap
        .ambient_read_cap(&state.store, true)
        .map_err(|e| Box::new(control_plane_err_resp(e)))?;
    let use_context_exact = req_clean.is_none()
        || req_clean.is_some_and(|s| matches!(s, "default" | "layered"));
    if use_context_exact && cap.source() != kernel_app::common::ScopeAuthoritySource::UnscopedAmbient
    {
        return Ok(cap.exact_active_scope_filter());
    }
    let narrowed_req = cap.read_cap().narrow_to_exact_project();
    match ambient_cap
        .intersect(&state.store, narrowed_req.filter())
        .map_err(|e| Box::new(control_plane_err_resp(e)))?
    {
        kernel_app::common::ScopeIntersection::Allowed(eff) => Ok(eff.filter().clone()),
        kernel_app::common::ScopeIntersection::Empty => Err(Box::new(err_resp(
            StatusCode::FORBIDDEN,
            format!(
                "requested classify scope '{}' is outside caller scope '{}'",
                narrowed_req.filter().display_label(),
                ambient_cap.filter().display_label()
            ),
        ))),
    }
}

struct PlannedClassifyBatch {
    updates: Vec<(AssetRecord, String)>,
    folder_membership_token: Option<String>,
}

fn insert_planned_classify_update(
    ordered_ids: &mut Vec<String>,
    plan: &mut HashMap<String, (AssetRecord, String)>,
    asset: AssetRecord,
    new_vp: String,
) -> HandlerResult<()> {
    let id = asset.id.clone();
    if !plan.contains_key(&id) {
        if ordered_ids.len() >= MAX_CLASSIFY_BATCH_ASSETS {
            return Err(Box::new(err_resp(
                StatusCode::BAD_REQUEST,
                format!(
                    "classify touches more than {} assets; narrow the folder path or scope",
                    MAX_CLASSIFY_BATCH_ASSETS
                ),
            )));
        }
        ordered_ids.push(id.clone());
    }
    plan.insert(id, (asset, new_vp));
    Ok(())
}

fn collect_rename_folder_plan(
    state: &AppState,
    scope_filter: &ScopeFilter,
    rf: &PreparedRenameFolder,
    ordered_ids: &mut Vec<String>,
    plan: &mut HashMap<String, (AssetRecord, String)>,
) -> anyhow::Result<HandlerResult<String>> {
    let scan = state.store.list_assets_for_folder_rename(
        scope_filter,
        &rf.from,
        MAX_CLASSIFY_BATCH_ASSETS,
    )?;
    if scan.truncated {
        return Ok(Err(Box::new(err_resp(
            StatusCode::BAD_REQUEST,
            format!(
                "rename_folder matches more than {} assets; narrow the folder path or scope",
                MAX_CLASSIFY_BATCH_ASSETS
            ),
        ))));
    }
    let token_refs: Vec<(&str, &str)> = scan
        .matches
        .iter()
        .map(|a| (a.id.as_str(), a.revision.as_str()))
        .collect();
    let folder_token = kernel_store::compute_folder_assets_state_token(&token_refs);
    let prefix = format!("{}/", rf.from);
    for asset in scan.matches {
        let eff = effective_virtual_path(&asset);
        let next_vp = if eff == rf.from {
            rf.to.clone()
        } else if let Some(rest) = eff.strip_prefix(&prefix) {
            format!("{}/{}", rf.to, rest)
        } else {
            continue;
        };
        if let Err(r) = insert_planned_classify_update(ordered_ids, plan, asset, next_vp) {
            return Ok(Err(r));
        }
    }
    Ok(Ok(folder_token))
}

fn build_classify_plan_once(
    state: &AppState,
    scope_filter: &ScopeFilter,
    rename_folder: Option<&PreparedRenameFolder>,
    normalized_items: &[(String, String)],
) -> anyhow::Result<HandlerResult<PlannedClassifyBatch>> {
    let mut ordered_ids: Vec<String> = Vec::new();
    let mut plan: HashMap<String, (AssetRecord, String)> = HashMap::new();
    let folder_membership_token = if let Some(rf) = rename_folder {
        match collect_rename_folder_plan(state, scope_filter, rf, &mut ordered_ids, &mut plan)? {
            Ok(tok) => Some(tok),
            Err(r) => return Ok(Err(r)),
        }
    } else {
        None
    };
    for (asset_key, norm_vp) in normalized_items {
        let Some(asset) = state.store.get_asset(asset_key)? else {
            return Ok(Err(Box::new(err_resp(
                StatusCode::NOT_FOUND,
                format!("asset not found: {}", asset_key),
            ))));
        };
        if !scope_filter.matches(&state.store.resolve_canonical_scope(&asset.scope_id)) {
            return Ok(Err(Box::new(err_resp(
                StatusCode::FORBIDDEN,
                format!(
                    "asset '{}' is outside caller scope '{}'",
                    asset_key,
                    scope_filter.display_label()
                ),
            ))));
        }
        let guarded_vp = match guard_text(state, norm_vp) {
            Ok(v) => v,
            Err(r) => return Ok(Err(r)),
        };
        if let Err(r) =
            insert_planned_classify_update(&mut ordered_ids, &mut plan, asset, guarded_vp)
        {
            return Ok(Err(r));
        }
    }
    let mut updates = Vec::with_capacity(ordered_ids.len());
    for id in ordered_ids {
        if let Some(entry) = plan.remove(&id) {
            updates.push(entry);
        }
    }
    Ok(Ok(PlannedClassifyBatch {
        updates,
        folder_membership_token,
    }))
}

fn commit_classify_batch_once(
    state: &AppState,
    actor: kernel_core::ops::ActorRef,
    scope_filter: &ScopeFilter,
    rename_folder: Option<&PreparedRenameFolder>,
    normalized_items: &[(String, String)],
) -> anyhow::Result<HandlerResult<Vec<(String, Option<String>)>>> {
    let planned =
        match build_classify_plan_once(state, scope_filter, rename_folder, normalized_items)? {
            Ok(p) => p,
            Err(resp) => return Ok(Err(resp)),
        };
    if planned.updates.is_empty() {
        return Ok(Ok(Vec::new()));
    }
    let now = now_utc_rfc3339();
    let mut scoped_ops = Vec::with_capacity(planned.updates.len());
    let mut rev_checks = Vec::with_capacity(planned.updates.len() + 1);
    if let (Some(rf), Some(tok)) = (rename_folder, planned.folder_membership_token) {
        rev_checks.push(kernel_store::RevisionCheck {
            target: kernel_store::RevisionTarget::AssetFolderScope {
                scope_filter: scope_filter.clone(),
                from_folder: rf.from.clone(),
            },
            expected_revision: tok,
        });
    }
    let mut planned_ids = Vec::with_capacity(planned.updates.len());
    for (asset, new_vp) in planned.updates {
        let mut next_desc = asset.descriptor.clone();
        next_desc.virtual_path = new_vp;
        rev_checks.push(kernel_store::RevisionCheck {
            target: kernel_store::RevisionTarget::Asset(asset.id.clone()),
            expected_revision: asset.revision.clone(),
        });
        let op = build_dataset_upsert_op(
            Some(&asset),
            DatasetCommand::Describe(DatasetDescribePatch {
                title: None,
                description: None,
                descriptor: Some(next_desc),
                tags: None,
                derived_from: None,
            }),
            &now,
        )?;
        planned_ids.push(asset.id);
        scoped_ops.push((asset.scope_id, op));
    }
    let outcome = state
        .store
        .commit_scoped_ops_checked_many_with_outcome(actor, scoped_ops, &rev_checks)?;
    let mut committed = Vec::with_capacity(planned_ids.len());
    for (planned_id, receipt) in planned_ids.into_iter().zip(outcome.assets.iter()) {
        if !receipt.changed {
            continue;
        }
        let cid = outcome
            .canonical_asset_id(&planned_id)
            .unwrap_or(&planned_id)
            .to_string();
        let rev = outcome.asset_record(&cid).map(|a| a.revision.clone());
        committed.push((cid, rev));
    }
    Ok(Ok(committed))
}

pub(super) async fn classify_assets_inner(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    cmd: AssetClassifyCommand,
    default_all_when_unscoped: bool,
) -> Response {
    if cmd.items.is_empty() && cmd.rename_folder.is_none() {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "classify requires 'items' (or asset_id + virtual_path) or 'rename_folder'",
        );
    }
    let rename_folder = match cmd.rename_folder {
        Some(rf) => match prepare_rename_folder(state, rf) {
            Ok(v) => v,
            Err(r) => return *r,
        },
        None => None,
    };
    let normalized_items = match prepare_classify_items(cmd.items) {
        Ok(v) => v,
        Err(r) => return *r,
    };
    let scope_filter = match resolve_classify_write_scope(
        state,
        req_ctx,
        cmd.scope_id.as_deref(),
        default_all_when_unscoped,
    )
    .await
    {
        Ok(f) => f,
        Err(r) => return *r,
    };
    let actor = req_ctx.actor("api");
    let committed = match super::request_ctx::commit_with_implicit_cas(None, |_| {
        commit_classify_batch_once(
            state,
            actor.clone(),
            &scope_filter,
            rename_folder.as_ref(),
            &normalized_items,
        )
    }) {
        Ok(Ok(v)) => v,
        Ok(Err(r)) => return *r,
        Err(e) => {
            return control_plane_err_resp(ControlPlaneError::from_commit_error(e, Value::Null));
        }
    };
    let mut updated_ids = Vec::with_capacity(committed.len());
    for (canonical_id, rev) in committed {
        state.emit("asset_updated", &canonical_id, None, rev);
        updated_ids.push(canonical_id);
    }
    if !updated_ids.is_empty() {
        req_ctx.mark_persisted(state);
    }
    Json(json!({
        "status": "ok",
        "updated_count": updated_ids.len(),
        "updated_ids": updated_ids,
    }))
    .into_response()
}
