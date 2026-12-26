use super::asset_actions::{
    asset_action_access, asset_action_candidates, asset_action_describe, asset_action_discover,
    asset_action_dismiss_candidate, asset_action_lifecycle, asset_action_list_objects,
};
use super::asset_refresh::asset_action_refresh;
use super::asset_register::asset_action_register;
use super::assets::{
    build_asset_tree_payload, classify_assets_inner, existing_virtual_folders, AssetClassifyBody,
    AssetClassifyItem, AssetManageBody, DismissCandidateBody,
};
use super::request_ctx::{err_resp, resolve_read_scope};
use crate::external_assets::list_asset_objects;
use crate::state::SpaceState;
use axum::extract::{Path, Query};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};
use std::collections::HashMap;

pub async fn asset_register(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Json(mut req): Json<AssetManageBody>,
) -> Response {
    req.action = "register".into();
    asset_manage(SpaceState(state), headers, Json(req)).await
}

pub async fn asset_tree(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let query = q.get("q").map(|s| s.as_str());
    let kind = q.get("kind").map(|s| s.as_str());
    let exclude_skills = q
        .get("exclude_skills")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let include_inactive = q
        .get("include_inactive")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let (_, scope_filter) =
        resolve_read_scope(&state, &headers, q.get("scope").map(|s| s.as_str()), true);
    Json(build_asset_tree_payload(
        &state,
        query,
        kind,
        exclude_skills,
        include_inactive,
        &scope_filter,
    ))
    .into_response()
}

pub async fn asset_classify(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Json(mut req): Json<AssetClassifyBody>,
) -> Response {
    if req.items.is_empty() {
        if let (Some(id), Some(vp)) = (req.asset_id, req.virtual_path) {
            req.items.push(AssetClassifyItem {
                asset_id: id,
                virtual_path: vp,
            });
        }
    }
    classify_assets_inner(&state, &headers, req.items, req.rename_folder)
}

pub async fn list_asset_candidates(
    SpaceState(state): SpaceState,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let status = q.get("status").map(|s| s.as_str()).unwrap_or("pending");
    let limit = q.get("limit").and_then(|s| s.parse().ok()).unwrap_or(50);
    let candidates = state
        .store
        .list_asset_candidates(Some(status), limit)
        .unwrap_or_default();
    let folders = existing_virtual_folders(&state);
    Json(json!({
        "candidates": candidates,
        "total": candidates.len(),
        "existing_folders": folders,
    }))
    .into_response()
}

pub async fn dismiss_asset_candidate(
    SpaceState(state): SpaceState,
    Json(req): Json<DismissCandidateBody>,
) -> Response {
    if req.path.trim().is_empty() {
        return err_resp(StatusCode::BAD_REQUEST, "path is required");
    }
    let dismissed = state
        .store
        .set_asset_candidate_status(req.path.trim(), "dismissed")
        .unwrap_or(false);
    Json(json!({ "status": "ok", "dismissed": dismissed })).into_response()
}

pub async fn asset_objects(
    SpaceState(state): SpaceState,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Some(asset) = state.store.get_asset(&id).ok().flatten() else {
        return err_resp(StatusCode::NOT_FOUND, "asset not found");
    };
    let (live_cfg, live_creds) = state.store.live_config_and_credentials();
    let prefix = q
        .get("prefix")
        .or_else(|| q.get("subpath"))
        .map(|s| s.as_str());
    let limit = q.get("limit").and_then(|s| s.parse().ok()).unwrap_or(100);
    match list_asset_objects(&live_cfg, &live_creds, &asset, prefix, limit).await {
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

pub async fn asset_manage(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Json(req): Json<AssetManageBody>,
) -> Response {
    match req.action.as_str() {
        "register" => asset_action_register(&state, &headers, req).await,
        "describe" => asset_action_describe(&state, &headers, req),
        "tree" => {
            let (_, scope_filter) = resolve_read_scope(&state, &headers, None, false);
            Json(build_asset_tree_payload(
                &state,
                req.query.as_deref(),
                req.kind.as_deref(),
                req.exclude_skills,
                req.include_inactive,
                &scope_filter,
            ))
            .into_response()
        }
        "classify" => {
            let mut items = req.items;
            if items.is_empty() {
                if let (Some(id), Some(vp)) = (req.asset_id.or(req.uri), req.virtual_path) {
                    items.push(AssetClassifyItem {
                        asset_id: id,
                        virtual_path: vp,
                    });
                }
            }
            classify_assets_inner(&state, &headers, items, req.rename_folder)
        }
        "candidates" => asset_action_candidates(&state, &req),
        "dismiss_candidate" => asset_action_dismiss_candidate(&state, &req),
        "list_objects" => asset_action_list_objects(&state, req).await,
        "discover" => asset_action_discover(&state, &headers, &req),
        "access" => asset_action_access(&state, req).await,
        "refresh" => asset_action_refresh(&state, &headers, req).await,
        "disable" | "enable" | "deprecate" => asset_action_lifecycle(&state, &headers, req),
        other => err_resp(
            StatusCode::BAD_REQUEST,
            format!("unknown asset action: {}", other),
        ),
    }
}

pub async fn list_assets(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let query = q.get("q").map(|s| s.as_str());
    let kind = q.get("kind").map(|s| s.as_str());
    let exclude_skills = q
        .get("exclude_skills")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let limit = q.get("limit").and_then(|s| s.parse().ok()).unwrap_or(50);
    let include_inactive = q
        .get("include_inactive")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let (_, scope_filter) =
        resolve_read_scope(&state, &headers, q.get("scope").map(|s| s.as_str()), true);
    match state
        .store
        .list_assets_filtered(query, kind, limit, &scope_filter, include_inactive)
    {
        Ok(mut assets) => {
            if exclude_skills && kind.is_none() {
                assets.retain(|a| a.kind != "skill");
            }
            let graph = state.store.graph();
            let (live_cfg, live_creds) = state.store.live_config_and_credentials();
            let mut linked_by_uri: HashMap<String, Vec<String>> = HashMap::new();
            let mut health_by_id: HashMap<String, Value> = HashMap::new();
            for a in &assets {
                if let Some(mems) = graph.by_asset_uri.get(&a.uri.to_lowercase()) {
                    linked_by_uri.insert(a.uri.clone(), mems.clone());
                }
                health_by_id.insert(
                    a.id.clone(),
                    json!(crate::asset_store::inspect_unified_asset_health(
                        &state.store,
                        &live_cfg,
                        &live_creds,
                        a,
                    )),
                );
            }
            let pending_candidates_count = state
                .store
                .list_asset_candidates(Some("pending"), 200)
                .map(|v| v.len())
                .unwrap_or(0);
            Json(json!({
                "assets": assets,
                "linked_memories_by_uri": linked_by_uri,
                "health_by_id": health_by_id,
                "pending_candidates_count": pending_candidates_count,
            }))
            .into_response()
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn asset_content(
    SpaceState(state): SpaceState,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Some(asset) = state.store.get_asset(&id).ok().flatten() else {
        return err_resp(StatusCode::NOT_FOUND, "asset not found");
    };
    let subpath = q.get("subpath").map(|s| s.as_str());
    let want_preview = q
        .get("preview")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    crate::asset_store::resolve_asset_content_response(&state, &asset, subpath, want_preview).await
}
