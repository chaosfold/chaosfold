use super::{
    enforce_single_tombstone, load_tombstone, resolve_scope_in_tx, upsert_eval_case_canonical,
    upsert_recall_trace_canonical, upsert_tombstone, upsert_transcript_session_watermark, DirtyFts,
    EvalCaseUpsertRow, RecallTraceUpsertRow, TombstoneUpsert, KIND_REFLECTION_PROPOSAL,
};
use crate::activation::{
    apply_recall_trace_activation, record_activation_pulse_for_op, RecallTraceActivationInput,
};
use anyhow::Result;
use kernel_core::ops::{OpEnvelope, OpPayload};
use rusqlite::{params, OptionalExtension, Transaction};

fn apply_eval_case_upsert(
    tx: &Transaction<'_>,
    env: &OpEnvelope,
    hlc_sort: &str,
    dirty: &mut DirtyFts,
) -> Result<()> {
    let OpPayload::EvalCaseUpsert {
        id, case_id, suite, case_type, status, description, question, active_answer_id,
        current_answer, answer_history, evidence, diagnostics, tags, timestamp,
    } = &env.payload
    else {
        unreachable!()
    };
    let current_answer_json = serde_json::to_string(current_answer)?;
    let answer_history_json = serde_json::to_string(answer_history)?;
    let evidence_json = serde_json::to_string(evidence)?;
    let diagnostics_json = serde_json::to_string(diagnostics)?;
    let tags_json = serde_json::to_string(tags)?;
    let canon_scope = resolve_scope_in_tx(tx, &env.scope_id)?;
    let _ = upsert_eval_case_canonical(
        tx,
        &EvalCaseUpsertRow {
            id,
            scope_id: &canon_scope,
            raw_scope_id: &env.scope_id,
            case_id,
            suite,
            case_type,
            status,
            description,
            question,
            active_answer_id,
            current_answer_json: &current_answer_json,
            answer_history_json: &answer_history_json,
            evidence_json: &evidence_json,
            diagnostics_json: &diagnostics_json,
            tags_json: &tags_json,
            hlc_sort,
            updated_at: timestamp,
        },
        true,
    )?;
    for m in evidence["source_memory_ids"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
    {
        dirty
            .purge_plan
            .touched_activation_keys
            .extend(record_activation_pulse_for_op(
                tx,
                &env.op_id,
                "v",
                m,
                timestamp,
                None,
                0.40,
                0.35,
            )?);
    }
    Ok(())
}

fn apply_recall_trace_upsert(tx: &Transaction<'_>, env: &OpEnvelope, dirty: &mut DirtyFts) -> Result<()> {
    let OpPayload::RecallTraceUpsert {
        trace_id, session_id, question, step, outcome, notes, missing_target, timestamp,
    } = &env.payload
    else {
        unreachable!()
    };
    let steps = step.clone().into_iter().collect();
    let _merge = upsert_recall_trace_canonical(
        tx,
        RecallTraceUpsertRow {
            trace_id,
            session_id: session_id.as_deref(),
            question,
            steps,
            outcome: outcome.as_deref().unwrap_or("pending"),
            notes: notes.as_deref().unwrap_or(""),
            missing_target: missing_target.as_deref().unwrap_or(""),
            created_at: timestamp,
            updated_at: timestamp,
        },
    )?;
    // Activation facts are strictly decoupled from diagnostic `recall_traces` TTL retention:
    // even if `trace_id` was already pruned, late activation steps/feedback MUST still record
    // into the exact G-Set fact tables so `Project(C(H) join F) = Project(H join F)` holds.
    let touched = apply_recall_trace_activation(
        tx,
        &RecallTraceActivationInput {
            op_id: &env.op_id,
            trace_id,
            new_step: step.as_ref(),
            new_outcome: outcome.as_deref(),
            timestamp,
        },
    )?;
    dirty.purge_plan.touched_activation_keys.extend(touched);
    Ok(())
}

pub(crate) struct DreamRunOrderKey<'a> {
    pub status: &'a str,
    pub ts: &'a str,
    pub lease_expires_at: &'a str,
    pub turns_scanned: i64,
    pub proposals_created: i64,
    pub notes: &'a str,
    pub session_watermarks_json: &'a str,
    pub sessions_covered_json: &'a str,
    pub raw_scope_id: &'a str,
    pub mode: &'a str,
    pub executor: &'a str,
    pub started_at: &'a str,
    pub completed_at: &'a str,
}

