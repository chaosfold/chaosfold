//! Sole application-layer `OpPayload::MemoryUpsert` factory and unified self-edge-free `EdgeAdd`
//! builder for the Knowledge domain (`P1-1`, `P1-2`, `P1-3`).

use crate::common::ControlPlaneError;
use kernel_core::branding::DEFAULT_SCOPE_ID;
use kernel_core::models::{new_ulid, EdgeKind, MemoryRecord, ReflectionProposal};
use kernel_core::ops::{MemoryCausality, MemoryContentIntent, OpPayload};
use kernel_store::graph::MemoryGraph;
use kernel_store::{RevisionCheck, RevisionTarget, Store};
use serde_json::{json, Value};

/// Explicit causal intent for constructing an `OpPayload::MemoryUpsert`.
/// Prevents metadata/topology updates from silently clearing unresolved conflict branches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryWriteIntent {
    MetadataOnly,
    ContentUpdate,
    ResolveConflicts,
}

impl MemoryWriteIntent {
    pub fn to_content_intent(self) -> MemoryContentIntent {
        match self {
            Self::MetadataOnly => MemoryContentIntent::MetadataOnly,
            Self::ContentUpdate => MemoryContentIntent::ContentUpdate,
            Self::ResolveConflicts => MemoryContentIntent::ResolveConflicts,
        }
    }
}

pub struct MemoryUpsertSpec {
    pub key: String,
    pub name: String,
    pub title: String,
    pub layer: String,
    pub status: String,
    pub is_init: bool,
    pub freshness_profile: String,
    pub description: String,
    pub body: String,
    pub pattern_key: String,
    pub component: String,
    pub kind: String,
    pub stage: String,
    pub actionability: String,
    pub recurrence_count: i64,
    pub last_updated_at: String,
    pub last_confirmed_at: Option<String>,
    pub verification_status: String,
    pub provenance: Value,
    pub intent: MemoryWriteIntent,
}

/// Sole semantic authority constructing `OpPayload::MemoryUpsert` across `upsert`, `rebalance`,
/// `scope_root`, and `reflection`. Enforces:
/// 1. Exact causal `base_op_id` via `Store::memory_base_op_id` with zero lossy fallback.
/// 2. Canonical `id` and `key` anchoring when `existing` is present.
/// 3. `is_init == true` normalization to `layer = "abstract"`.
pub fn build_memory_upsert_op(
    store: &Store,
    spec: MemoryUpsertSpec,
    existing: Option<&MemoryRecord>,
) -> Result<OpPayload, ControlPlaneError> {
    let causality = match existing {
        Some(m) => store
            .memory_causality(&m.id, spec.intent.to_content_intent())
            .map_err(|e| ControlPlaneError::Internal(e.to_string()))?,
        None => MemoryCausality {
            v: 1,
            intent: MemoryContentIntent::ContentUpdate,
            observed_heads: Vec::new(),
        },
    };
    let id = existing.map(|m| m.id.clone()).unwrap_or_else(new_ulid);
    let key = existing.map(|m| m.key.clone()).unwrap_or(spec.key);
    let layer = if spec.is_init {
        "abstract".to_string()
    } else {
        spec.layer
    };
    Ok(OpPayload::MemoryUpsert {
        id,
        key,
        name: spec.name,
        title: spec.title,
        layer,
        status: spec.status,
        is_init: spec.is_init,
        freshness_profile: spec.freshness_profile,
        description: spec.description,
        body: spec.body,
        base_op_id: String::new(),
        causality: Some(causality),
        pattern_key: spec.pattern_key,
        component: spec.component,
        kind: spec.kind,
        stage: spec.stage,
        actionability: spec.actionability,
        recurrence_count: spec.recurrence_count,
        last_updated_at: spec.last_updated_at,
        last_confirmed_at: spec.last_confirmed_at,
        verification_status: spec.verification_status,
        provenance: spec.provenance,
    })
}

/// Resolve an edge endpoint (`key`, current `id`, or historical `memory_id_aliases`) to its
/// canonical memory key when it refers to a Memory node, preserving non-memory URIs (`asset://`,
/// `skill://`) unchanged.
pub fn resolve_canonical_edge_endpoint(g: &MemoryGraph, store: &Store, raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if g.nodes_by_key.contains_key(trimmed) {
        return trimmed.to_string();
    }
    if let Some(k) = g.id_to_key.get(trimmed) {
        return k.clone();
    }
    if let Ok(Some(mem)) = store.get_memory(trimmed) {
        return mem.key;
    }
    trimmed.to_string()
}

