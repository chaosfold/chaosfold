use crate::catalog::{
    search_assets_catalog, search_eval_cases_catalog, search_todos_catalog, search_views_catalog,
};
use crate::fts::{
    quote_fts_term, search_learnings_fts, search_transcript_turns_fts, search_workstream_refs_fts,
    search_workstreams_fts,
};
pub(crate) use crate::types::ts_in_window;
use crate::types::{CrossEntityHit, LocateHit, LocateQueryFilter, LocateRequest};
use anyhow::Result;
use kernel_core::scope::ScopeFilter;
use kernel_store::{SearchReadSession, Store};
use std::collections::BTreeMap;

struct CrossEntityFlags {
    ws: bool,
    refs: bool,
    lrns: bool,
    todos: bool,
    assets: bool,
    views: bool,
    evals: bool,
    transcripts: bool,
}

impl CrossEntityFlags {
    fn from_request(req: &LocateRequest, hits_empty: bool, has_terms: bool) -> Self {
        let wants_all = req.scopes.iter().any(|s| s == "all");
        let auto_cross = (req.scopes.is_empty() || wants_all) && hits_empty && has_terms;
        let has = |names: &[&str]| req.scopes.iter().any(|s| names.contains(&s.as_str()));
        Self {
            ws: wants_all || auto_cross || has(&["workstreams"]),
            refs: wants_all || auto_cross || has(&["refs", "workstream_refs"]),
            lrns: wants_all || auto_cross || has(&["learnings"]),
            todos: wants_all || auto_cross || has(&["todos", "todo"]),
            assets: wants_all || auto_cross || has(&["assets"]),
            views: wants_all || auto_cross || has(&["views", "assets"]),
            evals: wants_all || auto_cross || has(&["evals", "eval_cases"]),
            transcripts: has(&["transcripts"]),
        }
    }

    fn any(&self) -> bool {
        self.ws
            || self.refs
            || self.lrns
            || self.todos
            || self.assets
            || self.views
            || self.evals
            || self.transcripts
    }
}

pub(crate) fn collect_cross_entity_fts_evidence(
    session: Option<&SearchReadSession<'_>>,
    req: &LocateRequest,
    parsed_terms: &[String],
    hits_empty: bool,
    filter: &LocateQueryFilter<'_>,
) -> Result<Vec<CrossEntityHit>> {
    let LocateQueryFilter { scope_filter, from_ts, to_ts, limit } = *filter;
    let flags = CrossEntityFlags::from_request(req, hits_empty, !parsed_terms.is_empty());
    let Some(session) = session else {
        return Ok(Vec::new());
    };
    if parsed_terms.is_empty() || !(flags.ws || flags.refs || flags.lrns || flags.transcripts) {
        return Ok(Vec::new());
    }

    let and_expr = parsed_terms.iter().map(|t| quote_fts_term(t)).collect::<Vec<_>>().join(" AND ");
    let or_expr = parsed_terms.iter().map(|t| quote_fts_term(t)).collect::<Vec<_>>().join(" OR ");
    let has_time_window = from_ts.is_some() || to_ts.is_some();
    let time_window = (from_ts, to_ts);
    let cap = if has_time_window { limit.max(30) } else { 6 };

    let mut ev = Vec::new();
    if flags.ws {
        ev.extend(search_workstreams_fts(
            session,
            &and_expr,
            &or_expr,
            parsed_terms,
            scope_filter,
            time_window,
            cap,
        )?);
    }
    if flags.refs {
        ev.extend(search_workstream_refs_fts(
            session,
            &and_expr,
            &or_expr,
            parsed_terms,
            scope_filter,
            time_window,
            cap,
        )?);
    }
    if flags.lrns {
        ev.extend(search_learnings_fts(
            session,
            &and_expr,
            &or_expr,
            parsed_terms,
            scope_filter,
            time_window,
            cap,
        )?);
    }
    if flags.transcripts {
        ev.extend(search_transcript_turns_fts(
            session,
            &and_expr,
            &or_expr,
            parsed_terms,
            None,
            scope_filter,
            time_window,
            cap.max(8),
        )?);
    }
    Ok(ev)
}

