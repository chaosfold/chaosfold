use anyhow::Result;
use kernel_core::config::SyncConfig;
use kernel_store::Store;
use kernel_sync::transport::{
    CompactionPushOutcome, ControlPlaneRemote, PendingUpload, PushOutcome, RemoteSegmentEntry,
    SnapshotUpload, SyncManifest,
};
use kernel_sync::SyncEngine;
use std::fs;
use std::sync::Arc;

use crate::sync_harness::*;

#[test]
fn partial_segment_batch_failure_retry_and_corrupt_cached_chunk_recovery() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let bucket_dir = tmp.path().join("od_bucket");
    fs::create_dir_all(&bucket_dir)?;

    let mut cfg = SyncConfig::default();
    cfg.enabled = true;
    cfg.backend = "opendal".into();
    cfg.key_file = shared_test_key_path(&bucket_dir).into();
    cfg.opendal.provider = "fs".into();
    cfg.opendal.root = bucket_dir.to_string_lossy().to_string().into();
    cfg.opendal.single_writer = true;

    // 1. Peer A publishes two separate valid segments to real OpenDAL fs remote
    let home_a = tmp.path().join("peer_a");
    let store_a = Arc::new(Store::open(&home_a)?);
    let rep_a = store_a.replica().replica_id;
    let eng_a = SyncEngine::new(store_a.clone(), cfg.clone());

    upsert_memory(&store_a, "m_part_1", "sync.partial.1", "First Mem", "First body", None);
    eng_a.sync_once(false)?;
    upsert_memory(&store_a, "m_part_2", "sync.partial.2", "Second Mem", "Second body", None);
    eng_a.sync_once(false)?;

    let mut remote_segs: Vec<std::path::PathBuf> = fs::read_dir(bucket_dir.join("ops").join(&rep_a))?
        .filter_map(|e| e.ok().map(|x| x.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("enc"))
        .collect();
    remote_segs.sort();
    assert_eq!(remote_segs.len(), 2);

    // 2. Corrupt remote segment 2 temporarily -> Peer B's first sync fails and writes ZERO partial segments
    let seg2_backup = fs::read(&remote_segs[1])?;
    let mut corrupted = seg2_backup.clone();
    corrupted[0] ^= 0xff;
    fs::write(&remote_segs[1], &corrupted)?;

    let home_b = tmp.path().join("peer_b");
    let store_b = Arc::new(Store::open(&home_b)?);
    let eng_b = SyncEngine::new(store_b.clone(), cfg.clone());
    let first_err = eng_b.sync_once(false).unwrap_err();
    assert!(first_err.to_string().contains("invalid header magic"));
    assert!(kernel_store::OpLogManager::list_sealed_segments(store_b.store_dir())?.is_empty());

    // Repair remote segment 2 -> retry succeeds with BOTH memories and clean doctor
    fs::write(&remote_segs[1], &seg2_backup)?;
    let retry_report = eng_b.sync_once(false)?;
    assert_eq!(retry_report.pulled_segments, 2);
    assert!(store_b.get_memory("sync.partial.1")?.is_some());
    assert!(store_b.get_memory("sync.partial.2")?.is_some());
    assert!(store_b.doctor_verify()?.ok);

    // 3. Even if segment 1 was already left unapplied on disk (e.g. crash before ingest),
    //    Peer C recovers segment 1 on retry, compacts remotely, and fresh Peer D receives BOTH memories!
    let home_c = tmp.path().join("peer_c");
    let store_c = Arc::new(Store::open(&home_c)?);
    let c_rep_a_dir = store_c.store_dir().join("ops").join(&rep_a);
    fs::create_dir_all(&c_rep_a_dir)?;
    let local_a_segs = kernel_store::OpLogManager::list_sealed_segments(store_a.store_dir())?;
    fs::copy(&local_a_segs[0].path, c_rep_a_dir.join(&local_a_segs[0].filename))?;
    let eng_c = SyncEngine::new(store_c.clone(), cfg.clone());
    let c_sync = eng_c.sync_once(false)?;
    assert_eq!(c_sync.pulled_segments, 2);
    assert!(store_c.get_memory("sync.partial.1")?.is_some());
    assert!(store_c.get_memory("sync.partial.2")?.is_some());
    assert!(store_c.doctor_verify()?.ok);

    let comp = eng_c.compact_once(false, true)?;
    assert!(!comp.snapshot_id.is_empty());

    let home_d = tmp.path().join("peer_d_fresh");
    let store_d = Arc::new(Store::open(&home_d)?);
    let eng_d = SyncEngine::new(store_d.clone(), cfg.clone());
    let d_sync = eng_d.sync_once(false)?;
    assert!(d_sync.snapshot_bootstrapped);
    assert!(store_d.get_memory("sync.partial.1")?.is_some());
    assert!(store_d.get_memory("sync.partial.2")?.is_some());
    assert!(store_d.doctor_verify()?.ok);

    // 4. Peer E has a corrupt pre-existing cached chunk at the remote snapshot's chunk path ->
    //    bootstrap_from_remote_snapshot detects corrupt cache via BLAKE3, re-downloads healthy chunk, and succeeds!
    let home_e = tmp.path().join("peer_e_corrupt_cache");
    let store_e = Arc::new(Store::open(&home_e)?);
    let snap_manifest = store_d.latest_local_snapshot()?.unwrap();
    let target_chunk_hash = &snap_manifest.chunks[0].blake3_hash;
    let e_corrupt_chunk =
        kernel_store::SnapshotManager::chunk_path(store_e.store_dir(), target_chunk_hash);
    fs::create_dir_all(e_corrupt_chunk.parent().unwrap())?;
    fs::write(&e_corrupt_chunk, b"corrupt-stale-cache")?;

    let eng_e = SyncEngine::new(store_e.clone(), cfg);
    let e_sync = eng_e.sync_once(false)?;
    assert!(e_sync.snapshot_bootstrapped);
    assert!(store_e.get_memory("sync.partial.1")?.is_some());
    assert!(store_e.get_memory("sync.partial.2")?.is_some());
    assert!(store_e.doctor_verify()?.ok);
    Ok(())
}

