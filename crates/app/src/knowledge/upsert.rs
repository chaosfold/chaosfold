//! HTTP-free Memory upsert use case (`P1-1`, `P1-2`, `P1-3`, `P1-4`, `Tx-CAS`).
//!
//! Guarantees:
//! - Canonical key anchoring on updates by `id` or `memory_id_aliases` (`P1-3`).
//! - Cold-start default root promotion without clobbering user body or creating self-edges (`P1-2`).
//! - Collision-free deterministic project root synthesis with create-only CAS (`P1-4`).
//! - Parent validation inside the CAS retry closure and `RevisionTarget::ReflectionProposalStatus`
//!   guard on automatic stale reflection resolution (`Tx-CAS`).

use super::dto::{UpsertMemoryConnectivity, UpsertMemoryInput, UpsertMemoryOutcome};
use super::learning::{
    build_conditional_learning_status_op, build_learning_status_op_from_record,
};
use super::memory_ops::{
    build_memory_upsert_op, merge_promoted_memory_fields, push_canonical_edge_add,
    resolve_canonical_edge_endpoint, MemoryUpsertSpec, MemoryWriteIntent,
};
use super::scope_root::{
    candidate_free_root_key, ensure_scope_root_ops, find_existing_scope_root,
};
use crate::common::{
    commit_with_implicit_cas, guard_opt_mut, guard_vec_mut, CallerReadCap, CallerScopeCap,
    ControlPlaneError, RequestFacts, ScopePreset, WriteScopeTarget,
};
use kernel_core::models::{now_utc_rfc3339, EdgeKind, LearningRecord, MemoryRecord, MemorySetField};
use kernel_core::ops::OpPayload;
use kernel_core::scope::{build_scope_filter, ScopeFilter};
use kernel_store::graph::{GraphNodeSummary, MemoryGraph};
use kernel_store::{RevisionCheck, RevisionTarget, Store};
use serde_json::{json, Value};
use std::collections::HashMap;

struct ResolvedMemoryUpsert {
    now: String,
    mem_id: String,
    key: String,
    name: String,
    title: String,
    description: String,
    body: String,
    layer: String,
    status: String,
    is_active_status: bool,
    is_init: bool,
    freshness_profile: String,
    pattern_key: String,
    target_scope: String,
    intent: MemoryWriteIntent,
}

fn guard_upsert_input(store: &Store, req: &mut UpsertMemoryInput) -> Result<(), ControlPlaneError> {
    guard_opt_mut(store, &mut req.title)?;
    guard_opt_mut(store, &mut req.description)?;
    guard_opt_mut(store, &mut req.body)?;
    guard_vec_mut(store, &mut req.add_tags)?;
    guard_vec_mut(store, &mut req.add_aliases)?;
    Ok(())
}

fn resolve_lookup_and_existing(
    store: &Store,
    auth_cap: &CallerReadCap,
    path_key: &str,
    body_key: Option<&str>,
) -> Result<(String, Option<MemoryRecord>), ControlPlaneError> {
    let p_trim = path_key.trim();
    let b_trim = body_key.map(str::trim).filter(|s| !s.is_empty());
    if p_trim.is_empty() && b_trim.is_none() {
        return Err(ControlPlaneError::BadRequest(
            "memory key is required".into(),
        ));
    }
    let lookup_ref = if !p_trim.is_empty() {
        p_trim
    } else {
        b_trim.expect("non-empty body key")
    };
    let existing = store
        .get_memory(lookup_ref)
        .map_err(|e| ControlPlaneError::Internal(e.to_string()))?;
    if let Some(m) = existing.as_ref() {
        auth_cap.ensure_entity_in_scope(store, "memory", lookup_ref, &m.scope_id)?;
    }
    if let (false, Some(bk)) = (p_trim.is_empty(), b_trim) {
        if bk != p_trim {
            let matches_existing = existing
                .as_ref()
                .is_some_and(|m| m.key == bk || m.id == bk);
            if !matches_existing {
                if existing.is_some() {
                    return Err(ControlPlaneError::BadRequest(format!(
                        "conflicting memory path identifier '{}' and body key '{}'",
                        p_trim, bk
                    )));
                }
                let by_body = store
                    .get_memory(bk)
                    .map_err(|e| ControlPlaneError::Internal(e.to_string()))?;
                if let Some(m) = by_body.as_ref() {
                    auth_cap.ensure_entity_in_scope(store, "memory", bk, &m.scope_id)?;
                }
                let canonical = by_body
                    .as_ref()
                    .map(|m| m.key.clone())
                    .unwrap_or_else(|| bk.to_string());
                return Ok((canonical, by_body));
            }
        }
    }
    let canonical_key = existing
        .as_ref()
        .map(|m| m.key.clone())
        .unwrap_or_else(|| lookup_ref.to_string());
    Ok((canonical_key, existing))
}

