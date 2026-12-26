use super::config::{resolve_data_plane, ResolveOutcome, ResolvedDataPlane};
use super::crypto::{blob_failure_reason, read_verified_local_blob, resolve_transcript_sync_key};
use super::DataPlaneSyncReport;
use anyhow::Result;
use kernel_core::config::{Config, TranscriptEncryptionMode};
use kernel_core::models::{now_utc_rfc3339, TranscriptChunkSyncRecord};
use kernel_core::ops::ActorRef;
use kernel_store::apply::{
    RemoteObjectState, TX_OBJ_STATE_DELETE_CONFIRMED, TX_OBJ_STATE_INTENT, TX_OBJ_STATE_RETIRING,
    TX_OBJ_STATE_UPLOADED,
};
use kernel_store::store::{
    sanitize_session_dir_name, HydrateChunkOutcome, TranscriptRemoteObjectRecord,
};
use kernel_store::Store;
use kernel_sync::crypto::{decrypt_segment, encrypt_segment, key_fingerprint, load_key};

fn replica_short_tag(replica_id: &str) -> String {
    blake3::hash(replica_id.as_bytes()).to_hex()[..8].to_string()
}

/// Mint a globally unique, non-reusable remote transcript object key (`B07-1`, `P02`):
/// `transcripts/<safe_sid>/<chunk_id>-<blake3_16>-r<rep8>-<ulid>.jsonl.zst[.enc]`.
pub(super) fn mint_unique_transcript_remote_key(
    prefix: &str,
    session_id: &str,
    chunk_id: &str,
    blake3_hash: &str,
    replica_id: &str,
    encrypted: bool,
) -> String {
    let safe_sid = sanitize_session_dir_name(session_id);
    let short_hash: String = blake3_hash.chars().take(16).collect();
    let rep_tag = replica_short_tag(replica_id);
    let uid = ulid::Ulid::new().to_string().to_ascii_lowercase();
    let ext = if encrypted {
        ".jsonl.zst.enc"
    } else {
        ".jsonl.zst"
    };
    format!(
        "{}transcripts/{}/{}-{}-r{}-{}{}",
        prefix, safe_sid, chunk_id, short_hash, rep_tag, uid, ext
    )
}

/// Collect all non-confirmed remote transcript object receipts across a set of equivalent
/// destination IDs (canonical + legacy pre-normalization `fs` spellings), deduplicated and
/// sorted newest-first (`updated_at DESC, remote_key DESC`).
fn list_remote_objects_for_chunk_across_dests(
    store: &Store,
    dest_ids: &[String],
    chunk_id: &str,
) -> Result<Vec<TranscriptRemoteObjectRecord>> {
    let mut rows = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for dest_id in dest_ids {
        for r in store.list_remote_objects_for_chunk(dest_id, chunk_id)? {
            if seen.insert((r.destination_id.clone(), r.remote_key.clone())) {
                rows.push(r);
            }
        }
    }
    rows.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| b.remote_key.cmp(&a.remote_key))
    });
    Ok(rows)
}

/// Single semantic authority for listing all verified remote transcript object receipts:
/// ONLY selects rows in `state == 'uploaded'` matching `(dest_ids, chunk_id,
/// blake3_hash, encrypted, key_fingerprint)`.
pub(super) fn list_verified_remote_transcript_objects(
    store: &Store,
    dest_ids: &[String],
    chunk: &TranscriptChunkSyncRecord,
    encrypted: bool,
    key_fp: &str,
) -> Result<Vec<TranscriptRemoteObjectRecord>> {
    let candidates = list_remote_objects_for_chunk_across_dests(store, dest_ids, &chunk.chunk_id)?;
    Ok(candidates
        .into_iter()
        .filter(|r| {
            r.state == TX_OBJ_STATE_UPLOADED
                && r.blake3_hash == chunk.blake3_hash
                && r.encrypted == encrypted
                && r.key_fingerprint == key_fp
        })
        .collect())
}

