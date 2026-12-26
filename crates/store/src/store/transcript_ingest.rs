use super::commit::ensure_projection_clean;
use super::row_mappers::*;
use super::transcript_chunk::{
    compute_file_prefix_fingerprint_from_file, cursor_matches_expected,
    derive_session_id_from_path, encode_transcript_chunk, file_identity_from_meta,
    path_file_identity, read_complete_tail_bytes_from_file, upsert_ingest_cursor_in_conn,
    write_encoded_transcript_chunk_blob, CursorSnapshot, CursorWrite, EncodedTranscriptChunk,
    FileIdentity,
};
use super::*;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptIngestReport {
    pub session_id: String,
    pub host: String,
    pub skipped: bool,
    pub skip_reason: String,
    pub new_turns: usize,
    pub new_user_turns: usize,
    pub new_signal_turns: usize,
    pub byte_offset: i64,
    pub chunk_id: Option<String>,
}

fn skipped_ingest_report(
    session_id: String,
    host: String,
    skip_reason: String,
    byte_offset: i64,
) -> TranscriptIngestReport {
    TranscriptIngestReport {
        session_id,
        host,
        skipped: true,
        skip_reason,
        new_turns: 0,
        new_user_turns: 0,
        new_signal_turns: 0,
        byte_offset,
        chunk_id: None,
    }
}

struct IngestCursorState {
    expected: CursorSnapshot,
    session_id: String,
    prev_host: String,
    byte_offset: i64,
    line_count: i64,
    next_turn_index: i64,
    chunk_seq: i64,
    prefix_hash: String,
}

enum CommitChunkOutcome {
    Committed(TranscriptIngestReport),
    CursorStale,
}

struct TranscriptChunkCommit<'a> {
    source_str: &'a str,
    cur: &'a IngestCursorState,
    resolved_ws_id: Option<String>,
    detected_host: String,
    turns: &'a [TranscriptTurn],
    parsed_next_turn: i64,
    new_offset: i64,
    new_line_count: i64,
    file_size: i64,
    new_prefix_hash: &'a str,
    cwd: &'a str,
    repo_root: &'a str,
    actor: ActorRef,
    now: &'a str,
}

struct IngestFileCtx<'a> {
    source_path: &'a Path,
    source_str: &'a str,
    host_hint: &'a str,
    session_id_override: Option<&'a str>,
    workstream_id: Option<&'a str>,
    cwd: &'a str,
    repo_root: &'a str,
    actor: ActorRef,
}

fn build_transcript_chunk_op(
    req: &TranscriptChunkCommit<'_>,
    run_turns: &[TranscriptTurn],
    encoded: &EncodedTranscriptChunk,
) -> OpPayload {
    OpPayload::TranscriptChunkRecorded {
        chunk_id: encoded.chunk_id.clone(),
        session_id: req.cur.session_id.clone(),
        host: req.detected_host.clone(),
        workstream_id: req.resolved_ws_id.clone(),
        cwd: req.cwd.to_string(),
        repo_root: req.repo_root.to_string(),
        blob_rel_path: encoded.rel_path.clone(),
        blake3_hash: encoded.full_hash.clone(),
        start_turn_index: run_turns[0].turn_index,
        end_turn_index: run_turns[run_turns.len() - 1].turn_index,
        turn_count: run_turns.len() as i64,
        user_turn_count: encoded.user_turn_count,
        signal_count: encoded.signal_count,
        user_turn_bitmap: encoded.user_turn_bitmap.clone(),
        signal_turn_bitmap: encoded.signal_turn_bitmap.clone(),
        first_ts: run_turns[0].timestamp.clone(),
        last_ts: run_turns[run_turns.len() - 1].timestamp.clone(),
        timestamp: req.now.to_string(),
    }
}

fn merge_covered_turn_intervals(raw: &[(i64, i64)]) -> Vec<(i64, i64)> {
    let mut merged: Vec<(i64, i64)> = Vec::new();
    for &(start, end) in raw {
        if end < start {
            continue;
        }
        if let Some(last) = merged.last_mut() {
            if start <= last.1.saturating_add(1) {
                last.1 = last.1.max(end);
                continue;
            }
        }
        merged.push((start, end));
    }
    merged
}

fn is_turn_covered(intervals: &[(i64, i64)], turn_index: i64) -> bool {
    intervals
        .iter()
        .any(|&(start, end)| turn_index >= start && turn_index <= end)
}

