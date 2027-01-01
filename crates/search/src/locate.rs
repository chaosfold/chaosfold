use crate::fts::quote_fts_term;
use crate::locate_cross::{
    build_locate_hint, collect_cross_entity_fts_evidence, finish_cross_entity_evidence,
};
pub(crate) use crate::locate_cross::ts_in_window;
use crate::types::{
    CrossEntityHit, LocateHit, LocateQueryFilter, LocateRequest, LocateResponse, SearchDiagnostics,
};
use anyhow::Result;
use chrono::{DateTime, Utc};
use kernel_core::models::{assess_freshness, new_ulid, now_utc_rfc3339};
use kernel_core::scope::ScopeFilter;
use kernel_store::graph::MemoryGraph;
use kernel_store::tokenizer::tokenize_query_terms;
use kernel_store::{MemoryFtsFilter, SearchReadSession, Store};
use serde_json::json;
use std::collections::{BTreeMap, HashMap};

struct ScoreAccum {
    scores: HashMap<String, f64>,
    reasons: HashMap<String, Vec<String>>,
}

impl ScoreAccum {
    fn new() -> Self {
        Self {
            scores: HashMap::new(),
            reasons: HashMap::new(),
        }
    }

    fn add(&mut self, key: &str, pts: f64, reason: String) {
        *self.scores.entry(key.to_string()).or_insert(0.0) += pts;
        self.reasons.entry(key.to_string()).or_default().push(reason);
    }
}

struct FtsPhaseResult {
    parsed_terms: Vec<String>,
    term_doc_freq: BTreeMap<String, usize>,
    fallback_used: bool,
    fts_and_expr: Option<String>,
    fts_or_expr: Option<String>,
}

fn score_metadata_anchors(graph: &MemoryGraph, req: &LocateRequest, acc: &mut ScoreAccum) {
    if let Some(pk) = req.pattern_key.as_deref().filter(|s| !s.trim().is_empty()) {
        let lower = pk.trim().to_lowercase();
        if let Some(keys) = graph.by_pattern_key.get(&lower) {
            for k in keys {
                acc.add(k, 100.0, format!("exact pattern_key `{}`", pk));
            }
        }
    }
    if let Some(file) = req.file.as_deref().filter(|s| !s.trim().is_empty()) {
        let lower = file.trim().to_lowercase();
        for (indexed_file, keys) in &graph.by_related_file {
            if indexed_file == &lower {
                for k in keys {
                    acc.add(k, 80.0, format!("exact related_file `{}`", file));
                }
            } else if indexed_file.ends_with(&lower) || lower.ends_with(indexed_file) {
                for k in keys {
                    acc.add(k, 45.0, format!("suffix related_file `{}`", indexed_file));
                }
            }
        }
    }
    if let Some(sym) = req.symbol.as_deref().filter(|s| !s.trim().is_empty()) {
        let lower = sym.trim().to_lowercase();
        if let Some(keys) = graph.by_related_symbol.get(&lower) {
            for k in keys {
                acc.add(k, 75.0, format!("exact related_symbol `{}`", sym));
            }
        }
    }
    if let Some(uri) = req.asset_uri.as_deref().filter(|s| !s.trim().is_empty()) {
        let lower = uri.trim().to_lowercase();
        if let Some(keys) = graph.by_asset_uri.get(&lower) {
            for k in keys {
                acc.add(k, 90.0, format!("governs_asset `{}`", uri));
            }
        }
    }
}

fn apply_fts_hits_to_accum(
    graph: &MemoryGraph,
    fts_hits: Vec<(String, f64)>,
    fallback_used: bool,
    acc: &mut ScoreAccum,
) {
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
        let normalized = (-rank).max(0.1) * 5.0 * act_mult;
        let reason = if fallback_used {
            "relaxed BM25 match".to_string()
        } else {
            "BM25 match".to_string()
        };
        acc.add(key, normalized, reason);
        if act_score >= 0.4 {
            acc.add(
                key,
                0.0,
                format!("activation boost {:.2}x ({} citation days)", act_mult, cite_days),
            );
        }
    }
}

fn score_fts_matches(
    session: Option<&SearchReadSession<'_>>,
    graph: &MemoryGraph,
    parsed_terms: Vec<String>,
    req: &LocateRequest,
    filter: &LocateQueryFilter<'_>,
    acc: &mut ScoreAccum,
) -> Result<FtsPhaseResult> {
    let LocateQueryFilter { scope_filter, from_ts, to_ts, limit } = *filter;
    let mut term_doc_freq = BTreeMap::new();
    let mut fallback_used = false;
    let mut fts_and_expr = None;
    let mut fts_or_expr = None;

    if let Some(session) = session {
        let fts_filter = MemoryFtsFilter {
            scope: scope_filter,
            include_inactive: req.include_inactive,
            from_ts,
            to_ts,
        };
        for term in &parsed_terms {
            let fts_expr = quote_fts_term(term);
            let freq = session.count_memory_fts_term(&fts_expr)?;
            term_doc_freq.insert(term.clone(), freq);
        }
        let and_expr = parsed_terms
            .iter()
            .map(|t| quote_fts_term(t))
            .collect::<Vec<_>>()
            .join(" AND ");
        let fts_pool = (limit * 4).max(40);
        let mut fts_hits = session.query_memory_fts(&and_expr, &fts_filter, fts_pool)?;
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
                fts_hits = session.query_memory_fts(&or_expr, &fts_filter, fts_pool)?;
                fts_or_expr = Some(or_expr);
            }
        }
        apply_fts_hits_to_accum(graph, fts_hits, fallback_used, acc);
    }
    Ok(FtsPhaseResult {
        parsed_terms,
        term_doc_freq,
        fallback_used,
        fts_and_expr,
        fts_or_expr,
    })
}

