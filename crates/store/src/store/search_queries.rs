//! Narrow, SQLite-free read query adapter for `kernel-search`.
//!
//! Encapsulates all FTS5 SQL statements inside `kernel-store` behind an opaque
//! [`SearchReadSession`] that reuses a single read-only SQLite connection across
//! all phases of a `locate()` call.

use super::row_mappers::push_scope_sql;
use super::*;

/// Opaque read-only SQLite session for cross-entity FTS5 search queries.
/// Bound to the originating [`Store`] lifetime so it can never outlive the store's
/// writer lock or swap drain gate (`S2_01`).
pub struct SearchReadSession<'a> {
    conn: super::read_gate::ReadConnGuard,
    _store: std::marker::PhantomData<&'a Store>,
}

// Explicit Drop enforces Rust dropck on `'a`, guaranteeing the SQLite connection inside `conn`
// is closed before the originating `Store` (and its writer lock / swap gate) can be dropped.
impl Drop for SearchReadSession<'_> {
    fn drop(&mut self) {}
}

#[derive(Debug, Clone, Copy)]
pub struct MemoryFtsFilter<'a> {
    pub scope: &'a ScopeFilter,
    pub include_inactive: bool,
    pub from_ts: Option<&'a str>,
    pub to_ts: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorkstreamFtsRow {
    pub id: String,
    pub slug: String,
    pub title: String,
    pub goal: String,
    pub current_state: String,
    pub updated_at: String,
    pub rank: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorkstreamRefFtsRow {
    pub id: String,
    pub workstream_id: String,
    pub workstream_slug: String,
    pub name: String,
    pub description: String,
    pub content_md: String,
    pub updated_at: String,
    pub rank: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LearningFtsRow {
    pub id: String,
    pub external_dl_id: String,
    pub source_slug: String,
    pub summary: String,
    pub details: String,
    pub timestamp: String,
    pub rank: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TranscriptTurnFtsRow {
    pub session_id: String,
    pub workstream_id: Option<String>,
    pub host: String,
    pub turn_index: i64,
    pub role: String,
    pub content: String,
    pub timestamp: String,
    pub rank: f64,
}

fn map_fts_rank_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, f64)> {
    Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?))
}

fn map_scope_count_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, i64)> {
    Ok((r.get(0)?, r.get(1)?))
}

fn map_workstream_fts_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<WorkstreamFtsRow> {
    Ok(WorkstreamFtsRow {
        id: r.get(0)?,
        slug: r.get(1)?,
        title: r.get(2)?,
        goal: r.get(3)?,
        current_state: r.get(4)?,
        updated_at: r.get(5)?,
        rank: r.get(6)?,
    })
}

fn map_workstream_ref_fts_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<WorkstreamRefFtsRow> {
    Ok(WorkstreamRefFtsRow {
        id: r.get(0)?,
        workstream_id: r.get(1)?,
        workstream_slug: r.get(2)?,
        name: r.get(3)?,
        description: r.get(4)?,
        content_md: r.get(5)?,
        updated_at: r.get(6)?,
        rank: r.get(7)?,
    })
}

fn map_learning_fts_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<LearningFtsRow> {
    Ok(LearningFtsRow {
        id: r.get(0)?,
        external_dl_id: r.get(1)?,
        source_slug: r.get(2)?,
        summary: r.get(3)?,
        details: r.get(4)?,
        timestamp: r.get(5)?,
        rank: r.get(6)?,
    })
}

fn map_transcript_turn_fts_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<TranscriptTurnFtsRow> {
    Ok(TranscriptTurnFtsRow {
        session_id: r.get(0)?,
        workstream_id: r.get(1)?,
        host: r.get(2)?,
        turn_index: r.get(3)?,
        role: r.get(4)?,
        content: r.get(5)?,
        timestamp: r.get(6)?,
        rank: r.get(7)?,
    })
}

