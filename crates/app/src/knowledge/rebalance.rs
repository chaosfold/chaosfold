//! HTTP-free Memory rebalance use case (`P1-1`, `P1-2`, `P1-4`).
//!
//! Fixes all 3 rebalance `MemoryUpsert` sites:
//! 1. Manual group router plan: preserves existing `is_init`, anchors canonical key on ID lookup,
//!    uses `MemoryWriteIntent` via `memory_ops::build_memory_upsert_op`, and separates CAS revision
//!    checks from causal `base_op_id`.
//! 2. Auto-promote high-fanout hubs: strictly `MemoryWriteIntent::MetadataOnly` (preserves
//!    unresolved conflict branches) with explicit CAS `RevisionCheck`.
//! 3. Auto-demote leaf `is_init` nodes: strictly `MemoryWriteIntent::MetadataOnly` with
//!    deterministic target root selection and explicit CAS `RevisionCheck`.
//! 4. Rehome non-router children: batch-deduped collision-free scope roots with create-only CAS
//!    and unified self-edge-free `push_canonical_edge_add`.

use super::dto::{RebalanceGroupInput, RebalanceMemoriesInput, RebalanceMemoriesOutcome};
use super::memory_ops::{
    build_memory_upsert_op, push_canonical_edge_add, MemoryUpsertSpec, MemoryWriteIntent,
};
use super::scope_root::{deterministic_root_key_for_scope, ensure_scope_root_ops};
use crate::common::{
    commit_with_implicit_cas, CallerReadCap, CallerScopeCap, ControlPlaneError, RequestFacts,
    ScopePreset,
};
use kernel_core::models::{now_utc_rfc3339, EdgeKind};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_store::graph::{GraphNodeSummary, MemoryGraph};
use kernel_store::{MonotonicOp, RevisionCheck, RevisionTarget, Store};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

#[derive(Default)]
struct RebalanceBatch {
    ops_by_scope: BTreeMap<String, Vec<OpPayload>>,
    rev_checks: Vec<RevisionCheck>,
    checked_keys: HashSet<String>,
    batch_roots: HashMap<String, String>,
}

impl RebalanceBatch {
    fn record_memory_check(&mut self, key: &str, expected_revision: String) {
        if self.checked_keys.insert(key.to_string()) {
            self.rev_checks.push(RevisionCheck {
                target: RevisionTarget::Memory(key.to_string()),
                expected_revision,
            });
        }
    }

    fn total_ops(&self) -> usize {
        self.ops_by_scope.values().map(Vec::len).sum()
    }
}

fn commit_rebalance_batch(
    store: &Store,
    actor: ActorRef,
    batch: RebalanceBatch,
) -> anyhow::Result<usize> {
    let scoped_ops: Vec<(String, OpPayload)> = batch
        .ops_by_scope
        .into_iter()
        .flat_map(|(sc, ops)| ops.into_iter().map(move |op| (sc.clone(), op)))
        .collect();
    let total_ops = scoped_ops.len();
    if total_ops == 0 {
        return Ok(0);
    }
    if batch.rev_checks.is_empty() {
        let mono_ops: Vec<(String, MonotonicOp)> = scoped_ops
            .into_iter()
            .filter_map(|(sc, op)| match op {
                OpPayload::EdgeAdd { src_id, kind, dst_id } => {
                    Some((sc, MonotonicOp::EdgeAdd { src_id, kind, dst_id }))
                }
                OpPayload::EdgeRemove { src_id, kind, dst_id } => {
                    Some((sc, MonotonicOp::EdgeRemove { src_id, kind, dst_id }))
                }
                _ => None,
            })
            .collect();
        store.append_scoped_monotonic_ops(actor, mono_ops)?;
    } else {
        store.commit_scoped_ops_checked_many(actor, scoped_ops, &batch.rev_checks)?;
    }
    Ok(total_ops)
}

