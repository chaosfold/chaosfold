use crate::replica::{atomic_write_bytes, atomic_write_json};
use crate::snapshot::SnapshotManager;
use anyhow::{anyhow, Context, Result};
use kernel_core::ops::OpEnvelope;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SealState {
    pub last_sealed_seq: u64,
    pub last_sealed_op_id: Option<String>,
}

/// Atomic single-line WAL batch frame for multi-op commits (all-or-nothing crash recovery).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct WalBatchFrame {
    wal_batch_v: u8,
    ops: Vec<OpEnvelope>,
    blake3: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum WalRecord {
    Batch(WalBatchFrame),
    Single(OpEnvelope),
}

fn decode_wal_line(line: &str) -> Result<Vec<OpEnvelope>> {
    match serde_json::from_str::<WalRecord>(line).context("parse op in current.wal")? {
        WalRecord::Single(env) => Ok(vec![env]),
        WalRecord::Batch(frame) => {
            if frame.wal_batch_v != 1 {
                anyhow::bail!("unsupported wal_batch_v {}", frame.wal_batch_v);
            }
            let canonical = serde_json::to_string(&frame.ops)?;
            let actual = blake3::hash(canonical.as_bytes()).to_hex().to_string();
            if actual != frame.blake3 {
                anyhow::bail!("wal batch checksum mismatch");
            }
            Ok(frame.ops)
        }
    }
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
}

