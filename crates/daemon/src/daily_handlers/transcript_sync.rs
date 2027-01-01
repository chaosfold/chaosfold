use super::cursor::{discover_cursor_transcripts, CursorProbeConfig};
use super::discover::{
    discover_antigravity_transcripts, discover_claude_transcripts, discover_codex_transcripts,
    non_empty_opt, resolve_antigravity_brain_dir, resolve_claude_projects_dir,
    resolve_codex_sessions_dir, resolve_cursor_projects_dir, resolve_cursor_user_dir,
    LocalTranscriptCandidate,
};
use crate::handlers::DaemonRequestContext;
use crate::state::{AppState, SpaceState};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_core::branding::DEFAULT_SPACE_ID;
use kernel_core::config::Config;
use kernel_core::ops::ActorRef;
use serde::Deserialize;
use serde_json::json;
use std::path::{Path as FsPath, PathBuf};

/// Spawn non-blocking incremental Layer 0 transcript ingest from a hook event (`SessionStart` / `Stop`).
pub fn spawn_bg_transcript_ingest(
    state: AppState,
    transcript_path: Option<String>,
    session_id: String,
    host: String,
    cwd: String,
    workstream_id: Option<String>,
) {
    let Some(tp) = transcript_path.filter(|s| !s.trim().is_empty()) else {
        return;
    };
    let path_buf = PathBuf::from(&tp);
    if !path_buf.is_file() {
        return;
    }
    let registry = state.registry.clone();
    registry.spawn_background_task(async move {
        if state
            .registry
            .owner_space_for_session(&session_id)
            .is_some_and(|owner| owner != state.space)
        {
            return;
        }
        let actor = ActorRef {
            kind: "hook".into(),
            client: host,
            session_id: Some(session_id.clone()),
        };
        if let Some(rep) = state
            .store
            .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &path_buf, host_hint: "auto", session_id_override: Some(&session_id), workstream_id: workstream_id.as_deref(), cwd: &cwd, repo_root: &cwd, actor })
            .ok()
            .filter(|r| !r.skipped && r.new_turns > 0)
        {
            state.emit("transcript_ingested", &rep.session_id, workstream_id, None);
        }
    });
}

#[derive(Deserialize, Default)]
pub struct SyncLocalTranscriptsBody {
    pub brain_dir: Option<String>,
    pub codex_sessions_dir: Option<String>,
    pub claude_projects_dir: Option<String>,
    pub cursor_projects_dir: Option<String>,
    pub cursor_user_dir: Option<String>,
    pub ssh_probe: Option<bool>,
    pub ssh_timeout_ms: Option<u64>,
    pub ssh_negative_ttl_ms: Option<u64>,
}

/// `POST /api/v1/transcripts/sync-local`
/// Incrementally scans local Antigravity (`brain/`), Codex (`~/.codex/sessions`), Claude Code
/// (`~/.claude/projects`), and Cursor (`~/.cursor/projects` + Remote-SSH `state.vscdb` git probe)
/// transcripts and archives new turns into Layer 0 `transcript_sessions` with strict per-space
/// CWD & git-remote isolation.
pub async fn sync_local_transcripts(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    body: Option<Json<SyncLocalTranscriptsBody>>,
) -> Response {
    let req = body.map(|b| b.0).unwrap_or_default();
    let actor = req_ctx.actor("local_transcript_sync");
    let home = std::env::var("HOME").ok();
    let codex_home = std::env::var("CODEX_HOME").ok();
    let claude_home = std::env::var("CLAUDE_CONFIG_DIR").ok();
    let registry = state.registry.clone();
    let (status, result) = registry
        .spawn_blocking_tracked(move || {
            run_sync_local_transcripts_status(
                &state,
                actor,
                req,
                home.as_deref(),
                codex_home.as_deref(),
                claude_home.as_deref(),
            )
        })
        .await
        .expect("sync_local_transcripts blocking task");
    (status, Json(result)).into_response()
}

pub fn run_sync_local_transcripts(
    state: &AppState,
    headers: &HeaderMap,
    req: SyncLocalTranscriptsBody,
    home: Option<&str>,
    codex_home: Option<&str>,
    claude_home: Option<&str>,
) -> serde_json::Value {
    run_sync_local_transcripts_with_ssh_bin(state, headers, req, home, codex_home, claude_home, "ssh")
}

fn run_sync_local_transcripts_status(
    state: &AppState,
    actor: ActorRef,
    req: SyncLocalTranscriptsBody,
    home: Option<&str>,
    codex_home: Option<&str>,
    claude_home: Option<&str>,
) -> (axum::http::StatusCode, serde_json::Value) {
    let result = run_sync_local_transcripts_with_actor(
        state,
        actor,
        req,
        home,
        codex_home,
        claude_home,
        "ssh",
    );
    let status = if result.get("config_error").and_then(|v| v.as_bool()) == Some(true) {
        axum::http::StatusCode::INTERNAL_SERVER_ERROR
    } else {
        axum::http::StatusCode::OK
    };
    (status, result)
}

