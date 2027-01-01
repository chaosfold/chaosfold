use crate::state::AppState;
use anyhow::Result;
use chrono::{DateTime, Utc};
use kernel_core::models::{
    assess_freshness, LearningRecord, RecallTraceRecord, TranscriptSessionSummary, TranscriptTurn,
    Workstream,
};
use kernel_core::scope::ScopeFilter;
use kernel_store::graph::MemoryGraph;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};

pub(super) struct UndreamedSessionsGather {
    pub(super) undreamed_sessions: Vec<TranscriptSessionSummary>,
    pub(super) remote_unhydrated_sessions: usize,
    pub(super) session_watermarks: BTreeMap<String, i64>,
    pub(super) unpersisted_sessions: Vec<Value>,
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

pub(super) fn build_orient_section(
    state: &AppState,
    graph: &MemoryGraph,
    all_workstreams: &[Workstream],
    now_dt: DateTime<Utc>,
) -> Result<Value> {
    let init_memories: Vec<Value> = graph
        .init_keys
        .iter()
        .filter_map(|k| graph.nodes_by_key.get(k))
        .take(20)
        .map(|n| {
            let f = assess_freshness(&n.freshness_profile, n.effective_freshness_ts(), now_dt);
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

    Ok(json!({
        "init_memories": init_memories,
        "active_workstreams": active_workstreams,
        "pending_proposals_count": pending_proposals_count,
    }))
}

fn build_unpersisted_candidate(
    state: &AppState,
    s: &TranscriptSessionSummary,
    local_count: i64,
) -> Result<(bool, i64, i64, Value)> {
    let (total_chars, first_user_preview, last_assistant_preview) =
        state.store.transcript_session_detail_stats(&s.session_id)?;
    let deep_discussion = s.signal_count > 0 || total_chars >= 3500;
    let recalled_memory_keys = state
        .store
        .get_session(&s.session_id)?
        .map(|sr| sr.recalled_conceptual_keys)
        .unwrap_or_default();
    Ok((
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
    ))
}

const DREAM_GATHER_TARGET_SESSIONS: usize = 50;
const DREAM_GATHER_PAGE_SIZE: usize = 50;
const DREAM_GATHER_MAX_PAGES: usize = 20;

pub(super) fn gather_undreamed_sessions(state: &AppState) -> Result<UndreamedSessionsGather> {
    let mut undreamed_sessions = Vec::new();
    let mut remote_unhydrated_sessions = 0usize;
    let mut session_watermarks: BTreeMap<String, i64> = BTreeMap::new();
    let mut unpersisted_candidates: Vec<(bool, i64, i64, Value)> = Vec::new();

    for page_idx in 0..DREAM_GATHER_MAX_PAGES {
        let offset = page_idx * DREAM_GATHER_PAGE_SIZE;
        let (page, _) = state.store.list_transcript_sessions(
            None,
            None,
            true,
            DREAM_GATHER_PAGE_SIZE,
            offset,
        )?;
        let page_len = page.len();
        for s in page {
            let (local_count, max_local_turn) = state
                .store
                .contiguous_dreamable_turn_stats(&s.session_id, s.dreamed_up_to_turn)?;
            if local_count <= 0 || max_local_turn <= s.dreamed_up_to_turn {
                remote_unhydrated_sessions += 1;
                continue;
            }
            session_watermarks.insert(s.session_id.clone(), max_local_turn);
            if s.workstream_id.is_none() && local_count >= 2 {
                unpersisted_candidates.push(build_unpersisted_candidate(state, &s, local_count)?);
            }
            undreamed_sessions.push(s);
            if undreamed_sessions.len() >= DREAM_GATHER_TARGET_SESSIONS {
                break;
            }
        }
        if page_len < DREAM_GATHER_PAGE_SIZE
            || undreamed_sessions.len() >= DREAM_GATHER_TARGET_SESSIONS
        {
            break;
        }
    }
    unpersisted_candidates.sort_by_key(|a| std::cmp::Reverse((a.0, a.1, a.2)));
    let unpersisted_sessions: Vec<Value> = unpersisted_candidates
        .into_iter()
        .take(10)
        .map(|(_, _, _, v)| v)
        .collect();

    Ok(UndreamedSessionsGather {
        undreamed_sessions,
        remote_unhydrated_sessions,
        session_watermarks,
        unpersisted_sessions,
    })
}

pub(super) fn build_high_signal_slices(
    state: &AppState,
    signaled_turns: &[TranscriptTurn],
    slice_budget_chars: usize,
) -> Result<(Vec<Value>, bool)> {
    let mut high_signal_slices: Vec<Value> = Vec::new();
    let mut used_chars = 0usize;
    let mut truncated = false;
    let per_turn_cap = (slice_budget_chars / 6).clamp(160, 900);

    for t in signaled_turns {
        let from_idx = (t.turn_index - 1).max(0);
        let window = state.store.read_transcript_turns(&t.session_id, from_idx, 3)?;
        let slice_turns: Vec<Value> = window
            .iter()
            .map(|wt| compact_turn_json(wt, per_turn_cap))
            .collect();
        let entry = json!({
            "anchor_ref": format!("{}#{}", t.session_id, t.turn_index),
            "signal_tags": t.signal_tags,
            "session_id": t.session_id,
            "host": t.host,
            "turns": slice_turns,
        });
        let entry_chars = entry.to_string().chars().count();
        if used_chars + entry_chars > slice_budget_chars {
            truncated = true;
            break;
        }
        used_chars += entry_chars;
        high_signal_slices.push(entry);
    }
    Ok((high_signal_slices, truncated))
}

pub(super) fn collect_missed_traces(recent_traces: &[RecallTraceRecord]) -> Vec<Value> {
    recent_traces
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
        .collect()
}

fn workstream_caution_guidance(status: &str, slots_full: bool) -> &'static str {
    if status == "active" {
        if slots_full {
            "All 5/5 caution slots are full: give new/repeated user corrections a standalone top slot (cautions[0], shown in collapsed UI header) by evicting or demoting the lowest-frequency or already code/memory-hardened old caution to a Topic Router; NEVER tack a new correction onto the tail of an unrelated caution."
        } else {
            "Distill genuine task-specific pitfalls into update_ws_cautions (target_memory_key='ws:<slug>', <=5 standalone <=160-char items) with newest/highest-frequency user corrections ordered first (cautions[0], shown in collapsed UI header); NEVER bury a correction in another item's tail, and promote reusable domain pitfalls to a Topic Router."
        }
    } else {
        "Workstream is no longer active; promote reusable pitfalls into a governing Topic Router or <scope>.working-redlines."
    }
}

pub(super) fn collect_workstream_correction_candidates(
    all_workstreams: &[Workstream],
    inbox_lrns: &[LearningRecord],
    signaled_turns: &[TranscriptTurn],
) -> Vec<Value> {
    let mut out = Vec::new();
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
            out.push(json!({
                "workstream_id": w.id,
                "workstream_slug": w.slug,
                "status": w.status,
                "caution_slots_used": slots_used,
                "caution_slots_max": slots_max,
                "caution_slots_full": slots_full,
                "current_cautions": w.cautions,
                "inbox_corrections": inbox_corrections,
                "correction_turn_refs": correction_turn_refs,
                "guidance": workstream_caution_guidance(&w.status, slots_full),
            }));
        }
    }
    out
}

