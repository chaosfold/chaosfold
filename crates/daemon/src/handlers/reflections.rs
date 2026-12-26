use super::request_ctx::{
    actor_from_headers, err_resp, guard_fields_mut, guard_json_value, resolve_read_scope,
    revision_conflict_resp,
};
use crate::reflection::{
    apply_reflection_proposal, create_custom_proposal, run_reflection_scan, CustomProposalInput,
};
use crate::state::SpaceState;
use axum::extract::{Path, Query};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;

pub async fn list_traces(
    SpaceState(state): SpaceState,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let limit = q.get("limit").and_then(|s| s.parse().ok()).unwrap_or(50);
    match state.store.list_recall_traces(limit) {
        Ok(traces) => Json(json!({ "traces": traces })).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn list_reflections(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let status = q.get("status").map(|s| s.as_str());
    let limit = q.get("limit").and_then(|s| s.parse().ok()).unwrap_or(100);
    let (_, scope_filter) =
        resolve_read_scope(&state, &headers, q.get("scope").map(|s| s.as_str()), true);
    match state
        .store
        .list_reflection_proposals(status, limit, &scope_filter)
    {
        Ok(proposals) => Json(json!({ "proposals": proposals })).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn scan_reflections(SpaceState(state): SpaceState, headers: HeaderMap) -> Response {
    match run_reflection_scan(&state, actor_from_headers(&headers, "reflection")) {
        Ok(created) => Json(json!({
            "created_count": created.len(),
            "created": created,
        }))
        .into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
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
}

pub async fn create_reflection(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Json(mut req): Json<CreateReflectionBody>,
) -> Response {
    if let Err(r) = guard_fields_mut(&state, &mut [&mut req.title, &mut req.rationale]) {
        return *r;
    }
    if let Err(r) = guard_json_value(&state, &mut req.payload) {
        return *r;
    }
    match create_custom_proposal(
        &state,
        actor_from_headers(&headers, "api"),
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
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn apply_reflection(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    match apply_reflection_proposal(&state, actor_from_headers(&headers, "ui"), &id).await {
        Ok(prop) => Json(json!({ "ok": true, "proposal": prop })).into_response(),
        Err(e) => {
            if let Some(resp) = revision_conflict_resp(&e, Value::Null) {
                return resp;
            }
            err_resp(StatusCode::BAD_REQUEST, e.to_string())
        }
    }
}

pub async fn reject_reflection(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let archive_sources = q
        .get("archive_sources")
        .map(|s| s == "1" || s.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    match crate::reflection::reject_reflection_proposal(
        &state,
        actor_from_headers(&headers, "ui"),
        &id,
        archive_sources,
    ) {
        Ok(archived_learning_ids) => Json(json!({
            "ok": true,
            "id": id,
            "status": "rejected",
            "archived_learning_ids": archived_learning_ids,
        }))
        .into_response(),
        Err(e) => {
            if let Some(resp) = revision_conflict_resp(&e, Value::Null) {
                return resp;
            }
            if e.to_string().contains("not found") {
                return err_resp(StatusCode::NOT_FOUND, e.to_string());
            }
            err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
        }
    }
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
}

pub async fn reflection_manage(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Json(req): Json<ReflectionManageBody>,
) -> Response {
    match req.action.as_str() {
        "list" => {
            let (_, scope_filter) = resolve_read_scope(&state, &headers, None, false);
            let list = state
                .store
                .list_reflection_proposals(req.status.as_deref(), 50, &scope_filter)
                .unwrap_or_default();
            Json(json!({ "proposals": list })).into_response()
        }
        "scan" => scan_reflections(SpaceState(state), headers).await,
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
                headers,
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
                }),
            )
            .await
        }
        "apply" => {
            let Some(id) = req.id else {
                return err_resp(StatusCode::BAD_REQUEST, "id is required for apply");
            };
            apply_reflection(SpaceState(state), headers, Path(id)).await
        }
        "reject" => {
            let Some(id) = req.id else {
                return err_resp(StatusCode::BAD_REQUEST, "id is required for reject");
            };
            let mut q = HashMap::new();
            if req.archive_sources {
                q.insert("archive_sources".into(), "true".into());
            }
            reject_reflection(SpaceState(state), headers, Path(id), Query(q)).await
        }
        other => err_resp(
            StatusCode::BAD_REQUEST,
            format!("unknown reflection action: {}", other),
        ),
    }
}
