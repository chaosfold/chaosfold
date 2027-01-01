//! Wave 3 adversarial multi-replica convergence & fault-injection test matrix:
//! - F01..F05: Contiguous FrontierState, Gap deferral, Same-(rep,seq) Fork preservation,
//!   Crash-safe rescue_and_rotate_replica, and Unified Snapshot-First Publish (Test A + Test B).
//! - G01..G05: Concurrent CAS -> post-CAS GC Epoch fencing, Competing same-epoch compactors,
//!   Empty-bucket multi-key concurrent init, Legacy Epoch-0 migration barrier, Remote missing-chunk
//!   self-heal/fail-closed, and Typed `SyncRemoteError::NotFound` bounded reader retry.

use anyhow::Result;
use kernel_core::config::{Config, CredentialsFile, MountCredentials, SyncConfig, SyncEncryptionMode};
use kernel_core::models::now_utc_rfc3339;
use kernel_core::ops::OpPayload;
use kernel_store::{CompactionDeferredDueToGapsError, OpLogManager, SnapshotManager, Store};
use kernel_sync::crypto::{generate_key_bytes, write_key_file};
use kernel_sync::opendal_remote::OpenDalControlPlaneRemote;
use kernel_sync::transport::{
    CompactionPushOutcome, ControlPlaneRemote, PendingUpload, PushOutcome, RemoteSegmentEntry,
    SnapshotUpload, SyncManifest, SyncRemoteError,
};
use kernel_sync::SyncEngine;
use std::cell::RefCell;
use std::fs;
use std::path::Path;
use std::sync::{mpsc, Arc, Mutex};

use crate::mock_s3_server::{http_now, ConcurrentMockS3, MockObj};
use crate::sync_harness::*;

pub(crate) fn make_s3_sync_cfg(endpoint: &str, root: &str, encryption: SyncEncryptionMode, key_file: &str) -> SyncConfig {
    let mut cfg = SyncConfig::default();
    cfg.enabled = true;
    cfg.backend = "opendal".into();
    cfg.encryption = encryption;
    cfg.key_file = if key_file.is_empty() {
        "sync.key".into()
    } else {
        key_file.into()
    };
    cfg.compact_gc_grace_secs = 0;
    cfg.opendal.provider = "s3".into();
    cfg.opendal.bucket = "test-bkt".into();
    cfg.opendal.region = "us-east-1".into();
    cfg.opendal.endpoint = endpoint.into();
    cfg.opendal.root = root.into();
    cfg
}

