//! Centralized resource budgets and bounded decompression primitives.
//!
//! Single source of truth for decompression ceilings, storage chunk budgets,
//! and payload caps across Control Plane and Data Plane paths.

use std::io::{Error, ErrorKind, Read, Result};

/// Maximum raw uncompressed bytes buffered per snapshot chunk during streaming write.
pub const MAX_RAW_SNAPSHOT_CHUNK_BYTES: usize = 4 * 1024 * 1024;

/// Maximum decompressed bytes allowed when restoring a single snapshot chunk (`.chunk.zst`).
/// Leaves headroom above `MAX_RAW_SNAPSHOT_CHUNK_BYTES` for single large records while blocking bombs.
pub const MAX_DECOMPRESSED_SNAPSHOT_CHUNK_BYTES: usize = 32 * 1024 * 1024;

/// Target raw uncompressed byte size for a sealed OpLog segment before rotating to a new segment.
/// Strictly below `MAX_DECOMPRESSED_OPLOG_SEGMENT_BYTES` so multi-op batches always seal into
/// consumer-readable segments.
pub const TARGET_RAW_OPLOG_SEGMENT_BYTES: usize = 16 * 1024 * 1024;

/// Maximum decompressed bytes allowed for a single sealed OpLog segment (`.seg.zst`).
pub const MAX_DECOMPRESSED_OPLOG_SEGMENT_BYTES: usize = 64 * 1024 * 1024;

/// Default maximum remote segment upload size in MiB shared across Git and OpenDAL remotes.
pub const DEFAULT_MAX_REMOTE_SEGMENT_MB: u64 = 10;

/// Default maximum compressed wire size (bytes) accepted by remote segment uploads.
pub const DEFAULT_MAX_WIRE_OPLOG_SEGMENT_BYTES: usize =
    (DEFAULT_MAX_REMOTE_SEGMENT_MB as usize) * 1024 * 1024;

/// Maximum compressed byte size targeted by local multi-op OpLog sealing so sealed segments stay
/// safely below `DEFAULT_MAX_WIRE_OPLOG_SEGMENT_BYTES` even after encryption envelope framing.
pub const MAX_SEALED_OPLOG_SEGMENT_COMPRESSED_BYTES: usize =
    DEFAULT_MAX_WIRE_OPLOG_SEGMENT_BYTES - (64 * 1024);

/// Compute the effective compressed byte ceiling for local multi-op OpLog sealing from the
/// configured `sync.git.max_segment_mb` (`P2-06`), reserving 64 KiB for encryption envelope
/// framing while capping at `MAX_SEALED_OPLOG_SEGMENT_COMPRESSED_BYTES`.
pub fn effective_max_sealed_oplog_compressed_bytes(max_segment_mb: u64) -> usize {
    let headroom = 64 * 1024;
    let wire_bytes = (max_segment_mb.max(1) as usize).saturating_mul(1024 * 1024);
    wire_bytes
        .saturating_sub(headroom)
        .min(MAX_SEALED_OPLOG_SEGMENT_COMPRESSED_BYTES)
        .max(headroom)
}

/// Single authoritative producer–consumer persistence budget derived from `sync.git.max_segment_mb`
/// (`P1-01`). Shared by pre-commit WAL/snapshot validation, WAL sealing, streaming snapshot chunk
/// compression, and remote upload checks so any committed operation is guaranteed sealable and
/// snapshot-publishable under the same active configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PersistenceBudget {
    pub max_oplog_raw_bytes: usize,
    pub max_oplog_compressed_bytes: usize,
    pub target_snapshot_raw_bytes: usize,
    pub max_snapshot_raw_bytes: usize,
    pub max_snapshot_compressed_bytes: usize,
}

impl PersistenceBudget {
    pub fn from_max_segment_mb(max_segment_mb: u64) -> Self {
        let compressed_cap = effective_max_sealed_oplog_compressed_bytes(max_segment_mb);
        Self {
            max_oplog_raw_bytes: MAX_DECOMPRESSED_OPLOG_SEGMENT_BYTES,
            max_oplog_compressed_bytes: compressed_cap,
            target_snapshot_raw_bytes: MAX_RAW_SNAPSHOT_CHUNK_BYTES,
            max_snapshot_raw_bytes: MAX_DECOMPRESSED_SNAPSHOT_CHUNK_BYTES,
            max_snapshot_compressed_bytes: compressed_cap,
        }
    }

