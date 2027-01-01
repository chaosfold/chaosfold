//! Bounded spill-aware bootstrap tail staging (`SEAM_01`).
//!
//! Keeps downloaded remote OpLog tail segments strictly outside `store/ops/` during snapshot
//! bootstrap until `snapshots/latest.json` is durably activated under `Store::writer`.

use crate::oplog::{LocalSegmentRef, OpLogManager};
use crate::replica::atomic_write_bytes;
use anyhow::Result;
use kernel_core::ops::OpEnvelope;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Spill staged raw segment bytes to `store/tmp/` once aggregate in-memory bytes exceed 16 MiB.
const STAGED_TAIL_SPILL_THRESHOLD_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug)]
enum StagedTailPayload {
    InMemory(Vec<u8>),
    SpilledFile(PathBuf),
}

#[derive(Debug)]
pub struct StagedTailEntry {
    pub replica_id: String,
    pub filename: String,
    pub byte_size: u64,
    blake3_hex: String,
    payload: StagedTailPayload,
}

impl StagedTailEntry {
    pub fn key(&self) -> String {
        format!("{}/{}", self.replica_id, self.filename)
    }

    pub fn read_bytes(&self) -> Result<Vec<u8>> {
        match &self.payload {
            StagedTailPayload::InMemory(bytes) => Ok(bytes.clone()),
            StagedTailPayload::SpilledFile(path) => {
                let bytes = match fs::read(path) {
                    Ok(b) => b,
                    Err(err) => {
                        return Err(anyhow::anyhow!(
                            "read spilled staged tail '{}': {err}",
                            path.display()
                        ));
                    }
                };
                if bytes.len() as u64 != self.byte_size
                    || blake3::hash(&bytes).to_hex().as_str() != self.blake3_hex
                {
                    return Err(anyhow::anyhow!(
                        "spilled staged tail '{}' integrity mismatch (expected {} bytes, blake3 {})",
                        self.key(),
                        self.byte_size,
                        self.blake3_hex
                    ));
                }
                Ok(bytes)
            }
        }
    }

    pub fn decode_ops(&self) -> Result<Vec<OpEnvelope>> {
        let bytes = self.read_bytes()?;
        OpLogManager::decode_and_validate_compressed_segment(&bytes, &self.key())
    }

    /// Atomically publish this staged tail into `store/ops/<replica_id>/<filename>`.
    pub fn publish_to_ops(&self, store_dir: &Path) -> Result<PathBuf> {
        let target_dir = store_dir.join("ops").join(&self.replica_id);
        fs::create_dir_all(&target_dir)?;
        let target_path = target_dir.join(&self.filename);
        let bytes = self.read_bytes()?;
        atomic_write_bytes(&target_path, &bytes)?;
        Ok(target_path)
    }
}

/// RAII staging container for validated remote tail segments downloaded during snapshot bootstrap.
/// Automatically removes any temporary spill directory under `store/tmp/` on drop.
#[derive(Debug)]
pub struct StagedTailBag {
    store_dir: PathBuf,
    spill_dir: Option<PathBuf>,
    entries: Vec<StagedTailEntry>,
    in_mem_bytes: usize,
    spill_threshold_bytes: usize,
}

impl StagedTailBag {
    pub fn new(store_dir: PathBuf) -> Self {
        Self::with_spill_threshold(store_dir, STAGED_TAIL_SPILL_THRESHOLD_BYTES)
    }

    pub fn with_spill_threshold(store_dir: PathBuf, spill_threshold_bytes: usize) -> Self {
        Self {
            store_dir,
            spill_dir: None,
            entries: Vec::new(),
            in_mem_bytes: 0,
            spill_threshold_bytes,
        }
    }

    pub fn push(&mut self, replica_id: String, filename: String, plain_zst: Vec<u8>) -> Result<()> {
        let byte_size = plain_zst.len() as u64;
        let blake3_hex = blake3::hash(&plain_zst).to_hex().to_string();
        let payload = if self.in_mem_bytes.saturating_add(plain_zst.len())
            <= self.spill_threshold_bytes
        {
            self.in_mem_bytes += plain_zst.len();
            StagedTailPayload::InMemory(plain_zst)
        } else {
            let dir = match self.spill_dir.as_ref() {
                Some(d) => d.clone(),
                None => {
                    let d = self
                        .store_dir
                        .join("tmp")
                        .join(format!("bootstrap-{}", ulid::Ulid::new()));
                    fs::create_dir_all(&d)?;
                    self.spill_dir = Some(d.clone());
                    d
                }
            };
            let spill_path = dir.join(format!("{:06}_{}", self.entries.len(), filename));
            atomic_write_bytes(&spill_path, &plain_zst)?;
            StagedTailPayload::SpilledFile(spill_path)
        };
        self.entries.push(StagedTailEntry {
            replica_id,
            filename,
            byte_size,
            blake3_hex,
            payload,
        });
        Ok(())
    }

