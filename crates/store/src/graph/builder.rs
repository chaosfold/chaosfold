use super::{GraphIndexes, GraphNodeSummary, MemoryGraph};
use kernel_core::models::EdgeKind;
use rusqlite::Connection;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

#[derive(Default)]
struct RawGraphBuilder {
    nodes_by_key: BTreeMap<String, GraphNodeSummary>,
    init_keys: Vec<String>,
    indexes: GraphIndexes,
}

pub(super) fn build_graph_from_db(conn: &Connection) -> rusqlite::Result<MemoryGraph> {
    let mut raw = RawGraphBuilder::default();
    load_graph_nodes(conn, &mut raw)?;
    load_graph_set_items(conn, &mut raw)?;
    let asset_status = load_asset_graph_status(conn)?;
    load_graph_edges(conn, &mut raw, &asset_status)?;
    apply_activations_and_sort(conn, &mut raw)?;
    Ok(MemoryGraph {
        nodes_by_key: raw
            .nodes_by_key
            .into_iter()
            .map(|(k, v)| (k, Arc::new(v)))
            .collect(),
        init_keys: raw.init_keys,
        indexes: Arc::new(raw.indexes),
    })
}

fn load_graph_nodes(conn: &Connection, raw: &mut RawGraphBuilder) -> rusqlite::Result<()> {
    let mut stmt = conn.prepare(
        "SELECT id, scope_id, key, name, title, layer, status, is_init, freshness_profile,
                description, pattern_key, last_updated_at, recurrence_count, revision,
                last_confirmed_at
         FROM memories
         WHERE deleted = 0
         ORDER BY key ASC",
    )?;
    for row in stmt.query_map([], map_graph_node_row)? {
        let node = row?;
        raw.indexes.id_to_key.insert(node.id.clone(), node.key.clone());
        if node.is_init && node.status == "active" {
            raw.init_keys.push(node.key.clone());
        }
        if !node.pattern_key.is_empty() {
            raw.indexes
                .by_pattern_key
                .entry(node.pattern_key.to_lowercase())
                .or_default()
                .push(node.key.clone());
        }
        raw.nodes_by_key.insert(node.key.clone(), node);
    }
    Ok(())
}

fn load_graph_set_items(conn: &Connection, raw: &mut RawGraphBuilder) -> rusqlite::Result<()> {
    let mut set_stmt = conn.prepare(
        "SELECT memory_id, field, value
         FROM memory_set_items
         WHERE deleted = 0
         ORDER BY value ASC",
    )?;
    for r in set_stmt.query_map([], map_string_triple_row)? {
        let (mem_id, field, val) = r?;
        let Some(key) = raw.indexes.id_to_key.get(&mem_id).cloned() else {
            continue;
        };
        let node = raw
            .nodes_by_key
            .get_mut(&key)
            .expect("id_to_key entry always exists in nodes_by_key");
        match field.as_str() {
            "related_files" => {
                raw.indexes
                    .by_related_file
                    .entry(val.to_lowercase())
                    .or_default()
                    .push(key);
                node.related_files.push(val);
            }
            "related_symbols" => {
                raw.indexes
                    .by_related_symbol
                    .entry(val.to_lowercase())
                    .or_default()
                    .push(key);
                node.related_symbols.push(val);
            }
            "aliases" => node.aliases.push(val),
            _ => {}
        }
    }
    Ok(())
}

struct AssetGraphStatus {
    active: HashSet<String>,
    inactive: HashSet<String>,
}

fn resolve_terminal_alias<'a>(
    start: &'a str,
    aliases: &'a HashMap<String, String>,
) -> &'a str {
    let mut cur = start;
    let mut visited = HashSet::new();
    while let Some(next) = aliases.get(cur) {
        if !visited.insert(cur) {
            break;
        }
        cur = next.as_str();
    }
    cur
}

