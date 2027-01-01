use super::asset_actions::{
    asset_action_access, asset_action_candidates, asset_action_describe, asset_action_discover,
    asset_action_dismiss_candidate, asset_action_lifecycle, asset_action_list_objects,
};
use super::asset_commands::AssetCommand;
use super::asset_refresh::asset_action_refresh;
use super::asset_register::asset_action_register;
use super::assets::{
    authorize_asset_in_scope, build_asset_tree_payload, classify_assets_inner,
    filter_linked_memory_keys, AssetClassifyBody, AssetManageBody, DismissCandidateBody,
};
use super::request_ctx::{
    control_plane_err_resp, err_resp, reconcile_query_scope, DaemonRequestContext,
};
use crate::external_assets::list_asset_objects;
use crate::state::SpaceState;
use axum::extract::{Path, Query};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_app::common::ScopePreset;
use kernel_app::dataset::{
    dismiss_asset_candidate_with_cap as app_dismiss_candidate_with_cap,
    list_asset_candidates_with_folders,
};
use serde_json::{json, Value};
use std::collections::HashMap;

pub async fn asset_register(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Json(mut req): Json<AssetManageBody>,
) -> Response {
    req.action = "register".into();
    asset_manage(SpaceState(state), req_ctx, Json(req)).await
}

pub async fn asset_tree(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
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
    let req_scope = match reconcile_query_scope(&q) {
        Ok(s) => s,
        Err(resp) => return *resp,
    };
    let cap = match req_ctx
        .resolve_scope_cap(
            &state,
            kernel_app::common::ScopePreset::CollectionRead,
            req_scope.as_deref(),
        )
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    match build_asset_tree_payload(
        &state,
        query,
        kind,
        exclude_skills,
        include_inactive,
        cap.read_filter(),
    ) {
        Ok(payload) => Json(payload).into_response(),
        Err(resp) => *resp,
    }
}

