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

/// Pure single-authority field merge shared by Reflection `promote_learning` proposals and
/// explicit `PUT /api/v1/memories/{key}` `promote_append` writes (`S7_01`).
/// When `existing` is `Some`, preserves its `title` and `description` and appends a dated
/// `### Promoted Update` section onto `existing.body` instead of overwriting existing content.
pub fn merge_promoted_memory_fields(
    existing: Option<&MemoryRecord>,
    key: &str,
    patch_title: &str,
    patch_desc: &str,
    patch_body: &str,
    now: &str,
) -> (String, String, String) {
    if let Some(cur) = existing {
        let trimmed_patch = patch_body.trim();
        let appended = if trimmed_patch.is_empty() {
            cur.body.clone()
        } else if cur.body.trim().is_empty() {
            trimmed_patch.to_string()
        } else {
            format!(
                "{}\n\n---\n\n### Promoted Update ({})\n\n{}",
                cur.body.trim_end(),
                &now[..10],
                trimmed_patch
            )
        };
        (cur.title.clone(), cur.description.clone(), appended)
    } else {
        let effective_title = if patch_title.trim().is_empty() {
            key
        } else {
            patch_title
        };
        (
            effective_title.to_string(),
            patch_desc.to_string(),
            patch_body.to_string(),
        )
    }
}

fn merge_reflection_promoted_memory_fields(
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
    merge_promoted_memory_fields(existing, key, patch_title, patch_desc, patch_body, now)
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
        merge_reflection_promoted_memory_fields(existing, &canonical_key, prop, now);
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
    let target_scope = crate::common::WriteScopeTarget::from_candidate_or_fallback(
        store,
        prop.payload.get("target_scope").and_then(|x| x.as_str()),
        DEFAULT_SCOPE_ID,
    )?
    .into_string();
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

fn is_visible_memory_ref(
    store: &Store,
    g: &MemoryGraph,
    scope_filter: &kernel_core::scope::ScopeFilter,
    raw: &str,
) -> bool {
    let dst = raw.trim();
    if dst.is_empty() {
        return false;
    }
    if let Some(canon_key) = g.resolve_key(dst) {
        if let Some(node) = g.nodes_by_key.get(canon_key) {
            return scope_filter.matches(&store.resolve_canonical_scope(&node.scope_id));
        }
    }
    matches!(
        store.get_memory(dst),
        Ok(Some(m)) if scope_filter.matches(&store.resolve_canonical_scope(&m.scope_id))
    )
}

fn is_visible_edge_target_ref(
    store: &Store,
    g: &MemoryGraph,
    scope_filter: &kernel_core::scope::ScopeFilter,
    raw: &str,
) -> bool {
    let dst = raw.trim();
    if dst.is_empty() {
        return true;
    }
    if let Some(canon_key) = g.resolve_key(dst) {
        if let Some(node) = g.nodes_by_key.get(canon_key) {
            return scope_filter.matches(&store.resolve_canonical_scope(&node.scope_id));
        }
    }
    match store.get_memory(dst) {
        Ok(Some(m)) => return scope_filter.matches(&store.resolve_canonical_scope(&m.scope_id)),
        Ok(None) => {}
        Err(_) => return false,
    }
    match store.get_asset(dst) {
        Ok(Some(a)) => scope_filter.matches(&store.resolve_canonical_scope(&a.scope_id)),
        Ok(None) => true,
        Err(_) => false,
    }
}

/// Single semantic authority filtering a memory record's outgoing edges and structured
/// provenance references to only destinations visible under `eff_cap` (shared by
/// `GET /api/v1/memories/{key}` and upsert responses/conflicts).
pub fn filter_visible_memory_edges(
    store: &Store,
    eff_cap: &crate::common::CallerReadCap,
    mem: &mut MemoryRecord,
) {
    if matches!(eff_cap.filter(), kernel_core::scope::ScopeFilter::All) {
        return;
    }
    let g = store.graph();
    let filter = eff_cap.filter();
    mem.edges
        .retain(|edge| is_visible_edge_target_ref(store, &g, filter, &edge.dst_id));
    if let Some(obj) = mem.provenance.as_object_mut() {
        let hide_superseded = obj
            .get("superseded_by")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !is_visible_memory_ref(store, &g, filter, s));
        if hide_superseded {
            obj.remove("superseded_by");
        }
    }
}

