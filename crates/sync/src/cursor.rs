use anyhow::Result;
use chrono::{DateTime, Utc};
use kernel_core::upgrade::{StorageCapabilitiesSnapshot, UpgradeRequiredInfo};
use kernel_store::oplog::OpLogManager;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Reconstructible status cache recording a detected remote incompatibility bound strictly to a
/// resolved `(target_digest, key_fingerprint)` identity (never authoritative over live snapshots).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncUpgradePauseState {
    pub target_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_fingerprint: Option<String>,
    pub info: UpgradeRequiredInfo,
    #[serde(default)]
    pub reprobe_pending: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SyncCursorState {
    #[serde(default)]
    pub protocol_v: u32,
    #[serde(default)]
    pub remote_url: String,
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub cipher: String,
    #[serde(default)]
    pub key_fingerprint: Option<String>,
    #[serde(default)]
    pub last_remote_head: Option<String>,
    #[serde(default)]
    pub last_synced_segments: Vec<String>,
    #[serde(default)]
    pub last_sync_at: Option<String>,
    #[serde(default)]
    pub last_compacted_at: Option<String>,
    #[serde(default)]
    pub last_snapshot_id: Option<String>,
    #[serde(default)]
    pub last_local_snapshot_id: Option<String>,
    #[serde(default)]
    pub needs_snapshot_publish: bool,
    /// Machine-local marker certifying `last_local_snapshot_id` and `last_synced_segments` were
    /// recorded from verified post-sync state (never reread blindly), required before no-op
    /// fast-path runs may emit a `PublicationReceipt`.
    #[serde(default)]
    pub receipt_verified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upgrade_pause: Option<SyncUpgradePauseState>,
}

impl SyncCursorState {
    /// Return the active target-bound pause for `(target_digest, key_fingerprint)`.
    /// If the running binary now supports the paused `(layer, observed_v)` via explicit capability
    /// membership, marks `reprobe_pending = true` instead of blindly clearing the pause.
    pub fn active_upgrade_pause(
        &self,
        target_digest: &str,
        key_fingerprint: Option<&str>,
        caps: &StorageCapabilitiesSnapshot,
    ) -> Option<SyncUpgradePauseState> {
        let mut pause = self.upgrade_pause.clone()?;
        if pause.target_digest != target_digest || pause.key_fingerprint.as_deref() != key_fingerprint {
            return None;
        }
        if caps.supports_read(pause.info.layer, pause.info.observed_v) {
            pause.reprobe_pending = true;
        }
        Some(pause)
    }
}

pub fn record_upgrade_pause(
    home: &Path,
    target_digest: String,
    key_fingerprint: Option<String>,
    info: UpgradeRequiredInfo,
) -> Result<SyncUpgradePauseState> {
    let mut cursor = load_cursor_state(home);
    let pause = SyncUpgradePauseState {
        target_digest,
        key_fingerprint,
        info,
        reprobe_pending: false,
    };
    cursor.upgrade_pause = Some(pause.clone());
    save_cursor_state(home, &cursor)?;
    Ok(pause)
}

/// Authoritative composed storage & sync capabilities for this Chaosfold binary.
pub fn sync_storage_capabilities() -> StorageCapabilitiesSnapshot {
    kernel_store::StoreStorageCapabilities::current()
        .to_snapshot(crate::transport::SUPPORTED_SYNC_PROTOCOLS)
}

/// Evaluate active target-bound upgrade pause for a space using an already-captured
/// `(Config, CredentialsFile)` snapshot (zero drift against concurrent config edits).
pub fn active_upgrade_pause_for_config(
    space_home: &Path,
    full_cfg: &kernel_core::config::Config,
    creds: &kernel_core::config::CredentialsFile,
) -> Option<SyncUpgradePauseState> {
    if !full_cfg.sync.enabled || full_cfg.sync.backend == "none" {
        return None;
    }
    let target_digest = crate::SyncEngine::sync_target_digest(full_cfg, creds);
    let key_fp = crate::crypto::resolved_key_fingerprint_status(space_home, &full_cfg.sync);
    let caps = sync_storage_capabilities();
    load_cursor_state(space_home).active_upgrade_pause(&target_digest, key_fp.as_deref(), &caps)
}

pub fn active_upgrade_pause_for_store(store: &kernel_store::Store) -> Option<SyncUpgradePauseState> {
    let (full_cfg, creds) = store.live_config_and_credentials();
    active_upgrade_pause_for_config(store.home(), &full_cfg, &creds)
}

/// Type-gated set of local segment keys (`<replica_id>/<filename>`) proven synced to the active
/// remote during this sync/compaction run or an earlier confirmed cursor on the same remote.
/// Prevents any caller from accidentally stamping concurrently sealed local segments as synced (`P1-02`).
#[derive(Debug, Clone, Default)]
pub(crate) struct ConfirmedSyncedKeys(BTreeSet<String>);

impl ConfirmedSyncedKeys {
    pub(crate) fn from_set(keys: BTreeSet<String>) -> Self {
        Self(keys)
    }

    pub(crate) fn from_cursor_for_remote(
        cursor: &SyncCursorState,
        remote_url: &str,
        branch: &str,
        cipher_name: &str,
        key_fingerprint: Option<&str>,
    ) -> Self {
        if cursor.protocol_v == crate::transport::SYNC_PROTOCOL_VERSION
            && cursor.receipt_verified
            && !cursor.needs_snapshot_publish
            && cursor.remote_url == remote_url
            && cursor.branch == branch
            && cursor.cipher == cipher_name
            && cursor.key_fingerprint.as_deref() == key_fingerprint
        {
            Self(cursor.last_synced_segments.iter().cloned().collect())
        } else {
            Self::default()
        }
    }

    pub(crate) fn extend(&mut self, keys: impl IntoIterator<Item = String>) {
        self.0.extend(keys);
    }

    pub(crate) fn as_set(&self) -> &BTreeSet<String> {
        &self.0
    }

    pub(crate) fn filter_local_keys(&self, store_dir: &Path) -> Result<Vec<String>> {
        Ok(list_local_segment_keys(store_dir)?
            .into_iter()
            .filter(|k| self.0.contains(k))
            .collect())
    }
}

pub(crate) fn compact_interval_elapsed(
    last_compacted_at: Option<&str>,
    min_interval_secs: u64,
) -> bool {
    if let Some(ts) = last_compacted_at {
        if let Ok(prev_dt) = DateTime::parse_from_rfc3339(ts) {
            let elapsed = (Utc::now() - prev_dt.with_timezone(&Utc))
                .num_seconds()
                .max(0) as u64;
            if elapsed < min_interval_secs {
                return false;
            }
        }
    }
    true
}

pub(crate) fn list_local_segment_keys(store_dir: &Path) -> Result<Vec<String>> {
    let segs = OpLogManager::list_sealed_segments(store_dir)?;
    Ok(segs
        .into_iter()
        .map(|s| format!("{}/{}", s.replica_id, s.filename))
        .collect())
}

fn cursor_state_path(home: &Path) -> PathBuf {
    home.join("sync").join("state.json")
}

pub fn load_cursor_state(home: &Path) -> SyncCursorState {
    let path = cursor_state_path(home);
    if let Ok(raw) = fs::read_to_string(&path) {
        if let Ok(state) = serde_json::from_str::<SyncCursorState>(&raw) {
            return state;
        }
    }
    SyncCursorState::default()
}

pub fn save_cursor_state(home: &Path, state: &SyncCursorState) -> Result<()> {
    let path = cursor_state_path(home);
    kernel_store::replica::atomic_write_json(&path, state)
}
