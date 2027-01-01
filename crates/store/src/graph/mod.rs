mod builder;

use builder::{apply_activation_row_to_node, cmp_keys_by_nodes};
use kernel_core::scope::ScopeFilter;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::ops::Deref;
use std::sync::Arc;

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_confirmed_at: Option<String>,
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

/// Compare two RFC3339 timestamps by UTC instant (`lhs <= rhs`), falling back to lexicographic
/// comparison only if either timestamp cannot be parsed as RFC3339.
pub fn is_timestamp_not_after(lhs: &str, rhs: &str) -> bool {
    match (
        chrono::DateTime::parse_from_rfc3339(lhs.trim()),
        chrono::DateTime::parse_from_rfc3339(rhs.trim()),
    ) {
        (Ok(a), Ok(b)) => a <= b,
        _ => lhs.trim() <= rhs.trim(),
    }
}

impl GraphNodeSummary {
    /// Effective freshness timestamp combining content edits (`last_updated_at`) and explicit
    /// `confirm_fresh` reviews (`last_confirmed_at`) compared as RFC3339 instants so fractional
    /// seconds, timezone offsets, or malformed frontmatter strings never misorder freshness (`S4_14`).
    pub fn effective_freshness_ts(&self) -> &str {
        let Some(confirmed) = self
            .last_confirmed_at
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return self.last_updated_at.as_str();
        };
        let Ok(confirmed_dt) = chrono::DateTime::parse_from_rfc3339(confirmed) else {
            return self.last_updated_at.as_str();
        };
        match chrono::DateTime::parse_from_rfc3339(self.last_updated_at.trim()) {
            Ok(updated_dt) if confirmed_dt > updated_dt => confirmed,
            Err(_) => confirmed,
            _ => self.last_updated_at.as_str(),
        }
    }
}

/// Immutable structural lookup indexes shared across Copy-on-Write activation patches via `Arc`.
#[derive(Debug, Clone, Default)]
pub struct GraphIndexes {
    pub id_to_key: HashMap<String, String>,
    pub by_pattern_key: HashMap<String, Vec<String>>,
    pub by_related_file: HashMap<String, Vec<String>>,
    pub by_related_symbol: HashMap<String, Vec<String>>,
    pub by_asset_uri: HashMap<String, Vec<String>>,
}

/// Immutable in-memory snapshot swapped atomically via `ArcSwap` on writes.
/// Structural indexes and untouched `GraphNodeSummary` entries are shared via `Arc` across
/// incremental `patch_activations` calls (Copy-on-Write).
#[derive(Debug, Clone, Default)]
pub struct MemoryGraph {
    pub nodes_by_key: BTreeMap<String, Arc<GraphNodeSummary>>,
    pub init_keys: Vec<String>,
    pub indexes: Arc<GraphIndexes>,
}

impl Deref for MemoryGraph {
    type Target = GraphIndexes;

    fn deref(&self) -> &Self::Target {
        &self.indexes
    }
}

impl MemoryGraph {
    pub fn is_router_node(node: &GraphNodeSummary) -> bool {
        node.is_init || node.layer == "abstract"
    }

    pub fn build_from_db(conn: &Connection) -> rusqlite::Result<Self> {
        builder::build_graph_from_db(conn)
    }

    /// Incrementally patch activation stats & re-sort only affected parent `load_next` / `init_keys`
    /// lists in O(k) SQLite PK lookups using Copy-on-Write `Arc` sharing for untouched nodes
    /// and structural `indexes`. Returns `Ok(None)` when none of `keys` exist in this graph.
    pub fn patch_activations(
        &self,
        conn: &Connection,
        keys: &BTreeSet<String>,
    ) -> rusqlite::Result<Option<Self>> {
        let present: Vec<&str> = keys
            .iter()
            .map(String::as_str)
            .filter(|k| self.nodes_by_key.contains_key(*k))
            .collect();
        if present.is_empty() {
            return Ok(None);
        }

        let mut next = self.clone();
        let now_ms = chrono::Utc::now().timestamp_millis();
        let mut resort_init = false;
        let mut parents_to_resort: BTreeSet<String> = BTreeSet::new();

        for key in present {
            let act = crate::activation::load_activation_row(conn, key)?
                .unwrap_or_else(crate::activation::ActivationRow::empty);
            let node = Arc::make_mut(
                next.nodes_by_key
                    .get_mut(key)
                    .expect("present key exists in cloned graph"),
            );
            apply_activation_row_to_node(node, &act, now_ms);
            if node.is_init {
                resort_init = true;
            }
            parents_to_resort.extend(node.reverse_load_next.iter().cloned());
        }

        if resort_init {
            next.init_keys
                .sort_by(|a, b| cmp_keys_by_nodes(&next.nodes_by_key, a, b, false));
        }
        for parent_key in parents_to_resort {
            let mut sorted = next.nodes_by_key[&parent_key].load_next.clone();
            sorted.sort_by(|a, b| cmp_keys_by_nodes(&next.nodes_by_key, a, b, true));
            if sorted != next.nodes_by_key[&parent_key].load_next {
                let parent = Arc::make_mut(
                    next.nodes_by_key
                        .get_mut(&parent_key)
                        .expect("reverse_load_next parent exists in nodes_by_key"),
                );
                parent.load_next = sorted;
            }
        }

        Ok(Some(next))
    }

    pub fn resolve_key(&self, id_or_key: &str) -> Option<&str> {
        if let Some((k, _)) = self.nodes_by_key.get_key_value(id_or_key) {
            return Some(k.as_str());
        }
        self.indexes.id_to_key.get(id_or_key).map(|s| s.as_str())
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
            .map(Arc::as_ref)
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
            let node = self.nodes_by_key[&cur].as_ref();
            if node.status == "active"
                && Self::is_router_node(node)
                && filter.matches(&node.scope_id)
            {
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
            if node.status != "active"
                || !Self::is_router_node(node)
                || !filter.matches(&node.scope_id)
            {
                continue;
            }
            let mut leaves: Vec<&GraphNodeSummary> = node
                .load_next
                .iter()
                .filter_map(|k| self.nodes_by_key.get(k).map(Arc::as_ref))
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
