use super::row_mappers::*;
use super::*;

fn list_transcript_remote_objects_in_conn(
    conn: &Connection,
    session_id: &str,
) -> Result<Vec<TranscriptRemoteObjectRecord>> {
    let mut stmt = conn.prepare(
        "SELECT destination_id, remote_key, session_id, chunk_id, blake3_hash, encrypted,
                state, key_fingerprint, updated_at
         FROM transcript_remote_objects
         WHERE session_id = ?1 AND state != 'delete_confirmed'
         ORDER BY destination_id ASC, remote_key ASC",
    )?;
    let rows = stmt.query_map([session_id], map_transcript_remote_object_row)?;
    rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptRemoteObjectRecord {
    pub destination_id: String,
    pub remote_key: String,
    pub session_id: String,
    pub chunk_id: String,
    pub blake3_hash: String,
    pub encrypted: bool,
    pub state: String,
    pub key_fingerprint: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default)]
pub struct AtomicTranscriptPurgePlan {
    pub removed_local_blobs: usize,
    pub remote_objects: Vec<TranscriptRemoteObjectRecord>,
}

pub use super::transcript_activity::WorkstreamActivityEvidence;


impl Store {
    pub fn transcript_session_detail_stats(
        &self,
        session_id: &str,
    ) -> Result<(i64, String, String)> {
        let conn = self.open_read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT role, char_len, content FROM transcript_turns
             WHERE session_id = ?1
             ORDER BY turn_index ASC")?;
        let rows = stmt.query_map([session_id], map_turn_stats_row)?;
        let mut total_chars = 0i64;
        let mut first_user = String::new();
        let mut last_assistant = String::new();
        for r in rows {
            let (role, char_len, content) = r?;
            total_chars += char_len.max(0);
            let trimmed = content.trim();
            if role == "user" && first_user.is_empty() && !trimmed.is_empty() {
                first_user = truncate_preview(trimmed, 160);
            } else if role == "assistant" && !trimmed.is_empty() {
                last_assistant = truncate_preview(trimmed, 200);
            }
        }
        Ok((total_chars, first_user, last_assistant))
    }

    pub fn list_transcript_sessions(
        &self,
        host: Option<&str>,
        workstream_id: Option<&str>,
        undreamed_only: bool,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<TranscriptSessionSummary>, usize)> {
        self.list_transcript_sessions_scoped(
            host,
            workstream_id,
            undreamed_only,
            &ScopeFilter::All,
            limit,
            offset,
        )
    }

    pub fn list_transcript_sessions_scoped(
        &self,
        host: Option<&str>,
        workstream_id: Option<&str>,
        undreamed_only: bool,
        scope: &ScopeFilter,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<TranscriptSessionSummary>, usize)> {
        self.with_read_snapshot(|conn| {
            let mut where_sql = String::from("WHERE purged = 0");
            let mut base_params: Vec<rusqlite::types::Value> = Vec::new();
            push_scope_sql(&mut where_sql, &mut base_params, "scope_id", scope);
            if let Some(h) = host.filter(|s| !s.is_empty() && *s != "all") {
                where_sql.push_str(" AND host = ?");
                base_params.push(h.to_string().into());
            }
            if let Some(ws_id) = workstream_id.filter(|s| !s.is_empty()) {
                let canon_ws = crate::apply::resolve_workstream_canonical_id(conn, ws_id)?;
                where_sql.push_str(" AND workstream_id = ?");
                base_params.push(canon_ws.into());
            }
            if undreamed_only {
                where_sql.push_str(" AND turn_count > 0 AND dreamed_up_to_turn < (turn_count - 1)");
            }
            let total: i64 = conn.query_row(
                &format!("SELECT COUNT(*) FROM transcript_sessions {}", where_sql),
                rusqlite::params_from_iter(base_params.clone()),
                map_i64_col0)?;
            let mut list_params = base_params;
            list_params.push((limit.clamp(1, 200) as i64).into());
            list_params.push((offset as i64).into());
            let order_sql = if undreamed_only {
                "ORDER BY (CASE WHEN EXISTS (SELECT 1 FROM transcript_chunks c WHERE c.session_id = transcript_sessions.session_id AND c.indexed_local = 1 AND c.start_turn_index <= transcript_sessions.dreamed_up_to_turn + 1 AND c.end_turn_index > transcript_sessions.dreamed_up_to_turn) THEN 0 ELSE 1 END) ASC, last_ts DESC, session_id DESC"
            } else {
                "ORDER BY last_ts DESC, session_id DESC"
            };
            let mut stmt = conn.prepare(&format!(
                "SELECT session_id, scope_id, host, cwd, repo_root, workstream_id,
                        turn_count, user_turn_count, signal_count, dreamed_up_to_turn,
                        first_ts, last_ts, purged
                 FROM transcript_sessions {} {} LIMIT ? OFFSET ?",
                where_sql, order_sql
            ))?;
            let rows = stmt.query_map(
                rusqlite::params_from_iter(list_params),
                map_transcript_session_row)?;
            let items = rows.collect::<rusqlite::Result<Vec<_>>>()?;
            Ok((items, total.max(0) as usize))
        })
    }