fn assemble_ranked_hits(
    graph: &MemoryGraph,
    mut acc: ScoreAccum,
    req: &LocateRequest,
    filter: &LocateQueryFilter<'_>,
    now: DateTime<Utc>,
) -> (Vec<LocateHit>, BTreeMap<String, usize>) {
    let LocateQueryFilter { scope_filter, from_ts, to_ts, limit } = *filter;
    let mut ranked: Vec<(String, f64)> = acc.scores.into_iter().collect();
    ranked.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                let act_a = graph.nodes_by_key.get(&a.0).map(|n| n.activation_score).unwrap_or(0.0);
                let act_b = graph.nodes_by_key.get(&b.0).map(|n| n.activation_score).unwrap_or(0.0);
                act_b.total_cmp(&act_a)
            })
            .then_with(|| a.0.cmp(&b.0))
    });

    let mut hits = Vec::new();
    let mut other_scope_matches: BTreeMap<String, usize> = BTreeMap::new();
    for (key, score, summary) in ranked
        .into_iter()
        .filter_map(|(k, s)| graph.nodes_by_key.get(&k).map(|sum| (k, s, sum)))
    {
        if (!req.include_inactive && summary.status != "active")
            || !ts_in_window(&summary.last_updated_at, from_ts, to_ts)
        {
            continue;
        }
        if !scope_filter.matches(&summary.scope_id) {
            *other_scope_matches.entry(summary.scope_id.clone()).or_insert(0) += 1;
            continue;
        }
        if hits.len() >= limit {
            continue;
        }
        let mut hit_reasons = acc.reasons.remove(&key).unwrap_or_default();
        if !summary.superseded_by.is_empty() {
            hit_reasons.insert(
                0,
                format!("WARNING: superseded by {}", summary.superseded_by.join(", ")),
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
            governing_routers: graph.governing_routers(&summary.key, scope_filter),
            superseded_by: summary.superseded_by.clone(),
            parents: summary.reverse_load_next.clone(),
            load_next: summary.load_next.clone(),
            linked_assets: summary.linked_assets.clone(),
            linked_skills: summary.linked_skills.clone(),
        });
    }
    (hits, other_scope_matches)
}

fn enrich_other_scope_matches(
    session: Option<&SearchReadSession<'_>>,
    hits: &[LocateHit],
    other_scope_matches: &mut BTreeMap<String, usize>,
    filter: &LocateQueryFilter<'_>,
    fts: &FtsPhaseResult,
    include_inactive: bool,
) -> Result<()> {
    let LocateQueryFilter { scope_filter, from_ts, to_ts, .. } = *filter;
    if !hits.is_empty() {
        other_scope_matches.clear();
        return Ok(());
    }
    if let (Some(session), Some(allowed), Some(and_expr)) = (
        session,
        scope_filter.allowed_scopes(),
        fts.fts_and_expr.as_deref(),
    ) {
        let fts_filter = MemoryFtsFilter {
            scope: scope_filter,
            include_inactive,
            from_ts,
            to_ts,
        };
        let mut fts_other =
            session.count_other_scope_memory_fts(and_expr, &allowed, &fts_filter)?;
        if fts_other.is_empty() {
            if let Some(or_expr) = fts.fts_or_expr.as_deref() {
                fts_other =
                    session.count_other_scope_memory_fts(or_expr, &allowed, &fts_filter)?;
            }
        }
        for (sc, cnt) in fts_other {
            let entry = other_scope_matches.entry(sc).or_insert(0);
            *entry = (*entry).max(cnt);
        }
    }
    Ok(())
}

