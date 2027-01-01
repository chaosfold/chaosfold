//! Chunk-level transcript activity attribution and contiguous-run extraction
//! for a canonical workstream across single- and multi-workstream sessions.

use super::*;

/// Chunk-attributed transcript activity evidence for a single canonical workstream.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkstreamActivityEvidence {
    pub session_turn_timestamps: BTreeMap<String, Vec<String>>,
    /// Contiguous attribution runs per session so intervening turns/chunks belonging to
    /// another workstream (`A -> B -> A`) break burst clustering instead of bridging across B.
    pub session_turn_runs: BTreeMap<String, Vec<Vec<String>>>,
    pub session_count: usize,
    pub unhydrated_chunk_count: usize,
}

struct ActivityChunkRow {
    start_turn_index: i64,
    end_turn_index: i64,
    canonical_ws: Option<String>,
    indexed_local: bool,
}

fn load_session_activity_chunks(
    conn: &Connection,
    session_id: &str,
) -> Result<Vec<ActivityChunkRow>> {
    let mut stmt = conn.prepare(
        "SELECT c.start_turn_index, c.end_turn_index,
                COALESCE(a.canonical_id, NULLIF(c.raw_workstream_id, '')),
                c.indexed_local
         FROM transcript_chunks c
         LEFT JOIN workstream_id_aliases a ON a.alias_id = c.raw_workstream_id
         WHERE c.session_id = ?1
         ORDER BY c.start_turn_index ASC, c.chunk_id ASC",
    )?;
    let rows = stmt.query_map([session_id], |row| {
        Ok(ActivityChunkRow {
            start_turn_index: row.get(0)?,
            end_turn_index: row.get(1)?,
            canonical_ws: row.get(2)?,
            indexed_local: row.get::<_, i64>(3)? != 0,
        })
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
}

fn merge_integer_intervals(mut intervals: Vec<(i64, i64)>) -> Vec<(i64, i64)> {
    if intervals.is_empty() {
        return intervals;
    }
    intervals.sort_unstable();
    let mut merged: Vec<(i64, i64)> = Vec::with_capacity(intervals.len());
    let mut cur = intervals[0];
    for (s, e) in intervals.into_iter().skip(1) {
        if s <= cur.1.saturating_add(1) {
            cur.1 = cur.1.max(e);
        } else {
            merged.push(cur);
            cur = (s, e);
        }
    }
    merged.push(cur);
    merged
}

fn interval_fully_covered(merged: &[(i64, i64)], start: i64, end: i64) -> bool {
    let idx = merged.partition_point(|&(s, _)| s <= start);
    idx > 0 && merged[idx - 1].1 >= end
}

fn subtract_merged_intervals(
    start: i64,
    end: i64,
    sub: &[(i64, i64)],
    out: &mut Vec<(i64, i64)>,
) {
    let mut cur = start;
    let idx = sub.partition_point(|&(_, e)| e < cur);
    for &(s, e) in &sub[idx..] {
        if s > end {
            break;
        }
        if s > cur {
            out.push((cur, s.saturating_sub(1)));
        }
        if e >= end {
            return;
        }
        cur = e.saturating_add(1);
    }
    if cur <= end {
        out.push((cur, end));
    }
}

fn intervals_intersect(merged: &[(i64, i64)], start: i64, end: i64) -> bool {
    if start > end || merged.is_empty() {
        return false;
    }
    let idx = merged.partition_point(|&(_, e)| e < start);
    idx < merged.len() && merged[idx].0 <= end
}

/// Build the merged turn-index intervals owned by a non-`canon_ws` workstream (or unbound
/// chunk in a chunk-labelled session), matching exact `min(canonical_ws)` tie-breaking:
/// - Any valid chunk with `w < canon_ws` always wins `[start, end]`.
/// - Any valid chunk with `w > canon_ws` (or `None` when `!legacy_session_match`) owns only
///   the sub-intervals not covered by any `canon_ws` chunk.
fn build_non_canon_owner_intervals(
    chunks: &[ActivityChunkRow],
    canon_ws: &str,
    legacy_session_match: bool,
) -> Vec<(i64, i64)> {
    let mut canon_ranges = Vec::new();
    let mut lt_ranges = Vec::new();
    let mut other_ranges = Vec::new();
    for c in chunks {
        if c.start_turn_index > c.end_turn_index {
            continue;
        }
        let iv = (c.start_turn_index, c.end_turn_index);
        match c.canonical_ws.as_deref() {
            Some(w) if w == canon_ws => canon_ranges.push(iv),
            Some(w) if w < canon_ws => lt_ranges.push(iv),
            Some(_) => other_ranges.push(iv),
            None if !legacy_session_match => other_ranges.push(iv),
            None => {}
        }
    }
    let merged_canon = merge_integer_intervals(canon_ranges);
    let merged_other = merge_integer_intervals(other_ranges);
    let mut non_canon = lt_ranges;
    for (s, e) in merged_other {
        subtract_merged_intervals(s, e, &merged_canon, &mut non_canon);
    }
    merge_integer_intervals(non_canon)
}

fn count_unshadowed_unhydrated_chunks(
    chunks: &[ActivityChunkRow],
    canon_ws: &str,
    legacy_session_match: bool,
) -> (usize, bool) {
    let matches_ws = |c: &ActivityChunkRow| {
        c.canonical_ws.as_deref() == Some(canon_ws)
            || (c.canonical_ws.is_none() && legacy_session_match)
    };
    let mut blockers = Vec::new();
    let mut has_hydrated_or_legacy = chunks.is_empty() && legacy_session_match;
    for c in chunks {
        if c.start_turn_index > c.end_turn_index {
            continue;
        }
        let is_ws = matches_ws(c);
        if is_ws && c.indexed_local {
            has_hydrated_or_legacy = true;
            blockers.push((c.start_turn_index, c.end_turn_index));
        } else if c.canonical_ws.as_deref().is_some_and(|w| w < canon_ws) {
            blockers.push((c.start_turn_index, c.end_turn_index));
        }
    }
    let merged_blockers = merge_integer_intervals(blockers);
    let mut unhydrated = 0usize;
    for c in chunks {
        if c.start_turn_index <= c.end_turn_index
            && matches_ws(c)
            && !c.indexed_local
            && !interval_fully_covered(&merged_blockers, c.start_turn_index, c.end_turn_index)
        {
            unhydrated += 1;
        }
    }
    (unhydrated, has_hydrated_or_legacy)
}

struct ActiveChunkSweep<'a> {
    chunks: &'a [ActivityChunkRow],
    canon_ws: &'a str,
    next_chunk: usize,
    heap: std::collections::BinaryHeap<std::cmp::Reverse<(i64, usize)>>,
    ws_counts: BTreeMap<&'a str, usize>,
    hydrated_canon: usize,
    hydrated_legacy: usize,
}

impl<'a> ActiveChunkSweep<'a> {
    fn new(chunks: &'a [ActivityChunkRow], canon_ws: &'a str) -> Self {
        Self {
            chunks,
            canon_ws,
            next_chunk: 0,
            heap: std::collections::BinaryHeap::new(),
            ws_counts: BTreeMap::new(),
            hydrated_canon: 0,
            hydrated_legacy: 0,
        }
    }

    fn update_chunk(&mut self, c: &'a ActivityChunkRow, enter: bool) {
        if let Some(ws) = c.canonical_ws.as_deref() {
            if enter {
                *self.ws_counts.entry(ws).or_insert(0) += 1;
            } else if let Some(cnt) = self.ws_counts.get_mut(ws) {
                *cnt -= 1;
                if *cnt == 0 {
                    self.ws_counts.remove(ws);
                }
            }
            if c.indexed_local && ws == self.canon_ws {
                self.hydrated_canon = if enter {
                    self.hydrated_canon + 1
                } else {
                    self.hydrated_canon.saturating_sub(1)
                };
            }
        } else if c.indexed_local {
            self.hydrated_legacy = if enter {
                self.hydrated_legacy + 1
            } else {
                self.hydrated_legacy.saturating_sub(1)
            };
        }
    }

    /// Advance the active-chunk window to `turn_idx`, ignoring malformed inverted ranges.
    fn advance_to(&mut self, turn_idx: i64) {
        while self.next_chunk < self.chunks.len()
            && self.chunks[self.next_chunk].start_turn_index <= turn_idx
        {
            let c = &self.chunks[self.next_chunk];
            if c.start_turn_index <= c.end_turn_index && c.end_turn_index >= turn_idx {
                self.heap.push(std::cmp::Reverse((c.end_turn_index, self.next_chunk)));
                self.update_chunk(c, true);
            }
            self.next_chunk += 1;
        }
        while self
            .heap
            .peek()
            .is_some_and(|std::cmp::Reverse((end_idx, _))| *end_idx < turn_idx)
        {
            if let Some(std::cmp::Reverse((_, idx))) = self.heap.pop() {
                self.update_chunk(&self.chunks[idx], false);
            }
        }
    }

    fn is_attributed(&self, legacy_session_match: bool) -> bool {
        match self.ws_counts.keys().next().copied() {
            Some(min_ws) => min_ws == self.canon_ws && self.hydrated_canon > 0,
            None => legacy_session_match && (self.chunks.is_empty() || self.hydrated_legacy > 0),
        }
    }
}

fn collect_attributed_turn_runs(
    conn: &Connection,
    session_id: &str,
    chunks: &[ActivityChunkRow],
    canon_ws: &str,
    legacy_session_match: bool,
) -> Result<Vec<Vec<String>>> {
    let mut stmt = conn.prepare(
        "SELECT turn_index, timestamp FROM transcript_turns
         WHERE session_id = ?1
         ORDER BY turn_index ASC, timestamp ASC",
    )?;
    let turns = stmt
        .query_map([session_id], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let non_canon = build_non_canon_owner_intervals(chunks, canon_ws, legacy_session_match);
    let mut sweep = ActiveChunkSweep::new(chunks, canon_ws);
    let mut runs: Vec<Vec<String>> = Vec::new();
    let mut cur_run: Vec<String> = Vec::new();
    let mut last_run_turn: Option<i64> = None;
    for (turn_idx, ts) in turns {
        sweep.advance_to(turn_idx);
        if sweep.is_attributed(legacy_session_match) {
            if let Some(prev) = last_run_turn {
                if let (Some(gap_start), Some(gap_end)) =
                    (prev.checked_add(1), turn_idx.checked_sub(1))
                {
                    if intervals_intersect(&non_canon, gap_start, gap_end) && !cur_run.is_empty() {
                        runs.push(std::mem::take(&mut cur_run));
                        last_run_turn = None;
                    }
                }
            }
            if !ts.is_empty() && chrono::DateTime::parse_from_rfc3339(ts.trim()).is_ok() {
                cur_run.push(ts);
                last_run_turn = Some(turn_idx);
            }
        } else if !cur_run.is_empty() {
            runs.push(std::mem::take(&mut cur_run));
            last_run_turn = None;
        }
    }
    if !cur_run.is_empty() {
        runs.push(cur_run);
    }
    Ok(runs)
}

fn collect_session_workstream_activity(
    conn: &Connection,
    session_id: &str,
    session_canon_ws: Option<&str>,
    canon_ws: &str,
    out: &mut WorkstreamActivityEvidence,
) -> Result<()> {
    let chunks: Vec<ActivityChunkRow> = load_session_activity_chunks(conn, session_id)?
        .into_iter()
        .filter(|c| c.start_turn_index <= c.end_turn_index)
        .collect();
    let has_any_chunk_ws = chunks.iter().any(|c| c.canonical_ws.is_some());
    let legacy_session_match = !has_any_chunk_ws && session_canon_ws == Some(canon_ws);
    let (unhydrated_for_ws, has_hydrated_or_legacy) =
        count_unshadowed_unhydrated_chunks(&chunks, canon_ws, legacy_session_match);
    let matched_runs = if has_hydrated_or_legacy {
        collect_attributed_turn_runs(conn, session_id, &chunks, canon_ws, legacy_session_match)?
    } else {
        Vec::new()
    };
    if !matched_runs.is_empty() || unhydrated_for_ws > 0 {
        out.session_count += 1;
        out.unhydrated_chunk_count += unhydrated_for_ws;
        if !matched_runs.is_empty() {
            let flat: Vec<String> = matched_runs.iter().flatten().cloned().collect();
            out.session_turn_timestamps
                .insert(session_id.to_string(), flat);
            out.session_turn_runs
                .insert(session_id.to_string(), matched_runs);
        }
    }
    Ok(())
}

pub(super) fn workstream_activity_evidence_in_conn(
    conn: &Connection,
    canon_ws: &str,
    scope: &ScopeFilter,
) -> Result<WorkstreamActivityEvidence> {
    let mut sql = String::from(
        "SELECT s.session_id,
                COALESCE(sa.canonical_id, NULLIF(s.workstream_id, ''))
         FROM transcript_sessions s
         LEFT JOIN workstream_id_aliases sa ON sa.alias_id = s.workstream_id
         WHERE s.purged = 0
           AND (
             COALESCE(sa.canonical_id, NULLIF(s.workstream_id, '')) = ?
             OR EXISTS (
               SELECT 1 FROM transcript_chunks c
               LEFT JOIN workstream_id_aliases a ON a.alias_id = c.raw_workstream_id
               WHERE c.session_id = s.session_id
                 AND c.raw_workstream_id IS NOT NULL
                 AND c.raw_workstream_id != ''
                 AND COALESCE(a.canonical_id, c.raw_workstream_id) = ?
             )
           )",
    );
    let mut dyn_params: Vec<rusqlite::types::Value> = vec![
        canon_ws.to_string().into(),
        canon_ws.to_string().into(),
    ];
    push_scope_sql(&mut sql, &mut dyn_params, "s.scope_id", scope);
    sql.push_str(" ORDER BY s.session_id ASC");
    let mut sess_stmt = conn.prepare(&sql)?;
    let candidates = sess_stmt
        .query_map(rusqlite::params_from_iter(dyn_params), |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = WorkstreamActivityEvidence::default();
    for (sid, s_ws) in candidates {
        collect_session_workstream_activity(conn, &sid, s_ws.as_deref(), canon_ws, &mut out)?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interval_algebra_and_non_canon_ownership_handle_all_branches() {
        assert!(merge_integer_intervals(vec![]).is_empty());
        assert_eq!(
            merge_integer_intervals(vec![(5, 7), (1, 2), (3, 4), (10, 12)]),
            vec![(1, 7), (10, 12)]
        );
        assert!(!intervals_intersect(&[], 0, 5));
        assert!(!intervals_intersect(&[(2, 4)], 5, 3));
        assert!(!intervals_intersect(&[(2, 4)], 5, 8));
        assert!(intervals_intersect(&[(2, 4)], 4, 8));

        let mut out = Vec::new();
        subtract_merged_intervals(0, 10, &[(2, 3), (6, 7), (12, 15)], &mut out);
        assert_eq!(out, vec![(0, 1), (4, 5), (8, 10)]);
        let mut covered = Vec::new();
        subtract_merged_intervals(2, 5, &[(0, 10)], &mut covered);
        assert!(covered.is_empty());

        let chunks = vec![
            ActivityChunkRow { start_turn_index: 0, end_turn_index: 1, canonical_ws: Some("ws_b".into()), indexed_local: true },
            ActivityChunkRow { start_turn_index: 2, end_turn_index: 3, canonical_ws: Some("ws_a".into()), indexed_local: false },
            ActivityChunkRow { start_turn_index: 1, end_turn_index: 6, canonical_ws: Some("ws_c".into()), indexed_local: false },
            ActivityChunkRow { start_turn_index: 4, end_turn_index: 5, canonical_ws: Some("ws_b".into()), indexed_local: true },
            ActivityChunkRow { start_turn_index: 8, end_turn_index: 9, canonical_ws: None, indexed_local: false },
            ActivityChunkRow { start_turn_index: 9, end_turn_index: 7, canonical_ws: Some("ws_z".into()), indexed_local: false },
        ];
        // For ws_b: ws_a < ws_b always wins [2,3]; ws_c > ws_b & None lose [0,1] and [4,5] -> owns [2,3], [6,6], [8,9]
        let non_canon = build_non_canon_owner_intervals(&chunks, "ws_b", false);
        assert_eq!(non_canon, vec![(2, 3), (6, 6), (8, 9)]);
        // In legacy mode, unbound None chunks are ignored
        let legacy_non_canon = build_non_canon_owner_intervals(&chunks, "ws_b", true);
        assert_eq!(legacy_non_canon, vec![(2, 3), (6, 6)]);
    }
}
