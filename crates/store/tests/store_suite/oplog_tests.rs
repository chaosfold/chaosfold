use kernel_core::hlc::Hlc;
use kernel_core::ops::{ActorRef, OpEnvelope, OpPayload};
use kernel_store::oplog::OpLogManager;
use std::fs;
use tempfile::tempdir;

fn make_op(op_id: &str, ms: i64, logical: u32, replica_id: &str) -> OpEnvelope {
    OpEnvelope {
        op_id: op_id.to_string(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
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
    let wal7 = dir7.path().join("ops").join("current.wal");
    let _ = fs::remove_file(&wal7);
    fs::create_dir_all(&wal7).unwrap();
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
        min_cli_version: None,
        created_at: "2026-02-04T00:00:00Z".into(),
        max_hlc: None,
        covered_frontier: cov.clone().into(),
        covered_segment_names: ["rep_snap/000050-0000000000000000.seg.zst".to_string()]
            .into_iter()
            .collect(),
        chunks: Vec::new(),
        table_counts: std::collections::BTreeMap::new(),
        retention: kernel_store::RetentionSummary::default(),
    };
    kernel_store::SnapshotManager::save_remote_snapshot_locally(dir9.path(), &snap_m, &[]).unwrap();
    mgr9.append(&make_op("op_after_snap", 5000, 0, "rep_snap")).unwrap();
    let seg_floor = mgr9.seal_wal().unwrap().unwrap();
    assert!(seg_floor
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with("000051-"));

    // 8. prune_covered_segments_for_manifest requires exact covered_segment_names and surfaces unlink errors cleanly
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let rep_dir = dir9.path().join("ops").join("rep_snap");
        let seg_fname = seg_floor
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_string();
        cov.insert("rep_snap".to_string(), 60u64);
        let uncovered_snap = kernel_store::SnapshotManifest {
            snapshot_id: "snap-uncovered".into(),
            format_v: kernel_store::SNAPSHOT_FORMAT_VERSION,
            min_cli_version: None,
            created_at: "2026-01-01T00:00:00Z".into(),
            max_hlc: None,
            covered_frontier: cov.clone().into(),
            covered_segment_names: ["rep_snap/000050-0000000000000000.seg.zst".to_string()]
                .into_iter()
                .collect(),
            chunks: vec![],
            table_counts: std::collections::BTreeMap::new(),
            retention: kernel_store::RetentionSummary::default(),
        };
        let (uncov_removed, uncov_warns) =
            OpLogManager::prune_covered_segments_for_manifest(dir9.path(), &uncovered_snap)
                .unwrap();
        assert_eq!(uncov_removed, 0);
        assert!(uncov_warns.is_empty());

        let verified_snap = kernel_store::SnapshotManifest {
            snapshot_id: "snap-verified".into(),
            covered_segment_names: [format!("rep_snap/{seg_fname}")].into_iter().collect(),
            ..uncovered_snap
        };
        fs::set_permissions(&rep_dir, fs::Permissions::from_mode(0o555)).unwrap();
        let (removed, warns) =
            OpLogManager::prune_covered_segments_for_manifest(dir9.path(), &verified_snap).unwrap();
        assert_eq!(removed, 0);
        assert_eq!(warns.len(), 1);
        assert!(warns[0].contains("failed to remove covered segment"));
        fs::set_permissions(&rep_dir, fs::Permissions::from_mode(0o755)).unwrap();
        let (removed_ok, warns_ok) =
            OpLogManager::prune_covered_segments_for_manifest(dir9.path(), &verified_snap).unwrap();
        assert_eq!(removed_ok, 1);
        assert!(warns_ok.is_empty());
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
    raw.extend_from_slice(br#"{"op_id":"op_half","schema_v":2,"hlc":"#);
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

#[test]
fn oplog_write_read_budget_symmetry_splits_large_batch_and_rejects_unsealable_op() {
    use kernel_core::limits::{MAX_DECOMPRESSED_OPLOG_SEGMENT_BYTES, TARGET_RAW_OPLOG_SEGMENT_BYTES};
    use kernel_core::ops::OpPayload;
    use kernel_store::oplog::partition_oplog_jsonl_chunks;
    use kernel_store::Store;

    // 1. Unit partition boundaries: splits strictly at target_bytes and rejects single op > hard_max
    let small_ops: Vec<OpEnvelope> = (0..3)
        .map(|i| make_op(&format!("op_part_{}", i), 100 + i, 0, "rep_part"))
        .collect();
    let single_line_len = serde_json::to_string(&small_ops[0]).unwrap().len() + 1;
    let exact_two = partition_oplog_jsonl_chunks(&small_ops, single_line_len * 2, single_line_len * 4).unwrap();
    assert_eq!(exact_two.len(), 2);
    assert_eq!(exact_two[0].1, "op_part_1");
    assert_eq!(exact_two[1].1, "op_part_2");
    assert!(partition_oplog_jsonl_chunks(&small_ops, single_line_len, single_line_len - 1).is_err());

    // 2. End-to-end Store batch exceeding TARGET_RAW_OPLOG_SEGMENT_BYTES (50 x 400 KiB ~= 20 MiB > 16 MiB)
    //    auto-seals into multiple <= 16 MiB segments, passes doctor_verify, and survives cache wipe!
    let tmp = tempdir().unwrap();
    fs::write(tmp.path().join("config.toml"), "redact_mode = \"off\"\n").unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let big_details = "a".repeat(400 * 1024);
    let batch: Vec<OpPayload> = (0..50)
        .map(|i| OpPayload::TimelineAppend {
            id: format!("tml_big_{:03}", i),
            timestamp: format!("2026-01-01T00:{:02}:00Z", i),
            workstream_id: None,
            todo_id: None,
            kind: "note".into(),
            summary: format!("Bulk event {}", i),
            details: big_details.clone(),
            files: Vec::new(),
            commit_sha: String::new(),
            metadata: serde_json::json!({}),
        })
        .collect();
    store
        .commit_ops(
            ActorRef { kind: "agent".into(), client: "test".into(), session_id: None },
            Some("personal"),
            batch,
        )
        .unwrap();
    assert_eq!(store.wal_op_count(), 0, "batch > TARGET_RAW_OPLOG_SEGMENT_BYTES must auto-seal");
    let segs = OpLogManager::list_sealed_segments(&tmp.path().join("store")).unwrap();
    assert!(
        segs.len() >= 2,
        "expected >= 2 segments for ~20 MiB batch at {} B target, got {}",
        TARGET_RAW_OPLOG_SEGMENT_BYTES,
        segs.len()
    );
    let doc = store.doctor_verify().unwrap();
    assert!(doc.ok, "doctor_verify failed after multi-segment seal: {:?}", doc);

    // Wipe derived SQLite cache and reopen -> all 50 timeline events rebuild cleanly within 64 MiB read cap
    drop(store);
    fs::remove_file(tmp.path().join("cache").join("index.db")).unwrap();
    let reopened = Store::open(tmp.path()).unwrap();
    assert_eq!(reopened.list_timeline(None, 100, &kernel_core::scope::ScopeFilter::All).unwrap().len(), 50);

    // 3. Single op exceeding MAX_DECOMPRESSED_OPLOG_SEGMENT_BYTES fails closed BEFORE WAL/SQLite commit
    let oversized_body = "z".repeat(MAX_DECOMPRESSED_OPLOG_SEGMENT_BYTES + 1024);
    let err = reopened
        .commit_ops(
            ActorRef { kind: "agent".into(), client: "test".into(), session_id: None },
            Some("personal"),
            vec![OpPayload::TimelineAppend {
                id: "tml_oversized".into(),
                timestamp: "2026-01-02T00:00:00Z".into(),
                workstream_id: None,
                todo_id: None,
                kind: "note".into(),
                summary: "Oversized".into(),
                details: oversized_body,
                files: Vec::new(),
                commit_sha: String::new(),
                metadata: serde_json::json!({}),
            }],
        )
        .unwrap_err();
    assert!(err.to_string().contains("exceeds hard segment limit"));
    assert_eq!(reopened.wal_op_count(), 0);
    assert_eq!(reopened.list_timeline(None, 100, &kernel_core::scope::ScopeFilter::All).unwrap().len(), 50);
}

#[test]
fn physical_storage_writer_lock_blocks_cross_home_symlink_and_cross_process_writers() {
    use kernel_store::{Store, StoreLayout};
    use std::process::{Command, Stdio};

    let root = tempdir().unwrap();
    let home_a = root.path().join("home_a");
    let home_b = root.path().join("home_b");
    let shared_mem = root.path().join("shared_memory");
    let data_a = root.path().join("data_a");
    let data_b = root.path().join("data_b");
    fs::create_dir_all(&home_a).unwrap();
    fs::create_dir_all(&home_b).unwrap();
    fs::create_dir_all(&shared_mem).unwrap();

    let inst_lock_path = home_a.join("run/daemon.instance.lock");
    fs::create_dir_all(inst_lock_path.parent().unwrap()).unwrap();
    let inst_lock = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&inst_lock_path)
        .unwrap();
    fs2::FileExt::try_lock_exclusive(&inst_lock).unwrap();

    let layout_a = StoreLayout {
        space_id: "default".into(),
        global_home: home_a.clone(),
        memory_dir: shared_mem.clone(),
        data_dir: data_a,
        run_dir: home_a.join("run"),
        credentials_file: None,
    };
    let store_a = Store::open_with_layout(layout_a)
        .unwrap()
        .with_instance_lock(inst_lock);

    // 1. Distinct global_home pointing at the SAME physical memory_dir MUST fail closed
    let layout_b = StoreLayout {
        space_id: "default".into(),
        global_home: home_b.clone(),
        memory_dir: shared_mem.clone(),
        data_dir: data_b.clone(),
        run_dir: home_b.join("run"),
        credentials_file: None,
    };
    let err_b = Store::open_with_layout(layout_b)
        .err()
        .expect("second writer on same memory_dir must fail");
    assert!(
        err_b.to_string().contains("storage_writer_locked"),
        "expected storage_writer_locked, got: {err_b}"
    );

    // 2. Symlink alias pointing to the SAME physical memory_dir MUST also fail closed
    #[cfg(unix)]
    {
        let alias = root.path().join("mem_alias");
        std::os::unix::fs::symlink(&shared_mem, &alias).unwrap();
        let alias_layout = StoreLayout {
            space_id: "default".into(),
            global_home: home_b.clone(),
            memory_dir: alias,
            data_dir: data_b.clone(),
            run_dir: home_b.join("run"),
            credentials_file: None,
        };
        let err_alias = Store::open_with_layout(alias_layout)
            .err()
            .expect("symlink alias writer must fail");
        assert!(
            err_alias.to_string().contains("storage_writer_locked"),
            "expected storage_writer_locked for symlink alias, got: {err_alias}"
        );

        // 3. Real cross-process contention: external process cannot flock while store_a is live
        let lock_file = shared_mem.join("store.writer.lock");
        let probe = Command::new("python3")
            .args([
                "-c",
                "import fcntl, sys; f=open(sys.argv[1],'r+'); fcntl.flock(f, fcntl.LOCK_EX|fcntl.LOCK_NB)",
                lock_file.to_str().unwrap(),
            ])
            .status();
        if let Ok(status) = probe {
            assert!(!status.success(), "child process must NOT acquire flock while Store is live");
        }
    }

    // 4. Dropping store_a releases both storage lock AND instance lock cleanly (without unlinking lock file)
    drop(store_a);
    assert!(shared_mem.join("store.writer.lock").exists());
    let inst_check = fs::OpenOptions::new().read(true).write(true).open(&inst_lock_path).unwrap();
    fs2::FileExt::try_lock_exclusive(&inst_check).expect("instance lock must be released on drop");
    drop(inst_check);

    // 5. Real cross-process holder blocks Store::open_with_layout until child exits
    #[cfg(unix)]
    {
        use std::io::{BufRead, BufReader, Write};
        let lock_file = shared_mem.join("store.writer.lock");
        let spawn = Command::new("python3")
            .args([
                "-u",
                "-c",
                "import fcntl, sys; f=open(sys.argv[1],'r+'); fcntl.flock(f, fcntl.LOCK_EX|fcntl.LOCK_NB); print('HELD', flush=True); sys.stdin.readline()",
                lock_file.to_str().unwrap(),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn();
        if let Ok(mut child) = spawn {
            let mut line = String::new();
            let mut reader = BufReader::new(child.stdout.take().unwrap());
            reader.read_line(&mut line).unwrap();
            assert_eq!(line.trim(), "HELD");

            let layout_c = StoreLayout {
                space_id: "default".into(),
                global_home: home_b.clone(),
                memory_dir: shared_mem.clone(),
                data_dir: data_b.clone(),
                run_dir: home_b.join("run"),
                credentials_file: None,
            };
            let err_proc = Store::open_with_layout(layout_c)
                .err()
                .expect("Store::open must fail while external process holds store.writer.lock");
            assert!(err_proc.to_string().contains("storage_writer_locked"));

            // Release child and verify clean reopen
            let _ = child.stdin.as_mut().unwrap().write_all(b"release\n");
            let _ = child.wait();
        }
    }

    let reopened = Store::open_with_layout(StoreLayout {
        space_id: "default".into(),
        global_home: home_b.clone(),
        memory_dir: shared_mem,
        data_dir: data_b,
        run_dir: home_b.join("run"),
        credentials_file: None,
    })
    .unwrap();
    assert!(reopened.doctor_verify().unwrap().ok);
}

#[test]
fn p2_01_encode_oplog_segments_bounded_splits_oversized_compressed_multi_op_batch() {
    use kernel_core::limits::{zstd_decode_bounded, MAX_DECOMPRESSED_OPLOG_SEGMENT_BYTES};
    use kernel_core::ops::OpPayload;
    use kernel_store::oplog::encode_oplog_segments_bounded;

    // Build 8 ops with deterministic pseudo-random hex payloads (~16 KiB each, ~128 KiB total)
    // that resist Zstd compression so a single combined segment exceeds our tight compressed cap.
    let mut ops = Vec::new();
    for i in 0..8usize {
        let mut details = String::with_capacity(16 * 1024);
        for chunk in 0..256usize {
            let h = blake3::hash(format!("incompressible-{}-{}", i, chunk).as_bytes()).to_hex();
            details.push_str(&h);
        }
        let mut op = make_op(&format!("op_wire_{:02}", i), 1000 + i as i64, 0, "rep_wire");
        op.payload = OpPayload::TimelineAppend {
            id: format!("tml_wire_{:02}", i),
            timestamp: format!("2026-02-12T10:{:02}:00Z", i),
            workstream_id: None,
            todo_id: None,
            kind: "note".into(),
            summary: format!("Wire cap op {}", i),
            details,
            files: Vec::new(),
            commit_sha: String::new(),
            metadata: serde_json::json!({}),
        };
        ops.push(op);
    }

    let max_compressed = 20 * 1024; // 20 KiB compressed budget vs ~64 KiB compressed combined
    let segs = encode_oplog_segments_bounded(
        &ops,
        1024 * 1024, // raw target intentionally larger so compressed-size splitting MUST trigger
        MAX_DECOMPRESSED_OPLOG_SEGMENT_BYTES,
        max_compressed,
    )
    .unwrap();

    assert!(segs.len() >= 3, "expected compressed-budget bisect into >= 3 segments, got {}", segs.len());
    let mut roundtripped_ids = Vec::new();
    for (compressed, last_op_id) in &segs {
        assert!(
            compressed.len() <= max_compressed,
            "sealed multi-op segment {} bytes exceeded compressed budget {}",
            compressed.len(),
            max_compressed
        );
        let raw = zstd_decode_bounded(compressed, MAX_DECOMPRESSED_OPLOG_SEGMENT_BYTES, "test").unwrap();
        let text = String::from_utf8(raw).unwrap();
        let mut last_in_seg = String::new();
        for line in text.lines() {
            let env: OpEnvelope = serde_json::from_str(line).unwrap();
            last_in_seg = env.op_id.clone();
            roundtripped_ids.push(env.op_id);
        }
        assert_eq!(&last_in_seg, last_op_id);
    }
    let expected_ids: Vec<String> = ops.iter().map(|o| o.op_id.clone()).collect();
    assert_eq!(roundtripped_ids, expected_ids, "op ordering must be preserved across splits");

    // Single op exceeding hard_max_raw_bytes fails closed
    let err = encode_oplog_segments_bounded(&ops[..1], 64, 64, max_compressed).unwrap_err();
    assert!(err.to_string().contains("exceeds hard segment limit"), "unexpected err: {err}");

    // P2-01: Single op below raw ceiling whose compressed segment exceeds max_compressed_bytes
    // MUST fail closed both directly and when bisected down from a multi-op batch!
    let tight_comp = 1024;
    let err_single = encode_oplog_segments_bounded(
        &ops[..1],
        1024 * 1024,
        MAX_DECOMPRESSED_OPLOG_SEGMENT_BYTES,
        tight_comp,
    )
    .unwrap_err();
    assert!(
        err_single.to_string().contains("exceeds hard sealed segment limit"),
        "unexpected singleton compressed overflow err: {err_single}"
    );
    let err_bisect = encode_oplog_segments_bounded(
        &ops[..2],
        1024 * 1024,
        MAX_DECOMPRESSED_OPLOG_SEGMENT_BYTES,
        tight_comp,
    )
    .unwrap_err();
    assert!(
        err_bisect.to_string().contains("exceeds hard sealed segment limit"),
        "unexpected bisected compressed overflow err: {err_bisect}"
    );

    // Pre-WAL gate (`validate_envelopes_fit_segment_budget`) rejects an indivisible high-entropy
    // single operation (< 64 MiB raw, > 10 MiB Zstd-3) BEFORE WAL acceptance!
    let mut big_hex = String::with_capacity(14 * 1024 * 1024);
    let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
    const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    while big_hex.len() < 14 * 1024 * 1024 {
        x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let mut v = x;
        for _ in 0..10 {
            big_hex.push(BASE64[(v & 63) as usize] as char);
            v >>= 6;
        }
    }
    let mut oversized_op = make_op("op_big_comp", 2000, 0, "rep_wire");
    oversized_op.payload = OpPayload::TimelineAppend {
        id: "tml_big_comp".into(),
        timestamp: "2026-02-12T10:30:00Z".into(),
        workstream_id: None,
        todo_id: None,
        kind: "note".into(),
        summary: "High-entropy compressed overflow".into(),
        details: big_hex,
        files: Vec::new(),
        commit_sha: String::new(),
        metadata: serde_json::json!({}),
    };
    let pre_wal_err = OpLogManager::validate_envelopes_fit_segment_budget(&[oversized_op]).unwrap_err();
    assert!(
        pre_wal_err.to_string().contains("exceeds hard sealed segment limit"),
        "pre-WAL budget gate must reject compressed singleton overflow: {pre_wal_err}"
    );
}
