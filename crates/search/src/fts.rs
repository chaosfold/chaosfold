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

fn map_transcript_turn_hit(row: TranscriptTurnFtsRow) -> CrossEntityHit {
    CrossEntityHit {
        entity_type: "transcript_turn".into(),
        id: format!("{}#{}", row.session_id, row.turn_index),
        title: format!("[{}] {} #{}", row.host, row.role, row.turn_index),
        subtitle: row.session_id,
        workstream_slug: String::new(),
        workstream_id: row.workstream_id.unwrap_or_default(),
        snippet: row.content.chars().take(240).collect(),
        score: (((-row.rank).max(0.1) * 4.0) * 100.0).round() / 100.0,
        timestamp: row.timestamp,
    }
}

pub(crate) fn search_workstreams_fts(
    session: &SearchReadSession,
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
    session: &SearchReadSession,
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
    session: &SearchReadSession,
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
        session_id,
        (None, None),
        limit.clamp(1, 50),
    )
}

pub(crate) fn search_transcript_turns_fts(
    session: &SearchReadSession,
    and_expr: &str,
    or_expr: &str,
    session_id: Option<&str>,
    time_window: (Option<&str>, Option<&str>),
    limit: usize,
) -> Result<Vec<CrossEntityHit>> {
    let rows =
        session.search_transcript_turns_fts(and_expr, or_expr, session_id, time_window, limit)?;
    Ok(rows.into_iter().map(map_transcript_turn_hit).collect())
}
