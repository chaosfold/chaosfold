use super::row_mappers::map_cursor_row;
use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CursorSnapshot {
    pub(super) exists: bool,
    pub(super) session_id: String,
    pub(super) byte_offset: i64,
    pub(super) line_count: i64,
    pub(super) next_turn_index: i64,
    pub(super) chunk_seq: i64,
    pub(super) prefix_hash: String,
}

pub(super) struct CursorWrite<'a> {
    pub(super) source_path: &'a str,
    pub(super) session_id: &'a str,
    pub(super) host: &'a str,
    pub(super) byte_offset: i64,
    pub(super) line_count: i64,
    pub(super) next_turn_index: i64,
    pub(super) chunk_seq: i64,
    pub(super) file_size: i64,
    pub(super) prefix_hash: &'a str,
    pub(super) updated_at: &'a str,
}

pub(super) struct EncodedTranscriptChunk {
    pub(super) chunk_id: String,
    pub(super) rel_path: String,
    pub(super) full_hash: String,
    pub(super) compressed: Vec<u8>,
    pub(super) user_turn_count: i64,
    pub(super) signal_count: i64,
    pub(super) user_turn_bitmap: String,
    pub(super) signal_turn_bitmap: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct FileIdentity {
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(not(unix))]
    len: u64,
    #[cfg(not(unix))]
    modified: Option<std::time::SystemTime>,
}

pub(super) fn file_identity_from_meta(meta: &fs::Metadata) -> FileIdentity {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        FileIdentity {
            dev: meta.dev(),
            ino: meta.ino(),
        }
    }
    #[cfg(not(unix))]
    {
        FileIdentity {
            len: meta.len(),
            modified: meta.modified().ok(),
        }
    }
}

pub(super) fn path_file_identity(source_path: &Path) -> Result<FileIdentity> {
    Ok(file_identity_from_meta(&fs::metadata(source_path)?))
}

