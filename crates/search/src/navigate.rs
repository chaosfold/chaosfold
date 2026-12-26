use crate::types::{GoverningRouterBrief, NavigateNode, NavigateRequest, NavigateResponse};
use crate::MAX_EXPANDED_CHILDREN_PER_ROUTER;
use anyhow::Result;
use chrono::Utc;
use kernel_core::models::{assess_freshness, new_ulid, now_utc_rfc3339};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_store::graph::{GraphNodeSummary, MemoryGraph};
use kernel_store::Store;
use serde_json::json;
use std::collections::{HashSet, VecDeque};

fn seed_navigate_queue(
    graph: &MemoryGraph,
    req: &NavigateRequest,
    scope_filter: &ScopeFilter,
    is_init_mode: bool,
) -> (VecDeque<(String, u8)>, HashSet<String>, Vec<String>) {
    let mut queue = VecDeque::new();
    let mut visited = HashSet::new();
    let mut missing = Vec::new();
    if is_init_mode {
        for k in graph.init_keys_for_scope(scope_filter) {
            visited.insert(k.clone());
            queue.push_back((k, 0));
        }
    } else {
        for raw in &req.start_ids {
            if let Some(resolved) = graph.resolve_key(raw) {
                if visited.insert(resolved.to_string()) {
                    queue.push_back((resolved.to_string(), 0));
                }
            } else {
                missing.push(raw.clone());
            }
        }
    }
    (queue, visited, missing)
}

struct NavigateBfsState {
    visited: HashSet<String>,
    queue: VecDeque<(String, u8)>,
    folded_cold_count: usize,
}

fn expand_navigate_children(
    graph: &MemoryGraph,
    summary: &GraphNodeSummary,
    depth: u8,
    req: &NavigateRequest,
    scope_filter: &ScopeFilter,
    is_init_mode: bool,
    bfs: &mut NavigateBfsState,
) {
    let mut parent_expanded = 0usize;
    for child in &summary.load_next {
        let Some(resolved) = graph.resolve_key(child) else {
            continue;
        };
        let child_summary = &graph.nodes_by_key[resolved];
        if (!req.include_inactive && child_summary.status != "active")
            || !scope_filter.matches(&child_summary.scope_id)
        {
            continue;
        }
        if !is_init_mode
            && !req.include_all_children
            && child_summary.layer != "abstract"
            && parent_expanded >= MAX_EXPANDED_CHILDREN_PER_ROUTER
        {
            bfs.folded_cold_count += usize::from(!bfs.visited.contains(resolved));
            continue;
        }
        if bfs.visited.insert(resolved.to_string()) {
            parent_expanded += 1;
            bfs.queue.push_back((resolved.to_string(), depth + 1));
        }
    }
}

fn build_navigate_hint(nodes: &[NavigateNode], is_init_mode: bool, folded_cold_count: usize) -> String {
    let cold_tail = nodes
        .iter()
        .filter(|n| n.depth > 0 && n.citation_days == 0 && n.activation_score < 0.1)
        .count();
    if nodes.is_empty() {
        "No matching graph nodes found. Call memory_navigate() with empty start_ids to view init_set, or try memory_locate() with exact file/symbol anchors.".to_string()
    } else if is_init_mode {
        "Inspect node descriptions above (ordered by activation), pick 1-2 relevant branches, and call memory_navigate(start_ids=[...], depth=1, trace_id=...) or memory_get(id_or_key=...) on directly matching nodes.".to_string()
    } else if folded_cold_count > 0 {
        format!(
            "Showing top {} active children ({} lower-activation child node(s) folded; pass `--all` to expand all or use `chaosfold locate`).",
            MAX_EXPANDED_CHILDREN_PER_ROUTER, folded_cold_count
        )
    } else if nodes.len() > 12 && cold_tail > 0 {
        format!(
            "Ordered by activation ({} cold low-activation child node(s) ranked at tail). Call memory_get(id_or_key=...) only on nodes confirmed relevant, or call memory_feedback(trace_id, outcome) afterward.",
            cold_tail
        )
    } else {
        "Call memory_get(id_or_key=...) only on nodes confirmed relevant, or keep expanding promising load_next children. Call memory_feedback(trace_id, outcome) afterward.".to_string()
    }
}