/// Identify active vs inactive (disabled / deprecated / deleted / tombstoned) assets so forward
/// recommendations (`node.linked_assets` / `node.linked_skills`) omit deleted or inactive assets
/// while `by_asset_uri` preserves reverse governance lineage for historical inspection.
fn load_asset_graph_status(conn: &Connection) -> rusqlite::Result<AssetGraphStatus> {
    let mut status = AssetGraphStatus {
        active: HashSet::new(),
        inactive: HashSet::new(),
    };
    let mut stmt = conn.prepare("SELECT id, uri, deleted, verification_status FROM assets")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, String>(3)?,
        ))
    })?;
    for row in rows {
        let (aid, auri, deleted, ver) = row?;
        let target = if deleted != 0 || matches!(ver.as_str(), "disabled" | "deprecated") {
            &mut status.inactive
        } else {
            &mut status.active
        };
        target.insert(aid.to_lowercase());
        target.insert(auri.to_lowercase());
    }
    let mut tomb_stmt = conn.prepare(
        "SELECT entity_id, natural_key FROM entity_tombstones WHERE entity_kind = 'asset'",
    )?;
    for row in tomb_stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (entity_id, natural_key) = row?;
        for raw_key in [entity_id, natural_key] {
            let tid = raw_key.trim().to_lowercase();
            if !tid.is_empty() && !status.active.contains(&tid) {
                status.inactive.insert(tid);
            }
        }
    }
    let mut alias_map: HashMap<String, String> = HashMap::new();
    let mut alias_stmt = conn.prepare("SELECT alias_id, canonical_id FROM asset_id_aliases")?;
    for row in alias_stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (alias_id, canonical_id) = row?;
        let alias_lower = alias_id.trim().to_lowercase();
        let canon_lower = canonical_id.trim().to_lowercase();
        if !alias_lower.is_empty() && !canon_lower.is_empty() {
            alias_map.insert(alias_lower, canon_lower);
        }
    }
    for alias in alias_map.keys() {
        let terminal = resolve_terminal_alias(alias, &alias_map);
        if status.active.contains(terminal) {
            status.active.insert(alias.clone());
        } else if status.inactive.contains(terminal) {
            status.inactive.insert(alias.clone());
        }
    }
    status.inactive.retain(|k| !status.active.contains(k));
    Ok(status)
}

fn insert_graph_edge(
    raw: &mut RawGraphBuilder,
    asset_status: &AssetGraphStatus,
    rev_load: &mut HashMap<String, BTreeSet<String>>,
    rev_supersedes: &mut HashMap<String, BTreeSet<String>>,
    src_key: String,
    kind: EdgeKind,
    dst_key: String,
) {
    let Some(node) = raw.nodes_by_key.get_mut(&src_key) else {
        return;
    };
    match kind {
        EdgeKind::LoadNext => {
            if !node.load_next.contains(&dst_key) {
                node.load_next.push(dst_key.clone());
            }
            if node.status == "active" {
                rev_load.entry(dst_key).or_default().insert(src_key);
            }
        }
        EdgeKind::Related | EdgeKind::Abstracts | EdgeKind::SubsumedBy => {
            if !node.related.contains(&dst_key) {
                node.related.push(dst_key);
            }
        }
        EdgeKind::Supersedes => {
            if !node.supersedes.contains(&dst_key) {
                node.supersedes.push(dst_key.clone());
            }
            if node.status == "active" {
                rev_supersedes.entry(dst_key).or_default().insert(src_key);
            }
        }
        EdgeKind::GovernsAsset | EdgeKind::RoutesSkill => {
            let dst_lower = dst_key.to_lowercase();
            let mems = raw.indexes.by_asset_uri.entry(dst_lower.clone()).or_default();
            if !mems.contains(&src_key) {
                mems.push(src_key);
            }
            let list = if kind == EdgeKind::GovernsAsset {
                &mut node.linked_assets
            } else {
                &mut node.linked_skills
            };
            let is_active = if kind == EdgeKind::RoutesSkill && dst_lower.starts_with("skill://") {
                asset_status.active.contains(&dst_lower)
            } else {
                !asset_status.inactive.contains(&dst_lower)
            };
            if is_active && !list.contains(&dst_key) {
                list.push(dst_key);
            }
        }
    }
}

fn load_graph_edges(
    conn: &Connection,
    raw: &mut RawGraphBuilder,
    asset_status: &AssetGraphStatus,
) -> rusqlite::Result<()> {
    let mut rev_load: HashMap<String, BTreeSet<String>> = HashMap::new();
    let mut rev_supersedes: HashMap<String, BTreeSet<String>> = HashMap::new();
    let mut edge_stmt = conn.prepare(
        "SELECT src_id, kind, dst_id
         FROM memory_edges
         WHERE deleted = 0
         ORDER BY dst_id ASC",
    )?;
    for r in edge_stmt.query_map([], map_string_triple_row)? {
        let (src_raw, kind_str, dst_raw) = r?;
        let Some(kind) = EdgeKind::parse(&kind_str) else {
            continue;
        };
        let src_key = raw.indexes.id_to_key.get(&src_raw).cloned().unwrap_or(src_raw);
        let dst_key = raw.indexes.id_to_key.get(&dst_raw).cloned().unwrap_or(dst_raw);
        insert_graph_edge(
            raw,
            asset_status,
            &mut rev_load,
            &mut rev_supersedes,
            src_key,
            kind,
            dst_key,
        );
    }
    for (dst_key, parents) in rev_load {
        if let Some(node) = raw.nodes_by_key.get_mut(&dst_key) {
            node.reverse_load_next = parents.into_iter().collect();
        }
    }
    for (dst_key, newer_keys) in rev_supersedes {
        if let Some(node) = raw.nodes_by_key.get_mut(&dst_key) {
            node.superseded_by = newer_keys.into_iter().collect();
        }
    }
    Ok(())
}

