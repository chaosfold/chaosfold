use super::asset_commands::{
    first_non_empty_trimmed, AssetAccessCommand, AssetCandidatesCommand, AssetDescribeCommand,
    AssetDiscoverCommand, AssetDismissCandidateCommand, AssetLifecycleCommand,
    AssetListObjectsCommand,
};
use super::assets::{
    apply_asset_lifecycle_transition, asset_link_edge_kind, authorize_asset_in_scope,
    authorize_memory_links, filter_linked_memory_keys, inactive_asset_error_message,
    AssetLifecycleParams,
};
use super::request_ctx::{
    commit_with_implicit_cas, control_plane_err_resp, err_resp, guard_fields_mut,
    DaemonRequestContext, HandlerResult,
};
use crate::external_assets::{list_asset_objects, validate_relative_subpath};
use crate::state::AppState;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_app::common::{CallerReadCap, ControlPlaneError, ScopePreset};
use kernel_app::dataset::{dismiss_asset_candidate_with_cap, list_asset_candidates_with_folders};
use kernel_core::error::CoreError;
use kernel_core::models::{now_utc_rfc3339, AssetDescriptor, AssetRecord};
use kernel_core::ops::OpPayload;
use kernel_core::scope::ScopeFilter;
use kernel_core::skill_bundle::{has_inline_skill_content, materialize_skill_bundle};
use kernel_store::dataset::{build_dataset_upsert_op, DatasetCommand, DatasetDescribePatch};
use serde_json::{json, Value};
use std::collections::HashMap;

fn build_describe_asset_ops(
    state: &AppState,
    asset: AssetRecord,
    req: AssetDescribeCommand,
) -> HandlerResult<(String, String, String, Vec<OpPayload>)> {
    let mut next_title = req.title.unwrap_or(asset.title.clone());
    let mut next_desc = req.description.unwrap_or(asset.description.clone());
    let mut next_when = req.when_to_use.unwrap_or(asset.descriptor.when_to_use.clone());
    let mut next_not_for = req.not_for.unwrap_or(asset.descriptor.not_for.clone());
    let mut next_access = req
        .access_recipe
        .unwrap_or(asset.descriptor.access_recipe.clone());
    let mut next_coverage = req.coverage.unwrap_or(asset.descriptor.coverage.clone());
    let mut next_vp = req
        .virtual_path
        .unwrap_or(asset.descriptor.virtual_path.clone());
    guard_fields_mut(
        state,
        &mut [
            &mut next_title,
            &mut next_desc,
            &mut next_when,
            &mut next_not_for,
            &mut next_access,
            &mut next_coverage,
            &mut next_vp,
        ],
    )?;
    let next_descriptor = AssetDescriptor {
        granularity: req
            .granularity
            .unwrap_or(asset.descriptor.granularity.clone()),
        catalog_status: String::new(),
        when_to_use: next_when,
        not_for: next_not_for,
        aliases: req.aliases.unwrap_or(asset.descriptor.aliases.clone()),
        entities: req.entities.unwrap_or(asset.descriptor.entities.clone()),
        access_recipe: next_access,
        coverage: next_coverage,
        virtual_path: next_vp,
    }
    .normalized(&asset.kind, asset.object_count, &next_desc);
    let next_tags = req.tags.unwrap_or_else(|| asset.tags.clone());
    let next_derived = req.derived_from.unwrap_or(asset.derived_from.clone());
    let desc_link_kind = asset_link_edge_kind(&asset.kind, &asset.uri);
    let asset_id = asset.id.clone();
    let asset_uri = asset.uri.clone();
    let asset_scope = asset.scope_id.clone();
    let describe_op = build_dataset_upsert_op(
        Some(&asset),
        DatasetCommand::Describe(DatasetDescribePatch {
            title: Some(next_title),
            description: Some(next_desc),
            descriptor: Some(next_descriptor),
            tags: Some(next_tags),
            derived_from: Some(next_derived),
        }),
        &now_utc_rfc3339(),
    )
    .map_err(|e| Box::new(err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())))?;
    let mut ops = vec![describe_op];
    for mem_key in &req.link_memory_ids {
        ops.push(OpPayload::EdgeAdd {
            src_id: mem_key.clone(),
            kind: desc_link_kind,
            dst_id: asset_uri.clone(),
        });
    }
    Ok((asset_id, asset_uri, asset_scope, ops))
}