fn validate_upsert_parents(
    store: &Store,
    g: &MemoryGraph,
    auth_cap: &CallerReadCap,
    raw_parents: &[String],
) -> Result<Vec<String>, ControlPlaneError> {
    let mut validated = Vec::new();
    for p in raw_parents.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        let resolved = match g
            .nodes_by_key
            .get(p)
            .or_else(|| g.id_to_key.get(p).and_then(|k| g.nodes_by_key.get(k)))
            .map(|n| (n.key.clone(), n.scope_id.clone()))
        {
            Some(pair) => Some(pair),
            None => store
                .get_memory(p)
                .map_err(|e| ControlPlaneError::Internal(e.to_string()))?
                .map(|m| (m.key, m.scope_id)),
        };
        match resolved {
            Some((parent_key, parent_scope)) => {
                auth_cap.ensure_entity_in_scope(store, "memory", p, &parent_scope)?;
                validated.push(parent_key);
            }
            None => {
                return Err(ControlPlaneError::BadRequest(format!(
                    "parent memory not found: {}",
                    p
                )));
            }
        }
    }
    Ok(validated)
}

fn authorize_upsert_edge_and_learning_refs(
    store: &Store,
    g: &MemoryGraph,
    auth_cap: &CallerReadCap,
    req: &UpsertMemoryInput,
) -> Result<(), ControlPlaneError> {
    let edge_dsts = req
        .add_edges
        .iter()
        .chain(req.remove_edges.iter())
        .map(|e| e.dst.as_str())
        .chain(req.add_load_next.iter().map(String::as_str))
        .chain(req.add_related.iter().map(String::as_str));
    for raw in edge_dsts.map(str::trim).filter(|s| !s.is_empty()) {
        let mem_target = match g
            .resolve_key(raw)
            .and_then(|k| g.nodes_by_key.get(k))
            .map(|n| (n.key.clone(), n.scope_id.clone()))
        {
            Some(pair) => Some(pair),
            None => store
                .get_memory(raw)
                .map_err(|e| ControlPlaneError::Internal(e.to_string()))?
                .map(|m| (m.key, m.scope_id)),
        };
        if let Some((_, dst_scope)) = mem_target {
            auth_cap.ensure_entity_in_scope(store, "memory", raw, &dst_scope)?;
        } else if let Some(asset) = store
            .get_asset(raw)
            .map_err(|e| ControlPlaneError::Internal(e.to_string()))?
        {
            auth_cap.ensure_entity_in_scope(store, "asset", raw, &asset.scope_id)?;
        }
    }
    if !req.promote_append {
        for raw_lrn in req
            .promote_learning_ids
            .iter()
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Some(rec) = store
                .get_learning(raw_lrn)
                .map_err(|e| ControlPlaneError::Internal(e.to_string()))?
            {
                auth_cap.ensure_entity_in_scope(store, "learning", raw_lrn, &rec.scope_id)?;
            }
        }
    }
    Ok(())
}

fn validate_promote_append_preconditions(
    store: &Store,
    auth_cap: &CallerReadCap,
    req: &UpsertMemoryInput,
    canonical_key: &str,
    explicit_expected_rev: Option<&str>,
) -> Result<Vec<LearningRecord>, ControlPlaneError> {
    if !req.promote_append {
        return Ok(Vec::new());
    }
    if explicit_expected_rev.is_none() {
        return Err(ControlPlaneError::BadRequest(
            "promote_append requires explicit expected_revision (pass \"\" when creating a new memory)".into(),
        ));
    }
    let ids: Vec<&str> = req
        .promote_learning_ids
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if ids.is_empty() {
        return Err(ControlPlaneError::BadRequest(
            "promote_append requires at least one learning id in promote_learning_ids".into(),
        ));
    }
    let mut validated = Vec::new();
    for id in ids {
        let Some(rec) = store
            .get_learning(id)
            .map_err(|e| ControlPlaneError::Internal(e.to_string()))?
        else {
            return Err(ControlPlaneError::NotFound(format!(
                "learning not found for promotion: {id}"
            )));
        };
        auth_cap.ensure_entity_in_scope(store, "learning", id, &rec.scope_id)?;
        if rec.status == "archived" {
            return Err(ControlPlaneError::ConflictMessage(format!(
                "learning '{}' is archived and cannot be promoted",
                rec.id
            )));
        }
        if rec.promoted_memory_ids.iter().any(|k| k == canonical_key) {
            return Err(ControlPlaneError::ConflictMessage(format!(
                "learning '{}' was already promoted to memory '{}'",
                rec.id, canonical_key
            )));
        }
        if !validated.iter().any(|seen: &LearningRecord| seen.id == rec.id) {
            validated.push(rec);
        }
    }
    Ok(validated)
}

