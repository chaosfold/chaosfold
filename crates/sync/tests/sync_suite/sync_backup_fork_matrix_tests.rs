//! Orthogonal sync state matrix & concurrency regression tests:
//! - P0-01: Backup-fork matrix across `{no remote snapshot | remote snapshot + tail}`
//!          x `{local-only compacted (seq==, seq>) | uncompacted | non-forked}`.
//! - P1-02: Concurrent segment sealed during manual `compact_with_remote` upload window.
//! - P1-08: OpenDAL concurrent first-init cipher/key validation race.

use crate::mock_s3_server::ConcurrentMockS3;
use crate::sync_harness::{
    copy_dir_recursive, ensure_test_sync_key, shared_test_key_path, test_sync_cipher, upsert_memory,
};
use anyhow::Result;
use kernel_core::config::{Config, CredentialsFile, MountCredentials, SyncConfig, SyncEncryptionMode};
use kernel_store::Store;
use kernel_sync::crypto::{generate_key_bytes, write_key_file};
use kernel_sync::opendal_remote::OpenDalControlPlaneRemote;
use kernel_sync::transport::{
    CompactionPushOutcome, ControlPlaneRemote, PendingUpload, PushOutcome, RemoteSegmentEntry,
    SnapshotUpload, SyncManifest,
};
use kernel_sync::SyncEngine;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

fn make_fs_sync_cfg(root: &Path) -> SyncConfig {
    let mut cfg = SyncConfig::default();
    cfg.enabled = true;
    cfg.backend = "opendal".into();
    cfg.encryption = SyncEncryptionMode::XChaCha20Poly1305;
    cfg.key_file = shared_test_key_path(root).into();
    cfg.compact_gc_grace_secs = 0;
    cfg.opendal.provider = "fs".into();
    cfg.opendal.root = root.to_string_lossy().to_string().into();
    cfg.opendal.single_writer = true;
    cfg
}

fn make_s3_sync_cfg(endpoint: &str, root: &str, enc: SyncEncryptionMode) -> SyncConfig {
    let mut cfg = SyncConfig::default();
    cfg.enabled = true;
    cfg.backend = "opendal".into();
    cfg.encryption = enc;
    cfg.key_file = "sync.key".into();
    cfg.compact_gc_grace_secs = 0;
    cfg.opendal.provider = "s3".into();
    cfg.opendal.bucket = "test-bkt".into();
    cfg.opendal.region = "us-east-1".into();
    cfg.opendal.endpoint = endpoint.into();
    cfg.opendal.root = root.into();
    cfg
}

fn write_s3_home_config(home: &Path, sync_cfg: &SyncConfig) -> Result<()> {
    fs::create_dir_all(home)?;
    if sync_cfg.key_file == "sync.key" {
        ensure_test_sync_key(home);
    }
    let mut full_cfg = Config::default();
    full_cfg.sync = sync_cfg.clone();
    fs::write(home.join("config.toml"), toml::to_string_pretty(&full_cfg)?)?;
    let mut creds = CredentialsFile::default();
    creds.mounts.insert(
        "s3".into(),
        MountCredentials {
            access_key_id: "test-ak".into(),
            secret_access_key: "test-sk".into(),
            region: "us-east-1".into(),
            endpoint: sync_cfg.opendal.endpoint.clone(),
        },
    );
    fs::write(home.join("credentials.toml"), toml::to_string_pretty(&creds)?)?;
    Ok(())
}

