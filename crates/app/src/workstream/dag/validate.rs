//! Workstream parent nesting (max depth 1) and acyclic `depends_on` validation.

use kernel_core::models::Workstream;
use kernel_core::scope::ScopeFilter;
use kernel_store::Store;
use std::collections::{BTreeMap, HashMap, HashSet};

fn lookup_workstream<'a>(
    by_id: &HashMap<&str, &'a Workstream>,
    by_slug: &HashMap<&str, &'a Workstream>,
    aliases: &BTreeMap<String, String>,
    raw: &str,
) -> Option<&'a Workstream> {
    let k = raw.trim();
    let canonical = kernel_store::workstream_dag::resolve_workstream_alias(aliases, k);
    by_id
        .get(canonical)
        .or_else(|| by_id.get(k))
        .or_else(|| by_slug.get(k))
        .copied()
}

fn resolve_parent_ref(
    all_ws: &[Workstream],
    by_id: &HashMap<&str, &Workstream>,
    by_slug: &HashMap<&str, &Workstream>,
    aliases: &BTreeMap<String, String>,
    ws_id: &str,
    parent_ref: Option<&str>,
) -> Result<Option<String>, String> {
    let Some(raw) = parent_ref.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let Some(parent) = lookup_workstream(by_id, by_slug, aliases, raw) else {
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
    Ok(Some(parent.id.clone()))
}

fn resolve_dep_refs(
    by_id: &HashMap<&str, &Workstream>,
    by_slug: &HashMap<&str, &Workstream>,
    aliases: &BTreeMap<String, String>,
    ws_id: &str,
    dep_refs: &[String],
) -> Result<Vec<String>, String> {
    let mut resolved_deps: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for raw in dep_refs {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(dep) = lookup_workstream(by_id, by_slug, aliases, trimmed) else {
            return Err(format!("dependency workstream not found: {}", trimmed));
        };
        if dep.id == ws_id {
            return Err("workstream cannot depend on itself".into());
        }
        if seen.insert(dep.id.clone()) {
            resolved_deps.push(dep.id.clone());
        }
    }
    Ok(resolved_deps)
}

fn ensure_acyclic_dependencies(
    all_ws: &[Workstream],
    ws_id: &str,
    resolved_deps: &[String],
) -> Result<(), String> {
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
    Ok(())
}

pub fn resolve_and_validate_dag_refs(
    store: &Store,
    ws_id: &str,
    parent_ref: Option<&str>,
    dep_refs: &[String],
) -> Result<(Option<String>, Vec<String>), String> {
    let mut all_ws = store
        .list_workstreams(None, &ScopeFilter::All)
        .unwrap_or_default();
    let aliases = store.list_workstream_id_aliases().unwrap_or_default();
    kernel_store::workstream_dag::normalize_workstreams_dag_projection_with_aliases(
        &mut all_ws,
        &aliases,
    );
    let by_id: HashMap<&str, &Workstream> = all_ws.iter().map(|w| (w.id.as_str(), w)).collect();
    let by_slug: HashMap<&str, &Workstream> =
        all_ws.iter().map(|w| (w.slug.as_str(), w)).collect();

    let parent_ws_id = resolve_parent_ref(&all_ws, &by_id, &by_slug, &aliases, ws_id, parent_ref)?;
    let resolved_deps = resolve_dep_refs(&by_id, &by_slug, &aliases, ws_id, dep_refs)?;
    ensure_acyclic_dependencies(&all_ws, ws_id, &resolved_deps)?;
    Ok((parent_ws_id, resolved_deps))
}
