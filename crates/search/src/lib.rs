pub mod eval_runner;

use anyhow::Result;
use chrono::Utc;
use kernel_core::models::{assess_freshness, new_ulid, now_utc_rfc3339, FreshnessAssessment};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::ScopeFilter;
pub use kernel_store::graph::GoverningRouterBrief;
use kernel_store::graph::GraphNodeSummary;
use kernel_store::tokenizer::tokenize_query_terms;
use kernel_store::Store;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

pub const MAX_EXPANDED_CHILDREN_PER_ROUTER: usize = 20;

/// Pluggable Retriever trait reserving a clean seam for optional hybrid retrieval later.
pub trait Retriever: Send + Sync {
    fn navigate(&self, req: NavigateRequest) -> Result<NavigateResponse>;
    fn locate(&self, req: LocateRequest) -> Result<LocateResponse>;
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct NavigateRequest {
    #[serde(default)]
    pub start_ids: Vec<String>,
    pub depth: Option<u8>,
    #[serde(default)]
    pub include_inactive: bool,
    #[serde(default)]
    pub include_all_children: bool,
    pub trace_id: Option<String>,
    pub session_id: Option<String>,
    pub question: Option<String>,
    #[serde(default)]
    pub scope: Option<ScopeFilter>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NavigateNode {
    pub id: String,
    #[serde(default)]
    pub scope_id: String,
    pub key: String,
    pub title: String,
    pub layer: String,
    pub status: String,
    pub is_init: bool,
    pub depth: u8,
    #[serde(default)]
    pub activation_score: f64,
    #[serde(default)]
    pub citation_days: u32,
    #[serde(default)]
    pub last_touched_at: String,
    pub freshness: FreshnessAssessment,
    pub description: String,
    pub pattern_key: String,
    #[serde(default)]
    pub governing_routers: Vec<GoverningRouterBrief>,
    #[serde(default)]
    pub superseded_by: Vec<String>,
    pub load_next: Vec<String>,
    pub reverse_load_next: Vec<String>,
    pub related: Vec<String>,
    pub linked_assets: Vec<String>,
    pub linked_skills: Vec<String>,
    pub aliases: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NavigateResponse {
    pub trace_id: String,
    pub mode: String, // "init_set" | "expand"
    pub depth: u8,
    pub missing_start_ids: Vec<String>,
    pub nodes: Vec<NavigateNode>,
    #[serde(default)]
    pub folded_cold_count: usize,
    pub next_hint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LocateRequest {
    pub query: Option<String>,
    pub file: Option<String>,
    pub symbol: Option<String>,
    pub pattern_key: Option<String>,
    pub asset_uri: Option<String>,
    #[serde(default)]
    pub scopes: Vec<String>, // memories | todos | workstreams | refs | learnings | assets | views | evals | all | transcripts (opt-in only)
    #[serde(default)]
    pub include_inactive: bool,
    pub limit: Option<usize>,
    pub trace_id: Option<String>,
    pub session_id: Option<String>,
    #[serde(default)]
    pub scope: Option<ScopeFilter>,
    #[serde(default)]
    pub from_ts: Option<String>,
    #[serde(default)]
    pub to_ts: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocateHit {
    pub id: String,
    #[serde(default)]
    pub scope_id: String,
    pub key: String,
    pub title: String,
    pub layer: String,
    pub status: String,
    pub score: f64,
    #[serde(default)]
    pub activation_score: f64,
    #[serde(default)]
    pub citation_days: u32,
    #[serde(default)]
    pub last_touched_at: String,
    pub match_reasons: Vec<String>,
    pub freshness: FreshnessAssessment,
    pub description: String,
    pub pattern_key: String,
    #[serde(default)]
    pub governing_routers: Vec<GoverningRouterBrief>,
    #[serde(default)]
    pub superseded_by: Vec<String>,
    pub parents: Vec<String>,
    pub load_next: Vec<String>,
    pub linked_assets: Vec<String>,
    pub linked_skills: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchDiagnostics {
    pub parsed_terms: Vec<String>,
    pub term_doc_freq: BTreeMap<String, usize>,
    pub fallback_used: bool,
    pub hint: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub other_scope_matches: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrossEntityHit {
    pub entity_type: String, // workstream | workstream_ref | learning
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub workstream_slug: String,
    pub workstream_id: String,
    pub snippet: String,
    pub score: f64,
    pub timestamp: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocateResponse {
    pub trace_id: String,
    pub hits: Vec<LocateHit>,
    #[serde(default)]
    pub related_evidence: Vec<CrossEntityHit>,
    pub diagnostics: SearchDiagnostics,
}

pub struct WhiteBoxRetriever<'a> {
    store: &'a Store,
}

impl<'a> WhiteBoxRetriever<'a> {
    pub fn new(store: &'a Store) -> Self {
        Self { store }
    }
}

impl<'a> Retriever for WhiteBoxRetriever<'a> {
    fn navigate(&self, req: NavigateRequest) -> Result<NavigateResponse> {
        let graph = self.store.graph();
        let now = Utc::now();
        let trace_id = req
            .trace_id
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("trc_{}", new_ulid()));

        let scope_filter = req.scope.clone().unwrap_or(ScopeFilter::All);
        let is_init_mode = req.start_ids.is_empty();
        let max_depth = req.depth.unwrap_or(if is_init_mode { 0 } else { 1 }).min(2);

        let mut queue: VecDeque<(String, u8)> = VecDeque::new();
        let mut visited: HashSet<String> = HashSet::new();
        let mut missing = Vec::new();

        if is_init_mode {
            for k in graph.init_keys_for_scope(&scope_filter) {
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

        let mut nodes = Vec::new();
        let mut folded_cold_count = 0usize;
        while let Some((key, depth)) = queue.pop_front() {
            let summary = &graph.nodes_by_key[&key];
            if (!req.include_inactive && summary.status != "active")
                || !scope_filter.matches(&summary.scope_id)
            {
                continue;
            }
            let gov = graph.governing_routers(&summary.key, &scope_filter);
            nodes.push(to_navigate_node(summary, depth, now, gov));

            if depth < max_depth {
                let mut parent_expanded = 0usize;
                for child in &summary.load_next {
                    if let Some(resolved) = graph.resolve_key(child) {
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
                            folded_cold_count += usize::from(!visited.contains(resolved));
                            continue;
                        }
                        if visited.insert(resolved.to_string()) {
                            parent_expanded += 1;
                            queue.push_back((resolved.to_string(), depth + 1));
                        }
                    }
                }
            }
        }

        let returned_keys: Vec<String> = nodes.iter().map(|n| n.key.clone()).collect();
        // Skip noisy OpLog writes for bare init_set directory listings (no start_ids, depth 0, no question/trace_id)
        if !is_init_mode || max_depth > 0 || req.question.is_some() || req.trace_id.is_some() {
            let _ = self.store.commit_ops(
                ActorRef {
                    kind: "system".into(),
                    client: "search".into(),
                    session_id: req.session_id.clone(),
                },
                None,
                vec![OpPayload::RecallTraceUpsert {
                    trace_id: trace_id.clone(),
                    session_id: req.session_id.clone(),
                    question: req.question.unwrap_or_default(),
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

        let cold_tail = nodes
            .iter()
            .filter(|n| n.depth > 0 && n.citation_days == 0 && n.activation_score < 0.1)
            .count();
        let next_hint = if nodes.is_empty() {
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
        };

        Ok(NavigateResponse {
            trace_id,
            mode: if is_init_mode {
                "init_set".into()
            } else {
                "expand".into()
            },
            depth: max_depth,
            missing_start_ids: missing,
            nodes,
            folded_cold_count,
            next_hint,
        })
    }

    fn locate(&self, req: LocateRequest) -> Result<LocateResponse> {
        let graph = self.store.graph();
        let now = Utc::now();
        let limit = req.limit.unwrap_or(10).clamp(1, 50);
        let trace_id = req
            .trace_id
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("trc_{}", new_ulid()));

        let mut scores: HashMap<String, f64> = HashMap::new();
        let mut reasons: HashMap<String, Vec<String>> = HashMap::new();

        let mut add_score = |key: &str, pts: f64, reason: String| {
            *scores.entry(key.to_string()).or_insert(0.0) += pts;
            reasons.entry(key.to_string()).or_default().push(reason);
        };

        // 1. Exact inverted metadata lookups
        if let Some(pk) = req.pattern_key.as_deref().filter(|s| !s.trim().is_empty()) {
            let lower = pk.trim().to_lowercase();
            if let Some(keys) = graph.by_pattern_key.get(&lower) {
                for k in keys {
                    add_score(k, 100.0, format!("exact pattern_key `{}`", pk));
                }
            }
        }

        if let Some(file) = req.file.as_deref().filter(|s| !s.trim().is_empty()) {
            let lower = file.trim().to_lowercase();
            for (indexed_file, keys) in &graph.by_related_file {
                if indexed_file == &lower {
                    for k in keys {
                        add_score(k, 80.0, format!("exact related_file `{}`", file));
                    }
                } else if indexed_file.ends_with(&lower) || lower.ends_with(indexed_file) {
                    for k in keys {
                        add_score(k, 45.0, format!("suffix related_file `{}`", indexed_file));
                    }
                }
            }
        }

        if let Some(sym) = req.symbol.as_deref().filter(|s| !s.trim().is_empty()) {
            let lower = sym.trim().to_lowercase();
            if let Some(keys) = graph.by_related_symbol.get(&lower) {
                for k in keys {
                    add_score(k, 75.0, format!("exact related_symbol `{}`", sym));
                }
            }
        }

        if let Some(uri) = req.asset_uri.as_deref().filter(|s| !s.trim().is_empty()) {
            let lower = uri.trim().to_lowercase();
            if let Some(keys) = graph.by_asset_uri.get(&lower) {
                for k in keys {
                    add_score(k, 90.0, format!("governs_asset `{}`", uri));
                }
            }
        }

        let scope_filter = req.scope.clone().unwrap_or(ScopeFilter::All);
        let from_ts = req.from_ts.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let to_ts = req.to_ts.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let has_time_window = from_ts.is_some() || to_ts.is_some();

        // 2. Multilingual FTS5 BM25 + White-box per-term document frequency diagnostics
        let mut parsed_terms = Vec::new();
        let mut term_doc_freq = BTreeMap::new();
        let mut fallback_used = false;
        let mut fts_and_expr: Option<String> = None;
        let mut fts_or_expr: Option<String> = None;

        if let Some(query) = req.query.as_deref().filter(|s| !s.trim().is_empty()) {
            parsed_terms = tokenize_query_terms(query);
            if !parsed_terms.is_empty() {
                let conn = self.store.open_read_conn()?;

                // Compute per-term doc frequency
                for term in &parsed_terms {
                    let fts_expr = quote_fts_term(term);
                    let freq: i64 = conn
                        .query_row(
                            "SELECT COUNT(*) FROM memories_fts WHERE memories_fts MATCH ?1",
                            [&fts_expr],
                            |r| r.get(0),
                        )
                        .unwrap_or(0);
                    term_doc_freq.insert(term.clone(), freq.max(0) as usize);
                }

                // Try strict AND query first — filter scope, active status, and time window INSIDE SQL
                // BEFORE `LIMIT` so high-ranked out-of-scope / inactive / out-of-window rows never crowd out matches.
                let and_expr = parsed_terms
                    .iter()
                    .map(|t| quote_fts_term(t))
                    .collect::<Vec<_>>()
                    .join(" AND ");
                let fts_pool = (limit * 4).max(40);
                let mut fts_hits = run_fts_query(
                    &conn,
                    &and_expr,
                    &scope_filter,
                    req.include_inactive,
                    from_ts,
                    to_ts,
                    fts_pool,
                )?;
                fts_and_expr = Some(and_expr);

                if fts_hits.is_empty() && parsed_terms.len() > 1 {
                    let nonzero: Vec<String> = parsed_terms
                        .iter()
                        .filter(|t| term_doc_freq.get(*t).copied().unwrap_or(0) > 0)
                        .map(|t| quote_fts_term(t))
                        .collect();
                    if !nonzero.is_empty() {
                        fallback_used = true;
                        let or_expr = nonzero.join(" OR ");
                        fts_hits = run_fts_query(
                            &conn,
                            &or_expr,
                            &scope_filter,
                            req.include_inactive,
                            from_ts,
                            to_ts,
                            fts_pool,
                        )?;
                        fts_or_expr = Some(or_expr);
                    }
                }

                for (mem_id, rank) in fts_hits {
                    let Some(key) = graph.id_to_key.get(&mem_id) else {
                        continue;
                    };
                    let (act_score, cite_days) = graph
                        .nodes_by_key
                        .get(key)
                        .map(|n| (n.activation_score, n.citation_days))
                        .unwrap_or((0.0, 0));
                    let act_mult = 1.0 + 0.25 * act_score.clamp(0.0, 2.0);
                    // SQLite bm25() returns negative scores where more negative = better match
                    let normalized = (-rank).max(0.1) * 5.0 * act_mult;
                    let reason = if fallback_used {
                        "relaxed BM25 match".to_string()
                    } else {
                        "BM25 match".to_string()
                    };
                    add_score(key, normalized, reason);
                    if act_score >= 0.4 {
                        add_score(
                            key,
                            0.0,
                            format!("activation boost {:.2}x ({} citation days)", act_mult, cite_days),
                        );
                    }
                }
            }
        }

        // Assemble sorted hits (tie-breaking equal scores by activation_score DESC, then key ASC)
        let mut ranked: Vec<(String, f64)> = scores.into_iter().collect();
        ranked.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    let act_a = graph
                        .nodes_by_key
                        .get(&a.0)
                        .map(|n| n.activation_score)
                        .unwrap_or(0.0);
                    let act_b = graph
                        .nodes_by_key
                        .get(&b.0)
                        .map(|n| n.activation_score)
                        .unwrap_or(0.0);
                    act_b.total_cmp(&act_a)
                })
                .then_with(|| a.0.cmp(&b.0))
        });

        let mut hits = Vec::new();
        let mut other_scope_matches: BTreeMap<String, usize> = BTreeMap::new();
        for (key, score, summary) in ranked.into_iter().filter_map(|(key, score)| {
            graph
                .nodes_by_key
                .get(&key)
                .map(|summary| (key, score, summary))
        }) {
            if !req.include_inactive && summary.status != "active" {
                continue;
            }
            if !ts_in_window(&summary.last_updated_at, from_ts, to_ts) {
                continue;
            }
            if !scope_filter.matches(&summary.scope_id) {
                *other_scope_matches
                    .entry(summary.scope_id.clone())
                    .or_insert(0) += 1;
                continue;
            }
            if hits.len() >= limit {
                continue;
            }
            let mut hit_reasons = reasons.remove(&key).unwrap_or_default();
            if !summary.superseded_by.is_empty() {
                hit_reasons.insert(
                    0,
                    format!(
                        "WARNING: superseded by {}",
                        summary.superseded_by.join(", ")
                    ),
                );
            }
            hits.push(LocateHit {
                id: summary.id.clone(),
                scope_id: summary.scope_id.clone(),
                key: summary.key.clone(),
                title: summary.title.clone(),
                layer: summary.layer.clone(),
                status: summary.status.clone(),
                score: (score * 100.0).round() / 100.0,
                activation_score: summary.activation_score,
                citation_days: summary.citation_days,
                last_touched_at: summary.last_touched_at.clone(),
                match_reasons: hit_reasons,
                freshness: assess_freshness(&summary.freshness_profile, &summary.last_updated_at, now),
                description: summary.description.clone(),
                pattern_key: summary.pattern_key.clone(),
                governing_routers: graph.governing_routers(&summary.key, &scope_filter),
                superseded_by: summary.superseded_by.clone(),
                parents: summary.reverse_load_next.clone(),
                load_next: summary.load_next.clone(),
                linked_assets: summary.linked_assets.clone(),
                linked_skills: summary.linked_skills.clone(),
            });
        }
        if !hits.is_empty() {
            other_scope_matches.clear();
        } else if let Some(allowed) = scope_filter.allowed_scopes() {
            if let Some(and_expr) = fts_and_expr.as_deref() {
                let conn = self.store.open_read_conn()?;
                let mut fts_other = count_other_scope_fts_matches(
                    &conn,
                    and_expr,
                    &allowed,
                    req.include_inactive,
                    from_ts,
                    to_ts,
                )?;
                if fts_other.is_empty() {
                    if let Some(or_expr) = fts_or_expr.as_deref() {
                        fts_other = count_other_scope_fts_matches(
                            &conn,
                            or_expr,
                            &allowed,
                            req.include_inactive,
                            from_ts,
                            to_ts,
                        )?;
                    }
                }
                for (sc, cnt) in fts_other {
                    let entry = other_scope_matches.entry(sc).or_insert(0);
                    *entry = (*entry).max(cnt);
                }
            }
        }

        // Cross-entity white-box FTS search (workstreams, workstream_refs, learnings)
        // Runs when explicitly requested via scopes (`all`, `workstreams`, `refs`, `learnings`)
        // OR automatically as a smart safety net when `memories` returned 0 hits!
        // Cold Layer 0 `transcripts` are STRICTLY opt-in: never included in default, `all`, or `auto_cross`.
        let mut related_evidence: Vec<CrossEntityHit> = Vec::new();
        let wants_all = req.scopes.iter().any(|s| s == "all");
        let auto_cross = hits.is_empty() && !parsed_terms.is_empty();
        let search_ws = wants_all || auto_cross || req.scopes.iter().any(|s| s == "workstreams");
        let search_refs = wants_all || auto_cross || req.scopes.iter().any(|s| s == "refs" || s == "workstream_refs");
        let search_lrns = wants_all || auto_cross || req.scopes.iter().any(|s| s == "learnings");
        let search_todos = wants_all || auto_cross || req.scopes.iter().any(|s| s == "todos" || s == "todo");
        let search_assets = wants_all || auto_cross || req.scopes.iter().any(|s| s == "assets");
        let search_views =
            wants_all || auto_cross || req.scopes.iter().any(|s| s == "views" || s == "assets");
        let search_evals = wants_all || auto_cross || req.scopes.iter().any(|s| s == "evals" || s == "eval_cases");
        let search_transcripts = req.scopes.iter().any(|s| s == "transcripts");

        if !parsed_terms.is_empty()
            && (search_ws
                || search_refs
                || search_lrns
                || search_todos
                || search_assets
                || search_views
                || search_evals
                || search_transcripts)
        {
            let conn = self.store.open_read_conn()?;
            let and_expr = parsed_terms
                .iter()
                .map(|t| quote_fts_term(t))
                .collect::<Vec<_>>()
                .join(" AND ");
            let or_expr = parsed_terms
                .iter()
                .map(|t| quote_fts_term(t))
                .collect::<Vec<_>>()
                .join(" OR ");

            let cross_cap = if has_time_window { limit.max(30) } else { 6 };
            if search_ws {
                let ws_hits = search_workstreams_fts(&conn, &and_expr, &or_expr, &parsed_terms, &scope_filter, cross_cap)
                    .unwrap_or_default();
                related_evidence.extend(ws_hits);
            }
            if search_refs {
                let ref_hits =
                    search_workstream_refs_fts(&conn, &and_expr, &or_expr, &parsed_terms, &scope_filter, cross_cap)
                        .unwrap_or_default();
                related_evidence.extend(ref_hits);
            }
            if search_lrns {
                let lrn_hits = search_learnings_fts(&conn, &and_expr, &or_expr, &parsed_terms, &scope_filter, cross_cap)
                    .unwrap_or_default();
                related_evidence.extend(lrn_hits);
            }
            if search_todos {
                let todo_hits = search_todos_catalog(
                    self.store,
                    &parsed_terms,
                    req.query.as_deref().unwrap_or(""),
                    &scope_filter,
                    cross_cap,
                );
                related_evidence.extend(todo_hits);
            }
            if search_assets {
                let asset_hits = search_assets_catalog(self.store, &parsed_terms, &scope_filter, cross_cap);
                related_evidence.extend(asset_hits);
            }
            if search_views {
                let view_hits = search_views_catalog(
                    self.store,
                    &parsed_terms,
                    &scope_filter,
                    req.include_inactive,
                    cross_cap,
                );
                related_evidence.extend(view_hits);
            }
            if search_evals {
                let eval_hits = search_eval_cases_catalog(self.store, &parsed_terms, &scope_filter, cross_cap);
                related_evidence.extend(eval_hits);
            }
            if search_transcripts {
                let trn_hits = search_transcript_turns_fts(&conn, &and_expr, &or_expr, None, cross_cap.max(8))
                    .unwrap_or_default();
                related_evidence.extend(trn_hits);
            }
            if has_time_window {
                related_evidence.retain(|ev| ts_in_window(&ev.timestamp, from_ts, to_ts));
            }
            related_evidence.sort_by(|a, b| {
                b.score
                    .partial_cmp(&a.score)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            related_evidence.truncate(limit.max(12));
        }

        let zero_terms: Vec<&String> = term_doc_freq
            .iter()
            .filter(|(_, &cnt)| cnt == 0)
            .map(|(t, _)| t)
            .collect();

        let hint = if hits.is_empty() && !other_scope_matches.is_empty() {
            let total_other: usize = other_scope_matches.values().sum();
            let scope_list: Vec<String> = other_scope_matches.keys().cloned().collect();
            format!(
                "0 memory hits in {}, but {} matching memory(ies) exist in other scope(s): {:?}. Pass scope='all' if you intentionally want cross-project results.",
                scope_filter.display_label(),
                total_other,
                scope_list
            )
        } else if hits.is_empty() && !related_evidence.is_empty() {
            format!(
                "0 memory hits (0-doc terms in memories: {:?}), but found {} cross-entity match(es) in workstreams/refs/learnings below! Read any ref directly via workstream_manage(action='get_ref', slug=..., ref_name=...) or consider promoting durable findings via memory_upsert().",
                zero_terms,
                related_evidence.len()
            )
        } else if hits.is_empty() {
            if !zero_terms.is_empty() {
                format!(
                    "Zero hits. Terms with 0 matching docs: {:?}. Drop those terms, try aliases, or call memory_navigate() from init_set to reason through the Abstract Graph instead of guessing keywords.",
                    zero_terms
                )
            } else {
                "Zero hits. Call memory_navigate() with empty start_ids to explore the top-level Abstract Graph, or if you solve a new problem capture it via capture_learning().".to_string()
            }
        } else if fallback_used {
            format!(
                "Strict AND matched 0 docs (0-doc terms: {:?}); returned relaxed OR matches. Use memory_navigate(start_ids=[...]) to explore neighboring nodes.",
                zero_terms
            )
        } else if !related_evidence.is_empty() {
            format!(
                "Matched {} memory hit(s) and {} cross-entity hit(s) in workstreams/refs/learnings. Use memory_get() or workstream_manage(action='get_ref') to drill down.",
                hits.len(),
                related_evidence.len()
            )
        } else {
            "Use memory_get(id_or_key) on confirmed hits or memory_navigate(start_ids=[...]) to traverse load_next neighbors.".to_string()
        };

        let hit_keys: Vec<String> = hits.iter().map(|h| h.key.clone()).collect();
        let cross_ids: Vec<String> = related_evidence
            .iter()
            .map(|c| format!("{}:{}", c.entity_type, c.id))
            .collect();
        let _ = self.store.commit_ops(
            ActorRef {
                kind: "system".into(),
                client: "search".into(),
                session_id: req.session_id.clone(),
            },
            None,
            vec![OpPayload::RecallTraceUpsert {
                trace_id: trace_id.clone(),
                session_id: req.session_id.clone(),
                question: req.query.clone().unwrap_or_default(),
                step: Some(json!({
                    "kind": "locate",
                    "query": req.query,
                    "file": req.file,
                    "symbol": req.symbol,
                    "pattern_key": req.pattern_key,
                    "scopes": req.scopes,
                    "parsed_terms": parsed_terms,
                    "term_doc_freq": term_doc_freq,
                    "fallback_used": fallback_used,
                    "hits": hit_keys,
                    "cross_entity_hits": cross_ids,
                })),
                outcome: None,
                notes: None,
                missing_target: None,
                timestamp: now_utc_rfc3339(),
            }],
        );

        Ok(LocateResponse {
            trace_id,
            hits,
            related_evidence,
            diagnostics: SearchDiagnostics {
                parsed_terms,
                term_doc_freq,
                fallback_used,
                hint,
                other_scope_matches,
            },
        })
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

fn quote_fts_term(term: &str) -> String {
    let escaped = term.replace('"', "\"\"");
    format!("\"{}\"", escaped)
}

fn map_fts_rank_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, f64)> {
    Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?))
}

fn find_term_char_pos(text: &str, terms: &[String]) -> Option<usize> {
    let lower_chars: Vec<char> = text.to_lowercase().chars().collect();
    for term in terms {
        let needle: Vec<char> = term.to_lowercase().chars().collect();
        if needle.len() < 2 || needle.len() > lower_chars.len() {
            continue;
        }
        if let Some(pos) = lower_chars
            .windows(needle.len())
            .position(|w| w == needle.as_slice())
        {
            return Some(pos);
        }
    }
    None
}

fn extract_kwic_snippet(primary: &str, fallback: &str, terms: &[String], max_chars: usize) -> String {
    let build_window = |src: &str| -> Option<String> {
        let pos = find_term_char_pos(src, terms)?;
        let chars: Vec<char> = src.chars().collect();
        let half = max_chars / 2;
        let start = pos.min(chars.len()).saturating_sub(half);
        let end = (start + max_chars).min(chars.len());
        let slice: String = chars[start..end].iter().collect();
        let compact = slice.split_whitespace().collect::<Vec<_>>().join(" ");
        let prefix = if start > 0 { "…" } else { "" };
        let suffix = if end < chars.len() { "…" } else { "" };
        Some(format!("{}{}{}", prefix, compact, suffix))
    };
    if let Some(s) = build_window(primary) {
        return s;
    }
    if let Some(s) = build_window(fallback) {
        return s;
    }
    let src = if !fallback.trim().is_empty() {
        fallback
    } else {
        primary
    };
    src.chars().take(max_chars).collect()
}

fn map_ws_fts_row(r: &rusqlite::Row<'_>, terms: &[String]) -> rusqlite::Result<CrossEntityHit> {
    let slug: String = r.get(1)?;
    let goal: String = r.get(3)?;
    let current_state: String = r.get(4)?;
    let rank: f64 = r.get(6)?;
    Ok(CrossEntityHit {
        entity_type: "workstream".into(),
        id: r.get(0)?,
        title: r.get(2)?,
        subtitle: slug.clone(),
        workstream_slug: slug,
        workstream_id: r.get(0)?,
        snippet: extract_kwic_snippet(&current_state, &goal, terms, 220),
        score: (((-rank).max(0.1) * 5.0) * 100.0).round() / 100.0,
        timestamp: r.get(5)?,
    })
}

fn map_ref_fts_row(r: &rusqlite::Row<'_>, terms: &[String]) -> rusqlite::Result<CrossEntityHit> {
    let desc: String = r.get(4)?;
    let body: String = r.get(5)?;
    let rank: f64 = r.get(7)?;
    Ok(CrossEntityHit {
        entity_type: "workstream_ref".into(),
        id: r.get(0)?,
        title: r.get(3)?,
        subtitle: format!("ref in {}", r.get::<_, String>(2)?),
        workstream_slug: r.get(2)?,
        workstream_id: r.get(1)?,
        snippet: extract_kwic_snippet(&body, &desc, terms, 220),
        score: (((-rank).max(0.1) * 4.5) * 100.0).round() / 100.0,
        timestamp: r.get(6)?,
    })
}

fn map_lrn_fts_row(r: &rusqlite::Row<'_>, terms: &[String]) -> rusqlite::Result<CrossEntityHit> {
    let dl_id: String = r.get(1)?;
    let summary: String = r.get(3)?;
    let details: String = r.get(4)?;
    let rank: f64 = r.get(6)?;
    Ok(CrossEntityHit {
        entity_type: "learning".into(),
        id: r.get(0)?,
        title: if summary.is_empty() {
            dl_id.clone()
        } else {
            summary.chars().take(120).collect()
        },
        subtitle: dl_id,
        workstream_slug: r.get(2)?,
        workstream_id: String::new(),
        snippet: extract_kwic_snippet(&details, &summary, terms, 220),
        score: (((-rank).max(0.1) * 4.8) * 100.0).round() / 100.0,
        timestamp: r.get(5)?,
    })
}

fn append_memory_filter_clauses(
    sql: &mut String,
    params_v: &mut Vec<rusqlite::types::Value>,
    include_inactive: bool,
    from_ts: Option<&str>,
    to_ts: Option<&str>,
) {
    if !include_inactive {
        sql.push_str(" AND m.status = 'active'");
    }
    if let Some(f) = from_ts {
        sql.push_str(
            " AND m.last_updated_at != '' AND (CASE WHEN length(m.last_updated_at) = 10 THEN m.last_updated_at || 'T12:00:00Z' ELSE m.last_updated_at END) >= ?",
        );
        params_v.push(f.to_string().into());
    }
    if let Some(t) = to_ts {
        sql.push_str(
            " AND m.last_updated_at != '' AND (CASE WHEN length(m.last_updated_at) = 10 THEN m.last_updated_at || 'T12:00:00Z' ELSE m.last_updated_at END) < ?",
        );
        params_v.push(t.to_string().into());
    }
}

fn run_fts_query(
    conn: &rusqlite::Connection,
    fts_expr: &str,
    scope: &ScopeFilter,
    include_inactive: bool,
    from_ts: Option<&str>,
    to_ts: Option<&str>,
    limit: usize,
) -> Result<Vec<(String, f64)>> {
    let mut sql = String::from(
        "SELECT f.memory_id, bm25(memories_fts, 0.0, 10.0, 8.0, 10.0, 9.0, 8.0, 6.0, 1.0) AS rank
         FROM memories_fts f
         JOIN memories m ON m.id = f.memory_id
         WHERE memories_fts MATCH ?",
    );
    let mut params_v: Vec<rusqlite::types::Value> = vec![fts_expr.to_string().into()];
    append_memory_filter_clauses(&mut sql, &mut params_v, include_inactive, from_ts, to_ts);
    append_scope_clause(&mut sql, &mut params_v, "m.scope_id", scope);
    sql.push_str(" ORDER BY rank ASC LIMIT ?");
    params_v.push((limit as i64).into());
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(params_v.iter()), map_fts_rank_row)?;
    Ok(rows.filter_map(|r| r.ok()).collect())
}

fn count_other_scope_fts_matches(
    conn: &rusqlite::Connection,
    fts_expr: &str,
    allowed_scopes: &[&str],
    include_inactive: bool,
    from_ts: Option<&str>,
    to_ts: Option<&str>,
) -> Result<BTreeMap<String, usize>> {
    let mut sql = String::from(
        "SELECT m.scope_id, COUNT(*)
         FROM memories_fts f
         JOIN memories m ON m.id = f.memory_id
         WHERE memories_fts MATCH ?",
    );
    let mut params_v: Vec<rusqlite::types::Value> = vec![fts_expr.to_string().into()];
    append_memory_filter_clauses(&mut sql, &mut params_v, include_inactive, from_ts, to_ts);
    let placeholders = vec!["?"; allowed_scopes.len()].join(", ");
    sql.push_str(&format!(" AND m.scope_id NOT IN ({})", placeholders));
    for &s in allowed_scopes {
        params_v.push(s.to_string().into());
    }
    sql.push_str(" GROUP BY m.scope_id");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(params_v.iter()), map_scope_count_row)?;
    let mut out = BTreeMap::new();
    for row in rows {
        let (sc, cnt) = row?;
        out.insert(sc, cnt.max(0) as usize);
    }
    Ok(out)
}

fn map_scope_count_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, i64)> {
    Ok((r.get(0)?, r.get(1)?))
}

fn append_scope_clause(
    sql: &mut String,
    params_v: &mut Vec<rusqlite::types::Value>,
    col: &str,
    scope: &ScopeFilter,
) {
    if let Some(allowed) = scope.allowed_scopes() {
        let placeholders = vec!["?"; allowed.len()].join(", ");
        sql.push_str(&format!(" AND {} IN ({})", col, placeholders));
        for s in allowed {
            params_v.push(s.to_string().into());
        }
    }
}

fn search_workstreams_fts(
    conn: &rusqlite::Connection,
    and_expr: &str,
    or_expr: &str,
    terms: &[String],
    scope: &ScopeFilter,
    limit: usize,
) -> Result<Vec<CrossEntityHit>> {
    let run = |expr: &str| -> Result<Vec<CrossEntityHit>> {
        let mut sql = String::from(
            "SELECT w.id, w.slug, w.title, w.goal, w.current_state, w.updated_at,
                    bm25(workstreams_fts, 0.0, 10.0, 8.0, 6.0, 5.0, 1.0) AS rank
             FROM workstreams_fts f
             JOIN workstreams w ON w.id = f.workstream_id
             WHERE workstreams_fts MATCH ? AND w.deleted = 0",
        );
        let mut params_v: Vec<rusqlite::types::Value> = vec![expr.to_string().into()];
        append_scope_clause(&mut sql, &mut params_v, "w.scope_id", scope);
        sql.push_str(" ORDER BY rank ASC LIMIT ?");
        params_v.push((limit as i64).into());
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params_v), |r| map_ws_fts_row(r, terms))?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    };
    let mut hits = run(and_expr)?;
    if hits.is_empty() && and_expr != or_expr {
        hits = run(or_expr)?;
    }
    Ok(hits)
}

fn search_workstream_refs_fts(
    conn: &rusqlite::Connection,
    and_expr: &str,
    or_expr: &str,
    terms: &[String],
    scope: &ScopeFilter,
    limit: usize,
) -> Result<Vec<CrossEntityHit>> {
    let run = |expr: &str| -> Result<Vec<CrossEntityHit>> {
        let mut sql = String::from(
            "SELECT r.id, r.workstream_id, w.slug, r.name, r.description, r.content_md, r.updated_at,
                    bm25(workstream_refs_fts, 0.0, 0.0, 10.0, 6.0, 1.0) AS rank
             FROM workstream_refs_fts f
             JOIN workstream_refs r ON r.id = f.ref_id
             JOIN workstreams w ON w.id = r.workstream_id
             WHERE workstream_refs_fts MATCH ? AND w.deleted = 0",
        );
        let mut params_v: Vec<rusqlite::types::Value> = vec![expr.to_string().into()];
        append_scope_clause(&mut sql, &mut params_v, "w.scope_id", scope);
        sql.push_str(" ORDER BY rank ASC LIMIT ?");
        params_v.push((limit as i64).into());
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params_v), |r| map_ref_fts_row(r, terms))?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    };
    let mut hits = run(and_expr)?;
    if hits.is_empty() && and_expr != or_expr {
        hits = run(or_expr)?;
    }
    Ok(hits)
}

