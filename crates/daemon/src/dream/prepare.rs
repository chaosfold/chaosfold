use super::gather::{
    build_high_signal_slices, build_orient_section, collect_high_citation_deep_nodes,
    collect_missed_traces, collect_orphan_nodes, collect_stale_memories,
    collect_workstream_correction_candidates, format_inbox_learnings, gather_undreamed_sessions,
    UndreamedSessionsGather,
};
use super::ALLOWED_PROPOSAL_KINDS;
use crate::state::AppState;
use anyhow::Result;
use chrono::{DateTime, Duration, Utc};
use kernel_core::error::CoreError;
use kernel_core::models::{checked_sub_days_utc, new_ulid, Workstream};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_store::graph::MemoryGraph;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};

fn build_dream_rubric() -> Value {
    json!({
        "phases": [
            "1. Orient: review init_memories and active_workstreams.",
            "2. Gather: inspect high_signal_slices, unpersisted_sessions (especially deep_discussion=true), orphan_nodes, high_citation_deep_nodes, view_taxonomy, missed_traces, inbox_summary, inbox_learnings (prioritized: corrections/pitfalls first), stale_observations_to_archive (>30d observations), and stale_memories. Run `chaosfold dream read-transcript <session_id>` or `chaosfold dream search-transcripts \"<query>\"` to drill into any session if needed.",
            "3. Consolidate: curate active workstream_correction_candidates via update_ws_cautions (<=5 standalone <=160-char items with newest/repeated user corrections promoted to cautions[0]; when 5/5 slots are full, evict/demote resolved or low-frequency items rather than appending to unrelated tails), synthesize durable domain rules and deep-discussion models into Topic Router proposals, wire any orphan_nodes to an init_set router via add_edge (every proposal MUST cite source_turn_refs, source_learning_ids, or source_trace_ids), and organize any uncategorized or fragmented Dynamic Views in view_taxonomy via `chaosfold view classify --plan-stdin` into clean <=3-level hierarchical categories.",
            "4. Prune: use supersede_memory or prune_memory for contradicted or obsolete memories, and emit batched archive_learning proposals (listing multiple low-value/resolved/aged ids in source_learning_ids, target_memory_key='inbox:archive') to clear noise and stale_observations_to_archive from the Learning Inbox, then run `chaosfold dream complete --run-id <run_id> --json-stdin`."
        ],
        "allowed_proposal_kinds": ALLOWED_PROPOSAL_KINDS,
    })
}

fn build_gather_section(
    state: &AppState,
    graph: &MemoryGraph,
    all_workstreams: &[Workstream],
    sessions: &UndreamedSessionsGather,
    slice_budget: usize,
    now_dt: DateTime<Utc>,
) -> Result<(Value, bool)> {
    let signaled_turns = state
        .store
        .list_undreamed_signaled_turns_for_sessions(&sessions.session_watermarks, 200)?;
    let (high_signal_slices, truncated) =
        build_high_signal_slices(state, &signaled_turns, slice_budget)?;
    let recent_traces = state.store.list_recall_traces(50)?;
    let missed_traces = collect_missed_traces(&recent_traces);

    let stale_obs_cutoff = checked_sub_days_utc(Utc::now(), 30)
        .ok_or_else(|| anyhow::anyhow!("failed to compute 30-day stale observation cutoff"))?
        .to_rfc3339();
    let inbox_summary = state
        .store
        .inbox_learning_summary(&stale_obs_cutoff, &ScopeFilter::All)?;
    let (inbox_lrns, stale_obs_lrns) = state
        .store
        .list_prioritized_inbox_learnings(30, 20, &stale_obs_cutoff, 50)?;
    let workstream_correction_candidates =
        collect_workstream_correction_candidates(all_workstreams, &inbox_lrns, &signaled_turns);
    let (inbox_learnings, stale_observations_to_archive) =
        format_inbox_learnings(inbox_lrns, stale_obs_lrns);
    let stale_memories = collect_stale_memories(graph, &recent_traces, now_dt);
    let high_citation_deep_nodes = collect_high_citation_deep_nodes(graph);
    let orphan_nodes = collect_orphan_nodes(graph);
    let overloaded_routers = graph.overloaded_routers(
        &ScopeFilter::All,
        crate::auto_dream::OVERLOADED_ROUTER_MAX_LEAVES,
    );
    let view_taxonomy = crate::view_handlers::build_view_taxonomy_snapshot(&state.store);

    let gather = json!({
        "undreamed_sessions": sessions.undreamed_sessions,
        "remote_unhydrated_sessions": sessions.remote_unhydrated_sessions,
        "workstream_correction_candidates": workstream_correction_candidates,
        "high_signal_slices": high_signal_slices,
        "unpersisted_sessions": sessions.unpersisted_sessions,
        "orphan_nodes": orphan_nodes,
        "high_citation_deep_nodes": high_citation_deep_nodes,
        "overloaded_routers": overloaded_routers,
        "view_taxonomy": view_taxonomy,
        "missed_traces": missed_traces,
        "inbox_summary": inbox_summary,
        "inbox_learnings": inbox_learnings,
        "stale_observations_to_archive": stale_observations_to_archive,
        "stale_memories": stale_memories,
        "session_watermarks": sessions.session_watermarks,
    });
    Ok((gather, truncated))
}

