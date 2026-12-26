use crate::state::AppState;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_app::common::{self, ControlPlaneError, GuardError, RequestFacts};
use kernel_core::branding::DEFAULT_SCOPE_ID;
use kernel_core::ops::ActorRef;
use kernel_core::scope::ScopeFilter;
use kernel_core::skill_bundle::extract_inline_skill_files;
use kernel_store::RevisionConflictError;
use serde_json::{json, Value};

pub(super) type HandlerResult<T> = Result<T, Box<Response>>;

pub(crate) use kernel_app::common::{
    canonicalize_existing_cwd, commit_with_implicit_cas, workstream_matches_cwd,
};

pub(crate) fn control_plane_err_resp(err: ControlPlaneError) -> Response {
    match err {
        ControlPlaneError::BadRequest(msg) => err_resp(StatusCode::BAD_REQUEST, msg),
        ControlPlaneError::NotFound(msg) => err_resp(StatusCode::NOT_FOUND, msg),
        ControlPlaneError::ConflictMessage(msg) => err_resp(StatusCode::CONFLICT, msg),
        ControlPlaneError::RevisionConflict {
            expected,
            actual,
            current,
        } => (
            StatusCode::CONFLICT,
            Json(json!({
                "error": "revision_conflict",
                "expected": expected,
                "actual": actual,
                "current": current,
            })),
        )
            .into_response(),
        ControlPlaneError::SecretDetected(hits) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({
                "error": "secret_detected",
                "matches": hits,
                "hint": "Remove secrets/API keys/webhooks before persisting to the immutable OpLog."
            })),
        )
            .into_response(),
        ControlPlaneError::Unprocessable(msg) => err_resp(StatusCode::UNPROCESSABLE_ENTITY, msg),
        ControlPlaneError::Internal(msg) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, msg),
    }
}

fn guard_err_resp(err: GuardError) -> Box<Response> {
    Box::new(control_plane_err_resp(ControlPlaneError::from(err)))
}

pub(crate) fn extract_request_facts(headers: &HeaderMap, client_fallback: &str) -> RequestFacts {
    RequestFacts {
        actor: actor_from_headers(headers, client_fallback),
        header_scope: scope_from_headers(headers),
        header_cwd: cwd_from_headers(headers),
        header_session_id: session_id_from_headers(headers),
        if_match_revision: if_match_from_headers(headers),
    }
}

