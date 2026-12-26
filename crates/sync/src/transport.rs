use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::fmt;

pub const SYNC_PROTOCOL_VERSION: u32 = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncRemoteError {
    NotFound { path: String },
}

impl fmt::Display for SyncRemoteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound { path } => write!(f, "remote object not found: {}", path),
        }
    }
}

impl std::error::Error for SyncRemoteError {}

pub fn is_remote_not_found(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause
            .downcast_ref::<SyncRemoteError>()
            .is_some_and(|e| matches!(e, SyncRemoteError::NotFound { .. }))
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncManifest {
    pub protocol_v: u32,
    pub cipher: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_snapshot: Option<String>,
    #[serde(default)]
    pub manifest_epoch: u64,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteSegmentEntry {
    pub replica_id: String,
    pub filename: String,
    pub rel_path: String,
    pub modified_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingUpload {
    pub replica_id: String,
    pub remote_filename: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotUpload {
    pub snapshot_id: String,
    pub remote_manifest_filename: String,
    pub manifest_bytes: Vec<u8>,
    pub chunks: Vec<(String, Vec<u8>)>,
    pub active_remote_chunk_filenames: Vec<String>,
    pub gc_grace_secs: u64,
    pub gc_max_epoch: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushOutcome {
    Pushed { count: usize, head: Option<String> },
    NothingToPush,
    NonFastForward,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompactionPushOutcome {
    Pushed {
        count: usize,
        deleted_segments: usize,
        head: Option<String>,
    },
    NothingToPush,
    NonFastForward,
}

pub fn validate_segment_component(name: &str) -> Result<()> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
    {
        return Err(anyhow!("invalid sync segment path component: {:?}", name));
    }
    Ok(())
}

pub trait ControlPlaneRemote {
    fn remote_url(&self) -> &str;
    fn branch(&self) -> &str;
    fn probe_remote_head(&self) -> Result<Option<String>>;
    fn fetch_and_reset(&self) -> Result<Option<String>>;
    fn read_manifest(&self) -> Result<Option<SyncManifest>>;
    fn list_segments(&self) -> Result<Vec<RemoteSegmentEntry>>;
    fn read_segment(&self, rel_path: &str) -> Result<Vec<u8>>;
    fn read_segments_batch(&self, rel_paths: &[String], _concurrency: usize) -> Result<Vec<Vec<u8>>> {
        rel_paths.iter().map(|p| self.read_segment(p)).collect()
    }
    fn list_snapshot_chunks(&self) -> Result<Vec<String>>;
    fn read_snapshot_manifest(&self, remote_manifest_filename: &str) -> Result<Vec<u8>>;
    fn read_snapshot_chunks_batch(
        &self,
        remote_chunk_filenames: &[String],
        concurrency: usize,
    ) -> Result<Vec<Vec<u8>>>;
    fn push_segments(
        &self,
        manifest: &SyncManifest,
        uploads: &[PendingUpload],
        commit_message: &str,
    ) -> Result<PushOutcome>;
    fn push_compaction(
        &self,
        expected_head: Option<&str>,
        manifest: &SyncManifest,
        snapshot: &SnapshotUpload,
        delete_segment_rel_paths: &[String],
        commit_message: &str,
    ) -> Result<CompactionPushOutcome>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_segment_components() {
        assert!(validate_segment_component("rep_01ABC").is_ok());
        assert!(validate_segment_component("000001-0123456789abcdef.seg.zst").is_ok());
        for bad in ["", ".", "..", "a/b", "a\\b", "a\0b"] {
            assert!(validate_segment_component(bad).is_err(), "should reject {:?}", bad);
        }
        let nf = anyhow::Error::new(SyncRemoteError::NotFound {
            path: "ops/r/seg".into(),
        });
        assert!(is_remote_not_found(&nf));
        assert!(nf.to_string().contains("remote object not found"));
        assert!(!is_remote_not_found(&anyhow!("other error")));
    }
}
