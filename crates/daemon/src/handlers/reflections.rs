use super::request_ctx::{
    control_plane_err_resp, err_resp, guard_fields_mut, guard_json_value, reconcile_query_scope,
    reconcile_scope_aliases, DaemonRequestContext,
};
use crate::reflection::{
    apply_reflection_proposal_with_cap, create_custom_proposal_checked,
    reject_reflection_proposal_with_cap, run_reflection_scan_scoped, CustomProposalInput,
};
use crate::state::{AppState, SpaceState};
use axum::extract::{Path, Query};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_app::common::{ControlPlaneError, ScopePreset};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;

pub async fn list_traces(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let limit = q.get("limit").and_then(|s| s.parse().ok()).unwrap_or(50);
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
    let scope_filter = cap.read_filter();
    match state
        .store
        .list_diagnostic_recall_traces(limit, &scope_filter)
    {
        Ok(traces) => Json(json!({ "traces": traces })).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

fn sanitize_visible_proposals(
    state: &AppState,
    scope_filter: &kernel_core::scope::ScopeFilter,
    proposals: &mut Vec<kernel_core::models::ReflectionProposal>,
) {
    if matches!(scope_filter, kernel_core::scope::ScopeFilter::All) {
        return;
    }
    let canon = state
        .store
        .try_resolve_scope_filter(scope_filter.clone())
        .unwrap_or_else(|_| scope_filter.clone());
    proposals.retain_mut(|prop| {
        if !kernel_app::knowledge::is_reflection_proposal_visible(&state.store, &canon, prop) {
            return false;
        }
        kernel_app::knowledge::sanitize_visible_reflection_proposal(&state.store, &canon, prop);
        true
    });
}

pub async fn list_reflections(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let status = q.get("status").map(|s| s.as_str());
    let limit = q.get("limit").and_then(|s| s.parse().ok()).unwrap_or(100);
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
    let scope_filter = cap.read_filter();
    match state
        .store
        .list_reflection_proposals(status, limit, &scope_filter)
    {
        Ok(mut proposals) => {
            sanitize_visible_proposals(&state, &scope_filter, &mut proposals);
            Json(json!({ "proposals": proposals })).into_response()
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn scan_reflections_inner(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    req_scope: Option<&str>,
) -> Response {
    let cap = match req_ctx
        .resolve_scope_cap(state, ScopePreset::ScopedAction, req_scope)
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let eff_cap = match cap.effective_authority_cap(&state.store) {
        Ok(c) => c,
        Err(err) => return control_plane_err_resp(err),
    };
    match run_reflection_scan_scoped(state, req_ctx.actor("reflection"), eff_cap.filter()) {
        Ok(mut created) => {
            sanitize_visible_proposals(state, eff_cap.filter(), &mut created);
            Json(json!({
                "created_count": created.len(),
                "created": created,
            }))
            .into_response()
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn scan_reflections(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
) -> Response {
    scan_reflections_inner(&state, &req_ctx, None).await
}

#[derive(Deserialize)]
pub struct CreateReflectionBody {
    pub kind: String,
    pub title: String,
    #[serde(default)]
    pub rationale: String,
    pub target_memory_key: String,
    #[serde(default)]
    pub payload: Value,
    #[serde(default)]
    pub source_trace_ids: Vec<String>,
    #[serde(default)]
    pub source_learning_ids: Vec<String>,
    #[serde(default)]
    pub source_turn_refs: Vec<String>,
    pub dream_run_id: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub scope_id: Option<String>,
}

pub async fn create_reflection(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Json(mut req): Json<CreateReflectionBody>,
) -> Response {
    if let Err(r) = guard_fields_mut(&state, &mut [&mut req.title, &mut req.rationale]) {
        return *r;
    }
    if let Err(r) = guard_json_value(&state, &mut req.payload) {
        return *r;
    }
    let req_scope = match reconcile_scope_aliases(req.scope, req.scope_id) {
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
    let eff_cap = match cap.monotonic_mutation_read_cap(&state.store, true) {
        Ok(c) => c,
        Err(err) => return control_plane_err_resp(err),
    };
    let caller_write_scope = match cap.write_target(&state.store, req_scope.as_deref()) {
        Ok(s) => s.into_string(),
        Err(err) => return control_plane_err_resp(err),
    };
    if !eff_cap.matches(&caller_write_scope) {
        return err_resp(
            StatusCode::FORBIDDEN,
            format!("cannot create reflection in scope '{caller_write_scope}' outside caller scope"),
        );
    }
    let caller_read_scope = eff_cap.filter();
    match create_custom_proposal_checked(
        &state,
        req_ctx.actor("api"),
        Some(&caller_write_scope),
        Some(caller_read_scope),
        CustomProposalInput {
            kind: req.kind,
            title: req.title,
            rationale: req.rationale,
            target_memory_key: req.target_memory_key,
            payload: if req.payload.is_null() {
                json!({})
            } else {
                req.payload
            },
            source_trace_ids: req.source_trace_ids,
            source_learning_ids: req.source_learning_ids,
            source_turn_refs: req.source_turn_refs,
            dream_run_id: req.dream_run_id,
        },
    ) {
        Ok(prop) => Json(json!({ "proposal": prop })).into_response(),
        Err(err) => control_plane_err_resp(err),
    }
}

async fn apply_reflection_inner(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    id: &str,
    requested_scope: Option<&str>,
) -> Response {
    if let Err(r) = req_ctx.reject_explicit_precondition(
        None,
        "If-Match is not supported on reflection apply",
    ) {
        return *r;
    }
    let cap = match req_ctx
        .resolve_scope_cap(state, ScopePreset::ScopedAction, requested_scope)
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let eff_cap = match cap.effective_authority_cap(&state.store) {
        Ok(c) => c,
        Err(err) => return control_plane_err_resp(err),
    };
    match apply_reflection_proposal_with_cap(state, req_ctx.actor("ui"), id, &eff_cap).await {
        Ok(mut prop) => {
            kernel_app::knowledge::sanitize_visible_reflection_proposal(
                &state.store,
                eff_cap.filter(),
                &mut prop,
            );
            Json(json!({ "ok": true, "proposal": prop })).into_response()
        }
        Err(e) => control_plane_err_resp(ControlPlaneError::from_commit_error(e, Value::Null)),
    }
}

pub async fn apply_reflection(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Path(id): Path<String>,
) -> Response {
    apply_reflection_inner(&state, &req_ctx, &id, None).await
}

async fn reject_reflection_inner(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    id: &str,
    archive_sources: bool,
    requested_scope: Option<&str>,
) -> Response {
    if let Err(r) = req_ctx.reject_explicit_precondition(
        None,
        "If-Match is not supported on reflection reject",
    ) {
        return *r;
    }
    let cap = match req_ctx
        .resolve_scope_cap(state, ScopePreset::ScopedAction, requested_scope)
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let eff_cap = match cap.effective_authority_cap(&state.store) {
        Ok(c) => c,
        Err(err) => return control_plane_err_resp(err),
    };
    match reject_reflection_proposal_with_cap(
        state,
        req_ctx.actor("ui"),
        id,
        archive_sources,
        &eff_cap,
    ) {
        Ok(archived_learning_ids) => Json(json!({
            "ok": true,
            "id": id,
            "status": "rejected",
            "archived_learning_ids": archived_learning_ids,
        }))
        .into_response(),
        Err(e) => control_plane_err_resp(ControlPlaneError::from_commit_error(e, Value::Null)),
    }
}

pub async fn reject_reflection(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let archive_sources = q
        .get("archive_sources")
        .map(|s| s == "1" || s.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    reject_reflection_inner(&state, &req_ctx, &id, archive_sources, None).await
}

#[derive(Deserialize)]
pub struct ReflectionManageBody {
    pub action: String, // list | scan | propose | apply | reject
    pub id: Option<String>,
    pub status: Option<String>,
    pub kind: Option<String>,
    pub title: Option<String>,
    pub rationale: Option<String>,
    pub target_memory_key: Option<String>,
    pub payload: Option<Value>,
    #[serde(default)]
    pub source_trace_ids: Vec<String>,
    #[serde(default)]
    pub source_learning_ids: Vec<String>,
    #[serde(default)]
    pub source_turn_refs: Vec<String>,
    pub dream_run_id: Option<String>,
    #[serde(default)]
    pub archive_sources: bool,
    pub scope: Option<String>,
    pub scope_id: Option<String>,
    pub limit: Option<usize>,
}

async fn reflection_action_list(
    state: &crate::state::AppState,
    req_ctx: &DaemonRequestContext,
    req: ReflectionManageBody,
    req_scope: Option<String>,
) -> Response {
    let cap = match req_ctx
        .resolve_scope_cap(state, ScopePreset::ScopedAction, req_scope.as_deref())
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let eff_cap = match cap.effective_authority_cap(&state.store) {
        Ok(c) => c,
        Err(err) => return control_plane_err_resp(err),
    };
    let limit = req.limit.unwrap_or(50).clamp(1, 200);
    match state
        .store
        .list_reflection_proposals(req.status.as_deref(), limit, eff_cap.filter())
    {
        Ok(mut list) => {
            sanitize_visible_proposals(state, eff_cap.filter(), &mut list);
            Json(json!({ "proposals": list })).into_response()
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn reflection_manage(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Json(req): Json<ReflectionManageBody>,
) -> Response {
    let req_scope = match reconcile_scope_aliases(req.scope.clone(), req.scope_id.clone()) {
        Ok(s) => s,
        Err(resp) => return *resp,
    };
    match req.action.as_str() {
        "list" => reflection_action_list(&state, &req_ctx, req, req_scope).await,
        "scan" => scan_reflections_inner(&state, &req_ctx, req_scope.as_deref()).await,
        "propose" => {
            let Some(kind) = req.kind else {
                return err_resp(StatusCode::BAD_REQUEST, "kind is required for propose");
            };
            let Some(title) = req.title else {
                return err_resp(StatusCode::BAD_REQUEST, "title is required for propose");
            };
            let Some(target) = req.target_memory_key else {
                return err_resp(
                    StatusCode::BAD_REQUEST,
                    "target_memory_key is required for propose",
                );
            };
            create_reflection(
                SpaceState(state),
                req_ctx,
                Json(CreateReflectionBody {
                    kind,
                    title,
                    rationale: req.rationale.unwrap_or_default(),
                    target_memory_key: target,
                    payload: req.payload.unwrap_or_else(|| json!({})),
                    source_trace_ids: req.source_trace_ids,
                    source_learning_ids: req.source_learning_ids,
                    source_turn_refs: req.source_turn_refs,
                    dream_run_id: req.dream_run_id,
                    scope: req_scope,
                    scope_id: None,
                }),
            )
            .await
        }
        "apply" => {
            let Some(id) = req.id else {
                return err_resp(StatusCode::BAD_REQUEST, "id is required for apply");
            };
            apply_reflection_inner(&state, &req_ctx, &id, req_scope.as_deref()).await
        }
        "reject" => {
            let Some(id) = req.id else {
                return err_resp(StatusCode::BAD_REQUEST, "id is required for reject");
            };
            reject_reflection_inner(&state, &req_ctx, &id, req.archive_sources, req_scope.as_deref())
                .await
        }
        other => err_resp(
            StatusCode::BAD_REQUEST,
            format!("unknown reflection action: {}", other),
        ),
    }
}