#[test]
fn local_compacted_snapshot_reconciles_empty_and_divergent_remotes() -> Result<()> {
    let tmp = tempfile::tempdir()?;

    // Case 1: Local compaction prunes sealed segments BEFORE first sync against an EMPTY remote ->
    // sync_once must publish local snapshot so fresh Peer B receives the compacted memory!
    let empty_bucket = tmp.path().join("bucket_empty");
    fs::create_dir_all(&empty_bucket)?;
    let mut cfg_empty = SyncConfig::default();
    cfg_empty.enabled = true;
    cfg_empty.backend = "opendal".into();
    cfg_empty.key_file = shared_test_key_path(&empty_bucket).into();
    cfg_empty.opendal.provider = "fs".into();
    cfg_empty.opendal.root = empty_bucket.to_string_lossy().to_string().into();
    cfg_empty.opendal.single_writer = true;

    let home_a = tmp.path().join("peer_empty_a");
    let store_a = Arc::new(Store::open(&home_a)?);
    upsert_memory(
        &store_a,
        "m_empty_1",
        "local.compacted.empty_remote",
        "Local Compacted Empty",
        "Compacted before remote init",
        None,
    );
    let (_snap_a, rep_a) = store_a.compact_local(30, true)?;
    assert!(rep_a.covered_segments_pruned >= 1);

    let eng_a = SyncEngine::new(store_a.clone(), cfg_empty.clone());
    let sync_a = eng_a.sync_once(false)?;
    assert!(sync_a.compacted, "unpublished local snapshot must publish to empty remote");
    assert!(store_a.get_memory("local.compacted.empty_remote")?.is_some());
    assert!(store_a.doctor_verify()?.ok);

    let home_b = tmp.path().join("peer_empty_b");
    let store_b = Arc::new(Store::open(&home_b)?);
    let eng_b = SyncEngine::new(store_b.clone(), cfg_empty);
    let sync_b = eng_b.sync_once(false)?;
    assert!(sync_b.snapshot_bootstrapped);
    assert!(store_b.get_memory("local.compacted.empty_remote")?.is_some());
    assert!(store_b.doctor_verify()?.ok);

    // Case 2: Remote ALREADY has its own snapshot while Peer D has an unpublished local snapshot ->
    // sync_once MUST merge both snapshots (preserving both memories!) and publish the merged snapshot!
    let div_bucket = tmp.path().join("bucket_divergent");
    fs::create_dir_all(&div_bucket)?;
    let mut cfg_div = SyncConfig::default();
    cfg_div.enabled = true;
    cfg_div.backend = "opendal".into();
    cfg_div.key_file = shared_test_key_path(&div_bucket).into();
    cfg_div.opendal.provider = "fs".into();
    cfg_div.opendal.root = div_bucket.to_string_lossy().to_string().into();
    cfg_div.opendal.single_writer = true;

    let home_c = tmp.path().join("peer_div_c");
    let store_c = Arc::new(Store::open(&home_c)?);
    upsert_memory(
        &store_c,
        "m_div_remote",
        "divergent.remote.only",
        "Remote Divergent",
        "Lives in remote snapshot",
        None,
    );
    let eng_c = SyncEngine::new(store_c.clone(), cfg_div.clone());
    eng_c.sync_once(false)?;
    let comp_c = eng_c.compact_once(false, true)?;
    assert!(!comp_c.snapshot_id.is_empty());

    let home_d = tmp.path().join("peer_div_d");
    let store_d = Arc::new(Store::open(&home_d)?);
    upsert_memory(
        &store_d,
        "m_div_local",
        "divergent.local.only",
        "Local Divergent",
        "Compacted offline locally",
        None,
    );
    store_d.compact_local(30, true)?;

    let eng_d = SyncEngine::new(store_d.clone(), cfg_div.clone());
    let sync_d = eng_d.sync_once(false)?;
    assert!(sync_d.snapshot_bootstrapped);
    assert!(sync_d.compacted, "merged snapshot must publish back to remote");
    assert!(store_d.get_memory("divergent.local.only")?.is_some());
    assert!(store_d.get_memory("divergent.remote.only")?.is_some());
    assert!(store_d.doctor_verify()?.ok);

    // Fresh Peer E AND original Peer C both converge to BOTH memories!
    let home_e = tmp.path().join("peer_div_e");
    let store_e = Arc::new(Store::open(&home_e)?);
    let eng_e = SyncEngine::new(store_e.clone(), cfg_div);
    eng_e.sync_once(false)?;
    assert!(store_e.get_memory("divergent.local.only")?.is_some());
    assert!(store_e.get_memory("divergent.remote.only")?.is_some());
    assert!(store_e.doctor_verify()?.ok);

    eng_c.sync_once(false)?;
    assert!(store_c.get_memory("divergent.local.only")?.is_some());
    assert!(store_c.get_memory("divergent.remote.only")?.is_some());
    assert!(store_c.doctor_verify()?.ok);
    Ok(())
}

