use super::config::{resolve_read_data_plane_with_cfg, ResolvedDataPlane};
use super::crypto::{blob_failure_reason, read_verified_local_blob, DataPlaneRunSnapshot};
use super::DataPlaneSyncReport;
use anyhow::Result;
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
use kernel_sync::crypto::{decrypt_segment, encrypt_segment, key_fingerprint};
use std::collections::{HashMap, HashSet};

fn replica_short_tag(replica_id: &str) -> String {
    blake3::hash(replica_id.as_bytes()).to_hex()[..8].to_string()
}

/// Strict structured ownership check for keys minted by [`mint_unique_transcript_remote_key`]:
/// `.../transcripts/<safe_sid>/<chunk_id>-<16hex>-r<8hex>-<26ulid>.jsonl.zst[.enc]` (`S5_03`).
/// Rejects substring collisions inside prefixes, session IDs, or chunk IDs.
pub(super) fn remote_key_owned_by_replica(
    remote_key: &str,
    chunk_id: &str,
    replica_id: &str,
) -> bool {
    let Some(filename) = remote_key.rsplit('/').next() else {
        return false;
    };
    let stem = filename
        .strip_suffix(".jsonl.zst.enc")
        .or_else(|| filename.strip_suffix(".jsonl.zst"));
    let Some(stem) = stem else {
        return false;
    };
    let Some(rest) = stem
        .strip_prefix(chunk_id)
        .and_then(|s| s.strip_prefix('-'))
    else {
        return false;
    };
    let Some((prefix_and_rep, ulid_part)) = rest.rsplit_once('-') else {
        return false;
    };
    let Some((hash_part, rep_part)) = prefix_and_rep.rsplit_once('-') else {
        return false;
    };
    if hash_part.len() != 16 || !hash_part.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    if ulid_part.len() != 26 || !ulid_part.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return false;
    }
    let Some(rep_hex) = rep_part.strip_prefix('r') else {
        return false;
    };
    rep_hex.len() == 8
        && rep_hex.bytes().all(|b| b.is_ascii_hexdigit())
        && rep_hex.eq_ignore_ascii_case(&replica_short_tag(replica_id))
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

/// Single semantic authority filtering already-fetched candidate receipts down to verified
/// `state == 'uploaded'` copies matching `(chunk.blake3_hash, encrypted, key_fingerprint)`.
fn filter_verified_remote_transcript_objects(
    candidates: &[TranscriptRemoteObjectRecord],
    chunk: &TranscriptChunkSyncRecord,
    tx_key: Option<&[u8; 32]>,
) -> Vec<TranscriptRemoteObjectRecord> {
    let encrypted = tx_key.is_some();
    let expected_fp = tx_key.map(key_fingerprint);
    candidates
        .iter()
        .filter(|r| {
            r.state == TX_OBJ_STATE_UPLOADED
                && r.blake3_hash == chunk.blake3_hash
                && r.encrypted == encrypted
                && match expected_fp.as_deref() {
                    Some(fp) => r.key_fingerprint == fp,
                    None => r.key_fingerprint.is_empty(),
                }
        })
        .cloned()
        .collect()
}