pub(crate) fn session_id_from_headers(headers: &HeaderMap) -> Option<String> {
    headers
        .get(kernel_core::protocol::HEADER_SESSION_ID)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub(super) fn is_cli_client_request(headers: &HeaderMap) -> bool {
    headers
        .get(kernel_core::protocol::HEADER_CLIENT)
        .and_then(|v| v.to_str().ok())
        .map(|s| {
            s.trim()
                .eq_ignore_ascii_case(kernel_core::protocol::CLI_CLIENT_ID)
        })
        .unwrap_or(false)
}

pub(super) fn scope_from_headers(headers: &HeaderMap) -> Option<String> {
    headers
        .get(kernel_core::protocol::HEADER_SCOPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub(crate) fn cwd_from_headers(headers: &HeaderMap) -> Option<String> {
    headers
        .get(kernel_core::protocol::HEADER_CWD)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(canonicalize_existing_cwd)
}

pub(crate) fn resolve_effective_session_id(
    state: &AppState,
    headers: &HeaderMap,
    effective_cwd: Option<&str>,
    active_scope: &str,
) -> (String, bool) {
    let header_sid = session_id_from_headers(headers);
    common::resolve_effective_session_id(
        &state.store,
        header_sid.as_deref(),
        effective_cwd,
        active_scope,
    )
}

pub(super) fn session_bound_workstream_id(
    state: &AppState,
    sid: &str,
    explicit_sid: bool,
    cwd: Option<&str>,
) -> Option<String> {
    common::session_bound_workstream_id(&state.store, sid, explicit_sid, cwd)
}

pub(super) fn resolve_optional_workstream_id(
    state: &AppState,
    raw: Option<&str>,
) -> HandlerResult<Option<String>> {
    common::resolve_optional_workstream_id(&state.store, raw)
        .map_err(|e| Box::new(control_plane_err_resp(e)))
}

pub(crate) fn mark_persisted_from_headers(state: &AppState, headers: &HeaderMap) {
    let _ = state.citations.flush(&state.store);
    let cleared_by_sid = session_id_from_headers(headers)
        .and_then(|sid| state.store.mark_session_persisted(&sid).ok())
        .unwrap_or(0);
    if cleared_by_sid == 0 {
        if let Some(cwd) = cwd_from_headers(headers) {
            let _ = state.store.mark_cwd_sessions_persisted(&cwd);
        }
    }
}

pub(crate) fn resolve_active_scope(state: &AppState, headers: &HeaderMap) -> String {
    if let Some(s) = scope_from_headers(headers) {
        return state.store.resolve_canonical_scope(&s);
    }
    if let Some(sid) = session_id_from_headers(headers) {
        if let Some(sess) = state.store.get_session(&sid).ok().flatten() {
            return state.store.resolve_canonical_scope(&sess.scope_id);
        }
    }
    DEFAULT_SCOPE_ID.to_string()
}

/// Resolve read ScopeFilter:
/// - If explicit `requested` query/body param is given (e.g. `all`, `personal`, `project:...`), apply it.
/// - If `X-Kernel-Scope` or session scope is present (agent CLI request), apply layered `[active, personal]` per `scope_mode`.
/// - Otherwise (unscoped Web UI GET without `?scope=`), return `ScopeFilter::All`.
pub(crate) fn resolve_read_scope(
    state: &AppState,
    headers: &HeaderMap,
    requested: Option<&str>,
    default_all_when_unscoped: bool,
) -> (String, ScopeFilter) {
    let facts = extract_request_facts(headers, "api");
    common::resolve_read_scope(&state.store, &facts, requested, default_all_when_unscoped)
}

pub(crate) fn if_match_from_headers(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::IF_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().trim_matches('"').to_string())
        .filter(|s| !s.is_empty())
}

pub(crate) fn revision_conflict_resp(err: &anyhow::Error, current: Value) -> Option<Response> {
    let conflict = err.downcast_ref::<RevisionConflictError>()?;
    Some(control_plane_err_resp(ControlPlaneError::RevisionConflict {
        expected: conflict.expected.clone(),
        actual: conflict.actual.clone(),
        current,
    }))
}

pub(crate) fn actor_from_headers(headers: &HeaderMap, client_fallback: &str) -> ActorRef {
    ActorRef {
        kind: "agent".into(),
        client: client_fallback.into(),
        session_id: session_id_from_headers(headers),
    }
}

pub(crate) fn err_resp(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(json!({ "error": msg.into() }))).into_response()
}

pub(super) fn json_or_500<T: serde::Serialize>(res: anyhow::Result<T>) -> Response {
    match res {
        Ok(v) => Json(v).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub(crate) fn guard_text(state: &AppState, text: &str) -> HandlerResult<String> {
    common::guard_text(&state.store, text).map_err(guard_err_resp)
}

pub(crate) fn guard_mut(state: &AppState, text: &mut String) -> HandlerResult<()> {
    common::guard_mut(&state.store, text).map_err(guard_err_resp)
}

pub(crate) fn guard_fields_mut(
    state: &AppState,
    fields: &mut [&mut String],
) -> HandlerResult<()> {
    common::guard_fields_mut(&state.store, fields).map_err(guard_err_resp)
}

pub(crate) fn guard_opt_mut(state: &AppState, field: &mut Option<String>) -> HandlerResult<()> {
    common::guard_opt_mut(&state.store, field).map_err(guard_err_resp)
}

pub(crate) fn guard_vec_mut(state: &AppState, items: &mut [String]) -> HandlerResult<()> {
    common::guard_vec_mut(&state.store, items).map_err(guard_err_resp)
}

pub(crate) fn guard_json_value(state: &AppState, val: &mut Value) -> HandlerResult<()> {
    common::guard_json_value(&state.store, val).map_err(guard_err_resp)
}

pub(crate) fn guard_skill_bundle_mut(
    state: &AppState,
    bundle: &mut kernel_core::skill_bundle::SkillBundle,
) -> HandlerResult<()> {
    for content in bundle.files.values_mut() {
        guard_mut(state, content)?;
    }
    guard_fields_mut(state, &mut [&mut bundle.title, &mut bundle.description])?;
    bundle.recompute_integrity();
    Ok(())
}

pub(super) fn guard_inline_skill_probe(
    state: &AppState,
    probe: &mut crate::external_assets::ProbeOutcome,
) -> HandlerResult<()> {
    let Some(mut files) = extract_inline_skill_files(&probe.schema) else {
        return Ok(());
    };
    for content in files.values_mut() {
        guard_mut(state, content)?;
    }
    let new_hash = kernel_core::skill_bundle::compute_skill_bundle_hash(&files);
    let new_bytes: i64 = files.values().map(|v| v.len() as i64).sum();
    let obj = probe
        .schema
        .as_object_mut()
        .expect("inline skill schema object");
    for k in ["detected_title", "detected_description"] {
        let s = obj
            .get(k)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let clean = guard_text(state, &s)?;
        obj.insert(k.into(), json!(clean));
    }
    obj.insert("bundle_blake3".into(), json!(new_hash));
    obj.insert("files".into(), json!(files));
    probe.etag = format!("bundle:{}", &new_hash[..16]);
    probe.byte_size = new_bytes;
    Ok(())
}