#[test]
fn p0_01_matrix_backup_fork_remote_segments_only_and_local_compact() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let s3 = ConcurrentMockS3::start()?;
    let endpoint = format!("http://{}", s3.addr);

    // Case 1 (seq == remote) & Case 2 (seq > remote) against a CAS S3 remote that has ONLY segments (no snapshot).
    for (case_name, extra_seg) in [("eq_seq", false), ("gt_seq", true)] {
        let root = format!("p0-01-{case_name}");
        let cfg = make_s3_sync_cfg(&endpoint, &root, SyncEncryptionMode::XChaCha20Poly1305);
        let home_a = tmp.path().join(format!("{case_name}_a"));
        let backup = tmp.path().join(format!("{case_name}_backup"));
        let home_restored = tmp.path().join(format!("{case_name}_restored"));
        let home_c = tmp.path().join(format!("{case_name}_cold_c"));
        write_s3_home_config(&home_a, &cfg)?;
        write_s3_home_config(&home_c, &cfg)?;

        // 1. Device A writes R:1, syncs, and captures backup at R:1.
        let store_a = Arc::new(Store::open(&home_a)?);
        let orig_rep = store_a.replica().replica_id;
        upsert_memory(&store_a, "m_r1", "p0.r1", "R1", "Original seq 1", None);
        SyncEngine::new(store_a.clone(), cfg.clone()).sync_once(false)?;
        drop(store_a);
        copy_dir_recursive(&home_a, &backup);

        // 2. Live Device A writes R:2 (X) and syncs WITHOUT creating any remote snapshot.
        let store_a = Arc::new(Store::open(&home_a)?);
        upsert_memory(&store_a, "m_x", "p0.x", "X", "Synced remote X", None);
        SyncEngine::new(store_a.clone(), cfg.clone()).sync_once(false)?;
        drop(store_a);

        // 3. Restored old backup writes R:2' (Y) [and R:3' (Z) for gt_seq], runs local-only compact, then syncs!
        copy_dir_recursive(&backup, &home_restored);
        let store_r = Arc::new(Store::open(&home_restored)?);
        assert_eq!(store_r.replica().replica_id, orig_rep);
        upsert_memory(&store_r, "m_y", "p0.y", "Y", "Offline Y", None);
        if extra_seg {
            store_r.seal_wal()?;
            upsert_memory(&store_r, "m_z", "p0.z", "Z", "Offline Z", None);
        }
        let lc = SyncEngine::compact_local_only(&store_r, 90)?;
        assert!(lc.local_only);

        let eng_r = SyncEngine::new(store_r.clone(), cfg.clone());
        let rep = eng_r.sync_once(false)?;
        assert!(rep.replica_rotated, "{case_name}: must rotate forked replica_id");
        assert!(rep.compacted, "{case_name}: must publish merged baseline snapshot");
        assert!(store_r.get_memory("p0.r1")?.is_some());
        assert!(store_r.get_memory("p0.x")?.is_some(), "{case_name}: remote X must survive!");
        assert!(store_r.get_memory("p0.y")?.is_some(), "{case_name}: local Y must survive!");
        if extra_seg {
            assert!(store_r.get_memory("p0.z")?.is_some(), "{case_name}: local Z must survive!");
        }
        assert!(store_r.doctor_verify()?.ok);

        // 4. Aggressive remote GC (`prune_now = true`), then brand-new Device C bootstraps from remote.
        eng_r.compact_once(false, true)?;
        let store_c = Arc::new(Store::open(&home_c)?);
        SyncEngine::new(store_c.clone(), cfg.clone()).sync_once(false)?;
        assert!(store_c.get_memory("p0.r1")?.is_some());
        assert_eq!(store_c.get_memory("p0.x")?.unwrap().body, "Synced remote X");
        assert_eq!(store_c.get_memory("p0.y")?.unwrap().body, "Offline Y");
        if extra_seg {
            assert_eq!(store_c.get_memory("p0.z")?.unwrap().body, "Offline Z");
        }
        assert!(store_c.doctor_verify()?.ok);
    }
    Ok(())
}

