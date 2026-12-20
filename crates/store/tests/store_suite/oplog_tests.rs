use kernel_core::hlc::Hlc;
use kernel_core::ops::{ActorRef, OpEnvelope, OpPayload};
use kernel_store::oplog::OpLogManager;
use std::fs;
use tempfile::tempdir;

fn make_op(op_id: &str, ms: i64, logical: u32, replica_id: &str) -> OpEnvelope {
    OpEnvelope {
        op_id: op_id.to_string(),
        schema_v: 1,
        hlc: Hlc::new(ms, logical, replica_id),
        replica_id: replica_id.to_string(),
        scope_id: "personal".to_string(),
        actor: ActorRef::default(),
        payload: OpPayload::TodoDelete {
            id: format!("todo_{}", op_id),
            timestamp: "2026-01-01T00:00:00Z".to_string(),
        },
    }
}

#[test]
fn oplog_append_batch_seal_wal_reopen_and_fingerprint() {
    let dir = tempdir().unwrap();
    let store_dir = dir.path();

    // Missing ops dir: read_wal_only, sealed_fingerprint, read_all_ops all succeed cleanly
    assert!(OpLogManager::read_wal_only(store_dir).unwrap().is_empty());
    let fp_empty = OpLogManager::sealed_fingerprint(store_dir).unwrap();
    assert_eq!(fp_empty.len(), 64);
    let (ops0, segs0, _) = OpLogManager::read_all_ops(store_dir).unwrap();
    assert!(ops0.is_empty());
    assert_eq!(segs0, 0);

    let mut mgr = OpLogManager::open(store_dir, "rep_a".into()).unwrap();
    assert_eq!(mgr.wal_op_count(), 0);

    // seal_wal when current.wal does not exist -> Ok(None)
    assert!(mgr.seal_wal().unwrap().is_none());

    // append_batch empty slice -> no-op
    mgr.append_batch(&[]).unwrap();
    assert_eq!(mgr.wal_op_count(), 0);

    // seal_wal with whitespace-only WAL -> Ok(None) and count reset to 0
    let wal_path = store_dir.join("ops").join("current.wal");
    fs::write(&wal_path, "   \n\t\n").unwrap();
    assert!(mgr.seal_wal().unwrap().is_none());
    assert_eq!(mgr.wal_op_count(), 0);

    // append + append_batch + reopen with blank lines in WAL
    let op1 = make_op("op_b", 1000, 1, "rep_a");
    let op2 = make_op("op_a", 1000, 1, "rep_a"); // identical HLC -> tests op_id tie-breaker!
    mgr.append(&op1).unwrap();
    assert_eq!(mgr.wal_op_count(), 1);
    mgr.append_batch(&[op2.clone()]).unwrap();
    assert_eq!(mgr.wal_op_count(), 2);

    // Append a blank line into current.wal and reopen OpLogManager
    let mut raw_wal = fs::read_to_string(&wal_path).unwrap();
    raw_wal.push_str("\n   \n");
    fs::write(&wal_path, raw_wal).unwrap();

    let mut mgr2 = OpLogManager::open(store_dir, "rep_a".into()).unwrap();
    assert_eq!(mgr2.wal_op_count(), 2);

    // read_wal_only sorts with HLC + op_id tie-breaker and skips blank lines
    let wal_ops = OpLogManager::read_wal_only(store_dir).unwrap();
    assert_eq!(wal_ops.len(), 2);
    assert_eq!(wal_ops[0].op_id, "op_a");
    assert_eq!(wal_ops[1].op_id, "op_b");

    // First seal_wal -> 000001-<hash>.seg.zst
    let seg1 = mgr2.seal_wal().unwrap().unwrap();
    assert!(seg1.file_name().unwrap().to_string_lossy().starts_with("000001-"));
    assert_eq!(mgr2.wal_op_count(), 0);

    // Second seal_wal reads existing valid seal.state.json -> 000002-...
    mgr2.append(&make_op("op_c", 2000, 0, "rep_a")).unwrap();
    let seg2 = mgr2.seal_wal().unwrap().unwrap();
    assert!(seg2.file_name().unwrap().to_string_lossy().starts_with("000002-"));

    // Corrupt seal.state.json MUST fail closed instead of silently resetting seq to 0
    fs::write(store_dir.join("ops").join("seal.state.json"), "{corrupt").unwrap();
    mgr2.append(&make_op("op_d", 3000, 0, "rep_a")).unwrap();
    assert!(mgr2
        .seal_wal()
        .unwrap_err()
        .to_string()
        .contains("parse ops/seal.state.json"));

    // Deleted seal.state.json recovers monotonic floor from existing on-disk segments (000002 -> 000003)
    fs::remove_file(store_dir.join("ops").join("seal.state.json")).unwrap();
    let seg3 = mgr2.seal_wal().unwrap().unwrap();
    assert!(seg3.file_name().unwrap().to_string_lossy().starts_with("000003-"));

    // Add a non-.seg.zst file inside replica dir (must be ignored by sealed_fingerprint & read_all_ops)
    let rep_dir = store_dir.join("ops").join("rep_a");
    fs::write(rep_dir.join(".tmp-ignored"), b"junk").unwrap();

    // Add a segment without a 16-char hash and with blank lines inside compressed text
    let op_extra = make_op("op_e", 3000, 0, "rep_a"); // identical HLC to op_d -> tie-breaker in read_all_ops!
    let text_with_blank = format!("\n{}\n  \n", serde_json::to_string(&op_extra).unwrap());
    let zst_bytes = zstd::encode_all(text_with_blank.as_bytes(), 3).unwrap();
    fs::write(rep_dir.join("custom-short.seg.zst"), &zst_bytes).unwrap();

    let fp_after = OpLogManager::sealed_fingerprint(store_dir).unwrap();
    assert_ne!(fp_after, fp_empty);

    // Put an op + blank line into current.wal so read_all_ops exercises both segments and WAL
    let op_wal = make_op("op_f", 4000, 0, "rep_a");
    fs::write(
        &wal_path,
        format!("\n{}\n  \n", serde_json::to_string(&op_wal).unwrap()),
    )
    .unwrap();

    let (all_ops, seg_count, corrupt) = OpLogManager::read_all_ops(store_dir).unwrap();
    assert_eq!(seg_count, 4);
    assert_eq!(corrupt, 0);
    assert_eq!(all_ops.len(), 6);
    assert_eq!(all_ops[0].op_id, "op_a");
    assert_eq!(all_ops[1].op_id, "op_b");
    assert_eq!(all_ops[3].op_id, "op_d");
    assert_eq!(all_ops[4].op_id, "op_e");
    assert_eq!(all_ops[5].op_id, "op_f");
}

