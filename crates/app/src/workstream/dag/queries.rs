//! Workstream DAG query and session-start formatting helpers.

use super::readiness::{derive_readiness, load_normalized_workstreams};
use super::roadmap::{build_roadmap_context, WorkstreamRoadmapContext};
use kernel_core::models::{is_closed_workstream_status, Workstream};
use kernel_store::Store;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

pub fn find_newly_unblocked_dependents(store: &Store, completed_ws_id: &str) -> Vec<String> {
    let all_ws = load_normalized_workstreams(store);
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
    let all_ws = load_normalized_workstreams(store);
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
    let all_ws = load_normalized_workstreams(store);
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
    let all_ws = load_normalized_workstreams(store);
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

fn format_sub_dag_line(dag: &Value) -> String {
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
        format!(
            "- Sub-workstream DAG ({}/{} done, {} running, {} waiting — inspect via `chaosfold ws dag`)",
            done, total, running, waiting
        )
    } else {
        format!(
            "- Sub-workstream DAG ({}/{} done, {} running, {} waiting; ready to launch: {} — claim via `chaosfold ws update <sub_slug> --status active` or inspect via `chaosfold ws dag`)",
            done,
            total,
            running,
            waiting,
            ready.join(", ")
        )
    }
}

fn format_parent_roadmap_line(parent: &Value, ctx: &WorkstreamRoadmapContext) -> String {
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
    format!(
        "- Workstream roadmap: {} (inspect full DAG via `chaosfold ws dag {}`)",
        parts.join(" | "),
        p_slug
    )
}

pub fn format_session_start_dag_lines(store: &Store, ws: &Workstream) -> Vec<String> {
    let ctx = build_roadmap_context(store, ws);
    let mut lines = Vec::new();
    if let Some(dag) = &ctx.sub_workstreams_dag {
        lines.push(format_sub_dag_line(dag));
    }
    if let Some(parent) = &ctx.parent_workstream {
        lines.push(format_parent_roadmap_line(parent, &ctx));
    }
    lines
}
