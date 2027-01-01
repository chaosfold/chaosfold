//! In-transaction authoritative receipt collection and checked local commit outcome validation.

use super::assets_recipes::{get_asset_by_id_in_conn, get_recipe_in_conn};
use super::evals_reflect::get_eval_case_in_conn;
use super::learnings::get_learning_by_internal_id_in_conn;
use super::memories_todos::{get_memory_in_conn, get_todo_in_conn};
use super::workstreams::get_workstream_in_conn;
use super::*;
use kernel_core::models::DailyNote;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct CommittedReceipts {
    pub(super) asset_records: HashMap<String, AssetRecord>,
    pub(super) recipe_records: HashMap<String, RecipeRecord>,
    pub(super) daily_notes: HashMap<String, DailyNote>,
    pub(super) memories: HashMap<String, MemoryRecord>,
    pub(super) todos: HashMap<String, Todo>,
    pub(super) workstreams: HashMap<String, Workstream>,
    pub(super) learnings: HashMap<String, LearningRecord>,
    pub(super) eval_cases: HashMap<String, EvalCaseRecord>,
}

fn collect_learning_receipt_in_tx(
    tx: &rusqlite::Transaction<'_>,
    out: &mut CommittedReceipts,
    payload: &OpPayload,
) -> Result<()> {
    let id = match payload {
        OpPayload::LearningCapture { id, .. } | OpPayload::LearningUpdateStatus { id, .. } => id,
        _ => return Ok(()),
    };
    if let Some(lrn) = get_learning_by_internal_id_in_conn(tx, id)? {
        out.learnings.insert(id.clone(), lrn.clone());
        out.learnings.insert(lrn.id.clone(), lrn);
    }
    Ok(())
}

/// Abort local CAS-checked multi-op batches BEFORE WAL append when their primary write
/// (`AssetUpsert`, `TodoDelete`, or `WorkstreamAddRef` / compaction archive) was causally
/// suppressed by a newer HLC or tombstone, preventing partial WAL commits of dependent edges
/// or unarchived workstream compactions. Never invoked during remote replay.
pub(super) fn validate_checked_local_outcomes(
    envelopes: &[OpEnvelope],
    revision_checks: &[RevisionCheck],
    purge_plan: &crate::apply::PurgeFilePlan,
    receipts: &CommittedReceipts,
) -> Result<()> {
    for asset_out in &purge_plan.asset_outcomes {
        if !asset_out.changed || !receipts.asset_records.contains_key(&asset_out.canonical_id) {
            return Err(kernel_core::error::CoreError::Conflict(format!(
                "asset write for '{}' was superseded by a newer revision or tombstone",
                asset_out.canonical_id
            ))
            .into());
        }
    }
    for td_out in &purge_plan.todo_delete_outcomes {
        let expects_live_todo = revision_checks.iter().any(|chk| {
            matches!(&chk.target, RevisionTarget::Todo(id) if id == &td_out.id)
                && !chk.expected_revision.is_empty()
        });
        if expects_live_todo && !td_out.deleted {
            return Err(kernel_core::error::CoreError::Conflict(format!(
                "todo delete for '{}' was superseded by a newer revision",
                td_out.id
            ))
            .into());
        }
    }
    let has_ws_upsert = envelopes
        .iter()
        .any(|e| matches!(e.payload, OpPayload::WorkstreamUpsert { .. }));
    for ref_out in &purge_plan.workstream_ref_outcomes {
        let archive_lost = has_ws_upsert && ref_out.ref_id != ref_out.requested_ref_id;
        if ref_out.suppressed_by_tombstone || archive_lost {
            return Err(kernel_core::error::CoreError::Conflict(format!(
                "workstream ref write '{}' for '{}' was superseded by a newer revision or tombstone",
                ref_out.name, ref_out.canonical_workstream_id
            ))
            .into());
        }
    }
    Ok(())
}