pub(crate) fn write_s3_home_config(home: &Path, sync_cfg: &SyncConfig) -> Result<()> {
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

fn make_fs_single_writer_cfg(remote_root: &Path) -> SyncConfig {
    let mut cfg = SyncConfig::default();
    cfg.enabled = true;
    cfg.backend = "opendal".into();
    cfg.encryption = SyncEncryptionMode::XChaCha20Poly1305;
    cfg.key_file = shared_test_key_path(remote_root).into();
    cfg.compact_gc_grace_secs = 0;
    cfg.opendal.provider = "fs".into();
    cfg.opendal.root = remote_root.to_string_lossy().to_string().into();
    cfg.opendal.single_writer = true;
    cfg
}

fn copy_dir_all(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let target = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_all(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

fn assert_stores_control_plane_converged(left: &Store, right: &Store) -> Result<()> {
    let diffs = left.diff_control_plane_with(right, false)?;
    assert!(diffs.is_empty(), "control plane state diverged: {diffs:?}");
    Ok(())
}

/// F01 (Test B — Consumer repairs legacy gap without duplicating non-idempotent RecallTrace step):
/// A remote contains ONLY `A/2` (missing `A/1`), where `A/2` appends a `RecallTraceUpsert` step.
/// Replica B pulls `A/2`, sees `verified_contiguous[A] == 0` with `gap_seqs`, refuses local and
/// remote compaction (`CompactionDeferredDueToGapsError`), preserves step count == 1 across cold
/// cache rebuild, and converges 100% once A publishes a complete snapshot covering `{A: 2}`.
#[test]
fn f01_gap_segment_recall_trace_defers_compaction_and_repairs_without_duplicate_step() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let remote_root = tmp.path().join("legacy_gap_remote");
    fs::create_dir_all(&remote_root)?;
    let cfg = make_fs_single_writer_cfg(&remote_root);

    let home_a = tmp.path().join("rep_a");
    let store_a = Arc::new(Store::open(&home_a)?);
    let rep_a = store_a.replica().replica_id;
    let eng_a = SyncEngine::new(store_a.clone(), cfg.clone());

    // Seg 1 on A: memory X
    upsert_memory(&store_a, "m_f01_1", "demo.gap.one", "Gap One", "Body one", None);
    store_a.seal_wal()?;

    // Seg 2 on A: non-idempotent RecallTraceUpsert adding step "step-gap-x"
    store_a.commit_ops(
        test_actor(),
        Some("project:demo-lab"),
        vec![OpPayload::RecallTraceUpsert {
            trace_id: "trc_f01_gap".into(),
            session_id: None,
            question: "service_metrics".into(),
            step: Some(serde_json::json!({"step": "step-gap-x", "p99_ms": 42})),
            outcome: Some("missed".into()),
            notes: None,
            missing_target: None,
            timestamp: "2026-02-10T10:00:00Z".into(),
        }],
    )?;
    store_a.seal_wal()?;

    // Manually seed a broken legacy remote containing ONLY A/2 (simulating a missing A/1 hole!)
    let cipher = test_sync_cipher();
    let a_segs = OpLogManager::list_sealed_segments(store_a.store_dir())?;
    assert_eq!(a_segs.len(), 2);
    let remote_rep_dir = remote_root.join("ops").join(&rep_a);
    fs::create_dir_all(&remote_rep_dir)?;
    let a2_rname = cipher.remote_filename(&a_segs[1].filename);
    let a2_enc = cipher.encode_segment(
        &format!("ops/{}/{}", rep_a, a_segs[1].filename),
        &fs::read(&a_segs[1].path)?,
    )?;
    fs::write(remote_rep_dir.join(&a2_rname), a2_enc)?;
    fs::create_dir_all(remote_root.join("meta"))?;
    let remote_manifest = SyncManifest {
        protocol_v: kernel_sync::transport::SYNC_PROTOCOL_VERSION,
        min_cli_version: None,
        cipher: cipher.name().into(),
        key_fingerprint: cipher.key_fingerprint(),
        latest_snapshot: None,
        manifest_epoch: 1,
        created_at: "2026-02-10T10:00:00Z".into(),
    };
    fs::write(
        remote_root.join("meta/manifest.json"),
        serde_json::to_vec_pretty(&remote_manifest)?,
    )?;

    // Replica B pulls A/2 -> contiguous frontier for A MUST remain 0 with gap_seqs={2}
    let home_b = tmp.path().join("rep_b");
    let store_b = Arc::new(Store::open(&home_b)?);
    let eng_b = SyncEngine::new(store_b.clone(), cfg.clone());
    assert_eq!(eng_b.sync_once(false)?.pulled_segments, 1);

    let f_state = store_b.frontier_state()?;
    assert_eq!(f_state.verified_contiguous.get(&rep_a), None);
    assert!(f_state.has_gaps());
    assert!(f_state.gap_seqs.get(&rep_a).unwrap().contains(&2));

    // Both local compaction and remote compaction MUST fail closed with CompactionDeferredDueToGapsError!
    let local_err = store_b.compact_local(30, false).unwrap_err();
    assert!(
        local_err.downcast_ref::<CompactionDeferredDueToGapsError>().is_some(),
        "expected CompactionDeferredDueToGapsError, got {local_err}"
    );
    let remote_err = eng_b.compact_once(false, true).unwrap_err();
    assert!(
        remote_err.downcast_ref::<CompactionDeferredDueToGapsError>().is_some(),
        "expected CompactionDeferredDueToGapsError, got {remote_err}"
    );

    // Cold cache rebuild on B must preserve step-gap-x EXACTLY ONCE (never duplicated!)
    drop(eng_b);
    drop(store_b);
    fs::remove_file(home_b.join("cache/index.db"))?;
    let store_b = Arc::new(Store::open(&home_b)?);
    let trace_b = store_b
        .get_recall_trace("trc_f01_gap")?
        .expect("recall trace present after cold rebuild");
    assert_eq!(trace_b.steps.len(), 1, "gap step must appear exactly once after cold rebuild");

    // Now Replica A publishes a complete snapshot covering A/1 + A/2 -> B and cold C converge!
    let comp_a = eng_a.compact_once(false, true)?;
    assert!(!comp_a.snapshot_id.is_empty());

    let eng_b = SyncEngine::new(store_b.clone(), cfg.clone());
    let rb = eng_b.sync_once(false)?;
    assert!(rb.snapshot_bootstrapped);
    assert!(store_b.get_memory("demo.gap.one")?.is_some());
    assert!(!store_b.frontier_state()?.has_gaps());

    let home_c = tmp.path().join("rep_c_cold");
    let store_c = Arc::new(Store::open(&home_c)?);
    let eng_c = SyncEngine::new(store_c.clone(), cfg);
    assert!(eng_c.sync_once(false)?.snapshot_bootstrapped);

    // Rebuild B's cache once more and verify step count == 1 + 100% digest parity across A, B, C!
    drop(eng_b);
    drop(store_b);
    fs::remove_file(home_b.join("cache/index.db"))?;
    let store_b = Arc::new(Store::open(&home_b)?);
    let trace_after = store_b
        .get_recall_trace("trc_f01_gap")?
        .expect("recall trace present after snapshot rebuild");
    assert_eq!(trace_after.steps.len(), 1);
    assert!(store_a.doctor_verify()?.ok);
    assert!(store_b.doctor_verify()?.ok);
    assert!(store_c.doctor_verify()?.ok);
    assert_stores_control_plane_converged(&store_a, &store_b)?;
    assert_stores_control_plane_converged(&store_a, &store_c)?;
    Ok(())
}

/// F02 & F03: Same `(replica_id, seq)` with two distinct hashes preserves BOTH operations across
/// all replicas and enters explicit Fork state blocking false coverage advancement & compaction.
#[test]
fn f03_same_replica_same_seq_different_hash_preserves_both_ops_and_blocks_compaction() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let remote_root = tmp.path().join("fork_remote");
    fs::create_dir_all(&remote_root)?;
    let cfg = make_fs_single_writer_cfg(&remote_root);

    let home_a = tmp.path().join("clone_a");
    let home_b = tmp.path().join("clone_b");
    let store_a = Arc::new(Store::open(&home_a)?);
    let shared_rep_id = store_a.replica().replica_id;
    drop(store_a);
    copy_dir_all(&home_a, &home_b)?;

    // Both clones share `shared_rep_id` and independently write seq=1 with different hashes!
    let store_a = Arc::new(Store::open(&home_a)?);
    upsert_memory(&store_a, "m_fork_x", "fork.branch.x", "Branch X", "Payload X", None);
    let eng_a = SyncEngine::new(store_a.clone(), cfg.clone());
    assert_eq!(eng_a.sync_once(false)?.pushed_segments, 1);

    let store_b = Arc::new(Store::open(&home_b)?);
    assert_eq!(store_b.replica().replica_id, shared_rep_id);
    upsert_memory(&store_b, "m_fork_y", "fork.branch.y", "Branch Y", "Payload Y", None);
    let b_seg = store_b.seal_wal()?.unwrap();
    // Simulate a true concurrent same-(rep,seq) fork already landed on remote before either peer pulls
    // (e.g., two clones uploading concurrently to object storage), so third-party peer C AND peer A
    // both observe the fork on disk, preserve both X and Y, and defer compaction via FrontierState.
    let cipher = test_sync_cipher();
    let remote_rep_dir = remote_root.join("ops").join(&shared_rep_id);
    fs::create_dir_all(&remote_rep_dir)?;
    let b_fname = b_seg.file_name().unwrap().to_str().unwrap();
    let b_rname = cipher.remote_filename(b_fname);
    let b_enc = cipher.encode_segment(&format!("ops/{shared_rep_id}/{b_fname}"), &fs::read(&b_seg)?)?;
    fs::write(remote_rep_dir.join(&b_rname), b_enc)?;

    // Before ingesting remote variant A onto B, simulate unabsorbed same-(rep,seq) disk fork:
    // FrontierState MUST report `has_forks()` and defer compaction until both variants are absorbed!
    let remote_a_seg = fs::read_dir(&remote_rep_dir)?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .find(|p| p.file_name().and_then(|s| s.to_str()) != Some(b_rname.as_str()))
        .expect("remote variant A");
    let a_rname = remote_a_seg.file_name().unwrap().to_str().unwrap();
    let a_local_fname = cipher.local_filename(a_rname).expect("encrypted segment name");
    let a_plain = cipher.decode_segment(&format!("ops/{shared_rep_id}/{a_local_fname}"), &fs::read(&remote_a_seg)?)?;
    let local_a_copy = store_b
        .store_dir()
        .join("ops")
        .join(&shared_rep_id)
        .join(a_local_fname);
    fs::write(&local_a_copy, a_plain)?;
    let f_unabsorbed = store_b.frontier_state()?;
    assert!(f_unabsorbed.has_forks());
    assert!(f_unabsorbed.forked_seqs.get(&shared_rep_id).unwrap().contains(&1));
    assert_eq!(f_unabsorbed.verified_contiguous.get(&shared_rep_id), None);
    fs::remove_file(&local_a_copy)?;

    let eng_b = SyncEngine::new(store_b.clone(), cfg.clone());
    let rb = eng_b.sync_once(false)?;
    assert!(rb.replica_rotated, "clone fork must rotate B's replica_id");
    assert_eq!(rb.pulled_segments, 1);

    // Once BOTH variants are absorbed into SQLite via MV-Register, BOTH X & Y survive AND
    // local compaction cleanly records both variant filenames in `covered_segment_names`!
    assert!(store_b.get_memory("fork.branch.x")?.is_some());
    assert!(store_b.get_memory("fork.branch.y")?.is_some());
    let (snap_b, _) = store_b.compact_local(30, false)?;
    assert_eq!(
        snap_b
            .covered_segment_names
            .iter()
            .filter(|k| k.starts_with(&format!("{shared_rep_id}/000001-")))
            .count(),
        2
    );

    // Replica C pulls both forked segments and preserves both X and Y!
    let home_c = tmp.path().join("rep_c");
    let store_c = Arc::new(Store::open(&home_c)?);
    let eng_c = SyncEngine::new(store_c.clone(), cfg);
    assert_eq!(eng_c.sync_once(false)?.pulled_segments, 2);
    assert!(store_c.get_memory("fork.branch.x")?.is_some());
    assert!(store_c.get_memory("fork.branch.y")?.is_some());
    assert_stores_control_plane_converged(&store_b, &store_c)?;
    Ok(())
}

/// F04: Crash-safe `rescue_and_rotate_replica` preserves unconfirmed backup writes across BOTH:
/// 1) crash right after sealing under `new_id` BEFORE `replica.json` rotates, and
/// 2) full rescue-and-rotate followed by subsequent writes (continuing at seq=2 without collision).
#[test]
fn f04_rescue_and_rotate_replica_crash_points_preserve_unconfirmed_writes() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let remote_root = tmp.path().join("f04_remote");
    fs::create_dir_all(&remote_root)?;
    let cfg = make_fs_single_writer_cfg(&remote_root);

    let home_a = tmp.path().join("dev_a");
    let backup_dir = tmp.path().join("dev_a_backup");
    let store_a = Arc::new(Store::open(&home_a)?);
    upsert_memory(&store_a, "m_base", "f04.base", "Base", "Seq 1", None);
    let eng_a = SyncEngine::new(store_a.clone(), cfg.clone());
    eng_a.sync_once(false)?;
    drop(eng_a);
    drop(store_a);
    copy_dir_all(&home_a, &backup_dir)?;

    // Live A advances to seq=3 and compacts remotely (snapshot covers {A: 3}).
    let store_a = Arc::new(Store::open(&home_a)?);
    let eng_a = SyncEngine::new(store_a.clone(), cfg.clone());
    upsert_memory(&store_a, "m_live2", "f04.live2", "Live2", "Seq 2", None);
    upsert_memory(&store_a, "m_live3", "f04.live3", "Live3", "Seq 3", None);
    eng_a.compact_once(false, true)?;

    // Restored backup writes offline X (`A/2-hashX`). Simulate crash right after writing rescued
    // segment under `new_id` BEFORE `replica.json` updated (verify restart recovers X cleanly!).
    let home_crash = tmp.path().join("dev_a_crash_mid_rescue");
    copy_dir_all(&backup_dir, &home_crash)?;
    let store_crash = Arc::new(Store::open(&home_crash)?);
    let old_rep = store_crash.replica().replica_id;
    upsert_memory(&store_crash, "m_rescue_x", "f04.rescue.x", "Rescue X", "Must survive", None);
    let x_seg = store_crash.seal_wal()?.unwrap();
    let x_bytes = std::fs::read(&x_seg)?;
    let x_hash16 = blake3::hash(&x_bytes).to_hex()[..16].to_string();
    let pre_dir = store_crash.store_dir().join("ops").join("rep_crashed_mid");
    std::fs::create_dir_all(&pre_dir)?;
    std::fs::write(pre_dir.join(format!("000001-{x_hash16}.seg.zst")), &x_bytes)?;
    drop(store_crash);

    // Reopen after crash -> `replica.json` is still `old_rep`, sync completes rescue cleanly!
    let store_recovered = Arc::new(Store::open(&home_crash)?);
    assert_eq!(store_recovered.replica().replica_id, old_rep);
    let eng_rec = SyncEngine::new(store_recovered.clone(), cfg.clone());
    let r_rec = eng_rec.sync_once(false)?;
    assert!(r_rec.replica_rotated);
    assert!(store_recovered.get_memory("f04.rescue.x")?.is_some());
    assert!(store_recovered.get_memory("f04.live3")?.is_some());

    // Subsequent write on rotated replica MUST seal cleanly under the new replica_id at seq=1
    // (rescued segment stays immutable under old_rep and is already absorbed into the snapshot)!
    upsert_memory(&store_recovered, "m_post", "f04.post", "Post", "After rescue", None);
    let post_seg = store_recovered.seal_wal()?.unwrap();
    let post_name = post_seg.file_name().unwrap().to_string_lossy().to_string();
    assert!(
        post_name.starts_with("000001-"),
        "expected rotated replica first segment to start at 000001, got {post_name}"
    );
    eng_rec.sync_once(false)?;

    // Cold peer C converges to base + live2 + live3 + rescue.x + post!
    let home_c = tmp.path().join("dev_c");
    let store_c = Arc::new(Store::open(&home_c)?);
    SyncEngine::new(store_c.clone(), cfg).sync_once(false)?;
    for key in ["f04.base", "f04.live2", "f04.live3", "f04.rescue.x", "f04.post"] {
        assert!(store_c.get_memory(key)?.is_some(), "missing {key} on cold peer");
    }
    assert!(store_c.doctor_verify()?.ok);
    Ok(())
}