fn is_visible_learning_ref(
    store: &Store,
    scope_filter: &kernel_core::scope::ScopeFilter,
    raw: &str,
) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return true;
    }
    match store.get_learning(trimmed) {
        Ok(Some(l)) => scope_filter.matches(&store.resolve_canonical_scope(&l.scope_id)),
        Ok(None) => true,
        Err(_) => false,
    }
}

fn is_visible_trace_ref(
    store: &Store,
    scope_filter: &kernel_core::scope::ScopeFilter,
    raw: &str,
) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return true;
    }
    let resolve = |s: &str| store.resolve_canonical_scope(s);
    match store.get_recall_trace(trimmed) {
        Ok(Some(tr)) => kernel_store::TraceProvenance::from_control_plane_steps(&tr.steps, &resolve)
            .is_visible_under(scope_filter, &resolve),
        Ok(None) => true,
        Err(_) => false,
    }
}

/// Single semantic authority resolving a `source_turn_refs` entry (`<session_id>#<turn>` or raw
/// `<session_id>`, safely supporting `#` inside `session_id` via `rsplit_once('#')`) to its
/// `TranscriptSessionSummary`.
pub fn resolve_turn_ref_session(
    store: &Store,
    raw: &str,
) -> anyhow::Result<Option<kernel_core::models::TranscriptSessionSummary>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if let Some((head, tail)) = trimmed.rsplit_once('#') {
        let head = head.trim();
        let tail = tail.trim();
        if !head.is_empty() && !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) {
            if let Some(sess) = store.get_transcript_session(head)? {
                return Ok(Some(sess));
            }
        }
    }
    store.get_transcript_session(trimmed)
}

fn is_visible_turn_ref(
    store: &Store,
    scope_filter: &kernel_core::scope::ScopeFilter,
    raw: &str,
) -> bool {
    match resolve_turn_ref_session(store, raw) {
        Ok(Some(s)) => {
            !s.purged && scope_filter.matches(&store.resolve_canonical_scope(&s.scope_id))
        }
        Ok(None) => true,
        Err(_) => false,
    }
}

fn is_visible_workstream_ref(
    store: &Store,
    scope_filter: &kernel_core::scope::ScopeFilter,
    raw: &str,
) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return true;
    }
    match store.get_workstream_by_id_or_slug(trimmed) {
        Ok(Some(ws)) => scope_filter.matches(&store.resolve_canonical_scope(&ws.scope_id)),
        Ok(None) => true,
        Err(_) => false,
    }
}

fn is_proposal_primary_target_visible(
    store: &Store,
    scope_filter: &kernel_core::scope::ScopeFilter,
    prop: &kernel_core::models::ReflectionProposal,
) -> bool {
    if prop.kind == "archive_learning" {
        return true;
    }
    if prop.kind == "update_ws_cautions" {
        let raw_ws = prop
            .payload
            .get("workstream_slug")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                prop.target_memory_key
                    .trim()
                    .strip_prefix("ws:")
                    .unwrap_or(prop.target_memory_key.trim())
                    .trim()
            });
        return is_visible_workstream_ref(store, scope_filter, raw_ws);
    }
    let key = prop.target_memory_key.trim();
    if key.is_empty() {
        return true;
    }
    let g = store.graph();
    if let Some(canon) = g.resolve_key(key) {
        if let Some(node) = g.nodes_by_key.get(canon) {
            return scope_filter.matches(&store.resolve_canonical_scope(&node.scope_id));
        }
    }
    match store.get_memory(key) {
        Ok(Some(m)) => scope_filter.matches(&store.resolve_canonical_scope(&m.scope_id)),
        Ok(None) => true,
        Err(_) => false,
    }
}

/// Single semantic authority verifying a reflection proposal's stored scope, existing primary
/// target scope, and resolved source provenance (learnings, traces, transcript turns) are visible
/// to `scope_filter`.
pub fn is_reflection_proposal_visible(
    store: &Store,
    scope_filter: &kernel_core::scope::ScopeFilter,
    prop: &kernel_core::models::ReflectionProposal,
) -> bool {
    if matches!(scope_filter, kernel_core::scope::ScopeFilter::All) {
        return true;
    }
    if !scope_filter.matches(&store.resolve_canonical_scope(&prop.scope_id))
        || !is_proposal_primary_target_visible(store, scope_filter, prop)
    {
        return false;
    }
    let payload_lrns = prop
        .payload
        .get("learning_id")
        .and_then(|v| v.as_str())
        .into_iter()
        .chain(prop.payload.get("dl_id").and_then(|v| v.as_str()))
        .chain(
            prop.payload
                .get("learning_ids")
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str()),
        );
    prop.source_learning_ids
        .iter()
        .map(String::as_str)
        .chain(payload_lrns)
        .all(|id| is_visible_learning_ref(store, scope_filter, id))
        && prop
            .source_trace_ids
            .iter()
            .all(|id| is_visible_trace_ref(store, scope_filter, id))
        && prop
            .source_turn_refs
            .iter()
            .all(|r| is_visible_turn_ref(store, scope_filter, r))
}

