use crate::analytical::{
    list_analytical_catalog, materialize_and_verify, run_recipe_assertions, run_unified_sql,
    MaterializeRequest, RunAssertionsRequest, UnifiedSqlRequest,
};
use crate::candidates::{
    detect_external_data_signals, evaluate_data_candidate_async, extract_candidate_targets,
};
use crate::data_plane::DataPlaneSyncRequest;
use crate::dream::{abort_dream, complete_dream, dream_status, prepare_dream, DreamProposalInput};
use crate::external_assets::{
    list_asset_objects, probe_external_asset_with_creds, validate_relative_subpath,
};
use crate::reflection::{apply_reflection_proposal, create_custom_proposal, run_reflection_scan};
use crate::state::{AppState, SpaceState};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures_util::stream::Stream;
use kernel_core::branding::{
    APP_NAME, APP_VERSION, BUILD_GIT_SHA, DEFAULT_SCOPE_ID, DEFAULT_SPACE_ID,
};
use kernel_core::error::CoreError;
use kernel_core::models::{
    build_virtual_tree, detect_image_mime, effective_virtual_path, new_ulid,
    normalize_virtual_path, now_utc_rfc3339, suggest_virtual_path, AssetCandidateRecord,
    AssetDescriptor, EdgeKind, MemorySetField, TodoAttachment,
};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::{
    build_scope_filter, is_non_project_path, resolve_project_scope, ScopeFilter,
};
use kernel_core::skill_bundle::{
    collect_skill_bundle, derive_skill_cache_slug, extract_inline_skill_files,
    has_inline_skill_content, is_within_skills_cache, materialize_skill_bundle,
    resolve_materialized_skill_dir, sync_bundle_manifest,
};
use kernel_core::url_parser::{derive_asset_uri, ExternalBackend};
use kernel_hooks::{HookDaemonDecision, HookEventKind, HostKind, NormalizedHookInput, ToolTouchKind};
use kernel_search::eval_runner::{run_eval_suite, EvalRunFilter};
use kernel_search::{
    search_transcript_turns, LocateRequest, NavigateRequest, Retriever, WhiteBoxRetriever,
};
use kernel_store::tables_db::ColumnDef;
use kernel_store::transcript_parser::inspect_transcript_dialogue_delta_with_cues;
use kernel_store::{RevisionCheck, RevisionConflictError, RevisionTarget};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::convert::Infallible;
use std::path::PathBuf;
use tokio_stream::wrappers::BroadcastStream;

fn validate_safe_path_segment(label: &str, raw: &str) -> Result<(), Response> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
    {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            format!(
                "invalid {} '{}': must be a non-empty single path segment without '/', '\\\\', '..', or NUL",
                label, raw
            ),
        ));
    }
    Ok(())
}

