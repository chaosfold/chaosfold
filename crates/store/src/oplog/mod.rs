mod wal;

use crate::replica::{atomic_write_bytes, atomic_write_json};
use crate::snapshot::SnapshotManager;
use anyhow::{anyhow, Context, Result};
use kernel_core::ops::OpEnvelope;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
pub(crate) use wal::WalUncertainRollbackError;
use wal::{encode_wal_batch_line, recover_and_read_wal, write_and_sync_or_truncate};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SealState {
    pub replica_id: String,
    pub last_sealed_seq: u64,
    pub last_sealed_op_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalSegmentRef {
    pub replica_id: String,
    pub filename: String,
    pub path: PathBuf,
    pub byte_size: u64,
}

pub struct OpLogManager {
    store_dir: PathBuf,
    ops_dir: PathBuf,
    replica_id: String,
    wal_path: PathBuf,
    seal_state_path: PathBuf,
    wal_op_count: usize,
    wal_raw_bytes: usize,
    max_sealed_compressed_bytes: usize,
}

struct JsonByteCounter(usize);

impl Write for JsonByteCounter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.saturating_add(buf.len());
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Partition and ZSTD-compress `OpEnvelope` JSONL payloads so every sealed segment satisfies both
/// the consumer `hard_max_raw_bytes` decompression ceiling and the remote `max_compressed_bytes`
/// wire upload ceiling (splitting any multi-op segment whose compressed size exceeds the budget).
pub fn encode_oplog_segments_bounded(
    ops: &[OpEnvelope],
    target_raw_bytes: usize,
    hard_max_raw_bytes: usize,
    max_compressed_bytes: usize,
) -> Result<Vec<(Vec<u8>, String)>> {
    let mut lines: Vec<(String, String)> = Vec::with_capacity(ops.len());
    for op in ops {
        let mut line = serde_json::to_string(op)?;
        line.push('\n');
        if line.len() > hard_max_raw_bytes {
            return Err(anyhow!(
                "single oplog operation {} ({} bytes) exceeds hard segment limit of {} bytes",
                op.op_id,
                line.len(),
                hard_max_raw_bytes
            ));
        }
        lines.push((line, op.op_id.clone()));
    }
    let mut raw_ranges: Vec<(usize, usize)> = Vec::new();
    let mut start = 0usize;
    let mut cur_bytes = 0usize;
    for (idx, (line, _)) in lines.iter().enumerate() {
        if idx > start && cur_bytes.saturating_add(line.len()) > target_raw_bytes {
            raw_ranges.push((start, idx));
            start = idx;
            cur_bytes = 0;
        }
        cur_bytes = cur_bytes.saturating_add(line.len());
    }
    if start < lines.len() {
        raw_ranges.push((start, lines.len()));
    }
    let mut stack: Vec<(usize, usize)> = raw_ranges.into_iter().rev().collect();
    let mut out = Vec::new();
    while let Some((lo, hi)) = stack.pop() {
        let total_raw: usize = lines[lo..hi].iter().map(|(l, _)| l.len()).sum();
        let mut joined = String::with_capacity(total_raw);
        for (l, _) in &lines[lo..hi] {
            joined.push_str(l);
        }
        let compressed = kernel_core::limits::zstd_encode_bounded(
            joined.as_bytes(),
            hard_max_raw_bytes,
            3,
            "oplog segment",
        )
        .context("zstd compress segment")?;
        if compressed.len() > max_compressed_bytes {
            if hi - lo > 1 {
                let mid = lo + (hi - lo) / 2;
                stack.push((mid, hi));
                stack.push((lo, mid));
                continue;
            }
            return Err(anyhow!(
                "single oplog operation {} ({} compressed bytes) exceeds hard sealed segment limit of {} bytes",
                lines[lo].1,
                compressed.len(),
                max_compressed_bytes
            ));
        }
        out.push((compressed, lines[hi - 1].1.clone()));
    }
    Ok(out)
}

/// Partition serialized `OpEnvelope` JSONL lines into segment payloads guaranteed to stay within
/// the consumer's `hard_max_bytes` decompression ceiling, rotating cleanly at `target_bytes`.
pub fn partition_oplog_jsonl_chunks(
    ops: &[OpEnvelope],
    target_bytes: usize,
    hard_max_bytes: usize,
) -> Result<Vec<(String, String)>> {
    let mut chunks = Vec::new();
    let mut cur = String::new();
    let mut cur_last_op_id = String::new();
    for op in ops {
        let line = serde_json::to_string(op)?;
        let line_bytes = line.len() + 1;
        if line_bytes > hard_max_bytes {
            return Err(anyhow!(
                "single oplog operation {} ({} bytes) exceeds hard segment limit of {} bytes",
                op.op_id,
                line_bytes,
                hard_max_bytes
            ));
        }
        if !cur.is_empty() && cur.len() + line_bytes > target_bytes {
            chunks.push((std::mem::take(&mut cur), std::mem::take(&mut cur_last_op_id)));
        }
        cur.push_str(&line);
        cur.push('\n');
        cur_last_op_id = op.op_id.clone();
    }
    if !cur.is_empty() {
        chunks.push((cur, cur_last_op_id));
    }
    Ok(chunks)
}

impl OpLogManager {
    pub fn open(store_dir: &Path, replica_id: String) -> Result<Self> {
        Self::open_with_rotation(store_dir, replica_id, false)
    }

    pub fn open_with_rotation(
        store_dir: &Path,
        replica_id: String,
        rotated: bool,
    ) -> Result<Self> {
        let ops_dir = store_dir.join("ops");
        fs::create_dir_all(ops_dir.join(&replica_id))?;
        let wal_path = ops_dir.join("current.wal");
        let seal_state_path = ops_dir.join("seal.state.json");
        if rotated {
            let fresh = SealState {
                replica_id: replica_id.clone(),
                last_sealed_seq: 0,
                last_sealed_op_id: None,
            };
            atomic_write_json(&seal_state_path, &fresh)?;
        }
        let wal_op_count = if wal_path.exists() {
            recover_and_read_wal(&wal_path, true)?.0.len()
        } else {
            kernel_core::atomic_fs::atomic_write_bytes(&wal_path, b"")?;
            0
        };
        let wal_raw_bytes = if wal_op_count > 0 {
            fs::metadata(&wal_path).map(|m| m.len() as usize).unwrap_or(0)
        } else {
            0
        };
        Ok(Self {
            store_dir: store_dir.to_path_buf(),
            ops_dir,
            replica_id,
            wal_path,
            seal_state_path,
            wal_op_count,
            wal_raw_bytes,
            max_sealed_compressed_bytes:
                kernel_core::limits::MAX_SEALED_OPLOG_SEGMENT_COMPRESSED_BYTES,
        })
    }

    pub fn wal_op_count(&self) -> usize {
        self.wal_op_count
    }

    pub fn wal_raw_bytes(&self) -> usize {
        self.wal_raw_bytes
    }

    /// Fast pre-sanitization byte-budget check for a raw `OpPayload` so oversized single operations
    /// fail closed before running SecretGuard regexes or touching SQLite/WAL.
    pub fn validate_payload_fits_segment_budget(payload: &kernel_core::ops::OpPayload) -> Result<()> {
        let max_bytes = kernel_core::limits::MAX_DECOMPRESSED_OPLOG_SEGMENT_BYTES;
        let mut counter = JsonByteCounter(0);
        serde_json::to_writer(&mut counter, payload)?;
        if counter.0 >= max_bytes {
            return Err(anyhow!(
                "single oplog payload ({} bytes) exceeds hard segment limit of {} bytes",
                counter.0,
                max_bytes
            ));
        }
        Ok(())
    }

    /// Pre-commit verification ensuring every envelope can be sealed under the active
    /// `PersistenceBudget` raw and compressed ceilings (`P1-01`).
    pub fn validate_envelopes_fit_segment_budget_for(
        ops: &[OpEnvelope],
        budget: kernel_core::limits::PersistenceBudget,
    ) -> Result<()> {
        let max_raw = budget.max_oplog_raw_bytes;
        let max_compressed = budget.max_oplog_compressed_bytes;
        let compress_check_threshold = max_compressed.saturating_sub(4096);
        for op in ops {
            let mut counter = JsonByteCounter(0);
            serde_json::to_writer(&mut counter, op)?;
            let line_bytes = counter.0.saturating_add(1);
            if line_bytes > max_raw {
                return Err(anyhow!(
                    "single oplog operation {} ({} bytes) exceeds hard segment limit of {} bytes",
                    op.op_id,
                    line_bytes,
                    max_raw
                ));
            }
            if line_bytes >= compress_check_threshold {
                let mut line = serde_json::to_string(op)?;
                line.push('\n');
                let compressed = kernel_core::limits::zstd_encode_bounded(
                    line.as_bytes(),
                    max_raw,
                    3,
                    "oplog segment",
                )?;
                if compressed.len() > max_compressed {
                    return Err(anyhow!(
                        "single oplog operation {} ({} compressed bytes) exceeds hard sealed segment limit of {} bytes",
                        op.op_id,
                        compressed.len(),
                        max_compressed
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn validate_envelopes_fit_segment_budget(ops: &[OpEnvelope]) -> Result<()> {
        Self::validate_envelopes_fit_segment_budget_for(
            ops,
            kernel_core::limits::PersistenceBudget::default_budget(),
        )
    }

    pub fn set_replica_id(&mut self, new_replica_id: String) -> Result<()> {
        self.adopt_rotated_replica(new_replica_id, 0, None)
    }

    pub fn adopt_rotated_replica(
        &mut self,
        new_replica_id: String,
        last_sealed_seq: u64,
        last_sealed_op_id: Option<String>,
    ) -> Result<()> {
        fs::create_dir_all(self.ops_dir.join(&new_replica_id))?;
        self.replica_id = new_replica_id.clone();
        let state = SealState {
            replica_id: new_replica_id,
            last_sealed_seq,
            last_sealed_op_id,
        };
        atomic_write_json(&self.seal_state_path, &state)?;
        Ok(())
    }

    pub fn append(&mut self, op: &OpEnvelope) -> Result<()> {
        let budget =
            kernel_core::limits::PersistenceBudget::with_compressed_limit(self.max_sealed_compressed_bytes);
        Self::validate_envelopes_fit_segment_budget_for(std::slice::from_ref(op), budget)?;
        let mut line = serde_json::to_string(op)?;
        line.push('\n');
        self.append_wal_line(line.as_bytes())?;
        self.wal_op_count += 1;
        self.wal_raw_bytes = self.wal_raw_bytes.saturating_add(line.len());
        Ok(())
    }

    pub fn append_batch(&mut self, ops: &[OpEnvelope]) -> Result<()> {
        if ops.is_empty() {
            return Ok(());
        }
        if ops.len() == 1 {
            return self.append(&ops[0]);
        }
        let budget =
            kernel_core::limits::PersistenceBudget::with_compressed_limit(self.max_sealed_compressed_bytes);
        Self::validate_envelopes_fit_segment_budget_for(ops, budget)?;
        let line = encode_wal_batch_line(ops)?;
        self.append_wal_line(line.as_bytes())?;
        self.wal_op_count += ops.len();
        self.wal_raw_bytes = self.wal_raw_bytes.saturating_add(line.len());
        Ok(())
    }

    fn append_wal_line(&self, line: &[u8]) -> Result<()> {
        let existed = self.wal_path.exists();
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .append(true)
            .open(&self.wal_path)?;
        let orig_len = file.metadata()?.len();
        write_and_sync_or_truncate(&mut file, orig_len, line, &mut |f, b| f.write_all(b))?;
        if !existed {
            kernel_core::atomic_fs::sync_parent_dir(&self.wal_path)?;
        }
        Ok(())
    }

    /// Compress and atomically seal an explicit slice of `OpEnvelope`s into one or more
    /// consumer-readable segments under `ops/<replica_id>/<seq:06>-<blake3_16>.seg.zst`,
    /// splitting cleanly at `TARGET_RAW_OPLOG_SEGMENT_BYTES` and enforcing `max_compressed_bytes`.
    pub fn seal_envelopes_multi_with_limit(
        &mut self,
        ops: &[OpEnvelope],
        max_compressed_bytes: usize,
    ) -> Result<Vec<PathBuf>> {
        if ops.is_empty() {
            return Ok(Vec::new());
        }
        let chunks = encode_oplog_segments_bounded(
            ops,
            kernel_core::limits::TARGET_RAW_OPLOG_SEGMENT_BYTES,
            kernel_core::limits::MAX_DECOMPRESSED_OPLOG_SEGMENT_BYTES,
            max_compressed_bytes,
        )?;
        let mut state = self.load_seal_state()?;
        let rep_dir = self.ops_dir.join(&self.replica_id);
        fs::create_dir_all(&rep_dir)?;
        let rep_floor = self.monotonic_seq_floor(&rep_dir, 0)?;
        if state.replica_id != self.replica_id {
            state = SealState {
                replica_id: self.replica_id.clone(),
                last_sealed_seq: 0,
                last_sealed_op_id: None,
            };
        }
        let mut next_seq = rep_floor.max(state.last_sealed_seq) + 1;
        let mut sealed_paths = Vec::with_capacity(chunks.len());
        for (compressed, last_op_id) in chunks {
            let hash16 = blake3::hash(&compressed).to_hex()[..16].to_string();
            let seg_path = rep_dir.join(format!("{:06}-{}.seg.zst", next_seq, hash16));
            atomic_write_bytes(&seg_path, &compressed)?;
            state.last_sealed_seq = next_seq;
            state.last_sealed_op_id = Some(last_op_id);
            atomic_write_json(&self.seal_state_path, &state)?;
            sealed_paths.push(seg_path);
            next_seq += 1;
        }
        Ok(sealed_paths)
    }

    pub fn set_max_sealed_compressed_bytes(&mut self, max_compressed_bytes: usize) {
        self.max_sealed_compressed_bytes = max_compressed_bytes.max(64 * 1024);
    }

    pub fn seal_envelopes_multi(&mut self, ops: &[OpEnvelope]) -> Result<Vec<PathBuf>> {
        self.seal_envelopes_multi_with_limit(ops, self.max_sealed_compressed_bytes)
    }

    /// Crash-safe sealing (`P2-06`): compress `current.wal` into one or more immutable
    /// content-hashed `.seg.zst` segments bounded by both consumer decompression and configured
    /// `max_sealed_compressed_bytes` ceilings, persist `seal.state.json`, then truncate WAL.
    pub fn seal_wal_multi(&mut self) -> Result<Vec<PathBuf>> {
        if !self.wal_path.exists() {
            return Ok(Vec::new());
        }
        let (ops, _) = recover_and_read_wal(&self.wal_path, true)?;
        if ops.is_empty() {
            self.wal_op_count = 0;
            self.wal_raw_bytes = 0;
            return Ok(Vec::new());
        }
        let seg_paths = self.seal_envelopes_multi(&ops)?;
        let file = OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&self.wal_path)?;
        file.sync_data()?;
        self.wal_op_count = 0;
        self.wal_raw_bytes = 0;
        Ok(seg_paths)
    }

    pub fn seal_wal(&mut self) -> Result<Option<PathBuf>> {
        Ok(self.seal_wal_multi()?.into_iter().last())
    }

    fn monotonic_seq_floor(&self, rep_dir: &Path, persisted_seq: u64) -> Result<u64> {
        let mut floor = persisted_seq;
        for entry in fs::read_dir(rep_dir)? {
            let fname = entry?.file_name().to_string_lossy().to_string();
            floor = floor.max(extract_seq_from_seg_name(&fname).unwrap_or(0));
        }
        if let Some(manifest) = SnapshotManager::load_latest_local_manifest(&self.store_dir)? {
            let cov = crate::frontier::FrontierState::manifest_claimed_seq_for(
                &manifest,
                &self.replica_id,
            );
            floor = floor.max(cov);
        }
        Ok(floor)
    }

    fn load_seal_state(&self) -> Result<SealState> {
        if self.seal_state_path.exists() {
            let raw = fs::read_to_string(&self.seal_state_path)
                .context("read ops/seal.state.json")?;
            let state: SealState =
                serde_json::from_str(&raw).context("parse ops/seal.state.json")?;
            if state.replica_id.is_empty() {
                return Err(anyhow!(
                    "invalid ops/seal.state.json: missing required replica_id"
                ));
            }
            return Ok(state);
        }
        Ok(SealState {
            replica_id: self.replica_id.clone(),
            last_sealed_seq: 0,
            last_sealed_op_id: None,
        })
    }

    /// Read-only preflight verifying `ops/current.wal` (if present) uses the exact supported schema
    /// version before any mutating WAL recovery or projection rebuild runs.
    pub fn preflight_wal_readonly(store_dir: &Path) -> Result<()> {
        let wal_path = store_dir.join("ops").join("current.wal");
        if wal_path.exists() {
            let _ = recover_and_read_wal(&wal_path, false)?;
        }
        Ok(())
    }

    pub fn read_wal_only(store_dir: &Path) -> Result<Vec<OpEnvelope>> {
        let wal_path = store_dir.join("ops").join("current.wal");
        let mut ops = if wal_path.exists() {
            recover_and_read_wal(&wal_path, false)?.0
        } else {
            Vec::new()
        };
        ops.sort_by(|a, b| a.hlc.cmp(&b.hlc).then_with(|| a.op_id.cmp(&b.op_id)));
        Ok(ops)
    }

    pub fn sealed_fingerprint(store_dir: &Path) -> Result<String> {
        let ops_dir = store_dir.join("ops");
        let mut names = Vec::new();
        let snap_latest = store_dir.join("snapshots").join("latest.json");
        if let Ok(raw) = fs::read_to_string(&snap_latest) {
            names.push(format!("snapshot:{}", raw.trim()));
        }
        if ops_dir.exists() {
            for entry in fs::read_dir(&ops_dir)? {
                let path = entry?.path();
                if path.is_dir() {
                    for seg in fs::read_dir(&path)? {
                        let sp = seg?.path();
                        let fname = sp
                            .file_name()
                            .map(|s| s.to_string_lossy().to_string())
                            .unwrap_or_default();
                        if fname.ends_with(".seg.zst") {
                            names.push(sp.to_string_lossy().to_string());
                        }
                    }
                }
            }
        }
        names.sort();
        Ok(blake3::hash(names.join("\n").as_bytes())
            .to_hex()
            .to_string())
    }

    pub fn compute_sealed_frontier(store_dir: &Path) -> Result<BTreeMap<String, u64>> {
        let mut frontier = BTreeMap::new();
        for seg in Self::list_sealed_segments(store_dir)? {
            let Some(seq) = extract_seq_from_seg_name(&seg.filename) else {
                continue;
            };
            let cur = frontier.entry(seg.replica_id).or_insert(0);
            *cur = (*cur).max(seq);
        }
        Ok(frontier)
    }

    pub fn list_uncovered_segments_for_manifest(
        store_dir: &Path,
        manifest: &crate::snapshot::SnapshotManifest,
    ) -> Result<Vec<LocalSegmentRef>> {
        let mut out = Vec::new();
        for seg in Self::list_sealed_segments(store_dir)? {
            if !crate::frontier::FrontierState::is_segment_covered_by_manifest(
                manifest,
                &seg.replica_id,
                &seg.filename,
            ) {
                out.push(seg);
            }
        }
        Ok(out)
    }

    pub fn prune_covered_segments_for_manifest(
        store_dir: &Path,
        manifest: &crate::snapshot::SnapshotManifest,
    ) -> Result<(usize, Vec<String>)> {
        let mut removed = 0usize;
        let mut warnings = Vec::new();
        for seg in Self::list_sealed_segments(store_dir)? {
            if crate::frontier::FrontierState::is_segment_covered_by_manifest(
                manifest,
                &seg.replica_id,
                &seg.filename,
            ) {
                match fs::remove_file(&seg.path) {
                    Ok(()) => removed += 1,
                    Err(err) => {
                        let msg = format!(
                            "failed to remove covered segment {}/{}: {}",
                            seg.replica_id, seg.filename, err
                        );
                        tracing::warn!("{}", msg);
                        warnings.push(msg);
                    }
                }
            }
        }
        Ok((removed, warnings))
    }

    pub fn list_sealed_segments(store_dir: &Path) -> Result<Vec<LocalSegmentRef>> {
        let ops_dir = store_dir.join("ops");
        let mut out = Vec::new();
        if ops_dir.exists() {
            for entry in fs::read_dir(&ops_dir)? {
                let path = entry?.path();
                if path.is_dir() {
                    let replica_id = path
                        .file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_default();
                    for seg_entry in fs::read_dir(&path)? {
                        let sp = seg_entry?.path();
                        let fname = sp
                            .file_name()
                            .map(|s| s.to_string_lossy().to_string())
                            .unwrap_or_default();
                        if fname.ends_with(".seg.zst") {
                            let byte_size = fs::metadata(&sp).map(|m| m.len()).unwrap_or(0);
                            out.push(LocalSegmentRef {
                                replica_id: replica_id.clone(),
                                filename: fname,
                                path: sp,
                                byte_size,
                            });
                        }
                    }
                }
            }
        }
        out.sort_by(|a, b| {
            a.replica_id
                .cmp(&b.replica_id)
                .then_with(|| a.filename.cmp(&b.filename))
        });
        Ok(out)
    }

    /// Decode and semantically validate a compressed OpLog segment payload (`schema_v` + D4 HLC + replica_id)
    /// without touching disk, so sync pull can reject malformed segments before publishing into `store/ops/`.
    pub fn decode_and_validate_compressed_segment(
        bytes: &[u8],
        label: &str,
    ) -> Result<Vec<OpEnvelope>> {
        Self::decode_and_validate_compressed_segment_with_source(
            bytes,
            label,
            kernel_core::upgrade::UpgradeSource::Local,
        )
    }

    pub fn decode_and_validate_compressed_segment_with_source(
        bytes: &[u8],
        label: &str,
        source: kernel_core::upgrade::UpgradeSource,
    ) -> Result<Vec<OpEnvelope>> {
        let decoded = kernel_core::limits::zstd_decode_bounded(
            bytes,
            kernel_core::limits::MAX_DECOMPRESSED_OPLOG_SEGMENT_BYTES,
            "oplog segment",
        )
        .with_context(|| format!("decompress {}", label))?;
        let text = String::from_utf8(decoded)?;
        let mut out = Vec::new();
        for line in text.lines() {
            if line.trim().is_empty() {
                continue;
            }
            out.push(decode_and_validate_op_line(line, label, source)?);
        }
        Ok(out)
    }

    pub fn read_segments(paths: &[PathBuf]) -> Result<Vec<OpEnvelope>> {
        let mut ops = Vec::new();
        for seg_path in paths {
            let fname = seg_path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            let bytes = fs::read(seg_path)?;
            if let Some(expected_hash) = extract_hash_from_seg_name(&fname) {
                let actual_hash = blake3::hash(&bytes).to_hex()[..16].to_string();
                if actual_hash != expected_hash {
                    return Err(anyhow!(
                        "corrupt segment {:?}: expected hash {}, got {}",
                        seg_path,
                        expected_hash,
                        actual_hash
                    ));
                }
            }
            let seg_ops = Self::decode_and_validate_compressed_segment(
                &bytes,
                &seg_path.display().to_string(),
            )?;
            ops.extend(seg_ops);
        }
        ops.sort_by(|a, b| a.hlc.cmp(&b.hlc).then_with(|| a.op_id.cmp(&b.op_id)));
        Ok(ops)
    }

    /// Read all sealed segments across all replica prefixes + current.wal,
    /// returning deterministically HLC-sorted ops.
    pub fn read_all_ops(store_dir: &Path) -> Result<(Vec<OpEnvelope>, usize, usize)> {
        let segs = Self::list_sealed_segments(store_dir)?;
        let seg_count = segs.len();
        let seg_paths: Vec<PathBuf> = segs.into_iter().map(|s| s.path).collect();
        let mut ops = Self::read_segments(&seg_paths)?;

        let wal_ops = Self::read_wal_only(store_dir)?;
        ops.extend(wal_ops);

        // Deterministic total order across replicas & replays
        ops.sort_by(|a, b| a.hlc.cmp(&b.hlc).then_with(|| a.op_id.cmp(&b.op_id)));
        Ok((ops, seg_count, 0))
    }
}

/// Unified strict schema version gate for `OpEnvelope` across WAL, sealed segments, and replay.
pub fn validate_op_schema_v_with_source(
    schema_v: u16,
    source: kernel_core::upgrade::UpgradeSource,
) -> Result<()> {
    crate::capabilities::check_oplog_schema_version(u64::from(schema_v), source)
}

/// Decode a single OpLog JSON line with fast-path typed parsing and fallback minimal-discriminator
/// probing so future `schema_v > MAX` envelopes with unfamiliar payloads yield `UpgradeRequiredError`.
pub(crate) fn decode_and_validate_op_line(
    line: &str,
    label: &str,
    source: kernel_core::upgrade::UpgradeSource,
) -> Result<OpEnvelope> {
    let env: OpEnvelope = match serde_json::from_str(line) {
        Ok(env) => env,
        Err(parse_err) => {
            if let Some(upgrade_err) =
                crate::capabilities::probe_oplog_line_upgrade_required(line, source)
            {
                return Err(upgrade_err);
            }
            return Err(anyhow::Error::new(parse_err).context(format!("parse op in {}", label)));
        }
    };
    validate_op_envelope_with_source(&env, source)?;
    Ok(env)
}

/// Validate inbound `OpEnvelope` schema version, outer replica_id, and HLC fixed-width sort domain (`D4`).
pub fn validate_op_envelope(env: &OpEnvelope) -> Result<()> {
    validate_op_envelope_with_source(env, kernel_core::upgrade::UpgradeSource::Local)
}

pub fn validate_op_envelope_with_source(
    env: &OpEnvelope,
    source: kernel_core::upgrade::UpgradeSource,
) -> Result<()> {
    validate_op_schema_v_with_source(env.schema_v, source)?;
    if env.replica_id.is_empty()
        || env.replica_id.len() > 128
        || env.replica_id.chars().any(char::is_control)
    {
        return Err(anyhow!(
            "invalid replica_id in OpEnvelope {}: must be 1..=128 non-control chars",
            env.op_id
        ));
    }
    env.hlc
        .validate()
        .map_err(|e| anyhow!("invalid HLC in OpEnvelope {}: {}", env.op_id, e))
}

pub fn extract_hash_from_seg_name(fname: &str) -> Option<&str> {
    let stem = fname.strip_suffix(".seg.zst")?;
    let (_, hash) = stem.split_once('-')?;
    if hash.len() == 16 {
        Some(hash)
    } else {
        None
    }
}

pub fn extract_seq_from_seg_name(fname: &str) -> Option<u64> {
    let stem = fname.strip_suffix(".seg.zst")?;
    let (seq_str, hash) = stem.split_once('-')?;
    if hash.len() != 16 {
        return None;
    }
    seq_str.parse::<u64>().ok()
}
