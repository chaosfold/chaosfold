use anyhow::{Context, Result};
use kernel_core::ops::OpEnvelope;
use kernel_core::upgrade::UpgradeSource;
use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::value::RawValue;
use std::borrow::Cow;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

/// Atomic single-line WAL batch frame for multi-op commits (all-or-nothing crash recovery).
#[derive(Serialize)]
struct WalBatchFrame {
    wal_batch_v: u8,
    ops: Vec<OpEnvelope>,
    blake3: String,
}

/// Zero-copy raw batch frame verifying BLAKE3 directly over the embedded on-disk `ops` JSON slice
/// before typed `OpEnvelope` decoding so future `#[serde(default)]` fields never invalidate
/// historical batch checksums.
#[derive(Deserialize)]
struct WalBatchRawFrame<'a> {
    wal_batch_v: u8,
    #[serde(borrow)]
    ops: &'a RawValue,
    blake3: String,
}

#[derive(Default)]
struct WalDiscrimProbe {
    wal_batch_v: Option<u64>,
    schema_v: Option<u64>,
    duplicate_or_invalid: bool,
}

struct WalDiscrimProbeVisitor;

impl<'de> Visitor<'de> for WalDiscrimProbeVisitor {
    type Value = WalDiscrimProbe;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON object WAL frame")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<Self::Value, A::Error> {
        let mut out = WalDiscrimProbe::default();
        while let Some(key) = map.next_key::<Cow<'de, str>>()? {
            match key.as_ref() {
                "wal_batch_v" => {
                    let val: serde_json::Value = map.next_value()?;
                    match val.as_u64() {
                        Some(v) if out.wal_batch_v.is_none() => out.wal_batch_v = Some(v),
                        _ => out.duplicate_or_invalid = true,
                    }
                }
                "schema_v" => {
                    let val: serde_json::Value = map.next_value()?;
                    match val.as_u64() {
                        Some(v) if out.schema_v.is_none() => out.schema_v = Some(v),
                        _ => out.duplicate_or_invalid = true,
                    }
                }
                _ => {
                    let _ = map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(out)
    }
}

impl<'de> Deserialize<'de> for WalDiscrimProbe {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        deserializer.deserialize_map(WalDiscrimProbeVisitor)
    }
}

pub(super) fn encode_wal_batch_line(ops: &[OpEnvelope]) -> Result<String> {
    let canonical_ops = serde_json::to_string(ops)?;
    let frame = WalBatchFrame {
        wal_batch_v: 1,
        ops: ops.to_vec(),
        blake3: blake3::hash(canonical_ops.as_bytes()).to_hex().to_string(),
    };
    let mut line = serde_json::to_string(&frame)?;
    line.push('\n');
    Ok(line)
}

enum WalLineError {
    /// Truncated UTF-8 or incomplete JSON syntax from a crash mid-append on the trailing line.
    TornFrame(anyhow::Error),
    /// Syntactically complete JSON record with an unsupported schema/batch version, bad checksum,
    /// ambiguous discriminators, or invalid semantic envelope — MUST fail closed without truncating.
    CorruptOrUnsupported(anyhow::Error),
}

impl WalLineError {
    fn into_anyhow(self) -> anyhow::Error {
        match self {
            Self::TornFrame(e) | Self::CorruptOrUnsupported(e) => e,
        }
    }
}

fn decode_wal_batch_v1(line: &str) -> std::result::Result<Vec<OpEnvelope>, WalLineError> {
    let frame: WalBatchRawFrame<'_> = serde_json::from_str(line).map_err(|e| {
        WalLineError::CorruptOrUnsupported(anyhow::Error::new(e).context("parse wal batch frame"))
    })?;
    crate::capabilities::check_wal_batch_version(u64::from(frame.wal_batch_v))
        .map_err(WalLineError::CorruptOrUnsupported)?;
    let actual = blake3::hash(frame.ops.get().as_bytes()).to_hex().to_string();
    if actual != frame.blake3 {
        return Err(WalLineError::CorruptOrUnsupported(anyhow::anyhow!(
            "wal batch checksum mismatch"
        )));
    }
    let raw_ops: Vec<&RawValue> = serde_json::from_str(frame.ops.get()).map_err(|e| {
        WalLineError::CorruptOrUnsupported(
            anyhow::Error::new(e).context("parse ops array in wal batch frame"),
        )
    })?;
    let mut out = Vec::with_capacity(raw_ops.len());
    for raw_op in raw_ops {
        let env = super::decode_and_validate_op_line(
            raw_op.get(),
            "current.wal batch",
            UpgradeSource::Local,
        )
        .map_err(WalLineError::CorruptOrUnsupported)?;
        out.push(env);
    }
    Ok(out)
}

