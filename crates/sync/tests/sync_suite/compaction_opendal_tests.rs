use anyhow::Result;
use kernel_core::config::{SyncConfig, SyncEncryptionMode};
use kernel_core::models::now_utc_rfc3339;
use kernel_core::ops::OpPayload;
use kernel_store::Store;
use kernel_sync::crypto::{generate_key_bytes, write_key_file};
use kernel_sync::transport::{
    CompactionPushOutcome, ControlPlaneRemote, SnapshotUpload,
};
use kernel_sync::SyncEngine;
use std::fs;
use std::sync::Arc;

use crate::sync_harness::*;

#[test]
fn opendal_encrypted_chunked_snapshot_compaction_bootstrap_and_diff_upload() -> Result<()> {
    use kernel_core::config::OpenDalSyncConfig;
    use kernel_sync::opendal_remote::OpenDalControlPlaneRemote;

    let tmp = tempfile::tempdir()?;
    let bucket_dir = tmp.path().join("s3-snap-bucket");
    let shared_key = tmp.path().join("snap.key");
    write_key_file(&shared_key, &generate_key_bytes(), false)?;

    let mut cfg = SyncConfig {
        enabled: true,
        backend: "opendal".into(),
        interval_secs: 60,
        encryption: SyncEncryptionMode::XChaCha20Poly1305,
        key_file: shared_key.to_string_lossy().to_string().into(),
        compact_min_segments: 0,
        compact_gc_grace_secs: 3600,
        pull_concurrency: 16,
        opendal: OpenDalSyncConfig {
            provider: "fs".into(),
            root: bucket_dir.to_string_lossy().to_string().into(),
            single_writer: true,
            ..Default::default()
        },
        ..SyncConfig::default()
    };

    let home_a = tmp.path().join("mac_a");
    let home_b = tmp.path().join("mac_b_active");
    let home_c = tmp.path().join("linux_c_cold");
    let store_a = Arc::new(Store::open(&home_a)?);
    let store_b = Arc::new(Store::open(&home_b)?);

    // Mac A writes 2 workstreams + refs + memories across 2 sealed segments
    store_a.commit_ops(
        test_actor(),
        None,
        vec![
            OpPayload::WorkstreamUpsert {
                id: "ws_alpha".into(),
                slug: "alpha".into(),
                title: "Alpha".into(),
                status: "active".into(),
                goal: "Goal A".into(),
                current_state: "State A".into(),
                cautions: vec![],
                decisions: vec![],
                blockers: vec![],
                open_questions: vec![],
                next_steps: vec![],
                touched_files: vec![],
                provenance: serde_json::json!({}),
                repo_refs: vec![],
                canvas_layout: serde_json::json!({}),
                timestamp: now_utc_rfc3339(),
            },
            OpPayload::WorkstreamAddRef {
                ref_id: "ref_alpha_1".into(),
                workstream_id: "ws_alpha".into(),
                name: "spec.md".into(),
                description: "Spec".into(),
                kind: "reference".into(),
                content_md: "# Spec\nImmutable historical report.\n".repeat(10),
                metadata: serde_json::json!({}),
                timestamp: now_utc_rfc3339(),
            },
        ],
    )?;
    let eng_a = SyncEngine::new(store_a.clone(), cfg.clone());
    eng_a.sync_once(false)?;

    upsert_memory(&store_a, "mem_a1", "snap.alpha", "Alpha Mem", "Body v1", None);
    eng_a.sync_once(false)?;

    // Active Mac B syncs BEFORE compaction so its frontier already covers {MacA: 2}
    let eng_b = SyncEngine::new(store_b.clone(), cfg.clone());
    assert_eq!(eng_b.sync_once(false)?.pulled_segments, 2);

    // 1. Compact WITHOUT prune_now (grace_secs=3600 keeps fresh remote segments if modified_ms present, or prunes if None; test both!)
    let comp_1 = eng_a.compact_once(false, false)?;
    assert!(!comp_1.local_only);
    assert!(comp_1.chunks_total >= 2);
    assert_eq!(comp_1.chunks_uploaded, comp_1.chunks_total);

    // Force immediate remote segment GC (`prune_now = true`) + small delta on Memory ONLY
    upsert_memory(&store_a, "mem_a1", "snap.alpha", "Alpha Mem", "Body v2", None);
    let comp_2 = eng_a.compact_once(false, true)?;
    // Unchanged `workstream_refs` chunk is ALREADY on remote -> 0-byte re-upload!
    assert!(comp_2.chunks_uploaded < comp_2.chunks_total);
    assert!(bucket_dir.join("snapshots/manifests").is_dir());

    // 2. Brand-new Linux C cold-bootstraps from encrypted chunked snapshot (`ops/` was pruned!)
    let store_c = Arc::new(Store::open(&home_c)?);
    let eng_c = SyncEngine::new(store_c.clone(), cfg.clone());
    let rc = eng_c.sync_once(false)?;
    assert!(rc.snapshot_bootstrapped);
    assert_eq!(rc.snapshot_id.as_deref(), Some(comp_2.snapshot_id.as_str()));
    assert_eq!(store_c.get_memory("snap.alpha")?.unwrap().body, "Body v2");
    assert!(store_c.get_workstream_by_id_or_slug("alpha")?.is_some());
    assert!(store_c.doctor_verify()?.ok);

    // 3. Active Mac B (was at {MacA: 2}, behind {MacA: 3} while seg 3 was pruned!) fast-forwards via snapshot while preserving its own local unpushed edit!
    upsert_memory(&store_b, "mem_b_local", "snap.beta_local", "Beta Local", "Unpushed local op", None);
    let rb_ff = eng_b.sync_once(false)?;
    assert!(rb_ff.snapshot_bootstrapped);
    assert_eq!(rb_ff.pushed_segments, 1);
    assert_eq!(store_b.get_memory("snap.alpha")?.unwrap().body, "Body v2");
    assert!(store_b.get_memory("snap.beta_local")?.is_some());

    // 4. Clone/fork rotation during snapshot bootstrap when remote snapshot covers higher seq for same replica_id!
    let home_clone = tmp.path().join("mac_a_cloned_stale");
    fs::create_dir_all(&home_clone)?;
    fs::copy(home_a.join("replica.json"), home_clone.join("replica.json"))?;
    let store_clone = Arc::new(Store::open(&home_clone)?);
    assert_eq!(store_clone.replica().replica_id, store_a.replica().replica_id);
    let r_clone = SyncEngine::new(store_clone.clone(), cfg.clone()).sync_once(false)?;
    assert!(r_clone.snapshot_bootstrapped);
    assert!(r_clone.replica_rotated);
    assert_ne!(store_clone.replica().replica_id, store_a.replica().replica_id);

    // 5. Auto-compaction inside `sync_once` when `compact_min_segments` threshold is met (and interval throttle check!)
    cfg.compact_min_segments = 1;
    cfg.compact_min_interval_secs = 86_400;
    let eng_auto_throttled = SyncEngine::new(store_a.clone(), cfg.clone());
    // Recently compacted on store_a -> throttled (`compacted == false`)
    let r_throt = eng_auto_throttled.sync_once(true)?;
    assert!(!r_throt.compacted);

    cfg.compact_min_interval_secs = 0;
    upsert_memory(&store_c, "mem_c1", "snap.gamma", "Gamma", "Trigger auto compact", None);
    let eng_auto = SyncEngine::new(store_c.clone(), cfg.clone());
    let r_auto = eng_auto.sync_once(false)?;
    assert!(r_auto.compacted);
    assert!(r_auto.snapshot_id.is_some());

    // Second auto-compact when `last_compacted_at` is Some(...) and elapsed >= 0, plus non-RFC3339 fallback
    let r_auto_2 = eng_auto.sync_once(true)?;
    assert!(r_auto_2.compacted);
    let mut bad_ts_cursor = kernel_sync::load_cursor_state(&home_c);
    bad_ts_cursor.last_compacted_at = Some("not-a-valid-rfc3339".into());
    kernel_sync::save_cursor_state(&home_c, &bad_ts_cursor)?;
    let _ = eng_auto.sync_once(true)?;

    // Push one uncovered segment so `od_remote.list_segments()` and `read_segment()` have a live segment
    upsert_memory(&store_c, "mem_c2", "snap.delta", "Delta", "Uncovered seg", None);
    let mut no_compact_cfg = cfg.clone();
    no_compact_cfg.compact_min_segments = 0;
    SyncEngine::new(store_c.clone(), no_compact_cfg).sync_once(false)?;

    // 6. Local-only compaction & disabled/bad backend branches on `compact_once`
    let local_only_rep = eng_auto.compact_once(true, false)?;
    assert!(local_only_rep.local_only);
    let disabled_cfg = SyncConfig::default();
    assert!(SyncEngine::new(store_c.clone(), disabled_cfg).compact_once(false, false)?.local_only);
    let mut bad_cfg = cfg.clone();
    bad_cfg.backend = "ftp".into();
    assert!(SyncEngine::new(store_c.clone(), bad_cfg).compact_once(false, false).is_err());

    // 6b. Local-only auto-compaction threshold, interval throttle, and cursor persistence
    let local_home = tmp.path().join("local_only_auto_compact");
    let local_store = Arc::new(Store::open(&local_home)?);
    let mut local_cfg = SyncConfig::default();
    local_cfg.compact_min_segments = 0;
    assert!(!SyncEngine::should_auto_compact_local(&local_home, &local_cfg));

    local_cfg.compact_min_segments = 2;
    local_cfg.compact_min_interval_secs = 86_400;
    assert!(!SyncEngine::should_auto_compact_local(&local_home, &local_cfg));
    upsert_memory(&local_store, "mem_l1", "local.one", "One", "Local body 1", None);
    local_store.seal_wal()?;
    assert!(!SyncEngine::should_auto_compact_local(&local_home, &local_cfg));
    upsert_memory(&local_store, "mem_l2", "local.two", "Two", "Local body 2", None);
    local_store.seal_wal()?;
    assert!(SyncEngine::should_auto_compact_local(&local_home, &local_cfg));

    let lc_rep = SyncEngine::compact_local_only(&local_store, 90)?;
    assert!(lc_rep.local_only);
    assert_eq!(lc_rep.local_segments_pruned, 2);
    let lc_cursor = kernel_sync::load_cursor_state(&local_home);
    assert_eq!(lc_cursor.last_snapshot_id.as_deref(), Some(lc_rep.snapshot_id.as_str()));
    assert!(lc_cursor.last_compacted_at.is_some());

    // Newly sealed segments within cooldown window stay throttled until interval elapses
    upsert_memory(&local_store, "mem_l3", "local.three", "Three", "Local body 3", None);
    local_store.seal_wal()?;
    upsert_memory(&local_store, "mem_l4", "local.four", "Four", "Local body 4", None);
    local_store.seal_wal()?;
    assert!(!SyncEngine::should_auto_compact_local(&local_home, &local_cfg));

    // Deleting sync/state.json still falls back to snapshots/latest.json created_at cooldown!
    fs::remove_file(local_home.join("sync").join("state.json"))?;
    assert!(!SyncEngine::should_auto_compact_local(&local_home, &local_cfg));

    local_cfg.compact_min_interval_secs = 0;
    assert!(SyncEngine::should_auto_compact_local(&local_home, &local_cfg));

    // Only UNCOVERED segments count toward threshold: simulate 2 stale already-covered segments on disk
    let lc_rep2 = SyncEngine::compact_local_only(&local_store, 90)?;
    assert_eq!(lc_rep2.local_segments_pruned, 2);
    let snap2 = local_store.latest_local_snapshot()?.expect("local snapshot");
    let mut covered_paths = Vec::new();
    for seg_key in snap2.covered_segment_names.iter().take(2) {
        let (rep, fname) = seg_key.split_once('/').expect("rep/fname");
        let p = local_store.store_dir().join("ops").join(rep).join(fname);
        fs::create_dir_all(p.parent().unwrap())?;
        fs::write(&p, b"stale-covered")?;
        covered_paths.push(p);
    }
    assert_eq!(covered_paths.len(), 2);
    assert!(!SyncEngine::should_auto_compact_local(&local_home, &local_cfg));
    for p in covered_paths {
        fs::remove_file(p)?;
    }
    // R12-P0-02: Same-seq segments with DIFFERENT hashes than `covered_segment_names` are forks
    // (uncovered) and MUST NOT be treated as covered!
    let rep_dir = local_store
        .store_dir()
        .join("ops")
        .join(local_store.replica().replica_id);
    fs::write(rep_dir.join("000001-0123456789abcdef.seg.zst"), b"fork1")?;
    fs::write(rep_dir.join("000002-0123456789abcdef.seg.zst"), b"fork2")?;
    assert!(SyncEngine::should_auto_compact_local(&local_home, &local_cfg));
    fs::remove_file(rep_dir.join("000001-0123456789abcdef.seg.zst"))?;
    fs::remove_file(rep_dir.join("000002-0123456789abcdef.seg.zst"))?;

    // Corrupt snapshots/latest.json or unreadable ops/ causes should_auto_compact_local to fail-safe (false)
    let broken_home = tmp.path().join("broken_auto_compact");
    fs::create_dir_all(broken_home.join("store").join("snapshots"))?;
    fs::write(
        broken_home.join("store").join("snapshots").join("latest.json"),
        "{corrupt",
    )?;
    assert!(!SyncEngine::should_auto_compact_local(&broken_home, &local_cfg));
    fs::remove_file(broken_home.join("store").join("snapshots").join("latest.json"))?;
    fs::write(broken_home.join("store").join("ops"), b"not-a-dir")?;
    assert!(!SyncEngine::should_auto_compact_local(&broken_home, &local_cfg));

    // compact_local_only propagates cursor-save failure instead of silently swallowing it
    let cursor_err_home = tmp.path().join("cursor_err_compact");
    let cursor_err_store = Arc::new(Store::open(&cursor_err_home)?);
    fs::write(cursor_err_home.join("sync"), b"blocking-file")?;
    assert!(SyncEngine::compact_local_only(&cursor_err_store, 90)
        .unwrap_err()
        .to_string()
        .contains("persist sync cursor state"));

    // 7. OpenDalControlPlaneRemote push_compaction guardrails & batch/segment helpers
    let od_remote = OpenDalControlPlaneRemote::from_store(&store_c, &cfg)?;
    assert!(od_remote.read_snapshot_chunks_batch(&[], 4)?.is_empty());
    let live_segs = od_remote.list_segments()?;
    assert!(!live_segs.is_empty());
    assert!(!od_remote.read_segment(&live_segs[0].rel_path)?.is_empty());
    let nested_chunk_dir = bucket_dir.join("snapshots").join("chunks").join("nested");
    fs::create_dir_all(&nested_chunk_dir)?;
    fs::write(nested_chunk_dir.join("ignore.bin"), b"x")?;
    fs::write(bucket_dir.join("snapshots").join("chunks").join(".tmp"), b"x")?;
    let _ = od_remote.list_snapshot_chunks()?;

    let dummy_m = od_remote.read_manifest()?.unwrap();
    let existing_snap_id = dummy_m.latest_snapshot.clone().unwrap();
    let existing_m_fname = format!("e{}-{}.json.enc", dummy_m.manifest_epoch, existing_snap_id);
    let existing_m_bytes = od_remote.read_snapshot_manifest(&existing_m_fname)?;
    let existing_chunks = od_remote.list_snapshot_chunks()?;
    let idemp_head = od_remote.probe_remote_head()?;
    let idemp_snap = SnapshotUpload {
        snapshot_id: existing_snap_id,
        remote_manifest_filename: existing_m_fname,
        manifest_bytes: existing_m_bytes,
        chunks: Vec::new(),
        active_remote_chunk_filenames: existing_chunks,
        gc_grace_secs: 0,
        gc_max_epoch: Some(dummy_m.manifest_epoch),
    };
    let _ = od_remote.push_compaction(idemp_head.as_deref(), &dummy_m, &idemp_snap, &[], "idemp")?;

    let mut enc_dummy = kernel_core::protocol::ENC_MAGIC.to_vec();
    enc_dummy.extend_from_slice(&[1, 2, 3]);
    let dummy_snap = SnapshotUpload {
        snapshot_id: "snap-1".into(),
        remote_manifest_filename: "snap-1.json.enc".into(),
        manifest_bytes: enc_dummy.clone(),
        chunks: vec![("c1.chunk.zst.enc".into(), enc_dummy.clone())],
        active_remote_chunk_filenames: vec!["c1.chunk.zst.enc".into()],
        gc_grace_secs: 0,
        gc_max_epoch: Some(0),
    };
    assert_eq!(
        od_remote.push_compaction(Some("stale-head"), &dummy_m, &dummy_snap, &[], "msg")?,
        CompactionPushOutcome::NonFastForward
    );
    let live_head = od_remote.probe_remote_head()?;
    assert!(od_remote
        .push_compaction(
            live_head.as_deref(),
            &dummy_m,
            &dummy_snap,
            &["bad/path".into()],
            "msg"
        )
        .is_err());
    let mut tiny_od_cfg = cfg.clone();
    tiny_od_cfg.git.max_segment_mb = 1;
    let tiny_od = OpenDalControlPlaneRemote::from_store(&store_c, &tiny_od_cfg)?;
    let mut huge_enc = vec![0u8; 2 * 1024 * 1024];
    huge_enc[..8].copy_from_slice(kernel_core::protocol::ENC_MAGIC);
    let huge_snap = SnapshotUpload {
        snapshot_id: "snap-huge".into(),
        remote_manifest_filename: "snap-huge.json.enc".into(),
        manifest_bytes: enc_dummy,
        chunks: vec![("huge.chunk.zst.enc".into(), huge_enc)],
        active_remote_chunk_filenames: vec![],
        gc_grace_secs: 0,
        gc_max_epoch: Some(0),
    };
    assert!(tiny_od
        .push_compaction(live_head.as_deref(), &dummy_m, &huge_snap, &[], "msg")
        .is_err());

    Ok(())
}
