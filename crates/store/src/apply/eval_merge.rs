use crate::telemetry::step_merge::{
    merge_non_empty_min, merge_opt_non_empty_min, merge_recall_steps_bounded, recall_outcome_wins,
    MAX_RECALL_TRACE_STEP_BYTES,
};
pub use crate::telemetry::step_merge::MAX_RECALL_TRACE_STEPS;
use anyhow::Result;
use rusqlite::{params, OptionalExtension, Transaction};
use serde_json::Value;

pub(crate) struct EvalCaseUpsertRow<'a> {
    pub id: &'a str,
    pub scope_id: &'a str,
    pub raw_scope_id: &'a str,
    pub case_id: &'a str,
    pub suite: &'a str,
    pub case_type: &'a str,
    pub status: &'a str,
    pub description: &'a str,
    pub question: &'a str,
    pub active_answer_id: &'a str,
    pub current_answer_json: &'a str,
    pub answer_history_json: &'a str,
    pub evidence_json: &'a str,
    pub diagnostics_json: &'a str,
    pub tags_json: &'a str,
    pub hlc_sort: &'a str,
    pub updated_at: &'a str,
}

struct ExistingEvalMeta {
    id: String,
    hlc_sort: String,
    updated_at: String,
    active_answer_id: String,
    status: String,
    suite: String,
    case_type: String,
    question: String,
    description: String,
    current_answer_json: String,
    answer_history_json: String,
    evidence_json: String,
    diagnostics_json: String,
    tags_json: String,
}

impl ExistingEvalMeta {
    fn order_key(&self) -> [&str; 13] {
        [
            &self.hlc_sort,
            &self.updated_at,
            &self.active_answer_id,
            &self.status,
            &self.suite,
            &self.case_type,
            &self.question,
            &self.description,
            &self.current_answer_json,
            &self.answer_history_json,
            &self.evidence_json,
            &self.diagnostics_json,
            &self.tags_json,
        ]
    }
}

impl EvalCaseUpsertRow<'_> {
    fn order_key(&self) -> [&str; 13] {
        [
            self.hlc_sort,
            self.updated_at,
            self.active_answer_id,
            self.status,
            self.suite,
            self.case_type,
            self.question,
            self.description,
            self.current_answer_json,
            self.answer_history_json,
            self.evidence_json,
            self.diagnostics_json,
            self.tags_json,
        ]
    }
}

fn load_matching_eval_cases(
    tx: &Transaction<'_>,
    case_id: &str,
    id: &str,
) -> rusqlite::Result<Vec<ExistingEvalMeta>> {
    let mut stmt = tx.prepare(
        "SELECT id, hlc_sort, updated_at, active_answer_id, status, suite, case_type,
                question, description, current_answer_json, answer_history_json,
                evidence_json, diagnostics_json, tags_json
         FROM eval_cases WHERE case_id = ?1 OR id = ?2 ORDER BY id ASC",
    )?;
    let rows = stmt.query_map(params![case_id, id], |r| {
        Ok(ExistingEvalMeta {
            id: r.get(0)?,
            hlc_sort: r.get(1)?,
            updated_at: r.get(2)?,
            active_answer_id: r.get(3)?,
            status: r.get(4)?,
            suite: r.get(5)?,
            case_type: r.get(6)?,
            question: r.get(7)?,
            description: r.get(8)?,
            current_answer_json: r.get(9)?,
            answer_history_json: r.get(10)?,
            evidence_json: r.get(11)?,
            diagnostics_json: r.get(12)?,
            tags_json: r.get(13)?,
        })
    })?;
    rows.collect()
}

fn insert_eval_case_row(
    tx: &Transaction<'_>,
    canonical_id: &str,
    row: &EvalCaseUpsertRow<'_>,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO eval_cases(
            id, scope_id, raw_scope_id, case_id, suite, case_type, status, description, question,
            active_answer_id, current_answer_json, answer_history_json,
            evidence_json, diagnostics_json, tags_json, hlc_sort, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
        params![
            canonical_id, row.scope_id, row.raw_scope_id, row.case_id, row.suite, row.case_type,
            row.status, row.description, row.question, row.active_answer_id,
            row.current_answer_json, row.answer_history_json, row.evidence_json,
            row.diagnostics_json, row.tags_json, row.hlc_sort, row.updated_at,
        ],
    )?;
    Ok(())
}

/// Single semantic authority for `eval_cases` identity & LWW merge shared by incremental OpLog
/// apply and snapshot restore/merge (`P1-04`). Converges duplicate natural-key (`case_id`)
/// creates deterministically to `min(ids)` and picks content via a strict total order.
pub(crate) fn upsert_eval_case_canonical(
    tx: &Transaction<'_>,
    row: &EvalCaseUpsertRow<'_>,
    merge_lww: bool,
) -> Result<bool> {
    let matches = load_matching_eval_cases(tx, row.case_id, row.id)?;
    if matches.is_empty() {
        insert_eval_case_row(tx, row.id, row)?;
        return Ok(true);
    }
    let canonical_id = matches
        .iter()
        .map(|m| m.id.as_str())
        .chain(std::iter::once(row.id))
        .min()
        .expect("non-empty eval match set")
        .to_string();
    let best = matches
        .iter()
        .max_by(|a, b| a.order_key().cmp(&b.order_key()))
        .expect("non-empty eval match set");
    let incoming_wins = !merge_lww || row.order_key() > best.order_key();
    if !incoming_wins {
        for m in &matches {
            if m.id != best.id {
                tx.execute("DELETE FROM eval_cases WHERE id = ?1", [&m.id])?;
            }
        }
        if canonical_id != best.id {
            tx.execute(
                "UPDATE eval_cases SET id = ?1 WHERE id = ?2",
                params![&canonical_id, &best.id],
            )?;
        }
        return Ok(false);
    }
    for m in &matches {
        tx.execute("DELETE FROM eval_cases WHERE id = ?1", [&m.id])?;
    }
    insert_eval_case_row(tx, &canonical_id, row)?;
    Ok(true)
}

