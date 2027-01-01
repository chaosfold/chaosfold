use super::assets::existing_virtual_folders;
use super::hooks::{collect_mid_session_nudges, HookContext};
use super::memory_graph::collect_session_start_redlines;
use super::workstreams::collect_workstream_caution_lines;
use crate::candidates::{
    detect_external_data_signals, evaluate_data_candidate_async, extract_candidate_targets,
};
use crate::dream::dream_status;
use crate::state::AppState;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_core::branding::{APP_NAME, DEFAULT_SCOPE_ID, DEFAULT_SPACE_ID};
use kernel_core::models::{now_utc_rfc3339, suggest_virtual_path, Todo, Workstream};
use kernel_core::scope::ScopeFilter;
use kernel_hooks::{HookDaemonDecision, HostKind, NormalizedHookInput, ToolTouchKind};

fn append_workstream_start_lines(
    state: &AppState,
    ctx: &HookContext,
    bound_ws: Option<&Workstream>,
    hint_ws: Option<&Workstream>,
    open_todos: &mut Vec<Todo>,
    lines: &mut Vec<String>,
) {
    if let Some(ws) = bound_ws {
        lines.push(format!(
            "- Bound workstream (run `chaosfold ws status` to restore full state/next_steps): `{}` ({}) — goal: {}",
            ws.slug,
            ws.title,
            ws.goal.chars().take(120).collect::<String>()
        ));
    } else if let Some(ws) = hint_ws {
        lines.push(format!(
            "- Recent workstream for this folder: `{}` ({}) — goal: {}",
            ws.slug,
            ws.title,
            ws.goal.chars().take(120).collect::<String>()
        ));
    } else if ctx.resolved_scope != DEFAULT_SCOPE_ID {
        let scope_ws = state
            .store
            .list_recent_workstreams_for_scope(&ctx.resolved_scope, &ctx.effective_cwd, 3)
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
                        format!("`{}` ({}; ready sub-streams: {})", w.slug, w.title, r.join(", "))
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
                        .list_todos(Some(&w.id), Some("open"), 3, &ctx.scope_filter)
                        .unwrap_or_default(),
                );
            }
            scope_todos.sort_by_key(|t| t.priority);
            *open_todos = scope_todos;
        }
    }
}