fn decode_wal_line_classified(line: &str) -> std::result::Result<Vec<OpEnvelope>, WalLineError> {
    let probe = match serde_json::from_str::<WalDiscrimProbe>(line) {
        Ok(p) => p,
        Err(err) => {
            if err.is_eof() {
                return Err(WalLineError::TornFrame(
                    anyhow::Error::new(err).context("parse op in current.wal"),
                ));
            }
            return Err(WalLineError::CorruptOrUnsupported(
                anyhow::Error::new(err).context("parse op in current.wal"),
            ));
        }
    };
    if probe.duplicate_or_invalid || (probe.wal_batch_v.is_some() && probe.schema_v.is_some()) {
        return Err(WalLineError::CorruptOrUnsupported(anyhow::anyhow!(
            "ambiguous or duplicate version discriminator in current.wal frame"
        )));
    }
    if let Some(batch_v) = probe.wal_batch_v {
        crate::capabilities::check_wal_batch_version(batch_v)
            .map_err(WalLineError::CorruptOrUnsupported)?;
        return decode_wal_batch_v1(line);
    }
    if let Some(schema_v) = probe.schema_v {
        crate::capabilities::check_oplog_schema_version(schema_v, UpgradeSource::Local)
            .map_err(WalLineError::CorruptOrUnsupported)?;
    }
    let env = super::decode_and_validate_op_line(line, "current.wal", UpgradeSource::Local)
        .map_err(WalLineError::CorruptOrUnsupported)?;
    Ok(vec![env])
}

fn decode_wal_line(line: &str) -> Result<Vec<OpEnvelope>> {
    decode_wal_line_classified(line).map_err(WalLineError::into_anyhow)
}

/// Read committed newline-terminated WAL records strictly while recovering an incomplete
/// trailing append (e.g. crash mid-write leaving partial JSON or partial UTF-8 after the last `\n`).
/// Complete trailing records with unsupported schema versions, invalid checksums, or invalid
/// envelopes fail closed without truncating bytes.
pub(super) fn recover_and_read_wal(
    wal_path: &Path,
    truncate_torn_tail: bool,
) -> Result<(Vec<OpEnvelope>, Vec<u8>)> {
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
        let tail_res = match std::str::from_utf8(tail_bytes) {
            Ok(s) => decode_wal_line_classified(s),
            Err(e) => Err(WalLineError::TornFrame(e.into())),
        };
        match tail_res {
            Ok(tail_ops) => {
                ops.extend(tail_ops);
                clean_len = raw.len();
                if truncate_torn_tail {
                    let mut file = OpenOptions::new().append(true).open(wal_path)?;
                    file.write_all(b"\n")?;
                    file.sync_data()?;
                }
            }
            Err(WalLineError::TornFrame(_)) => {
                tracing::warn!(
                    "recovering torn trailing WAL record ({} bytes) in {:?}",
                    tail_bytes.len(),
                    wal_path
                );
                if truncate_torn_tail {
                    let file = OpenOptions::new().write(true).open(wal_path)?;
                    file.set_len(clean_len as u64)?;
                    file.sync_data()?;
                }
            }
            Err(WalLineError::CorruptOrUnsupported(err)) => return Err(err),
        }
    }

    Ok((ops, raw[..clean_len].to_vec()))
}

/// Returned when a WAL write/sync failed AND the subsequent truncate+sync rollback ALSO failed,
/// leaving on-disk WAL durability uncertain so callers must poison the projection and preserve blobs.
#[derive(Debug)]
pub(crate) struct WalUncertainRollbackError {
    pub write_err: std::io::Error,
    pub rollback_err: std::io::Error,
}