async fn resolve_asset_action_cap(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    requested_scope: Option<&str>,
) -> HandlerResult<CallerReadCap> {
    let cap = req_ctx
        .resolve_scope_cap(state, ScopePreset::ScopedAction, requested_scope)
        .await?;
    cap.effective_authority_cap(&state.store)
        .map_err(|e| Box::new(control_plane_err_resp(e)))
}

fn collect_scoped_linked_memory_summaries(
    state: &AppState,
    asset_uri: &str,
    auth_cap: &CallerReadCap,
) -> Vec<Value> {
    let g = state.store.graph();
    g.by_asset_uri
        .get(&asset_uri.to_lowercase())
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter_map(|k| g.nodes_by_key.get(k))
        .filter(|m| auth_cap.matches(&state.store.resolve_canonical_scope(&m.scope_id)))
        .map(|m| json!({ "key": m.key, "title": m.title, "description": m.description }))
        .collect()
}

fn resolve_and_authorize_describe_target(
    state: &AppState,
    auth_cap: &CallerReadCap,
    req: &AssetDescribeCommand,
) -> anyhow::Result<HandlerResult<AssetRecord>> {
    let req_id = req.asset_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let req_uri = req.uri.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let (lookup_label, asset) = match (req_id, req_uri) {
        (Some(id), _) if id.contains("://") => (id, state.store.get_asset_by_uri(id)?),
        (Some(id), _) => (id, state.store.get_asset_by_id(id)?),
        (None, Some(uri)) => (uri, state.store.get_asset_by_uri(uri)?),
        (None, None) => ("", None),
    };
    let Some(asset) = asset else {
        return Ok(Err(Box::new(err_resp(
            StatusCode::NOT_FOUND,
            format!("asset not found: {}", lookup_label),
        ))));
    };
    if let Err(resp) = authorize_asset_in_scope(state, auth_cap, &asset) {
        return Ok(Err(resp));
    }
    if let Err(resp) = authorize_memory_links(state, auth_cap, &req.link_memory_ids) {
        return Ok(Err(resp));
    }
    if let (Some(id), Some(uri)) = (req_id, req_uri) {
        if asset.uri != uri {
            return Ok(Err(Box::new(err_resp(
                StatusCode::BAD_REQUEST,
                format!(
                    "cannot mutate immutable asset URI '{}' to '{}' on existing asset '{}'",
                    asset.uri, uri, id
                ),
            ))));
        }
    }
    Ok(Ok(asset))
}

fn attempt_describe_asset(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    auth_cap: &CallerReadCap,
    req: AssetDescribeCommand,
    explicit_rev: Option<&str>,
) -> anyhow::Result<HandlerResult<(String, String, Option<AssetRecord>, bool)>> {
    let has_links = !req.link_memory_ids.is_empty();
    let asset = match resolve_and_authorize_describe_target(state, auth_cap, &req)? {
        Ok(a) => a,
        Err(resp) => return Ok(Err(resp)),
    };
    let sec = state.store.live_security();
    if let Ok(sanitized_uri) = sec.secret_guard.apply(&asset.uri, &sec.config.redact_mode) {
        if sanitized_uri != asset.uri {
            return Ok(Err(Box::new(err_resp(
                StatusCode::BAD_REQUEST,
                format!(
                    "cannot describe asset '{}' because current redaction policy would mutate immutable URI '{}'",
                    asset.id, asset.uri
                ),
            ))));
        }
    }
    let expected_revision = explicit_rev
        .map(ToString::to_string)
        .unwrap_or_else(|| asset.revision.clone());
    let (asset_id, asset_uri, asset_scope, ops) = match build_describe_asset_ops(state, asset, req) {
        Ok(v) => v,
        Err(r) => return Ok(Err(r)),
    };
    let rev_check = kernel_store::RevisionCheck {
        target: kernel_store::RevisionTarget::Asset(asset_id.clone()),
        expected_revision,
    };
    let mut outcome = state.store.commit_ops_checked_with_outcome(
        req_ctx.actor("api"), Some(&asset_scope), ops, &rev_check,
    )?;
    let asset_changed = outcome.assets.iter().any(|a| a.changed);
    let changed = asset_changed || has_links;
    let canonical_id = outcome.canonical_asset_id(&asset_id).unwrap_or(&asset_id).to_string();
    // SEAM_04: Return the authoritative `AssetRecord` captured inside the committing transaction
    // rather than rereading `get_asset` after releasing the write lock.
    let committed = outcome
        .asset_records
        .remove(&canonical_id)
        .or_else(|| outcome.asset_records.remove(&asset_id))
        .or_else(|| outcome.asset_records.remove(&asset_uri));
    if !asset_changed || committed.is_none() {
        return Ok(Err(Box::new(err_resp(
            StatusCode::CONFLICT,
            format!("asset update for '{asset_uri}' was superseded by a newer revision or tombstone"),
        ))));
    }
    Ok(Ok((canonical_id, asset_uri, committed, changed)))
}