fn search_learnings_fts(
    conn: &rusqlite::Connection,
    and_expr: &str,
    or_expr: &str,
    terms: &[String],
    scope: &ScopeFilter,
    limit: usize,
) -> Result<Vec<CrossEntityHit>> {
    let run = |expr: &str| -> Result<Vec<CrossEntityHit>> {
        let mut sql = String::from(
            "SELECT l.id, COALESCE(l.external_dl_id, l.id), l.source_slug, l.summary, l.details, l.timestamp,
                    bm25(learnings_fts, 0.0, 8.0, 9.0, 5.0, 8.0, 1.0) AS rank
             FROM learnings_fts f
             JOIN learnings l ON l.id = f.learning_id
             WHERE learnings_fts MATCH ?",
        );
        let mut params_v: Vec<rusqlite::types::Value> = vec![expr.to_string().into()];
        append_scope_clause(&mut sql, &mut params_v, "l.scope_id", scope);
        sql.push_str(" ORDER BY rank ASC LIMIT ?");
        params_v.push((limit as i64).into());
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params_v), |r| map_lrn_fts_row(r, terms))?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    };
    let mut hits = run(and_expr)?;
    if hits.is_empty() && and_expr != or_expr {
        hits = run(or_expr)?;
    }
    Ok(hits)
}

