use super::assets::{
    apply_asset_lifecycle_transition, asset_link_edge_kind, existing_virtual_folders,
    inactive_asset_error_message, AssetManageBody,
};
use super::request_ctx::{
    actor_from_headers, commit_with_implicit_cas, err_resp, guard_fields_mut,
    if_match_from_headers, mark_persisted_from_headers, resolve_read_scope,
    revision_conflict_resp, HandlerResult,
};
use crate::external_assets::{list_asset_objects, validate_relative_subpath};
use crate::state::AppState;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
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
    req: AssetManageBody,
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
    let next_tags = if req.tags.is_empty() {
        asset.tags.clone()
    } else {
        req.tags
    };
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

fn attempt_describe_asset(
    state: &AppState,
    headers: &HeaderMap,
    req: AssetManageBody,
    explicit_rev: Option<&str>,
) -> anyhow::Result<HandlerResult<(String, String)>> {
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
    state.store.commit_ops_checked(
        actor_from_headers(headers, "api"),
        Some(&asset_scope),
        ops,
        Some(&rev_check),
    )?;
    Ok(Ok((asset_id, asset_uri)))
}

pub(super) fn asset_action_describe(
    state: &AppState,
    headers: &HeaderMap,
    req: AssetManageBody,
) -> Response {
    let key = req
        .asset_id
        .clone()
        .or_else(|| req.uri.clone())
        .unwrap_or_default();
    let explicit_rev = req
        .expected_revision
        .clone()
        .or_else(|| if_match_from_headers(headers));
    let (asset_id, asset_uri) = match commit_with_implicit_cas(explicit_rev.as_deref(), |exp_rev| {
        attempt_describe_asset(state, headers, req.clone(), exp_rev)
    }) {
        Ok(Ok(v)) => v,
        Ok(Err(r)) => return *r,
        Err(e) => {
            if let Some(resp) =
                revision_conflict_resp(&e, json!(state.store.get_asset(&key).ok().flatten()))
            {
                return resp;
            }
            return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
        }
    };
    let updated = state.store.get_asset(&asset_id).ok().flatten();
    let g = state.store.graph();
    let linked_memories: Vec<Value> = g
        .by_asset_uri
        .get(&asset_uri.to_lowercase())
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter_map(|k| g.nodes_by_key.get(k))
        .map(|m| json!({ "key": m.key, "title": m.title, "description": m.description }))
        .collect();
    mark_persisted_from_headers(state, headers);
    state.emit("asset_updated", &asset_id, None, None);
    Json(json!({
        "status": "ok",
        "asset": updated,
        "linked_memories": linked_memories,
    }))
    .into_response()
}

pub(super) fn asset_action_candidates(state: &AppState, req: &AssetManageBody) -> Response {
    let st = req.status.as_deref().unwrap_or("pending");
    let limit = req.limit.unwrap_or(50);
    let candidates = state
        .store
        .list_asset_candidates(Some(st), limit)
        .unwrap_or_default();
    let folders = existing_virtual_folders(state);
    Json(json!({
        "candidates": candidates,
        "total": candidates.len(),
        "existing_folders": folders,
    }))
    .into_response()
}

pub(super) fn asset_action_dismiss_candidate(state: &AppState, req: &AssetManageBody) -> Response {
    let Some(p) = req.path.as_deref().filter(|s| !s.trim().is_empty()) else {
        return err_resp(StatusCode::BAD_REQUEST, "path is required");
    };
    let dismissed = state
        .store
        .set_asset_candidate_status(p.trim(), "dismissed")
        .unwrap_or(false);
    Json(json!({ "status": "ok", "dismissed": dismissed })).into_response()
}

