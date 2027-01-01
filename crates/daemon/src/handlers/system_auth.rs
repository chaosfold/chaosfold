use super::request_ctx::{
    control_plane_err_resp, err_resp, reconcile_query_scope, DaemonRequestContext,
};
use crate::state::{AppState, SpaceState};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures_util::stream::Stream;
use kernel_core::branding::{APP_NAME, APP_VERSION, BUILD_GIT_SHA};
use kernel_core::models::now_utc_rfc3339;
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use std::convert::Infallible;
use tokio_stream::wrappers::BroadcastStream;

pub async fn healthz(State(state): State<AppState>) -> impl IntoResponse {
    Json(json!({
        "status": "ok",
        "app": APP_NAME,
        "version": APP_VERSION,
        "git_sha": BUILD_GIT_SHA,
        "b64_context_headers": true,
        "replica_id": state.store.replica().replica_id,
        "device_label": state.store.replica().device_label,
    }))
}

/// Home-specific graceful shutdown endpoint mounted STRICTLY on the local UDS (`0600`) listener.
/// Replaces stale PID-file signaling during daemon upgrades (`P1-06`).
pub async fn admin_shutdown(State(state): State<AppState>) -> impl IntoResponse {
    state.registry.notify_shutdown();
    Json(json!({
        "ok": true,
        "shutting_down": true,
    }))
}

pub async fn status(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    cookie_authed: Option<axum::Extension<crate::security::CookieAuthenticatedRequest>>,
) -> Response {
    let status_revision = state.registry.status_revision();
    let counts = state.store.table_counts().unwrap_or_default();
    let sessions = state.store.list_active_sessions().unwrap_or_default();
    let sync_status = state.sync.snapshot(&state.store);
    let upgrade_required_spaces = state.registry.upgrade_required_spaces();
    let body = Json(json!({
        "daemon_running": true,
        "app": APP_NAME,
        "version": APP_VERSION,
        "git_sha": BUILD_GIT_SHA,
        "space": state.space,
        "home": state.store.home(),
        "memory_dir": state.store.home(),
        "data_dir": state.store.data_dir(),
        "http_port": state.http_port,
        "demo_mode": state.registry.is_demo_mode(),
        "replica": state.store.replica(),
        "counts": counts,
        "active_sessions": sessions,
        "init_memory_count": state.store.graph().init_keys.len(),
        "status_revision": status_revision,
        "storage_capabilities": kernel_sync::sync_storage_capabilities(),
        "upgrade_required": sync_status.upgrade_required,
        "upgrade_required_spaces": upgrade_required_spaces,
    }));
    if cookie_authed.is_some() && !state.registry.is_demo_mode() {
        let cookie = format_auth_cookie_header(&state, &headers);
        return (StatusCode::OK, [(header::SET_COOKIE, cookie)], body).into_response();
    }
    body.into_response()
}

pub async fn list_spaces(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let requested = headers
        .get(kernel_core::protocol::HEADER_SPACE)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| {
            q.get("space")
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        });
    let cwd = match crate::state::decode_cwd_header(&headers) {
        Ok(v) => v,
        Err(msg) => return err_resp(StatusCode::BAD_REQUEST, msg),
    };
    let active_space = match state
        .registry
        .resolve_for_http(requested.as_deref(), cwd.as_deref())
    {
        Ok(resolved) => resolved.space,
        Err(err) if err.status == StatusCode::CONFLICT => {
            requested.unwrap_or_else(|| state.space.clone())
        }
        Err(err) => return err.into_response(),
    };
    Json(json!({
        "active_space": active_space,
        "spaces": state.registry.list_spaces(),
    }))
    .into_response()
}

