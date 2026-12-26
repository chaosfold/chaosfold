//! HTTP-free Memory upsert use case (`P1-1`, `P1-2`, `P1-3`, `P1-4`, `Tx-CAS`).
//!
//! Guarantees:
//! - Canonical key anchoring on updates by `id` or `memory_id_aliases` (`P1-3`).
//! - Cold-start default root promotion without clobbering user body or creating self-edges (`P1-2`).
//! - Collision-free deterministic project root synthesis with create-only CAS (`P1-4`).
//! - Parent validation inside the CAS retry closure and `RevisionTarget::ReflectionProposalStatus`
//!   guard on automatic stale reflection resolution (`Tx-CAS`).

use super::dto::{UpsertMemoryConnectivity, UpsertMemoryInput, UpsertMemoryOutcome};
use super::learning::build_conditional_learning_status_op;
use super::memory_ops::{
    build_memory_upsert_op, push_canonical_edge_add, resolve_canonical_edge_endpoint,
    MemoryUpsertSpec, MemoryWriteIntent,
};
use super::scope_root::{
    candidate_free_root_key, ensure_scope_root_ops, find_existing_scope_root,
};
use crate::common::{
    commit_with_implicit_cas, guard_opt_mut, guard_vec_mut, resolve_read_scope, ControlPlaneError,
    RequestFacts,
};
use kernel_core::models::{now_utc_rfc3339, EdgeKind, MemoryRecord, MemorySetField};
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
    raw_parents: &[String],
) -> Result<Vec<String>, ControlPlaneError> {
    let mut validated = Vec::new();
    for p in raw_parents.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        let resolved = g
            .nodes_by_key
            .get(p)
            .or_else(|| g.id_to_key.get(p).and_then(|k| g.nodes_by_key.get(k)))
            .map(|n| n.key.clone())
            .or_else(|| store.get_memory(p).ok().flatten().map(|m| m.key));
        match resolved {
            Some(parent_key) => validated.push(parent_key),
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

fn resolve_upsert_fields(
    store: &Store,
    facts: &RequestFacts,
    canonical_key: String,
    req: &mut UpsertMemoryInput,
    existing: Option<&MemoryRecord>,
) -> ResolvedMemoryUpsert {
    let intent = if req.resolve_conflicts {
        MemoryWriteIntent::ResolveConflicts
    } else if req.body.is_some() || req.description.is_some() {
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
    let (active_scope, _) = resolve_read_scope(store, facts, None, false);
    let raw_scope = req
        .scope_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| existing.map(|m| m.scope_id.clone()))
        .unwrap_or(active_scope);
    let target_scope = store.resolve_canonical_scope(&raw_scope);
    ResolvedMemoryUpsert {
        now: now_utc_rfc3339(),
        mem_id: existing.map(|m| m.id.clone()).unwrap_or_default(),
        name: existing
            .map(|m| m.name.clone())
            .unwrap_or_else(|| canonical_key.replace('.', "-")),
        title: req
            .title
            .take()
            .or_else(|| existing.map(|m| m.title.clone()))
            .unwrap_or_else(|| canonical_key.clone()),
        description: req
            .description
            .take()
            .or_else(|| existing.map(|m| m.description.clone()))
            .unwrap_or_default(),
        body: req
            .body
            .take()
            .or_else(|| existing.map(|m| m.body.clone()))
            .unwrap_or_default(),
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
    }
}

struct ParentRoutingAcc<'a> {
    store: &'a Store,
    g: &'a MemoryGraph,
    batch_roots: &'a mut HashMap<String, String>,
    ops: &'a mut Vec<OpPayload>,
    rev_checks: &'a mut Vec<RevisionCheck>,
}

fn rehome_non_router_parent(
    acc: &mut ParentRoutingAcc<'_>,
    resolved: &ResolvedMemoryUpsert,
    parent_key: String,
) -> Result<Value, ControlPlaneError> {
    let mut routers = acc.g.nearest_router_keys(&parent_key);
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
            acc.g
                .nodes_by_key
                .get(*anc)
                .is_some_and(|n| n.is_init && n.status == "active")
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

fn append_memory_mutation_ops(
    store: &Store,
    g: &MemoryGraph,
    mem_id: &str,
    key: &str,
    mut req: UpsertMemoryInput,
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
    for lrn in std::mem::take(&mut req.promote_learning_ids) {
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
    Ok(repaired_keys)
}

fn append_stale_reflection_resolutions(
    store: &Store,
    repaired_keys: &[String],
    ops: &mut Vec<OpPayload>,
    rev_checks: &mut Vec<RevisionCheck>,
) {
    let pending_props = store
        .list_reflection_proposals(Some("pending"), 200, &ScopeFilter::All)
        .unwrap_or_default();
    let resolve_ts = now_utc_rfc3339();
    for p in pending_props {
        if p.kind == "fix_stale" && repaired_keys.contains(&p.target_memory_key) {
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
    resolved: &ResolvedMemoryUpsert,
    rehomed_parents: Vec<Value>,
) -> UpsertMemoryConnectivity {
    let g = store.graph();
    let parents = g
        .nodes_by_key
        .get(&resolved.key)
        .map(|n| n.reverse_load_next.clone())
        .unwrap_or_default();
    let read_filter = store.resolve_scope_filter(build_scope_filter(
        &resolved.target_scope,
        store.live_config().scope_mode,
        None,
    ));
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

fn attempt_memory_upsert(
    store: &Store,
    facts: &RequestFacts,
    path_key: &str,
    mut req: UpsertMemoryInput,
    explicit_expected_rev: Option<&str>,
) -> anyhow::Result<Result<UpsertAttemptOk, ControlPlaneError>> {
    let (canonical_key, existing) =
        match resolve_lookup_and_existing(store, path_key, req.key.as_deref()) {
            Ok(v) => v,
            Err(e) => return Ok(Err(e)),
        };
    let g = store.graph();
    let validated_parent_keys = match validate_upsert_parents(store, &g, &req.add_parents) {
        Ok(keys) => keys,
        Err(e) => return Ok(Err(e)),
    };
    let expected_revision = explicit_expected_rev
        .map(ToString::to_string)
        .unwrap_or_else(|| existing.as_ref().map(|m| m.revision.clone()).unwrap_or_default());
    let mut resolved =
        resolve_upsert_fields(store, facts, canonical_key, &mut req, existing.as_ref());
    let mut ops = Vec::new();
    let mut rev_checks = vec![RevisionCheck {
        target: RevisionTarget::Memory(resolved.key.clone()),
        expected_revision,
    }];
    let mut batch_roots = HashMap::new();
    let mut routing_acc = ParentRoutingAcc {
        store,
        g: &g,
        batch_roots: &mut batch_roots,
        ops: &mut ops,
        rev_checks: &mut rev_checks,
    };
    let rehomed_parents = match append_parent_routing_ops(
        &mut routing_acc,
        &mut resolved,
        existing.is_none(),
        validated_parent_keys,
    ) {
        Ok(v) => v,
        Err(e) => return Ok(Err(e)),
    };
    let primary_op = match build_primary_upsert_op(store, &resolved, existing.as_ref()) {
        Ok(op) => op,
        Err(e) => return Ok(Err(e)),
    };
    if let OpPayload::MemoryUpsert { ref id, .. } = primary_op {
        resolved.mem_id = id.clone();
    }
    ops.insert(0, primary_op);
    let repaired_keys = match append_memory_mutation_ops(
        store,
        &g,
        &resolved.mem_id,
        &resolved.key,
        req,
        &mut ops,
        &mut rev_checks,
    ) {
        Ok(keys) => keys,
        Err(e) => return Ok(Err(e)),
    };
    append_stale_reflection_resolutions(store, &repaired_keys, &mut ops, &mut rev_checks);
    let outcome = store.commit_ops_checked_many_with_outcome(
        facts.actor.clone(),
        Some(&resolved.target_scope),
        ops,
        &rev_checks,
    )?;
    let committed = outcome.memories.get(&resolved.key).cloned();
    Ok(Ok(UpsertAttemptOk {
        resolved,
        rehomed_parents,
        committed,
    }))
}

pub fn upsert_memory(
    store: &Store,
    facts: &RequestFacts,
    path_key: &str,
    mut req: UpsertMemoryInput,
) -> Result<UpsertMemoryOutcome, ControlPlaneError> {
    guard_upsert_input(store, &mut req)?;
    let expected_rev = facts
        .if_match_revision
        .as_deref()
        .or(req.expected_revision.as_deref());
    let lookup_fallback = if !path_key.trim().is_empty() {
        path_key.trim().to_string()
    } else {
        req.key.clone().unwrap_or_default()
    };
    let attempt_res = commit_with_implicit_cas(expected_rev, |exp| {
        attempt_memory_upsert(store, facts, path_key, req.clone(), exp)
    })
    .map_err(|e| {
        ControlPlaneError::from_revision_or_internal(
            e,
            json!(store.get_memory(&lookup_fallback).ok().flatten()),
        )
    })?;
    let UpsertAttemptOk {
        resolved,
        rehomed_parents,
        committed,
    } = attempt_res?;
    let id = committed
        .as_ref()
        .map(|m| m.id.clone())
        .unwrap_or_else(|| resolved.mem_id.clone());
    let revision = committed.as_ref().map(|m| m.revision.clone());
    let graph_connectivity = build_connectivity_summary(store, &resolved, rehomed_parents);
    Ok(UpsertMemoryOutcome {
        id,
        key: resolved.key,
        revision,
        is_active_status: resolved.is_active_status,
        memory: committed,
        graph_connectivity,
    })
}