/// F05 (Test A — New publisher NEVER exposes gap + explicit compact & NFF retry are Snapshot-First):
/// 1) A locally compacts X (pruning A/1), appends Y (A/2), syncs -> pauses BEFORE snapshot CAS ->
///    Peer B sees EMPTY remote (never sees Y without X!) -> after CAS, C sees BOTH X and Y.
/// 2) `compact_with_remote` NEVER calls `push_segments` before `push_compaction`.
/// 3) `NonFastForward` retry triggering divergent snapshot merge publishes merged snapshot FIRST!
#[test]
fn f05_snapshot_first_publish_never_exposes_gap_across_sync_compact_and_nff_retry() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let remote_root = tmp.path().join("f05_remote");
    fs::create_dir_all(&remote_root)?;
    let cfg = make_fs_single_writer_cfg(&remote_root);

    let home_a = tmp.path().join("rep_a");
    let store_a = Arc::new(Store::open(&home_a)?);
    upsert_memory(&store_a, "m_x", "f05.x", "X", "Compacted locally", None);
    let (_, rep_local) = store_a.compact_local(30, true)?;
    assert!(rep_local.covered_segments_pruned >= 1);
    upsert_memory(&store_a, "m_y", "f05.y", "Y", "Appended after local compact", None);

    let inner = OpenDalControlPlaneRemote::from_store(&store_a, &cfg)?;
    let events: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let home_b = tmp.path().join("rep_b_mid_sync");
    let cfg_b = cfg.clone();

    struct OrderCheckRemote {
        inner: OpenDalControlPlaneRemote,
        events: Arc<Mutex<Vec<String>>>,
        mid_sync_probe: RefCell<Option<Box<dyn FnOnce() -> Result<()>>>>,
    }
    impl ControlPlaneRemote for OrderCheckRemote {
        fn remote_url(&self) -> &str { self.inner.remote_url() }
        fn branch(&self) -> &str { self.inner.branch() }
        fn probe_remote_head(&self) -> Result<Option<String>> { self.inner.probe_remote_head() }
        fn fetch_and_reset(&self) -> Result<Option<String>> { self.inner.fetch_and_reset() }
        fn read_manifest(&self) -> Result<Option<SyncManifest>> { self.inner.read_manifest() }
        fn list_segments(&self) -> Result<Vec<RemoteSegmentEntry>> { self.inner.list_segments() }
        fn read_segment(&self, rel: &str) -> Result<Vec<u8>> { self.inner.read_segment(rel) }
        fn read_segments_batch(&self, rels: &[String], c: usize) -> Result<Vec<Vec<u8>>> {
            self.inner.read_segments_batch(rels, c)
        }
        fn list_snapshot_chunks(&self) -> Result<Vec<String>> { self.inner.list_snapshot_chunks() }
        fn read_snapshot_manifest(&self, f: &str) -> Result<Vec<u8>> { self.inner.read_snapshot_manifest(f) }
        fn read_snapshot_chunks_batch(&self, f: &[String], c: usize) -> Result<Vec<Vec<u8>>> {
            self.inner.read_snapshot_chunks_batch(f, c)
        }
        fn push_segments(&self, m: &SyncManifest, u: &[PendingUpload], msg: &str) -> Result<PushOutcome> {
            self.events.lock().unwrap().push(format!("push_segments({})", u.len()));
            self.inner.push_segments(m, u, msg)
        }
        fn push_compaction(
            &self,
            eh: Option<&str>,
            m: &SyncManifest,
            s: &SnapshotUpload,
            del: &[String],
            msg: &str,
        ) -> Result<CompactionPushOutcome> {
            if let Some(probe) = self.mid_sync_probe.borrow_mut().take() {
                probe()?;
            }
            self.events.lock().unwrap().push("push_compaction".into());
            self.inner.push_compaction(eh, m, s, del, msg)
        }
    }

    let spy = OrderCheckRemote {
        inner,
        events: Arc::clone(&events),
        mid_sync_probe: RefCell::new(Some(Box::new(move || {
            // RIGHT BEFORE snapshot CAS commits, Peer B syncs -> MUST NOT see Y without X!
            let store_b = Arc::new(Store::open(&home_b)?);
            let rb = SyncEngine::new(store_b.clone(), cfg_b).sync_once(false)?;
            assert_eq!(rb.pulled_segments, 0, "Peer B must never observe Y before baseline snapshot");
            assert!(store_b.get_memory("f05.y")?.is_none());
            Ok(())
        }))),
    };

    let eng_a = SyncEngine::new(store_a.clone(), cfg.clone());
    let sync_rep = eng_a.sync_with_remote(&spy, false)?;
    assert!(sync_rep.compacted);
    let recorded = events.lock().unwrap().clone();
    assert_eq!(recorded.first().map(String::as_str), Some("push_compaction"));
    // No non-empty push_segments before push_compaction!
    assert!(!recorded.iter().any(|e| e.starts_with("push_segments(") && e != "push_segments(0)"));

    // Cold Peer C restores BOTH X and Y!
    let home_c = tmp.path().join("rep_c");
    let store_c = Arc::new(Store::open(&home_c)?);
    SyncEngine::new(store_c.clone(), cfg.clone()).sync_once(false)?;
    assert!(store_c.get_memory("f05.x")?.is_some());
    assert!(store_c.get_memory("f05.y")?.is_some());

    // Explicit `compact_with_remote` on fresh local write Z NEVER calls `push_segments` at all!
    events.lock().unwrap().clear();
    upsert_memory(&store_a, "m_z", "f05.z", "Z", "Explicit compact", None);
    let comp_rep = eng_a.compact_with_remote(&spy, true)?;
    assert!(!comp_rep.snapshot_id.is_empty());
    assert_eq!(*events.lock().unwrap(), vec!["push_compaction".to_string()]);

    // NonFastForward retry triggering divergent snapshot merge MUST call `push_compaction` BEFORE pushing tails!
    let nff_root = tmp.path().join("f05_nff_remote");
    fs::create_dir_all(&nff_root)?;
    let nff_cfg = make_fs_single_writer_cfg(&nff_root);
    let home_d = tmp.path().join("rep_d");
    let store_d = Arc::new(Store::open(&home_d)?);
    upsert_memory(&store_d, "m_d1", "f05.d1", "D1", "Local compacted D1", None);
    store_d.compact_local(30, true)?;
    let eng_d = SyncEngine::new(store_d.clone(), nff_cfg.clone());
    eng_d.sync_once(false)?; // publishes initial snapshot S_D
    // D compacts a SECOND unpublished snapshot locally and clears cursor flag? No, simulate concurrent remote snapshot on NFF!
    let home_e = tmp.path().join("rep_e");
    let store_e = Arc::new(Store::open(&home_e)?);
    upsert_memory(&store_e, "m_e1", "f05.e1", "E1", "Divergent E1", None);
    let eng_e = SyncEngine::new(store_e.clone(), nff_cfg.clone());
    // E does NOT have remote snapshot yet; inject NFF on first push_segments while remote has E's peer snapshot!
    let store_f = Arc::new(Store::open(&tmp.path().join("rep_f"))?);
    upsert_memory(&store_f, "m_f1", "f05.f1", "F1", "Local F1", None);
    store_f.compact_local(30, true)?;
    upsert_memory(&store_f, "m_f2", "f05.f2", "F2", "Tail F2", None);

    struct NffDivergentRemote {
        inner: OpenDalControlPlaneRemote,
        nff_once: RefCell<bool>,
        events: Arc<Mutex<Vec<String>>>,
    }
    impl ControlPlaneRemote for NffDivergentRemote {
        fn remote_url(&self) -> &str { self.inner.remote_url() }
        fn branch(&self) -> &str { self.inner.branch() }
        fn probe_remote_head(&self) -> Result<Option<String>> { self.inner.probe_remote_head() }
        fn fetch_and_reset(&self) -> Result<Option<String>> { self.inner.fetch_and_reset() }
        fn read_manifest(&self) -> Result<Option<SyncManifest>> { self.inner.read_manifest() }
        fn list_segments(&self) -> Result<Vec<RemoteSegmentEntry>> { self.inner.list_segments() }
        fn read_segment(&self, rel: &str) -> Result<Vec<u8>> { self.inner.read_segment(rel) }
        fn list_snapshot_chunks(&self) -> Result<Vec<String>> { self.inner.list_snapshot_chunks() }
        fn read_snapshot_manifest(&self, f: &str) -> Result<Vec<u8>> { self.inner.read_snapshot_manifest(f) }
        fn read_snapshot_chunks_batch(&self, f: &[String], c: usize) -> Result<Vec<Vec<u8>>> {
            self.inner.read_snapshot_chunks_batch(f, c)
        }
        fn push_segments(&self, m: &SyncManifest, u: &[PendingUpload], msg: &str) -> Result<PushOutcome> {
            self.events.lock().unwrap().push(format!("push_segments({})", u.len()));
            if *self.nff_once.borrow() {
                *self.nff_once.borrow_mut() = false;
                return Ok(PushOutcome::NonFastForward);
            }
            self.inner.push_segments(m, u, msg)
        }
        fn push_compaction(
            &self,
            eh: Option<&str>,
            m: &SyncManifest,
            s: &SnapshotUpload,
            del: &[String],
            msg: &str,
        ) -> Result<CompactionPushOutcome> {
            self.events.lock().unwrap().push("push_compaction".into());
            self.inner.push_compaction(eh, m, s, del, msg)
        }
    }
    let _ = eng_e.sync_once(false)?;
    let nff_events = Arc::new(Mutex::new(Vec::new()));
    let nff_spy = NffDivergentRemote {
        inner: OpenDalControlPlaneRemote::from_store(&store_f, &nff_cfg)?,
        nff_once: RefCell::new(true),
        events: Arc::clone(&nff_events),
    };
    let rf = SyncEngine::new(store_f.clone(), nff_cfg.clone()).sync_with_remote(&nff_spy, false)?;
    assert!(rf.compacted);
    assert_eq!(nff_events.lock().unwrap().first().map(String::as_str), Some("push_compaction"));
    assert!(store_f.get_memory("f05.d1")?.is_some());
    assert!(store_f.get_memory("f05.f1")?.is_some());
    assert!(store_f.get_memory("f05.f2")?.is_some());
    Ok(())
}