fn resolve_content_fields(
    canonical_key: &str,
    req: &mut UpsertMemoryInput,
    existing: Option<&MemoryRecord>,
    now: &str,
) -> (String, String, String) {
    if req.promote_append {
        let patch_title = req.title.take().unwrap_or_default();
        let patch_desc = req.description.take().unwrap_or_default();
        let patch_body = req.body.take().unwrap_or_default();
        return merge_promoted_memory_fields(
            existing,
            canonical_key,
            &patch_title,
            &patch_desc,
            &patch_body,
            now,
        );
    }
    (
        req.title
            .take()
            .or_else(|| existing.map(|m| m.title.clone()))
            .unwrap_or_else(|| canonical_key.to_string()),
        req.description
            .take()
            .or_else(|| existing.map(|m| m.description.clone()))
            .unwrap_or_default(),
        req.body
            .take()
            .or_else(|| existing.map(|m| m.body.clone()))
            .unwrap_or_default(),
    )
}

fn resolve_upsert_fields(
    store: &Store,
    cap: &CallerScopeCap,
    canonical_key: String,
    req: &mut UpsertMemoryInput,
    existing: Option<&MemoryRecord>,
) -> Result<ResolvedMemoryUpsert, ControlPlaneError> {
    let now = now_utc_rfc3339();
    let intent = if req.resolve_conflicts {
        MemoryWriteIntent::ResolveConflicts
    } else if req.promote_append || req.body.is_some() || req.description.is_some() {
        MemoryWriteIntent::ContentUpdate
    } else {
        MemoryWriteIntent::MetadataOnly
    };
    let raw_layer = req
        .layer
        .take()
        .or_else(|| existing.map(|m| m.layer.clone()))
        .unwrap_or_else(|| "detailed".into());
    let status = req
        .status
        .take()
        .or_else(|| existing.map(|m| m.status.clone()))
        .unwrap_or_else(|| "active".into());
    let is_init = req
        .is_init
        .or_else(|| existing.map(|m| m.is_init))
        .unwrap_or(false);
    let fallback_scope = existing
        .map(|m| m.scope_id.as_str())
        .unwrap_or_else(|| cap.active_scope());
    let target_scope =
        WriteScopeTarget::from_candidate_or_fallback(store, req.scope_id.as_deref(), fallback_scope)?
            .into_string();
    let (title, description, body) = resolve_content_fields(&canonical_key, req, existing, &now);
    Ok(ResolvedMemoryUpsert {
        now,
        mem_id: existing.map(|m| m.id.clone()).unwrap_or_default(),
        name: existing
            .map(|m| m.name.clone())
            .unwrap_or_else(|| canonical_key.replace('.', "-")),
        title,
        description,
        body,
        layer: if is_init { "abstract".into() } else { raw_layer },
        is_active_status: status == "active",
        status,
        is_init,
        freshness_profile: req
            .freshness_profile
            .take()
            .or_else(|| existing.map(|m| m.freshness_profile.clone()))
            .unwrap_or_else(|| "workflow".into()),
        pattern_key: req
            .pattern_key
            .take()
            .or_else(|| existing.map(|m| m.pattern_key.clone()))
            .unwrap_or_default(),
        key: canonical_key,
        target_scope,
        intent,
    })
}

struct ParentRoutingAcc<'a> {
    store: &'a Store,
    g: &'a MemoryGraph,
    auth_cap: &'a CallerReadCap,
    batch_roots: &'a mut HashMap<String, String>,
    ops: &'a mut Vec<OpPayload>,
    rev_checks: &'a mut Vec<RevisionCheck>,
}

