use super::transcript_remote::{
    upsert_transcript_remote_object_in_tx, TranscriptRemoteObjectUpsert,
};
use super::{
    map_i64_col0, resolve_opt_workstream_id, resolve_scope_in_tx, safe_transcript_blob_path,
    DirtyFts,
};
use anyhow::{anyhow, Context, Result};
use kernel_core::models::TranscriptTurn;
use kernel_core::ops::{OpEnvelope, OpPayload};
use rusqlite::{params, OptionalExtension, Transaction};
use std::collections::BTreeSet;
use std::path::Path;

fn enqueue_purged_chunk_cleanup(
    store_dir: Option<&Path>,
    session_id: &str,
    blob_rel_path: &str,
    dirty: &mut DirtyFts,
) {
    if let Some(root) = store_dir {
        if let Some(blob_path) = safe_transcript_blob_path(root, blob_rel_path) {
            if kernel_core::atomic_fs::is_real_path_under_dir(root, &blob_path) {
                dirty.purge_plan.files.push(blob_path);
            }
        }
        let dir = root
            .join("blobs")
            .join("transcripts")
            .join(crate::store::sanitize_session_dir_name(session_id));
        if kernel_core::atomic_fs::is_real_path_under_dir(root, &dir) {
            dirty.purge_plan.dirs.push(dir);
        }
    }
}

pub(crate) struct TranscriptSessionRowUpsert<'a> {
    pub session_id: &'a str,
    pub scope_id: &'a str,
    pub raw_scope_id: &'a str,
    pub host: &'a str,
    pub cwd: &'a str,
    pub repo_root: &'a str,
    pub workstream_id: Option<&'a str>,
    pub turn_count: i64,
    pub user_turn_count: i64,
    pub signal_count: i64,
    pub dreamed_up_to_turn: i64,
    pub first_ts: &'a str,
    pub last_ts: &'a str,
    pub additive_counts: bool,
}

/// Single semantic authority for commutative `transcript_sessions` upserts shared by incremental
/// chunk recording and snapshot restore/merge (`P1-04B`).
pub(crate) fn upsert_transcript_session_row(
    tx: &Transaction<'_>,
    r: &TranscriptSessionRowUpsert<'_>,
) -> Result<()> {
    let counts_sql = if r.additive_counts {
        "turn_count = CASE WHEN transcript_sessions.purged = 0 THEN transcript_sessions.turn_count + excluded.turn_count ELSE 0 END,
         user_turn_count = CASE WHEN transcript_sessions.purged = 0 THEN transcript_sessions.user_turn_count + excluded.user_turn_count ELSE 0 END,
         signal_count = CASE WHEN transcript_sessions.purged = 0 THEN transcript_sessions.signal_count + excluded.signal_count ELSE 0 END,"
    } else {
        "turn_count = MAX(transcript_sessions.turn_count, excluded.turn_count),
         user_turn_count = MAX(transcript_sessions.user_turn_count, excluded.user_turn_count),
         signal_count = MAX(transcript_sessions.signal_count, excluded.signal_count),"
    };
    let sql = format!(
        "INSERT INTO transcript_sessions(session_id, scope_id, raw_scope_id, host, cwd, repo_root, workstream_id,
            turn_count, user_turn_count, signal_count, dreamed_up_to_turn, first_ts, last_ts, purged)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, 0)
         ON CONFLICT(session_id) DO UPDATE SET
            raw_scope_id = CASE
                WHEN transcript_sessions.first_ts = '' AND excluded.first_ts != '' THEN excluded.raw_scope_id
                WHEN transcript_sessions.first_ts != '' AND excluded.first_ts = '' THEN transcript_sessions.raw_scope_id
                WHEN transcript_sessions.raw_scope_id = 'personal' AND excluded.raw_scope_id != 'personal' THEN excluded.raw_scope_id
                WHEN excluded.raw_scope_id = 'personal' AND transcript_sessions.raw_scope_id != 'personal' THEN transcript_sessions.raw_scope_id
                WHEN excluded.raw_scope_id < transcript_sessions.raw_scope_id THEN excluded.raw_scope_id
                ELSE transcript_sessions.raw_scope_id
            END,
            host = CASE WHEN transcript_sessions.host = '' THEN excluded.host WHEN excluded.host = '' THEN transcript_sessions.host WHEN excluded.host < transcript_sessions.host THEN excluded.host ELSE transcript_sessions.host END,
            cwd = CASE WHEN transcript_sessions.cwd = '' THEN excluded.cwd WHEN excluded.cwd = '' THEN transcript_sessions.cwd WHEN excluded.cwd < transcript_sessions.cwd THEN excluded.cwd ELSE transcript_sessions.cwd END,
            repo_root = CASE WHEN transcript_sessions.repo_root = '' THEN excluded.repo_root WHEN excluded.repo_root = '' THEN transcript_sessions.repo_root WHEN excluded.repo_root < transcript_sessions.repo_root THEN excluded.repo_root ELSE transcript_sessions.repo_root END,
            workstream_id = CASE WHEN transcript_sessions.workstream_id IS NULL THEN excluded.workstream_id WHEN excluded.workstream_id IS NULL THEN transcript_sessions.workstream_id WHEN excluded.workstream_id < transcript_sessions.workstream_id THEN excluded.workstream_id ELSE transcript_sessions.workstream_id END,
            dreamed_up_to_turn = CASE WHEN transcript_sessions.purged = 0 THEN MAX(transcript_sessions.dreamed_up_to_turn, excluded.dreamed_up_to_turn) ELSE -1 END,
            {counts_sql}
            first_ts = CASE WHEN transcript_sessions.first_ts = '' THEN excluded.first_ts WHEN excluded.first_ts = '' THEN transcript_sessions.first_ts WHEN excluded.first_ts < transcript_sessions.first_ts THEN excluded.first_ts ELSE transcript_sessions.first_ts END,
            last_ts = CASE WHEN excluded.last_ts > transcript_sessions.last_ts THEN excluded.last_ts ELSE transcript_sessions.last_ts END"
    );
    tx.execute(
        &sql,
        params![
            r.session_id, r.scope_id, r.raw_scope_id, r.host, r.cwd, r.repo_root, r.workstream_id,
            r.turn_count, r.user_turn_count, r.signal_count, r.dreamed_up_to_turn,
            r.first_ts, r.last_ts,
        ],
    )?;
    // P1-03: Derive `scope_id` strictly from the merged `raw_scope_id` so non-monotonic
    // `ScopeMerged` redirects never diverge across arrival orders.
    let winning_raw: String = tx.query_row(
        "SELECT raw_scope_id FROM transcript_sessions WHERE session_id = ?1",
        [r.session_id],
        |row| row.get(0),
    )?;
    let resolved_scope = resolve_scope_in_tx(tx, &winning_raw)?;
    tx.execute(
        "UPDATE transcript_sessions SET scope_id = ?2 WHERE session_id = ?1 AND scope_id != ?2",
        params![r.session_id, resolved_scope],
    )?;
    Ok(())
}

