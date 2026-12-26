//! Canonical Memory CAS revision hashing and deterministic dot-token helpers (`Wave 1`).
//!
//! All content-conflict supersession now lives in `memory_mv.rs` via exact immutable `Dot(op_id)`
//! MV-Register set algebra `S = (H, T)`. All legacy replica-rewriting, `vv:` scalar dominance,
//! `override:` global HLC barrier, and per-owner branch pruning heuristics have been deleted.

use kernel_core::models::{compute_revision, MemoryConflictBranch};
use std::collections::BTreeSet;

/// Exhaustive set of all persisted mutable columns and causal state on `memories` that participate
/// in optimistic concurrency control. Destructured exhaustively without `..` in
/// `compute_memory_revision` so adding any new column without updating CAS revision fails compilation.
pub(crate) struct MemoryStateRevisionFields<'a> {
    pub scope_id: &'a str,
    pub key: &'a str,
    pub name: &'a str,
    pub title: &'a str,
    pub layer: &'a str,
    pub status: &'a str,
    pub is_init: bool,
    pub freshness_profile: &'a str,
    pub description: &'a str,
    pub body: &'a str,
    pub pattern_key: &'a str,
    pub component: &'a str,
    pub kind: &'a str,
    pub stage: &'a str,
    pub actionability: &'a str,
    pub recurrence_count: i64,
    pub last_updated_at: &'a str,
    pub last_confirmed_at: Option<&'a str>,
    pub verification_status: &'a str,
    pub provenance_json: &'a str,
    pub body_base_op_id: &'a str,
    pub conflict_branches_json: &'a str,
    pub winner_dot: &'a str,
    pub meta_hlc_sort: &'a str,
    pub meta_op_id: &'a str,
    pub retired_digest: &'a str,
    pub hlc_sort: &'a str,
    pub deleted: bool,
}

pub(crate) fn compute_memory_revision(f: &MemoryStateRevisionFields<'_>) -> String {
    let MemoryStateRevisionFields {
        scope_id,
        key,
        name,
        title,
        layer,
        status,
        is_init,
        freshness_profile,
        description,
        body,
        pattern_key,
        component,
        kind,
        stage,
        actionability,
        recurrence_count,
        last_updated_at,
        last_confirmed_at,
        verification_status,
        provenance_json,
        body_base_op_id,
        conflict_branches_json,
        winner_dot,
        meta_hlc_sort,
        meta_op_id,
        retired_digest,
        hlc_sort,
        deleted,
    } = *f;
    let init_s = if is_init { "1" } else { "0" };
    let del_s = if deleted { "1" } else { "0" };
    let rec_s = recurrence_count.to_string();
    compute_revision(&[
        scope_id,
        key,
        name,
        title,
        layer,
        status,
        init_s,
        freshness_profile,
        description,
        body,
        pattern_key,
        component,
        kind,
        stage,
        actionability,
        &rec_s,
        last_updated_at,
        last_confirmed_at.unwrap_or(""),
        verification_status,
        provenance_json,
        body_base_op_id,
        conflict_branches_json,
        winner_dot,
        meta_hlc_sort,
        meta_op_id,
        retired_digest,
        hlc_sort,
        del_s,
    ])
}

/// Encode exact observed `dot:<op_id>` tokens for callers using the string `base_op_id` helper.
/// New callers should prefer `Store::memory_causality` + `OpPayload::MemoryUpsert.causality`.
pub fn encode_causal_base_op_id(
    _existing_hlc_sort: &str,
    existing_body_base_op_id: &str,
    conflict_branches: &[MemoryConflictBranch],
) -> String {
    let mut dots: BTreeSet<&str> = BTreeSet::new();
    for tok in existing_body_base_op_id.split(',').map(str::trim) {
        if let Some(d) = tok.strip_prefix("dot:").filter(|s| !s.is_empty()) {
            dots.insert(d);
        }
    }
    for b in conflict_branches {
        let d = b.op_id.trim();
        if !d.is_empty() {
            dots.insert(d);
        }
    }
    dots.into_iter()
        .map(|d| format!("dot:{d}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// Encode metadata-only marker (`keep:`) for callers using the string `base_op_id` helper.
pub fn encode_metadata_base_op_id(
    _existing_hlc_sort: &str,
    _existing_body_base_op_id: &str,
) -> String {
    "keep:".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dot_base_op_id_helpers_deduplicate_and_preserve_metadata_marker() {
        let branches = vec![MemoryConflictBranch {
            op_id: "op_b".into(),
            replica_id: "rep_b".into(),
            hlc_sort: "0001-0-rep_b".into(),
            base_op_id: String::new(),
            updated_at: "2026-01-01T00:00:00Z".into(),
            title: "T".into(),
            description: "D".into(),
            body: "B".into(),
        }];
        assert_eq!(encode_causal_base_op_id("", "", &[]), "");
        assert_eq!(
            encode_causal_base_op_id("", "dot:op_a,dot:op_b", &branches),
            "dot:op_a,dot:op_b"
        );
        assert_eq!(encode_metadata_base_op_id("", "dot:op_a"), "keep:");
    }
}