    pub fn get_transcript_session(&self, session_id: &str) -> Result<Option<TranscriptSessionSummary>> {
        let conn = self.open_read_conn()?;
        conn.query_row(
            "SELECT session_id, scope_id, host, cwd, repo_root, workstream_id,
                    turn_count, user_turn_count, signal_count, dreamed_up_to_turn,
                    first_ts, last_ts, purged
             FROM transcript_sessions WHERE session_id = ?1",
            [session_id],
            map_transcript_session_row,
        )
        .optional()
        .map_err(Into::into)
    }

    /// Return chunk-attributed transcript turn timestamps (grouped by session) and count-only
    /// unhydrated chunk counts for a canonical workstream inside a single MVCC read snapshot.
    ///
    /// Preserves per-chunk workstream boundaries (`transcript_chunks.raw_workstream_id`) when a
    /// single coding session spans multiple workstreams, matching `apply/transcript.rs`'s
    /// `MIN(canonical_ws)` tie-break on overlapping chunks and falling back to session-level
    /// `workstream_id` only when no chunk carries a `raw_workstream_id`.
    pub fn workstream_activity_evidence(
        &self,
        workstream_id: &str,
    ) -> Result<WorkstreamActivityEvidence> {
        self.with_read_snapshot(|conn| {
            let canon_ws = crate::apply::resolve_workstream_canonical_id(conn, workstream_id)?;
            super::transcript_activity::workstream_activity_evidence_in_conn(
                conn,
                &canon_ws,
                &ScopeFilter::All,
            )
        })
    }