/// Out-of-order-safe Dream completion watermark upsert (`P2-03`): preserves monotonic `MAX`
/// even when a `DreamRunUpsert(status="completed")` arrives before any `TranscriptChunkRecorded`,
/// while strictly respecting `purged = 1` finality.
pub(crate) fn upsert_transcript_session_watermark(
    tx: &Transaction<'_>,
    session_id: &str,
    scope_id: &str,
    raw_scope_id: &str,
    max_turn: i64,
) -> Result<()> {
    let purged = tx
        .query_row(
            "SELECT purged FROM transcript_sessions WHERE session_id = ?1",
            [session_id],
            map_i64_col0,
        )
        .optional()?
        .unwrap_or(0);
    if purged != 0 {
        return Ok(());
    }
    upsert_transcript_session_row(
        tx,
        &TranscriptSessionRowUpsert {
            session_id,
            scope_id,
            raw_scope_id,
            host: "",
            cwd: "",
            repo_root: "",
            workstream_id: None,
            turn_count: 0,
            user_turn_count: 0,
            signal_count: 0,
            dreamed_up_to_turn: max_turn,
            first_ts: "",
            last_ts: "",
            additive_counts: true,
        },
    )
}

fn maybe_index_local_chunk_blob(
    tx: &Transaction<'_>,
    store_dir: Option<&Path>,
    blob_rel_path: &str,
    blake3_hash: &str,
    dirty: &mut DirtyFts,
) -> Result<i64> {
    if let Some(blob_path) = store_dir
        .and_then(|root| safe_transcript_blob_path(root, blob_rel_path))
        .filter(|p| p.exists())
    {
        let compressed = std::fs::read(&blob_path).context("read transcript chunk")?;
        for turn_id in index_transcript_chunk_bytes(tx, &compressed, blake3_hash)? {
            dirty.transcript_turns.insert(turn_id);
        }
        return Ok(1);
    }
    Ok(0)
}

pub(crate) struct TranscriptChunkUpsertRow<'a> {
    pub chunk_id: &'a str,
    pub session_id: &'a str,
    pub blob_rel_path: &'a str,
    pub blake3_hash: &'a str,
    pub start_turn_index: i64,
    pub end_turn_index: i64,
    pub turn_count: i64,
    pub user_turn_count: i64,
    pub signal_count: i64,
    pub raw_workstream_id: Option<&'a str>,
    pub user_turn_bitmap: &'a str,
    pub signal_turn_bitmap: &'a str,
    pub indexed_local: i64,
    pub created_at: &'a str,
}