fn json_char_count(v: &Value) -> usize {
    v.to_string().chars().count()
}

fn pop_packet_arrays_to_budget(
    packet: &mut Value,
    paths: &[(&str, &str)],
    budget_chars: usize,
) -> bool {
    for &(section, field) in paths {
        while json_char_count(packet) > budget_chars {
            let popped = packet
                .get_mut(section)
                .and_then(|s| s.get_mut(field))
                .and_then(|v| v.as_array_mut())
                .and_then(Vec::pop);
            let Some(popped_val) = popped else {
                break;
            };
            if section == "gather" && field == "undreamed_sessions" {
                if let Some(sid) = popped_val.get("session_id").and_then(|v| v.as_str()) {
                    if let Some(wm) = packet
                        .get_mut("gather")
                        .and_then(|g| g.get_mut("session_watermarks"))
                        .and_then(|v| v.as_object_mut())
                    {
                        wm.remove(sid);
                    }
                }
            }
        }
        if json_char_count(packet) <= budget_chars {
            return true;
        }
    }
    false
}

fn evict_excess_sessions_preserving_one(packet: &mut Value, budget_chars: usize) -> bool {
    while json_char_count(packet) > budget_chars {
        let cur_len = packet
            .get("gather")
            .and_then(|g| g.get("undreamed_sessions"))
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0);
        if cur_len <= 1 {
            break;
        }
        let popped = packet
            .get_mut("gather")
            .and_then(|g| g.get_mut("undreamed_sessions"))
            .and_then(Value::as_array_mut)
            .and_then(Vec::pop);
        if let Some(sid) = popped
            .as_ref()
            .and_then(|v| v.get("session_id"))
            .and_then(Value::as_str)
        {
            if let Some(wm) = packet
                .get_mut("gather")
                .and_then(|g| g.get_mut("session_watermarks"))
                .and_then(Value::as_object_mut)
            {
                wm.remove(sid);
            }
            if let Some(slices) = packet
                .get_mut("gather")
                .and_then(|g| g.get_mut("high_signal_slices"))
                .and_then(Value::as_array_mut)
            {
                slices.retain(|sl| {
                    let sl_sid = sl.get("session_id").and_then(Value::as_str).or_else(|| {
                        sl.get("anchor_ref")
                            .and_then(Value::as_str)
                            .and_then(|a| a.rsplit_once('#'))
                            .map(|(s, _)| s)
                    });
                    sl_sid != Some(sid)
                });
            }
        }
    }
    json_char_count(packet) <= budget_chars
}

/// Enforce the hard total Unicode character ceiling on the entire compiled `DreamPacket` (`P2-03`)
/// by trimming lower-priority optional metadata (`view_taxonomy`, `rubric.phases`, secondary lists)
/// and excess session summaries (preserving at least one session + its earliest signal slices)
/// BEFORE evicting the surviving session's `high_signal_slices`, preventing zero-progress stalls
/// under small budgets.
fn enforce_packet_char_budget(packet: &mut Value, budget_chars: usize) -> bool {
    if json_char_count(packet) <= budget_chars {
        return false;
    }
    let optional_paths: &[(&str, &str)] = &[
        ("gather", "stale_observations_to_archive"),
        ("gather", "stale_memories"),
        ("gather", "missed_traces"),
        ("gather", "high_citation_deep_nodes"),
        ("gather", "overloaded_routers"),
        ("gather", "orphan_nodes"),
        ("gather", "inbox_learnings"),
        ("gather", "workstream_correction_candidates"),
        ("gather", "unpersisted_sessions"),
        ("orient", "active_workstreams"),
        ("orient", "init_memories"),
    ];
    if pop_packet_arrays_to_budget(packet, optional_paths, budget_chars) {
        return true;
    }
    if let Some(gather) = packet.get_mut("gather").and_then(|v| v.as_object_mut()) {
        gather.insert("view_taxonomy".into(), json!({}));
    }
    if json_char_count(packet) <= budget_chars {
        return true;
    }
    if let Some(rubric) = packet.get_mut("rubric").and_then(|v| v.as_object_mut()) {
        rubric.insert(
            "phases".into(),
            json!(["1. Orient", "2. Gather", "3. Consolidate", "4. Prune"]),
        );
    }
    if json_char_count(packet) <= budget_chars {
        return true;
    }
    if evict_excess_sessions_preserving_one(packet, budget_chars) {
        return true;
    }
    let core_paths: &[(&str, &str)] = &[
        ("gather", "high_signal_slices"),
        ("gather", "undreamed_sessions"),
    ];
    let _ = pop_packet_arrays_to_budget(packet, core_paths, budget_chars);
    true
}

