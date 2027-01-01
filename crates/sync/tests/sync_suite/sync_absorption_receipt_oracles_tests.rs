//! End-to-End Sync Oracles for immutable Dot MV-Register & absorption receipts:
//! Pure behavioral proofs verifying immutable `Dot(op_id)` MV-Register + segment absorption
//! receipts under backup-clone same-`(replica_id, seq)` forks without ANY envelope rewriting.

use crate::mock_s3_server::ConcurrentMockS3;
use crate::multi_replica_convergence_tests::{make_s3_sync_cfg, write_s3_home_config};
use crate::sync_harness::{copy_dir_recursive, upsert_memory};
use anyhow::Result;
use kernel_core::config::SyncEncryptionMode;
use kernel_store::Store;
use kernel_sync::SyncEngine;
use std::collections::BTreeSet;
use std::sync::Arc;

/// Pre-cached fork absorption oracle:
/// Device C pre-caches `R/1:b` (writing `Y`) BEFORE Device A publishes `S1(R/1:a)` (writing `X`).
/// When C subsequently syncs `S1`, C MUST absorb pre-cached `R/1:b` into a new snapshot `S2`
/// covering BOTH `R/1:a` and `R/1:b`, publish `S2`, survive immediate GC (`prune_now=true`),
/// and allow cold Device D to recover BOTH `X` and `Y` bit-for-bit identically to C.
#[test]
fn r7_oracle_p0_01_precached_fork_segment_absorbed_survives_immediate_gc_and_cold_restore()
-> Result<()> {
    let srv = ConcurrentMockS3::start()?;
    let tmp = tempfile::tempdir()?;
    let cfg = make_s3_sync_cfg(&srv.endpoint(), "r7-p0-01", SyncEncryptionMode::XChaCha20Poly1305, "");

    let home_a = tmp.path().join("clone_a");
    let home_b = tmp.path().join("clone_b");
    let home_c = tmp.path().join("dev_c");
    let home_d = tmp.path().join("dev_d_cold");
    write_s3_home_config(&home_a, &cfg)?;
    write_s3_home_config(&home_c, &cfg)?;
    write_s3_home_config(&home_d, &cfg)?;

    let store_a = Arc::new(Store::open(&home_a)?);
    let shared_rep = store_a.replica().replica_id;
    drop(store_a);
    copy_dir_recursive(&home_a, &home_b);

    // Clone A writes `X` (R/1:a) and publishes remote snapshot `S1(R/1:a)` (covers ONLY R/1:a).
    let store_a = Arc::new(Store::open(&home_a)?);
    assert_eq!(store_a.replica().replica_id, shared_rep);
    upsert_memory(&store_a, "mem_p0", "demo.p0_01", "Fork X", "Body X from clone A", None);
    SyncEngine::new(store_a.clone(), cfg.clone()).compact_once(false, false)?;

    // Offline Clone B writes `Y` (R/1:b) at the exact same `(R, 1)`. Device C pre-caches R/1:b
    // on disk (simulating C pulling R/1:b before S1 landed) and applies it locally.
    let store_b = Arc::new(Store::open(&home_b)?);
    assert_eq!(store_b.replica().replica_id, shared_rep);
    upsert_memory(&store_b, "mem_p0", "demo.p0_01", "Fork Y", "Body Y from clone B", None);
    upsert_memory(&store_b, "mem_y_only", "demo.only_y", "Only Y", "Only Y survives GC", None);
    let seg_b = store_b.seal_wal()?.unwrap();

    let store_c = Arc::new(Store::open(&home_c)?);
    let c_rep_dir = store_c.store_dir().join("ops").join(&shared_rep);
    std::fs::create_dir_all(&c_rep_dir)?;
    let c_seg_b = c_rep_dir.join(seg_b.file_name().unwrap());
    std::fs::copy(&seg_b, &c_seg_b)?;
    store_c.ingest_remote_segments(std::slice::from_ref(&c_seg_b))?;
    assert_eq!(store_c.get_memory("demo.p0_01")?.unwrap().body, "Body Y from clone B");

    // Device C (which already pre-cached R/1:b on disk) syncs against remote S1(R/1:a):
    // MUST absorb pre-cached R/1:b into S2 and publish S2, then survive immediate remote GC!
    let eng_c = SyncEngine::new(store_c.clone(), cfg.clone());
    let rep_c = eng_c.sync_once(false)?;
    assert!(rep_c.snapshot_bootstrapped);
    assert!(rep_c.compacted, "C must publish merged S2 covering both R/1:a and R/1:b");
    eng_c.compact_once(false, true)?;

    // Cold Device D syncs from remote after immediate GC and MUST recover BOTH X and Y!
    let store_d = Arc::new(Store::open(&home_d)?);
    SyncEngine::new(store_d.clone(), cfg).sync_once(false)?;

    let mem_d = store_d.get_memory("demo.p0_01")?.expect("demo.p0_01 on D");
    assert_eq!(mem_d.conflict_branches.len(), 1, "both X and Y must survive GC");
    let bodies: BTreeSet<String> = [mem_d.body.clone(), mem_d.conflict_branches[0].body.clone()]
        .into_iter()
        .collect();
    assert_eq!(
        bodies,
        BTreeSet::from(["Body X from clone A".into(), "Body Y from clone B".into()])
    );
    assert_eq!(
        store_d.get_memory("demo.only_y")?.expect("demo.only_y on D").body,
        "Only Y survives GC"
    );
    assert!(store_c.diff_control_plane_with(&store_d, false)?.is_empty());
    assert!(store_c.doctor_verify()?.ok);
    assert!(store_d.doctor_verify()?.ok);
    Ok(())
}