/// Unified self-edge-free `EdgeAdd` helper shared across `upsert`, `rebalance`, `scope_root`,
/// and `reflection`. Canonicalizes both endpoints and drops empty or self-pointing edges
/// (`src_key == dst_key`). Returns `true` iff an edge op was emitted.
pub fn push_canonical_edge_add(
    g: &MemoryGraph,
    store: &Store,
    src_raw: &str,
    kind: EdgeKind,
    dst_raw: &str,
    ops: &mut Vec<OpPayload>,
) -> bool {
    let src_id = resolve_canonical_edge_endpoint(g, store, src_raw);
    let dst_id = resolve_canonical_edge_endpoint(g, store, dst_raw);
    if src_id.is_empty() || dst_id.is_empty() || src_id == dst_id {
        return false;
    }
    ops.push(OpPayload::EdgeAdd {
        src_id,
        kind,
        dst_id,
    });
    true
}

fn spec_from_existing(
    mem: &MemoryRecord,
    now: &str,
    intent: MemoryWriteIntent,
) -> MemoryUpsertSpec {
    MemoryUpsertSpec {
        key: mem.key.clone(),
        name: mem.name.clone(),
        title: mem.title.clone(),
        layer: mem.layer.clone(),
        status: mem.status.clone(),
        is_init: mem.is_init,
        freshness_profile: mem.freshness_profile.clone(),
        description: mem.description.clone(),
        body: mem.body.clone(),
        pattern_key: mem.pattern_key.clone(),
        component: mem.component.clone(),
        kind: mem.kind.clone(),
        stage: mem.stage.clone(),
        actionability: mem.actionability.clone(),
        recurrence_count: mem.recurrence_count,
        last_updated_at: now.to_string(),
        last_confirmed_at: mem.last_confirmed_at.clone(),
        verification_status: mem.verification_status.clone(),
        provenance: mem.provenance.clone(),
        intent,
    }
}

/// Build the `MemoryUpsert` op and CAS check for `update_description` / `fix_stale` reflection proposals.
pub fn build_reflection_update_description_op(
    store: &Store,
    mem: &MemoryRecord,
    prop: &ReflectionProposal,
    now: &str,
) -> Result<(OpPayload, RevisionCheck), ControlPlaneError> {
    let provided_desc = prop
        .payload
        .get("description")
        .and_then(|x| x.as_str())
        .map(ToString::to_string);
    let intent = if provided_desc.is_some() {
        MemoryWriteIntent::ContentUpdate
    } else {
        MemoryWriteIntent::MetadataOnly
    };
    let mut spec = spec_from_existing(mem, now, intent);
    if let Some(desc) = provided_desc {
        spec.description = desc;
    }
    spec.recurrence_count = mem.recurrence_count + 1;
    spec.last_confirmed_at = Some(now.to_string());
    spec.verification_status = "verified".into();
    let op = build_memory_upsert_op(store, spec, Some(mem))?;
    let chk = RevisionCheck {
        target: RevisionTarget::Memory(mem.key.clone()),
        expected_revision: mem.revision.clone(),
    };
    Ok((op, chk))
}

fn merge_promoted_memory_fields(
    existing: Option<&MemoryRecord>,
    key: &str,
    prop: &ReflectionProposal,
    now: &str,
) -> (String, String, String) {
    let patch_title = prop
        .payload
        .get("title")
        .and_then(|x| x.as_str())
        .unwrap_or(key);
    let patch_desc = prop
        .payload
        .get("description")
        .and_then(|x| x.as_str())
        .unwrap_or("");
    let patch_body = prop
        .payload
        .get("body")
        .and_then(|x| x.as_str())
        .unwrap_or("");
    if let Some(cur) = existing {
        let appended = if patch_body.is_empty() {
            cur.body.clone()
        } else {
            format!(
                "{}\n\n---\n\n### Promoted Update ({})\n\n{}",
                cur.body.trim(),
                &now[..10],
                patch_body
            )
        };
        (cur.title.clone(), cur.description.clone(), appended)
    } else {
        (
            patch_title.to_string(),
            patch_desc.to_string(),
            patch_body.to_string(),
        )
    }
}