#[test]
fn p0_01_matrix_snapshot_plus_tail_uncompacted_fork_and_non_forked_local_compact() -> Result<()> {
    let tmp = tempfile::tempdir()?;

    // Cell 4: Remote has Snapshot covering R:1 + tail R:2 (X); restored backup writes R:2'(Y) & local-only compacts.
    let remote_c4 = tmp.path().join("remote_c4");
    fs::create_dir_all(&remote_c4)?;
    let cfg_c4 = make_fs_sync_cfg(&remote_c4);
    let home_a4 = tmp.path().join("c4_a");
    let backup_c4 = tmp.path().join("c4_backup");
    let home_r4 = tmp.path().join("c4_restored");
    let home_c4 = tmp.path().join("c4_cold_c");

    let store_a4 = Arc::new(Store::open(&home_a4)?);
    upsert_memory(&store_a4, "c4_1", "c4.r1", "R1", "Seq 1", None);
    let eng_a4 = SyncEngine::new(store_a4.clone(), cfg_c4.clone());
    eng_a4.sync_once(false)?;
    drop(eng_a4);
    drop(store_a4);
    copy_dir_recursive(&home_a4, &backup_c4);

    let store_a4 = Arc::new(Store::open(&home_a4)?);
    let eng_a4 = SyncEngine::new(store_a4.clone(), cfg_c4.clone());
    eng_a4.compact_once(false, true)?; // Remote snapshot covers {R: 1}
    upsert_memory(&store_a4, "c4_x", "c4.x", "X", "Remote tail X at seq 2", None);
    eng_a4.sync_once(false)?; // Remote now has Snapshot(R:1) + tail R:2(X)

    copy_dir_recursive(&backup_c4, &home_r4);
    let store_r4 = Arc::new(Store::open(&home_r4)?);
    upsert_memory(&store_r4, "c4_y", "c4.y", "Y", "Offline Y at seq 2'", None);
    SyncEngine::compact_local_only(&store_r4, 90)?;
    SyncEngine::new(store_r4.clone(), cfg_c4.clone()).sync_once(false)?;
    assert!(store_r4.get_memory("c4.x")?.is_some(), "Cell 4: remote tail X must survive merge");
    assert!(store_r4.get_memory("c4.y")?.is_some(), "Cell 4: local compacted Y must survive merge");
    assert!(store_r4.doctor_verify()?.ok);

    let store_c4 = Arc::new(Store::open(&home_c4)?);
    SyncEngine::new(store_c4.clone(), cfg_c4.clone()).sync_once(false)?;
    assert!(store_c4.get_memory("c4.x")?.is_some());
    assert!(store_c4.get_memory("c4.y")?.is_some());
    assert!(store_c4.doctor_verify()?.ok);

    // Cell 3: Uncompacted backup fork against segments-only remote must rescue without wedging compaction.
    let remote_c3 = tmp.path().join("remote_c3");
    fs::create_dir_all(&remote_c3)?;
    let cfg_c3 = make_fs_sync_cfg(&remote_c3);
    let home_a3 = tmp.path().join("c3_a");
    let backup_c3 = tmp.path().join("c3_backup");
    let home_r3 = tmp.path().join("c3_restored");

    let store_a3 = Arc::new(Store::open(&home_a3)?);
    upsert_memory(&store_a3, "c3_1", "c3.r1", "R1", "Seq 1", None);
    SyncEngine::new(store_a3.clone(), cfg_c3.clone()).sync_once(false)?;
    drop(store_a3);
    copy_dir_recursive(&home_a3, &backup_c3);

    let store_a3 = Arc::new(Store::open(&home_a3)?);
    upsert_memory(&store_a3, "c3_x", "c3.x", "X", "Remote X", None);
    SyncEngine::new(store_a3.clone(), cfg_c3.clone()).sync_once(false)?;

    copy_dir_recursive(&backup_c3, &home_r3);
    let store_r3 = Arc::new(Store::open(&home_r3)?);
    upsert_memory(&store_r3, "c3_y", "c3.y", "Y", "Uncompacted local Y", None);
    let eng_r3 = SyncEngine::new(store_r3.clone(), cfg_c3.clone());
    let rep_r3 = eng_r3.sync_once(false)?;
    assert!(rep_r3.replica_rotated);
    assert!(store_r3.get_memory("c3.x")?.is_some());
    assert!(store_r3.get_memory("c3.y")?.is_some());
    assert!(store_r3.frontier_state()?.forked_seqs.is_empty());
    eng_r3.compact_once(false, true)?;
    assert!(store_r3.doctor_verify()?.ok);

    // Cell 6: Non-forked device running local-only compact against segments-only remote keeps replica_id.
    let remote_c6 = tmp.path().join("remote_c6");
    fs::create_dir_all(&remote_c6)?;
    let cfg_c6 = make_fs_sync_cfg(&remote_c6);
    let home_a6 = tmp.path().join("c6_a");
    let store_a6 = Arc::new(Store::open(&home_a6)?);
    let orig_rep6 = store_a6.replica().replica_id;
    upsert_memory(&store_a6, "c6_1", "c6.r1", "R1", "Seq 1", None);
    let eng_a6 = SyncEngine::new(store_a6.clone(), cfg_c6);
    eng_a6.sync_once(false)?;
    SyncEngine::compact_local_only(&store_a6, 90)?;
    let rep_a6 = eng_a6.sync_once(false)?;
    assert!(!rep_a6.replica_rotated, "non-forked device must not spuriously rotate replica_id");
    assert_eq!(store_a6.replica().replica_id, orig_rep6);
    assert!(store_a6.doctor_verify()?.ok);
    Ok(())
}

