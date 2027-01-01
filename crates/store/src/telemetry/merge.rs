use super::{LocalRecallTraceRecord, TraceProvenance};
use super::step_merge::{
    merge_non_empty_min, merge_opt_non_empty_min, merge_recall_steps_bounded, recall_outcome_wins,
    MAX_RECALL_TRACE_STEPS, MAX_RECALL_TRACE_STEP_BYTES,
};
use kernel_core::models::RecallTraceRecord;
use kernel_core::scope::ScopeFilter;
use std::collections::{BTreeMap, HashMap, HashSet};

struct MergedCandidate {
    record: RecallTraceRecord,
    provenance: TraceProvenance,
}

fn resolve_from_map(redirects: &BTreeMap<String, String>, raw: &str) -> String {
    let mut cur = raw.trim().to_string();
    for _ in 0..16 {
        let Some(next) = redirects.get(&cur) else {
            break;
        };
        if next == &cur {
            break;
        }
        cur = next.clone();
    }
    cur
}

fn local_to_record(local: LocalRecallTraceRecord) -> RecallTraceRecord {
    RecallTraceRecord {
        trace_id: local.trace_id,
        session_id: local.session_id,
        question: local.question,
        steps: local.steps,
        outcome: "pending".to_string(),
        notes: String::new(),
        missing_target: String::new(),
        created_at: local.created_at,
        updated_at: local.updated_at,
    }
}

fn merge_two_records(
    cur: RecallTraceRecord,
    inc: RecallTraceRecord,
) -> RecallTraceRecord {
    let session_id = merge_opt_non_empty_min(cur.session_id.as_deref(), inc.session_id.as_deref());
    let question = merge_non_empty_min(&cur.question, &inc.question);
    let created_at = merge_non_empty_min(&cur.created_at, &inc.created_at);
    let steps = merge_recall_steps_bounded(
        cur.steps,
        inc.steps,
        MAX_RECALL_TRACE_STEPS,
        MAX_RECALL_TRACE_STEP_BYTES,
    );
    let inc_wins = recall_outcome_wins(
        (
            inc.outcome.as_str(),
            inc.updated_at.as_str(),
            inc.notes.as_str(),
            inc.missing_target.as_str(),
        ),
        (
            cur.outcome.as_str(),
            cur.updated_at.as_str(),
            cur.notes.as_str(),
            cur.missing_target.as_str(),
        ),
    );
    let (outcome, notes, missing_target, updated_at) = if inc_wins {
        (inc.outcome, inc.notes, inc.missing_target, inc.updated_at)
    } else {
        (cur.outcome, cur.notes, cur.missing_target, cur.updated_at)
    };
    RecallTraceRecord {
        trace_id: cur.trace_id,
        session_id,
        question,
        steps,
        outcome,
        notes,
        missing_target,
        created_at,
        updated_at,
    }
}

/// Merge Control Plane `recall_traces` and local `cache/telemetry.db` rows for diagnostic APIs:
/// - Suppresses pruned `KIND_RECALL_TRACE` tombstones
/// - Overlays authoritative Control Plane outcomes via the exact canonical outcome lattice
/// - Computes merged provenance BEFORE conservative subset scope filtering
/// - Sorts deterministically `(updated_at DESC, trace_id DESC)` BEFORE truncating to `limit`
pub(crate) fn merge_diagnostic_recall_traces(
    cp_rows: Vec<RecallTraceRecord>,
    local_rows: Vec<LocalRecallTraceRecord>,
    pruned_tombstones: &HashSet<String>,
    scope_filter: &ScopeFilter,
    redirects: &BTreeMap<String, String>,
    limit: usize,
) -> Vec<RecallTraceRecord> {
    let resolve = |raw: &str| resolve_from_map(redirects, raw);
    let mut by_id: HashMap<String, MergedCandidate> = HashMap::new();

    for cp in cp_rows {
        if pruned_tombstones.contains(&cp.trace_id) {
            continue;
        }
        let cp_prov = TraceProvenance::from_control_plane_steps(&cp.steps, &resolve);
        by_id.insert(
            cp.trace_id.clone(),
            MergedCandidate {
                record: cp,
                provenance: cp_prov,
            },
        );
    }

    for local in local_rows {
        if pruned_tombstones.contains(&local.trace_id) {
            continue;
        }
        let local_prov = local.provenance.resolved(&resolve);
        let local_rec = local_to_record(local);
        match by_id.remove(&local_rec.trace_id) {
            None => {
                by_id.insert(
                    local_rec.trace_id.clone(),
                    MergedCandidate {
                        record: local_rec,
                        provenance: local_prov,
                    },
                );
            }
            Some(existing) => {
                let merged_prov = existing.provenance.join(&local_prov, &resolve);
                let merged_rec = merge_two_records(existing.record, local_rec);
                by_id.insert(
                    merged_rec.trace_id.clone(),
                    MergedCandidate {
                        record: merged_rec,
                        provenance: merged_prov,
                    },
                );
            }
        }
    }

    let mut visible: Vec<RecallTraceRecord> = by_id
        .into_values()
        .filter(|cand| cand.provenance.is_visible_under(scope_filter, &resolve))
        .map(|cand| cand.record)
        .collect();
    visible.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| b.trace_id.cmp(&a.trace_id))
    });
    visible.truncate(limit.clamp(1, 200));
    visible
}
