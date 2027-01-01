use super::request_ctx::{
    err_resp, guard_fields_mut, resolve_optional_workstream_id, session_bound_workstream_id,
    DaemonRequestContext, HandlerResult,
};
use crate::state::{AppState, SpaceState};
use axum::extract::Query;
use axum::http::StatusCode;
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

fn authorize_timeline_refs(
    state: &AppState,
    auth_cap: &kernel_app::common::CallerReadCap,
    ws_id: Option<&str>,
    todo_id: Option<&str>,
) -> HandlerResult<Option<String>> {
    if let Some(tid) = todo_id.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(td) = state
            .store
            .get_todo(tid)
            .map_err(|e| Box::new(err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())))?
        {
            auth_cap
                .ensure_entity_in_scope(&state.store, "todo", &td.id, &td.scope_id)
                .map_err(|e| Box::new(super::request_ctx::control_plane_err_resp(e)))?;
        }
    }
    let Some(id) = ws_id else {
        return Ok(None);
    };
    let Some(ws) = state
        .store
        .get_workstream_by_id_or_slug(id)
        .map_err(|e| Box::new(err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())))?
    else {
        return Ok(None);
    };
    auth_cap
        .ensure_entity_in_scope(&state.store, "workstream", &ws.slug, &ws.scope_id)
        .map_err(|e| Box::new(super::request_ctx::control_plane_err_resp(e)))?;
    kernel_app::common::WriteScopeTarget::try_from_optional(&state.store, Some(&ws.scope_id))
        .map_err(|e| Box::new(super::request_ctx::control_plane_err_resp(e)))
        .map(|opt| opt.map(kernel_app::common::WriteScopeTarget::into_string))
}

fn resolve_timeline_context(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    cap: &kernel_app::common::CallerScopeCap,
    req: &TimelineCreateBody,
) -> HandlerResult<(Option<String>, String)> {
    let auth_cap = cap
        .ambient_read_cap(&state.store, true)
        .map_err(|e| Box::new(super::request_ctx::control_plane_err_resp(e)))?;
    let explicit_ws = resolve_optional_workstream_id(state, req.workstream_id.as_deref())?;
    let explicit_scope = kernel_app::common::WriteScopeTarget::try_from_optional(
        &state.store,
        req.scope_id.as_deref(),
    )
    .map_err(|e| Box::new(super::request_ctx::control_plane_err_resp(e)))?
    .map(kernel_app::common::WriteScopeTarget::into_string);
    let cwd = req_ctx.cwd();
    let active_scope = cap.active_scope();
    let (sid, explicit_sid) = req_ctx.resolve_effective_session_id(state, cwd, active_scope);
    let ws_id = if req.no_workstream {
        None
    } else if explicit_ws.is_some() {
        explicit_ws
    } else if explicit_scope.as_deref() == Some(DEFAULT_SCOPE_ID) {
        None
    } else {
        session_bound_workstream_id(state, &sid, explicit_sid, cwd, &auth_cap)
    };
    let ws_scope = authorize_timeline_refs(state, &auth_cap, ws_id.as_deref(), req.todo_id.as_deref())?;
    let target_scope = match explicit_scope.or(ws_scope) {
        Some(s) => s,
        None => cap
            .write_target(&state.store, None)
            .map_err(|e| Box::new(super::request_ctx::control_plane_err_resp(e)))?
            .into_string(),
    };
    auth_cap
        .ensure_entity_in_scope(&state.store, "timeline", "timeline", &target_scope)
        .map_err(|e| Box::new(super::request_ctx::control_plane_err_resp(e)))?;
    Ok((ws_id, target_scope))
}

pub async fn create_timeline(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Json(mut req): Json<TimelineCreateBody>,
) -> Response {
    if req.kind.trim().eq_ignore_ascii_case("stage_transition") {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "stage_transition timeline events have been retired; use milestone, decision, note, or another active kind",
        );
    }
    if let Err(r) = guard_fields_mut(&state, &mut [&mut req.summary, &mut req.details]) {
        return *r;
    }
    let _ = &req.stage; // Ignored legacy field kept optional for HTTP JSON compatibility
    let cap = match req_ctx
        .resolve_scope_cap(&state, kernel_app::common::ScopePreset::ScopedAction, None)
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let (ws_id, target_scope) = match resolve_timeline_context(&state, &req_ctx, &cap, &req) {
        Ok(v) => v,
        Err(r) => return *r,
    };
    let metadata = json!({});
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
        req_ctx.actor("api"),
        Some(&target_scope),
        vec![op],
    ) {
        Ok(_) => {
            let has_project_edits = req.no_workstream
                && state
                    .store
                    .has_active_project_file_touches(req_ctx.session_id(), req_ctx.cwd())
                    .unwrap_or(false);
            let mut resp = json!({ "id": id, "ok": true });
            if has_project_edits {
                resp["warning"] = json!(
                    "Project file edits remain unpersisted to a workstream; run `chaosfold ws bind <slug>` or `chaosfold ws create <slug>` + `chaosfold ws update` (and `chaosfold todo`) to persist project work."
                );
            } else {
                req_ctx.mark_persisted(&state);
            }
            state.emit("timeline_appended", &id, ws_id, None);
            Json(resp).into_response()
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn list_timeline(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let ws = q.get("workstream_id").map(|s| s.as_str());
    let limit = q.get("limit").and_then(|s| s.parse().ok()).unwrap_or(50);
    let cap = match req_ctx
        .resolve_scope_cap(
            &state,
            kernel_app::common::ScopePreset::CollectionRead,
            q.get("scope").map(|s| s.as_str()),
        )
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let scope_filter = cap.read_filter();
    match state.store.list_timeline(ws, limit, &scope_filter) {
        Ok(events) => Json(json!({ "events": events })).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}