/// Single semantic authority for listing all verified remote transcript object receipts:
/// ONLY selects rows in `state == 'uploaded'` matching `(dest_ids, chunk_id,
/// blake3_hash, encrypted, key_fingerprint)`.
pub(super) fn list_verified_remote_transcript_objects(
    store: &Store,
    dest_ids: &[String],
    chunk: &TranscriptChunkSyncRecord,
    tx_key: Option<&[u8; 32]>,
) -> Result<Vec<TranscriptRemoteObjectRecord>> {
    let candidates = list_remote_objects_for_chunk_across_dests(store, dest_ids, &chunk.chunk_id)?;
    Ok(filter_verified_remote_transcript_objects(
        &candidates,
        chunk,
        tx_key,
    ))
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
    let Ok(snap) = DataPlaneRunSnapshot::capture(store, None) else {
        return 0;
    };
    let Some(dp) = resolve_read_data_plane_with_cfg(&snap.cfg, &snap.creds) else {
        return 0;
    };
    let Ok(tx_key) = snap.resolve_transcript_sync_key() else {
        return 0;
    };
    let dest_ids = dp.accepted_destination_ids();
    let mut hydrated_turns = 0usize;
    for chunk in pending {
        let Ok(receipts) = list_verified_remote_transcript_objects(
            store,
            &dest_ids,
            &chunk,
            tx_key.as_ref(),
        ) else {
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

fn collect_superseded_retire_ops_from_candidates(
    candidates: &[TranscriptRemoteObjectRecord],
    my_replica_id: &str,
    chunk_id: &str,
    new_remote_key: &str,
    encrypted: bool,
    rekey: bool,
) -> Vec<kernel_store::MonotonicOp> {
    let mut superseded: Vec<(&TranscriptRemoteObjectRecord, RemoteObjectState)> = candidates
        .iter()
        .filter_map(|r| {
            if r.remote_key == new_remote_key {
                return None;
            }
            let cur_state = RemoteObjectState::parse(&r.state).ok()?;
            let target_state = cur_state.superseded_retirement_target()?;
            // S5_03, R13-P0-02, P1-06:
            // - NEVER retire a foreign replica's `intent` on ANY path (ordinary sync or `--rekey`),
            //   because a foreign replica may still have a live in-flight PUT or be about to commit
            //   `uploaded`. Only this replica's own crashed `intent` (verified via strict structured
            //   key ownership) is provably terminated under the single-process Data Plane gate.
            // - For `uploaded` copies: encrypted sync retires superseded plaintext copies and
            //   `rekey` retires superseded uploaded copies; plaintext sync never downgrades/retires
            //   encrypted copies (monotonic encryption).
            let should_retire = match cur_state {
                RemoteObjectState::Intent => {
                    remote_key_owned_by_replica(&r.remote_key, chunk_id, my_replica_id)
                        && (encrypted || !r.encrypted)
                }
                RemoteObjectState::Uploaded => {
                    if encrypted {
                        !r.encrypted || rekey
                    } else {
                        !r.encrypted && rekey
                    }
                }
                _ => false,
            };
            should_retire.then_some((r, target_state))
        })
        .collect();
    if superseded.is_empty() {
        return Vec::new();
    }
    // Prioritize retiring old plaintext copies before old encrypted copies.
    superseded.sort_by_key(|(r, _)| (r.encrypted, r.remote_key.as_str()));
    let now = now_utc_rfc3339();
    superseded
        .into_iter()
        .map(|(r, target_state)| kernel_store::MonotonicOp::TranscriptRemoteObjectRecorded {
            session_id: r.session_id.clone(),
            chunk_id: r.chunk_id.clone(),
            destination_id: r.destination_id.clone(),
            remote_key: r.remote_key.clone(),
            blake3_hash: r.blake3_hash.clone(),
            encrypted: r.encrypted,
            state: Some(target_state.as_str().to_string()),
            key_fingerprint: (!r.key_fingerprint.is_empty()).then(|| r.key_fingerprint.clone()),
            timestamp: now.clone(),
        })
        .collect()
}

fn collect_superseded_retire_ops(
    store: &Store,
    dest_ids: &[String],
    chunk_id: &str,
    new_remote_key: &str,
    encrypted: bool,
    rekey: bool,
) -> Result<Vec<kernel_store::MonotonicOp>> {
    let my_replica_id = store.replica().replica_id;
    let candidates = list_remote_objects_for_chunk_across_dests(store, dest_ids, chunk_id)?;
    Ok(collect_superseded_retire_ops_from_candidates(
        &candidates,
        &my_replica_id,
        chunk_id,
        new_remote_key,
        encrypted,
        rekey,
    ))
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
/// transient backend errors) and retiring any orphaned plaintext or missing dead receipts.
async fn try_skip_verified_and_heal_retire(
    store: &Store,
    dp: &ResolvedDataPlane,
    dest_ids: &[String],
    chunk: &TranscriptChunkSyncRecord,
    tx_key: Option<&[u8; 32]>,
    verify_live: bool,
) -> Result<VerifySkipOutcome> {
    let encrypted = tx_key.is_some();
    let verified_list =
        list_verified_remote_transcript_objects(store, dest_ids, chunk, tx_key)?;
    if verified_list.is_empty() {
        return Ok(VerifySkipOutcome::NeedUpload {
            missing_receipts: Vec::new(),
        });
    }
    let primary = &verified_list[0];
    let retire_ops = collect_superseded_retire_ops(
        store, dest_ids, &chunk.chunk_id, &primary.remote_key, encrypted, false,
    )?;
    if !verify_live && retire_ops.is_empty() {
        return Ok(VerifySkipOutcome::Skipped);
    }
    let mut missing = Vec::new();
    for cand in verified_list {
        if dp.stat_optional(&cand.remote_key).await?.is_some() {
            let mut ops = collect_superseded_retire_ops(
                store, dest_ids, &chunk.chunk_id, &cand.remote_key, encrypted, false,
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
            store,
            dp,
            &dest_ids,
            &chunk,
            tx_key.as_ref(),
            verify_live,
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
        store, &dest_ids, &chunk.chunk_id, &remote_key, encrypted, rekey,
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
    verified_keys: &mut HashSet<String>,
    report: &mut DataPlaneSyncReport,
) -> Result<()> {
    let dest_id = dp.destination_id();
    let dest_ids = dp.accepted_destination_ids();
    let receipts =
        list_verified_remote_transcript_objects(store, &dest_ids, &chunk, tx_key.as_ref())?;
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
                verified_keys.insert(receipt.remote_key);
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

const MAX_PREFETCH_REFRESHES: usize = 4;

fn can_fast_skip_prefetched_chunk(
    prefetched: &HashMap<String, Vec<TranscriptRemoteObjectRecord>>,
    my_replica_id: &str,
    chunk: &TranscriptChunkSyncRecord,
    tx_key: Option<&[u8; 32]>,
) -> bool {
    let Some(candidates) = prefetched.get(&chunk.chunk_id) else {
        return false;
    };
    let verified = filter_verified_remote_transcript_objects(candidates, chunk, tx_key);
    let Some(primary) = verified.first() else {
        return false;
    };
    collect_superseded_retire_ops_from_candidates(
        candidates,
        my_replica_id,
        &chunk.chunk_id,
        &primary.remote_key,
        tx_key.is_some(),
        false,
    )
    .is_empty()
}

pub(super) struct PrefetchedRemoteObjects {
    generation: Option<u64>,
    by_chunk: HashMap<String, Vec<TranscriptRemoteObjectRecord>>,
    refreshes: usize,
}

impl PrefetchedRemoteObjects {
    fn empty() -> Self {
        Self {
            generation: None,
            by_chunk: HashMap::new(),
            refreshes: 0,
        }
    }

    pub(super) fn load(store: &Store, dest_ids: &[String]) -> Result<Self> {
        let (generation, by_chunk) = store.list_remote_objects_for_destinations_with_gen(dest_ids)?;
        Ok(Self {
            generation,
            by_chunk,
            refreshes: 0,
        })
    }

    pub(super) fn try_fast_skip(
        &mut self,
        store: &Store,
        dest_ids: &[String],
        my_replica_id: &str,
        chunk: &TranscriptChunkSyncRecord,
        tx_key: Option<&[u8; 32]>,
    ) -> Result<bool> {
        if store.is_projection_dirty() {
            return Ok(false);
        }
        let mut cur_gen = store.transcript_remote_objects_gen();
        if cur_gen % 2 == 0
            && self.generation != Some(cur_gen)
            && self.by_chunk.contains_key(&chunk.chunk_id)
            && self.refreshes < MAX_PREFETCH_REFRESHES
        {
            let (next_gen, next_map) =
                store.list_remote_objects_for_destinations_with_gen(dest_ids)?;
            self.generation = next_gen;
            self.by_chunk = next_map;
            self.refreshes += 1;
            cur_gen = store.transcript_remote_objects_gen();
        }
        if cur_gen % 2 != 0 || self.generation != Some(cur_gen) {
            return Ok(false);
        }
        let skip = can_fast_skip_prefetched_chunk(&self.by_chunk, my_replica_id, chunk, tx_key);
        Ok(skip
            && !store.is_projection_dirty()
            && store.transcript_remote_objects_gen() == cur_gen)
    }
}

pub(super) async fn sync_transcripts(
    store: &Store,
    snap: &DataPlaneRunSnapshot,
    dp: &ResolvedDataPlane,
    rekey: bool,
    verify_remote_budget: Option<usize>,
    verified_keys: &mut HashSet<String>,
    report: &mut DataPlaneSyncReport,
) -> Result<()> {
    let tx_key = snap.resolve_transcript_sync_key()?;
    let dest_ids = dp.accepted_destination_ids();
    let chunks = store.list_transcript_chunks_for_sync()?;
    let local_total = chunks.iter().filter(|c| c.indexed_local).count();
    let mut prefetched = if local_total == 0 || rekey {
        PrefetchedRemoteObjects::empty()
    } else {
        PrefetchedRemoteObjects::load(store, &dest_ids)?
    };
    let my_replica_id = store.replica().replica_id;
    tokio::task::yield_now().await;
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
    for (loop_idx, chunk) in chunks.into_iter().enumerate() {
        if loop_idx > 0 && loop_idx % 64 == 0 {
            tokio::task::yield_now().await;
        }
        if chunk.indexed_local {
            let verify_live = super::should_verify_slot(
                local_idx,
                local_total.max(1),
                start_slot,
                verify_remote_budget,
            );
            local_idx += 1;
            if !rekey
                && !verify_live
                && prefetched.try_fast_skip(
                    store,
                    &dest_ids,
                    &my_replica_id,
                    &chunk,
                    tx_key.as_ref(),
                )?
            {
                continue;
            }
            push_transcript_chunk(store, dp, &tx_key, rekey, verify_live, chunk, report).await?;
        } else {
            hydrate_transcript_chunk(store, dp, &tx_key, chunk, verified_keys, report).await?;
        }
    }
    Ok(())
}