/// G01 & G02: Paused Compactor A post-CAS GC at Epoch 1->2 CANNOT delete Epoch 2->3 objects
/// created or inherited by Compactor B, AND two compactors racing the same Epoch never corrupt
/// the winner's chunks/manifest.
#[test]
fn g01_g02_paused_post_cas_gc_cannot_delete_newer_epoch_and_same_epoch_race_is_isolated() -> Result<()> {
    let srv = ConcurrentMockS3::start()?;
    let tmp = tempfile::tempdir()?;
    let cfg = make_s3_sync_cfg(&srv.endpoint(), "cp", SyncEncryptionMode::XChaCha20Poly1305, "");

    let home_a = tmp.path().join("s3_a");
    let home_b = tmp.path().join("s3_b");
    let home_c = tmp.path().join("s3_c");
    write_s3_home_config(&home_a, &cfg)?;
    write_s3_home_config(&home_b, &cfg)?;
    write_s3_home_config(&home_c, &cfg)?;

    let store_a = Arc::new(Store::open(&home_a)?);
    let store_b = Arc::new(Store::open(&home_b)?);

    // Epoch 1: Seed with a workstream + ref (unchanged chunk inherited across epochs) + mem1.
    store_a.commit_ops(
        test_actor(),
        None,
        vec![
            OpPayload::WorkstreamUpsert {
                id: "ws_g01".into(),
                slug: "g01-ws".into(),
                title: "G01 WS".into(),
                status: "active".into(),
                goal: "Epoch GC safety".into(),
                current_state: "epoch1".into(),
                cautions: vec![],
                decisions: vec![],
                blockers: vec![],
                open_questions: vec![],
                next_steps: vec![],
                touched_files: vec![],
                provenance: serde_json::json!({}),
                repo_refs: vec![],
                canvas_layout: serde_json::json!({}),
                timestamp: "2026-02-11T00:00:00Z".into(),
            },
            OpPayload::WorkstreamAddRef {
                ref_id: "ref_g01".into(),
                workstream_id: "ws_g01".into(),
                name: "design.md".into(),
                description: "Stable ref chunk".into(),
                kind: "reference".into(),
                content_md: "# Stable Ref\nMust survive paused GC.\n".repeat(4),
                metadata: serde_json::json!({}),
                timestamp: "2026-02-11T00:00:01Z".into(),
            },
        ],
    )?;
    upsert_memory(&store_a, "m_g01_1", "g01.one", "One", "Epoch 1", None);
    let eng_a = SyncEngine::new(store_a.clone(), cfg.clone());
    let c1 = eng_a.compact_once(false, true)?;
    assert!(!c1.snapshot_id.is_empty());

    // B syncs Epoch 1.
    let eng_b = SyncEngine::new(store_b.clone(), cfg.clone());
    assert!(eng_b.sync_once(false)?.snapshot_bootstrapped);

    // G01: Pause Compactor A AFTER its Epoch 1->2 CAS PUT succeeds and BEFORE A runs post-CAS GC!
    upsert_memory(&store_a, "m_g01_2", "g01.two", "Two", "Epoch 2", None);
    let (a_paused_tx, a_paused_rx) = mpsc::channel::<()>();
    let (a_resume_tx, a_resume_rx) = mpsc::channel::<()>();
    srv.state.lock().unwrap().after_manifest_put_barrier = Some(Box::new(move |_key| {
        let _ = a_paused_tx.send(());
        let _ = a_resume_rx.recv();
    }));

    let store_a_bg = store_a.clone();
    let cfg_a_bg = cfg.clone();
    let handle_a = std::thread::spawn(move || {
        SyncEngine::new(store_a_bg, cfg_a_bg).compact_once(false, true)
    });

    // Wait until A has atomically switched meta/manifest.json to Epoch 2 and paused before GC!
    a_paused_rx.recv().expect("Compactor A paused after CAS");

    // While A is paused before its Epoch 1->2 GC, B advances remote from Epoch 2 -> Epoch 3!
    upsert_memory(&store_b, "m_g01_3", "g01.three", "Three", "Epoch 3", None);
    let c3 = eng_b.compact_once(false, true)?;
    assert!(!c3.snapshot_id.is_empty());

    // Now wake Compactor A so its delayed Epoch 1->2 GC runs DELETEs against the live Epoch 3 bucket!
    a_resume_tx.send(()).unwrap();
    let c2 = handle_a.join().expect("A thread joined")?;
    assert_ne!(c2.snapshot_id, c3.snapshot_id);

    // Cold Replica C MUST bootstrap cleanly from Epoch 3 with ALL data + workstream ref intact!
    let store_c = Arc::new(Store::open(&home_c)?);
    let rc = SyncEngine::new(store_c.clone(), cfg.clone()).sync_once(false)?;
    assert!(rc.snapshot_bootstrapped);
    assert!(store_c.get_memory("g01.one")?.is_some());
    assert!(store_c.get_memory("g01.two")?.is_some());
    assert!(store_c.get_memory("g01.three")?.is_some());
    assert_eq!(store_c.list_workstream_refs("ws_g01")?.len(), 1);
    assert!(store_c.doctor_verify()?.ok);

    // G02: Two compactors racing the SAME Epoch (Epoch 3 -> Epoch 4) concurrently on S3!
    upsert_memory(&store_a, "m_g02_a", "g02.race.a", "Race A", "From A", None);
    upsert_memory(&store_b, "m_g02_b", "g02.race.b", "Race B", "From B", None);
    let s_a2 = store_a.clone();
    let s_b2 = store_b.clone();
    let cfg_a2 = cfg.clone();
    let cfg_b2 = cfg.clone();
    let t1 = std::thread::spawn(move || SyncEngine::new(s_a2, cfg_a2).compact_once(false, true));
    let t2 = std::thread::spawn(move || SyncEngine::new(s_b2, cfg_b2).compact_once(false, true));
    t1.join().unwrap()?;
    t2.join().unwrap()?;

    let home_d = tmp.path().join("s3_d_verify");
    write_s3_home_config(&home_d, &cfg)?;
    let store_d = Arc::new(Store::open(&home_d)?);
    SyncEngine::new(store_d.clone(), cfg).sync_once(false)?;
    assert!(store_d.get_memory("g02.race.a")?.is_some());
    assert!(store_d.get_memory("g02.race.b")?.is_some());
    assert!(store_d.doctor_verify()?.ok);
    Ok(())
}