/// Single semantic authority sanitizing reflection proposal payload and structured source
/// references against a caller's canonical `ScopeFilter`.
pub fn sanitize_visible_reflection_proposal(
    store: &Store,
    scope_filter: &kernel_core::scope::ScopeFilter,
    prop: &mut kernel_core::models::ReflectionProposal,
) {
    if matches!(scope_filter, kernel_core::scope::ScopeFilter::All) {
        return;
    }
    prop.source_learning_ids
        .retain(|id| is_visible_learning_ref(store, scope_filter, id));
    prop.source_trace_ids
        .retain(|id| is_visible_trace_ref(store, scope_filter, id));
    prop.source_turn_refs
        .retain(|r| is_visible_turn_ref(store, scope_filter, r));
    let Some(obj) = prop.payload.as_object_mut() else {
        return;
    };
    let g = store.graph();
    if obj
        .get("superseded_by")
        .and_then(|v| v.as_str())
        .is_some_and(|s| !is_visible_memory_ref(store, &g, scope_filter, s))
    {
        obj.remove("superseded_by");
    }
    if obj
        .get("dst")
        .and_then(|v| v.as_str())
        .is_some_and(|s| !is_visible_edge_target_ref(store, &g, scope_filter, s))
    {
        obj.remove("dst");
    }
    if obj
        .get("target_scope")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty() && !kernel_core::scope::is_scope_filter_keyword(s))
        .is_some_and(|s| !scope_filter.matches(&store.resolve_canonical_scope(s)))
    {
        obj.remove("target_scope");
    }
    for key in ["learning_id", "dl_id"] {
        if obj
            .get(key)
            .and_then(|v| v.as_str())
            .is_some_and(|s| !is_visible_learning_ref(store, scope_filter, s))
        {
            obj.remove(key);
        }
    }
    if obj
        .get("workstream_slug")
        .and_then(|v| v.as_str())
        .is_some_and(|s| !is_visible_workstream_ref(store, scope_filter, s))
    {
        obj.remove("workstream_slug");
    }
    if let Some(arr) = obj.get_mut("learning_ids").and_then(|v| v.as_array_mut()) {
        arr.retain(|v| {
            v.as_str()
                .is_none_or(|s| is_visible_learning_ref(store, scope_filter, s))
        });
    }
}

pub(super) fn map_upsert_commit_err(
    store: &Store,
    auth_cap: &crate::common::CallerReadCap,
    attempted_target: Option<&str>,
    primary_lookup: &str,
    body_lookup: Option<&str>,
    err: anyhow::Error,
) -> ControlPlaneError {
    if err
        .downcast_ref::<kernel_store::RevisionConflictError>()
        .is_some()
    {
        let (lookup_label, found) = if let Some(target) = attempted_target.filter(|s| !s.is_empty())
        {
            let label = if !primary_lookup.is_empty() {
                primary_lookup
            } else {
                body_lookup.map(str::trim).filter(|s| !s.is_empty()).unwrap_or(target)
            };
            (label, store.get_memory(target))
        } else {
            match store.get_memory(primary_lookup) {
                Ok(Some(m)) => (primary_lookup, Ok(Some(m))),
                Ok(None) => match body_lookup
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != primary_lookup)
                {
                    Some(bk) => (bk, store.get_memory(bk)),
                    None => (primary_lookup, Ok(None)),
                },
                Err(e) => (primary_lookup, Err(e)),
            }
        };
        return match found {
            Ok(Some(mut m)) => {
                if let Err(forb) =
                    auth_cap.ensure_entity_in_scope(store, "memory", lookup_label, &m.scope_id)
                {
                    return forb;
                }
                filter_visible_memory_edges(store, auth_cap, &mut m);
                ControlPlaneError::from_revision_or_internal(err, json!(Some(m)))
            }
            Ok(None) => {
                ControlPlaneError::from_revision_or_internal(err, json!(None::<MemoryRecord>))
            }
            Err(lookup_err) => ControlPlaneError::Internal(lookup_err.to_string()),
        };
    }
    ControlPlaneError::from_revision_or_internal(err, serde_json::Value::Null)
}