/// Build the `MemoryUpsert` op, anchored `(mem_id, canonical_key)`, and CAS check for
/// `promote_learning` / `merge_memory` reflection proposals.
pub fn build_reflection_promote_or_merge_op(
    store: &Store,
    raw_key: &str,
    existing: Option<&MemoryRecord>,
    prop: &ReflectionProposal,
    now: &str,
) -> Result<(String, String, OpPayload, RevisionCheck), ControlPlaneError> {
    let canonical_key = existing
        .map(|m| m.key.clone())
        .unwrap_or_else(|| raw_key.to_string());
    let patch_body_non_empty = prop
        .payload
        .get("body")
        .and_then(|x| x.as_str())
        .is_some_and(|s| !s.is_empty());
    let intent = if patch_body_non_empty {
        MemoryWriteIntent::ContentUpdate
    } else {
        MemoryWriteIntent::MetadataOnly
    };
    let (title, description, body) =
        merge_promoted_memory_fields(existing, &canonical_key, prop, now);
    let spec = MemoryUpsertSpec {
        key: canonical_key.clone(),
        name: existing
            .map(|m| m.name.clone())
            .unwrap_or_else(|| canonical_key.replace('.', "-")),
        title,
        layer: existing
            .map(|m| m.layer.clone())
            .unwrap_or_else(|| "detailed".into()),
        status: "active".into(),
        is_init: existing.map(|m| m.is_init).unwrap_or(false),
        freshness_profile: existing
            .map(|m| m.freshness_profile.clone())
            .unwrap_or_else(|| "workflow".into()),
        description,
        body,
        pattern_key: existing
            .map(|m| m.pattern_key.clone())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                prop.payload
                    .get("pattern_key")
                    .and_then(|x| x.as_str())
                    .map(ToString::to_string)
            })
            .unwrap_or_default(),
        component: existing.map(|m| m.component.clone()).unwrap_or_default(),
        kind: existing.map(|m| m.kind.clone()).unwrap_or_default(),
        stage: existing.map(|m| m.stage.clone()).unwrap_or_default(),
        actionability: existing
            .map(|m| m.actionability.clone())
            .unwrap_or_default(),
        recurrence_count: existing.map(|m| m.recurrence_count + 1).unwrap_or(1),
        last_updated_at: now.to_string(),
        last_confirmed_at: Some(now.to_string()),
        verification_status: "verified".into(),
        provenance: json!({ "reflection_proposal_id": prop.id }),
        intent,
    };
    let op = build_memory_upsert_op(store, spec, existing)?;
    let mem_id = match &op {
        OpPayload::MemoryUpsert { id, .. } => id.clone(),
        _ => unreachable!(),
    };
    let chk = RevisionCheck {
        target: RevisionTarget::Memory(canonical_key.clone()),
        expected_revision: existing.map(|m| m.revision.clone()).unwrap_or_default(),
    };
    Ok((mem_id, canonical_key, op, chk))
}

/// Build the metadata-only `MemoryUpsert` op and CAS check for `supersede_memory` reflection proposals.
pub fn build_reflection_supersede_op(
    store: &Store,
    mem: &MemoryRecord,
    superseded_by: &str,
    prop: &ReflectionProposal,
    now: &str,
) -> Result<(OpPayload, RevisionCheck), ControlPlaneError> {
    let mut spec = spec_from_existing(mem, now, MemoryWriteIntent::MetadataOnly);
    spec.status = "superseded".into();
    spec.is_init = false;
    spec.provenance = json!({
        "reflection_proposal_id": prop.id,
        "superseded_by": superseded_by,
    });
    let op = build_memory_upsert_op(store, spec, Some(mem))?;
    let chk = RevisionCheck {
        target: RevisionTarget::Memory(mem.key.clone()),
        expected_revision: mem.revision.clone(),
    };
    Ok((op, chk))
}

/// Build the metadata-only `MemoryUpsert` op and CAS check for `prune_memory` reflection proposals.
pub fn build_reflection_prune_op(
    store: &Store,
    mem: &MemoryRecord,
    prop: &ReflectionProposal,
    now: &str,
) -> Result<(OpPayload, RevisionCheck), ControlPlaneError> {
    let new_status = match prop.payload.get("status").and_then(|x| x.as_str()) {
        Some("superseded") => "superseded",
        _ => "archived",
    };
    let mut spec = spec_from_existing(mem, now, MemoryWriteIntent::MetadataOnly);
    spec.status = new_status.into();
    spec.is_init = false;
    spec.provenance = json!({
        "reflection_proposal_id": prop.id,
        "pruned_reason": prop.rationale,
    });
    let op = build_memory_upsert_op(store, spec, Some(mem))?;
    let chk = RevisionCheck {
        target: RevisionTarget::Memory(mem.key.clone()),
        expected_revision: mem.revision.clone(),
    };
    Ok((op, chk))
}

/// Build the metadata-only scoped `MemoryUpsert` op and CAS check for `promote_scope` proposals.
pub fn build_reflection_promote_scope_op(
    store: &Store,
    mem: &MemoryRecord,
    prop: &ReflectionProposal,
    now: &str,
) -> Result<(String, OpPayload, RevisionCheck), ControlPlaneError> {
    let raw_target = prop
        .payload
        .get("target_scope")
        .and_then(|x| x.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_SCOPE_ID);
    let target_scope = store.resolve_canonical_scope(raw_target);
    let mut spec = spec_from_existing(mem, now, MemoryWriteIntent::MetadataOnly);
    spec.provenance = json!({
        "reflection_proposal_id": prop.id,
        "promoted_from_scope": mem.scope_id,
    });
    let op = build_memory_upsert_op(store, spec, Some(mem))?;
    let chk = RevisionCheck {
        target: RevisionTarget::Memory(mem.key.clone()),
        expected_revision: mem.revision.clone(),
    };
    Ok((target_scope, op, chk))
}
