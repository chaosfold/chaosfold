use crate::state::{decode_cwd_header, decode_scope_header, AppState};
use axum::body::Body;
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, Request, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_app::common::{
    self, CallerReadCap, CallerScopeCap, ControlPlaneError, GuardError, RequestFacts, ScopePreset,
};
use kernel_core::ops::ActorRef;
use kernel_core::protocol::WritePrecondition;
use kernel_core::skill_bundle::extract_inline_skill_files;
use serde_json::{json, Value};

pub(super) type HandlerResult<T> = Result<T, Box<Response>>;

/// Reconcile optional `scope` and `scope_id` wire fields without Serde alias duplicate-field 422s.
/// Accepts either field alone or matching trimmed values; returns `400 Bad Request` on conflict.
pub(crate) fn reconcile_scope_aliases(
    scope: Option<String>,
    scope_id: Option<String>,
) -> HandlerResult<Option<String>> {
    let s1 = scope
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let s2 = scope_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    match (s1, s2) {
        (Some(a), Some(b)) if a != b => Err(Box::new(err_resp(
            StatusCode::BAD_REQUEST,
            format!("conflicting scope ('{a}') and scope_id ('{b}') parameters"),
        ))),
        (Some(a), _) => Ok(Some(a)),
        (None, b) => Ok(b),
    }
}

pub(crate) fn reconcile_query_scope(
    q: &std::collections::HashMap<String, String>,
) -> HandlerResult<Option<String>> {
    reconcile_scope_aliases(q.get("scope").cloned(), q.get("scope_id").cloned())
}

pub(crate) use kernel_app::common::{
    canonicalize_existing_cwd, commit_with_implicit_cas, workstream_matches_cwd,
};

/// Single-authority validated request context extracted once per HTTP request via Axum
/// `FromRequestParts` (populated once by `validate_context_headers_middleware`).
#[derive(Debug, Clone, Default)]
pub struct DaemonRequestContext {
    header_scope: Option<String>,
    header_cwd: Option<String>,
    raw_header_cwd: Option<String>,
    header_session_id: Option<String>,
    if_match_revision: Option<String>,
    is_cli_client: bool,
}