/// On-demand Layer 0 transcript session hydration when a user opens a cold/cross-replica session
/// in Daily View or runs `chaosfold dream read-transcript` before the periodic Data Plane loop runs.
pub async fn hydrate_transcript_session_on_demand(store: &Store, session_id: &str) -> usize {
    let chunks = store.list_transcript_chunks_for_sync().unwrap_or_default();
    let pending: Vec<_> = chunks
        .into_iter()
        .filter(|c| !c.indexed_local && c.session_id == session_id)
        .collect();
    if pending.is_empty() {
        return 0;
    }
    let (cfg, creds) = store.live_config_and_credentials();
    let ResolveOutcome::Ready(dp) = resolve_data_plane(&cfg, &creds) else {
        return 0;
    };
    let tx_key: Option<[u8; 32]> = match cfg.data_plane.transcript_encryption {
        TranscriptEncryptionMode::Unset => return 0,
        TranscriptEncryptionMode::None => None,
        TranscriptEncryptionMode::XChaCha20Poly1305 => match load_key(store.home(), &cfg.sync) {
            Ok(k) => Some(k),
            Err(_) => return 0,
        },
    };
    let encrypted = tx_key.is_some();
    let key_fp = tx_key.as_ref().map(key_fingerprint).unwrap_or_default();
    let dest_ids = dp.accepted_destination_ids();
    let mut hydrated_turns = 0usize;
    for chunk in pending {
        let Ok(receipts) =
            list_verified_remote_transcript_objects(store, &dest_ids, &chunk, encrypted, &key_fp)
        else {
            continue;
        };
        for receipt in receipts {
            let remote_key = receipt.remote_key;
            let Ok(Some(wire_bytes)) = dp.read_optional(&remote_key).await else {
                continue;
            };
            let plain_zst = match tx_key {
                Some(ref key) => match decrypt_segment(key, &remote_key, &wire_bytes) {
                    Ok(p) => p,
                    Err(_) => continue,
                },
                None => wire_bytes,
            };
            match store.hydrate_local_transcript_chunk(
                &chunk.chunk_id,
                &chunk.blob_rel_path,
                &chunk.blake3_hash,
                &plain_zst,
            ) {
                Ok(HydrateChunkOutcome::Hydrated(turns)) => {
                    hydrated_turns += turns;
                    break;
                }
                Ok(HydrateChunkOutcome::SkippedPurged | HydrateChunkOutcome::SkippedMissing) => {
                    break;
                }
                Err(_) => {}
            }
        }
    }
    hydrated_turns
}

