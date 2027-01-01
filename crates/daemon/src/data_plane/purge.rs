use super::config::{resolve_data_plane, ResolveOutcome, ResolvedDataPlane};
use super::crypto::DataPlaneRunSnapshot;
use super::{DataPlaneSyncReport, TranscriptPurgeReport};
use anyhow::Result;
use kernel_core::config::{Config, CredentialsFile};
use kernel_core::models::now_utc_rfc3339;
use kernel_core::ops::ActorRef;
use kernel_store::apply::{
    TX_OBJ_STATE_DELETE_CONFIRMED, TX_OBJ_STATE_DELETE_RECHECK, TX_OBJ_STATE_INTENT,
    TX_OBJ_STATE_RETIRING, TX_OBJ_STATE_UPLOADED,
};
use kernel_store::store::AtomicTranscriptPurgePlan;
use kernel_store::{OpLogManager, Store};
use kernel_sync::crypto::{decrypt_segment, key_fingerprint};
use kernel_sync::{PublicationReceipt, SyncEngine};
use std::collections::{HashMap, HashSet};

/// Single semantic authority determining whether remote Control Plane sync is configured and
/// enabled for a space (`SEAM_03`).
pub fn cp_sync_is_enabled(cfg: &Config) -> bool {
    cfg.sync.enabled && cp_sync_backend_configured(cfg)
}

/// Whether a remote Control Plane backend (`git` or `opendal`) is configured for a space, even
/// while `sync.enabled` is temporarily `false` (e.g., during `sync init --key-file` staging or a
/// manual sync pause). Live-session transcript retirement MUST stay fenced on a verified
/// `PublicationReceipt` whenever a remote Control Plane backend is configured.
fn cp_sync_backend_configured(cfg: &Config) -> bool {
    let backend = cfg.sync.backend.trim();
    !backend.is_empty() && !backend.eq_ignore_ascii_case("none")
}