fn ensure_rebalance_node_in_cap(
    store: &Store,
    eff_cap: &CallerReadCap,
    key: &str,
    raw_scope: &str,
) -> Result<(), ControlPlaneError> {
    let canon = store.resolve_canonical_scope(raw_scope);
    if !eff_cap.matches(&canon) {
        return Err(ControlPlaneError::Forbidden(format!(
            "memory '{}' owned by scope '{}' is outside caller scope '{}'",
            key,
            canon,
            eff_cap.filter().display_label()
        )));
    }
    Ok(())
}

fn append_rebalance_group_edges(
    store: &Store,
    g: &MemoryGraph,
    eff_cap: &CallerReadCap,
    r_key: &str,
    p_canon: &str,
    member_keys: Vec<String>,
    supersede_pairs: Vec<(String, String)>,
    bucket: &mut Vec<OpPayload>,
) -> Result<(usize, usize), ControlPlaneError> {
    let mut members_moved = 0usize;
    for raw_m in member_keys {
        let Some(m_canon) = g
            .resolve_key(raw_m.trim())
            .filter(|k| *k != r_key)
            .map(str::to_string)
        else {
            continue;
        };
        if let Some(node) = g.nodes_by_key.get(&m_canon) {
            ensure_rebalance_node_in_cap(store, eff_cap, &m_canon, &node.scope_id)?;
        }
        if push_canonical_edge_add(g, store, r_key, EdgeKind::LoadNext, &m_canon, bucket) {
            bucket.push(OpPayload::EdgeRemove {
                src_id: p_canon.to_string(),
                kind: EdgeKind::LoadNext,
                dst_id: m_canon,
            });
            members_moved += 1;
        }
    }
    let mut supersedes_added = 0usize;
    for (newer, older) in supersede_pairs {
        if let (Some(nk), Some(ok)) = (
            g.resolve_key(newer.trim()).map(str::to_string),
            g.resolve_key(older.trim()).map(str::to_string),
        ) {
            for k in [&nk, &ok] {
                if let Some(node) = g.nodes_by_key.get(k) {
                    ensure_rebalance_node_in_cap(store, eff_cap, k, &node.scope_id)?;
                }
            }
            if push_canonical_edge_add(g, store, &nk, EdgeKind::Supersedes, &ok, bucket) {
                supersedes_added += 1;
            }
        }
    }
    Ok((members_moved, supersedes_added))
}

fn build_rebalance_group_router_op(
    store: &Store,
    r_key: &str,
    title: String,
    raw_desc: String,
    now: &str,
    existing: Option<&kernel_core::models::MemoryRecord>,
) -> Result<OpPayload, ControlPlaneError> {
    let next_desc = if raw_desc.is_empty() {
        existing
            .map(|m| m.description.clone())
            .unwrap_or_default()
    } else {
        raw_desc
    };
    let intent = match existing {
        Some(m) if next_desc == m.description => MemoryWriteIntent::MetadataOnly,
        _ => MemoryWriteIntent::ContentUpdate,
    };
    build_memory_upsert_op(
        store,
        MemoryUpsertSpec {
            key: r_key.to_string(),
            name: existing
                .map(|m| m.name.clone())
                .unwrap_or_else(|| r_key.replace('.', "-")),
            title,
            layer: "abstract".into(),
            status: "active".into(),
            is_init: existing.map(|m| m.is_init).unwrap_or(false),
            freshness_profile: existing
                .map(|m| m.freshness_profile.clone())
                .unwrap_or_else(|| "conceptual".into()),
            description: next_desc,
            body: existing.map(|m| m.body.clone()).unwrap_or_default(),
            pattern_key: existing.map(|m| m.pattern_key.clone()).unwrap_or_default(),
            component: existing.map(|m| m.component.clone()).unwrap_or_default(),
            kind: existing.map(|m| m.kind.clone()).unwrap_or_default(),
            stage: existing.map(|m| m.stage.clone()).unwrap_or_default(),
            actionability: existing.map(|m| m.actionability.clone()).unwrap_or_default(),
            recurrence_count: existing.map(|m| m.recurrence_count).unwrap_or(1),
            last_updated_at: now.to_string(),
            last_confirmed_at: Some(now.to_string()),
            verification_status: "verified".into(),
            provenance: json!({ "rebalance_plan": true }),
            intent,
        },
        existing,
    )
}