pub(super) fn append_timestamp_window_clauses(
    sql: &mut String,
    params_v: &mut Vec<rusqlite::types::Value>,
    col: &str,
    from_ts: Option<&str>,
    to_ts: Option<&str>,
) {
    if let Some(f) = from_ts {
        sql.push_str(&format!(
            " AND {col} != '' AND (CASE WHEN length({col}) = 10 THEN {col} || 'T12:00:00Z' ELSE {col} END) >= ?"
        ));
        params_v.push(f.to_string().into());
    }
    if let Some(t) = to_ts {
        sql.push_str(&format!(
            " AND {col} != '' AND (CASE WHEN length({col}) = 10 THEN {col} || 'T12:00:00Z' ELSE {col} END) < ?"
        ));
        params_v.push(t.to_string().into());
    }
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
    append_timestamp_window_clauses(sql, params_v, "m.last_updated_at", from_ts, to_ts);
}

fn run_fts_with_fallback<T, F>(and_expr: &str, or_expr: &str, mut run: F) -> Result<Vec<T>>
where
    F: FnMut(&str) -> Result<Vec<T>>,
{
    let mut hits = run(and_expr)?;
    if hits.is_empty() && and_expr != or_expr {
        hits = run(or_expr)?;
    }
    Ok(hits)
}

impl Store {
    /// Open an opaque read-only FTS5 search session reusing one SQLite connection.
    pub fn open_search_session(&self) -> Result<SearchReadSession<'_>> {
        Ok(SearchReadSession {
            conn: self.open_read_conn()?,
            _store: std::marker::PhantomData,
        })
    }
}

