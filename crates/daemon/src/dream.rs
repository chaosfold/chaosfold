use crate::state::AppState;
use anyhow::{anyhow, Result};
use chrono::{Duration, Utc};
use kernel_core::models::{
    assess_freshness, new_ulid, now_utc_rfc3339, DreamRun, TranscriptTurn,
};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::ScopeFilter;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};

pub const ALLOWED_PROPOSAL_KINDS: &[&str] = &[
    "add_alias",
    "add_edge",
    "update_description",
    "promote_learning",
    "merge_memory",
    "fix_stale",
    "supersede_memory",
    "prune_memory",
    "promote_scope",
    "update_ws_cautions",
    "archive_learning",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DreamStatusReport {
    pub undreamed_sessions: usize,
    #[serde(default)]
    pub remote_unhydrated_sessions: usize,
    pub undreamed_turns: usize,
    pub undreamed_signal_turns: usize,
    pub recommended: bool,
    pub recommendation_reason: String,
    pub active_lease: Option<DreamRun>,
    pub last_completed_run: Option<DreamRun>,
    pub recent_runs: Vec<DreamRun>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DreamProposalInput {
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
}

pub fn dream_status(state: &AppState) -> Result<DreamStatusReport> {
    let now = now_utc_rfc3339();
    let cfg = &state.store.config().dream;

    let (undreamed_list, _) =
        state.store.list_transcript_sessions(None, None, true, 200, 0)?;
    let mut undreamed_sessions = 0usize;
    let mut remote_unhydrated_sessions = 0usize;
    let mut undreamed_turns = 0usize;
    for s in &undreamed_list {
        let (local_count, max_local_turn) = state.store.local_indexed_turn_stats(&s.session_id)?;
        if local_count > 0 && max_local_turn > s.dreamed_up_to_turn {
            undreamed_sessions += 1;
            undreamed_turns += (max_local_turn - s.dreamed_up_to_turn).max(0) as usize;
        } else {
            remote_unhydrated_sessions += 1;
        }
    }
    let undreamed_signal_turns = state.store.list_undreamed_turns(true, 500)?.len();

    let active_lease = state.store.get_active_dream_lease(&now)?;
    let recent_runs = state.store.list_dream_runs(10)?;
    let last_completed_run = recent_runs
        .iter()
        .find(|r| r.status == "completed")
        .cloned();

    let (recommended, recommendation_reason) = if active_lease.is_some() {
        (false, "a dream run is currently in progress".to_string())
    } else if undreamed_sessions >= cfg.nudge_min_sessions {
        (
            true,
            format!(
                "{} undreamed conversation session(s) >= threshold {}",
                undreamed_sessions, cfg.nudge_min_sessions
            ),
        )
    } else if undreamed_signal_turns >= cfg.nudge_min_signal_turns {
        (
            true,
            format!(
                "{} undreamed high-signal user turn(s) >= threshold {}",
                undreamed_signal_turns, cfg.nudge_min_signal_turns
            ),
        )
    } else {
        (
            false,
            format!(
                "below threshold ({} sessions / {} signal turns)",
                undreamed_sessions, undreamed_signal_turns
            ),
        )
    };

    Ok(DreamStatusReport {
        undreamed_sessions,
        remote_unhydrated_sessions,
        undreamed_turns,
        undreamed_signal_turns,
        recommended,
        recommendation_reason,
        active_lease,
        last_completed_run,
        recent_runs,
    })
}

fn compact_turn_json(t: &TranscriptTurn, max_chars: usize) -> Value {
    let preview: String = t.content.chars().take(max_chars).collect();
    json!({
        "turn_ref": format!("{}#{}", t.session_id, t.turn_index),
        "session_id": t.session_id,
        "host": t.host,
        "turn_index": t.turn_index,
        "role": t.role,
        "timestamp": t.timestamp,
        "signal_tags": t.signal_tags,
        "tool_calls": t.tool_calls,
        "content": preview,
    })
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
    let cfg = &state.store.config().dream;

    if let Some(active) = state.store.get_active_dream_lease(&now)? {
        if !force {
            return Err(anyhow!(
                "CONFLICT: active dream lease held by '{}' until {} (run_id={}); pass force=true or abort it first",
                active.executor,
                active.lease_expires_at,
                active.run_id
            ));
        }
    }

    let budget = max_chars_override
        .unwrap_or(cfg.max_packet_chars)
        .clamp(4_000, 120_000);
    let mut used_chars = 0usize;
    let mut truncated = false;

    // 1. Orient: init_set memories + active workstreams + pending proposals
    let graph = state.store.graph();
    let init_memories: Vec<Value> = graph
        .init_keys
        .iter()
        .filter_map(|k| graph.nodes_by_key.get(k))
        .take(20)
        .map(|n| {
            let f = assess_freshness(&n.freshness_profile, &n.last_updated_at, now_dt);
            json!({
                "key": n.key,
                "title": n.title,
                "layer": n.layer,
                "freshness": f.freshness,
                "description": n.description.chars().take(240).collect::<String>(),
                "load_next": n.load_next,
            })
        })
        .collect();

    let all_workstreams = state.store.list_workstreams(None, &ScopeFilter::All)?;
    let active_workstreams: Vec<Value> = all_workstreams
        .iter()
        .filter(|w| w.status == "active")
        .take(10)
        .map(|w| {
            json!({
                "id": w.id,
                "slug": w.slug,
                "title": w.title,
                "goal": w.goal.chars().take(180).collect::<String>(),
                "cautions": w.cautions,
                "updated_at": w.updated_at,
            })
        })
        .collect();

    let pending_proposals_count = state
        .store
        .list_reflection_proposals(Some("pending"), 200, &ScopeFilter::All)?
        .len();

    // 2. Gather: locally indexed undreamed sessions + watermarks + high-signal conversation slices (±1 neighbor)
    let (all_undreamed_sessions, _) =
        state.store.list_transcript_sessions(None, None, true, 50, 0)?;
    let mut undreamed_sessions = Vec::new();
    let mut remote_unhydrated_sessions = 0usize;
    let mut session_watermarks: BTreeMap<String, i64> = BTreeMap::new();
    let mut sessions_covered: Vec<String> = Vec::new();
    let mut turns_scanned = 0i64;
    let mut unpersisted_candidates: Vec<(bool, i64, i64, Value)> = Vec::new();

    for s in all_undreamed_sessions {
        let (local_count, max_local_turn) = state.store.local_indexed_turn_stats(&s.session_id)?;
        if local_count <= 0 || max_local_turn <= s.dreamed_up_to_turn {
            remote_unhydrated_sessions += 1;
            continue;
        }
        session_watermarks.insert(s.session_id.clone(), max_local_turn);
        sessions_covered.push(s.session_id.clone());
        turns_scanned += (max_local_turn - s.dreamed_up_to_turn).max(0);
        if s.workstream_id.is_none() && local_count >= 2 {
            let (total_chars, first_user_preview, last_assistant_preview) =
                state.store.transcript_session_detail_stats(&s.session_id)?;
            let deep_discussion = s.signal_count > 0 || total_chars >= 3500;
            let recalled_memory_keys = state
                .store
                .get_session(&s.session_id)?
                .map(|sr| sr.recalled_conceptual_keys)
                .unwrap_or_default();
            unpersisted_candidates.push((
                deep_discussion,
                s.signal_count,
                total_chars,
                json!({
                    "session_id": s.session_id,
                    "host": s.host,
                    "cwd": s.cwd,
                    "turn_count": local_count,
                    "signal_count": s.signal_count,
                    "total_chars": total_chars,
                    "deep_discussion": deep_discussion,
                    "first_user_preview": first_user_preview,
                    "last_assistant_preview": last_assistant_preview,
                    "recalled_memory_keys": recalled_memory_keys,
                    "last_ts": s.last_ts,
                }),
            ));
        }
        undreamed_sessions.push(s);
    }
    unpersisted_candidates.sort_by(|a, b| (b.0, b.1, b.2).cmp(&(a.0, a.1, a.2)));
    let unpersisted_sessions: Vec<Value> = unpersisted_candidates
        .into_iter()
        .take(10)
        .map(|(_, _, _, v)| v)
        .collect();

    let signaled_turns = state.store.list_undreamed_turns(true, 100)?;
    let mut high_signal_slices: Vec<Value> = Vec::new();
    let slice_budget = (budget * 65) / 100;

    for t in &signaled_turns {
        let from_idx = (t.turn_index - 1).max(0);
        let window = state.store.read_transcript_turns(&t.session_id, from_idx, 3)?;
        let slice_turns: Vec<Value> = window
            .iter()
            .map(|wt| compact_turn_json(wt, 900))
            .collect();
        let entry = json!({
            "anchor_ref": format!("{}#{}", t.session_id, t.turn_index),
            "signal_tags": t.signal_tags,
            "session_id": t.session_id,
            "host": t.host,
            "turns": slice_turns,
        });
        let entry_len = entry.to_string().len();
        if used_chars + entry_len > slice_budget {
            truncated = true;
            break;
        }
        used_chars += entry_len;
        high_signal_slices.push(entry);
    }

    // 3. Missed/stale recall traces, inbox learnings, stale memories
    let recent_traces = state.store.list_recall_traces(50)?;
    let missed_traces: Vec<Value> = recent_traces
        .iter()
        .filter(|tr| {
            tr.outcome == "missed"
                || tr.outcome == "stale"
                || tr.steps.iter().any(|st| {
                    st.get("term_doc_freq")
                        .and_then(|v| v.as_object())
                        .map(|m| m.values().any(|c| c.as_u64() == Some(0)))
                        .unwrap_or(false)
                })
        })
        .take(15)
        .map(|tr| {
            json!({
                "trace_id": tr.trace_id,
                "question": tr.question,
                "outcome": tr.outcome,
                "notes": tr.notes,
                "missing_target": tr.missing_target,
                "created_at": tr.created_at,
            })
        })
        .collect();

    let stale_obs_cutoff = (Utc::now() - Duration::days(30)).to_rfc3339();
    let inbox_summary = state
        .store
        .inbox_learning_summary(&stale_obs_cutoff, &ScopeFilter::All)?;
    let (inbox_lrns, stale_obs_lrns) =
        state
            .store
            .list_prioritized_inbox_learnings(30, 20, &stale_obs_cutoff, 50)?;
    let mut workstream_correction_candidates: Vec<Value> = Vec::new();
    for w in all_workstreams.iter().take(20) {
        let inbox_corrections: Vec<Value> = inbox_lrns
            .iter()
            .filter(|l| {
                matches!(l.learning_type.as_str(), "correction" | "pitfall")
                    && (l.source_workstream_id.as_deref() == Some(w.id.as_str())
                        || (!l.source_slug.is_empty() && l.source_slug == w.slug))
            })
            .take(6)
            .map(|l| {
                json!({
                    "id": l.id,
                    "learning_type": l.learning_type,
                    "summary": l.summary.chars().take(200).collect::<String>(),
                })
            })
            .collect();
        let correction_turn_refs: Vec<String> = signaled_turns
            .iter()
            .filter(|t| {
                t.workstream_id.as_deref() == Some(w.id.as_str())
                    && t.signal_tags
                        .iter()
                        .any(|tag| tag == "user_correction" || tag == "self_retraction")
            })
            .take(6)
            .map(|t| format!("{}#{}", t.session_id, t.turn_index))
            .collect();
        if !inbox_corrections.is_empty() || !correction_turn_refs.is_empty() {
            let slots_used = w.cautions.len();
            let slots_max = kernel_core::models::MAX_WORKSTREAM_CAUTIONS;
            let slots_full = slots_used >= slots_max;
            let guidance = if w.status == "active" {
                if slots_full {
                    "All 5/5 caution slots are full: give new/repeated user corrections a standalone top slot (cautions[0], shown in collapsed UI header) by evicting or demoting the lowest-frequency or already code/memory-hardened old caution to a Topic Router; NEVER tack a new correction onto the tail of an unrelated caution."
                } else {
                    "Distill genuine task-specific pitfalls into update_ws_cautions (target_memory_key='ws:<slug>', <=5 standalone <=160-char items) with newest/highest-frequency user corrections ordered first (cautions[0], shown in collapsed UI header); NEVER bury a correction in another item's tail, and promote reusable domain pitfalls to a Topic Router."
                }
            } else {
                "Workstream is no longer active; promote reusable pitfalls into a governing Topic Router or <scope>.working-redlines."
            };
            workstream_correction_candidates.push(json!({
                "workstream_id": w.id,
                "workstream_slug": w.slug,
                "status": w.status,
                "caution_slots_used": slots_used,
                "caution_slots_max": slots_max,
                "caution_slots_full": slots_full,
                "current_cautions": w.cautions,
                "inbox_corrections": inbox_corrections,
                "correction_turn_refs": correction_turn_refs,
                "guidance": guidance,
            }));
        }
    }
    let inbox_learnings: Vec<Value> = inbox_lrns
        .into_iter()
        .take(50)
        .map(|l| {
            json!({
                "id": l.id,
                "external_dl_id": l.external_dl_id,
                "learning_type": l.learning_type,
                "pattern_key": l.pattern_key,
                "timestamp": l.timestamp,
                "summary": l.summary.chars().take(240).collect::<String>(),
                "suggested_targets": l.suggested_targets,
                "related_files": l.related_files,
            })
        })
        .collect();
    let stale_observations_to_archive: Vec<Value> = stale_obs_lrns
        .into_iter()
        .map(|l| {
            json!({
                "id": l.id,
                "external_dl_id": l.external_dl_id,
                "timestamp": l.timestamp,
                "summary": l.summary.chars().take(160).collect::<String>(),
            })
        })
        .collect();

    let mut stale_memories = Vec::new();
    let mut seen_stale_keys: HashSet<String> = HashSet::new();
    for tr in &recent_traces {
        if tr.outcome != "stale" {
            continue;
        }
        for target_key in crate::reflection::extract_stale_trace_target_keys(&graph, tr)
            .into_iter()
            .filter(|k| seen_stale_keys.insert(k.clone()))
            .take(15usize.saturating_sub(stale_memories.len()))
        {
            let node = &graph.nodes_by_key[&target_key];
            stale_memories.push(json!({
                "key": node.key,
                "title": node.title,
                "profile": node.freshness_profile,
                "flagged_stale": true,
                "trace_id": tr.trace_id,
                "notes": tr.notes,
                "citation_days": node.citation_days,
                "activation_score": node.activation_score,
                "guidance": "Explicitly flagged stale via recall feedback; patch contradicting facts or supersede.",
            }));
        }
    }
    for node in graph.nodes_by_key.values() {
        if node.status != "active" || stale_memories.len() >= 15 {
            continue;
        }
        let f = assess_freshness(&node.freshness_profile, &node.last_updated_at, now_dt);
        if f.freshness == "stale" && seen_stale_keys.insert(node.key.clone()) {
            stale_memories.push(json!({
                "key": node.key,
                "title": node.title,
                "profile": f.profile,
                "age_hours": f.age_hours,
                "citation_days": node.citation_days,
                "activation_score": node.activation_score,
                "guidance": f.guidance,
            }));
        }
    }

    let depths = graph.min_depths_from_init(&ScopeFilter::All);
    let mut deep_candidates: Vec<(&kernel_store::GraphNodeSummary, usize)> = graph
        .nodes_by_key
        .values()
        .filter_map(|n| {
            let d = depths.get(&n.key).copied().unwrap_or(0);
            if n.status == "active" && d >= 2 && n.citation_days >= 3 {
                Some((n, d))
            } else {
                None
            }
        })
        .collect();
    deep_candidates.sort_by(|(a, _), (b, _)| {
        b.citation_days
            .cmp(&a.citation_days)
            .then(b.activation_score.total_cmp(&a.activation_score))
            .then(a.key.cmp(&b.key))
    });
    let high_citation_deep_nodes: Vec<Value> = deep_candidates
        .into_iter()
        .take(8)
        .map(|(n, d)| {
            json!({
                "key": n.key,
                "title": n.title,
                "scope_id": n.scope_id,
                "depth_from_init": d,
                "citation_days": n.citation_days,
                "activation_score": n.activation_score,
                "guidance": "Cited across >=3 distinct days at depth >=2; consider adding a direct load_next shortcut from its domain init_set router.",
            })
        })
        .collect();

    let run_id = format!("drm_{}", new_ulid());
    let lease_expires_at = (now_dt + Duration::seconds(cfg.lease_ttl_secs as i64)).to_rfc3339();
    let exec_name = if executor.trim().is_empty() {
        "host-agent"
    } else {
        executor.trim()
    };

    state.store.commit_ops(
        actor,
        None,
        vec![OpPayload::DreamRunUpsert {
            run_id: run_id.clone(),
            mode: "host_cli".into(),
            status: "running".into(),
            executor: exec_name.to_string(),
            lease_expires_at: lease_expires_at.clone(),
            sessions_covered: sessions_covered.clone(),
            session_watermarks: session_watermarks.clone(),
            turns_scanned,
            proposals_created: 0,
            notes: "prepared bounded dream packet".into(),
            started_at: now,
            completed_at: None,
        }],
    )?;

    let orphan_nodes: Vec<Value> = graph
        .unreachable_active_keys(&ScopeFilter::All)
        .into_iter()
        .take(30)
        .filter_map(|k| graph.nodes_by_key.get(&k))
        .map(|n| {
            json!({
                "key": n.key,
                "title": n.title,
                "scope_id": n.scope_id,
                "layer": n.layer,
                "freshness_profile": n.freshness_profile,
                "description": n.description.chars().take(180).collect::<String>(),
            })
        })
        .collect();

    let overloaded_routers =
        graph.overloaded_routers(&ScopeFilter::All, crate::auto_dream::OVERLOADED_ROUTER_MAX_LEAVES);
    let view_taxonomy = crate::view_handlers::build_view_taxonomy_snapshot(&state.store);

    let packet = json!({
        "orient": {
            "init_memories": init_memories,
            "active_workstreams": active_workstreams,
            "pending_proposals_count": pending_proposals_count,
        },
        "gather": {
            "undreamed_sessions": undreamed_sessions,
            "remote_unhydrated_sessions": remote_unhydrated_sessions,
            "workstream_correction_candidates": workstream_correction_candidates,
            "high_signal_slices": high_signal_slices,
            "unpersisted_sessions": unpersisted_sessions,
            "orphan_nodes": orphan_nodes,
            "high_citation_deep_nodes": high_citation_deep_nodes,
            "overloaded_routers": overloaded_routers,
            "view_taxonomy": view_taxonomy,
            "missed_traces": missed_traces,
            "inbox_summary": inbox_summary,
            "inbox_learnings": inbox_learnings,
            "stale_observations_to_archive": stale_observations_to_archive,
            "stale_memories": stale_memories,
            "session_watermarks": session_watermarks,
        },
        "rubric": {
            "phases": [
                "1. Orient: review init_memories and active_workstreams.",
                "2. Gather: inspect high_signal_slices, unpersisted_sessions (especially deep_discussion=true), orphan_nodes, high_citation_deep_nodes, view_taxonomy, missed_traces, inbox_summary, inbox_learnings (prioritized: corrections/pitfalls first), stale_observations_to_archive (>30d observations), and stale_memories. Use dream_manage(action='read_transcript') or action='search_transcripts' to drill into any session if needed.",
                "3. Consolidate: curate active workstream_correction_candidates via update_ws_cautions (<=5 standalone <=160-char items with newest/repeated user corrections promoted to cautions[0]; when 5/5 slots are full, evict/demote resolved or low-frequency items rather than appending to unrelated tails), synthesize durable domain rules and deep-discussion models into Topic Router proposals, wire any orphan_nodes to an init_set router via add_edge (every proposal MUST cite source_turn_refs, source_learning_ids, or source_trace_ids), and organize any uncategorized or fragmented Dynamic Views in view_taxonomy via `chaosfold view classify --plan-stdin` into clean <=3-level hierarchical categories.",
                "4. Prune: use supersede_memory or prune_memory for contradicted or obsolete memories, and emit batched archive_learning proposals (listing multiple low-value/resolved/aged ids in source_learning_ids, target_memory_key='inbox:archive') to clear noise and stale_observations_to_archive from the Learning Inbox, then call dream_manage(action='complete', run_id=..., proposals=[...])."
            ],
            "allowed_proposal_kinds": ALLOWED_PROPOSAL_KINDS,
        }
    });
    let total_used = packet.to_string().len();

    Ok(json!({
        "run_id": run_id,
        "executor": exec_name,
        "lease_expires_at": lease_expires_at,
        "budget_chars": budget,
        "used_chars": total_used,
        "truncated": truncated,
        "sessions_covered": sessions_covered,
        "remote_unhydrated_sessions": remote_unhydrated_sessions,
        "turns_scanned": turns_scanned,
        "packet": packet,
    }))
}

/// Phase 3 & 4 commit: validate proposals, commit them atomically with `dream_run_id` and
/// `source_turn_refs`, advance per-session dream watermarks, and release the dream lease.
pub fn complete_dream(
    state: &AppState,
    actor: ActorRef,
    run_id: &str,
    proposals: Vec<DreamProposalInput>,
    session_watermarks_override: Option<BTreeMap<String, i64>>,
    notes: &str,
) -> Result<Value> {
    let Some(run) = state.store.get_dream_run(run_id)? else {
        return Err(anyhow!("dream run not found: {}", run_id));
    };
    if run.status != "running" {
        return Err(anyhow!(
            "dream run {} is in status '{}', expected 'running'",
            run_id,
            run.status
        ));
    }

    let existing = state
        .store
        .list_reflection_proposals(None, 300, &ScopeFilter::All)?;
    let mut existing_sigs: HashSet<String> = existing
        .iter()
        .filter(|p| p.status == "pending" || p.status == "applied")
        .map(|p| format!("{}:{}:{}", p.kind, p.target_memory_key, p.title))
        .collect();

    let now = now_utc_rfc3339();
    let mut ops = Vec::new();
    let mut proposal_ids = Vec::new();
    let mut skipped_duplicates = 0usize;

    for p in proposals {
        let kind = p.kind.trim();
        if !ALLOWED_PROPOSAL_KINDS.contains(&kind) {
            return Err(anyhow!("unsupported dream proposal kind: {}", kind));
        }
        let title = p.title.trim();
        let target_raw = p.target_memory_key.trim();
        let target = if kind == "archive_learning" && target_raw.is_empty() {
            "inbox:archive"
        } else {
            target_raw
        };
        if title.is_empty() || target.is_empty() {
            return Err(anyhow!(
                "dream proposal requires non-empty title and target_memory_key"
            ));
        }
        let safe_title = state.store.guard_text(title)?;
        let safe_rationale = state.store.guard_text(p.rationale.trim())?;
        let sig = format!("{}:{}:{}", kind, target, safe_title);
        if !existing_sigs.insert(sig) {
            skipped_duplicates += 1;
            continue;
        }
        let id = format!("prp_{}", new_ulid());
        proposal_ids.push(id.clone());
        ops.push(OpPayload::ReflectionProposalUpsert {
            id,
            kind: kind.to_string(),
            status: "pending".into(),
            title: safe_title,
            rationale: safe_rationale,
            target_memory_key: target.to_string(),
            payload: if p.payload.is_null() {
                json!({})
            } else {
                p.payload
            },
            source_trace_ids: p.source_trace_ids,
            source_learning_ids: p.source_learning_ids,
            source_turn_refs: p.source_turn_refs,
            dream_run_id: Some(run_id.to_string()),
            timestamp: now.clone(),
        });
    }

    let override_map = session_watermarks_override.filter(|m| !m.is_empty());
    let mut watermarks = BTreeMap::new();
    for sid in &run.sessions_covered {
        let req_cap = match &override_map {
            Some(m) => match m.get(sid) {
                Some(&v) => Some(v),
                None => continue,
            },
            None => None,
        };
        let (local_count, max_local_turn) = state.store.local_indexed_turn_stats(sid)?;
        if local_count > 0 && max_local_turn >= 0 {
            let upper = run
                .session_watermarks
                .get(sid)
                .copied()
                .map(|p| p.min(max_local_turn))
                .unwrap_or(max_local_turn);
            let final_wm = req_cap.map_or(upper, |req| req.min(upper));
            watermarks.insert(sid.clone(), final_wm);
        }
    }

    ops.push(OpPayload::DreamRunUpsert {
        run_id: run_id.to_string(),
        mode: run.mode,
        status: "completed".into(),
        executor: run.executor,
        lease_expires_at: String::new(),
        sessions_covered: run.sessions_covered,
        session_watermarks: watermarks.clone(),
        turns_scanned: run.turns_scanned,
        proposals_created: proposal_ids.len() as i64,
        notes: if notes.trim().is_empty() {
            "completed via host_cli".into()
        } else {
            notes.trim().to_string()
        },
        started_at: run.started_at,
        completed_at: Some(now),
    });

    state.store.commit_ops(actor, None, ops)?;
    state.emit("dream_completed", run_id, None, None);

    Ok(json!({
        "ok": true,
        "run_id": run_id,
        "proposals_created": proposal_ids.len(),
        "skipped_duplicates": skipped_duplicates,
        "watermarks_advanced": watermarks.len(),
        "proposal_ids": proposal_ids,
    }))
}

pub fn abort_dream(state: &AppState, actor: ActorRef, run_id: &str, notes: &str) -> Result<Value> {
    let Some(run) = state.store.get_dream_run(run_id)? else {
        return Err(anyhow!("dream run not found: {}", run_id));
    };
    if run.status != "running" {
        return Err(anyhow!(
            "dream run {} is in status '{}', expected 'running'",
            run_id,
            run.status
        ));
    }
    let now = now_utc_rfc3339();
    let op = OpPayload::DreamRunUpsert {
        run_id: run_id.to_string(),
        mode: run.mode,
        status: "aborted".into(),
        executor: run.executor,
        lease_expires_at: String::new(),
        sessions_covered: run.sessions_covered,
        session_watermarks: BTreeMap::new(),
        turns_scanned: run.turns_scanned,
        proposals_created: 0,
        notes: if notes.trim().is_empty() {
            "aborted by caller".into()
        } else {
            notes.trim().to_string()
        },
        started_at: run.started_at,
        completed_at: Some(now),
    };
    state.store.commit_ops(actor, None, vec![op])?;
    state.emit("dream_aborted", run_id, None, None);
    Ok(json!({ "ok": true, "run_id": run_id, "status": "aborted" }))
}