/// Single-batch colliding same-`(R, 1)` fork preservation oracle:
/// Without any snapshot on remote, a single-batch pull of colliding same-`(R, 1)` segments
/// `R/1:a` (X) and `R/1:b` (Y) MUST preserve BOTH heads on Device C, compact cleanly, and
/// restore identically on Cold Device D.
#[test]
fn r7_oracle_p1_01_no_snapshot_single_batch_same_seq_fork_preserves_both_and_compacts()
-> Result<()> {
    let srv = ConcurrentMockS3::start()?;
    let tmp = tempfile::tempdir()?;
    let cfg = make_s3_sync_cfg(&srv.endpoint(), "r7-p1-01", SyncEncryptionMode::XChaCha20Poly1305, "");

    let home_a = tmp.path().join("clone_a");
    let home_b = tmp.path().join("clone_b");
    let home_c = tmp.path().join("dev_c");
    let home_d = tmp.path().join("dev_d");
    write_s3_home_config(&home_a, &cfg)?;
    write_s3_home_config(&home_c, &cfg)?;
    write_s3_home_config(&home_d, &cfg)?;

    let store_a = Arc::new(Store::open(&home_a)?);
    let shared_rep = store_a.replica().replica_id;
    drop(store_a);
    copy_dir_recursive(&home_a, &home_b);

    // Clone A pushes R/1:a; Clone B pushes R/1:b concurrently (both at seq=1, no snapshot).
    let store_a = Arc::new(Store::open(&home_a)?);
    upsert_memory(&store_a, "mem_p1", "demo.p1_01", "X", "Fork body X", None);
    SyncEngine::new(store_a.clone(), cfg.clone()).sync_once(false)?;

    let store_b = Arc::new(Store::open(&home_b)?);
    std::thread::sleep(std::time::Duration::from_millis(5));
    upsert_memory(&store_b, "mem_p1", "demo.p1_01", "Y", "Fork body Y", None);
    SyncEngine::new(store_b.clone(), cfg.clone()).sync_once(false)?;

    // Fresh Device C pulls BOTH R/1:a and R/1:b in ONE batch (no snapshot)!
    let store_c = Arc::new(Store::open(&home_c)?);
    let eng_c = SyncEngine::new(store_c.clone(), cfg.clone());
    assert_eq!(eng_c.sync_once(false)?.pulled_segments, 2);

    let mem_c = store_c.get_memory("demo.p1_01")?.unwrap();
    assert_eq!(mem_c.conflict_branches.len(), 1, "single-batch fork MUST preserve both X and Y");
    let bodies: BTreeSet<String> = [mem_c.body.clone(), mem_c.conflict_branches[0].body.clone()]
        .into_iter()
        .collect();
    assert_eq!(bodies, BTreeSet::from(["Fork body X".into(), "Fork body Y".into()]));
    assert!(
        mem_c.conflict_branches[0].replica_id == shared_rep,
        "immutable original replica_id must be preserved without synthetic _fk_ suffix"
    );

    // Compaction succeeds, publishes snapshot covering BOTH variants, and D restores bit-for-bit!
    eng_c.compact_once(false, true)?;
    let store_d = Arc::new(Store::open(&home_d)?);
    SyncEngine::new(store_d.clone(), cfg).sync_once(false)?;
    assert!(store_c.diff_control_plane_with(&store_d, false)?.is_empty());
    assert!(store_d.doctor_verify()?.ok);
    Ok(())
}