/// Single semantic authority for monotonic `DreamRun` total ordering across incremental apply and
/// snapshot LWW merge (`P2-15`, `P1-04`): terminal states (`completed`/`aborted`) strictly
/// dominate `running`; ties break injectively across every replicated column using `>=` so
/// identical-ms concurrent completions with differing watermarks or metadata commute strictly.
pub(crate) fn dream_run_cur_dominates(
    cur: &DreamRunOrderKey<'_>,
    inc: &DreamRunOrderKey<'_>,
) -> bool {
    let cur_primary = (
        u8::from(cur.status != "running"),
        cur.ts,
        cur.status,
        cur.lease_expires_at,
        cur.turns_scanned,
        cur.proposals_created,
        cur.notes,
    );
    let inc_primary = (
        u8::from(inc.status != "running"),
        inc.ts,
        inc.status,
        inc.lease_expires_at,
        inc.turns_scanned,
        inc.proposals_created,
        inc.notes,
    );
    match cur_primary.cmp(&inc_primary) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => {
            let cur_tie = [
                cur.session_watermarks_json,
                cur.sessions_covered_json,
                cur.raw_scope_id,
                cur.mode,
                cur.executor,
                cur.started_at,
                cur.completed_at,
            ];
            let inc_tie = [
                inc.session_watermarks_json,
                inc.sessions_covered_json,
                inc.raw_scope_id,
                inc.mode,
                inc.executor,
                inc.started_at,
                inc.completed_at,
            ];
            cur_tie >= inc_tie
        }
    }
}

pub(crate) struct OwnedDreamRunOrderKey {
    pub status: String,
    pub ts: String,
    pub lease_expires_at: String,
    pub turns_scanned: i64,
    pub proposals_created: i64,
    pub notes: String,
    pub session_watermarks_json: String,
    pub sessions_covered_json: String,
    pub raw_scope_id: String,
    pub mode: String,
    pub executor: String,
    pub started_at: String,
    pub completed_at: String,
}

impl OwnedDreamRunOrderKey {
    pub(crate) fn as_ref(&self) -> DreamRunOrderKey<'_> {
        DreamRunOrderKey {
            status: &self.status,
            ts: &self.ts,
            lease_expires_at: &self.lease_expires_at,
            turns_scanned: self.turns_scanned,
            proposals_created: self.proposals_created,
            notes: &self.notes,
            session_watermarks_json: &self.session_watermarks_json,
            sessions_covered_json: &self.sessions_covered_json,
            raw_scope_id: &self.raw_scope_id,
            mode: &self.mode,
            executor: &self.executor,
            started_at: &self.started_at,
            completed_at: &self.completed_at,
        }
    }
}

pub(crate) fn load_dream_run_order_key(
    tx: &Transaction<'_>,
    run_id: &str,
) -> rusqlite::Result<Option<OwnedDreamRunOrderKey>> {
    tx.query_row(
        "SELECT status, COALESCE(completed_at, started_at), lease_expires_at,
                turns_scanned, proposals_created, notes,
                session_watermarks_json, sessions_covered_json, raw_scope_id,
                mode, executor, started_at, COALESCE(completed_at, '')
         FROM dream_runs WHERE run_id = ?1",
        [run_id],
        |r| {
            Ok(OwnedDreamRunOrderKey {
                status: r.get(0)?,
                ts: r.get(1)?,
                lease_expires_at: r.get(2)?,
                turns_scanned: r.get(3)?,
                proposals_created: r.get(4)?,
                notes: r.get(5)?,
                session_watermarks_json: r.get(6)?,
                sessions_covered_json: r.get(7)?,
                raw_scope_id: r.get(8)?,
                mode: r.get(9)?,
                executor: r.get(10)?,
                started_at: r.get(11)?,
                completed_at: r.get(12)?,
            })
        },
    )
    .optional()
}

