use kernel_core::models::Workstream;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone)]
pub struct WorkstreamDagNode {
    pub id: String,
    pub parent_workstream_id: Option<String>,
    pub depends_on: Vec<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EffectiveWorkstreamDag {
    pub parent_by_id: BTreeMap<String, String>,
    pub depends_on_by_id: BTreeMap<String, Vec<String>>,
}

fn has_directed_path(
    adj: &BTreeMap<String, BTreeSet<String>>,
    start: &str,
    target: &str,
) -> bool {
    let mut stack = vec![start];
    let mut visited = BTreeSet::new();
    while let Some(cur) = stack.pop() {
        if cur == target {
            return true;
        }
        if visited.insert(cur) {
            if let Some(nexts) = adj.get(cur) {
                for next in nexts {
                    stack.push(next.as_str());
                }
            }
        }
    }
    false
}

/// Resolve a raw workstream ID transitively through `workstream_id_aliases` with cycle protection.
pub fn resolve_workstream_alias<'a>(
    aliases: &'a BTreeMap<String, String>,
    raw_id: &'a str,
) -> &'a str {
    let mut cur = raw_id;
    let max_hops = aliases.len().min(64);
    for _ in 0..max_hops {
        let Some(next) = aliases.get(cur) else {
            break;
        };
        if next == cur {
            break;
        }
        cur = next.as_str();
    }
    cur
}

/// Canonicalize derived `parent_workstream_id` and `depends_on` fields on a projected `Workstream`
/// through `workstream_id_aliases` without mutating raw persisted `provenance_json`.
pub fn canonicalize_workstream_dag_refs(
    ws: &mut Workstream,
    aliases: &BTreeMap<String, String>,
) {
    if aliases.is_empty() {
        return;
    }
    ws.parent_workstream_id = ws
        .parent_workstream_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|pid| resolve_workstream_alias(aliases, pid).to_string())
        .filter(|pid| pid != &ws.id);
    let mut seen = BTreeSet::new();
    let mut canon_deps = Vec::with_capacity(ws.depends_on.len());
    for dep in &ws.depends_on {
        let trimmed = dep.trim();
        if trimmed.is_empty() {
            continue;
        }
        let resolved = resolve_workstream_alias(aliases, trimmed);
        if resolved != ws.id && seen.insert(resolved.to_string()) {
            canon_deps.push(resolved.to_string());
        }
    }
    ws.depends_on = canon_deps;
}

/// Single semantic authority for deterministic, replica-order-independent acyclic projection
/// of replicated Workstream `parent_workstream_id` (max depth 1) and `depends_on` edges (`P2-06`),
/// resolving raw provenance IDs through `workstream_id_aliases` before deduplication and cycle
/// elimination (`P1-02`).
pub fn project_acyclic_workstream_dag_with_aliases(
    nodes: &[WorkstreamDagNode],
    aliases: &BTreeMap<String, String>,
) -> EffectiveWorkstreamDag {
    let node_ids: BTreeSet<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
    let mut ordered_nodes: Vec<&WorkstreamDagNode> = nodes.iter().collect();
    ordered_nodes.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then_with(|| a.id.cmp(&b.id)));

    // 1. Deterministic max-depth-1 parent projection (no cycles, no parent-of-parent).
    let mut parent_by_id: BTreeMap<String, String> = BTreeMap::new();
    let mut masters: BTreeSet<String> = BTreeSet::new();
    for n in &ordered_nodes {
        let Some(raw_pid) = n.parent_workstream_id.as_deref().filter(|s| !s.is_empty()) else {
            continue;
        };
        let pid = resolve_workstream_alias(aliases, raw_pid);
        if pid == n.id || !node_ids.contains(pid) {
            continue;
        }
        if parent_by_id.contains_key(pid) || masters.contains(&n.id) {
            continue;
        }
        parent_by_id.insert(n.id.clone(), pid.to_string());
        masters.insert(pid.to_string());
    }

    // 2. Deterministic acyclic `depends_on` projection.
    let mut candidate_edges: Vec<(&str, &str, &str)> = Vec::new();
    for n in nodes {
        for raw_dep in &n.depends_on {
            if raw_dep.is_empty() {
                continue;
            }
            let dep = resolve_workstream_alias(aliases, raw_dep);
            if dep.is_empty() || dep == n.id {
                continue;
            }
            candidate_edges.push((n.updated_at.as_str(), n.id.as_str(), dep));
        }
    }
    candidate_edges.sort_by(|a, b| b.0.cmp(a.0).then_with(|| a.1.cmp(b.1)).then_with(|| a.2.cmp(b.2)));
    candidate_edges.dedup_by(|a, b| a.1 == b.1 && a.2 == b.2);

    let mut adj: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for &(_, u, dep) in &candidate_edges {
        if node_ids.contains(dep) && has_directed_path(&adj, dep, u) {
            continue;
        }
        adj.entry(u.to_string()).or_default().insert(dep.to_string());
    }
    let depends_on_by_id = adj
        .into_iter()
        .map(|(k, v)| (k, v.into_iter().collect()))
        .collect();

    EffectiveWorkstreamDag {
        parent_by_id,
        depends_on_by_id,
    }
}