struct TranscriptSyncDirs {
    brain: PathBuf,
    codex: PathBuf,
    claude: PathBuf,
    cursor: PathBuf,
}

fn collect_sync_candidates(
    state: &AppState,
    cfg: &Config,
    req: &SyncLocalTranscriptsBody,
    home: Option<&str>,
    codex_home: Option<&str>,
    claude_home: Option<&str>,
    ssh_bin: &str,
) -> (TranscriptSyncDirs, Vec<LocalTranscriptCandidate>) {
    let brain_override = non_empty_opt(req.brain_dir.as_deref());
    let codex_override = non_empty_opt(req.codex_sessions_dir.as_deref());
    let claude_override = non_empty_opt(req.claude_projects_dir.as_deref());
    let cursor_override = non_empty_opt(req.cursor_projects_dir.as_deref());
    let cursor_user_override = non_empty_opt(req.cursor_user_dir.as_deref());
    let has_override = brain_override.is_some()
        || codex_override.is_some()
        || claude_override.is_some()
        || cursor_override.is_some();

    let dirs = TranscriptSyncDirs {
        brain: resolve_antigravity_brain_dir(brain_override, home),
        codex: resolve_codex_sessions_dir(codex_override, codex_home, home),
        claude: resolve_claude_projects_dir(claude_override, claude_home, home),
        cursor: resolve_cursor_projects_dir(cursor_override, home),
    };
    let cursor_user_dir = resolve_cursor_user_dir(cursor_user_override, cursor_override, home);
    let probe = CursorProbeConfig {
        enabled: req.ssh_probe.unwrap_or(cfg.transcripts.cursor_ssh_probe),
        ssh_bin: non_empty_opt(Some(ssh_bin)).unwrap_or("ssh"),
        timeout_ms: req.ssh_timeout_ms.unwrap_or(3_500).clamp(10, 10_000),
        negative_ttl_ms: req.ssh_negative_ttl_ms.unwrap_or(300_000),
    };

    let mut candidates = Vec::new();
    if !has_override || brain_override.is_some() {
        candidates.extend(discover_antigravity_transcripts(&dirs.brain));
    }
    if !has_override || codex_override.is_some() {
        candidates.extend(discover_codex_transcripts(&dirs.codex));
    }
    if !has_override || claude_override.is_some() {
        candidates.extend(discover_claude_transcripts(&dirs.claude));
    }
    if !has_override || cursor_override.is_some() {
        candidates.extend(discover_cursor_transcripts(
            state,
            &dirs.cursor,
            &cursor_user_dir,
            &probe,
        ));
    }
    (dirs, candidates)
}

fn resolve_candidate_owner_space(
    state: &AppState,
    cfg: &Config,
    cand: &LocalTranscriptCandidate,
) -> Option<String> {
    let cid = &cand.session_id;
    // Strict space ownership guard: never ingest conversations owned by another space,
    // never upload unprobed/unresolved Remote-SSH conversations, and when multiple isolated
    // spaces are configured, never silently fall back unattributed sessions into `default`.
    if cand.is_remote_ssh {
        if let Some(known) = state.registry.verified_route_space_for_session(cid) {
            Some(known)
        } else {
            let cwd_str = cand.embedded_cwd.as_deref().unwrap_or("");
            let resolved = kernel_core::space::resolve_space_for_cwd_and_remotes(
                state.registry.global_home(),
                cfg,
                FsPath::new(cwd_str),
                &cand.embedded_remotes,
            )
            .ok()?
            .space;
            state.registry.record_session_route(cid, &resolved, cwd_str);
            Some(resolved)
        }
    } else if let Some(known) = state.registry.owner_space_for_session(cid) {
        Some(known)
    } else if cand.embedded_cwd.is_some() || !cand.embedded_remotes.is_empty() {
        let cwd_path = FsPath::new(cand.embedded_cwd.as_deref().unwrap_or(""));
        kernel_core::space::resolve_space_for_cwd_and_remotes(
            state.registry.global_home(),
            cfg,
            cwd_path,
            &cand.embedded_remotes,
        )
        .ok()
        .map(|r| r.space)
    } else if cfg.spaces.is_empty() {
        Some(DEFAULT_SPACE_ID.to_string())
    } else {
        None
    }
}

#[derive(Default)]
struct SyncIngestStats {
    ingested_sessions: usize,
    new_turns_total: usize,
    skipped: usize,
    deferred_remote_sessions: usize,
    deferred_unattributed_sessions: usize,
    errors: Vec<String>,
}