/// Normalize every in-batch `AssetMutationOutcome::canonical_id` against the final
/// transaction-end alias map AND mark any write whose causal epoch was erased by a later
/// same-batch tombstone as `changed = false` so `validate_checked_local_outcomes` never
/// authorizes a tombstoned primary write simply because a subsequent op recreated the asset (`F16`).
pub(super) fn normalize_committed_asset_outcomes_in_tx(
    tx: &rusqlite::Transaction<'_>,
    envelopes: &[OpEnvelope],
    asset_outcomes: &mut [crate::apply::AssetMutationOutcome],
) -> Result<()> {
    for asset_out in asset_outcomes {
        asset_out.canonical_id =
            crate::apply::resolve_asset_canonical_id(tx, &asset_out.canonical_id)?;
        if !asset_out.changed {
            continue;
        }
        if let Some(tomb) = crate::apply::load_tombstone(
            tx,
            crate::apply::KIND_ASSET,
            &asset_out.canonical_id,
        )? {
            if let Some(env) = envelopes.iter().find(|e| e.op_id == asset_out.op_id) {
                let hlc_sort = env.hlc.sort_key();
                if (1i64, hlc_sort.as_str(), env.op_id.as_str())
                    <= (1i64, tomb.hlc_sort.as_str(), tomb.source_op_id.as_str())
                {
                    asset_out.changed = false;
                }
            }
        }
    }
    Ok(())
}

pub(super) fn collect_committed_receipts_in_tx(
    tx: &rusqlite::Transaction<'_>,
    data_store_dir: &Path,
    envelopes: &[OpEnvelope],
) -> Result<CommittedReceipts> {
    let mut out = CommittedReceipts::default();
    for env in envelopes {
        match &env.payload {
            OpPayload::DailyNoteUpsert { date, .. } => {
                if let Some(note) = crate::daily::get_daily_note_in_conn(tx, date)? {
                    out.daily_notes.insert(date.clone(), note);
                }
            }
            OpPayload::MemoryUpsert { key, .. } => {
                if let Some(mem) = get_memory_in_conn(tx, key)? {
                    out.memories.insert(key.clone(), mem);
                }
            }
            OpPayload::TodoUpsert { id, .. } => {
                if let Some(todo) = get_todo_in_conn(tx, id, data_store_dir)? {
                    out.todos.insert(id.clone(), todo);
                }
            }
            OpPayload::WorkstreamUpsert { id, slug, .. } => {
                let ws_opt = match get_workstream_in_conn(tx, id)? {
                    Some(ws) => Some(ws),
                    None => get_workstream_in_conn(tx, slug)?,
                };
                if let Some(ws) = ws_opt {
                    out.workstreams.insert(id.clone(), ws.clone());
                    out.workstreams.insert(ws.id.clone(), ws);
                }
            }
            OpPayload::AssetUpsert { id, .. } => {
                // Strict active canonical-ID lookup prevents aliasing a deleted asset ID to an
                // unrelated asset that later claimed the same URI within the same batch.
                if let Some(asset) = get_asset_by_id_in_conn(tx, id)? {
                    out.asset_records.insert(id.clone(), asset.clone());
                    out.asset_records.insert(asset.id.clone(), asset.clone());
                    out.asset_records.insert(asset.uri.clone(), asset);
                }
            }
            OpPayload::RecipeUpsert { id, uri, .. } => {
                let rec_opt = match get_recipe_in_conn(tx, id)? {
                    Some(rec) => Some(rec),
                    None => get_recipe_in_conn(tx, uri)?,
                };
                if let Some(rec) = rec_opt {
                    out.recipe_records.insert(id.clone(), rec.clone());
                    out.recipe_records.insert(uri.clone(), rec.clone());
                    out.recipe_records.insert(rec.id.clone(), rec.clone());
                    out.recipe_records.insert(rec.uri.clone(), rec);
                }
            }
            OpPayload::WorkstreamAddRef { workstream_id, .. } => {
                if let Some(ws) = get_workstream_in_conn(tx, workstream_id)? {
                    out.workstreams.insert(workstream_id.clone(), ws.clone());
                    out.workstreams.insert(ws.id.clone(), ws);
                }
            }
            OpPayload::LearningCapture { .. } | OpPayload::LearningUpdateStatus { .. } => {
                collect_learning_receipt_in_tx(tx, &mut out, &env.payload)?;
            }
            OpPayload::EvalCaseUpsert { case_id, .. } => {
                if let Some(eval_case) = get_eval_case_in_conn(tx, case_id)? {
                    out.eval_cases.insert(case_id.clone(), eval_case);
                }
            }
            _ => {}
        }
    }
    Ok(out)
}
