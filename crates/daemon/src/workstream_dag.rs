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

pub fn derive_readiness(
    ws: &Workstream,
    by_id: &HashMap<&str, &Workstream>,
) -> (&'static str, Vec<String>, bool) {
    let waiting_on: Vec<String> = ws
        .depends_on
        .iter()
        .filter(|dep_id| {
            !by_id
                .get(dep_id.as_str())
                .is_some_and(|dep| is_closed_workstream_status(&dep.status))
        })
        .cloned()
        .collect();
    if is_closed_workstream_status(&ws.status) {
        return ("done", Vec::new(), false);
    }
    if ws.status == "planned" {
        let ready = waiting_on.is_empty() && ws.blockers.is_empty();
        return (if ready { "ready" } else { "waiting" }, waiting_on, false);
    }
    let incomplete = !waiting_on.is_empty();
    ("running", waiting_on, incomplete)
}

pub fn resolve_and_validate_dag_refs(
    store: &Store,
    ws_id: &str,
    parent_ref: Option<&str>,
    dep_refs: &[String],
) -> Result<(Option<String>, Vec<String>), String> {
    let all_ws = store
        .list_workstreams(None, &ScopeFilter::All)
        .unwrap_or_default();
    let by_id: HashMap<&str, &Workstream> = all_ws.iter().map(|w| (w.id.as_str(), w)).collect();
    let by_slug: HashMap<&str, &Workstream> =
        all_ws.iter().map(|w| (w.slug.as_str(), w)).collect();
    let lookup = |raw: &str| -> Option<&Workstream> {
        let k = raw.trim();
        by_id.get(k).or_else(|| by_slug.get(k)).copied()
    };

    let parent_ws_id = match parent_ref.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            let Some(parent) = lookup(raw) else {
                return Err(format!("parent workstream not found: {}", raw));
            };
            if parent.id == ws_id {
                return Err("workstream cannot be its own parent".into());
            }
            if parent.parent_workstream_id.is_some() {
                return Err(format!(
                    "max workstream nesting depth is 1: '{}' is already a child workstream",
                    parent.slug
                ));
            }
            if all_ws
                .iter()
                .any(|w| w.parent_workstream_id.as_deref() == Some(ws_id))
            {
                return Err(
                    "cannot attach a parent to a workstream that already has child workstreams (max depth 1)"
                        .into(),
                );
            }
            Some(parent.id.clone())
        }
        None => None,
    };

    let mut resolved_deps: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for raw in dep_refs {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(dep) = lookup(trimmed) else {
            return Err(format!("dependency workstream not found: {}", trimmed));
        };
        if dep.id == ws_id {
            return Err("workstream cannot depend on itself".into());
        }
        if seen.insert(dep.id.clone()) {
            resolved_deps.push(dep.id.clone());
        }
    }

    let mut deps_map: HashMap<&str, Vec<&str>> = all_ws
        .iter()
        .map(|w| {
            (
                w.id.as_str(),
                w.depends_on.iter().map(String::as_str).collect::<Vec<_>>(),
            )
        })
        .collect();
    deps_map.insert(ws_id, resolved_deps.iter().map(String::as_str).collect());

    let mut stack: Vec<&str> = resolved_deps.iter().map(String::as_str).collect();
    let mut visited: HashSet<&str> = HashSet::new();
    while let Some(cur) = stack.pop() {
        if cur == ws_id {
            return Err("circular workstream dependency detected in depends_on".into());
        }
        if visited.insert(cur) {
            for &next in deps_map.get(cur).into_iter().flatten() {
                stack.push(next);
            }
        }
    }

    Ok((parent_ws_id, resolved_deps))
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
    let mut wave_by_id: HashMap<&str, usize> =
        children.iter().map(|c| (c.id.as_str(), 0)).collect();
    for _ in 0..children.len() {
        let mut changed = false;
        for c in &children {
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
        let (readiness, waiting_on, upstream_incomplete) = derive_readiness(c, &by_id);
        match readiness {
            "done" => done_cnt += 1,
            "running" => running_cnt += 1,
            "ready" => {
                ready_cnt += 1;
                ready_to_launch.push(c.slug.clone());
            }
            _ => waiting_cnt += 1,
        }
        let dep_slugs: Vec<String> = c
            .depends_on
            .iter()
            .filter_map(|id| by_id.get(id.as_str()).map(|w| w.slug.clone()))
            .collect();
        let waiting_slugs: Vec<String> = waiting_on
            .iter()
            .filter_map(|id| by_id.get(id.as_str()).map(|w| w.slug.clone()))
            .collect();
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
        let sum = summary_by_id.get(c.id.as_str());
        nodes.push(json!({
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
        }));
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

pub fn build_roadmap_context(store: &Store, ws: &Workstream) -> WorkstreamRoadmapContext {
    let all_ws = store
        .list_workstreams(None, &ScopeFilter::All)
        .unwrap_or_default();
    let all_summaries = store
        .list_workstream_summaries(None, &ScopeFilter::All)
        .unwrap_or_default();
    let by_id: HashMap<&str, &Workstream> = all_ws.iter().map(|w| (w.id.as_str(), w)).collect();

    let parent_ref = ws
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

    let upstream_dependencies: Vec<Value> = ws
        .depends_on
        .iter()
        .filter_map(|dep_id| by_id.get(dep_id.as_str()).copied())
        .map(|dep| {
            let (readiness, _, _) = derive_readiness(dep, &by_id);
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
        .collect();

    let mut downstream_dependents: Vec<Value> = all_ws
        .iter()
        .filter(|other| other.depends_on.iter().any(|d| d == &ws.id))
        .map(|other| {
            let (readiness, waiting_on, _) = derive_readiness(other, &by_id);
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
    downstream_dependents.sort_by(|a, b| {
        a.get("slug")
            .and_then(Value::as_str)
            .cmp(&b.get("slug").and_then(Value::as_str))
    });

    let sub_workstreams_dag = build_master_dag_from_loaded(ws, &all_ws, &all_summaries);

    WorkstreamRoadmapContext {
        parent_workstream,
        inherited_cautions,
        upstream_dependencies,
        downstream_dependents,
        sub_workstreams_dag,
    }
}

pub fn find_newly_unblocked_dependents(store: &Store, completed_ws_id: &str) -> Vec<String> {
    let all_ws = store
        .list_workstreams(None, &ScopeFilter::All)
        .unwrap_or_default();
    let by_id: HashMap<&str, &Workstream> = all_ws.iter().map(|w| (w.id.as_str(), w)).collect();
    let mut out: Vec<String> = all_ws
        .iter()
        .filter(|w| w.status == "planned" && w.depends_on.iter().any(|d| d == completed_ws_id))
        .filter(|w| derive_readiness(w, &by_id).0 == "ready")
        .map(|w| w.slug.clone())
        .collect();
    out.sort();
    out
}

pub fn check_parent_all_children_done(store: &Store, parent_ws_id: &str) -> bool {
    let all_ws = store
        .list_workstreams(None, &ScopeFilter::All)
        .unwrap_or_default();
    let children: Vec<&Workstream> = all_ws
        .iter()
        .filter(|w| w.parent_workstream_id.as_deref() == Some(parent_ws_id))
        .collect();
    !children.is_empty()
        && children
            .iter()
            .all(|c| is_closed_workstream_status(&c.status))
}

pub fn count_unfinished_children(store: &Store, master_ws_id: &str) -> (usize, usize) {
    let all_ws = store
        .list_workstreams(None, &ScopeFilter::All)
        .unwrap_or_default();
    let mut active_cnt = 0usize;
    let mut planned_cnt = 0usize;
    for w in &all_ws {
        if w.parent_workstream_id.as_deref() == Some(master_ws_id)
            && !is_closed_workstream_status(&w.status)
        {
            if w.status == "planned" {
                planned_cnt += 1;
            } else {
                active_cnt += 1;
            }
        }
    }
    (active_cnt, planned_cnt)
}

pub fn list_ready_planned_children_for_masters(
    store: &Store,
    master_ids: &[&str],
) -> HashMap<String, Vec<String>> {
    let master_set: HashSet<&str> = master_ids.iter().copied().collect();
    let all_ws = store
        .list_workstreams(None, &ScopeFilter::All)
        .unwrap_or_default();
    let by_id: HashMap<&str, &Workstream> = all_ws.iter().map(|w| (w.id.as_str(), w)).collect();
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    for w in &all_ws {
        let Some(pid) = w.parent_workstream_id.as_deref() else {
            continue;
        };
        if w.status == "planned"
            && master_set.contains(pid)
            && derive_readiness(w, &by_id).0 == "ready"
        {
            out.entry(pid.to_string()).or_default().push(w.slug.clone());
        }
    }
    for list in out.values_mut() {
        list.sort();
    }
    out
}

pub fn format_session_start_dag_lines(store: &Store, ws: &Workstream) -> Vec<String> {
    let ctx = build_roadmap_context(store, ws);
    let mut lines = Vec::new();
    if let Some(dag) = &ctx.sub_workstreams_dag {
        let counts = &dag["counts"];
        let total = counts["total"].as_u64().unwrap_or(0);
        let done = counts["done"].as_u64().unwrap_or(0);
        let running = counts["running"].as_u64().unwrap_or(0);
        let waiting = counts["waiting"].as_u64().unwrap_or(0);
        let ready: Vec<String> = dag["ready_to_launch"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(|s| format!("`{}`", s)))
            .take(4)
            .collect();
        if ready.is_empty() {
            lines.push(format!(
                "- Sub-workstream DAG ({}/{} done, {} running, {} waiting — inspect via `chaosfold ws dag`)",
                done, total, running, waiting
            ));
        } else {
            lines.push(format!(
                "- Sub-workstream DAG ({}/{} done, {} running, {} waiting; ready to launch: {} — claim via `chaosfold ws update <sub_slug> --status active` or inspect via `chaosfold ws dag`)",
                done,
                total,
                running,
                waiting,
                ready.join(", ")
            ));
        }
    }
    if let Some(parent) = &ctx.parent_workstream {
        let p_slug = parent["slug"].as_str().unwrap_or("");
        let mut parts = vec![format!("parent=`{}`", p_slug)];
        if !ctx.upstream_dependencies.is_empty() {
            let deps: Vec<String> = ctx
                .upstream_dependencies
                .iter()
                .map(|d| {
                    format!(
                        "`{}` ({})",
                        d["slug"].as_str().unwrap_or(""),
                        d["readiness"].as_str().unwrap_or("")
                    )
                })
                .collect();
            parts.push(format!("depends_on={}", deps.join(", ")));
        }
        if !ctx.downstream_dependents.is_empty() {
            let unblocks: Vec<String> = ctx
                .downstream_dependents
                .iter()
                .map(|d| format!("`{}`", d["slug"].as_str().unwrap_or("")))
                .collect();
            parts.push(format!("unblocks={}", unblocks.join(", ")));
        }
        lines.push(format!(
            "- Workstream roadmap: {} (inspect full DAG via `chaosfold ws dag {}`)",
            parts.join(" | "),
            p_slug
        ));
    }
    lines
}
