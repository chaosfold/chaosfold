use super::{DreamProposalInput, ALLOWED_PROPOSAL_KINDS};
use crate::state::AppState;
use anyhow::Result;
use kernel_app::common::WriteScopeTarget;
use kernel_core::branding::DEFAULT_SCOPE_ID;
use kernel_core::error::CoreError;
use kernel_core::models::{new_ulid, now_utc_rfc3339, DreamRun};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_store::{RevisionCheck, RevisionConflictError, RevisionTarget, Store};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};

fn try_canonical_concrete_scope(store: &Store, raw: &str) -> Result<Option<String>> {
    Ok(WriteScopeTarget::try_from_optional(store, Some(raw))
        .map_err(|e| anyhow::anyhow!("{e}"))?
        .map(WriteScopeTarget::into_string))
}

fn collect_dream_trace_scopes(
    store: &Store,
    trace_ids: &[String],
    scopes: &mut BTreeSet<String>,
) -> Result<()> {
    let resolve = |s: &str| store.resolve_canonical_scope(s);
    for raw_tid in trace_ids.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        if let Some(tr) = store.get_recall_trace(raw_tid)? {
            let scope_opt = match kernel_store::TraceProvenance::from_control_plane_steps(
                &tr.steps, &resolve,
            ) {
                kernel_store::TraceProvenance::ExactProject(p)
                | kernel_store::TraceProvenance::Layered(p) => Some(p),
                kernel_store::TraceProvenance::Personal => Some(DEFAULT_SCOPE_ID.to_string()),
                kernel_store::TraceProvenance::AllOrUnknown => None,
            };
            if let Some(raw_scope) = scope_opt {
                if let Some(scope) = try_canonical_concrete_scope(store, &raw_scope)? {
                    scopes.insert(scope);
                }
            }
        }
    }
    Ok(())
}

fn collect_dream_proposal_source_scopes(
    store: &Store,
    p: &DreamProposalInput,
) -> Result<BTreeSet<String>> {
    let mut scopes = BTreeSet::new();
    let mut raw_learning_ids: Vec<&str> = p.source_learning_ids.iter().map(String::as_str).collect();
    for key in ["learning_id", "dl_id"] {
        if let Some(id) = p.payload.get(key).and_then(Value::as_str) {
            raw_learning_ids.push(id);
        }
    }
    if let Some(arr) = p.payload.get("learning_ids").and_then(Value::as_array) {
        raw_learning_ids.extend(arr.iter().filter_map(Value::as_str));
    }
    for raw_id in raw_learning_ids {
        let lid = raw_id.trim();
        if lid.is_empty() {
            continue;
        }
        if let Some(lrn) = store.get_learning(lid)? {
            if let Some(scope) = try_canonical_concrete_scope(store, &lrn.scope_id)? {
                scopes.insert(scope);
            }
        }
    }
    for tref in &p.source_turn_refs {
        if let Some(sess) = kernel_app::knowledge::resolve_turn_ref_session(store, tref)? {
            if !sess.purged {
                if let Some(scope) = try_canonical_concrete_scope(store, &sess.scope_id)? {
                    scopes.insert(scope);
                }
            }
        }
    }
    collect_dream_trace_scopes(store, &p.source_trace_ids, &mut scopes)?;
    Ok(scopes)
}