struct CompactInjectRemote {
    inner: OpenDalControlPlaneRemote,
    on_push_compaction: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl ControlPlaneRemote for CompactInjectRemote {
    fn remote_url(&self) -> &str { self.inner.remote_url() }
    fn branch(&self) -> &str { self.inner.branch() }
    fn probe_remote_head(&self) -> Result<Option<String>> { self.inner.probe_remote_head() }
    fn fetch_and_reset(&self) -> Result<Option<String>> { self.inner.fetch_and_reset() }
    fn read_manifest(&self) -> Result<Option<SyncManifest>> { self.inner.read_manifest() }
    fn list_segments(&self) -> Result<Vec<RemoteSegmentEntry>> { self.inner.list_segments() }
    fn read_segment(&self, rel_path: &str) -> Result<Vec<u8>> { self.inner.read_segment(rel_path) }
    fn read_segments_batch(&self, rel_paths: &[String], c: usize) -> Result<Vec<Vec<u8>>> {
        self.inner.read_segments_batch(rel_paths, c)
    }
    fn read_snapshot_manifest(&self, filename: &str) -> Result<Vec<u8>> {
        self.inner.read_snapshot_manifest(filename)
    }
    fn read_snapshot_chunks_batch(&self, filenames: &[String], c: usize) -> Result<Vec<Vec<u8>>> {
        self.inner.read_snapshot_chunks_batch(filenames, c)
    }
    fn list_snapshot_chunks(&self) -> Result<Vec<String>> { self.inner.list_snapshot_chunks() }
    fn push_segments(
        &self,
        manifest: &SyncManifest,
        uploads: &[PendingUpload],
        msg: &str,
    ) -> Result<PushOutcome> {
        self.inner.push_segments(manifest, uploads, msg)
    }
    fn push_compaction(
        &self,
        expected_head: Option<&str>,
        next_manifest: &SyncManifest,
        snapshot: &SnapshotUpload,
        delete_segment_rels: &[String],
        commit_message: &str,
    ) -> Result<CompactionPushOutcome> {
        if let Some(hook) = self.on_push_compaction.lock().unwrap().take() {
            hook();
        }
        self.inner.push_compaction(
            expected_head,
            next_manifest,
            snapshot,
            delete_segment_rels,
            commit_message,
        )
    }
}

#[test]
fn p1_02_manual_compaction_does_not_stamp_concurrent_new_segment_as_synced() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let remote_root = tmp.path().join("p1_02_remote");
    fs::create_dir_all(&remote_root)?;
    let cfg = make_fs_sync_cfg(&remote_root);

    let store_a = Arc::new(Store::open(&tmp.path().join("dev_a"))?);
    upsert_memory(&store_a, "m_init", "p102.init", "Init", "Before compact", None);
    let eng_a = SyncEngine::new(store_a.clone(), cfg.clone());
    eng_a.sync_once(false)?;

    let store_for_hook = store_a.clone();
    let hook_remote = CompactInjectRemote {
        inner: OpenDalControlPlaneRemote::from_store(&store_a, &cfg)?,
        on_push_compaction: Mutex::new(Some(Box::new(move || {
            upsert_memory(
                &store_for_hook,
                "m_conc",
                "p102.concurrent",
                "Concurrent",
                "Sealed during upload window",
                None,
            );
            store_for_hook.seal_wal().unwrap();
        }))),
    };
    eng_a.compact_with_remote(&hook_remote, true)?;

    // Subsequent NON-FORCED sync MUST NOT short-circuit to noop and MUST upload the concurrent segment!
    let rep = eng_a.sync_once(false)?;
    assert!(!rep.noop, "concurrent segment sealed during compaction must bypass noop fast-path");
    assert_eq!(rep.pushed_segments, 1);

    let store_b = Arc::new(Store::open(&tmp.path().join("dev_b"))?);
    SyncEngine::new(store_b.clone(), cfg).sync_once(false)?;
    assert_eq!(
        store_b.get_memory("p102.concurrent")?.unwrap().body,
        "Sealed during upload window"
    );
    Ok(())
}

