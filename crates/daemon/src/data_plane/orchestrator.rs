use super::{
    sync::sweep_pending_cleanup_with_options, sync::sync_data_plane_with_options, DataPlaneRuntime,
    DataPlaneSyncReport, DataPlaneSyncRequest,
};
use anyhow::Result;
use kernel_core::upgrade::{find_upgrade_required_error, UpgradeRequiredInfo};
use kernel_store::Store;
use kernel_sync::PublicationReceipt;
use std::future::Future;
use std::sync::Arc;

/// Unified outcome of the post-Control-Plane Data Plane orchestration (Steps 2 -> 3 -> 4 of
/// `SEAM_03`), shared by HTTP `sync_now`, background scheduled sync (`state/registry.rs`), and
/// offline CLI `sync now`.
#[derive(Debug, Default)]
pub struct OrchestratedDataPlaneOutcome {
    pub data_plane_report: Option<DataPlaneSyncReport>,
    pub data_plane_error: Option<String>,
    pub post_dp_sync_error: Option<String>,
    pub upgrade_required: Option<UpgradeRequiredInfo>,
}

impl OrchestratedDataPlaneOutcome {
    /// Combine Data Plane and post-Data-Plane Control Plane publish errors without dropping either
    /// failure when both occur.
    pub fn combined_error(&self) -> Option<String> {
        match (&self.data_plane_error, &self.post_dp_sync_error) {
            (Some(dp), Some(post)) => Some(format!(
                "{dp}; post-data-plane control plane publish failed: {post}"
            )),
            (Some(dp), None) => Some(dp.clone()),
            (None, Some(post)) => Some(post.clone()),
            (None, None) => None,
        }
    }
}

async fn run_dp_step2(
    store: Arc<Store>,
    runtime: Option<&DataPlaneRuntime>,
    req: DataPlaneSyncRequest,
    cp_receipt_1: Option<&PublicationReceipt>,
    defer_cp_note: bool,
) -> Result<DataPlaneSyncReport> {
    match runtime {
        Some(rt) => {
            rt.sync_with_receipt(store, req, cp_receipt_1, defer_cp_note)
                .await
        }
        None => sync_data_plane_with_options(&store, req, None, cp_receipt_1, defer_cp_note).await,
    }
}

async fn run_dp_step4_sweep(
    store: Arc<Store>,
    runtime: Option<&DataPlaneRuntime>,
    expected_fp: Option<&str>,
    cp_receipt_2: &PublicationReceipt,
) -> Result<DataPlaneSyncReport> {
    match runtime {
        Some(rt) => {
            rt.sweep_pending_cleanup_with_receipt(store, expected_fp, Some(cp_receipt_2))
                .await
        }
        None => sweep_pending_cleanup_with_options(&store, expected_fp, Some(cp_receipt_2)).await,
    }
}

async fn run_step3_and_step4(
    store: Arc<Store>,
    runtime: Option<&DataPlaneRuntime>,
    effective_fp: Option<&str>,
    mut rep: DataPlaneSyncReport,
    post_cp_res: Result<Option<PublicationReceipt>>,
) -> OrchestratedDataPlaneOutcome {
    match post_cp_res {
        Ok(receipt_2) => {
            let mut sweep_err = None;
            let mut upgrade_required = None;
            if store
                .has_pending_remote_transcript_cleanup()
                .unwrap_or(false)
            {
                if let Some(ref r2) = receipt_2 {
                    match run_dp_step4_sweep(store, runtime, effective_fp, r2).await {
                        Ok(sweep_rep) => {
                            rep.incomplete |= sweep_rep.incomplete;
                            rep.notes.extend(sweep_rep.notes);
                        }
                        Err(err) => {
                            if let Some(upg) = find_upgrade_required_error(err.as_ref()) {
                                upgrade_required = Some(upg.info.clone());
                            }
                            sweep_err = Some(err.to_string());
                        }
                    }
                } else {
                    rep.incomplete = true;
                    rep.notes.push(
                        "deferred retiring transcript cleanup: Control Plane sync did not certify remote publication yet"
                            .into(),
                    );
                }
            }
            OrchestratedDataPlaneOutcome {
                data_plane_report: Some(rep),
                data_plane_error: sweep_err,
                post_dp_sync_error: None,
                upgrade_required,
            }
        }
        Err(err) => OrchestratedDataPlaneOutcome {
            data_plane_report: Some(rep),
            data_plane_error: None,
            upgrade_required: find_upgrade_required_error(err.as_ref()).map(|u| u.info.clone()),
            post_dp_sync_error: Some(err.to_string()),
        },
    }
}

