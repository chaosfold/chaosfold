use crate::sync_harness::{shared_test_key_path, upsert_memory};
use anyhow::Result;
use kernel_core::config::{SyncConfig, SyncEncryptionMode};
use kernel_store::Store;
use kernel_sync::SyncEngine;
use std::fs;
use std::path::Path;
use std::sync::Arc;

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else {
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

fn make_fs_sync_cfg(remote_root: &Path) -> SyncConfig {
    let mut cfg = SyncConfig::default();
    cfg.enabled = true;
    cfg.backend = "opendal".into();
    cfg.encryption = SyncEncryptionMode::XChaCha20Poly1305;
    cfg.key_file = shared_test_key_path(remote_root).into();
    cfg.opendal.provider = "fs".into();
    cfg.opendal.root = remote_root.to_string_lossy().to_string().into();
    cfg.opendal.single_writer = true;
    cfg
}

#[test]
fn p0_01_restored_old_backup_offline_writes_survive_remote_snapshot_bootstrap() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let remote_root = tmp.path().join("remote_bucket");
    let home_a = tmp.path().join("device_a");
    let backup_dir = tmp.path().join("device_a_backup_seq1");
    let home_restored_lt = tmp.path().join("device_a_restored_lt");
    let home_restored_eq = tmp.path().join("device_a_restored_eq");
    let home_b = tmp.path().join("device_b_verify");
    fs::create_dir_all(&remote_root)?;
    let cfg = make_fs_sync_cfg(&remote_root);

    // 1. Device A writes seg 1 (`mem_1`) and syncs cleanly to remote.
    let store_a = Arc::new(Store::open(&home_a)?);
    let orig_rep_id = store_a.replica().replica_id;
    upsert_memory(&store_a, "m_1", "fork.one", "One", "Original seq 1", None);
    let eng_a = SyncEngine::new(store_a.clone(), cfg.clone());
    assert_eq!(eng_a.sync_once(false)?.pushed_segments, 1);

    // Take an exact filesystem backup of Device A at seq 1 (simulating Time Machine / disk backup).
    drop(eng_a);
    drop(store_a);
    copy_dir_recursive(&home_a, &backup_dir)?;

    // 2. Device A continues writing seg 2 & seg 3, syncs, and compacts remote -> snapshot covers {R: 3}.
    let store_a = Arc::new(Store::open(&home_a)?);
    let eng_a = SyncEngine::new(store_a.clone(), cfg.clone());
    upsert_memory(&store_a, "m_2", "fork.two", "Two", "Live seq 2", None);
    eng_a.sync_once(false)?;
    upsert_memory(&store_a, "m_3", "fork.three", "Three", "Live seq 3", None);
    eng_a.sync_once(false)?;
    let comp = eng_a.compact_once(false, true)?;
    assert!(!comp.snapshot_id.is_empty());

    // 3. Case A (`my_local_seq < my_remote_cov`): restore seq-1 backup, write offline record X (`seq=2-hashX`), sync!
    copy_dir_recursive(&backup_dir, &home_restored_lt)?;
    let store_lt = Arc::new(Store::open(&home_restored_lt)?);
    assert_eq!(store_lt.replica().replica_id, orig_rep_id);
    upsert_memory(
        &store_lt,
        "m_x",
        "fork.offline_x",
        "Offline X",
        "Unpushed write X after restoring old backup",
        None,
    );
    let eng_lt = SyncEngine::new(store_lt.clone(), cfg.clone());
    let rep_lt = eng_lt.sync_once(false)?;
    assert!(rep_lt.snapshot_bootstrapped);
    assert!(rep_lt.replica_rotated);
    assert_ne!(store_lt.replica().replica_id, orig_rep_id);
    assert!(rep_lt.compacted && rep_lt.snapshot_id.is_some());

    // Record X AND all remote compacted records (1, 2, 3) MUST exist on restored device!
    assert_eq!(
        store_lt.get_memory("fork.offline_x")?.unwrap().body,
        "Unpushed write X after restoring old backup"
    );
    assert!(store_lt.get_memory("fork.one")?.is_some());
    assert!(store_lt.get_memory("fork.two")?.is_some());
    assert!(store_lt.get_memory("fork.three")?.is_some());
    assert!(store_lt.doctor_verify()?.ok);

    // 4. Case B (`my_local_seq == my_remote_cov`): restore seq-1 backup, write TWO offline sealed
    //    segments (`seq=2` and `seq=3`) so local frontier `{R: 3} == remote_snap {R: 3}`, then sync!
    copy_dir_recursive(&backup_dir, &home_restored_eq)?;
    let store_eq = Arc::new(Store::open(&home_restored_eq)?);
    assert_eq!(store_eq.replica().replica_id, orig_rep_id);
    upsert_memory(
        &store_eq,
        "m_y1",
        "fork.offline_y1",
        "Offline Y1",
        "Offline seg 2",
        None,
    );
    store_eq.seal_wal()?;
    upsert_memory(
        &store_eq,
        "m_y2",
        "fork.offline_y2",
        "Offline Y2",
        "Offline seg 3",
        None,
    );
    store_eq.seal_wal()?;
    let eng_eq = SyncEngine::new(store_eq.clone(), cfg.clone());
    let rep_eq = eng_eq.sync_once(false)?;
    assert!(rep_eq.snapshot_bootstrapped);
    assert!(rep_eq.replica_rotated);
    assert!(rep_eq.compacted && rep_eq.snapshot_id.is_some());
    assert!(store_eq.get_memory("fork.offline_y1")?.is_some());
    assert!(store_eq.get_memory("fork.offline_y2")?.is_some());
    assert!(store_eq.get_memory("fork.offline_x")?.is_some());
    assert!(store_eq.get_memory("fork.three")?.is_some());
    assert!(store_eq.doctor_verify()?.ok);

    // 5. Independent Device B syncs from remote and receives EVERY rescued write + remote history!
    let store_b = Arc::new(Store::open(&home_b)?);
    let eng_b = SyncEngine::new(store_b.clone(), cfg);
    eng_b.sync_once(false)?;
    assert!(store_b.get_memory("fork.one")?.is_some());
    assert!(store_b.get_memory("fork.two")?.is_some());
    assert!(store_b.get_memory("fork.three")?.is_some());
    assert!(store_b.get_memory("fork.offline_x")?.is_some());
    assert!(store_b.get_memory("fork.offline_y1")?.is_some());
    assert!(store_b.get_memory("fork.offline_y2")?.is_some());
    assert!(store_b.doctor_verify()?.ok);
    Ok(())
}