fn append_rebalance_group_ops(
    store: &Store,
    g: &MemoryGraph,
    eff_cap: &CallerReadCap,
    grp: RebalanceGroupInput,
    now: &str,
    batch: &mut RebalanceBatch,
) -> Result<(String, usize, usize), ControlPlaneError> {
    let raw_r_key = grp.router_key.trim().to_string();
    let p_key = grp.parent_root_key.trim().to_string();
    if raw_r_key.is_empty() || p_key.is_empty() {
        return Err(ControlPlaneError::BadRequest(
            "router_key and parent_root_key are required in each group".into(),
        ));
    }
    let Some(p_canon) = g.resolve_key(&p_key).map(str::to_string) else {
        return Err(ControlPlaneError::BadRequest(format!(
            "parent_root_key not found: {}",
            p_key
        )));
    };
    let grp_scope = g.nodes_by_key[&p_canon].scope_id.clone();
    ensure_rebalance_node_in_cap(store, eff_cap, &p_canon, &grp_scope)?;
    let existing = store
        .get_memory(&raw_r_key)
        .map_err(|e| ControlPlaneError::Internal(e.to_string()))?;
    if let Some(ex) = existing.as_ref() {
        ensure_rebalance_node_in_cap(store, eff_cap, &ex.key, &ex.scope_id)?;
    }
    let r_key = existing
        .as_ref()
        .map(|m| m.key.clone())
        .unwrap_or(raw_r_key);
    if r_key == p_canon {
        return Err(ControlPlaneError::BadRequest(
            "router_key must differ from parent_root_key".into(),
        ));
    }
    let expected_rev = existing
        .as_ref()
        .map(|m| m.revision.clone())
        .unwrap_or_default();
    batch.record_memory_check(&r_key, expected_rev);
    let op = build_rebalance_group_router_op(
        store,
        &r_key,
        grp.title,
        grp.description,
        now,
        existing.as_ref(),
    )?;
    let bucket = batch.ops_by_scope.entry(grp_scope).or_default();
    bucket.push(op);
    push_canonical_edge_add(g, store, &p_canon, EdgeKind::LoadNext, &r_key, bucket);
    let (members_moved, supersedes_added) = append_rebalance_group_edges(
        store,
        g,
        eff_cap,
        &r_key,
        &p_canon,
        grp.member_keys,
        grp.supersede_pairs,
        bucket,
    )?;
    Ok((r_key, members_moved, supersedes_added))
}

fn apply_rebalance_plan(
    store: &Store,
    actor: ActorRef,
    active_scope: String,
    eff_cap: &CallerReadCap,
    now: &str,
    dry_run: bool,
    groups: Vec<RebalanceGroupInput>,
) -> Result<RebalanceMemoriesOutcome, ControlPlaneError> {
    let mut plan_err: Option<ControlPlaneError> = None;
    let run = commit_with_implicit_cas(None, |_| {
        let g = store.graph();
        let mut batch = RebalanceBatch::default();
        let mut routers_upserted = Vec::new();
        let mut members_moved = 0usize;
        let mut supersedes_added = 0usize;
        for grp in groups.clone() {
            match append_rebalance_group_ops(store, &g, eff_cap, grp, now, &mut batch) {
                Ok((r_key, moved, sup)) => {
                    routers_upserted.push(r_key);
                    members_moved += moved;
                    supersedes_added += sup;
                }
                Err(err) => {
                    plan_err = Some(err);
                    return Ok((routers_upserted, members_moved, supersedes_added, 0usize));
                }
            }
        }
        let total_ops = if dry_run {
            batch.total_ops()
        } else {
            commit_rebalance_batch(store, actor.clone(), batch)?
        };
        Ok((routers_upserted, members_moved, supersedes_added, total_ops))
    });
    if let Some(err) = plan_err {
        return Err(err);
    }
    let (routers_upserted, members_moved, supersedes_added, ops_count) =
        run.map_err(|e| ControlPlaneError::from_commit_error(e, serde_json::Value::Null))?;
    Ok(RebalanceMemoriesOutcome::ApplyPlan {
        active_scope,
        dry_run,
        routers_upserted,
        members_moved,
        supersedes_added,
        ops_count,
    })
}