fn collect_superseded_retire_ops(
    store: &Store,
    dest_ids: &[String],
    chunk_id: &str,
    new_remote_key: &str,
    encrypted: bool,
    key_fp: &str,
    rekey: bool,
) -> Result<Vec<kernel_store::MonotonicOp>> {
    let my_rep_marker = format!("-r{}-", replica_short_tag(&store.replica().replica_id));
    let mut superseded: Vec<(TranscriptRemoteObjectRecord, RemoteObjectState)> =
        list_remote_objects_for_chunk_across_dests(store, dest_ids, chunk_id)?
        .into_iter()
        .filter_map(|r| {
            if r.remote_key == new_remote_key {
                return None;
            }
            let cur_state = RemoteObjectState::parse(&r.state).ok()?;
            let target_state = cur_state.superseded_retirement_target()?;
            // R13-P0-02 & P1-06:
            // - Ordinary encrypted sync retires superseded plaintext copies (both `uploaded` AND
            //   crashed `intent` keys so an interrupted plaintext PUT never escapes encryption
            //   upgrade), plus any prior local crashed `intent` minted by this replica (provably
            //   terminated under `data_plane_mutex`), while NEVER touching another replica's
            //   different-key encrypted copy.
            // - Explicit `rekey` retires all superseded `uploaded` and `intent` objects.
            let should_retire = if encrypted {
                !r.encrypted
                    || (rekey && r.key_fingerprint != key_fp)
                    || rekey
                    || (cur_state == RemoteObjectState::Intent
                        && r.remote_key.contains(&my_rep_marker))
            } else {
                // Monotonic encryption: uploading a plaintext copy NEVER retires an encrypted copy.
                !r.encrypted
                    && (rekey
                        || (cur_state == RemoteObjectState::Intent
                            && r.remote_key.contains(&my_rep_marker)))
            };
            should_retire.then_some((r, target_state))
        })
        .collect();
    if superseded.is_empty() {
        return Ok(Vec::new());
    }
    // Prioritize retiring old plaintext copies before old encrypted copies.
    superseded.sort_by_key(|(r, _)| (r.encrypted, r.remote_key.clone()));
    let now = now_utc_rfc3339();
    Ok(superseded
        .into_iter()
        .map(|(r, target_state)| kernel_store::MonotonicOp::TranscriptRemoteObjectRecorded {
            session_id: r.session_id,
            chunk_id: r.chunk_id,
            destination_id: r.destination_id,
            remote_key: r.remote_key,
            blake3_hash: r.blake3_hash,
            encrypted: r.encrypted,
            state: Some(target_state.as_str().to_string()),
            key_fingerprint: (!r.key_fingerprint.is_empty()).then_some(r.key_fingerprint),
            timestamp: now.clone(),
        })
        .collect())
}

async fn write_transcript_blob_conditional(
    dp: &ResolvedDataPlane,
    remote_key: &str,
    wire: Vec<u8>,
) -> Result<()> {
    dp.write_if_not_exists_or_put(remote_key, wire).await
}

fn build_transcript_remote_state_op(
    chunk: &TranscriptChunkSyncRecord,
    dest_id: &str,
    remote_key: &str,
    encrypted: bool,
    state: &str,
    key_fp: &str,
) -> kernel_store::MonotonicOp {
    kernel_store::MonotonicOp::TranscriptRemoteObjectRecorded {
        session_id: chunk.session_id.clone(),
        chunk_id: chunk.chunk_id.clone(),
        destination_id: dest_id.to_string(),
        remote_key: remote_key.to_string(),
        blake3_hash: chunk.blake3_hash.clone(),
        encrypted,
        state: Some(state.to_string()),
        key_fingerprint: (!key_fp.is_empty()).then(|| key_fp.to_string()),
        timestamp: now_utc_rfc3339(),
    }
}

fn commit_transcript_remote_state(
    store: &Store,
    chunk: &TranscriptChunkSyncRecord,
    dest_id: &str,
    remote_key: &str,
    encrypted: bool,
    state: &str,
    key_fp: &str,
) -> Result<()> {
    store.append_monotonic_ops(
        ActorRef::default(),
        None,
        vec![build_transcript_remote_state_op(
            chunk, dest_id, remote_key, encrypted, state, key_fp,
        )],
    )?;
    Ok(())
}

async fn abort_purged_mid_upload(
    store: &Store,
    dp: &ResolvedDataPlane,
    dest_id: String,
    remote_key: String,
) {
    if dp.delete(&remote_key).await.is_ok() {
        let _ = store.append_monotonic_ops(
            ActorRef::default(),
            None,
            vec![kernel_store::MonotonicOp::TranscriptRemoteObjectDeleted {
                destination_id: dest_id,
                remote_key,
                state: Some(TX_OBJ_STATE_DELETE_CONFIRMED.to_string()),
                timestamp: now_utc_rfc3339(),
            }],
        );
    }
}

