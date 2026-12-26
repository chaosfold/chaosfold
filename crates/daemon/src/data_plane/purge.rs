use super::config::{resolve_data_plane, ResolveOutcome, ResolvedDataPlane};
use super::{DataPlaneSyncReport, TranscriptPurgeReport};
use anyhow::Result;
use kernel_core::models::now_utc_rfc3339;
use kernel_core::ops::ActorRef;
use kernel_store::apply::{
    TX_OBJ_STATE_DELETE_CONFIRMED, TX_OBJ_STATE_DELETE_RECHECK, TX_OBJ_STATE_INTENT,
    TX_OBJ_STATE_RETIRING, TX_OBJ_STATE_UPLOADED,
};
use kernel_store::store::AtomicTranscriptPurgePlan;
use kernel_store::Store;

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

/// Verify that at least one DIFFERENT `uploaded` remote copy for `(dest_id, chunk_id)` actually
/// exists on the remote object store before deleting a `retiring` object of a live (non-purged)
/// session (`R13-P0-02`), preventing concurrent multi-replica key rotation from deleting all copies.
async fn has_live_surviving_remote_copy(
    store: &Store,
    dp: &ResolvedDataPlane,
    dest_ids: &[String],
    chunk_id: &str,
    retiring_key: &str,
) -> Result<bool> {
    for dest_id in dest_ids {
        let siblings = store.list_remote_objects_for_chunk(dest_id, chunk_id)?;
        for other in siblings {
            if other.remote_key != retiring_key
                && other.state == TX_OBJ_STATE_UPLOADED
                && dp.exists(&other.remote_key).await
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

async fn should_defer_retiring_delete(
    store: &Store,
    dp: &ResolvedDataPlane,
    dest_ids: &[String],
    rec: &kernel_store::store::TranscriptRemoteObjectRecord,
    report: &mut DataPlaneSyncReport,
) -> Result<bool> {
    if rec.state != TX_OBJ_STATE_RETIRING {
        return Ok(false);
    }
    let session_purged = store
        .get_transcript_session(&rec.session_id)?
        .is_none_or(|s| s.purged);
    if session_purged
        || has_live_surviving_remote_copy(
            store,
            dp,
            dest_ids,
            &rec.chunk_id,
            &rec.remote_key,
        )
        .await?
    {
        return Ok(false);
    }
    report.incomplete = true;
    report.notes.push(format!(
        "deferred deleting retiring transcript copy '{}' for chunk {}: no live surviving remote copy verified",
        rec.remote_key, rec.chunk_id
    ));
    Ok(true)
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

/// Decoupled Purge & Rekey-Retirement Sweeper (`B07-2`, `B07-7`, `P02`, `P06`, `R13-P0-02`):
/// Runs whenever Data Plane is `Ready`, even if `sync_transcripts = false`, sweeping:
/// - `retiring` copies superseded after a two-phase rekey upload succeeded (fenced on live
///   survivor `stat()` when session is not purged),
/// - remote copies of purged sessions, and
/// - `delete_recheck_pending` unconfirmed `intent` keys (catching late-arriving PUTs after DELETE).
pub(super) async fn sweep_pending_transcript_cleanup(
    store: &Store,
    dp: &ResolvedDataPlane,
    report: &mut DataPlaneSyncReport,
) -> Result<()> {
    let pending = store.list_pending_remote_transcript_cleanup()?;
    if pending.is_empty() {
        return Ok(());
    }
    let dest_ids = dp.accepted_destination_ids();
    let mut deleted_ops: Vec<kernel_store::MonotonicOp> = Vec::new();

    for rec in pending {
        if !dest_ids.iter().any(|id| id == &rec.destination_id) {
            continue;
        }
        if should_defer_retiring_delete(store, dp, &dest_ids, &rec, report).await? {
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
