use super::request_ctx::{actor_from_headers, err_resp, mark_persisted_from_headers};
use crate::dream::{abort_dream, complete_dream, dream_status, prepare_dream, DreamProposalInput};
use crate::state::{AppState, SpaceState};
use axum::extract::{Path, Query};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_core::ops::ActorRef;
use kernel_search::search_transcript_turns;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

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
        Ok((sessions, total)) => {
            Json(json!({ "sessions": sessions, "total": total })).into_response()
        }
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
    if session.purged {
        return Ok(None);
    }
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
    match state.store.ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &p, host_hint: &req.host, session_id_override: req.session_id.as_deref(), workstream_id: req.workstream_id.as_deref(), cwd: &req.cwd, repo_root: repo, actor: actor_from_headers(&headers, "transcript") }) {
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
    match state
        .data_plane
        .purge_transcript_session(
            state.store.clone(),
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
    pub notes: Option<String>,
}

fn dream_action_prepare(state: &AppState, actor: ActorRef, req: &DreamManageBody) -> Response {
    let exec = req.executor.as_deref().unwrap_or("host-agent");
    match prepare_dream(state, actor, exec, req.force, req.max_chars) {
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

async fn dream_action_read_transcript(state: AppState, req: DreamManageBody) -> Response {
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

async fn dream_action_search_transcripts(state: AppState, req: DreamManageBody) -> Response {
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

fn dream_action_complete(
    state: &AppState,
    headers: &HeaderMap,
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
            mark_persisted_from_headers(state, headers);
            Json(v).into_response()
        }
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e.to_string()),
    }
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
        "prepare" => dream_action_prepare(&state, actor, &req),
        "read_transcript" => dream_action_read_transcript(state, req).await,
        "search_transcripts" => dream_action_search_transcripts(state, req).await,
        "complete" => dream_action_complete(&state, &headers, actor, req),
        "abort" => {
            let Some(run_id) = req.run_id.filter(|s| !s.trim().is_empty()) else {
                return err_resp(StatusCode::BAD_REQUEST, "run_id is required for abort");
            };
            match abort_dream(&state, actor, &run_id, req.notes.as_deref().unwrap_or("")) {
                Ok(v) => Json(v).into_response(),
                Err(e) => err_resp(StatusCode::BAD_REQUEST, e.to_string()),
            }
        }
        other => err_resp(
            StatusCode::BAD_REQUEST,
            format!("unknown dream action: {}", other),
        ),
    }
}