fn partition_contiguous_turn_runs<'a>(turns: &'a [TranscriptTurn]) -> Vec<&'a [TranscriptTurn]> {
    if turns.is_empty() {
        return Vec::new();
    }
    let mut runs = Vec::new();
    let mut start = 0usize;
    for i in 1..turns.len() {
        if turns[i].turn_index != turns[i - 1].turn_index.saturating_add(1) {
            runs.push(&turns[start..i]);
            start = i;
        }
    }
    runs.push(&turns[start..]);
    runs
}

/// RAII guard for newly staged transcript chunk blobs (`P2-07`): removes all newly created files
/// if staging fails mid-batch or pre-WAL commit fails; disarmed immediately once WAL append starts.
struct StagedBlobGuard {
    paths: Vec<PathBuf>,
    disarmed: bool,
}

impl StagedBlobGuard {
    fn new() -> Self {
        Self {
            paths: Vec::new(),
            disarmed: false,
        }
    }

    fn track(&mut self, path: PathBuf) {
        self.paths.push(path);
    }

    fn disarm(&mut self) {
        self.disarmed = true;
    }
}

impl Drop for StagedBlobGuard {
    fn drop(&mut self) {
        if !self.disarmed {
            for p in &self.paths {
                let _ = fs::remove_file(p);
            }
        }
    }
}

struct StagedTranscriptRuns {
    blobs: StagedBlobGuard,
    payloads: Vec<(String, OpPayload)>,
    total_turns: usize,
    total_user: usize,
    total_signal: usize,
    last_chunk_id: Option<String>,
}