pub(crate) struct RecallTraceUpsertRow<'a> {
    pub trace_id: &'a str,
    pub session_id: Option<&'a str>,
    pub question: &'a str,
    pub steps: Vec<Value>,
    pub outcome: &'a str,
    pub notes: &'a str,
    pub missing_target: &'a str,
    pub created_at: &'a str,
    pub updated_at: &'a str,
}

fn merge_recall_steps(cur: Vec<Value>, inc: Vec<Value>) -> Vec<Value> {
    merge_recall_steps_bounded(cur, inc, MAX_RECALL_TRACE_STEPS, MAX_RECALL_TRACE_STEP_BYTES)
}

pub(crate) struct RecallTraceMergeResult {
    pub suppressed_by_retention: bool,
}

fn is_recall_trace_pruned(tx: &Transaction<'_>, trace_id: &str) -> rusqlite::Result<bool> {
    Ok(super::load_tombstone(tx, super::KIND_RECALL_TRACE, trace_id)?
        .is_some_and(|t| !t.pruned_through_hlc.is_empty()))
}

struct ExistingRecallTrace {
    session_id: Option<String>,
    question: String,
    steps_raw: String,
    outcome: String,
    notes: String,
    missing_target: String,
    created_at: String,
    updated_at: String,
}

fn load_existing_recall_trace(
    tx: &Transaction<'_>,
    trace_id: &str,
) -> rusqlite::Result<Option<ExistingRecallTrace>> {
    tx.query_row(
        "SELECT session_id, question, steps_json, outcome, notes, missing_target, created_at, updated_at
         FROM recall_traces WHERE trace_id = ?1",
        [trace_id],
        |r| {
            Ok(ExistingRecallTrace {
                session_id: r.get(0)?,
                question: r.get(1)?,
                steps_raw: r.get(2)?,
                outcome: r.get(3)?,
                notes: r.get(4)?,
                missing_target: r.get(5)?,
                created_at: r.get(6)?,
                updated_at: r.get(7)?,
            })
        },
    )
    .optional()
}

/// Single semantic authority for order-independent join-semilattice `recall_traces` merge
/// shared by incremental OpLog apply and snapshot restore/merge (`P1-05`, `P2-10`, `R13-P1-07`).
pub(crate) fn upsert_recall_trace_canonical(
    tx: &Transaction<'_>,
    row: RecallTraceUpsertRow<'_>,
) -> Result<RecallTraceMergeResult> {
    if is_recall_trace_pruned(tx, row.trace_id)? {
        tx.execute("DELETE FROM recall_traces WHERE trace_id = ?1", [row.trace_id])?;
        return Ok(RecallTraceMergeResult {
            suppressed_by_retention: true,
        });
    }
    let existing = load_existing_recall_trace(tx, row.trace_id)?;
    let (session_id, question, merged_steps, outcome, notes, missing_target, created_at, updated_at) =
        match existing {
            None => (
                row.session_id.map(str::trim).filter(|s| !s.is_empty()).map(ToString::to_string),
                row.question.to_string(),
                merge_recall_steps(Vec::new(), row.steps),
                row.outcome.to_string(),
                row.notes.to_string(),
                row.missing_target.to_string(),
                row.created_at.to_string(),
                row.updated_at.to_string(),
            ),
            Some(cur) => {
                let cur_steps = serde_json::from_str::<Vec<Value>>(&cur.steps_raw).unwrap_or_default();
                let steps = merge_recall_steps(cur_steps, row.steps);
                let sid = merge_opt_non_empty_min(cur.session_id.as_deref(), row.session_id);
                let q = merge_non_empty_min(&cur.question, row.question);
                let cre = merge_non_empty_min(&cur.created_at, row.created_at);
                let inc_wins = recall_outcome_wins(
                    (row.outcome, row.updated_at, row.notes, row.missing_target),
                    (cur.outcome.as_str(), cur.updated_at.as_str(), cur.notes.as_str(), cur.missing_target.as_str()),
                );
                let (out, n, m, upd) = if inc_wins {
                    (row.outcome.to_string(), row.notes.to_string(), row.missing_target.to_string(), row.updated_at.to_string())
                } else {
                    (cur.outcome, cur.notes, cur.missing_target, cur.updated_at)
                };
                (sid, q, steps, out, n, m, cre, upd)
            }
        };

    let steps_json = serde_json::to_string(&merged_steps)?;
    tx.execute(
        "INSERT OR REPLACE INTO recall_traces(
            trace_id, session_id, question, steps_json, outcome, notes, missing_target, created_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            row.trace_id, session_id, question, steps_json, outcome, notes, missing_target,
            created_at, updated_at,
        ],
    )?;
    Ok(RecallTraceMergeResult {
        suppressed_by_retention: false,
    })
}