#[test]
fn p1_08_opendal_concurrent_first_init_rejects_mismatched_cipher() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let s3 = ConcurrentMockS3::start()?;
    let endpoint = format!("http://{}", s3.addr);
    let root = "p1-08-first-init";

    let cfg_enc = make_s3_sync_cfg(&endpoint, root, SyncEncryptionMode::XChaCha20Poly1305);
    let cfg_other = make_s3_sync_cfg(&endpoint, root, SyncEncryptionMode::XChaCha20Poly1305);

    let home_a = tmp.path().join("dev_a");
    let home_b = tmp.path().join("dev_b");
    write_s3_home_config(&home_a, &cfg_enc)?;
    write_s3_home_config(&home_b, &cfg_other)?;
    write_key_file(&home_a.join("sync.key"), &generate_key_bytes(), true)?;
    write_key_file(&home_b.join("sync.key"), &generate_key_bytes(), true)?;

    let store_a = Arc::new(Store::open(&home_a)?);
    let store_b = Arc::new(Store::open(&home_b)?);
    upsert_memory(&store_a, "m_a", "p108.a", "Encrypted A", "Secret payload", None);
    upsert_memory(&store_b, "m_b", "p108.b", "Plain B", "Must never land", None);
    store_b.seal_wal()?;

    // Device B fetches empty remote first (`cached_manifest == None`).
    let remote_b = OpenDalControlPlaneRemote::from_store(&store_b, &cfg_other)?;
    assert!(remote_b.fetch_and_reset()?.is_none());
    assert!(remote_b.read_manifest()?.is_none());

    // Device A wins first-init with encryption enabled.
    SyncEngine::new(store_a.clone(), cfg_enc.clone()).sync_once(false)?;

    // Transport rejects plaintext manifest / unencrypted upload outright, AND Device B's stale
    // encrypted push attempt MUST return NonFastForward without writing any segment!
    let plain_manifest = SyncManifest {
        protocol_v: kernel_sync::transport::SYNC_PROTOCOL_VERSION,
        min_cli_version: None,
        cipher: "none".into(),
        key_fingerprint: None,
        latest_snapshot: None,
        manifest_epoch: 1,
        created_at: "2026-02-10T00:00:00Z".into(),
    };
    let bogus_plain = PendingUpload {
        replica_id: store_b.replica().replica_id.clone(),
        remote_filename: "00000001-0123456789abcdef.seg.zst".into(),
        bytes: b"plaintext-bytes".to_vec(),
    };
    assert!(remote_b
        .push_segments(&plain_manifest, &[bogus_plain], "plain-race")
        .is_err());

    let other_manifest = SyncManifest {
        protocol_v: kernel_sync::transport::SYNC_PROTOCOL_VERSION,
        min_cli_version: None,
        cipher: "xchacha20poly1305".into(),
        key_fingerprint: Some("other-device-fp".into()),
        latest_snapshot: None,
        manifest_epoch: 1,
        created_at: "2026-02-10T00:00:00Z".into(),
    };
    let mut enc_bogus_bytes = kernel_core::protocol::ENC_MAGIC.to_vec();
    enc_bogus_bytes.extend_from_slice(b"ciphertext-bytes");
    let bogus_upload = PendingUpload {
        replica_id: store_b.replica().replica_id,
        remote_filename: "00000001-0123456789abcdef.seg.zst.enc".into(),
        bytes: enc_bogus_bytes,
    };
    let outcome = remote_b.push_segments(&other_manifest, &[bogus_upload], "race")?;
    assert!(matches!(outcome, PushOutcome::NonFastForward));

    // Verify zero plaintext `.seg.zst` objects landed on remote, and full sync fails closed on key mismatch
    // AND rejects plaintext encryption mode fail-closed.
    let err = SyncEngine::new(store_b.clone(), cfg_other)
        .sync_once(false)
        .unwrap_err();
    assert!(err.to_string().contains("key fingerprint mismatch"));
    let cfg_plain = make_s3_sync_cfg(&endpoint, root, SyncEncryptionMode::None);
    let plain_err = SyncEngine::new(store_b.clone(), cfg_plain)
        .sync_once(false)
        .unwrap_err();
    assert!(plain_err
        .to_string()
        .contains("plaintext Control Plane remote sync"));
    let remote_a = OpenDalControlPlaneRemote::from_store(&store_a, &cfg_enc)?;
    let segs = remote_a.list_segments()?;
    assert!(segs.iter().all(|s| s.filename.ends_with(".seg.zst.enc")));
    Ok(())
}