fn resolve_dream_proposal_scope(
    store: &Store,
    kind: &str,
    target: &str,
    p: &DreamProposalInput,
    target_checks: &mut BTreeMap<(u8, String), RevisionCheck>,
) -> Result<String> {
    if kind == "update_ws_cautions" {
        let raw_ws = p
            .payload
            .get("workstream_slug")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| target.strip_prefix("ws:").unwrap_or(target).trim());
        if !raw_ws.is_empty() {
            if let Some(ws) = store.get_workstream_by_id_or_slug(raw_ws)? {
                if let Some(scope) = try_canonical_concrete_scope(store, &ws.scope_id)? {
                    target_checks.entry((0, ws.id.clone())).or_insert_with(|| {
                        RevisionCheck {
                            target: RevisionTarget::Workstream(ws.id),
                            expected_revision: ws.revision,
                        }
                    });
                    return Ok(scope);
                }
            }
        }
    } else if kind != "archive_learning" {
        if let Some(mem) = store.get_memory(target)? {
            if let Some(scope) = try_canonical_concrete_scope(store, &mem.scope_id)? {
                target_checks.entry((1, mem.id.clone())).or_insert_with(|| {
                    RevisionCheck {
                        target: RevisionTarget::Memory(mem.id),
                        expected_revision: mem.revision,
                    }
                });
                return Ok(scope);
            }
        }
    }

    let default_scope = store.try_resolve_canonical_scope(DEFAULT_SCOPE_ID)?;
    let cited_scopes = collect_dream_proposal_source_scopes(store, p)?;
    let non_personal: Vec<&String> = cited_scopes
        .iter()
        .filter(|s| s.as_str() != default_scope.as_str())
        .collect();
    if non_personal.len() == 1 {
        return Ok(non_personal[0].clone());
    }
    Ok(default_scope)
}

struct PlannedDreamProposals {
    scoped_ops: Vec<(String, OpPayload)>,
    proposal_ids: Vec<String>,
    skipped_duplicates: usize,
    target_checks: Vec<RevisionCheck>,
}

fn validate_dream_proposal_input(p: &DreamProposalInput) -> Result<(&str, &str, &str)> {
    let kind = p.kind.trim();
    if !ALLOWED_PROPOSAL_KINDS.contains(&kind) {
        return Err(
            CoreError::Validation(format!("unsupported dream proposal kind: {}", kind)).into(),
        );
    }
    let title = p.title.trim();
    let target_raw = p.target_memory_key.trim();
    let target = if kind == "archive_learning" && target_raw.is_empty() {
        "inbox:archive"
    } else {
        target_raw
    };
    if title.is_empty() || target.is_empty() {
        return Err(CoreError::Validation(
            "dream proposal requires non-empty title and target_memory_key".into(),
        )
        .into());
    }
    Ok((kind, title, target))
}

fn build_dream_proposal_ops(
    state: &AppState,
    run_id: &str,
    proposals: &[DreamProposalInput],
    now: &str,
) -> Result<PlannedDreamProposals> {
    let existing = state
        .store
        .list_reflection_proposals(None, 300, &ScopeFilter::All)?;
    let mut existing_sigs: HashSet<(String, String, String, String)> = existing
        .iter()
        .filter(|p| p.status == "pending" || p.status == "applied")
        .map(|p| {
            (
                state.store.resolve_canonical_scope(&p.scope_id),
                p.kind.clone(),
                p.target_memory_key.clone(),
                p.title.clone(),
            )
        })
        .collect();

    let mut scoped_ops = Vec::new();
    let mut proposal_ids = Vec::new();
    let mut skipped_duplicates = 0usize;
    let mut target_checks = BTreeMap::new();

    for p in proposals {
        let (kind, title, target) = validate_dream_proposal_input(p)?;
        let safe_title = state.store.guard_text(title)?;
        let safe_rationale = state.store.guard_text(p.rationale.trim())?;
        let scope =
            resolve_dream_proposal_scope(&state.store, kind, target, p, &mut target_checks)?;
        if !existing_sigs.insert((
            scope.clone(),
            kind.to_string(),
            target.to_string(),
            safe_title.clone(),
        )) {
            skipped_duplicates += 1;
            continue;
        }
        let id = format!("prp_{}", new_ulid());
        proposal_ids.push(id.clone());
        scoped_ops.push((
            scope,
            OpPayload::ReflectionProposalUpsert {
                id,
                kind: kind.to_string(),
                status: "pending".into(),
                title: safe_title,
                rationale: safe_rationale,
                target_memory_key: target.to_string(),
                payload: if p.payload.is_null() {
                    json!({})
                } else {
                    p.payload.clone()
                },
                source_trace_ids: p.source_trace_ids.clone(),
                source_learning_ids: p.source_learning_ids.clone(),
                source_turn_refs: p.source_turn_refs.clone(),
                dream_run_id: Some(run_id.to_string()),
                timestamp: now.to_string(),
            },
        ));
    }

    Ok(PlannedDreamProposals {
        scoped_ops,
        proposal_ids,
        skipped_duplicates,
        target_checks: target_checks.into_values().collect(),
    })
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
        return Err(CoreError::NotFound(format!("dream run not found: {}", run_id)).into());
    };
    if run.status != "running" {
        return Err(CoreError::Conflict(format!(
            "dream run {} is in status '{}', expected 'running'",
            run_id, run.status
        ))
        .into());
    }

    let now = now_utc_rfc3339();
    if !run.lease_expires_at.is_empty() && run.lease_expires_at <= now {
        return Err(CoreError::Conflict(format!(
            "CONFLICT: dream run {} lease expired at {}; re-prepare before completing",
            run_id, run.lease_expires_at
        ))
        .into());
    }
    let watermarks = compute_final_watermarks(state, &run, session_watermarks_override)?;
    let status_check = RevisionCheck {
        target: RevisionTarget::DreamRunStatus {
            run_id: run_id.to_string(),
            require_active_lease: true,
        },
        expected_revision: format!("running:{}", run.executor),
    };
    let final_notes = if notes.trim().is_empty() {
        "completed via host_cli".to_string()
    } else {
        notes.trim().to_string()
    };

    let input = DreamCommitInput {
        run: &run,
        proposals: &proposals,
        watermarks: &watermarks,
        notes: &final_notes,
        now: &now,
        status_check,
    };
    let (proposal_ids, skipped_duplicates) = commit_dream_with_target_cas(state, actor, &input)?;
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