#[test]
fn sync_cursor_never_acknowledges_segment_sealed_mid_push() -> Result<()> {
    use kernel_sync::opendal_remote::OpenDalControlPlaneRemote;
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().join("peer_mid_push");
    let store = Arc::new(Store::open(&home)?);
    upsert_memory(
        &store,
        "m_before_push",
        "sync.mid_push.first",
        "Before Push",
        "Initial segment uploaded in first pass",
        None,
    );

    let bucket = tmp.path().join("bucket_mid_push");
    fs::create_dir_all(&bucket)?;
    let mut cfg = SyncConfig::default();
    cfg.enabled = true;
    cfg.backend = "opendal".into();
    cfg.key_file = shared_test_key_path(&bucket).into();
    cfg.opendal.provider = "fs".into();
    cfg.opendal.root = bucket.to_string_lossy().to_string().into();

    struct MidPushSealRemote {
        inner: OpenDalControlPlaneRemote,
        store: Arc<Store>,
        injected: std::cell::Cell<bool>,
    }

    impl ControlPlaneRemote for MidPushSealRemote {
        fn remote_url(&self) -> &str {
            self.inner.remote_url()
        }
        fn branch(&self) -> &str {
            self.inner.branch()
        }
        fn probe_remote_head(&self) -> Result<Option<String>> {
            self.inner.probe_remote_head()
        }
        fn fetch_and_reset(&self) -> Result<Option<String>> {
            self.inner.fetch_and_reset()
        }
        fn read_manifest(&self) -> Result<Option<SyncManifest>> {
            self.inner.read_manifest()
        }
        fn list_segments(&self) -> Result<Vec<RemoteSegmentEntry>> {
            self.inner.list_segments()
        }
        fn read_segment(&self, rel_path: &str) -> Result<Vec<u8>> {
            self.inner.read_segment(rel_path)
        }
        fn list_snapshot_chunks(&self) -> Result<Vec<String>> {
            self.inner.list_snapshot_chunks()
        }
        fn read_snapshot_manifest(&self, name: &str) -> Result<Vec<u8>> {
            self.inner.read_snapshot_manifest(name)
        }
        fn read_snapshot_chunks_batch(
            &self,
            names: &[String],
            concurrency: usize,
        ) -> Result<Vec<Vec<u8>>> {
            self.inner.read_snapshot_chunks_batch(names, concurrency)
        }
        fn push_segments(
            &self,
            manifest: &SyncManifest,
            uploads: &[PendingUpload],
            commit_message: &str,
        ) -> Result<PushOutcome> {
            // Simulate a concurrent local write + seal_wal occurring AFTER upload enumeration
            if !self.injected.replace(true) {
                upsert_memory(
                    &self.store,
                    "m_during_push",
                    "sync.mid_push.second",
                    "During Push",
                    "Sealed concurrently mid-upload and must NOT be skipped on next sync",
                    None,
                );
                let _ = self.store.seal_wal()?;
            }
            self.inner.push_segments(manifest, uploads, commit_message)
        }
        fn push_compaction(
            &self,
            expected_head: Option<&str>,
            manifest: &SyncManifest,
            snapshot: &SnapshotUpload,
            delete_segment_rel_paths: &[String],
            commit_message: &str,
        ) -> Result<CompactionPushOutcome> {
            self.inner.push_compaction(
                expected_head,
                manifest,
                snapshot,
                delete_segment_rel_paths,
                commit_message,
            )
        }
    }

    let inner = OpenDalControlPlaneRemote::from_store(&store, &cfg)?;
    let remote = MidPushSealRemote {
        inner,
        store: store.clone(),
        injected: std::cell::Cell::new(false),
    };
    let engine = SyncEngine::new(store.clone(), cfg.clone());

    // Pass 1: uploads only segment 1 while segment 2 is sealed concurrently mid-push
    let r1 = engine.sync_with_remote(&remote, false)?;
    assert!(!r1.noop);
    assert_eq!(r1.pushed_segments, 1);
    assert_eq!(remote.list_segments()?.len(), 1);

    // Pass 2 (non-forced scheduled sync): MUST detect segment 2 is unacked and upload it!
    let r2 = engine.sync_with_remote(&remote, false)?;
    assert!(
        !r2.noop,
        "scheduled sync must not noop-skip an unuploaded segment sealed during previous push"
    );
    assert_eq!(r2.pushed_segments, 1);
    assert_eq!(remote.list_segments()?.len(), 2);

    // Pass 3 (non-forced scheduled sync): now converged -> clean noop
    let r3 = engine.sync_with_remote(&remote, false)?;
    assert!(r3.noop);

    // Fresh peer bootstrapping from remote receives BOTH memories
    let home_b = tmp.path().join("peer_mid_push_b");
    let store_b = Arc::new(Store::open(&home_b)?);
    let eng_b = SyncEngine::new(store_b.clone(), cfg);
    eng_b.sync_once(false)?;
    assert!(store_b.get_memory("sync.mid_push.first")?.is_some());
    assert!(store_b.get_memory("sync.mid_push.second")?.is_some());
    Ok(())
}