fn ingest_sync_candidate(
    state: &AppState,
    cfg: &Config,
    actor: &ActorRef,
    cand: &LocalTranscriptCandidate,
    stats: &mut SyncIngestStats,
) {
    if cand.blocked_remote_ssh {
        stats.skipped += 1;
        stats.deferred_remote_sessions += 1;
        return;
    }
    let Some(owner_space) = resolve_candidate_owner_space(state, cfg, cand) else {
        stats.skipped += 1;
        stats.deferred_unattributed_sessions += 1;
        return;
    };
    if owner_space != state.space {
        stats.skipped += 1;
        return;
    }

    let cid = &cand.session_id;
    let sess_meta = state.store.get_session(cid).ok().flatten();
    let cwd = sess_meta
        .as_ref()
        .map(|s| s.cwd.clone())
        .filter(|s| !s.is_empty())
        .or_else(|| state.registry.session_cwd(cid))
        .or_else(|| cand.embedded_cwd.clone())
        .unwrap_or_default();
    let repo_root = sess_meta
        .as_ref()
        .map(|s| s.repo_root.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| cwd.clone());
    let ws_id = sess_meta.and_then(|s| s.bound_workstream_id);

    match state.store.ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &cand.file_path, host_hint: cand.host_hint, session_id_override: Some(cid), workstream_id: ws_id.as_deref(), cwd: &cwd, repo_root: &repo_root, actor: actor.clone() }) {
        Ok(rep) => {
            if rep.skipped || rep.new_turns == 0 {
                stats.skipped += 1;
            } else {
                if !cwd.is_empty() {
                    state
                        .registry
                        .record_session_route(cid, &state.space, &cwd);
                }
                stats.ingested_sessions += 1;
                stats.new_turns_total += rep.new_turns;
                state.emit("transcript_ingested", &rep.session_id, ws_id, None);
            }
        }
        Err(e) => stats.errors.push(format!("{}: {}", cid, e)),
    }
}

pub fn run_sync_local_transcripts_with_ssh_bin(
    state: &AppState,
    headers: &HeaderMap,
    req: SyncLocalTranscriptsBody,
    home: Option<&str>,
    codex_home: Option<&str>,
    claude_home: Option<&str>,
    ssh_bin: &str,
) -> serde_json::Value {
    let actor = DaemonRequestContext::from_headers(headers)
        .map(|ctx| ctx.actor("local_transcript_sync"))
        .unwrap_or_else(|_| ActorRef {
            kind: "agent".into(),
            client: "local_transcript_sync".into(),
            session_id: None,
        });
    run_sync_local_transcripts_with_actor(state, actor, req, home, codex_home, claude_home, ssh_bin)
}

fn run_sync_local_transcripts_with_actor(
    state: &AppState,
    actor: ActorRef,
    req: SyncLocalTranscriptsBody,
    home: Option<&str>,
    codex_home: Option<&str>,
    claude_home: Option<&str>,
    ssh_bin: &str,
) -> serde_json::Value {
    // Isolate Sandbox Demo daemons strictly from host coding-agent chat directories so
    // clicking "Sync Chats" during a demo can never import private host transcripts.
    if state.registry.is_demo_mode() {
        return json!({
            "ok": true,
            "demo_mode": true,
            "scanned": 0,
            "ingested_sessions": 0,
            "new_turns": 0,
            "skipped": 0,
            "deferred_remote_sessions": 0,
            "deferred_unattributed_sessions": 0,
            "errors": [],
        });
    }
    let cfg = match Config::load_strict(state.registry.global_home()) {
        Ok(cfg) => cfg,
        Err(err) => {
            return json!({
                "ok": false,
                "config_error": true,
                "error": err.to_string(),
                "scanned": 0,
                "ingested_sessions": 0,
                "new_turns": 0,
                "skipped": 0,
                "deferred_remote_sessions": 0,
                "deferred_unattributed_sessions": 0,
                "errors": [err.to_string()],
            });
        }
    };
    let (dirs, candidates) =
        collect_sync_candidates(state, &cfg, &req, home, codex_home, claude_home, ssh_bin);
    let mut stats = SyncIngestStats::default();
    for cand in &candidates {
        ingest_sync_candidate(state, &cfg, &actor, cand, &mut stats);
    }

    json!({
        "ok": stats.errors.is_empty(),
        "brain_dir": dirs.brain.to_string_lossy(),
        "codex_sessions_dir": dirs.codex.to_string_lossy(),
        "claude_projects_dir": dirs.claude.to_string_lossy(),
        "cursor_projects_dir": dirs.cursor.to_string_lossy(),
        "scanned": candidates.len(),
        "ingested_sessions": stats.ingested_sessions,
        "new_turns": stats.new_turns_total,
        "skipped": stats.skipped,
        "deferred_remote_sessions": stats.deferred_remote_sessions,
        "deferred_unattributed_sessions": stats.deferred_unattributed_sessions,
        "errors": stats.errors,
    })
}