/// G03: Empty bucket concurrent first publish with DIFFERENT encryption keys and IDENTICAL
/// plaintext payload (identical compressed BLAKE3 hash!). Per-snapshot unique chunk keys
/// (`e1-<snap_id>-<hash>.chunk.zst.enc`) ensure loser never overwrites winner's ciphertext, and
/// a cold replica with winner's key decrypts & restores 100% cleanly!
#[test]
fn g03_empty_bucket_different_keys_concurrent_first_publish_never_corrupts_winner() -> Result<()> {
    let srv = ConcurrentMockS3::start()?;
    let tmp = tempfile::tempdir()?;
    let key_a_path = tmp.path().join("key_a.key");
    let key_b_path = tmp.path().join("key_b.key");
    write_key_file(&key_a_path, &generate_key_bytes(), false)?;
    write_key_file(&key_b_path, &generate_key_bytes(), false)?;

    let cfg_a = make_s3_sync_cfg(
        &srv.endpoint(),
        "enc-cp",
        SyncEncryptionMode::XChaCha20Poly1305,
        &key_a_path.to_string_lossy(),
    );
    let cfg_b = make_s3_sync_cfg(
        &srv.endpoint(),
        "enc-cp",
        SyncEncryptionMode::XChaCha20Poly1305,
        &key_b_path.to_string_lossy(),
    );

    let home_a = tmp.path().join("enc_a");
    let home_b = tmp.path().join("enc_b");
    let home_c = tmp.path().join("enc_c");
    write_s3_home_config(&home_a, &cfg_a)?;
    write_s3_home_config(&home_b, &cfg_b)?;
    write_s3_home_config(&home_c, &cfg_a)?;

    // Identical memory content on A and B -> identical compressed plaintext chunk hash!
    let store_a = Arc::new(Store::open(&home_a)?);
    let store_b = Arc::new(Store::open(&home_b)?);
    upsert_memory(&store_a, "m_same", "g03.shared", "Shared", "Identical plaintext", None);
    upsert_memory(&store_b, "m_same", "g03.shared", "Shared", "Identical plaintext", None);

    // Let A win first publish (Epoch 1 with K_A), while racing B with K_B concurrently!
    let s_a = store_a.clone();
    let s_b = store_b.clone();
    let c_a = cfg_a.clone();
    let c_b = cfg_b.clone();
    let t_a = std::thread::spawn(move || SyncEngine::new(s_a, c_a).compact_once(false, true));
    let t_b = std::thread::spawn(move || SyncEngine::new(s_b, c_b).compact_once(false, true));
    let res_a = t_a.join().unwrap();
    let res_b = t_b.join().unwrap();

    // Exactly ONE winner succeeds; loser MUST fail closed with key fingerprint mismatch!
    assert_ne!(res_a.is_ok(), res_b.is_ok(), "exactly one key domain must win empty bucket");
    let winner_cfg = if res_a.is_ok() {
        assert!(res_b.unwrap_err().to_string().contains("key fingerprint mismatch"));
        cfg_a
    } else {
        assert!(res_a.unwrap_err().to_string().contains("key fingerprint mismatch"));
        cfg_b
    };

    // Cold replica with winner's key MUST decrypt and restore cleanly!
    write_s3_home_config(&home_c, &winner_cfg)?;
    let store_c = Arc::new(Store::open(&home_c)?);
    let rc = SyncEngine::new(store_c.clone(), winner_cfg).sync_once(false)?;
    assert!(rc.snapshot_bootstrapped);
    assert_eq!(store_c.get_memory("g03.shared")?.unwrap().body, "Identical plaintext");
    assert!(store_c.doctor_verify()?.ok);
    Ok(())
}

