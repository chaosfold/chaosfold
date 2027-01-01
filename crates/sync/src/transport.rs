use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::fmt;

pub const SYNC_PROTOCOL_VERSION: u32 = 5;
pub const SUPPORTED_SYNC_PROTOCOLS: &[u32] = &[SYNC_PROTOCOL_VERSION];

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_cli_version: Option<String>,
    pub cipher: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_snapshot: Option<String>,
    #[serde(default)]
    pub manifest_epoch: u64,
    pub created_at: String,
}

pub fn check_sync_protocol_version(
    protocol_v: u64,
    min_cli_version: Option<String>,
) -> Result<()> {
    let max_supported = SUPPORTED_SYNC_PROTOCOLS.iter().copied().max().unwrap_or(0) as u64;
    if let Ok(v32) = u32::try_from(protocol_v) {
        if SUPPORTED_SYNC_PROTOCOLS.contains(&v32) {
            return Ok(());
        }
    }
    if protocol_v > max_supported {
        let info = kernel_core::upgrade::UpgradeRequiredInfo::new(
            kernel_core::upgrade::UpgradeLayer::SyncProtocol,
            kernel_core::upgrade::UpgradeSource::Remote,
            kernel_core::upgrade::saturating_version_u32(protocol_v),
            SUPPORTED_SYNC_PROTOCOLS.to_vec(),
            min_cli_version,
        );
        return Err(anyhow::Error::new(
            kernel_core::upgrade::UpgradeRequiredError::new(
                info,
                format!(
                    "unsupported remote sync protocol_v {} (supported: {:?})",
                    protocol_v, SUPPORTED_SYNC_PROTOCOLS
                ),
            ),
        ));
    }
    Err(anyhow!(
        "unsupported remote sync protocol_v {} (expected exact protocol_v {})",
        protocol_v,
        SYNC_PROTOCOL_VERSION
    ))
}