fn encode_transcript_runs<'a>(
    session_id: &str,
    base_chunk_seq: i64,
    turns: &'a [TranscriptTurn],
) -> Result<(i64, Vec<(&'a [TranscriptTurn], EncodedTranscriptChunk)>)> {
    let runs = partition_contiguous_turn_runs(turns);
    let mut next_chunk_seq = base_chunk_seq;
    let mut encoded_runs = Vec::with_capacity(runs.len());
    for run in runs {
        next_chunk_seq += 1;
        let encoded = encode_transcript_chunk(session_id, next_chunk_seq, run)?;
        encoded_runs.push((run, encoded));
    }
    Ok((next_chunk_seq, encoded_runs))
}

impl Store {
    // ---- Layer 0 Raw Episodic Transcript Archival & Dream Runs ----

    fn load_ingest_cursor_state(
        &self,
        source_path: &Path,
        source_str: &str,
        host_hint: &str,
        session_id_override: Option<&str>,
    ) -> Result<IngestCursorState> {
        let conn = self.open_read_conn()?;
        let cursor_opt: Option<(String, String, i64, i64, i64, i64, String)> = conn
            .query_row(
                "SELECT session_id, host, byte_offset, line_count, next_turn_index, chunk_seq, prefix_hash
                 FROM transcript_ingest_cursors WHERE source_path = ?1",
                [source_str],
                map_cursor_row,
            )
            .optional()?;
        Ok(match cursor_opt {
            Some((
                session_id,
                prev_host,
                byte_offset,
                line_count,
                next_turn_index,
                chunk_seq,
                prefix_hash,
            )) => {
                let expected = CursorSnapshot {
                    exists: true,
                    session_id: session_id.clone(),
                    byte_offset,
                    line_count,
                    next_turn_index,
                    chunk_seq,
                    prefix_hash: prefix_hash.clone(),
                };
                IngestCursorState {
                    expected,
                    session_id,
                    prev_host,
                    byte_offset,
                    line_count,
                    next_turn_index,
                    chunk_seq,
                    prefix_hash,
                }
            }
            None => {
                let session_id = session_id_override
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| s.trim().to_string())
                    .unwrap_or_else(|| derive_session_id_from_path(source_path));
                let expected = CursorSnapshot {
                    exists: false,
                    session_id: session_id.clone(),
                    byte_offset: 0,
                    line_count: 0,
                    next_turn_index: 0,
                    chunk_seq: 0,
                    prefix_hash: String::new(),
                };
                IngestCursorState {
                    expected,
                    session_id,
                    prev_host: host_hint.to_string(),
                    byte_offset: 0,
                    line_count: 0,
                    next_turn_index: 0,
                    chunk_seq: 0,
                    prefix_hash: String::new(),
                }
            }
        })
    }

    fn check_transcript_ingest_skip(
        &self,
        source_str: &str,
        host_hint: &str,
        session_id_override: Option<&str>,
        cwd: &str,
    ) -> Option<TranscriptIngestReport> {
        let cfg = self.live_config();
        if !cfg.transcripts.enabled {
            return Some(skipped_ingest_report(
                session_id_override.unwrap_or("").to_string(),
                host_hint.to_string(),
                "transcripts disabled in config".into(),
                0,
            ));
        }
        for excl in &cfg.transcripts.exclude_paths {
            let ex = excl.trim();
            if kernel_core::config::matches_exclude_path(cwd, ex)
                || kernel_core::config::matches_exclude_path(source_str, ex)
            {
                return Some(skipped_ingest_report(
                    session_id_override.unwrap_or("").to_string(),
                    host_hint.to_string(),
                    format!("excluded by path rule '{}'", ex),
                    0,
                ));
            }
        }
        None
    }

    fn filter_already_recorded_turns(
        &self,
        session_id: &str,
        chunk_seq: &mut i64,
        turns: &mut Vec<TranscriptTurn>,
        parsed_next_turn: i64,
    ) -> Result<Option<i64>> {
        let conn = self.open_read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT start_turn_index, end_turn_index
             FROM transcript_chunks
             WHERE session_id = ?1
             ORDER BY start_turn_index ASC, end_turn_index ASC",
        )?;
        let raw_intervals: Vec<(i64, i64)> = stmt
            .query_map([session_id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if !raw_intervals.is_empty() {
            *chunk_seq = (*chunk_seq).max(raw_intervals.len() as i64);
            let covered = merge_covered_turn_intervals(&raw_intervals);
            turns.retain(|t| !is_turn_covered(&covered, t.turn_index));
            if turns.is_empty() {
                // Keep `next_turn_index` locked to the exact parsed prefix matching `byte_offset`
                // so multi-batch recovery across >8,000-line files never leaps ahead and duplicates
                // trailing history (`P1-04`, `P2-17`).
                return Ok(Some(parsed_next_turn));
            }
        }
        Ok(None)
    }

    fn stage_transcript_run_blobs(
        &self,
        req: &TranscriptChunkCommit<'_>,
        encoded_runs: Vec<(&[TranscriptTurn], EncodedTranscriptChunk)>,
    ) -> Result<StagedTranscriptRuns> {
        let mut out = StagedTranscriptRuns {
            blobs: StagedBlobGuard::new(),
            payloads: Vec::with_capacity(encoded_runs.len()),
            total_turns: 0,
            total_user: 0,
            total_signal: 0,
            last_chunk_id: None,
        };
        for (run_turns, encoded) in encoded_runs {
            let (abs_path, newly_created) =
                write_encoded_transcript_chunk_blob(&self.data_store_dir, &encoded)?;
            if newly_created {
                out.blobs.track(abs_path);
            }
            out.total_turns += run_turns.len();
            out.total_user += encoded.user_turn_count as usize;
            out.total_signal += encoded.signal_count as usize;
            out.payloads.push((
                DEFAULT_SCOPE_ID.to_string(),
                build_transcript_chunk_op(req, run_turns, &encoded),
            ));
            out.last_chunk_id = Some(encoded.chunk_id);
        }
        Ok(out)
    }

    fn commit_transcript_chunk(&self, req: TranscriptChunkCommit<'_>) -> Result<CommitChunkOutcome> {
        let (next_chunk_seq, encoded_runs) =
            encode_transcript_runs(&req.cur.session_id, req.cur.chunk_seq, req.turns)?;
        let mut ws = self.writer.lock().expect("store writer mutex poisoned");
        ensure_projection_clean(&ws)?;
        if !cursor_matches_expected(&ws.conn, req.source_str, &req.cur.expected)? {
            return Ok(CommitChunkOutcome::CursorStale);
        }
        let is_purged = ws
            .conn
            .query_row(
                "SELECT purged FROM transcript_sessions WHERE session_id = ?1",
                [&req.cur.session_id],
                map_i64_col0,
            )
            .optional()?
            .unwrap_or(0)
            != 0;
        if is_purged {
            return Ok(CommitChunkOutcome::Committed(skipped_ingest_report(
                req.cur.session_id.clone(),
                req.detected_host,
                "session was purged".into(),
                req.cur.byte_offset,
            )));
        }
        let mut staged = self.stage_transcript_run_blobs(&req, encoded_runs)?;
        let cursor_write = CursorWrite {
            source_path: req.source_str,
            session_id: &req.cur.session_id,
            host: &req.detected_host,
            byte_offset: req.new_offset,
            line_count: req.new_line_count,
            next_turn_index: req.parsed_next_turn,
            chunk_seq: next_chunk_seq,
            file_size: req.file_size,
            prefix_hash: req.new_prefix_hash,
            updated_at: req.now,
        };
        let mut wal_appended = false;
        let payloads = std::mem::take(&mut staged.payloads);
        if let Err(err) = self.commit_scoped_ops_locked_with_durability(
            &mut ws,
            req.actor,
            payloads,
            &[],
            &mut wal_appended,
        ) {
            if wal_appended {
                staged.blobs.disarm();
                if !ws.wal_projection_dirty {
                    let _ = upsert_ingest_cursor_in_conn(&ws.conn, &cursor_write);
                }
            }
            return Err(err);
        }
        staged.blobs.disarm();
        upsert_ingest_cursor_in_conn(&ws.conn, &cursor_write)?;
        Ok(CommitChunkOutcome::Committed(TranscriptIngestReport {
            session_id: req.cur.session_id.clone(),
            host: req.detected_host,
            skipped: false,
            skip_reason: String::new(),
            new_turns: staged.total_turns,
            new_user_turns: staged.total_user,
            new_signal_turns: staged.total_signal,
            byte_offset: req.new_offset,
            chunk_id: staged.last_chunk_id,
        }))
    }

    fn read_ingestable_delta(
        &self,
        file: &mut File,
        file_size: i64,
        cur: &mut IngestCursorState,
    ) -> Result<Result<(String, i64), TranscriptIngestReport>> {
        let is_purged = self
            .open_read_conn()?
            .query_row(
                "SELECT purged FROM transcript_sessions WHERE session_id = ?1",
                [&cur.session_id],
                map_i64_col0,
            )
            .optional()?
            .unwrap_or(0)
            != 0;
        if is_purged {
            return Ok(Err(skipped_ingest_report(
                cur.session_id.clone(),
                cur.prev_host.clone(),
                "session was purged".into(),
                cur.byte_offset,
            )));
        }
        let replaced = cur.byte_offset > 0
            && file_size >= cur.byte_offset
            && !cur.prefix_hash.is_empty()
            && compute_file_prefix_fingerprint_from_file(file, cur.byte_offset)? != cur.prefix_hash;
        if file_size < cur.byte_offset || replaced {
            cur.byte_offset = 0;
            cur.line_count = 0;
            cur.prefix_hash.clear();
        }
        if file_size == cur.byte_offset {
            return Ok(Err(skipped_ingest_report(
                cur.session_id.clone(),
                cur.prev_host.clone(),
                "no new bytes".into(),
                cur.byte_offset,
            )));
        }
        match read_complete_tail_bytes_from_file(file, cur.byte_offset)? {
            Some(v) => Ok(Ok(v)),
            None => Ok(Err(skipped_ingest_report(
                cur.session_id.clone(),
                cur.prev_host.clone(),
                "no complete newline-terminated lines yet".into(),
                cur.byte_offset,
            ))),
        }
    }

    fn advance_cursor_only_cas(
        &self,
        expected: &CursorSnapshot,
        write: &CursorWrite<'_>,
        skip_reason: &str,
    ) -> Result<Option<TranscriptIngestReport>> {
        if !self.upsert_ingest_cursor_cas(expected, write)? {
            return Ok(None);
        }
        Ok(Some(skipped_ingest_report(
            write.session_id.to_string(),
            write.host.to_string(),
            skip_reason.to_string(),
            write.byte_offset,
        )))
    }

    fn parse_ingested_chunk(
        &self,
        ctx: &IngestFileCtx<'_>,
        cur: &IngestCursorState,
        raw_lines: &[&str],
    ) -> (Option<String>, crate::transcript_parser::ParseTranscriptOutput) {
        let resolved_ws_id = ctx
            .workstream_id
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .or_else(|| {
                self.get_session(&cur.session_id)
                    .ok()
                    .flatten()
                    .and_then(|s| s.bound_workstream_id)
            });
        let sec = self.live_security();
        let parsed = parse_transcript_lines(ParseTranscriptInput {
            lines: raw_lines,
            format: TranscriptHostFormat::parse(ctx.host_hint),
            session_id: &cur.session_id,
            workstream_id: resolved_ws_id.as_deref(),
            start_line_no: cur.line_count,
            start_turn_index: cur.next_turn_index,
            max_turn_chars: sec.config.transcripts.max_turn_chars,
            secret_guard: Some(&sec.secret_guard),
            custom_signal_cues: Some(&sec.config.transcripts.custom_signal_cues),
        });
        (resolved_ws_id, parsed)
    }

    fn compute_verified_delta_fingerprint(
        file: &mut File,
        file_size: i64,
        cur: &IngestCursorState,
        new_offset: i64,
    ) -> Result<Option<(String, i64)>> {
        if cur.byte_offset > 0
            && !cur.prefix_hash.is_empty()
            && compute_file_prefix_fingerprint_from_file(file, cur.byte_offset)? != cur.prefix_hash
        {
            return Ok(None);
        }
        let live_size = file.metadata()?.len() as i64;
        if live_size < new_offset {
            return Ok(None);
        }
        let new_prefix_hash = compute_file_prefix_fingerprint_from_file(file, new_offset)?;
        if new_offset > 0 && new_prefix_hash.is_empty() {
            return Ok(None);
        }
        Ok(Some((new_prefix_hash, file_size.max(live_size).max(new_offset))))
    }

    fn try_ingest_transcript_once(
        &self,
        ctx: &IngestFileCtx<'_>,
    ) -> Result<Option<(TranscriptIngestReport, FileIdentity)>> {
        let mut file = File::open(ctx.source_path)?;
        let meta = file.metadata()?;
        let opened_id = file_identity_from_meta(&meta);
        let file_size = meta.len() as i64;
        let mut cur = self.load_ingest_cursor_state(
            ctx.source_path,
            ctx.source_str,
            ctx.host_hint,
            ctx.session_id_override,
        )?;
        let (chunk_text, new_offset) =
            match self.read_ingestable_delta(&mut file, file_size, &mut cur)? {
                Ok(delta) => delta,
                Err(skip_report) => return Ok(Some((skip_report, opened_id))),
            };
        let Some((new_prefix_hash, effective_file_size)) =
            Self::compute_verified_delta_fingerprint(&mut file, file_size, &cur, new_offset)?
        else {
            return Ok(None);
        };
        let raw_lines: Vec<&str> = chunk_text.lines().collect();
        let new_line_count = cur.line_count + raw_lines.len() as i64;
        let (resolved_ws_id, parsed) = self.parse_ingested_chunk(ctx, &cur, &raw_lines);
        let now = now_utc_rfc3339();
        let mut cw = CursorWrite {
            source_path: ctx.source_str,
            session_id: &cur.session_id,
            host: &parsed.detected_host,
            byte_offset: new_offset,
            line_count: new_line_count,
            next_turn_index: cur.next_turn_index,
            chunk_seq: cur.chunk_seq,
            file_size: effective_file_size,
            prefix_hash: &new_prefix_hash,
            updated_at: &now,
        };
        if parsed.turns.is_empty() {
            return Ok(self
                .advance_cursor_only_cas(&cur.expected, &cw, "no user/assistant dialogue turns in delta")?
                .map(|r| (r, opened_id)));
        }
        let mut turns = parsed.turns;
        if let Some(recovered_next) = self.filter_already_recorded_turns(
            &cur.session_id,
            &mut cur.chunk_seq,
            &mut turns,
            parsed.next_turn_index,
        )? {
            cw.next_turn_index = recovered_next;
            cw.chunk_seq = cur.chunk_seq;
            return Ok(self
                .advance_cursor_only_cas(&cur.expected, &cw, "all turns already recorded (cursor recovered)")?
                .map(|r| (r, opened_id)));
        }
        match self.commit_transcript_chunk(TranscriptChunkCommit {
            source_str: ctx.source_str, cur: &cur, resolved_ws_id, detected_host: parsed.detected_host,
            turns: &turns, parsed_next_turn: parsed.next_turn_index, new_offset, new_line_count,
            file_size: effective_file_size, new_prefix_hash: &new_prefix_hash, cwd: ctx.cwd,
            repo_root: ctx.repo_root, actor: ctx.actor.clone(), now: &now,
        })? {
            CommitChunkOutcome::Committed(report) => Ok(Some((report, opened_id))),
            CommitChunkOutcome::CursorStale => Ok(None),
        }
    }

    fn run_bounded_ingest_loop(
        &self,
        ctx: &IngestFileCtx<'_>,
    ) -> Result<TranscriptIngestReport> {
        let mut agg: Option<TranscriptIngestReport> = None;
        let mut cas_retries = 0usize;
        let mut prev_offset: Option<i64> = None;
        for _ in 0..64 {
            let Some((step, opened_id)) = self.try_ingest_transcript_once(ctx)? else {
                cas_retries += 1;
                if cas_retries >= 16 {
                    break;
                }
                continue;
            };
            let step_offset = step.byte_offset;
            let step_skipped = step.skipped;
            let step_skip_reason = step.skip_reason.clone();
            match &mut agg {
                None => agg = Some(step),
                Some(prev) => {
                    prev.new_turns += step.new_turns;
                    prev.new_user_turns += step.new_user_turns;
                    prev.new_signal_turns += step.new_signal_turns;
                    prev.byte_offset = step.byte_offset;
                    if step.chunk_id.is_some() {
                        prev.chunk_id = step.chunk_id;
                        prev.skipped = false;
                        prev.skip_reason.clear();
                    }
                }
            }
            let current_meta = fs::metadata(ctx.source_path)?;
            let current_size = current_meta.len() as i64;
            let path_rotated = path_file_identity(ctx.source_path)
                .ok()
                .is_some_and(|live_id| live_id != opened_id);
            let stalled_skip = step_skipped
                && (step_offset == 0
                    || step_skip_reason == "session was purged"
                    || step_skip_reason == "no complete newline-terminated lines yet"
                    || step_skip_reason == "no new bytes"
                    || prev_offset == Some(step_offset));
            prev_offset = Some(step_offset);
            if !path_rotated && (step_offset >= current_size || stalled_skip) {
                break;
            }
        }
        Ok(agg.unwrap_or_else(|| {
            skipped_ingest_report(
                ctx.session_id_override.unwrap_or("").to_string(),
                ctx.host_hint.to_string(),
                "concurrent ingest advanced cursor".into(),
                0,
            )
        }))
    }

    pub fn ingest_transcript_file(
        &self,
        input: TranscriptIngestInput<'_>,
    ) -> Result<TranscriptIngestReport> {
        let TranscriptIngestInput {
            source_path,
            host_hint,
            session_id_override,
            workstream_id,
            cwd,
            repo_root,
            actor,
        } = input;
        let source_str = source_path.to_string_lossy().to_string();
        if let Some(skip) =
            self.check_transcript_ingest_skip(&source_str, host_hint, session_id_override, cwd)
        {
            return Ok(skip);
        }
        if !source_path.is_file() {
            return Err(anyhow!("transcript file not found: {:?}", source_path));
        }
        let ctx = IngestFileCtx {
            source_path,
            source_str: &source_str,
            host_hint,
            session_id_override,
            workstream_id,
            cwd,
            repo_root,
            actor,
        };
        self.run_bounded_ingest_loop(&ctx)
    }

    fn upsert_ingest_cursor_cas(
        &self,
        expected: &CursorSnapshot,
        write: &CursorWrite<'_>,
    ) -> Result<bool> {
        let ws = self.writer.lock().expect("writer mutex");
        if !cursor_matches_expected(&ws.conn, write.source_path, expected)? {
            return Ok(false);
        }
        upsert_ingest_cursor_in_conn(&ws.conn, write)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::tempdir;

    #[test]
    fn compute_verified_delta_fingerprint_detects_in_place_overwrite_and_truncation() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("in-place.jsonl");
        std::fs::write(&path, b"first-line-v1\nsecond-line\n").unwrap();
        let mut f = File::open(&path).unwrap();
        let orig_fp = compute_file_prefix_fingerprint_from_file(&mut f, 14).unwrap();
        let cur = IngestCursorState {
            expected: CursorSnapshot {
                exists: true,
                session_id: "s".into(),
                byte_offset: 14,
                line_count: 1,
                next_turn_index: 1,
                chunk_seq: 1,
                prefix_hash: orig_fp,
            },
            session_id: "s".into(),
            prev_host: "generic".into(),
            byte_offset: 14,
            line_count: 1,
            next_turn_index: 1,
            chunk_seq: 1,
            prefix_hash: compute_file_prefix_fingerprint_from_file(&mut f, 14).unwrap(),
        };
        // Normal intact file passes
        assert!(Store::compute_verified_delta_fingerprint(&mut f, 26, &cur, 26)
            .unwrap()
            .is_some());
        // Truncating below new_offset triggers retry (Ok(None))
        assert!(Store::compute_verified_delta_fingerprint(&mut f, 26, &cur, 40)
            .unwrap()
            .is_none());
        // Mutating consumed prefix [0, 14) in-place on the SAME inode triggers retry (Ok(None))
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .write_all(b"MUTATED-PREFIX")
            .unwrap();
        assert!(Store::compute_verified_delta_fingerprint(&mut f, 26, &cur, 26)
            .unwrap()
            .is_none());
    }
}