fn is_graph_node_in_cap(store: &Store, g: &MemoryGraph, auth_cap: &CallerReadCap, key: &str) -> bool {
    g.nodes_by_key
        .get(key)
        .is_some_and(|n| auth_cap.matches(&store.resolve_canonical_scope(&n.scope_id)))
}

fn rehome_non_router_parent(
    acc: &mut ParentRoutingAcc<'_>,
    resolved: &ResolvedMemoryUpsert,
    parent_key: String,
) -> Result<Value, ControlPlaneError> {
    let mut routers: Vec<String> = acc
        .g
        .nearest_router_keys(&parent_key)
        .into_iter()
        .filter(|r| is_graph_node_in_cap(acc.store, acc.g, acc.auth_cap, r))
        .collect();
    if routers.is_empty() {
        let rk = ensure_scope_root_ops(
            acc.store,
            acc.g,
            acc.batch_roots,
            &resolved.target_scope,
            &resolved.now,
            acc.ops,
            acc.rev_checks,
        )?;
        push_canonical_edge_add(acc.g, acc.store, &rk, EdgeKind::LoadNext, &parent_key, acc.ops);
        routers.push(rk);
    }
    let mut attached = Vec::new();
    for r in routers {
        if push_canonical_edge_add(acc.g, acc.store, &r, EdgeKind::LoadNext, &resolved.key, acc.ops) {
            attached.push(r);
        }
    }
    push_canonical_edge_add(
        acc.g,
        acc.store,
        &parent_key,
        EdgeKind::Related,
        &resolved.key,
        acc.ops,
    );
    Ok(json!({ "from": parent_key, "to": attached }))
}

fn flatten_sub_router_parent(
    acc: &mut ParentRoutingAcc<'_>,
    resolved: &ResolvedMemoryUpsert,
    parent_key: String,
    p_node: &GraphNodeSummary,
) -> Option<Value> {
    let d0_roots: Vec<String> = p_node
        .reverse_load_next
        .iter()
        .filter(|anc| {
            acc.g.nodes_by_key.get(*anc).is_some_and(|n| {
                n.is_init
                    && n.status == "active"
                    && acc.auth_cap.matches(&acc.store.resolve_canonical_scope(&n.scope_id))
            })
        })
        .cloned()
        .collect();
    if d0_roots.is_empty() {
        push_canonical_edge_add(
            acc.g,
            acc.store,
            &parent_key,
            EdgeKind::LoadNext,
            &resolved.key,
            acc.ops,
        );
        return None;
    }
    let mut attached = Vec::new();
    for r in d0_roots {
        if push_canonical_edge_add(acc.g, acc.store, &r, EdgeKind::LoadNext, &resolved.key, acc.ops) {
            attached.push(r);
        }
    }
    push_canonical_edge_add(
        acc.g,
        acc.store,
        &parent_key,
        EdgeKind::Related,
        &resolved.key,
        acc.ops,
    );
    Some(json!({ "from": parent_key, "to": attached }))
}

fn append_parent_routing_ops(
    acc: &mut ParentRoutingAcc<'_>,
    resolved: &mut ResolvedMemoryUpsert,
    is_new: bool,
    validated_parent_keys: Vec<String>,
) -> Result<Vec<Value>, ControlPlaneError> {
    let mut rehomed_parents = Vec::new();
    let scope_has_root = find_existing_scope_root(acc.g, &resolved.target_scope).is_some();

    // Cold-start default root promotion (`P1-2`): if the user directly creates the scope's
    // deterministic root key on a cold scope, promote the user's own node in place instead of
    // clobbering it with an empty bootstrap root or creating a self-edge.
    if is_new && resolved.is_active_status && !scope_has_root {
        let (planned_root_key, _) =
            candidate_free_root_key(acc.g, acc.batch_roots, &resolved.target_scope);
        if resolved.key == planned_root_key {
            resolved.is_init = true;
            resolved.layer = "abstract".into();
            acc.batch_roots
                .insert(resolved.target_scope.clone(), resolved.key.clone());
        } else if !resolved.is_init && validated_parent_keys.is_empty() {
            let root_key = ensure_scope_root_ops(
                acc.store,
                acc.g,
                acc.batch_roots,
                &resolved.target_scope,
                &resolved.now,
                acc.ops,
                acc.rev_checks,
            )?;
            push_canonical_edge_add(
                acc.g,
                acc.store,
                &root_key,
                EdgeKind::LoadNext,
                &resolved.key,
                acc.ops,
            );
        }
    }

    for parent_key in validated_parent_keys {
        if parent_key == resolved.key {
            continue;
        }
        let Some(p_node) = acc.g.nodes_by_key.get(&parent_key) else {
            continue;
        };
        if !MemoryGraph::is_router_node(p_node) {
            rehomed_parents.push(rehome_non_router_parent(acc, resolved, parent_key)?);
        } else if resolved.layer == "abstract" && !resolved.is_init && !p_node.is_init {
            if let Some(rehomed) = flatten_sub_router_parent(acc, resolved, parent_key, p_node) {
                rehomed_parents.push(rehomed);
            }
        } else {
            push_canonical_edge_add(
                acc.g,
                acc.store,
                &parent_key,
                EdgeKind::LoadNext,
                &resolved.key,
                acc.ops,
            );
        }
    }
    Ok(rehomed_parents)
}