fn read_local_transcript_chunk_or_note(
    store: &Store,
    chunk: &TranscriptChunkSyncRecord,
    report: &mut DataPlaneSyncReport,
) -> Option<Vec<u8>> {
    let blob_path = kernel_store::apply::safe_transcript_blob_path(
        store.data_store_dir(),
        &chunk.blob_rel_path,
    )
    .unwrap_or_default();
    let plain_zst = read_verified_local_blob(&blob_path, &chunk.blake3_hash);
    if plain_zst.is_none() {
        report.skipped_missing_blobs += 1;
        report.notes.push(format!(
            "local transcript chunk {} {}; skipped push",
            chunk.chunk_id,
            blob_failure_reason(&blob_path)
        ));
    }
    plain_zst
}

fn build_retire_op_for_record(
    r: TranscriptRemoteObjectRecord,
    now: &str,
) -> kernel_store::MonotonicOp {
    kernel_store::MonotonicOp::TranscriptRemoteObjectRecorded {
        session_id: r.session_id,
        chunk_id: r.chunk_id,
        destination_id: r.destination_id,
        remote_key: r.remote_key,
        blake3_hash: r.blake3_hash,
        encrypted: r.encrypted,
        state: Some(TX_OBJ_STATE_RETIRING.to_string()),
        key_fingerprint: (!r.key_fingerprint.is_empty()).then_some(r.key_fingerprint),
        timestamp: now.to_string(),
    }
}

enum VerifySkipOutcome {
    Skipped,
    NeedUpload { missing_receipts: Vec<TranscriptRemoteObjectRecord> },
}

/// Fast-path skip when a verified remote object already matches the target encryption & key,
/// while live-verifying object existence via `stat_optional` (distinguishing `NotFound` from
/// transient backend errors) and retiring any orphaned plaintext or missing dead receipts (`P1-05`).
async fn try_skip_verified_and_heal_retire(
    store: &Store,
    dp: &ResolvedDataPlane,
    dest_ids: &[String],
    chunk: &TranscriptChunkSyncRecord,
    encrypted: bool,
    key_fp: &str,
    verify_live: bool,
) -> Result<VerifySkipOutcome> {
    let verified_list =
        list_verified_remote_transcript_objects(store, dest_ids, chunk, encrypted, key_fp)?;
    if verified_list.is_empty() {
        return Ok(VerifySkipOutcome::NeedUpload {
            missing_receipts: Vec::new(),
        });
    }
    let primary = &verified_list[0];
    let retire_ops = collect_superseded_retire_ops(
        store, dest_ids, &chunk.chunk_id, &primary.remote_key, encrypted, key_fp, false,
    )?;
    if !verify_live && retire_ops.is_empty() {
        return Ok(VerifySkipOutcome::Skipped);
    }
    let mut missing = Vec::new();
    for cand in verified_list {
        if dp.stat_optional(&cand.remote_key).await?.is_some() {
            let mut ops = collect_superseded_retire_ops(
                store, dest_ids, &chunk.chunk_id, &cand.remote_key, encrypted, key_fp, false,
            )?;
            let now = now_utc_rfc3339();
            for dead in missing {
                ops.push(build_retire_op_for_record(dead, &now));
            }
            if !ops.is_empty() {
                store.append_monotonic_ops(ActorRef::default(), None, ops)?;
            }
            return Ok(VerifySkipOutcome::Skipped);
        }
        missing.push(cand);
    }
    Ok(VerifySkipOutcome::NeedUpload {
        missing_receipts: missing,
    })
}

