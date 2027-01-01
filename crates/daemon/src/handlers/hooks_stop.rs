use super::hooks::{
    drain_data_discovery_nudge, drain_unlinked_dataset_view_nudge, HookContext,
};
use super::memory_graph::format_recalled_memory_hint;
use crate::state::AppState;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_core::branding::{APP_NAME, DEFAULT_SCOPE_ID};
use kernel_core::config::{Config, StopNudgeMode};
use kernel_core::models::SessionRecord;
use kernel_core::scope::build_scope_filter;
use kernel_hooks::{HookDaemonDecision, NormalizedHookInput};
use kernel_store::transcript_parser::inspect_transcript_dialogue_delta_with_cues;

struct StopMetrics {
    touched: usize,
    exploration: i64,
    last_reminded: i64,
    is_unbound_project: bool,
    recalled_conceptual: Vec<String>,
    chat_turns: i64,
    chat_chars: i64,
    chat_total: i64,
    cooldown_until: i64,
    saw_retraction: bool,
}

fn compute_stop_chat_density(
    state: &AppState,
    input: &NormalizedHookInput,
    sess: Option<&SessionRecord>,
    touched: usize,
    transcript_path: Option<&str>,
) -> (i64, i64, i64, i64, bool) {
    if touched != 0 {
        return (0, 0, 0, i64::MAX, false);
    }
    let prev_byte_off = sess.map(|s| s.chat_transcript_byte_off).unwrap_or(0);
    let live_cfg = state.store.live_config();
    let (mut delta_chars, new_byte_off, retracted) = transcript_path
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
}

fn append_primary_stop_nudge(
    state: &AppState,
    input: &NormalizedHookInput,
    m: &StopMetrics,
    strict_all: bool,
    chunks: &mut Vec<String>,
) {
    if m.touched > 0 {
        if (m.touched as i64) > m.last_reminded {
            let _ = state
                .store
                .set_session_last_reminded_touch_count(&input.session_id, m.touched as i64);
            if m.is_unbound_project {
                chunks.push(format!(
                    "[{}] This session modified {} project file(s) without a bound Workstream (session: `{}`). Bind/create a workstream (`chaosfold ws bind <slug>` or `chaosfold ws create <slug>`), update progress (`chaosfold ws update` / `chaosfold timeline log`, plus `chaosfold todo` for multi-step items), or run `chaosfold session ack --session-id {}` if nothing needs saving. Note: `--no-workstream` will NOT clear project file edits.",
                    APP_NAME, m.touched, input.session_id, input.session_id
                ));
            } else {
                chunks.push(format!(
                    "[{}] This session modified {} item(s) since last persistence (session: `{}`). Project work -> `chaosfold ws update` / `chaosfold timeline log`; personal/conceptual memory -> `chaosfold memory upsert <key> --scope-id personal --parent <router_key>`; casual Q&A -> `chaosfold session ack --session-id {}`.",
                    APP_NAME, m.touched, input.session_id, input.session_id
                ));
            }
        }
    } else if strict_all && m.exploration >= 5 {
        let _ = state.store.clear_session_touches(&input.session_id);
        chunks.push(format!(
            "[{}] Ran {} exploration/diagnostic command(s) without file edits (session: `{}`). Capture reusable findings via `chaosfold learning capture` or `chaosfold memory upsert <key> --scope-id personal --parent <router_key>`, or run `chaosfold session ack --session-id {}` if nothing needs saving.",
            APP_NAME, m.exploration, input.session_id, input.session_id
        ));
    } else if !m.recalled_conceptual.is_empty()
        && m.saw_retraction
        && m.chat_turns >= 1
        && m.chat_total >= m.cooldown_until
    {
        let _ = state
            .store
            .set_session_chat_cooldown(&input.session_id, m.chat_total + 5);
        chunks.push(format!(
            "[{}] Detected an explicit conclusion retraction/revision after touching memory ({}) without updating it (session: `{}`). Patch the affected memory in this turn via `chaosfold memory upsert <key>` so contradicted conclusions do not remain verified, or run `chaosfold session ack --session-id {}` if existing memories remain accurate.",
            APP_NAME,
            m.recalled_conceptual.join(", "),
            input.session_id,
            input.session_id
        ));
    } else if strict_all {
        let deep_chat_ready = (m.chat_turns >= 3 && m.chat_chars >= 2500)
            || (m.chat_turns >= 2 && m.chat_chars >= 4000)
            || (!m.recalled_conceptual.is_empty() && m.chat_turns >= 2 && m.chat_chars >= 2500);
        if deep_chat_ready && m.chat_total >= m.cooldown_until {
            let _ = state
                .store
                .set_session_chat_cooldown(&input.session_id, m.chat_total + 5);
            let recall_hint = format_recalled_memory_hint(state, &m.recalled_conceptual);
            chunks.push(format!(
                "[{}] {} substantial discussion turns (~{} chars) without capture (session: `{}`). If reusable mental models, frameworks, or decisions emerged, distill via `chaosfold memory upsert <key> --scope-id personal --freshness conceptual --parent <router_key>` (or run `chaosfold session ack --session-id {}` if casual Q&A).{}",
                APP_NAME, m.chat_turns, m.chat_chars, input.session_id, input.session_id, recall_hint
            ));
        }
    }
}