#[test]
fn p0_01_restored_old_backup_local_compact_survives_remote_snapshot_merge() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let remote_root = tmp.path().join("remote_bucket");
    let home_a = tmp.path().join("device_a");
    let backup_dir = tmp.path().join("device_a_backup_seq1");
    let home_lt_compact = tmp.path().join("device_a_lt_compact");
    let home_eq_compact = tmp.path().join("device_a_eq_compact");
    let home_b = tmp.path().join("device_b_verify");
    fs::create_dir_all(&remote_root)?;
    let cfg = make_fs_sync_cfg(&remote_root);

    // 1. Device A writes seg 1 (`lc.one`), syncs, and we capture a disk backup at seq 1.
    let store_a = Arc::new(Store::open(&home_a)?);
    let orig_rep_id = store_a.replica().replica_id;
    upsert_memory(&store_a, "lc_1", "lc.one", "One", "Original seq 1", None);
    SyncEngine::new(store_a.clone(), cfg.clone()).sync_once(false)?;
    drop(store_a);
    copy_dir_recursive(&home_a, &backup_dir)?;

    // 2. Live Device A writes seg 2 & seg 3, syncs, and compacts remote -> snapshot covers {R: 3}.
    let store_a = Arc::new(Store::open(&home_a)?);
    let eng_a = SyncEngine::new(store_a.clone(), cfg.clone());
    upsert_memory(&store_a, "lc_2", "lc.two", "Two", "Live seq 2", None);
    eng_a.sync_once(false)?;
    upsert_memory(&store_a, "lc_3", "lc.three", "Three", "Live seq 3", None);
    eng_a.sync_once(false)?;
    let comp = eng_a.compact_once(false, true)?;
    assert!(!comp.snapshot_id.is_empty());

    // 3. Case A (`my_local_seq < my_remote_cov` + local_only compact pruning raw segments):
    //    Restore seq-1 backup, write offline Z (`seq=2'`), run compact_local_only -> {R: 2'}, then sync!
    copy_dir_recursive(&backup_dir, &home_lt_compact)?;
    let store_lt = Arc::new(Store::open(&home_lt_compact)?);
    assert_eq!(store_lt.replica().replica_id, orig_rep_id);
    upsert_memory(
        &store_lt,
        "lc_z",
        "lc.offline_z",
        "Offline Z",
        "Compacted locally after restoring old backup",
        None,
    );
    let lc_lt = SyncEngine::compact_local_only(&store_lt, 90)?;
    assert!(lc_lt.local_only);
    let rep_lt = SyncEngine::new(store_lt.clone(), cfg.clone()).sync_once(false)?;
    assert!(rep_lt.snapshot_bootstrapped);
    assert!(rep_lt.replica_rotated);
    assert_ne!(store_lt.replica().replica_id, orig_rep_id);
    assert_eq!(
        store_lt.get_memory("lc.offline_z")?.unwrap().body,
        "Compacted locally after restoring old backup"
    );
    assert!(store_lt.get_memory("lc.one")?.is_some());
    assert!(store_lt.get_memory("lc.two")?.is_some());
    assert!(store_lt.get_memory("lc.three")?.is_some());
    assert!(store_lt.doctor_verify()?.ok);

    // 4. Case B (`my_local_seq == my_remote_cov` + local_only compact):
    //    Restore seq-1 backup, write TWO offline segments (`seq=2'`, `seq=3'`), compact_local_only -> {R: 3'}, then sync!
    copy_dir_recursive(&backup_dir, &home_eq_compact)?;
    let store_eq = Arc::new(Store::open(&home_eq_compact)?);
    assert_eq!(store_eq.replica().replica_id, orig_rep_id);
    upsert_memory(&store_eq, "lc_w1", "lc.offline_w1", "W1", "Offline W1", None);
    store_eq.seal_wal()?;
    upsert_memory(&store_eq, "lc_w2", "lc.offline_w2", "W2", "Offline W2", None);
    store_eq.seal_wal()?;
    let lc_eq = SyncEngine::compact_local_only(&store_eq, 90)?;
    assert!(lc_eq.local_only);
    let rep_eq = SyncEngine::new(store_eq.clone(), cfg.clone()).sync_once(false)?;
    assert!(rep_eq.snapshot_bootstrapped);
    assert!(rep_eq.replica_rotated);
    assert!(store_eq.get_memory("lc.offline_w1")?.is_some());
    assert!(store_eq.get_memory("lc.offline_w2")?.is_some());
    assert!(store_eq.get_memory("lc.offline_z")?.is_some());
    assert!(store_eq.get_memory("lc.two")?.is_some());
    assert!(store_eq.get_memory("lc.three")?.is_some());
    assert!(store_eq.doctor_verify()?.ok);

    // 5. Independent Device B syncs from remote and receives EVERY locally-compacted write + live history!
    let store_b = Arc::new(Store::open(&home_b)?);
    SyncEngine::new(store_b.clone(), cfg).sync_once(false)?;
    for key in ["lc.one", "lc.two", "lc.three", "lc.offline_z", "lc.offline_w1", "lc.offline_w2"] {
        assert!(store_b.get_memory(key)?.is_some(), "Device B missing {}", key);
    }
    assert!(store_b.doctor_verify()?.ok);
    Ok(())
}