impl DaemonRequestContext {
    pub(crate) fn from_headers(headers: &HeaderMap) -> HandlerResult<Self> {
        let header_scope = decode_scope_header(headers)
            .map_err(|msg| Box::new(err_resp(StatusCode::BAD_REQUEST, msg)))?
            .filter(|s| !kernel_core::scope::is_scope_filter_keyword(s));
        let raw_header_cwd = decode_cwd_header(headers)
            .map_err(|msg| Box::new(err_resp(StatusCode::BAD_REQUEST, msg)))?;
        let header_cwd = raw_header_cwd.as_deref().map(canonicalize_existing_cwd);
        let header_session_id = headers
            .get(kernel_core::protocol::HEADER_SESSION_ID)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let is_cli_client = headers
            .get(kernel_core::protocol::HEADER_CLIENT)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| {
                s.trim()
                    .eq_ignore_ascii_case(kernel_core::protocol::CLI_CLIENT_ID)
            });
        let raw_if_match: Vec<&[u8]> = headers
            .get_all(header::IF_MATCH)
            .iter()
            .map(|v| v.as_bytes())
            .collect();
        let if_match_revision = WritePrecondition::parse_strict_if_match_headers(&raw_if_match)
            .map_err(|msg| Box::new(err_resp(StatusCode::BAD_REQUEST, msg)))?;
        Ok(Self {
            header_scope,
            header_cwd,
            raw_header_cwd,
            header_session_id,
            if_match_revision,
            is_cli_client,
        })
    }

    pub(crate) fn cwd(&self) -> Option<&str> {
        self.header_cwd.as_deref()
    }

    pub(crate) fn raw_cwd(&self) -> Option<&str> {
        self.raw_header_cwd.as_deref()
    }

    pub(crate) fn session_id(&self) -> Option<&str> {
        self.header_session_id.as_deref()
    }

    pub(crate) fn if_match(&self) -> Option<&str> {
        self.if_match_revision.as_deref()
    }

    pub(crate) fn is_cli_client(&self) -> bool {
        self.is_cli_client
    }

    pub(crate) fn actor(&self, client_fallback: &str) -> ActorRef {
        ActorRef {
            kind: "agent".into(),
            client: client_fallback.into(),
            session_id: self.header_session_id.clone(),
        }
    }

    pub(crate) fn request_facts(&self, client_fallback: &str) -> RequestFacts {
        RequestFacts {
            actor: self.actor(client_fallback),
            header_scope: self.header_scope.clone(),
            header_cwd: self.header_cwd.clone(),
            header_session_id: self.header_session_id.clone(),
            if_match_revision: self.if_match_revision.clone(),
        }
    }

    /// Merge validated `If-Match` header with optional body `expected_revision` through the
    /// single strict [`WritePrecondition`] policy (`400 Bad Request` on conflicting values).
    pub(crate) fn resolve_precondition(
        &self,
        body_expected_revision: Option<&str>,
    ) -> HandlerResult<WritePrecondition> {
        WritePrecondition::from_if_match_and_body(
            self.if_match_revision.as_deref(),
            body_expected_revision,
        )
        .map_err(|msg| Box::new(err_resp(StatusCode::BAD_REQUEST, msg)))
    }

    /// Reject any explicit revision precondition (`If-Match` header OR body `expected_revision`,
    /// including create-only `""`) on endpoints that do not accept explicit CAS preconditions.
    pub(crate) fn reject_explicit_precondition(
        &self,
        body_expected_revision: Option<&str>,
        err_msg: &str,
    ) -> HandlerResult<()> {
        if self.if_match_revision.is_some() || body_expected_revision.is_some() {
            return Err(Box::new(err_resp(StatusCode::BAD_REQUEST, err_msg)));
        }
        Ok(())
    }

    pub(crate) fn resolve_effective_session_id(
        &self,
        state: &AppState,
        effective_cwd: Option<&str>,
        active_scope: &str,
    ) -> (String, bool) {
        common::resolve_effective_session_id(
            &state.store,
            self.header_session_id.as_deref(),
            effective_cwd,
            active_scope,
        )
    }

    pub(crate) fn mark_persisted(&self, state: &AppState) {
        let _ = state.citations.flush(&state.store);
        let cleared_by_sid = self
            .header_session_id
            .as_deref()
            .and_then(|sid| state.store.mark_session_persisted(sid).ok())
            .unwrap_or(0);
        if cleared_by_sid == 0 {
            if let Some(cwd) = self.header_cwd.as_deref() {
                let _ = state.store.mark_cwd_sessions_persisted(cwd);
            }
        }
    }

    /// Single fallible entry point deriving caller scope provenance, canonical concrete
    /// `active_scope`, and monotonic [`CallerReadCap`]. Offloads CWD git probing to Tokio's
    /// blocking pool whenever `header_scope` is absent and a CWD directory may be inspected.
    pub(crate) async fn resolve_scope_cap(
        &self,
        state: &AppState,
        preset: ScopePreset<'_>,
        requested: Option<&str>,
    ) -> HandlerResult<CallerScopeCap> {
        let facts = self.request_facts("api");
        let body_cwd_present = matches!(
            preset,
            ScopePreset::WorkstreamAction {
                body_cwd: Some(c)
            } if !c.trim().is_empty()
        );
        let has_concrete_header_scope = self
            .header_scope
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty() && !kernel_core::scope::is_scope_filter_keyword(s));
        let may_probe_cwd = !has_concrete_header_scope
            && (body_cwd_present || self.header_cwd.is_some());
        if !may_probe_cwd {
            return CallerScopeCap::derive(&state.store, &facts, preset, requested)
                .map_err(|e| Box::new(control_plane_err_resp(e)));
        }
        let store = state.store.clone();
        let owned_req = requested.map(ToString::to_string);
        let (is_col, owned_body_cwd) = match preset {
            ScopePreset::CollectionRead => (true, None),
            ScopePreset::ScopedAction => (false, None),
            ScopePreset::WorkstreamAction { body_cwd } => {
                (false, Some(body_cwd.map(ToString::to_string)))
            }
        };
        let derived = tokio::task::spawn_blocking(move || {
            let owned_preset = match owned_body_cwd {
                Some(ref opt) => ScopePreset::WorkstreamAction {
                    body_cwd: opt.as_deref(),
                },
                None if is_col => ScopePreset::CollectionRead,
                None => ScopePreset::ScopedAction,
            };
            CallerScopeCap::derive(&store, &facts, owned_preset, owned_req.as_deref())
        })
        .await
        .map_err(|e| {
            Box::new(err_resp(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("scope resolution worker failed: {e}"),
            ))
        })?;
        derived.map_err(|e| Box::new(control_plane_err_resp(e)))
    }
}

impl<S: Send + Sync> FromRequestParts<S> for DaemonRequestContext {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        _state: &S,
    ) -> std::result::Result<Self, Self::Rejection> {
        if let Some(ctx) = parts.extensions.get::<DaemonRequestContext>() {
            return Ok(ctx.clone());
        }
        Self::from_headers(&parts.headers).map_err(|resp| *resp)
    }
}

pub(crate) fn control_plane_err_resp(err: ControlPlaneError) -> Response {
    match err {
        ControlPlaneError::BadRequest(msg) => err_resp(StatusCode::BAD_REQUEST, msg),
        ControlPlaneError::Forbidden(msg) => err_resp(StatusCode::FORBIDDEN, msg),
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

pub(crate) async fn validate_context_headers_middleware(
    mut req: Request<Body>,
    next: Next,
) -> Response {
    let ctx = match DaemonRequestContext::from_headers(req.headers()) {
        Ok(ctx) => ctx,
        Err(resp) => return *resp,
    };
    req.extensions_mut().insert(ctx);
    next.run(req).await
}

pub(super) fn session_bound_workstream_id(
    state: &AppState,
    sid: &str,
    explicit_sid: bool,
    cwd: Option<&str>,
    read_cap: &CallerReadCap,
) -> Option<String> {
    common::session_bound_workstream_id(&state.store, sid, explicit_sid, cwd, read_cap)
}

pub(super) fn resolve_optional_workstream_id(
    state: &AppState,
    raw: Option<&str>,
) -> HandlerResult<Option<String>> {
    common::resolve_optional_workstream_id(&state.store, raw)
        .map_err(|e| Box::new(control_plane_err_resp(e)))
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
