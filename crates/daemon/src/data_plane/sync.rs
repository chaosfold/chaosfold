use super::config::{resolve_data_plane, ResolveOutcome, ResolvedDataPlane};
use super::crypto::DataPlaneRunSnapshot;
use super::patch::{build_fresh_artifact_patch_op, PatchOpOutcome, PendingArtifactPatch};
use super::rekey::preflight_rekey_completeness;
use super::sync_artifacts::{sync_parquet_datasets, sync_structured_artifacts};
use super::sync_todo_images::sync_todo_images;
use super::sync_transcripts::sync_transcripts;
use super::{DataPlaneSyncReport, DataPlaneSyncRequest, PendingUploadRecord};
use anyhow::{anyhow, Result};
use kernel_core::config::Config;
use kernel_core::models::now_utc_rfc3339;
use kernel_core::ops::ActorRef;
use kernel_store::dataset::DatasetView;
use kernel_store::{RevisionCheck, RevisionTarget, Store};
use kernel_sync::PublicationReceipt;
use std::collections::HashSet;
use tokio::sync::Mutex as AsyncMutex;

#[derive(Clone, Copy)]
pub(super) struct DataPlaneSyncCtx<'a> {
    pub(super) store: &'a Store,
    pub(super) cfg: &'a Config,
    pub(super) dp: &'a ResolvedDataPlane,
    pub(super) opt_key: &'a Option<[u8; 32]>,
    pub(super) rekey: bool,
}

#[derive(Default)]
pub(super) struct SyncWorkState {
    pub(super) pending_uploads: Vec<PendingUploadRecord>,
    pub(super) pending_artifact_patches: Vec<PendingArtifactPatch>,
    pub(super) verified_remote_transcript_keys: HashSet<String>,
}

pub(super) struct SyncTargets {
    pub(super) rekey: bool,
    pub(super) do_transcripts: bool,
    pub(super) do_tables: bool,
    pub(super) do_todo_images: bool,
    pub(super) verify_remote_budget: Option<usize>,
}

impl SyncTargets {
    fn from_request(req: &DataPlaneSyncRequest, cfg: &Config) -> Self {
        Self {
            rekey: req.rekey,
            do_transcripts: req
                .sync_transcripts
                .unwrap_or(cfg.data_plane.sync_transcripts),
            do_tables: req.sync_tables.unwrap_or(cfg.data_plane.sync_tables),
            do_todo_images: req.sync_todo_images.unwrap_or_else(|| {
                cfg.data_plane.sync_todo_images
                    && !(req.sync_transcripts == Some(true) && req.sync_tables == Some(false))
                    && !(req.sync_tables == Some(true) && req.sync_transcripts == Some(false))
            }),
            verify_remote_budget: req.verify_remote_budget,
        }
    }
}

pub async fn sync_data_plane(
    store: &Store,
    req: DataPlaneSyncRequest,
) -> Result<DataPlaneSyncReport> {
    sync_data_plane_with_options(store, req, None, None, false).await
}

fn commit_asset_patch_with_cas<F>(
    store: &Store,
    uri: &str,
    mut build_op: F,
) -> Result<usize>
where
    F: FnMut() -> Result<PatchOpOutcome>,
{
    kernel_app::common::commit_with_implicit_cas(None, |_| {
        let out = build_op()?;
        let Some((scope_id, expected_revision, op)) = out.op else {
            return Ok(out.skipped);
        };
        let chk = RevisionCheck {
            target: RevisionTarget::Asset(uri.to_string()),
            expected_revision,
        };
        let outcome = store.commit_ops_checked_with_outcome(
            ActorRef::default(),
            Some(&scope_id),
            vec![op],
            &chk,
        )?;
        let extra_skipped = usize::from(!outcome.assets.iter().any(|a| a.changed));
        Ok(out.skipped + extra_skipped)
    })
}

pub(super) fn commit_staged_ops_locked(
    store: &Store,
    dp: &ResolvedDataPlane,
    pending_artifact_patches: &[PendingArtifactPatch],
) -> Result<usize> {
    let mut skipped_total = 0usize;
    for patch in pending_artifact_patches {
        skipped_total += commit_asset_patch_with_cas(store, &patch.uri, || {
            build_fresh_artifact_patch_op(store, dp, patch)
        })?;
    }
    Ok(skipped_total)
}