fn push_set_ops(
    ops: &mut Vec<OpPayload>,
    memory_id: &str,
    field: MemorySetField,
    adds: Vec<String>,
    removes: Vec<String>,
) {
    for value in adds {
        ops.push(OpPayload::MemorySetAdd {
            memory_id: memory_id.to_string(),
            field,
            value,
        });
    }
    for value in removes {
        ops.push(OpPayload::MemorySetRemove {
            memory_id: memory_id.to_string(),
            field,
            value,
        });
    }
}

fn append_promote_learning_ops(
    store: &Store,
    mem_id: &str,
    key: &str,
    has_explicit_sources: bool,
    promote_learning_ids: Vec<String>,
    validated_promote_learnings: &[LearningRecord],
    ops: &mut Vec<OpPayload>,
    rev_checks: &mut Vec<RevisionCheck>,
) -> Result<(), ControlPlaneError> {
    if !validated_promote_learnings.is_empty() {
        for rec in validated_promote_learnings {
            if !has_explicit_sources {
                let source_val = rec.external_dl_id.as_deref().unwrap_or(&rec.id);
                ops.push(OpPayload::MemorySetAdd {
                    memory_id: mem_id.to_string(),
                    field: MemorySetField::SourceLearningIds,
                    value: source_val.to_string(),
                });
            }
            let (op, chk) =
                build_learning_status_op_from_record(rec, "promoted", &[key.to_string()]);
            rev_checks.push(chk);
            ops.push(op);
        }
        return Ok(());
    }
    for lrn in promote_learning_ids {
        let trimmed = lrn.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !has_explicit_sources {
            ops.push(OpPayload::MemorySetAdd {
                memory_id: mem_id.to_string(),
                field: MemorySetField::SourceLearningIds,
                value: trimmed.to_string(),
            });
        }
        let (op, chk) =
            build_conditional_learning_status_op(store, trimmed, "promoted", &[key.to_string()])?;
        rev_checks.push(chk);
        ops.push(op);
    }
    Ok(())
}

fn append_memory_mutation_ops(
    store: &Store,
    g: &MemoryGraph,
    mem_id: &str,
    key: &str,
    mut req: UpsertMemoryInput,
    validated_promote_learnings: &[LearningRecord],
    ops: &mut Vec<OpPayload>,
    rev_checks: &mut Vec<RevisionCheck>,
) -> Result<Vec<String>, ControlPlaneError> {
    push_set_ops(ops, mem_id, MemorySetField::Aliases, std::mem::take(&mut req.add_aliases), std::mem::take(&mut req.remove_aliases));
    push_set_ops(ops, mem_id, MemorySetField::Tags, std::mem::take(&mut req.add_tags), std::mem::take(&mut req.remove_tags));
    push_set_ops(ops, mem_id, MemorySetField::RelatedFiles, std::mem::take(&mut req.add_related_files), std::mem::take(&mut req.remove_related_files));
    push_set_ops(ops, mem_id, MemorySetField::RelatedSymbols, std::mem::take(&mut req.add_related_symbols), Vec::new());
    let has_explicit_sources = !req.source_learning_ids.is_empty();
    push_set_ops(ops, mem_id, MemorySetField::SourceLearningIds, std::mem::take(&mut req.source_learning_ids), Vec::new());

    let mut repaired_keys = vec![key.to_string()];
    for edge in std::mem::take(&mut req.add_edges) {
        if let Some(kind) = EdgeKind::parse(&edge.kind) {
            if push_canonical_edge_add(g, store, key, kind, &edge.dst, ops)
                && kind == EdgeKind::Supersedes
            {
                repaired_keys.push(edge.dst);
            }
        }
    }
    for edge in std::mem::take(&mut req.remove_edges) {
        if let Some(kind) = EdgeKind::parse(&edge.kind) {
            let dst_id = resolve_canonical_edge_endpoint(g, store, &edge.dst);
            if !dst_id.is_empty() {
                ops.push(OpPayload::EdgeRemove {
                    src_id: key.to_string(),
                    kind,
                    dst_id,
                });
            }
        }
    }
    for (targets, kind) in [
        (std::mem::take(&mut req.add_load_next), EdgeKind::LoadNext),
        (std::mem::take(&mut req.add_related), EdgeKind::Related),
    ] {
        for dst in targets {
            push_canonical_edge_add(g, store, key, kind, &dst, ops);
        }
    }
    append_promote_learning_ops(
        store,
        mem_id,
        key,
        has_explicit_sources,
        std::mem::take(&mut req.promote_learning_ids),
        validated_promote_learnings,
        ops,
        rev_checks,
    )?;
    Ok(repaired_keys)
}