fn search_assets_catalog(
    store: &Store,
    terms: &[String],
    scope: &ScopeFilter,
    limit: usize,
) -> Vec<CrossEntityHit> {
    let assets = store.list_assets(None, None, 200, scope).unwrap_or_default();
    let mut scored: Vec<CrossEntityHit> = Vec::new();
    for asset in assets {
        let haystack = format!(
            "{} {} {} {} {} {} {} {} {} {}",
            asset.uri,
            asset.title,
            asset.description,
            asset.tags.join(" "),
            asset.descriptor.when_to_use,
            asset.descriptor.not_for,
            asset.descriptor.aliases.join(" "),
            asset.descriptor.entities.join(" "),
            asset.descriptor.access_recipe,
            asset.schema,
        )
        .to_lowercase();
        let matched = terms.iter().filter(|t| haystack.contains(t.as_str())).count();
        if matched == 0 {
            continue;
        }
        let snippet = if !asset.descriptor.when_to_use.trim().is_empty() {
            asset.descriptor.when_to_use.clone()
        } else {
            asset.description.clone()
        };
        scored.push(CrossEntityHit {
            entity_type: "asset".into(),
            id: asset.uri.clone(),
            title: asset.title.clone(),
            subtitle: format!(
                "{} · {} · {}",
                asset.kind, asset.descriptor.granularity, asset.descriptor.catalog_status
            ),
            workstream_slug: String::new(),
            workstream_id: String::new(),
            snippet,
            score: (matched as f64) * 5.0,
            timestamp: asset.updated_at,
        });
    }
    scored.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    scored.truncate(limit);
    scored
}

fn search_views_catalog(
    store: &Store,
    terms: &[String],
    scope: &ScopeFilter,
    include_inactive: bool,
    limit: usize,
) -> Vec<CrossEntityHit> {
    let views = store.list_views(scope, include_inactive).unwrap_or_default();
    let mut scored: Vec<CrossEntityHit> = Vec::new();
    for v in views {
        let inputs_joined = v.input_assets.join(" ");
        let haystack = format!(
            "{} {} {} {} {}",
            v.uri, v.title, v.description, inputs_joined, v.body
        )
        .to_lowercase();
        let matched = terms.iter().filter(|t| haystack.contains(t.as_str())).count();
        if matched == 0 {
            continue;
        }
        let ws_slug = v
            .provenance
            .get("workstream_slug")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string();
        let ws_id = v
            .provenance
            .get("workstream_id")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string();
        let body_text = format!("{} — inputs: {}", v.description, inputs_joined);
        let snippet = extract_kwic_snippet(&body_text, &v.title, terms, 220);
        scored.push(CrossEntityHit {
            entity_type: "view".into(),
            id: v.uri.clone(),
            title: v.title,
            subtitle: format!("view · v{} · {}", v.version, v.scope_id),
            workstream_slug: ws_slug,
            workstream_id: ws_id,
            snippet,
            score: (matched as f64) * 5.4,
            timestamp: v.updated_at,
        });
    }
    scored.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    scored.truncate(limit);
    scored
}

fn search_eval_cases_catalog(
    store: &Store,
    terms: &[String],
    scope: &ScopeFilter,
    limit: usize,
) -> Vec<CrossEntityHit> {
    let cases = store.list_all_eval_cases_in_scope(scope).unwrap_or_default();
    let mut scored: Vec<CrossEntityHit> = Vec::new();
    for c in cases {
        let answer_str = c.current_answer.to_string();
        let evidence_str = c.evidence.to_string();
        let haystack = format!(
            "{} {} {} {} {} {}",
            c.case_id,
            c.question,
            c.description,
            answer_str,
            evidence_str,
            c.tags.join(" "),
        )
        .to_lowercase();
        let matched = terms.iter().filter(|t| haystack.contains(t.as_str())).count();
        if matched == 0 {
            continue;
        }
        let body_text = format!("{} — {}", c.question, answer_str);
        let snippet = extract_kwic_snippet(&body_text, &c.question, terms, 220);
        scored.push(CrossEntityHit {
            entity_type: "eval_case".into(),
            id: c.id,
            title: c.case_id,
            subtitle: format!("eval · {} · {}", c.status, c.scope_id),
            workstream_slug: String::new(),
            workstream_id: String::new(),
            snippet,
            score: (matched as f64) * 5.2,
            timestamp: c.updated_at,
        });
    }
    scored.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    scored.truncate(limit);
    scored
}