struct DreamCommitInput<'a> {
    run: &'a DreamRun,
    proposals: &'a [DreamProposalInput],
    watermarks: &'a BTreeMap<String, i64>,
    notes: &'a str,
    now: &'a str,
    status_check: RevisionCheck,
}

fn commit_dream_with_target_cas(
    state: &AppState,
    actor: ActorRef,
    input: &DreamCommitInput<'_>,
) -> Result<(Vec<String>, usize)> {
    let run = input.run;
    for attempt in 0..3 {
        let mut planned =
            build_dream_proposal_ops(state, &run.run_id, input.proposals, input.now)?;
        planned.scoped_ops.push((
            DEFAULT_SCOPE_ID.to_string(),
            OpPayload::DreamRunUpsert {
                run_id: run.run_id.clone(),
                mode: run.mode.clone(),
                status: "completed".into(),
                executor: run.executor.clone(),
                lease_expires_at: String::new(),
                sessions_covered: run.sessions_covered.clone(),
                session_watermarks: input.watermarks.clone(),
                turns_scanned: run.turns_scanned,
                proposals_created: planned.proposal_ids.len() as i64,
                notes: input.notes.to_string(),
                started_at: run.started_at.clone(),
                completed_at: Some(input.now.to_string()),
            },
        ));
        let mut checks = Vec::with_capacity(1 + planned.target_checks.len());
        checks.push(input.status_check.clone());
        checks.extend(planned.target_checks);
        match state
            .store
            .commit_scoped_ops_checked_many(actor.clone(), planned.scoped_ops, &checks)
        {
            Ok(_) => return Ok((planned.proposal_ids, planned.skipped_duplicates)),
            Err(err)
                if attempt < 2
                    && err
                        .downcast_ref::<RevisionConflictError>()
                        .is_some_and(|rc| rc.target != run.run_id) =>
            {
                continue;
            }
            Err(err) => return Err(err),
        }
    }
    unreachable!("dream CAS loop always returns on final attempt")
}

pub fn abort_dream(state: &AppState, actor: ActorRef, run_id: &str, notes: &str) -> Result<Value> {
    let Some(run) = state.store.get_dream_run(run_id)? else {
        return Err(CoreError::NotFound(format!("dream run not found: {}", run_id)).into());
    };
    if run.status != "running" {
        return Err(CoreError::Conflict(format!(
            "dream run {} is in status '{}', expected 'running'",
            run_id, run.status
        ))
        .into());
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