async fn push_transcript_chunk(
    store: &Store,
    dp: &ResolvedDataPlane,
    tx_key: &Option<[u8; 32]>,
    rekey: bool,
    verify_live: bool,
    chunk: TranscriptChunkSyncRecord,
    report: &mut DataPlaneSyncReport,
) -> Result<()> {
    let dest_id = dp.destination_id();
    let dest_ids = dp.accepted_destination_ids();
    let encrypted = tx_key.is_some();
    let key_fp = tx_key.as_ref().map(key_fingerprint).unwrap_or_default();
    let missing_receipts = if !rekey {
        match try_skip_verified_and_heal_retire(
            store, dp, &dest_ids, &chunk, encrypted, &key_fp, verify_live,
        )
        .await?
        {
            VerifySkipOutcome::Skipped => return Ok(()),
            VerifySkipOutcome::NeedUpload { missing_receipts } => missing_receipts,
        }
    } else {
        Vec::new()
    };
    let Some(plain_zst) = read_local_transcript_chunk_or_note(store, &chunk, report) else {
        return Ok(());
    };
    if store
        .get_transcript_session(&chunk.session_id)?
        .is_none_or(|s| s.purged)
    {
        return Ok(());
    }
    let remote_key = mint_unique_transcript_remote_key(
        &dp.key_prefix,
        &chunk.session_id,
        &chunk.chunk_id,
        &chunk.blake3_hash,
        &store.replica().replica_id,
        encrypted,
    );
    let wire = match tx_key {
        Some(key) => encrypt_segment(key, &remote_key, &plain_zst)?,
        None => plain_zst,
    };
    let sz = wire.len() as i64;
    commit_transcript_remote_state(store, &chunk, &dest_id, &remote_key, encrypted, TX_OBJ_STATE_INTENT, &key_fp)?;
    write_transcript_blob_conditional(dp, &remote_key, wire).await?;
    if store
        .get_transcript_session(&chunk.session_id)?
        .is_none_or(|s| s.purged)
    {
        abort_purged_mid_upload(store, dp, dest_id, remote_key).await;
        return Ok(());
    }
    // Atomically commit `uploaded(E)` together with `retiring(...)` for all superseded and
    // confirmed-missing copies in ONE batch so a crash can never orphan an un-retired object.
    let mut final_ops = vec![build_transcript_remote_state_op(
        &chunk, &dest_id, &remote_key, encrypted, TX_OBJ_STATE_UPLOADED, &key_fp,
    )];
    final_ops.extend(collect_superseded_retire_ops(
        store, &dest_ids, &chunk.chunk_id, &remote_key, encrypted, &key_fp, rekey,
    )?);
    let now = now_utc_rfc3339();
    for dead in missing_receipts {
        final_ops.push(build_retire_op_for_record(dead, &now));
    }
    store.append_monotonic_ops(ActorRef::default(), None, final_ops)?;
    report.transcripts_pushed += 1;
    report.bytes_uploaded += sz;
    Ok(())
}

enum ReceiptHydrateAttempt {
    Hydrated(usize),
    SkippedPurgedOrMissing,
    Missing,
    IoErr(anyhow::Error),
    Corrupt(anyhow::Error),
}

async fn try_hydrate_from_receipt(
    store: &Store,
    dp: &ResolvedDataPlane,
    tx_key: &Option<[u8; 32]>,
    chunk: &TranscriptChunkSyncRecord,
    remote_key: &str,
    report: &mut DataPlaneSyncReport,
) -> ReceiptHydrateAttempt {
    let wire_bytes = match dp.read_optional(remote_key).await {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return ReceiptHydrateAttempt::Missing,
        Err(err) => return ReceiptHydrateAttempt::IoErr(err),
    };
    report.bytes_downloaded += wire_bytes.len() as i64;
    let plain_zst = match tx_key {
        Some(ref key) => match decrypt_segment(key, remote_key, &wire_bytes) {
            Ok(plain) => plain,
            Err(err) => {
                report.notes.push(format!(
                    "remote transcript chunk {} receipt {} failed decryption; trying fallback",
                    chunk.chunk_id, remote_key
                ));
                return ReceiptHydrateAttempt::Corrupt(err);
            }
        },
        None => wire_bytes,
    };
    match store.hydrate_local_transcript_chunk(
        &chunk.chunk_id,
        &chunk.blob_rel_path,
        &chunk.blake3_hash,
        &plain_zst,
    ) {
        Ok(HydrateChunkOutcome::Hydrated(turns)) => ReceiptHydrateAttempt::Hydrated(turns),
        Ok(HydrateChunkOutcome::SkippedPurged | HydrateChunkOutcome::SkippedMissing) => {
            ReceiptHydrateAttempt::SkippedPurgedOrMissing
        }
        Err(err) => {
            report.notes.push(format!(
                "remote transcript chunk {} receipt {} failed integrity verification; trying fallback",
                chunk.chunk_id, remote_key
            ));
            ReceiptHydrateAttempt::Corrupt(err)
        }
    }
}