fn verify_post_rekey_table_coverage(
    store: &Store,
    rekeyed_keys: &HashSet<String>,
    report: &mut DataPlaneSyncReport,
) -> Result<()> {
    let all_assets = store.list_all_non_deleted_assets()?;
    for ast in &all_assets {
        let is_managed_structured = kernel_core::models::is_structured_data_uri(&ast.uri)
            && matches!(ast.kind.as_str(), "structured_dataset" | "structured_json");
        let is_managed_cryst = ast.storage_mode == "managed" && ast.kind == "parquet_dataset";
        if !is_managed_structured && !is_managed_cryst {
            continue;
        }
        let view = DatasetView::from_asset(ast);
        for pub_item in view.all_publications() {
            let obj_key = pub_item.object_key().unwrap_or("");
            if !rekeyed_keys.contains(obj_key) {
                report.incomplete = true;
                report.notes.push(format!(
                    "rekey post-commit verification found unrotated publication '{}@{}'; re-run --rekey",
                    ast.uri,
                    pub_item.publication_id()
                ));
            }
        }
    }
    Ok(())
}

fn record_post_commit_markers(
    store: &Store,
    pending_uploads: Vec<PendingUploadRecord>,
) -> Result<()> {
    for rec in pending_uploads {
        store.record_data_plane_upload(
            &rec.local_key,
            &rec.remote_key,
            &rec.kind,
            &rec.blake3_hash,
            rec.byte_size,
            rec.encrypted,
        )?;
    }
    Ok(())
}

pub(super) async fn sync_data_plane_work(
    store: &Store,
    snap: &DataPlaneRunSnapshot,
    dp: &ResolvedDataPlane,
    targets: &SyncTargets,
    work: &mut SyncWorkState,
    report: &mut DataPlaneSyncReport,
) -> Result<()> {
    if targets.do_transcripts {
        sync_transcripts(
            store,
            snap,
            dp,
            targets.rekey,
            targets.verify_remote_budget,
            &mut work.verified_remote_transcript_keys,
            report,
        )
        .await?;
    }
    if targets.do_tables {
        let opt_key = snap.resolve_table_sync_key()?;
        let all_assets = if targets.rekey {
            store.list_all_non_deleted_assets()?
        } else {
            store.list_all_active_assets()?
        };
        let sync_ctx = DataPlaneSyncCtx {
            store,
            cfg: &snap.cfg,
            dp,
            opt_key: &opt_key,
            rekey: targets.rekey,
        };
        sync_structured_artifacts(&sync_ctx, &all_assets, work, report).await?;
        sync_parquet_datasets(&sync_ctx, &all_assets, work, report).await?;
    }
    if targets.do_todo_images {
        sync_todo_images(
            store,
            snap,
            dp,
            targets.rekey,
            targets.verify_remote_budget,
            &mut work.pending_uploads,
            report,
        )
        .await?;
    }
    Ok(())
}

pub(super) async fn commit_and_verify_sync_phase2(
    store: &Store,
    dp: &ResolvedDataPlane,
    targets: &SyncTargets,
    work: &SyncWorkState,
    commit_lock: Option<&AsyncMutex<()>>,
    report: &mut DataPlaneSyncReport,
) -> Result<()> {
    let rekeyed_keys: HashSet<String> = if targets.rekey {
        work.pending_artifact_patches
            .iter()
            .flat_map(|p| p.versions.iter().map(|v| v.remote_key.clone()))
            .collect()
    } else {
        HashSet::new()
    };
    let _commit_guard = match commit_lock {
        Some(lk) => Some(lk.lock().await),
        None => None,
    };
    let skipped_patches = commit_staged_ops_locked(store, dp, &work.pending_artifact_patches)?;
    if targets.rekey {
        if skipped_patches > 0 {
            report.incomplete = true;
            report.notes.push(format!(
                "rekey skipped {} stale patch(es) due to concurrent asset changes; re-run --rekey",
                skipped_patches
            ));
        }
        if targets.do_tables {
            verify_post_rekey_table_coverage(store, &rekeyed_keys, report)?;
        }
    }
    Ok(())
}

async fn run_sync_uploads_and_commits(
    store: &Store,
    snap: &DataPlaneRunSnapshot,
    dp: &ResolvedDataPlane,
    targets: &SyncTargets,
    commit_lock: Option<&AsyncMutex<()>>,
    work: &mut SyncWorkState,
    report: &mut DataPlaneSyncReport,
) -> Result<()> {
    if targets.rekey {
        preflight_rekey_completeness(
            store,
            snap,
            targets.do_transcripts,
            targets.do_tables,
            targets.do_todo_images,
            report,
        )?;
        if report.skipped_missing_blobs > 0 || report.incomplete {
            report.incomplete = true;
            return Ok(());
        }
    }

    sync_data_plane_work(store, snap, dp, targets, work, report).await?;
    // Phase 2 commit: hold data_put_lock only for the fast local re-read + commit_ops window so
    // background sweep uploads can NEVER roll back a concurrently committed `data put v2`,
    // and commit Control Plane pointers BEFORE recording local upload markers.
    commit_and_verify_sync_phase2(store, dp, targets, work, commit_lock, report).await?;
    record_post_commit_markers(store, std::mem::take(&mut work.pending_uploads))?;
    Ok(())
}