/// Clamp prepared `session_watermarks` strictly to surviving packet sessions (`S4_03`) and
/// strictly below the earliest omitted undreamed signaled `turn_index` across the entire
/// undreamed turn range (`S4_12`) so evicted sessions and late-timestamped omitted signals are
/// never silently skipped.
fn clamp_watermarks_to_emitted_slices(
    state: &AppState,
    sessions: &UndreamedSessionsGather,
    packet: &mut Value,
) -> Result<(BTreeMap<String, i64>, Vec<String>, i64, bool)> {
    let mut emitted_turns: BTreeMap<String, BTreeSet<i64>> = BTreeMap::new();
    if let Some(slices) = packet
        .get("gather")
        .and_then(|g| g.get("high_signal_slices"))
        .and_then(|v| v.as_array())
    {
        for slice in slices {
            if let Some(anchor) = slice.get("anchor_ref").and_then(|v| v.as_str()) {
                if let Some((sid, idx_str)) = anchor.rsplit_once('#') {
                    if let Ok(idx) = idx_str.parse::<i64>() {
                        emitted_turns.entry(sid.to_string()).or_default().insert(idx);
                    }
                }
            }
        }
    }
    let surviving_sessions: HashSet<String> = packet
        .get("gather")
        .and_then(|g| g.get("undreamed_sessions"))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.get("session_id").and_then(|v| v.as_str()))
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();

    let mut clamped_wm = BTreeMap::new();
    let mut covered = Vec::new();
    let mut turns_scanned = 0i64;
    let mut any_omitted = false;
    for s in &sessions.undreamed_sessions {
        let Some(&contig_max) = sessions.session_watermarks.get(&s.session_id) else {
            continue;
        };
        if !surviving_sessions.contains(&s.session_id) {
            any_omitted = true;
            continue;
        }
        let emitted = emitted_turns.get(&s.session_id);
        let all_signaled = state.store.list_undreamed_signaled_turn_indices_in_range(
            &s.session_id,
            s.dreamed_up_to_turn,
            contig_max,
        )?;
        let first_omitted = all_signaled
            .into_iter()
            .find(|idx| !emitted.is_some_and(|set| set.contains(idx)));
        let safe_wm = match first_omitted {
            Some(first) => {
                any_omitted = true;
                (first - 1).min(contig_max)
            }
            None => contig_max,
        };
        if safe_wm > s.dreamed_up_to_turn {
            turns_scanned += safe_wm - s.dreamed_up_to_turn;
            clamped_wm.insert(s.session_id.clone(), safe_wm);
            covered.push(s.session_id.clone());
        }
    }
    if let Some(gather) = packet.get_mut("gather").and_then(|v| v.as_object_mut()) {
        gather.insert("session_watermarks".into(), json!(&clamped_wm));
    }
    Ok((clamped_wm, covered, turns_scanned, any_omitted))
}

fn fit_packet_and_clamp_watermarks(
    state: &AppState,
    sessions: &UndreamedSessionsGather,
    packet: &mut Value,
    budget: usize,
) -> Result<(BTreeMap<String, i64>, Vec<String>, i64, bool)> {
    let mut truncated = enforce_packet_char_budget(packet, budget);
    let mut result = clamp_watermarks_to_emitted_slices(state, sessions, packet)?;
    truncated |= result.3;
    for _ in 0..8 {
        if json_char_count(packet) <= budget {
            break;
        }
        let trimmed = enforce_packet_char_budget(packet, budget);
        result = clamp_watermarks_to_emitted_slices(state, sessions, packet)?;
        truncated |= trimmed || result.3;
        if !trimmed {
            break;
        }
    }
    Ok((result.0, result.1, result.2, truncated))
}