pub(crate) fn session_id_from_headers(headers: &HeaderMap) -> Option<String> {
    headers
        .get(kernel_core::protocol::HEADER_SESSION_ID)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn is_cli_client_request(headers: &HeaderMap) -> bool {
    headers
        .get(kernel_core::protocol::HEADER_CLIENT)
        .and_then(|v| v.to_str().ok())
        .map(|s| {
            s.trim()
                .eq_ignore_ascii_case(kernel_core::protocol::CLI_CLIENT_ID)
        })
        .unwrap_or(false)
}

fn scope_from_headers(headers: &HeaderMap) -> Option<String> {
    headers
        .get(kernel_core::protocol::HEADER_SCOPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn canonicalize_existing_cwd(raw: &str) -> String {
    let trimmed = raw.trim();
    std::fs::canonicalize(trimmed)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| trimmed.to_string())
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
    if let Some(sid) = session_id_from_headers(headers) {
        return (sid, true);
    }
    if let Some(cwd) = effective_cwd.map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(Some(sess)) = state.store.find_latest_active_session_for_cwd(cwd) {
            return (sess.session_id, false);
        }
    }
    let scope = active_scope.trim();
    let suffix = if scope.is_empty() { DEFAULT_SCOPE_ID } else { scope };
    (format!("default:{}", suffix), false)
}

pub(crate) fn workstream_matches_cwd(ws: &kernel_core::models::Workstream, cwd: Option<&str>) -> bool {
    let Some(dir) = cwd.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    if ws.repo_refs.is_empty() {
        return true;
    }
    let norm_dir = dir.trim_end_matches('/');
    ws.repo_refs.iter().any(|r| {
        let nr = r.trim().trim_end_matches('/');
        !nr.is_empty()
            && (norm_dir == nr
                || norm_dir.starts_with(&format!("{}/", nr))
                || nr.starts_with(&format!("{}/", norm_dir)))
    })
}

fn resolve_optional_workstream_id(
    state: &AppState,
    raw: Option<&str>,
) -> Result<Option<String>, Response> {
    let Some(key) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    match state.store.get_workstream_by_id_or_slug(key) {
        Ok(Some(ws)) => Ok(Some(ws.id)),
        Ok(None) => Err(err_resp(
            StatusCode::NOT_FOUND,
            format!("workstream not found: {}", key),
        )),
        Err(e) => Err(err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
    }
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
        return s;
    }
    if let Some(sid) = session_id_from_headers(headers) {
        if let Some(sess) = state.store.get_session(&sid).ok().flatten() {
            return sess.scope_id;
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
    let header_or_session_scope = scope_from_headers(headers).or_else(|| {
        session_id_from_headers(headers)
            .and_then(|sid| state.store.get_session(&sid).ok().flatten())
            .map(|s| s.scope_id)
            .filter(|s| !s.trim().is_empty())
    });
    let active = header_or_session_scope
        .clone()
        .unwrap_or_else(|| DEFAULT_SCOPE_ID.to_string());
    let req_clean = requested.map(str::trim).filter(|s| !s.is_empty());
    if req_clean.is_none() && header_or_session_scope.is_none() && default_all_when_unscoped {
        return (active, ScopeFilter::All);
    }
    let filter = build_scope_filter(&active, state.store.config().scope_mode, req_clean);
    (active, filter)
}

pub(crate) fn if_match_from_headers(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::IF_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().trim_matches('"').to_string())
        .filter(|s| !s.is_empty())
}

pub(crate) fn revision_conflict_resp(
    err: &anyhow::Error,
    current: Value,
) -> Option<Response> {
    let conflict = err.downcast_ref::<RevisionConflictError>()?;
    Some(
        (
            StatusCode::CONFLICT,
            Json(json!({
                "error": "revision_conflict",
                "expected": conflict.expected,
                "actual": conflict.actual,
                "current": current,
            })),
        )
            .into_response(),
    )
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

fn json_or_500<T: serde::Serialize>(res: anyhow::Result<T>) -> Response {
    match res {
        Ok(v) => Json(v).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub(crate) fn guard_text(state: &AppState, text: &str) -> Result<String, Response> {
    let res = state.store.guard_text(text);
    let Err(CoreError::SecretDetected(hits)) = res else {
        return Ok(res.unwrap_or_default());
    };
    Err((
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({
            "error": "secret_detected",
            "matches": hits,
            "hint": "Remove secrets/API keys/webhooks before persisting to the immutable OpLog."
        })),
    )
        .into_response())
}

pub(crate) fn guard_mut(state: &AppState, text: &mut String) -> Result<(), Response> {
    *text = guard_text(state, text)?;
    Ok(())
}

pub(crate) fn guard_fields_mut(
    state: &AppState,
    fields: &mut [&mut String],
) -> Result<(), Response> {
    for f in fields {
        guard_mut(state, f)?;
    }
    Ok(())
}

pub(crate) fn guard_opt_mut(state: &AppState, field: &mut Option<String>) -> Result<(), Response> {
    if let Some(s) = field.as_mut() {
        guard_mut(state, s)?;
    }
    Ok(())
}

pub(crate) fn guard_vec_mut(state: &AppState, items: &mut [String]) -> Result<(), Response> {
    for item in items {
        guard_mut(state, item)?;
    }
    Ok(())
}

pub(crate) fn guard_opt_vec_mut(
    state: &AppState,
    items: &mut Option<Vec<String>>,
) -> Result<(), Response> {
    if let Some(v) = items.as_mut() {
        guard_vec_mut(state, v)?;
    }
    Ok(())
}

pub(crate) fn guard_json_value(state: &AppState, val: &mut Value) -> Result<(), Response> {
    match val {
        Value::String(s) => guard_mut(state, s),
        Value::Array(arr) => {
            for item in arr {
                guard_json_value(state, item)?;
            }
            Ok(())
        }
        Value::Object(map) => {
            for (k, v) in map.iter_mut() {
                let clean_k = guard_text(state, k)?;
                if clean_k != *k {
                    return Err(err_resp(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "JSON object field names cannot contain secrets or <private> tags",
                    ));
                }
                guard_json_value(state, v)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

pub(crate) fn guard_skill_bundle_mut(
    state: &AppState,
    bundle: &mut kernel_core::skill_bundle::SkillBundle,
) -> Result<(), Response> {
    for content in bundle.files.values_mut() {
        guard_mut(state, content)?;
    }
    guard_fields_mut(state, &mut [&mut bundle.title, &mut bundle.description])?;
    bundle.recompute_integrity();
    Ok(())
}

fn guard_inline_skill_probe(
    state: &AppState,
    probe: &mut crate::external_assets::ProbeOutcome,
) -> Result<(), Response> {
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
    obj.insert(
        "inline_markdown".into(),
        json!(files.get("SKILL.md").cloned().unwrap_or_default()),
    );
    obj.insert("files".into(), json!(files));
    probe.etag = format!("bundle:{}", &new_hash[..16]);
    probe.byte_size = new_bytes;
    Ok(())
}

// ---- System & Auth ----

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

pub async fn status(SpaceState(state): SpaceState) -> Response {
    let counts = state.store.table_counts().unwrap_or_default();
    let sessions = state.store.list_active_sessions().unwrap_or_default();
    Json(json!({
        "app": APP_NAME,
        "version": APP_VERSION,
        "git_sha": BUILD_GIT_SHA,
        "space": state.space,
        "home": state.store.home(),
        "memory_dir": state.store.home(),
        "data_dir": state.store.data_dir(),
        "http_port": state.http_port,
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
            "scope_mode": state.store.config().scope_mode,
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
            state.emit("scope_merged", &body.to_scope, None, None);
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
pub struct AdminExportBody {
    pub markdown: std::path::PathBuf,
}

pub async fn admin_export(
    SpaceState(state): SpaceState,
    Json(body): Json<AdminExportBody>,
) -> Response {
    match kernel_store::export_markdown(&state.store, &body.markdown) {
        Ok(count) => Json(json!({
            "ok": true,
            "files_written": count,
            "out_dir": body.markdown,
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
            let changed = report.memories_created + report.memories_updated + report.edges_created > 0;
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

pub async fn graph_overview(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let (_, scope_filter) =
        resolve_read_scope(&state, &headers, q.get("scope").map(|s| s.as_str()), true);
    let g = state.store.graph();
    let reachable = g.reachable_from_init(&scope_filter);
    let mut unreachable_keys = Vec::new();
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    let mut domain_counts: HashMap<String, usize> = HashMap::new();

    for (key, node) in &g.nodes_by_key {
        if !scope_filter.matches(&node.scope_id) {
            continue;
        }
        let is_reachable = reachable.contains(key);
        if node.status == "active" && !is_reachable {
            unreachable_keys.push(key.clone());
        }
        let domain = key
            .split('.')
            .next()
            .unwrap_or("other")
            .to_string();
        *domain_counts.entry(domain.clone()).or_insert(0) += 1;

        for dst in &node.load_next {
            if g.nodes_by_key
                .get(dst)
                .map(|n| scope_filter.matches(&n.scope_id))
                .unwrap_or(false)
            {
                edges.push(json!({ "src": key, "dst": dst, "kind": "load_next" }));
            }
        }
        for dst in &node.related {
            if g.nodes_by_key
                .get(dst)
                .map(|n| scope_filter.matches(&n.scope_id))
                .unwrap_or(false)
            {
                edges.push(json!({ "src": key, "dst": dst, "kind": "related" }));
            }
        }
        for dst in &node.supersedes {
            if g.nodes_by_key
                .get(dst)
                .map(|n| scope_filter.matches(&n.scope_id))
                .unwrap_or(false)
            {
                edges.push(json!({ "src": key, "dst": dst, "kind": "supersedes" }));
            }
        }

        nodes.push(json!({
            "id": node.id,
            "scope_id": node.scope_id,
            "key": node.key,
            "title": node.title,
            "domain": domain,
            "layer": node.layer,
            "status": node.status,
            "is_init": node.is_init,
            "reachable_from_init": is_reachable,
            "freshness_profile": node.freshness_profile,
            "description": node.description,
            "pattern_key": node.pattern_key,
            "last_updated_at": node.last_updated_at,
            "load_next_count": node.load_next.len(),
            "related_count": node.related.len(),
            "degree": node.load_next.len() + node.reverse_load_next.len() + node.related.len() + node.supersedes.len(),
            "linked_assets_count": node.linked_assets.len(),
            "linked_skills_count": node.linked_skills.len(),
            "aliases": node.aliases,
            "superseded_by": node.superseded_by,
            "activation_score": node.activation_score,
            "citation_days": node.citation_days,
            "last_touched_at": node.last_touched_at,
        }));
    }

    unreachable_keys.sort();
    Json(json!({
        "init_keys": g.init_keys_for_scope(&scope_filter),
        "domain_counts": domain_counts,
        "unreachable_count": unreachable_keys.len(),
        "unreachable_keys": unreachable_keys,
        "nodes": nodes,
        "edges": edges,
    }))
    .into_response()
}

pub async fn list_memory_orphans(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let (_, scope_filter) =
        resolve_read_scope(&state, &headers, q.get("scope").map(|s| s.as_str()), true);
    let g = state.store.graph();
    let init_keys = g.init_keys_for_scope(&scope_filter);
    let orphan_keys = g.unreachable_active_keys(&scope_filter);
    let orphans: Vec<Value> = orphan_keys
        .iter()
        .filter_map(|k| g.nodes_by_key.get(k))
        .map(|node| {
            json!({
                "id": node.id,
                "key": node.key,
                "title": node.title,
                "scope_id": node.scope_id,
                "layer": node.layer,
                "freshness_profile": node.freshness_profile,
                "degree": node.load_next.len() + node.reverse_load_next.len() + node.related.len() + node.supersedes.len(),
                "last_updated_at": node.last_updated_at,
                "activation_score": node.activation_score,
                "citation_days": node.citation_days,
            })
        })
        .collect();
    Json(json!({
        "unreachable_count": orphans.len(),
        "init_keys": init_keys,
        "orphans": orphans,
    }))
    .into_response()
}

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

// ---- Structured Reflection Proposals ----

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

pub async fn scan_reflections(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
) -> Response {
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
    if let Err(r) = guard_fields_mut(&state, &mut [&mut req.title, &mut req.rationale])
        .and_then(|_| guard_json_value(&state, &mut req.payload))
    {
        return r;
    }
    match create_custom_proposal(
        &state,
        actor_from_headers(&headers, "api"),
        req.kind,
        req.title,
        req.rationale,
        req.target_memory_key,
        if req.payload.is_null() { json!({}) } else { req.payload },
        req.source_trace_ids,
        req.source_learning_ids,
        req.source_turn_refs,
        req.dream_run_id,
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
    match apply_reflection_proposal(&state, actor_from_headers(&headers, "ui"), &id) {
        Ok(prop) => Json(json!({ "ok": true, "proposal": prop })).into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e.to_string()),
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
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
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
                return err_resp(StatusCode::BAD_REQUEST, "target_memory_key is required for propose");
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
        other => err_resp(StatusCode::BAD_REQUEST, format!("unknown reflection action: {}", other)),
    }
}

pub async fn list_tables(SpaceState(state): SpaceState) -> Response {
    match state.store.tables_db().list_tables() {
        Ok(tables) => Json(json!({ "tables": tables })).into_response(),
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
        if !state.registry.consume_pair_code(code) {
            return err_resp(
                StatusCode::UNAUTHORIZED,
                "pairing code is invalid, expired, or already used",
            );
        }
        return build_auth_cookie_response(&state, &headers);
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
}

pub async fn create_auth_pair_code(
    State(state): State<AppState>,
    body: Option<Json<AuthPairBody>>,
) -> Response {
    let ttl_secs = body
        .and_then(|Json(b)| b.ttl_secs)
        .unwrap_or(60)
        .clamp(15, 300);
    let code = state
        .registry
        .mint_pair_code_with_ttl(std::time::Duration::from_secs(ttl_secs));
    let expires_at = (chrono::Utc::now() + chrono::Duration::seconds(ttl_secs as i64))
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let remote = kernel_core::remote::load_remote_state(state.registry.global_home());
    Json(json!({
        "ok": true,
        "code": code,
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

// ---- Sessions ----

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

pub async fn delete_session(
    SpaceState(state): SpaceState,
    Path(id): Path<String>,
) -> Response {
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

// ---- Memories (Graph-First Navigate, White-Box Locate, Get, Upsert, Feedback) ----

#[derive(Deserialize)]
pub struct MemoryNavigateBody {
    #[serde(default)]
    pub start_ids: Vec<String>,
    pub depth: Option<u8>,
    #[serde(default)]
    pub include_inactive: bool,
    #[serde(default)]
    pub include_all_children: bool,
    pub trace_id: Option<String>,
    pub session_id: Option<String>,
    pub question: Option<String>,
    pub scope: Option<String>,
}

pub async fn memory_navigate(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Json(req): Json<MemoryNavigateBody>,
) -> Response {
    let (_, scope_filter) =
        resolve_read_scope(&state, &headers, req.scope.as_deref(), false);
    let sid = req.session_id.or_else(|| session_id_from_headers(&headers));
    let cwd = cwd_from_headers(&headers);
    let nav_req = NavigateRequest {
        start_ids: req.start_ids,
        depth: req.depth,
        include_inactive: req.include_inactive,
        include_all_children: req.include_all_children,
        trace_id: req.trace_id,
        session_id: sid.clone(),
        question: req.question,
        scope: Some(scope_filter),
    };
    let retriever = WhiteBoxRetriever::new(&state.store);
    let res = retriever.navigate(nav_req).map(|out| {
        let read_keys: Vec<String> = out.nodes.iter().map(|n| n.key.clone()).collect();
        let router_keys: Vec<String> = out
            .nodes
            .iter()
            .filter(|n| n.is_init || n.layer == "abstract")
            .map(|n| n.key.clone())
            .collect();
        let _ = state.store.record_session_graph_reads(
            sid.as_deref(),
            cwd.as_deref(),
            &read_keys,
            &router_keys,
        );
        out
    });
    json_or_500(res)
}

#[derive(Deserialize)]
pub struct MemoryLocateBody {
    pub query: Option<String>,
    pub file: Option<String>,
    pub symbol: Option<String>,
    pub pattern_key: Option<String>,
    pub asset_uri: Option<String>,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub include_inactive: bool,
    pub limit: Option<usize>,
    pub trace_id: Option<String>,
    pub session_id: Option<String>,
    pub scope: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub from_ts: Option<String>,
    pub to_ts: Option<String>,
    pub tz_offset: Option<i32>,
}

pub async fn memory_locate(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Json(req): Json<MemoryLocateBody>,
) -> Response {
    let (_, scope_filter) =
        resolve_read_scope(&state, &headers, req.scope.as_deref(), false);
    let tz_offset = req
        .tz_offset
        .unwrap_or_else(kernel_store::daily::default_local_tz_offset_minutes);
    let mut from_ts = req.from_ts;
    let mut to_ts = req.to_ts;
    if req.from.is_some() || req.to.is_some() {
        let now_utc = chrono::Utc::now();
        let from_raw = req.from.as_deref().map(str::trim).unwrap_or("");
        let to_raw = req.to.as_deref().map(str::trim).unwrap_or("");
        let spec = match (from_raw.is_empty(), to_raw.is_empty()) {
            (false, false) => format!("{}..{}", from_raw, to_raw),
            (false, true) => format!("{}..today", from_raw),
            (true, false) => format!("2000-01-01..{}", to_raw),
            (true, true) => String::new(),
        };
        if !spec.is_empty() {
            let (fd, td) = match kernel_store::daily::resolve_date_spec(&spec, tz_offset, now_utc) {
                Ok(p) => p,
                Err(e) => return err_resp(StatusCode::BAD_REQUEST, e.to_string()),
            };
            let (utc_start, utc_end) =
                kernel_store::daily::local_date_bounds_utc(&fd, &td, tz_offset)
                    .expect("validated date range");
            if !from_raw.is_empty() && from_ts.is_none() {
                from_ts = Some(utc_start);
            }
            if !to_raw.is_empty() && to_ts.is_none() {
                to_ts = Some(utc_end);
            }
        }
    }
    let sid = req.session_id.or_else(|| session_id_from_headers(&headers));
    let cwd = cwd_from_headers(&headers);
    let loc_req = LocateRequest {
        query: req.query,
        file: req.file,
        symbol: req.symbol,
        pattern_key: req.pattern_key,
        asset_uri: req.asset_uri,
        scopes: req.scopes,
        include_inactive: req.include_inactive,
        limit: req.limit,
        trace_id: req.trace_id,
        session_id: sid.clone(),
        scope: Some(scope_filter),
        from_ts,
        to_ts,
    };
    let retriever = WhiteBoxRetriever::new(&state.store);
    let res = retriever.locate(loc_req).map(|out| {
        let g = state.store.graph();
        let hit_keys: Vec<String> = out.hits.iter().map(|h| h.key.clone()).collect();
        let mut parent_routers: Vec<String> = Vec::new();
        for h in &out.hits {
            for p in &h.parents {
                if !parent_routers.contains(p) {
                    parent_routers.push(p.clone());
                }
            }
        }
        let _ = state.store.record_session_graph_reads(
            sid.as_deref(),
            cwd.as_deref(),
            &hit_keys,
            &parent_routers,
        );
        let conceptual_keys: Vec<String> = out
            .hits
            .iter()
            .filter(|h| {
                g.nodes_by_key
                    .get(&h.key)
                    .map(|n| n.freshness_profile == "conceptual")
                    .unwrap_or(false)
            })
            .map(|h| h.key.clone())
            .collect();
        if !conceptual_keys.is_empty() {
            let _ = state.store.record_session_recalled_conceptual(
                sid.as_deref(),
                cwd.as_deref(),
                &conceptual_keys,
            );
        }
        out
    });
    json_or_500(res)
}

pub async fn memory_get(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Path(id_or_key): Path<String>,
) -> Response {
    match state.store.get_memory(&id_or_key) {
        Ok(Some(mem)) => {
            let sid = session_id_from_headers(&headers);
            let cwd = cwd_from_headers(&headers);
            if mem.status == "active" && is_cli_client_request(&headers) {
                state
                    .citations
                    .record_cli_get(&state.store, &mem.key, &now_utc_rfc3339());
            }
            if mem.freshness_profile == "conceptual" {
                let _ = state.store.record_session_recalled_conceptual(
                    sid.as_deref(),
                    cwd.as_deref(),
                    std::slice::from_ref(&mem.key),
                );
            }
            let linked_assets: Vec<String> = mem
                .edges
                .iter()
                .filter(|e| {
                    e.kind == EdgeKind::GovernsAsset && is_active_asset_target(&state.store, &e.dst_id)
                })
                .map(|e| e.dst_id.clone())
                .collect();
            let linked_skills: Vec<String> = mem
                .edges
                .iter()
                .filter(|e| {
                    e.kind == EdgeKind::RoutesSkill && is_active_asset_target(&state.store, &e.dst_id)
                })
                .map(|e| e.dst_id.clone())
                .collect();
            let linked_evals: Vec<Value> = state
                .store
                .list_eval_cases_for_memory(&mem.id, &mem.key)
                .unwrap_or_default()
                .into_iter()
                .map(|c| {
                    json!({
                        "id": c.id,
                        "case_id": c.case_id,
                        "status": c.status,
                        "question": c.question,
                        "scope_id": c.scope_id,
                    })
                })
                .collect();
            let revision = mem.revision.clone();
            let g = state.store.graph();
            let (activation_score, citation_days, last_touched_at) = g
                .nodes_by_key
                .get(&mem.key)
                .map(|n| (n.activation_score, n.citation_days, n.last_touched_at.clone()))
                .unwrap_or((0.0, 0, mem.last_updated_at.clone()));
            let read_filter =
                build_scope_filter(&mem.scope_id, state.store.config().scope_mode, None);
            let governing_routers = g.governing_routers(&mem.key, &read_filter);
            let mut router_keys: Vec<String> = governing_routers
                .iter()
                .map(|r| r.key.clone())
                .collect();
            if mem.is_init || mem.layer == "abstract" {
                router_keys.push(mem.key.clone());
            }
            let _ = state.store.record_session_graph_reads(
                sid.as_deref(),
                cwd.as_deref(),
                std::slice::from_ref(&mem.key),
                &router_keys,
            );
            let parents = g
                .nodes_by_key
                .get(&mem.key)
                .map(|n| n.reverse_load_next.clone())
                .unwrap_or_default();
            let superseded_by = g
                .nodes_by_key
                .get(&mem.key)
                .map(|n| n.superseded_by.clone())
                .unwrap_or_default();
            let reachable_from_init = g.reachable_from_init(&read_filter).contains(&mem.key);
            let suggested_init_roots: Vec<String> = g
                .init_keys_for_scope(&read_filter)
                .into_iter()
                .take(12)
                .collect();
            Json(json!({
                "memory": mem,
                "revision": revision,
                "activation_score": activation_score,
                "citation_days": citation_days,
                "last_touched_at": last_touched_at,
                "parents": parents,
                "governing_routers": governing_routers,
                "superseded_by": superseded_by,
                "linked_assets": linked_assets,
                "linked_skills": linked_skills,
                "linked_evals": linked_evals,
                "reachable_from_init": reachable_from_init,
                "suggested_init_roots": suggested_init_roots,
            }))
            .into_response()
        }
        Ok(None) => {
            if let Ok(Some(lrn)) = state.store.get_learning(&id_or_key) {
                return Json(json!({
                    "entity_type": "learning",
                    "learning": lrn,
                }))
                .into_response();
            }
            err_resp(StatusCode::NOT_FOUND, format!("memory not found: {}", id_or_key))
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn get_learning(
    SpaceState(state): SpaceState,
    Path(id_or_dl_id): Path<String>,
) -> Response {
    match state.store.get_learning(&id_or_dl_id) {
        Ok(Some(lrn)) => Json(json!({ "learning": lrn })).into_response(),
        Ok(None) => err_resp(
            StatusCode::NOT_FOUND,
            format!("learning not found: {}", id_or_dl_id),
        ),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct EdgeInput {
    pub kind: String,
    pub dst: String,
}

#[derive(Deserialize)]
pub struct MemoryUpsertBody {
    pub key: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub body: Option<String>,
    pub layer: Option<String>,
    pub status: Option<String>,
    pub is_init: Option<bool>,
    pub freshness_profile: Option<String>,
    pub pattern_key: Option<String>,
    #[serde(default)]
    pub add_edges: Vec<EdgeInput>,
    #[serde(default)]
    pub remove_edges: Vec<EdgeInput>,
    #[serde(default)]
    pub add_parents: Vec<String>,
    #[serde(default)]
    pub add_load_next: Vec<String>,
    #[serde(default)]
    pub add_related: Vec<String>,
    #[serde(default)]
    pub add_aliases: Vec<String>,
    #[serde(default)]
    pub remove_aliases: Vec<String>,
    #[serde(default)]
    pub add_tags: Vec<String>,
    #[serde(default)]
    pub remove_tags: Vec<String>,
    #[serde(default)]
    pub add_related_files: Vec<String>,
    #[serde(default)]
    pub remove_related_files: Vec<String>,
    #[serde(default)]
    pub add_related_symbols: Vec<String>,
    #[serde(default)]
    pub source_learning_ids: Vec<String>,
    #[serde(default)]
    pub promote_learning_ids: Vec<String>,
    pub scope_id: Option<String>,
    pub expected_revision: Option<String>,
}

pub async fn memory_upsert(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Path(path_key): Path<String>,
    Json(mut req): Json<MemoryUpsertBody>,
) -> Response {
    let key = req
        .key
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(path_key);
    if key.trim().is_empty() {
        return err_resp(StatusCode::BAD_REQUEST, "memory key is required");
    }

    if let Err(r) = guard_opt_mut(&state, &mut req.title)
        .and_then(|_| guard_opt_mut(&state, &mut req.description))
        .and_then(|_| guard_opt_mut(&state, &mut req.body))
        .and_then(|_| guard_vec_mut(&state, &mut req.add_tags))
        .and_then(|_| guard_vec_mut(&state, &mut req.add_aliases))
    {
        return r;
    }

    let existing = match state.store.get_memory(&key) {
        Ok(m) => m,
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };

    let expected_rev = if_match_from_headers(&headers).or(req.expected_revision.clone());

    let mut validated_parent_keys: Vec<String> = Vec::new();
    {
        let g = state.store.graph();
        for p in req
            .add_parents
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            let resolved = g
                .nodes_by_key
                .get(p)
                .or_else(|| g.id_to_key.get(p).and_then(|k| g.nodes_by_key.get(k)))
                .map(|n| n.key.clone());
            match resolved {
                Some(parent_key) => validated_parent_keys.push(parent_key),
                None => {
                    return err_resp(
                        StatusCode::BAD_REQUEST,
                        format!("parent memory not found: {}", p),
                    );
                }
            }
        }
    }

    let now = now_utc_rfc3339();
    let mem_id = existing
        .as_ref()
        .map(|m| m.id.clone())
        .unwrap_or_else(new_ulid);
    let name = existing
        .as_ref()
        .map(|m| m.name.clone())
        .unwrap_or_else(|| key.replace('.', "-"));
    let title = req
        .title
        .or_else(|| existing.as_ref().map(|m| m.title.clone()))
        .unwrap_or_else(|| key.clone());
    let description = req
        .description
        .or_else(|| existing.as_ref().map(|m| m.description.clone()))
        .unwrap_or_default();
    let body = req
        .body
        .or_else(|| existing.as_ref().map(|m| m.body.clone()))
        .unwrap_or_default();
    let raw_layer = req
        .layer
        .or_else(|| existing.as_ref().map(|m| m.layer.clone()))
        .unwrap_or_else(|| "detailed".into());
    let status = req
        .status
        .or_else(|| existing.as_ref().map(|m| m.status.clone()))
        .unwrap_or_else(|| "active".into());
    let is_active_status = status == "active";
    let is_init = req
        .is_init
        .or_else(|| existing.as_ref().map(|m| m.is_init))
        .unwrap_or(false);
    let layer = if is_init {
        "abstract".to_string()
    } else {
        raw_layer
    };
    let freshness_profile = req
        .freshness_profile
        .or_else(|| existing.as_ref().map(|m| m.freshness_profile.clone()))
        .unwrap_or_else(|| "workflow".into());
    let pattern_key = req
        .pattern_key
        .or_else(|| existing.as_ref().map(|m| m.pattern_key.clone()))
        .unwrap_or_default();
    let target_scope = req
        .scope_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .or_else(|| existing.as_ref().map(|m| m.scope_id.clone()))
        .unwrap_or_else(|| resolve_active_scope(&state, &headers));

    let mut ops = Vec::new();
    let mut rehomed_parents = Vec::new();
    {
        let g = state.store.graph();

        // Cold-start Auto-Bootstrap: when writing a brand-new active leaf into a scope that has
        // zero init_set roots of its own yet, lazily materialize `<scope>.root` (`is_init=true, abstract`).
        if is_active_status
            && !is_init
            && existing.is_none()
            && validated_parent_keys.is_empty()
            && !g.init_keys.iter().any(|k| {
                g.nodes_by_key
                    .get(k)
                    .is_some_and(|n| n.status == "active" && n.scope_id == target_scope)
            })
        {
            let root_key = ensure_scope_root_ops(&g, &target_scope, &now, &mut ops);
            ops.push(OpPayload::EdgeAdd {
                src_id: root_key,
                kind: EdgeKind::LoadNext,
                dst_id: key.clone(),
            });
        }

        // Physical Hygiene Floor (Silent Auto-Rehome):
        // - Non-abstract leaves never own `load_next` children; rehome under nearest `abstract`
        //   router and preserve horizontal lineage via `EdgeKind::Related`.
        // - Sub-routers (`layer == "abstract"`, `!is_init`) under a non-init `Depth >= 1` router
        //   flatten to `Depth 1` siblings under `Depth 0` `is_init` roots.
        for (parent_key, p_node) in validated_parent_keys
            .into_iter()
            .filter_map(|pk| g.nodes_by_key.get(&pk).map(|n| (pk, n)))
        {
            if !kernel_store::graph::MemoryGraph::is_router_node(p_node) {
                let mut routers = g.nearest_router_keys(&parent_key);
                if routers.is_empty() {
                    let rk = ensure_scope_root_ops(&g, &target_scope, &now, &mut ops);
                    ops.push(OpPayload::EdgeAdd {
                        src_id: rk.clone(),
                        kind: EdgeKind::LoadNext,
                        dst_id: parent_key.clone(),
                    });
                    routers.push(rk);
                }
                for r in &routers {
                    ops.push(OpPayload::EdgeAdd {
                        src_id: r.clone(),
                        kind: EdgeKind::LoadNext,
                        dst_id: key.clone(),
                    });
                }
                ops.push(OpPayload::EdgeAdd {
                    src_id: parent_key.clone(),
                    kind: EdgeKind::Related,
                    dst_id: key.clone(),
                });
                rehomed_parents.push(json!({ "from": parent_key, "to": routers }));
            } else if layer == "abstract" && !is_init && !p_node.is_init {
                let d0_roots: Vec<String> = p_node
                    .reverse_load_next
                    .iter()
                    .filter(|anc| {
                        g.nodes_by_key
                            .get(*anc)
                            .is_some_and(|n| n.is_init && n.status == "active")
                    })
                    .cloned()
                    .collect();
                if !d0_roots.is_empty() {
                    for r in &d0_roots {
                        ops.push(OpPayload::EdgeAdd {
                            src_id: r.clone(),
                            kind: EdgeKind::LoadNext,
                            dst_id: key.clone(),
                        });
                    }
                    ops.push(OpPayload::EdgeAdd {
                        src_id: parent_key.clone(),
                        kind: EdgeKind::Related,
                        dst_id: key.clone(),
                    });
                    rehomed_parents.push(json!({ "from": parent_key, "to": d0_roots }));
                } else {
                    ops.push(OpPayload::EdgeAdd {
                        src_id: parent_key,
                        kind: EdgeKind::LoadNext,
                        dst_id: key.clone(),
                    });
                }
            } else {
                ops.push(OpPayload::EdgeAdd {
                    src_id: parent_key,
                    kind: EdgeKind::LoadNext,
                    dst_id: key.clone(),
                });
            }
        }
    }

    ops.insert(
        0,
        OpPayload::MemoryUpsert {
            id: mem_id.clone(),
            key: key.clone(),
            name,
            title,
            layer,
            status,
            is_init,
            freshness_profile,
            description,
            body,
            base_op_id: existing
                .as_ref()
                .map(|m| m.revision.clone())
                .unwrap_or_default(),
            pattern_key,
            component: existing
                .as_ref()
                .map(|m| m.component.clone())
                .unwrap_or_default(),
            kind: existing.as_ref().map(|m| m.kind.clone()).unwrap_or_default(),
            stage: existing
                .as_ref()
                .map(|m| m.stage.clone())
                .unwrap_or_default(),
            actionability: existing
                .as_ref()
                .map(|m| m.actionability.clone())
                .unwrap_or_default(),
            recurrence_count: existing.as_ref().map(|m| m.recurrence_count + 1).unwrap_or(1),
            last_updated_at: now.clone(),
            last_confirmed_at: Some(now),
            verification_status: "verified".into(),
            provenance: existing
                .as_ref()
                .map(|m| m.provenance.clone())
                .unwrap_or_else(|| json!({})),
        },
    );

    for v in req.add_aliases {
        ops.push(OpPayload::MemorySetAdd { memory_id: mem_id.clone(), field: MemorySetField::Aliases, value: v });
    }
    for v in req.remove_aliases {
        ops.push(OpPayload::MemorySetRemove { memory_id: mem_id.clone(), field: MemorySetField::Aliases, value: v });
    }
    for v in req.add_tags {
        ops.push(OpPayload::MemorySetAdd { memory_id: mem_id.clone(), field: MemorySetField::Tags, value: v });
    }
    for v in req.remove_tags {
        ops.push(OpPayload::MemorySetRemove { memory_id: mem_id.clone(), field: MemorySetField::Tags, value: v });
    }
    for v in req.add_related_files {
        ops.push(OpPayload::MemorySetAdd { memory_id: mem_id.clone(), field: MemorySetField::RelatedFiles, value: v });
    }
    for v in req.remove_related_files {
        ops.push(OpPayload::MemorySetRemove { memory_id: mem_id.clone(), field: MemorySetField::RelatedFiles, value: v });
    }
    for v in req.add_related_symbols {
        ops.push(OpPayload::MemorySetAdd { memory_id: mem_id.clone(), field: MemorySetField::RelatedSymbols, value: v });
    }
    for v in req.source_learning_ids {
        ops.push(OpPayload::MemorySetAdd { memory_id: mem_id.clone(), field: MemorySetField::SourceLearningIds, value: v });
    }
    let mut repaired_keys = vec![key.clone()];
    for edge in req.add_edges {
        if let Some(kind) = EdgeKind::parse(&edge.kind) {
            if kind == EdgeKind::Supersedes {
                repaired_keys.push(edge.dst.clone());
            }
            ops.push(OpPayload::EdgeAdd { src_id: key.clone(), kind, dst_id: edge.dst });
        }
    }
    for edge in req.remove_edges {
        if let Some(kind) = EdgeKind::parse(&edge.kind) {
            ops.push(OpPayload::EdgeRemove { src_id: key.clone(), kind, dst_id: edge.dst });
        }
    }
    for dst in req
        .add_load_next
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        ops.push(OpPayload::EdgeAdd {
            src_id: key.clone(),
            kind: EdgeKind::LoadNext,
            dst_id: dst,
        });
    }
    for dst in req
        .add_related
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        ops.push(OpPayload::EdgeAdd {
            src_id: key.clone(),
            kind: EdgeKind::Related,
            dst_id: dst,
        });
    }

    for lrn in req.promote_learning_ids {
        let trimmed = lrn.trim();
        if !trimmed.is_empty() {
            ops.push(OpPayload::MemorySetAdd {
                memory_id: mem_id.clone(),
                field: MemorySetField::SourceLearningIds,
                value: trimmed.to_string(),
            });
            ops.push(OpPayload::LearningUpdateStatus {
                id: trimmed.to_string(),
                status: "promoted".into(),
                promoted_memory_ids: vec![key.clone()],
            });
        }
    }

    let pending_props = state
        .store
        .list_reflection_proposals(Some("pending"), 200, &ScopeFilter::All)
        .unwrap_or_default();
    let resolve_ts = now_utc_rfc3339();
    for p in pending_props {
        if p.kind == "fix_stale" && repaired_keys.contains(&p.target_memory_key) {
            ops.push(OpPayload::ReflectionProposalResolve {
                id: p.id,
                status: "applied".into(),
                timestamp: resolve_ts.clone(),
            });
        }
    }

    let rev_check = expected_rev.map(|expected_revision| RevisionCheck {
        target: RevisionTarget::Memory(key.clone()),
        expected_revision,
    });
    if let Err(e) = state.store.commit_ops_checked(
        actor_from_headers(&headers, "api"),
        Some(&target_scope),
        ops,
        rev_check.as_ref(),
    ) {
        if let Some(resp) =
            revision_conflict_resp(&e, json!(state.store.get_memory(&key).ok().flatten()))
        {
            return resp;
        }
        return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    mark_persisted_from_headers(&state, &headers);
    let upsert_sid = session_id_from_headers(&headers);
    let upsert_cwd = cwd_from_headers(&headers);
    let _ = state.store.record_session_graph_self_write(
        upsert_sid.as_deref(),
        upsert_cwd.as_deref(),
        &key,
    );
    let anchor_keys: &[String] = if is_active_status {
        std::slice::from_ref(&key)
    } else {
        &[]
    };
    let _ = state.store.record_session_recalled_conceptual(
        upsert_sid.as_deref(),
        upsert_cwd.as_deref(),
        anchor_keys,
    );

    let updated = state.store.get_memory(&mem_id).ok().flatten();
    let rev = updated.as_ref().map(|m| m.revision.clone());
    let g = state.store.graph();
    let current_parents = g
        .nodes_by_key
        .get(&key)
        .map(|n| n.reverse_load_next.clone())
        .unwrap_or_default();
    let read_filter = build_scope_filter(&target_scope, state.store.config().scope_mode, None);
    let reachable_from_init = g.reachable_from_init(&read_filter).contains(&key);
    let suggested_init_roots: Vec<String> = g
        .init_keys_for_scope(&read_filter)
        .into_iter()
        .take(8)
        .collect();
    let connectivity_warning = if is_active_status && !reachable_from_init {
        Some(format!(
            "Memory '{}' is not reachable from init_set (invisible to `chaosfold navigate`). Attach it via `chaosfold memory upsert {} --parent <router_key>` or mark a domain router `--init true`.",
            key, key
        ))
    } else {
        None
    };
    state.emit("memory_upserted", &key, None, rev.clone());
    Json(json!({
        "id": mem_id,
        "key": key,
        "revision": rev,
        "memory": updated,
        "graph_connectivity": {
            "reachable_from_init": reachable_from_init,
            "warning": connectivity_warning,
            "suggested_init_roots": suggested_init_roots,
            "rehomed_parents": rehomed_parents,
            "parents": current_parents,
        },
    }))
    .into_response()
}

fn default_root_key_for_scope(scope_id: &str) -> (String, String) {
    if scope_id == DEFAULT_SCOPE_ID {
        return ("personal.root".to_string(), "Personal Domain Root".to_string());
    }
    let tail = scope_id.rsplit(['/', ':']).next().unwrap_or("project");
    let clean: String = tail
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    let slug = if clean.is_empty() { "project" } else { clean.as_str() };
    (
        format!("{}.root", slug.to_lowercase()),
        format!("{} Project Root", slug),
    )
}

fn ensure_scope_root_ops(
    g: &kernel_store::graph::MemoryGraph,
    scope_id: &str,
    now: &str,
    ops: &mut Vec<OpPayload>,
) -> String {
    let (root_key, root_title) = default_root_key_for_scope(scope_id);
    if !g.nodes_by_key.contains_key(&root_key) {
        ops.push(OpPayload::MemoryUpsert {
            id: new_ulid(),
            key: root_key.clone(),
            name: root_key.replace('.', "-"),
            title: root_title,
            layer: "abstract".into(),
            status: "active".into(),
            is_init: true,
            freshness_profile: "conceptual".into(),
            description: format!("Auto-bootstrapped top-level router for scope `{}`.", scope_id),
            body: String::new(),
            base_op_id: String::new(),
            pattern_key: String::new(),
            component: String::new(),
            kind: String::new(),
            stage: String::new(),
            actionability: String::new(),
            recurrence_count: 1,
            last_updated_at: now.to_string(),
            last_confirmed_at: Some(now.to_string()),
            verification_status: "verified".into(),
            provenance: json!({ "auto_bootstrap": true }),
        });
    }
    root_key
}

fn collect_session_start_redlines(state: &AppState, scope_filter: &ScopeFilter) -> Vec<String> {
    let keys = state.store.graph().working_redline_keys(scope_filter);
    let mut bullets = Vec::new();
    for mem in keys
        .into_iter()
        .filter_map(|k| state.store.get_memory(&k).ok().flatten())
    {
        let mut card_lines: Vec<String> = mem
            .body
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.starts_with('#'))
            .map(|s| s.trim_start_matches(['-', '*', '•', ' ']).trim())
            .filter(|s| !s.is_empty())
            .map(|s| format!("  • {}", s.chars().take(140).collect::<String>()))
            .collect();
        if card_lines.is_empty() && !mem.description.trim().is_empty() {
            card_lines.push(format!(
                "  • {}",
                mem.description.trim().chars().take(140).collect::<String>()
            ));
        }
        let remaining = 8usize.saturating_sub(bullets.len());
        bullets.extend(card_lines.into_iter().take(remaining));
    }
    bullets
}

fn format_recalled_memory_hint(state: &AppState, recalled: &[String]) -> String {
    if recalled.is_empty() {
        return String::new();
    }
    let g = state.store.graph();
    let mut parts = Vec::new();
    for k in recalled {
        match g.nodes_by_key.get(k) {
            Some(n) if !kernel_store::graph::MemoryGraph::is_router_node(n) => {
                let parents = g.nearest_router_keys(k);
                if let Some(r) = parents.first() {
                    parts.push(format!(
                        "{} (leaf: update in place, or attach peer under `{}` with `--related {}`)",
                        k, r, k
                    ));
                } else {
                    parts.push(format!("{} (leaf: update in place)", k));
                }
            }
            _ => parts.push(format!(
                "{} (router: update directly or attach new child via `--parent`)",
                k
            )),
        }
    }
    format!(" Recalled conceptual memory: {}.", parts.join("; "))
}

#[derive(Deserialize, Default)]
pub struct RebalanceGroupInput {
    pub router_key: String,
    pub parent_root_key: String,
    pub title: String,
    pub description: String,
    #[serde(default)]
    pub member_keys: Vec<String>,
    #[serde(default)]
    pub supersede_pairs: Vec<(String, String)>,
}

#[derive(Deserialize, Default)]
pub struct MemoryRebalanceBody {
    #[serde(default)]
    pub dry_run: bool,
    pub scope: Option<String>,
    #[serde(default)]
    pub groups: Vec<RebalanceGroupInput>,
}

pub async fn memory_rebalance(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Json(req): Json<MemoryRebalanceBody>,
) -> Response {
    let (active_scope, scope_filter) =
        resolve_read_scope(&state, &headers, req.scope.as_deref(), true);
    let now = now_utc_rfc3339();
    let actor = actor_from_headers(&headers, "rebalance");

    if !req.groups.is_empty() {
        let g = state.store.graph();
        let mut ops_by_scope: BTreeMap<String, Vec<OpPayload>> = BTreeMap::new();
        let mut routers_upserted = Vec::new();
        let mut members_moved = 0usize;
        let mut supersedes_added = 0usize;

        for grp in req.groups {
            let r_key = grp.router_key.trim().to_string();
            let p_key = grp.parent_root_key.trim().to_string();
            if r_key.is_empty() || p_key.is_empty() {
                return err_resp(
                    StatusCode::BAD_REQUEST,
                    "router_key and parent_root_key are required in each group",
                );
            }
            let Some(p_canon) = g.resolve_key(&p_key).map(str::to_string) else {
                return err_resp(
                    StatusCode::BAD_REQUEST,
                    format!("parent_root_key not found: {}", p_key),
                );
            };
            let grp_scope = g.nodes_by_key[&p_canon].scope_id.clone();
            let bucket = ops_by_scope.entry(grp_scope).or_default();
            let existing = state.store.get_memory(&r_key).ok().flatten();
            bucket.push(OpPayload::MemoryUpsert {
                id: existing.as_ref().map(|m| m.id.clone()).unwrap_or_else(new_ulid),
                key: r_key.clone(),
                name: existing
                    .as_ref()
                    .map(|m| m.name.clone())
                    .unwrap_or_else(|| r_key.replace('.', "-")),
                title: grp.title,
                layer: "abstract".into(),
                status: "active".into(),
                is_init: false,
                freshness_profile: "conceptual".into(),
                description: grp.description,
                body: existing.as_ref().map(|m| m.body.clone()).unwrap_or_default(),
                base_op_id: existing.as_ref().map(|m| m.revision.clone()).unwrap_or_default(),
                pattern_key: existing
                    .as_ref()
                    .map(|m| m.pattern_key.clone())
                    .unwrap_or_default(),
                component: String::new(),
                kind: String::new(),
                stage: String::new(),
                actionability: String::new(),
                recurrence_count: existing.as_ref().map(|m| m.recurrence_count).unwrap_or(1),
                last_updated_at: now.clone(),
                last_confirmed_at: Some(now.clone()),
                verification_status: "verified".into(),
                provenance: json!({ "rebalance_plan": true }),
            });
            bucket.push(OpPayload::EdgeAdd {
                src_id: p_canon.clone(),
                kind: EdgeKind::LoadNext,
                dst_id: r_key.clone(),
            });
            routers_upserted.push(r_key.clone());

            for raw_m in grp.member_keys {
                let Some(m_canon) = g
                    .resolve_key(raw_m.trim())
                    .filter(|k| *k != r_key)
                    .map(str::to_string)
                else {
                    continue;
                };
                bucket.push(OpPayload::EdgeAdd {
                    src_id: r_key.clone(),
                    kind: EdgeKind::LoadNext,
                    dst_id: m_canon.clone(),
                });
                bucket.push(OpPayload::EdgeRemove {
                    src_id: p_canon.clone(),
                    kind: EdgeKind::LoadNext,
                    dst_id: m_canon,
                });
                members_moved += 1;
            }
            for (newer, older) in grp.supersede_pairs {
                if let (Some(nk), Some(ok)) = (
                    g.resolve_key(newer.trim()).map(str::to_string),
                    g.resolve_key(older.trim()).map(str::to_string),
                ) {
                    bucket.push(OpPayload::EdgeAdd {
                        src_id: nk,
                        kind: EdgeKind::Supersedes,
                        dst_id: ok,
                    });
                    supersedes_added += 1;
                }
            }
        }

        let total_ops: usize = ops_by_scope.values().map(Vec::len).sum();
        if !req.dry_run {
            for (sc, sc_ops) in ops_by_scope {
                let _ = state.store.commit_ops(actor.clone(), Some(&sc), sc_ops);
            }
            mark_persisted_from_headers(&state, &headers);
            state.emit("memory_rebalanced", &active_scope, None, None);
        }
        return Json(json!({
            "mode": "apply_plan",
            "dry_run": req.dry_run,
            "routers_upserted": routers_upserted,
            "members_moved": members_moved,
            "supersedes_added": supersedes_added,
            "ops_count": total_ops,
        }))
        .into_response();
    }

    // Physical Flatten Mode:
    // 1. Promote high-fanout (>= 5 active children) detailed hubs to `layer = "abstract"`.
    // 2. Demote leaf-only `is_init` detailed nodes (`0` children) under a real init router in same scope.
    // 3. Rehome all remaining `non-router -> child` `load_next` chains flat under nearest router + `Related`.
    let g = state.store.graph();
    let mut ops_by_scope: BTreeMap<String, Vec<OpPayload>> = BTreeMap::new();
    let mut promoted_routers: Vec<String> = Vec::new();
    let mut promoted_set: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut demoted_inits: Vec<String> = Vec::new();
    let mut rehomed_edges = 0usize;

    for node in g.nodes_by_key.values() {
        if node.status != "active" || !scope_filter.matches(&node.scope_id) {
            continue;
        }
        let active_children = node
            .load_next
            .iter()
            .filter(|c| g.nodes_by_key.get(*c).is_some_and(|cn| cn.status == "active"))
            .count();
        if active_children >= 5 && node.layer != "abstract" {
            promoted_set.insert(node.key.clone());
            promoted_routers.push(node.key.clone());
            let full = state
                .store
                .get_memory(&node.id)
                .ok()
                .flatten()
                .expect("graph node exists in store");
            ops_by_scope
                .entry(node.scope_id.clone())
                .or_default()
                .push(OpPayload::MemoryUpsert {
                    id: full.id,
                    key: full.key,
                    name: full.name,
                    title: full.title,
                    layer: "abstract".into(),
                    status: full.status,
                    is_init: full.is_init,
                    freshness_profile: full.freshness_profile,
                    description: full.description,
                    body: full.body,
                    base_op_id: full.revision,
                    pattern_key: full.pattern_key,
                    component: full.component,
                    kind: full.kind,
                    stage: full.stage,
                    actionability: full.actionability,
                    recurrence_count: full.recurrence_count,
                    last_updated_at: now.clone(),
                    last_confirmed_at: full.last_confirmed_at,
                    verification_status: full.verification_status,
                    provenance: full.provenance,
                });
        }
    }

    for node in g.nodes_by_key.values() {
        if node.status != "active"
            || !node.is_init
            || node.layer == "abstract"
            || promoted_set.contains(&node.key)
            || !node.load_next.is_empty()
            || !scope_filter.matches(&node.scope_id)
        {
            continue;
        }
        let alt_root = g.init_keys.iter().find(|rk| {
            *rk != &node.key
                && g.nodes_by_key.get(*rk).is_some_and(|rn| {
                    rn.status == "active" && rn.scope_id == node.scope_id && rn.layer == "abstract"
                })
        });
        let Some(target_root) = alt_root else {
            continue;
        };
        demoted_inits.push(node.key.clone());
        let full = state
            .store
            .get_memory(&node.id)
            .ok()
            .flatten()
            .expect("graph node exists in store");
        let bucket = ops_by_scope.entry(node.scope_id.clone()).or_default();
        bucket.push(OpPayload::MemoryUpsert {
            id: full.id,
            key: full.key.clone(),
            name: full.name,
            title: full.title,
            layer: full.layer,
            status: full.status,
            is_init: false,
            freshness_profile: full.freshness_profile,
            description: full.description,
            body: full.body,
            base_op_id: full.revision,
            pattern_key: full.pattern_key,
            component: full.component,
            kind: full.kind,
            stage: full.stage,
            actionability: full.actionability,
            recurrence_count: full.recurrence_count,
            last_updated_at: now.clone(),
            last_confirmed_at: full.last_confirmed_at,
            verification_status: full.verification_status,
            provenance: full.provenance,
        });
        bucket.push(OpPayload::EdgeAdd {
            src_id: target_root.clone(),
            kind: EdgeKind::LoadNext,
            dst_id: full.key,
        });
    }

    let is_effective_router = |k: &str| -> bool {
        promoted_set.contains(k)
            || g.nodes_by_key
                .get(k)
                .is_some_and(|n| n.status == "active" && (n.is_init || n.layer == "abstract"))
    };

    for node in g.nodes_by_key.values() {
        if node.status != "active"
            || is_effective_router(&node.key)
            || !scope_filter.matches(&node.scope_id)
            || node.load_next.is_empty()
        {
            continue;
        }
        // Walk up to find nearest effective router(s)
        let mut visited = std::collections::HashSet::new();
        let mut queue: std::collections::VecDeque<String> =
            node.reverse_load_next.iter().cloned().collect();
        let mut target_routers = std::collections::BTreeSet::new();
        while let Some(cur) = queue.pop_front() {
            if !visited.insert(cur.clone()) {
                continue;
            }
            if is_effective_router(&cur) {
                target_routers.insert(cur);
                continue;
            }
            for p in g
                .nodes_by_key
                .get(&cur)
                .into_iter()
                .flat_map(|anc| anc.reverse_load_next.iter())
            {
                queue.push_back(p.clone());
            }
        }
        let bucket = ops_by_scope.entry(node.scope_id.clone()).or_default();
        if target_routers.is_empty() {
            let rk = ensure_scope_root_ops(&g, &node.scope_id, &now, bucket);
            bucket.push(OpPayload::EdgeAdd {
                src_id: rk.clone(),
                kind: EdgeKind::LoadNext,
                dst_id: node.key.clone(),
            });
            target_routers.insert(rk);
        }
        for child in &node.load_next {
            bucket.push(OpPayload::EdgeRemove {
                src_id: node.key.clone(),
                kind: EdgeKind::LoadNext,
                dst_id: child.clone(),
            });
            bucket.push(OpPayload::EdgeRemove {
                src_id: node.id.clone(),
                kind: EdgeKind::LoadNext,
                dst_id: child.clone(),
            });
            for r in &target_routers {
                bucket.push(OpPayload::EdgeAdd {
                    src_id: r.clone(),
                    kind: EdgeKind::LoadNext,
                    dst_id: child.clone(),
                });
            }
            bucket.push(OpPayload::EdgeAdd {
                src_id: node.key.clone(),
                kind: EdgeKind::Related,
                dst_id: child.clone(),
            });
            rehomed_edges += 1;
        }
    }

    let total_ops: usize = ops_by_scope.values().map(Vec::len).sum();
    if !req.dry_run {
        for (sc, sc_ops) in ops_by_scope {
            let _ = state.store.commit_ops(actor.clone(), Some(&sc), sc_ops);
        }
        mark_persisted_from_headers(&state, &headers);
        state.emit("memory_rebalanced", &active_scope, None, None);
    }

    Json(json!({
        "mode": "flatten",
        "dry_run": req.dry_run,
        "promoted_routers": promoted_routers,
        "demoted_inits": demoted_inits,
        "rehomed_edges": rehomed_edges,
        "ops_count": total_ops,
    }))
    .into_response()
}

#[derive(Deserialize)]
pub struct MemoryFeedbackBody {
    pub trace_id: String,
    pub outcome: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub missing_target: String,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub keys: Vec<String>,
}

pub async fn memory_feedback(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Json(req): Json<MemoryFeedbackBody>,
) -> Response {
    let mut target_keys: Vec<String> = req
        .keys
        .into_iter()
        .chain(req.key)
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty())
        .collect();
    target_keys.sort();
    target_keys.dedup();
    let step = (!target_keys.is_empty())
        .then(|| json!({ "kind": "feedback_target", "target_keys": target_keys }));
    let op = OpPayload::RecallTraceUpsert {
        trace_id: req.trace_id.clone(),
        session_id: session_id_from_headers(&headers),
        question: String::new(),
        step,
        outcome: Some(req.outcome.clone()),
        notes: Some(req.notes),
        missing_target: Some(req.missing_target.clone()),
        timestamp: now_utc_rfc3339(),
    };
    let target_scope = resolve_active_scope(&state, &headers);
    let actor = actor_from_headers(&headers, "api");
    match state
        .store
        .commit_ops(actor.clone(), Some(&target_scope), vec![op])
    {
        Ok(_) => {
            let queued_proposals = if req.outcome == "stale" {
                crate::reflection::enqueue_stale_feedback_proposals(&state, actor, &req.trace_id)
            } else {
                0
            };
            let hint = if req.outcome == "missed" {
                "Missed recall logged. Consider repairing the graph via memory_upsert() (add an alias, tighten description, or add a load_next edge)."
            } else if req.outcome == "stale" {
                "Stale feedback recorded and queued for revision. Patch contradicting facts via memory_upsert() or review in Inbox / chaosfold dream."
            } else {
                "Feedback recorded."
            };
            Json(json!({
                "ok": true,
                "trace_id": req.trace_id,
                "queued_proposals": queued_proposals,
                "next_hint": hint
            }))
            .into_response()
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

// ---- Learnings (Append-Only Inbox) ----

#[derive(Deserialize)]
pub struct CaptureLearningBody {
    pub summary: String,
    #[serde(default)]
    pub details: String,
    #[serde(default)]
    pub why_reusable: String,
    #[serde(default = "default_learning_type")]
    pub learning_type: String,
    #[serde(default)]
    pub pattern_key: String,
    #[serde(default)]
    pub suggested_targets: Vec<String>,
    #[serde(default)]
    pub related_files: Vec<String>,
    pub workstream_id: Option<String>,
    pub scope_id: Option<String>,
}

fn default_learning_type() -> String {
    "observation".into()
}

pub async fn create_learning(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Json(mut req): Json<CaptureLearningBody>,
) -> Response {
    if let Err(r) = guard_fields_mut(
        &state,
        &mut [&mut req.summary, &mut req.details, &mut req.why_reusable],
    ) {
        return r;
    }
    let explicit_ws = match resolve_optional_workstream_id(&state, req.workstream_id.as_deref()) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let explicit_scope = req
        .scope_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let cwd = cwd_from_headers(&headers);
    let active_scope = resolve_active_scope(&state, &headers);
    let (sid, explicit_sid) =
        resolve_effective_session_id(&state, &headers, cwd.as_deref(), &active_scope);
    let ws_id = if explicit_ws.is_some() {
        explicit_ws
    } else if explicit_scope == Some(DEFAULT_SCOPE_ID) {
        None
    } else {
        state
            .store
            .get_session(&sid)
            .ok()
            .flatten()
            .and_then(|s| s.bound_workstream_id)
            .and_then(|id| state.store.get_workstream_by_id_or_slug(&id).ok().flatten())
            .filter(|w| explicit_sid || workstream_matches_cwd(w, cwd.as_deref()))
            .map(|w| w.id)
    };
    let source_slug = ws_id
        .as_deref()
        .and_then(|id| state.store.get_workstream_by_id_or_slug(id).ok().flatten())
        .map(|ws| ws.slug)
        .unwrap_or_default();
    let id = format!("lrn_{}", new_ulid());
    let now = now_utc_rfc3339();
    let op = OpPayload::LearningCapture {
        id: id.clone(),
        external_dl_id: None,
        timestamp: now,
        source_workstream_id: ws_id.clone(),
        source_slug,
        source_sections: String::new(),
        learning_type: req.learning_type,
        pattern_key: req.pattern_key,
        summary: req.summary,
        details: req.details,
        why_reusable: req.why_reusable,
        suggested_targets: req.suggested_targets,
        related_files: req.related_files,
        see_also: String::new(),
        status: "inbox".into(),
        promoted_memory_ids: Vec::new(),
    };
    let target_scope = req
        .scope_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| resolve_active_scope(&state, &headers));
    match state
        .store
        .commit_ops(actor_from_headers(&headers, "api"), Some(&target_scope), vec![op])
    {
        Ok(_) => {
            mark_persisted_from_headers(&state, &headers);
            state.emit("learning_captured", &id, ws_id, None);
            Json(json!({
                "id": id,
                "status": "inbox",
                "next_hint": "Captured in Learning Inbox. If this is a durable cross-task rule or correction, promote it into the Memory Graph via memory_upsert()."
            }))
            .into_response()
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn list_learnings(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let query = q.get("q").map(|s| s.as_str());
    let status = q.get("status").map(|s| s.as_str());
    let learning_type = q.get("type").or_else(|| q.get("learning_type")).map(|s| s.as_str());
    let source_slug = q.get("source_slug").map(|s| s.as_str());
    let limit = q.get("limit").and_then(|s| s.parse().ok()).unwrap_or(50);
    let offset = q.get("offset").and_then(|s| s.parse().ok()).unwrap_or(0);
    let (_, scope_filter) =
        resolve_read_scope(&state, &headers, q.get("scope").map(|s| s.as_str()), true);
    match state.store.search_learnings(
        query,
        status,
        learning_type,
        source_slug,
        limit,
        offset,
        &scope_filter,
    ) {
        Ok((items, total, status_counts)) => Json(json!({
            "learnings": items,
            "total": total,
            "status_counts": status_counts,
        }))
        .into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct UpdateLearningStatusBody {
    pub status: String,
    #[serde(default)]
    pub promoted_memory_ids: Vec<String>,
}

pub async fn update_learning_status(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<UpdateLearningStatusBody>,
) -> Response {
    let canonical_id = state
        .store
        .find_learning_id_by_external_dl_id(&id)
        .ok()
        .flatten()
        .unwrap_or(id);
    let op = OpPayload::LearningUpdateStatus {
        id: canonical_id.clone(),
        status: req.status.clone(),
        promoted_memory_ids: req.promoted_memory_ids,
    };
    match state
        .store
        .commit_ops(actor_from_headers(&headers, "ui"), None, vec![op])
    {
        Ok(_) => {
            state.emit("learning_updated", &canonical_id, None, None);
            Json(json!({ "ok": true, "id": canonical_id, "status": req.status })).into_response()
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct ArchiveLearningsBatchBody {
    #[serde(default)]
    pub ids: Vec<String>,
    #[serde(alias = "type")]
    pub learning_type: Option<String>,
    pub before: Option<String>,
    pub dl_prefix: Option<String>,
    pub status: Option<String>,
    pub scope: Option<String>,
    #[serde(default)]
    pub dry_run: bool,
}

pub fn parse_archive_before_cutoff(
    raw: &str,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<String, String> {
    let s = raw.trim();
    if let Some(days) = s
        .strip_suffix(['d', 'D'])
        .and_then(|d| d.parse::<i64>().ok())
        .filter(|&d| d > 0)
    {
        return Ok((now - chrono::Duration::days(days))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
    }
    if let Ok(date) = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        return Ok(format!("{}T00:00:00.000Z", date.format("%Y-%m-%d")));
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
        return Ok(dt
            .with_timezone(&chrono::Utc)
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
    }
    Err(format!(
        "invalid --before value '{}': expected YYYY-MM-DD, RFC3339 timestamp, or positive relative days like 30d",
        s
    ))
}

pub async fn archive_learnings_batch(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Json(req): Json<ArchiveLearningsBatchBody>,
) -> Response {
    let has_ids = req.ids.iter().any(|s| !s.trim().is_empty());
    let has_filter = req.learning_type.as_deref().is_some_and(|s| !s.trim().is_empty())
        || req.before.as_deref().is_some_and(|s| !s.trim().is_empty())
        || req.dl_prefix.as_deref().is_some_and(|s| !s.trim().is_empty());
    if !has_ids && !has_filter {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "provide explicit ids or at least one filter (learning_type, before, dl_prefix)",
        );
    }
    let before_ts = match req.before.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => match parse_archive_before_cutoff(raw, chrono::Utc::now()) {
            Ok(ts) => Some(ts),
            Err(msg) => return err_resp(StatusCode::BAD_REQUEST, msg),
        },
        None => None,
    };
    let (_, scope_filter) =
        resolve_read_scope(&state, &headers, req.scope.as_deref(), true);
    let matched = match state.store.select_learnings_for_archive(
        &req.ids,
        req.learning_type.as_deref(),
        before_ts.as_deref(),
        req.dl_prefix.as_deref(),
        req.status.as_deref(),
        &scope_filter,
    ) {
        Ok(rows) => rows,
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    if req.dry_run {
        let sample: Vec<Value> = matched
            .iter()
            .take(10)
            .map(|l| {
                json!({
                    "id": l.id,
                    "external_dl_id": l.external_dl_id,
                    "learning_type": l.learning_type,
                    "timestamp": l.timestamp,
                    "summary": l.summary.chars().take(120).collect::<String>(),
                })
            })
            .collect();
        return Json(json!({
            "ok": true,
            "dry_run": true,
            "matched_count": matched.len(),
            "archived_count": 0,
            "before_cutoff": before_ts,
            "sample": sample,
        }))
        .into_response();
    }
    let mut ops = Vec::with_capacity(matched.len());
    let mut archived_ids = Vec::with_capacity(matched.len());
    for rec in matched {
        archived_ids.push(rec.id.clone());
        ops.push(OpPayload::LearningUpdateStatus {
            id: rec.id,
            status: "archived".into(),
            promoted_memory_ids: rec.promoted_memory_ids,
        });
    }
    if !ops.is_empty() {
        if let Err(e) = state
            .store
            .commit_ops(actor_from_headers(&headers, "ui"), None, ops)
        {
            return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
        }
        state.emit("learning_updated", "batch", None, None);
    }
    Json(json!({
        "ok": true,
        "dry_run": false,
        "matched_count": archived_ids.len(),
        "archived_count": archived_ids.len(),
        "before_cutoff": before_ts,
        "archived_ids": archived_ids,
    }))
    .into_response()
}

// ---- Workstreams ----

pub async fn list_workstreams(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let status = q.get("status").map(|s| s.as_str());
    let (_, scope_filter) =
        resolve_read_scope(&state, &headers, q.get("scope").map(|s| s.as_str()), true);
    match state
        .store
        .list_workstream_summaries(status, &scope_filter)
    {
        Ok(list) => Json(json!({ "workstreams": list })).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

fn pending_correction_summaries(
    state: &AppState,
    ws: &kernel_core::models::Workstream,
) -> Vec<Value> {
    state
        .store
        .list_workstream_pending_corrections(&ws.id, &ws.slug, 2)
        .unwrap_or_default()
        .into_iter()
        .map(|l| {
            json!({
                "id": l.id,
                "learning_type": l.learning_type,
                "summary": l.summary.chars().take(160).collect::<String>(),
                "timestamp": l.timestamp,
            })
        })
        .collect()
}

fn collect_workstream_caution_lines(
    state: &AppState,
    ws: &kernel_core::models::Workstream,
) -> Vec<String> {
    let mut items: Vec<String> = ws.cautions.iter().map(|c| format!("  • {}", c)).collect();
    items.extend(
        ws.parent_workstream_id
            .as_deref()
            .and_then(|pid| state.store.get_workstream_by_id_or_slug(pid).ok().flatten())
            .into_iter()
            .flat_map(|parent| {
                let pslug = parent.slug;
                parent
                    .cautions
                    .into_iter()
                    .map(move |c| format!("  • [inherited:{}] {}", pslug, c))
            }),
    );
    items.extend(
        state
            .store
            .list_workstream_pending_corrections(&ws.id, &ws.slug, 2)
            .unwrap_or_default()
            .into_iter()
            .map(|l| {
                format!(
                    "  • [unreviewed] {}",
                    l.summary.trim().chars().take(140).collect::<String>()
                )
            }),
    );
    items
}

fn latest_timestamp<'a>(base: &str, candidates: impl IntoIterator<Item = &'a str>) -> String {
    candidates
        .into_iter()
        .fold(base, |best, ts| best.max(ts))
        .to_string()
}

fn resolve_linkable_asset_uri(
    store: &kernel_store::Store,
    raw: &str,
) -> std::result::Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("asset id or uri cannot be empty".into());
    }
    let Some(asset) = store.get_asset(trimmed).ok().flatten() else {
        return Err(format!("asset not found: {}", trimmed));
    };
    if asset.kind == "skill" {
        return Err(format!("cannot link skill '{}' as a data asset", asset.uri));
    }
    Ok(asset.uri)
}

fn resolve_workstream_linked_assets(
    store: &kernel_store::Store,
    existing: &[String],
    replace_list: Option<Vec<String>>,
    add_list: &[String],
    remove_list: &[String],
) -> std::result::Result<Vec<String>, String> {
    let mut uris: Vec<String> = match replace_list {
        Some(raw) => {
            let mut resolved = Vec::new();
            for item in raw {
                let uri = resolve_linkable_asset_uri(store, &item)?;
                if !resolved.contains(&uri) {
                    resolved.push(uri);
                }
            }
            resolved
        }
        None => existing.to_vec(),
    };
    if !remove_list.is_empty() {
        let mut remove_set = std::collections::HashSet::new();
        for item in remove_list {
            let trimmed = item.trim();
            if !trimmed.is_empty() {
                remove_set.insert(trimmed.to_string());
                if let Ok(Some(asset)) = store.get_asset(trimmed) {
                    remove_set.insert(asset.uri);
                }
            }
        }
        uris.retain(|u| !remove_set.contains(u));
    }
    for item in add_list {
        let uri = resolve_linkable_asset_uri(store, item)?;
        if !uris.contains(&uri) {
            uris.push(uri);
        }
    }
    Ok(uris)
}

pub async fn get_workstream_detail(
    SpaceState(state): SpaceState,
    Path(id_or_slug): Path<String>,
) -> Response {
    let Some(mut ws) = state
        .store
        .get_workstream_by_id_or_slug(&id_or_slug)
        .ok()
        .flatten()
    else {
        return err_resp(
            StatusCode::NOT_FOUND,
            format!("workstream not found: {}", id_or_slug),
        );
    };
    let (refs_preview, refs_total) = state
        .store
        .search_workstream_refs(&ws.id, None, 30, 0)
        .unwrap_or_default();
    let todos = state
        .store
        .list_todos(Some(&ws.id), None, 100, &ScopeFilter::All)
        .unwrap_or_default();
    let (learnings, learnings_total, _) = state
        .store
        .search_learnings(None, None, None, Some(&ws.slug), 30, 0, &ScopeFilter::All)
        .unwrap_or_default();
    let timeline = state
        .store
        .list_timeline(Some(&ws.id), 100, &ScopeFilter::All)
        .unwrap_or_default();
    let pending_corrections = pending_correction_summaries(&state, &ws);
    let structured_artifacts =
        crate::data_handlers::list_workstream_structured_artifacts(&state.store, &ws);
    let linked_assets = crate::data_handlers::list_workstream_linked_assets(&state.store, &ws);
    let active_views =
        crate::view_handlers::list_workstream_active_views(&state.store, &ws);
    let roadmap = crate::workstream_dag::build_roadmap_context(&state.store, &ws);
    let child_timestamps: Vec<String> = roadmap
        .sub_workstreams_dag
        .as_ref()
        .and_then(|d| d.get("nodes"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|n| n.get("updated_at").and_then(Value::as_str).map(ToString::to_string))
        .collect();
    ws.updated_at = latest_timestamp(
        &ws.updated_at,
        todos
            .iter()
            .map(|t| t.updated_at.as_str())
            .chain(timeline.iter().map(|e| e.timestamp.as_str()))
            .chain(refs_preview.iter().map(|r| r.updated_at.as_str()))
            .chain(
                active_views
                    .iter()
                    .filter_map(|v| v.get("updated_at").and_then(Value::as_str)),
            )
            .chain(child_timestamps.iter().map(String::as_str)),
    );
    Json(json!({
        "workstream": ws,
        "parent_workstream": roadmap.parent_workstream,
        "inherited_cautions": roadmap.inherited_cautions,
        "upstream_dependencies": roadmap.upstream_dependencies,
        "downstream_dependents": roadmap.downstream_dependents,
        "sub_workstreams_dag": roadmap.sub_workstreams_dag,
        "pending_corrections": pending_corrections,
        "structured_artifacts": structured_artifacts,
        "linked_assets": linked_assets,
        "active_views": active_views,
        "refs_total": refs_total,
        "refs_preview": refs_preview,
        "todos": todos,
        "learnings": learnings,
        "learnings_total": learnings_total,
        "timeline": timeline,
    }))
    .into_response()
}

pub async fn get_workstream_dag(
    SpaceState(state): SpaceState,
    Path(id_or_slug): Path<String>,
) -> Response {
    let Some(ws) = state
        .store
        .get_workstream_by_id_or_slug(&id_or_slug)
        .ok()
        .flatten()
    else {
        return err_resp(
            StatusCode::NOT_FOUND,
            format!("workstream not found: {}", id_or_slug),
        );
    };
    let roadmap = crate::workstream_dag::build_roadmap_context(&state.store, &ws);
    Json(json!({
        "workstream": ws,
        "dag": roadmap.sub_workstreams_dag,
        "parent_workstream": roadmap.parent_workstream,
        "inherited_cautions": roadmap.inherited_cautions,
        "upstream_dependencies": roadmap.upstream_dependencies,
        "downstream_dependents": roadmap.downstream_dependents,
    }))
    .into_response()
}

pub async fn list_workstream_refs(
    SpaceState(state): SpaceState,
    Path(id_or_slug): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Some(ws) = state
        .store
        .get_workstream_by_id_or_slug(&id_or_slug)
        .ok()
        .flatten()
    else {
        return err_resp(StatusCode::NOT_FOUND, "workstream not found");
    };
    let query = q.get("q").map(|s| s.as_str());
    let limit = q.get("limit").and_then(|s| s.parse().ok()).unwrap_or(50);
    let offset = q.get("offset").and_then(|s| s.parse().ok()).unwrap_or(0);
    match state
        .store
        .search_workstream_refs(&ws.id, query, limit, offset)
    {
        Ok((refs, total)) => Json(json!({ "refs": refs, "total": total })).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn get_workstream_ref(
    SpaceState(state): SpaceState,
    Path((id_or_slug, ref_id)): Path<(String, String)>,
) -> Response {
    let Some(ws) = state
        .store
        .get_workstream_by_id_or_slug(&id_or_slug)
        .ok()
        .flatten()
    else {
        return err_resp(StatusCode::NOT_FOUND, "workstream not found");
    };
    match state.store.get_workstream_ref(&ws.id, &ref_id) {
        Ok(Some(r)) => Json(json!({ "ref": r })).into_response(),
        Ok(None) => err_resp(StatusCode::NOT_FOUND, "reference not found"),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct WorkstreamManageBody {
    pub action: String, // status | get | dag | list | create | bind | update | pin | unpin | add_ref | search_refs | get_ref | compact
    pub slug: Option<String>,
    pub title: Option<String>,
    pub goal: Option<String>,
    pub current_state: Option<String>,
    pub cautions: Option<Vec<String>>,
    #[serde(default)]
    pub add_cautions: Vec<String>,
    #[serde(default)]
    pub remove_cautions: Vec<String>,
    pub decisions: Option<Vec<String>>,
    pub blockers: Option<Vec<String>>,
    pub open_questions: Option<Vec<String>>,
    pub next_steps: Option<Vec<String>>,
    pub touched_files: Option<Vec<String>>,
    pub status: Option<String>,
    #[serde(default)]
    pub pinned: Option<bool>,
    #[serde(default, alias = "parent", alias = "parent_workstream_id")]
    pub parent_workstream: Option<String>,
    #[serde(default, alias = "parent_todo")]
    pub parent_todo_id: Option<String>,
    pub depends_on: Option<Vec<String>>,
    #[serde(default)]
    pub add_depends_on: Vec<String>,
    #[serde(default)]
    pub remove_depends_on: Vec<String>,
    #[serde(default)]
    pub linked_assets: Option<Vec<String>>,
    #[serde(default)]
    pub add_assets: Vec<String>,
    #[serde(default)]
    pub remove_assets: Vec<String>,
    #[serde(default)]
    pub cancel_open_todos: bool,
    #[serde(default)]
    pub complete_open_todos: bool,
    pub canvas_layout: Option<Value>,
    pub ref_name: Option<String>,
    pub ref_description: Option<String>,
    pub ref_content: Option<String>,
    pub query: Option<String>,
    pub scope: Option<String>,
    pub cwd: Option<String>,
    pub expected_revision: Option<String>,
}

pub async fn workstream_manage(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Json(mut req): Json<WorkstreamManageBody>,
) -> Response {
    let (mut active_scope, mut scope_filter) =
        resolve_read_scope(&state, &headers, req.scope.as_deref(), false);
    let effective_cwd = req
        .cwd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(canonicalize_existing_cwd)
        .or_else(|| cwd_from_headers(&headers));
    if let Some(cwd_str) = effective_cwd.as_deref() {
        active_scope = resolve_project_scope(std::path::Path::new(cwd_str), None).scope_id;
        scope_filter = build_scope_filter(
            &active_scope,
            state.store.config().scope_mode,
            req.scope.as_deref(),
        );
    }
    let (sid, explicit_sid) =
        resolve_effective_session_id(&state, &headers, effective_cwd.as_deref(), &active_scope);
    let sess = state.store.get_session(&sid).ok().flatten();

    match req.action.as_str() {
        "get" => {
            let target_key = req
                .slug
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .or_else(|| sess.as_ref().and_then(|s| s.bound_workstream_id.clone()));
            let Some(key) = target_key else {
                return err_resp(StatusCode::BAD_REQUEST, "slug or bound workstream required for get");
            };
            let Some(ws) = state.store.get_workstream_by_id_or_slug(&key).ok().flatten() else {
                return err_resp(StatusCode::NOT_FOUND, format!("workstream not found: {}", key));
            };
            let (refs, refs_total) = state
                .store
                .search_workstream_refs(&ws.id, None, 40, 0)
                .unwrap_or_default();
            let open_todos = state
                .store
                .list_todos(Some(&ws.id), Some("open"), 25, &ScopeFilter::All)
                .unwrap_or_default();
            let (learnings, learnings_total, _) = state
                .store
                .search_learnings(None, None, None, Some(&ws.slug), 30, 0, &ScopeFilter::All)
                .unwrap_or_default();
            let timeline = state
                .store
                .list_timeline(Some(&ws.id), 50, &ScopeFilter::All)
                .unwrap_or_default();
            let pending_corrections = pending_correction_summaries(&state, &ws);
            let structured_artifacts =
                crate::data_handlers::list_workstream_structured_artifacts(&state.store, &ws);
            let linked_assets =
                crate::data_handlers::list_workstream_linked_assets(&state.store, &ws);
            let roadmap = crate::workstream_dag::build_roadmap_context(&state.store, &ws);
            Json(json!({
                "read_only": true,
                "session_id": sid,
                "active_scope": active_scope,
                "workstream": ws,
                "parent_workstream": roadmap.parent_workstream,
                "inherited_cautions": roadmap.inherited_cautions,
                "upstream_dependencies": roadmap.upstream_dependencies,
                "downstream_dependents": roadmap.downstream_dependents,
                "sub_workstreams_dag": roadmap.sub_workstreams_dag,
                "pending_corrections": pending_corrections,
                "structured_artifacts": structured_artifacts,
                "linked_assets": linked_assets,
                "refs": refs,
                "refs_total": refs_total,
                "open_todos": open_todos,
                "learnings": learnings,
                "learnings_total": learnings_total,
                "timeline": timeline,
            }))
            .into_response()
        }
        "dag" => {
            let target_key = req
                .slug
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .or_else(|| sess.as_ref().and_then(|s| s.bound_workstream_id.clone()));
            let Some(key) = target_key else {
                return err_resp(StatusCode::BAD_REQUEST, "slug or bound workstream required for dag");
            };
            let Some(ws) = state.store.get_workstream_by_id_or_slug(&key).ok().flatten() else {
                return err_resp(StatusCode::NOT_FOUND, format!("workstream not found: {}", key));
            };
            let roadmap = crate::workstream_dag::build_roadmap_context(&state.store, &ws);
            Json(json!({
                "read_only": true,
                "session_id": sid,
                "workstream": ws,
                "dag": roadmap.sub_workstreams_dag,
                "parent_workstream": roadmap.parent_workstream,
                "inherited_cautions": roadmap.inherited_cautions,
                "upstream_dependencies": roadmap.upstream_dependencies,
                "downstream_dependents": roadmap.downstream_dependents,
            }))
            .into_response()
        }
        "status" => {
            if let Some(slug) = req.slug.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let Some(ws) = state.store.get_workstream_by_id_or_slug(slug).ok().flatten() else {
                    return err_resp(StatusCode::NOT_FOUND, format!("workstream not found: {}", slug));
                };
                let (refs, refs_total) = state
                    .store
                    .search_workstream_refs(&ws.id, None, 25, 0)
                    .unwrap_or_default();
                let open_todos = state
                    .store
                    .list_todos(Some(&ws.id), Some("open"), 15, &ScopeFilter::All)
                    .unwrap_or_default();
                let timeline = state
                    .store
                    .list_timeline(Some(&ws.id), 30, &ScopeFilter::All)
                    .unwrap_or_default();
                let pending_corrections = pending_correction_summaries(&state, &ws);
                let structured_artifacts =
                    crate::data_handlers::list_workstream_structured_artifacts(&state.store, &ws);
                let active_views =
                    crate::view_handlers::list_workstream_active_views(&state.store, &ws);
                let nav_views =
                    crate::view_handlers::list_active_nav_views(&state.store, &scope_filter);
                let roadmap = crate::workstream_dag::build_roadmap_context(&state.store, &ws);
                return Json(json!({
                    "read_only": true,
                    "session_id": sid,
                    "active_scope": active_scope,
                    "workstream": ws,
                    "parent_workstream": roadmap.parent_workstream,
                    "inherited_cautions": roadmap.inherited_cautions,
                    "upstream_dependencies": roadmap.upstream_dependencies,
                    "downstream_dependents": roadmap.downstream_dependents,
                    "sub_workstreams_dag": roadmap.sub_workstreams_dag,
                    "pending_corrections": pending_corrections,
                    "structured_artifacts": structured_artifacts,
                    "active_views": active_views,
                    "nav_views": nav_views,
                    "refs": refs,
                    "refs_total": refs_total,
                    "open_todos": open_todos,
                    "timeline": timeline,
                    "next_hint": "Read-only inspection for requested slug (session binding unchanged). Use action='bind' to switch the active session workstream.",
                }))
                .into_response();
            }
            let bound = sess
                .as_ref()
                .and_then(|s| s.bound_workstream_id.as_deref())
                .and_then(|id| state.store.get_workstream_by_id_or_slug(id).ok().flatten())
                .filter(|w| explicit_sid || workstream_matches_cwd(w, effective_cwd.as_deref()));
            let cwd_for_hint = effective_cwd.clone().or_else(|| {
                sess.as_ref().map(|s| {
                    if !s.repo_root.is_empty() {
                        s.repo_root.clone()
                    } else {
                        s.cwd.clone()
                    }
                })
            });
            let cwd_hint = if bound.is_none() || effective_cwd.is_some() {
                cwd_for_hint.as_deref().and_then(|d| {
                    state
                        .store
                        .get_cwd_hint_workstream(d)
                        .ok()
                        .flatten()
                        .filter(|w| scope_filter.matches(&w.scope_id))
                })
            } else {
                None
            };
            let (refs, refs_total) = bound
                .as_ref()
                .and_then(|w| state.store.search_workstream_refs(&w.id, None, 25, 0).ok())
                .unwrap_or_default();
            let open_todos = bound
                .as_ref()
                .and_then(|w| {
                    state
                        .store
                        .list_todos(Some(&w.id), Some("open"), 15, &ScopeFilter::All)
                        .ok()
                })
                .unwrap_or_default();
            let mut drift_warnings: Vec<String> = Vec::new();
            if let (Some(w), true) = (bound.as_ref(), active_scope != "personal") {
                let mut proj_mems = 0i64;
                for s in state.store.list_scopes().unwrap_or_default() {
                    if s.scope_id == active_scope {
                        proj_mems = s.memory_count;
                    }
                }
                let ws_tl = state
                    .store
                    .list_timeline(Some(&w.id), 3, &ScopeFilter::All)
                    .unwrap_or_default()
                    .len();
                if proj_mems == 0 && ws_tl >= 3 {
                    drift_warnings.push(format!(
                        "No project-scoped Memory Graph nodes exist for '{}' despite {}+ logged milestones; distill durable project/architecture knowledge via memory_upsert().",
                        active_scope, ws_tl
                    ));
                }
            }
            let hint = if bound.is_some() {
                "Session is bound to the active workstream above. Run `chaosfold ws get-ref <ref_id>` (or action='get_ref') to read any specific reference document."
            } else if let Some(h) = &cwd_hint {
                &format!(
                    "Session unbound. Recent workstream for this directory is '{}' ({}). Run `chaosfold ws bind {}` if continuing, or create a new workstream.",
                    h.slug, h.title, h.slug
                )
            } else {
                "Session unbound. Run `chaosfold ws list` or create a new task-specific workstream with `chaosfold ws create`."
            };
            let pending_corrections = bound
                .as_ref()
                .map(|w| pending_correction_summaries(&state, w))
                .unwrap_or_default();
            let structured_artifacts = bound
                .as_ref()
                .or(cwd_hint.as_ref())
                .map(|w| crate::data_handlers::list_workstream_structured_artifacts(&state.store, w))
                .unwrap_or_default();
            let active_views = bound
                .as_ref()
                .or(cwd_hint.as_ref())
                .map(|w| crate::view_handlers::list_workstream_active_views(&state.store, w))
                .unwrap_or_default();
            let nav_views =
                crate::view_handlers::list_active_nav_views(&state.store, &scope_filter);
            let raw_unlinked = state
                .store
                .list_session_unlinked_datasets(Some(&sid), cwd_from_headers(&headers).as_deref())
                .unwrap_or_default();
            let unlinked_session_datasets =
                crate::view_handlers::filter_unlinked_dataset_uris(&state.store, raw_unlinked);
            let roadmap = bound
                .as_ref()
                .map(|w| crate::workstream_dag::build_roadmap_context(&state.store, w));
            Json(json!({
                "session_id": sid,
                "active_scope": active_scope,
                "bound_workstream": bound,
                "parent_workstream": roadmap.as_ref().and_then(|r| r.parent_workstream.clone()),
                "inherited_cautions": roadmap.as_ref().map(|r| r.inherited_cautions.clone()).unwrap_or_default(),
                "upstream_dependencies": roadmap.as_ref().map(|r| r.upstream_dependencies.clone()).unwrap_or_default(),
                "downstream_dependents": roadmap.as_ref().map(|r| r.downstream_dependents.clone()).unwrap_or_default(),
                "sub_workstreams_dag": roadmap.and_then(|r| r.sub_workstreams_dag),
                "pending_corrections": pending_corrections,
                "structured_artifacts": structured_artifacts,
                "unlinked_session_datasets": unlinked_session_datasets,
                "active_views": active_views,
                "nav_views": nav_views,
                "refs": refs,
                "refs_total": refs_total,
                "open_todos": open_todos,
                "cwd_hint": cwd_hint,
                "drift_warnings": drift_warnings,
                "next_hint": hint,
            }))
            .into_response()
        }
        "list" => {
            let list = state
                .store
                .list_workstream_summaries(req.status.as_deref(), &scope_filter)
                .unwrap_or_default();
            Json(json!({ "workstreams": list, "active_scope": active_scope })).into_response()
        }
        "bind" => {
            let Some(slug) = req.slug.as_deref().filter(|s| !s.is_empty()) else {
                return err_resp(StatusCode::BAD_REQUEST, "slug is required for bind");
            };
            let Some(ws) = state.store.get_workstream_by_id_or_slug(slug).ok().flatten() else {
                return err_resp(StatusCode::NOT_FOUND, format!("workstream not found: {}", slug));
            };
            let dir = effective_cwd.as_deref().or_else(|| {
                sess.as_ref().map(|s| {
                    if !s.repo_root.is_empty() { s.repo_root.as_str() } else { s.cwd.as_str() }
                })
            });
            if let Err(e) = state.store.bind_session_workstream(&sid, &ws.id, dir) {
                return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
            }
            let (refs, refs_total) = state
                .store
                .search_workstream_refs(&ws.id, None, 25, 0)
                .unwrap_or_default();
            let pending_corrections = pending_correction_summaries(&state, &ws);
            state.emit("session_bound", &sid, Some(ws.id.clone()), Some(ws.revision.clone()));
            Json(json!({
                "session_id": sid,
                "bound_workstream": ws,
                "pending_corrections": pending_corrections,
                "refs": refs,
                "refs_total": refs_total,
            }))
            .into_response()
        }
        "search_refs" => {
            let target_key = req
                .slug
                .clone()
                .or_else(|| sess.as_ref().and_then(|s| s.bound_workstream_id.clone()));
            let Some(key) = target_key else {
                return err_resp(StatusCode::BAD_REQUEST, "slug or bound workstream required for search_refs");
            };
            let Some(ws) = state.store.get_workstream_by_id_or_slug(&key).ok().flatten() else {
                return err_resp(StatusCode::NOT_FOUND, format!("workstream not found: {}", key));
            };
            match state
                .store
                .search_workstream_refs(&ws.id, req.query.as_deref(), 40, 0)
            {
                Ok((refs, total)) => Json(json!({ "workstream_slug": ws.slug, "refs": refs, "total": total })).into_response(),
                Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
            }
        }
        "get_ref" => {
            let Some(ref_key) = req.ref_name.as_deref().filter(|s| !s.is_empty()) else {
                return err_resp(StatusCode::BAD_REQUEST, "ref_name (or ref_id) is required for get_ref");
            };
            let explicit_slug = req
                .slug
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if explicit_slug.is_none() {
                if let Ok(Some((ws_slug, r))) = state.store.get_workstream_ref_by_id(ref_key) {
                    return Json(json!({ "workstream_slug": ws_slug, "ref": r })).into_response();
                }
            }
            let target_key = explicit_slug
                .map(ToString::to_string)
                .or_else(|| sess.as_ref().and_then(|s| s.bound_workstream_id.clone()));
            let Some(key) = target_key else {
                return err_resp(StatusCode::BAD_REQUEST, "slug or bound workstream required for get_ref");
            };
            let Some(ws) = state.store.get_workstream_by_id_or_slug(&key).ok().flatten() else {
                return err_resp(StatusCode::NOT_FOUND, format!("workstream not found: {}", key));
            };
            match state.store.get_workstream_ref(&ws.id, ref_key) {
                Ok(Some(r)) => Json(json!({ "workstream_slug": ws.slug, "ref": r })).into_response(),
                Ok(None) => err_resp(StatusCode::NOT_FOUND, format!("reference not found: {}", ref_key)),
                Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
            }
        }
        "create" | "update" | "pin" | "unpin" => {
            if let Err(r) = guard_opt_mut(&state, &mut req.title)
                .and_then(|_| guard_opt_mut(&state, &mut req.goal))
                .and_then(|_| guard_opt_mut(&state, &mut req.current_state))
                .and_then(|_| guard_vec_mut(&state, &mut req.add_cautions))
                .and_then(|_| guard_opt_vec_mut(&state, &mut req.cautions))
                .and_then(|_| guard_opt_vec_mut(&state, &mut req.decisions))
                .and_then(|_| guard_opt_vec_mut(&state, &mut req.blockers))
                .and_then(|_| guard_opt_vec_mut(&state, &mut req.open_questions))
                .and_then(|_| guard_opt_vec_mut(&state, &mut req.next_steps))
            {
                return r;
            }
            let target_key = req
                .slug
                .clone()
                .or_else(|| sess.as_ref().and_then(|s| s.bound_workstream_id.clone()));
            let Some(key) = target_key.filter(|s| !s.trim().is_empty()) else {
                return err_resp(StatusCode::BAD_REQUEST, "slug is required (or bind a workstream first)");
            };
            // Serialize workstream create/update read -> DAG validation -> commit so concurrent requests
            // (e.g. A->B and B->A) cannot introduce a cycle or race parent_todo ownership checks.
            let _ws_write_guard = state.ws_write_lock.lock().await;
            let existing = state.store.get_workstream_by_id_or_slug(&key).ok().flatten();
            let is_pin_action = req.action == "pin" || req.action == "unpin";
            if is_pin_action && existing.is_none() {
                return err_resp(StatusCode::NOT_FOUND, format!("workstream not found: {}", key));
            }
            let requested_pinned = match req.action.as_str() {
                "pin" => Some(true),
                "unpin" => Some(false),
                _ => req.pinned,
            };
            let expected_rev = if_match_from_headers(&headers).or(req.expected_revision.clone());

            let structured_only = existing.is_some()
                && req.current_state.is_none()
                && (req.decisions.is_some() || req.next_steps.is_some());
            let ws_id = existing.as_ref().map(|w| w.id.clone()).unwrap_or_else(|| format!("ws_{}", new_ulid()));
            if existing.is_none() {
                if let Err(r) = validate_safe_path_segment("workstream slug", &key) {
                    return r;
                }
            }
            let slug = existing.as_ref().map(|w| w.slug.clone()).unwrap_or(key);
            let title = req.title.or_else(|| existing.as_ref().map(|w| w.title.clone())).unwrap_or_else(|| slug.clone());
            let goal = req.goal.or_else(|| existing.as_ref().map(|w| w.goal.clone())).unwrap_or_default();
            let current_state = req.current_state.or_else(|| existing.as_ref().map(|w| w.current_state.clone())).unwrap_or_default();
            let mut raw_cautions = req
                .cautions
                .or_else(|| existing.as_ref().map(|w| w.cautions.clone()))
                .unwrap_or_default();
            if !req.remove_cautions.is_empty() {
                let needles: Vec<String> = req
                    .remove_cautions
                    .iter()
                    .map(|s| s.trim().to_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect();
                raw_cautions.retain(|c| {
                    let cl = c.to_lowercase();
                    !needles.iter().any(|n| cl == *n || cl.contains(n))
                });
            }
            raw_cautions.extend(req.add_cautions);
            let pre_cap_count = raw_cautions
                .iter()
                .filter(|s| !s.trim().trim_start_matches(['-', '*', '•', ' ']).trim().is_empty())
                .count();
            let cautions = kernel_core::models::normalize_workstream_cautions(raw_cautions);
            let decisions = req.decisions.or_else(|| existing.as_ref().map(|w| w.decisions.clone())).unwrap_or_default();
            let blockers = req.blockers.or_else(|| existing.as_ref().map(|w| w.blockers.clone())).unwrap_or_default();
            let open_questions = req.open_questions.or_else(|| existing.as_ref().map(|w| w.open_questions.clone())).unwrap_or_default();
            let next_steps = req.next_steps.or_else(|| existing.as_ref().map(|w| w.next_steps.clone())).unwrap_or_default();
            let touched_files = req.touched_files.or_else(|| existing.as_ref().map(|w| w.touched_files.clone())).unwrap_or_default();
            let mut provenance = existing.as_ref().map(|w| w.provenance.clone()).unwrap_or_else(|| json!({}));

            let raw_parent = match req.parent_workstream.as_deref() {
                Some(s) if s.trim().is_empty() => None,
                Some(s) => Some(s.trim().to_string()),
                None => existing.as_ref().and_then(|w| w.parent_workstream_id.clone()),
            };
            let mut raw_deps: Vec<String> = req
                .depends_on
                .or_else(|| existing.as_ref().map(|w| w.depends_on.clone()))
                .unwrap_or_default();
            if !req.remove_depends_on.is_empty() {
                let remove_ids: std::collections::HashSet<String> = req
                    .remove_depends_on
                    .iter()
                    .flat_map(|r| {
                        let t = r.trim().to_string();
                        let resolved = state
                            .store
                            .get_workstream_by_id_or_slug(&t)
                            .ok()
                            .flatten()
                            .map(|w| w.id);
                        std::iter::once(t).chain(resolved)
                    })
                    .collect();
                raw_deps.retain(|d| !remove_ids.contains(d));
            }
            raw_deps.extend(req.add_depends_on);

            let (next_parent_id, next_depends_on) = match crate::workstream_dag::resolve_and_validate_dag_refs(
                &state.store,
                &ws_id,
                raw_parent.as_deref(),
                &raw_deps,
            ) {
                Ok(pair) => pair,
                Err(msg) => return err_resp(StatusCode::BAD_REQUEST, msg),
            };
            let parent_ws_obj = next_parent_id
                .as_deref()
                .and_then(|pid| state.store.get_workstream_by_id_or_slug(pid).ok().flatten());
            let next_parent_todo_id = match req.parent_todo_id.as_deref() {
                Some(s) if s.trim().is_empty() => None,
                Some(s) => {
                    let tid = s.trim();
                    let Some(ref parent_id) = next_parent_id else {
                        return err_resp(
                            StatusCode::BAD_REQUEST,
                            "parent_todo_id requires a parent workstream",
                        );
                    };
                    let Some(pt) = state.store.get_todo(tid).ok().flatten() else {
                        return err_resp(
                            StatusCode::BAD_REQUEST,
                            format!("parent todo not found: {}", tid),
                        );
                    };
                    if pt.workstream_id.as_deref() != Some(parent_id.as_str()) {
                        return err_resp(
                            StatusCode::BAD_REQUEST,
                            format!(
                                "parent todo '{}' does not belong to parent workstream '{}'",
                                tid, parent_id
                            ),
                        );
                    }
                    Some(tid.to_string())
                }
                None if next_parent_id.is_none() => None,
                None => {
                    let prev_parent = existing.as_ref().and_then(|w| w.parent_workstream_id.as_deref());
                    if prev_parent == next_parent_id.as_deref() {
                        existing.as_ref().and_then(|w| w.parent_todo_id.clone())
                    } else {
                        None
                    }
                }
            };
            kernel_core::models::write_ws_dag_provenance(
                &mut provenance,
                next_parent_id.as_deref(),
                next_parent_todo_id.as_deref(),
                &next_depends_on,
            );
            let existing_linked_assets = existing
                .as_ref()
                .map(|w| w.linked_asset_uris.as_slice())
                .unwrap_or(&[]);
            let next_linked_assets = match resolve_workstream_linked_assets(
                &state.store,
                existing_linked_assets,
                req.linked_assets,
                &req.add_assets,
                &req.remove_assets,
            ) {
                Ok(v) => v,
                Err(msg) => return err_resp(StatusCode::BAD_REQUEST, msg),
            };
            kernel_core::models::write_ws_linked_assets_provenance(
                &mut provenance,
                &next_linked_assets,
            );
            let next_pinned = requested_pinned
                .unwrap_or_else(|| existing.as_ref().is_some_and(|w| w.pinned));
            if next_pinned && next_parent_id.is_some() {
                return err_resp(
                    StatusCode::BAD_REQUEST,
                    "only top-level workstreams can be pinned; unpin first before attaching to a parent master workstream",
                );
            }
            if next_pinned
                && req
                    .status
                    .as_deref()
                    .is_some_and(kernel_core::models::is_closed_workstream_status)
            {
                return err_resp(
                    StatusCode::CONFLICT,
                    format!(
                        "workstream '{}' is pinned as a standing active stream and cannot be marked done; unpin it first",
                        slug
                    ),
                );
            }
            kernel_core::models::write_ws_pinned_provenance(&mut provenance, next_pinned);

            if req.complete_open_todos && req.cancel_open_todos {
                return err_resp(
                    StatusCode::BAD_REQUEST,
                    "cannot pass both complete_open_todos and cancel_open_todos",
                );
            }
            if next_parent_id.is_none() && req.status.as_deref() == Some("planned") {
                return err_resp(
                    StatusCode::BAD_REQUEST,
                    "status 'planned' is only supported on child workstreams (pass --parent <master>); top-level workstreams use 'active' or 'done'",
                );
            }
            let raw_status = req
                .status
                .or_else(|| existing.as_ref().map(|w| w.status.clone()))
                .unwrap_or_else(|| "active".into());
            let auto_reopened_pinned =
                next_pinned && kernel_core::models::is_closed_workstream_status(&raw_status);
            let auto_promoted_planned = next_parent_id.is_none() && raw_status == "planned";
            let status = if auto_reopened_pinned || auto_promoted_planned {
                "active".to_string()
            } else {
                raw_status
            };
            let is_closing = kernel_core::models::is_closed_workstream_status(&status);
            let is_planned = status == "planned";
            let mut repo_refs = existing.as_ref().map(|w| w.repo_refs.clone()).unwrap_or_default();
            if !is_closing && !is_planned {
                if let Some(s) = &sess {
                    let d = if !s.repo_root.is_empty() { &s.repo_root } else { &s.cwd };
                    if !d.is_empty() && !repo_refs.contains(d) {
                        repo_refs.push(d.clone());
                    }
                }
            }
            let canvas = req
                .canvas_layout
                .or_else(|| existing.as_ref().map(|w| w.canvas_layout.clone()))
                .unwrap_or_else(|| json!({}));

            let target_scope = req
                .scope
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "all" && *s != "default")
                .map(|s| s.to_string())
                .or_else(|| existing.as_ref().map(|w| w.scope_id.clone()))
                .or_else(|| parent_ws_obj.as_ref().map(|p| p.scope_id.clone()))
                .unwrap_or_else(|| active_scope.clone());
            let scope_changed = existing
                .as_ref()
                .is_some_and(|w| w.scope_id != target_scope);
            let cascade_status = if req.complete_open_todos {
                Some("done")
            } else if req.cancel_open_todos {
                Some("cancelled")
            } else {
                None
            };

            let now_ts = now_utc_rfc3339();
            let op = OpPayload::WorkstreamUpsert {
                id: ws_id.clone(),
                slug: slug.clone(),
                title,
                status,
                goal,
                current_state,
                cautions,
                decisions,
                blockers,
                open_questions,
                next_steps,
                touched_files,
                provenance,
                repo_refs,
                canvas_layout: canvas,
                timestamp: now_ts.clone(),
            };
            let mut scoped_ops: Vec<(String, OpPayload)> = vec![(target_scope.clone(), op)];
            let mut completed_todos_count = 0usize;
            let mut cancelled_todos_count = 0usize;
            let mut migrated_todos_count = 0usize;
            let mut remaining_open_todos = 0usize;
            if existing.is_some() {
                let linked_todos = state
                    .store
                    .list_all_todos_for_workstream(&ws_id)
                    .unwrap_or_default();
                for t in linked_todos {
                    let is_open = t.status != "done" && t.status != "cancelled";
                    let next_status = if is_open {
                        cascade_status.unwrap_or(t.status.as_str())
                    } else {
                        t.status.as_str()
                    };
                    let status_changed = next_status != t.status;
                    let todo_scope_changed = scope_changed && t.scope_id != target_scope;
                    if status_changed || todo_scope_changed {
                        scoped_ops.push((
                            target_scope.clone(),
                            OpPayload::TodoUpsert {
                                id: t.id,
                                workstream_id: t.workstream_id,
                                title: t.title,
                                description: t.description,
                                status: next_status.to_string(),
                                priority: t.priority,
                                blocker_reason: t.blocker_reason,
                                due_at: t.due_at,
                                tags: t.tags,
                                source: t.source,
                                attachments: t.attachments,
                                timestamp: now_ts.clone(),
                            },
                        ));
                        if status_changed {
                            if next_status == "done" {
                                completed_todos_count += 1;
                            } else {
                                cancelled_todos_count += 1;
                            }
                        }
                        if todo_scope_changed {
                            migrated_todos_count += 1;
                        }
                    } else if is_open {
                        remaining_open_todos += 1;
                    }
                }
            }
            let mut synced_parent_todo: Option<String> = None;
            if let Some(pt) = is_closing
                .then(|| next_parent_todo_id.as_deref())
                .flatten()
                .and_then(|pt_id| state.store.get_todo(pt_id).ok().flatten())
                .filter(|pt| {
                    pt.status != "done"
                        && pt.status != "cancelled"
                        && next_parent_id.is_some()
                        && pt.workstream_id == next_parent_id
                })
            {
                scoped_ops.push((
                    pt.scope_id.clone(),
                    OpPayload::TodoUpsert {
                        id: pt.id.clone(),
                        workstream_id: pt.workstream_id,
                        title: pt.title,
                        description: pt.description,
                        status: "done".into(),
                        priority: pt.priority,
                        blocker_reason: pt.blocker_reason,
                        due_at: pt.due_at,
                        tags: pt.tags,
                        source: pt.source,
                        attachments: pt.attachments,
                        timestamp: now_ts.clone(),
                    },
                ));
                synced_parent_todo = Some(pt.id);
            }
            let rev_check = expected_rev.map(|expected_revision| RevisionCheck {
                target: RevisionTarget::Workstream(slug.clone()),
                expected_revision,
            });
            if let Err(e) = state.store.commit_scoped_ops_checked(
                actor_from_headers(&headers, "api"),
                scoped_ops,
                rev_check.as_ref(),
            ) {
                if let Some(resp) = revision_conflict_resp(
                    &e,
                    json!(state.store.get_workstream_by_id_or_slug(&slug).ok().flatten()),
                ) {
                    return resp;
                }
                return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
            }
            if is_closing {
                let _ = state.store.unbind_sessions_from_workstream(&ws_id);
            } else if !is_planned {
                let dir = effective_cwd.as_deref().or_else(|| {
                    sess.as_ref().map(|s| {
                        if !s.repo_root.is_empty() {
                            s.repo_root.as_str()
                        } else {
                            s.cwd.as_str()
                        }
                    })
                });
                let parent_for_binding_guard = next_parent_id
                    .as_deref()
                    .or_else(|| existing.as_ref().and_then(|w| w.parent_workstream_id.as_deref()));
                let preserve_parent_binding = parent_for_binding_guard.is_some_and(|pid| {
                    sess.as_ref()
                        .and_then(|s| s.bound_workstream_id.as_deref())
                        == Some(pid)
                        || dir
                            .and_then(|d| state.store.get_cwd_hint_workstream(d).ok().flatten())
                            .is_some_and(|w| w.id == pid)
                });
                if !preserve_parent_binding {
                    let _ = state.store.bind_session_workstream(&sid, &ws_id, dir);
                }
            }
            mark_persisted_from_headers(&state, &headers);

            let ws = state.store.get_workstream_by_id_or_slug(&ws_id).ok().flatten();
            let rev = ws.as_ref().map(|w| w.revision.clone());
            state.emit("workstream_updated", &ws_id, Some(ws_id.clone()), rev);
            if let Some(ref pid) = next_parent_id {
                state.emit("workstream_updated", pid, Some(pid.clone()), None);
            }
            if completed_todos_count + cancelled_todos_count + migrated_todos_count > 0
                || synced_parent_todo.is_some()
            {
                state.emit("todo_updated", &ws_id, Some(ws_id.clone()), None);
            }
            let unblocked_workstreams = if is_closing {
                crate::workstream_dag::find_newly_unblocked_dependents(&state.store, &ws_id)
            } else {
                Vec::new()
            };
            let parent_all_children_done = is_closing
                && next_parent_id
                    .as_deref()
                    .is_some_and(|pid| crate::workstream_dag::check_parent_all_children_done(&state.store, pid));
            let mut warnings: Vec<String> = Vec::new();
            if auto_promoted_planned {
                warnings.push("Top-level workstreams use 'active' or 'done'; automatically promoted status from 'planned' to 'active'.".to_string());
            }
            if structured_only {
                warnings.push("Updated decisions/next_steps without refreshing current_state; if stage or architecture milestones changed, update current_state so the Workstream Overview stays accurate.".to_string());
            }
            if pre_cap_count > kernel_core::models::MAX_WORKSTREAM_CAUTIONS {
                warnings.push(format!(
                    "Workstream cautions capped at {} most recent items; run `{}` or `--remove-caution` to prune obsolete pitfalls.",
                    kernel_core::models::MAX_WORKSTREAM_CAUTIONS,
                    kernel_core::branding::DREAM_COMMAND
                ));
            }
            if is_closing && remaining_open_todos > 0 {
                warnings.push(format!(
                    "Workstream closed with {} open todo(s) remaining; pass --complete-open-todos or --cancel-open-todos to cascade them.",
                    remaining_open_todos
                ));
            }
            if is_closing {
                let (active_children, planned_children) =
                    crate::workstream_dag::count_unfinished_children(&state.store, &ws_id);
                if active_children + planned_children > 0 {
                    warnings.push(format!(
                        "Workstream closed with {} active and {} planned child workstream(s) remaining; child workstreams were NOT force-closed.",
                        active_children, planned_children
                    ));
                }
            }
            let next_hint: Option<String> = if !unblocked_workstreams.is_empty() {
                Some(format!(
                    "Newly unblocked child workstream(s): {} — activate via `chaosfold ws update <slug> --status active` or inspect full DAG via `chaosfold ws dag`.",
                    unblocked_workstreams.join(", ")
                ))
            } else if parent_all_children_done {
                Some(
                    "All child workstreams under the parent Master are now closed — review and close the Master workstream when ready.".to_string(),
                )
            } else {
                None
            };
            Json(json!({
                "workstream": ws,
                "session_id": sid,
                "completed_todos_count": completed_todos_count,
                "cancelled_todos_count": cancelled_todos_count,
                "migrated_todos_count": migrated_todos_count,
                "synced_parent_todo": synced_parent_todo,
                "unblocked_workstreams": unblocked_workstreams,
                "parent_all_children_done": parent_all_children_done,
                "next_hint": next_hint,
                "warnings": warnings
            }))
            .into_response()
        }
        "add_ref" | "compact" => {
            let target_key = req
                .slug
                .clone()
                .or_else(|| sess.as_ref().and_then(|s| s.bound_workstream_id.clone()));
            let Some(key) = target_key else {
                return err_resp(StatusCode::BAD_REQUEST, "slug or bound workstream required");
            };
            let _ws_write_guard = state.ws_write_lock.lock().await;
            let Some(ws) = state.store.get_workstream_by_id_or_slug(&key).ok().flatten() else {
                return err_resp(StatusCode::NOT_FOUND, format!("workstream not found: {}", key));
            };
            let now = now_utc_rfc3339();
            let mut ops = Vec::new();
            let mut ref_warnings: Vec<String> = Vec::new();
            if let Err(r) = guard_opt_mut(&state, &mut req.ref_name)
                .and_then(|_| guard_opt_mut(&state, &mut req.ref_description))
                .and_then(|_| guard_opt_mut(&state, &mut req.ref_content))
                .and_then(|_| guard_opt_mut(&state, &mut req.current_state))
                .and_then(|_| guard_opt_mut(&state, &mut req.goal))
                .and_then(|_| guard_opt_vec_mut(&state, &mut req.cautions))
                .and_then(|_| guard_opt_vec_mut(&state, &mut req.decisions))
                .and_then(|_| guard_opt_vec_mut(&state, &mut req.blockers))
                .and_then(|_| guard_opt_vec_mut(&state, &mut req.open_questions))
                .and_then(|_| guard_opt_vec_mut(&state, &mut req.next_steps))
            {
                return r;
            }
            if req.action == "compact" {
                let archive_name = req.ref_name.unwrap_or_else(|| format!("compacted-{}.md", &now[..10]));
                if let Err(r) = validate_safe_path_segment("ref name", &archive_name) {
                    return r;
                }
                let new_summary = req.current_state.unwrap_or_else(|| {
                    ws.current_state.chars().take(1500).collect()
                });
                let goal = req.goal.unwrap_or(ws.goal);
                let cautions = req.cautions.unwrap_or(ws.cautions);
                let decisions = req.decisions.unwrap_or(ws.decisions);
                let blockers = req.blockers.unwrap_or(ws.blockers);
                let open_questions = req.open_questions.unwrap_or(ws.open_questions);
                let next_steps = req.next_steps.unwrap_or(ws.next_steps);
                ops.push(OpPayload::WorkstreamAddRef {
                    ref_id: format!("ref_{}", new_ulid()),
                    workstream_id: ws.id.clone(),
                    name: archive_name,
                    description: "Archived pre-compaction context detail".into(),
                    kind: "compacted_snapshot".into(),
                    content_md: ws.current_state.clone(),
                    metadata: json!({}),
                    timestamp: now.clone(),
                });
                ops.push(OpPayload::WorkstreamUpsert {
                    id: ws.id.clone(),
                    slug: ws.slug.clone(),
                    title: ws.title.clone(),
                    status: ws.status.clone(),
                    goal,
                    current_state: new_summary,
                    cautions,
                    decisions,
                    blockers,
                    open_questions,
                    next_steps,
                    touched_files: req.touched_files.unwrap_or(ws.touched_files),
                    provenance: ws.provenance,
                    repo_refs: ws.repo_refs,
                    canvas_layout: ws.canvas_layout,
                    timestamp: now,
                });
            } else {
                let name = req.ref_name.unwrap_or_else(|| format!("ref-{}.md", new_ulid()));
                if let Err(r) = validate_safe_path_segment("ref name", &name) {
                    return r;
                }
                let ref_desc = req.ref_description.unwrap_or_default();
                let content = req.ref_content.unwrap_or_default();
                let num_table_rows = count_numeric_markdown_table_rows(&content);
                if num_table_rows >= 8
                    && crate::data_handlers::list_workstream_structured_artifacts(&state.store, &ws)
                        .is_empty()
                {
                    ref_warnings.push(format!(
                        "Reference '{}' contains a {}-row numeric Markdown table while workstream '{}' has 0 structured artifacts. Consider also saving the underlying rows via `chaosfold data put @ws/<name>` so future turns can SQL-query and diff versions.",
                        name, num_table_rows, ws.slug
                    ));
                }
                ops.push(OpPayload::WorkstreamAddRef {
                    ref_id: format!("ref_{}", new_ulid()),
                    workstream_id: ws.id.clone(),
                    name,
                    description: ref_desc,
                    kind: "reference".into(),
                    content_md: content,
                    metadata: json!({}),
                    timestamp: now,
                });
            }
            if let Err(e) = state.store.commit_ops(actor_from_headers(&headers, "api"), None, ops) {
                return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
            }
            mark_persisted_from_headers(&state, &headers);
            let updated = state.store.get_workstream_by_id_or_slug(&ws.id).ok().flatten();
            let (refs, refs_total) = state
                .store
                .search_workstream_refs(&ws.id, None, 25, 0)
                .unwrap_or_default();
            state.emit("workstream_updated", &ws.id, Some(ws.id.clone()), updated.as_ref().map(|w| w.revision.clone()));
            let mut resp_json = json!({ "workstream": updated, "refs": refs, "refs_total": refs_total });
            if !ref_warnings.is_empty() {
                resp_json["warnings"] = json!(ref_warnings);
            }
            Json(resp_json).into_response()
        }
        other => err_resp(StatusCode::BAD_REQUEST, format!("unknown workstream action: {}", other)),
    }
}

// ---- Todos ----

pub async fn list_todos(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let ws = q.get("workstream_id").map(|s| s.as_str());
    let status = q.get("status").map(|s| s.as_str());
    let limit = q.get("limit").and_then(|s| s.parse().ok()).unwrap_or(100);
    let (_, scope_filter) =
        resolve_read_scope(&state, &headers, q.get("scope").map(|s| s.as_str()), true);
    match state.store.list_todos(ws, status, limit, &scope_filter) {
        Ok(todos) => Json(json!({ "todos": todos })).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct TodoManageBody {
    pub action: String, // list | create | update
    pub id: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub status: Option<String>,
    pub priority: Option<i32>,
    pub workstream_id: Option<String>,
    #[serde(default)]
    pub clear_workstream: bool,
    pub source: Option<String>,
    pub blocker_reason: Option<String>,
    pub due_at: Option<String>,
    pub tags: Option<Vec<String>>,
    pub attachments: Option<Vec<TodoAttachment>>,
    pub scope: Option<String>,
    pub expected_revision: Option<String>,
}

pub async fn todo_manage(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Json(mut req): Json<TodoManageBody>,
) -> Response {
    let (active_scope, scope_filter) =
        resolve_read_scope(&state, &headers, req.scope.as_deref(), false);
    let cwd = cwd_from_headers(&headers);
    let (sid, explicit_sid) =
        resolve_effective_session_id(&state, &headers, cwd.as_deref(), &active_scope);
    let sess_ws = state
        .store
        .get_session(&sid)
        .ok()
        .flatten()
        .and_then(|s| s.bound_workstream_id)
        .and_then(|id| state.store.get_workstream_by_id_or_slug(&id).ok().flatten())
        .filter(|w| explicit_sid || workstream_matches_cwd(w, cwd.as_deref()))
        .map(|w| w.id);

    match req.action.as_str() {
        "list" => {
            let resolved_ws = req.workstream_id.as_deref().map(|raw| {
                state
                    .store
                    .get_workstream_by_id_or_slug(raw)
                    .ok()
                    .flatten()
                    .map(|w| w.id)
                    .unwrap_or_else(|| raw.to_string())
            });
            let list = state
                .store
                .list_todos(resolved_ws.as_deref(), req.status.as_deref(), 100, &scope_filter)
                .unwrap_or_default();
            Json(json!({ "todos": list })).into_response()
        }
        "get" => {
            let Some(id) = req.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
                return err_resp(StatusCode::BAD_REQUEST, "id is required for get");
            };
            let Some(todo) = state.store.get_todo(id).ok().flatten() else {
                return err_resp(StatusCode::NOT_FOUND, format!("todo not found: {}", id));
            };
            let workstream_slug = todo
                .workstream_id
                .as_deref()
                .and_then(|wid| state.store.get_workstream_by_id_or_slug(wid).ok().flatten())
                .map(|w| w.slug);
            Json(json!({ "todo": todo, "workstream_slug": workstream_slug })).into_response()
        }
        "create" | "update" => {
            if let Err(r) = guard_opt_mut(&state, &mut req.title)
                .and_then(|_| guard_opt_mut(&state, &mut req.description))
                .and_then(|_| guard_opt_mut(&state, &mut req.blocker_reason))
                .and_then(|_| guard_opt_vec_mut(&state, &mut req.tags))
            {
                return r;
            }
            // Serialize Todo writes with Workstream cascade/reopen writes so concurrent
            // workstream close + todo edit (or todo auto-reopen + canvas save) never lose updates.
            let _ws_write_guard = state.ws_write_lock.lock().await;
            let existing = req.id.as_deref().and_then(|id| state.store.get_todo(id).ok().flatten());
            let expected_rev = if_match_from_headers(&headers).or(req.expected_revision.clone());
            let explicit_ws = match resolve_optional_workstream_id(&state, req.workstream_id.as_deref()) {
                Ok(v) => v,
                Err(r) => return r,
            };
            let id = existing.as_ref().map(|t| t.id.clone()).unwrap_or_else(|| format!("tod_{}", new_ulid()));
            let title = match req.title.or_else(|| existing.as_ref().map(|t| t.title.clone())) {
                Some(t) if !t.trim().is_empty() => t,
                _ => return err_resp(StatusCode::BAD_REQUEST, "title is required"),
            };
            let ws_id = if req.clear_workstream {
                None
            } else {
                explicit_ws
                    .or_else(|| existing.as_ref().and_then(|t| t.workstream_id.clone()))
                    .or(sess_ws)
            };
            let linked_ws = ws_id
                .as_deref()
                .and_then(|wid| state.store.get_workstream_by_id_or_slug(wid).ok().flatten());
            let attachments = match req.attachments {
                Some(list) => list,
                None => match existing.as_ref() {
                    Some(t) => t.attachments.clone(),
                    None => Vec::new(),
                },
            };
            let final_status = req
                .status
                .or_else(|| existing.as_ref().map(|t| t.status.clone()))
                .unwrap_or_else(|| "inbox".into());
            let now_ts = now_utc_rfc3339();
            let op = OpPayload::TodoUpsert {
                id: id.clone(),
                workstream_id: ws_id.clone(),
                title,
                description: req.description.or_else(|| existing.as_ref().map(|t| t.description.clone())).unwrap_or_default(),
                status: final_status.clone(),
                priority: req.priority.or_else(|| existing.as_ref().map(|t| t.priority)).unwrap_or(2),
                due_at: req.due_at.or_else(|| existing.as_ref().and_then(|t| t.due_at.clone())),
                source: req.source.or_else(|| existing.as_ref().map(|t| t.source.clone())).unwrap_or_else(|| "agent_extracted".into()),
                blocker_reason: req.blocker_reason.or_else(|| existing.as_ref().map(|t| t.blocker_reason.clone())).unwrap_or_default(),
                tags: req.tags.or_else(|| existing.as_ref().map(|t| t.tags.clone())).unwrap_or_default(),
                attachments,
                timestamp: now_ts.clone(),
            };
            let target_scope = req
                .scope
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "all" && *s != "default")
                .map(|s| s.to_string())
                .or_else(|| linked_ws.as_ref().map(|w| w.scope_id.clone()))
                .or_else(|| existing.as_ref().map(|w| w.scope_id.clone()))
                .unwrap_or_else(|| active_scope.clone());
            let is_live_todo = final_status != "done" && final_status != "cancelled";
            let mut scoped_ops: Vec<(String, OpPayload)> =
                vec![(target_scope, op)];
            let mut reopened_ws_id: Option<String> = None;
            if is_live_todo {
                if let Some(ws) = linked_ws.as_ref() {
                    if ws.status == "done" || ws.status == "completed" || ws.status == "archived" {
                        scoped_ops.push((
                            ws.scope_id.clone(),
                            OpPayload::WorkstreamUpsert {
                                id: ws.id.clone(),
                                slug: ws.slug.clone(),
                                title: ws.title.clone(),
                                status: "active".into(),
                                goal: ws.goal.clone(),
                                current_state: ws.current_state.clone(),
                                cautions: ws.cautions.clone(),
                                decisions: ws.decisions.clone(),
                                blockers: ws.blockers.clone(),
                                open_questions: ws.open_questions.clone(),
                                next_steps: ws.next_steps.clone(),
                                touched_files: ws.touched_files.clone(),
                                provenance: ws.provenance.clone(),
                                repo_refs: ws.repo_refs.clone(),
                                canvas_layout: ws.canvas_layout.clone(),
                                timestamp: now_ts,
                            },
                        ));
                        reopened_ws_id = Some(ws.id.clone());
                    }
                }
            }
            let rev_check = expected_rev.map(|expected_revision| RevisionCheck {
                target: RevisionTarget::Todo(id.clone()),
                expected_revision,
            });
            if let Err(e) = state.store.commit_scoped_ops_checked(
                actor_from_headers(&headers, "api"),
                scoped_ops,
                rev_check.as_ref(),
            ) {
                if let Some(resp) =
                    revision_conflict_resp(&e, json!(state.store.get_todo(&id).ok().flatten()))
                {
                    return resp;
                }
                return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
            }
            mark_persisted_from_headers(&state, &headers);
            let updated = state.store.get_todo(&id).ok().flatten();
            state.emit("todo_updated", &id, ws_id, updated.as_ref().map(|t| t.revision.clone()));
            if let Some(ref rw_id) = reopened_ws_id {
                state.emit("workstream_updated", rw_id, Some(rw_id.clone()), None);
            }
            Json(json!({ "todo": updated, "reopened_workstream": reopened_ws_id.is_some() })).into_response()
        }
        "delete" => {
            let Some(id) = req.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
                return err_resp(StatusCode::BAD_REQUEST, "id is required for delete");
            };
            let _ws_write_guard = state.ws_write_lock.lock().await;
            let Some(cur) = state.store.get_todo(id).ok().flatten() else {
                return err_resp(StatusCode::NOT_FOUND, format!("todo not found: {}", id));
            };
            let expected_rev = if_match_from_headers(&headers).or(req.expected_revision.clone());
            let rev_check = expected_rev.map(|expected_revision| RevisionCheck {
                target: RevisionTarget::Todo(cur.id.clone()),
                expected_revision,
            });
            let op = OpPayload::TodoDelete {
                id: cur.id.clone(),
                timestamp: now_utc_rfc3339(),
            };
            if let Err(e) = state.store.commit_ops_checked(
                actor_from_headers(&headers, "api"),
                Some(&cur.scope_id),
                vec![op],
                rev_check.as_ref(),
            ) {
                if let Some(resp) = revision_conflict_resp(
                    &e,
                    json!(state.store.get_todo(&cur.id).ok().flatten()),
                ) {
                    return resp;
                }
                return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
            }
            mark_persisted_from_headers(&state, &headers);
            state.emit("todo_deleted", &cur.id, cur.workstream_id, None);
            Json(json!({ "ok": true, "deleted": cur.id })).into_response()
        }
        other => err_resp(StatusCode::BAD_REQUEST, format!("unknown todo action: {}", other)),
    }
}

pub const MAX_TODO_IMAGE_BYTES: usize = 10 * 1024 * 1024;

#[derive(Deserialize)]
pub struct UploadTodoImageBody {
    #[serde(default)]
    pub filename: String,
    pub data_base64: String,
}

pub async fn upload_todo_image(
    SpaceState(state): SpaceState,
    Json(req): Json<UploadTodoImageBody>,
) -> Response {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;

    let raw_b64 = match req.data_base64.trim().split_once(";base64,") {
        Some((_, payload)) => payload,
        None => req.data_base64.trim(),
    };
    let Ok(bytes) = STANDARD.decode(raw_b64) else {
        return err_resp(StatusCode::BAD_REQUEST, "invalid base64 image payload");
    };
    if bytes.is_empty() {
        return err_resp(StatusCode::BAD_REQUEST, "image payload cannot be empty");
    }
    if bytes.len() > MAX_TODO_IMAGE_BYTES {
        return err_resp(StatusCode::PAYLOAD_TOO_LARGE, "image exceeds 10 MiB limit");
    }
    let Some((mime_type, ext)) = detect_image_mime(&bytes) else {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "unsupported image format; expected PNG, JPEG, WebP, or GIF",
        );
    };
    let (blob_file, full_path) = match state.store.write_todo_image_blob(&bytes, ext) {
        Ok(pair) => pair,
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    crate::data_plane::push_todo_image_if_configured(&state.store, &blob_file, &bytes).await;
    let clean_name = req.filename.trim();
    let filename = if clean_name.is_empty() {
        format!("image.{}", ext)
    } else {
        clean_name.to_string()
    };
    let attachment = TodoAttachment {
        blob_file,
        filename,
        mime_type: mime_type.to_string(),
        byte_size: bytes.len() as i64,
        local_path: full_path.to_string_lossy().to_string(),
    };
    Json(json!({ "attachment": attachment })).into_response()
}

pub async fn get_todo_image(
    SpaceState(state): SpaceState,
    Path(blob_file): Path<String>,
) -> Response {
    let Some((path, mime)) = state.store.todo_image_blob_path(&blob_file) else {
        return err_resp(StatusCode::BAD_REQUEST, "invalid image blob filename");
    };
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(_) => match crate::data_plane::hydrate_todo_image_on_demand(&state.store, &blob_file).await {
            Some(b) => b,
            None => return err_resp(StatusCode::NOT_FOUND, "todo image blob not found"),
        },
    };
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, mime),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CACHE_CONTROL, "private, max-age=31536000, immutable"),
        ],
        bytes,
    )
        .into_response()
}

// ---- Timeline ----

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
    #[serde(default)]
    pub no_workstream: bool,
}

fn default_milestone() -> String {
    "milestone".into()
}

pub async fn create_timeline(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Json(mut req): Json<TimelineCreateBody>,
) -> Response {
    if let Err(r) = guard_fields_mut(&state, &mut [&mut req.summary, &mut req.details]) {
        return r;
    }
    let explicit_ws = match resolve_optional_workstream_id(&state, req.workstream_id.as_deref()) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let explicit_scope = req
        .scope_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let cwd = cwd_from_headers(&headers);
    let active_scope = resolve_active_scope(&state, &headers);
    let (sid, explicit_sid) =
        resolve_effective_session_id(&state, &headers, cwd.as_deref(), &active_scope);
    let ws_id = if req.no_workstream {
        None
    } else if explicit_ws.is_some() {
        explicit_ws
    } else if explicit_scope == Some(DEFAULT_SCOPE_ID) {
        None
    } else {
        state
            .store
            .get_session(&sid)
            .ok()
            .flatten()
            .and_then(|s| s.bound_workstream_id)
            .and_then(|id| state.store.get_workstream_by_id_or_slug(&id).ok().flatten())
            .filter(|w| explicit_sid || workstream_matches_cwd(w, cwd.as_deref()))
            .map(|w| w.id)
    };
    let id = format!("tml_{}", new_ulid());
    let op = OpPayload::TimelineAppend {
        id: id.clone(),
        timestamp: now_utc_rfc3339(),
        workstream_id: ws_id.clone(),
        todo_id: req.todo_id,
        kind: req.kind,
        summary: req.summary,
        details: req.details,
        files: req.files,
        commit_sha: req.commit_sha,
        metadata: json!({}),
    };
    let target_scope = explicit_scope
        .map(ToString::to_string)
        .unwrap_or(active_scope);
    match state
        .store
        .commit_ops(actor_from_headers(&headers, "api"), Some(&target_scope), vec![op])
    {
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

// ---- Assets (Zero-Copy Local + Object-Storage Index, Smart Virtual Tree & Candidates) ----

#[derive(Deserialize, Clone)]
pub struct AssetClassifyItem {
    pub asset_id: String,
    pub virtual_path: String,
}

#[derive(Deserialize, Clone)]
pub struct RenameFolderSpec {
    pub from: String,
    pub to: String,
}

#[derive(Deserialize)]
pub struct AssetManageBody {
    #[serde(default = "default_asset_register")]
    pub action: String, // register | describe | discover | access | refresh | tree | classify | candidates | dismiss_candidate | list_objects
    pub source_url: Option<String>,
    pub uri: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub kind: Option<String>,
    pub granularity: Option<String>,
    pub when_to_use: Option<String>,
    pub not_for: Option<String>,
    pub aliases: Option<Vec<String>>,
    pub entities: Option<Vec<String>>,
    pub access_recipe: Option<String>,
    pub coverage: Option<String>,
    pub virtual_path: Option<String>,
    pub derived_from: Option<Vec<String>>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub link_memory_ids: Vec<String>,
    pub query: Option<String>,
    pub asset_id: Option<String>,
    #[serde(default)]
    pub items: Vec<AssetClassifyItem>,
    pub rename_folder: Option<RenameFolderSpec>,
    pub subpath: Option<String>,
    pub prefix: Option<String>,
    pub limit: Option<usize>,
    pub path: Option<String>,
    pub status: Option<String>,
    pub object_count: Option<i64>,
    pub byte_size: Option<i64>,
    pub schema: Option<Value>,
    pub allow_unverified: Option<bool>,
    pub materialize: Option<bool>,
    pub inline_bundle: Option<bool>,
    #[serde(default)]
    pub exclude_skills: bool,
    #[serde(default)]
    pub include_inactive: bool,
    pub reason: Option<String>,
    pub replaced_by: Option<String>,
    #[serde(alias = "scope")]
    pub scope_id: Option<String>,
}

fn is_active_asset_target(store: &kernel_store::store::Store, dst: &str) -> bool {
    store
        .get_asset(dst)
        .ok()
        .flatten()
        .is_none_or(|a| !kernel_core::models::is_asset_inactive(&a.verification_status))
}

pub(crate) fn inactive_asset_error_message(
    asset: &kernel_core::models::AssetRecord,
) -> Option<String> {
    match asset.verification_status.as_str() {
        "deprecated" => {
            let reason = asset
                .provenance
                .get("deprecation_reason")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty());
            let replaced_by = asset
                .provenance
                .get("replaced_by")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty());
            let mut msg = format!(
                "'{}' ({}) is deprecated and cannot be materialized",
                asset.title, asset.uri
            );
            if let Some(r) = reason {
                msg.push_str(&format!(": {}", r));
            }
            if let Some(rep) = replaced_by {
                msg.push_str(&format!(". Use '{}' instead.", rep));
            } else {
                msg.push_str(". Run `chaosfold skill enable` / `chaosfold asset enable` only if restoring it.");
            }
            Some(msg)
        }
        "disabled" => {
            let reason = asset
                .provenance
                .get("disabled_reason")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty());
            let mut msg = format!("'{}' ({}) is disabled", asset.title, asset.uri);
            if let Some(r) = reason {
                msg.push_str(&format!(": {}", r));
            }
            msg.push_str(". Run `chaosfold skill enable` / `chaosfold asset enable` to re-enable it.");
            Some(msg)
        }
        _ => None,
    }
}

pub(crate) fn apply_asset_lifecycle_transition(
    state: &AppState,
    headers: &HeaderMap,
    asset: kernel_core::models::AssetRecord,
    next_status: &str,
    reason: Option<&str>,
    replaced_by: Option<&str>,
) -> Result<(kernel_core::models::AssetRecord, bool), Response> {
    let mut clean_reason = reason
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let mut clean_replaced = replaced_by
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    guard_opt_mut(state, &mut clean_reason)?;
    guard_opt_mut(state, &mut clean_replaced)?;
    let clean_reason = clean_reason.as_deref();
    let clean_replaced = clean_replaced.as_deref();

    let now = now_utc_rfc3339();
    let mut prov_map = asset.provenance.as_object().cloned().unwrap_or_default();
    let mut next_desc = asset.descriptor.clone();
    match next_status {
        "disabled" => {
            prov_map.remove("deprecated_at");
            prov_map.remove("deprecation_reason");
            prov_map.remove("replaced_by");
            prov_map.insert("disabled_at".into(), json!(now));
            if let Some(r) = clean_reason {
                prov_map.insert("disabled_reason".into(), json!(r));
            } else {
                prov_map.remove("disabled_reason");
            }
        }
        "deprecated" => {
            prov_map.remove("disabled_at");
            prov_map.remove("disabled_reason");
            prov_map.insert("deprecated_at".into(), json!(now));
            if let Some(r) = clean_reason {
                prov_map.insert("deprecation_reason".into(), json!(r));
                if next_desc.not_for.trim().is_empty() {
                    next_desc.not_for = format!("Deprecated: {}", r);
                }
            } else {
                prov_map.remove("deprecation_reason");
            }
            if let Some(rep) = clean_replaced {
                prov_map.insert("replaced_by".into(), json!(rep));
            } else {
                prov_map.remove("replaced_by");
            }
        }
        _ => {
            prov_map.remove("disabled_at");
            prov_map.remove("disabled_reason");
            prov_map.remove("deprecated_at");
            prov_map.remove("deprecation_reason");
            prov_map.remove("replaced_by");
            if next_desc.not_for.starts_with("Deprecated: ") {
                next_desc.not_for.clear();
            }
        }
    }

    let mut cache_purged = false;
    if kernel_core::models::is_asset_inactive(next_status) {
        let mat_dir =
            resolve_materialized_skill_dir(&state.store.cache_dir(), &asset.uri, &asset.id);
        if mat_dir.exists() {
            let _ = std::fs::remove_dir_all(&mat_dir);
            cache_purged = true;
        }
    }

    let op = OpPayload::AssetUpsert {
        id: asset.id.clone(),
        uri: asset.uri.clone(),
        title: asset.title,
        description: asset.description.clone(),
        kind: asset.kind.clone(),
        storage_mode: asset.storage_mode,
        source_url: asset.source_url,
        mount_name: asset.mount_name,
        remote_prefix: asset.remote_prefix,
        local_blob_sha256: asset.local_blob_sha256,
        mime_type: asset.mime_type,
        byte_size: asset.byte_size,
        object_count: asset.object_count,
        etag: asset.etag,
        schema: asset.schema,
        descriptor: next_desc.normalized(&asset.kind, asset.object_count, &asset.description),
        current_version: asset.current_version,
        tags: asset.tags,
        derived_from: asset.derived_from,
        provenance: Value::Object(prov_map),
        verification_status: next_status.to_string(),
        timestamp: now,
    };
    state
        .store
        .commit_ops(
            actor_from_headers(headers, "api"),
            Some(&asset.scope_id),
            vec![op],
        )
        .expect("commit asset lifecycle ops");
    mark_persisted_from_headers(state, headers);
    state.emit("asset_updated", &asset.id, None, None);
    let updated = state
        .store
        .get_asset(&asset.id)
        .ok()
        .flatten()
        .expect("reloaded asset after lifecycle update");
    Ok((updated, cache_purged))
}

fn asset_link_edge_kind(kind: &str, uri: &str) -> EdgeKind {
    if kind == "skill" || uri.starts_with("skill://") {
        EdgeKind::RoutesSkill
    } else {
        EdgeKind::GovernsAsset
    }
}

fn default_asset_register() -> String {
    "register".into()
}

fn existing_virtual_folders(state: &AppState) -> Vec<String> {
    let assets = state
        .store
        .list_assets(None, None, 500, &ScopeFilter::All)
        .unwrap_or_default();
    let (_, folders, _) = build_virtual_tree(&assets);
    folders
}

fn build_asset_tree_payload(
    state: &AppState,
    query: Option<&str>,
    kind: Option<&str>,
    exclude_skills: bool,
    include_inactive: bool,
    scope_filter: &ScopeFilter,
) -> Value {
    let mut assets = state
        .store
        .list_assets_filtered(query, kind, 500, scope_filter, include_inactive)
        .unwrap_or_default();
    if exclude_skills && kind.is_none() {
        assets.retain(|a| a.kind != "skill");
    }
    let (root, folders, unclassified_count) = build_virtual_tree(&assets);
    let graph = state.store.graph();
    let live_cfg = state.store.live_config();
    let live_creds = state.store.live_credentials();
    let mut linked_by_uri: HashMap<String, Vec<String>> = HashMap::new();
    let mut health_by_id: HashMap<String, Value> = HashMap::new();
    for a in &assets {
        if let Some(mems) = graph.by_asset_uri.get(&a.uri.to_lowercase()) {
            linked_by_uri.insert(a.uri.clone(), mems.clone());
        }
        let health =
            crate::asset_store::inspect_unified_asset_health(&state.store, &live_cfg, &live_creds, a);
        health_by_id.insert(a.id.clone(), json!(health));
    }
    let pending_candidates_count = state
        .store
        .list_asset_candidates(Some("pending"), 200)
        .map(|v| v.len())
        .unwrap_or(0);
    json!({
        "root": root,
        "folders": folders,
        "total_assets": assets.len(),
        "unclassified_count": unclassified_count,
        "pending_candidates_count": pending_candidates_count,
        "linked_memories_by_uri": linked_by_uri,
        "health_by_id": health_by_id,
    })
}

fn classify_assets_inner(
    state: &AppState,
    headers: &HeaderMap,
    items: Vec<AssetClassifyItem>,
    rename_folder: Option<RenameFolderSpec>,
) -> Response {
    if items.is_empty() && rename_folder.is_none() {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "classify requires 'items' (or asset_id + virtual_path) or 'rename_folder'",
        );
    }

    let mut updates: Vec<(kernel_core::models::AssetRecord, String)> = Vec::new();
    if let Some(rf) = rename_folder {
        let from = normalize_virtual_path(&rf.from);
        let to = normalize_virtual_path(&rf.to);
        if from.is_empty() || to.is_empty() {
            return err_resp(
                StatusCode::BAD_REQUEST,
                "rename_folder requires non-empty 'from' and 'to' paths",
            );
        }
        let to = match guard_text(state, &to) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let all_assets = state
            .store
            .list_assets_filtered(None, None, 500, &ScopeFilter::All, true)
            .unwrap_or_default();
        let prefix = format!("{}/", from);
        for a in all_assets {
            let eff = effective_virtual_path(&a);
            if eff == from {
                updates.push((a, to.clone()));
            } else if let Some(rest) = eff.strip_prefix(&prefix) {
                updates.push((a, format!("{}/{}", to, rest)));
            }
        }
    }

    for item in items {
        let Some(asset) = state.store.get_asset(&item.asset_id).ok().flatten() else {
            return err_resp(
                StatusCode::NOT_FOUND,
                format!("asset not found: {}", item.asset_id),
            );
        };
        let norm_vp = normalize_virtual_path(&item.virtual_path);
        let norm_vp = match guard_text(state, &norm_vp) {
            Ok(v) => v,
            Err(r) => return r,
        };
        updates.push((asset, norm_vp));
    }

    let now = now_utc_rfc3339();
    let actor = actor_from_headers(headers, "api");
    let mut updated_ids = Vec::with_capacity(updates.len());
    for (asset, new_vp) in updates {
        let mut next_desc = asset.descriptor.clone();
        next_desc.virtual_path = new_vp;
        let next_desc = next_desc.normalized(&asset.kind, asset.object_count, &asset.description);
        let op = OpPayload::AssetUpsert {
            id: asset.id.clone(),
            uri: asset.uri,
            title: asset.title,
            description: asset.description,
            kind: asset.kind,
            storage_mode: asset.storage_mode,
            source_url: asset.source_url,
            mount_name: asset.mount_name,
            remote_prefix: asset.remote_prefix,
            local_blob_sha256: asset.local_blob_sha256,
            mime_type: asset.mime_type,
            byte_size: asset.byte_size,
            object_count: asset.object_count,
            etag: asset.etag,
            schema: asset.schema,
            descriptor: next_desc,
            current_version: asset.current_version,
            tags: asset.tags,
            derived_from: asset.derived_from,
            provenance: asset.provenance,
            verification_status: asset.verification_status,
            timestamp: now.clone(),
        };
        if let Err(e) = state
            .store
            .commit_ops(actor.clone(), Some(&asset.scope_id), vec![op])
        {
            return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
        }
        state.emit("asset_updated", &asset.id, None, None);
        updated_ids.push(asset.id);
    }

    Json(json!({
        "status": "ok",
        "updated_count": updated_ids.len(),
        "updated_ids": updated_ids,
    }))
    .into_response()
}

pub async fn asset_register(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Json(mut req): Json<AssetManageBody>,
) -> Response {
    req.action = "register".into();
    asset_manage(SpaceState(state), headers, Json(req)).await
}

pub async fn asset_tree(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let query = q.get("q").map(|s| s.as_str());
    let kind = q.get("kind").map(|s| s.as_str());
    let exclude_skills = q
        .get("exclude_skills")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let include_inactive = q
        .get("include_inactive")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let (_, scope_filter) =
        resolve_read_scope(&state, &headers, q.get("scope").map(|s| s.as_str()), true);
    Json(build_asset_tree_payload(
        &state,
        query,
        kind,
        exclude_skills,
        include_inactive,
        &scope_filter,
    ))
    .into_response()
}

#[derive(Deserialize)]
pub struct AssetClassifyBody {
    #[serde(default)]
    pub items: Vec<AssetClassifyItem>,
    pub asset_id: Option<String>,
    pub virtual_path: Option<String>,
    pub rename_folder: Option<RenameFolderSpec>,
}

pub async fn asset_classify(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Json(mut req): Json<AssetClassifyBody>,
) -> Response {
    if req.items.is_empty() {
        if let (Some(id), Some(vp)) = (req.asset_id, req.virtual_path) {
            req.items.push(AssetClassifyItem {
                asset_id: id,
                virtual_path: vp,
            });
        }
    }
    classify_assets_inner(&state, &headers, req.items, req.rename_folder)
}

pub async fn list_asset_candidates(
    SpaceState(state): SpaceState,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let status = q.get("status").map(|s| s.as_str()).unwrap_or("pending");
    let limit = q.get("limit").and_then(|s| s.parse().ok()).unwrap_or(50);
    let candidates = state
        .store
        .list_asset_candidates(Some(status), limit)
        .unwrap_or_default();
    let folders = existing_virtual_folders(&state);
    Json(json!({
        "candidates": candidates,
        "total": candidates.len(),
        "existing_folders": folders,
    }))
    .into_response()
}

#[derive(Deserialize)]
pub struct DismissCandidateBody {
    pub path: String,
}

pub async fn dismiss_asset_candidate(
    SpaceState(state): SpaceState,
    Json(req): Json<DismissCandidateBody>,
) -> Response {
    if req.path.trim().is_empty() {
        return err_resp(StatusCode::BAD_REQUEST, "path is required");
    }
    let dismissed = state
        .store
        .set_asset_candidate_status(req.path.trim(), "dismissed")
        .unwrap_or(false);
    Json(json!({ "status": "ok", "dismissed": dismissed })).into_response()
}

pub async fn asset_objects(
    SpaceState(state): SpaceState,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Some(asset) = state.store.get_asset(&id).ok().flatten() else {
        return err_resp(StatusCode::NOT_FOUND, "asset not found");
    };
    let live_cfg = state.store.live_config();
    let live_creds = state.store.live_credentials();
    let prefix = q.get("prefix").or_else(|| q.get("subpath")).map(|s| s.as_str());
    let limit = q.get("limit").and_then(|s| s.parse().ok()).unwrap_or(100);
    match list_asset_objects(&live_cfg, &live_creds, &asset, prefix, limit).await {
        Ok(objects) => Json(json!({
            "asset_id": asset.id,
            "uri": asset.uri,
            "count": objects.len(),
            "objects": objects,
        }))
        .into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

pub async fn asset_manage(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Json(req): Json<AssetManageBody>,
) -> Response {
    match req.action.as_str() {
        "register" => {
            let Some(source_url) = req.source_url.as_deref().filter(|s| !s.trim().is_empty()) else {
                return err_resp(StatusCode::BAD_REQUEST, "source_url is required");
            };
            let live_cfg = state.store.live_config();
            let live_creds = state.store.live_credentials();
            let mut probe =
                match probe_external_asset_with_creds(&live_cfg, &live_creds, source_url).await {
                    Ok(p) => p,
                    Err(e) => return err_resp(StatusCode::BAD_REQUEST, e.to_string()),
                };
            let mut unverified_cloud = false;
            if probe.status == "credentials_required" {
                let agent_supplied_meta = req.allow_unverified.unwrap_or(false)
                    || [
                        req.description.as_deref(),
                        req.when_to_use.as_deref(),
                        req.virtual_path.as_deref(),
                    ]
                    .into_iter()
                    .flatten()
                    .any(|s| !s.trim().is_empty())
                    || req.object_count.is_some()
                    || req.byte_size.is_some()
                    || req.schema.is_some();
                if !agent_supplied_meta {
                    return Json(json!({
                        "status": "credentials_required",
                        "backend": probe.parsed.backend.as_str(),
                        "bucket": probe.parsed.bucket,
                        "region": probe.parsed.region,
                        "hint": probe.hint,
                    }))
                    .into_response();
                }
                unverified_cloud = true;
                probe.object_count = req
                    .object_count
                    .unwrap_or(if probe.parsed.is_prefix { 0 } else { 1 });
                probe.byte_size = req.byte_size.unwrap_or(0);
                probe.schema = req.schema.unwrap_or_else(|| json!({}));
                probe.kind = if probe.parsed.is_prefix {
                    "external_prefix".into()
                } else {
                    "raw_blob".into()
                };
            }

            if req.inline_bundle.unwrap_or(false) && probe.parsed.backend == ExternalBackend::Fs {
                let raw_path = std::path::Path::new(&probe.parsed.path);
                let bundle_target = if raw_path.is_file() {
                    raw_path.parent().unwrap_or(raw_path)
                } else {
                    raw_path
                };
                match collect_skill_bundle(bundle_target) {
                    Ok(bundle) => {
                        probe.kind = "skill".into();
                        probe.mime_type = "text/markdown".into();
                        probe.byte_size = bundle.total_bytes;
                        probe.object_count = bundle.files.len() as i64;
                        probe.etag = format!("bundle:{}", &bundle.bundle_blake3[..16]);
                        probe.schema = bundle.to_schema_json(None);
                        probe.parsed.path = bundle_target.to_string_lossy().to_string();
                        probe.parsed.is_prefix = true;
                    }
                    Err(e) => return err_resp(StatusCode::BAD_REQUEST, e.to_string()),
                }
            }

            if let Err(r) = guard_inline_skill_probe(&state, &mut probe) {
                return r;
            }

            let kind = req.kind.unwrap_or(probe.kind);
            let is_cache_skill = kind == "skill"
                && probe.parsed.backend == ExternalBackend::Fs
                && is_within_skills_cache(
                    &state.store.cache_dir(),
                    std::path::Path::new(&probe.parsed.path),
                );
            let uri = if let Some(explicit) = req.uri.filter(|s| !s.trim().is_empty()) {
                explicit
            } else if kind == "skill" && probe.parsed.backend == ExternalBackend::Fs {
                let slug = probe
                    .schema
                    .get("slug")
                    .and_then(|v| v.as_str())
                    .map(|s| derive_skill_cache_slug(s, "skill"))
                    .unwrap_or_else(|| derive_skill_cache_slug(&probe.parsed.path, "skill"));
                let base_uri = format!("skill://workspace/{}", slug);
                match state.store.get_asset(&base_uri).ok().flatten() {
                    Some(prev)
                        if !is_cache_skill
                            && !prev.remote_prefix.is_empty()
                            && prev.remote_prefix != probe.parsed.path =>
                    {
                        let h = blake3::hash(probe.parsed.path.as_bytes()).to_hex();
                        format!("{}-{}", base_uri, &h[..8])
                    }
                    _ => base_uri,
                }
            } else {
                let base_uri = derive_asset_uri(&probe.parsed);
                match state.store.get_asset(&base_uri).ok().flatten() {
                    Some(prev)
                        if !prev.remote_prefix.is_empty()
                            && prev.remote_prefix != probe.parsed.path =>
                    {
                        let h = blake3::hash(probe.parsed.path.as_bytes()).to_hex();
                        format!("{}-{}", base_uri, &h[..8])
                    }
                    _ => base_uri,
                }
            };
            let existing = state.store.get_asset(&uri).ok().flatten();
            let id = existing
                .as_ref()
                .map(|a| a.id.clone())
                .unwrap_or_else(|| format!("ast_{}", new_ulid()));
            let title = req.title.unwrap_or_else(|| {
                probe
                    .schema
                    .get("detected_title")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .map(ToString::to_string)
                    .or_else(|| existing.as_ref().map(|a| a.title.clone()).filter(|s| !s.is_empty()))
                    .unwrap_or_else(|| uri.clone())
            });
            let description = req.description.unwrap_or_else(|| {
                probe
                    .schema
                    .get("detected_description")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .map(ToString::to_string)
                    .or_else(|| existing.as_ref().map(|a| a.description.clone()))
                    .unwrap_or_default()
            });
            let mut virtual_path = req
                .virtual_path
                .unwrap_or_else(|| {
                    existing
                        .as_ref()
                        .map(|a| a.descriptor.virtual_path.clone())
                        .unwrap_or_default()
                });
            let mut title = title;
            let mut description = description;
            if let Err(r) =
                guard_fields_mut(&state, &mut [&mut title, &mut description, &mut virtual_path])
            {
                return r;
            }
            let default_granularity = if let Some(prev) = &existing {
                prev.descriptor.granularity.clone()
            } else if kind == "skill" {
                "artifact".to_string()
            } else {
                String::new()
            };
            let default_when = existing
                .as_ref()
                .map(|a| a.descriptor.when_to_use.clone())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| {
                    if kind == "skill" {
                        description.clone()
                    } else {
                        String::new()
                    }
                });
            let default_aliases = existing
                .as_ref()
                .map(|a| a.descriptor.aliases.clone())
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| {
                    if kind == "skill" {
                        vec![derive_skill_cache_slug(&uri, "skill")]
                    } else {
                        Vec::new()
                    }
                });
            let default_recipe = if kind == "skill" && has_inline_skill_content(&probe.schema) {
                format!("chaosfold asset access {} --materialize", uri)
            } else {
                existing
                    .as_ref()
                    .map(|a| a.descriptor.access_recipe.clone())
                    .unwrap_or_default()
            };
            let descriptor = AssetDescriptor {
                granularity: req.granularity.unwrap_or(default_granularity),
                catalog_status: String::new(),
                when_to_use: req.when_to_use.unwrap_or(default_when),
                not_for: req
                    .not_for
                    .unwrap_or_else(|| existing.as_ref().map(|a| a.descriptor.not_for.clone()).unwrap_or_default()),
                aliases: req.aliases.unwrap_or(default_aliases),
                entities: req
                    .entities
                    .unwrap_or_else(|| existing.as_ref().map(|a| a.descriptor.entities.clone()).unwrap_or_default()),
                access_recipe: req.access_recipe.unwrap_or(default_recipe),
                coverage: req
                    .coverage
                    .unwrap_or_else(|| existing.as_ref().map(|a| a.descriptor.coverage.clone()).unwrap_or_default()),
                virtual_path,
            }
            .normalized(&kind, probe.object_count, &description);
            let target_scope = req
                .scope_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .or_else(|| scope_from_headers(&headers))
                .or_else(|| existing.as_ref().map(|a| a.scope_id.clone()).filter(|s| !s.is_empty()))
                .unwrap_or_else(|| resolve_active_scope(&state, &headers));
            let next_tags = if !req.tags.is_empty() {
                req.tags.clone()
            } else if let Some(prev) = &existing {
                prev.tags.clone()
            } else if kind == "skill" {
                vec!["skill".to_string()]
            } else {
                Vec::new()
            };
            let next_derived: Vec<String> = req
                .derived_from
                .unwrap_or_else(|| existing.as_ref().map(|a| a.derived_from.clone()).unwrap_or_default());
            let rep = state.store.replica();
            let existing_folders = existing_virtual_folders(&state);
            let suggested_vp = if !descriptor.virtual_path.is_empty() {
                descriptor.virtual_path.clone()
            } else {
                suggest_virtual_path(source_url, &kind, &next_tags, &existing_folders)
            };

            let verification_status = if unverified_cloud {
                "unverified"
            } else {
                "verified"
            };
            let (eff_source_url, eff_remote_prefix) = if is_cache_skill {
                let portable_fallback = format!("./skills/{}", derive_skill_cache_slug(&uri, "skill"));
                let src = existing
                    .as_ref()
                    .map(|a| a.source_url.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| portable_fallback.clone());
                let rem = existing
                    .as_ref()
                    .map(|a| a.remote_prefix.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(portable_fallback);
                if let Some(prev_rel) = existing
                    .as_ref()
                    .and_then(|a| a.schema.get("portable_rel_path"))
                    .and_then(|v| v.as_str())
                {
                    probe.schema["portable_rel_path"] = json!(prev_rel);
                }
                (src, rem)
            } else {
                (source_url.to_string(), probe.parsed.path.clone())
            };
            let mut provenance = json!({
                "source_url": eff_source_url,
                "source_replica_id": rep.replica_id,
                "source_device_label": live_cfg.device_label,
            });
            if unverified_cloud {
                provenance["probed_by"] = json!("agent");
                provenance["credentials_hint"] = json!(probe.hint.clone().unwrap_or_default());
            }

            let mut ops = vec![OpPayload::AssetUpsert {
                id: id.clone(),
                uri: uri.clone(),
                title,
                description,
                kind: kind.clone(),
                storage_mode: "external".into(),
                source_url: eff_source_url,
                mount_name: probe.mount_name,
                remote_prefix: eff_remote_prefix,
                local_blob_sha256: String::new(),
                mime_type: probe.mime_type,
                byte_size: probe.byte_size,
                object_count: probe.object_count,
                etag: probe.etag,
                schema: probe.schema.clone(),
                descriptor: descriptor.clone(),
                current_version: "v1".into(),
                tags: next_tags,
                derived_from: next_derived,
                provenance,
                verification_status: verification_status.into(),
                timestamp: now_utc_rfc3339(),
            }];

            let link_kind = asset_link_edge_kind(&kind, &uri);
            for mem_key in &req.link_memory_ids {
                ops.push(OpPayload::EdgeAdd {
                    src_id: mem_key.clone(),
                    kind: link_kind.clone(),
                    dst_id: uri.clone(),
                });
            }

            if let Err(e) =
                state
                    .store
                    .commit_ops(actor_from_headers(&headers, "api"), Some(&target_scope), ops)
            {
                return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
            }
            if is_cache_skill {
                let files = extract_inline_skill_files(&probe.schema).unwrap_or_default();
                let b_hash = probe
                    .schema
                    .get("bundle_blake3")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                let _ = sync_bundle_manifest(
                    std::path::Path::new(&probe.parsed.path),
                    &uri,
                    b_hash,
                    &files,
                );
            }
            let _ = state.store.mark_candidates_indexed_for_source(&probe.parsed.path);
            let _ = state.store.mark_candidates_indexed_for_source(source_url);
            mark_persisted_from_headers(&state, &headers);
            state.emit("asset_registered", &id, None, None);
            let mut resp_body = json!({
                "status": "ok",
                "asset_id": id,
                "uri": uri,
                "kind": kind,
                "descriptor": descriptor,
                "suggested_virtual_path": suggested_vp,
                "existing_folders": existing_folders,
                "object_count": probe.object_count,
                "total_bytes": probe.byte_size,
                "schema": probe.schema,
                "linked_memories": req.link_memory_ids,
                "next_hint": "External asset indexed zero-copy without moving/copying original files. Set virtual_path via asset_manage(action='classify' or 'describe') to place it in the Data Panel smart virtual tree."
            });
            if unverified_cloud {
                resp_body["credentials_required_for_preview"] = json!(true);
                resp_body["hint"] = json!(probe.hint);
            }
            Json(resp_body).into_response()
        }
        "describe" => {
            let key = req.asset_id.or(req.uri).unwrap_or_default();
            let Some(asset) = state.store.get_asset(&key).ok().flatten() else {
                return err_resp(StatusCode::NOT_FOUND, format!("asset not found: {}", key));
            };
            let mut next_title = req.title.unwrap_or(asset.title);
            let mut next_desc = req.description.unwrap_or(asset.description);
            let mut next_when = req.when_to_use.unwrap_or(asset.descriptor.when_to_use);
            let mut next_not_for = req.not_for.unwrap_or(asset.descriptor.not_for);
            let mut next_access = req.access_recipe.unwrap_or(asset.descriptor.access_recipe);
            let mut next_coverage = req.coverage.unwrap_or(asset.descriptor.coverage);
            let mut next_vp = req.virtual_path.unwrap_or(asset.descriptor.virtual_path);
            if let Err(r) = guard_fields_mut(
                &state,
                &mut [
                    &mut next_title,
                    &mut next_desc,
                    &mut next_when,
                    &mut next_not_for,
                    &mut next_access,
                    &mut next_coverage,
                    &mut next_vp,
                ],
            ) {
                return r;
            }
            let next_descriptor = AssetDescriptor {
                granularity: req.granularity.unwrap_or(asset.descriptor.granularity),
                catalog_status: String::new(),
                when_to_use: next_when,
                not_for: next_not_for,
                aliases: req.aliases.unwrap_or(asset.descriptor.aliases),
                entities: req.entities.unwrap_or(asset.descriptor.entities),
                access_recipe: next_access,
                coverage: next_coverage,
                virtual_path: next_vp,
            }
            .normalized(&asset.kind, asset.object_count, &next_desc);
            let next_tags = if req.tags.is_empty() {
                asset.tags
            } else {
                req.tags
            };
            let next_derived = req.derived_from.unwrap_or(asset.derived_from);

            let desc_link_kind = asset_link_edge_kind(&asset.kind, &asset.uri);
            let mut ops = vec![OpPayload::AssetUpsert {
                id: asset.id.clone(),
                uri: asset.uri.clone(),
                title: next_title,
                description: next_desc,
                kind: asset.kind,
                storage_mode: asset.storage_mode,
                source_url: asset.source_url,
                mount_name: asset.mount_name,
                remote_prefix: asset.remote_prefix,
                local_blob_sha256: asset.local_blob_sha256,
                mime_type: asset.mime_type,
                byte_size: asset.byte_size,
                object_count: asset.object_count,
                etag: asset.etag,
                schema: asset.schema,
                descriptor: next_descriptor,
                current_version: asset.current_version,
                tags: next_tags,
                derived_from: next_derived,
                provenance: asset.provenance,
                verification_status: asset.verification_status,
                timestamp: now_utc_rfc3339(),
            }];
            for mem_key in &req.link_memory_ids {
                ops.push(OpPayload::EdgeAdd {
                    src_id: mem_key.clone(),
                    kind: desc_link_kind.clone(),
                    dst_id: asset.uri.clone(),
                });
            }
            if let Err(e) = state.store.commit_ops(
                actor_from_headers(&headers, "api"),
                Some(&asset.scope_id),
                ops,
            ) {
                return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
            }
            let updated = state.store.get_asset(&asset.id).ok().flatten();
            let linked_memories: Vec<Value> = state
                .store
                .graph()
                .by_asset_uri
                .get(&asset.uri.to_lowercase())
                .cloned()
                .unwrap_or_default()
                .iter()
                .filter_map(|k| state.store.graph().nodes_by_key.get(k).cloned())
                .map(|m| json!({ "key": m.key, "title": m.title, "description": m.description }))
                .collect();
            mark_persisted_from_headers(&state, &headers);
            state.emit("asset_updated", &asset.id, None, None);
            Json(json!({
                "status": "ok",
                "asset": updated,
                "linked_memories": linked_memories,
            }))
            .into_response()
        }
        "tree" => {
            let (_, scope_filter) = resolve_read_scope(&state, &headers, None, false);
            Json(build_asset_tree_payload(
                &state,
                req.query.as_deref(),
                req.kind.as_deref(),
                req.exclude_skills,
                req.include_inactive,
                &scope_filter,
            ))
            .into_response()
        }
        "classify" => {
            let mut items = req.items;
            if items.is_empty() {
                if let (Some(id), Some(vp)) = (req.asset_id.or(req.uri), req.virtual_path) {
                    items.push(AssetClassifyItem {
                        asset_id: id,
                        virtual_path: vp,
                    });
                }
            }
            classify_assets_inner(&state, &headers, items, req.rename_folder)
        }
        "candidates" => {
            let st = req.status.as_deref().unwrap_or("pending");
            let limit = req.limit.unwrap_or(50);
            let candidates = state
                .store
                .list_asset_candidates(Some(st), limit)
                .unwrap_or_default();
            let folders = existing_virtual_folders(&state);
            Json(json!({
                "candidates": candidates,
                "total": candidates.len(),
                "existing_folders": folders,
            }))
            .into_response()
        }
        "dismiss_candidate" => {
            let Some(p) = req.path.as_deref().filter(|s| !s.trim().is_empty()) else {
                return err_resp(StatusCode::BAD_REQUEST, "path is required");
            };
            let dismissed = state
                .store
                .set_asset_candidate_status(p.trim(), "dismissed")
                .unwrap_or(false);
            Json(json!({ "status": "ok", "dismissed": dismissed })).into_response()
        }
        "list_objects" => {
            let key = req.asset_id.or(req.uri).unwrap_or_default();
            let Some(asset) = state.store.get_asset(&key).ok().flatten() else {
                return err_resp(StatusCode::NOT_FOUND, format!("asset not found: {}", key));
            };
            let live_cfg = state.store.live_config();
            let live_creds = state.store.live_credentials();
            let sub = req.prefix.as_deref().or(req.subpath.as_deref());
            let limit = req.limit.unwrap_or(100);
            match list_asset_objects(&live_cfg, &live_creds, &asset, sub, limit).await {
                Ok(objects) => Json(json!({
                    "asset_id": asset.id,
                    "uri": asset.uri,
                    "count": objects.len(),
                    "objects": objects,
                }))
                .into_response(),
                Err(e) => err_resp(StatusCode::BAD_REQUEST, e.to_string()),
            }
        }
        "discover" => {
            let (_, scope_filter) = resolve_read_scope(&state, &headers, None, false);
            let mut list = state
                .store
                .list_assets_filtered(
                    req.query.as_deref(),
                    req.kind.as_deref(),
                    50,
                    &scope_filter,
                    req.include_inactive,
                )
                .unwrap_or_default();
            if req.exclude_skills && req.kind.is_none() {
                list.retain(|a| a.kind != "skill");
            }
            let graph = state.store.graph();
            let mut linked_by_uri: HashMap<String, Vec<String>> = HashMap::new();
            let mut needs_description_count = 0usize;
            for a in &list {
                if a.descriptor.catalog_status != "described" {
                    needs_description_count += 1;
                }
                if let Some(mems) = graph.by_asset_uri.get(&a.uri.to_lowercase()) {
                    linked_by_uri.insert(a.uri.clone(), mems.clone());
                }
            }
            Json(json!({
                "assets": list,
                "linked_memories_by_uri": linked_by_uri,
                "needs_description_count": needs_description_count,
            }))
            .into_response()
        }
        "access" => {
            let key = req.asset_id.or(req.uri).unwrap_or_default();
            let Some(asset) = state.store.get_asset(&key).ok().flatten() else {
                return err_resp(StatusCode::NOT_FOUND, format!("asset not found: {}", key));
            };
            let clean_sub = match validate_relative_subpath(req.subpath.as_deref().unwrap_or("")) {
                Ok(s) => s,
                Err(e) => return err_resp(StatusCode::BAD_REQUEST, e.to_string()),
            };
            let graph = state.store.graph();
            let linked_mem_keys = graph
                .by_asset_uri
                .get(&asset.uri.to_lowercase())
                .cloned()
                .unwrap_or_default();
            let linked_memories: Vec<Value> = linked_mem_keys
                .iter()
                .filter_map(|k| graph.nodes_by_key.get(k))
                .map(|m| json!({ "key": m.key, "title": m.title, "description": m.description }))
                .collect();

            let live_cfg = state.store.live_config();
            let live_creds = state.store.live_credentials();
            let health = crate::asset_store::inspect_unified_asset_health(
                &state.store,
                &live_cfg,
                &live_creds,
                &asset,
            );

            if req.materialize.unwrap_or(false) {
                if let Some(msg) = inactive_asset_error_message(&asset) {
                    return err_resp(StatusCode::CONFLICT, msg);
                }
                if has_inline_skill_content(&asset.schema) {
                    let mat = match materialize_skill_bundle(
                        &state.store.cache_dir(),
                        &asset.uri,
                        &asset.id,
                        &asset.schema,
                        &clean_sub,
                    ) {
                        Ok(m) => m,
                        Err(CoreError::NotFound(msg)) => return err_resp(StatusCode::NOT_FOUND, msg),
                        Err(e) => return err_resp(StatusCode::BAD_REQUEST, e.to_string()),
                    };
                    return Json(json!({
                        "asset": asset,
                        "local_path": mat.local_path,
                        "local_dir": mat.local_dir,
                        "entry_path": mat.entry_path,
                        "materialized": true,
                        "cache_hit": mat.cache_hit,
                        "bundle_blake3": mat.bundle_blake3,
                        "files": mat.files,
                        "health": health,
                        "linked_memories": linked_memories,
                        "next_hint": "Skill bundle materialized to local cache. Read entry_path (SKILL.md) and execute scripts directly from local_dir."
                    }))
                    .into_response();
                }
                match crate::asset_store::resolve_local_asset_path_for_access(
                    &state, &asset, &clean_sub, true,
                )
                .await
                {
                    Ok(Some(mat_path)) => {
                        return Json(json!({
                            "asset": asset,
                            "local_path": mat_path.local_path,
                            "materialized": mat_path.materialized,
                            "cache_hit": mat_path.cache_hit,
                            "health": health,
                            "linked_memories": linked_memories,
                        }))
                        .into_response();
                    }
                    Ok(None) => {
                        return err_resp(
                            StatusCode::BAD_REQUEST,
                            format!(
                                "asset '{}' has no inline bundle or reachable local/Data Plane file to materialize",
                                asset.uri
                            ),
                        );
                    }
                    Err(e) => {
                        return err_resp(StatusCode::BAD_REQUEST, e.to_string());
                    }
                }
            }

            let has_inline = has_inline_skill_content(&asset.schema);
            let local_path = match crate::asset_store::resolve_local_asset_path_for_access(
                &state, &asset, &clean_sub, false,
            )
            .await
            {
                Ok(Some(m)) => Some(m.local_path.to_string_lossy().to_string()),
                Ok(None) => None,
                Err(e) => return err_resp(StatusCode::BAD_REQUEST, e.to_string()),
            };
            let next_hint = if local_path.is_none() && has_inline {
                format!(
                    "Portable inline skill bundle ready. Run `chaosfold asset access {} --materialize` to hydrate SKILL.md and companion scripts into local cache.",
                    asset.uri
                )
            } else if local_path.is_none() && kernel_core::models::is_structured_data_uri(&asset.uri) {
                format!(
                    "Dataset '{}' is stored in Personal Data Plane. Run `chaosfold data get {} --materialize-path` or `chaosfold asset access {} --materialize` to stage it locally.",
                    asset.uri, asset.uri, asset.uri
                )
            } else {
                "Review linked_memories for data conventions/pitfalls. Original local/remote files remain untouched in place; persist derived tables/SQL views via query_or_recipe().".to_string()
            };

            Json(json!({
                "asset": asset,
                "local_path": local_path,
                "health": health,
                "linked_memories": linked_memories,
                "next_hint": next_hint
            }))
            .into_response()
        }
        "refresh" => {
            let key = req.asset_id.or(req.uri).unwrap_or_default();
            let Some(asset) = state.store.get_asset(&key).ok().flatten() else {
                return err_resp(StatusCode::NOT_FOUND, format!("asset not found: {}", key));
            };
            let live_cfg = state.store.live_config();
            let live_creds = state.store.live_credentials();
            if asset.kind == "skill" || has_inline_skill_content(&asset.schema) {
                let mat_dir =
                    resolve_materialized_skill_dir(&state.store.cache_dir(), &asset.uri, &asset.id);
                let source_missing = asset.source_url.is_empty()
                    || (asset.mount_name == "local_fs"
                        && !std::path::Path::new(&asset.remote_prefix).exists());
                let prev_hash = asset
                    .schema
                    .get("bundle_blake3")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                let cache_bundle = mat_dir
                    .join("SKILL.md")
                    .is_file()
                    .then(|| collect_skill_bundle(&mat_dir).ok())
                    .flatten()
                    .filter(|b| source_missing || b.bundle_blake3 != prev_hash);
                if let Some(mut bundle) = cache_bundle {
                    if let Err(r) = guard_skill_bundle_mut(&state, &mut bundle) {
                        return r;
                    }
                    let next_schema = bundle.to_schema_json(
                        asset
                            .schema
                            .get("portable_rel_path")
                            .and_then(|v| v.as_str()),
                    );
                    let next_desc = if !bundle.description.is_empty() {
                        bundle.description.clone()
                    } else {
                        asset.description.clone()
                    };
                    let _ = sync_bundle_manifest(
                        &mat_dir,
                        &asset.uri,
                        &bundle.bundle_blake3,
                        &bundle.files,
                    );
                    let op = OpPayload::AssetUpsert {
                        id: asset.id.clone(),
                        uri: asset.uri.clone(),
                        title: asset.title,
                        description: next_desc,
                        kind: "skill".into(),
                        storage_mode: asset.storage_mode,
                        source_url: asset.source_url,
                        mount_name: asset.mount_name,
                        remote_prefix: asset.remote_prefix,
                        local_blob_sha256: asset.local_blob_sha256,
                        mime_type: "text/markdown".into(),
                        byte_size: bundle.total_bytes,
                        object_count: bundle.files.len() as i64,
                        etag: format!("bundle:{}", &bundle.bundle_blake3[..16]),
                        schema: next_schema,
                        descriptor: asset.descriptor,
                        current_version: asset.current_version,
                        tags: asset.tags,
                        derived_from: asset.derived_from,
                        provenance: asset.provenance,
                        verification_status: "verified".into(),
                        timestamp: now_utc_rfc3339(),
                    };
                    let _ = state.store.commit_ops(
                        actor_from_headers(&headers, "api"),
                        Some(&asset.scope_id),
                        vec![op],
                    );
                    mark_persisted_from_headers(&state, &headers);
                    state.emit("asset_updated", &asset.id, None, None);
                    let refreshed = state.store.get_asset(&asset.id).ok().flatten();
                    let health = refreshed.as_ref().map(|a| {
                        crate::asset_store::inspect_unified_asset_health(
                            &state.store,
                            &live_cfg,
                            &live_creds,
                            a,
                        )
                    });
                    return Json(json!({
                        "status": "ok",
                        "asset": refreshed,
                        "refreshed": true,
                        "source": "materialized_cache",
                        "health": health
                    }))
                    .into_response();
                }
            }
            if asset.source_url.is_empty() {
                return Json(json!({ "status": "ok", "asset": asset, "refreshed": false })).into_response();
            }
            let mut probe = match probe_external_asset_with_creds(&live_cfg, &live_creds, &asset.source_url).await {
                Ok(p) => p,
                Err(e) => return err_resp(StatusCode::BAD_REQUEST, e.to_string()),
            };
            if probe.status == "credentials_required" {
                return Json(json!({ "status": "credentials_required", "hint": probe.hint })).into_response();
            }
            if let Err(r) = guard_inline_skill_probe(&state, &mut probe) {
                return r;
            }
            let next_kind = if matches!(asset.kind.as_str(), "" | "external_prefix" | "raw_blob") {
                probe.kind
            } else {
                asset.kind
            };
            let next_verif = if asset.verification_status == "unverified" {
                "verified".to_string()
            } else {
                asset.verification_status
            };
            let mut next_prov = asset.provenance;
            let _ = next_prov
                .as_object_mut()
                .and_then(|obj| obj.remove("credentials_hint"));
            let op = OpPayload::AssetUpsert {
                id: asset.id.clone(),
                uri: asset.uri.clone(),
                title: asset.title,
                description: asset.description,
                kind: next_kind,
                storage_mode: asset.storage_mode,
                source_url: asset.source_url,
                mount_name: probe.mount_name,
                remote_prefix: asset.remote_prefix,
                local_blob_sha256: asset.local_blob_sha256,
                mime_type: probe.mime_type,
                byte_size: probe.byte_size,
                object_count: probe.object_count,
                etag: probe.etag,
                schema: probe.schema,
                descriptor: asset.descriptor,
                current_version: asset.current_version,
                tags: asset.tags,
                derived_from: asset.derived_from,
                provenance: next_prov,
                verification_status: next_verif,
                timestamp: now_utc_rfc3339(),
            };
            let _ = state
                .store
                .commit_ops(actor_from_headers(&headers, "api"), Some(&asset.scope_id), vec![op]);
            let refreshed = state.store.get_asset(&asset.id).ok().flatten();
            let health = refreshed.as_ref().map(|a| {
                crate::asset_store::inspect_unified_asset_health(
                    &state.store,
                    &live_cfg,
                    &live_creds,
                    a,
                )
            });
            Json(json!({ "status": "ok", "asset": refreshed, "refreshed": true, "health": health })).into_response()
        }
        "disable" | "enable" | "deprecate" => {
            let raw_key = req.asset_id.or(req.uri).unwrap_or_default();
            let key = raw_key.trim();
            if key.is_empty() {
                return err_resp(StatusCode::BAD_REQUEST, "asset_id or uri is required");
            }
            let asset = state.store.get_asset(key).ok().flatten().or_else(|| {
                state
                    .store
                    .resolve_skill_asset(key, &ScopeFilter::All)
                    .ok()
                    .flatten()
            });
            let Some(asset) = asset else {
                return err_resp(StatusCode::NOT_FOUND, format!("asset not found: {}", key));
            };
            let next_status = match req.action.as_str() {
                "disable" => "disabled",
                "deprecate" => "deprecated",
                _ => "verified",
            };
            let (updated, cache_purged) = match apply_asset_lifecycle_transition(
                &state,
                &headers,
                asset,
                next_status,
                req.reason.as_deref(),
                req.replaced_by.as_deref(),
            ) {
                Ok(pair) => pair,
                Err(resp) => return resp,
            };
            Json(json!({
                "status": "ok",
                "asset": updated,
                "lifecycle_status": updated.verification_status,
                "cache_purged": cache_purged,
            }))
            .into_response()
        }
        other => err_resp(StatusCode::BAD_REQUEST, format!("unknown asset action: {}", other)),
    }
}

pub async fn list_assets(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let query = q.get("q").map(|s| s.as_str());
    let kind = q.get("kind").map(|s| s.as_str());
    let exclude_skills = q
        .get("exclude_skills")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let limit = q.get("limit").and_then(|s| s.parse().ok()).unwrap_or(50);
    let include_inactive = q
        .get("include_inactive")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let (_, scope_filter) =
        resolve_read_scope(&state, &headers, q.get("scope").map(|s| s.as_str()), true);
    match state
        .store
        .list_assets_filtered(query, kind, limit, &scope_filter, include_inactive)
    {
        Ok(mut assets) => {
            if exclude_skills && kind.is_none() {
                assets.retain(|a| a.kind != "skill");
            }
            let graph = state.store.graph();
            let live_cfg = state.store.live_config();
            let live_creds = state.store.live_credentials();
            let mut linked_by_uri: HashMap<String, Vec<String>> = HashMap::new();
            let mut health_by_id: HashMap<String, Value> = HashMap::new();
            for a in &assets {
                if let Some(mems) = graph.by_asset_uri.get(&a.uri.to_lowercase()) {
                    linked_by_uri.insert(a.uri.clone(), mems.clone());
                }
                health_by_id.insert(
                    a.id.clone(),
                    json!(crate::asset_store::inspect_unified_asset_health(
                        &state.store,
                        &live_cfg,
                        &live_creds,
                        a,
                    )),
                );
            }
            let pending_candidates_count = state
                .store
                .list_asset_candidates(Some("pending"), 200)
                .map(|v| v.len())
                .unwrap_or(0);
            Json(json!({
                "assets": assets,
                "linked_memories_by_uri": linked_by_uri,
                "health_by_id": health_by_id,
                "pending_candidates_count": pending_candidates_count,
            }))
            .into_response()
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn asset_content(
    SpaceState(state): SpaceState,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Some(asset) = state.store.get_asset(&id).ok().flatten() else {
        return err_resp(StatusCode::NOT_FOUND, "asset not found");
    };
    let subpath = q.get("subpath").map(|s| s.as_str());
    let want_preview = q
        .get("preview")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    crate::asset_store::resolve_asset_content_response(&state, &asset, subpath, want_preview).await
}

// ---- Crystallized Tables & Sandboxed SQL / Recipes ----

pub async fn query_catalog(SpaceState(state): SpaceState) -> Response {
    json_or_500(list_analytical_catalog(&state.store).map(|catalog| json!({ "catalog": catalog })))
}

#[derive(Deserialize)]
pub struct QueryOrRecipeBody {
    pub action: String, // query_sql | list_catalog | materialize | run_assertions | create_table | upsert_rows | save_recipe | list_recipes
    pub sql: Option<String>,
    pub limit: Option<usize>,
    pub engine: Option<String>,
    #[serde(default)]
    pub assets: Vec<String>,
    pub max_cloud_files: Option<usize>,
    pub max_rows: Option<usize>,
    pub slug: Option<String>,
    pub virtual_path: Option<String>,
    pub recipe_uri: Option<String>,
    pub target_table: Option<String>,
    pub asset_id: Option<String>,
    #[serde(default)]
    pub derived_from: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub table_name: Option<String>,
    #[serde(default)]
    pub columns: Vec<ColumnDef>,
    #[serde(default)]
    pub rows: Vec<Map<String, Value>>,
    pub uri: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub tier: Option<String>,
    pub body: Option<String>,
    #[serde(default)]
    pub input_assets: Vec<String>,
    #[serde(default)]
    pub output_asset: String,
    #[serde(default)]
    pub assertions: Value,
}

pub async fn query_or_recipe(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Json(mut req): Json<QueryOrRecipeBody>,
) -> Response {
    match req.action.as_str() {
        "list_catalog" => query_catalog(SpaceState(state)).await,
        "query_sql" => {
            let Some(sql) = req.sql.as_deref().filter(|s| !s.trim().is_empty()) else {
                return err_resp(StatusCode::BAD_REQUEST, "sql is required");
            };
            let limit = req.limit.unwrap_or(200);
            if req.engine.as_deref() == Some("sqlite") {
                return match state.store.tables_db().query_readonly(sql, limit) {
                    Ok(res) => Json(res).into_response(),
                    Err(e) => err_resp(StatusCode::BAD_REQUEST, format!("sql error: {}", e)),
                };
            }
            let unified = UnifiedSqlRequest {
                sql: sql.to_string(),
                limit: Some(limit),
                engine: req.engine,
                assets: req.assets,
                max_cloud_files: req.max_cloud_files,
            };
            match run_unified_sql(&state, &unified).await {
                Ok(res) => Json(res).into_response(),
                Err(e) => err_resp(StatusCode::BAD_REQUEST, format!("sql error: {}", e)),
            }
        }
        "materialize" => {
            let Some(raw_sql) = req.sql.as_deref().filter(|s| !s.trim().is_empty()) else {
                return err_resp(StatusCode::BAD_REQUEST, "sql is required for materialize");
            };
            let mut sql = raw_sql.to_string();
            if let Err(r) = guard_fields_mut(&state, &mut [&mut sql])
                .and_then(|_| guard_opt_mut(&state, &mut req.slug))
                .and_then(|_| guard_opt_mut(&state, &mut req.title))
                .and_then(|_| guard_opt_mut(&state, &mut req.description))
                .and_then(|_| guard_opt_mut(&state, &mut req.virtual_path))
                .and_then(|_| guard_vec_mut(&state, &mut req.tags))
            {
                return r;
            }
            let target_scope = resolve_active_scope(&state, &headers);
            let derived = if !req.derived_from.is_empty() {
                req.derived_from
            } else {
                req.input_assets
            };
            let mat_req = MaterializeRequest {
                sql,
                slug: req.slug,
                title: req.title,
                description: req.description,
                virtual_path: req.virtual_path,
                recipe_uri: req.recipe_uri.or(req.uri),
                derived_from: derived,
                tags: req.tags,
                assets: req.assets,
                assertions: req.assertions,
                max_rows: req.max_rows,
                max_cloud_files: req.max_cloud_files,
            };
            match materialize_and_verify(
                &state,
                actor_from_headers(&headers, "api"),
                &target_scope,
                &mat_req,
            )
            .await
            {
                Ok(report) => Json(report).into_response(),
                Err(e) => err_resp(StatusCode::BAD_REQUEST, format!("materialize error: {}", e)),
            }
        }
        "run_assertions" => {
            let target_scope = resolve_active_scope(&state, &headers);
            let assert_req = RunAssertionsRequest {
                target_table: req.target_table.or(req.table_name),
                sql: req.sql,
                asset_id: req.asset_id,
                recipe_uri: req.recipe_uri.or(req.uri),
                assets: req.assets,
                assertions: req.assertions,
                max_cloud_files: req.max_cloud_files,
            };
            match run_recipe_assertions(
                &state,
                actor_from_headers(&headers, "api"),
                &target_scope,
                &assert_req,
            )
            .await
            {
                Ok(report) => Json(report).into_response(),
                Err(e) => err_resp(StatusCode::BAD_REQUEST, format!("assertion error: {}", e)),
            }
        }
        "create_table" => {
            let Some(tbl) = req.table_name.as_deref() else {
                return err_resp(StatusCode::BAD_REQUEST, "table_name is required");
            };
            if let Err(e) = state.store.tables_db().create_table(tbl, &req.columns) {
                return err_resp(StatusCode::BAD_REQUEST, e.to_string());
            }
            let uri = req.uri.unwrap_or_else(|| format!("table://local/{}", tbl));
            let id = state
                .store
                .get_asset(&uri)
                .ok()
                .flatten()
                .map(|a| a.id)
                .unwrap_or_else(|| format!("ast_{}", new_ulid()));
            let op = OpPayload::AssetUpsert {
                id: id.clone(),
                uri: uri.clone(),
                title: req.title.unwrap_or_else(|| tbl.to_string()),
                description: req.description.unwrap_or_default(),
                kind: "sqlite_table".into(),
                storage_mode: "managed".into(),
                source_url: String::new(),
                mount_name: "tables_db".into(),
                remote_prefix: tbl.to_string(),
                local_blob_sha256: String::new(),
                mime_type: "application/x-sqlite-table".into(),
                byte_size: 0,
                object_count: 0,
                etag: String::new(),
                schema: serde_json::to_value(&req.columns).unwrap_or(json!([])),
                descriptor: AssetDescriptor {
                    granularity: "collection".into(),
                    catalog_status: String::new(),
                    when_to_use: String::new(),
                    not_for: String::new(),
                    aliases: vec![tbl.to_string()],
                    entities: Vec::new(),
                    access_recipe: format!("SELECT * FROM {} LIMIT 50", tbl),
                    coverage: String::new(),
                    virtual_path: "Crystallized Tables".into(),
                },
                current_version: "v1".into(),
                tags: vec!["crystallized".into()],
                derived_from: req.input_assets,
                provenance: json!({ "table_name": tbl }),
                verification_status: "draft".into(),
                timestamp: now_utc_rfc3339(),
            };
            if let Err(e) = state
                .store
                .commit_ops(actor_from_headers(&headers, "api"), None, vec![op])
            {
                return err_resp(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!(
                        "table '{}' created in tables.db but failed to register asset: {}",
                        tbl, e
                    ),
                );
            }
            state.emit("table_created", &id, None, None);
            Json(json!({ "ok": true, "table_name": tbl, "asset_uri": uri })).into_response()
        }
        "upsert_rows" => {
            let Some(tbl) = req.table_name.as_deref() else {
                return err_resp(StatusCode::BAD_REQUEST, "table_name is required");
            };
            match state.store.tables_db().upsert_rows(tbl, &req.rows) {
                Ok(n) => Json(json!({ "ok": true, "table_name": tbl, "rows_upserted": n })).into_response(),
                Err(e) => err_resp(StatusCode::BAD_REQUEST, e.to_string()),
            }
        }
        "save_recipe" => {
            let Some(uri) = req.uri.as_deref().filter(|s| !s.trim().is_empty()) else {
                return err_resp(StatusCode::BAD_REQUEST, "uri is required for save_recipe");
            };
            let mut body = req.body.unwrap_or_default();
            let mut title = req.title.unwrap_or_else(|| uri.to_string());
            let mut description = req.description.unwrap_or_default();
            if let Err(r) = guard_fields_mut(&state, &mut [&mut body, &mut title, &mut description]) {
                return r;
            }
            let id = format!("rcp_{}", new_ulid());
            let op = OpPayload::RecipeUpsert {
                id: id.clone(),
                uri: uri.to_string(),
                title,
                description,
                tier: req.tier.unwrap_or_else(|| "sql_view".into()),
                version: 1,
                body,
                input_assets: req.input_assets,
                output_asset: req.output_asset,
                assertions: if req.assertions.is_null() { json!([]) } else { req.assertions },
                provenance: json!({}),
                verification_status: "draft".into(),
                timestamp: now_utc_rfc3339(),
            };
            let target_scope = resolve_active_scope(&state, &headers);
            if let Err(e) = state
                .store
                .commit_ops(actor_from_headers(&headers, "api"), Some(&target_scope), vec![op])
            {
                return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
            }
            state.emit("recipe_saved", &id, None, None);
            Json(json!({ "ok": true, "id": id, "uri": uri })).into_response()
        }
        "list_recipes" => {
            let list = state.store.list_recipes(100).unwrap_or_default();
            Json(json!({ "recipes": list })).into_response()
        }
        other => err_resp(StatusCode::BAD_REQUEST, format!("unknown query_or_recipe action: {}", other)),
    }
}

// ---- Evals (List, Get, Record/Update with Revision Retirement, Deterministic Run) ----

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
    let latest_runs = state.store.latest_eval_runs(200).unwrap_or_default();
    match state.store.search_eval_cases_filtered(
        query,
        status,
        tag,
        &src_targets,
        limit,
        offset,
        &scope_filter,
    ) {
        Ok((cases, total)) => {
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
        Ok(None) => err_resp(StatusCode::NOT_FOUND, format!("eval case not found: {}", case_id)),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct EvalManageBody {
    pub action: String, // list | get | record | update | run
    pub case_id: Option<String>,
    pub question: Option<String>,
    pub description: Option<String>,
    pub answer: Option<String>,
    #[serde(default)]
    pub required_facts: Vec<String>,
    #[serde(default)]
    pub forbidden_facts: Vec<String>,
    #[serde(default)]
    pub source_memory_ids: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub status: Option<String>,
    pub retire_status: Option<String>,
    #[serde(default)]
    pub retire_claims: Vec<String>,
    #[serde(default)]
    pub case_ids: Vec<String>,
    pub source_memory_id: Option<String>,
    pub tag: Option<String>,
    pub query: Option<String>,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
    pub diagnostics: Option<Value>,
    pub scope: Option<String>,
    #[serde(default)]
    pub full_suite: bool,
}

pub async fn eval_manage(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Json(req): Json<EvalManageBody>,
) -> Response {
    let (active_scope, scope_filter) =
        resolve_read_scope(&state, &headers, req.scope.as_deref(), false);

    match req.action.as_str() {
        "list" => {
            let latest_runs = state.store.latest_eval_runs(200).unwrap_or_default();
            let limit = req.limit.unwrap_or(50).clamp(1, 500);
            let offset = req.offset.unwrap_or(0);
            let src_targets = state
                .store
                .resolve_memory_ref_targets(req.source_memory_id.as_deref());
            match state.store.search_eval_cases_filtered(
                req.query.as_deref(),
                req.status.as_deref(),
                req.tag.as_deref(),
                &src_targets,
                limit,
                offset,
                &scope_filter,
            ) {
                Ok((cases, total)) => {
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
        "get" => {
            let Some(cid) = req.case_id.as_deref().filter(|s| !s.trim().is_empty()) else {
                return err_resp(StatusCode::BAD_REQUEST, "case_id is required for get");
            };
            get_eval_case(SpaceState(state), Path(cid.to_string())).await
        }
        "record" | "update" => {
            let Some(case_id) = req
                .case_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
            else {
                return err_resp(StatusCode::BAD_REQUEST, "case_id is required");
            };
            let existing = state.store.get_eval_case(&case_id).ok().flatten();
            if req.action == "update" && existing.is_none() {
                return err_resp(
                    StatusCode::NOT_FOUND,
                    format!("eval case not found for update: {}", case_id),
                );
            }
            let mut question = req
                .question
                .or_else(|| existing.as_ref().map(|c| c.question.clone()))
                .unwrap_or_default();
            if question.trim().is_empty() {
                return err_resp(StatusCode::BAD_REQUEST, "question is required");
            }
            let mut answer_text = req
                .answer
                .or_else(|| {
                    existing
                        .as_ref()
                        .and_then(|c| c.current_answer.get("answer").and_then(|v| v.as_str()))
                        .map(|s| s.to_string())
                })
                .unwrap_or_default();
            if let Err(r) = guard_fields_mut(&state, &mut [&mut question, &mut answer_text]) {
                return r;
            }

            let now = now_utc_rfc3339();
            let mut history = existing
                .as_ref()
                .and_then(|c| c.answer_history.as_array().cloned())
                .unwrap_or_default();
            if let Some(prev) = &existing {
                let mut obj = prev.current_answer.as_object().cloned().unwrap_or_default();
                obj.insert("answer_id".into(), json!(prev.active_answer_id));
                obj.insert(
                    "status".into(),
                    json!(req.retire_status.clone().unwrap_or_else(|| "superseded".into())),
                );
                obj.insert("retired_at".into(), json!(now));
                history.push(Value::Object(obj));
            }

            let mut forbidden = req.forbidden_facts;
            for claim in req.retire_claims {
                if !claim.trim().is_empty() && !forbidden.contains(&claim) {
                    forbidden.push(claim);
                }
            }
            let new_answer_id = format!("ans_{}", new_ulid());
            let current_answer = json!({
                "answer": answer_text,
                "required_facts": req.required_facts,
                "forbidden_facts": forbidden,
                "updated_at": now,
            });
            let evidence = if !req.source_memory_ids.is_empty() {
                json!({ "source_memory_ids": req.source_memory_ids })
            } else {
                existing
                    .as_ref()
                    .map(|c| c.evidence.clone())
                    .unwrap_or_else(|| json!({ "source_memory_ids": [] }))
            };
            let diagnostics = req
                .diagnostics
                .or_else(|| existing.as_ref().map(|c| c.diagnostics.clone()))
                .unwrap_or_else(|| json!({}));
            let suite = existing
                .as_ref()
                .map(|c| c.suite.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "memory-behavior".into());
            let case_type = existing
                .as_ref()
                .map(|c| c.case_type.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "behavior".into());
            let tags = if !req.tags.is_empty() {
                req.tags
            } else {
                existing.as_ref().map(|c| c.tags.clone()).unwrap_or_default()
            };
            let status = req
                .status
                .or_else(|| existing.as_ref().map(|c| c.status.clone()))
                .unwrap_or_else(|| "active".into());
            let description = req
                .description
                .or_else(|| existing.as_ref().map(|c| c.description.clone()))
                .unwrap_or_default();
            let target_scope = req
                .scope
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "all" && *s != "default")
                .map(|s| s.to_string())
                .or_else(|| existing.as_ref().map(|c| c.scope_id.clone()))
                .unwrap_or_else(|| active_scope.clone());

            let id = existing
                .as_ref()
                .map(|c| c.id.clone())
                .unwrap_or_else(|| format!("evc_{}", new_ulid()));
            let op = OpPayload::EvalCaseUpsert {
                id: id.clone(),
                case_id: case_id.clone(),
                suite,
                case_type,
                status,
                description,
                question,
                active_answer_id: new_answer_id,
                current_answer,
                answer_history: Value::Array(history),
                evidence,
                diagnostics,
                tags,
                timestamp: now,
            };
            if let Err(e) = state
                .store
                .commit_ops(actor_from_headers(&headers, "api"), Some(&target_scope), vec![op])
            {
                return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
            }
            mark_persisted_from_headers(&state, &headers);
            let saved = state.store.get_eval_case(&case_id).ok().flatten();
            state.emit("eval_updated", &case_id, None, None);
            Json(json!({ "ok": true, "eval_case": saved })).into_response()
        }
        "run" => {
            let mut case_ids = req.case_ids;
            if let Some(cid) = req
                .case_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if !case_ids.iter().any(|x| x.trim() == cid) {
                    case_ids.push(cid.to_string());
                }
            }
            let run_filter = EvalRunFilter {
                case_ids,
                source_memory_id: req.source_memory_id,
                tag: req.tag,
                scope: scope_filter,
                full_suite: req.full_suite,
                limit: req.limit,
                offset: req.offset,
            };
            match run_eval_suite(&state.store, &run_filter) {
                Ok(report) => {
                    state.emit("eval_ran", "suite", None, None);
                    Json(report).into_response()
                }
                Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
            }
        }
        other => err_resp(StatusCode::BAD_REQUEST, format!("unknown eval action: {}", other)),
    }
}

// ---- Layer 0 Cold Transcripts & Mode 0/1 Dreaming Engine ----

pub async fn list_transcripts(
    SpaceState(state): SpaceState,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let host = q.get("host").map(|s| s.as_str());
    let workstream_id = q.get("workstream_id").map(|s| s.as_str());
    let undreamed_only = q
        .get("undreamed_only")
        .map(|s| s == "true" || s == "1")
        .unwrap_or(false);
    let limit = q.get("limit").and_then(|s| s.parse().ok()).unwrap_or(50);
    let offset = q.get("offset").and_then(|s| s.parse().ok()).unwrap_or(0);
    match state
        .store
        .list_transcript_sessions(host, workstream_id, undreamed_only, limit, offset)
    {
        Ok((sessions, total)) => Json(json!({ "sessions": sessions, "total": total })).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

fn load_transcript_session_with_turns(
    state: &AppState,
    session_id: &str,
    from_turn: i64,
    limit: usize,
) -> anyhow::Result<Option<Value>> {
    let Some(session) = state.store.get_transcript_session(session_id)? else {
        return Ok(None);
    };
    let turns = state
        .store
        .read_transcript_turns(session_id, from_turn, limit)?;
    Ok(Some(json!({ "session": session, "turns": turns })))
}

pub async fn get_transcript_session(
    SpaceState(state): SpaceState,
    Path(session_id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let from_turn = q.get("from_turn").and_then(|s| s.parse().ok()).unwrap_or(0);
    let limit = q.get("limit").and_then(|s| s.parse().ok()).unwrap_or(40);
    let _ = crate::data_plane::hydrate_transcript_session_on_demand(&state.store, &session_id).await;
    match load_transcript_session_with_turns(&state, &session_id, from_turn, limit) {
        Ok(Some(val)) => Json(val).into_response(),
        Ok(None) => err_resp(
            StatusCode::NOT_FOUND,
            format!("transcript session not found: {}", session_id),
        ),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct IngestTranscriptBody {
    pub path: String,
    #[serde(default = "default_auto_host")]
    pub host: String,
    pub session_id: Option<String>,
    pub workstream_id: Option<String>,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub repo_root: String,
}

fn default_auto_host() -> String {
    "auto".into()
}

pub async fn ingest_transcript(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Json(req): Json<IngestTranscriptBody>,
) -> Response {
    let p = PathBuf::from(req.path.trim());
    let repo = if req.repo_root.trim().is_empty() {
        req.cwd.as_str()
    } else {
        req.repo_root.as_str()
    };
    match state.store.ingest_transcript_file(
        &p,
        &req.host,
        req.session_id.as_deref(),
        req.workstream_id.as_deref(),
        &req.cwd,
        repo,
        actor_from_headers(&headers, "transcript"),
    ) {
        Ok(report) => {
            if !report.skipped && report.new_turns > 0 {
                state.emit(
                    "transcript_ingested",
                    &report.session_id,
                    req.workstream_id,
                    None,
                );
            }
            Json(report).into_response()
        }
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct SearchTranscriptsBody {
    pub query: String,
    pub session_id: Option<String>,
    pub limit: Option<usize>,
}

pub async fn search_transcripts(
    SpaceState(state): SpaceState,
    Json(req): Json<SearchTranscriptsBody>,
) -> Response {
    let limit = req.limit.unwrap_or(20);
    match search_transcript_turns(&state.store, &req.query, req.session_id.as_deref(), limit) {
        Ok(hits) => Json(json!({ "hits": hits })).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn purge_transcript(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Path(session_id): Path<String>,
) -> Response {
    match crate::data_plane::purge_transcript_session_with_remote(
        &state.store,
        &session_id,
        actor_from_headers(&headers, "ui"),
    )
    .await
    {
        Ok(report) => {
            state.emit("transcript_purged", &session_id, None, None);
            Json(report).into_response()
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn get_dream_status(SpaceState(state): SpaceState) -> Response {
    match dream_status(&state) {
        Ok(st) => Json(st).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct DreamManageBody {
    pub action: String, // status | prepare | read_transcript | search_transcripts | complete | abort
    pub executor: Option<String>,
    #[serde(default)]
    pub force: bool,
    pub max_chars: Option<usize>,
    pub run_id: Option<String>,
    pub session_id: Option<String>,
    pub from_turn: Option<i64>,
    pub limit: Option<usize>,
    pub query: Option<String>,
    #[serde(default)]
    pub proposals: Vec<DreamProposalInput>,
    pub session_watermarks: Option<BTreeMap<String, i64>>,
    #[serde(default)]
    pub notes: String,
}

pub async fn dream_manage(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Json(req): Json<DreamManageBody>,
) -> Response {
    let actor = actor_from_headers(&headers, "dream");
    match req.action.as_str() {
        "status" => get_dream_status(SpaceState(state)).await,
        "probe" => Json(json!({
            "runners": crate::auto_dream::probe_system_headless_runners(),
        }))
        .into_response(),
        "prepare" => {
            let exec = req.executor.as_deref().unwrap_or("host-agent");
            match prepare_dream(&state, actor, exec, req.force, req.max_chars) {
                Ok(v) => Json(v).into_response(),
                Err(e) => {
                    let msg = e.to_string();
                    if msg.starts_with("CONFLICT:") {
                        err_resp(StatusCode::CONFLICT, msg)
                    } else {
                        err_resp(StatusCode::INTERNAL_SERVER_ERROR, msg)
                    }
                }
            }
        }
        "read_transcript" => {
            let Some(sid) = req.session_id.filter(|s| !s.trim().is_empty()) else {
                return err_resp(
                    StatusCode::BAD_REQUEST,
                    "session_id is required for read_transcript",
                );
            };
            let mut q = HashMap::new();
            if let Some(ft) = req.from_turn {
                q.insert("from_turn".into(), ft.to_string());
            }
            if let Some(lim) = req.limit {
                q.insert("limit".into(), lim.to_string());
            }
            get_transcript_session(SpaceState(state), Path(sid), Query(q)).await
        }
        "search_transcripts" => {
            let Some(query) = req.query.filter(|s| !s.trim().is_empty()) else {
                return err_resp(
                    StatusCode::BAD_REQUEST,
                    "query is required for search_transcripts",
                );
            };
            search_transcripts(
                SpaceState(state),
                Json(SearchTranscriptsBody {
                    query,
                    session_id: req.session_id,
                    limit: req.limit,
                }),
            )
            .await
        }
        "complete" => {
            let Some(run_id) = req.run_id.filter(|s| !s.trim().is_empty()) else {
                return err_resp(StatusCode::BAD_REQUEST, "run_id is required for complete");
            };
            match complete_dream(
                &state,
                actor,
                &run_id,
                req.proposals,
                req.session_watermarks,
                &req.notes,
            ) {
                Ok(v) => {
                    mark_persisted_from_headers(&state, &headers);
                    Json(v).into_response()
                }
                Err(e) => err_resp(StatusCode::BAD_REQUEST, e.to_string()),
            }
        }
        "abort" => {
            let Some(run_id) = req.run_id.filter(|s| !s.trim().is_empty()) else {
                return err_resp(StatusCode::BAD_REQUEST, "run_id is required for abort");
            };
            match abort_dream(&state, actor, &run_id, &req.notes) {
                Ok(v) => Json(v).into_response(),
                Err(e) => err_resp(StatusCode::BAD_REQUEST, e.to_string()),
            }
        }
        other => err_resp(StatusCode::BAD_REQUEST, format!("unknown dream action: {}", other)),
    }
}

// ---- Unified Fast Hook Handler (Claude Code / Codex / Antigravity) ----

fn is_ephemeral_scratch_path(path: &str) -> bool {
    let p = path.trim();
    p.starts_with("/tmp/")
        || p.starts_with("/private/tmp/")
        || p.starts_with("/var/folders/")
        || p.starts_with("/private/var/folders/")
        || p.contains("/scratch/")
}

fn count_numeric_markdown_table_rows(md: &str) -> usize {
    md.lines()
        .map(str::trim)
        .filter(|l| l.starts_with('|') && l.matches('|').count() >= 3)
        .filter(|l| !l.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ')))
        .filter(|l| l.chars().any(|c| c.is_ascii_digit()))
        .count()
}

fn format_data_discovery_nudge(
    candidates: &[AssetCandidateRecord],
    hints: &[String],
    existing_folders: &[String],
) -> String {
    let mut parts = vec![format!("[{} Data Discovery]", APP_NAME)];
    let (ephemeral, persistent): (Vec<_>, Vec<_>) = candidates
        .iter()
        .take(5)
        .partition(|c| is_ephemeral_scratch_path(&c.path));
    if !ephemeral.is_empty() {
        let items: Vec<String> = ephemeral
            .iter()
            .map(|c| format!("`{}` ({})", c.path, c.kind_hint))
            .collect();
        parts.push(format!(
            "Detected ephemeral structured output(s) in scratch/tmp (will NOT sync across machines): {} — persist into the active Workstream via `chaosfold data put @ws/<name> --file <path>` so future sessions/machines can SQL-query and diff versions, or dismiss via `chaosfold asset dismiss-candidate <path>`.",
            items.join("; ")
        ));
    }
    if !persistent.is_empty() {
        let items: Vec<String> = persistent
            .iter()
            .map(|c| {
                if c.suggested_virtual_path.is_empty() {
                    format!("`{}` ({})", c.path, c.kind_hint)
                } else {
                    format!(
                        "`{}` ({}, suggested folder: `{}`)",
                        c.path, c.kind_hint, c.suggested_virtual_path
                    )
                }
            })
            .collect();
        parts.push(format!(
            "Detected unindexed local/external data source(s): {}.",
            items.join("; ")
        ));
    }
    if !hints.is_empty() {
        parts.push(format!(
            "Detected external data access via user credentials/tools: {}.",
            hints.join(", ")
        ));
    }
    if !persistent.is_empty() || !hints.is_empty() {
        if !existing_folders.is_empty() {
            let preview: Vec<String> = existing_folders.iter().take(8).cloned().collect();
            parts.push(format!("Existing virtual folders: {}.", preview.join(", ")));
        }
        parts.push(
            "If these are reusable datasets/reports, run `chaosfold asset tree` and `chaosfold asset register <source_url> --virtual-path ... --title ... --description ... --when-to-use ...` to catalog them zero-copy in the Data Panel without moving files, or dismiss via `chaosfold asset dismiss-candidate <path>`.".to_string(),
        );
    }
    parts.join(" ")
}

fn drain_data_discovery_nudge(state: &AppState, session_id: &str) -> Option<String> {
    let candidates = state
        .store
        .list_unnudged_asset_candidates(Some(session_id), 5)
        .unwrap_or_default();
    let hints = state
        .store
        .take_session_external_hints(session_id)
        .unwrap_or_default();
    if candidates.is_empty() && hints.is_empty() {
        return None;
    }
    let paths: Vec<String> = candidates.iter().map(|c| c.path.clone()).collect();
    let _ = state.store.mark_asset_candidates_nudged(&paths);
    let folders = existing_virtual_folders(state);
    Some(format_data_discovery_nudge(&candidates, &hints, &folders))
}

fn drain_unlinked_dataset_view_nudge(state: &AppState, session_id: &str) -> Option<String> {
    let raw = state
        .store
        .take_session_unlinked_datasets(session_id)
        .unwrap_or_default();
    let unlinked = crate::view_handlers::filter_unlinked_dataset_uris(&state.store, raw);
    if unlinked.is_empty() {
        return None;
    }
    Some(crate::view_handlers::format_unlinked_dataset_view_nudge(
        session_id, &unlinked,
    ))
}

fn maybe_take_unbound_workstream_nudge(state: &AppState, session_id: &str) -> Option<String> {
    let sess = state.store.get_session(session_id).ok().flatten()?;
    if sess.bound_workstream_id.is_some()
        || sess.unbound_nudge_sent
        || sess.scope_id == DEFAULT_SCOPE_ID
        || !sess
            .touched_files
            .iter()
            .any(|f| kernel_store::is_repo_file_touch(f))
    {
        return None;
    }
    let _ = state.store.mark_session_unbound_nudge_sent(session_id);
    let recent = state
        .store
        .list_recent_workstreams_for_scope(&sess.scope_id, &sess.cwd, 3)
        .unwrap_or_default();
    let suggestion = if recent.is_empty() {
        format!(
            "No active workstream found in this repo scope — create one via `chaosfold ws create <slug> --title \"...\" --goal \"...\" --session-id {}` and track multi-step tasks with `chaosfold todo create`.",
            session_id
        )
    } else {
        let slugs: Vec<String> = recent.iter().map(|w| format!("`{}`", w.slug)).collect();
        let master_ids: Vec<&str> = recent.iter().map(|w| w.id.as_str()).collect();
        let ready_map =
            crate::workstream_dag::list_ready_planned_children_for_masters(&state.store, &master_ids);
        let mut ready_slugs: Vec<String> = recent
            .iter()
            .filter_map(|w| ready_map.get(&w.id))
            .flatten()
            .map(|s| format!("`{}`", s))
            .collect();
        ready_slugs.truncate(4);
        if ready_slugs.is_empty() {
            format!(
                "Active workstreams in this repo: {} — bind via `chaosfold ws bind <slug> --session-id {}`, or spawn a child sub-stream via `chaosfold ws create <sub_slug> --parent <master> [--depends-on ...] --session-id {}` (or create a standalone stream via `chaosfold ws create <slug> --session-id {}`) and track tasks with `chaosfold todo`.",
                slugs.join(", "),
                session_id,
                session_id,
                session_id
            )
        } else {
            format!(
                "Active workstreams in this repo: {} (ready planned sub-streams: {}) — claim via `chaosfold ws update <sub_slug> --status active --session-id {}`, bind via `chaosfold ws bind <slug> --session-id {}`, or spawn a child via `chaosfold ws create <sub_slug> --parent <master> --session-id {}`.",
                slugs.join(", "),
                ready_slugs.join(", "),
                session_id,
                session_id,
                session_id
            )
        }
    };
    Some(format!(
        "[{}] First repo file edit detected without a bound Workstream (session: `{}`). {}",
        APP_NAME, session_id, suggestion
    ))
}

fn collect_mid_session_nudges(
    state: &AppState,
    session_id: &str,
    scope_filter: &ScopeFilter,
) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(delta) = state
        .store
        .take_session_graph_delta_nudge(session_id, scope_filter, chrono::Utc::now())
        .ok()
        .flatten()
    {
        parts.push(delta);
    }
    if let Some(ws_nudge) = maybe_take_unbound_workstream_nudge(state, session_id) {
        parts.push(ws_nudge);
    }
    if let Some(data_nudge) = drain_data_discovery_nudge(state, session_id) {
        parts.push(data_nudge);
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n"))
    }
}

pub async fn handle_hook(
    SpaceState(state): SpaceState,
    Json(input): Json<NormalizedHookInput>,
) -> Response {
    let effective_cwd_owned = if is_non_project_path(std::path::Path::new(&input.cwd)) {
        String::new()
    } else {
        canonicalize_existing_cwd(&input.cwd)
    };
    let effective_cwd = effective_cwd_owned.as_str();
    let resolved_scope = input
        .scope_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            if effective_cwd.is_empty() {
                DEFAULT_SCOPE_ID.to_string()
            } else {
                resolve_project_scope(std::path::Path::new(effective_cwd), None).scope_id
            }
        });
    let sess_rec = state
        .store
        .upsert_session(
            &input.session_id,
            input.host.client_name(),
            effective_cwd,
            effective_cwd,
            &resolved_scope,
        )
        .ok();
    let is_cursor_remote_ssh = input.host == HostKind::Cursor
        && crate::daily_handlers::is_cursor_remote_ssh_hook_session(
            &input.session_id,
            &input.cwd,
            input.transcript_path.as_deref(),
        );
    let allow_hook_transcript_ingest = if is_cursor_remote_ssh {
        let probe_on = kernel_core::config::Config::load_or_default(state.registry.global_home())
            .transcripts
            .cursor_ssh_probe;
        probe_on
            && state
                .registry
                .verified_route_space_for_session(&input.session_id)
                .as_deref()
                == Some(state.space.as_str())
    } else {
        state
            .registry
            .record_session_route(&input.session_id, &state.space, effective_cwd);
        true
    };
    if let Some(tp) = input.transcript_path.as_deref().filter(|s| !s.trim().is_empty()) {
        let _ = state.store.set_session_transcript_path(
            &input.session_id,
            tp,
            input.event == HookEventKind::SessionStart,
        );
    }

    let scope_filter =
        build_scope_filter(&resolved_scope, state.store.config().scope_mode, None);

    match input.event {
        HookEventKind::SessionStart => {
            let _ = state
                .store
                .init_session_graph_watermark(&input.session_id, &now_utc_rfc3339());
            let bound_ws = sess_rec
                .as_ref()
                .filter(|_| !input.session_id.starts_with("hook-"))
                .and_then(|s| s.bound_workstream_id.as_deref())
                .and_then(|id| state.store.get_workstream_by_id_or_slug(id).ok().flatten());
            let hint_ws = if bound_ws.is_some() || effective_cwd.is_empty() {
                None
            } else {
                state
                    .store
                    .get_cwd_hint_workstream(effective_cwd)
                    .ok()
                    .flatten()
                    .filter(|w| scope_filter.matches(&w.scope_id))
            };
            let active_ws = bound_ws.as_ref().or(hint_ws.as_ref());
            let mut open_todos = active_ws
                .and_then(|w| {
                    state
                        .store
                        .list_todos(Some(&w.id), Some("open"), 5, &ScopeFilter::All)
                        .ok()
                })
                .unwrap_or_default();
            let init_keys = state.store.graph().init_keys_for_scope(&scope_filter);

            let mut lines = vec![format!("[{} Active Context]", APP_NAME)];
            if state.space != DEFAULT_SPACE_ID {
                lines.push(format!("- Active space: `{}`", state.space));
            }
            lines.push(format!(
                "- Active scope: `{}` (read view: {})",
                resolved_scope,
                scope_filter.display_label()
            ));
            lines.push(format!("- Session: `{}`", input.session_id));
            if let Some(ws) = &bound_ws {
                lines.push(format!(
                    "- Bound workstream (run `chaosfold ws status` to restore full state/next_steps): `{}` ({}) — goal: {}",
                    ws.slug,
                    ws.title,
                    ws.goal.chars().take(120).collect::<String>()
                ));
            } else if let Some(ws) = &hint_ws {
                lines.push(format!(
                    "- Recent workstream for this folder: `{}` ({}) — goal: {}",
                    ws.slug,
                    ws.title,
                    ws.goal.chars().take(120).collect::<String>()
                ));
            } else if resolved_scope != DEFAULT_SCOPE_ID {
                let scope_ws = state
                    .store
                    .list_recent_workstreams_for_scope(&resolved_scope, effective_cwd, 3)
                    .unwrap_or_default();
                if !scope_ws.is_empty() {
                    let master_ids: Vec<&str> = scope_ws.iter().map(|w| w.id.as_str()).collect();
                    let ready_map = crate::workstream_dag::list_ready_planned_children_for_masters(
                        &state.store,
                        &master_ids,
                    );
                    let preview: Vec<String> = scope_ws
                        .iter()
                        .map(|w| match ready_map.get(&w.id) {
                            Some(ready) => {
                                let r: Vec<String> =
                                    ready.iter().take(4).map(|s| format!("`{}`", s)).collect();
                                format!(
                                    "`{}` ({}; ready sub-streams: {})",
                                    w.slug,
                                    w.title,
                                    r.join(", ")
                                )
                            }
                            None => format!("`{}` ({})", w.slug, w.title),
                        })
                        .collect();
                    lines.push(format!(
                        "- Active workstreams for this repo/scope (bind via `chaosfold ws bind <slug>`, claim a ready sub-stream via `chaosfold ws update <sub_slug> --status active`, or branch a child via `chaosfold ws create <sub_slug> --parent <master> [--depends-on ...]`): {}",
                        preview.join(", ")
                    ));
                    let mut scope_todos = Vec::new();
                    for w in &scope_ws {
                        scope_todos.extend(
                            state
                                .store
                                .list_todos(Some(&w.id), Some("open"), 3, &scope_filter)
                                .unwrap_or_default(),
                        );
                    }
                    scope_todos.sort_by_key(|t| t.priority);
                    open_todos = scope_todos;
                }
            }
            if let Some(ws) = active_ws {
                let ws_cautions = collect_workstream_caution_lines(&state, ws);
                if !ws_cautions.is_empty() {
                    lines.push(format!("- Workstream cautions (`{}`):", ws.slug));
                    lines.extend(ws_cautions);
                }
                lines.extend(crate::workstream_dag::format_session_start_dag_lines(
                    &state.store,
                    ws,
                ));
                let ws_arts =
                    crate::data_handlers::list_workstream_structured_artifacts(&state.store, ws);
                if !ws_arts.is_empty() {
                    let preview: Vec<String> = ws_arts
                        .iter()
                        .take(5)
                        .map(|a| {
                            let sh = a["shorthand"].as_str().unwrap_or("");
                            let ver = a["version"].as_str().unwrap_or("v1");
                            let rows = a["row_count"].as_u64().unwrap_or(0);
                            let tbl = a["sql_table"].as_str().unwrap_or("");
                            if tbl.is_empty() {
                                format!("`{}` ({})", sh, ver)
                            } else {
                                format!("`{}` ({}, {} rows -> sql: `{}`)", sh, ver, rows, tbl)
                            }
                        })
                        .collect();
                    lines.push(format!(
                        "- Workstream structured data ({}, query via `chaosfold query sql` or hydrate via `chaosfold data get <uri> --materialize-path`): {}",
                        ws_arts.len(),
                        preview.join(", ")
                    ));
                }
            }
            let nav_views =
                crate::view_handlers::list_active_nav_views(&state.store, &scope_filter);
            if !nav_views.is_empty() {
                let mut nv_preview = Vec::new();
                for nv in nav_views.iter().take(6) {
                    let sh = nv["shorthand"].as_str().unwrap_or_default();
                    let st = nv["health_status"].as_str().unwrap_or_default();
                    nv_preview.push(format!("`{}` ({})", sh, st));
                }
                lines.push(format!(
                    "- Active Dynamic Views (nav, inspect/verify via `chaosfold view ls|get|check`): {}",
                    nv_preview.join(", ")
                ));
            }
            if !open_todos.is_empty() {
                let todo_preview: Vec<String> = open_todos
                    .iter()
                    .take(3)
                    .map(|t| format!("[P{}] {}", t.priority, t.title))
                    .collect();
                lines.push(format!("- Open todos: {}", todo_preview.join("; ")));
            }
            if !init_keys.is_empty() {
                let preview: Vec<String> = init_keys.iter().take(8).cloned().collect();
                lines.push(format!(
                    "- Memory Graph init_set ({} roots, run `chaosfold navigate` to inspect): {}",
                    init_keys.len(),
                    preview.join(", ")
                ));
            }
            let graph = state.store.graph();
            let hot_nodes = graph.recent_hot_nodes(
                &scope_filter,
                chrono::Utc::now().timestamp_millis(),
                72.0,
                4,
            );
            if !hot_nodes.is_empty() {
                let hot_preview: Vec<String> = hot_nodes
                    .iter()
                    .map(|n| format!("`{}` ({})", n.key, n.title))
                    .collect();
                lines.push(format!(
                    "- Recent hot memories (72h, run `chaosfold memory get <key>` to load): {}",
                    hot_preview.join(", ")
                ));
            }
            let orphan_keys = state.store.graph().unreachable_active_keys(&scope_filter);
            if !orphan_keys.is_empty() {
                lines.push(format!(
                    "- Unreachable memory islands: {} (attach via `chaosfold memory upsert <key> --parent <router_key>` or inspect via `chaosfold memory orphans`).",
                    orphan_keys.len()
                ));
            }
            let redlines = collect_session_start_redlines(&state, &scope_filter);
            if !redlines.is_empty() {
                lines.push("- Working redlines:".to_string());
                lines.extend(redlines);
            }
            lines.push(
                "- CLI workflow: run `chaosfold ws status` & `chaosfold navigate` at task start or after compaction; persist multi-step edits via `chaosfold ws update` + `chaosfold todo`, durable frameworks via `chaosfold memory upsert --parent <router_key>`, or ack casual Q&A via `chaosfold session ack --session-id <id>`.".to_string(),
            );
            if allow_hook_transcript_ingest {
                crate::daily_handlers::spawn_bg_transcript_ingest(
                    state.clone(),
                    input.transcript_path.clone(),
                    input.session_id.clone(),
                    input.host.client_name().to_string(),
                    effective_cwd.to_string(),
                    active_ws.map(|w| w.id.clone()),
                );
            }
            if let Some(ds) = dream_status(&state).ok().filter(|d| d.recommended) {
                lines.push(format!(
                    "- Dream backlog: {} undreamed session(s) ({} high-signal turn(s)). Run {} or `{} dream prepare` when ready.",
                    ds.undreamed_sessions,
                    ds.undreamed_signal_turns,
                    kernel_core::branding::DREAM_COMMAND,
                    kernel_core::branding::CLI_BIN
                ));
            }
            let stale_obs_cutoff = (chrono::Utc::now() - chrono::Duration::days(30))
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            let inbox_summary = state
                .store
                .inbox_learning_summary(&stale_obs_cutoff, &scope_filter)
                .unwrap_or_default();
            let actionable = inbox_summary.high_signal + inbox_summary.recent_observations;
            if actionable > 0 {
                let stale_note = if inbox_summary.stale_observations > 0 {
                    format!(
                        "; plus {} aged >30d observation(s) clearable via `chaosfold learning archive --type observation --before 30d`",
                        inbox_summary.stale_observations
                    )
                } else {
                    String::new()
                };
                lines.push(format!(
                    "- Pending Inbox learnings: {} actionable ({} correction/pitfall, {} recent observation{}). Inspect via `{4} learning list`, promote via `{4} memory upsert --promote-learning <id>`, archive noise via `{4} learning archive`, or consolidate via `{5}`.",
                    actionable,
                    inbox_summary.high_signal,
                    inbox_summary.recent_observations,
                    stale_note,
                    kernel_core::branding::CLI_BIN,
                    kernel_core::branding::DREAM_COMMAND
                ));
            } else if inbox_summary.stale_observations > 0 {
                lines.push(format!(
                    "- Aged Inbox observations (>30d): {} (run `chaosfold learning archive --type observation --before 30d --dry-run` to review and clear).",
                    inbox_summary.stale_observations
                ));
            }
            let pending_cands = state
                .store
                .list_asset_candidates(Some("pending"), 5)
                .unwrap_or_default();
            if !pending_cands.is_empty() {
                let preview: Vec<String> = pending_cands
                    .iter()
                    .take(3)
                    .map(|c| c.path.clone())
                    .collect();
                lines.push(format!(
                    "- Unindexed data candidates ({}): {} — run `chaosfold asset candidates` to register zero-copy or dismiss.",
                    pending_cands.len(),
                    preview.join(", ")
                ));
            }
            let decision = HookDaemonDecision {
                inject_context: Some(lines.join("\n")),
                reminder: None,
                touched_count: 0,
            };
            Json(decision).into_response()
        }
        HookEventKind::PreInvocation | HookEventKind::UserPromptSubmit => {
            let nudge = collect_mid_session_nudges(&state, &input.session_id, &scope_filter);
            Json(HookDaemonDecision {
                inject_context: nudge,
                reminder: None,
                touched_count: 0,
            })
            .into_response()
        }
        HookEventKind::PostToolUse => {
            let folders = existing_virtual_folders(&state);
            let effective_touch = if input.is_read_only {
                ToolTouchKind::None
            } else {
                input.touch_kind
            };
            if let Some(target) = &input.touched_target {
                match effective_touch {
                    ToolTouchKind::Mutation => {
                        let _ = state.store.record_session_touch(&input.session_id, target);
                    }
                    ToolTouchKind::Exploration => {
                        let _ = state.store.record_session_exploration(&input.session_id);
                    }
                    ToolTouchKind::None => {}
                }
            }
            let scan_source = input
                .raw_command
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(|c| format!("cmd:{}", c))
                .or_else(|| input.touched_target.clone());
            let is_self_cli_cmd = input
                .raw_command
                .as_deref()
                .map(|c| {
                    let bin = kernel_core::branding::CLI_BIN;
                    c.contains(&format!("{} asset ", bin))
                        || c.contains(&format!("{} asset-register", bin))
                        || c.contains(&format!("{} hook ", bin))
                })
                .unwrap_or(false);
            let mut saw_cloud_url = false;
            if !is_self_cli_cmd {
                if let Some(src) = scan_source {
                    for raw_cand in extract_candidate_targets(&src, effective_cwd) {
                        if let Some(cand) = evaluate_data_candidate_async(&raw_cand, true).await {
                            saw_cloud_url |= cand.kind_hint == "cloud_ref";
                            if state
                                .store
                                .find_asset_by_source_or_prefix(&cand.path)
                                .ok()
                                .flatten()
                                .is_none()
                            {
                                let suggested = suggest_virtual_path(
                                    &cand.path,
                                    &cand.kind_hint,
                                    &[],
                                    &folders,
                                );
                                let _ = state.store.record_asset_candidate(
                                    &cand.path,
                                    &cand.kind_hint,
                                    &cand.ext,
                                    cand.byte_size,
                                    &input.session_id,
                                    effective_cwd,
                                    &suggested,
                                );
                            }
                        }
                    }
                }
                if !saw_cloud_url {
                    if let Some(raw_cmd) =
                        input.raw_command.as_deref().filter(|s| !s.trim().is_empty())
                    {
                        for sig in detect_external_data_signals(raw_cmd) {
                            let _ = state
                                .store
                                .record_session_external_hint(&input.session_id, &sig);
                        }
                    }
                }
            }
            let inject_context =
                if matches!(input.host, HostKind::Claude | HostKind::Codex | HostKind::Cursor) {
                    collect_mid_session_nudges(&state, &input.session_id, &scope_filter)
                } else {
                    None
                };
            let touched = state
                .store
                .get_session(&input.session_id)
                .ok()
                .flatten()
                .map(|s| s.touched_files.len())
                .unwrap_or(0);
            Json(HookDaemonDecision {
                inject_context,
                reminder: None,
                touched_count: touched,
            })
            .into_response()
        }
        HookEventKind::Stop => {
            let _ = state.citations.flush(&state.store);
            let sess = state.store.get_session(&input.session_id).ok().flatten();
            let touched = sess.as_ref().map(|s| s.touched_files.len()).unwrap_or(0);
            let exploration = sess.as_ref().map(|s| s.exploration_count).unwrap_or(0);
            let last_reminded = sess
                .as_ref()
                .map(|s| s.last_reminded_touch_count)
                .unwrap_or(0);
            let has_repo_edits = sess
                .as_ref()
                .map(|s| {
                    s.touched_files
                        .iter()
                        .any(|f| kernel_store::is_repo_file_touch(f))
                })
                .unwrap_or(false);
            let is_unbound_project = resolved_scope != DEFAULT_SCOPE_ID
                && has_repo_edits
                && sess
                    .as_ref()
                    .and_then(|s| s.bound_workstream_id.as_ref())
                    .is_none();
            let recalled_conceptual: Vec<String> = sess
                .as_ref()
                .map(|s| s.recalled_conceptual_keys.clone())
                .unwrap_or_default();
            let prev_byte_off = sess
                .as_ref()
                .map(|s| s.chat_transcript_byte_off)
                .unwrap_or(0);
            let transcript_path = input
                .transcript_path
                .clone()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    sess.as_ref()
                        .map(|s| s.transcript_path.clone())
                        .filter(|s| !s.trim().is_empty())
                });
            let (chat_turns, chat_chars, chat_total, cooldown_until, saw_retraction) =
                if touched == 0 {
                    let live_cfg = state.store.live_config();
                    let (mut delta_chars, new_byte_off, retracted) = transcript_path
                        .as_deref()
                        .map(|tp| {
                            inspect_transcript_dialogue_delta_with_cues(
                                std::path::Path::new(tp),
                                prev_byte_off,
                                Some(&live_cfg.transcripts.custom_signal_cues),
                            )
                        })
                        .unwrap_or((0, prev_byte_off, false));
                    if delta_chars == 0 {
                        delta_chars = input.turn_chars.unwrap_or(0) as i64;
                    }
                    let (t, c, tot, cd) = state
                        .store
                        .advance_session_chat_density(&input.session_id, delta_chars, new_byte_off)
                        .unwrap_or((0, 0, 0, i64::MAX));
                    (t, c, tot, cd, retracted)
                } else {
                    (0, 0, 0, i64::MAX, false)
                };
            if allow_hook_transcript_ingest {
                crate::daily_handlers::spawn_bg_transcript_ingest(
                    state.clone(),
                    transcript_path,
                    input.session_id.clone(),
                    input.host.client_name().to_string(),
                    effective_cwd.to_string(),
                    sess.as_ref().and_then(|s| s.bound_workstream_id.clone()),
                );
            }
            let data_nudge = drain_data_discovery_nudge(&state, &input.session_id);
            let unlinked_view_nudge = drain_unlinked_dataset_view_nudge(&state, &input.session_id);
            let live_cfg = state.store.live_config();
            let stop_nudge = live_cfg.hooks.stop_nudge;
            let mut chunks = Vec::new();
            if !input.suppress_stop_nudge
                && stop_nudge != kernel_core::config::StopNudgeMode::Off
            {
                let strict_all = stop_nudge == kernel_core::config::StopNudgeMode::All;
                if touched > 0 {
                    if (touched as i64) > last_reminded {
                        let _ = state
                            .store
                            .set_session_last_reminded_touch_count(&input.session_id, touched as i64);
                        if is_unbound_project {
                            chunks.push(format!(
                                "[{}] This session modified {} project file(s) without a bound Workstream (session: `{}`). Bind/create a workstream (`chaosfold ws bind <slug>` or `chaosfold ws create <slug>`), update progress (`chaosfold ws update` / `chaosfold timeline log`, plus `chaosfold todo` for multi-step items), or run `chaosfold session ack --session-id {}` if nothing needs saving. Note: `--no-workstream` will NOT clear project file edits.",
                                APP_NAME, touched, input.session_id, input.session_id
                            ));
                        } else {
                            chunks.push(format!(
                                "[{}] This session modified {} item(s) since last persistence (session: `{}`). Project work -> `chaosfold ws update` / `chaosfold timeline log`; personal/conceptual memory -> `chaosfold memory upsert <key> --scope-id personal --parent <router_key>`; casual Q&A -> `chaosfold session ack --session-id {}`.",
                                APP_NAME, touched, input.session_id, input.session_id
                            ));
                        }
                    }
                } else if strict_all && exploration >= 5 {
                    let _ = state.store.clear_session_touches(&input.session_id);
                    chunks.push(format!(
                        "[{}] Ran {} exploration/diagnostic command(s) without file edits (session: `{}`). Capture reusable findings via `chaosfold learning capture` or `chaosfold memory upsert <key> --scope-id personal --parent <router_key>`, or run `chaosfold session ack --session-id {}` if nothing needs saving.",
                        APP_NAME, exploration, input.session_id, input.session_id
                    ));
                } else if !recalled_conceptual.is_empty()
                    && saw_retraction
                    && chat_turns >= 1
                    && chat_total >= cooldown_until
                {
                    let _ = state
                        .store
                        .set_session_chat_cooldown(&input.session_id, chat_total + 5);
                    chunks.push(format!(
                        "[{}] Detected an explicit conclusion retraction/revision after touching memory ({}) without updating it (session: `{}`). Patch the affected memory in this turn via `chaosfold memory upsert <key>` so contradicted conclusions do not remain verified, or run `chaosfold session ack --session-id {}` if existing memories remain accurate.",
                        APP_NAME,
                        recalled_conceptual.join(", "),
                        input.session_id,
                        input.session_id
                    ));
                } else if strict_all {
                    let deep_chat_ready = (chat_turns >= 3 && chat_chars >= 2500)
                        || (chat_turns >= 2 && chat_chars >= 4000)
                        || (!recalled_conceptual.is_empty()
                            && chat_turns >= 2
                            && chat_chars >= 2500);
                    if deep_chat_ready && chat_total >= cooldown_until {
                        let _ = state
                            .store
                            .set_session_chat_cooldown(&input.session_id, chat_total + 5);
                        let recall_hint =
                            format_recalled_memory_hint(&state, &recalled_conceptual);
                        chunks.push(format!(
                            "[{}] {} substantial discussion turns (~{} chars) without capture (session: `{}`). If reusable mental models, frameworks, or decisions emerged, distill via `chaosfold memory upsert <key> --scope-id personal --freshness conceptual --parent <router_key>` (or run `chaosfold session ack --session-id {}` if casual Q&A).{}",
                            APP_NAME, chat_turns, chat_chars, input.session_id, input.session_id, recall_hint
                        ));
                    }
                }
                if let Some(dn) = data_nudge {
                    chunks.push(dn);
                }
                if let Some(vn) = unlinked_view_nudge {
                    chunks.push(vn);
                }
            }
            if chunks.is_empty() {
                let allow_desktop_nudge = !input.suppress_stop_nudge
                    && stop_nudge == kernel_core::config::StopNudgeMode::All;
                let runners = crate::auto_dream::resolve_configured_headless_runners(
                    &live_cfg.dream,
                );
                if !runners.is_empty() || allow_desktop_nudge {
                    let scope_filter =
                        build_scope_filter(&resolved_scope, state.store.config().scope_mode, None);
                    let now_ms = chrono::Utc::now().timestamp_millis();
                    match crate::auto_dream::evaluate_auto_dream_ladder(
                        &state,
                        &scope_filter,
                        &runners,
                        now_ms,
                    ) {
                        crate::auto_dream::AutoDreamDecision::BackgroundRunner(runner) => {
                            if state.cue_tracker.should_emit_taxonomy_nudge(
                                "__bg_dream__",
                                now_ms,
                                crate::auto_dream::AUTO_DREAM_COOLDOWN_MS,
                            ) {
                                crate::auto_dream::spawn_background_auto_dream(
                                    state.registry.global_home().to_path_buf(),
                                    runner,
                                );
                            }
                        }
                        crate::auto_dream::AutoDreamDecision::DesktopStopMicroTaxonomy(msg) => {
                            chunks.push(msg);
                        }
                        crate::auto_dream::AutoDreamDecision::Noop(_) => {}
                    }
                }
            }
            let reminder = if chunks.is_empty() {
                None
            } else {
                Some(chunks.join("\n"))
            };
            Json(HookDaemonDecision {
                inject_context: None,
                reminder,
                touched_count: touched,
            })
            .into_response()
        }
    }
}

// ---- Multi-Machine Sync (Control Plane) ----

pub async fn sync_status(SpaceState(state): SpaceState) -> Response {
    Json(state.sync.snapshot(&state.store)).into_response()
}

#[derive(Deserialize)]
pub struct SyncNowBody {
    #[serde(default = "default_sync_force")]
    pub force: bool,
}

fn default_sync_force() -> bool {
    true
}

pub async fn sync_now(
    SpaceState(state): SpaceState,
    body: Option<Json<SyncNowBody>>,
) -> Response {
    let force = body.map(|b| b.force).unwrap_or(true);
    if force {
        let _ = state.citations.flush(&state.store);
    }
    match state.trigger_sync(force).await {
        Ok(report) => {
            let cfg = state.store.live_config();
            let dp_report = match crate::data_plane::auto_data_plane_sync_request(&cfg) {
                Some(dp_req) => state
                    .data_plane
                    .sync(state.store.clone(), dp_req)
                    .await
                    .ok(),
                None => None,
            };
            Json(json!({
                "ok": true,
                "report": report,
                "data_plane": dp_report,
                "status": state.sync.snapshot(&state.store),
            }))
            .into_response()
        }
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

#[derive(Deserialize, Default)]
pub struct SyncCompactBody {
    #[serde(default)]
    pub local_only: bool,
    #[serde(default)]
    pub prune_now: bool,
}

fn classify_sync_compact_error_status(msg: &str) -> StatusCode {
    let lower = msg.to_ascii_lowercase();
    if lower.contains("unsupported sync backend")
        || lower.contains("sync is disabled")
        || lower.contains("not configured")
        || lower.contains("mismatch")
        || lower.contains("invalid")
    {
        StatusCode::BAD_REQUEST
    } else {
        StatusCode::INTERNAL_SERVER_ERROR
    }
}

pub async fn sync_compact(
    SpaceState(state): SpaceState,
    body: axum::body::Bytes,
) -> Response {
    let req: SyncCompactBody = if body.iter().all(|b| b.is_ascii_whitespace()) {
        SyncCompactBody::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(parsed) => parsed,
            Err(e) => {
                return err_resp(
                    StatusCode::BAD_REQUEST,
                    format!("invalid compact request JSON: {}", e),
                );
            }
        }
    };
    match state.trigger_compact(req.local_only, req.prune_now).await {
        Ok(report) => Json(json!({
            "ok": true,
            "report": report,
            "status": state.sync.snapshot(&state.store),
        }))
        .into_response(),
        Err(e) => {
            let msg = e.to_string();
            err_resp(classify_sync_compact_error_status(&msg), msg)
        }
    }
}

// ---- L3 Bounded Disk Cache & Personal Data Plane ----

pub async fn cache_status(SpaceState(state): SpaceState) -> Response {
    let max_bytes = state.store.live_config().data_plane.max_cache_bytes();
    json_or_500(state.hydrated_cache.status(&state.store, max_bytes))
}

#[derive(Deserialize)]
pub struct CachePinBody {
    pub target: String,
    #[serde(default = "default_sync_force")]
    pub pinned: bool,
}

pub async fn cache_pin(SpaceState(state): SpaceState, Json(body): Json<CachePinBody>) -> Response {
    let target = body.target.trim();
    if target.is_empty() {
        return err_resp(StatusCode::BAD_REQUEST, "target is required");
    }
    json_or_500(
        state
            .hydrated_cache
            .set_pin(&state.store, target, body.pinned)
            .map(|updated| {
                json!({
                    "ok": true,
                    "target": target,
                    "pinned": body.pinned,
                    "updated": updated,
                })
            }),
    )
}

#[derive(Deserialize, Default)]
pub struct CachePruneBody {
    #[serde(default)]
    pub force_unpinned: bool,
}

pub async fn cache_prune(
    SpaceState(state): SpaceState,
    body: Option<Json<CachePruneBody>>,
) -> Response {
    let force_unpinned = body.map(|b| b.force_unpinned).unwrap_or(false);
    let max_bytes = state.store.live_config().data_plane.max_cache_bytes();
    json_or_500(
        state
            .hydrated_cache
            .prune(&state.store, max_bytes, force_unpinned),
    )
}

pub async fn data_plane_status(SpaceState(state): SpaceState) -> Response {
    json_or_500(state.data_plane.status(&state.store))
}

pub async fn data_plane_sync(
    SpaceState(state): SpaceState,
    body: Option<Json<DataPlaneSyncRequest>>,
) -> Response {
    let req = body.map(|b| b.0).unwrap_or_default();
    match state.data_plane.sync(state.store.clone(), req).await {
        Ok(report) => {
            if report.transcripts_pushed > 0
                || report.transcripts_hydrated > 0
                || report.tables_pushed > 0
                || report.tables_pulled > 0
                || report.todo_images_pushed > 0
                || report.todo_images_hydrated > 0
            {
                state.emit(
                    "data_plane_synced",
                    &state.store.replica().replica_id,
                    None,
                    None,
                );
            }
            let status = state.data_plane.status(&state.store).ok();
            let ok = !report.incomplete;
            Json(json!({
                "ok": ok,
                "report": report,
                "status": status,
            }))
            .into_response()
        }
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e.to_string()),
    }
}