async fn hydrate_transcript_chunk(
    store: &Store,
    dp: &ResolvedDataPlane,
    tx_key: &Option<[u8; 32]>,
    chunk: TranscriptChunkSyncRecord,
    report: &mut DataPlaneSyncReport,
) -> Result<()> {
    let encrypted = tx_key.is_some();
    let key_fp = tx_key.as_ref().map(key_fingerprint).unwrap_or_default();
    let dest_id = dp.destination_id();
    let dest_ids = dp.accepted_destination_ids();
    let receipts =
        list_verified_remote_transcript_objects(store, &dest_ids, &chunk, encrypted, &key_fp)?;
    if receipts.is_empty() {
        report.skipped_missing_blobs += 1;
        report.notes.push(format!(
            "remote transcript chunk {} has no verified uploaded receipt for destination {}",
            chunk.chunk_id, dest_id
        ));
        return Ok(());
    }
    let mut last_missing_key = String::new();
    let mut last_io_err: Option<anyhow::Error> = None;
    let mut last_corrupt_err: Option<anyhow::Error> = None;
    for receipt in receipts {
        match try_hydrate_from_receipt(store, dp, tx_key, &chunk, &receipt.remote_key, report).await {
            ReceiptHydrateAttempt::Hydrated(turns) => {
                report.transcripts_hydrated += 1;
                report.turns_hydrated += turns;
                return Ok(());
            }
            ReceiptHydrateAttempt::SkippedPurgedOrMissing => return Ok(()),
            ReceiptHydrateAttempt::Missing => last_missing_key = receipt.remote_key,
            ReceiptHydrateAttempt::IoErr(err) => last_io_err = Some(err),
            ReceiptHydrateAttempt::Corrupt(err) => last_corrupt_err = Some(err),
        }
    }
    if let Some(err) = last_io_err {
        return Err(err);
    }
    if let Some(err) = last_corrupt_err {
        return Err(err);
    }
    report.skipped_missing_blobs += 1;
    report.notes.push(format!(
        "remote transcript chunk {} not yet uploaded at {}",
        chunk.chunk_id, last_missing_key
    ));
    Ok(())
}

pub(super) async fn sync_transcripts(
    store: &Store,
    cfg: &Config,
    dp: &ResolvedDataPlane,
    rekey: bool,
    verify_remote_budget: Option<usize>,
    report: &mut DataPlaneSyncReport,
) -> Result<()> {
    let tx_key = resolve_transcript_sync_key(store, cfg)?;
    let chunks = store.list_transcript_chunks_for_sync()?;
    let local_total = chunks.iter().filter(|c| c.indexed_local).count();
    let space_key = store.data_store_dir().to_string_lossy();
    let dest_id = dp.destination_id();
    let start_slot = super::advance_verify_rotation_cursor(
        &space_key,
        &dest_id,
        "transcripts",
        local_total,
        verify_remote_budget,
    );
    let mut local_idx = 0usize;
    for chunk in chunks {
        if chunk.indexed_local {
            let verify_live = super::should_verify_slot(
                local_idx,
                local_total.max(1),
                start_slot,
                verify_remote_budget,
            );
            local_idx += 1;
            push_transcript_chunk(store, dp, &tx_key, rekey, verify_live, chunk, report).await?;
        } else {
            hydrate_transcript_chunk(store, dp, &tx_key, chunk, report).await?;
        }
    }
    Ok(())
}