fn promote_high_fanout_hubs(
    store: &Store,
    g: &MemoryGraph,
    scope_filter: &ScopeFilter,
    now: &str,
    batch: &mut RebalanceBatch,
) -> Result<(Vec<String>, HashSet<String>), ControlPlaneError> {
    let mut promoted_routers = Vec::new();
    let mut promoted_set = HashSet::new();
    for node in g.nodes_by_key.values() {
        if node.status != "active" || !scope_filter.matches(&node.scope_id) {
            continue;
        }
        let active_children = node
            .load_next
            .iter()
            .filter(|c| g.nodes_by_key.get(*c).is_some_and(|cn| cn.status == "active"))
            .count();
        if active_children < 5 || node.layer == "abstract" {
            continue;
        }
        let Some(full) = store
            .get_memory(&node.id)
            .map_err(|e| ControlPlaneError::Internal(e.to_string()))?
        else {
            continue;
        };
        promoted_set.insert(full.key.clone());
        promoted_routers.push(full.key.clone());
        batch.record_memory_check(&full.key, full.revision.clone());
        let op = build_memory_upsert_op(
            store,
            MemoryUpsertSpec {
                key: full.key.clone(),
                name: full.name.clone(),
                title: full.title.clone(),
                layer: "abstract".into(),
                status: full.status.clone(),
                is_init: full.is_init,
                freshness_profile: full.freshness_profile.clone(),
                description: full.description.clone(),
                body: full.body.clone(),
                pattern_key: full.pattern_key.clone(),
                component: full.component.clone(),
                kind: full.kind.clone(),
                stage: full.stage.clone(),
                actionability: full.actionability.clone(),
                recurrence_count: full.recurrence_count,
                last_updated_at: now.to_string(),
                last_confirmed_at: full.last_confirmed_at.clone(),
                verification_status: full.verification_status.clone(),
                provenance: full.provenance.clone(),
                intent: MemoryWriteIntent::MetadataOnly,
            },
            Some(&full),
        )?;
        batch
            .ops_by_scope
            .entry(node.scope_id.clone())
            .or_default()
            .push(op);
    }
    Ok((promoted_routers, promoted_set))
}

fn pick_deterministic_alt_root(
    g: &MemoryGraph,
    scope_id: &str,
    exclude_key: &str,
) -> Option<String> {
    let (preferred, _) = deterministic_root_key_for_scope(scope_id);
    let mut candidates: Vec<&str> = g
        .nodes_by_key
        .values()
        .filter(|rn| {
            rn.key != exclude_key
                && rn.status == "active"
                && rn.is_init
                && rn.scope_id == scope_id
                && rn.layer == "abstract"
        })
        .map(|rn| rn.key.as_str())
        .collect();
    if candidates.is_empty() {
        return None;
    }
    if candidates.iter().any(|k| *k == preferred) {
        return Some(preferred);
    }
    candidates.sort_unstable();
    Some(candidates[0].to_string())
}

