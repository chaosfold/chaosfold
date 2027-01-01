use super::commit::ensure_projection_clean;
use super::row_mappers::*;
use super::transcript_chunk::{
    compute_file_prefix_fingerprint_from_file, compute_prefix_fingerprint_with_delta,
    cursor_matches_expected, derive_session_id_from_path, encode_transcript_chunk,
    file_identity_from_meta, is_turn_covered, merge_covered_turn_intervals,
    partition_contiguous_turn_runs, path_file_identity, read_complete_tail_bytes_from_file,
    resolve_ingest_binding_in_conn, upsert_ingest_cursor_in_conn,
    write_encoded_transcript_chunk_blob, CompleteTailDelta, CursorSnapshot, CursorWrite,
    EncodedTranscriptChunk, FileIdentity, IngestScopeBinding,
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
    scope_id: String,
    resolved_ws_id: Option<String>,
    explicit_ws_id: Option<&'a str>,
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
    allowed_scope: Option<&'a ScopeFilter>,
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

/// RAII guard for newly staged transcript chunk blobs (`P2-07`): removes all newly created files
/// if staging fails mid-batch or pre-WAL commit fails; disarmed immediately inside
/// `commit_durable_tx` once WAL append completes (or enters uncertain rollback) so even an
/// unwind/panic during `tx.commit()` or post-commit maintenance never deletes durable blobs.
pub(super) struct StagedBlobGuard {
    paths: Vec<PathBuf>,
    disarmed: bool,
}

impl StagedBlobGuard {
    pub(super) fn new() -> Self {
        Self {
            paths: Vec::new(),
            disarmed: false,
        }
    }

    pub(super) fn track(&mut self, path: PathBuf) {
        self.paths.push(path);
    }

    pub(super) fn disarm(&mut self) {
        self.disarmed = true;
    }

    pub(super) fn is_disarmed(&self) -> bool {
        self.disarmed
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

fn build_initial_ingest_cursor_state(
    source_path: &Path,
    host_hint: &str,
    session_id_override: Option<&str>,
) -> IngestCursorState {
    let session_id = session_id_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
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
                stored_session_id,
                prev_host,
                byte_offset,
                line_count,
                next_turn_index,
                chunk_seq,
                prefix_hash,
            )) => {
                let expected = CursorSnapshot {
                    exists: true,
                    session_id: stored_session_id.clone(),
                    byte_offset,
                    line_count,
                    next_turn_index,
                    chunk_seq,
                    prefix_hash: prefix_hash.clone(),
                };
                // A 0-offset / 0-turn cursor is provisional (persisted only while awaiting an
                // assistant turn for pending tool calls); allow a replacement transcript with an
                // explicit non-blank session_id_override to rebind it atomically via CAS.
                let session_id = if byte_offset == 0 && next_turn_index == 0 {
                    session_id_override
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                        .unwrap_or(stored_session_id)
                } else {
                    stored_session_id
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
            None => build_initial_ingest_cursor_state(source_path, host_hint, session_id_override),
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

    fn commit_transcript_chunk(&self, req: TranscriptChunkCommit<'_>) -> Result<CommitChunkOutcome> {
        let (next_chunk_seq, encoded_runs) =
            encode_transcript_runs(&req.cur.session_id, req.cur.chunk_seq, req.turns)?;
        self.with_writer(
            (req, next_chunk_seq, encoded_runs),
            StoreShared::commit_transcript_chunk_locked,
        )
    }

    fn read_ingestable_delta(
        &self,
        file: &mut File,
        file_size: i64,
        cur: &mut IngestCursorState,
    ) -> Result<Result<CompleteTailDelta, TranscriptIngestReport>> {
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

    fn resolve_ingest_binding(
        &self,
        session_id: &str,
        explicit_ws_id: Option<&str>,
    ) -> Result<IngestScopeBinding> {
        let redirects = self.shared().scope_redirects.load();
        self.with_read_snapshot(|conn| {
            resolve_ingest_binding_in_conn(conn, &redirects, session_id, explicit_ws_id)
        })
    }

    fn authorize_ingest_target_scope(
        &self,
        allowed_scope: Option<&ScopeFilter>,
        session_id: &str,
        resolved_scope: Option<&str>,
    ) -> Result<()> {
        let Some(scope_filter) = allowed_scope else {
            return Ok(());
        };
        if matches!(scope_filter, ScopeFilter::All) {
            return Ok(());
        }
        let resolved_filter = self.resolve_scope_filter(scope_filter.clone());
        let check = |kind: &str, label: &str, raw_scope: &str| -> Result<()> {
            let canon = self.resolve_canonical_scope(raw_scope);
            if !resolved_filter.matches(&canon) {
                return Err(kernel_core::error::CoreError::Forbidden(format!(
                    "{kind} '{label}' is outside caller scope '{}'",
                    resolved_filter.display_label()
                ))
                .into());
            }
            Ok(())
        };
        if let Some(sess) = self.get_session(session_id)? {
            check("session", session_id, &sess.scope_id)?;
        }
        if let Some(ts) = self.get_transcript_session(session_id)? {
            check("transcript session", session_id, &ts.scope_id)?;
        }
        if let Some(sc) = resolved_scope {
            check("transcript session", session_id, sc)?;
        }
        Ok(())
    }

    fn parse_ingested_chunk(
        &self,
        ctx: &IngestFileCtx<'_>,
        cur: &IngestCursorState,
        raw_lines: &[&str],
    ) -> Result<(IngestScopeBinding, crate::transcript_parser::ParseTranscriptOutput)> {
        let binding = self.resolve_ingest_binding(&cur.session_id, ctx.workstream_id)?;
        self.authorize_ingest_target_scope(
            ctx.allowed_scope,
            &cur.session_id,
            Some(&binding.scope_id),
        )?;
        let sec = self.live_security();
        let parsed = parse_transcript_lines(ParseTranscriptInput {
            lines: raw_lines,
            format: TranscriptHostFormat::parse(ctx.host_hint),
            session_id: &cur.session_id,
            workstream_id: binding.resolved_ws_id.as_deref(),
            start_line_no: cur.line_count,
            start_turn_index: cur.next_turn_index,
            max_turn_chars: sec.config.transcripts.max_turn_chars,
            secret_guard: Some(&sec.secret_guard),
            custom_signal_cues: Some(&sec.config.transcripts.custom_signal_cues),
        });
        Ok((binding, parsed))
    }

    fn compute_verified_delta_fingerprint(
        file: &mut File,
        file_size: i64,
        cur: &IngestCursorState,
        delta: &CompleteTailDelta,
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
        let consumed_len = (new_offset - cur.byte_offset).max(0) as usize;
        let parsed_slice = delta.raw_bytes.get(..consumed_len).filter(|s| !s.is_empty());
        if let Some(expected_bytes) = parsed_slice {
            file.seek(SeekFrom::Start(cur.byte_offset as u64))?;
            let mut live_bytes = vec![0u8; expected_bytes.len()];
            if file.read_exact(&mut live_bytes).is_err() || live_bytes != expected_bytes {
                return Ok(None);
            }
        }
        let new_prefix_hash = match parsed_slice {
            Some(bytes) => compute_prefix_fingerprint_with_delta(file, cur.byte_offset, bytes)?,
            None => compute_file_prefix_fingerprint_from_file(file, new_offset)?,
        };
        if new_offset > 0 && new_prefix_hash.is_empty() {
            return Ok(None);
        }
        Ok(Some((new_prefix_hash, file_size.max(live_size).max(new_offset))))
    }

    fn resolve_consumed_delta_boundary(
        cur: &IngestCursorState,
        delta: &CompleteTailDelta,
        raw_line_count: usize,
        parsed_consumed_lines: usize,
        more_file_beyond_window: bool,
    ) -> Option<(i64, i64)> {
        if raw_line_count == 0 {
            let line_delta = i64::from(delta.end_offset > cur.byte_offset);
            return Some((delta.end_offset, cur.line_count + line_delta));
        }
        if parsed_consumed_lines == 0 {
            if more_file_beyond_window {
                // Force forward progress only when an entire 2 MiB / 8,000-line window consists of
                // tool calls + outputs with more file bytes waiting beyond the window.
                return Some((delta.end_offset, cur.line_count + raw_line_count as i64));
            }
            return None;
        }
        let consumed = parsed_consumed_lines.min(delta.line_end_offsets.len());
        Some((
            delta.line_end_offsets[consumed - 1],
            cur.line_count + consumed as i64,
        ))
    }

    fn parse_and_resolve_delta(
        &self,
        ctx: &IngestFileCtx<'_>,
        file: &File,
        file_size: i64,
        cur: &IngestCursorState,
        delta: &CompleteTailDelta,
    ) -> Result<
        Result<
            (
                IngestScopeBinding,
                crate::transcript_parser::ParseTranscriptOutput,
                i64,
                i64,
            ),
            Option<TranscriptIngestReport>,
        >,
    > {
        let raw_lines: Vec<&str> = delta
            .text
            .split_terminator('\n')
            .map(|line| line.strip_suffix('\r').unwrap_or(line))
            .collect();
        let (binding, parsed) = self.parse_ingested_chunk(ctx, cur, &raw_lines)?;
        let live_size = file.metadata()?.len() as i64;
        let more_beyond_window = delta.window_capped && delta.end_offset < file_size.max(live_size);
        let Some((new_offset, new_line_count)) = Self::resolve_consumed_delta_boundary(
            cur,
            delta,
            raw_lines.len(),
            parsed.consumed_lines,
            more_beyond_window,
        ) else {
            let has_explicit_override = ctx
                .session_id_override
                .is_some_and(|s| !s.trim().is_empty());
            if has_explicit_override
                && (!cur.expected.exists || cur.expected.session_id != cur.session_id)
            {
                let now = now_utc_rfc3339();
                let cw = CursorWrite {
                    source_path: ctx.source_str,
                    session_id: &cur.session_id,
                    host: &parsed.detected_host,
                    byte_offset: 0,
                    line_count: 0,
                    next_turn_index: 0,
                    chunk_seq: 0,
                    file_size: file_size.max(live_size),
                    prefix_hash: "",
                    updated_at: &now,
                };
                return Ok(Err(self.advance_cursor_only_cas(
                    &cur.expected,
                    &cw,
                    "awaiting assistant turn for pending tool calls",
                )?));
            }
            return Ok(Err(Some(skipped_ingest_report(
                cur.session_id.clone(),
                parsed.detected_host,
                "awaiting assistant turn for pending tool calls".into(),
                cur.byte_offset,
            ))));
        };
        Ok(Ok((binding, parsed, new_offset, new_line_count)))
    }

    fn commit_or_advance_ingested_turns(
        &self,
        ctx: &IngestFileCtx<'_>,
        cur: &mut IngestCursorState,
        binding: IngestScopeBinding,
        parsed: crate::transcript_parser::ParseTranscriptOutput,
        boundary: (i64, i64, i64, String),
    ) -> Result<Option<TranscriptIngestReport>> {
        let (new_offset, new_line_count, effective_file_size, new_prefix_hash) = boundary;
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
            return self.advance_cursor_only_cas(
                &cur.expected,
                &cw,
                "no user/assistant dialogue turns in delta",
            );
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
            return self.advance_cursor_only_cas(
                &cur.expected,
                &cw,
                "all turns already recorded (cursor recovered)",
            );
        }
        match self.commit_transcript_chunk(TranscriptChunkCommit {
            source_str: ctx.source_str,
            cur,
            scope_id: binding.scope_id,
            resolved_ws_id: binding.resolved_ws_id,
            explicit_ws_id: ctx.workstream_id,
            detected_host: parsed.detected_host,
            turns: &turns,
            parsed_next_turn: parsed.next_turn_index,
            new_offset,
            new_line_count,
            file_size: effective_file_size,
            new_prefix_hash: &new_prefix_hash,
            cwd: ctx.cwd,
            repo_root: ctx.repo_root,
            actor: ctx.actor.clone(),
            now: &now,
        })? {
            CommitChunkOutcome::Committed(report) => Ok(Some(report)),
            CommitChunkOutcome::CursorStale => Ok(None),
        }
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
        self.authorize_ingest_target_scope(ctx.allowed_scope, &cur.session_id, None)?;
        let delta = match self.read_ingestable_delta(&mut file, file_size, &mut cur)? {
            Ok(delta) => delta,
            Err(skip_report) => return Ok(Some((skip_report, opened_id))),
        };
        let (binding, parsed, new_offset, new_line_count) =
            match self.parse_and_resolve_delta(ctx, &file, file_size, &cur, &delta)? {
                Ok(v) => v,
                Err(skip_opt) => return Ok(skip_opt.map(|r| (r, opened_id))),
            };
        let Some((new_prefix_hash, effective_file_size)) =
            Self::compute_verified_delta_fingerprint(&mut file, file_size, &cur, &delta, new_offset)?
        else {
            return Ok(None);
        };
        Ok(self
            .commit_or_advance_ingested_turns(
                ctx,
                &mut cur,
                binding,
                parsed,
                (new_offset, new_line_count, effective_file_size, new_prefix_hash),
            )?
            .map(|report| (report, opened_id)))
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
                    || step_skip_reason == "awaiting assistant turn for pending tool calls"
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
        self.ingest_transcript_file_inner(input, None)
    }

    pub fn ingest_transcript_file_scoped(
        &self,
        input: TranscriptIngestInput<'_>,
        allowed_scope: &ScopeFilter,
    ) -> Result<TranscriptIngestReport> {
        self.ingest_transcript_file_inner(input, Some(allowed_scope))
    }

    fn ingest_transcript_file_inner(
        &self,
        input: TranscriptIngestInput<'_>,
        allowed_scope: Option<&ScopeFilter>,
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
            allowed_scope,
        };
        self.run_bounded_ingest_loop(&ctx)
    }

    fn upsert_ingest_cursor_cas(
        &self,
        expected: &CursorSnapshot,
        write: &CursorWrite<'_>,
    ) -> Result<bool> {
        self.with_writer((expected, write), |_, ws, (expected, write)| {
            if !cursor_matches_expected(&ws.conn, write.source_path, expected)? {
                return Ok(false);
            }
            upsert_ingest_cursor_in_conn(&ws.conn, write)?;
            Ok(true)
        })
    }
}

impl StoreShared {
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
                req.scope_id.clone(),
                build_transcript_chunk_op(req, run_turns, &encoded),
            ));
            out.last_chunk_id = Some(encoded.chunk_id);
        }
        Ok(out)
    }

    fn verify_commit_preconditions_locked(
        &self,
        ws: &WriteState,
        req: &TranscriptChunkCommit<'_>,
    ) -> Result<bool> {
        ensure_projection_clean(ws)?;
        if !cursor_matches_expected(&ws.conn, req.source_str, &req.cur.expected)? {
            return Ok(false);
        }
        let live = resolve_ingest_binding_in_conn(
            &ws.conn,
            &self.scope_redirects.load(),
            &req.cur.session_id,
            req.explicit_ws_id,
        )?;
        Ok(live.scope_id == req.scope_id && live.resolved_ws_id == req.resolved_ws_id)
    }

    fn commit_transcript_chunk_locked(
        &self,
        ws: &mut WriteState,
        (req, next_chunk_seq, encoded_runs): (
            TranscriptChunkCommit<'_>,
            i64,
            Vec<(&[TranscriptTurn], EncodedTranscriptChunk)>,
        ),
    ) -> Result<CommitChunkOutcome> {
        if !self.verify_commit_preconditions_locked(ws, &req)? {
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
        let payloads = std::mem::take(&mut staged.payloads);
        if let Err(err) = self.commit_scoped_ops_locked_with_durability(
            ws,
            req.actor,
            payloads,
            &[],
            Some(&mut staged.blobs),
        ) {
            if staged.blobs.is_disarmed() && !ws.wal_projection_dirty {
                let _ = upsert_ingest_cursor_in_conn(&ws.conn, &cursor_write);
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
        let delta = CompleteTailDelta {
            text: "second-line\n".into(),
            raw_bytes: b"second-line\n".to_vec(),
            line_end_offsets: vec![26],
            end_offset: 26,
            window_capped: false,
        };
        // Normal intact file passes and matches direct file fingerprint bit-for-bit.
        let (fp_ok, _) =
            Store::compute_verified_delta_fingerprint(&mut f, 26, &cur, &delta, 26)
                .unwrap()
                .unwrap();
        assert_eq!(
            fp_ok,
            compute_file_prefix_fingerprint_from_file(&mut f, 26).unwrap()
        );
        // Truncating below new_offset triggers retry (Ok(None))
        assert!(Store::compute_verified_delta_fingerprint(&mut f, 26, &cur, &delta, 40)
            .unwrap()
            .is_none());
        // Mutating the parsed delta [14, 26) in-place with equal length while keeping [0, 14)
        // unchanged triggers retry (Ok(None)) instead of committing turns from A with hash of B.
        {
            let mut wf = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
            wf.seek(SeekFrom::Start(14)).unwrap();
            wf.write_all(b"SECOND-LINE\n").unwrap();
        }
        assert!(Store::compute_verified_delta_fingerprint(&mut f, 26, &cur, &delta, 26)
            .unwrap()
            .is_none());
        // Mutating consumed prefix [0, 14) in-place on the SAME inode triggers retry (Ok(None))
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .write_all(b"MUTATED-PREFIX")
            .unwrap();
        assert!(Store::compute_verified_delta_fingerprint(&mut f, 26, &cur, &delta, 26)
            .unwrap()
            .is_none());

        // Verify `compute_prefix_fingerprint_with_delta` matches file fingerprint across >4096B.
        let big_path = dir.path().join("big-fp.jsonl");
        let mut big = vec![b'a'; 5000];
        big.extend_from_slice(&vec![b'b'; 5000]);
        std::fs::write(&big_path, &big).unwrap();
        let mut bf = File::open(&big_path).unwrap();
        assert_eq!(
            compute_prefix_fingerprint_with_delta(&mut bf, 5000, &big[5000..]).unwrap(),
            compute_file_prefix_fingerprint_from_file(&mut bf, 10000).unwrap()
        );
        assert_eq!(
            compute_prefix_fingerprint_with_delta(&mut bf, 8000, &big[8000..]).unwrap(),
            compute_file_prefix_fingerprint_from_file(&mut bf, 10000).unwrap()
        );
        assert_eq!(compute_prefix_fingerprint_with_delta(&mut bf, 0, &[]).unwrap(), "");
        let short_path = dir.path().join("short-fp.jsonl");
        std::fs::write(&short_path, vec![b'x'; 4100]).unwrap();
        let mut sf = File::open(&short_path).unwrap();
        assert_eq!(compute_prefix_fingerprint_with_delta(&mut sf, 5000, b"z").unwrap(), "");
        let tiny_path = dir.path().join("tiny-fp.jsonl");
        std::fs::write(&tiny_path, b"tiny").unwrap();
        let mut tf = File::open(&tiny_path).unwrap();
        assert_eq!(compute_prefix_fingerprint_with_delta(&mut tf, 100, b"z").unwrap(), "");
    }
}