fn ensure_winning_chunk_blob_verified(
    store_dir: Option<&Path>,
    winning_path: &str,
    losing_path: &str,
    expected_blake3: &str,
    prev_indexed: i64,
    incoming_indexed: i64,
) -> Result<i64> {
    if winning_path == losing_path {
        return Ok(prev_indexed.max(incoming_indexed));
    }
    let Some(root) = store_dir else {
        return Ok(if winning_path == losing_path {
            prev_indexed.max(incoming_indexed)
        } else {
            0
        });
    };
    let Some(win_abs) = safe_transcript_blob_path(root, winning_path) else {
        return Ok(0);
    };
    if let Ok(bytes) = std::fs::read(&win_abs) {
        if blake3::hash(&bytes).to_hex().as_str() == expected_blake3 {
            return Ok(prev_indexed.max(incoming_indexed));
        }
    }
    if let Some(lose_abs) = safe_transcript_blob_path(root, losing_path) {
        if let Ok(bytes) = std::fs::read(&lose_abs) {
            if blake3::hash(&bytes).to_hex().as_str() == expected_blake3 {
                if let Some(parent) = win_abs.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                crate::replica::atomic_write_bytes(&win_abs, &bytes)?;
                return Ok(prev_indexed.max(incoming_indexed));
            }
        }
    }
    Ok(0)
}

fn resolve_chunk_path_and_indexed(
    existing: Option<(String, String, i64)>,
    store_dir: Option<&Path>,
    row: &TranscriptChunkUpsertRow<'_>,
) -> Result<(String, i64)> {
    let Some((prev_path, prev_hash, prev_indexed)) = existing else {
        return Ok((row.blob_rel_path.to_string(), row.indexed_local));
    };
    let (win, lose, win_was_incoming) = if row.blob_rel_path < prev_path.as_str() {
        (row.blob_rel_path, prev_path.as_str(), true)
    } else {
        (prev_path.as_str(), row.blob_rel_path, false)
    };
    let idx = if win == lose {
        prev_indexed.max(row.indexed_local)
    } else if store_dir.is_some() {
        ensure_winning_chunk_blob_verified(
            store_dir,
            win,
            lose,
            &prev_hash,
            prev_indexed,
            row.indexed_local,
        )?
    } else if win_was_incoming {
        row.indexed_local
    } else {
        prev_indexed
    };
    Ok((win.to_string(), idx))
}