/// Complete cross-entity evidence collection AFTER `SearchReadSession` has been dropped, so
/// catalog queries opening independent `Store` read connections never nest inside a live
/// `SearchReadSession` read guard (`S2_01`).
pub(crate) fn finish_cross_entity_evidence(
    store: &Store,
    req: &LocateRequest,
    parsed_terms: &[String],
    hits_empty: bool,
    filter: &LocateQueryFilter<'_>,
    mut ev: Vec<CrossEntityHit>,
) -> Result<Vec<CrossEntityHit>> {
    let LocateQueryFilter { scope_filter, from_ts, to_ts, limit } = *filter;
    let flags = CrossEntityFlags::from_request(req, hits_empty, !parsed_terms.is_empty());
    if parsed_terms.is_empty() || !flags.any() {
        return Ok(Vec::new());
    }

    let has_time_window = from_ts.is_some() || to_ts.is_some();
    let time_window = (from_ts, to_ts);
    let cap = if has_time_window { limit.max(30) } else { 6 };

    if flags.todos {
        ev.extend(search_todos_catalog(
            store,
            parsed_terms,
            req.query.as_deref().unwrap_or(""),
            scope_filter,
            time_window,
            cap,
        )?);
    }
    if flags.assets {
        ev.extend(search_assets_catalog(store, parsed_terms, scope_filter, time_window, cap)?);
    }
    if flags.views {
        ev.extend(search_views_catalog(
            store,
            parsed_terms,
            scope_filter,
            req.include_inactive,
            time_window,
            cap,
        )?);
    }
    if flags.evals {
        ev.extend(search_eval_cases_catalog(store, parsed_terms, scope_filter, time_window, cap)?);
    }
    if has_time_window {
        ev.retain(|item| ts_in_window(&item.timestamp, from_ts, to_ts));
    }
    ev.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.timestamp.cmp(&a.timestamp))
            .then_with(|| a.entity_type.cmp(&b.entity_type))
            .then_with(|| a.id.cmp(&b.id))
    });
    ev.truncate(limit.max(12));
    Ok(ev)
}

pub(crate) fn build_locate_hint(
    hits: &[LocateHit],
    related_evidence: &[CrossEntityHit],
    other_scope_matches: &BTreeMap<String, usize>,
    scope_filter: &ScopeFilter,
    term_doc_freq: &BTreeMap<String, usize>,
    fallback_used: bool,
) -> String {
    let zero_terms: Vec<&String> = term_doc_freq
        .iter()
        .filter(|(_, &cnt)| cnt == 0)
        .map(|(t, _)| t)
        .collect();

    if hits.is_empty() && !other_scope_matches.is_empty() {
        let total_other: usize = other_scope_matches.values().sum();
        let scope_list: Vec<String> = other_scope_matches.keys().cloned().collect();
        format!(
            "0 memory hits in {}, but {} matching memory(ies) exist in other scope(s): {:?}. Pass `--project-scope all` if you intentionally want cross-project results.",
            scope_filter.display_label(),
            total_other,
            scope_list
        )
    } else if hits.is_empty() && !related_evidence.is_empty() {
        format!(
            "0 memory hits (0-doc terms in memories: {:?}), but found {} cross-entity match(es) in workstreams/refs/learnings below! Read any ref directly via `chaosfold ws get-ref <ref_id>` or consider promoting durable findings via `chaosfold memory upsert <key> --parent <router_key>`.",
            zero_terms,
            related_evidence.len()
        )
    } else if hits.is_empty() {
        if !zero_terms.is_empty() {
            format!(
                "Zero hits. Terms with 0 matching docs: {:?}. Drop those terms, try aliases, or run `chaosfold navigate` from init_set to reason through the Abstract Graph instead of guessing keywords.",
                zero_terms
            )
        } else {
            "Zero hits. Run `chaosfold navigate` to explore the top-level Abstract Graph, or if you solve a new problem capture it via `chaosfold learning capture`.".to_string()
        }
    } else if fallback_used {
        format!(
            "Strict AND matched 0 docs (0-doc terms: {:?}); returned relaxed OR matches. Run `chaosfold navigate <key>` to explore neighboring nodes.",
            zero_terms
        )
    } else if !related_evidence.is_empty() {
        format!(
            "Matched {} memory hit(s) and {} cross-entity hit(s) in workstreams/refs/learnings. Run `chaosfold memory get <key>` or `chaosfold ws get-ref <ref_id>` to drill down.",
            hits.len(),
            related_evidence.len()
        )
    } else {
        "Run `chaosfold memory get <key>` on confirmed hits or `chaosfold navigate <key>` to traverse load_next neighbors.".to_string()
    }
}