fn ensure_remote_not_paused_for_upgrade(
    store: &Store,
    snap: &DataPlaneRunSnapshot,
) -> Result<()> {
    if let Some(pause) =
        kernel_sync::active_upgrade_pause_for_config(store.home(), &snap.cfg, &snap.creds)
    {
        return Err(anyhow::Error::new(
            kernel_core::upgrade::UpgradeRequiredError::new(
                pause.info,
                "remote data-plane sync paused until Chaosfold is upgraded",
            ),
        ));
    }
    Ok(())
}

pub(super) async fn sync_data_plane_with_options(
    store: &Store,
    req: DataPlaneSyncRequest,
    commit_lock: Option<&AsyncMutex<()>>,
    cp_receipt: Option<&PublicationReceipt>,
    defer_cp_note: bool,
) -> Result<DataPlaneSyncReport> {
    let snap = DataPlaneRunSnapshot::capture(store, req.expected_key_fingerprint.as_deref())?;
    ensure_remote_not_paused_for_upgrade(store, &snap)?;
    let now = now_utc_rfc3339();

    let dp = match resolve_data_plane(&snap.cfg, &snap.creds) {
        ResolveOutcome::LocalOnly => {
            if req.rekey {
                return Err(anyhow!(
                    "cannot run --rekey when data_plane.mode is 'local'; configure [data_plane] mode = \"opendal\" first"
                ));
            }
            return Ok(DataPlaneSyncReport {
                synced_at: now,
                skipped: true,
                notes: vec!["data_plane.mode is 'local'; nothing to sync".into()],
                ..Default::default()
            });
        }
        ResolveOutcome::Unavailable { detail, .. } => return Err(anyhow!(detail)),
        ResolveOutcome::Ready(dp) => dp,
    };

    let targets = SyncTargets::from_request(&req, &snap.cfg);
    let mut report = DataPlaneSyncReport {
        synced_at: now,
        ..Default::default()
    };

    let mut work = SyncWorkState::default();
    let main_res = run_sync_uploads_and_commits(
        store,
        &snap,
        &dp,
        &targets,
        commit_lock,
        &mut work,
        &mut report,
    )
    .await;

    // S5_09: Always run pending transcript purge/retirement cleanup whenever Data Plane resolved,
    // unless Control Plane sync entered an upgrade pause for this target before cleanup.
    let cleanup_res = match ensure_remote_not_paused_for_upgrade(store, &snap) {
        Err(pause_err) => Err(pause_err),
        Ok(()) => {
            super::purge::sweep_pending_transcript_cleanup(
                store,
                &snap,
                &dp,
                cp_receipt,
                defer_cp_note,
                &work.verified_remote_transcript_keys,
                &mut report,
            )
            .await
        }
    };

    if let Err(main_err) = main_res {
        if let Err(cleanup_err) = cleanup_res {
            tracing::warn!(
                "data plane transcript cleanup failed after sync error: {}",
                cleanup_err
            );
        }
        return Err(main_err);
    }
    cleanup_res?;

    report.incomplete |= report.skipped_missing_blobs > 0;
    Ok(report)
}

/// Standalone Step-4 retirement sweep invoked after post-Data-Plane Control Plane sync returns
/// a verified `PublicationReceipt` (`SEAM_03`).
pub(super) async fn sweep_pending_cleanup_with_options(
    store: &Store,
    expected_key_fingerprint: Option<&str>,
    cp_receipt: Option<&PublicationReceipt>,
) -> Result<DataPlaneSyncReport> {
    let snap = DataPlaneRunSnapshot::capture(store, expected_key_fingerprint)?;
    ensure_remote_not_paused_for_upgrade(store, &snap)?;
    let now = now_utc_rfc3339();
    let mut report = DataPlaneSyncReport {
        synced_at: now,
        ..Default::default()
    };
    match resolve_data_plane(&snap.cfg, &snap.creds) {
        ResolveOutcome::LocalOnly => {
            report.skipped = true;
            Ok(report)
        }
        ResolveOutcome::Unavailable { detail, .. } => Err(anyhow!(detail)),
        ResolveOutcome::Ready(dp) => {
            let empty_verified = HashSet::new();
            super::purge::sweep_pending_transcript_cleanup(
                store,
                &snap,
                &dp,
                cp_receipt,
                false,
                &empty_verified,
                &mut report,
            )
            .await?;
            Ok(report)
        }
    }
}
