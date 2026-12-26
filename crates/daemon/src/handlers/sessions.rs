use super::request_ctx::{cwd_from_headers, err_resp, session_id_from_headers};
use crate::state::SpaceState;
use axum::extract::Path;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_core::branding::DEFAULT_SCOPE_ID;
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
pub struct RegisterSessionBody {
    pub session_id: String,
    #[serde(default)]
    pub client_name: String,
    #[serde(default)]
    pub scope_id: String,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub repo_root: String,
}

pub async fn register_session(
    SpaceState(state): SpaceState,
    Json(body): Json<RegisterSessionBody>,
) -> Response {
    let scope = if body.scope_id.trim().is_empty() {
        DEFAULT_SCOPE_ID
    } else {
        body.scope_id.trim()
    };
    let prev = state.store.get_session(&body.session_id).ok().flatten();
    match state.store.upsert_session(
        &body.session_id,
        &body.client_name,
        &body.cwd,
        &body.repo_root,
        scope,
    ) {
        Ok(rec) => {
            state
                .registry
                .record_session_route(&rec.session_id, &state.space, &rec.cwd);
            let changed = match prev {
                Some(p) => {
                    p.client_name != rec.client_name
                        || p.cwd != rec.cwd
                        || p.repo_root != rec.repo_root
                        || p.scope_id != rec.scope_id
                }
                None => true,
            };
            if changed {
                state.emit(
                    "session_started",
                    &rec.session_id,
                    rec.bound_workstream_id.clone(),
                    None,
                );
            }
            Json(json!(rec)).into_response()
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn delete_session(SpaceState(state): SpaceState, Path(id): Path<String>) -> Response {
    match state.store.end_session(&id) {
        Ok(()) => {
            state.emit("session_ended", &id, None, None);
            Json(json!({ "ok": true })).into_response()
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize, Default)]
pub struct AckSessionBody {
    pub session_id: Option<String>,
    pub reason: Option<String>,
}

pub async fn ack_session(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    body: Option<Json<AckSessionBody>>,
) -> Response {
    let req = body.map(|b| b.0).unwrap_or_default();
    let sid = req
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| session_id_from_headers(&headers));
    let cwd = cwd_from_headers(&headers);
    let _ = state.citations.flush(&state.store);
    match state.store.ack_sessions(sid.as_deref(), cwd.as_deref()) {
        Ok(count) => {
            let mut resp = json!({
                "ok": true,
                "acknowledged_sessions": count,
                "reason": req.reason.unwrap_or_default(),
            });
            if count == 0 {
                resp["warning"] = json!(
                    "No active session matched. Pass --session-id <id> from the SessionStart/Stop banner."
                );
            }
            Json(resp).into_response()
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn list_sessions(SpaceState(state): SpaceState) -> Response {
    match state.store.list_active_sessions() {
        Ok(list) => Json(json!({ "sessions": list })).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}