/// Fingerprint the consumed prefix `[0, byte_offset)` directly from an already-opened `File`
/// handle so delta reading and prefix fingerprinting ALWAYS refer to the exact same OS file
/// generation even under concurrent same-size log rotation (`P1-05`, `R13-P2-02`).
pub(super) fn compute_file_prefix_fingerprint_from_file(
    file: &mut File,
    byte_offset: i64,
) -> Result<String> {
    if byte_offset <= 0 {
        return Ok(String::new());
    }
    let len = file.metadata()?.len() as i64;
    if len < byte_offset {
        return Ok(String::new());
    }
    file.seek(SeekFrom::Start(0))?;
    let mut hasher = blake3::Hasher::new();
    hasher.update(&byte_offset.to_le_bytes());
    let head_len = (byte_offset as usize).min(4096);
    let mut head = vec![0u8; head_len];
    if file.read_exact(&mut head).is_err() {
        return Ok(String::new());
    }
    hasher.update(&head);
    if byte_offset > 4096 {
        let tail_start = (byte_offset as u64).saturating_sub(4096);
        file.seek(SeekFrom::Start(tail_start))?;
        let mut tail = [0u8; 4096];
        if file.read_exact(&mut tail).is_err() {
            return Ok(String::new());
        }
        hasher.update(&tail);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

/// Compute the prefix fingerprint for `[0, base_offset + parsed_delta.len())` directly from the
/// verified in-memory `parsed_delta` bytes (reading only bytes `< base_offset` from `file`) so a
/// concurrent equal-length in-place rewrite during parsing can never commit turns from A alongside
/// a fingerprint computed from B.
pub(super) fn compute_prefix_fingerprint_with_delta(
    file: &mut File,
    base_offset: i64,
    parsed_delta: &[u8],
) -> Result<String> {
    let new_offset = base_offset + parsed_delta.len() as i64;
    if new_offset <= 0 {
        return Ok(String::new());
    }
    let mut hasher = blake3::Hasher::new();
    hasher.update(&new_offset.to_le_bytes());
    let head_len = (new_offset as usize).min(4096);
    let head_from_file = (base_offset.max(0) as usize).min(head_len);
    let mut head = vec![0u8; head_from_file];
    if head_from_file > 0 {
        file.seek(SeekFrom::Start(0))?;
        if file.read_exact(&mut head).is_err() {
            return Ok(String::new());
        }
    }
    head.extend_from_slice(&parsed_delta[..head_len - head_from_file]);
    hasher.update(&head);
    if new_offset > 4096 {
        let tail_start = new_offset - 4096;
        if tail_start >= base_offset {
            let rel = (tail_start - base_offset) as usize;
            hasher.update(&parsed_delta[rel..rel + 4096]);
        } else {
            let from_file = (base_offset - tail_start) as usize;
            let mut tail = vec![0u8; from_file];
            file.seek(SeekFrom::Start(tail_start as u64))?;
            if file.read_exact(&mut tail).is_err() {
                return Ok(String::new());
            }
            tail.extend_from_slice(parsed_delta);
            hasher.update(&tail);
        }
    }
    Ok(hasher.finalize().to_hex().to_string())
}

pub(super) fn read_cursor_snapshot_in_conn(
    conn: &Connection,
    source_str: &str,
) -> Result<Option<CursorSnapshot>> {
    let row: Option<(String, String, i64, i64, i64, i64, String)> = conn
        .query_row(
            "SELECT session_id, host, byte_offset, line_count, next_turn_index, chunk_seq, prefix_hash
             FROM transcript_ingest_cursors WHERE source_path = ?1",
            [source_str],
            map_cursor_row,
        )
        .optional()?;
    Ok(row.map(
        |(session_id, _host, byte_offset, line_count, next_turn_index, chunk_seq, prefix_hash)| {
            CursorSnapshot {
                exists: true,
                session_id,
                byte_offset,
                line_count,
                next_turn_index,
                chunk_seq,
                prefix_hash,
            }
        },
    ))
}

pub(super) fn cursor_matches_expected(
    conn: &Connection,
    source_str: &str,
    expected: &CursorSnapshot,
) -> Result<bool> {
    let current = read_cursor_snapshot_in_conn(conn, source_str)?;
    Ok(match current {
        None => !expected.exists,
        Some(cur) => expected.exists && cur == *expected,
    })
}

pub(super) fn upsert_ingest_cursor_in_conn(
    conn: &Connection,
    write: &CursorWrite<'_>,
) -> Result<()> {
    conn.execute(
        "INSERT INTO transcript_ingest_cursors(source_path, session_id, host, byte_offset,
            line_count, next_turn_index, chunk_seq, file_size, prefix_hash, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(source_path) DO UPDATE SET
            session_id = excluded.session_id,
            host = excluded.host,
            byte_offset = excluded.byte_offset,
            line_count = excluded.line_count,
            next_turn_index = excluded.next_turn_index,
            chunk_seq = excluded.chunk_seq,
            file_size = excluded.file_size,
            prefix_hash = excluded.prefix_hash,
            updated_at = excluded.updated_at",
        params![
            write.source_path,
            write.session_id,
            write.host,
            write.byte_offset,
            write.line_count,
            write.next_turn_index,
            write.chunk_seq,
            write.file_size,
            write.prefix_hash,
            write.updated_at,
        ],
    )?;
    Ok(())
}

/// Bounded per-chunk raw delta read ceiling (2 MiB / 8,000 lines, safely below the 32 MiB
/// decompressed transcript chunk cap) so multi-dozen-MiB session spikes never OOM or wedge (`P2-12`).
pub(super) const MAX_INGEST_DELTA_READ_BYTES: usize = 2 * 1024 * 1024;
const MAX_INGEST_DELTA_LINES: usize = 8_000;

pub(super) struct CompleteTailDelta {
    pub(super) text: String,
    pub(super) raw_bytes: Vec<u8>,
    pub(super) line_end_offsets: Vec<i64>,
    pub(super) end_offset: i64,
    pub(super) window_capped: bool,
}

pub(super) fn read_complete_tail_bytes_from_file(
    file: &mut File,
    byte_offset: i64,
) -> Result<Option<CompleteTailDelta>> {
    file.seek(SeekFrom::Start(byte_offset as u64))?;
    let mut buf = Vec::new();
    file.take(MAX_INGEST_DELTA_READ_BYTES as u64)
        .read_to_end(&mut buf)?;
    // Cap both byte size and line count, recording exact raw byte offsets of every '\n'
    // before UTF-8 lossy decoding so partial-batch retention (`S3_15`) never drifts.
    let mut line_end_offsets = Vec::new();
    for (idx, &b) in buf.iter().enumerate() {
        if b == b'\n' {
            line_end_offsets.push(byte_offset + idx as i64 + 1);
            if line_end_offsets.len() >= MAX_INGEST_DELTA_LINES {
                break;
            }
        }
    }
    let window_capped =
        buf.len() == MAX_INGEST_DELTA_READ_BYTES || line_end_offsets.len() >= MAX_INGEST_DELTA_LINES;
    if let Some(&end_offset) = line_end_offsets.last() {
        let complete_len = (end_offset - byte_offset) as usize;
        let raw_bytes = buf[..complete_len].to_vec();
        let text = String::from_utf8_lossy(&raw_bytes).into_owned();
        return Ok(Some(CompleteTailDelta {
            text,
            raw_bytes,
            line_end_offsets,
            end_offset,
            window_capped,
        }));
    }
    if buf.len() == MAX_INGEST_DELTA_READ_BYTES {
        if let (crate::transcript_parser::OversizedLineScan::FoundNewline(next_off), _) =
            crate::transcript_parser::scan_past_oversized_line_bounded(
                file,
                byte_offset + buf.len() as i64,
                None,
                None,
            )?
        {
            return Ok(Some(CompleteTailDelta {
                text: String::new(),
                raw_bytes: Vec::new(),
                line_end_offsets: Vec::new(),
                end_offset: next_off,
                window_capped: false,
            }));
        }
    }
    Ok(None)
}

pub(super) fn encode_transcript_chunk(
    session_id: &str,
    next_chunk_seq: i64,
    turns: &[TranscriptTurn],
) -> Result<EncodedTranscriptChunk> {
    let mut jsonl = String::new();
    let mut user_turn_count = 0i64;
    let mut signal_count = 0i64;
    let mut user_indices = Vec::new();
    let mut signal_indices = Vec::new();
    for t in turns {
        if t.role == "user" {
            user_turn_count += 1;
            user_indices.push(t.turn_index);
        }
        if !t.signal_tags.is_empty() {
            signal_count += 1;
            signal_indices.push(t.turn_index);
        }
        jsonl.push_str(&serde_json::to_string(t)?);
        jsonl.push('\n');
    }
    let user_turn_bitmap =
        kernel_core::models::encode_turn_offset_bitmap(turns[0].turn_index, &user_indices);
    let signal_turn_bitmap =
        kernel_core::models::encode_turn_offset_bitmap(turns[0].turn_index, &signal_indices);
    let compressed = kernel_core::limits::zstd_encode_bounded(
        jsonl.as_bytes(),
        kernel_core::limits::MAX_DECOMPRESSED_TRANSCRIPT_CHUNK_BYTES,
        3,
        "transcript chunk",
    )
    .context("zstd compress transcript chunk")?;
    let full_hash = blake3::hash(&compressed).to_hex().to_string();
    let safe_sid = sanitize_session_dir_name(session_id);
    // R13-P1-08: Derive canonical blob path from immutable turn range + BLAKE3 hash rather than
    // local `chunk_seq` so independent replicas chunking identical turn ranges agree bit-for-bit.
    let _ = next_chunk_seq;
    let rel_path = format!(
        "blobs/transcripts/{}/{:06}-{:06}-{}.jsonl.zst",
        safe_sid,
        turns[0].turn_index.max(0),
        turns[turns.len() - 1].turn_index.max(0),
        &full_hash[..16]
    );
    let chunk_id = format!(
        "tchk_{}",
        kernel_core::models::compute_revision(&[
            session_id,
            &turns[0].turn_index.to_string(),
            &turns[turns.len() - 1].turn_index.to_string(),
            &full_hash,
        ])
    );
    Ok(EncodedTranscriptChunk {
        chunk_id,
        rel_path,
        full_hash,
        compressed,
        user_turn_count,
        signal_count,
        user_turn_bitmap,
        signal_turn_bitmap,
    })
}

pub(super) fn write_encoded_transcript_chunk_blob(
    data_store_dir: &Path,
    encoded: &EncodedTranscriptChunk,
) -> Result<(PathBuf, bool)> {
    let abs_path = data_store_dir.join(&encoded.rel_path);
    let newly_created = !abs_path.exists();
    if newly_created {
        crate::replica::atomic_write_bytes(&abs_path, &encoded.compressed)?;
    }
    Ok((abs_path, newly_created))
}

pub fn sanitize_session_dir_name(session_id: &str) -> String {
    let cleaned: String = session_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.');
    if trimmed.is_empty() {
        "session".to_string()
    } else {
        trimmed.chars().take(80).collect()
    }
}

pub(super) fn derive_session_id_from_path(path: &Path) -> String {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("session");
    let hash = blake3::hash(path.to_string_lossy().as_bytes()).to_hex()[..10].to_string();
    format!("ses_{}_{}", sanitize_session_dir_name(stem), hash)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct IngestScopeBinding {
    pub(super) resolved_ws_id: Option<String>,
    pub(super) scope_id: String,
}

fn resolve_canonical_scope_from_redirects(
    redirects: &BTreeMap<String, String>,
    raw: &str,
) -> String {
    let mut cur = raw.trim().to_string();
    for _ in 0..16 {
        let Some(next) = redirects.get(&cur) else {
            break;
        };
        if next == &cur {
            break;
        }
        cur = next.clone();
    }
    cur
}

pub(super) fn resolve_ingest_binding_in_conn(
    conn: &Connection,
    redirects: &BTreeMap<String, String>,
    session_id: &str,
    explicit_ws_id: Option<&str>,
) -> Result<IngestScopeBinding> {
    let explicit_ws = explicit_ws_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let sess_row: Option<(String, Option<String>)> = conn
        .query_row(
            "SELECT scope_id, bound_workstream_id FROM sessions WHERE session_id = ?1 LIMIT 1",
            [session_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let (sess_scope, sess_bound_ws) = match sess_row {
        Some((raw_scope, bound_ws)) => {
            let canon = resolve_canonical_scope_from_redirects(redirects, &raw_scope);
            let scope = (!canon.is_empty()
                && canon != DEFAULT_SCOPE_ID
                && !kernel_core::scope::is_scope_filter_keyword(&canon))
            .then_some(canon);
            (scope, bound_ws.filter(|s| !s.trim().is_empty()))
        }
        None => (None, None),
    };
    let raw_ws = explicit_ws.or(sess_bound_ws);
    let ws_row: Option<(String, String)> = match raw_ws.as_deref() {
        Some(ws_ref) => conn
            .query_row(
                "SELECT id, scope_id FROM workstreams WHERE id = ?1 OR slug = ?1
                 ORDER BY CASE WHEN id = ?1 THEN 0 ELSE 1 END LIMIT 1",
                [ws_ref],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?,
        None => None,
    };
    let resolved_ws_id = ws_row.as_ref().map(|(id, _)| id.clone()).or(raw_ws);
    let ws_scope = ws_row
        .map(|(_, s)| resolve_canonical_scope_from_redirects(redirects, &s))
        .filter(|s| !s.is_empty() && !kernel_core::scope::is_scope_filter_keyword(s));
    let scope_id = sess_scope
        .or(ws_scope)
        .unwrap_or_else(|| DEFAULT_SCOPE_ID.to_string());
    Ok(IngestScopeBinding {
        resolved_ws_id,
        scope_id,
    })
}

pub(super) fn merge_covered_turn_intervals(raw: &[(i64, i64)]) -> Vec<(i64, i64)> {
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

pub(super) fn is_turn_covered(intervals: &[(i64, i64)], turn_index: i64) -> bool {
    intervals
        .iter()
        .any(|&(start, end)| turn_index >= start && turn_index <= end)
}

pub(super) fn partition_contiguous_turn_runs<'a>(
    turns: &'a [TranscriptTurn],
) -> Vec<&'a [TranscriptTurn]> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn compute_file_prefix_fingerprint_handles_bounds_and_large_files() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("sample.jsonl");
        let small = b"{\"role\":\"user\",\"content\":\"hello\"}\n";
        std::fs::write(&path, small).unwrap();
        let mut f_small = File::open(&path).unwrap();
        assert_eq!(
            compute_file_prefix_fingerprint_from_file(&mut f_small, 0).unwrap(),
            ""
        );
        assert_eq!(
            compute_file_prefix_fingerprint_from_file(&mut f_small, small.len() as i64 + 10)
                .unwrap(),
            ""
        );
        let fp_small =
            compute_file_prefix_fingerprint_from_file(&mut f_small, small.len() as i64).unwrap();
        assert_eq!(fp_small.len(), 64);

        let mut large = vec![b'A'; 5000];
        large.extend_from_slice(b"tail-v1");
        std::fs::write(&path, &large).unwrap();
        let mut f_v1 = File::open(&path).unwrap();
        let fp_v1 =
            compute_file_prefix_fingerprint_from_file(&mut f_v1, large.len() as i64).unwrap();
        let mut large_v2 = vec![b'A'; 5000];
        large_v2.extend_from_slice(b"tail-v2");
        std::fs::write(&path, &large_v2).unwrap();
        let mut f_v2 = File::open(&path).unwrap();
        let fp_v2 =
            compute_file_prefix_fingerprint_from_file(&mut f_v2, large_v2.len() as i64).unwrap();
        assert_ne!(fp_v1, fp_v2);
    }

    #[test]
    fn p1_05_single_fd_binds_delta_and_prefix_fingerprint_across_mid_read_equal_length_rotation() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("rotate-mid-read.jsonl");
        let file_a_bytes = br#"{"role":"user","timestamp":"2026-02-15T10:00:00Z","content":"alpha-payload"}"#.to_vec();
        let mut file_a_full = file_a_bytes.clone();
        file_a_full.push(b'\n');
        let file_b_bytes = br#"{"role":"user","timestamp":"2026-02-15T10:00:00Z","content":"bravo-payload"}"#.to_vec();
        let mut file_b_full = file_b_bytes.clone();
        file_b_full.push(b'\n');
        assert_eq!(file_a_full.len(), file_b_full.len());

        // T1: Open FD for file A and read delta [0, N)
        std::fs::write(&path, &file_a_full).unwrap();
        let mut fd_a = File::open(&path).unwrap();
        let id_a = file_identity_from_meta(&fd_a.metadata().unwrap());
        let delta_a = read_complete_tail_bytes_from_file(&mut fd_a, 0)
            .unwrap()
            .unwrap();
        let new_off = delta_a.end_offset;
        assert!(delta_a.text.contains("alpha-payload"));
        assert_eq!(new_off, file_a_full.len() as i64);

        // T2: Host atomically rotates `path` to equal-length file B BEFORE fingerprint computation!
        let staged_b = dir.path().join("rotate-mid-read.jsonl.b");
        std::fs::write(&staged_b, &file_b_full).unwrap();
        std::fs::rename(&staged_b, &path).unwrap();

        // T3: Fingerprint from `fd_a` MUST still hash file A, NOT file B, and path identity changed!
        let fp_from_fd_a = compute_file_prefix_fingerprint_from_file(&mut fd_a, new_off).unwrap();
        let mut fd_b = File::open(&path).unwrap();
        let fp_of_b = compute_file_prefix_fingerprint_from_file(&mut fd_b, new_off).unwrap();
        assert_ne!(fp_from_fd_a, fp_of_b, "P1-05: fingerprint must stay bound to opened FD A, not rotated file B");
        #[cfg(unix)]
        assert_ne!(path_file_identity(&path).unwrap(), id_a);
    }
}