impl std::fmt::Display for WalUncertainRollbackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "WAL append failed ({}) and rollback truncate/sync also failed ({}); WAL state uncertain",
            self.write_err, self.rollback_err
        )
    }
}

impl std::error::Error for WalUncertainRollbackError {}

pub(super) fn write_and_sync_or_truncate(
    file: &mut std::fs::File,
    orig_len: u64,
    bytes: &[u8],
    write_fn: &mut dyn FnMut(&mut std::fs::File, &[u8]) -> std::io::Result<()>,
) -> Result<()> {
    if let Err(err) = write_fn(file, bytes).and_then(|()| file.sync_data()) {
        if let Err(rb_err) = file.set_len(orig_len).and_then(|()| file.sync_data()) {
            return Err(anyhow::Error::new(WalUncertainRollbackError {
                write_err: err,
                rollback_err: rb_err,
            }));
        }
        return Err(err.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oplog::{extract_hash_from_seg_name, extract_seq_from_seg_name, OpLogManager};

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
            schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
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

        let mut mgr = OpLogManager::open(store_dir, "rep_test".into()).unwrap();
        mgr.append_batch(&[]).unwrap();
        mgr.append_batch(&[mk_test_op("op1", "single-in-batch")])
            .unwrap();
        let batch = vec![
            mk_test_op("op2", "batch-a"),
            mk_test_op("op3", "batch-b"),
            mk_test_op("op4", "batch-c"),
        ];
        mgr.append_batch(&batch).unwrap();
        let wal_path = store_dir.join("ops/current.wal");
        let full_wal = fs::read(&wal_path).unwrap();
        assert_eq!(OpLogManager::read_wal_only(store_dir).unwrap().len(), 4);

        let first_nl = full_wal.iter().position(|&b| b == b'\n').unwrap();
        let frame_start = first_nl + 1;
        let frame_end = full_wal.len() - 1;
        for cut in [
            frame_start + 1,
            frame_start + 32,
            (frame_start + frame_end) / 2,
            frame_end - 5,
        ] {
            fs::write(&wal_path, &full_wal[..cut]).unwrap();
            let recovered = OpLogManager::read_wal_only(store_dir).unwrap();
            assert_eq!(
                recovered.len(),
                1,
                "partial batch at cut={} must recover 0 batch ops",
                cut
            );
            assert_eq!(recovered[0].op_id, "op1");
        }

        let bad_ver = serde_json::json!({"wal_batch_v": 9, "ops": [], "blake3": "00"}).to_string();
        assert!(decode_wal_line(&bad_ver).is_err());
        let bad_sum =
            serde_json::json!({"wal_batch_v": 1, "ops": [&batch[0]], "blake3": "deadbeef"})
                .to_string();
        assert!(decode_wal_line(&bad_sum).is_err());

        fs::write(&wal_path, &full_wal[..frame_end]).unwrap();
        let mut reopened = OpLogManager::open(store_dir, "rep_test".into()).unwrap();
        assert_eq!(reopened.wal_op_count(), 4);
        reopened
            .append(&mk_test_op("op5", "after-unterminated-tail"))
            .unwrap();
        let after = OpLogManager::read_wal_only(store_dir).unwrap();
        assert_eq!(after.len(), 5);
        assert_eq!(after[4].op_id, "op5");

        let seg = reopened.seal_wal().unwrap().unwrap();
        let seg_ops = OpLogManager::read_segments(&[seg]).unwrap();
        assert_eq!(seg_ops.len(), 5);
    }

    #[test]
    fn wal_short_write_truncates_back_to_original_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let store_dir = dir.path();
        let mut mgr = OpLogManager::open(store_dir, "rep_short".into()).unwrap();
        mgr.append(&mk_test_op("op_ok_1", "before-short-write"))
            .unwrap();
        let wal_path = store_dir.join("ops/current.wal");
        let orig_len = fs::metadata(&wal_path).unwrap().len();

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

        mgr.append(&mk_test_op("op_ok_2", "after-short-write"))
            .unwrap();
        let ops = OpLogManager::read_wal_only(store_dir).unwrap();
        assert_eq!(ops.len(), 2);
        assert_eq!(ops[0].op_id, "op_ok_1");
        assert_eq!(ops[1].op_id, "op_ok_2");
        let seg = mgr.seal_wal().unwrap().unwrap();
        assert_eq!(OpLogManager::read_segments(&[seg]).unwrap().len(), 2);
    }

    #[test]
    fn wal_rollback_failure_surfaces_uncertain_rollback_error() {
        let dir = tempfile::tempdir().unwrap();
        let wal_path = dir.path().join("current.wal");
        fs::write(&wal_path, b"seed\n").unwrap();
        let mut ro_file = OpenOptions::new().read(true).open(&wal_path).unwrap();
        let err = write_and_sync_or_truncate(&mut ro_file, 5, b"bad\n", &mut |f, b| {
            f.write_all(b)
        })
        .unwrap_err();
        let uncertain = err
            .downcast_ref::<WalUncertainRollbackError>()
            .expect("expected WalUncertainRollbackError when both write and set_len fail");
        assert!(uncertain.to_string().contains("WAL state uncertain"));
    }

    #[test]
    fn wal_complete_trailing_unsupported_version_fails_closed_without_truncating() {
        let dir = tempfile::tempdir().unwrap();
        let store_dir = dir.path();
        let ops_dir = store_dir.join("ops");
        fs::create_dir_all(&ops_dir).unwrap();
        let wal_path = ops_dir.join("current.wal");

        let mut legacy_op = mk_test_op("op_legacy_v1", "legacy");
        legacy_op.schema_v = 1;
        let raw_legacy = serde_json::to_string(&legacy_op).unwrap();
        // No trailing newline — MUST NOT be misclassified as a torn write and truncated!
        fs::write(&wal_path, raw_legacy.as_bytes()).unwrap();
        let err = OpLogManager::open(store_dir, "rep_test".into())
            .err()
            .expect("schema_v=1 must fail closed");
        assert!(err.to_string().contains("unsupported OpEnvelope schema_v 1"));
        assert_eq!(
            fs::read_to_string(&wal_path).unwrap(),
            raw_legacy,
            "unsupported-version trailing WAL record must be preserved intact on disk"
        );

        let mut future_op = mk_test_op("op_future_v9", "future");
        future_op.schema_v = 9;
        let raw_future = serde_json::to_string(&future_op).unwrap();
        fs::write(&wal_path, raw_future.as_bytes()).unwrap();
        assert!(OpLogManager::open(store_dir, "rep_test".into()).is_err());
        assert_eq!(fs::read_to_string(&wal_path).unwrap(), raw_future);

        // Complete JSON with bad batch checksum also fails closed without truncating
        let bad_batch = serde_json::json!({
            "wal_batch_v": 1,
            "ops": [mk_test_op("op_b", "bad-sum")],
            "blake3": "deadbeef"
        })
        .to_string();
        fs::write(&wal_path, bad_batch.as_bytes()).unwrap();
        assert!(OpLogManager::open(store_dir, "rep_test".into()).is_err());
        assert_eq!(fs::read_to_string(&wal_path).unwrap(), bad_batch);

        // Non-object JSON, legacy wal_batch_v=0, missing blake3, non-array ops, non-u64 schema_v
        let bad_ops_raw = r#""not-an-array""#;
        let bad_ops_hash = blake3::hash(bad_ops_raw.as_bytes()).to_hex().to_string();
        let bad_ops_batch = format!(
            r#"{{"wal_batch_v":1,"ops":{},"blake3":"{}"}}"#,
            bad_ops_raw, bad_ops_hash
        );
        for case in [
            "123".to_string(),
            r#"{"wal_batch_v":0,"ops":[],"blake3":"00"}"#.to_string(),
            r#"{"wal_batch_v":1,"ops":[]}"#.to_string(),
            bad_ops_batch,
            r#"{"schema_v":"2","op_id":"x"}"#.to_string(),
        ] {
            fs::write(&wal_path, case.as_bytes()).unwrap();
            assert!(
                OpLogManager::open(store_dir, "rep_test".into()).is_err(),
                "expected error for WAL case: {case}"
            );
            assert_eq!(fs::read_to_string(&wal_path).unwrap(), case);
        }
    }
}
