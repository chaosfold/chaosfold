use anyhow::Result;
use chrono::{DateTime, Utc};
use kernel_store::oplog::OpLogManager;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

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
