use crate::cursor::{active_upgrade_pause_for_config, load_cursor_state};
use kernel_core::config::{Config, CredentialsFile, SyncConfig};
use kernel_core::upgrade::UpgradeRequiredInfo;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncStatus {
    pub enabled: bool,
    pub backend: String,
    pub remote_url: String,
    pub branch: String,
    pub interval_secs: u64,
    pub encryption: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_key_fingerprint: Option<String>,
    pub in_progress: bool,
    pub last_sync_at: Option<String>,
    pub last_remote_head: Option<String>,
    #[serde(default)]
    pub last_compacted_at: Option<String>,
    #[serde(default)]
    pub last_snapshot_id: Option<String>,
    pub last_pushed_segments: usize,
    pub last_pulled_segments: usize,
    pub last_ops_applied: usize,
    pub last_noop: bool,
    pub last_error: Option<String>,
    pub total_pushes: u64,
    pub total_pulls: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upgrade_required: Option<UpgradeRequiredInfo>,
    #[serde(default)]
    pub sync_paused_for_upgrade: bool,
    #[serde(default)]
    pub reprobe_pending: bool,
}

impl SyncStatus {
    pub fn from_full_config(home: &Path, full_cfg: &Config) -> Self {
        let creds = CredentialsFile::default();
        Self::from_full_config_with_creds(home, full_cfg, &creds)
    }

    pub fn from_full_config_with_creds(
        home: &Path,
        full_cfg: &Config,
        creds: &CredentialsFile,
    ) -> Self {
        let (remote_url, branch) = full_cfg.sync_display_target();
        let mut st = Self::from_config_with_target(home, &full_cfg.sync, remote_url, branch);
        if let Some(pause) = active_upgrade_pause_for_config(home, full_cfg, creds) {
            st.upgrade_required = Some(pause.info);
            st.sync_paused_for_upgrade = true;
            st.reprobe_pending = pause.reprobe_pending;
        }
        st
    }

    pub fn from_config(home: &Path, cfg: &SyncConfig) -> Self {
        let (remote_url, branch) = cfg.display_target();
        Self::from_config_with_target(home, cfg, remote_url, branch)
    }

    fn from_config_with_target(
        home: &Path,
        cfg: &SyncConfig,
        remote_url: String,
        branch: String,
    ) -> Self {
        let cursor = load_cursor_state(home);
        Self {
            enabled: cfg.enabled,
            backend: cfg.backend.clone(),
            remote_url,
            branch,
            interval_secs: cfg.interval_secs,
            encryption: cfg.encryption.as_str().to_string(),
            key_fingerprint: crate::crypto::resolved_key_fingerprint_status(home, cfg),
            env_key_fingerprint: crate::crypto::env_key_fingerprint_status(),
            in_progress: false,
            last_sync_at: cursor.last_sync_at,
            last_remote_head: cursor.last_remote_head,
            last_compacted_at: cursor.last_compacted_at,
            last_snapshot_id: cursor.last_snapshot_id,
            last_pushed_segments: 0,
            last_pulled_segments: 0,
            last_ops_applied: 0,
            last_noop: false,
            last_error: None,
            total_pushes: 0,
            total_pulls: 0,
            upgrade_required: None,
            sync_paused_for_upgrade: false,
            reprobe_pending: false,
        }
    }
}

/// Internal, in-process proof of Control Plane state confirmed published on the active remote by a
/// completed sync or compaction run (never serialized over HTTP/CLI wire formats).
#[derive(Debug, Clone, Default)]
pub struct PublicationReceipt {
    pub remote_url: String,
    pub branch: String,
    /// Resolved Control Plane target digest (`SyncEngine::sync_target_digest`) covering endpoint,
    /// region, bucket, root, and mount flags.
    pub target_digest: String,
    pub remote_head: Option<String>,
    pub confirmed_segment_keys: BTreeSet<String>,
    pub confirmed_snapshot: Option<kernel_store::SnapshotManifest>,
    /// Local snapshot ID certified published/subsumed by this sync or compaction.
    pub verified_local_snapshot_id: Option<String>,
}

impl PublicationReceipt {
    pub fn covers_segment(&self, replica_id: &str, plain_filename: &str) -> bool {
        let key = format!("{replica_id}/{plain_filename}");
        if self.confirmed_segment_keys.contains(&key) {
            return true;
        }
        self.confirmed_snapshot.as_ref().is_some_and(|manifest| {
            kernel_store::FrontierState::is_segment_covered_by_manifest(
                manifest,
                replica_id,
                plain_filename,
            )
        })
    }

    pub fn covers_all_segments(&self, segments: &[(String, String)]) -> bool {
        segments
            .iter()
            .all(|(rep, fname)| self.covers_segment(rep, fname))
    }

    /// Prove that an active local snapshot (which may have pruned its covered sealed segments)
    /// was already certified published or subsumed on the remote Control Plane.
    pub fn covers_local_snapshot(&self, local_snap: &kernel_store::SnapshotManifest) -> bool {
        if self.verified_local_snapshot_id.as_deref() == Some(local_snap.snapshot_id.as_str()) {
            return true;
        }
        self.confirmed_snapshot
            .as_ref()
            .is_some_and(|rs| rs.snapshot_id == local_snap.snapshot_id)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SyncReport {
    pub noop: bool,
    pub pushed_segments: usize,
    pub pulled_segments: usize,
    pub ops_applied: usize,
    pub graph_changed: bool,
    pub replica_rotated: bool,
    pub push_retries: usize,
    #[serde(default)]
    pub snapshot_bootstrapped: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    #[serde(default)]
    pub compacted: bool,
    pub remote_head: Option<String>,
    pub synced_at: String,
    #[serde(skip)]
    pub publication_receipt: Option<PublicationReceipt>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CompactReport {
    pub local_only: bool,
    pub snapshot_id: String,
    pub chunks_total: usize,
    pub chunks_uploaded: usize,
    pub compressed_bytes: u64,
    pub covered_replicas: usize,
    pub local_segments_pruned: usize,
    pub remote_segments_deleted: usize,
    pub expired_rows_pruned: usize,
    pub push_retries: usize,
    pub remote_head: Option<String>,
    pub compacted_at: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(skip)]
    pub publication_receipt: Option<PublicationReceipt>,
}
