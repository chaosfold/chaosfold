use super::request_ctx::{
    actor_from_headers, control_plane_err_resp, err_resp, mark_persisted_from_headers,
    resolve_read_scope,
};
use crate::state::{AppState, SpaceState};
use axum::extract::{Path, Query};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_app::eval::{record_or_update_eval_case, EvalUpsertMode, RecordOrUpdateEvalInput};
use kernel_core::scope::ScopeFilter;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;

pub async fn list_evals(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let query = q.get("q").map(String::as_str);
    let status = q.get("status").map(String::as_str);
    let tag = q.get("tag").map(String::as_str);
    let src_targets = state
        .store
        .resolve_memory_ref_targets(q.get("source_memory_id").map(String::as_str));
    let limit = q.get("limit").and_then(|s| s.parse().ok()).unwrap_or(50);
    let offset = q.get("offset").and_then(|s| s.parse().ok()).unwrap_or(0);
    let (_, scope_filter) =
        resolve_read_scope(&state, &headers, q.get("scope").map(|s| s.as_str()), true);
    match state.store.search_eval_cases_filtered(
        &kernel_store::EvalSearchFilter {
            query,
            status,
            tag,
            source_memory_keys: &src_targets,
            limit,
            offset,
        },
        &scope_filter,
    ) {
        Ok((cases, total)) => {
            let case_ids: Vec<String> = cases.iter().map(|c| c.case_id.clone()).collect();
            let latest_runs = state
                .store
                .latest_eval_runs_for_cases(&case_ids)
                .unwrap_or_default();
            let truncated = offset + cases.len() < total;
            Json(json!({
                "eval_cases": cases,
                "total": total,
                "limit": limit.clamp(1, 500),
                "offset": offset,
                "truncated": truncated,
                "latest_runs": latest_runs,
            }))
            .into_response()
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn get_eval_case(
    SpaceState(state): SpaceState,
    Path(case_id): Path<String>,
) -> Response {
    match state.store.get_eval_case(&case_id) {
        Ok(Some(c)) => Json(json!({ "eval_case": c })).into_response(),
        Ok(None) => err_resp(
            StatusCode::NOT_FOUND,
            format!("eval case not found: {}", case_id),
        ),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Clone, Deserialize)]
pub struct EvalManageBody {
    pub action: String, // list | get | record | update
    pub case_id: Option<String>,
    pub question: Option<String>,
    pub description: Option<String>,
    pub answer: Option<String>,
    #[serde(default)]
    pub required_facts: Option<Vec<String>>,
    #[serde(default)]
    pub forbidden_facts: Option<Vec<String>>,
    #[serde(default)]
    pub source_memory_ids: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub status: Option<String>,
    pub retire_status: Option<String>,
    #[serde(default)]
    pub retire_claims: Vec<String>,
    pub source_memory_id: Option<String>,
    pub tag: Option<String>,
    pub query: Option<String>,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
    pub diagnostics: Option<Value>,
    pub scope: Option<String>,
}

fn eval_action_list(
    state: &AppState,
    req: &EvalManageBody,
    scope_filter: &ScopeFilter,
) -> Response {
    let limit = req.limit.unwrap_or(50).clamp(1, 500);
    let offset = req.offset.unwrap_or(0);
    let src_targets = state
        .store
        .resolve_memory_ref_targets(req.source_memory_id.as_deref());
    match state.store.search_eval_cases_filtered(
        &kernel_store::EvalSearchFilter {
            query: req.query.as_deref(),
            status: req.status.as_deref(),
            tag: req.tag.as_deref(),
            source_memory_keys: &src_targets,
            limit,
            offset,
        },
        scope_filter,
    ) {
        Ok((cases, total)) => {
            let case_ids: Vec<String> = cases.iter().map(|c| c.case_id.clone()).collect();
            let latest_runs = state
                .store
                .latest_eval_runs_for_cases(&case_ids)
                .unwrap_or_default();
            let truncated = offset + cases.len() < total;
            Json(json!({
                "eval_cases": cases,
                "total": total,
                "limit": limit,
                "offset": offset,
                "truncated": truncated,
                "latest_runs": latest_runs,
            }))
            .into_response()
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

fn eval_action_record_or_update(
    state: &AppState,
    headers: &HeaderMap,
    req: EvalManageBody,
    active_scope: &str,
) -> Response {
    let mode = if req.action == "update" {
        EvalUpsertMode::Update
    } else {
        EvalUpsertMode::Record
    };
    let input = RecordOrUpdateEvalInput {
        mode,
        case_id: req.case_id.unwrap_or_default(),
        question: req.question,
        description: req.description,
        answer: req.answer,
        required_facts: req.required_facts,
        forbidden_facts: req.forbidden_facts,
        source_memory_ids: req.source_memory_ids,
        tags: req.tags,
        status: req.status,
        retire_status: req.retire_status,
        retire_claims: req.retire_claims,
        diagnostics: req.diagnostics,
        scope: req.scope,
    };
    let saved = match record_or_update_eval_case(
        &state.store,
        actor_from_headers(headers, "api"),
        active_scope,
        input,
    ) {
        Ok(v) => v,
        Err(err) => return control_plane_err_resp(err),
    };
    mark_persisted_from_headers(state, headers);
    state.emit("eval_updated", &saved.case_id, None, None);
    Json(json!({ "ok": true, "eval_case": saved })).into_response()
}

pub async fn eval_manage(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Json(req): Json<EvalManageBody>,
) -> Response {
    let (active_scope, scope_filter) =
        resolve_read_scope(&state, &headers, req.scope.as_deref(), false);
    match req.action.as_str() {
        "list" => eval_action_list(&state, &req, &scope_filter),
        "get" => {
            let Some(cid) = req.case_id.as_deref().filter(|s| !s.trim().is_empty()) else {
                return err_resp(StatusCode::BAD_REQUEST, "case_id is required for get");
            };
            get_eval_case(SpaceState(state), Path(cid.to_string())).await
        }
        "record" | "update" => eval_action_record_or_update(&state, &headers, req, &active_scope),
        other => err_resp(
            StatusCode::BAD_REQUEST,
            format!("unknown eval action: {}", other),
        ),
    }
}