impl OpLogManager {
    pub fn open(store_dir: &Path, replica_id: String) -> Result<Self> {
        let ops_dir = store_dir.join("ops");
        fs::create_dir_all(ops_dir.join(&replica_id))?;
        let wal_path = ops_dir.join("current.wal");
        let seal_state_path = ops_dir.join("seal.state.json");
        let wal_op_count = if wal_path.exists() {
            recover_and_read_wal(&wal_path, true)?.0.len()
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
        })
    }

    pub fn wal_op_count(&self) -> usize {
        self.wal_op_count
    }

    pub fn set_replica_id(&mut self, new_replica_id: String) -> Result<()> {
        fs::create_dir_all(self.ops_dir.join(&new_replica_id))?;
        self.replica_id = new_replica_id;
        let state = SealState {
            last_sealed_seq: 0,
            last_sealed_op_id: None,
        };
        atomic_write_json(&self.seal_state_path, &state)?;
        Ok(())
    }

    pub fn append(&mut self, op: &OpEnvelope) -> Result<()> {
        let mut line = serde_json::to_string(op)?;
        line.push('\n');
        self.append_wal_line(line.as_bytes())?;
        self.wal_op_count += 1;
        Ok(())
    }

    pub fn append_batch(&mut self, ops: &[OpEnvelope]) -> Result<()> {
        if ops.is_empty() {
            return Ok(());
        }
        if ops.len() == 1 {
            return self.append(&ops[0]);
        }
        let canonical_ops = serde_json::to_string(ops)?;
        let frame = WalBatchFrame {
            wal_batch_v: 1,
            ops: ops.to_vec(),
            blake3: blake3::hash(canonical_ops.as_bytes()).to_hex().to_string(),
        };
        let mut line = serde_json::to_string(&frame)?;
        line.push('\n');
        self.append_wal_line(line.as_bytes())?;
        self.wal_op_count += ops.len();
        Ok(())
    }

    fn append_wal_line(&self, line: &[u8]) -> Result<()> {
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .append(true)
            .open(&self.wal_path)?;
        let orig_len = file.metadata()?.len();
        write_and_sync_or_truncate(&mut file, orig_len, line, &mut |f, b| f.write_all(b))
    }

    /// Crash-safe sealing: compress current.wal into an immutable content-hashed `.seg.zst`
    /// under `ops/<replica_id>/<seq:06>-<blake3_16>.seg.zst`, persist `seal.state.json`, then truncate WAL.
    pub fn seal_wal(&mut self) -> Result<Option<PathBuf>> {
        if !self.wal_path.exists() {
            return Ok(None);
        }
        let (ops, _) = recover_and_read_wal(&self.wal_path, true)?;
        if ops.is_empty() {
            self.wal_op_count = 0;
            return Ok(None);
        }
        let last_op_id = ops.last().map(|e| e.op_id.clone());

        // Emit standard newline-delimited OpEnvelope JSONL in `.seg.zst` for wire compatibility.
        let mut canonical_jsonl = String::new();
        for op in &ops {
            canonical_jsonl.push_str(&serde_json::to_string(op)?);
            canonical_jsonl.push('\n');
        }
        let compressed = zstd::encode_all(canonical_jsonl.as_bytes(), 3).context("zstd compress WAL")?;
        let hash16 = blake3::hash(&compressed).to_hex()[..16].to_string();

        let mut state = self.load_seal_state()?;
        let rep_dir = self.ops_dir.join(&self.replica_id);
        fs::create_dir_all(&rep_dir)?;
        let floor_seq = self.monotonic_seq_floor(&rep_dir, state.last_sealed_seq)?;
        let next_seq = floor_seq + 1;

        let seg_name = format!("{:06}-{}.seg.zst", next_seq, hash16);
        let seg_path = rep_dir.join(&seg_name);
        atomic_write_bytes(&seg_path, &compressed)?;

        state.last_sealed_seq = next_seq;
        state.last_sealed_op_id = last_op_id;
        atomic_write_json(&self.seal_state_path, &state)?;

        // Truncate WAL now that segment is durably sealed.
        OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&self.wal_path)?;
        self.wal_op_count = 0;
        Ok(Some(seg_path))
    }

    fn monotonic_seq_floor(&self, rep_dir: &Path, persisted_seq: u64) -> Result<u64> {
        let mut floor = persisted_seq;
        for entry in fs::read_dir(rep_dir)? {
            let fname = entry?.file_name().to_string_lossy().to_string();
            floor = floor.max(extract_seq_from_seg_name(&fname).unwrap_or(0));
        }
        if let Some(manifest) = SnapshotManager::load_latest_local_manifest(&self.store_dir)? {
            if let Some(&cov) = manifest.covered_frontier.get(&self.replica_id) {
                floor = floor.max(cov);
            }
        }
        Ok(floor)
    }

    fn load_seal_state(&self) -> Result<SealState> {
        if self.seal_state_path.exists() {
            let raw = fs::read_to_string(&self.seal_state_path)
                .context("read ops/seal.state.json")?;
            let state: SealState =
                serde_json::from_str(&raw).context("parse ops/seal.state.json")?;
            return Ok(state);
        }
        Ok(SealState::default())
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
                        let fname = sp.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                        if fname.ends_with(".seg.zst") {
                            names.push(sp.to_string_lossy().to_string());
                        }
                    }
                }
            }
        }
        names.sort();
        Ok(blake3::hash(names.join("\n").as_bytes()).to_hex().to_string())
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

    pub fn list_uncovered_segments(
        store_dir: &Path,
        frontier: &BTreeMap<String, u64>,
    ) -> Result<Vec<LocalSegmentRef>> {
        let mut out = Vec::new();
        for seg in Self::list_sealed_segments(store_dir)? {
            let covered_seq = frontier.get(&seg.replica_id).copied().unwrap_or(0);
            let keep = extract_seq_from_seg_name(&seg.filename)
                .map(|seq| seq > covered_seq)
                .unwrap_or(true);
            if keep {
                out.push(seg);
            }
        }
        Ok(out)
    }

    pub fn prune_covered_segments_with_warnings(
        store_dir: &Path,
        frontier: &BTreeMap<String, u64>,
    ) -> Result<(usize, Vec<String>)> {
        let mut removed = 0usize;
        let mut warnings = Vec::new();
        for seg in Self::list_sealed_segments(store_dir)? {
            let covered_seq = frontier.get(&seg.replica_id).copied().unwrap_or(0);
            let is_covered = extract_seq_from_seg_name(&seg.filename)
                .map(|seq| seq <= covered_seq)
                .unwrap_or(false);
            if is_covered {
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

    pub fn prune_covered_segments(
        store_dir: &Path,
        frontier: &BTreeMap<String, u64>,
    ) -> Result<usize> {
        let (removed, warnings) = Self::prune_covered_segments_with_warnings(store_dir, frontier)?;
        if !warnings.is_empty() {
            return Err(anyhow!(warnings.join("; ")));
        }
        Ok(removed)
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
            let decoded = zstd::decode_all(&bytes[..])
                .with_context(|| format!("decompress {:?}", seg_path))?;
            let text = String::from_utf8(decoded)?;
            for line in text.lines() {
                if line.trim().is_empty() {
                    continue;
                }
                let env: OpEnvelope = serde_json::from_str(line)
                    .with_context(|| format!("parse op in {:?}", seg_path))?;
                ops.push(env);
            }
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

/// Read committed newline-terminated WAL records strictly while recovering an incomplete
/// trailing append (e.g. crash mid-write leaving partial JSON or partial UTF-8 after the last `\n`).
/// Corrupt bytes inside any committed `\n`-terminated record still fail closed.
fn recover_and_read_wal(wal_path: &Path, truncate_torn_tail: bool) -> Result<(Vec<OpEnvelope>, Vec<u8>)> {
    let raw = fs::read(wal_path)?;
    let (prefix_bytes, tail_bytes) = match raw.iter().rposition(|&b| b == b'\n') {
        Some(pos) => (&raw[..=pos], &raw[pos + 1..]),
        None => (&[][..], &raw[..]),
    };

    let prefix_text = std::str::from_utf8(prefix_bytes).context("invalid utf-8 in current.wal")?;
    let mut ops = Vec::new();
    for line in prefix_text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        ops.extend(decode_wal_line(line)?);
    }

    let mut clean_len = prefix_bytes.len();
    if !tail_bytes.is_empty() && !tail_bytes.iter().all(|b| b.is_ascii_whitespace()) {
        if let Some(tail_ops) = std::str::from_utf8(tail_bytes)
            .ok()
            .and_then(|s| decode_wal_line(s).ok())
        {
            ops.extend(tail_ops);
            clean_len = raw.len();
            if truncate_torn_tail {
                let mut file = OpenOptions::new().append(true).open(wal_path)?;
                file.write_all(b"\n")?;
                file.sync_data()?;
            }
        } else {
            tracing::warn!("recovering torn trailing WAL record ({} bytes) in {:?}", tail_bytes.len(), wal_path);
            if truncate_torn_tail {
                let file = OpenOptions::new().write(true).open(wal_path)?;
                file.set_len(clean_len as u64)?;
                file.sync_data()?;
            }
        }
    }

    Ok((ops, raw[..clean_len].to_vec()))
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

fn write_and_sync_or_truncate(
    file: &mut std::fs::File,
    orig_len: u64,
    bytes: &[u8],
    write_fn: &mut dyn FnMut(&mut std::fs::File, &[u8]) -> std::io::Result<()>,
) -> Result<()> {
    if let Err(err) = write_fn(file, bytes).and_then(|()| file.sync_data()) {
        let _ = file.set_len(orig_len);
        let _ = file.sync_data();
        return Err(err.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_hash_covers_all_name_shapes() {
        assert_eq!(extract_hash_from_seg_name("not-a-seg.txt"), None);
        assert_eq!(extract_hash_from_seg_name("nodash.seg.zst"), None);
        assert_eq!(extract_hash_from_seg_name("000001-short.seg.zst"), None);
        assert_eq!(
            extract_hash_from_seg_name("000001-0123456789abcdef.seg.zst"),
            Some("0123456789abcdef")
        );
        assert_eq!(extract_seq_from_seg_name("not-a-seg.txt"), None);
        assert_eq!(extract_seq_from_seg_name("nodash.seg.zst"), None);
        assert_eq!(extract_seq_from_seg_name("000001-short.seg.zst"), None);
        assert_eq!(
            extract_seq_from_seg_name("notnum-0123456789abcdef.seg.zst"),
            None
        );
        assert_eq!(
            extract_seq_from_seg_name("000951-0123456789abcdef.seg.zst"),
            Some(951)
        );
    }

    fn mk_test_op(id: &str, msg: &str) -> OpEnvelope {
        OpEnvelope {
            op_id: id.into(),
            schema_v: 1,
            hlc: kernel_core::hlc::Hlc::new(1_700_000_000_000, 0, "rep_test"),
            replica_id: "rep_test".into(),
            actor: kernel_core::ops::ActorRef::default(),
            scope_id: "personal".into(),
            payload: kernel_core::ops::OpPayload::TimelineAppend {
                id: format!("tml_{}", id),
                workstream_id: None,
                todo_id: None,
                kind: "note".into(),
                summary: msg.into(),
                details: String::new(),
                files: vec![],
                commit_sha: String::new(),
                metadata: serde_json::json!({}),
                timestamp: "2026-02-12T00:00:00Z".into(),
            },
        }
    }

    #[test]
    fn wal_batch_frame_atomic_recovery_and_unterminated_tail_normalization() {
        let dir = tempfile::tempdir().unwrap();
        let store_dir = dir.path();

        // 1. Multi-op append_batch writes a single atomic checksummed WalBatchFrame
        let mut mgr = OpLogManager::open(store_dir, "rep_test".into()).unwrap();
        mgr.append_batch(&[]).unwrap();
        mgr.append_batch(&[mk_test_op("op1", "single-in-batch")]).unwrap();
        let batch = vec![
            mk_test_op("op2", "batch-a"),
            mk_test_op("op3", "batch-b"),
            mk_test_op("op4", "batch-c"),
        ];
        mgr.append_batch(&batch).unwrap();
        let wal_path = store_dir.join("ops/current.wal");
        let full_wal = fs::read(&wal_path).unwrap();
        assert_eq!(OpLogManager::read_wal_only(store_dir).unwrap().len(), 4);

        // Truncate the multi-op batch frame at every byte boundary inside the 2nd line -> ALWAYS recovers only op1 (0 partial batch ops)!
        let first_nl = full_wal.iter().position(|&b| b == b'\n').unwrap();
        let frame_start = first_nl + 1;
        let frame_end = full_wal.len() - 1; // exclude final '\n'
        for cut in [frame_start + 1, frame_start + 32, (frame_start + frame_end) / 2, frame_end - 5] {
            fs::write(&wal_path, &full_wal[..cut]).unwrap();
            let recovered = OpLogManager::read_wal_only(store_dir).unwrap();
            assert_eq!(recovered.len(), 1, "partial batch at cut={} must recover 0 batch ops", cut);
            assert_eq!(recovered[0].op_id, "op1");
        }

        // 2. Corrupt batch checksum and unsupported wal_batch_v fail closed on committed lines
        let bad_ver = serde_json::json!({"wal_batch_v": 9, "ops": [], "blake3": "00"}).to_string();
        assert!(decode_wal_line(&bad_ver).is_err());
        let bad_sum = serde_json::json!({"wal_batch_v": 1, "ops": [&batch[0]], "blake3": "deadbeef"}).to_string();
        assert!(decode_wal_line(&bad_sum).is_err());

        // 3. Unterminated valid WAL tail (no trailing '\n'): OpLogManager::open normalizes by appending '\n',
        //    so a subsequent append does NOT corrupt the WAL into `{...}{...}`!
        fs::write(&wal_path, &full_wal[..frame_end]).unwrap();
        let mut reopened = OpLogManager::open(store_dir, "rep_test".into()).unwrap();
        assert_eq!(reopened.wal_op_count(), 4);
        reopened.append(&mk_test_op("op5", "after-unterminated-tail")).unwrap();
        let after = OpLogManager::read_wal_only(store_dir).unwrap();
        assert_eq!(after.len(), 5);
        assert_eq!(after[4].op_id, "op5");

        // 4. Sealing expands WalBatchFrame into canonical per-op JSONL inside `.seg.zst`
        let seg = reopened.seal_wal().unwrap().unwrap();
        let seg_ops = OpLogManager::read_segments(&[seg]).unwrap();
        assert_eq!(seg_ops.len(), 5);
    }

    #[test]
    fn wal_short_write_truncates_back_to_original_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let store_dir = dir.path();
        let mut mgr = OpLogManager::open(store_dir, "rep_short".into()).unwrap();
        mgr.append(&mk_test_op("op_ok_1", "before-short-write")).unwrap();
        let wal_path = store_dir.join("ops/current.wal");
        let orig_len = fs::metadata(&wal_path).unwrap().len();

        // Simulate partial write followed by ENOSPC: must truncate back to orig_len so subsequent appends stay valid
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .append(true)
            .open(&wal_path)
            .unwrap();
        let err = write_and_sync_or_truncate(
            &mut file,
            orig_len,
            b"{\"partial\":",
            &mut |f, b| {
                f.write_all(b)?;
                Err(std::io::Error::other("simulated ENOSPC"))
            },
        );
        assert!(err.is_err());
        assert_eq!(fs::metadata(&wal_path).unwrap().len(), orig_len);

        // Next successful append + seal + replay MUST succeed cleanly with both committed ops
        mgr.append(&mk_test_op("op_ok_2", "after-short-write")).unwrap();
        let ops = OpLogManager::read_wal_only(store_dir).unwrap();
        assert_eq!(ops.len(), 2);
        assert_eq!(ops[0].op_id, "op_ok_1");
        assert_eq!(ops[1].op_id, "op_ok_2");
        let seg = mgr.seal_wal().unwrap().unwrap();
        assert_eq!(OpLogManager::read_segments(&[seg]).unwrap().len(), 2);
    }
}