fn append_active_ws_details_lines(
    state: &AppState,
    ws: &Workstream,
    scope_filter: &ScopeFilter,
    lines: &mut Vec<String>,
) {
    let ws_cautions = collect_workstream_caution_lines(state, ws);
    if !ws_cautions.is_empty() {
        lines.push(format!("- Workstream cautions (`{}`):", ws.slug));
        lines.extend(ws_cautions);
    }
    lines.extend(crate::workstream_dag::format_session_start_dag_lines(
        &state.store,
        ws,
    ));
    let ws_arts = crate::data_handlers::list_workstream_structured_artifacts(
        &state.store,
        ws,
        scope_filter,
    );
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

fn append_memory_and_nav_lines(
    state: &AppState,
    scope_filter: &ScopeFilter,
    open_todos: &[Todo],
    lines: &mut Vec<String>,
) {
    let nav_views = crate::view_handlers::list_active_nav_views(&state.store, scope_filter);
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
    let graph = state.store.graph();
    let init_keys = graph.init_keys_for_scope(scope_filter);
    if !init_keys.is_empty() {
        let preview: Vec<String> = init_keys.iter().take(8).cloned().collect();
        lines.push(format!(
            "- Memory Graph init_set ({} roots, run `chaosfold navigate` to inspect): {}",
            init_keys.len(),
            preview.join(", ")
        ));
    }
    let hot_nodes =
        graph.recent_hot_nodes(scope_filter, chrono::Utc::now().timestamp_millis(), 72.0, 4);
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
    let orphan_keys = graph.unreachable_active_keys(scope_filter);
    if !orphan_keys.is_empty() {
        lines.push(format!(
            "- Unreachable memory islands: {} (attach via `chaosfold memory upsert <key> --parent <router_key>` or inspect via `chaosfold memory orphans`).",
            orphan_keys.len()
        ));
    }
    let redlines = collect_session_start_redlines(state, scope_filter);
    if !redlines.is_empty() {
        lines.push("- Working redlines:".to_string());
        lines.extend(redlines);
    }
    lines.push(
        "- CLI workflow: run `chaosfold ws status` & `chaosfold navigate` at task start or after compaction; persist multi-step edits via `chaosfold ws update` + `chaosfold todo`, durable frameworks via `chaosfold memory upsert --parent <router_key>`, or ack casual Q&A via `chaosfold session ack --session-id <id>`.".to_string(),
    );
}

fn append_backlog_and_inbox_lines(
    state: &AppState,
    scope_filter: &ScopeFilter,
    lines: &mut Vec<String>,
) {
    if let Some(ds) = dream_status(state).ok().filter(|d| d.recommended) {
        lines.push(format!(
            "- Dream backlog: {} undreamed session(s) ({} high-signal turn(s)). Run {} or `{} dream prepare` when ready.",
            ds.undreamed_sessions,
            ds.undreamed_signal_turns,
            kernel_core::branding::DREAM_COMMAND,
            kernel_core::branding::CLI_BIN
        ));
    }
    let now_utc = chrono::Utc::now();
    let stale_obs_cutoff = kernel_core::models::checked_sub_days_utc(now_utc, 30)
        .unwrap_or(now_utc)
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let inbox_summary = state
        .store
        .inbox_learning_summary(&stale_obs_cutoff, scope_filter)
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
}

pub(super) fn handle_hook_session_start(
    state: &AppState,
    ctx: &HookContext,
    input: &NormalizedHookInput,
) -> Response {
    let _ = state
        .store
        .init_session_graph_watermark(&input.session_id, &now_utc_rfc3339());
    let bound_ws = ctx
        .sess_rec
        .as_ref()
        .filter(|_| !input.session_id.starts_with("hook-"))
        .and_then(|s| s.bound_workstream_id.as_deref())
        .and_then(|id| state.store.get_workstream_by_id_or_slug(id).ok().flatten());
    let hint_ws = if bound_ws.is_some() || ctx.effective_cwd.is_empty() {
        None
    } else {
        state
            .store
            .get_cwd_hint_workstream(&ctx.effective_cwd)
            .ok()
            .flatten()
            .filter(|w| ctx.scope_filter.matches(&w.scope_id))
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

    let mut lines = vec![format!("[{} Active Context]", APP_NAME)];
    if state.space != DEFAULT_SPACE_ID {
        lines.push(format!("- Active space: `{}`", state.space));
    }
    lines.push(format!(
        "- Active scope: `{}` (read view: {})",
        ctx.resolved_scope,
        ctx.scope_filter.display_label()
    ));
    lines.push(format!("- Session: `{}`", input.session_id));

    append_workstream_start_lines(
        state,
        ctx,
        bound_ws.as_ref(),
        hint_ws.as_ref(),
        &mut open_todos,
        &mut lines,
    );
    if let Some(ws) = active_ws {
        append_active_ws_details_lines(state, ws, &ctx.scope_filter, &mut lines);
    }
    append_memory_and_nav_lines(state, &ctx.scope_filter, &open_todos, &mut lines);

    if ctx.allow_hook_transcript_ingest {
        crate::daily_handlers::spawn_bg_transcript_ingest(
            state.clone(),
            input.transcript_path.clone(),
            input.session_id.clone(),
            input.host.client_name().to_string(),
            ctx.effective_cwd.clone(),
            active_ws.map(|w| w.id.clone()),
        );
    }
    append_backlog_and_inbox_lines(state, &ctx.scope_filter, &mut lines);

    Json(HookDaemonDecision {
        inject_context: Some(lines.join("\n")),
        reminder: None,
        touched_count: 0,
    })
    .into_response()
}

async fn scan_post_tool_candidates(
    state: &AppState,
    ctx: &HookContext,
    input: &NormalizedHookInput,
    folders: &[String],
) {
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
    if is_self_cli_cmd {
        return;
    }
    let mut saw_cloud_url = false;
    if let Some(src) = scan_source {
        for raw_cand in extract_candidate_targets(&src, &ctx.effective_cwd) {
            if let Some(cand) = evaluate_data_candidate_async(&raw_cand, true).await {
                saw_cloud_url |= cand.kind_hint == "cloud_ref";
                if state
                    .store
                    .find_asset_by_source_or_prefix(&cand.path)
                    .ok()
                    .flatten()
                    .is_none()
                {
                    let suggested =
                        suggest_virtual_path(&cand.path, &cand.kind_hint, &[], folders);
                    let _ = state.store.record_asset_candidate(&kernel_store::AssetCandidateInput { path: &cand.path, kind_hint: &cand.kind_hint, ext: &cand.ext, byte_size: cand.byte_size, session_id: &input.session_id, cwd: &ctx.effective_cwd, suggested_virtual_path: &suggested });
                }
            }
        }
    }
    if !saw_cloud_url {
        if let Some(raw_cmd) = input.raw_command.as_deref().filter(|s| !s.trim().is_empty()) {
            for sig in detect_external_data_signals(raw_cmd) {
                let _ = state
                    .store
                    .record_session_external_hint(&input.session_id, &sig);
            }
        }
    }
}

pub(super) async fn handle_hook_post_tool_use(
    state: &AppState,
    ctx: &HookContext,
    input: &NormalizedHookInput,
) -> Response {
    let folders = existing_virtual_folders(state, &ctx.scope_filter);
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
    scan_post_tool_candidates(state, ctx, input, &folders).await;
    let inject_context = if matches!(
        input.host,
        HostKind::Claude | HostKind::Codex | HostKind::Cursor
    ) {
        collect_mid_session_nudges(state, &input.session_id, &ctx.scope_filter)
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