fn search_todos_catalog(
    store: &Store,
    terms: &[String],
    raw_query: &str,
    scope: &ScopeFilter,
    limit: usize,
) -> Vec<CrossEntityHit> {
    let todos = store.list_all_todos_in_scope(scope).unwrap_or_default();
    let ws_slugs: HashMap<String, String> = store
        .list_workstreams(None, &ScopeFilter::All)
        .unwrap_or_default()
        .into_iter()
        .map(|w| (w.id, w.slug))
        .collect();
    let raw_lower = raw_query.trim().to_lowercase();
    let mut scored: Vec<CrossEntityHit> = Vec::new();
    for t in todos {
        let id_lower = t.id.to_lowercase();
        let ws_id = t.workstream_id.clone().unwrap_or_default();
        let ws_slug = ws_slugs.get(&ws_id).cloned().unwrap_or_default();
        let exact_id = id_lower == raw_lower || terms.iter().any(|term| term == &id_lower);
        let haystack = format!(
            "{} {} {} {} {} {} {}",
            t.id,
            t.title,
            t.description,
            t.blocker_reason,
            t.tags.join(" "),
            t.status,
            ws_slug,
        )
        .to_lowercase();
        let matched = terms.iter().filter(|term| haystack.contains(term.as_str())).count();
        if !exact_id && matched == 0 {
            continue;
        }
        let body_text = if !t.description.is_empty() && !t.blocker_reason.is_empty() {
            format!("{} — blocker: {}", t.description, t.blocker_reason)
        } else if !t.description.is_empty() {
            t.description.clone()
        } else if !t.blocker_reason.is_empty() {
            format!("blocker: {}", t.blocker_reason)
        } else {
            t.title.clone()
        };
        let snippet = extract_kwic_snippet(&body_text, &t.title, terms, 220);
        let context_label = if !ws_slug.is_empty() {
            ws_slug.as_str()
        } else {
            t.scope_id.as_str()
        };
        let score = if exact_id {
            100.0
        } else {
            (matched as f64) * 5.6
        };
        scored.push(CrossEntityHit {
            entity_type: "todo".into(),
            id: t.id.clone(),
            title: t.title,
            subtitle: format!("{} · P{} · {} · {}", t.id, t.priority, t.status, context_label),
            workstream_slug: ws_slug,
            workstream_id: ws_id,
            snippet,
            score,
            timestamp: t.updated_at,
        });
    }
    scored.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.timestamp.cmp(&a.timestamp))
    });
    scored.truncate(limit);
    scored
}

fn map_transcript_turn_fts_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<CrossEntityHit> {
    let session_id: String = r.get(0)?;
    let workstream_id: Option<String> = r.get(1)?;
    let host: String = r.get(2)?;
    let turn_index: i64 = r.get(3)?;
    let role: String = r.get(4)?;
    let content: String = r.get(5)?;
    let timestamp: String = r.get(6)?;
    let rank: f64 = r.get(7)?;
    Ok(CrossEntityHit {
        entity_type: "transcript_turn".into(),
        id: format!("{}#{}", session_id, turn_index),
        title: format!("[{}] {} #{}", host, role, turn_index),
        subtitle: session_id,
        workstream_slug: String::new(),
        workstream_id: workstream_id.unwrap_or_default(),
        snippet: content.chars().take(240).collect(),
        score: (((-rank).max(0.1) * 4.0) * 100.0).round() / 100.0,
        timestamp,
    })
}

/// Explicitly search archived Layer 0 cold conversation turns (`transcript_turns_fts`).
/// Never called during default memory recall.
pub fn search_transcript_turns(
    store: &Store,
    query: &str,
    session_id: Option<&str>,
    limit: usize,
) -> Result<Vec<CrossEntityHit>> {
    let parsed_terms = tokenize_query_terms(query);
    if parsed_terms.is_empty() {
        return Ok(Vec::new());
    }
    let conn = store.open_read_conn()?;
    let and_expr = parsed_terms
        .iter()
        .map(|t| quote_fts_term(t))
        .collect::<Vec<_>>()
        .join(" AND ");
    let or_expr = parsed_terms
        .iter()
        .map(|t| quote_fts_term(t))
        .collect::<Vec<_>>()
        .join(" OR ");
    search_transcript_turns_fts(&conn, &and_expr, &or_expr, session_id, limit.clamp(1, 50))
}

