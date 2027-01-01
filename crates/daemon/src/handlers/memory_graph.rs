use super::request_ctx::{err_resp, DaemonRequestContext};
use crate::state::{AppState, SpaceState};
use axum::extract::Query;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_core::scope::ScopeFilter;
use kernel_store::graph::{GraphNodeSummary, MemoryGraph};
use kernel_app::common::ScopePreset;
use serde_json::{json, Value};
use std::collections::HashMap;

fn collect_node_edges(
    g: &MemoryGraph,
    key: &str,
    node: &GraphNodeSummary,
    scope_filter: &ScopeFilter,
    edges: &mut Vec<Value>,
) {
    let groups = [
        (&node.load_next, "load_next"),
        (&node.related, "related"),
        (&node.supersedes, "supersedes"),
    ];
    for (targets, kind) in groups {
        for dst in targets {
            if g.nodes_by_key
                .get(dst)
                .map(|n| scope_filter.matches(&n.scope_id))
                .unwrap_or(false)
            {
                edges.push(json!({ "src": key, "dst": dst, "kind": kind }));
            }
        }
    }
}

fn build_graph_node_json(node: &GraphNodeSummary, domain: String, is_reachable: bool) -> Value {
    json!({
        "id": node.id,
        "scope_id": node.scope_id,
        "key": node.key,
        "title": node.title,
        "domain": domain,
        "layer": node.layer,
        "status": node.status,
        "is_init": node.is_init,
        "reachable_from_init": is_reachable,
        "freshness_profile": node.freshness_profile,
        "description": node.description,
        "pattern_key": node.pattern_key,
        "last_updated_at": node.last_updated_at,
        "load_next_count": node.load_next.len(),
        "related_count": node.related.len(),
        "degree": node.load_next.len() + node.reverse_load_next.len() + node.related.len() + node.supersedes.len(),
        "linked_assets_count": node.linked_assets.len(),
        "linked_skills_count": node.linked_skills.len(),
        "aliases": node.aliases,
        "superseded_by": node.superseded_by,
        "activation_score": node.activation_score,
        "citation_days": node.citation_days,
        "last_touched_at": node.last_touched_at,
    })
}

pub async fn graph_overview(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let cap = match req_ctx
        .resolve_scope_cap(
            &state,
            ScopePreset::CollectionRead,
            q.get("scope").map(|s| s.as_str()),
        )
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let scope_filter = cap.read_filter();
    let g = match state.store.try_graph() {
        Ok(g) => g,
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    let reachable = g.reachable_from_init(&scope_filter);
    let mut unreachable_keys = Vec::new();
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    let mut domain_counts: HashMap<String, usize> = HashMap::new();

    for (key, node) in &g.nodes_by_key {
        if !scope_filter.matches(&node.scope_id) {
            continue;
        }
        let is_reachable = reachable.contains(key);
        if node.status == "active" && !is_reachable {
            unreachable_keys.push(key.clone());
        }
        let domain = key.split('.').next().unwrap_or("other").to_string();
        *domain_counts.entry(domain.clone()).or_insert(0) += 1;
        collect_node_edges(&g, key, node, &scope_filter, &mut edges);
        nodes.push(build_graph_node_json(node, domain, is_reachable));
    }

    unreachable_keys.sort();
    Json(json!({
        "init_keys": g.init_keys_for_scope(&scope_filter),
        "domain_counts": domain_counts,
        "unreachable_count": unreachable_keys.len(),
        "unreachable_keys": unreachable_keys,
        "nodes": nodes,
        "edges": edges,
    }))
    .into_response()
}

pub async fn list_memory_orphans(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let cap = match req_ctx
        .resolve_scope_cap(
            &state,
            ScopePreset::CollectionRead,
            q.get("scope").map(|s| s.as_str()),
        )
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let scope_filter = cap.read_filter();
    let g = match state.store.try_graph() {
        Ok(g) => g,
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    let init_keys = g.init_keys_for_scope(&scope_filter);
    let orphan_keys = g.unreachable_active_keys(&scope_filter);
    let orphans: Vec<Value> = orphan_keys
        .iter()
        .filter_map(|k| g.nodes_by_key.get(k))
        .map(|node| {
            json!({
                "id": node.id,
                "key": node.key,
                "title": node.title,
                "scope_id": node.scope_id,
                "layer": node.layer,
                "freshness_profile": node.freshness_profile,
                "degree": node.load_next.len() + node.reverse_load_next.len() + node.related.len() + node.supersedes.len(),
                "last_updated_at": node.last_updated_at,
                "activation_score": node.activation_score,
                "citation_days": node.citation_days,
            })
        })
        .collect();
    Json(json!({
        "unreachable_count": orphans.len(),
        "init_keys": init_keys,
        "orphans": orphans,
    }))
    .into_response()
}

pub(super) fn collect_session_start_redlines(
    state: &AppState,
    scope_filter: &ScopeFilter,
) -> Vec<String> {
    let keys = state.store.graph().working_redline_keys(scope_filter);
    let mut bullets = Vec::new();
    for mem in keys
        .into_iter()
        .filter_map(|k| state.store.get_memory(&k).ok().flatten())
    {
        let mut card_lines: Vec<String> = mem
            .body
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.starts_with('#'))
            .map(|s| s.trim_start_matches(['-', '*', '•', ' ']).trim())
            .filter(|s| !s.is_empty())
            .map(|s| format!("  • {}", s.chars().take(140).collect::<String>()))
            .collect();
        if card_lines.is_empty() && !mem.description.trim().is_empty() {
            card_lines.push(format!(
                "  • {}",
                mem.description.trim().chars().take(140).collect::<String>()
            ));
        }
        let remaining = 8usize.saturating_sub(bullets.len());
        bullets.extend(card_lines.into_iter().take(remaining));
    }
    bullets
}

pub(super) fn format_recalled_memory_hint(state: &AppState, recalled: &[String]) -> String {
    if recalled.is_empty() {
        return String::new();
    }
    let g = state.store.graph();
    let mut parts = Vec::new();
    for k in recalled {
        match g.nodes_by_key.get(k) {
            Some(n) if !MemoryGraph::is_router_node(n) => {
                let parents = g.nearest_router_keys(k);
                if let Some(r) = parents.first() {
                    parts.push(format!(
                        "{} (leaf: update in place, or attach peer under `{}` with `--related {}`)",
                        k, r, k
                    ));
                } else {
                    parts.push(format!("{} (leaf: update in place)", k));
                }
            }
            _ => parts.push(format!(
                "{} (router: update directly or attach new child via `--parent`)",
                k
            )),
        }
    }
    format!(" Recalled conceptual memory: {}.", parts.join("; "))
}