#[test]
fn oplog_error_paths_corrupt_hash_zstd_json_and_wal() {
    // 1. Corrupt BLAKE3 hash mismatch
    let dir1 = tempdir().unwrap();
    let rep1 = dir1.path().join("ops").join("rep_x");
    fs::create_dir_all(&rep1).unwrap();
    fs::write(rep1.join("000001-0000000000000000.seg.zst"), b"tampered").unwrap();
    let err1 = OpLogManager::read_all_ops(dir1.path()).unwrap_err();
    assert!(err1.to_string().contains("corrupt segment"));

    // 2. Invalid zstd bytes in non-hashed segment (exercises decompress with_context closure)
    let dir2 = tempdir().unwrap();
    let rep2 = dir2.path().join("ops").join("rep_x");
    fs::create_dir_all(&rep2).unwrap();
    fs::write(rep2.join("nohash.seg.zst"), b"not-zstd-stream").unwrap();
    let err2 = OpLogManager::read_all_ops(dir2.path()).unwrap_err();
    assert!(err2.to_string().contains("decompress"));

    // 3. Valid zstd with invalid JSON in non-hashed segment (exercises parse with_context closure)
    let dir3 = tempdir().unwrap();
    let rep3 = dir3.path().join("ops").join("rep_x");
    fs::create_dir_all(&rep3).unwrap();
    let bad_json_zst = zstd::encode_all(&b"{not-valid-op-json\n"[..], 3).unwrap();
    fs::write(rep3.join("nohash.seg.zst"), bad_json_zst).unwrap();
    let err3 = OpLogManager::read_all_ops(dir3.path()).unwrap_err();
    assert!(err3.to_string().contains("parse op in"));

    // 4. Corrupt JSON in current.wal for both read_wal_only and read_all_ops
    let dir4 = tempdir().unwrap();
    fs::create_dir_all(dir4.path().join("ops")).unwrap();
    fs::write(dir4.path().join("ops").join("current.wal"), "{bad-wal-json\n").unwrap();
    assert!(OpLogManager::read_wal_only(dir4.path()).is_err());
    assert!(OpLogManager::read_all_ops(dir4.path()).is_err());

    // 5. Valid zstd containing invalid UTF-8 bytes
    let dir5 = tempdir().unwrap();
    let rep5 = dir5.path().join("ops").join("rep_x");
    fs::create_dir_all(&rep5).unwrap();
    let bad_utf8_zst = zstd::encode_all(&[0xffu8, 0xfe, 0xfd][..], 3).unwrap();
    fs::write(rep5.join("nohash.seg.zst"), bad_utf8_zst).unwrap();
    assert!(OpLogManager::read_all_ops(dir5.path()).is_err());

    // 6. Filesystem error paths: ops is a file (not dir), current.wal is a dir, seal.state.json is a dir
    let dir6 = tempdir().unwrap();
    fs::write(dir6.path().join("ops"), b"not-a-dir").unwrap();
    assert!(OpLogManager::open(dir6.path(), "rep_x".into()).is_err());
    assert!(OpLogManager::sealed_fingerprint(dir6.path()).is_err());
    assert!(OpLogManager::read_all_ops(dir6.path()).is_err());

    let dir7 = tempdir().unwrap();
    let mut mgr7 = OpLogManager::open(dir7.path(), "rep_x".into()).unwrap();
    fs::create_dir_all(dir7.path().join("ops").join("current.wal")).unwrap();
    let op = make_op("op_err", 1, 0, "rep_x");
    assert!(mgr7.append(&op).is_err());
    assert!(mgr7.append_batch(&[op.clone()]).is_err());
    assert!(mgr7.seal_wal().is_err());
    assert!(OpLogManager::read_wal_only(dir7.path()).is_err());
    assert!(OpLogManager::read_all_ops(dir7.path()).is_err());
    assert!(OpLogManager::open(dir7.path(), "rep_x".into()).is_err());

    // seal.state.json is a directory -> load_seal_state fails inside seal_wal
    let dir8 = tempdir().unwrap();
    let mut mgr8 = OpLogManager::open(dir8.path(), "rep_x".into()).unwrap();
    mgr8.append(&op).unwrap();
    fs::create_dir_all(dir8.path().join("ops").join("seal.state.json")).unwrap();
    assert!(mgr8.seal_wal().is_err());

    // 7. Deleted seal.state.json after compaction recovers floor from snapshots/latest.json covered_frontier
    let dir9 = tempdir().unwrap();
    let mut mgr9 = OpLogManager::open(dir9.path(), "rep_snap".into()).unwrap();
    let mut cov = std::collections::BTreeMap::new();
    cov.insert("rep_snap".to_string(), 50u64);
    let snap_m = kernel_store::SnapshotManifest {
        snapshot_id: "snap-floor-test".into(),
        format_v: kernel_store::SNAPSHOT_FORMAT_VERSION,
        created_at: "2026-02-04T00:00:00Z".into(),
        max_hlc: None,
        covered_frontier: cov.clone(),
        chunks: Vec::new(),
        table_counts: std::collections::BTreeMap::new(),
    };
    kernel_store::SnapshotManager::save_remote_snapshot_locally(dir9.path(), &snap_m, &[]).unwrap();
    mgr9.append(&make_op("op_after_snap", 5000, 0, "rep_snap")).unwrap();
    let seg_floor = mgr9.seal_wal().unwrap().unwrap();
    assert!(seg_floor
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with("000051-"));

    // 8. prune_covered_segments_with_warnings & prune_covered_segments surface unlink errors cleanly
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let rep_dir = dir9.path().join("ops").join("rep_snap");
        cov.insert("rep_snap".to_string(), 60u64);
        fs::set_permissions(&rep_dir, fs::Permissions::from_mode(0o555)).unwrap();
        let (removed, warns) =
            OpLogManager::prune_covered_segments_with_warnings(dir9.path(), &cov).unwrap();
        assert_eq!(removed, 0);
        assert_eq!(warns.len(), 1);
        assert!(warns[0].contains("failed to remove covered segment"));
        assert!(OpLogManager::prune_covered_segments(dir9.path(), &cov).is_err());
        fs::set_permissions(&rep_dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            OpLogManager::prune_covered_segments(dir9.path(), &cov).unwrap(),
            1
        );
    }
}