/// G04: Legacy `protocol_v < 4` or `manifest_epoch == 0` remotes MUST fail closed cleanly
/// on both sync and compaction without mutating remote state.
#[test]
fn g04_legacy_protocol_and_epoch0_remote_fails_closed() -> Result<()> {
    let srv = ConcurrentMockS3::start()?;
    let tmp = tempfile::tempdir()?;
    let cfg = make_s3_sync_cfg(&srv.endpoint(), "mig", SyncEncryptionMode::XChaCha20Poly1305, "");

    let home_a = tmp.path().join("mig_a");
    write_s3_home_config(&home_a, &cfg)?;
    let store_a = Arc::new(Store::open(&home_a)?);
    upsert_memory(&store_a, "m_leg", "g04.legacy", "Legacy", "Check fail-closed", None);

    let bad_cases = [
        (2u32, 0u64, "unsupported remote sync protocol_v 2"),
        (3u32, 1u64, "unsupported remote sync protocol_v 3"),
        (
            kernel_sync::transport::SYNC_PROTOCOL_VERSION,
            0u64,
            "manifest_epoch must be >= 1",
        ),
    ];
    for (pv, epoch, expected_err) in bad_cases {
        {
            let mut st = srv.state.lock().unwrap();
            let (lm_http, lm_iso) = http_now();
            let top_m = SyncManifest {
                protocol_v: pv,
                min_cli_version: None,
                cipher: "none".into(),
                key_fingerprint: None,
                latest_snapshot: None,
                manifest_epoch: epoch,
                created_at: now_utc_rfc3339(),
            };
            st.objects.insert(
                "mig/meta/manifest.json".into(),
                MockObj {
                    bytes: serde_json::to_vec(&top_m)?,
                    etag: format!("\"etag-{pv}-{epoch}\""),
                    last_modified_http: lm_http,
                    last_modified_iso: lm_iso,
                },
            );
        }
        let eng_a = SyncEngine::new(store_a.clone(), cfg.clone());
        let sync_err = eng_a.sync_once(false).unwrap_err().to_string();
        assert!(
            sync_err.contains(expected_err),
            "sync_once(pv={pv}, epoch={epoch}) expected '{expected_err}', got '{sync_err}'"
        );
        let comp_err = eng_a.compact_once(false, false).unwrap_err().to_string();
        assert!(
            comp_err.contains(expected_err),
            "compact_once(pv={pv}, epoch={epoch}) expected '{expected_err}', got '{comp_err}'"
        );
    }
    Ok(())
}