fn demote_leaf_init_nodes(
    store: &Store,
    g: &MemoryGraph,
    scope_filter: &ScopeFilter,
    promoted_set: &HashSet<String>,
    now: &str,
    batch: &mut RebalanceBatch,
) -> Result<Vec<String>, ControlPlaneError> {
    let mut demoted_inits = Vec::new();
    for node in g.nodes_by_key.values() {
        if node.status != "active"
            || !node.is_init
            || node.layer == "abstract"
            || promoted_set.contains(&node.key)
            || !node.load_next.is_empty()
            || !scope_filter.matches(&node.scope_id)
        {
            continue;
        }
        let Some(target_root) = pick_deterministic_alt_root(g, &node.scope_id, &node.key) else {
            continue;
        };
        let Some(full) = store
            .get_memory(&node.id)
            .map_err(|e| ControlPlaneError::Internal(e.to_string()))?
        else {
            continue;
        };
        demoted_inits.push(full.key.clone());
        batch.record_memory_check(&full.key, full.revision.clone());
        let op = build_memory_upsert_op(
            store,
            MemoryUpsertSpec {
                key: full.key.clone(),
                name: full.name.clone(),
                title: full.title.clone(),
                layer: full.layer.clone(),
                status: full.status.clone(),
                is_init: false,
                freshness_profile: full.freshness_profile.clone(),
                description: full.description.clone(),
                body: full.body.clone(),
                pattern_key: full.pattern_key.clone(),
                component: full.component.clone(),
                kind: full.kind.clone(),
                stage: full.stage.clone(),
                actionability: full.actionability.clone(),
                recurrence_count: full.recurrence_count,
                last_updated_at: now.to_string(),
                last_confirmed_at: full.last_confirmed_at.clone(),
                verification_status: full.verification_status.clone(),
                provenance: full.provenance.clone(),
                intent: MemoryWriteIntent::MetadataOnly,
            },
            Some(&full),
        )?;
        let bucket = batch.ops_by_scope.entry(node.scope_id.clone()).or_default();
        bucket.push(op);
        push_canonical_edge_add(g, store, &target_root, EdgeKind::LoadNext, &full.key, bucket);
    }
    Ok(demoted_inits)
}

fn is_effective_router(g: &MemoryGraph, promoted_set: &HashSet<String>, k: &str) -> bool {
    promoted_set.contains(k)
        || g.nodes_by_key
            .get(k)
            .is_some_and(|n| n.status == "active" && (n.is_init || n.layer == "abstract"))
}

fn find_nearest_effective_routers(
    g: &MemoryGraph,
    node: &GraphNodeSummary,
    promoted_set: &HashSet<String>,
) -> BTreeSet<String> {
    let mut visited = HashSet::new();
    let mut queue: VecDeque<String> = node.reverse_load_next.iter().cloned().collect();
    let mut target_routers = BTreeSet::new();
    while let Some(cur) = queue.pop_front() {
        if !visited.insert(cur.clone()) {
            continue;
        }
        if is_effective_router(g, promoted_set, &cur) {
            target_routers.insert(cur);
            continue;
        }
        for p in g
            .nodes_by_key
            .get(&cur)
            .into_iter()
            .flat_map(|anc| anc.reverse_load_next.iter())
        {
            queue.push_back(p.clone());
        }
    }
    target_routers
}

fn rehome_non_router_children(
    store: &Store,
    g: &MemoryGraph,
    scope_filter: &ScopeFilter,
    promoted_set: &HashSet<String>,
    now: &str,
    batch: &mut RebalanceBatch,
) -> Result<usize, ControlPlaneError> {
    let mut rehomed_edges = 0usize;
    for node in g.nodes_by_key.values() {
        if node.status != "active"
            || is_effective_router(g, promoted_set, &node.key)
            || !scope_filter.matches(&node.scope_id)
            || node.load_next.is_empty()
        {
            continue;
        }
        let mut target_routers = find_nearest_effective_routers(g, node, promoted_set);
        let mut root_checks = Vec::new();
        {
            let bucket = batch.ops_by_scope.entry(node.scope_id.clone()).or_default();
            if target_routers.is_empty() {
                let rk = ensure_scope_root_ops(
                    store,
                    g,
                    &mut batch.batch_roots,
                    &node.scope_id,
                    now,
                    bucket,
                    &mut root_checks,
                )?;
                push_canonical_edge_add(g, store, &rk, EdgeKind::LoadNext, &node.key, bucket);
                target_routers.insert(rk);
            }
            for child in &node.load_next {
                bucket.push(OpPayload::EdgeRemove {
                    src_id: node.key.clone(),
                    kind: EdgeKind::LoadNext,
                    dst_id: child.clone(),
                });
                bucket.push(OpPayload::EdgeRemove {
                    src_id: node.id.clone(),
                    kind: EdgeKind::LoadNext,
                    dst_id: child.clone(),
                });
                for r in &target_routers {
                    push_canonical_edge_add(g, store, r, EdgeKind::LoadNext, child, bucket);
                }
                push_canonical_edge_add(g, store, &node.key, EdgeKind::Related, child, bucket);
                rehomed_edges += 1;
            }
        }
        for chk in root_checks {
            if let RevisionTarget::Memory(ref k) = chk.target {
                batch.record_memory_check(k, chk.expected_revision);
            }
        }
    }
    Ok(rehomed_edges)
}

