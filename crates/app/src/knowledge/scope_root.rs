//! Zero-baggage collision-free deterministic scope-root planner (`P1-2`, `P1-4`).
//!
//! - `personal` -> `personal.root`.
//! - Project scopes -> `<slug>-<blake3(canonical_scope)[..8]>.root`, disambiguated (`-2`, `-3`, ...)
//!   if an unrelated node already occupies the candidate key.
//! - Reuses an existing active `is_init` root in the canonical scope deterministically (preferring
//!   the canonical deterministic key, then lexicographically smallest key — never activation order).
//! - Deduplicates within a batch (`batch_roots`) and pairs every newly bootstrapped root with a
//!   create-only `RevisionCheck("", Memory(root_key))`.

use super::memory_ops::{build_memory_upsert_op, MemoryUpsertSpec, MemoryWriteIntent};
use crate::common::ControlPlaneError;
use kernel_core::branding::DEFAULT_SCOPE_ID;
use kernel_core::ops::OpPayload;
use kernel_store::graph::MemoryGraph;
use kernel_store::{RevisionCheck, RevisionTarget, Store};
use serde_json::json;
use std::collections::HashMap;

/// Compute the deterministic default root `(key, title)` for a canonical scope ID.
pub fn deterministic_root_key_for_scope(canonical_scope: &str) -> (String, String) {
    if canonical_scope == DEFAULT_SCOPE_ID {
        return (
            "personal.root".to_string(),
            "Personal Domain Root".to_string(),
        );
    }
    let tail = canonical_scope.rsplit(['/', ':']).next().unwrap_or("project");
    let clean: String = tail
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    let slug = if clean.is_empty() {
        "project"
    } else {
        clean.as_str()
    };
    let hash8 = &blake3::hash(canonical_scope.as_bytes()).to_hex()[..8];
    (
        format!("{}-{}.root", slug.to_ascii_lowercase(), hash8),
        format!("{} Project Root", slug),
    )
}

/// Deterministically select an existing active `is_init` root belonging to `canonical_scope`,
/// preferring the canonical deterministic key if present, otherwise the lexicographically
/// smallest key (deterministic even after `ScopeMerged` leaves multiple active roots).
pub fn find_existing_scope_root(g: &MemoryGraph, canonical_scope: &str) -> Option<String> {
    let (preferred_key, _) = deterministic_root_key_for_scope(canonical_scope);
    let mut active_roots: Vec<&str> = g
        .nodes_by_key
        .values()
        .filter(|n| n.status == "active" && n.is_init && n.scope_id == canonical_scope)
        .map(|n| n.key.as_str())
        .collect();
    if active_roots.is_empty() {
        return None;
    }
    if active_roots.iter().any(|k| *k == preferred_key) {
        return Some(preferred_key);
    }
    active_roots.sort_unstable();
    Some(active_roots[0].to_string())
}

fn is_root_key_occupied(
    g: &MemoryGraph,
    batch_roots: &HashMap<String, String>,
    candidate: &str,
) -> bool {
    g.nodes_by_key.contains_key(candidate) || batch_roots.values().any(|k| k == candidate)
}

/// Find the first unoccupied deterministic root key for `canonical_scope`, appending `-2`, `-3`,
/// ... if an unrelated node already sits at the base candidate key.
pub fn candidate_free_root_key(
    g: &MemoryGraph,
    batch_roots: &HashMap<String, String>,
    canonical_scope: &str,
) -> (String, String) {
    let (base_key, title) = deterministic_root_key_for_scope(canonical_scope);
    if !is_root_key_occupied(g, batch_roots, &base_key) {
        return (base_key, title);
    }
    let stem = base_key.strip_suffix(".root").unwrap_or(&base_key);
    let mut suffix = 2u32;
    loop {
        let cand = format!("{stem}-{suffix}.root");
        if !is_root_key_occupied(g, batch_roots, &cand) {
            return (cand, title);
        }
        suffix += 1;
    }
}

/// Ensure the canonical scope has an active `is_init` root router, reusing a batch-planned or
/// existing scope root when present, otherwise emitting one bootstrap `MemoryUpsert` plus a
/// create-only `RevisionCheck("", Memory(root_key))`.
pub fn ensure_scope_root_ops(
    store: &Store,
    g: &MemoryGraph,
    batch_roots: &mut HashMap<String, String>,
    raw_scope: &str,
    now: &str,
    ops: &mut Vec<OpPayload>,
    rev_checks: &mut Vec<RevisionCheck>,
) -> Result<String, ControlPlaneError> {
    let canonical_scope = store.resolve_canonical_scope(raw_scope);
    if let Some(planned) = batch_roots.get(&canonical_scope) {
        return Ok(planned.clone());
    }
    if let Some(existing_root) = find_existing_scope_root(g, &canonical_scope) {
        batch_roots.insert(canonical_scope, existing_root.clone());
        return Ok(existing_root);
    }
    let (root_key, root_title) = candidate_free_root_key(g, batch_roots, &canonical_scope);
    let op = build_memory_upsert_op(
        store,
        MemoryUpsertSpec {
            key: root_key.clone(),
            name: root_key.replace('.', "-"),
            title: root_title,
            layer: "abstract".into(),
            status: "active".into(),
            is_init: true,
            freshness_profile: "conceptual".into(),
            description: format!(
                "Auto-bootstrapped top-level router for scope `{}`.",
                canonical_scope
            ),
            body: String::new(),
            pattern_key: String::new(),
            component: String::new(),
            kind: String::new(),
            stage: String::new(),
            actionability: String::new(),
            recurrence_count: 1,
            last_updated_at: now.to_string(),
            last_confirmed_at: Some(now.to_string()),
            verification_status: "verified".into(),
            provenance: json!({ "auto_bootstrap": true }),
            intent: MemoryWriteIntent::MetadataOnly,
        },
        None,
    )?;
    ops.push(op);
    rev_checks.push(RevisionCheck {
        target: RevisionTarget::Memory(root_key.clone()),
        expected_revision: String::new(),
    });
    batch_roots.insert(canonical_scope, root_key.clone());
    Ok(root_key)
}