fn append_stale_reflection_resolutions(
    store: &Store,
    scope_filter: &ScopeFilter,
    repaired_keys: &[String],
    ops: &mut Vec<OpPayload>,
    rev_checks: &mut Vec<RevisionCheck>,
) {
    let pending_props = store
        .list_reflection_proposals(Some("pending"), 200, scope_filter)
        .unwrap_or_default();
    let resolve_ts = now_utc_rfc3339();
    for p in pending_props {
        if p.kind == "fix_stale"
            && repaired_keys.contains(&p.target_memory_key)
            && super::memory_ops::is_reflection_proposal_visible(store, scope_filter, &p)
        {
            rev_checks.push(RevisionCheck {
                target: RevisionTarget::ReflectionProposalStatus { id: p.id.clone() },
                expected_revision: "pending".into(),
            });
            ops.push(OpPayload::ReflectionProposalResolve {
                id: p.id,
                status: "applied".into(),
                timestamp: resolve_ts.clone(),
            });
        }
    }
}

fn build_primary_upsert_op(
    store: &Store,
    resolved: &ResolvedMemoryUpsert,
    existing: Option<&MemoryRecord>,
) -> Result<OpPayload, ControlPlaneError> {
    build_memory_upsert_op(
        store,
        MemoryUpsertSpec {
            key: resolved.key.clone(),
            name: resolved.name.clone(),
            title: resolved.title.clone(),
            layer: resolved.layer.clone(),
            status: resolved.status.clone(),
            is_init: resolved.is_init,
            freshness_profile: resolved.freshness_profile.clone(),
            description: resolved.description.clone(),
            body: resolved.body.clone(),
            pattern_key: resolved.pattern_key.clone(),
            component: existing.map(|m| m.component.clone()).unwrap_or_default(),
            kind: existing.map(|m| m.kind.clone()).unwrap_or_default(),
            stage: existing.map(|m| m.stage.clone()).unwrap_or_default(),
            actionability: existing
                .map(|m| m.actionability.clone())
                .unwrap_or_default(),
            recurrence_count: existing.map(|m| m.recurrence_count + 1).unwrap_or(1),
            last_updated_at: resolved.now.clone(),
            last_confirmed_at: Some(resolved.now.clone()),
            verification_status: "verified".into(),
            provenance: existing
                .map(|m| m.provenance.clone())
                .unwrap_or_else(|| json!({})),
            intent: resolved.intent,
        },
        existing,
    )
}