async fn finish_partial_dp_failure<F, Fut>(
    store: Arc<Store>,
    runtime: Option<&DataPlaneRuntime>,
    effective_fp: Option<&str>,
    cp_sync_enabled: bool,
    dp_err: anyhow::Error,
    run_post_dp_cp_sync: F,
) -> OrchestratedDataPlaneOutcome
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<Option<PublicationReceipt>>>,
{
    if let Some(upg) = find_upgrade_required_error(dp_err.as_ref()) {
        return OrchestratedDataPlaneOutcome {
            data_plane_report: None,
            data_plane_error: Some(dp_err.to_string()),
            post_dp_sync_error: None,
            upgrade_required: Some(upg.info.clone()),
        };
    }
    let dp_error = dp_err.to_string();
    let mut upgrade_required = None;
    let post_dp_sync_error = if cp_sync_enabled {
        match run_post_dp_cp_sync().await {
            Ok(Some(r2)) => {
                if store
                    .has_pending_remote_transcript_cleanup()
                    .unwrap_or(false)
                {
                    let _ = run_dp_step4_sweep(store, runtime, effective_fp, &r2).await;
                }
                None
            }
            Ok(None) => None,
            Err(post_err) => {
                if let Some(upg) = find_upgrade_required_error(post_err.as_ref()) {
                    upgrade_required = Some(upg.info.clone());
                }
                Some(post_err.to_string())
            }
        }
    } else {
        None
    };
    OrchestratedDataPlaneOutcome {
        data_plane_report: None,
        data_plane_error: Some(dp_error),
        post_dp_sync_error,
        upgrade_required,
    }
}

/// Unified 3+1 step Control Plane <-> Data Plane orchestrator (`SEAM_03`, `S6_03`):
/// - Caller already ran Step 1 (Control Plane sync) and supplies `cp_receipt_1`.
/// - Step 2 runs Data Plane sync with `cp_receipt_1` (deferring live-session retirement deletion
///   whose replacement receipts are not yet published on the remote Control Plane).
/// - Step 3 invokes `run_post_dp_cp_sync` whenever Control Plane sync is enabled and Data Plane
///   wrote new ops (including partial failure after durable commits) OR pending transcript
///   retirement cleanup remains.
/// - Step 4 runs a final `PublicationReceipt`-fenced retirement sweep once Step 3 returns a
///   verified `receipt_2`.
pub async fn orchestrate_post_cp_data_plane<F, Fut>(
    store: Arc<Store>,
    runtime: Option<&DataPlaneRuntime>,
    dp_req: Option<DataPlaneSyncRequest>,
    cp_receipt_1: Option<&PublicationReceipt>,
    expected_key_fingerprint: Option<String>,
    cp_sync_enabled: bool,
    run_post_dp_cp_sync: F,
) -> OrchestratedDataPlaneOutcome
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<Option<PublicationReceipt>>>,
{
    let Some(mut req) = dp_req else {
        return OrchestratedDataPlaneOutcome::default();
    };
    if req.expected_key_fingerprint.is_none() {
        req.expected_key_fingerprint = expected_key_fingerprint;
    }
    let effective_fp = req.expected_key_fingerprint.clone();

    let rep = match run_dp_step2(store.clone(), runtime, req, cp_receipt_1, cp_sync_enabled).await {
        Ok(r) => r,
        Err(err) => {
            return finish_partial_dp_failure(
                store,
                runtime,
                effective_fp.as_deref(),
                cp_sync_enabled,
                err,
                run_post_dp_cp_sync,
            )
            .await;
        }
    };

    let has_pending_cleanup = store
        .has_pending_remote_transcript_cleanup()
        .unwrap_or(false);
    let dp_wrote_ops = store.wal_op_count() > 0
        || rep.transcripts_pushed > 0
        || rep.tables_pushed > 0
        || rep.todo_images_pushed > 0
        || rep.bytes_uploaded > 0;
    if !(cp_sync_enabled && (dp_wrote_ops || has_pending_cleanup)) {
        return OrchestratedDataPlaneOutcome {
            data_plane_report: Some(rep),
            data_plane_error: None,
            post_dp_sync_error: None,
            upgrade_required: None,
        };
    }

    let post_cp_res = run_post_dp_cp_sync().await;
    run_step3_and_step4(store, runtime, effective_fp.as_deref(), rep, post_cp_res).await
}