#[test]
fn multi_machine_compaction_skips_zombie_reupload_local_only_publishes_and_opendal_never_acks_unpulled_peer() -> Result<()> {
    use kernel_sync::opendal_remote::OpenDalControlPlaneRemote;
    let tmp = tempfile::tempdir()?;
    let bucket = tmp.path().join("bucket_multi_sync");
    fs::create_dir_all(&bucket)?;

    let mut cfg = SyncConfig::default();
    cfg.enabled = true;
    cfg.backend = "opendal".into();
    cfg.key_file = shared_test_key_path(&bucket).into();
    cfg.opendal.provider = "fs".into();
    cfg.opendal.root = bucket.to_string_lossy().to_string().into();
    cfg.opendal.single_writer = true;
    cfg.compact_gc_grace_secs = 0;

    let store_a = Arc::new(Store::open(&tmp.path().join("mac_a"))?);
    let store_b = Arc::new(Store::open(&tmp.path().join("mac_b"))?);
    let eng_a = SyncEngine::new(store_a.clone(), cfg.clone());
    let eng_b = SyncEngine::new(store_b.clone(), cfg.clone());

    // 1. Peer A pushes seg1, Peer B syncs it and compacts+prunes remote seg1.
    //    Mac A (with NO local snapshot yet!) syncs again and MUST NOT zombie-reupload seg1!
    upsert_memory(&store_a, "m_z1", "sync.zombie.one", "One", "Body 1", None);
    let ra1 = eng_a.sync_once(false)?;
    assert_eq!(ra1.pushed_segments, 1);
    let rb1 = eng_b.sync_once(false)?;
    assert_eq!(rb1.pulled_segments, 1);

    let comp_b = eng_b.compact_once(false, true)?;
    // Non-CAS `fs` backend safely skips remote GC (P1-06); remove remote ops/ manually to simulate
    // a CAS backend having GC'd covered segments and verify Mac A does not zombie-reupload them.
    assert_eq!(comp_b.remote_segments_deleted, 0);
    let ops_remote_dir = bucket.join("ops");
    if ops_remote_dir.exists() {
        fs::remove_dir_all(&ops_remote_dir)?;
    }
    let check_remote = OpenDalControlPlaneRemote::from_store(&store_b, &cfg)?;
    assert!(check_remote.list_segments()?.is_empty());

    // Mac A still has its old local segment on disk and no local snapshot -> MUST skip re-uploading it!
    assert!(store_a.latest_local_snapshot()?.is_none());
    let ra2 = eng_a.sync_once(false)?;
    assert_eq!(
        ra2.pushed_segments, 0,
        "peer must not re-upload segments already covered by remote snapshot frontier"
    );
    assert!(
        check_remote.list_segments()?.is_empty(),
        "remote must remain free of zombie re-uploaded segments"
    );
    // Next scheduled sync on Mac A short-circuits cleanly to noop
    assert!(eng_a.sync_once(false)?.noop);

    // 2. Peer A writes new data, runs compact_once(local_only=true) which prunes local sealed segments,
    //    then runs scheduled sync_once(false) -> MUST NOT noop and MUST publish to remote so Peer B sees it!
    upsert_memory(&store_a, "m_loc_comp", "sync.local_only.pub", "LocalOnly", "Must publish", None);
    let comp_local = eng_a.compact_once(true, false)?;
    assert!(comp_local.local_only);
    let ra_pub = eng_a.sync_once(false)?;
    assert!(
        !ra_pub.noop,
        "scheduled sync must not noop after --local-only compaction"
    );
    assert!(ra_pub.compacted);
    let rb_after = eng_b.sync_once(false)?;
    assert!(!rb_after.noop);
    assert!(store_b.get_memory("sync.local_only.pub")?.is_some());

    // 3. OpenDAL concurrent peer write during Peer A's push_segments MUST NOT be acked into Peer A's remote_head!
    upsert_memory(&store_a, "m_race_a", "sync.race.a", "Race A", "From A", None);
    upsert_memory(&store_b, "m_race_b", "sync.race.b", "Race B", "From B concurrently", None);

    struct ConcurrentPeerWriteRemote {
        inner: OpenDalControlPlaneRemote,
        eng_b: SyncEngine,
        injected: std::cell::Cell<bool>,
    }
    impl ControlPlaneRemote for ConcurrentPeerWriteRemote {
        fn remote_url(&self) -> &str { self.inner.remote_url() }
        fn branch(&self) -> &str { self.inner.branch() }
        fn probe_remote_head(&self) -> Result<Option<String>> { self.inner.probe_remote_head() }
        fn fetch_and_reset(&self) -> Result<Option<String>> { self.inner.fetch_and_reset() }
        fn read_manifest(&self) -> Result<Option<SyncManifest>> { self.inner.read_manifest() }
        fn list_segments(&self) -> Result<Vec<RemoteSegmentEntry>> { self.inner.list_segments() }
        fn read_segment(&self, rel_path: &str) -> Result<Vec<u8>> { self.inner.read_segment(rel_path) }
        fn list_snapshot_chunks(&self) -> Result<Vec<String>> { self.inner.list_snapshot_chunks() }
        fn read_snapshot_manifest(&self, name: &str) -> Result<Vec<u8>> { self.inner.read_snapshot_manifest(name) }
        fn read_snapshot_chunks_batch(&self, names: &[String], c: usize) -> Result<Vec<Vec<u8>>> {
            self.inner.read_snapshot_chunks_batch(names, c)
        }
        fn push_segments(
            &self,
            manifest: &SyncManifest,
            uploads: &[PendingUpload],
            commit_message: &str,
        ) -> Result<PushOutcome> {
            // Peer B pushes its segment right before Mac A finishes pushing its own segment
            if !self.injected.replace(true) {
                let rb = self.eng_b.sync_once(false)?;
                assert_eq!(rb.pushed_segments, 1);
            }
            self.inner.push_segments(manifest, uploads, commit_message)
        }
        fn push_compaction(
            &self,
            expected_head: Option<&str>,
            manifest: &SyncManifest,
            snapshot: &SnapshotUpload,
            delete_segment_rel_paths: &[String],
            commit_message: &str,
        ) -> Result<CompactionPushOutcome> {
            self.inner.push_compaction(
                expected_head,
                manifest,
                snapshot,
                delete_segment_rel_paths,
                commit_message,
            )
        }
    }

    let race_remote = ConcurrentPeerWriteRemote {
        inner: OpenDalControlPlaneRemote::from_store(&store_a, &cfg)?,
        eng_b: SyncEngine::new(store_b.clone(), cfg.clone()),
        injected: std::cell::Cell::new(false),
    };
    let ra_race = eng_a.sync_with_remote(&race_remote, false)?;
    assert_eq!(ra_race.pushed_segments, 1);
    assert!(store_a.get_memory("sync.race.b")?.is_none());

    // Very next scheduled sync on Mac A MUST detect Peer B's unpulled segment (NOT noop!) and pull it immediately!
    let ra_catchup = eng_a.sync_once(false)?;
    assert!(
        !ra_catchup.noop,
        "OpenDAL push must not ack concurrent unseen peer segments into last_remote_head"
    );
    assert_eq!(ra_catchup.pulled_segments, 1);
    assert!(store_a.get_memory("sync.race.b")?.is_some());
    Ok(())
}
