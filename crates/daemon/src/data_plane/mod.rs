mod config;
mod crypto;
mod orchestrator;
mod patch;
mod purge;
mod rekey;
mod sync;
mod sync_artifacts;
mod sync_todo_images;
mod sync_transcripts;
#[cfg(test)]
mod tests;

pub(crate) use config::{
    resolve_read_data_plane, resolve_read_data_plane_with_cfg, resolve_table_upload_data_plane,
    ReadDataPlane, TableUploadDataPlane,
};
#[cfg(test)]
use config::resolve_ready_data_plane;
pub use config::data_plane_status;
pub use orchestrator::{orchestrate_post_cp_data_plane, OrchestratedDataPlaneOutcome};
pub use purge::{cp_sync_is_enabled, purge_transcript_session_with_remote};
pub use sync::sync_data_plane;
pub use sync_todo_images::{hydrate_todo_image_on_demand, push_todo_image_if_configured};
pub use sync_transcripts::hydrate_transcript_session_on_demand;

use anyhow::Result;
use kernel_core::config::{Config, TranscriptEncryptionMode};
use kernel_store::Store;
use kernel_sync::PublicationReceipt;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio::sync::Mutex as AsyncMutex;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DataPlaneStatusReport {
    pub mode: String,
    pub configured: bool,
    pub ready: bool,
    pub provider: String,
    pub mount_name: String,
    pub bucket: String,
    pub root: String,
    pub sync_transcripts: bool,
    pub transcript_encryption: String,
    pub transcript_decision_required: bool,
    pub sync_tables: bool,
    pub encrypt_tables: bool,
    pub sync_todo_images: bool,
    pub todo_image_encryption: String,
    pub todo_image_decision_required: bool,
    pub encryption_key_ready: bool,
    pub max_cache_bytes: u64,
    pub local_transcript_chunks: usize,
    pub remote_unhydrated_chunks: usize,
    pub uploaded_objects: i64,
    pub uploaded_bytes: i64,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DataPlaneSyncRequest {
    #[serde(default)]
    pub sync_transcripts: Option<bool>,
    #[serde(default)]
    pub sync_tables: Option<bool>,
    #[serde(default)]
    pub sync_todo_images: Option<bool>,
    /// Force re-upload of locally available selected objects to the current `data_plane`
    /// destination/prefix/encryption key (rewriting historical `object_key`s while never
    /// downgrading previously encrypted versions to plaintext).
    #[serde(default)]
    pub rekey: bool,
    /// Optional bounded per-tick remote live-existence verification budget for background syncs.
    /// `None` (default for explicit sync) verifies every uploaded receipt live on remote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify_remote_budget: Option<usize>,
    /// Optional sync key fingerprint pinning the Data Plane run against mid-flight key rotation
    /// (`SEAM_02`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_key_fingerprint: Option<String>,
}

pub fn auto_data_plane_sync_request(cfg: &Config) -> Option<DataPlaneSyncRequest> {
    if !cfg.data_plane.mode.eq_ignore_ascii_case("opendal") {
        return None;
    }
    let tx_blocked = cfg.data_plane.sync_transcripts
        && cfg.data_plane.transcript_encryption == TranscriptEncryptionMode::Unset;
    let img_blocked = crypto::todo_image_decision_required(cfg);
    let do_tx = cfg.data_plane.sync_transcripts && !tx_blocked;
    let do_tables = cfg.data_plane.sync_tables;
    let do_todo = cfg.data_plane.sync_todo_images && !img_blocked;
    if !do_tx && !do_tables && !do_todo {
        return None;
    }
    Some(DataPlaneSyncRequest {
        sync_transcripts: tx_blocked.then_some(false),
        sync_tables: None,
        sync_todo_images: img_blocked.then_some(false),
        rekey: false,
        verify_remote_budget: Some(128),
        expected_key_fingerprint: None,
    })
}

/// Build the Data Plane sync request for explicit user-triggered `sync now` (HTTP or offline CLI),
/// disabling the rotating 128-object verification cap so repeated fresh CLI invocations never
/// leave objects beyond slot 128 permanently unverified.
pub fn explicit_sync_now_data_plane_request(
    store: &Store,
    cfg: &Config,
) -> Option<DataPlaneSyncRequest> {
    auto_data_plane_sync_request_for_store(store, cfg).map(|mut req| {
        req.verify_remote_budget = None;
        req
    })
}

pub fn auto_data_plane_sync_request_for_store(
    store: &Store,
    cfg: &Config,
) -> Option<DataPlaneSyncRequest> {
    if let Some(req) = auto_data_plane_sync_request(cfg) {
        return Some(req);
    }
    if cfg.data_plane.mode.eq_ignore_ascii_case("opendal")
        && store.has_pending_remote_transcript_cleanup().unwrap_or(false)
    {
        return Some(DataPlaneSyncRequest {
            sync_transcripts: Some(false),
            sync_tables: Some(false),
            sync_todo_images: Some(false),
            rekey: false,
            verify_remote_budget: Some(128),
            expected_key_fingerprint: None,
        });
    }
    None
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DataPlaneSyncReport {
    pub synced_at: String,
    pub transcripts_pushed: usize,
    pub transcripts_hydrated: usize,
    pub turns_hydrated: usize,
    pub tables_pushed: usize,
    pub tables_pulled: usize,
    #[serde(default)]
    pub todo_images_pushed: usize,
    #[serde(default)]
    pub todo_images_hydrated: usize,
    #[serde(default)]
    pub skipped_missing_blobs: usize,
    #[serde(default)]
    pub incomplete: bool,
    pub bytes_uploaded: i64,
    pub bytes_downloaded: i64,
    pub skipped: bool,
    pub notes: Vec<String>,
}

/// Serializes Data Plane sync runs on a single daemon instance.
pub struct DataPlaneRuntime {
    gate: AsyncMutex<()>,
    commit_lock: Arc<AsyncMutex<()>>,
}

impl Default for DataPlaneRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl DataPlaneRuntime {
    pub fn new() -> Self {
        Self::new_with_commit_lock(Arc::new(AsyncMutex::new(())))
    }

    pub fn new_with_commit_lock(commit_lock: Arc<AsyncMutex<()>>) -> Self {
        Self {
            gate: AsyncMutex::new(()),
            commit_lock,
        }
    }

    pub fn status(&self, store: &Store) -> Result<DataPlaneStatusReport> {
        data_plane_status(store)
    }

    pub async fn sync(
        &self,
        store: Arc<Store>,
        req: DataPlaneSyncRequest,
    ) -> Result<DataPlaneSyncReport> {
        self.sync_with_receipt(store, req, None, false).await
    }

    pub(crate) async fn sync_with_receipt(
        &self,
        store: Arc<Store>,
        req: DataPlaneSyncRequest,
        cp_receipt: Option<&PublicationReceipt>,
        defer_cp_note: bool,
    ) -> Result<DataPlaneSyncReport> {
        let _guard = self.gate.lock().await;
        sync::sync_data_plane_with_options(
            &store,
            req,
            Some(&self.commit_lock),
            cp_receipt,
            defer_cp_note,
        )
        .await
    }

    pub(crate) async fn sweep_pending_cleanup_with_receipt(
        &self,
        store: Arc<Store>,
        expected_key_fingerprint: Option<&str>,
        cp_receipt: Option<&PublicationReceipt>,
    ) -> Result<DataPlaneSyncReport> {
        let _guard = self.gate.lock().await;
        sync::sweep_pending_cleanup_with_options(&store, expected_key_fingerprint, cp_receipt).await
    }

    /// Unified same-process purge gate (`B07-2/3` & `5.2`):
    /// 1) Atomically commits local purge + legacy promotion FIRST (blocking any new uploads).
    /// 2) Acquires `self.gate` to drain any in-flight same-process Data Plane upload.
    /// 3) Deletes all durable remote objects for `session_id` on the active destination.
    pub async fn purge_transcript_session(
        &self,
        store: Arc<Store>,
        session_id: &str,
        actor: kernel_core::ops::ActorRef,
    ) -> Result<TranscriptPurgeReport> {
        let plan = store.purge_transcript_session_atomic(session_id, actor.clone())?;
        let _guard = self.gate.lock().await;
        purge::execute_remote_transcript_purge(&store, session_id, actor, plan).await
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptPurgeReport {
    pub ok: bool,
    pub session_id: String,
    pub removed_blobs: usize,
    pub removed_remote_blobs: usize,
    pub retained_other_destinations: usize,
    pub unresolved_remote_blobs: usize,
    #[serde(default)]
    pub pending_remote_rechecks: usize,
}

pub(super) struct PendingUploadRecord {
    pub(super) local_key: String,
    pub(super) remote_key: String,
    pub(super) kind: String,
    pub(super) blake3_hash: String,
    pub(super) byte_size: i64,
    pub(super) encrypted: bool,
}

static VERIFY_ROTATION_CURSORS: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<(String, String, &'static str), usize>>,
> = std::sync::OnceLock::new();

/// Fair per-(space, destination, kind) rotating verification cursor (`P1-05`, `NEW-P2-03`):
/// guarantees bounded background sweeps cover every slot across rounds without cross-space aliasing.
pub(super) fn advance_verify_rotation_cursor(
    space_key: &str,
    dest_id: &str,
    kind: &'static str,
    total: usize,
    budget: Option<usize>,
) -> usize {
    let Some(b) = budget else {
        return 0;
    };
    if b == 0 || total <= b {
        return 0;
    }
    let map = VERIFY_ROTATION_CURSORS.get_or_init(|| std::sync::Mutex::new(Default::default()));
    let mut guard = map.lock().expect("verify rotation cursor mutex poisoned");
    let entry = guard
        .entry((space_key.to_string(), dest_id.to_string(), kind))
        .or_insert(0);
    let start = *entry % total;
    *entry = (*entry + b) % total;
    start
}

pub(super) fn should_verify_slot(
    idx: usize,
    total: usize,
    start: usize,
    budget: Option<usize>,
) -> bool {
    let Some(limit) = budget else {
        return true;
    };
    if limit >= total {
        return true;
    }
    let offset = (idx + total - (start % total)) % total;
    offset < limit
}