struct FlattenPlan {
    promoted_routers: Vec<String>,
    demoted_inits: Vec<String>,
    rehomed_edges: usize,
    batch: RebalanceBatch,
}

fn plan_flatten_batch(
    store: &Store,
    scope_filter: &ScopeFilter,
    now: &str,
) -> Result<FlattenPlan, ControlPlaneError> {
    let g = store.graph();
    let mut batch = RebalanceBatch::default();
    let (promoted_routers, promoted_set) =
        promote_high_fanout_hubs(store, &g, scope_filter, now, &mut batch)?;
    let demoted_inits =
        demote_leaf_init_nodes(store, &g, scope_filter, &promoted_set, now, &mut batch)?;
    let rehomed_edges =
        rehome_non_router_children(store, &g, scope_filter, &promoted_set, now, &mut batch)?;
    Ok(FlattenPlan {
        promoted_routers,
        demoted_inits,
        rehomed_edges,
        batch,
    })
}

pub fn rebalance_memories_with_cap(
    store: &Store,
    facts: &RequestFacts,
    cap: &CallerScopeCap,
    req: RebalanceMemoriesInput,
) -> Result<RebalanceMemoriesOutcome, ControlPlaneError> {
    let active_scope = cap.active_scope().to_string();
    let eff_cap = cap.monotonic_mutation_read_cap(store, true)?;
    let scope_filter = eff_cap.filter().clone();
    let now = now_utc_rfc3339();
    if !req.groups.is_empty() {
        return apply_rebalance_plan(
            store,
            facts.actor.clone(),
            active_scope,
            &eff_cap,
            &now,
            req.dry_run,
            req.groups,
        );
    }

    let mut plan_err: Option<ControlPlaneError> = None;
    let run = commit_with_implicit_cas(None, |_| {
        let plan = match plan_flatten_batch(store, &scope_filter, &now) {
            Ok(p) => p,
            Err(err) => {
                plan_err = Some(err);
                return Ok((Vec::new(), Vec::new(), 0usize, 0usize));
            }
        };
        let total_ops = if req.dry_run {
            plan.batch.total_ops()
        } else {
            commit_rebalance_batch(store, facts.actor.clone(), plan.batch)?
        };
        Ok((
            plan.promoted_routers,
            plan.demoted_inits,
            plan.rehomed_edges,
            total_ops,
        ))
    });
    if let Some(err) = plan_err {
        return Err(err);
    }
    let (promoted_routers, demoted_inits, rehomed_edges, ops_count) =
        run.map_err(|e| ControlPlaneError::from_commit_error(e, serde_json::Value::Null))?;
    Ok(RebalanceMemoriesOutcome::Flatten {
        active_scope,
        dry_run: req.dry_run,
        promoted_routers,
        demoted_inits,
        rehomed_edges,
        ops_count,
    })
}

pub fn rebalance_memories(
    store: &Store,
    facts: &RequestFacts,
    req: RebalanceMemoriesInput,
) -> Result<RebalanceMemoriesOutcome, ControlPlaneError> {
    let cap = CallerScopeCap::derive(store, facts, ScopePreset::CollectionRead, req.scope.as_deref())?;
    rebalance_memories_with_cap(store, facts, &cap, req)
}
