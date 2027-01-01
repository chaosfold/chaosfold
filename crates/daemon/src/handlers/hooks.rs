use super::assets::existing_virtual_folders;
use super::request_ctx::canonicalize_existing_cwd;
use super::hooks_start_tool::{handle_hook_post_tool_use, handle_hook_session_start};
use super::hooks_stop::handle_hook_stop;
use crate::state::{AppState, SpaceState};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_core::branding::{APP_NAME, DEFAULT_SCOPE_ID};
use kernel_core::models::{AssetCandidateRecord, SessionRecord};
use kernel_core::scope::{
    build_scope_filter, is_non_project_path, is_scope_filter_keyword,
    resolve_missing_workspace_scope, resolve_project_scope_for_cwd, CwdScopeError,
    CwdScopeResolution, ScopeFilter,
};
use kernel_hooks::{HookDaemonDecision, HookEventKind, HostKind, NormalizedHookInput};

pub(super) struct HookContext {
    pub effective_cwd: String,
    pub resolved_scope: String,
    pub scope_filter: ScopeFilter,
    pub sess_rec: Option<SessionRecord>,
    pub allow_hook_transcript_ingest: bool,
}

fn is_ephemeral_scratch_path(path: &str) -> bool {
    let p = path.trim();
    p.starts_with("/tmp/")
        || p.starts_with("/private/tmp/")
        || p.starts_with("/var/folders/")
        || p.starts_with("/private/var/folders/")
        || p.contains("/scratch/")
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

pub(super) fn drain_data_discovery_nudge(state: &AppState, session_id: &str) -> Option<String> {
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
    let scope_filter = state
        .store
        .get_session(session_id)
        .ok()
        .flatten()
        .map(|s| {
            state.store.resolve_scope_filter(build_scope_filter(
                &s.scope_id,
                state.store.live_config().scope_mode,
                None,
            ))
        })
        .unwrap_or(ScopeFilter::All);
    let folders = existing_virtual_folders(state, &scope_filter);
    Some(format_data_discovery_nudge(&candidates, &hints, &folders))
}

pub(super) fn drain_unlinked_dataset_view_nudge(
    state: &AppState,
    session_id: &str,
) -> Option<String> {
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

pub(super) fn collect_mid_session_nudges(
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

async fn resolve_hook_scope_id(
    state: &AppState,
    session_id: &str,
    explicit_scope_id: Option<&str>,
    effective_cwd: &str,
) -> String {
    let explicit_scope = explicit_scope_id
        .map(str::trim)
        .filter(|s| !s.is_empty() && !is_scope_filter_keyword(s))
        .map(ToString::to_string);
    let raw_scope = match explicit_scope {
        Some(s) => s,
        None if effective_cwd.is_empty() => DEFAULT_SCOPE_ID.to_string(),
        None => {
            let cwd_path = std::path::PathBuf::from(effective_cwd);
            let existing_session_scope = state
                .store
                .get_session(session_id)
                .ok()
                .flatten()
                .map(|s| s.scope_id)
                .filter(|s| !s.trim().is_empty() && !is_scope_filter_keyword(s));
            tokio::task::spawn_blocking(move || match resolve_project_scope_for_cwd(&cwd_path) {
                Ok(CwdScopeResolution::ProjectScope(resolved)) => resolved.scope_id,
                Ok(CwdScopeResolution::NonProjectPath) => DEFAULT_SCOPE_ID.to_string(),
                Err(CwdScopeError::Missing) => match resolve_missing_workspace_scope(&cwd_path) {
                    CwdScopeResolution::ProjectScope(resolved) => resolved.scope_id,
                    CwdScopeResolution::NonProjectPath => DEFAULT_SCOPE_ID.to_string(),
                },
                Err(CwdScopeError::GitProbeFailed(_)) | Err(CwdScopeError::Io(_)) => {
                    existing_session_scope.unwrap_or_else(|| DEFAULT_SCOPE_ID.to_string())
                }
                Err(_) => DEFAULT_SCOPE_ID.to_string(),
            })
            .await
            .unwrap_or_else(|_| DEFAULT_SCOPE_ID.to_string())
        }
    };
    kernel_app::common::WriteScopeTarget::from_candidate_or_fallback(
        &state.store,
        Some(&raw_scope),
        DEFAULT_SCOPE_ID,
    )
    .map(kernel_app::common::WriteScopeTarget::into_string)
    .unwrap_or_else(|_| DEFAULT_SCOPE_ID.to_string())
}

async fn prepare_hook_context(state: &AppState, input: &NormalizedHookInput) -> HookContext {
    let effective_cwd = if is_non_project_path(std::path::Path::new(&input.cwd)) {
        String::new()
    } else {
        canonicalize_existing_cwd(&input.cwd)
    };
    let resolved_scope = resolve_hook_scope_id(
        state,
        &input.session_id,
        input.scope_id.as_deref(),
        &effective_cwd,
    )
    .await;
    let sess_rec = state
        .store
        .upsert_session(
            &input.session_id,
            input.host.client_name(),
            &effective_cwd,
            &effective_cwd,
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
            .record_session_route(&input.session_id, &state.space, &effective_cwd);
        true
    };
    if let Some(tp) = input.transcript_path.as_deref().filter(|s| !s.trim().is_empty()) {
        let _ = state.store.set_session_transcript_path(
            &input.session_id,
            tp,
            input.event == HookEventKind::SessionStart,
        );
    }
    let scope_filter = state.store.resolve_scope_filter(build_scope_filter(
        &resolved_scope,
        state.store.live_config().scope_mode,
        None,
    ));
    HookContext {
        effective_cwd,
        resolved_scope,
        scope_filter,
        sess_rec,
        allow_hook_transcript_ingest,
    }
}

pub async fn handle_hook(
    SpaceState(state): SpaceState,
    Json(input): Json<NormalizedHookInput>,
) -> Response {
    let ctx = prepare_hook_context(&state, &input).await;
    match input.event {
        HookEventKind::SessionStart => handle_hook_session_start(&state, &ctx, &input),
        HookEventKind::PreInvocation | HookEventKind::UserPromptSubmit => {
            let nudge = collect_mid_session_nudges(&state, &input.session_id, &ctx.scope_filter);
            Json(HookDaemonDecision {
                inject_context: nudge,
                reminder: None,
                touched_count: 0,
            })
            .into_response()
        }
        HookEventKind::PostToolUse => handle_hook_post_tool_use(&state, &ctx, &input).await,
        HookEventKind::Stop => handle_hook_stop(&state, &ctx, &input),
    }
}