/// Single semantic authority for `transcript_chunks` upsert across incremental OpLog apply and
/// snapshot restore/merge (`R12-P1-05`, `R13-P1-08`, `P1-02`): enforces deterministic
/// `MIN(blob_rel_path)` while requiring live verified blob proof at the winning path (atomically
/// migrating verified bytes from the losing path when available, or revoking `indexed_local` to 0).
/// Returns the winning `blob_rel_path`.
pub(crate) fn upsert_transcript_chunk_canonical(
    tx: &Transaction<'_>,
    store_dir: Option<&Path>,
    row: &TranscriptChunkUpsertRow<'_>,
) -> Result<String> {
    let existing: Option<(String, String, i64)> = tx
        .query_row(
            "SELECT blob_rel_path, blake3_hash, indexed_local FROM transcript_chunks WHERE chunk_id = ?1",
            [row.chunk_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let (winning_path, final_indexed) = resolve_chunk_path_and_indexed(existing, store_dir, row)?;
    tx.execute(
        "INSERT INTO transcript_chunks(chunk_id, session_id, blob_rel_path, blake3_hash,
            start_turn_index, end_turn_index, turn_count, user_turn_count, signal_count,
            raw_workstream_id, user_turn_bitmap, signal_turn_bitmap, indexed_local, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
         ON CONFLICT(chunk_id) DO UPDATE SET
            blob_rel_path = ?15,
            raw_workstream_id = CASE
                WHEN transcript_chunks.raw_workstream_id IS NULL THEN excluded.raw_workstream_id
                WHEN excluded.raw_workstream_id IS NULL THEN transcript_chunks.raw_workstream_id
                ELSE MIN(transcript_chunks.raw_workstream_id, excluded.raw_workstream_id)
            END,
            user_turn_bitmap = MAX(transcript_chunks.user_turn_bitmap, excluded.user_turn_bitmap),
            signal_turn_bitmap = MAX(transcript_chunks.signal_turn_bitmap, excluded.signal_turn_bitmap),
            indexed_local = ?16,
            created_at = CASE
                WHEN transcript_chunks.created_at = '' THEN excluded.created_at
                WHEN excluded.created_at = '' THEN transcript_chunks.created_at
                ELSE MIN(transcript_chunks.created_at, excluded.created_at)
            END",
        params![
            row.chunk_id,
            row.session_id,
            row.blob_rel_path,
            row.blake3_hash,
            row.start_turn_index,
            row.end_turn_index,
            row.turn_count,
            row.user_turn_count,
            row.signal_count,
            row.raw_workstream_id,
            row.user_turn_bitmap,
            row.signal_turn_bitmap,
            row.indexed_local,
            row.created_at,
            &winning_path,
            final_indexed,
        ],
    )?;
    Ok(winning_path)
}

struct ChunkCountRow {
    start: i64,
    end: i64,
    turn_count: i64,
    user_turn_count: i64,
    signal_count: i64,
    user_turn_bitmap: String,
    signal_turn_bitmap: String,
}

/// Pure-function logical turn count calculation over a session's `transcript_chunks` (`R13-P1-08`).
/// Pass 1 collects exact user/signal turn unions from per-chunk position bitmaps across all chunks.
/// Pass 2 computes deduplicated total turn coverage and adds only non-overlapping fallback counts
/// for legacy non-bitmap chunks (subtracting exact positions already covered in `[start..=end]`).
fn compute_logical_session_counts(chunks: &[ChunkCountRow]) -> (i64, i64, i64) {
    let valid: Vec<&ChunkCountRow> = chunks.iter().filter(|ch| ch.start <= ch.end).collect();
    let mut user_turns: BTreeSet<i64> = BTreeSet::new();
    let mut signal_turns: BTreeSet<i64> = BTreeSet::new();
    let mut has_user_bitmap = Vec::with_capacity(valid.len());
    let mut has_signal_bitmap = Vec::with_capacity(valid.len());
    for ch in &valid {
        let user_exact =
            kernel_core::models::decode_turn_offset_bitmap(ch.start, &ch.user_turn_bitmap);
        has_user_bitmap.push(user_exact.is_some());
        if let Some(idxs) = user_exact {
            user_turns.extend(idxs);
        }
        let signal_exact =
            kernel_core::models::decode_turn_offset_bitmap(ch.start, &ch.signal_turn_bitmap);
        has_signal_bitmap.push(signal_exact.is_some());
        if let Some(idxs) = signal_exact {
            signal_turns.extend(idxs);
        }
    }
    let mut covered_end: Option<i64> = None;
    let mut total_turns = 0i64;
    let mut fallback_user = 0i64;
    let mut fallback_signal = 0i64;
    for (idx, ch) in valid.iter().enumerate() {
        let (added_turns, is_full_chunk) = match covered_end {
            None => {
                covered_end = Some(ch.end);
                (ch.turn_count.max(0), true)
            }
            Some(prev_end) if ch.end <= prev_end => (0, false),
            Some(prev_end) if ch.start > prev_end => {
                covered_end = Some(ch.end);
                (ch.turn_count.max(0), true)
            }
            Some(prev_end) => {
                covered_end = Some(ch.end);
                ((ch.end - prev_end).max(0), false)
            }
        };
        total_turns += added_turns;
        if !has_user_bitmap[idx] && ch.user_turn_count > 0 {
            let exact_in_range = user_turns.range(ch.start..=ch.end).count() as i64;
            let residual = (ch.user_turn_count - exact_in_range).max(0);
            fallback_user += if is_full_chunk {
                residual
            } else {
                residual.min(added_turns)
            };
        }
        if !has_signal_bitmap[idx] && ch.signal_count > 0 {
            let exact_in_range = signal_turns.range(ch.start..=ch.end).count() as i64;
            let residual = (ch.signal_count - exact_in_range).max(0);
            fallback_signal += if is_full_chunk {
                residual
            } else {
                residual.min(added_turns)
            };
        }
    }
    let total_user = (user_turns.len() as i64 + fallback_user).min(total_turns);
    let total_signal = (signal_turns.len() as i64 + fallback_signal).min(total_turns);
    (total_turns, total_user, total_signal)
}

pub(crate) fn recompute_session_counts_for_id(tx: &Transaction<'_>, session_id: &str) -> Result<()> {
    let chunks: Vec<ChunkCountRow> = {
        let mut stmt = tx.prepare(
            "SELECT start_turn_index, end_turn_index, turn_count, user_turn_count, signal_count,
                    user_turn_bitmap, signal_turn_bitmap
             FROM transcript_chunks
             WHERE session_id = ?1
             ORDER BY start_turn_index ASC, end_turn_index DESC, chunk_id ASC",
        )?;
        let rows = stmt.query_map([session_id], |r| {
            Ok(ChunkCountRow {
                start: r.get(0)?,
                end: r.get(1)?,
                turn_count: r.get(2)?,
                user_turn_count: r.get(3)?,
                signal_count: r.get(4)?,
                user_turn_bitmap: r.get(5)?,
                signal_turn_bitmap: r.get(6)?,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    if chunks.is_empty() {
        return Ok(());
    }
    let (tc, uc, sc) = compute_logical_session_counts(&chunks);
    tx.execute(
        "UPDATE transcript_sessions
         SET turn_count = ?2, user_turn_count = ?3, signal_count = ?4
         WHERE session_id = ?1 AND purged = 0",
        params![session_id, tc, uc, sc],
    )?;
    Ok(())
}

/// Derive canonical `transcript_sessions.workstream_id` for a single session from all raw
/// per-chunk workstream bindings resolved through `workstream_id_aliases`, and propagate that
/// canonical binding to all locally hydrated `transcript_turns` of the session (`P0-01`).
fn recompute_session_workstream_for_id(
    tx: &Transaction<'_>,
    session_id: &str,
) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE transcript_sessions
         SET workstream_id = (
             SELECT MIN(COALESCE(a.canonical_id, c.raw_workstream_id))
             FROM transcript_chunks c
             LEFT JOIN workstream_id_aliases a ON a.alias_id = c.raw_workstream_id
             WHERE c.session_id = ?1
               AND c.raw_workstream_id IS NOT NULL
               AND c.raw_workstream_id != ''
         )
         WHERE session_id = ?1 AND purged = 0
           AND EXISTS (
               SELECT 1 FROM transcript_chunks c
               WHERE c.session_id = ?1
                 AND c.raw_workstream_id IS NOT NULL
                 AND c.raw_workstream_id != ''
           )",
        [session_id],
    )?;
    tx.execute(
        "UPDATE transcript_turns
         SET workstream_id = (
             SELECT s.workstream_id FROM transcript_sessions s
             WHERE s.session_id = transcript_turns.session_id
         )
         WHERE session_id = ?1
           AND EXISTS (
               SELECT 1 FROM transcript_sessions s
               WHERE s.session_id = ?1 AND s.purged = 0
                 AND s.workstream_id IS NOT transcript_turns.workstream_id
           )",
        [session_id],
    )?;
    Ok(())
}

fn apply_transcript_chunk_recorded(
    tx: &Transaction<'_>,
    env: &OpEnvelope,
    store_dir: Option<&Path>,
    dirty: &mut DirtyFts,
) -> Result<()> {
    let OpPayload::TranscriptChunkRecorded {
        chunk_id, session_id, host, workstream_id, cwd, repo_root, blob_rel_path, blake3_hash,
        start_turn_index, end_turn_index, turn_count, user_turn_count, signal_count,
        user_turn_bitmap, signal_turn_bitmap, first_ts, last_ts, timestamp,
    } = &env.payload
    else {
        unreachable!()
    };
    let already_purged = tx
        .query_row("SELECT purged FROM transcript_sessions WHERE session_id = ?1", [session_id], map_i64_col0)
        .optional()?
        .unwrap_or(0)
        != 0;
    if already_purged {
        enqueue_purged_chunk_cleanup(store_dir, session_id, blob_rel_path, dirty);
        return Ok(());
    }
    let raw_ws = workstream_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let canon_scope = resolve_scope_in_tx(tx, &env.scope_id)?;
    upsert_transcript_session_row(
        tx,
        &TranscriptSessionRowUpsert {
            session_id, scope_id: &canon_scope, raw_scope_id: &env.scope_id,
            host, cwd, repo_root, workstream_id: None,
            turn_count: 0, user_turn_count: 0, signal_count: 0,
            dreamed_up_to_turn: -1, first_ts, last_ts, additive_counts: true,
        },
    )?;
    let winning_path = upsert_transcript_chunk_canonical(
        tx,
        store_dir,
        &TranscriptChunkUpsertRow {
            chunk_id,
            session_id,
            blob_rel_path,
            blake3_hash,
            start_turn_index: *start_turn_index,
            end_turn_index: *end_turn_index,
            turn_count: *turn_count,
            user_turn_count: *user_turn_count,
            signal_count: *signal_count,
            raw_workstream_id: raw_ws,
            user_turn_bitmap,
            signal_turn_bitmap,
            indexed_local: 0,
            created_at: timestamp,
        },
    )?;
    recompute_session_counts_for_id(tx, session_id)?;
    recompute_session_workstream_for_id(tx, session_id)?;
    let indexed_local =
        maybe_index_local_chunk_blob(tx, store_dir, &winning_path, blake3_hash, dirty)?;
    if indexed_local != 0 {
        tx.execute(
            "UPDATE transcript_chunks SET indexed_local = 1 WHERE chunk_id = ?1",
            [chunk_id],
        )?;
    }
    Ok(())
}

/// Recompute non-purged `transcript_sessions` counts from authoritative `transcript_chunks`
/// using non-overlapping logical turn coverage (`P1-04B`, `R13-P1-08`).
pub(crate) fn reconcile_transcript_session_counts(tx: &Transaction<'_>) -> Result<()> {
    let session_ids: Vec<String> = {
        let mut stmt = tx.prepare(
            "SELECT DISTINCT session_id FROM transcript_chunks ORDER BY session_id ASC",
        )?;
        let rows = stmt.query_map([], super::map_string_col0)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for sid in session_ids {
        recompute_session_counts_for_id(tx, &sid)?;
    }
    Ok(())
}

/// Reconcile `transcript_sessions.workstream_id` and hydrated `transcript_turns.workstream_id`
/// against `workstream_id_aliases` from raw per-chunk bindings after alias convergence, snapshot
/// restore, or snapshot merge (`R13-P1-09`, `P0-01`).
pub(crate) fn reconcile_transcript_workstream_aliases(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE transcript_sessions
         SET workstream_id = (
             SELECT MIN(COALESCE(a.canonical_id, c.raw_workstream_id))
             FROM transcript_chunks c
             LEFT JOIN workstream_id_aliases a ON a.alias_id = c.raw_workstream_id
             WHERE c.session_id = transcript_sessions.session_id
               AND c.raw_workstream_id IS NOT NULL
               AND c.raw_workstream_id != ''
         )
         WHERE purged = 0
           AND EXISTS (
               SELECT 1 FROM transcript_chunks c
               WHERE c.session_id = transcript_sessions.session_id
                 AND c.raw_workstream_id IS NOT NULL
                 AND c.raw_workstream_id != ''
           )",
        [],
    )?;
    tx.execute(
        "UPDATE transcript_sessions
         SET workstream_id = (
             SELECT canonical_id FROM workstream_id_aliases WHERE alias_id = transcript_sessions.workstream_id
         )
         WHERE purged = 0
           AND workstream_id IN (SELECT alias_id FROM workstream_id_aliases)",
        [],
    )?;
    tx.execute(
        "UPDATE transcript_turns
         SET workstream_id = (
             SELECT s.workstream_id FROM transcript_sessions s
             WHERE s.session_id = transcript_turns.session_id
         )
         WHERE EXISTS (
             SELECT 1 FROM transcript_sessions s
             WHERE s.session_id = transcript_turns.session_id AND s.purged = 0
               AND s.workstream_id IS NOT transcript_turns.workstream_id
         )",
        [],
    )?;
    Ok(())
}

fn apply_transcript_session_purged(
    tx: &Transaction<'_>,
    env: &OpEnvelope,
    store_dir: Option<&Path>,
    dirty: &mut DirtyFts,
) -> Result<()> {
    let OpPayload::TranscriptSessionPurged { session_id, .. } = &env.payload else {
        unreachable!()
    };
    if let Some(root) = store_dir {
        let blob_rels: Vec<String> = {
            let mut stmt =
                tx.prepare("SELECT blob_rel_path FROM transcript_chunks WHERE session_id = ?1")?;
            let rows = stmt.query_map([session_id], |r| r.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        for rel in blob_rels {
            if let Some(safe_path) = safe_transcript_blob_path(root, &rel) {
                if kernel_core::atomic_fs::is_real_path_under_dir(root, &safe_path) {
                    dirty.purge_plan.files.push(safe_path);
                }
            }
        }
        // Only remove the sanitized directory if it is now empty (never remove_dir_all,
        // because distinct raw session IDs can map to the same sanitized dir name).
        let dir = root
            .join("blobs")
            .join("transcripts")
            .join(crate::store::sanitize_session_dir_name(session_id));
        if kernel_core::atomic_fs::is_real_path_under_dir(root, &dir) {
            dirty.purge_plan.dirs.push(dir);
        }
    }
    // Canonical purged row (`B07-6`): scrubs all path/host/scope/timestamp metadata so
    // `Chunk -> Purge`, `Purge -> Chunk`, and snapshot merge produce 100% identical digests.
    tx.execute(
        "INSERT INTO transcript_sessions(
            session_id, scope_id, raw_scope_id, host, cwd, repo_root, workstream_id,
            turn_count, user_turn_count, signal_count, dreamed_up_to_turn, first_ts, last_ts, purged
         ) VALUES (?1, 'personal', 'personal', '', '', '', NULL, 0, 0, 0, -1, '', '', 1)
         ON CONFLICT(session_id) DO UPDATE SET
            scope_id = 'personal', raw_scope_id = 'personal',
            host = '', cwd = '', repo_root = '', workstream_id = NULL,
            turn_count = 0, user_turn_count = 0, signal_count = 0,
            dreamed_up_to_turn = -1, first_ts = '', last_ts = '', purged = 1",
        params![session_id],
    )?;
    tx.execute("DELETE FROM transcript_turns_fts WHERE session_id = ?1", [session_id])?;
    tx.execute("DELETE FROM transcript_turns WHERE session_id = ?1", [session_id])?;
    tx.execute("DELETE FROM transcript_chunks WHERE session_id = ?1", [session_id])?;
    Ok(())
}

pub(super) fn apply_transcript_op(
    tx: &Transaction<'_>,
    env: &OpEnvelope,
    store_dir: Option<&Path>,
    dirty: &mut DirtyFts,
) -> Result<()> {
    match &env.payload {
        OpPayload::TranscriptChunkRecorded { .. } => {
            apply_transcript_chunk_recorded(tx, env, store_dir, dirty)
        }
        OpPayload::TranscriptSessionPurged { .. } => {
            apply_transcript_session_purged(tx, env, store_dir, dirty)
        }
        OpPayload::TranscriptRemoteObjectRecorded {
            session_id, chunk_id, destination_id, remote_key, blake3_hash, encrypted,
            state, key_fingerprint, timestamp,
        } => {
            let explicit_state = state.as_deref().ok_or_else(|| {
                anyhow!("TranscriptRemoteObjectRecorded requires explicit state")
            })?;
            upsert_transcript_remote_object_in_tx(
                tx,
                &TranscriptRemoteObjectUpsert {
                    destination_id,
                    remote_key,
                    session_id,
                    chunk_id,
                    blake3_hash,
                    encrypted: i64::from(*encrypted),
                    state: explicit_state,
                    key_fingerprint: key_fingerprint.as_deref().unwrap_or(""),
                    updated_at: timestamp,
                },
            )?;
            dirty.purge_plan.transcript_remote_objects_changed = true;
            Ok(())
        }
        OpPayload::TranscriptRemoteObjectDeleted {
            destination_id, remote_key, state, timestamp,
        } => {
            let explicit_state = state.as_deref().ok_or_else(|| {
                anyhow!("TranscriptRemoteObjectDeleted requires explicit state")
            })?;
            upsert_transcript_remote_object_in_tx(
                tx,
                &TranscriptRemoteObjectUpsert {
                    destination_id,
                    remote_key,
                    session_id: "",
                    chunk_id: "",
                    blake3_hash: "",
                    encrypted: 0,
                    state: explicit_state,
                    key_fingerprint: "",
                    updated_at: timestamp,
                },
            )?;
            dirty.purge_plan.transcript_remote_objects_changed = true;
            Ok(())
        }
        _ => unreachable!(),
    }
}

fn coherent_turn_order_key<'a>(
    redacted: i64,
    timestamp: &'a str,
    content: &'a str,
    signal_tags_json: &'a str,
    tool_calls_json: &'a str,
    host: &'a str,
    phase: &'a str,
) -> (bool, &'a str, &'a str, &'a str, &'a str, &'a str, &'a str) {
    let ts_key = if timestamp.is_empty() { "\u{10ffff}" } else { timestamp };
    (redacted == 0, ts_key, content, signal_tags_json, tool_calls_json, host, phase)
}

/// Whole-record deterministic merge for colliding hydrated `transcript_turns` (`P0-01B`,
/// `R2-NEW-P1-03`): picks ONE coherent winner ordered by `(redacted DESC, timestamp ASC, content ASC,
/// ...)` so redacted turns monotonically dominate and correlated fields never mix across sources.
fn upsert_hydrated_turn_coherent(
    tx: &Transaction<'_>,
    turn: &TranscriptTurn,
    canon_ws_id: Option<&str>,
    tc_json: &str,
    sig_json: &str,
) -> Result<()> {
    let existing: Option<(Option<String>, String, String, String, String, String, String, i64)> = tx
        .query_row(
            "SELECT workstream_id, host, phase, timestamp, content, tool_calls_json, signal_tags_json, redacted
             FROM transcript_turns WHERE turn_id = ?1",
            [&turn.turn_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)),
        )
        .optional()?;
    let inc_redacted = i64::from(turn.redacted);
    if let Some((cur_ws, cur_host, cur_phase, cur_ts, cur_content, cur_tc, cur_sig, cur_redacted)) = existing {
        let cur_key = coherent_turn_order_key(
            cur_redacted, &cur_ts, &cur_content, &cur_sig, &cur_tc, &cur_host, &cur_phase,
        );
        let inc_key = coherent_turn_order_key(
            inc_redacted, &turn.timestamp, &turn.content, sig_json, tc_json, &turn.host, &turn.phase,
        );
        let eff_ws: Option<String> = canon_ws_id.map(str::to_string).or_else(|| match (cur_ws.as_deref(), canon_ws_id) {
            (Some(a), Some(b)) => Some(a.min(b).to_string()),
            (Some(a), None) => Some(a.to_string()),
            (None, Some(b)) => Some(b.to_string()),
            (None, None) => None,
        });
        if inc_key < cur_key {
            tx.execute(
                "UPDATE transcript_turns
                 SET workstream_id = ?2, host = ?3, phase = ?4, timestamp = ?5, content = ?6,
                     tool_calls_json = ?7, signal_tags_json = ?8, redacted = ?9, char_len = ?10
                 WHERE turn_id = ?1",
                params![
                    turn.turn_id, eff_ws, turn.host, turn.phase, turn.timestamp,
                    turn.content, tc_json, sig_json, inc_redacted, turn.char_len,
                ],
            )?;
        } else if eff_ws != cur_ws {
            tx.execute(
                "UPDATE transcript_turns SET workstream_id = ?2 WHERE turn_id = ?1",
                params![turn.turn_id, eff_ws],
            )?;
        }
        return Ok(());
    }
    tx.execute(
        "INSERT INTO transcript_turns(turn_id, session_id, workstream_id, host,
            turn_index, source_seq, role, phase, timestamp, content, tool_calls_json,
            signal_tags_json, redacted, char_len)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        params![
            turn.turn_id, turn.session_id, canon_ws_id, turn.host, turn.turn_index,
            turn.source_seq, turn.role, turn.phase, turn.timestamp, turn.content, tc_json,
            sig_json, inc_redacted, turn.char_len,
        ],
    )?;
    Ok(())
}

/// Verify BLAKE3 hash of a zstd-compressed transcript chunk, decompress its JSONL turns,
/// and upsert them into `transcript_turns`. Returns the list of turn IDs needing FTS reindexing.
pub(crate) fn index_transcript_chunk_bytes(
    tx: &Transaction<'_>,
    compressed: &[u8],
    expected_blake3: &str,
) -> Result<Vec<String>> {
    let actual_hash = blake3::hash(compressed).to_hex().to_string();
    if actual_hash != expected_blake3 {
        return Err(anyhow!(
            "corrupt transcript chunk: expected {}, got {}",
            expected_blake3,
            actual_hash
        ));
    }
    let raw = kernel_core::limits::zstd_decode_bounded(
        compressed,
        kernel_core::limits::MAX_DECOMPRESSED_TRANSCRIPT_CHUNK_BYTES,
        "transcript chunk",
    )
    .context("decompress transcript chunk")?;
    let text = String::from_utf8(raw)?;
    let mut turn_ids = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let turn: TranscriptTurn = serde_json::from_str(line)?;
        let session_ws: Option<String> = tx
            .query_row(
                "SELECT workstream_id FROM transcript_sessions WHERE session_id = ?1 AND purged = 0",
                [&turn.session_id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        let canon_ws_id = match session_ws {
            Some(ws) => Some(ws),
            None => resolve_opt_workstream_id(tx, turn.workstream_id.as_deref())?,
        };
        let tc_json = serde_json::to_string(&turn.tool_calls)?;
        let sig_json = serde_json::to_string(&turn.signal_tags)?;
        upsert_hydrated_turn_coherent(tx, &turn, canon_ws_id.as_deref(), &tc_json, &sig_json)?;
        turn_ids.push(turn.turn_id);
    }
    Ok(turn_ids)
}

fn collect_real_transcript_dir_blobs(
    dir_path: &Path,
    live_blob_paths: &std::collections::HashSet<std::path::PathBuf>,
    plan: &mut super::PurgeFilePlan,
) {
    if !kernel_core::atomic_fs::is_real_dir(dir_path) {
        return;
    }
    for (name, p) in kernel_core::atomic_fs::read_real_dir_entries(dir_path) {
        if kernel_core::atomic_fs::is_real_file(&p)
            && !live_blob_paths.contains(&p)
            && name.ends_with(".jsonl.zst")
        {
            plan.files.push(p);
        }
    }
    plan.dirs.push(dir_path.to_path_buf());
}

/// Collect local `.jsonl.zst` blob files belonging to sessions marked `purged = 1` in `new_conn`
/// so snapshot restores / merges purge pre-existing local blobs ONLY after shadow DB swap succeeds.
/// Validates real non-symlink directories and protects live chunk paths against filesystem aliases.
pub(crate) fn collect_purged_session_blobs_for_swap(
    prev_conn: Option<&rusqlite::Connection>,
    new_conn: &rusqlite::Connection,
    data_store_dir: &Path,
    plan: &mut super::PurgeFilePlan,
) -> Result<()> {
    let purged_ids: Vec<String> = {
        let mut stmt =
            new_conn.prepare("SELECT session_id FROM transcript_sessions WHERE purged != 0")?;
        let rows = stmt.query_map([], super::map_string_col0)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    if purged_ids.is_empty() {
        return Ok(());
    }
    let live_dirs: std::collections::HashSet<String> = {
        let mut stmt =
            new_conn.prepare("SELECT session_id FROM transcript_sessions WHERE purged = 0")?;
        let rows = stmt.query_map([], super::map_string_col0)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .map(|sid| crate::store::sanitize_session_dir_name(&sid))
            .collect()
    };
    let live_blob_paths: std::collections::HashSet<std::path::PathBuf> = {
        let mut stmt = new_conn.prepare(
            "SELECT tc.blob_rel_path
             FROM transcript_chunks tc
             JOIN transcript_sessions ts ON ts.session_id = tc.session_id
             WHERE ts.purged = 0",
        )?;
        let rows = stmt.query_map([], super::map_string_col0)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .filter_map(|rel| safe_transcript_blob_path(data_store_dir, &rel))
            .collect()
    };
    let blobs_dir = data_store_dir.join("blobs");
    let transcripts_root = blobs_dir.join("transcripts");
    let safe_root = kernel_core::atomic_fs::is_real_dir(&blobs_dir)
        && kernel_core::atomic_fs::is_real_dir(&transcripts_root);
    for sid in &purged_ids {
        if safe_root {
            if let Some(prev) = prev_conn {
                let mut stmt = prev
                    .prepare("SELECT blob_rel_path FROM transcript_chunks WHERE session_id = ?1")?;
                let rels: Vec<String> = stmt
                    .query_map([sid], super::map_string_col0)?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                for rel in rels {
                    if let Some(safe_path) = safe_transcript_blob_path(data_store_dir, &rel) {
                        if !live_blob_paths.contains(&safe_path)
                            && kernel_core::atomic_fs::is_real_path_under_dir(
                                data_store_dir,
                                &safe_path,
                            )
                        {
                            plan.files.push(safe_path);
                        }
                    }
                }
            }
            let safe_dir = crate::store::sanitize_session_dir_name(sid);
            let dir_path = transcripts_root.join(&safe_dir);
            if !live_dirs.contains(&safe_dir) {
                collect_real_transcript_dir_blobs(&dir_path, &live_blob_paths, plan);
            } else if kernel_core::atomic_fs::is_real_dir(&dir_path) {
                plan.dirs.push(dir_path);
            }
        }
    }
    Ok(())
}