fn apply_activations_and_sort(
    conn: &Connection,
    raw: &mut RawGraphBuilder,
) -> rusqlite::Result<()> {
    let act_map = crate::activation::load_activation_map(conn)?;
    let now_ms = chrono::Utc::now().timestamp_millis();
    for node in raw.nodes_by_key.values_mut() {
        if let Some(act) = act_map.get(&node.key) {
            apply_activation_row_to_node(node, act, now_ms);
        }
    }
    raw.init_keys
        .sort_by(|a, b| cmp_keys_by_raw_nodes(&raw.nodes_by_key, a, b, false));
    let all_keys: Vec<String> = raw.nodes_by_key.keys().cloned().collect();
    for k in all_keys {
        let mut children = std::mem::take(
            &mut raw
                .nodes_by_key
                .get_mut(&k)
                .expect("key exists in nodes_by_key")
                .load_next,
        );
        children.sort_by(|a, b| cmp_keys_by_raw_nodes(&raw.nodes_by_key, a, b, true));
        raw.nodes_by_key
            .get_mut(&k)
            .expect("key exists in nodes_by_key")
            .load_next = children;
    }
    Ok(())
}

pub(super) fn apply_activation_row_to_node(
    node: &mut GraphNodeSummary,
    act: &crate::activation::ActivationRow,
    now_ms: i64,
) {
    node.citation_days = act.citation_days;
    node.activation_score = crate::activation::compute_activation_score(
        act.fast_energy,
        act.slow_energy,
        &act.ref_ts,
        now_ms,
    );
    node.last_touched_at = if act.last_touched_at.as_str() > node.last_updated_at.as_str() {
        act.last_touched_at.clone()
    } else {
        node.last_updated_at.clone()
    };
}

fn cmp_node_tuples(
    a: &str,
    ta: Option<&GraphNodeSummary>,
    b: &str,
    tb: Option<&GraphNodeSummary>,
    prioritize_abstract: bool,
) -> std::cmp::Ordering {
    let (aa, sa, tsa) = ta
        .map(|n| (n.layer == "abstract", n.activation_score, n.last_touched_at.as_str()))
        .unwrap_or((false, 0.0, ""));
    let (ab, sb, tsb) = tb
        .map(|n| (n.layer == "abstract", n.activation_score, n.last_touched_at.as_str()))
        .unwrap_or((false, 0.0, ""));
    let layer_ord = if prioritize_abstract {
        ab.cmp(&aa)
    } else {
        std::cmp::Ordering::Equal
    };
    layer_ord
        .then(sb.total_cmp(&sa))
        .then(tsb.cmp(tsa))
        .then(a.cmp(b))
}

fn cmp_keys_by_raw_nodes(
    nodes_by_key: &BTreeMap<String, GraphNodeSummary>,
    a: &str,
    b: &str,
    prioritize_abstract: bool,
) -> std::cmp::Ordering {
    cmp_node_tuples(a, nodes_by_key.get(a), b, nodes_by_key.get(b), prioritize_abstract)
}

pub(super) fn cmp_keys_by_nodes(
    nodes_by_key: &BTreeMap<String, Arc<GraphNodeSummary>>,
    a: &str,
    b: &str,
    prioritize_abstract: bool,
) -> std::cmp::Ordering {
    cmp_node_tuples(
        a,
        nodes_by_key.get(a).map(Arc::as_ref),
        b,
        nodes_by_key.get(b).map(Arc::as_ref),
        prioritize_abstract,
    )
}

fn map_graph_node_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<GraphNodeSummary> {
    let last_updated_at: String = row.get(11)?;
    Ok(GraphNodeSummary {
        id: row.get(0)?,
        scope_id: row.get(1)?,
        key: row.get(2)?,
        name: row.get(3)?,
        title: row.get(4)?,
        layer: row.get(5)?,
        status: row.get(6)?,
        is_init: row.get::<_, i64>(7)? != 0,
        freshness_profile: row.get(8)?,
        description: row.get(9)?,
        pattern_key: row.get(10)?,
        last_touched_at: last_updated_at.clone(),
        last_updated_at,
        last_confirmed_at: row.get(14)?,
        revision: row.get(13)?,
        recurrence_count: row.get(12)?,
        activation_score: 0.0,
        citation_days: 0,
        load_next: Vec::new(),
        reverse_load_next: Vec::new(),
        related: Vec::new(),
        supersedes: Vec::new(),
        superseded_by: Vec::new(),
        linked_assets: Vec::new(),
        linked_skills: Vec::new(),
        related_files: Vec::new(),
        related_symbols: Vec::new(),
        aliases: Vec::new(),
    })
}

fn map_string_triple_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, String, String)> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
}