    pub fn entries(&self) -> &[StagedTailEntry] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl Drop for StagedTailBag {
    fn drop(&mut self) {
        if let Some(ref dir) = self.spill_dir {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

/// Best-effort cleanup of abandoned `store/tmp/bootstrap-*` staging directories left behind
/// by prior abrupt process termination; MUST only run after acquiring `StorageWriterLock`.
pub(super) fn cleanup_abandoned_bootstrap_dirs(store_dir: &Path) {
    let tmp_dir = store_dir.join("tmp");
    let Ok(entries) = fs::read_dir(&tmp_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let path = entry.path();
        if path.is_dir() && name.to_string_lossy().starts_with("bootstrap-") {
            let _ = fs::remove_dir_all(&path);
        }
    }
}

/// Convert staged tail entries not already on disk into synthetic `LocalSegmentRef`s carrying
/// their final logical `store/ops/<replica_id>/<filename>` path for contiguous partitioning.
pub(super) fn staged_refs_excluding_existing(
    store_dir: &Path,
    existing_on_disk: &[LocalSegmentRef],
    staged_tails: &[StagedTailEntry],
) -> Vec<(LocalSegmentRef, usize)> {
    let disk_keys: HashSet<(&str, &str)> = existing_on_disk
        .iter()
        .map(|s| (s.replica_id.as_str(), s.filename.as_str()))
        .collect();
    let mut seen_staged: HashSet<(&str, &str)> = HashSet::new();
    let mut out = Vec::new();
    for (idx, entry) in staged_tails.iter().enumerate() {
        let pair = (entry.replica_id.as_str(), entry.filename.as_str());
        if disk_keys.contains(&pair) || !seen_staged.insert(pair) {
            continue;
        }
        let logical_path = store_dir
            .join("ops")
            .join(&entry.replica_id)
            .join(&entry.filename);
        out.push((
            LocalSegmentRef {
                replica_id: entry.replica_id.clone(),
                filename: entry.filename.clone(),
                path: logical_path,
                byte_size: entry.byte_size,
            },
            idx,
        ));
    }
    out
}

/// Read ops from a list of `LocalSegmentRef`s where each ref may reside either on disk or in
/// `staged_tails` (matched via exact `(replica_id, filename)` key).
pub(super) fn read_combined_segments(
    refs: &[LocalSegmentRef],
    staged_tails: &[StagedTailEntry],
) -> Result<Vec<OpEnvelope>> {
    let mut staged_by_key = std::collections::HashMap::with_capacity(staged_tails.len());
    for entry in staged_tails {
        staged_by_key.entry((entry.replica_id.as_str(), entry.filename.as_str())).or_insert(entry);
    }
    let mut disk_paths = Vec::new();
    let mut ops = Vec::new();
    for seg in refs {
        if seg.path.exists() {
            disk_paths.push(seg.path.clone());
        } else if let Some(entry) = staged_by_key.get(&(seg.replica_id.as_str(), seg.filename.as_str())) {
            ops.extend(entry.decode_ops()?);
        } else {
            disk_paths.push(seg.path.clone());
        }
    }
    if !disk_paths.is_empty() {
        ops.extend(OpLogManager::read_segments(&disk_paths)?);
    }
    Ok(ops)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;
    use kernel_core::models::now_utc_rfc3339;
    use kernel_core::ops::{ActorRef, OpPayload};
    use tempfile::tempdir;

    #[test]
    fn staged_tail_bag_spills_past_threshold_reads_publishes_and_cleans_up_on_drop() {
        let src_dir = tempdir().unwrap();
        let src = Store::open(src_dir.path()).unwrap();
        src.commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::TimelineAppend {
                id: "tml_stage_1".into(),
                workstream_id: None,
                todo_id: None,
                kind: "note".into(),
                summary: "first staged tail".into(),
                details: String::new(),
                files: vec![],
                commit_sha: String::new(),
                metadata: serde_json::json!({}),
                timestamp: now_utc_rfc3339(),
            }],
        )
        .unwrap();
        let seg1_path = src.seal_wal().unwrap().unwrap();
        let seg1_rep = seg1_path.parent().unwrap().file_name().unwrap().to_string_lossy().to_string();
        let seg1_name = seg1_path.file_name().unwrap().to_string_lossy().to_string();
        let bytes1 = fs::read(&seg1_path).unwrap();

        src.commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::TimelineAppend {
                id: "tml_stage_2".into(),
                workstream_id: None,
                todo_id: None,
                kind: "note".into(),
                summary: "second staged tail spilled".into(),
                details: String::new(),
                files: vec![],
                commit_sha: String::new(),
                metadata: serde_json::json!({}),
                timestamp: now_utc_rfc3339(),
            }],
        )
        .unwrap();
        let seg2_path = src.seal_wal().unwrap().unwrap();
        let seg2_rep = seg2_path.parent().unwrap().file_name().unwrap().to_string_lossy().to_string();
        let seg2_name = seg2_path.file_name().unwrap().to_string_lossy().to_string();
        let bytes2 = fs::read(&seg2_path).unwrap();

        let dst_dir = tempdir().unwrap();
        let dst_store_dir = dst_dir.path().join("store");
        fs::create_dir_all(&dst_store_dir).unwrap();

        // Default constructor smoke + spill threshold forcing seg2 onto disk
        let default_bag = StagedTailBag::new(dst_store_dir.clone());
        assert!(default_bag.is_empty());
        assert_eq!(default_bag.len(), 0);
        drop(default_bag);

        let mut bag = StagedTailBag::with_spill_threshold(dst_store_dir.clone(), bytes1.len());
        assert!(bag.is_empty());
        bag.push(seg1_rep.clone(), seg1_name.clone(), bytes1.clone())
            .unwrap();
        bag.push(seg2_rep.clone(), seg2_name.clone(), bytes2.clone())
            .unwrap();
        // Duplicate of seg2 forces second spill into already-created spill_dir
        bag.push(seg2_rep.clone(), seg2_name.clone(), bytes2.clone())
            .unwrap();
        assert!(!bag.is_empty());
        assert_eq!(bag.len(), 3);
        let spill_dir = bag.spill_dir.clone().expect("second entry must spill to disk");
        assert!(spill_dir.exists());

        // Verify both InMemory and SpilledFile entries decode identically
        assert_eq!(bag.entries()[0].key(), format!("{}/{}", seg1_rep, seg1_name));
        assert_eq!(bag.entries()[0].read_bytes().unwrap(), bytes1);
        assert_eq!(bag.entries()[1].read_bytes().unwrap(), bytes2);
        assert_eq!(bag.entries()[0].decode_ops().unwrap().len(), 1);
        assert_eq!(bag.entries()[1].decode_ops().unwrap().len(), 1);

        // Publish seg1 onto disk; staged_refs_excluding_existing must skip on-disk seg1 & duplicate seg2
        let published1 = bag.entries()[0].publish_to_ops(&dst_store_dir).unwrap();
        assert!(published1.exists());
        let on_disk = OpLogManager::list_sealed_segments(&dst_store_dir).unwrap();
        assert_eq!(on_disk.len(), 1);
        let staged_refs = staged_refs_excluding_existing(&dst_store_dir, &on_disk, bag.entries());
        assert_eq!(staged_refs.len(), 1);
        assert_eq!(staged_refs[0].0.filename, seg2_name);
        assert_eq!(staged_refs[0].1, 1);

        // Combined read mixes on-disk seg1 + spilled staged seg2
        let mut combined = on_disk.clone();
        combined.push(staged_refs[0].0.clone());
        let ops = read_combined_segments(&combined, bag.entries()).unwrap();
        assert_eq!(ops.len(), 2);

        // Publish spilled seg2 onto disk and confirm exact bytes
        let published2 = bag.entries()[1].publish_to_ops(&dst_store_dir).unwrap();
        assert_eq!(fs::read(&published2).unwrap(), bytes2);

        // Tampering with spilled file on disk MUST fail integrity check on read/publish
        if let StagedTailPayload::SpilledFile(ref spill_path) = bag.entries()[1].payload {
            fs::write(spill_path, b"corrupted").unwrap();
        } else {
            panic!("expected SpilledFile payload");
        }
        assert!(
            bag.entries()[1].read_bytes().is_err(),
            "corrupted spilled tail must fail blake3/size integrity check"
        );
        if let StagedTailPayload::SpilledFile(ref spill_path) = bag.entries()[1].payload {
            fs::remove_file(spill_path).unwrap();
        }
        assert!(
            bag.entries()[1].read_bytes().is_err(),
            "missing spilled tail file must return an error"
        );

        // Drop cleans up temporary spill directory automatically
        drop(bag);
        assert!(!spill_dir.exists());

        // Startup cleanup reclaims abandoned `bootstrap-*` dirs while leaving unrelated tmp entries
        let abandoned = dst_store_dir.join("tmp").join("bootstrap-01ABANDONED");
        let keep_dir = dst_store_dir.join("tmp").join("other-keep");
        fs::create_dir_all(&abandoned).unwrap();
        fs::write(abandoned.join("stale.seg.zst"), b"stale").unwrap();
        fs::create_dir_all(&keep_dir).unwrap();
        cleanup_abandoned_bootstrap_dirs(&dst_store_dir);
        assert!(!abandoned.exists());
        assert!(keep_dir.exists());
    }
}