#[test]
fn p1_09_and_p2_09_colliding_same_seq_fork_pull_and_key_fingerprint_noop_invalidation() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let remote_root = tmp.path().join("remote_p109");
    fs::create_dir_all(&remote_root)?;
    let cfg_plain = make_fs_sync_cfg(&remote_root);

    // 1. P1-09: Peer A publishes snapshot covering (rep_a, seq=1) with H1, then a forked H2 at the
    // EXACT SAME (rep_a, seq=1) lands on remote. Peer C pulling while `remote_covered_frontier[rep_a] == 1`
    // MUST NOT skip H2 and MUST absorb both ops!
    let dev_a = tmp.path().join("dev_a");
    let dev_clone = tmp.path().join("dev_clone");
    let dev_c = tmp.path().join("dev_c");
    let store_a = Arc::new(Store::open(&dev_a)?);
    copy_dir_recursive(&dev_a, &dev_clone);

    upsert_memory(&store_a, "m_h1", "p109.h1", "H1", "From H1", None);
    let eng_a = SyncEngine::new(store_a.clone(), cfg_plain.clone());
    eng_a.sync_once(false)?;
    // Compact snapshot WITHOUT pruning H1 (simulating grace window before GC).
    let remote_a = OpenDalControlPlaneRemote::from_store(&store_a, &cfg_plain)?;
    eng_a.compact_with_remote(&remote_a, false)?;

    // Forked clone writes colliding (rep_a, seq=1) with hash H2 and injects it directly onto remote.
    let cipher = test_sync_cipher();
    let store_clone = Arc::new(Store::open(&dev_clone)?);
    upsert_memory(&store_clone, "m_h2", "p109.h2", "H2", "From late fork H2", None);
    let seg_h2 = store_clone.seal_wal()?.expect("sealed H2");
    let rep_a = store_a.replica().replica_id;
    let h2_fname = seg_h2.file_name().unwrap().to_str().unwrap();
    let h2_rname = cipher.remote_filename(h2_fname);
    let h2_enc = cipher.encode_segment(&format!("ops/{rep_a}/{h2_fname}"), &fs::read(&seg_h2)?)?;
    let remote_h2 = remote_root.join("ops").join(&rep_a).join(&h2_rname);
    fs::create_dir_all(remote_h2.parent().unwrap())?;
    fs::write(&remote_h2, h2_enc)?;

    // Peer C already synced the snapshot BEFORE H2 arrived, then syncs again after H2 lands:
    let store_c = Arc::new(Store::open(&dev_c)?);
    let eng_c = SyncEngine::new(store_c.clone(), cfg_plain.clone());
    eng_c.sync_once(false)?;
    assert_eq!(store_c.get_memory("p109.h1")?.unwrap().body, "From H1");
    assert_eq!(
        store_c.get_memory("p109.h2")?.expect("late colliding fork H2 must not be skipped").body,
        "From late fork H2"
    );

    // 2. P2-09: Encrypted sync no-op fast path MUST invalidate when local sync key changes!
    let s3 = ConcurrentMockS3::start()?;
    let endpoint = format!("http://{}", s3.addr);
    let cfg_enc = make_s3_sync_cfg(&endpoint, "p2-09-key-fp", SyncEncryptionMode::XChaCha20Poly1305);
    let dev_enc = tmp.path().join("dev_enc");
    write_s3_home_config(&dev_enc, &cfg_enc)?;
    let key1 = generate_key_bytes();
    let mut key2 = generate_key_bytes();
    if key2 == key1 {
        key2[0] ^= 0xff;
    }
    write_key_file(&dev_enc.join("sync.key"), &key1, true)?;
    let store_enc = Arc::new(Store::open(&dev_enc)?);
    upsert_memory(&store_enc, "m_enc", "p209.note", "Enc", "Protected", None);
    let eng_enc = SyncEngine::new(store_enc.clone(), cfg_enc.clone());
    assert!(!eng_enc.sync_once(false)?.noop);
    // Unchanged key -> fast-path noop=true.
    assert!(eng_enc.sync_once(false)?.noop);
    // Rotate local key to a mismatched key without touching remote head -> MUST NOT return noop=true!
    write_key_file(&dev_enc.join("sync.key"), &key2, true)?;
    let err = eng_enc.sync_once(false).unwrap_err();
    assert!(
        err.to_string().contains("fingerprint mismatch"),
        "changed sync key must bypass noop fast-path and fail closed, got: {err}"
    );
    Ok(())
}
