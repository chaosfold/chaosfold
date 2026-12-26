use super::request_ctx::{
    actor_from_headers, cwd_from_headers, err_resp, guard_fields_mut, mark_persisted_from_headers,
    resolve_active_scope, resolve_effective_session_id, resolve_optional_workstream_id,
    resolve_read_scope, session_bound_workstream_id, session_id_from_headers, HandlerResult,
};
use crate::state::{AppState, SpaceState};
use axum::extract::Query;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_core::branding::DEFAULT_SCOPE_ID;
use kernel_core::models::{new_ulid, now_utc_rfc3339};
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;

#[derive(Deserialize)]
pub struct TimelineCreateBody {
    #[serde(default = "default_milestone")]
    pub kind: String,
    pub summary: String,
    #[serde(default)]
    pub details: String,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub commit_sha: String,
    pub workstream_id: Option<String>,
    pub todo_id: Option<String>,
    pub scope_id: Option<String>,
    pub stage: Option<String>,
    #[serde(default)]
    pub no_workstream: bool,
}

fn default_milestone() -> String {
    "milestone".into()
}

fn resolve_timeline_context(
    state: &AppState,
    headers: &HeaderMap,
    req: &TimelineCreateBody,
) -> HandlerResult<(Option<String>, String, Option<String>)> {
    let explicit_ws = resolve_optional_workstream_id(state, req.workstream_id.as_deref())?;
    let explicit_scope = req
        .scope_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let cwd = cwd_from_headers(headers);
    let active_scope = resolve_active_scope(state, headers);
    let (sid, explicit_sid) =
        resolve_effective_session_id(state, headers, cwd.as_deref(), &active_scope);
    let ws_id = if req.no_workstream {
        None
    } else if explicit_ws.is_some() {
        explicit_ws
    } else if explicit_scope == Some(DEFAULT_SCOPE_ID) {
        None
    } else {
        session_bound_workstream_id(state, &sid, explicit_sid, cwd.as_deref())
    };
    let target_scope = explicit_scope
        .map(ToString::to_string)
        .unwrap_or(active_scope);
    Ok((ws_id, target_scope, cwd))
}

pub async fn create_timeline(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Json(mut req): Json<TimelineCreateBody>,
) -> Response {
    if let Err(r) = guard_fields_mut(&state, &mut [&mut req.summary, &mut req.details]) {
        return *r;
    }
    if let Some(ref mut st) = req.stage {
        if let Err(r) = guard_fields_mut(&state, &mut [st]) {
            return *r;
        }
    }
    let (ws_id, target_scope, cwd) = match resolve_timeline_context(&state, &headers, &req) {
        Ok(v) => v,
        Err(r) => return *r,
    };
    let metadata = match req.stage.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(stage) => json!({ "stage": stage }),
        None => json!({}),
    };
    let id = format!("tml_{}", new_ulid());
    let op = kernel_store::MonotonicOp::TimelineAppend {
        id: id.clone(),
        timestamp: now_utc_rfc3339(),
        workstream_id: ws_id.clone(),
        todo_id: req.todo_id,
        kind: req.kind,
        summary: req.summary,
        details: req.details,
        files: req.files,
        commit_sha: req.commit_sha,
        metadata,
    };
    match state.store.append_monotonic_ops(
        actor_from_headers(&headers, "api"),
        Some(&target_scope),
        vec![op],
    ) {
        Ok(_) => {
            let sid_opt = session_id_from_headers(&headers);
            let has_project_edits = req.no_workstream
                && state
                    .store
                    .has_active_project_file_touches(sid_opt.as_deref(), cwd.as_deref())
                    .unwrap_or(false);
            let mut resp = json!({ "id": id, "ok": true });
            if has_project_edits {
                resp["warning"] = json!(
                    "Project file edits remain unpersisted to a workstream; run `chaosfold ws bind <slug>` or `chaosfold ws create <slug>` + `chaosfold ws update` (and `chaosfold todo`) to persist project work."
                );
            } else {
                mark_persisted_from_headers(&state, &headers);
            }
            state.emit("timeline_appended", &id, ws_id, None);
            Json(resp).into_response()
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn list_timeline(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let ws = q.get("workstream_id").map(|s| s.as_str());
    let limit = q.get("limit").and_then(|s| s.parse().ok()).unwrap_or(50);
    let (_, scope_filter) =
        resolve_read_scope(&state, &headers, q.get("scope").map(|s| s.as_str()), true);
    match state.store.list_timeline(ws, limit, &scope_filter) {
        Ok(events) => Json(json!({ "events": events })).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}