pub async fn asset_classify(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Json(req): Json<AssetClassifyBody>,
) -> Response {
    let cmd = match req.into_command(&req_ctx) {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    classify_assets_inner(&state, &req_ctx, cmd, true).await
}

pub async fn list_asset_candidates(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let status = q.get("status").map(|s| s.as_str());
    let limit = q.get("limit").and_then(|s| s.parse().ok()).unwrap_or(50);
    let req_scope = match reconcile_query_scope(&q) {
        Ok(s) => s,
        Err(resp) => return *resp,
    };
    let cap = match req_ctx
        .resolve_scope_cap(
            &state,
            kernel_app::common::ScopePreset::CollectionRead,
            req_scope.as_deref(),
        )
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    match list_asset_candidates_with_folders(&state.store, status, limit, cap.read_filter()) {
        Ok(res) => Json(json!({
            "candidates": res.candidates,
            "total": res.total,
            "existing_folders": res.existing_folders,
        }))
        .into_response(),
        Err(err) => control_plane_err_resp(err),
    }
}

pub async fn dismiss_asset_candidate(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Json(req): Json<DismissCandidateBody>,
) -> Response {
    if let Err(r) = req_ctx.reject_explicit_precondition(
        req.expected_revision.as_deref(),
        "expected_revision / If-Match is not supported on asset dismiss_candidate",
    ) {
        return *r;
    }
    let cap = match req_ctx
        .resolve_scope_cap(&state, ScopePreset::ScopedAction, None)
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let eff_cap = match cap.effective_authority_cap(&state.store) {
        Ok(c) => c,
        Err(err) => return control_plane_err_resp(err),
    };
    match app_dismiss_candidate_with_cap(&state.store, &req.path, &eff_cap) {
        Ok(dismissed) => Json(json!({ "status": "ok", "dismissed": dismissed })).into_response(),
        Err(err) => control_plane_err_resp(err),
    }
}

pub async fn asset_objects(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let req_scope = match reconcile_query_scope(&q) {
        Ok(s) => s,
        Err(resp) => return *resp,
    };
    let cap = match req_ctx
        .resolve_scope_cap(&state, ScopePreset::CollectionRead, req_scope.as_deref())
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let eff_cap = match cap.effective_authority_cap(&state.store) {
        Ok(c) => c,
        Err(err) => return control_plane_err_resp(err),
    };
    let asset = match state.store.get_asset(&id) {
        Ok(Some(a)) => a,
        Ok(None) => return err_resp(StatusCode::NOT_FOUND, "asset not found"),
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    if let Err(resp) = authorize_asset_in_scope(&state, &eff_cap, &asset) {
        return *resp;
    }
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
    req_ctx: DaemonRequestContext,
    Json(req): Json<AssetManageBody>,
) -> Response {
    let cmd = match req.into_command(&req_ctx) {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    match cmd {
        AssetCommand::Register(c) => asset_action_register(&state, &req_ctx, c).await,
        AssetCommand::Describe(c) => asset_action_describe(&state, &req_ctx, c).await,
        AssetCommand::Tree(c) => {
            let cap = match req_ctx
                .resolve_scope_cap(&state, ScopePreset::ScopedAction, c.scope_id.as_deref())
                .await
            {
                Ok(c) => c,
                Err(resp) => return *resp,
            };
            let eff_cap = match cap.effective_authority_cap(&state.store) {
                Ok(c) => c,
                Err(err) => return control_plane_err_resp(err),
            };
            match build_asset_tree_payload(
                &state,
                c.query.as_deref(),
                c.kind.as_deref(),
                c.exclude_skills,
                c.include_inactive,
                eff_cap.filter(),
            ) {
                Ok(payload) => Json(payload).into_response(),
                Err(resp) => *resp,
            }
        }
        AssetCommand::Classify(c) => classify_assets_inner(&state, &req_ctx, c, false).await,
        AssetCommand::Candidates(c) => asset_action_candidates(&state, &req_ctx, &c).await,
        AssetCommand::DismissCandidate(c) => {
            asset_action_dismiss_candidate(&state, &req_ctx, &c).await
        }
        AssetCommand::ListObjects(c) => asset_action_list_objects(&state, &req_ctx, c).await,
        AssetCommand::Discover(c) => asset_action_discover(&state, &req_ctx, &c).await,
        AssetCommand::Access(c) => asset_action_access(&state, &req_ctx, c).await,
        AssetCommand::Refresh(c) => asset_action_refresh(&state, &req_ctx, c).await,
        AssetCommand::Lifecycle(c) => asset_action_lifecycle(&state, &req_ctx, c).await,
    }
}

fn build_list_assets_response(
    state: &crate::state::AppState,
    assets: Vec<kernel_core::models::AssetRecord>,
    scope_filter: &kernel_core::scope::ScopeFilter,
) -> Response {
    let graph = state.store.graph();
    let (live_cfg, live_creds) = state.store.live_config_and_credentials();
    let mut linked_by_uri: HashMap<String, Vec<String>> = HashMap::new();
    let mut health_by_id: HashMap<String, Value> = HashMap::new();
    for a in &assets {
        if let Some(mems) = graph.by_asset_uri.get(&a.uri.to_lowercase()) {
            let filtered = filter_linked_memory_keys(state, &graph, mems, scope_filter);
            if !filtered.is_empty() {
                linked_by_uri.insert(a.uri.clone(), filtered);
            }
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
    let pending_candidates_count = match kernel_app::dataset::list_asset_candidates_with_folders(
        &state.store,
        Some("pending"),
        200,
        scope_filter,
    ) {
        Ok(v) => v.total,
        Err(e) => return control_plane_err_resp(e),
    };
    Json(json!({
        "assets": assets,
        "linked_memories_by_uri": linked_by_uri,
        "health_by_id": health_by_id,
        "pending_candidates_count": pending_candidates_count,
    }))
    .into_response()
}

pub async fn list_assets(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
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
    let req_scope = match reconcile_query_scope(&q) {
        Ok(s) => s,
        Err(resp) => return *resp,
    };
    let cap = match req_ctx
        .resolve_scope_cap(&state, ScopePreset::CollectionRead, req_scope.as_deref())
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let exclude_kind = (exclude_skills && kind.is_none()).then_some("skill");
    match state.store.list_assets_filtered_excluding_kind(
        query,
        kind,
        exclude_kind,
        limit,
        cap.read_filter(),
        include_inactive,
    ) {
        Ok(assets) => build_list_assets_response(&state, assets, cap.read_filter()),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn asset_content(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let req_scope = match reconcile_query_scope(&q) {
        Ok(s) => s,
        Err(resp) => return *resp,
    };
    let cap = match req_ctx
        .resolve_scope_cap(&state, ScopePreset::CollectionRead, req_scope.as_deref())
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let eff_cap = match cap.effective_authority_cap(&state.store) {
        Ok(c) => c,
        Err(err) => return control_plane_err_resp(err),
    };
    let asset = match state.store.get_asset(&id) {
        Ok(Some(a)) => a,
        Ok(None) => return err_resp(StatusCode::NOT_FOUND, "asset not found"),
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    if let Err(resp) = authorize_asset_in_scope(&state, &eff_cap, &asset) {
        return *resp;
    }
    let subpath = q.get("subpath").map(|s| s.as_str());
    let want_preview = q
        .get("preview")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    crate::asset_store::resolve_asset_content_response(&state, &asset, subpath, want_preview).await
}