fn strip_redacted_placeholders(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(idx) = rest.find("[REDACTED") {
        out.push_str(&rest[..idx]);
        let after = &rest[idx + 9..];
        if let Some(end) = after.find(']') {
            out.push(' ');
            rest = &after[end + 1..];
        } else {
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

fn sanitized_trace_query_and_terms(
    store: &Store,
    raw_query: Option<&str>,
    fts: &FtsPhaseResult,
) -> (Option<String>, Vec<String>, BTreeMap<String, usize>) {
    let Some(q) = raw_query else {
        return (None, fts.parsed_terms.clone(), fts.term_doc_freq.clone());
    };
    let masked = kernel_core::redact_ops::sanitize_recall_trace_str(q, &store.secret_guard())
        .unwrap_or_default();
    if masked == q {
        return (Some(masked), fts.parsed_terms.clone(), fts.term_doc_freq.clone());
    }
    let clean_for_terms = strip_redacted_placeholders(&masked);
    let allowed: std::collections::HashSet<String> =
        tokenize_query_terms(&clean_for_terms).into_iter().collect();
    let safe_terms = fts
        .parsed_terms
        .iter()
        .filter(|t| allowed.contains(*t))
        .cloned()
        .collect();
    let safe_freq = fts
        .term_doc_freq
        .iter()
        .filter(|(k, _)| allowed.contains(*k))
        .map(|(k, v)| (k.clone(), *v))
        .collect();
    (Some(masked), safe_terms, safe_freq)
}

fn record_locate_trace(
    store: &Store,
    req: &LocateRequest,
    trace_id: &str,
    resolved_scope: &ScopeFilter,
    policy: crate::TracePolicy,
    fts: &FtsPhaseResult,
    hits: &[LocateHit],
    related_evidence: &[CrossEntityHit],
) {
    if policy == crate::TracePolicy::Suppress {
        return;
    }
    let (trace_query, trace_terms, trace_freq) =
        sanitized_trace_query_and_terms(store, req.query.as_deref(), fts);
    let hit_keys: Vec<String> = hits.iter().map(|h| h.key.clone()).collect();
    let cross_ids: Vec<String> = related_evidence
        .iter()
        .map(|c| format!("{}:{}", c.entity_type, c.id))
        .collect();
    let now = now_utc_rfc3339();
    let _ = store.record_local_recall_trace(kernel_store::LocalRecallTraceInput {
        trace_id,
        provenance: kernel_store::TraceProvenance::from_scope_filter(resolved_scope),
        session_id: req.session_id.as_deref(),
        question: trace_query.as_deref().unwrap_or(""),
        step: json!({
            "kind": "locate",
            "query": trace_query,
            "file": req.file,
            "symbol": req.symbol,
            "pattern_key": req.pattern_key,
            "scopes": req.scopes,
            "parsed_terms": trace_terms,
            "term_doc_freq": trace_freq,
            "fallback_used": fts.fallback_used,
            "hits": hit_keys,
            "cross_entity_hits": cross_ids,
        }),
        timestamp: &now,
    });
}

fn open_locate_search_session<'a>(
    store: &'a Store,
    query: Option<&str>,
) -> Result<(Vec<String>, Option<SearchReadSession<'a>>)> {
    let parsed_terms = query
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(tokenize_query_terms)
        .unwrap_or_default();
    let session = (!parsed_terms.is_empty())
        .then(|| store.open_search_session())
        .transpose()?;
    Ok((parsed_terms, session))
}

pub(crate) fn run_locate(
    store: &Store,
    req: LocateRequest,
    policy: crate::TracePolicy,
) -> Result<LocateResponse> {
    let graph = store.try_graph()?;
    let now = Utc::now();
    let limit = req.limit.unwrap_or(10).clamp(1, 50);
    let trace_id = req
        .trace_id
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("trc_{}", new_ulid()));

    let mut acc = ScoreAccum::new();
    score_metadata_anchors(&graph, &req, &mut acc);

    let scope_filter =
        store.try_resolve_scope_filter(req.scope.clone().unwrap_or(ScopeFilter::All))?;
    let from_ts = req.from_ts.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let to_ts = req.to_ts.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let filter = LocateQueryFilter {
        scope_filter: &scope_filter,
        from_ts,
        to_ts,
        limit,
    };

    let (parsed_terms, search_session) = open_locate_search_session(store, req.query.as_deref())?;
    let fts = score_fts_matches(search_session.as_ref(), &graph, parsed_terms, &req, &filter, &mut acc)?;
    let (hits, mut other_scope_matches) = assemble_ranked_hits(&graph, acc, &req, &filter, now);
    enrich_other_scope_matches(
        search_session.as_ref(),
        &hits,
        &mut other_scope_matches,
        &filter,
        &fts,
        req.include_inactive,
    )?;
    let fts_evidence = collect_cross_entity_fts_evidence(
        search_session.as_ref(),
        &req,
        &fts.parsed_terms,
        hits.is_empty(),
        &filter,
    )?;
    drop(search_session);
    let related_evidence = finish_cross_entity_evidence(
        store,
        &req,
        &fts.parsed_terms,
        hits.is_empty(),
        &filter,
        fts_evidence,
    )?;
    let hint = build_locate_hint(
        &hits,
        &related_evidence,
        &other_scope_matches,
        &scope_filter,
        &fts.term_doc_freq,
        fts.fallback_used,
    );
    record_locate_trace(store, &req, &trace_id, &scope_filter, policy, &fts, &hits, &related_evidence);

    Ok(LocateResponse {
        trace_id,
        hits,
        related_evidence,
        diagnostics: SearchDiagnostics {
            parsed_terms: fts.parsed_terms,
            term_doc_freq: fts.term_doc_freq,
            fallback_used: fts.fallback_used,
            hint,
            other_scope_matches,
        },
    })
}
