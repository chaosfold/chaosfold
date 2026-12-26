use super::request_ctx::{
    actor_from_headers, err_resp, mark_persisted_from_headers, resolve_read_scope,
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

pub async fn status(SpaceState(state): SpaceState) -> Response {
    let counts = state.store.table_counts().unwrap_or_default();
    let sessions = state.store.list_active_sessions().unwrap_or_default();
    Json(json!({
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
    }))
    .into_response()
}

pub async fn list_spaces(SpaceState(state): SpaceState) -> Response {
    Json(json!({
        "active_space": state.space,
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
    headers: HeaderMap,
    Json(body): Json<MergeScopeBody>,
) -> Response {
    match state.store.merge_scope(
        &body.from_scope,
        &body.to_scope,
        actor_from_headers(&headers, "api"),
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

pub async fn entity_history(
    SpaceState(state): SpaceState,
    Path(entity_id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let limit = q.get("limit").and_then(|s| s.parse().ok()).unwrap_or(50);
    match state.store.entity_history(&entity_id, limit) {
        Ok(history) => Json(json!({
            "entity_id": entity_id,
            "history": history,
        }))
        .into_response(),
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
    headers: HeaderMap,
    Json(body): Json<VaultImportBody>,
) -> Response {
    let actor = actor_from_headers(&headers, "vault-import");
    match kernel_store::import_vault(&state.store, &body.src_dir, &body.options, actor) {
        Ok(report) => {
            let changed =
                report.memories_created + report.memories_updated + report.edges_created > 0;
            if !report.dry_run && changed {
                mark_persisted_from_headers(&state, &headers);
                state.emit("vault_imported", &report.src_dir, None, None);
            }
            Json(report).into_response()
        }
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e.to_string()),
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
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let limit = q.get("limit").and_then(|s| s.parse().ok()).unwrap_or(80);
    let (_, scope_filter) =
        resolve_read_scope(&state, &headers, q.get("scope").map(|s| s.as_str()), true);
    match state.store.list_unified_activity(limit, &scope_filter) {
        Ok(items) => Json(json!({ "items": items })).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

fn is_https_request(headers: &HeaderMap) -> bool {
    let proto_https = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|p| p.trim().eq_ignore_ascii_case("https"));
    let origin_https = headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|o| o.trim().starts_with("https://"));
    proto_https || origin_https
}

fn build_auth_cookie_response(state: &AppState, headers: &HeaderMap) -> Response {
    let secure_attr = if is_https_request(headers) {
        "; Secure"
    } else {
        ""
    };
    const AUTH_COOKIE_MAX_AGE_SECS: i64 = 365 * 86_400;
    let expires = (chrono::Utc::now() + chrono::Duration::seconds(AUTH_COOKIE_MAX_AGE_SECS))
        .format("%a, %d %b %Y %H:%M:%S GMT");
    let cookie = format!(
        "{}={}; Path=/; HttpOnly; SameSite=Lax; Max-Age={}; Expires={}{}",
        kernel_core::protocol::AUTH_COOKIE_NAME,
        state.auth_token,
        AUTH_COOKIE_MAX_AGE_SECS,
        expires,
        secure_attr
    );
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
            || crate::security::headers_have_valid_auth_cookie(&headers, &state.auth_token)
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
    let rx = state.events_tx.subscribe();
    let shutdown_rx = state.registry.subscribe_shutdown();
    let stream =
        tokio_stream::StreamExt::filter_map(BroadcastStream::new(rx), map_sse_broadcast_msg);
    let stream = futures_util::StreamExt::take_until(stream, wait_for_shutdown(shutdown_rx));
    Sse::new(stream).keep_alive(KeepAlive::default())
}