pub(super) async fn asset_action_list_objects(state: &AppState, req: AssetManageBody) -> Response {
    let key = req.asset_id.or(req.uri).unwrap_or_default();
    let Some(asset) = state.store.get_asset(&key).ok().flatten() else {
        return err_resp(StatusCode::NOT_FOUND, format!("asset not found: {}", key));
    };
    let (live_cfg, live_creds) = state.store.live_config_and_credentials();
    let sub = req.prefix.as_deref().or(req.subpath.as_deref());
    let limit = req.limit.unwrap_or(100);
    match list_asset_objects(&live_cfg, &live_creds, &asset, sub, limit).await {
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

pub(super) fn asset_action_discover(
    state: &AppState,
    headers: &HeaderMap,
    req: &AssetManageBody,
) -> Response {
    let (_, scope_filter) = resolve_read_scope(state, headers, None, false);
    let mut list = state
        .store
        .list_assets_filtered(
            req.query.as_deref(),
            req.kind.as_deref(),
            50,
            &scope_filter,
            req.include_inactive,
        )
        .unwrap_or_default();
    if req.exclude_skills && req.kind.is_none() {
        list.retain(|a| a.kind != "skill");
    }
    let graph = state.store.graph();
    let mut linked_by_uri: HashMap<String, Vec<String>> = HashMap::new();
    let mut needs_description_count = 0usize;
    for a in &list {
        if a.descriptor.catalog_status != "described" {
            needs_description_count += 1;
        }
        if let Some(mems) = graph.by_asset_uri.get(&a.uri.to_lowercase()) {
            linked_by_uri.insert(a.uri.clone(), mems.clone());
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
            let Some(fresh) = state.store.get_asset(&asset.id).ok().flatten() else {
                return err_resp(StatusCode::NOT_FOUND, format!("asset not found: {}", asset.id));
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

pub(super) async fn asset_action_access(state: &AppState, req: AssetManageBody) -> Response {
    let key = req.asset_id.or(req.uri).unwrap_or_default();
    let Some(asset) = state.store.get_asset(&key).ok().flatten() else {
        return err_resp(StatusCode::NOT_FOUND, format!("asset not found: {}", key));
    };
    let clean_sub = match validate_relative_subpath(req.subpath.as_deref().unwrap_or("")) {
        Ok(s) => s,
        Err(e) => return err_resp(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let graph = state.store.graph();
    let linked_memories: Vec<Value> = graph
        .by_asset_uri
        .get(&asset.uri.to_lowercase())
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter_map(|k| graph.nodes_by_key.get(k))
        .map(|m| json!({ "key": m.key, "title": m.title, "description": m.description }))
        .collect();
    let (live_cfg, live_creds) = state.store.live_config_and_credentials();
    let health = json!(crate::asset_store::inspect_unified_asset_health(
        &state.store,
        &live_cfg,
        &live_creds,
        &asset,
    ));

    if req.materialize.unwrap_or(false) {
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

pub(super) fn asset_action_lifecycle(
    state: &AppState,
    headers: &HeaderMap,
    req: AssetManageBody,
) -> Response {
    let raw_key = req.asset_id.or(req.uri).unwrap_or_default();
    let key = raw_key.trim();
    if key.is_empty() {
        return err_resp(StatusCode::BAD_REQUEST, "asset_id or uri is required");
    }
    let asset = match state.store.get_asset(key) {
        Ok(Some(a)) => Some(a),
        Ok(None) => match state.store.resolve_skill_asset(key, &ScopeFilter::All) {
            Ok(opt) => opt,
            Err(e) if matches!(e.downcast_ref::<kernel_core::error::CoreError>(), Some(kernel_core::error::CoreError::Conflict(_))) => {
                return err_resp(StatusCode::CONFLICT, e.to_string());
            }
            Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        },
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    let Some(asset) = asset else {
        return err_resp(StatusCode::NOT_FOUND, format!("asset not found: {}", key));
    };
    let next_status = match req.action.as_str() {
        "disable" => "disabled",
        "deprecate" => "deprecated",
        _ => "verified",
    };
    let (updated, cache_purged) = match apply_asset_lifecycle_transition(
        state,
        headers,
        asset,
        next_status,
        req.reason.as_deref(),
        req.replaced_by.as_deref(),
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