    pub fn default_budget() -> Self {
        Self::from_max_segment_mb(DEFAULT_MAX_REMOTE_SEGMENT_MB)
    }

    pub fn with_compressed_limit(max_compressed_bytes: usize) -> Self {
        let cap = max_compressed_bytes.max(64 * 1024);
        Self {
            max_oplog_raw_bytes: MAX_DECOMPRESSED_OPLOG_SEGMENT_BYTES,
            max_oplog_compressed_bytes: cap,
            target_snapshot_raw_bytes: MAX_RAW_SNAPSHOT_CHUNK_BYTES,
            max_snapshot_raw_bytes: MAX_DECOMPRESSED_SNAPSHOT_CHUNK_BYTES,
            max_snapshot_compressed_bytes: cap,
        }
    }
}

/// Maximum decompressed bytes allowed for a single archived Layer 0 transcript chunk (`.jsonl.zst`).
pub const MAX_DECOMPRESSED_TRANSCRIPT_CHUNK_BYTES: usize = 32 * 1024 * 1024;

/// Maximum decompressed bytes allowed for a portable config export/import bundle.
pub const MAX_DECOMPRESSED_CONFIG_BUNDLE_BYTES: usize = 8 * 1024 * 1024;

/// Maximum decompressed bytes allowed for a crystallized table JSON snapshot (`.json.zst`).
pub const MAX_DECOMPRESSED_TABLE_SNAPSHOT_BYTES: usize = 64 * 1024 * 1024;

/// Maximum byte size for a single View JSON specification.
pub const MAX_VIEW_SPEC_BYTES: usize = 128 * 1024;

/// Maximum byte size for a single file inside a Skill bundle.
pub const MAX_SKILL_FILE_BYTES: u64 = 512 * 1024;

/// Maximum aggregate text byte size for a portable Skill bundle.
pub const MAX_SKILL_BUNDLE_BYTES: usize = 4 * 1024 * 1024;

/// Maximum Markdown note size accepted during Vault import.
pub const VAULT_MAX_MARKDOWN_BYTES: u64 = 2 * 1024 * 1024;

/// Maximum raw byte size of a single Todo image attachment.
pub const MAX_TODO_IMAGE_BYTES: usize = 10 * 1024 * 1024;

/// Maximum daemon log file size before rotation.
pub const MAX_DAEMON_LOG_BYTES: u64 = 5 * 1024 * 1024;

/// Bounded ZSTD compression enforcing the exact same `max_bytes` ceiling as `zstd_decode_bounded`.
/// Fails closed before emitting any persistent object that the consumer read path would reject.
pub fn zstd_encode_bounded(
    raw: &[u8],
    max_bytes: usize,
    level: i32,
    label: &str,
) -> Result<Vec<u8>> {
    if raw.len() > max_bytes {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            format!(
                "{} raw payload ({} bytes) exceeded hard limit of {} bytes",
                label,
                raw.len(),
                max_bytes
            ),
        ));
    }
    zstd::encode_all(raw, level)
}