/// Prove that ALL local Control Plane state (WAL, sealed segments, AND any active local snapshot)
/// is certified published on the EXACT active remote Control Plane destination.
///
/// Read order is strictly monotonic with compaction (`seal_wal` writes segments before truncating
/// WAL; `compact_local` activates a new snapshot before pruning covered segments), so any op
/// committed prior to this check is guaranteed to appear in `wal_op_count`, `local_segments`, or
/// `latest_local_snapshot`.
fn receipt_proves_local_cp_published(
    store: &Store,
    cfg: &Config,
    creds: &CredentialsFile,
    receipt: &PublicationReceipt,
) -> Result<bool> {
    let (expected_url, expected_branch) = cfg.sync_display_target();
    let expected_digest = SyncEngine::sync_target_digest(cfg, creds);
    if receipt.remote_url != expected_url
        || receipt.branch != expected_branch
        || receipt.target_digest.is_empty()
        || receipt.target_digest != expected_digest
    {
        return Ok(false);
    }
    if store.wal_op_count() != 0 {
        return Ok(false);
    }
    let local_segments: Vec<(String, String)> =
        OpLogManager::list_sealed_segments(store.store_dir())?
            .into_iter()
            .map(|s| (s.replica_id, s.filename))
            .collect();
    let local_snap = store.latest_local_snapshot()?;
    if !receipt.covers_all_segments(&local_segments) {
        return Ok(false);
    }
    if let Some(ref ls) = local_snap {
        if !receipt.covers_local_snapshot(ls) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Execute a remote delete for a tracked transcript object (`P1-03`, `R12-P1-13`).
/// For unconfirmed `intent` / `delete_recheck_pending` records — regardless of replica ID, since
/// a prior crashed process or foreign replica may still have an in-flight PUT — only confirm
/// `delete_confirmed` when `stat()` actually observes the object present before `delete()` succeeds;
/// if `stat()` returns `NotFound`, retain `delete_recheck_pending` for the background sweeper.
async fn delete_tracked_remote_object(
    dp: &ResolvedDataPlane,
    current_state: &str,
    remote_key: &str,
) -> Option<&'static str> {
    if matches!(current_state, TX_OBJ_STATE_INTENT | TX_OBJ_STATE_DELETE_RECHECK) {
        return match dp.stat_optional(remote_key).await {
            Ok(Some(_)) => dp
                .delete(remote_key)
                .await
                .ok()
                .map(|()| TX_OBJ_STATE_DELETE_CONFIRMED),
            Ok(None) => {
                let _ = dp.delete(remote_key).await;
                Some(TX_OBJ_STATE_DELETE_RECHECK)
            }
            Err(_) => None,
        };
    }
    dp.delete(remote_key)
        .await
        .ok()
        .map(|()| TX_OBJ_STATE_DELETE_CONFIRMED)
}

pub(super) async fn execute_remote_transcript_purge(
    store: &Store,
    session_id: &str,
    actor: ActorRef,
    plan: AtomicTranscriptPurgePlan,
) -> Result<TranscriptPurgeReport> {
    // Re-read durable non-confirmed remote targets AFTER draining `DataPlaneRuntime.gate` so any
    // in-flight same-process upload that committed an `intent` before draining is swept too.
    let targets = store.list_transcript_remote_objects(session_id)?;
    let mut removed_remote_blobs = 0usize;
    let mut retained_other_destinations = 0usize;
    let mut unresolved_remote_blobs = 0usize;
    let mut pending_remote_rechecks = 0usize;
    let mut deleted_ops: Vec<kernel_store::MonotonicOp> = Vec::new();

    if !targets.is_empty() {
        let (cfg, creds) = store.live_config_and_credentials();
        if let ResolveOutcome::Ready(dp) = resolve_data_plane(&cfg, &creds) {
            for rec in targets {
                if !dp.matches_destination_id(&rec.destination_id) {
                    retained_other_destinations += 1;
                    continue;
                }
                if let Some(next_state) =
                    delete_tracked_remote_object(&dp, &rec.state, &rec.remote_key).await
                {
                    if next_state == TX_OBJ_STATE_DELETE_CONFIRMED {
                        removed_remote_blobs += 1;
                    } else if next_state == TX_OBJ_STATE_DELETE_RECHECK {
                        pending_remote_rechecks += 1;
                    }
                    deleted_ops.push(kernel_store::MonotonicOp::TranscriptRemoteObjectDeleted {
                        destination_id: rec.destination_id,
                        remote_key: rec.remote_key,
                        state: Some(next_state.to_string()),
                        timestamp: now_utc_rfc3339(),
                    });
                } else {
                    unresolved_remote_blobs += 1;
                }
            }
        } else {
            unresolved_remote_blobs = targets.len();
        }
    }

    if !deleted_ops.is_empty() {
        store.append_monotonic_ops(actor, None, deleted_ops)?;
    }

    Ok(TranscriptPurgeReport {
        ok: true,
        session_id: session_id.to_string(),
        removed_blobs: plan.removed_local_blobs,
        removed_remote_blobs,
        retained_other_destinations,
        unresolved_remote_blobs,
        pending_remote_rechecks,
    })
}

pub async fn purge_transcript_session_with_remote(
    store: &Store,
    session_id: &str,
    actor: ActorRef,
) -> Result<TranscriptPurgeReport> {
    let plan = store.purge_transcript_session_atomic(session_id, actor.clone())?;
    execute_remote_transcript_purge(store, session_id, actor, plan).await
}

/// Verify that a candidate surviving `uploaded` remote copy is actually readable and passes
/// decryption + BLAKE3 integrity verification. Reuses keys verified via
/// remote readback during this run (`verified_keys`) while failing closed (deferring only this
/// record instead of aborting unrelated purged-session cleanups) on per-object I/O errors.
async fn verify_surviving_copy_readable(
    dp: &ResolvedDataPlane,
    expected_tx_key: Option<[u8; 32]>,
    expected_chunk_hash: Option<&str>,
    other: &kernel_store::store::TranscriptRemoteObjectRecord,
    verified_keys: &mut HashSet<String>,
) -> bool {
    let Some(expected_hash) = expected_chunk_hash.filter(|h| !h.is_empty()) else {
        return false;
    };
    if other.blake3_hash != expected_hash {
        return false;
    }
    let decrypt_key = match (other.encrypted, expected_tx_key) {
        (true, Some(key)) => {
            if other.key_fingerprint != key_fingerprint(&key) {
                return false;
            }
            Some(key)
        }
        (false, None) => {
            if !other.key_fingerprint.is_empty() {
                return false;
            }
            None
        }
        _ => return false,
    };
    if verified_keys.contains(&other.remote_key) {
        return matches!(dp.stat_optional(&other.remote_key).await, Ok(Some(_)));
    }
    let wire = match dp.read_optional(&other.remote_key).await {
        Ok(Some(bytes)) => bytes,
        Ok(None) | Err(_) => return false,
    };
    let plain = match decrypt_key {
        Some(key) => match decrypt_segment(&key, &other.remote_key, &wire) {
            Ok(p) => p,
            Err(_) => return false,
        },
        None => wire,
    };
    if blake3::hash(&plain).to_hex().as_str() != expected_hash {
        return false;
    }
    verified_keys.insert(other.remote_key.clone());
    true
}

/// Verify that at least one DIFFERENT `uploaded` remote copy for `(dest_id, chunk_id)` actually
/// exists and is readable/intact on remote storage before deleting a `retiring` or
/// `delete_recheck_pending` object of a live (non-purged) session. Per-object remote I/O errors
/// fail closed for this record without aborting unrelated purged-session cleanups later in the
/// sweep.
async fn has_live_surviving_remote_copy(
    store: &Store,
    dp: &ResolvedDataPlane,
    sync_key: Option<[u8; 32]>,
    dest_ids: &[String],
    rec: &kernel_store::store::TranscriptRemoteObjectRecord,
    chunk_hash: Option<&str>,
    verified_keys: &mut HashSet<String>,
) -> Result<bool> {
    for dest_id in dest_ids {
        let siblings = store.list_remote_objects_for_chunk(dest_id, &rec.chunk_id)?;
        for other in siblings {
            if other.remote_key != rec.remote_key
                && other.state == TX_OBJ_STATE_UPLOADED
                && verify_surviving_copy_readable(
                    dp,
                    sync_key,
                    chunk_hash,
                    &other,
                    verified_keys,
                )
                .await
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

struct LiveDeleteFence<'a> {
    cp_receipt_supplied: bool,
    cp_published_verified: bool,
    defer_cp_note: bool,
    chunk_hash: Option<&'a str>,
}

async fn should_defer_live_session_delete(
    store: &Store,
    snap: &DataPlaneRunSnapshot,
    dp: &ResolvedDataPlane,
    dest_ids: &[String],
    rec: &kernel_store::store::TranscriptRemoteObjectRecord,
    fence: LiveDeleteFence<'_>,
    verified_keys: &mut HashSet<String>,
    report: &mut DataPlaneSyncReport,
) -> Result<bool> {
    if !matches!(
        rec.state.as_str(),
        TX_OBJ_STATE_RETIRING | TX_OBJ_STATE_DELETE_RECHECK
    ) {
        return Ok(false);
    }
    match store.get_transcript_session(&rec.session_id)? {
        Some(s) if s.purged => return Ok(false),
        Some(_live) => {}
        None => {
            report.incomplete = true;
            report.notes.push(format!(
                "deferred deleting {} transcript copy '{}' for chunk {}: transcript session '{}' is unresolved locally",
                rec.state, rec.remote_key, rec.chunk_id, rec.session_id
            ));
            return Ok(true);
        }
    }
    let expected_tx_key = match snap.resolve_transcript_sync_key() {
        Ok(k) => k,
        Err(err) => {
            report.incomplete = true;
            report.notes.push(format!(
                "deferred deleting {} transcript copy '{}' for chunk {}: {}",
                rec.state, rec.remote_key, rec.chunk_id, err
            ));
            return Ok(true);
        }
    };
    // S5_03: Both `retiring` and `delete_recheck_pending` rows of a live session MUST
    // verify a live, readable, integrity-checked surviving remote copy matching configured
    // transcript hydration mode before remote deletion.
    if !has_live_surviving_remote_copy(
        store,
        dp,
        expected_tx_key,
        dest_ids,
        rec,
        fence.chunk_hash,
        verified_keys,
    )
    .await?
    {
        report.incomplete = true;
        report.notes.push(format!(
            "deferred deleting {} transcript copy '{}' for chunk {}: no intact readable surviving remote copy verified",
            rec.state, rec.remote_key, rec.chunk_id
        ));
        return Ok(true);
    }
    // SEAM_03: Whenever a remote Control Plane backend is configured (including while temporarily
    // staged disabled during `sync init --key-file`), deleting a superseded copy of a live session
    // MUST wait until a verified `PublicationReceipt` proves all local OpLog segments and snapshots
    // (including the replacement `uploaded` receipt) are published on the active remote Control Plane.
    if cp_sync_backend_configured(&snap.cfg) && !fence.cp_published_verified {
        if !fence.defer_cp_note {
            if fence.cp_receipt_supplied {
                report.incomplete = true;
            }
            report.notes.push(format!(
                "deferred deleting {} transcript copy '{}' for chunk {}: waiting for Control Plane sync to publish replacement receipt (run `chaosfold sync now`)",
                rec.state, rec.remote_key, rec.chunk_id
            ));
        }
        return Ok(true);
    }
    Ok(false)
}

async fn sweep_delete_recheck_entry(
    dp: &ResolvedDataPlane,
    rec: kernel_store::store::TranscriptRemoteObjectRecord,
    deleted_ops: &mut Vec<kernel_store::MonotonicOp>,
    report: &mut DataPlaneSyncReport,
) {
    match dp.stat_optional(&rec.remote_key).await {
        Ok(Some(_)) => {
            if dp.delete(&rec.remote_key).await.is_ok() {
                deleted_ops.push(kernel_store::MonotonicOp::TranscriptRemoteObjectDeleted {
                    destination_id: rec.destination_id,
                    remote_key: rec.remote_key,
                    state: Some(TX_OBJ_STATE_DELETE_CONFIRMED.to_string()),
                    timestamp: now_utc_rfc3339(),
                });
            } else {
                report.incomplete = true;
            }
        }
        Ok(None) => {}
        Err(_) => {
            report.incomplete = true;
        }
    }
}

/// Decoupled Purge & Rekey-Retirement Sweeper (`B07-2`, `B07-7`, `P02`, `P06`, `R13-P0-02`,
/// `S5_03`, `SEAM_03`, `S5_09`):
/// Runs whenever Data Plane is `Ready`, even if `sync_transcripts = false` or an upload error
/// occurred, sweeping:
/// - `retiring` and `delete_recheck_pending` copies of live sessions ONLY when fenced by BOTH
///   live survivor `stat()` AND (when a remote Control Plane backend is configured, including
///   while temporarily paused or staged) a verified `PublicationReceipt`,
/// - remote copies of purged sessions immediately without waiting for Control Plane sync, and
/// - `delete_recheck_pending` unconfirmed `intent` keys (catching late-arriving PUTs after DELETE).
pub(super) async fn sweep_pending_transcript_cleanup(
    store: &Store,
    snap: &DataPlaneRunSnapshot,
    dp: &ResolvedDataPlane,
    cp_receipt: Option<&PublicationReceipt>,
    defer_cp_note: bool,
    verified_remote_keys: &HashSet<String>,
    report: &mut DataPlaneSyncReport,
) -> Result<()> {
    let pending = store.list_pending_remote_transcript_cleanup()?;
    if pending.is_empty() {
        return Ok(());
    }
    let cp_published_verified = match cp_receipt {
        Some(receipt) if cp_sync_backend_configured(&snap.cfg) => {
            receipt_proves_local_cp_published(store, &snap.cfg, &snap.creds, receipt)?
        }
        _ => false,
    };
    let dest_ids = dp.accepted_destination_ids();
    // Preload chunk BLAKE3 hashes once per sweep (`O(N)` instead of `O(N^2)`).
    let chunk_hashes: HashMap<String, String> = store
        .list_transcript_chunks_for_sync()?
        .into_iter()
        .map(|c| (c.chunk_id, c.blake3_hash))
        .collect();
    let mut verified_keys = verified_remote_keys.clone();
    let mut deleted_ops: Vec<kernel_store::MonotonicOp> = Vec::new();

    for rec in pending {
        if !dest_ids.iter().any(|id| id == &rec.destination_id) {
            continue;
        }
        if should_defer_live_session_delete(
            store,
            snap,
            dp,
            &dest_ids,
            &rec,
            LiveDeleteFence {
                cp_receipt_supplied: cp_receipt.is_some(),
                cp_published_verified,
                defer_cp_note,
                chunk_hash: chunk_hashes.get(&rec.chunk_id).map(String::as_str),
            },
            &mut verified_keys,
            report,
        )
        .await?
        {
            continue;
        }
        if rec.state == TX_OBJ_STATE_DELETE_RECHECK {
            sweep_delete_recheck_entry(dp, rec, &mut deleted_ops, report).await;
            continue;
        }
        if let Some(next_state) =
            delete_tracked_remote_object(dp, &rec.state, &rec.remote_key).await
        {
            deleted_ops.push(kernel_store::MonotonicOp::TranscriptRemoteObjectDeleted {
                destination_id: rec.destination_id,
                remote_key: rec.remote_key,
                state: Some(next_state.to_string()),
                timestamp: now_utc_rfc3339(),
            });
        } else {
            report.incomplete = true;
        }
    }

    if !deleted_ops.is_empty() {
        store.append_monotonic_ops(ActorRef::default(), None, deleted_ops)?;
    }
    Ok(())
}