pub(super) async fn asset_action_describe(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    cmd: AssetDescribeCommand,
) -> Response {
    let eff_cap = match resolve_asset_action_cap(state, req_ctx, None).await {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let key = first_non_empty_trimmed(cmd.asset_id.clone(), cmd.uri.clone());
    let explicit_rev = cmd.precondition.to_optional_revision();
    let (asset_id, asset_uri, updated, changed) =
        match commit_with_implicit_cas(explicit_rev.as_deref(), |exp_rev| {
            attempt_describe_asset(state, req_ctx, &eff_cap, cmd.clone(), exp_rev)
        }) {
            Ok(Ok(v)) => v,
            Ok(Err(r)) => return *r,
            Err(e) => {
                let current = key
                    .as_deref()
                    .and_then(|k| state.store.get_asset(k).ok().flatten())
                    .filter(|a| {
                        eff_cap.matches(&state.store.resolve_canonical_scope(&a.scope_id))
                    })
                    .map(|a| json!(a))
                    .unwrap_or(Value::Null);
                return control_plane_err_resp(ControlPlaneError::from_commit_error(e, current));
            }
        };
    let linked_memories = collect_scoped_linked_memory_summaries(state, &asset_uri, &eff_cap);
    if changed {
        req_ctx.mark_persisted(state);
        state.emit(
            "asset_updated",
            &asset_id,
            None,
            updated.as_ref().map(|a| a.revision.clone()),
        );
    }
    Json(json!({
        "status": "ok",
        "asset": updated,
        "linked_memories": linked_memories,
    }))
    .into_response()
}

pub(super) async fn asset_action_candidates(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    cmd: &AssetCandidatesCommand,
) -> Response {
    let eff_cap = match resolve_asset_action_cap(state, req_ctx, cmd.scope_id.as_deref()).await {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    match list_asset_candidates_with_folders(
        &state.store,
        cmd.status.as_deref(),
        cmd.limit,
        eff_cap.filter(),
    ) {
        Ok(res) => Json(json!({
            "candidates": res.candidates,
            "total": res.total,
            "existing_folders": res.existing_folders,
        }))
        .into_response(),
        Err(err) => control_plane_err_resp(err),
    }
}

fn load_asset_or_resp(
    state: &AppState,
    key: &str,
) -> std::result::Result<AssetRecord, Box<Response>> {
    match state.store.get_asset(key) {
        Ok(Some(asset)) => Ok(asset),
        Ok(None) => Err(Box::new(err_resp(
            StatusCode::NOT_FOUND,
            format!("asset not found: {}", key),
        ))),
        Err(e) => Err(Box::new(err_resp(
            StatusCode::INTERNAL_SERVER_ERROR,
            e.to_string(),
        ))),
    }
}

pub(super) async fn asset_action_dismiss_candidate(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    cmd: &AssetDismissCandidateCommand,
) -> Response {
    let eff_cap = match resolve_asset_action_cap(state, req_ctx, None).await {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    match dismiss_asset_candidate_with_cap(&state.store, &cmd.path, &eff_cap) {
        Ok(dismissed) => Json(json!({ "status": "ok", "dismissed": dismissed })).into_response(),
        Err(err) => control_plane_err_resp(err),
    }
}

pub(super) async fn asset_action_list_objects(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    cmd: AssetListObjectsCommand,
) -> Response {
    let eff_cap = match resolve_asset_action_cap(state, req_ctx, None).await {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let asset = match load_asset_or_resp(state, &cmd.key) {
        Ok(a) => a,
        Err(resp) => return *resp,
    };
    if let Err(resp) = authorize_asset_in_scope(state, &eff_cap, &asset) {
        return *resp;
    }
    let (live_cfg, live_creds) = state.store.live_config_and_credentials();
    match list_asset_objects(&live_cfg, &live_creds, &asset, cmd.prefix.as_deref(), cmd.limit).await {
        Ok(objects) => Json(json!({
            "asset_id": asset.id,
            "uri": asset.uri,
            "count": objects.len(),
            "objects": objects,
        }))
        .into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

pub(super) async fn asset_action_discover(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    cmd: &AssetDiscoverCommand,
) -> Response {
    let eff_cap = match resolve_asset_action_cap(state, req_ctx, cmd.scope_id.as_deref()).await {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let exclude_kind = (cmd.exclude_skills && cmd.kind.is_none()).then_some("skill");
    let list = match state.store.list_assets_filtered_excluding_kind(
        cmd.query.as_deref(),
        cmd.kind.as_deref(),
        exclude_kind,
        50,
        eff_cap.filter(),
        cmd.include_inactive,
    ) {
        Ok(items) => items,
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    let graph = state.store.graph();
    let mut linked_by_uri: HashMap<String, Vec<String>> = HashMap::new();
    let mut needs_description_count = 0usize;
    for a in &list {
        if a.descriptor.catalog_status != "described" {
            needs_description_count += 1;
        }
        if let Some(mems) = graph.by_asset_uri.get(&a.uri.to_lowercase()) {
            let filtered = filter_linked_memory_keys(state, &graph, mems, eff_cap.filter());
            if !filtered.is_empty() {
                linked_by_uri.insert(a.uri.clone(), filtered);
            }
        }
    }
    Json(json!({
        "assets": list,
        "linked_memories_by_uri": linked_by_uri,
        "needs_description_count": needs_description_count,
    }))
    .into_response()
}

async fn access_materialize_asset(
    state: &AppState,
    asset: AssetRecord,
    clean_sub: &str,
    health: Value,
    linked_memories: Vec<Value>,
) -> Response {
    if let Some(msg) = inactive_asset_error_message(&asset) {
        return err_resp(StatusCode::CONFLICT, msg);
    }
    if has_inline_skill_content(&asset.schema) {
        let locked_res = {
            let _skill_guard = state
                .skill_fs_lock
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let fresh = match load_asset_or_resp(state, &asset.id) {
                Ok(a) => a,
                Err(resp) => return *resp,
            };
            if let Some(msg) = inactive_asset_error_message(&fresh) {
                return err_resp(StatusCode::CONFLICT, msg);
            }
            materialize_skill_bundle(
                state.store.cache_dir(),
                &fresh.uri,
                &fresh.id,
                &fresh.schema,
                clean_sub,
            )
            .map(|mat| (fresh, mat))
        };
        let (fresh_asset, mat) = match locked_res {
            Ok(pair) => pair,
            Err(CoreError::NotFound(msg)) => return err_resp(StatusCode::NOT_FOUND, msg),
            Err(CoreError::Conflict(msg)) => return err_resp(StatusCode::CONFLICT, msg),
            Err(e) => return err_resp(StatusCode::BAD_REQUEST, e.to_string()),
        };
        return Json(json!({
            "asset": fresh_asset,
            "local_path": mat.local_path,
            "local_dir": mat.local_dir,
            "entry_path": mat.entry_path,
            "materialized": true,
            "cache_hit": mat.cache_hit,
            "bundle_blake3": mat.bundle_blake3,
            "files": mat.files,
            "health": health,
            "linked_memories": linked_memories,
            "next_hint": "Skill bundle materialized to local cache. Read entry_path (SKILL.md) and execute scripts directly from local_dir."
        }))
        .into_response();
    }
    match crate::asset_store::resolve_local_asset_path_for_access(state, &asset, clean_sub, true)
        .await
    {
        Ok(Some(mat_path)) => Json(json!({
            "asset": asset,
            "local_path": mat_path.local_path,
            "materialized": mat_path.materialized,
            "cache_hit": mat_path.cache_hit,
            "health": health,
            "linked_memories": linked_memories,
        }))
        .into_response(),
        Ok(None) => err_resp(
            StatusCode::BAD_REQUEST,
            format!(
                "asset '{}' has no inline bundle or reachable local/Data Plane file to materialize",
                asset.uri
            ),
        ),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

pub(super) async fn asset_action_access(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    cmd: AssetAccessCommand,
) -> Response {
    let eff_cap = match resolve_asset_action_cap(state, req_ctx, None).await {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let asset = match load_asset_or_resp(state, &cmd.key) {
        Ok(a) => a,
        Err(resp) => return *resp,
    };
    if let Err(resp) = authorize_asset_in_scope(state, &eff_cap, &asset) {
        return *resp;
    }
    let clean_sub = match validate_relative_subpath(cmd.subpath.as_deref().unwrap_or("")) {
        Ok(s) => s,
        Err(e) => return err_resp(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let linked_memories = collect_scoped_linked_memory_summaries(state, &asset.uri, &eff_cap);
    let (live_cfg, live_creds) = state.store.live_config_and_credentials();
    let health = json!(crate::asset_store::inspect_unified_asset_health(
        &state.store,
        &live_cfg,
        &live_creds,
        &asset,
    ));

    if cmd.materialize {
        return access_materialize_asset(state, asset, &clean_sub, health, linked_memories).await;
    }
    let has_inline = has_inline_skill_content(&asset.schema);
    let local_path = match crate::asset_store::resolve_local_asset_path_for_access(
        state, &asset, &clean_sub, false,
    )
    .await
    {
        Ok(Some(m)) => Some(m.local_path.to_string_lossy().to_string()),
        Ok(None) => None,
        Err(e) => return err_resp(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let next_hint = if local_path.is_none() && has_inline {
        format!(
            "Portable inline skill bundle ready. Run `chaosfold asset access {} --materialize` to hydrate SKILL.md and companion scripts into local cache.",
            asset.uri
        )
    } else if local_path.is_none() && kernel_core::models::is_structured_data_uri(&asset.uri) {
        format!(
            "Dataset '{}' is stored in Personal Data Plane. Run `chaosfold data get {} --materialize-path` or `chaosfold asset access {} --materialize` to stage it locally.",
            asset.uri, asset.uri, asset.uri
        )
    } else {
        "Review linked_memories for data conventions/pitfalls. Original local/remote files remain untouched in place; persist derived tables via `chaosfold data put` or SQL views via `chaosfold view put`.".to_string()
    };
    Json(json!({
        "asset": asset,
        "local_path": local_path,
        "health": health,
        "linked_memories": linked_memories,
        "next_hint": next_hint
    }))
    .into_response()
}

pub(super) async fn asset_action_lifecycle(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    cmd: AssetLifecycleCommand,
) -> Response {
    let eff_cap = match resolve_asset_action_cap(state, req_ctx, None).await {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let key = cmd.key.as_str();
    let asset = match state.store.get_asset(key) {
        Ok(Some(a)) => Some(a),
        Ok(None) => match state.store.resolve_skill_asset(key, eff_cap.filter()) {
            Ok(Some(a)) => Some(a),
            Ok(None) => match state.store.resolve_skill_asset(key, &ScopeFilter::All) {
                Ok(opt) => opt,
                Err(e)
                    if matches!(
                        e.downcast_ref::<CoreError>(),
                        Some(CoreError::Conflict(_))
                    ) =>
                {
                    return err_resp(
                        StatusCode::FORBIDDEN,
                        format!(
                            "asset '{}' is outside caller scope '{}'",
                            key,
                            eff_cap.filter().display_label()
                        ),
                    );
                }
                Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
            },
            Err(e) if matches!(e.downcast_ref::<CoreError>(), Some(CoreError::Conflict(_))) => {
                return err_resp(StatusCode::CONFLICT, e.to_string());
            }
            Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        },
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    let Some(asset) = asset else {
        return err_resp(StatusCode::NOT_FOUND, format!("asset not found: {}", key));
    };
    if let Err(resp) = authorize_asset_in_scope(state, &eff_cap, &asset) {
        return *resp;
    }
    let next_status = cmd.action.next_status();
    let (updated, cache_purged) = match apply_asset_lifecycle_transition(
        state,
        req_ctx,
        asset,
        &eff_cap,
        AssetLifecycleParams {
            next_status,
            reason: cmd.reason.as_deref(),
            replaced_by: cmd.replaced_by.as_deref(),
            precond: &cmd.precondition,
        },
    ) {
        Ok(pair) => pair,
        Err(resp) => return *resp,
    };
    Json(json!({
        "status": "ok",
        "asset": updated,
        "lifecycle_status": updated.verification_status,
        "cache_purged": cache_purged,
    }))
    .into_response()
}