    pub fn read_transcript_turns(
        &self,
        session_id: &str,
        from_turn: i64,
        limit: usize,
    ) -> Result<Vec<TranscriptTurn>> {
        let conn = self.open_read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT t.turn_id, t.session_id, t.workstream_id, t.host, t.turn_index, t.source_seq,
                    t.role, t.phase, t.timestamp, t.content, t.tool_calls_json, t.signal_tags_json,
                    t.redacted, t.char_len
             FROM transcript_turns t
             JOIN transcript_sessions s ON s.session_id = t.session_id
             WHERE t.session_id = ?1 AND s.purged = 0 AND t.turn_index >= ?2
             ORDER BY t.turn_index ASC
             LIMIT ?3")?;
        let rows = stmt.query_map(
            params![session_id, from_turn.max(0), limit.clamp(1, 500) as i64],
            map_transcript_turn_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    pub fn list_undreamed_turns(&self, only_signaled: bool, limit: usize) -> Result<Vec<TranscriptTurn>> {
        let conn = self.open_read_conn()?;
        let sig_clause = if only_signaled {
            " AND t.signal_tags_json != '[]'"
        } else {
            ""
        };
        let mut stmt = conn.prepare(&format!(
            "SELECT t.turn_id, t.session_id, t.workstream_id, t.host, t.turn_index, t.source_seq,
                    t.role, t.phase, t.timestamp, t.content, t.tool_calls_json, t.signal_tags_json,
                    t.redacted, t.char_len
             FROM transcript_turns t
             JOIN transcript_sessions s ON s.session_id = t.session_id
             WHERE s.purged = 0 AND t.turn_index > s.dreamed_up_to_turn{}
             ORDER BY t.timestamp DESC, t.turn_index DESC
             LIMIT ?1",
            sig_clause
        ))?;
        let rows = stmt.query_map([limit.clamp(1, 500) as i64], map_transcript_turn_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    /// Return undreamed signaled turns scoped strictly to `session_bounds` (the gathered dream
    /// candidate sessions), ordered deterministically by session recency and monotonic
    /// `turn_index ASC` within each session so older ungathered sessions cannot starve gathered
    /// sessions and late-timestamped turns never jump ahead of earlier `turn_index`es (`S4_12`).
    pub fn list_undreamed_signaled_turns_for_sessions(
        &self,
        session_bounds: &BTreeMap<String, i64>,
        limit: usize,
    ) -> Result<Vec<TranscriptTurn>> {
        if session_bounds.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.open_read_conn()?;
        let bound_clauses = vec!["(t.session_id = ? AND t.turn_index <= ?)"; session_bounds.len()]
            .join(" OR ");
        let sql = format!(
            "SELECT t.turn_id, t.session_id, t.workstream_id, t.host, t.turn_index, t.source_seq,
                    t.role, t.phase, t.timestamp, t.content, t.tool_calls_json, t.signal_tags_json,
                    t.redacted, t.char_len
             FROM transcript_turns t
             JOIN transcript_sessions s ON s.session_id = t.session_id
             WHERE s.purged = 0
               AND ({})
               AND t.turn_index > s.dreamed_up_to_turn
               AND t.signal_tags_json != '[]'
             ORDER BY s.last_ts DESC, t.session_id ASC, t.turn_index ASC
             LIMIT ?",
            bound_clauses
        );
        let mut params_v: Vec<rusqlite::types::Value> = Vec::with_capacity(session_bounds.len() * 2 + 1);
        for (sid, &max_turn) in session_bounds {
            params_v.push(sid.clone().into());
            params_v.push(max_turn.into());
        }
        params_v.push((limit.clamp(1, 500) as i64).into());
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(
            rusqlite::params_from_iter(params_v.drain(..)),
            map_transcript_turn_row,
        )?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    /// Return all undreamed signaled `turn_index`es in `(after_turn, max_turn]` in ascending
    /// `turn_index` order so watermark clamping checks every omitted signal across the full
    /// undreamed range regardless of timestamp skew (`S4_12`).
    pub fn list_undreamed_signaled_turn_indices_in_range(
        &self,
        session_id: &str,
        after_turn: i64,
        max_turn: i64,
    ) -> Result<Vec<i64>> {
        if after_turn >= max_turn {
            return Ok(Vec::new());
        }
        let conn = self.open_read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT turn_index FROM transcript_turns
             WHERE session_id = ?1 AND turn_index > ?2 AND turn_index <= ?3
               AND signal_tags_json != '[]'
             ORDER BY turn_index ASC",
        )?;
        let rows = stmt.query_map(params![session_id, after_turn, max_turn], map_i64_col0)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    /// Return `(contiguous_local_turn_count, contiguous_watermark)` for turns strictly after
    /// `dreamed_up_to` that form an unbroken, locally hydrated prefix (`P1-05`).
    /// Never advances past a missing or unhydrated earlier chunk (`indexed_local = 0`).
    pub fn contiguous_dreamable_turn_stats(
        &self,
        session_id: &str,
        dreamed_up_to: i64,
    ) -> Result<(i64, i64)> {
        let conn = self.open_read_conn()?;
        let chunks: Vec<(i64, i64, i64)> = {
            let mut stmt = conn.prepare(
                "SELECT start_turn_index, end_turn_index, indexed_local
                 FROM transcript_chunks
                 WHERE session_id = ?1
                 ORDER BY start_turn_index ASC, end_turn_index ASC",
            )?;
            let rows = stmt.query_map([session_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let local_indices: Vec<i64> = {
            let mut stmt = conn.prepare(
                "SELECT turn_index FROM transcript_turns
                 WHERE session_id = ?1 AND turn_index > ?2
                 ORDER BY turn_index ASC",
            )?;
            let rows = stmt.query_map(params![session_id, dreamed_up_to], map_i64_col0)?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        if local_indices.is_empty() {
            return Ok((0, dreamed_up_to));
        }
        let mut expected_next = dreamed_up_to + 1;
        let mut contiguous_max = dreamed_up_to;
        if !chunks.is_empty() {
            let local_set: std::collections::HashSet<i64> =
                local_indices.iter().copied().collect();
            for (start_idx, end_idx, indexed_local) in chunks {
                if end_idx <= dreamed_up_to {
                    continue;
                }
                if start_idx > expected_next || indexed_local == 0 || !local_set.contains(&end_idx) {
                    break;
                }
                contiguous_max = contiguous_max.max(end_idx);
                expected_next = contiguous_max + 1;
            }
        } else {
            for idx in &local_indices {
                if *idx != expected_next {
                    break;
                }
                contiguous_max = *idx;
                expected_next = contiguous_max + 1;
            }
        }
        let count = local_indices
            .iter()
            .filter(|&&i| i <= contiguous_max)
            .count() as i64;
        Ok((count, contiguous_max))
    }

    /// Return `(local_turn_count, max_local_turn_index)` for locally indexed turns of a session.
    /// `max_local_turn_index` is `-1` when no turns are indexed locally.
    pub fn local_indexed_turn_stats(&self, session_id: &str) -> Result<(i64, i64)> {
        let conn = self.open_read_conn()?;
        conn.query_row(
            "SELECT COUNT(*), COALESCE(MAX(turn_index), -1) FROM transcript_turns WHERE session_id = ?1",
            [session_id],
            map_i64_pair_row,
        )
        .map_err(Into::into)
    }

    pub fn list_transcript_remote_objects(
        &self,
        session_id: &str,
    ) -> Result<Vec<TranscriptRemoteObjectRecord>> {
        let conn = self.open_read_conn()?;
        list_transcript_remote_objects_in_conn(&conn, session_id)
    }

    pub fn list_remote_objects_for_chunk(
        &self,
        destination_id: &str,
        chunk_id: &str,
    ) -> Result<Vec<TranscriptRemoteObjectRecord>> {
        let conn = self.open_read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT destination_id, remote_key, session_id, chunk_id, blake3_hash, encrypted,
                    state, key_fingerprint, updated_at
             FROM transcript_remote_objects
             WHERE destination_id = ?1 AND chunk_id = ?2 AND state != 'delete_confirmed'
             ORDER BY updated_at DESC, remote_key DESC",
        )?;
        let rows = stmt.query_map(
            params![destination_id, chunk_id],
            map_transcript_remote_object_row,
        )?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    /// Monotonic seqlock generation counter for `transcript_remote_objects` mutations.
    /// Even values indicate idle state; odd values indicate a commit or DB swap is in flight.
    pub fn transcript_remote_objects_gen(&self) -> u64 {
        self.shared()
            .transcript_remote_objects_gen
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Bulk-load all non-confirmed remote transcript object receipts across `destination_ids`,
    /// deduplicated by `(destination_id, remote_key)` and grouped by `chunk_id` in newest-first
    /// order (`updated_at DESC, remote_key DESC`) matching [`Self::list_remote_objects_for_chunk`].
    pub fn list_remote_objects_for_destinations(
        &self,
        destination_ids: &[String],
    ) -> Result<std::collections::HashMap<String, Vec<TranscriptRemoteObjectRecord>>> {
        Ok(self
            .list_remote_objects_for_destinations_with_gen(destination_ids)?
            .1)
    }

    /// MVCC-atomic bulk-load of non-confirmed `transcript_remote_objects` receipts across
    /// `destination_ids` paired with a verified stable even generation token (`Some(g)` iff
    /// no concurrent `transcript_remote_objects` commit or shadow swap overlapped the read).
    pub fn list_remote_objects_for_destinations_with_gen(
        &self,
        destination_ids: &[String],
    ) -> Result<(
        Option<u64>,
        std::collections::HashMap<String, Vec<TranscriptRemoteObjectRecord>>,
    )> {
        self.shared().ensure_reads_clean()?;
        let gen_before = self.transcript_remote_objects_gen();
        let mut by_chunk: std::collections::HashMap<String, Vec<TranscriptRemoteObjectRecord>> =
            std::collections::HashMap::new();
        if !destination_ids.is_empty() {
            self.with_read_snapshot(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT destination_id, remote_key, session_id, chunk_id, blake3_hash, encrypted,
                            state, key_fingerprint, updated_at
                     FROM transcript_remote_objects
                     WHERE destination_id = ?1 AND state != 'delete_confirmed'
                     ORDER BY chunk_id ASC, updated_at DESC, remote_key DESC",
                )?;
                let mut seen: HashSet<(String, String)> = HashSet::new();
                for dest_id in destination_ids {
                    let rows = stmt.query_map([dest_id.as_str()], map_transcript_remote_object_row)?;
                    for row in rows {
                        let rec = row?;
                        if seen.insert((rec.destination_id.clone(), rec.remote_key.clone())) {
                            by_chunk.entry(rec.chunk_id.clone()).or_default().push(rec);
                        }
                    }
                }
                Ok(())
            })?;
            if destination_ids.len() > 1 {
                for recs in by_chunk.values_mut() {
                    recs.sort_by(|a, b| {
                        b.updated_at
                            .cmp(&a.updated_at)
                            .then_with(|| b.remote_key.cmp(&a.remote_key))
                    });
                }
            }
        }
        let stable_gen = (gen_before % 2 == 0
            && self.transcript_remote_objects_gen() == gen_before)
            .then_some(gen_before);
        Ok((stable_gen, by_chunk))
    }

    /// Return all non-confirmed remote transcript objects eligible for background deletion:
    /// objects belonging to a purged session OR objects marked `retiring` / `delete_recheck_pending`.
    pub fn list_pending_remote_transcript_cleanup(
        &self,
    ) -> Result<Vec<TranscriptRemoteObjectRecord>> {
        let conn = self.open_read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT o.destination_id, o.remote_key, o.session_id, o.chunk_id, o.blake3_hash,
                    o.encrypted, o.state, o.key_fingerprint, o.updated_at
             FROM transcript_remote_objects o
             WHERE o.state != 'delete_confirmed'
               AND (
                   o.state IN ('retiring', 'delete_recheck_pending')
                   OR EXISTS (
                       SELECT 1 FROM transcript_sessions s
                       WHERE s.session_id = o.session_id AND s.purged != 0
                   )
               )
             ORDER BY o.destination_id ASC, o.remote_key ASC",
        )?;
        let rows = stmt.query_map([], map_transcript_remote_object_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    pub fn has_pending_remote_transcript_cleanup(&self) -> Result<bool> {
        let conn = self.open_read_conn()?;
        let exists: i64 = conn.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM transcript_remote_objects o
                WHERE o.state != 'delete_confirmed'
                  AND (
                      o.state IN ('retiring', 'delete_recheck_pending')
                      OR EXISTS (
                          SELECT 1 FROM transcript_sessions s
                          WHERE s.session_id = o.session_id AND s.purged != 0
                      )
                  )
            )",
            [],
            map_i64_col0,
        )?;
        Ok(exists != 0)
    }

    /// Atomically commit `TranscriptSessionPurged` inside ONE serialized writer transaction & OpLog
    /// batch, returning all durable `transcript_remote_objects` targets for remote cleanup.
    pub fn purge_transcript_session_atomic(
        &self,
        session_id: &str,
        actor: ActorRef,
    ) -> Result<AtomicTranscriptPurgePlan> {
        self.with_writer((session_id, actor), |shared, ws, (session_id, actor)| {
            let existing_safe_files: Vec<PathBuf> = {
                let mut stmt = ws
                    .conn
                    .prepare("SELECT blob_rel_path FROM transcript_chunks WHERE session_id = ?1")?;
                let rows = stmt.query_map([session_id], map_string_col0)?;
                let rels: Vec<String> = rows.collect::<rusqlite::Result<Vec<_>>>()?;
                rels.into_iter()
                    .filter_map(|rel| {
                        crate::apply::safe_transcript_blob_path(&shared.data_store_dir, &rel)
                    })
                    .filter(|p| p.exists())
                    .collect()
            };
            let scoped_ops = vec![(
                DEFAULT_SCOPE_ID.to_string(),
                OpPayload::TranscriptSessionPurged {
                    session_id: session_id.to_string(),
                    timestamp: now_utc_rfc3339(),
                },
            )];
            shared.commit_scoped_ops_locked_with_durability(
                ws,
                actor,
                scoped_ops,
                &[],
                None,
            )?;
            let _ = ws.conn.execute(
                "DELETE FROM transcript_ingest_cursors WHERE session_id = ?1",
                [session_id],
            );
            let remote_objects = list_transcript_remote_objects_in_conn(&ws.conn, session_id)?;
            let removed_local_blobs = existing_safe_files.iter().filter(|p| !p.exists()).count();
            Ok(AtomicTranscriptPurgePlan {
                removed_local_blobs,
                remote_objects,
            })
        })
    }

    pub fn purge_transcript_session(&self, session_id: &str, actor: ActorRef) -> Result<usize> {
        Ok(self
            .purge_transcript_session_atomic(session_id, actor)?
            .removed_local_blobs)
    }

    pub fn list_dream_runs(&self, limit: usize) -> Result<Vec<DreamRun>> {
        let conn = self.open_read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT run_id, scope_id, mode, status, executor, lease_expires_at,
                    sessions_covered_json, session_watermarks_json, turns_scanned, proposals_created, notes,
                    started_at, completed_at
             FROM dream_runs ORDER BY started_at DESC LIMIT ?1")?;
        let rows = stmt.query_map([limit.clamp(1, 100) as i64], map_dream_run_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    pub fn get_dream_run(&self, run_id: &str) -> Result<Option<DreamRun>> {
        let conn = self.open_read_conn()?;
        conn.query_row(
            "SELECT run_id, scope_id, mode, status, executor, lease_expires_at,
                    sessions_covered_json, session_watermarks_json, turns_scanned, proposals_created, notes,
                    started_at, completed_at
             FROM dream_runs WHERE run_id = ?1",
            [run_id],
            map_dream_run_row,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn get_active_dream_lease(&self, now_iso: &str) -> Result<Option<DreamRun>> {
        let conn = self.open_read_conn()?;
        conn.query_row(
            "SELECT run_id, scope_id, mode, status, executor, lease_expires_at,
                    sessions_covered_json, session_watermarks_json, turns_scanned, proposals_created, notes,
                    started_at, completed_at
             FROM dream_runs
             WHERE status = 'running' AND lease_expires_at > ?1
             ORDER BY started_at DESC LIMIT 1",
            [now_iso],
            map_dream_run_row,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn list_active_dream_leases(&self, now_iso: &str) -> Result<Vec<DreamRun>> {
        let conn = self.open_read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT run_id, scope_id, mode, status, executor, lease_expires_at,
                    sessions_covered_json, session_watermarks_json, turns_scanned, proposals_created, notes,
                    started_at, completed_at
             FROM dream_runs
             WHERE status = 'running' AND lease_expires_at > ?1
             ORDER BY run_id ASC",
        )?;
        let rows = stmt.query_map([now_iso], map_dream_run_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    pub fn list_transcript_chunks_for_sync(&self) -> Result<Vec<TranscriptChunkSyncRecord>> {
        let conn = self.open_read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT c.chunk_id, c.session_id, c.blob_rel_path, c.blake3_hash, c.indexed_local
             FROM transcript_chunks c
             JOIN transcript_sessions s ON s.session_id = c.session_id
             WHERE s.purged = 0
             ORDER BY c.created_at ASC, c.chunk_id ASC")?;
        let rows = stmt.query_map([], map_transcript_chunk_sync_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }


    pub fn hydrate_local_transcript_chunk(
        &self,
        chunk_id: &str,
        blob_rel_path: &str,
        expected_blake3: &str,
        compressed_bytes: &[u8],
    ) -> Result<HydrateChunkOutcome> {
        let Some(blob_path) =
            crate::apply::safe_transcript_blob_path(&self.shared().data_store_dir, blob_rel_path)
        else {
            return Err(anyhow!(
                "invalid transcript blob_rel_path: {}",
                blob_rel_path
            ));
        };
        self.with_writer(
            (chunk_id, blob_rel_path, expected_blake3, compressed_bytes, &blob_path),
            |_, ws, (chunk_id, blob_rel_path, expected_blake3, compressed_bytes, blob_path)| {
                super::commit::ensure_projection_clean(ws)?;
                let tx = ws.conn.transaction()?;
                let live_purged: Option<i64> = tx
                    .query_row(
                        "SELECT s.purged FROM transcript_chunks c
                         JOIN transcript_sessions s ON s.session_id = c.session_id
                         WHERE c.chunk_id = ?1",
                        [chunk_id],
                        |r| r.get(0),
                    )
                    .optional()?;
                match live_purged {
                    None => {
                        if is_chunk_session_purged_in_tx(&tx, chunk_id, blob_rel_path)? {
                            return Ok(HydrateChunkOutcome::SkippedPurged);
                        }
                        return Ok(HydrateChunkOutcome::SkippedMissing);
                    }
                    Some(p) if p != 0 => return Ok(HydrateChunkOutcome::SkippedPurged),
                    Some(_) => {}
                }
                let turn_ids = index_transcript_chunk_bytes(&tx, compressed_bytes, expected_blake3)?;
                for turn_id in &turn_ids {
                    reindex_transcript_turn_fts(&tx, turn_id)?;
                }
                let updated = tx.execute(
                    "UPDATE transcript_chunks SET indexed_local = 1 WHERE chunk_id = ?1",
                    [chunk_id],
                )?;
                if updated == 0 {
                    return Ok(HydrateChunkOutcome::SkippedMissing);
                }
                crate::replica::atomic_write_bytes(blob_path, compressed_bytes)?;
                tx.commit()?;
                Ok(HydrateChunkOutcome::Hydrated(turn_ids.len()))
            },
        )
    }
}

fn is_chunk_session_purged_in_tx(
    tx: &rusqlite::Transaction<'_>,
    chunk_id: &str,
    blob_rel_path: &str,
) -> Result<bool> {
    let remote_purged: Option<i64> = tx
        .query_row(
            "SELECT 1 FROM transcript_remote_objects o
             JOIN transcript_sessions s ON s.session_id = o.session_id
             WHERE o.chunk_id = ?1 AND s.purged != 0
             LIMIT 1",
            [chunk_id],
            |r| r.get(0),
        )
        .optional()?;
    if remote_purged.is_some() {
        return Ok(true);
    }
    let maybe_sess = blob_rel_path
        .strip_prefix("blobs/transcripts/")
        .or_else(|| blob_rel_path.strip_prefix("transcripts/"))
        .and_then(|rest| rest.split('/').next())
        .filter(|s| !s.is_empty());
    if let Some(sess) = maybe_sess {
        let purged: Option<i64> = tx
            .query_row(
                "SELECT purged FROM transcript_sessions WHERE session_id = ?1",
                [sess],
                |r| r.get(0),
            )
            .optional()?;
        return Ok(purged.unwrap_or(0) != 0);
    }
    Ok(false)
}

/// Authoritative outcome of hydrating a cold transcript chunk into local storage (`P2-03`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HydrateChunkOutcome {
    Hydrated(usize),
    SkippedPurged,
    SkippedMissing,
}