fn build_connectivity_summary(
    store: &Store,
    auth_cap: &CallerReadCap,
    resolved: &ResolvedMemoryUpsert,
    rehomed_parents: Vec<Value>,
) -> UpsertMemoryConnectivity {
    let g = store.graph();
    let parents = g
        .nodes_by_key
        .get(&resolved.key)
        .map(|n| {
            n.reverse_load_next
                .iter()
                .filter(|k| is_graph_node_in_cap(store, &g, auth_cap, k))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let target_filter = store.resolve_scope_filter(build_scope_filter(
        &resolved.target_scope,
        store.live_config().scope_mode,
        None,
    ));
    let read_filter = match auth_cap.intersect(store, &target_filter) {
        Ok(crate::common::ScopeIntersection::Allowed(inter)) => inter.filter().clone(),
        _ => auth_cap.filter().clone(),
    };
    let reachable_from_init = g.reachable_from_init(&read_filter).contains(&resolved.key);
    let suggested_init_roots: Vec<String> = g
        .init_keys_for_scope(&read_filter)
        .into_iter()
        .take(8)
        .collect();
    let warning = if resolved.is_active_status && !reachable_from_init {
        Some(format!(
            "Memory '{}' is not reachable from init_set (invisible to `chaosfold navigate`). Attach it via `chaosfold memory upsert {} --parent <router_key>` or mark a domain router `--init true`.",
            resolved.key, resolved.key
        ))
    } else {
        None
    };
    UpsertMemoryConnectivity {
        reachable_from_init,
        warning,
        suggested_init_roots,
        rehomed_parents,
        parents,
    }
}

struct UpsertAttemptOk {
    resolved: ResolvedMemoryUpsert,
    rehomed_parents: Vec<Value>,
    committed: Option<MemoryRecord>,
}

fn assemble_upsert_ops_and_checks(
    store: &Store,
    g: &MemoryGraph,
    auth_cap: &CallerReadCap,
    prep: &mut PreparedUpsertAttempt,
    req: UpsertMemoryInput,
) -> Result<(Vec<OpPayload>, Vec<RevisionCheck>, Vec<Value>), ControlPlaneError> {
    let mut ops = Vec::new();
    let mut rev_checks = vec![RevisionCheck {
        target: RevisionTarget::Memory(prep.resolved.key.clone()),
        expected_revision: prep.expected_revision.clone(),
    }];
    let mut batch_roots = HashMap::new();
    let mut routing_acc = ParentRoutingAcc {
        store,
        g,
        auth_cap,
        batch_roots: &mut batch_roots,
        ops: &mut ops,
        rev_checks: &mut rev_checks,
    };
    let validated_parent_keys = std::mem::take(&mut prep.validated_parent_keys);
    let rehomed_parents = append_parent_routing_ops(
        &mut routing_acc,
        &mut prep.resolved,
        prep.existing.is_none(),
        validated_parent_keys,
    )?;
    let primary_op = build_primary_upsert_op(store, &prep.resolved, prep.existing.as_ref())?;
    if let OpPayload::MemoryUpsert { ref id, .. } = primary_op {
        prep.resolved.mem_id = id.clone();
    }
    ops.insert(0, primary_op);
    let repaired_keys = append_memory_mutation_ops(
        store,
        g,
        &prep.resolved.mem_id,
        &prep.resolved.key,
        req,
        &prep.validated_promote_learnings,
        &mut ops,
        &mut rev_checks,
    )?;
    let _ = repaired_keys;
    Ok((ops, rev_checks, rehomed_parents))
}

struct PreparedUpsertAttempt {
    existing: Option<MemoryRecord>,
    resolved: ResolvedMemoryUpsert,
    validated_parent_keys: Vec<String>,
    validated_promote_learnings: Vec<LearningRecord>,
    expected_revision: String,
}

fn prepare_authorized_upsert(
    store: &Store,
    g: &MemoryGraph,
    cap: &CallerScopeCap,
    auth_cap: &CallerReadCap,
    path_key: &str,
    req: &mut UpsertMemoryInput,
    explicit_expected_rev: Option<&str>,
) -> Result<PreparedUpsertAttempt, ControlPlaneError> {
    let (canonical_key, existing) =
        resolve_lookup_and_existing(store, auth_cap, path_key, req.key.as_deref())?;
    let validated_promote_learnings = validate_promote_append_preconditions(
        store,
        auth_cap,
        req,
        &canonical_key,
        explicit_expected_rev,
    )?;
    let validated_parent_keys = validate_upsert_parents(store, g, auth_cap, &req.add_parents)?;
    authorize_upsert_edge_and_learning_refs(store, g, auth_cap, req)?;
    let expected_revision = explicit_expected_rev
        .map(ToString::to_string)
        .unwrap_or_else(|| existing.as_ref().map(|m| m.revision.clone()).unwrap_or_default());
    let resolved = resolve_upsert_fields(store, cap, canonical_key, req, existing.as_ref())?;
    auth_cap.ensure_entity_in_scope(store, "memory", &resolved.key, &resolved.target_scope)?;
    Ok(PreparedUpsertAttempt {
        existing,
        resolved,
        validated_parent_keys,
        validated_promote_learnings,
        expected_revision,
    })
}

fn attempt_memory_upsert(
    store: &Store,
    facts: &RequestFacts,
    cap: &CallerScopeCap,
    auth_cap: &CallerReadCap,
    path_key: &str,
    mut req: UpsertMemoryInput,
    explicit_expected_rev: Option<&str>,
    last_target: &mut Option<String>,
) -> anyhow::Result<Result<UpsertAttemptOk, ControlPlaneError>> {
    let g = store.graph();
    let mut prep = match prepare_authorized_upsert(
        store,
        &g,
        cap,
        auth_cap,
        path_key,
        &mut req,
        explicit_expected_rev,
    ) {
        Ok(v) => v,
        Err(e) => return Ok(Err(e)),
    };
    *last_target = Some(prep.resolved.key.clone());
    let repaired_keys: Vec<String> = std::iter::once(prep.resolved.key.clone())
        .chain(
            req.add_edges
                .iter()
                .filter(|e| EdgeKind::parse(&e.kind) == Some(EdgeKind::Supersedes))
                .map(|e| e.dst.clone()),
        )
        .collect();
    let (mut ops, mut rev_checks, rehomed_parents) =
        match assemble_upsert_ops_and_checks(store, &g, auth_cap, &mut prep, req) {
            Ok(v) => v,
            Err(e) => return Ok(Err(e)),
        };
    append_stale_reflection_resolutions(
        store,
        auth_cap.filter(),
        &repaired_keys,
        &mut ops,
        &mut rev_checks,
    );
    let outcome = store.commit_ops_checked_many_with_outcome(
        facts.actor.clone(),
        Some(&prep.resolved.target_scope),
        ops,
        &rev_checks,
    )?;
    let committed = outcome.memories.get(&prep.resolved.key).cloned();
    Ok(Ok(UpsertAttemptOk {
        resolved: prep.resolved,
        rehomed_parents,
        committed,
    }))
}

pub fn upsert_memory_with_cap(
    store: &Store,
    facts: &RequestFacts,
    cap: &CallerScopeCap,
    path_key: &str,
    mut req: UpsertMemoryInput,
) -> Result<UpsertMemoryOutcome, ControlPlaneError> {
    guard_upsert_input(store, &mut req)?;
    let auth_cap = cap.ambient_read_cap(store, true)?;
    let expected_rev = facts
        .resolve_precondition(req.expected_revision.as_deref())?
        .to_optional_revision();
    let lookup_fallback = if !path_key.trim().is_empty() {
        path_key.trim().to_string()
    } else {
        req.key.as_deref().map(str::trim).unwrap_or("").to_string()
    };
    let body_key_fallback = req.key.clone();
    let mut last_target: Option<String> = None;
    let attempt_res = commit_with_implicit_cas(expected_rev.as_deref(), |exp| {
        attempt_memory_upsert(
            store, facts, cap, &auth_cap, path_key, req.clone(), exp, &mut last_target,
        )
    })
    .map_err(|e| {
        super::memory_ops::map_upsert_commit_err(
            store, &auth_cap, last_target.as_deref(), &lookup_fallback, body_key_fallback.as_deref(), e,
        )
    })?;
    let UpsertAttemptOk {
        resolved,
        rehomed_parents,
        mut committed,
    } = attempt_res?;
    if let Some(ref mut mem) = committed {
        super::memory_ops::filter_visible_memory_edges(store, &auth_cap, mem);
    }
    let id = committed
        .as_ref()
        .map(|m| m.id.clone())
        .unwrap_or_else(|| resolved.mem_id.clone());
    let revision = committed.as_ref().map(|m| m.revision.clone());
    let graph_connectivity = build_connectivity_summary(store, &auth_cap, &resolved, rehomed_parents);
    Ok(UpsertMemoryOutcome {
        id,
        key: resolved.key,
        revision,
        is_active_status: resolved.is_active_status,
        memory: committed,
        graph_connectivity,
    })
}

pub fn upsert_memory(
    store: &Store,
    facts: &RequestFacts,
    path_key: &str,
    req: UpsertMemoryInput,
) -> Result<UpsertMemoryOutcome, ControlPlaneError> {
    let cap = CallerScopeCap::derive(store, facts, ScopePreset::ScopedAction, None)?;
    upsert_memory_with_cap(store, facts, &cap, path_key, req)
}