/// Minimal-discriminator two-stage parser for remote `meta/manifest.json` bytes.
/// Probes `protocol_v` (and best-effort sanitized `min_cli_version`) BEFORE decoding the full
/// `SyncManifest` struct so future incompatible shapes still yield typed `UpgradeRequiredError`.
pub fn parse_sync_manifest_checked(raw: &[u8]) -> Result<SyncManifest> {
    let val: serde_json::Value =
        serde_json::from_slice(raw).map_err(|e| anyhow!("parse remote meta/manifest.json: {}", e))?;
    if let Some(obj) = val.as_object() {
        if let Some(proto_v) = kernel_core::upgrade::probe_u64_version_field(obj, "protocol_v") {
            let hint = kernel_core::upgrade::extract_sanitized_min_cli_version(obj);
            check_sync_protocol_version(proto_v, hint)?;
        }
    }
    let manifest: SyncManifest = serde_json::from_value(val)
        .map_err(|e| anyhow!("parse remote meta/manifest.json: {}", e))?;
    check_sync_protocol_version(u64::from(manifest.protocol_v), manifest.min_cli_version.clone())?;
    Ok(manifest)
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

/// Transport-layer defense-in-depth: Control Plane remote writes must only ever publish
/// XChaCha20-Poly1305 manifests and `KENC01\0\0`-framed encrypted objects.
pub fn validate_encrypted_manifest(manifest: &SyncManifest) -> Result<()> {
    let required = kernel_core::config::SyncEncryptionMode::XChaCha20Poly1305.as_str();
    if manifest.cipher != required {
        return Err(anyhow!(
            "refusing to publish remote sync manifest with cipher {:?} (mandatory cipher is {:?})",
            manifest.cipher,
            required
        ));
    }
    Ok(())
}

pub fn validate_encrypted_segment_upload(
    upload: &PendingUpload,
    max_bytes: u64,
    max_segment_mb: u64,
) -> Result<()> {
    validate_segment_component(&upload.replica_id)?;
    validate_segment_component(&upload.remote_filename)?;
    if !upload.remote_filename.ends_with(".seg.zst.enc") {
        return Err(anyhow!(
            "refusing to push non-encrypted or non-segment file '{}'",
            upload.remote_filename
        ));
    }
    if !upload.bytes.starts_with(kernel_core::protocol::ENC_MAGIC) {
        return Err(anyhow!(
            "refusing to push unencrypted segment payload '{}'",
            upload.remote_filename
        ));
    }
    if upload.bytes.len() as u64 > max_bytes {
        return Err(anyhow!(
            "segment '{}' ({} bytes) exceeds max_segment_mb limit ({} MB)",
            upload.remote_filename,
            upload.bytes.len(),
            max_segment_mb
        ));
    }
    Ok(())
}

pub fn validate_encrypted_snapshot_upload(
    snapshot: &SnapshotUpload,
    max_bytes: u64,
    max_segment_mb: u64,
) -> Result<()> {
    validate_segment_component(&snapshot.remote_manifest_filename)?;
    if !snapshot.remote_manifest_filename.ends_with(".json.enc")
        || !snapshot
            .manifest_bytes
            .starts_with(kernel_core::protocol::ENC_MAGIC)
    {
        return Err(anyhow!(
            "refusing to push unencrypted snapshot manifest '{}'",
            snapshot.remote_manifest_filename
        ));
    }
    for (fname, bytes) in &snapshot.chunks {
        validate_segment_component(fname)?;
        if !fname.ends_with(".chunk.zst.enc")
            || !bytes.starts_with(kernel_core::protocol::ENC_MAGIC)
        {
            return Err(anyhow!(
                "refusing to push unencrypted snapshot chunk '{}'",
                fname
            ));
        }
        if bytes.len() as u64 > max_bytes {
            return Err(anyhow!(
                "snapshot chunk '{}' ({} bytes) exceeds max_segment_mb limit ({} MB)",
                fname,
                bytes.len(),
                max_segment_mb
            ));
        }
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

        let enc_manifest = SyncManifest {
            protocol_v: SYNC_PROTOCOL_VERSION,
            min_cli_version: None,
            cipher: "xchacha20poly1305".into(),
            key_fingerprint: Some("fp".into()),
            latest_snapshot: None,
            manifest_epoch: 1,
            created_at: "2026-01-01T00:00:00Z".into(),
        };
        assert!(validate_encrypted_manifest(&enc_manifest).is_ok());
        let mut plain_manifest = enc_manifest;
        plain_manifest.cipher = "none".into();
        assert!(validate_encrypted_manifest(&plain_manifest).is_err());

        let mut enc_wire = kernel_core::protocol::ENC_MAGIC.to_vec();
        enc_wire.extend_from_slice(b"ciphertext");
        let ok_seg = PendingUpload {
            replica_id: "rep_1".into(),
            remote_filename: "000001-0123456789abcdef.seg.zst.enc".into(),
            bytes: enc_wire.clone(),
        };
        assert!(validate_encrypted_segment_upload(&ok_seg, 1024, 1).is_ok());
        assert!(validate_encrypted_segment_upload(
            &PendingUpload {
                remote_filename: "000001-0123456789abcdef.seg.zst".into(),
                ..ok_seg.clone()
            },
            1024,
            1
        )
        .is_err());
        assert!(validate_encrypted_segment_upload(
            &PendingUpload {
                bytes: b"plaintext".to_vec(),
                ..ok_seg.clone()
            },
            1024,
            1
        )
        .is_err());
        assert!(validate_encrypted_segment_upload(&ok_seg, 4, 1).is_err());

        let ok_snap = SnapshotUpload {
            snapshot_id: "snap-1".into(),
            remote_manifest_filename: "e1-snap-1.json.enc".into(),
            manifest_bytes: enc_wire.clone(),
            chunks: vec![("e1-snap-1-abc.chunk.zst.enc".into(), enc_wire.clone())],
            active_remote_chunk_filenames: vec!["e1-snap-1-abc.chunk.zst.enc".into()],
            gc_grace_secs: 0,
            gc_max_epoch: Some(0),
        };
        assert!(validate_encrypted_snapshot_upload(&ok_snap, 1024, 1).is_ok());
        assert!(validate_encrypted_snapshot_upload(
            &SnapshotUpload {
                remote_manifest_filename: "e1-snap-1.json".into(),
                ..ok_snap.clone()
            },
            1024,
            1
        )
        .is_err());
        assert!(validate_encrypted_snapshot_upload(
            &SnapshotUpload {
                chunks: vec![("e1-snap-1-abc.chunk.zst".into(), enc_wire)],
                ..ok_snap.clone()
            },
            1024,
            1
        )
        .is_err());
        assert!(validate_encrypted_snapshot_upload(&ok_snap, 4, 1).is_err());
    }
}