fn check_or_collect_superseded_leases(
    state: &AppState,
    now: &str,
    force: bool,
) -> Result<(Vec<OpPayload>, Vec<String>)> {
    let active_runs = state.store.list_active_dream_leases(now)?;
    if let Some(first) = active_runs.first() {
        if !force {
            return Err(CoreError::Conflict(format!(
                "CONFLICT: active dream lease held by '{}' until {} (run_id={}); pass force=true or abort it first",
                first.executor, first.lease_expires_at, first.run_id
            ))
            .into());
        }
    }
    let expected_ids: Vec<String> = active_runs.iter().map(|r| r.run_id.clone()).collect();
    let abort_ops: Vec<OpPayload> = active_runs
        .into_iter()
        .map(|active| OpPayload::DreamRunUpsert {
            run_id: active.run_id,
            mode: active.mode,
            status: "aborted".into(),
            executor: active.executor,
            lease_expires_at: String::new(),
            sessions_covered: active.sessions_covered,
            session_watermarks: BTreeMap::new(),
            turns_scanned: active.turns_scanned,
            proposals_created: 0,
            notes: "superseded by force prepare".into(),
            started_at: active.started_at,
            completed_at: Some(now.to_string()),
        })
        .collect();
    Ok((abort_ops, expected_ids))
}

fn commit_dream_prepare_lease(
    state: &AppState,
    actor: ActorRef,
    mut ops: Vec<OpPayload>,
    run_op: OpPayload,
    expected_active_ids: &[String],
) -> Result<()> {
    ops.push(run_op);
    let lease_check = kernel_store::RevisionCheck {
        target: kernel_store::RevisionTarget::ActiveDreamLeaseSet,
        expected_revision: expected_active_ids.join(","),
    };
    state
        .store
        .commit_scoped_ops_checked_many(
            actor,
            ops.into_iter()
                .map(|op| (kernel_core::branding::DEFAULT_SCOPE_ID.to_string(), op))
                .collect(),
            &[lease_check],
        )
        .map_err(|err| {
            if err
                .downcast_ref::<kernel_store::RevisionConflictError>()
                .is_some()
            {
                CoreError::Conflict(
                    "CONFLICT: concurrent active dream lease changed during prepare; retry prepare"
                        .into(),
                )
                .into()
            } else {
                err
            }
        })?;
    Ok(())
}

/// Phase 1 (Orient) + Phase 2 (Gather): acquire timed dream lease and compile a strictly bounded
/// `DreamPacket` for the host agent (`/chaosfold-dream`) to reason over without overflowing context.
pub fn prepare_dream(
    state: &AppState,
    actor: ActorRef,
    executor: &str,
    force: bool,
    max_chars_override: Option<usize>,
) -> Result<Value> {
    let now_dt = Utc::now();
    let now = now_dt.to_rfc3339();
    let live_cfg = state.store.live_config();
    let cfg = &live_cfg.dream;
    let (superseded_abort_ops, expected_active_ids) =
        check_or_collect_superseded_leases(state, &now, force)?;

    let budget = max_chars_override
        .unwrap_or(cfg.max_packet_chars)
        .clamp(4_000, 120_000);
    let graph = state.store.graph();
    let all_workstreams = state.store.list_workstreams(None, &ScopeFilter::All)?;
    let orient = build_orient_section(state, &graph, &all_workstreams, now_dt)?;
    let sessions = gather_undreamed_sessions(state)?;

    let run_id = format!("drm_{}", new_ulid());
    let lease_expires_at = (now_dt + Duration::seconds(cfg.lease_ttl_secs as i64)).to_rfc3339();
    let exec_name = if executor.trim().is_empty() { "host-agent" } else { executor.trim() };
    let remote_unhydrated_sessions = sessions.remote_unhydrated_sessions;

    let (gather, mut truncated) = build_gather_section(
        state, &graph, &all_workstreams, &sessions, (budget * 65) / 100, now_dt,
    )?;
    let mut packet = json!({ "orient": orient, "gather": gather, "rubric": build_dream_rubric() });
    let (session_watermarks, sessions_covered, turns_scanned, budget_or_omitted) =
        fit_packet_and_clamp_watermarks(state, &sessions, &mut packet, budget)?;
    truncated |= budget_or_omitted;
    let total_used = json_char_count(&packet);

    let run_op = OpPayload::DreamRunUpsert {
        run_id: run_id.clone(), mode: "host_cli".into(), status: "running".into(),
        executor: exec_name.to_string(), lease_expires_at: lease_expires_at.clone(),
        sessions_covered: sessions_covered.clone(), session_watermarks, turns_scanned,
        proposals_created: 0, notes: "prepared bounded dream packet".into(),
        started_at: now, completed_at: None,
    };
    commit_dream_prepare_lease(state, actor, superseded_abort_ops, run_op, &expected_active_ids)?;

    Ok(json!({
        "run_id": run_id, "executor": exec_name, "lease_expires_at": lease_expires_at,
        "budget_chars": budget, "used_chars": total_used, "truncated": truncated,
        "sessions_covered": sessions_covered,
        "remote_unhydrated_sessions": remote_unhydrated_sessions,
        "turns_scanned": turns_scanned, "packet": packet,
    }))
}