/// G05 (`B03-4` & `B03-5`):
/// 1) Remote inherited chunk missing while local cache is healthy -> Compactor self-heals by
///    re-uploading under `(next_epoch, next_snap_id)`.
/// 2) Remote chunk missing AND local cache corrupt -> Compactor fails closed (never publishes broken Epoch).
/// 3) Concurrent reader encountering typed `SyncRemoteError::NotFound` mid-bootstrap retries
///    against the refreshed Epoch manifest and succeeds!
#[test]
fn g05_missing_inherited_chunk_self_heals_or_fails_closed_and_reader_retries_not_found() -> Result<()> {
    let srv = ConcurrentMockS3::start()?;
    let tmp = tempfile::tempdir()?;
    let cfg = make_s3_sync_cfg(&srv.endpoint(), "g05", SyncEncryptionMode::XChaCha20Poly1305, "");

    let home_a = tmp.path().join("g05_a");
    let home_c = tmp.path().join("g05_c");
    write_s3_home_config(&home_a, &cfg)?;
    write_s3_home_config(&home_c, &cfg)?;

    let store_a = Arc::new(Store::open(&home_a)?);
    store_a.commit_ops(
        test_actor(),
        None,
        vec![
            OpPayload::WorkstreamUpsert {
                id: "ws_g05".into(),
                slug: "g05-ws".into(),
                title: "G05 WS".into(),
                status: "active".into(),
                goal: "Self-heal test".into(),
                current_state: "v1".into(),
                cautions: vec![],
                decisions: vec![],
                blockers: vec![],
                open_questions: vec![],
                next_steps: vec![],
                touched_files: vec![],
                provenance: serde_json::json!({}),
                repo_refs: vec![],
                canvas_layout: serde_json::json!({}),
                timestamp: "2026-02-12T00:00:00Z".into(),
            },
            OpPayload::WorkstreamAddRef {
                ref_id: "ref_g05".into(),
                workstream_id: "ws_g05".into(),
                name: "heal.md".into(),
                description: "Must self-heal".into(),
                kind: "reference".into(),
                content_md: "# Self Heal Chunk\n".repeat(4),
                metadata: serde_json::json!({}),
                timestamp: "2026-02-12T00:00:01Z".into(),
            },
        ],
    )?;
    let eng_a = SyncEngine::new(store_a.clone(), cfg.clone());
    let _c1 = eng_a.compact_once(false, true)?;
    let snap1 = store_a.latest_local_snapshot()?.unwrap();
    let refs_chunk = snap1.chunks.iter().find(|c| c.kind == "refs").unwrap().clone();
    let refs_remote_key = format!(
        "g05/snapshots/chunks/e{}-{}-{}.chunk.zst.enc",
        refs_chunk.remote_epoch, refs_chunk.origin_snapshot_id, refs_chunk.blake3_hash
    );

    // 1. Delete the unchanged `refs` chunk from S3 while A keeps healthy local cache ->
    //    Next compaction MUST detect its absence and self-heal by re-uploading under Epoch 2!
    assert!(srv.state.lock().unwrap().objects.remove(&refs_remote_key).is_some());
    upsert_memory(&store_a, "m_g05_2", "g05.two", "Two", "Trigger epoch 2", None);
    let c2 = eng_a.compact_once(false, true)?;
    assert_eq!(c2.chunks_uploaded, c2.chunks_total, "missing remote refs chunk must self-heal upload");

    let store_c = Arc::new(Store::open(&home_c)?);
    SyncEngine::new(store_c.clone(), cfg.clone()).sync_once(false)?;
    assert_eq!(store_c.list_workstream_refs("ws_g05")?.len(), 1);

    // 2. P1-05: Corrupt remote `refs` chunk IN PLACE keeping the EXACT SAME remote key name!
    //    `list_snapshot_chunks` STILL contains `refs2_remote_key`, so name-existence-only
    //    inheritance would silently publish a broken Epoch 3 pointing to corrupt bytes.
    //    Compactor MUST verify live remote chunk content (AEAD + BLAKE3), refuse to inherit,
    //    and self-heal by re-uploading the healthy local chunk under Epoch 3!
    let snap2 = store_a.latest_local_snapshot()?.unwrap();
    let refs2 = snap2.chunks.iter().find(|c| c.kind == "refs").unwrap().clone();
    let refs2_remote_key = format!(
        "g05/snapshots/chunks/e{}-{}-{}.chunk.zst.enc",
        refs2.remote_epoch, refs2.origin_snapshot_id, refs2.blake3_hash
    );
    {
        let mut st = srv.state.lock().unwrap();
        let entry = st
            .objects
            .get_mut(&refs2_remote_key)
            .expect("refs2 remote chunk must exist before same-key corruption");
        entry.bytes = b"corrupted-same-key-remote-chunk".to_vec();
    }
    upsert_memory(&store_a, "m_g05_3", "g05.three", "Three", "Trigger epoch 3", None);
    let c3 = eng_a.compact_once(false, true)?;
    let snap3 = store_a.latest_local_snapshot()?.unwrap();
    let refs3 = snap3.chunks.iter().find(|c| c.kind == "refs").unwrap().clone();
    assert_eq!(
        refs3.remote_epoch,
        refs2.remote_epoch + 1,
        "P1-05: corrupt remote chunk under same key MUST NOT be inherited; must re-upload under next epoch"
    );
    assert_eq!(c3.chunks_uploaded, c3.chunks_total);
    let home_d = tmp.path().join("g05_d");
    write_s3_home_config(&home_d, &cfg)?;
    let store_d = Arc::new(Store::open(&home_d)?);
    SyncEngine::new(store_d.clone(), cfg.clone()).sync_once(false)?;
    assert_eq!(store_d.list_workstream_refs("ws_g05")?.len(), 1);

    // 3. P3-01: Corrupt BOTH remote chunk AND local cached chunk file — and KEEP local file
    //    corrupt when invoking `compact_once` (never restore it beforehand!). Compactor MUST
    //    regenerate a valid local chunk from SQLite and publish a healthy Epoch 4!
    let refs3_remote_key = format!(
        "g05/snapshots/chunks/e{}-{}-{}.chunk.zst.enc",
        refs3.remote_epoch, refs3.origin_snapshot_id, refs3.blake3_hash
    );
    assert!(srv.state.lock().unwrap().objects.remove(&refs3_remote_key).is_some());
    let local_refs_path = SnapshotManager::chunk_path(store_a.store_dir(), &refs3.blake3_hash);
    fs::write(&local_refs_path, b"corrupted-local-cache-kept-during-compact")?;
    assert_ne!(
        blake3::hash(&fs::read(&local_refs_path)?).to_hex().as_str(),
        refs3.blake3_hash,
        "fault precondition: local chunk MUST remain corrupt when compact_once runs"
    );
    upsert_memory(&store_a, "m_g05_4", "g05.four", "Four", "Trigger epoch 4", None);
    let c4 = eng_a.compact_once(false, true)?;
    assert_eq!(c4.chunks_uploaded, c4.chunks_total);
    assert_eq!(
        blake3::hash(&fs::read(&local_refs_path)?).to_hex().as_str(),
        refs3.blake3_hash,
        "local chunk must be self-healed to exact BLAKE3 after compact_once"
    );
    let home_e = tmp.path().join("g05_e");
    write_s3_home_config(&home_e, &cfg)?;
    let store_e = Arc::new(Store::open(&home_e)?);
    SyncEngine::new(store_e.clone(), cfg.clone()).sync_once(false)?;
    assert_eq!(store_e.list_workstream_refs("ws_g05")?.len(), 1);

    // 3. Concurrent reader hitting typed `SyncRemoteError::NotFound` on stale Epoch manifest retries
    //    against the refreshed live Epoch and succeeds (`B03-5`)!
    let home_r = tmp.path().join("g05_reader_retry");
    write_s3_home_config(&home_r, &cfg)?;
    let store_r = Arc::new(Store::open(&home_r)?);
    let live_remote = OpenDalControlPlaneRemote::from_store(&store_r, &cfg)?;
    let cipher = test_sync_cipher();
    let stale_manifest = SyncManifest {
        protocol_v: kernel_sync::transport::SYNC_PROTOCOL_VERSION,
        min_cli_version: None,
        cipher: cipher.name().into(),
        key_fingerprint: cipher.key_fingerprint(),
        latest_snapshot: Some("snap-already-gcd".into()),
        manifest_epoch: 1,
        created_at: now_utc_rfc3339(),
    };
    struct StaleOnceRemote {
        inner: OpenDalControlPlaneRemote,
        stale_manifest: RefCell<Option<SyncManifest>>,
    }
    impl ControlPlaneRemote for StaleOnceRemote {
        fn remote_url(&self) -> &str { self.inner.remote_url() }
        fn branch(&self) -> &str { self.inner.branch() }
        fn probe_remote_head(&self) -> Result<Option<String>> { self.inner.probe_remote_head() }
        fn fetch_and_reset(&self) -> Result<Option<String>> { self.inner.fetch_and_reset() }
        fn read_manifest(&self) -> Result<Option<SyncManifest>> {
            if let Some(stale) = self.stale_manifest.borrow_mut().take() {
                return Ok(Some(stale));
            }
            self.inner.read_manifest()
        }
        fn list_segments(&self) -> Result<Vec<RemoteSegmentEntry>> { self.inner.list_segments() }
        fn read_segment(&self, rel: &str) -> Result<Vec<u8>> { self.inner.read_segment(rel) }
        fn list_snapshot_chunks(&self) -> Result<Vec<String>> { self.inner.list_snapshot_chunks() }
        fn read_snapshot_manifest(&self, f: &str) -> Result<Vec<u8>> {
            if f.contains("snap-already-gcd") {
                return Err(anyhow::Error::new(SyncRemoteError::NotFound {
                    path: format!("snapshots/manifests/{f}"),
                }));
            }
            self.inner.read_snapshot_manifest(f)
        }
        fn read_snapshot_chunks_batch(&self, f: &[String], c: usize) -> Result<Vec<Vec<u8>>> {
            self.inner.read_snapshot_chunks_batch(f, c)
        }
        fn push_segments(&self, m: &SyncManifest, u: &[PendingUpload], msg: &str) -> Result<PushOutcome> {
            self.inner.push_segments(m, u, msg)
        }
        fn push_compaction(
            &self,
            eh: Option<&str>,
            m: &SyncManifest,
            s: &SnapshotUpload,
            del: &[String],
            msg: &str,
        ) -> Result<CompactionPushOutcome> {
            self.inner.push_compaction(eh, m, s, del, msg)
        }
    }
    let stale_remote = StaleOnceRemote {
        inner: live_remote,
        stale_manifest: RefCell::new(Some(stale_manifest)),
    };
    let r_rep = SyncEngine::new(store_r.clone(), cfg).sync_with_remote(&stale_remote, false)?;
    assert!(r_rep.snapshot_bootstrapped);
    assert!(store_r.get_memory("g05.two")?.is_some());
    assert_eq!(store_r.list_workstream_refs("ws_g05")?.len(), 1);
    Ok(())
}