pub(super) fn format_inbox_learnings(
    inbox_lrns: Vec<LearningRecord>,
    stale_obs_lrns: Vec<LearningRecord>,
) -> (Vec<Value>, Vec<Value>) {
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
    (inbox_learnings, stale_observations_to_archive)
}

pub(super) fn collect_stale_memories(
    graph: &MemoryGraph,
    recent_traces: &[RecallTraceRecord],
    now_dt: DateTime<Utc>,
) -> Vec<Value> {
    let mut stale_memories = Vec::new();
    let mut seen_stale_keys: HashSet<String> = HashSet::new();
    for tr in recent_traces {
        if tr.outcome != "stale" {
            continue;
        }
        for target_key in crate::reflection::extract_stale_trace_target_keys(graph, tr)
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
        let f = assess_freshness(&node.freshness_profile, node.effective_freshness_ts(), now_dt);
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
    stale_memories
}

pub(super) fn collect_high_citation_deep_nodes(graph: &MemoryGraph) -> Vec<Value> {
    let depths = graph.min_depths_from_init(&ScopeFilter::All);
    let mut deep_candidates: Vec<(&kernel_store::GraphNodeSummary, usize)> = graph
        .nodes_by_key
        .values()
        .filter_map(|n| {
            let d = depths.get(&n.key).copied().unwrap_or(0);
            if n.status == "active" && d >= 2 && n.citation_days >= 3 {
                Some((n.as_ref(), d))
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
    deep_candidates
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
        .collect()
}

pub(super) fn collect_orphan_nodes(graph: &MemoryGraph) -> Vec<Value> {
    graph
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
        .collect()
}