fn to_navigate_node(
    s: &GraphNodeSummary,
    depth: u8,
    now: chrono::DateTime<Utc>,
    governing_routers: Vec<GoverningRouterBrief>,
) -> NavigateNode {
    NavigateNode {
        id: s.id.clone(),
        scope_id: s.scope_id.clone(),
        key: s.key.clone(),
        title: s.title.clone(),
        layer: s.layer.clone(),
        status: s.status.clone(),
        is_init: s.is_init,
        depth,
        activation_score: s.activation_score,
        citation_days: s.citation_days,
        last_touched_at: s.last_touched_at.clone(),
        freshness: assess_freshness(&s.freshness_profile, &s.last_updated_at, now),
        description: s.description.clone(),
        pattern_key: s.pattern_key.clone(),
        governing_routers,
        superseded_by: s.superseded_by.clone(),
        load_next: s.load_next.clone(),
        reverse_load_next: s.reverse_load_next.clone(),
        related: s.related.clone(),
        linked_assets: s.linked_assets.clone(),
        linked_skills: s.linked_skills.clone(),
        aliases: s.aliases.clone(),
    }
}

fn record_navigate_trace(
    store: &Store,
    req: &NavigateRequest,
    trace_id: &str,
    is_init_mode: bool,
    max_depth: u8,
    returned_keys: Vec<String>,
) {
    if !is_init_mode || max_depth > 0 || req.question.is_some() || req.trace_id.is_some() {
        let _ = store.commit_ops(
            ActorRef {
                kind: "system".into(),
                client: "search".into(),
                session_id: req.session_id.clone(),
            },
            None,
            vec![OpPayload::RecallTraceUpsert {
                trace_id: trace_id.to_string(),
                session_id: req.session_id.clone(),
                question: req.question.clone().unwrap_or_default(),
                step: Some(json!({
                    "kind": "navigate",
                    "mode": if is_init_mode { "init_set" } else { "expand" },
                    "start_ids": req.start_ids,
                    "depth": max_depth,
                    "returned": returned_keys,
                })),
                outcome: None,
                notes: None,
                missing_target: None,
                timestamp: now_utc_rfc3339(),
            }],
        );
    }
}

pub(crate) fn run_navigate(store: &Store, req: NavigateRequest) -> Result<NavigateResponse> {
    let graph = store.graph();
    let now = Utc::now();
    let trace_id = req
        .trace_id
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("trc_{}", new_ulid()));

    let scope_filter = store.resolve_scope_filter(req.scope.clone().unwrap_or(ScopeFilter::All));
    let is_init_mode = req.start_ids.is_empty();
    let max_depth = req.depth.unwrap_or(if is_init_mode { 0 } else { 1 }).min(2);
    let (queue, visited, missing) =
        seed_navigate_queue(&graph, &req, &scope_filter, is_init_mode);
    let mut bfs = NavigateBfsState {
        visited,
        queue,
        folded_cold_count: 0,
    };

    let mut nodes = Vec::new();
    while let Some((key, depth)) = bfs.queue.pop_front() {
        let summary = &graph.nodes_by_key[&key];
        if (!req.include_inactive && summary.status != "active")
            || !scope_filter.matches(&summary.scope_id)
        {
            continue;
        }
        let gov = graph.governing_routers(&summary.key, &scope_filter);
        nodes.push(to_navigate_node(summary, depth, now, gov));
        if depth < max_depth {
            expand_navigate_children(
                &graph,
                summary,
                depth,
                &req,
                &scope_filter,
                is_init_mode,
                &mut bfs,
            );
        }
    }
    let folded_cold_count = bfs.folded_cold_count;

    let returned_keys: Vec<String> = nodes.iter().map(|n| n.key.clone()).collect();
    record_navigate_trace(store, &req, &trace_id, is_init_mode, max_depth, returned_keys);

    let next_hint = build_navigate_hint(&nodes, is_init_mode, folded_cold_count);
    Ok(NavigateResponse {
        trace_id,
        mode: if is_init_mode { "init_set".into() } else { "expand".into() },
        depth: max_depth,
        missing_start_ids: missing,
        nodes,
        folded_cold_count,
        next_hint,
    })
}