/// Arrival-batch invariance and causal dot-distinction oracle:
/// Proves arrival-batch / repack invariance AND exact causal distinction:
/// - `R/1:a` writes `X`, `R/1:b` writes `Y` (same `(R, 1)` fork).
/// - Peer P observes ONLY `Y` and writes `Z_observes_Y` (`dot:<op_y>`).
/// - Peer Q observes ONLY `X` and writes `Z_observes_X` (`dot:<op_x>`).
/// - Device C1 ingests all 4 segments in 1 batch; Device C2 ingests `R/1:a` -> compacts `S1` ->
///   ingests `R/1:b` -> absorbs `S2` -> ingests `P/1` and `Q/1` across separate batches.
/// - Asserts `C1 == C2` bit-for-bit (0 diffs), BOTH `X` and `Y` retired cleanly, BOTH `Z_observes_Y`
///   and `Z_observes_X` survive as the exact 2 concurrent heads, and ZERO `_fk_` synthetic suffixes!
#[test]
fn r7_oracle_p1_02_one_batch_vs_two_batch_repack_parity_and_causal_distinction() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home_a = tmp.path().join("clone_a");
    let home_b = tmp.path().join("clone_b");
    let home_p = tmp.path().join("peer_p");
    let home_q = tmp.path().join("peer_q");
    let home_c1 = tmp.path().join("dev_c1_one_batch");
    let home_c2 = tmp.path().join("dev_c2_repack");

    let store_a = Store::open(&home_a)?;
    drop(store_a);
    copy_dir_recursive(&home_a, &home_b);

    let store_a = Store::open(&home_a)?;
    upsert_memory(&store_a, "mem_p2", "demo.p1_02", "X", "Fork X", None);
    let seg_a = store_a.seal_wal()?.unwrap();

    let store_b = Store::open(&home_b)?;
    std::thread::sleep(std::time::Duration::from_millis(5));
    upsert_memory(&store_b, "mem_p2", "demo.p1_02", "Y", "Fork Y", None);
    let seg_b = store_b.seal_wal()?.unwrap();

    // Peer P observes ONLY R/1:b (Y) and writes Z_observes_Y retiring dot(Y) only!
    let store_p = Store::open(&home_p)?;
    store_p.ingest_remote_segments(std::slice::from_ref(&seg_b))?;
    let base_y = store_p.memory_base_op_id("demo.p1_02", true)?;
    upsert_memory(&store_p, "mem_p2", "demo.p1_02", "ZY", "Z observes Y", Some(base_y));
    let seg_p = store_p.seal_wal()?.unwrap();

    // Peer Q observes ONLY R/1:a (X) and writes Z_observes_X retiring dot(X) only!
    let store_q = Store::open(&home_q)?;
    store_q.ingest_remote_segments(std::slice::from_ref(&seg_a))?;
    let base_x = store_q.memory_base_op_id("demo.p1_02", true)?;
    upsert_memory(&store_q, "mem_p2", "demo.p1_02", "ZX", "Z observes X", Some(base_x));
    let seg_q = store_q.seal_wal()?.unwrap();

    let stage_seg = |dst_store: &Store, src: &std::path::Path| -> Result<std::path::PathBuf> {
        let rep = src.parent().unwrap().file_name().unwrap();
        let dir = dst_store.store_dir().join("ops").join(rep);
        std::fs::create_dir_all(&dir)?;
        let dst = dir.join(src.file_name().unwrap());
        std::fs::copy(src, &dst)?;
        Ok(dst)
    };

    // Device C1 ingests all 4 segments in ONE batch!
    let store_c1 = Store::open(&home_c1)?;
    let c1_paths = vec![
        stage_seg(&store_c1, &seg_a)?,
        stage_seg(&store_c1, &seg_b)?,
        stage_seg(&store_c1, &seg_p)?,
        stage_seg(&store_c1, &seg_q)?,
    ];
    store_c1.ingest_remote_segments(&c1_paths)?;

    // Device C2 ingests R/1:a -> compacts S1 -> ingests R/1:b -> absorbs S2 -> ingests P/1 -> Q/1!
    let store_c2 = Store::open(&home_c2)?;
    let c2_a = stage_seg(&store_c2, &seg_a)?;
    store_c2.ingest_remote_segments(std::slice::from_ref(&c2_a))?;
    let (snap1, _) = store_c2.compact_local(30, false)?;
    let _c2_b = stage_seg(&store_c2, &seg_b)?;
    store_c2.absorb_uncovered_tails_into_local_snapshot(&snap1, false)?;
    let c2_p = stage_seg(&store_c2, &seg_p)?;
    store_c2.ingest_remote_segments(std::slice::from_ref(&c2_p))?;
    let c2_q = stage_seg(&store_c2, &seg_q)?;
    store_c2.ingest_remote_segments(std::slice::from_ref(&c2_q))?;

    // Bit-for-bit Control-Plane parity between 1-batch and multi-batch repacked history!
    let diffs = store_c1.diff_control_plane_with(&store_c2, false)?;
    assert!(diffs.is_empty(), "P1-02: 1-batch vs multi-batch repack diverged: {diffs:#?}");

    let mem_c1 = store_c1.get_memory("demo.p1_02")?.unwrap();
    assert_eq!(mem_c1.conflict_branches.len(), 1);
    let bodies: BTreeSet<String> = [mem_c1.body.clone(), mem_c1.conflict_branches[0].body.clone()]
        .into_iter()
        .collect();
    assert_eq!(
        bodies,
        BTreeSet::from(["Z observes X".into(), "Z observes Y".into()])
    );
    assert!(!store_c1.memory_base_op_id("demo.p1_02", true)?.contains("_fk_"));
    assert!(store_c1.doctor_verify()?.ok);
    assert!(store_c2.doctor_verify()?.ok);
    Ok(())
}
