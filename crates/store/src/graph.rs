use kernel_core::models::EdgeKind;
use kernel_core::scope::ScopeFilter;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GoverningRouterBrief {
    pub key: String,
    pub title: String,
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LeafBrief {
    pub key: String,
    pub title: String,
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OverloadedRouterSummary {
    pub router_key: String,
    pub router_title: String,
    pub scope_id: String,
    pub is_init: bool,
    pub direct_leaf_count: usize,
    pub sample_leaves: Vec<LeafBrief>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphNodeSummary {
    pub id: String,
    pub scope_id: String,
    pub key: String,
    pub name: String,
    pub title: String,
    pub layer: String,
    pub status: String,
    pub is_init: bool,
    pub freshness_profile: String,
    pub description: String,
    pub pattern_key: String,
    pub last_updated_at: String,
    #[serde(default)]
    pub revision: String,
    #[serde(default)]
    pub recurrence_count: i64,
    #[serde(default)]
    pub activation_score: f64,
    #[serde(default)]
    pub citation_days: u32,
    #[serde(default)]
    pub last_touched_at: String,
    pub load_next: Vec<String>,
    pub reverse_load_next: Vec<String>,
    pub related: Vec<String>,
    pub supersedes: Vec<String>,
    #[serde(default)]
    pub superseded_by: Vec<String>,
    pub linked_assets: Vec<String>,
    pub linked_skills: Vec<String>,
    pub related_files: Vec<String>,
    pub related_symbols: Vec<String>,
    pub aliases: Vec<String>,
}

/// Immutable in-memory snapshot swapped atomically via `ArcSwap` on writes.
#[derive(Debug, Clone, Default)]
pub struct MemoryGraph {
    pub nodes_by_key: BTreeMap<String, GraphNodeSummary>,
    pub id_to_key: HashMap<String, String>,
    pub init_keys: Vec<String>,
    pub by_pattern_key: HashMap<String, Vec<String>>,
    pub by_related_file: HashMap<String, Vec<String>>,
    pub by_related_symbol: HashMap<String, Vec<String>>,
    pub by_asset_uri: HashMap<String, Vec<String>>,
}

impl MemoryGraph {
    pub fn is_router_node(node: &GraphNodeSummary) -> bool {
        node.is_init || node.layer == "abstract"
    }

    pub fn build_from_db(conn: &Connection) -> rusqlite::Result<Self> {
        let mut graph = Self::default();
        let mut stmt = conn.prepare(
            "SELECT id, scope_id, key, name, title, layer, status, is_init, freshness_profile,
                    description, pattern_key, last_updated_at, recurrence_count, revision
             FROM memories
             WHERE deleted = 0
             ORDER BY key ASC",
        )?;

        let rows = stmt.query_map([], map_graph_node_row)?;

        for row in rows {
            let node = row?;
            graph.id_to_key.insert(node.id.clone(), node.key.clone());
            if node.is_init && node.status == "active" {
                graph.init_keys.push(node.key.clone());
            }
            if !node.pattern_key.is_empty() {
                graph
                    .by_pattern_key
                    .entry(node.pattern_key.to_lowercase())
                    .or_default()
                    .push(node.key.clone());
            }
            graph.nodes_by_key.insert(node.key.clone(), node);
        }

        // Load set items (related_files, related_symbols, aliases)
        let mut set_stmt = conn.prepare(
            "SELECT memory_id, field, value
             FROM memory_set_items
             WHERE deleted = 0
             ORDER BY value ASC",
        )?;
        let set_rows = set_stmt.query_map([], map_string_triple_row)?;
        for r in set_rows {
            let (mem_id, field, val) = r?;
            let Some(key) = graph.id_to_key.get(&mem_id).cloned() else {
                continue;
            };
            let node = graph
                .nodes_by_key
                .get_mut(&key)
                .expect("id_to_key entry always exists in nodes_by_key");
            match field.as_str() {
                "related_files" => {
                    graph
                        .by_related_file
                        .entry(val.to_lowercase())
                        .or_default()
                        .push(key);
                    node.related_files.push(val);
                }
                "related_symbols" => {
                    graph
                        .by_related_symbol
                        .entry(val.to_lowercase())
                        .or_default()
                        .push(key);
                    node.related_symbols.push(val);
                }
                "aliases" => {
                    node.aliases.push(val);
                }
                _ => {}
            }
        }

        // Identify inactive (disabled / deprecated / deleted) assets so forward recommendations
        // (`node.linked_assets` / `node.linked_skills`) omit them while `by_asset_uri` preserves
        // reverse governance lineage for historical inspection.
        let mut inactive_assets: HashSet<String> = HashSet::new();
        let mut ia_stmt = conn.prepare(
            "SELECT id, uri FROM assets
             WHERE deleted = 1 OR verification_status IN ('disabled', 'deprecated')")?;
        for row in ia_stmt.query_map([], map_string_pair_row)? {
            let (aid, auri) = row?;
            inactive_assets.insert(aid.to_lowercase());
            inactive_assets.insert(auri.to_lowercase());
        }

        // Load edges (edges may store either canonical key or id; normalize to key when known)
        let mut rev_load: HashMap<String, BTreeSet<String>> = HashMap::new();
        let mut rev_supersedes: HashMap<String, BTreeSet<String>> = HashMap::new();
        let mut edge_stmt = conn.prepare(
            "SELECT src_id, kind, dst_id
             FROM memory_edges
             WHERE deleted = 0
             ORDER BY dst_id ASC",
        )?;
        let edge_rows = edge_stmt.query_map([], map_string_triple_row)?;
        for r in edge_rows {
            let (src_raw, kind_str, dst_raw) = r?;
            let Some(kind) = EdgeKind::parse(&kind_str) else {
                continue;
            };
            let src_key = graph
                .id_to_key
                .get(&src_raw)
                .cloned()
                .unwrap_or(src_raw);
            let dst_key = graph
                .id_to_key
                .get(&dst_raw)
                .cloned()
                .unwrap_or(dst_raw);

            if let Some(node) = graph.nodes_by_key.get_mut(&src_key) {
                match kind {
                    EdgeKind::LoadNext => {
                        if !node.load_next.contains(&dst_key) {
                            node.load_next.push(dst_key.clone());
                        }
                        if node.status == "active" {
                            rev_load.entry(dst_key).or_default().insert(src_key);
                        }
                    }
                    EdgeKind::Related => {
                        if !node.related.contains(&dst_key) {
                            node.related.push(dst_key);
                        }
                    }
                    EdgeKind::Supersedes => {
                        if !node.supersedes.contains(&dst_key) {
                            node.supersedes.push(dst_key.clone());
                        }
                        if node.status == "active" {
                            rev_supersedes
                                .entry(dst_key)
                                .or_default()
                                .insert(src_key);
                        }
                    }
                    EdgeKind::GovernsAsset => {
                        let dst_lower = dst_key.to_lowercase();
                        let mems = graph.by_asset_uri.entry(dst_lower.clone()).or_default();
                        if !mems.contains(&src_key) {
                            mems.push(src_key);
                        }
                        if !inactive_assets.contains(&dst_lower)
                            && !node.linked_assets.contains(&dst_key)
                        {
                            node.linked_assets.push(dst_key);
                        }
                    }
                    EdgeKind::RoutesSkill => {
                        let dst_lower = dst_key.to_lowercase();
                        let mems = graph.by_asset_uri.entry(dst_lower.clone()).or_default();
                        if !mems.contains(&src_key) {
                            mems.push(src_key);
                        }
                        if !inactive_assets.contains(&dst_lower)
                            && !node.linked_skills.contains(&dst_key)
                        {
                            node.linked_skills.push(dst_key);
                        }
                    }
                    EdgeKind::Abstracts | EdgeKind::SubsumedBy => {
                        if !node.related.contains(&dst_key) {
                            node.related.push(dst_key);
                        }
                    }
                }
            }
        }

        for (dst_key, parents) in rev_load {
            if let Some(node) = graph.nodes_by_key.get_mut(&dst_key) {
                node.reverse_load_next = parents.into_iter().collect();
            }
        }
        for (dst_key, newer_keys) in rev_supersedes {
            if let Some(node) = graph.nodes_by_key.get_mut(&dst_key) {
                node.superseded_by = newer_keys.into_iter().collect();
            }
        }

        // Populate activation stats & sort init_keys and load_next by activation_score DESC
        let act_map = crate::activation::load_activation_map(conn)?;
        let now_ms = chrono::Utc::now().timestamp_millis();
        for node in graph.nodes_by_key.values_mut() {
            if let Some(act) = act_map.get(&node.key) {
                node.citation_days = act.citation_days;
                node.activation_score = crate::activation::compute_activation_score(
                    act.fast_energy,
                    act.slow_energy,
                    &act.ref_ts,
                    now_ms,
                );
                node.last_touched_at =
                    if act.last_touched_at.as_str() > node.last_updated_at.as_str() {
                        act.last_touched_at.clone()
                    } else {
                        node.last_updated_at.clone()
                    };
            }
        }

        let rank_map: HashMap<String, (bool, f64, String)> = graph
            .nodes_by_key
            .iter()
            .map(|(k, n)| {
                (
                    k.clone(),
                    (
                        n.layer == "abstract",
                        n.activation_score,
                        n.last_touched_at.clone(),
                    ),
                )
            })
            .collect();
        graph
            .init_keys
            .sort_by(|a, b| cmp_keys_by_rank(&rank_map, a, b, false));
        for node in graph.nodes_by_key.values_mut() {
            node.load_next
                .sort_by(|a, b| cmp_keys_by_rank(&rank_map, a, b, true));
        }

        Ok(graph)
    }

    pub fn resolve_key(&self, id_or_key: &str) -> Option<&str> {
        if let Some((k, _)) = self.nodes_by_key.get_key_value(id_or_key) {
            return Some(k.as_str());
        }
        self.id_to_key.get(id_or_key).map(|s| s.as_str())
    }

    pub fn init_keys_for_scope(&self, filter: &ScopeFilter) -> Vec<String> {
        self.init_keys
            .iter()
            .filter(|k| {
                self.nodes_by_key
                    .get(*k)
                    .map(|n| filter.matches(&n.scope_id))
                    .unwrap_or(false)
            })
            .cloned()
            .collect()
    }

    /// Return the set of active memory keys reachable from `init_keys` via directed `load_next`
    /// edges within `filter`.
    pub fn reachable_from_init(&self, filter: &ScopeFilter) -> HashSet<String> {
        let mut visited = HashSet::new();
        let mut queue = VecDeque::new();
        for k in self.init_keys_for_scope(filter) {
            visited.insert(k.clone());
            queue.push_back(k);
        }
        while let Some(cur) = queue.pop_front() {
            let node = &self.nodes_by_key[&cur];
            for next in &node.load_next {
                if let Some(child) = self.nodes_by_key.get(next) {
                    if child.status == "active"
                        && filter.matches(&child.scope_id)
                        && visited.insert(next.clone())
                    {
                        queue.push_back(next.clone());
                    }
                }
            }
        }
        visited
    }

    /// Return all active memory keys within `filter` that cannot be reached from `init_set`
    /// via `load_next` (pure islands and `related`-only clusters).
    pub fn unreachable_active_keys(&self, filter: &ScopeFilter) -> Vec<String> {
        let reachable = self.reachable_from_init(filter);
        self.nodes_by_key
            .values()
            .filter(|n| {
                n.status == "active"
                    && filter.matches(&n.scope_id)
                    && !reachable.contains(&n.key)
            })
            .map(|n| n.key.clone())
            .collect()
    }

    /// Return active non-init nodes touched within `window_hours` of `now_ms`, ordered by activation.
    pub fn recent_hot_nodes(
        &self,
        filter: &ScopeFilter,
        now_ms: i64,
        window_hours: f64,
        limit: usize,
    ) -> Vec<&GraphNodeSummary> {
        let cutoff_ms = now_ms - (window_hours * 3_600_000.0) as i64;
        let mut hot: Vec<&GraphNodeSummary> = self
            .nodes_by_key
            .values()
            .filter(|n| {
                n.status == "active"
                    && !n.is_init
                    && n.activation_score > 0.0
                    && filter.matches(&n.scope_id)
                    && crate::activation::parse_ts_ms(&n.last_touched_at)
                        .is_some_and(|ms| ms >= cutoff_ms)
            })
            .collect();
        hot.sort_by(|a, b| {
            b.activation_score
                .total_cmp(&a.activation_score)
                .then(b.last_touched_at.cmp(&a.last_touched_at))
                .then(a.key.cmp(&b.key))
        });
        hot.truncate(limit);
        hot
    }

    /// Compute shortest directed `load_next` hop depth from `init_keys` for all reachable active nodes.
    pub fn min_depths_from_init(&self, filter: &ScopeFilter) -> HashMap<String, usize> {
        let mut depths = HashMap::new();
        let mut queue = VecDeque::new();
        for k in self.init_keys_for_scope(filter) {
            depths.insert(k.clone(), 0usize);
            queue.push_back((k, 0usize));
        }
        while let Some((cur, d)) = queue.pop_front() {
            let node = &self.nodes_by_key[&cur];
            for next in &node.load_next {
                let eligible = self
                    .nodes_by_key
                    .get(next)
                    .is_some_and(|c| c.status == "active" && filter.matches(&c.scope_id));
                if eligible && !depths.contains_key(next) {
                    depths.insert(next.clone(), d + 1);
                    queue.push_back((next.clone(), d + 1));
                }
            }
        }
        depths
    }

    /// Resolve the nearest active router key(s) (`is_init` or `layer == "abstract"`) starting at
    /// `start_key` (inclusive: if `start_key` itself is an active router, returns `[start_key]`).
    pub fn nearest_router_keys(&self, start_key: &str) -> Vec<String> {
        let Some(canon) = self.resolve_key(start_key) else {
            return Vec::new();
        };
        let mut found = BTreeSet::new();
        let mut visited = HashSet::new();
        let mut queue = VecDeque::new();
        visited.insert(canon.to_string());
        queue.push_back(canon.to_string());

        while let Some(cur) = queue.pop_front() {
            let node = &self.nodes_by_key[&cur];
            if node.status == "active" && Self::is_router_node(node) {
                found.insert(cur);
                continue;
            }
            for parent in &node.reverse_load_next {
                if visited.insert(parent.clone()) {
                    queue.push_back(parent.clone());
                }
            }
        }
        found.into_iter().collect()
    }

    /// Return up to 3 nearest upstream active governing routers (`abstract` or `is_init`) above `key`.
    pub fn governing_routers(&self, key: &str, filter: &ScopeFilter) -> Vec<GoverningRouterBrief> {
        let Some(canon) = self.resolve_key(key) else {
            return Vec::new();
        };
        let start = &self.nodes_by_key[canon];
        let mut routers: Vec<&GraphNodeSummary> = Vec::new();
        let mut visited = HashSet::new();
        visited.insert(canon.to_string());
        let mut queue: VecDeque<String> = start.reverse_load_next.iter().cloned().collect();
        for p in &start.reverse_load_next {
            visited.insert(p.clone());
        }

        while let Some(cur) = queue.pop_front() {
            let node = &self.nodes_by_key[&cur];
            if node.status == "active" && Self::is_router_node(node) && filter.matches(&node.scope_id) {
                routers.push(node);
                continue;
            }
            for parent in &node.reverse_load_next {
                if visited.insert(parent.clone()) {
                    queue.push_back(parent.clone());
                }
            }
        }

        routers.sort_by(|a, b| {
            b.activation_score
                .total_cmp(&a.activation_score)
                .then(a.key.cmp(&b.key))
        });
        routers
            .into_iter()
            .take(3)
            .map(|r| GoverningRouterBrief {
                key: r.key.clone(),
                title: r.title.clone(),
                description: r.description.clone(),
            })
            .collect()
    }

    /// Return active, non-superseded `<scope>.working-redlines` keys matching `filter`,
    /// ordered with project-scoped redlines first and `personal.working-redlines` second.
    pub fn working_redline_keys(&self, filter: &ScopeFilter) -> Vec<String> {
        let mut project_keys = Vec::new();
        let mut personal_keys = Vec::new();
        for n in self.nodes_by_key.values() {
            if n.status == "active"
                && n.superseded_by.is_empty()
                && filter.matches(&n.scope_id)
                && n.key.ends_with(".working-redlines")
            {
                if n.scope_id == kernel_core::branding::DEFAULT_SCOPE_ID {
                    personal_keys.push(n.key.clone());
                } else {
                    project_keys.push(n.key.clone());
                }
            }
        }
        project_keys.extend(personal_keys);
        project_keys
    }

    /// Detect active routers whose direct active non-router leaf count exceeds `max_leaves`.
    pub fn overloaded_routers(
        &self,
        filter: &ScopeFilter,
        max_leaves: usize,
    ) -> Vec<OverloadedRouterSummary> {
        let mut out = Vec::new();
        for node in self.nodes_by_key.values() {
            if node.status != "active" || !Self::is_router_node(node) || !filter.matches(&node.scope_id) {
                continue;
            }
            let mut leaves: Vec<&GraphNodeSummary> = node
                .load_next
                .iter()
                .filter_map(|k| self.nodes_by_key.get(k))
                .filter(|c| {
                    c.status == "active" && !Self::is_router_node(c) && filter.matches(&c.scope_id)
                })
                .collect();
            if leaves.len() > max_leaves {
                let total = leaves.len();
                leaves.truncate(30);
                let sample_leaves = leaves
                    .into_iter()
                    .map(|l| LeafBrief {
                        key: l.key.clone(),
                        title: l.title.clone(),
                        description: l.description.chars().take(120).collect(),
                    })
                    .collect();
                out.push(OverloadedRouterSummary {
                    router_key: node.key.clone(),
                    router_title: node.title.clone(),
                    scope_id: node.scope_id.clone(),
                    is_init: node.is_init,
                    direct_leaf_count: total,
                    sample_leaves,
                });
            }
        }
        out.sort_by(|a, b| {
            b.direct_leaf_count
                .cmp(&a.direct_leaf_count)
                .then(a.router_key.cmp(&b.router_key))
        });
        out
    }
}

fn cmp_keys_by_rank(
    rank_map: &HashMap<String, (bool, f64, String)>,
    a: &str,
    b: &str,
    prioritize_abstract: bool,
) -> std::cmp::Ordering {
    let (aa, sa, ta) = rank_map
        .get(a)
        .map(|(ab, s, t)| (*ab, *s, t.as_str()))
        .unwrap_or((false, 0.0, ""));
    let (ab, sb, tb) = rank_map
        .get(b)
        .map(|(ab, s, t)| (*ab, *s, t.as_str()))
        .unwrap_or((false, 0.0, ""));
    let layer_ord = if prioritize_abstract {
        ab.cmp(&aa)
    } else {
        std::cmp::Ordering::Equal
    };
    layer_ord
        .then(sb.total_cmp(&sa))
        .then(tb.cmp(ta))
        .then(a.cmp(b))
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

fn map_string_pair_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, String)> {
    Ok((r.get(0)?, r.get(1)?))
}

fn map_string_triple_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, String, String)> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
}