impl SearchReadSession<'_> {
    pub fn count_memory_fts_term(&self, fts_expr: &str) -> Result<usize> {
        let freq: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM memories_fts WHERE memories_fts MATCH ?1",
            [fts_expr],
            |r| r.get(0),
        )?;
        Ok(freq.max(0) as usize)
    }

    pub fn query_memory_fts(
        &self,
        fts_expr: &str,
        filter: &MemoryFtsFilter<'_>,
        limit: usize,
    ) -> Result<Vec<(String, f64)>> {
        let mut sql = String::from(
            "SELECT f.memory_id, bm25(memories_fts, 0.0, 10.0, 8.0, 10.0, 9.0, 8.0, 6.0, 1.0) AS rank
             FROM memories_fts f
             JOIN memories m ON m.id = f.memory_id
             WHERE memories_fts MATCH ?",
        );
        let mut params_v: Vec<rusqlite::types::Value> = vec![fts_expr.to_string().into()];
        append_memory_filter_clauses(
            &mut sql,
            &mut params_v,
            filter.include_inactive,
            filter.from_ts,
            filter.to_ts,
        );
        push_scope_sql(&mut sql, &mut params_v, "m.scope_id", filter.scope);
        sql.push_str(" ORDER BY rank ASC, m.last_updated_at DESC, m.key ASC LIMIT ?");
        params_v.push((limit as i64).into());
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params_v.iter()), map_fts_rank_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    pub fn count_other_scope_memory_fts(
        &self,
        fts_expr: &str,
        allowed_scopes: &[&str],
        filter: &MemoryFtsFilter<'_>,
    ) -> Result<BTreeMap<String, usize>> {
        if allowed_scopes.is_empty() {
            return Ok(BTreeMap::new());
        }
        let mut sql = String::from(
            "SELECT m.scope_id, COUNT(*)
             FROM memories_fts f
             JOIN memories m ON m.id = f.memory_id
             WHERE memories_fts MATCH ?",
        );
        let mut params_v: Vec<rusqlite::types::Value> = vec![fts_expr.to_string().into()];
        append_memory_filter_clauses(
            &mut sql,
            &mut params_v,
            filter.include_inactive,
            filter.from_ts,
            filter.to_ts,
        );
        let placeholders = vec!["?"; allowed_scopes.len()].join(", ");
        sql.push_str(&format!(" AND m.scope_id NOT IN ({})", placeholders));
        for &s in allowed_scopes {
            params_v.push(s.to_string().into());
        }
        sql.push_str(" GROUP BY m.scope_id");
        let mut stmt = self.conn.prepare(&sql)?;
        let rows =
            stmt.query_map(rusqlite::params_from_iter(params_v.iter()), map_scope_count_row)?;
        let mut out = BTreeMap::new();
        for row in rows {
            let (sc, cnt) = row?;
            out.insert(sc, cnt.max(0) as usize);
        }
        Ok(out)
    }

    pub fn search_workstreams_fts(
        &self,
        and_expr: &str,
        or_expr: &str,
        scope: &ScopeFilter,
        time_window: (Option<&str>, Option<&str>),
        limit: usize,
    ) -> Result<Vec<WorkstreamFtsRow>> {
        let (from_ts, to_ts) = time_window;
        run_fts_with_fallback(and_expr, or_expr, |expr| {
            let mut sql = String::from(
                "SELECT w.id, w.slug, w.title, w.goal, w.current_state, w.updated_at,
                        bm25(workstreams_fts, 0.0, 10.0, 8.0, 6.0, 5.0, 1.0) AS rank
                 FROM workstreams_fts f
                 JOIN workstreams w ON w.id = f.workstream_id
                 WHERE workstreams_fts MATCH ? AND w.deleted = 0",
            );
            let mut params_v: Vec<rusqlite::types::Value> = vec![expr.to_string().into()];
            push_scope_sql(&mut sql, &mut params_v, "w.scope_id", scope);
            append_timestamp_window_clauses(&mut sql, &mut params_v, "w.updated_at", from_ts, to_ts);
            sql.push_str(" ORDER BY rank ASC, w.updated_at DESC, w.id ASC LIMIT ?");
            params_v.push((limit as i64).into());
            let mut stmt = self.conn.prepare(&sql)?;
            let rows =
                stmt.query_map(rusqlite::params_from_iter(params_v), map_workstream_fts_row)?;
            rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
        })
    }

    pub fn search_workstream_refs_fts(
        &self,
        and_expr: &str,
        or_expr: &str,
        scope: &ScopeFilter,
        time_window: (Option<&str>, Option<&str>),
        limit: usize,
    ) -> Result<Vec<WorkstreamRefFtsRow>> {
        let (from_ts, to_ts) = time_window;
        run_fts_with_fallback(and_expr, or_expr, |expr| {
            let mut sql = String::from(
                "SELECT r.id, r.workstream_id, w.slug, r.name, r.description, r.content_md, r.updated_at,
                        bm25(workstream_refs_fts, 0.0, 0.0, 10.0, 6.0, 1.0) AS rank
                 FROM workstream_refs_fts f
                 JOIN workstream_refs r ON r.id = f.ref_id
                 JOIN workstreams w ON w.id = r.workstream_id
                 WHERE workstream_refs_fts MATCH ? AND w.deleted = 0",
            );
            let mut params_v: Vec<rusqlite::types::Value> = vec![expr.to_string().into()];
            push_scope_sql(&mut sql, &mut params_v, "w.scope_id", scope);
            append_timestamp_window_clauses(&mut sql, &mut params_v, "r.updated_at", from_ts, to_ts);
            sql.push_str(" ORDER BY rank ASC, r.updated_at DESC, r.id ASC LIMIT ?");
            params_v.push((limit as i64).into());
            let mut stmt = self.conn.prepare(&sql)?;
            let rows =
                stmt.query_map(rusqlite::params_from_iter(params_v), map_workstream_ref_fts_row)?;
            rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
        })
    }

    pub fn search_learnings_fts(
        &self,
        and_expr: &str,
        or_expr: &str,
        scope: &ScopeFilter,
        time_window: (Option<&str>, Option<&str>),
        limit: usize,
    ) -> Result<Vec<LearningFtsRow>> {
        let (from_ts, to_ts) = time_window;
        run_fts_with_fallback(and_expr, or_expr, |expr| {
            let mut sql = String::from(
                "SELECT l.id, COALESCE(l.external_dl_id, l.id), l.source_slug, l.summary, l.details, l.timestamp,
                        bm25(learnings_fts, 0.0, 8.0, 9.0, 5.0, 8.0, 1.0) AS rank
                 FROM learnings_fts f
                 JOIN learnings l ON l.id = f.learning_id
                 WHERE learnings_fts MATCH ?",
            );
            let mut params_v: Vec<rusqlite::types::Value> = vec![expr.to_string().into()];
            push_scope_sql(&mut sql, &mut params_v, "l.scope_id", scope);
            append_timestamp_window_clauses(&mut sql, &mut params_v, "l.timestamp", from_ts, to_ts);
            sql.push_str(" ORDER BY rank ASC, l.timestamp DESC, l.id ASC LIMIT ?");
            params_v.push((limit as i64).into());
            let mut stmt = self.conn.prepare(&sql)?;
            let rows =
                stmt.query_map(rusqlite::params_from_iter(params_v), map_learning_fts_row)?;
            rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
        })
    }

    pub fn search_transcript_turns_fts(
        &self,
        and_expr: &str,
        or_expr: &str,
        scope: &ScopeFilter,
        session_id: Option<&str>,
        time_window: (Option<&str>, Option<&str>),
        limit: usize,
    ) -> Result<Vec<TranscriptTurnFtsRow>> {
        let (from_ts, to_ts) = time_window;
        run_fts_with_fallback(and_expr, or_expr, |expr| {
            let mut sql = String::from(
                "SELECT t.session_id, t.workstream_id, t.host, t.turn_index, t.role, t.content, t.timestamp,
                        bm25(transcript_turns_fts, 0.0, 0.0, 0.0, 1.0, 2.0) AS rank
                 FROM transcript_turns_fts f
                 JOIN transcript_turns t ON t.turn_id = f.turn_id
                 JOIN transcript_sessions s ON s.session_id = t.session_id
                 WHERE transcript_turns_fts MATCH ? AND s.purged = 0",
            );
            let mut params_v: Vec<rusqlite::types::Value> = vec![expr.to_string().into()];
            push_scope_sql(&mut sql, &mut params_v, "s.scope_id", scope);
            if let Some(sid) = session_id.filter(|s| !s.trim().is_empty()) {
                sql.push_str(" AND t.session_id = ?");
                params_v.push(sid.to_string().into());
            }
            append_timestamp_window_clauses(&mut sql, &mut params_v, "t.timestamp", from_ts, to_ts);
            sql.push_str(" ORDER BY rank ASC, t.timestamp DESC, t.turn_id ASC LIMIT ?");
            params_v.push((limit as i64).into());
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(
                rusqlite::params_from_iter(params_v),
                map_transcript_turn_fts_row,
            )?;
            rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fts_queries_propagate_sql_errors_when_schema_missing_and_handle_empty_allowed_scopes() {
        let gate = Arc::new(super::super::read_gate::SwapDrainGate::new());
        let session = SearchReadSession {
            conn: super::super::read_gate::ReadConnGuard::from_parts(
                Connection::open_in_memory().unwrap(),
                gate.acquire_read(),
            ),
            _store: std::marker::PhantomData,
        };
        let filter = MemoryFtsFilter {
            scope: &ScopeFilter::All,
            include_inactive: false,
            from_ts: None,
            to_ts: None,
        };
        assert!(session.count_memory_fts_term("\"a\"").is_err());
        assert!(session.query_memory_fts("\"a\"", &filter, 5).is_err());
        assert!(session
            .count_other_scope_memory_fts("\"a\"", &[], &filter)
            .unwrap()
            .is_empty());
        assert!(session
            .count_other_scope_memory_fts("\"a\"", &["personal"], &filter)
            .is_err());
        assert!(session
            .search_workstreams_fts("\"a\"", "\"a\"", &ScopeFilter::All, (None, None), 5)
            .is_err());
        assert!(session
            .search_workstream_refs_fts("\"a\"", "\"a\"", &ScopeFilter::All, (None, None), 5)
            .is_err());
        assert!(session
            .search_learnings_fts("\"a\"", "\"a\"", &ScopeFilter::All, (None, None), 5)
            .is_err());
        assert!(session
            .search_transcript_turns_fts("\"a\"", "\"a\"", &ScopeFilter::All, None, (None, None), 5)
            .is_err());
        assert!(session
            .search_transcript_turns_fts(
                "\"a\"",
                "\"a\"",
                &ScopeFilter::All,
                Some("s1"),
                (None, None),
                5
            )
            .is_err());
    }

    #[test]
    fn s2_17_fts_queries_propagate_row_decode_errors_instead_of_dropping_rows() {
        let gate = Arc::new(super::super::read_gate::SwapDrainGate::new());
        let conn = Connection::open_in_memory().unwrap();
        // Create schema where mapped non-nullable columns contain NULL so `query_map` yields
        // `Err(InvalidColumnType)` on row decoding rather than SQL prepare failure.
        conn.execute_batch(
            "CREATE VIRTUAL TABLE memories_fts USING fts5(memory_id UNINDEXED, key_tok, title_tok, pattern_tok, aliases_tok, symbols_tok, desc_tok, body_tok);
             CREATE TABLE memories (id TEXT, scope_id TEXT, status TEXT, last_updated_at TEXT, key TEXT);
             INSERT INTO memories_fts VALUES (X'deadbeef', 'demo', 'demo', '', '', '', '', '');
             INSERT INTO memories VALUES (X'deadbeef', 'personal', 'active', '2026-01-15T00:00:00Z', 'demo');

             CREATE VIRTUAL TABLE workstreams_fts USING fts5(workstream_id UNINDEXED, slug_tok, title_tok, goal_tok, structured_tok, state_tok);
             CREATE TABLE workstreams (id TEXT, scope_id TEXT, slug TEXT, title TEXT, goal TEXT, current_state TEXT, updated_at TEXT, deleted INTEGER);
             INSERT INTO workstreams_fts VALUES ('ws1', 'demo', 'demo', '', '', '');
             INSERT INTO workstreams VALUES ('ws1', 'personal', NULL, 't', 'g', 's', '2026-01-15T00:00:00Z', 0);

             CREATE VIRTUAL TABLE workstream_refs_fts USING fts5(ref_id UNINDEXED, workstream_id UNINDEXED, name_tok, desc_tok, body_tok);
             CREATE TABLE workstream_refs (id TEXT, workstream_id TEXT, name TEXT, description TEXT, content_md TEXT, updated_at TEXT);
             INSERT INTO workstream_refs_fts VALUES ('ref1', 'ws1', 'demo', '', '');
             INSERT INTO workstream_refs VALUES ('ref1', 'ws1', NULL, '', '', '2026-01-15T00:00:00Z');

             CREATE VIRTUAL TABLE learnings_fts USING fts5(learning_id UNINDEXED, dl_id_tok, pattern_tok, slug_tok, summary_tok, details_tok);
             CREATE TABLE learnings (id TEXT, scope_id TEXT, external_dl_id TEXT, source_slug TEXT, summary TEXT, details TEXT, timestamp TEXT);
             INSERT INTO learnings_fts VALUES ('lrn1', 'demo', '', '', 'demo', '');
             INSERT INTO learnings VALUES ('lrn1', 'personal', 'DL-1', NULL, 's', 'd', '2026-01-15T00:00:00Z');

             CREATE VIRTUAL TABLE transcript_turns_fts USING fts5(turn_id UNINDEXED, session_id UNINDEXED, role UNINDEXED, content_tok, signal_tok);
             CREATE TABLE transcript_turns (turn_id TEXT, session_id TEXT, workstream_id TEXT, host TEXT, turn_index TEXT, role TEXT, content TEXT, timestamp TEXT);
             CREATE TABLE transcript_sessions (session_id TEXT, scope_id TEXT, purged INTEGER);
             INSERT INTO transcript_turns_fts VALUES ('t1', 's1', 'user', 'demo', '');
             INSERT INTO transcript_turns VALUES ('t1', 's1', NULL, 'codex', 'not_an_int', 'user', 'demo', '2026-01-15T00:00:00Z');
             INSERT INTO transcript_sessions VALUES ('s1', 'personal', 0);",
        )
        .unwrap();
        let session = SearchReadSession {
            conn: super::super::read_gate::ReadConnGuard::from_parts(conn, gate.acquire_read()),
            _store: std::marker::PhantomData,
        };
        let filter = MemoryFtsFilter {
            scope: &ScopeFilter::All,
            include_inactive: true,
            from_ts: None,
            to_ts: None,
        };
        assert!(session.query_memory_fts("\"demo\"", &filter, 5).is_err());
        assert!(session
            .search_workstreams_fts("\"demo\"", "\"demo\"", &ScopeFilter::All, (None, None), 5)
            .is_err());
        assert!(session
            .search_workstream_refs_fts("\"demo\"", "\"demo\"", &ScopeFilter::All, (None, None), 5)
            .is_err());
        assert!(session
            .search_learnings_fts("\"demo\"", "\"demo\"", &ScopeFilter::All, (None, None), 5)
            .is_err());
        assert!(session
            .search_transcript_turns_fts(
                "\"demo\"",
                "\"demo\"",
                &ScopeFilter::All,
                None,
                (None, None),
                5
            )
            .is_err());
    }
}
