use crate::fts::extract_kwic_snippet;
use crate::types::{ts_in_window, CrossEntityHit};
use anyhow::Result;
use kernel_core::scope::ScopeFilter;
use kernel_store::tokenizer::tokenize_text;
use kernel_store::Store;
use std::collections::{HashMap, HashSet};

/// Count how many query terms (Snowball-stemmed / CJK-bigrammed by `tokenize_query_terms`) match
/// `haystack_raw` via FTS-parity tokenization (`tokenize_text`) OR raw substring fallback (`S3_09`).
fn count_catalog_term_matches(haystack_raw: &str, terms: &[String]) -> usize {
    let haystack_lower = haystack_raw.to_lowercase();
    let token_set: HashSet<String> = tokenize_text(haystack_raw).into_iter().collect();
    terms
        .iter()
        .filter(|t| token_set.contains(t.as_str()) || haystack_lower.contains(t.as_str()))
        .count()
}

pub(crate) fn search_assets_catalog(
    store: &Store,
    terms: &[String],
    scope: &ScopeFilter,
    time_window: (Option<&str>, Option<&str>),
    limit: usize,
) -> Result<Vec<CrossEntityHit>> {
    let (from_ts, to_ts) = time_window;
    let windowed = from_ts.is_some() || to_ts.is_some();
    let assets = store.list_asset_search_candidates(
        scope,
        from_ts,
        to_ts,
        (!windowed).then_some(200),
    )?;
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
            asset.schema_json,
        );
        let matched = count_catalog_term_matches(&haystack, terms);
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
            .then_with(|| b.timestamp.cmp(&a.timestamp))
            .then_with(|| a.id.cmp(&b.id))
    });
    scored.truncate(limit);
    Ok(scored)
}

pub(crate) fn search_views_catalog(
    store: &Store,
    terms: &[String],
    scope: &ScopeFilter,
    include_inactive: bool,
    time_window: (Option<&str>, Option<&str>),
    limit: usize,
) -> Result<Vec<CrossEntityHit>> {
    let (from_ts, to_ts) = time_window;
    let views = store.list_views(scope, include_inactive)?;
    let mut scored: Vec<CrossEntityHit> = Vec::new();
    for v in views {
        if !ts_in_window(&v.updated_at, from_ts, to_ts) {
            continue;
        }
        let inputs_joined = v.input_assets.join(" ");
        let haystack = format!(
            "{} {} {} {} {}",
            v.uri, v.title, v.description, inputs_joined, v.body
        );
        let matched = count_catalog_term_matches(&haystack, terms);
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
            .then_with(|| b.timestamp.cmp(&a.timestamp))
            .then_with(|| a.id.cmp(&b.id))
    });
    scored.truncate(limit);
    Ok(scored)
}

pub(crate) fn search_eval_cases_catalog(
    store: &Store,
    terms: &[String],
    scope: &ScopeFilter,
    time_window: (Option<&str>, Option<&str>),
    limit: usize,
) -> Result<Vec<CrossEntityHit>> {
    let (from_ts, to_ts) = time_window;
    let cases = store.list_all_eval_cases_in_scope(scope)?;
    let mut scored: Vec<CrossEntityHit> = Vec::new();
    for c in cases {
        if !ts_in_window(&c.updated_at, from_ts, to_ts) {
            continue;
        }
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
        );
        let matched = count_catalog_term_matches(&haystack, terms);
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
            .then_with(|| b.timestamp.cmp(&a.timestamp))
            .then_with(|| a.id.cmp(&b.id))
    });
    scored.truncate(limit);
    Ok(scored)
}

pub(crate) fn search_todos_catalog(
    store: &Store,
    terms: &[String],
    raw_query: &str,
    scope: &ScopeFilter,
    time_window: (Option<&str>, Option<&str>),
    limit: usize,
) -> Result<Vec<CrossEntityHit>> {
    let (from_ts, to_ts) = time_window;
    let todos = store.list_all_todos_in_scope(scope)?;
    let ws_slugs: HashMap<String, String> = store
        .list_workstreams(None, &ScopeFilter::All)?
        .into_iter()
        .map(|w| (w.id, w.slug))
        .collect();
    let raw_lower = raw_query.trim().to_lowercase();
    let mut scored: Vec<CrossEntityHit> = Vec::new();
    for t in todos {
        if !ts_in_window(&t.updated_at, from_ts, to_ts) {
            continue;
        }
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
        );
        let matched = count_catalog_term_matches(&haystack, terms);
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
        let score = if exact_id { 100.0 } else { (matched as f64) * 5.6 };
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
            .then_with(|| a.id.cmp(&b.id))
    });
    scored.truncate(limit);
    Ok(scored)
}
