//! Roadmap & Master/Child DAG projection over normalized workstreams.

use super::readiness::{derive_readiness, load_normalized_workstreams};
use kernel_core::models::{is_closed_workstream_status, Workstream};
use kernel_core::scope::ScopeFilter;
use kernel_store::store::WorkstreamSummary;
use kernel_store::Store;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

pub struct WorkstreamRoadmapContext {
    pub parent_workstream: Option<Value>,
    pub inherited_cautions: Vec<String>,
    pub upstream_dependencies: Vec<Value>,
    pub downstream_dependents: Vec<Value>,
    pub sub_workstreams_dag: Option<Value>,
}

fn compute_child_waves<'a>(
    children: &[&'a Workstream],
    child_ids: &HashSet<&str>,
) -> HashMap<&'a str, usize> {
    let mut wave_by_id: HashMap<&str, usize> =
        children.iter().map(|c| (c.id.as_str(), 0)).collect();
    for _ in 0..children.len() {
        let mut changed = false;
        for c in children {
            let next_wave = c
                .depends_on
                .iter()
                .filter(|dep| child_ids.contains(dep.as_str()))
                .filter_map(|dep| wave_by_id.get(dep.as_str()).copied())
                .map(|w| w + 1)
                .max()
                .unwrap_or(0);
            if next_wave > wave_by_id[c.id.as_str()] {
                wave_by_id.insert(c.id.as_str(), next_wave);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    wave_by_id
}

fn build_child_dag_node(
    c: &Workstream,
    wave: usize,
    readiness_info: (&'static str, Vec<String>, bool),
    by_id: &HashMap<&str, &Workstream>,
    sum: Option<&WorkstreamSummary>,
) -> Value {
    let (readiness, waiting_on, upstream_incomplete) = readiness_info;
    let dep_slugs: Vec<String> = c
        .depends_on
        .iter()
        .filter_map(|id| by_id.get(id.as_str()).map(|w| w.slug.clone()))
        .collect();
    let waiting_slugs: Vec<String> = waiting_on
        .iter()
        .filter_map(|id| by_id.get(id.as_str()).map(|w| w.slug.clone()))
        .collect();
    json!({
        "id": c.id,
        "slug": c.slug,
        "title": c.title,
        "status": c.status,
        "readiness": readiness,
        "wave": wave,
        "goal": c.goal,
        "parent_todo_id": c.parent_todo_id,
        "depends_on": c.depends_on,
        "depends_on_slugs": dep_slugs,
        "waiting_on": waiting_on,
        "waiting_on_slugs": waiting_slugs,
        "upstream_incomplete": upstream_incomplete,
        "blockers": c.blockers,
        "open_todos_count": sum.map(|s| s.open_todos_count).unwrap_or(0),
        "done_todos_count": sum.map(|s| s.done_todos_count).unwrap_or(0),
        "blocked_todos_count": sum.map(|s| s.blocked_todos_count).unwrap_or(0),
        "latest_milestone": sum.map(|s| s.latest_milestone.as_str()).unwrap_or(""),
        "updated_at": sum.map(|s| s.updated_at.as_str()).unwrap_or(c.updated_at.as_str()),
        "revision": c.revision,
    })
}

fn push_child_edges(
    c: &Workstream,
    child_ids: &HashSet<&str>,
    by_id: &HashMap<&str, &Workstream>,
    edges: &mut Vec<Value>,
) {
    for dep_ws in c
        .depends_on
        .iter()
        .filter(|id| child_ids.contains(id.as_str()))
        .filter_map(|id| by_id.get(id.as_str()).copied())
    {
        edges.push(json!({
            "from_id": dep_ws.id,
            "from_slug": dep_ws.slug,
            "to_id": c.id,
            "to_slug": c.slug,
            "satisfied": is_closed_workstream_status(&dep_ws.status),
        }));
    }
}

fn build_master_dag_from_loaded(
    master: &Workstream,
    all_ws: &[Workstream],
    all_summaries: &[WorkstreamSummary],
) -> Option<Value> {
    let by_id: HashMap<&str, &Workstream> = all_ws.iter().map(|w| (w.id.as_str(), w)).collect();
    let summary_by_id: HashMap<&str, &WorkstreamSummary> = all_summaries
        .iter()
        .map(|s| (s.id.as_str(), s))
        .collect();

    let mut children: Vec<&Workstream> = all_ws
        .iter()
        .filter(|w| w.parent_workstream_id.as_deref() == Some(master.id.as_str()))
        .collect();
    if children.is_empty() {
        return None;
    }
    children.sort_by(|a, b| (&a.created_at, &a.slug).cmp(&(&b.created_at, &b.slug)));

    let child_ids: HashSet<&str> = children.iter().map(|c| c.id.as_str()).collect();
    let wave_by_id = compute_child_waves(&children, &child_ids);
    let max_wave = wave_by_id.values().copied().max().unwrap_or(0);
    let mut waves: Vec<Vec<String>> = vec![Vec::new(); max_wave + 1];
    let mut nodes: Vec<Value> = Vec::with_capacity(children.len());
    let mut edges: Vec<Value> = Vec::new();
    let mut ready_to_launch: Vec<String> = Vec::new();
    let (mut done_cnt, mut running_cnt, mut ready_cnt, mut waiting_cnt) =
        (0usize, 0usize, 0usize, 0usize);

    for c in &children {
        let wave = wave_by_id[c.id.as_str()];
        waves[wave].push(c.slug.clone());
        let readiness_info = derive_readiness(c, &by_id);
        match readiness_info.0 {
            "done" => done_cnt += 1,
            "running" => running_cnt += 1,
            "ready" => {
                ready_cnt += 1;
                ready_to_launch.push(c.slug.clone());
            }
            _ => waiting_cnt += 1,
        }
        push_child_edges(c, &child_ids, &by_id, &mut edges);
        let sum = summary_by_id.get(c.id.as_str()).copied();
        nodes.push(build_child_dag_node(c, wave, readiness_info, &by_id, sum));
    }

    Some(json!({
        "master_id": master.id,
        "master_slug": master.slug,
        "master_title": master.title,
        "waves": waves,
        "nodes": nodes,
        "edges": edges,
        "ready_to_launch": ready_to_launch,
        "counts": {
            "total": children.len(),
            "done": done_cnt,
            "running": running_cnt,
            "ready": ready_cnt,
            "waiting": waiting_cnt,
        }
    }))
}

fn build_upstream_dependencies(
    ws: &Workstream,
    by_id: &HashMap<&str, &Workstream>,
) -> Vec<Value> {
    ws.depends_on
        .iter()
        .filter_map(|dep_id| by_id.get(dep_id.as_str()).copied())
        .map(|dep| {
            let (readiness, _, _) = derive_readiness(dep, by_id);
            let preview: String = dep.current_state.chars().take(240).collect();
            json!({
                "id": dep.id,
                "slug": dep.slug,
                "title": dep.title,
                "status": dep.status,
                "readiness": readiness,
                "decisions": dep.decisions.iter().take(5).cloned().collect::<Vec<_>>(),
                "current_state_preview": preview,
                "updated_at": dep.updated_at,
            })
        })
        .collect()
}

fn build_downstream_dependents(
    ws: &Workstream,
    all_ws: &[Workstream],
    by_id: &HashMap<&str, &Workstream>,
) -> Vec<Value> {
    let mut downstream: Vec<Value> = all_ws
        .iter()
        .filter(|other| other.depends_on.iter().any(|d| d == &ws.id))
        .map(|other| {
            let (readiness, waiting_on, _) = derive_readiness(other, by_id);
            let waiting_slugs: Vec<String> = waiting_on
                .iter()
                .filter_map(|id| by_id.get(id.as_str()).map(|w| w.slug.clone()))
                .collect();
            json!({
                "id": other.id,
                "slug": other.slug,
                "title": other.title,
                "status": other.status,
                "readiness": readiness,
                "waiting_on_slugs": waiting_slugs,
                "updated_at": other.updated_at,
            })
        })
        .collect();
    downstream.sort_by(|a, b| {
        a.get("slug")
            .and_then(Value::as_str)
            .cmp(&b.get("slug").and_then(Value::as_str))
    });
    downstream
}

pub fn build_roadmap_context(store: &Store, ws: &Workstream) -> WorkstreamRoadmapContext {
    build_roadmap_context_scoped(store, ws, &ScopeFilter::All)
}

pub fn build_roadmap_context_scoped(
    store: &Store,
    ws: &Workstream,
    scope_filter: &ScopeFilter,
) -> WorkstreamRoadmapContext {
    let mut all_ws = load_normalized_workstreams(store);
    if !matches!(scope_filter, ScopeFilter::All) {
        all_ws.retain(|other| {
            other.id == ws.id
                || scope_filter.matches(&store.resolve_canonical_scope(&other.scope_id))
        });
    }
    let all_summaries = store
        .list_workstream_summaries(None, scope_filter)
        .unwrap_or_default();
    let by_id: HashMap<&str, &Workstream> = all_ws.iter().map(|w| (w.id.as_str(), w)).collect();
    let effective_ws = by_id.get(ws.id.as_str()).copied().unwrap_or(ws);

    let parent_ref = effective_ws
        .parent_workstream_id
        .as_deref()
        .and_then(|pid| by_id.get(pid).copied());
    let parent_workstream = parent_ref.map(|p| {
        json!({
            "id": p.id,
            "slug": p.slug,
            "title": p.title,
            "status": p.status,
            "goal": p.goal,
            "updated_at": p.updated_at,
        })
    });
    let inherited_cautions = parent_ref.map(|p| p.cautions.clone()).unwrap_or_default();
    let upstream_dependencies = build_upstream_dependencies(effective_ws, &by_id);
    let downstream_dependents = build_downstream_dependents(effective_ws, &all_ws, &by_id);
    let sub_workstreams_dag = build_master_dag_from_loaded(effective_ws, &all_ws, &all_summaries);

    WorkstreamRoadmapContext {
        parent_workstream,
        inherited_cautions,
        upstream_dependencies,
        downstream_dependents,
        sub_workstreams_dag,
    }
}
