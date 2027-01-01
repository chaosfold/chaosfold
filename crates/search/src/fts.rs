use crate::types::CrossEntityHit;
use anyhow::Result;
use kernel_core::scope::ScopeFilter;
use kernel_store::tokenizer::tokenize_query_terms;
use kernel_store::{
    LearningFtsRow, SearchReadSession, Store, TranscriptTurnFtsRow, WorkstreamFtsRow,
    WorkstreamRefFtsRow,
};

pub(crate) fn quote_fts_term(term: &str) -> String {
    let escaped = term.replace('"', "\"\"");
    format!("\"{}\"", escaped)
}

fn find_term_char_pos(text: &str, terms: &[String]) -> Option<usize> {
    let mut lowered: Vec<char> = Vec::with_capacity(text.len());
    let mut orig_offsets: Vec<usize> = Vec::with_capacity(text.len());
    for (orig_idx, ch) in text.chars().enumerate() {
        for lc in ch.to_lowercase() {
            lowered.push(lc);
            orig_offsets.push(orig_idx);
        }
    }
    for term in terms {
        let needle: Vec<char> = term.chars().flat_map(char::to_lowercase).collect();
        let eligible = needle.len() >= 2 || needle.iter().any(|c| !c.is_ascii());
        if !eligible || needle.len() > lowered.len() {
            continue;
        }
        if let Some(pos) = lowered
            .windows(needle.len())
            .position(|w| w == needle.as_slice())
        {
            return orig_offsets.get(pos).copied();
        }
    }
    None
}

pub(crate) fn extract_kwic_snippet(
    primary: &str,
    fallback: &str,
    terms: &[String],
    max_chars: usize,
) -> String {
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

fn map_workstream_hit(row: WorkstreamFtsRow, terms: &[String]) -> CrossEntityHit {
    let snippet = extract_kwic_snippet(&row.current_state, &row.goal, terms, 220);
    CrossEntityHit {
        entity_type: "workstream".into(),
        id: row.id.clone(),
        title: row.title,
        subtitle: row.slug.clone(),
        workstream_slug: row.slug,
        workstream_id: row.id,
        snippet,
        score: (((-row.rank).max(0.1) * 5.0) * 100.0).round() / 100.0,
        timestamp: row.updated_at,
    }
}

fn map_workstream_ref_hit(row: WorkstreamRefFtsRow, terms: &[String]) -> CrossEntityHit {
    let snippet = extract_kwic_snippet(&row.content_md, &row.description, terms, 220);
    CrossEntityHit {
        entity_type: "workstream_ref".into(),
        id: row.id,
        title: row.name,
        subtitle: format!("ref in {}", row.workstream_slug),
        workstream_slug: row.workstream_slug,
        workstream_id: row.workstream_id,
        snippet,
        score: (((-row.rank).max(0.1) * 4.5) * 100.0).round() / 100.0,
        timestamp: row.updated_at,
    }
}

fn map_learning_hit(row: LearningFtsRow, terms: &[String]) -> CrossEntityHit {
    let title = if row.summary.is_empty() {
        row.external_dl_id.clone()
    } else {
        row.summary.chars().take(120).collect()
    };
    let snippet = extract_kwic_snippet(&row.details, &row.summary, terms, 220);
    CrossEntityHit {
        entity_type: "learning".into(),
        id: row.id,
        title,
        subtitle: row.external_dl_id,
        workstream_slug: row.source_slug,
        workstream_id: String::new(),
        snippet,
        score: (((-row.rank).max(0.1) * 4.8) * 100.0).round() / 100.0,
        timestamp: row.timestamp,
    }
}

fn map_transcript_turn_hit(row: TranscriptTurnFtsRow, terms: &[String]) -> CrossEntityHit {
    let snippet = extract_kwic_snippet(&row.content, "", terms, 240);
    CrossEntityHit {
        entity_type: "transcript_turn".into(),
        id: format!("{}#{}", row.session_id, row.turn_index),
        title: format!("[{}] {} #{}", row.host, row.role, row.turn_index),
        subtitle: row.session_id,
        workstream_slug: String::new(),
        workstream_id: row.workstream_id.unwrap_or_default(),
        snippet,
        score: (((-row.rank).max(0.1) * 4.0) * 100.0).round() / 100.0,
        timestamp: row.timestamp,
    }
}

pub(crate) fn search_workstreams_fts(
    session: &SearchReadSession<'_>,
    and_expr: &str,
    or_expr: &str,
    terms: &[String],
    scope: &ScopeFilter,
    time_window: (Option<&str>, Option<&str>),
    limit: usize,
) -> Result<Vec<CrossEntityHit>> {
    let rows = session.search_workstreams_fts(and_expr, or_expr, scope, time_window, limit)?;
    Ok(rows
        .into_iter()
        .map(|row| map_workstream_hit(row, terms))
        .collect())
}

pub(crate) fn search_workstream_refs_fts(
    session: &SearchReadSession<'_>,
    and_expr: &str,
    or_expr: &str,
    terms: &[String],
    scope: &ScopeFilter,
    time_window: (Option<&str>, Option<&str>),
    limit: usize,
) -> Result<Vec<CrossEntityHit>> {
    let rows = session.search_workstream_refs_fts(and_expr, or_expr, scope, time_window, limit)?;
    Ok(rows
        .into_iter()
        .map(|row| map_workstream_ref_hit(row, terms))
        .collect())
}

pub(crate) fn search_learnings_fts(
    session: &SearchReadSession<'_>,
    and_expr: &str,
    or_expr: &str,
    terms: &[String],
    scope: &ScopeFilter,
    time_window: (Option<&str>, Option<&str>),
    limit: usize,
) -> Result<Vec<CrossEntityHit>> {
    let rows = session.search_learnings_fts(and_expr, or_expr, scope, time_window, limit)?;
    Ok(rows
        .into_iter()
        .map(|row| map_learning_hit(row, terms))
        .collect())
}

/// Explicitly search archived Layer 0 cold conversation turns (`transcript_turns_fts`).
/// Never called during default memory recall.
pub fn search_transcript_turns(
    store: &Store,
    query: &str,
    session_id: Option<&str>,
    limit: usize,
) -> Result<Vec<CrossEntityHit>> {
    search_transcript_turns_scoped(store, query, session_id, &ScopeFilter::All, limit)
}

/// Scope-filtered Layer 0 cold conversation turn search (`transcript_turns_fts`).
pub fn search_transcript_turns_scoped(
    store: &Store,
    query: &str,
    session_id: Option<&str>,
    scope: &ScopeFilter,
    limit: usize,
) -> Result<Vec<CrossEntityHit>> {
    let parsed_terms = tokenize_query_terms(query);
    if parsed_terms.is_empty() {
        return Ok(Vec::new());
    }
    let session = store.open_search_session()?;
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
    search_transcript_turns_fts(
        &session,
        &and_expr,
        &or_expr,
        &parsed_terms,
        session_id,
        scope,
        (None, None),
        limit.clamp(1, 50),
    )
}

pub(crate) fn search_transcript_turns_fts(
    session: &SearchReadSession<'_>,
    and_expr: &str,
    or_expr: &str,
    terms: &[String],
    session_id: Option<&str>,
    scope: &ScopeFilter,
    time_window: (Option<&str>, Option<&str>),
    limit: usize,
) -> Result<Vec<CrossEntityHit>> {
    let rows = session.search_transcript_turns_fts(
        and_expr,
        or_expr,
        scope,
        session_id,
        time_window,
        limit,
    )?;
    Ok(rows
        .into_iter()
        .map(|row| map_transcript_turn_hit(row, terms))
        .collect())
}