/// Streaming ZSTD decompression with a hard output ceiling (`max_bytes`) to prevent
/// decompression bombs and unbounded heap growth. Reads at most `max_bytes + 1` bytes
/// and fails closed with `ErrorKind::InvalidData` if the stream exceeds `max_bytes`.
pub fn zstd_decode_bounded(compressed: &[u8], max_bytes: usize, label: &str) -> Result<Vec<u8>> {
    let decoder = zstd::stream::read::Decoder::new(compressed)?;
    let limit = (max_bytes as u64).saturating_add(1);
    let mut out = Vec::new();
    decoder.take(limit).read_to_end(&mut out)?;
    if out.len() > max_bytes {
        return Err(Error::new(
            ErrorKind::InvalidData,
            format!(
                "{} decompressed payload exceeded hard limit of {} bytes",
                label, max_bytes
            ),
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resource_budget_algebraic_invariants_hold() {
        const {
            assert!(MAX_RAW_SNAPSHOT_CHUNK_BYTES > 0);
            assert!(MAX_DECOMPRESSED_SNAPSHOT_CHUNK_BYTES >= MAX_RAW_SNAPSHOT_CHUNK_BYTES * 2);
            assert!(MAX_DECOMPRESSED_OPLOG_SEGMENT_BYTES >= TARGET_RAW_OPLOG_SEGMENT_BYTES * 2);
            assert!(TARGET_RAW_OPLOG_SEGMENT_BYTES >= MAX_RAW_SNAPSHOT_CHUNK_BYTES);
            assert!(DEFAULT_MAX_WIRE_OPLOG_SEGMENT_BYTES > MAX_SEALED_OPLOG_SEGMENT_COMPRESSED_BYTES);
            assert!(MAX_SEALED_OPLOG_SEGMENT_COMPRESSED_BYTES >= 1024 * 1024);
            assert!(MAX_DECOMPRESSED_OPLOG_SEGMENT_BYTES >= MAX_RAW_SNAPSHOT_CHUNK_BYTES);
            assert!(MAX_DECOMPRESSED_TRANSCRIPT_CHUNK_BYTES >= MAX_RAW_SNAPSHOT_CHUNK_BYTES);
            assert!(MAX_DECOMPRESSED_CONFIG_BUNDLE_BYTES >= 1024 * 1024);
            assert!(MAX_DECOMPRESSED_TABLE_SNAPSHOT_BYTES >= MAX_RAW_SNAPSHOT_CHUNK_BYTES);
            assert!(MAX_SKILL_BUNDLE_BYTES as u64 >= MAX_SKILL_FILE_BYTES);
            assert!(MAX_VIEW_SPEC_BYTES > 0);
            assert!(VAULT_MAX_MARKDOWN_BYTES > 0);
            assert!(MAX_TODO_IMAGE_BYTES > 0);
            assert!(MAX_DAEMON_LOG_BYTES > 0);
        }
        assert_eq!(
            effective_max_sealed_oplog_compressed_bytes(1),
            1024 * 1024 - 64 * 1024
        );
        assert_eq!(
            effective_max_sealed_oplog_compressed_bytes(2),
            2 * 1024 * 1024 - 64 * 1024
        );
        assert_eq!(
            effective_max_sealed_oplog_compressed_bytes(DEFAULT_MAX_REMOTE_SEGMENT_MB),
            MAX_SEALED_OPLOG_SEGMENT_COMPRESSED_BYTES
        );
        assert_eq!(
            effective_max_sealed_oplog_compressed_bytes(64),
            MAX_SEALED_OPLOG_SEGMENT_COMPRESSED_BYTES
        );
    }

    #[test]
    fn zstd_encode_and_decode_bounded_enforce_symmetric_limit() {
        let exact = vec![b'x'; 2048];
        let z_exact = zstd_encode_bounded(&exact, 2048, 3, "exact_test").unwrap();
        let decoded = zstd_decode_bounded(&z_exact, 2048, "exact_test").unwrap();
        assert_eq!(decoded, exact);

        let too_big = vec![b'x'; 2049];
        let enc_err = zstd_encode_bounded(&too_big, 2048, 3, "oversize_test").unwrap_err();
        assert_eq!(enc_err.kind(), ErrorKind::InvalidInput);
        assert!(enc_err.to_string().contains("exceeded hard limit of 2048 bytes"));

        // Highly compressible 256 KiB payload (~30 bytes compressed) MUST fail closed at 1 KiB cap
        let bomb_plain = vec![0u8; 256 * 1024];
        let z_bomb = zstd::encode_all(bomb_plain.as_slice(), 3).unwrap();
        assert!(z_bomb.len() < 128);
        let err = zstd_decode_bounded(&z_bomb, 1024, "bomb_test").unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidData);
        assert!(err.to_string().contains("exceeded hard limit of 1024 bytes"));

        // Invalid ZSTD frame fails cleanly
        assert!(zstd_decode_bounded(b"not-valid-zstd-frame", 1024, "corrupt").is_err());
    }
}
