use super::{DreamProposalInput, ALLOWED_PROPOSAL_KINDS};
use crate::state::AppState;
use anyhow::{anyhow, Result};
use kernel_core::models::{new_ulid, now_utc_rfc3339, DreamRun};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::ScopeFilter;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};

fn build_dream_proposal_ops(
    state: &AppState,
    run_id: &str,
    proposals: Vec<DreamProposalInput>,
    now: &str,
) -> Result<(Vec<OpPayload>, Vec<String>, usize)> {
    let existing = state
        .store
        .list_reflection_proposals(None, 300, &ScopeFilter::All)?;
    let mut existing_sigs: HashSet<String> = existing
        .iter()
        .filter(|p| p.status == "pending" || p.status == "applied")
        .map(|p| format!("{}:{}:{}", p.kind, p.target_memory_key, p.title))
        .collect();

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
            timestamp: now.to_string(),
        });
    }

    Ok((ops, proposal_ids, skipped_duplicates))
}

fn compute_final_watermarks(
    state: &AppState,
    run: &DreamRun,
    session_watermarks_override: Option<BTreeMap<String, i64>>,
) -> Result<BTreeMap<String, i64>> {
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
        let cur_dreamed = state
            .store
            .get_transcript_session(sid)?
            .map(|s| s.dreamed_up_to_turn)
            .unwrap_or(-1);
        let (local_count, max_local_turn) = state
            .store
            .contiguous_dreamable_turn_stats(sid, cur_dreamed)?;
        if local_count > 0 && max_local_turn > cur_dreamed {
            let upper = run
                .session_watermarks
                .get(sid)
                .copied()
                .map(|p| p.min(max_local_turn))
                .unwrap_or(max_local_turn);
            let final_wm = req_cap.map_or(upper, |req| req.min(upper));
            if final_wm > cur_dreamed {
                watermarks.insert(sid.clone(), final_wm);
            }
        }
    }
    Ok(watermarks)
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

    let now = now_utc_rfc3339();
    if !run.lease_expires_at.is_empty() && run.lease_expires_at <= now {
        return Err(anyhow!(
            "CONFLICT: dream run {} lease expired at {}; re-prepare before completing",
            run_id,
            run.lease_expires_at
        ));
    }
    let (mut ops, proposal_ids, skipped_duplicates) =
        build_dream_proposal_ops(state, run_id, proposals, &now)?;
    let watermarks = compute_final_watermarks(state, &run, session_watermarks_override)?;

    let expected_executor = run.executor.clone();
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
        completed_at: Some(now.clone()),
    });

    let status_check = kernel_store::RevisionCheck {
        target: kernel_store::RevisionTarget::DreamRunStatus {
            run_id: run_id.to_string(),
            require_active_lease: true,
        },
        expected_revision: format!("running:{expected_executor}"),
    };
    state.store.commit_scoped_ops_checked_many(
        actor,
        ops.into_iter()
            .map(|op| (kernel_core::branding::DEFAULT_SCOPE_ID.to_string(), op))
            .collect(),
        &[status_check],
    )?;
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
    let expected_executor = run.executor.clone();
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
    let status_check = kernel_store::RevisionCheck {
        target: kernel_store::RevisionTarget::DreamRunStatus {
            run_id: run_id.to_string(),
            require_active_lease: false,
        },
        expected_revision: format!("running:{expected_executor}"),
    };
    state.store.commit_scoped_ops_checked_many(
        actor,
        vec![(kernel_core::branding::DEFAULT_SCOPE_ID.to_string(), op)],
        &[status_check],
    )?;
    state.emit("dream_aborted", run_id, None, None);
    Ok(json!({ "ok": true, "run_id": run_id, "status": "aborted" }))
}