fn apply_dream_run_upsert(tx: &Transaction<'_>, env: &OpEnvelope) -> Result<()> {
    let OpPayload::DreamRunUpsert {
        run_id, mode, status, executor, lease_expires_at, sessions_covered, session_watermarks,
        turns_scanned, proposals_created, notes, started_at, completed_at,
    } = &env.payload
    else {
        unreachable!()
    };
    let sessions_json = serde_json::to_string(sessions_covered)?;
    let watermarks_json = serde_json::to_string(session_watermarks)?;
    let inc_key = DreamRunOrderKey {
        status,
        ts: completed_at.as_deref().unwrap_or(started_at.as_str()),
        lease_expires_at,
        turns_scanned: *turns_scanned,
        proposals_created: *proposals_created,
        notes,
        session_watermarks_json: &watermarks_json,
        sessions_covered_json: &sessions_json,
        raw_scope_id: &env.scope_id,
        mode,
        executor,
        started_at,
        completed_at: completed_at.as_deref().unwrap_or(""),
    };
    let skip_row_update = load_dream_run_order_key(tx, run_id)?
        .as_ref()
        .is_some_and(|cur| dream_run_cur_dominates(&cur.as_ref(), &inc_key));
    if !skip_row_update {
        let canon_scope = resolve_scope_in_tx(tx, &env.scope_id)?;
        tx.execute(
            "INSERT INTO dream_runs(run_id, scope_id, raw_scope_id, mode, status, executor, lease_expires_at,
                sessions_covered_json, session_watermarks_json, turns_scanned, proposals_created, notes, started_at, completed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
             ON CONFLICT(run_id) DO UPDATE SET
                scope_id = excluded.scope_id,
                raw_scope_id = excluded.raw_scope_id,
                mode = excluded.mode,
                status = excluded.status,
                executor = excluded.executor,
                lease_expires_at = excluded.lease_expires_at,
                sessions_covered_json = excluded.sessions_covered_json,
                session_watermarks_json = excluded.session_watermarks_json,
                turns_scanned = excluded.turns_scanned,
                proposals_created = excluded.proposals_created,
                notes = excluded.notes,
                started_at = excluded.started_at,
                completed_at = excluded.completed_at",
            params![
                run_id, canon_scope, env.scope_id, mode, status, executor, lease_expires_at,
                sessions_json, watermarks_json, turns_scanned, proposals_created, notes, started_at,
                completed_at,
            ],
        )?;
    }
    if status == "completed" {
        let canon_scope = resolve_scope_in_tx(tx, &env.scope_id)?;
        for (sid, max_turn) in session_watermarks {
            upsert_transcript_session_watermark(tx, sid, &canon_scope, &env.scope_id, *max_turn)?;
        }
    }
    Ok(())
}

pub(crate) struct ReflectionProposalUpsertRow<'a> {
    pub id: &'a str,
    pub scope_id: &'a str,
    pub raw_scope_id: &'a str,
    pub kind: &'a str,
    pub status: &'a str,
    pub title: &'a str,
    pub rationale: &'a str,
    pub target_memory_key: &'a str,
    pub payload_json: &'a str,
    pub source_trace_ids_json: &'a str,
    pub source_learning_ids_json: &'a str,
    pub source_turn_refs_json: &'a str,
    pub dream_run_id: Option<&'a str>,
    pub created_at: &'a str,
    pub resolved_at: Option<&'a str>,
    pub hlc_sort: &'a str,
    pub source_op_id: &'a str,
}

fn non_empty_min_ts(a: &str, b: &str) -> String {
    if !a.is_empty() && (b.is_empty() || a < b) {
        a.to_string()
    } else {
        b.to_string()
    }
}