fn maybe_run_auto_dream_on_stop(
    state: &AppState,
    ctx: &HookContext,
    input: &NormalizedHookInput,
    live_cfg: &Config,
    stop_nudge: StopNudgeMode,
    chunks: &mut Vec<String>,
) {
    let allow_desktop_nudge = !input.suppress_stop_nudge && stop_nudge == StopNudgeMode::All;
    let runners = crate::auto_dream::resolve_configured_headless_runners(&live_cfg.dream);
    if runners.is_empty() && !allow_desktop_nudge {
        return;
    }
    let scope_filter = state.store.resolve_scope_filter(build_scope_filter(
        &ctx.resolved_scope,
        live_cfg.scope_mode,
        None,
    ));
    let now_ms = chrono::Utc::now().timestamp_millis();
    match crate::auto_dream::evaluate_auto_dream_ladder(state, &scope_filter, &runners, now_ms) {
        crate::auto_dream::AutoDreamDecision::BackgroundRunner(runner) => {
            let cooldown_key = format!("__bg_dream__:{}", state.space);
            if state.cue_tracker.should_emit_taxonomy_nudge(
                &cooldown_key,
                now_ms,
                crate::auto_dream::AUTO_DREAM_COOLDOWN_MS,
            ) {
                crate::auto_dream::spawn_background_auto_dream(
                    state.registry.global_home().to_path_buf(),
                    state.space.clone(),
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

fn build_stop_metrics(
    state: &AppState,
    ctx: &HookContext,
    input: &NormalizedHookInput,
    sess: Option<&SessionRecord>,
    transcript_path: Option<&str>,
) -> StopMetrics {
    let touched = sess.map(|s| s.touched_files.len()).unwrap_or(0);
    let has_repo_edits = sess
        .is_some_and(|s| s.touched_files.iter().any(|f| kernel_store::is_repo_file_touch(f)));
    let (chat_turns, chat_chars, chat_total, cooldown_until, saw_retraction) =
        compute_stop_chat_density(state, input, sess, touched, transcript_path);
    StopMetrics {
        touched,
        exploration: sess.map(|s| s.exploration_count).unwrap_or(0),
        last_reminded: sess.map(|s| s.last_reminded_touch_count).unwrap_or(0),
        is_unbound_project: ctx.resolved_scope != DEFAULT_SCOPE_ID
            && has_repo_edits
            && sess.and_then(|s| s.bound_workstream_id.as_ref()).is_none(),
        recalled_conceptual: sess
            .map(|s| s.recalled_conceptual_keys.clone())
            .unwrap_or_default(),
        chat_turns,
        chat_chars,
        chat_total,
        cooldown_until,
        saw_retraction,
    }
}

pub(super) fn handle_hook_stop(
    state: &AppState,
    ctx: &HookContext,
    input: &NormalizedHookInput,
) -> Response {
    let _ = state.citations.flush(&state.store);
    let sess = state.store.get_session(&input.session_id).ok().flatten();
    let transcript_path = input
        .transcript_path
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            sess.as_ref()
                .map(|s| s.transcript_path.clone())
                .filter(|s| !s.trim().is_empty())
        });
    let metrics = build_stop_metrics(state, ctx, input, sess.as_ref(), transcript_path.as_deref());
    if ctx.allow_hook_transcript_ingest {
        crate::daily_handlers::spawn_bg_transcript_ingest(
            state.clone(),
            transcript_path,
            input.session_id.clone(),
            input.host.client_name().to_string(),
            ctx.effective_cwd.clone(),
            sess.as_ref().and_then(|s| s.bound_workstream_id.clone()),
        );
    }
    let data_nudge = drain_data_discovery_nudge(state, &input.session_id);
    let unlinked_view_nudge = drain_unlinked_dataset_view_nudge(state, &input.session_id);
    let live_cfg = state.store.live_config();
    let stop_nudge = live_cfg.hooks.stop_nudge;
    let mut chunks = Vec::new();
    if !input.suppress_stop_nudge && stop_nudge != StopNudgeMode::Off {
        append_primary_stop_nudge(
            state,
            input,
            &metrics,
            stop_nudge == StopNudgeMode::All,
            &mut chunks,
        );
        if let Some(dn) = data_nudge {
            chunks.push(dn);
        }
        if let Some(vn) = unlinked_view_nudge {
            chunks.push(vn);
        }
    }
    if chunks.is_empty() {
        maybe_run_auto_dream_on_stop(state, ctx, input, &live_cfg, stop_nudge, &mut chunks);
    }
    Json(HookDaemonDecision {
        inject_context: None,
        reminder: (!chunks.is_empty()).then(|| chunks.join("\n")),
        touched_count: metrics.touched,
    })
    .into_response()
}