#[test]
fn oplog_recovers_torn_json_and_utf8_tails_while_rejecting_corrupt_committed_lines() {
    let dir = tempdir().unwrap();
    let store_dir = dir.path();
    let wal_path = store_dir.join("ops").join("current.wal");
    fs::create_dir_all(wal_path.parent().unwrap()).unwrap();

    // 1. Committed valid op + torn incomplete JSON tail (no trailing '\n')
    let op1 = make_op("op_torn_1", 1000, 0, "rep_torn");
    let op1_line = format!("{}\n", serde_json::to_string(&op1).unwrap());
    let mut raw = op1_line.as_bytes().to_vec();
    raw.extend_from_slice(br#"{"op_id":"op_half","schema_v":1,"hlc":"#);
    fs::write(&wal_path, &raw).unwrap();

    // Non-mutating reads recover op1 cleanly without failing and leave torn bytes untouched
    let wal_only = OpLogManager::read_wal_only(store_dir).unwrap();
    assert_eq!(wal_only.len(), 1);
    assert_eq!(wal_only[0].op_id, "op_torn_1");
    let (all_ops, segs, corrupt) = OpLogManager::read_all_ops(store_dir).unwrap();
    assert_eq!(segs, 0);
    assert_eq!(corrupt, 0);
    assert_eq!(all_ops.len(), 1);
    assert_eq!(fs::read(&wal_path).unwrap().len(), raw.len());

    // OpLogManager::open truncates the torn tail cleanly and resumes normal appends
    let mut mgr = OpLogManager::open(store_dir, "rep_torn".into()).unwrap();
    assert_eq!(mgr.wal_op_count(), 1);
    assert_eq!(fs::read(&wal_path).unwrap(), op1_line.as_bytes());

    let op2 = make_op("op_torn_2", 2000, 0, "rep_torn");
    mgr.append(&op2).unwrap();
    assert_eq!(mgr.wal_op_count(), 2);

    // 2. Append a torn multi-byte UTF-8 sequence (first 2 bytes of '€', no '\n') -> seal_wal truncates and seals both committed ops!
    let mut raw2 = fs::read(&wal_path).unwrap();
    raw2.extend_from_slice(&[0xE2, 0x82]);
    fs::write(&wal_path, &raw2).unwrap();
    assert_eq!(OpLogManager::read_wal_only(store_dir).unwrap().len(), 2);
    let seg = mgr.seal_wal().unwrap().unwrap();
    assert!(seg.exists());
    let frontier = OpLogManager::compute_sealed_frontier(store_dir).unwrap();
    assert_eq!(frontier.get("rep_torn").copied(), Some(1));
    let (sealed_ops, seg_count, _) = OpLogManager::read_all_ops(store_dir).unwrap();
    assert_eq!(seg_count, 1);
    assert_eq!(sealed_ops.len(), 2);

    // 3. Valid complete JSON op WITHOUT trailing '\n' is preserved cleanly (not discarded!)
    let op3 = make_op("op_no_nl", 3000, 0, "rep_torn");
    fs::write(&wal_path, serde_json::to_string(&op3).unwrap()).unwrap();
    let recovered_no_nl = OpLogManager::read_wal_only(store_dir).unwrap();
    assert_eq!(recovered_no_nl.len(), 1);
    assert_eq!(recovered_no_nl[0].op_id, "op_no_nl");
    let mgr_no_nl = OpLogManager::open(store_dir, "rep_torn".into()).unwrap();
    assert_eq!(mgr_no_nl.wal_op_count(), 1);

    // 4. WAL containing ONLY an incomplete tail (no '\n' at all) recovers 0 ops and truncates to 0 bytes
    fs::write(&wal_path, b"{\"op_id\":\"partial_only").unwrap();
    assert!(OpLogManager::read_wal_only(store_dir).unwrap().is_empty());
    let mut mgr_empty_tail = OpLogManager::open(store_dir, "rep_torn".into()).unwrap();
    assert_eq!(mgr_empty_tail.wal_op_count(), 0);
    assert!(fs::read(&wal_path).unwrap().is_empty());
    assert!(mgr_empty_tail.seal_wal().unwrap().is_none());

    // 5. Corrupt committed '\n'-terminated UTF-8 or JSON MUST still fail closed!
    fs::write(&wal_path, [0xFFu8, 0xFE, b'\n']).unwrap();
    assert!(OpLogManager::read_wal_only(store_dir).is_err());
    assert!(OpLogManager::open(store_dir, "rep_torn".into()).is_err());
    assert!(mgr_empty_tail.seal_wal().is_err());

    fs::write(&wal_path, format!("{}{{corrupt_committed\n", op1_line)).unwrap();
    assert!(OpLogManager::read_wal_only(store_dir).is_err());
    assert!(OpLogManager::open(store_dir, "rep_torn".into()).is_err());
    assert!(mgr_empty_tail.seal_wal().is_err());
}