fn search_transcript_turns_fts(
    conn: &rusqlite::Connection,
    and_expr: &str,
    or_expr: &str,
    session_id: Option<&str>,
    limit: usize,
) -> Result<Vec<CrossEntityHit>> {
    let run = |expr: &str| -> Result<Vec<CrossEntityHit>> {
        if let Some(sid) = session_id.filter(|s| !s.trim().is_empty()) {
            let mut stmt = conn.prepare(
                "SELECT t.session_id, t.workstream_id, t.host, t.turn_index, t.role, t.content, t.timestamp,
                        bm25(transcript_turns_fts, 0.0, 0.0, 0.0, 1.0, 2.0) AS rank
                 FROM transcript_turns_fts f
                 JOIN transcript_turns t ON t.turn_id = f.turn_id
                 JOIN transcript_sessions s ON s.session_id = t.session_id
                 WHERE transcript_turns_fts MATCH ?1 AND s.purged = 0 AND t.session_id = ?2
                 ORDER BY rank ASC
                 LIMIT ?3",
            )?;
            let rows = stmt.query_map(params![expr, sid, limit as i64], map_transcript_turn_fts_row)?;
            Ok(rows.filter_map(|r| r.ok()).collect())
        } else {
            let mut stmt = conn.prepare(
                "SELECT t.session_id, t.workstream_id, t.host, t.turn_index, t.role, t.content, t.timestamp,
                        bm25(transcript_turns_fts, 0.0, 0.0, 0.0, 1.0, 2.0) AS rank
                 FROM transcript_turns_fts f
                 JOIN transcript_turns t ON t.turn_id = f.turn_id
                 JOIN transcript_sessions s ON s.session_id = t.session_id
                 WHERE transcript_turns_fts MATCH ?1 AND s.purged = 0
                 ORDER BY rank ASC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![expr, limit as i64], map_transcript_turn_fts_row)?;
            Ok(rows.filter_map(|r| r.ok()).collect())
        }
    };
    let mut hits = run(and_expr)?;
    if hits.is_empty() && and_expr != or_expr {
        hits = run(or_expr)?;
    }
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kernel_core::models::{EdgeKind, MemorySetField};
    use serde_json::Value;
    use tempfile::tempdir;

    #[test]
    fn graph_first_navigate_and_multilingual_locate_with_diagnostics() {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let root_id = new_ulid();
        let child_id = new_ulid();

        store
            .commit_ops(
                ActorRef::default(),
                None,
                vec![
                    OpPayload::MemoryUpsert {
                        id: root_id.clone(),
                        key: "telemetry.root".into(),
                        name: "telemetry-root".into(),
                        title: "Telemetry Service Entry".into(),
                        layer: "abstract".into(),
                        status: "active".into(),
                        is_init: true,
                        freshness_profile: "conceptual".into(),
                        description: "Top-level entry for analytics and time-series workflows".into(),
                        body: "Navigate children for specific data and strategy rules.".into(),
                        base_op_id: String::new(),
                        pattern_key: "telemetry.entry".into(),
                        component: "telemetry".into(),
                        kind: "workflow".into(),
                        stage: "design".into(),
                        actionability: "advisory".into(),
                        recurrence_count: 1,
                        last_updated_at: now_utc_rfc3339(),
                        last_confirmed_at: None,
                        verification_status: "verified".into(),
                        provenance: Value::Object(Default::default()),
                    },
                    OpPayload::MemoryUpsert {
                        id: child_id.clone(),
                        key: "analytics.demo-series".into(),
                        name: "analytics-demo-series".into(),
                        title: "1m Time-Series Source".into(),
                        layer: "detailed".into(),
                        status: "active".into(),
                        is_init: false,
                        freshness_profile: "workflow".into(),
                        description: "Use MetricsApi window_v2 for SVC.1001 and 1m spans".into(),
                        body: "Distributed query using 分散キャッシュ and 索引 lookup with concurrent locking.".into(),
                        base_op_id: String::new(),
                        pattern_key: "analytics.demo.series".into(),
                        component: "analytics".into(),
                        kind: "workflow".into(),
                        stage: "implementation".into(),
                        actionability: "required".into(),
                        recurrence_count: 1,
                        last_updated_at: now_utc_rfc3339(),
                        last_confirmed_at: None,
                        verification_status: "verified".into(),
                        provenance: Value::Object(Default::default()),
                    },
                    OpPayload::MemorySetAdd {
                        memory_id: child_id.clone(),
                        field: MemorySetField::RelatedSymbols,
                        value: "SVC.1001".into(),
                    },
                    OpPayload::MemorySetAdd {
                        memory_id: child_id.clone(),
                        field: MemorySetField::Aliases,
                        value: "分散キャッシュ索引".into(),
                    },
                    OpPayload::EdgeAdd {
                        src_id: "telemetry.root".into(),
                        kind: EdgeKind::LoadNext,
                        dst_id: "analytics.demo-series".into(),
                    },
                ],
            )
            .unwrap();

        let retriever = WhiteBoxRetriever::new(&store);

        // 1. Graph-first init_set navigate (depth=0)
        let nav0 = retriever.navigate(NavigateRequest::default()).unwrap();
        assert_eq!(nav0.nodes.len(), 1);
        assert_eq!(nav0.nodes[0].key, "telemetry.root");
        assert_eq!(nav0.nodes[0].load_next, vec!["analytics.demo-series"]);

        // 2. Selective expand (depth=1)
        let nav1 = retriever
            .navigate(NavigateRequest {
                start_ids: vec!["telemetry.root".into()],
                depth: Some(1),
                trace_id: Some(nav0.trace_id.clone()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(nav1.nodes.len(), 2);

        // 3. Unicode CJK bigram search ("索引" + "分散")
        let loc_cjk = retriever
            .locate(LocateRequest {
                query: Some("索引 分散".into()),
                ..Default::default()
            })
            .unwrap();
        assert!(!loc_cjk.hits.is_empty());
        assert_eq!(loc_cjk.hits[0].key, "analytics.demo-series");
        assert_eq!(loc_cjk.hits[0].parents, vec!["telemetry.root"]);

        // 4. White-box diagnostics when one term has 0 docs -> relaxed fallback + exact term_doc_freq
        let loc_diag = retriever
            .locate(LocateRequest {
                query: Some("nonexistentterm lock".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(loc_diag.diagnostics.term_doc_freq.get("nonexistentterm"), Some(&0));
        assert_eq!(loc_diag.diagnostics.term_doc_freq.get("lock"), Some(&1));
        assert!(loc_diag.diagnostics.fallback_used);
        assert_eq!(loc_diag.hits[0].key, "analytics.demo-series");

        // 5. Exact symbol lookup
        let loc_sym = retriever
            .locate(LocateRequest {
                symbol: Some("SVC.1001".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(loc_sym.hits[0].key, "analytics.demo-series");
    }

    #[test]
    fn covers_all_navigate_locate_and_cross_entity_branches() {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let active_id = new_ulid();
        let inactive_id = new_ulid();
        let ws_id = new_ulid();
        let ref1_id = new_ulid();
        let ref2_id = new_ulid();
        let lrn1_id = new_ulid();
        let lrn2_id = new_ulid();

        store
            .commit_ops(
                ActorRef::default(),
                None,
                vec![
                    OpPayload::MemoryUpsert {
                        id: active_id.clone(),
                        key: "mem.alpha".into(),
                        name: "mem-alpha".into(),
                        title: "Alpha Rule".into(),
                        layer: "detailed".into(),
                        status: "active".into(),
                        is_init: true,
                        freshness_profile: "workflow".into(),
                        description: "Primary workflow rule".into(),
                        body: "Detailed alpha body text".into(),
                        base_op_id: String::new(),
                        pattern_key: "alpha.pattern".into(),
                        component: "core".into(),
                        kind: "workflow".into(),
                        stage: "design".into(),
                        actionability: "advisory".into(),
                        recurrence_count: 1,
                        last_updated_at: now_utc_rfc3339(),
                        last_confirmed_at: None,
                        verification_status: "verified".into(),
                        provenance: Value::Object(Default::default()),
                    },
                    OpPayload::MemoryUpsert {
                        id: inactive_id.clone(),
                        key: "mem.archived".into(),
                        name: "mem-archived".into(),
                        title: "Archived Rule".into(),
                        layer: "detailed".into(),
                        status: "archived".into(),
                        is_init: false,
                        freshness_profile: "workflow".into(),
                        description: "Archived alpha rule".into(),
                        body: "Archived alpha body".into(),
                        base_op_id: String::new(),
                        pattern_key: "alpha.pattern".into(),
                        component: "core".into(),
                        kind: "workflow".into(),
                        stage: "design".into(),
                        actionability: "advisory".into(),
                        recurrence_count: 1,
                        last_updated_at: now_utc_rfc3339(),
                        last_confirmed_at: None,
                        verification_status: "verified".into(),
                        provenance: Value::Object(Default::default()),
                    },
                    OpPayload::MemorySetAdd {
                        memory_id: active_id.clone(),
                        field: MemorySetField::RelatedFiles,
                        value: "src/engine/runner.rs".into(),
                    },
                    OpPayload::EdgeAdd {
                        src_id: "mem.alpha".into(),
                        kind: EdgeKind::GovernsAsset,
                        dst_id: "dataset://s3/series".into(),
                    },
                    OpPayload::EdgeAdd {
                        src_id: "mem.alpha".into(),
                        kind: EdgeKind::LoadNext,
                        dst_id: "mem.archived".into(),
                    },
                    OpPayload::EdgeAdd {
                        src_id: "mem.alpha".into(),
                        kind: EdgeKind::LoadNext,
                        dst_id: "mem.alpha".into(), // cycle for visited-guard coverage
                    },
                    OpPayload::EdgeAdd {
                        src_id: "mem.alpha".into(),
                        kind: EdgeKind::LoadNext,
                        dst_id: "mem.dangling".into(), // dangling child for resolve_key None coverage
                    },
                    OpPayload::WorkstreamUpsert {
                        id: ws_id.clone(),
                        slug: "latency-v2-audit".into(),
                        title: "Latency v2 Audit".into(),
                        status: "active".into(),
                        goal: "Audit latency_v2_unique variance checks".into(),
                        current_state: "Checking alpha and latency_v2_unique".into(),
                        cautions: vec![],
                        decisions: vec!["Keep latency_v2_unique strict".into()],
                        blockers: vec![],
                        open_questions: vec![],
                        next_steps: vec![],
                        touched_files: vec![],
                        provenance: Value::Object(Default::default()),
                        repo_refs: vec![],
                        canvas_layout: Value::Object(Default::default()),
                        timestamp: now_utc_rfc3339(),
                    },
                    OpPayload::WorkstreamAddRef {
                        ref_id: ref1_id,
                        workstream_id: ws_id.clone(),
                        name: "ref-with-desc.md".into(),
                        description: "latency_v2_unique ref description".into(),
                        kind: "reference".into(),
                        content_md: "body alpha".into(),
                        metadata: Value::Object(Default::default()),
                        timestamp: now_utc_rfc3339(),
                    },
                    OpPayload::WorkstreamAddRef {
                        ref_id: ref2_id,
                        workstream_id: ws_id.clone(),
                        name: "ref-no-desc.md".into(),
                        description: String::new(),
                        kind: "reference".into(),
                        content_md: "latency_v2_unique body only snippet".into(),
                        metadata: Value::Object(Default::default()),
                        timestamp: now_utc_rfc3339(),
                    },
                    OpPayload::LearningCapture {
                        id: lrn1_id,
                        external_dl_id: Some("DL-20260117-001".into()),
                        timestamp: now_utc_rfc3339(),
                        source_workstream_id: Some(ws_id.clone()),
                        source_slug: "latency-v2-audit".into(),
                        source_sections: "audit".into(),
                        learning_type: "observation".into(),
                        pattern_key: "latency_v2_unique".into(),
                        summary: String::new(),
                        details: "latency_v2_unique detailed evidence".into(),
                        why_reusable: "reusable".into(),
                        suggested_targets: vec![],
                        related_files: vec![],
                        see_also: String::new(),
                        status: "inbox".into(),
                        promoted_memory_ids: vec![],
                    },
                    OpPayload::LearningCapture {
                        id: lrn2_id,
                        external_dl_id: None,
                        timestamp: now_utc_rfc3339(),
                        source_workstream_id: Some(ws_id.clone()),
                        source_slug: "latency-v2-audit".into(),
                        source_sections: "audit".into(),
                        learning_type: "observation".into(),
                        pattern_key: "latency_v2_unique".into(),
                        summary: "latency_v2_unique alpha summary only".into(),
                        details: String::new(),
                        why_reusable: "reusable".into(),
                        suggested_targets: vec![],
                        related_files: vec![],
                        see_also: String::new(),
                        status: "inbox".into(),
                        promoted_memory_ids: vec![],
                    },
                ],
            )
            .unwrap();

        let retriever = WhiteBoxRetriever::new(&store);

        // Navigate with missing start_id -> empty nodes hint
        let nav_missing = retriever
            .navigate(NavigateRequest {
                start_ids: vec!["does.not.exist".into()],
                ..Default::default()
            })
            .unwrap();
        assert!(nav_missing.nodes.is_empty());
        assert_eq!(nav_missing.missing_start_ids, vec!["does.not.exist"]);
        assert!(nav_missing.next_hint.contains("No matching graph nodes"));

        // Navigate with duplicate start_ids + whitespace trace_id + inactive skip
        let nav_active_only = retriever
            .navigate(NavigateRequest {
                start_ids: vec!["mem.alpha".into(), "mem.alpha".into()],
                depth: Some(1),
                include_inactive: false,
                trace_id: Some("   ".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(nav_active_only.nodes.len(), 1);

        let nav_with_inactive = retriever
            .navigate(NavigateRequest {
                start_ids: vec!["mem.alpha".into()],
                depth: Some(1),
                include_inactive: true,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(nav_with_inactive.nodes.len(), 2);

        // Exact metadata lookups: misses + hits + reverse suffix + empty-token query + duplicate reason dedup
        let loc_misses = retriever
            .locate(LocateRequest {
                pattern_key: Some("no.such.pattern".into()),
                file: Some("no/such/file.rs".into()),
                symbol: Some("NO_SUCH_SYM".into()),
                asset_uri: Some("dataset://none/none".into()),
                query: Some("!!!".into()),
                trace_id: Some("trc_custom".into()),
                ..Default::default()
            })
            .unwrap();
        assert!(loc_misses.hits.is_empty());
        assert_eq!(loc_misses.trace_id, "trc_custom");

        // lower.ends_with(indexed_file) branch
        let loc_rev_suffix = retriever
            .locate(LocateRequest {
                file: Some("/abs/repo/src/engine/runner.rs".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(loc_rev_suffix.hits[0].key, "mem.alpha");

        // Explicit individual scopes: workstreams, workstream_refs alias, learnings, memories-only (no cross-entity)
        let loc_mem_only = retriever
            .locate(LocateRequest {
                query: Some("alpha".into()),
                scopes: vec!["memories".into()],
                ..Default::default()
            })
            .unwrap();
        assert!(!loc_mem_only.hits.is_empty());
        assert!(loc_mem_only.related_evidence.is_empty());

        // Explicit individual scopes WITH memory hits (so auto_cross == false, covering each false branch)
        let loc_alpha_ws = retriever
            .locate(LocateRequest {
                query: Some("alpha".into()),
                scopes: vec!["workstreams".into()],
                ..Default::default()
            })
            .unwrap();
        assert!(!loc_alpha_ws.hits.is_empty());
        assert!(loc_alpha_ws.related_evidence.iter().all(|e| e.entity_type == "workstream"));

        let loc_alpha_refs = retriever
            .locate(LocateRequest {
                query: Some("alpha".into()),
                scopes: vec!["refs".into()],
                ..Default::default()
            })
            .unwrap();
        assert!(loc_alpha_refs.related_evidence.iter().all(|e| e.entity_type == "workstream_ref"));

        let loc_alpha_lrns = retriever
            .locate(LocateRequest {
                query: Some("alpha".into()),
                scopes: vec!["learnings".into()],
                ..Default::default()
            })
            .unwrap();
        assert!(loc_alpha_lrns.related_evidence.iter().all(|e| e.entity_type == "learning"));

        let loc_refs_alias = retriever
            .locate(LocateRequest {
                query: Some("latency_v2_unique".into()),
                scopes: vec!["workstream_refs".into()],
                ..Default::default()
            })
            .unwrap();
        assert!(loc_refs_alias.related_evidence.iter().any(|e| e.entity_type == "workstream_ref"));

        // Exact metadata lookups: pattern_key, exact file, suffix file, asset_uri, limit truncation, inactive filter
        let loc_exact = retriever
            .locate(LocateRequest {
                pattern_key: Some("alpha.pattern".into()),
                file: Some("src/engine/runner.rs".into()),
                asset_uri: Some("dataset://s3/series".into()),
                include_inactive: true,
                limit: Some(1),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(loc_exact.hits.len(), 1);
        assert_eq!(loc_exact.hits[0].key, "mem.alpha");

        let loc_suffix = retriever
            .locate(LocateRequest {
                file: Some("runner.rs".into()),
                include_inactive: false,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(loc_suffix.hits[0].key, "mem.alpha");

        // Zero hits with no query terms -> empty zero_terms branch
        let loc_empty = retriever.locate(LocateRequest::default()).unwrap();
        assert!(loc_empty.hits.is_empty());
        assert!(loc_empty.diagnostics.hint.contains("Zero hits. Call memory_navigate"));

        // Zero hits with 0-doc term everywhere -> zero_terms branch
        let loc_none = retriever
            .locate(LocateRequest {
                query: Some("totally_missing_xyz999".into()),
                ..Default::default()
            })
            .unwrap();
        assert!(loc_none.hits.is_empty());
        assert!(loc_none.related_evidence.is_empty());
        assert!(loc_none.diagnostics.hint.contains("Terms with 0 matching docs"));

        // 0 memory hits + automatic cross-entity fallback with multi-term OR relaxation across ws/refs/learnings
        let loc_cross_or = retriever
            .locate(LocateRequest {
                query: Some("latency_v2_unique nonexistent_extra_token".into()),
                ..Default::default()
            })
            .unwrap();
        assert!(loc_cross_or.hits.is_empty());
        assert!(loc_cross_or.related_evidence.len() >= 4);
        assert!(loc_cross_or.diagnostics.hint.contains("cross-entity match"));

        // Both memory hits AND explicit scopes=["all"] -> combined hint branch
        let loc_combined = retriever
            .locate(LocateRequest {
                query: Some("alpha".into()),
                scopes: vec!["all".into()],
                ..Default::default()
            })
            .unwrap();
        assert!(!loc_combined.hits.is_empty());
        assert!(!loc_combined.related_evidence.is_empty());
        assert!(loc_combined.diagnostics.hint.contains("memory hit(s) and"));

        // Explicit individual scopes: workstreams, refs, learnings
        let loc_ws = retriever
            .locate(LocateRequest {
                query: Some("latency_v2_unique".into()),
                scopes: vec!["workstreams".into()],
                ..Default::default()
            })
            .unwrap();
        assert!(loc_ws.related_evidence.iter().any(|e| e.entity_type == "workstream"));

        let loc_refs = retriever
            .locate(LocateRequest {
                query: Some("latency_v2_unique".into()),
                scopes: vec!["refs".into()],
                ..Default::default()
            })
            .unwrap();
        assert!(loc_refs.related_evidence.iter().any(|e| e.entity_type == "workstream_ref"));

        let loc_lrns = retriever
            .locate(LocateRequest {
                query: Some("latency_v2_unique".into()),
                scopes: vec!["learnings".into()],
                ..Default::default()
            })
            .unwrap();
        assert!(loc_lrns.related_evidence.iter().any(|e| e.entity_type == "learning"));

        // Verify FTS query helpers propagate SQL errors cleanly when schema is absent
        let empty_db = rusqlite::Connection::open_in_memory().unwrap();
        let empty_terms: Vec<String> = vec!["a".into()];
        assert!(run_fts_query(&empty_db, "\"a\"", &ScopeFilter::All, false, None, None, 5).is_err());
        assert!(
            search_workstreams_fts(&empty_db, "\"a\"", "\"a\"", &empty_terms, &ScopeFilter::All, 5)
                .is_err()
        );
        assert!(search_workstream_refs_fts(
            &empty_db,
            "\"a\"",
            "\"a\"",
            &empty_terms,
            &ScopeFilter::All,
            5
        )
        .is_err());
        assert!(
            search_learnings_fts(&empty_db, "\"a\"", "\"a\"", &empty_terms, &ScopeFilter::All, 5)
                .is_err()
        );
        assert!(search_transcript_turns_fts(&empty_db, "\"a\"", "\"a\"", None, 5).is_err());
        assert!(search_transcript_turns_fts(&empty_db, "\"a\"", "\"a\"", Some("s1"), 5).is_err());

        // KWIC snippet helper covers primary match (with prefix/suffix), fallback match, and default truncation
        let long_body = format!("{} target_needle_xyz {}", "intro ".repeat(30), "outro ".repeat(30));
        let kwic_mid = extract_kwic_snippet(
            &long_body,
            "fallback goal",
            &["a".into(), "target_needle_xyz".into()],
            60,
        );
        assert!(kwic_mid.starts_with('…') && kwic_mid.ends_with('…'));
        assert!(kwic_mid.contains("target_needle_xyz"));
        let kwic_fb = extract_kwic_snippet(
            "no match here",
            "goal mentions fallback_hit_key clearly",
            &["fallback_hit_key".into()],
            60,
        );
        assert!(kwic_fb.contains("fallback_hit_key"));
        assert_eq!(
            extract_kwic_snippet("primary text", "fallback text", &["missing_xyz".into()], 60),
            "fallback text"
        );
        assert_eq!(
            extract_kwic_snippet("primary only", "   ", &["missing_xyz".into()], 60),
            "primary only"
        );

        // Two matching eval cases ensure search_eval_cases_catalog comparator sorts by score descending
        store
            .commit_ops(
                ActorRef::default(),
                None,
                vec![
                    OpPayload::EvalCaseUpsert {
                        id: "evl_sort_1".into(),
                        case_id: "eval-sort-one".into(),
                        suite: "memory-behavior".into(),
                        case_type: "behavior".into(),
                        status: "active".into(),
                        description: "First eval case".into(),
                        question: "How does worktree sorting work?".into(),
                        active_answer_id: "a1".into(),
                        current_answer: serde_json::json!({ "answer": "Use worktree" }),
                        answer_history: serde_json::json!([]),
                        evidence: serde_json::json!({}),
                        diagnostics: serde_json::json!({}),
                        tags: vec!["sort".into()],
                        timestamp: now_utc_rfc3339(),
                    },
                    OpPayload::EvalCaseUpsert {
                        id: "evl_sort_2".into(),
                        case_id: "eval-sort-two".into(),
                        suite: "memory-behavior".into(),
                        case_type: "behavior".into(),
                        status: "active".into(),
                        description: "Second eval case with standalone worktree".into(),
                        question: "How does standalone worktree sorting work?".into(),
                        active_answer_id: "a2".into(),
                        current_answer: serde_json::json!({ "answer": "Use standalone worktree" }),
                        answer_history: serde_json::json!([]),
                        evidence: serde_json::json!({}),
                        diagnostics: serde_json::json!({}),
                        tags: vec!["sort".into()],
                        timestamp: now_utc_rfc3339(),
                    },
                ],
            )
            .unwrap();
        let eval_hits = search_eval_cases_catalog(
            &store,
            &["standalone".into(), "worktree".into()],
            &ScopeFilter::All,
            5,
        );
        assert_eq!(eval_hits.len(), 2);
        assert_eq!(eval_hits[0].title, "eval-sort-two");
    }

    #[test]
    fn scoped_navigation_and_cross_scope_zero_hit_hint() {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let now = now_utc_rfc3339();
        for (id, scope, key, desc) in [
            ("m_pers", "personal", "personal.rule", "Global personal proxy rule"),
            ("m_pa", "project:alpha", "alpha.secret", "Alpha unique_alpha_token_42 rule"),
            ("m_pb", "project:beta", "beta.rule", "Beta specific beta_only_token"),
        ] {
            store
                .commit_ops(
                    ActorRef::default(),
                    Some(scope),
                    vec![OpPayload::MemoryUpsert {
                        id: id.into(),
                        key: key.into(),
                        name: key.into(),
                        title: key.into(),
                        layer: "abstract".into(),
                        status: "active".into(),
                        is_init: true,
                        freshness_profile: "conceptual".into(),
                        description: desc.into(),
                        body: desc.into(),
                        base_op_id: String::new(),
                        pattern_key: String::new(),
                        component: String::new(),
                        kind: "rule".into(),
                        stage: String::new(),
                        actionability: "high".into(),
                        recurrence_count: 1,
                        last_updated_at: now.clone(),
                        last_confirmed_at: Some(now.clone()),
                        verification_status: "verified".into(),
                        provenance: json!({}),
                    }],
                )
                .unwrap();
        }
        let retriever = WhiteBoxRetriever::new(&store);
        let beta_layered = ScopeFilter::Layered {
            project: "project:beta".into(),
        };

        // Layered navigate in project:beta sees personal + project:beta, NEVER project:alpha
        let nav = retriever
            .navigate(NavigateRequest {
                scope: Some(beta_layered.clone()),
                ..Default::default()
            })
            .unwrap();
        let keys: Vec<&str> = nav.nodes.iter().map(|n| n.key.as_str()).collect();
        assert!(keys.contains(&"personal.rule"));
        assert!(keys.contains(&"beta.rule"));
        assert!(!keys.contains(&"alpha.secret"));

        // Explicit start_id from out-of-scope project:alpha is filtered out
        let nav_oob = retriever
            .navigate(NavigateRequest {
                start_ids: vec!["alpha.secret".into()],
                scope: Some(beta_layered.clone()),
                ..Default::default()
            })
            .unwrap();
        assert!(nav_oob.nodes.is_empty());

        // Locate alpha token while scoped to project:beta -> 0 hits + cross-scope count hint!
        let loc_hint = retriever
            .locate(LocateRequest {
                query: Some("unique_alpha_token_42".into()),
                scope: Some(beta_layered.clone()),
                ..Default::default()
            })
            .unwrap();
        assert!(loc_hint.hits.is_empty());
        assert_eq!(
            loc_hint.diagnostics.other_scope_matches.get("project:alpha"),
            Some(&1)
        );
        assert!(loc_hint.diagnostics.hint.contains("project:alpha"));

        // Locate with ScopeFilter::All finds alpha.secret cleanly and clears other_scope_matches
        let loc_all = retriever
            .locate(LocateRequest {
                query: Some("unique_alpha_token_42".into()),
                scope: Some(ScopeFilter::All),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(loc_all.hits.len(), 1);
        assert_eq!(loc_all.hits[0].scope_id, "project:alpha");
        assert!(loc_all.diagnostics.other_scope_matches.is_empty());

        // Limit cap respected when multiple in-scope matches exist
        let loc_lim = retriever
            .locate(LocateRequest {
                query: Some("rule".into()),
                limit: Some(1),
                scope: Some(beta_layered),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(loc_lim.hits.len(), 1);
        assert!(loc_lim.diagnostics.other_scope_matches.is_empty());
    }

    #[test]
    fn cold_transcripts_are_strictly_isolated_unless_explicitly_opted_in() {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let tpath = dir.path().join("cold-session.jsonl");
        std::fs::write(
            &tpath,
            format!(
                "{}\n{}\n",
                json!({"role": "user", "content": "Hard rule: zebra_cold_token_99 only exists in cold archives", "timestamp": "2026-01-17T06:00:00Z"}),
                json!({"role": "assistant", "content": "Understood, confirmed zebra_cold_token_99 rule.", "timestamp": "2026-01-17T06:00:02Z"})
            ),
        )
        .unwrap();
        let rep = store
            .ingest_transcript_file(
                &tpath,
                "generic",
                Some("ses_cold_1"),
                None,
                "/repo",
                "/repo",
                ActorRef::default(),
            )
            .unwrap();
        assert_eq!(rep.new_turns, 2);

        let retriever = WhiteBoxRetriever::new(&store);

        // 1. Default locate (empty scopes) MUST NOT return transcript turns (even when memory hits = 0!)
        let loc_default = retriever
            .locate(LocateRequest {
                query: Some("zebra_cold_token_99".into()),
                ..Default::default()
            })
            .unwrap();
        assert!(loc_default.hits.is_empty());
        assert!(loc_default.related_evidence.is_empty());

        // 2. scopes=["all"] MUST ALSO NOT return transcript turns!
        let loc_all = retriever
            .locate(LocateRequest {
                query: Some("zebra_cold_token_99".into()),
                scopes: vec!["all".into()],
                ..Default::default()
            })
            .unwrap();
        assert!(loc_all.related_evidence.is_empty());

        // 3. Explicit scopes=["transcripts"] DOES return transcript turns (and supports OR fallback)
        let loc_optin = retriever
            .locate(LocateRequest {
                query: Some("zebra_cold_token_99 nonexistent_word_xyz".into()),
                scopes: vec!["transcripts".into()],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(loc_optin.related_evidence.len(), 2);
        assert_eq!(loc_optin.related_evidence[0].entity_type, "transcript_turn");
        assert!(loc_optin.related_evidence[0].id.starts_with("ses_cold_1#"));

        // 4. Direct helper: empty query -> empty vec; filtered by session_id -> matches; wrong session -> empty
        assert!(search_transcript_turns(&store, "   ", None, 10)
            .unwrap()
            .is_empty());
        let direct_filtered =
            search_transcript_turns(&store, "zebra_cold_token_99", Some("ses_cold_1"), 10).unwrap();
        assert_eq!(direct_filtered.len(), 2);
        let wrong_sess =
            search_transcript_turns(&store, "zebra_cold_token_99", Some("ses_other"), 10).unwrap();
        assert!(wrong_sess.is_empty());
    }

    #[test]
    fn locate_surfaces_asset_catalog_descriptors_across_aliases_and_entities() {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let now = now_utc_rfc3339();
        store
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![
                    OpPayload::AssetUpsert {
                        id: "ast_metrics".into(),
                        uri: "dataset://telemetry/eu-1m-spans".into(),
                        title: "1-Min Telemetry Series Collection".into(),
                        description: "Minute-level telemetry series".into(),
                        kind: "parquet_dataset".into(),
                        storage_mode: "external".into(),
                        source_url: "s3://telemetry/eu-1m/".into(),
                        mount_name: "s3:telemetry".into(),
                        remote_prefix: "eu-1m/".into(),
                        local_blob_sha256: String::new(),
                        mime_type: "application/vnd.apache.parquet".into(),
                        byte_size: 4096,
                        object_count: 5000,
                        etag: "e1".into(),
                        schema: json!({"cols": ["ts", "p99_ms"]}),
                        descriptor: kernel_core::models::AssetDescriptor {
                            granularity: "collection".into(),
                            catalog_status: "described".into(),
                            when_to_use: "Use for 1min rolling benchmark queries".into(),
                            not_for: "Do not use for raw archive replay".into(),
                            aliases: vec!["metrics-1m".into(), "span_norm".into()],
                            entities: vec!["SVC.1001".into()],
                            access_recipe: "query_sql on eu_spans".into(),
                            coverage: "2020..2026".into(),
                            virtual_path: "Telemetry/Span Data".into(),
                        },
                        current_version: "v1".into(),
                        tags: vec!["telemetry".into()],
                        derived_from: vec![],
                        provenance: json!({}),
                        verification_status: "verified".into(),
                        timestamp: now.clone(),
                    },
                    OpPayload::AssetUpsert {
                        id: "ast_plain".into(),
                        uri: "file://local/edge-notes.md".into(),
                        title: "Edge Raw Notes".into(),
                        description: "Edge cache rollout raw notes".into(),
                        kind: "raw_blob".into(),
                        storage_mode: "external".into(),
                        source_url: "file:///tmp/edge.md".into(),
                        mount_name: "local_fs".into(),
                        remote_prefix: "/tmp/edge.md".into(),
                        local_blob_sha256: String::new(),
                        mime_type: "text/markdown".into(),
                        byte_size: 512,
                        object_count: 1,
                        etag: String::new(),
                        schema: json!({}),
                        descriptor: Default::default(),
                        current_version: "v1".into(),
                        tags: vec!["edge".into()],
                        derived_from: vec![],
                        provenance: json!({}),
                        verification_status: "verified".into(),
                        timestamp: now,
                    },
                ],
            )
            .unwrap();

        let retriever = WhiteBoxRetriever::new(&store);
        // Explicit scopes=["assets"] finds described collection via alias/entity & plain artifact via description
        let res = retriever
            .locate(LocateRequest {
                query: Some("span_norm edge".into()),
                scopes: vec!["assets".into()],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.related_evidence.len(), 2);
        assert!(res
            .related_evidence
            .iter()
            .any(|h| h.entity_type == "asset" && h.id == "dataset://telemetry/eu-1m-spans"));
        assert!(res
            .related_evidence
            .iter()
            .any(|h| h.entity_type == "asset" && h.id == "file://local/edge-notes.md"));

        // Narrow query exercises non-matching asset skip path
        let res_narrow = retriever
            .locate(LocateRequest {
                query: Some("SVC.1001".into()),
                scopes: vec!["assets".into()],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res_narrow.related_evidence.len(), 1);
        assert_eq!(res_narrow.related_evidence[0].id, "dataset://telemetry/eu-1m-spans");

        // Time-window filtering across memories & cross-entity hits
        store
            .commit_ops(
                ActorRef::default(),
                None,
                vec![
                    OpPayload::MemoryUpsert {
                        id: new_ulid(),
                        key: "daily.old-cache-rule".into(),
                        name: "old-cache-rule".into(),
                        title: "Old Cache Rule".into(),
                        layer: "detailed".into(),
                        status: "active".into(),
                        is_init: false,
                        freshness_profile: "workflow".into(),
                        description: "cache window rule".into(),
                        body: "cache window body".into(),
                        pattern_key: String::new(),
                        component: String::new(),
                        kind: String::new(),
                        stage: String::new(),
                        actionability: String::new(),
                        recurrence_count: 1,
                        verification_status: "verified".into(),
                        provenance: json!({}),
                        base_op_id: String::new(),
                        last_updated_at: "2026-01-06T10:00:00Z".into(),
                        last_confirmed_at: None,
                    },
                    OpPayload::MemoryUpsert {
                        id: new_ulid(),
                        key: "daily.wed-cache-rule".into(),
                        name: "wed-cache-rule".into(),
                        title: "Wednesday Cache Rule".into(),
                        layer: "detailed".into(),
                        status: "active".into(),
                        is_init: false,
                        freshness_profile: "workflow".into(),
                        description: "cache window rule".into(),
                        body: "cache window body".into(),
                        pattern_key: String::new(),
                        component: String::new(),
                        kind: String::new(),
                        stage: String::new(),
                        actionability: String::new(),
                        recurrence_count: 1,
                        verification_status: "verified".into(),
                        provenance: json!({}),
                        base_op_id: String::new(),
                        last_updated_at: "2026-01-14T10:00:00Z".into(),
                        last_confirmed_at: None,
                    },
                ],
            )
            .unwrap();

        let win_res = retriever
            .locate(LocateRequest {
                query: Some("cache window".into()),
                scopes: vec!["all".into()],
                from_ts: Some("2026-01-14T00:00:00Z".into()),
                to_ts: Some("2026-01-15T00:00:00Z".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(win_res.hits.len(), 1);
        assert_eq!(win_res.hits[0].key, "daily.wed-cache-rule");
        // Exercise cross-entity `related_evidence.retain` window filter
        let cross_win = retriever
            .locate(LocateRequest {
                query: Some("span_norm".into()),
                scopes: vec!["assets".into()],
                from_ts: Some("2020-01-01T00:00:00Z".into()),
                to_ts: Some("2099-01-01T00:00:00Z".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(cross_win.related_evidence.len(), 1);
        assert!(!ts_in_window("", Some("2026-01-14T00:00:00Z"), None));
        assert!(ts_in_window("2026-01-14", Some("2026-01-14T00:00:00Z"), Some("2026-01-15T00:00:00Z")));
        assert!(ts_in_window("2026-01-14T12:00:00Z", Some("2026-01-14T00:00:00Z"), None));
        assert!(ts_in_window("2026-01-14T12:00:00Z", None, Some("2026-01-15T00:00:00Z")));
        assert!(!ts_in_window("2026-01-16T00:00:00Z", Some("2026-01-14T00:00:00Z"), Some("2026-01-15T00:00:00Z")));

        // Activation cold-tail navigate hint (>12 nodes with cold depth>0 children) & locate boost/tie-break
        let mut ops = vec![OpPayload::MemoryUpsert {
            id: new_ulid(),
            key: "act.router".into(),
            name: "router".into(),
            title: "Activation Router".into(),
            layer: "abstract".into(),
            status: "active".into(),
            is_init: true,
            freshness_profile: "conceptual".into(),
            description: "router".into(),
            body: "router".into(),
            pattern_key: String::new(),
            component: String::new(),
            kind: String::new(),
            stage: String::new(),
            actionability: String::new(),
            recurrence_count: 1,
            verification_status: "verified".into(),
            provenance: json!({}),
            base_op_id: String::new(),
            last_updated_at: "2020-01-01T00:00:00Z".into(),
            last_confirmed_at: None,
        }];
        for idx in 0..13 {
            let ck = format!("act.child-{:02}", idx);
            let ts = if idx == 12 {
                now_utc_rfc3339()
            } else {
                "2020-01-01T00:00:00Z".to_string()
            };
            ops.push(OpPayload::MemoryUpsert {
                id: new_ulid(),
                key: ck.clone(),
                name: ck.clone(),
                title: format!("Activation Child {}", idx),
                layer: "detailed".into(),
                status: "active".into(),
                is_init: false,
                freshness_profile: "conceptual".into(),
                description: "identical activation keyword".into(),
                body: "identical activation keyword".into(),
                pattern_key: String::new(),
                component: String::new(),
                kind: String::new(),
                stage: String::new(),
                actionability: String::new(),
                recurrence_count: 1,
                verification_status: "verified".into(),
                provenance: json!({}),
                base_op_id: String::new(),
                last_updated_at: ts,
                last_confirmed_at: None,
            });
            ops.push(OpPayload::EdgeAdd {
                src_id: "act.router".into(),
                kind: EdgeKind::LoadNext,
                dst_id: ck,
            });
        }
        store.commit_ops(ActorRef::default(), None, ops).unwrap();
        // Reset cold children's energy from EdgeAdd's current HLC pulse by applying an old stale pulse
        let mut stale_ops = Vec::new();
        for idx in 0..12 {
            stale_ops.push(OpPayload::RecallTraceUpsert {
                trace_id: format!("trc_cold_{}", idx),
                session_id: None,
                question: String::new(),
                step: Some(json!({"kind": "locate", "hits": [format!("act.child-{:02}", idx)]})),
                outcome: Some("stale".into()),
                notes: None,
                missing_target: None,
                timestamp: now_utc_rfc3339(),
            });
        }
        store.commit_ops(ActorRef::default(), None, stale_ops).unwrap();

        let nav_cold = retriever
            .navigate(NavigateRequest {
                start_ids: vec!["act.router".into()],
                depth: Some(1),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(nav_cold.nodes.len(), 14);
        assert_eq!(nav_cold.nodes[1].key, "act.child-12");
        assert!(nav_cold
            .next_hint
            .contains("cold low-activation child node(s) ranked at tail"));

        let loc_boost = retriever
            .locate(LocateRequest {
                query: Some("identical activation".into()),
                limit: Some(5),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(loc_boost.hits[0].key, "act.child-12");
        assert!(loc_boost.hits[0]
            .match_reasons
            .iter()
            .any(|r| r.starts_with("activation boost")));
        assert_eq!(loc_boost.hits[0].governing_routers[0].key, "act.router");

        // Add more children (> 20) + an archived child + a superseded child to verify
        // folded_cold_count, --all (include_all_children), and superseded_by locate warning.
        let mut fold_ops = Vec::new();
        for idx in 13..25 {
            let key = format!("act.child-{:02}", idx);
            fold_ops.push(OpPayload::MemoryUpsert {
                id: format!("id_act_{}", idx),
                key: key.clone(),
                name: key.clone(),
                title: key.clone(),
                layer: "detailed".into(),
                status: if idx == 24 { "archived".into() } else { "active".into() },
                is_init: false,
                freshness_profile: "workflow".into(),
                description: "identical activation keyword".into(),
                body: "identical activation keyword".into(),
                base_op_id: String::new(),
                pattern_key: String::new(),
                component: String::new(),
                kind: String::new(),
                stage: String::new(),
                actionability: String::new(),
                recurrence_count: 1,
                last_updated_at: now_utc_rfc3339(),
                last_confirmed_at: None,
                verification_status: "verified".into(),
                provenance: json!({}),
            });
            fold_ops.push(OpPayload::EdgeAdd {
                src_id: "act.router".into(),
                kind: EdgeKind::LoadNext,
                dst_id: key,
            });
        }
        fold_ops.push(OpPayload::EdgeAdd {
            src_id: "act.child-12".into(),
            kind: EdgeKind::Supersedes,
            dst_id: "act.child-00".into(),
        });
        store.commit_ops(ActorRef::default(), None, fold_ops).unwrap();

        let nav_folded = retriever
            .navigate(NavigateRequest {
                start_ids: vec!["act.router".into()],
                depth: Some(1),
                include_all_children: false,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(nav_folded.nodes.len(), 21); // 1 router + 20 active children
        assert_eq!(nav_folded.folded_cold_count, 4); // 24 active children - 20 = 4 folded (idx 24 archived skipped)
        assert!(nav_folded.next_hint.contains("folded; pass `--all`"));

        let nav_all = retriever
            .navigate(NavigateRequest {
                start_ids: vec!["act.router".into()],
                depth: Some(1),
                include_all_children: true,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(nav_all.nodes.len(), 25); // 1 router + all 24 active children
        assert_eq!(nav_all.folded_cold_count, 0);

        // Cold `abstract` sub-routers sort ahead of hotter `detailed` leaves and are NEVER folded
        // even when a router has >20 abstract sub-routers + detailed leaves!
        let mut router_prio_ops = Vec::new();
        for r_idx in 0..21 {
            let r_key = format!("act.sub-router-{:02}", r_idx);
            router_prio_ops.push(OpPayload::MemoryUpsert {
                id: format!("id_sub_r_{}", r_idx),
                key: r_key.clone(),
                name: r_key.clone(),
                title: r_key.clone(),
                layer: "abstract".into(),
                status: "active".into(),
                is_init: false,
                freshness_profile: "conceptual".into(),
                description: "cold structural sub-router".into(),
                body: String::new(),
                base_op_id: String::new(),
                pattern_key: String::new(),
                component: String::new(),
                kind: String::new(),
                stage: String::new(),
                actionability: String::new(),
                recurrence_count: 1,
                last_updated_at: "2020-01-01T00:00:00Z".into(),
                last_confirmed_at: None,
                verification_status: "verified".into(),
                provenance: json!({}),
            });
            router_prio_ops.push(OpPayload::EdgeAdd {
                src_id: "act.router".into(),
                kind: EdgeKind::LoadNext,
                dst_id: r_key,
            });
        }
        store
            .commit_ops(ActorRef::default(), None, router_prio_ops)
            .unwrap();
        let nav_routers_kept = retriever
            .navigate(NavigateRequest {
                start_ids: vec!["act.router".into()],
                depth: Some(1),
                include_all_children: false,
                ..Default::default()
            })
            .unwrap();
        // 1 root + all 21 abstract sub-routers expanded; all 24 detailed leaves folded!
        assert_eq!(nav_routers_kept.nodes.len(), 22);
        assert_eq!(nav_routers_kept.nodes[1].layer, "abstract");
        assert_eq!(nav_routers_kept.folded_cold_count, 24);

        let loc_sup = retriever
            .locate(LocateRequest {
                query: Some("identical activation".into()),
                limit: Some(30),
                ..Default::default()
            })
            .unwrap();
        let sup_hit = loc_sup.hits.iter().find(|h| h.key == "act.child-00").unwrap();
        assert_eq!(sup_hit.superseded_by, vec!["act.child-12"]);
        assert!(sup_hit.match_reasons[0].starts_with("WARNING: superseded by act.child-12"));
    }

    #[test]
    fn locate_surfaces_todos_by_exact_id_and_keywords() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        store
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![
                    OpPayload::WorkstreamUpsert {
                        id: "ws_fetch_batch_1".into(),
                        slug: "checkout-api-perf".into(),
                        title: "Checkout API Perf".into(),
                        goal: "Eliminate serial RPC overhead".into(),
                        status: "active".into(),
                        current_state: "Investigating".into(),
                        decisions: vec![],
                        blockers: vec![],
                        next_steps: vec![],
                        open_questions: vec![],
                        cautions: vec![],
                        repo_refs: vec![],
                        touched_files: vec![],
                        canvas_layout: json!({}),
                        provenance: json!({}),
                        timestamp: "2026-01-27T00:00:00Z".into(),
                    },
                    // 1. Both description + blocker_reason + linked workstream
                    OpPayload::TodoUpsert {
                        id: "tod_01DEMO00000000000000000001".into(),
                        workstream_id: Some("ws_fetch_batch_1".into()),
                        title: "checkout_api BatchFetch parallel read bottlenecks".into(),
                        description: "Fix serial FetchProfile RPC and cold connection setup".into(),
                        status: "blocked".into(),
                        priority: 1,
                        due_at: None,
                        source: "agent".into(),
                        blocker_reason: "Waiting on edge cache repro".into(),
                        tags: vec!["perf".into(), "api".into()],
                        attachments: vec![],
                        timestamp: "2026-01-29T06:00:00Z".into(),
                    },
                    // 2. Description only + standalone (no workstream)
                    OpPayload::TodoUpsert {
                        id: "tod_01DESC0NLY00000000000002".into(),
                        workstream_id: None,
                        title: "Benchmark parallel fetch throughput".into(),
                        description: "Compare BatchFetch latency across 16 workers".into(),
                        status: "open".into(),
                        priority: 2,
                        due_at: None,
                        source: "user".into(),
                        blocker_reason: String::new(),
                        tags: vec!["benchmark".into()],
                        attachments: vec![],
                        timestamp: "2026-01-28T00:00:00Z".into(),
                    },
                    // 3. Blocker reason only (empty description)
                    OpPayload::TodoUpsert {
                        id: "tod_01BLCK0NLY00000000000003".into(),
                        workstream_id: None,
                        title: "Verify BatchFetch memory ceiling".into(),
                        description: String::new(),
                        status: "blocked".into(),
                        priority: 2,
                        due_at: None,
                        source: "agent".into(),
                        blocker_reason: "Need multi-region BatchFetch fixture".into(),
                        tags: vec![],
                        attachments: vec![],
                        timestamp: "2026-01-27T00:00:00Z".into(),
                    },
                    // 4. Title only (neither description nor blocker_reason)
                    OpPayload::TodoUpsert {
                        id: "tod_01TITL0NLY00000000000004".into(),
                        workstream_id: None,
                        title: "Archive BatchFetch notes".into(),
                        description: String::new(),
                        status: "done".into(),
                        priority: 3,
                        due_at: None,
                        source: "user".into(),
                        blocker_reason: String::new(),
                        tags: vec![],
                        attachments: vec![],
                        timestamp: "2026-01-26T00:00:00Z".into(),
                    },
                    // 5. Unrelated todo (non-matching branch)
                    OpPayload::TodoUpsert {
                        id: "tod_01UNRELATE00000000000005".into(),
                        workstream_id: None,
                        title: "Rotate TLS certs".into(),
                        description: "Renew staging wildcard cert".into(),
                        status: "open".into(),
                        priority: 2,
                        due_at: None,
                        source: "user".into(),
                        blocker_reason: String::new(),
                        tags: vec!["ops".into()],
                        attachments: vec![],
                        timestamp: "2026-01-25T00:00:00Z".into(),
                    },
                ],
            )
            .unwrap();

        let retriever = WhiteBoxRetriever::new(&store);

        // 1. Exact tod_* ID lookup via default `all` scope returns todo ranked #1 with workstream_slug
        let by_id = retriever
            .locate(LocateRequest {
                query: Some("tod_01DEMO00000000000000000001".into()),
                scopes: vec!["all".into()],
                limit: Some(10),
                ..Default::default()
            })
            .unwrap();
        let hit = by_id
            .related_evidence
            .iter()
            .find(|e| e.entity_type == "todo" && e.id == "tod_01DEMO00000000000000000001")
            .expect("exact tod_* ID must match in locate(scopes=all)");
        assert_eq!(hit.workstream_slug, "checkout-api-perf");
        assert_eq!(hit.score, 100.0);
        assert!(hit.subtitle.contains("tod_01DEMO00000000000000000001"));
        assert!(hit.subtitle.contains("checkout-api-perf"));

        // 2. Explicit `todos` scope returns keyword matches sorted by score DESC then timestamp DESC
        let by_kw = retriever
            .locate(LocateRequest {
                query: Some("BatchFetch".into()),
                scopes: vec!["todos".into()],
                limit: Some(10),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(by_kw.related_evidence.len(), 4);
        assert!(by_kw.related_evidence.iter().all(|e| e.entity_type == "todo"));
        // Equal keyword score -> newer timestamp comes first
        assert_eq!(by_kw.related_evidence[0].id, "tod_01DEMO00000000000000000001");
        assert_eq!(by_kw.related_evidence[1].id, "tod_01DESC0NLY00000000000002");
        assert!(by_kw.related_evidence[1].subtitle.contains("personal"));
        assert_eq!(by_kw.related_evidence[2].id, "tod_01BLCK0NLY00000000000003");
        assert_eq!(by_kw.related_evidence[3].id, "tod_01TITL0NLY00000000000004");

        // 3. `todo` singular alias also works
        let by_singular = retriever
            .locate(LocateRequest {
                query: Some("wildcard cert".into()),
                scopes: vec!["todo".into()],
                limit: Some(10),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(by_singular.related_evidence.len(), 1);
        assert_eq!(by_singular.related_evidence[0].id, "tod_01UNRELATE00000000000005");
    }

    #[test]
    fn bm25_weights_align_after_unindexed_columns_and_stale_graph_never_panics() {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();

        // 1. Memory title/key match must outrank body-only match with properly aligned bm25 weights
        //    (include >= 4 background filler rows so corpus size N > 2*df and BM25 IDF is positive)
        let mut seed_ops = vec![
                    OpPayload::MemoryUpsert {
                        id: "mem_body_only".into(),
                        key: "notes.generic_alpha".into(),
                        name: "generic_alpha".into(),
                        title: "Generic Alpha Notes".into(),
                        layer: "detailed".into(),
                        status: "active".into(),
                        is_init: false,
                        freshness_profile: "conceptual".into(),
                        description: "Background archive".into(),
                        body: "Contains zephyrlattice once in body text only.".into(),
                        pattern_key: String::new(),
                        component: String::new(),
                        kind: String::new(),
                        stage: String::new(),
                        actionability: String::new(),
                        recurrence_count: 1,
                        provenance: json!({}),
                        base_op_id: String::new(),
                        verification_status: "verified".into(),
                        last_updated_at: "2026-02-12T00:00:00Z".into(),
                        last_confirmed_at: None,
                    },
                    OpPayload::MemoryUpsert {
                        id: "mem_title_hit".into(),
                        key: "notes.zephyrlattice_guide".into(),
                        name: "zephyrlattice_guide".into(),
                        title: "Zephyrlattice Guide".into(),
                        layer: "detailed".into(),
                        status: "active".into(),
                        is_init: false,
                        freshness_profile: "conceptual".into(),
                        description: "Dedicated reference".into(),
                        body: "Overview document.".into(),
                        pattern_key: String::new(),
                        component: String::new(),
                        kind: String::new(),
                        stage: String::new(),
                        actionability: String::new(),
                        recurrence_count: 1,
                        provenance: json!({}),
                        base_op_id: String::new(),
                        verification_status: "verified".into(),
                        last_updated_at: "2026-02-12T00:00:00Z".into(),
                        last_confirmed_at: None,
                    },
                    OpPayload::WorkstreamUpsert {
                        id: "ws_bm25".into(),
                        slug: "bm25-rank".into(),
                        title: "BM25 Rank".into(),
                        status: "active".into(),
                        goal: "Verify FTS5 bm25 weights".into(),
                        current_state: "Testing".into(),
                        cautions: vec![],
                        decisions: vec![],
                        blockers: vec![],
                        open_questions: vec![],
                        next_steps: vec![],
                        touched_files: vec![],
                        provenance: json!({}),
                        repo_refs: vec![],
                        canvas_layout: json!({}),
                        timestamp: "2026-02-12T00:00:00Z".into(),
                    },
                    OpPayload::WorkstreamAddRef {
                        ref_id: "ref_body".into(),
                        workstream_id: "ws_bm25".into(),
                        name: "misc-appendix.md".into(),
                        description: "General notes".into(),
                        kind: "reference".into(),
                        content_md: "Mentions metricflux inside a long body paragraph with extra filler words here.".into(),
                        metadata: json!({}),
                        timestamp: "2026-02-12T00:00:00Z".into(),
                    },
                    OpPayload::WorkstreamAddRef {
                        ref_id: "ref_name".into(),
                        workstream_id: "ws_bm25".into(),
                        name: "metricflux-spec.md".into(),
                        description: "Overview".into(),
                        kind: "reference".into(),
                        content_md: "Short summary.".into(),
                        metadata: json!({}),
                        timestamp: "2026-02-12T00:00:00Z".into(),
                    },
        ];
        for i in 0..4 {
            seed_ops.push(OpPayload::MemoryUpsert {
                id: format!("mem_bg_{i}"),
                key: format!("notes.bg_{i}"),
                name: format!("bg_{i}"),
                title: format!("Unrelated Background {i}"),
                layer: "detailed".into(),
                status: "active".into(),
                is_init: false,
                freshness_profile: "conceptual".into(),
                description: "Filler".into(),
                body: "Ordinary operational text without target token.".into(),
                pattern_key: String::new(),
                component: String::new(),
                kind: String::new(),
                stage: String::new(),
                actionability: String::new(),
                recurrence_count: 1,
                provenance: json!({}),
                base_op_id: String::new(),
                verification_status: "verified".into(),
                last_updated_at: "2026-02-12T00:00:00Z".into(),
                last_confirmed_at: None,
            });
            seed_ops.push(OpPayload::WorkstreamAddRef {
                ref_id: format!("ref_bg_{i}"),
                workstream_id: "ws_bm25".into(),
                name: format!("bg-{i}.md"),
                description: "Filler".into(),
                kind: "reference".into(),
                content_md: "Ordinary reference text.".into(),
                metadata: json!({}),
                timestamp: "2026-02-12T00:00:00Z".into(),
            });
        }
        store
            .commit_ops(ActorRef::default(), Some("personal"), seed_ops)
            .unwrap();

        let retriever = WhiteBoxRetriever::new(&store);
        let mem_res = retriever
            .locate(LocateRequest {
                query: Some("zephyrlattice".into()),
                limit: Some(5),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(mem_res.hits[0].key, "notes.zephyrlattice_guide");

        let ref_res = retriever
            .locate(LocateRequest {
                query: Some("metricflux".into()),
                scopes: vec!["refs".into()],
                limit: Some(5),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(ref_res.related_evidence[0].id, "ref_name");

        // 2. Stale FTS5+memories row missing from MemoryGraph snapshot must NOT panic!
        let rw = rusqlite::Connection::open(dir.path().join("cache/index.db")).unwrap();
        rw.execute(
            "INSERT INTO memories(id, scope_id, key, name, title, layer, status, is_init, freshness_profile, description, body, last_updated_at, revision, hlc_sort)
             VALUES ('mem_stale_missing_from_graph', 'personal', 'stale.key', 'stale', 'Stale', 'detailed', 'active', 0, 'conceptual', '', 'onlystalesentinel', '2026-02-12T00:00:00Z', 'rev_stale', '00000000000000000000-0000-rep')",
            [],
        )
        .unwrap();
        rw.execute(
            "INSERT INTO memories_fts(memory_id, key_tok, title_tok, pattern_tok, aliases_tok, symbols_tok, desc_tok, body_tok)
             VALUES ('mem_stale_missing_from_graph', 'stale', 'stale', '', '', '', '', 'onlystalesentinel')",
            [],
        )
        .unwrap();
        let stale_res = retriever
            .locate(LocateRequest {
                query: Some("onlystalesentinel".into()),
                limit: Some(5),
                ..Default::default()
            })
            .unwrap();
        assert!(stale_res.hits.is_empty());
    }

    #[test]
    fn fts_filters_scope_status_and_time_before_limit_and_reports_other_scope_matches() {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();

        // 45 high-ranked active docs in `project:noise` + 45 inactive docs in `project:target`
        // would monopolize an unfiltered LIMIT 40 FTS pool.
        let mut noise_ops = Vec::new();
        for i in 0..45 {
            noise_ops.push(OpPayload::MemoryUpsert {
                id: format!("mem_noise_{i:02}"),
                key: format!("noise.quasarflux_{i:02}"),
                name: format!("quasarflux_{i:02}"),
                title: format!("Quasarflux Quasarflux Noise {i:02}"),
                layer: "detailed".into(),
                status: "active".into(),
                is_init: false,
                freshness_profile: "conceptual".into(),
                description: "quasarflux quasarflux".into(),
                body: "quasarflux quasarflux quasarflux high rank noise".into(),
                pattern_key: String::new(),
                component: String::new(),
                kind: String::new(),
                stage: String::new(),
                actionability: String::new(),
                recurrence_count: 1,
                provenance: json!({}),
                base_op_id: String::new(),
                verification_status: "verified".into(),
                last_updated_at: "2026-02-10T10:00:00Z".into(),
                last_confirmed_at: None,
            });
        }
        store
            .commit_ops(ActorRef::default(), Some("project:noise"), noise_ops)
            .unwrap();

        let mut target_ops = Vec::new();
        for i in 0..45 {
            target_ops.push(OpPayload::MemoryUpsert {
                id: format!("mem_inact_{i:02}"),
                key: format!("target.inactive_{i:02}"),
                name: format!("inactive_{i:02}"),
                title: format!("Quasarflux Deprecated {i:02}"),
                layer: "detailed".into(),
                status: "deprecated".into(),
                is_init: false,
                freshness_profile: "conceptual".into(),
                description: "quasarflux quasarflux".into(),
                body: "quasarflux deprecated entry".into(),
                pattern_key: if i == 0 { "pat.scope.shared".into() } else { String::new() },
                component: String::new(),
                kind: String::new(),
                stage: String::new(),
                actionability: String::new(),
                recurrence_count: 1,
                provenance: json!({}),
                base_op_id: String::new(),
                verification_status: "verified".into(),
                last_updated_at: "2026-02-10T10:00:00Z".into(),
                last_confirmed_at: None,
            });
        }
        target_ops.push(OpPayload::MemoryUpsert {
            id: "mem_target_old".into(),
            key: "target.quasarflux_old".into(),
            name: "quasarflux_old".into(),
            title: "Quasarflux Quasarflux Old".into(),
            layer: "detailed".into(),
            status: "active".into(),
            is_init: false,
            freshness_profile: "conceptual".into(),
            description: "quasarflux".into(),
            body: "quasarflux old".into(),
            pattern_key: "pat.scope.shared".into(),
            component: String::new(),
            kind: String::new(),
            stage: String::new(),
            actionability: String::new(),
            recurrence_count: 1,
            provenance: json!({}),
            base_op_id: String::new(),
            verification_status: "verified".into(),
            last_updated_at: "2026-01-01T00:00:00Z".into(),
            last_confirmed_at: None,
        });
        target_ops.push(OpPayload::MemoryUpsert {
            id: "mem_target_live".into(),
            key: "target.live_doc".into(),
            name: "live_doc".into(),
            title: "Live Target Doc".into(),
            layer: "detailed".into(),
            status: "active".into(),
            is_init: false,
            freshness_profile: "conceptual".into(),
            description: "single occurrence".into(),
            body: "Mentioning quasarflux once inside target scope.".into(),
            pattern_key: "pat.scope.shared".into(),
            component: String::new(),
            kind: String::new(),
            stage: String::new(),
            actionability: String::new(),
            recurrence_count: 1,
            provenance: json!({}),
            base_op_id: String::new(),
            verification_status: "verified".into(),
            last_updated_at: "2026-02-11".into(),
            last_confirmed_at: None,
        });
        store
            .commit_ops(ActorRef::default(), Some("project:target"), target_ops)
            .unwrap();

        let retriever = WhiteBoxRetriever::new(&store);
        let res = retriever
            .locate(LocateRequest {
                query: Some("quasarflux".into()),
                scope: Some(ScopeFilter::Exact { scope_id: "project:target".into() }),
                from_ts: Some("2026-02-05T00:00:00Z".into()),
                to_ts: Some("2026-02-15T00:00:00Z".into()),
                limit: Some(5),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.hits.len(), 1);
        assert_eq!(res.hits[0].key, "target.live_doc");

        // Multi-term OR fallback with 0 hits in project:empty MUST still populate other_scope_matches!
        let empty_res = retriever
            .locate(LocateRequest {
                query: Some("quasarflux nonexistenttermxyz".into()),
                scope: Some(ScopeFilter::Exact { scope_id: "project:empty".into() }),
                limit: Some(5),
                ..Default::default()
            })
            .unwrap();
        assert!(empty_res.hits.is_empty());
        assert_eq!(
            empty_res.diagnostics.other_scope_matches.get("project:noise"),
            Some(&45)
        );

        // Also cover include_inactive=true in FTS query AND post-ranking exact-field filters (inactive, out-of-window, out-of-scope)
        let inact_res = retriever
            .locate(LocateRequest {
                query: Some("quasarflux".into()),
                scope: Some(ScopeFilter::Exact { scope_id: "project:target".into() }),
                include_inactive: true,
                limit: Some(5),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(inact_res.hits.len(), 5);

        let pat_res = retriever
            .locate(LocateRequest {
                pattern_key: Some("pat.scope.shared".into()),
                scope: Some(ScopeFilter::Exact { scope_id: "project:empty".into() }),
                from_ts: Some("2026-02-05T00:00:00Z".into()),
                to_ts: Some("2026-02-15T00:00:00Z".into()),
                limit: Some(5),
                ..Default::default()
            })
            .unwrap();
        assert!(pat_res.hits.is_empty());
        assert_eq!(
            pat_res.diagnostics.other_scope_matches.get("project:target"),
            Some(&1)
        );

        // Single-term query matching 0 docs in any scope exercises fts_other.is_empty() with fts_or_expr == None
        let zero_everywhere = retriever
            .locate(LocateRequest {
                query: Some("totallymissingtermzzz".into()),
                scope: Some(ScopeFilter::Exact { scope_id: "project:empty".into() }),
                limit: Some(5),
                ..Default::default()
            })
            .unwrap();
        assert!(zero_everywhere.hits.is_empty());
        assert!(zero_everywhere.diagnostics.other_scope_matches.is_empty());
    }
}

fn ts_in_window(ts: &str, from_ts: Option<&str>, to_ts: Option<&str>) -> bool {
    if from_ts.is_none() && to_ts.is_none() {
        return true;
    }
    let trimmed = ts.trim();
    if trimmed.is_empty() {
        return false;
    }
    let owned;
    let cmp_ts = if trimmed.len() == 10 {
        owned = format!("{}T12:00:00Z", trimmed);
        owned.as_str()
    } else {
        trimmed
    };
    if let Some(f) = from_ts {
        if cmp_ts < f {
            return false;
        }
    }
    if let Some(t) = to_ts {
        if cmp_ts >= t {
            return false;
        }
    }
    true
}
