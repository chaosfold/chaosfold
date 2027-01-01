use super::request_ctx::{
    control_plane_err_resp, err_resp, reconcile_query_scope, DaemonRequestContext,
};
use crate::dream::{abort_dream, complete_dream, dream_status, prepare_dream, DreamProposalInput};
use crate::state::{AppState, SpaceState};
use axum::extract::{Path, Query};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_app::common::{CallerReadCap, CallerScopeCap, ControlPlaneError, RequestFacts, ScopePreset};
use kernel_core::ops::ActorRef;
use kernel_search::search_transcript_turns_scoped;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

pub async fn list_transcripts(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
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
    let cap = match req_ctx
        .resolve_scope_cap(
            &state,
            ScopePreset::CollectionRead,
            q.get("scope").map(|s| s.as_str()),
        )
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let scope_filter = cap.read_filter();
    match state.store.list_transcript_sessions_scoped(
        host,
        workstream_id,
        undreamed_only,
        &scope_filter,
        limit,
        offset,
    ) {
        Ok((sessions, total)) => {
            Json(json!({ "sessions": sessions, "total": total })).into_response()
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

fn load_transcript_session_with_turns(
    state: &AppState,
    eff_cap: &CallerReadCap,
    session_id: &str,
    from_turn: i64,
    limit: usize,
) -> Result<Option<Value>, ControlPlaneError> {
    let Some(session) = state
        .store
        .get_transcript_session(session_id)
        .map_err(|e| ControlPlaneError::Internal(e.to_string()))?
    else {
        return Ok(None);
    };
    if session.purged {
        return Ok(None);
    }
    eff_cap.ensure_entity_in_scope(
        &state.store,
        "transcript session",
        &session.session_id,
        &session.scope_id,
    )?;
    let turns = state
        .store
        .read_transcript_turns(session_id, from_turn, limit)
        .map_err(|e| ControlPlaneError::Internal(e.to_string()))?;
    Ok(Some(json!({ "session": session, "turns": turns })))
}

pub async fn get_transcript_session(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Path(session_id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let req_scope = match reconcile_query_scope(&q) {
        Ok(s) => s,
        Err(resp) => return *resp,
    };
    let cap = match req_ctx
        .resolve_scope_cap(&state, ScopePreset::CollectionRead, req_scope.as_deref())
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let eff_cap = match cap.effective_authority_cap(&state.store) {
        Ok(c) => c,
        Err(err) => return control_plane_err_resp(err),
    };
    // Authorize before on-demand cloud hydration so unauthorized callers cannot trigger remote fetches.
    match state.store.get_transcript_session(&session_id) {
        Ok(Some(sess)) if !sess.purged => {
            if let Err(err) = eff_cap.ensure_entity_in_scope(
                &state.store,
                "transcript session",
                &sess.session_id,
                &sess.scope_id,
            ) {
                return control_plane_err_resp(err);
            }
        }
        Ok(_) => {}
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
    let from_turn = q.get("from_turn").and_then(|s| s.parse().ok()).unwrap_or(0);
    let limit = q.get("limit").and_then(|s| s.parse().ok()).unwrap_or(40);
    let _ = crate::data_plane::hydrate_transcript_session_on_demand(&state.store, &session_id).await;
    match load_transcript_session_with_turns(&state, &eff_cap, &session_id, from_turn, limit) {
        Ok(Some(val)) => Json(val).into_response(),
        Ok(None) => err_resp(
            StatusCode::NOT_FOUND,
            format!("transcript session not found: {}", session_id),
        ),
        Err(err) => control_plane_err_resp(err),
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

fn authorize_transcript_ingest(
    store: &kernel_store::Store,
    eff_cap: &CallerReadCap,
    req: &IngestTranscriptBody,
) -> Result<(), ControlPlaneError> {
    if let Some(ws_ref) = req.workstream_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(ws) = store
            .get_workstream_by_id_or_slug(ws_ref)
            .map_err(|e| ControlPlaneError::Internal(e.to_string()))?
        {
            eff_cap.ensure_entity_in_scope(store, "workstream", &ws.slug, &ws.scope_id)?;
        }
    }
    if let Some(sid) = req.session_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(sess) = store
            .get_session(sid)
            .map_err(|e| ControlPlaneError::Internal(e.to_string()))?
        {
            eff_cap.ensure_entity_in_scope(store, "session", sid, &sess.scope_id)?;
        }
        if let Some(ts) = store
            .get_transcript_session(sid)
            .map_err(|e| ControlPlaneError::Internal(e.to_string()))?
        {
            eff_cap.ensure_entity_in_scope(store, "transcript session", sid, &ts.scope_id)?;
        }
    }
    for candidate_dir in [req.repo_root.trim(), req.cwd.trim()] {
        if candidate_dir.is_empty() {
            continue;
        }
        let derived = CallerScopeCap::derive(
            store,
            &RequestFacts {
                header_cwd: Some(candidate_dir.to_string()),
                ..RequestFacts::default()
            },
            ScopePreset::ScopedAction,
            None,
        )?;
        eff_cap.ensure_entity_in_scope(
            store,
            "transcript repository",
            candidate_dir,
            derived.active_scope(),
        )?;
    }
    Ok(())
}

pub async fn ingest_transcript(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Json(req): Json<IngestTranscriptBody>,
) -> Response {
    let cap = match req_ctx
        .resolve_scope_cap(&state, ScopePreset::ScopedAction, None)
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let eff_cap = match cap.effective_authority_cap(&state.store) {
        Ok(c) => c,
        Err(err) => return control_plane_err_resp(err),
    };
    let actor = req_ctx.actor("transcript");
    let state_bg = state.clone();
    let ws_for_emit = req.workstream_id.clone();
    let res = tokio::task::spawn_blocking(move || {
        authorize_transcript_ingest(&state_bg.store, &eff_cap, &req)?;
        let p = PathBuf::from(req.path.trim());
        let repo = if req.repo_root.trim().is_empty() {
            req.cwd.as_str()
        } else {
            req.repo_root.as_str()
        };
        let report = state_bg
            .store
            .ingest_transcript_file_scoped(
                kernel_store::TranscriptIngestInput {
                    source_path: &p,
                    host_hint: &req.host,
                    session_id_override: req.session_id.as_deref(),
                    workstream_id: req.workstream_id.as_deref(),
                    cwd: &req.cwd,
                    repo_root: repo,
                    actor,
                },
                eff_cap.filter(),
            )
            .map_err(|e| {
                if matches!(
                    e.downcast_ref::<kernel_core::error::CoreError>(),
                    Some(kernel_core::error::CoreError::Forbidden(_))
                ) {
                    ControlPlaneError::from_commit_error(e, Value::Null)
                } else {
                    ControlPlaneError::BadRequest(e.to_string())
                }
            })?;
        if !report.skipped && report.new_turns > 0 {
            state_bg.emit("transcript_ingested", &report.session_id, ws_for_emit, None);
        }
        Ok::<_, ControlPlaneError>(report)
    })
    .await;
    match res {
        Ok(Ok(report)) => Json(report).into_response(),
        Ok(Err(err)) => control_plane_err_resp(err),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct SearchTranscriptsBody {
    pub query: String,
    pub session_id: Option<String>,
    pub limit: Option<usize>,
    pub scope: Option<String>,
}

pub async fn search_transcripts(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Json(req): Json<SearchTranscriptsBody>,
) -> Response {
    let limit = req.limit.unwrap_or(20);
    let cap = match req_ctx
        .resolve_scope_cap(&state, ScopePreset::CollectionRead, req.scope.as_deref())
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let eff_cap = match cap.effective_authority_cap(&state.store) {
        Ok(c) => c,
        Err(err) => return control_plane_err_resp(err),
    };
    match search_transcript_turns_scoped(
        &state.store,
        &req.query,
        req.session_id.as_deref(),
        eff_cap.filter(),
        limit,
    ) {
        Ok(hits) => Json(json!({ "hits": hits })).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn purge_transcript(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Path(session_id): Path<String>,
) -> Response {
    let cap = match req_ctx
        .resolve_scope_cap(&state, ScopePreset::ScopedAction, None)
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let eff_cap = match cap.effective_authority_cap(&state.store) {
        Ok(c) => c,
        Err(err) => return control_plane_err_resp(err),
    };
    match state.store.get_transcript_session(&session_id) {
        Ok(Some(sess)) => {
            if let Err(err) = eff_cap.ensure_entity_in_scope(
                &state.store,
                "transcript session",
                &sess.session_id,
                &sess.scope_id,
            ) {
                return control_plane_err_resp(err);
            }
        }
        Ok(None) => {}
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
    match state
        .data_plane
        .purge_transcript_session(
            state.store.clone(),
            &session_id,
            req_ctx.actor("ui"),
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
    pub notes: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
}

fn dream_action_prepare(state: &AppState, actor: ActorRef, req: &DreamManageBody) -> Response {
    let exec = req.executor.as_deref().unwrap_or("host-agent");
    match prepare_dream(state, actor, exec, req.force, req.max_chars) {
        Ok(v) => Json(v).into_response(),
        Err(e) => control_plane_err_resp(ControlPlaneError::from_commit_error(e, Value::Null)),
    }
}

async fn dream_action_read_transcript(
    state: AppState,
    req_ctx: DaemonRequestContext,
    req: DreamManageBody,
) -> Response {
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
    if let Some(sc) = req.scope {
        q.insert("scope".into(), sc);
    }
    get_transcript_session(SpaceState(state), req_ctx, Path(sid), Query(q)).await
}

async fn dream_action_search_transcripts(
    state: AppState,
    req_ctx: DaemonRequestContext,
    req: DreamManageBody,
) -> Response {
    let Some(query) = req.query.filter(|s| !s.trim().is_empty()) else {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "query is required for search_transcripts",
        );
    };
    search_transcripts(
        SpaceState(state),
        req_ctx,
        Json(SearchTranscriptsBody {
            query,
            session_id: req.session_id,
            limit: req.limit,
            scope: req.scope,
        }),
    )
    .await
}

fn dream_action_complete(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    actor: ActorRef,
    req: DreamManageBody,
) -> Response {
    let Some(run_id) = req.run_id.filter(|s| !s.trim().is_empty()) else {
        return err_resp(StatusCode::BAD_REQUEST, "run_id is required for complete");
    };
    match complete_dream(
        state,
        actor,
        &run_id,
        req.proposals,
        req.session_watermarks,
        req.notes.as_deref().unwrap_or(""),
    ) {
        Ok(v) => {
            req_ctx.mark_persisted(state);
            Json(v).into_response()
        }
        Err(e) => control_plane_err_resp(ControlPlaneError::from_commit_error(e, Value::Null)),
    }
}

pub async fn dream_manage(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Json(req): Json<DreamManageBody>,
) -> Response {
    let actor = req_ctx.actor("dream");
    match req.action.as_str() {
        "status" => get_dream_status(SpaceState(state)).await,
        "probe" => Json(json!({
            "runners": crate::auto_dream::probe_system_headless_runners(),
        }))
        .into_response(),
        "prepare" => dream_action_prepare(&state, actor, &req),
        "read_transcript" => dream_action_read_transcript(state, req_ctx, req).await,
        "search_transcripts" => dream_action_search_transcripts(state, req_ctx, req).await,
        "complete" => dream_action_complete(&state, &req_ctx, actor, req),
        "abort" => {
            let Some(run_id) = req.run_id.filter(|s| !s.trim().is_empty()) else {
                return err_resp(StatusCode::BAD_REQUEST, "run_id is required for abort");
            };
            match abort_dream(&state, actor, &run_id, req.notes.as_deref().unwrap_or("")) {
                Ok(v) => Json(v).into_response(),
                Err(e) => {
                    control_plane_err_resp(ControlPlaneError::from_commit_error(e, Value::Null))
                }
            }
        }
        other => err_resp(
            StatusCode::BAD_REQUEST,
            format!("unknown dream action: {}", other),
        ),
    }
}