fn resolve_proposal_tombstone_overlay(
    tx: &Transaction<'_>,
    row: &ReflectionProposalUpsertRow<'_>,
) -> Result<Option<(String, Option<String>, Option<super::EntityTombstone>)>> {
    if row.status != "pending" {
        upsert_tombstone(
            tx,
            &TombstoneUpsert {
                entity_kind: KIND_REFLECTION_PROPOSAL,
                entity_id: row.id,
                natural_key: "",
                hlc_sort: row.hlc_sort,
                source_op_id: row.source_op_id,
                terminal_status: row.status,
                pruned_through_hlc: "",
                payload_json: "",
                updated_at: row.resolved_at.unwrap_or(row.created_at),
            },
        )?;
    }
    let tomb = load_tombstone(tx, KIND_REFLECTION_PROPOSAL, row.id)?;
    let (eff_status, eff_resolved_at) = match tomb.as_ref() {
        Some(t)
            if !t.pruned_through_hlc.is_empty()
                && row.hlc_sort <= t.pruned_through_hlc.as_str() =>
        {
            return Ok(None);
        }
        Some(t) if row.hlc_sort <= t.hlc_sort.as_str() => {
            let res = (!t.updated_at.is_empty())
                .then(|| t.updated_at.clone())
                .or_else(|| row.resolved_at.map(str::to_string));
            (t.terminal_status.clone(), res)
        }
        _ => (row.status.to_string(), row.resolved_at.map(str::to_string)),
    };
    Ok(Some((eff_status, eff_resolved_at, tomb)))
}

fn reconcile_existing_proposal_row(
    tx: &Transaction<'_>,
    row: &ReflectionProposalUpsertRow<'_>,
    tomb: Option<&super::EntityTombstone>,
) -> Result<Option<String>> {
    let existing: Option<(String, String, String, String, String, String, String)> = tx
        .query_row(
            "SELECT hlc_sort, created_at, status, title, rationale, target_memory_key, payload_json
             FROM reflection_proposals WHERE id = ?1",
            params![row.id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )
        .optional()?;
    let Some((cur_hlc, cur_created, cur_status, cur_title, cur_rat, cur_target, cur_payload)) =
        existing
    else {
        return Ok(Some(row.created_at.to_string()));
    };
    let final_created = non_empty_min_ts(&cur_created, row.created_at);
    let cur_key = (
        cur_hlc.as_str(),
        u8::from(cur_status != "pending"),
        cur_title.as_str(),
        cur_rat.as_str(),
        cur_target.as_str(),
        cur_payload.as_str(),
    );
    let inc_key = (
        row.hlc_sort,
        u8::from(row.status != "pending"),
        row.title,
        row.rationale,
        row.target_memory_key,
        row.payload_json,
    );
    if cur_key >= inc_key {
        if final_created != cur_created {
            tx.execute(
                "UPDATE reflection_proposals SET created_at = ?2 WHERE id = ?1",
                params![row.id, &final_created],
            )?;
        }
        if let Some(t) = tomb {
            enforce_single_tombstone(tx, t)?;
        }
        return Ok(None);
    }
    Ok(Some(final_created))
}

/// Single semantic authority for `reflection_proposals` upsert and snapshot merge.
/// Keeps `reflection_proposals.hlc_sort` strictly as the content HLC while overlaying terminal
/// status/resolved_at from `entity_tombstones` so out-of-order resolves never inflate content HLCs.
pub(crate) fn upsert_reflection_proposal_canonical(
    tx: &Transaction<'_>,
    row: &ReflectionProposalUpsertRow<'_>,
    merge_lww: bool,
) -> Result<bool> {
    let Some((eff_status, eff_resolved_at, tomb)) = resolve_proposal_tombstone_overlay(tx, row)?
    else {
        return Ok(false);
    };
    let final_created = if merge_lww {
        match reconcile_existing_proposal_row(tx, row, tomb.as_ref())? {
            Some(c) => c,
            None => return Ok(false),
        }
    } else {
        row.created_at.to_string()
    };
    tx.execute(
        "INSERT OR REPLACE INTO reflection_proposals(id, scope_id, raw_scope_id, kind, status,
            title, rationale, target_memory_key, payload_json, source_trace_ids_json,
            source_learning_ids_json, source_turn_refs_json, dream_run_id, created_at,
            resolved_at, hlc_sort)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
        params![
            row.id, row.scope_id, row.raw_scope_id, row.kind, eff_status, row.title, row.rationale,
            row.target_memory_key, row.payload_json, row.source_trace_ids_json,
            row.source_learning_ids_json, row.source_turn_refs_json, row.dream_run_id,
            final_created, eff_resolved_at, row.hlc_sort,
        ],
    )?;
    Ok(true)
}