/// Deterministic acyclic DAG projection when no alias remapping is present.
pub fn project_acyclic_workstream_dag(nodes: &[WorkstreamDagNode]) -> EffectiveWorkstreamDag {
    project_acyclic_workstream_dag_with_aliases(nodes, &BTreeMap::new())
}

/// Apply the deterministic alias-resolved acyclic DAG projection onto a loaded slice of `Workstream`s.
pub fn normalize_workstreams_dag_projection_with_aliases(
    workstreams: &mut [Workstream],
    aliases: &BTreeMap<String, String>,
) {
    let nodes: Vec<WorkstreamDagNode> = workstreams
        .iter()
        .map(|w| WorkstreamDagNode {
            id: w.id.clone(),
            parent_workstream_id: w.parent_workstream_id.clone(),
            depends_on: w.depends_on.clone(),
            updated_at: w.updated_at.clone(),
        })
        .collect();
    let eff = project_acyclic_workstream_dag_with_aliases(&nodes, aliases);
    for w in workstreams.iter_mut() {
        w.parent_workstream_id = eff.parent_by_id.get(&w.id).cloned();
        w.depends_on = eff.depends_on_by_id.get(&w.id).cloned().unwrap_or_default();
    }
}

/// Apply the deterministic acyclic DAG projection onto a loaded slice of `Workstream`s.
pub fn normalize_workstreams_dag_projection(workstreams: &mut [Workstream]) {
    normalize_workstreams_dag_projection_with_aliases(workstreams, &BTreeMap::new());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_reverse_dep_cycle_and_nested_parent_converge_deterministically() {
        let a = WorkstreamDagNode {
            id: "ws_a".into(),
            parent_workstream_id: Some("ws_b".into()),
            depends_on: vec!["ws_b".into()],
            updated_at: "2026-02-12T10:05:00Z".into(),
        };
        let b = WorkstreamDagNode {
            id: "ws_b".into(),
            parent_workstream_id: Some("ws_c".into()),
            depends_on: vec!["ws_a".into()],
            updated_at: "2026-02-12T10:02:00Z".into(),
        };
        let c = WorkstreamDagNode {
            id: "ws_c".into(),
            parent_workstream_id: None,
            depends_on: vec!["ws_c".into()],
            updated_at: "2026-02-12T10:00:00Z".into(),
        };
        let d1 = project_acyclic_workstream_dag(&[a.clone(), b.clone(), c.clone()]);
        let d2 = project_acyclic_workstream_dag(&[c, b, a]);
        assert_eq!(d1, d2, "DAG projection must be independent of input slice ordering");
        // Newer edge ws_a -> ws_b survives; back-edge ws_b -> ws_a is broken!
        assert_eq!(d1.depends_on_by_id.get("ws_a"), Some(&vec!["ws_b".to_string()]));
        assert_eq!(d1.depends_on_by_id.get("ws_b"), None);
        assert_eq!(d1.depends_on_by_id.get("ws_c"), None);
        // Newer parent link ws_a -> ws_b survives; ws_b -> ws_c dropped to enforce depth <= 1!
        assert_eq!(d1.parent_by_id.get("ws_a"), Some(&"ws_b".to_string()));
        assert_eq!(d1.parent_by_id.get("ws_b"), None);
    }

    #[test]
    fn alias_resolution_handles_chains_self_loops_and_canonicalizes_workstream_refs() {
        let mut aliases = BTreeMap::new();
        aliases.insert("ws_c".into(), "ws_b".into());
        aliases.insert("ws_b".into(), "ws_a".into());
        aliases.insert("ws_loop".into(), "ws_loop".into());
        assert_eq!(resolve_workstream_alias(&aliases, "ws_c"), "ws_a");
        assert_eq!(resolve_workstream_alias(&aliases, "ws_loop"), "ws_loop");

        let mut ws = Workstream {
            id: "ws_child".into(),
            scope_id: "personal".into(),
            slug: "child".into(),
            title: "Child".into(),
            status: "planned".into(),
            goal: String::new(),
            current_state: String::new(),
            cautions: Vec::new(),
            decisions: Vec::new(),
            blockers: Vec::new(),
            open_questions: Vec::new(),
            next_steps: Vec::new(),
            touched_files: Vec::new(),
            provenance: serde_json::json!({}),
            repo_refs: Vec::new(),
            canvas_layout: serde_json::json!({}),
            pinned: false,
            revision: String::new(),
            created_at: "2026-02-12T10:00:00Z".into(),
            updated_at: "2026-02-12T10:00:00Z".into(),
            parent_workstream_id: Some(" ws_c ".into()),
            parent_todo_id: None,
            depends_on: vec![" ".into(), "ws_c".into(), "ws_b".into(), "ws_child".into()],
            linked_asset_uris: Vec::new(),
        };
        canonicalize_workstream_dag_refs(&mut ws, &aliases);
        assert_eq!(ws.parent_workstream_id.as_deref(), Some("ws_a"));
        assert_eq!(ws.depends_on, vec!["ws_a".to_string()]);
    }
}