pub async fn list_scopes(SpaceState(state): SpaceState) -> Response {
    match state.store.list_scopes() {
        Ok(scopes) => Json(json!({
            "scopes": scopes,
            "scope_mode": state.store.live_config().scope_mode,
        }))
        .into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct MergeScopeBody {
    pub from_scope: String,
    pub to_scope: String,
}

pub async fn merge_scope(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Json(body): Json<MergeScopeBody>,
) -> Response {
    match state.store.merge_scope(
        &body.from_scope,
        &body.to_scope,
        req_ctx.actor("api"),
    ) {
        Ok(res) => {
            let canonical_to = res
                .get("to_scope")
                .and_then(|v| v.as_str())
                .unwrap_or(&body.to_scope);
            state.emit("scope_merged", canonical_to, None, None);
            Json(res).into_response()
        }
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

fn authorize_live_entity_history_owner(
    store: &kernel_store::Store,
    eff_cap: &kernel_app::common::CallerReadCap,
    entity_id: &str,
) -> Result<(), kernel_app::common::ControlPlaneError> {
    if matches!(eff_cap.filter(), kernel_core::scope::ScopeFilter::All) {
        return Ok(());
    }
    let owner: Option<(&str, String)> = if let Some(m) = store
        .get_memory(entity_id)
        .map_err(|e| kernel_app::common::ControlPlaneError::Internal(e.to_string()))?
    {
        Some(("memory", m.scope_id))
    } else if let Some(w) = store
        .get_workstream_by_id_or_slug(entity_id)
        .map_err(|e| kernel_app::common::ControlPlaneError::Internal(e.to_string()))?
    {
        Some(("workstream", w.scope_id))
    } else if let Some(t) = store
        .get_todo(entity_id)
        .map_err(|e| kernel_app::common::ControlPlaneError::Internal(e.to_string()))?
    {
        Some(("todo", t.scope_id))
    } else if let Some(l) = store
        .get_learning(entity_id)
        .map_err(|e| kernel_app::common::ControlPlaneError::Internal(e.to_string()))?
    {
        Some(("learning", l.scope_id))
    } else if let Some(a) = store
        .get_asset(entity_id)
        .map_err(|e| kernel_app::common::ControlPlaneError::Internal(e.to_string()))?
    {
        Some(("asset", a.scope_id))
    } else if let Some(r) = store
        .get_recipe_by_id_or_uri(entity_id)
        .map_err(|e| kernel_app::common::ControlPlaneError::Internal(e.to_string()))?
    {
        Some(("recipe", r.scope_id))
    } else if let Some(e) = store
        .get_eval_case(entity_id)
        .map_err(|e| kernel_app::common::ControlPlaneError::Internal(e.to_string()))?
    {
        Some(("eval case", e.scope_id))
    } else if let Some(p) = store
        .get_reflection_proposal(entity_id)
        .map_err(|e| kernel_app::common::ControlPlaneError::Internal(e.to_string()))?
    {
        Some(("reflection proposal", p.scope_id))
    } else if let Some(ts) = store
        .get_transcript_session(entity_id)
        .map_err(|e| kernel_app::common::ControlPlaneError::Internal(e.to_string()))?
    {
        Some(("transcript session", ts.scope_id))
    } else {
        store
            .get_daily_note(entity_id)
            .map_err(|e| kernel_app::common::ControlPlaneError::Internal(e.to_string()))?
            .map(|d| ("daily note", d.scope_id))
    };
    if let Some((kind, scope_id)) = owner {
        eff_cap.ensure_entity_in_scope(store, kind, entity_id, &scope_id)?;
    }
    Ok(())
}

pub async fn entity_history(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Path(entity_id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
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
    let eff_cap = match cap.effective_authority_cap(&state.store) {
        Ok(c) => c,
        Err(err) => return control_plane_err_resp(err),
    };
    if let Err(err) = authorize_live_entity_history_owner(&state.store, &eff_cap, &entity_id) {
        return control_plane_err_resp(err);
    }
    let limit = q.get("limit").and_then(|s| s.parse().ok()).unwrap_or(50);
    match state
        .store
        .entity_history_scoped(&entity_id, limit, eff_cap.filter())
    {
        Ok(history) => {
            if history.is_empty() && !matches!(eff_cap.filter(), kernel_core::scope::ScopeFilter::All)
            {
                let has_foreign = state
                    .store
                    .entity_history(&entity_id, 1)
                    .map(|rows| !rows.is_empty())
                    .unwrap_or(false);
                if has_foreign {
                    return err_resp(
                        StatusCode::FORBIDDEN,
                        format!(
                            "entity history '{}' is outside caller scope '{}'",
                            entity_id,
                            eff_cap.filter().display_label()
                        ),
                    );
                }
            }
            Json(json!({
                "entity_id": entity_id,
                "history": history,
            }))
            .into_response()
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct VaultExportBody {
    pub out_dir: std::path::PathBuf,
    #[serde(default)]
    pub options: kernel_core::vault::VaultExportOptions,
}

pub async fn vault_export(
    SpaceState(state): SpaceState,
    Json(mut body): Json<VaultExportBody>,
) -> Response {
    body.options.space = state.space.clone();
    match kernel_store::export_vault(&state.store, &body.out_dir, &body.options) {
        Ok(report) => Json(report).into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct VaultImportBody {
    pub src_dir: std::path::PathBuf,
    #[serde(default)]
    pub options: kernel_core::vault::VaultImportOptions,
}

pub async fn vault_import(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Json(body): Json<VaultImportBody>,
) -> Response {
    let cap = match req_ctx
        .resolve_scope_cap(&state, kernel_app::common::ScopePreset::ScopedAction, None)
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let actor = req_ctx.actor("vault-import");
    match kernel_store::import_vault_with_default_scope(
        &state.store,
        &body.src_dir,
        &body.options,
        Some(cap.active_scope()),
        actor,
    ) {
        Ok(report) => {
            let changed = report.memories_created
                + report.memories_updated
                + report.edges_created
                + report.skills_created
                + report.skills_updated
                > 0;
            if !report.dry_run && changed {
                req_ctx.mark_persisted(&state);
                state.emit("vault_imported", &report.src_dir, None, None);
            }
            Json(report).into_response()
        }
        Err(e) => {
            if e.downcast_ref::<kernel_store::RevisionConflictError>().is_some()
                || matches!(
                    e.downcast_ref::<kernel_core::error::CoreError>(),
                    Some(kernel_core::error::CoreError::RevisionConflict { .. })
                )
            {
                return super::request_ctx::control_plane_err_resp(
                    kernel_app::common::ControlPlaneError::from_commit_error(
                        e,
                        serde_json::Value::Null,
                    ),
                );
            }
            err_resp(StatusCode::BAD_REQUEST, e.to_string())
        }
    }
}

pub async fn run_doctor(SpaceState(state): SpaceState) -> Response {
    match state.store.doctor_verify() {
        Ok(report) => Json(report).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn list_activity(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let limit = q.get("limit").and_then(|s| s.parse().ok()).unwrap_or(80);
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
    match state.store.list_unified_activity(limit, cap.read_filter()) {
        Ok(items) => Json(json!({ "items": items })).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

fn https_url_origin_and_authority(raw: &str) -> Option<(&str, &str)> {
    let trimmed = raw.trim();
    let rest = trimmed.strip_prefix("https://")?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    (end > 0).then(|| (&trimmed[.."https://".len() + end], &rest[..end]))
}

fn is_allowed_https_header_origin(
    raw_hdr: Option<&str>,
    req_host: Option<&str>,
    policy: &crate::state::AllowedHostsPolicy,
    http_port: u16,
) -> bool {
    let Some((origin, authority)) = raw_hdr.and_then(https_url_origin_and_authority) else {
        return false;
    };
    if !crate::security::origin_allowed(origin, policy, http_port) {
        return false;
    }
    let Some(hdr_host) = kernel_core::config::extract_authority_host(authority) else {
        return false;
    };
    req_host.is_some_and(|h| h == hdr_host || crate::security::is_loopback_host(h))
}

fn is_https_request(state: &AppState, headers: &HeaderMap) -> bool {
    let proto_https = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .and_then(|p| p.split(',').next())
        .is_some_and(|p| p.trim().eq_ignore_ascii_case("https"));
    if proto_https {
        return true;
    }
    let policy = state.registry.allowed_hosts_policy();
    let req_host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .and_then(kernel_core::config::extract_authority_host);
    let origin_raw = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
    if is_allowed_https_header_origin(origin_raw, req_host.as_deref(), &policy, state.http_port) {
        return true;
    }
    let referer_raw = headers.get(header::REFERER).and_then(|v| v.to_str().ok());
    if is_allowed_https_header_origin(referer_raw, req_host.as_deref(), &policy, state.http_port) {
        return true;
    }
    // Preserve `; Secure` on HTTPS-only dynamic hosts (e.g., Tailscale Serve HTTPS) even when
    // a reverse proxy omits `X-Forwarded-Proto` and the browser strips `Referer` on GET /status.
    req_host.as_deref().is_some_and(|host| {
        !crate::security::is_loopback_host(host)
            && policy.allows_origin(true, host)
            && !policy.allows_origin(false, host)
    })
}

fn format_auth_cookie_header(state: &AppState, headers: &HeaderMap) -> String {
    let cookie_name = state.auth_cookie_name();
    let secure_attr = if is_https_request(state, headers) {
        "; Secure"
    } else {
        ""
    };
    if state.registry.is_demo_mode() {
        return format!(
            "{}={}; Path=/; HttpOnly; SameSite=Lax{}",
            cookie_name, state.auth_token, secure_attr
        );
    }
    const AUTH_COOKIE_MAX_AGE_SECS: i64 = 365 * 86_400;
    let expires = (chrono::Utc::now() + chrono::Duration::seconds(AUTH_COOKIE_MAX_AGE_SECS))
        .format("%a, %d %b %Y %H:%M:%S GMT");
    format!(
        "{}={}; Path=/; HttpOnly; SameSite=Lax; Max-Age={}; Expires={}{}",
        cookie_name, state.auth_token, AUTH_COOKIE_MAX_AGE_SECS, expires, secure_attr
    )
}

fn build_auth_cookie_response(state: &AppState, headers: &HeaderMap) -> Response {
    let cookie = format_auth_cookie_header(state, headers);
    (
        StatusCode::OK,
        [(header::SET_COOKIE, cookie)],
        Json(json!({ "ok": true })),
    )
        .into_response()
}

pub async fn auth_exchange(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let tok = match q.get("token") {
        Some(s) => s.as_str(),
        None => "",
    };
    if !crate::security::constant_time_str_eq(tok, &state.auth_token) {
        return err_resp(StatusCode::UNAUTHORIZED, "invalid token");
    }
    build_auth_cookie_response(&state, &headers)
}

#[derive(Deserialize)]
pub struct AuthExchangePostBody {
    pub code: Option<String>,
    pub token: Option<String>,
}

pub async fn auth_exchange_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<AuthExchangePostBody>,
) -> Response {
    if let Some(code) = body.code.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if state.registry.consume_pair_code(code)
            || crate::security::headers_have_valid_auth_cookie(
                &headers,
                &state.auth_token,
                &state.auth_cookie_name(),
            )
        {
            return build_auth_cookie_response(&state, &headers);
        }
        return err_resp(
            StatusCode::UNAUTHORIZED,
            "pairing code is invalid, expired, or already used",
        );
    }
    if let Some(tok) = body.token.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if !crate::security::constant_time_str_eq(tok, &state.auth_token) {
            return err_resp(StatusCode::UNAUTHORIZED, "invalid token");
        }
        return build_auth_cookie_response(&state, &headers);
    }
    err_resp(StatusCode::BAD_REQUEST, "code or token is required")
}

#[derive(Deserialize, Default)]
pub struct AuthPairBody {
    pub ttl_secs: Option<u64>,
    #[serde(default)]
    pub reusable: bool,
}

pub async fn create_auth_pair_code(
    State(state): State<AppState>,
    body: Option<Json<AuthPairBody>>,
) -> Response {
    let req = body.map(|Json(b)| b).unwrap_or_default();
    let remote = kernel_core::remote::load_remote_state(state.registry.global_home());
    if req.reusable && state.registry.is_demo_mode() {
        let (code, reusable) = state.registry.mint_demo_reusable_pair_code();
        return Json(json!({
            "ok": true,
            "code": code,
            "reusable": reusable,
            "ttl_secs": serde_json::Value::Null,
            "expires_at": serde_json::Value::Null,
            "http_port": state.http_port,
            "remote": remote,
        }))
        .into_response();
    }
    let ttl_secs = req.ttl_secs.unwrap_or(60).clamp(15, 300);
    let code = state
        .registry
        .mint_pair_code_with_ttl(std::time::Duration::from_secs(ttl_secs));
    let expires_at = (chrono::Utc::now() + chrono::Duration::seconds(ttl_secs as i64))
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    Json(json!({
        "ok": true,
        "code": code,
        "reusable": false,
        "ttl_secs": ttl_secs,
        "expires_at": expires_at,
        "http_port": state.http_port,
        "remote": remote,
    }))
    .into_response()
}

fn map_sse_broadcast_msg(
    msg: Result<
        kernel_core::models::ServerEvent,
        tokio_stream::wrappers::errors::BroadcastStreamRecvError,
    >,
) -> Option<Result<Event, Infallible>> {
    match msg {
        Ok(ev) => {
            let data = serde_json::to_string(&ev).unwrap_or_default();
            Some(Ok(Event::default().event(ev.event_type).data(data)))
        }
        Err(tokio_stream::wrappers::errors::BroadcastStreamRecvError::Lagged(skipped)) => {
            let data = json!({
                "event_type": "resync",
                "entity_id": "",
                "skipped": skipped,
                "timestamp": now_utc_rfc3339(),
            })
            .to_string();
            Some(Ok(Event::default().event("resync").data(data)))
        }
    }
}

async fn wait_for_shutdown(mut rx: tokio::sync::watch::Receiver<bool>) {
    let _ = rx.changed().await;
}

pub async fn sse_events(
    SpaceState(state): SpaceState,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let space_rx = state.events_tx.subscribe();
    let global_rx = state.registry.subscribe_global_status();
    let shutdown_rx = state.registry.subscribe_shutdown();
    let initial_rev = state.registry.status_revision();
    let initial_opt = (initial_rev > 1)
        .then(|| {
            let initial_ev = kernel_core::models::ServerEvent {
                event_type: crate::state::GLOBAL_STATUS_EVENT_TYPE.to_string(),
                entity_id: state.space.clone(),
                workstream_id: None,
                revision: Some(initial_rev.to_string()),
                timestamp: now_utc_rfc3339(),
            };
            map_sse_broadcast_msg(Ok(initial_ev))
        })
        .flatten();
    let initial_stream = futures_util::stream::iter(initial_opt);
    let space_stream =
        tokio_stream::StreamExt::filter_map(BroadcastStream::new(space_rx), map_sse_broadcast_msg);
    let global_stream =
        tokio_stream::StreamExt::filter_map(BroadcastStream::new(global_rx), map_sse_broadcast_msg);
    let live = futures_util::stream::select(space_stream, global_stream);
    let combined = futures_util::StreamExt::chain(initial_stream, live);
    let stream = futures_util::StreamExt::take_until(combined, wait_for_shutdown(shutdown_rx));
    Sse::new(stream).keep_alive(KeepAlive::default())
}