fn apply_reflection_proposal_upsert(
    tx: &Transaction<'_>,
    env: &OpEnvelope,
    hlc_sort: &str,
) -> Result<()> {
    let OpPayload::ReflectionProposalUpsert {
        id, kind, status, title, rationale, target_memory_key, payload, source_trace_ids,
        source_learning_ids, source_turn_refs, dream_run_id, timestamp,
    } = &env.payload
    else {
        unreachable!()
    };
    let canon_scope = resolve_scope_in_tx(tx, &env.scope_id)?;
    let payload_json = serde_json::to_string(payload)?;
    let source_trace_ids_json = serde_json::to_string(source_trace_ids)?;
    let source_learning_ids_json = serde_json::to_string(source_learning_ids)?;
    let source_turn_refs_json = serde_json::to_string(source_turn_refs)?;
    let _ = upsert_reflection_proposal_canonical(
        tx,
        &ReflectionProposalUpsertRow {
            id,
            scope_id: &canon_scope,
            raw_scope_id: &env.scope_id,
            kind,
            status,
            title,
            rationale,
            target_memory_key,
            payload_json: &payload_json,
            source_trace_ids_json: &source_trace_ids_json,
            source_learning_ids_json: &source_learning_ids_json,
            source_turn_refs_json: &source_turn_refs_json,
            dream_run_id: dream_run_id.as_deref(),
            created_at: timestamp,
            resolved_at: None,
            hlc_sort,
            source_op_id: &env.op_id,
        },
        true,
    )?;
    Ok(())
}

pub(super) fn apply_eval_or_reflect_op(
    tx: &Transaction<'_>,
    env: &OpEnvelope,
    hlc_sort: &str,
    dirty: &mut DirtyFts,
) -> Result<()> {
    match &env.payload {
        OpPayload::EvalCaseUpsert { .. } => apply_eval_case_upsert(tx, env, hlc_sort, dirty),
        OpPayload::EvalRunAppend { run_id, case_id, verdict, trace_id, summary, ran_at } => {
            let canon_scope = resolve_scope_in_tx(tx, &env.scope_id)?;
            let summary_json = serde_json::to_string(summary)?;
            tx.execute(
                "INSERT OR IGNORE INTO eval_runs(run_id, case_id, scope_id, raw_scope_id, verdict, trace_id, summary_json, ran_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![run_id, case_id, canon_scope, env.scope_id, verdict, trace_id, summary_json, ran_at],
            )?;
            Ok(())
        }
        OpPayload::RecallTraceUpsert { .. } => apply_recall_trace_upsert(tx, env, dirty),
        OpPayload::ReflectionProposalUpsert { .. } => {
            apply_reflection_proposal_upsert(tx, env, hlc_sort)
        }
        OpPayload::ReflectionProposalResolve { id, status, timestamp } => {
            upsert_tombstone(
                tx,
                &TombstoneUpsert {
                    entity_kind: KIND_REFLECTION_PROPOSAL,
                    entity_id: id,
                    natural_key: "",
                    hlc_sort,
                    source_op_id: &env.op_id,
                    terminal_status: status,
                    pruned_through_hlc: "",
                    payload_json: "",
                    updated_at: timestamp,
                },
            )?;
            if let Some(t) = load_tombstone(tx, KIND_REFLECTION_PROPOSAL, id)? {
                enforce_single_tombstone(tx, &t)?;
            }
            Ok(())
        }
        OpPayload::DreamRunUpsert { .. } => apply_dream_run_upsert(tx, env),
        _ => unreachable!(),
    }
}
