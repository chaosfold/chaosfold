use anyhow::Result;
use kernel_core::config::{Config, CredentialsFile, MountCredentials, SyncConfig, SyncEncryptionMode};
use kernel_core::models::now_utc_rfc3339;
use kernel_remote::ControlPlaneObjectStore;
use kernel_store::oplog::OpLogManager;
use kernel_store::Store;
use kernel_sync::git_remote::GitControlPlaneRemote;
use kernel_sync::opendal_remote::OpenDalControlPlaneRemote;
use kernel_sync::transport::{
    CompactionPushOutcome, ControlPlaneRemote, PendingUpload, PushOutcome, RemoteSegmentEntry,
    SnapshotUpload, SyncManifest, SYNC_PROTOCOL_VERSION,
};
use kernel_sync::{load_cursor_state, SyncEngine};
use std::cell::Cell;
use std::fs;
use std::process::Command;
use std::sync::Arc;

use crate::mock_s3_server::{http_now, ConcurrentMockS3, MockObj};
use crate::sync_harness::*;

fn fs_sync_cfg(remote_root: &std::path::Path, key_dir: &std::path::Path, single_writer: bool) -> SyncConfig {
    let mut cfg = SyncConfig::default();
    cfg.enabled = true;
    cfg.backend = "opendal".into();
    cfg.encryption = SyncEncryptionMode::XChaCha20Poly1305;
    cfg.key_file = shared_test_key_path(key_dir).into();
    cfg.opendal.provider = "fs".into();
    cfg.opendal.root = remote_root.to_string_lossy().to_string().into();
    cfg.opendal.single_writer = single_writer;
    cfg
}

/// `S1_01`: Multi-compaction chain after a caught-up skip must recognize `last_local_snapshot_id`
/// (with matching cipher + key fingerprint) so a non-`single_writer` follower does not rotate its
/// replica or brick trying to publish a spurious merge; AND a concurrent local compaction mid-sync
/// must never be falsely stamped as synced in `persist_post_sync_cursor`.
#[test]
fn s1_01_multi_compaction_caught_up_skip_and_concurrent_local_snapshot_cursor_safety() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let remote_root = tmp.path().join("fs-remote");
    fs::create_dir_all(&remote_root)?;
    let home_a = tmp.path().join("home-a");
    let home_b = tmp.path().join("home-b");
    let store_a = Arc::new(Store::open(&home_a)?);
    let store_b = Arc::new(Store::open(&home_b)?);

    let cfg_a = fs_sync_cfg(&remote_root, &remote_root, true);
    let cfg_b = fs_sync_cfg(&remote_root, &remote_root, false);
    let eng_a = SyncEngine::new(Arc::clone(&store_a), cfg_a.clone());
    let eng_b = SyncEngine::new(Arc::clone(&store_b), cfg_b.clone());

    // 1. Machine A writes m1 and compacts remotely to S1; follower B bootstraps S1.
    upsert_memory(&store_a, "m_s101_1", "s101.one", "One", "Body one", None);
    let comp1 = eng_a.compact_once(false, true)?;
    let rb1 = eng_b.sync_once(false)?;
    assert!(rb1.snapshot_bootstrapped);
    assert_eq!(store_b.latest_local_snapshot()?.unwrap().snapshot_id, comp1.snapshot_id);
    let rep_b_before = store_b.replica().replica_id;

    // 2. Machine A writes m2, pushes segment; follower B pulls m2 so its frontier covers S2.
    upsert_memory(&store_a, "m_s101_2", "s101.two", "Two", "Body two", None);
    eng_a.sync_once(false)?;
    eng_b.sync_once(false)?;
    assert!(store_b.get_memory("s101.two")?.is_some());

    // 3. Machine A compacts remotely to S2; follower B does a caught-up skip!
    let comp2 = eng_a.compact_once(false, true)?;
    assert_ne!(comp2.snapshot_id, comp1.snapshot_id);
    let rb2 = eng_b.sync_once(true)?;
    assert!(!rb2.snapshot_bootstrapped, "caught-up follower must skip redundant bootstrap");
    assert!(!rb2.replica_rotated);
    let cur_b_after_skip = load_cursor_state(&home_b);
    assert_eq!(cur_b_after_skip.last_snapshot_id.as_deref(), Some(comp2.snapshot_id.as_str()));
    assert_eq!(cur_b_after_skip.last_local_snapshot_id.as_deref(), Some(comp1.snapshot_id.as_str()));

    // 4. Machine A writes m3 and compacts a 2nd time to S3.
    //    Follower B (single_writer = false) has local_snap = S1 while cursor.last_snapshot_id = S2
    //    and cursor.last_local_snapshot_id = S1. B MUST recognize S1 as confirmed & subsumed by S3!
    upsert_memory(&store_a, "m_s101_3", "s101.three", "Three", "Body three", None);
    let comp3 = eng_a.compact_once(false, true)?;
    assert_ne!(comp3.snapshot_id, comp2.snapshot_id);
    let rb3 = eng_b.sync_once(false)?;
    assert!(rb3.snapshot_bootstrapped);
    assert!(!rb3.replica_rotated, "confirmed subsumed local snapshot must not rotate replica");
    assert_eq!(store_b.replica().replica_id, rep_b_before);
    assert!(store_b.get_memory("s101.three")?.is_some());
    assert_eq!(store_b.latest_local_snapshot()?.unwrap().snapshot_id, comp3.snapshot_id);

    // 5. Concurrent local compaction mid-sync MUST NOT be stamped into `last_local_snapshot_id`.
    let remote_c = tmp.path().join("fs-remote-concurrent");
    fs::create_dir_all(&remote_c)?;
    let home_c = tmp.path().join("home-c");
    let store_c = Arc::new(Store::open(&home_c)?);
    let cfg_c = fs_sync_cfg(&remote_c, &remote_c, true);
    let eng_c = SyncEngine::new(Arc::clone(&store_c), cfg_c.clone());
    upsert_memory(&store_c, "m_conc_1", "conc.one", "Conc One", "Before push", None);

    struct ConcurrentLocalCompactRemote {
        inner: OpenDalControlPlaneRemote,
        store: Arc<Store>,
        injected: Cell<bool>,
        concurrent_snap_id: std::cell::RefCell<Option<String>>,
    }
    impl ControlPlaneRemote for ConcurrentLocalCompactRemote {
        fn remote_url(&self) -> &str { self.inner.remote_url() }
        fn branch(&self) -> &str { self.inner.branch() }
        fn probe_remote_head(&self) -> Result<Option<String>> { self.inner.probe_remote_head() }
        fn fetch_and_reset(&self) -> Result<Option<String>> { self.inner.fetch_and_reset() }
        fn read_manifest(&self) -> Result<Option<SyncManifest>> { self.inner.read_manifest() }
        fn list_segments(&self) -> Result<Vec<RemoteSegmentEntry>> { self.inner.list_segments() }
        fn read_segment(&self, rel: &str) -> Result<Vec<u8>> { self.inner.read_segment(rel) }
        fn list_snapshot_chunks(&self) -> Result<Vec<String>> { self.inner.list_snapshot_chunks() }
        fn read_snapshot_manifest(&self, n: &str) -> Result<Vec<u8>> { self.inner.read_snapshot_manifest(n) }
        fn read_snapshot_chunks_batch(&self, n: &[String], c: usize) -> Result<Vec<Vec<u8>>> {
            self.inner.read_snapshot_chunks_batch(n, c)
        }
        fn push_segments(&self, m: &SyncManifest, u: &[PendingUpload], msg: &str) -> Result<PushOutcome> {
            let res = self.inner.push_segments(m, u, msg)?;
            if !self.injected.replace(true) {
                upsert_memory(&self.store, "m_conc_2", "conc.two", "Conc Two", "Local compacted mid-sync", None);
                let (_, rep) = self.store.compact_local(30, true)?;
                *self.concurrent_snap_id.borrow_mut() = Some(rep.snapshot_id);
            }
            Ok(res)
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

    let wrapped = ConcurrentLocalCompactRemote {
        inner: OpenDalControlPlaneRemote::from_store(&store_c, &cfg_c)?,
        store: Arc::clone(&store_c),
        injected: Cell::new(false),
        concurrent_snap_id: std::cell::RefCell::new(None),
    };
    eng_c.sync_with_remote(&wrapped, false)?;
    let mid_snap = wrapped.concurrent_snap_id.borrow().clone().unwrap();
    let cur_c = load_cursor_state(&home_c);
    assert_ne!(
        cur_c.last_local_snapshot_id.as_deref(),
        Some(mid_snap.as_str()),
        "persist_post_sync_cursor must not stamp a concurrent unpublished local snapshot as synced"
    );
    // Next sync MUST detect the unpublished local snapshot (no noop skip!) and publish it.
    let next_sync = eng_c.sync_once(false)?;
    assert!(!next_sync.noop);
    assert!(next_sync.compacted);
    let home_d = tmp.path().join("home-d");
    let store_d = Arc::new(Store::open(&home_d)?);
    SyncEngine::new(Arc::clone(&store_d), cfg_c).sync_once(false)?;
    assert!(store_d.get_memory("conc.two")?.is_some());
    Ok(())
}

/// `S1_02` + `S1_09`:
/// 1) `url.<base>.insteadOf` rewriting `git remote get-url origin` must NOT wipe the mirror mid-compaction.
/// 2) Pre-push tree completeness proof must reject any compaction referencing a missing active chunk.
/// 3) Competing Git compaction NFF leaves mirror clean for retry, and unborn+dirty mirror recovers on `fetch_and_reset`.
#[test]
fn s1_02_and_s1_09_git_insteadof_incomplete_tree_guard_and_dirty_compaction_retry() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let bare = tmp.path().join("bare-s102.git");
    init_bare_repo(&bare);
    let cfg = git_sync_cfg(&bare);

    let home_a = tmp.path().join("git-a");
    let home_b = tmp.path().join("git-b");
    let home_c = tmp.path().join("git-c-cold");
    let store_a = Arc::new(Store::open(&home_a)?);
    let store_b = Arc::new(Store::open(&home_b)?);
    let eng_a = SyncEngine::new(Arc::clone(&store_a), cfg.clone());
    let eng_b = SyncEngine::new(Arc::clone(&store_b), cfg.clone());

    upsert_memory(&store_a, "m_g1", "git.s102.one", "One", "Inherited chunk data", None);
    let comp1 = eng_a.compact_once(false, true)?;
    assert!(comp1.remote_head.is_some());

    // 1. Inject `url.<file://bare>.insteadOf = <bare>` into mirror's local git config so
    //    `git remote get-url origin` returns `file://<bare>` (!= cfg.git.url).
    let git_remote_a = GitControlPlaneRemote::new(&home_a, cfg.git.clone())?;
    let rewritten_url = format!("file://{}", bare.to_string_lossy());
    assert!(Command::new("git")
        .current_dir(git_remote_a.mirror_dir())
        .args([
            "config",
            "--local",
            &format!("url.{}.insteadOf", rewritten_url),
            &cfg.git.url,
        ])
        .status()?
        .success());
    let expanded_out = Command::new("git")
        .current_dir(git_remote_a.mirror_dir())
        .args(["remote", "get-url", "origin"])
        .output()?;
    assert_eq!(String::from_utf8_lossy(&expanded_out.stdout).trim(), rewritten_url);

    // Second compaction inherits unchanged chunks and must NOT wipe mirror or lose chunks!
    upsert_memory(&store_a, "m_g2", "git.s102.two", "Two", "Second body", None);
    let comp2 = eng_a.compact_once(false, true)?;
    assert_ne!(comp2.snapshot_id, comp1.snapshot_id);
    // Cold Machine C must restore both memories cleanly from the published Git tree.
    let store_c = Arc::new(Store::open(&home_c)?);
    let rc = SyncEngine::new(Arc::clone(&store_c), cfg.clone()).sync_once(false)?;
    assert!(rc.snapshot_bootstrapped);
    assert!(store_c.get_memory("git.s102.one")?.is_some());
    assert!(store_c.get_memory("git.s102.two")?.is_some());

    // 2. Pre-push completeness guard rejects an active chunk missing from both base tree & uploads.
    let head_before = git_remote_a.fetch_and_reset()?;
    let cur_m = git_remote_a.read_manifest()?.unwrap();
    let mut enc_dummy = kernel_core::protocol::ENC_MAGIC.to_vec();
    enc_dummy.extend_from_slice(b"{}");
    let incomplete_snap = SnapshotUpload {
        snapshot_id: "snap-incomplete".into(),
        remote_manifest_filename: "e9-snap-incomplete.json.enc".into(),
        manifest_bytes: enc_dummy,
        chunks: vec![],
        active_remote_chunk_filenames: vec!["e1-missing-inherited.chunk.zst.enc".into()],
        gc_grace_secs: 0,
        gc_max_epoch: Some(1),
    };
    let inc_err = git_remote_a
        .push_compaction(head_before.as_deref(), &cur_m, &incomplete_snap, &[], "bad-tree")
        .unwrap_err();
    assert!(
        inc_err.to_string().contains("missing active snapshot chunk"),
        "expected incomplete tree refusal, got: {inc_err:#}"
    );
    assert_eq!(git_remote_a.probe_remote_head()?, head_before);

    // 3. Competing compaction NFF (`S1_09`): B fetches head H, A advances remote to H2, then B's
    //    push_compaction gets NonFastForward without dirtying B's index/worktree, and retry succeeds.
    eng_b.sync_once(false)?;
    let git_remote_b = GitControlPlaneRemote::new(&home_b, cfg.git.clone())?;
    let stale_head_b = git_remote_b.fetch_and_reset()?;
    upsert_memory(&store_a, "m_g3", "git.s109.a", "Race A", "A won first", None);
    eng_a.compact_once(false, true)?;

    let mut enc_chunk = kernel_core::protocol::ENC_MAGIC.to_vec();
    enc_chunk.extend_from_slice(b"chunk-b");
    let mut enc_man = kernel_core::protocol::ENC_MAGIC.to_vec();
    enc_man.extend_from_slice(b"{}");
    let valid_b_snap = SnapshotUpload {
        snapshot_id: "snap-race-b".into(),
        remote_manifest_filename: "e5-snap-race-b.json.enc".into(),
        manifest_bytes: enc_man,
        chunks: vec![("e5-snap-race-b-c1.chunk.zst.enc".into(), enc_chunk)],
        active_remote_chunk_filenames: vec!["e5-snap-race-b-c1.chunk.zst.enc".into()],
        gc_grace_secs: 0,
        gc_max_epoch: Some(1),
    };
    assert_eq!(
        git_remote_b.push_compaction(stale_head_b.as_deref(), &cur_m, &valid_b_snap, &[], "race-b")?,
        CompactionPushOutcome::NonFastForward
    );
    // B's retry via `compact_once` must recover via `fetch_and_reset` cleanly!
    upsert_memory(&store_b, "m_g4", "git.s109.b", "Race B", "B retried", None);
    let comp_b = eng_b.compact_once(false, true)?;
    assert!(comp_b.remote_head.is_some());

    // 4. Unborn HEAD + dirty staged `meta/manifest.json` recovers cleanly via `fetch_and_reset`.
    let home_dirty = tmp.path().join("git-dirty-unborn");
    let dirty_remote = GitControlPlaneRemote::new(&home_dirty, cfg.git.clone())?;
    fs::create_dir_all(dirty_remote.mirror_dir().join("meta"))?;
    assert!(Command::new("git")
        .current_dir(dirty_remote.mirror_dir())
        .args(["init", "-q"])
        .status()?
        .success());
    assert!(Command::new("git")
        .current_dir(dirty_remote.mirror_dir())
        .args(["remote", "add", "origin", "--", &cfg.git.url])
        .status()?
        .success());
    fs::write(dirty_remote.mirror_dir().join("meta/manifest.json"), b"{\"dirty\":true}")?;
    assert!(Command::new("git")
        .current_dir(dirty_remote.mirror_dir())
        .args(["add", "meta/manifest.json"])
        .status()?
        .success());
    let recovered_head = dirty_remote.fetch_and_reset()?;
    assert_eq!(recovered_head, comp_b.remote_head);
    assert!(dirty_remote.read_manifest()?.is_some());
    assert!(kernel_sync::transport::is_remote_not_found(
        &dirty_remote.read_snapshot_manifest("missing.json.enc").unwrap_err()
    ));
    assert!(kernel_sync::transport::is_remote_not_found(
        &dirty_remote
            .read_snapshot_chunks_batch(&["missing.chunk.zst.enc".into()], 1)
            .unwrap_err()
    ));
    Ok(())
}

/// `S1_06` + `S1_07`:
/// 1) Missing ETag on S3 fails closed in `write_cas` (never downgrading to unconditional PUT).
/// 2) `write_cas` on non-CAS `fs` fails closed for both create and overwrite.
/// 3) Concurrent compaction+GC during `fetch_and_reset` / `probe_remote_head` never yields torn
///    `(old_manifest, post_gc_empty_ops)`.
#[test]
fn s1_06_and_s1_07_opendal_fail_closed_cas_and_consistent_ops_before_manifest_read() -> Result<()> {
    let srv = ConcurrentMockS3::start()?;
    let state = Arc::clone(&srv.state);
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().join("home-s3");

    let mut cfg = SyncConfig::default();
    cfg.enabled = true;
    cfg.backend = "opendal".into();
    cfg.encryption = SyncEncryptionMode::XChaCha20Poly1305;
    cfg.key_file = shared_test_key_path(&home).into();
    cfg.opendal.provider = "s3".into();
    cfg.opendal.bucket = "test-bkt".into();
    cfg.opendal.region = "us-east-1".into();
    cfg.opendal.endpoint = srv.endpoint();
    cfg.opendal.root = "cp".into();

    let mut full_cfg = Config::default();
    full_cfg.sync = cfg.clone();
    let mut creds = CredentialsFile::default();
    creds.mounts.insert(
        "s3".into(),
        MountCredentials {
            access_key_id: "test-ak".into(),
            secret_access_key: "test-sk".into(),
            region: "us-east-1".into(),
            endpoint: cfg.opendal.endpoint.clone(),
        },
    );
    fs::create_dir_all(&home)?;
    full_cfg.save(&home)?;
    fs::write(
        home.join("credentials.toml"),
        format!(
            "[mounts.s3]\naccess_key_id = \"test-ak\"\nsecret_access_key = \"test-sk\"\nregion = \"us-east-1\"\nendpoint = \"{}\"\n",
            cfg.opendal.endpoint
        ),
    )?;
    let store = Arc::new(Store::open(&home)?);
    let eng = SyncEngine::new(Arc::clone(&store), cfg.clone());

    // 1. Seed initial S3 snapshot via compaction #1.
    upsert_memory(&store, "m_s106_1", "s106.one", "One", "Body", None);
    let comp1 = eng.compact_once(false, false)?;
    let manifest_bytes_before = state
        .lock()
        .unwrap()
        .objects
        .get("cp/meta/manifest.json")
        .unwrap()
        .bytes
        .clone();

    // 2. Omit ETag on meta/manifest.json: compaction #2 MUST fail closed (never unconditional PUT)!
    state.lock().unwrap().omit_manifest_etag = true;
    upsert_memory(&store, "m_s106_2", "s106.two", "Two", "Body", None);
    let err = eng.compact_once(false, false).unwrap_err();
    assert!(
        err.to_string().contains("ETag is missing"),
        "expected fail-closed missing ETag error, got: {err:#}"
    );
    assert_eq!(
        state
            .lock()
            .unwrap()
            .objects
            .get("cp/meta/manifest.json")
            .unwrap()
            .bytes,
        manifest_bytes_before,
        "manifest must remain untouched when ETag is missing"
    );
    state.lock().unwrap().omit_manifest_etag = false;

    // 3. Direct ControlPlaneObjectStore::write_cas on `fs` performs atomic create-if-absent
    //    (Conflict on duplicate create, never clobbering!) while still failing closed on overwrite.
    let fs_dir = tmp.path().join("fs-non-cas");
    fs::create_dir_all(&fs_dir)?;
    let fs_cfg = fs_sync_cfg(&fs_dir, &home, false);
    let fs_obj = ControlPlaneObjectStore::from_configs(&Config::default(), &CredentialsFile::default(), &fs_cfg)?;
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    assert_eq!(
        rt.block_on(fs_obj.write_cas("meta/manifest.json", b"{\"v\":1}".to_vec(), false, None))?,
        kernel_remote::CasWriteOutcome::SwitchedWithCas
    );
    assert_eq!(
        rt.block_on(fs_obj.write_cas("meta/manifest.json", b"{\"v\":2}".to_vec(), false, None))?,
        kernel_remote::CasWriteOutcome::Conflict
    );
    assert_eq!(fs::read(fs_dir.join("meta/manifest.json"))?, b"{\"v\":1}");
    assert!(rt.block_on(fs_obj.write_cas("meta/manifest.json", b"{}".to_vec(), true, Some("\"e1\""))).is_err());
    assert!(rt.block_on(fs_obj.write_cas("../escape.json", b"{}".to_vec(), false, None)).is_err());

    // 4. S1_07: Push a segment under epoch 1, then inject concurrent compaction (epoch 1 -> epoch 2
    //    + GC deletion of ops/ segment) right when `LIST ops/` executes. Because `ops/` is listed
    //    BEFORE reading `meta/manifest.json`, `fetch_and_reset` MUST observe epoch 2 (never torn M1 + empty ops).
    eng.sync_once(false)?;
    let seg_key_before = state
        .lock()
        .unwrap()
        .objects
        .keys()
        .find(|k| k.starts_with("cp/ops/"))
        .cloned()
        .expect("segment uploaded under cp/ops/");
    let cipher = test_sync_cipher();
    let cipher_name = cipher.name().to_string();
    let key_fp = cipher.key_fingerprint();
    let seg_to_gc = seg_key_before.clone();
    state.lock().unwrap().before_ops_list_hook = Some(Box::new(move |objs, seq| {
        *seq += 1;
        let (lm_http, lm_iso) = http_now();
        let m2 = SyncManifest {
            protocol_v: SYNC_PROTOCOL_VERSION,
            min_cli_version: None,
            cipher: cipher_name,
            key_fingerprint: key_fp,
            latest_snapshot: Some("snap-concurrent-epoch2".into()),
            manifest_epoch: 2,
            created_at: now_utc_rfc3339(),
        };
        objs.insert(
            "cp/meta/manifest.json".into(),
            MockObj {
                bytes: serde_json::to_vec(&m2).unwrap(),
                etag: format!("\"etag-{}\"", *seq),
                last_modified_http: lm_http,
                last_modified_iso: lm_iso,
            },
        );
        objs.remove(&seg_to_gc);
    }));

    let remote = OpenDalControlPlaneRemote::from_configs(&full_cfg, &creds, &cfg)?;
    let head = remote.fetch_and_reset()?;
    assert!(head.is_some());
    let observed_m = remote.read_manifest()?.unwrap();
    assert_eq!(observed_m.manifest_epoch, 2);
    assert_eq!(observed_m.latest_snapshot.as_deref(), Some("snap-concurrent-epoch2"));
    assert!(remote.list_segments()?.is_empty());
    assert_eq!(remote.probe_remote_head()?, head);

    // 5. ETag churn during manifest read: 2 churns recover within bounded retries; persistent churn fails closed.
    state.lock().unwrap().churn_manifest_etag_reads = 2;
    assert_eq!(remote.fetch_and_reset()?, head);
    state.lock().unwrap().churn_manifest_etag_reads = 10;
    assert!(remote.fetch_and_reset().unwrap_err().to_string().contains("ETag changed continuously"));
    let fresh_remote = OpenDalControlPlaneRemote::from_configs(&full_cfg, &creds, &cfg)?;
    state.lock().unwrap().churn_manifest_etag_reads = 10;
    assert!(fresh_remote.read_manifest().unwrap_err().to_string().contains("ETag changed continuously"));
    state.lock().unwrap().churn_manifest_etag_reads = 0;

    let _ = comp1;
    drop(srv);
    Ok(())
}

/// Internal `PublicationReceipt` proves exact remote segment/snapshot durability with ZERO wire JSON change.
#[test]
fn w1_publication_receipt_covers_segments_and_snapshots_with_zero_wire_footprint() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let remote_root = tmp.path().join("fs-receipt");
    fs::create_dir_all(&remote_root)?;
    let home = tmp.path().join("home-receipt");
    let store = Arc::new(Store::open(&home)?);
    let cfg = fs_sync_cfg(&remote_root, &remote_root, true);
    let eng = SyncEngine::new(Arc::clone(&store), cfg);

    upsert_memory(&store, "m_rec_1", "rec.one", "Receipt One", "Body one", None);
    let rep_id = store.replica().replica_id;
    let r1 = eng.sync_once(false)?;
    assert_eq!(r1.pushed_segments, 1);

    // Wire JSON must NOT serialize `publication_receipt`.
    let json_val = serde_json::to_value(&r1)?;
    assert!(json_val.get("publication_receipt").is_none());

    let local_segs = OpLogManager::list_sealed_segments(store.store_dir())?;
    assert_eq!(local_segs.len(), 1);
    let seg_fname = local_segs[0].filename.clone();

    let rec1 = r1.publication_receipt.as_ref().expect("sync_once emits PublicationReceipt");
    assert!(rec1.covers_segment(&rep_id, &seg_fname));
    assert!(rec1.covers_all_segments(&[(rep_id.clone(), seg_fname.clone())]));
    assert!(!rec1.covers_segment(&rep_id, "000099-0000000000000000.seg.zst"));

    // No-op fast path ALSO emits a valid PublicationReceipt covering synced segments.
    let r_noop = eng.sync_once(false)?;
    assert!(r_noop.noop);
    let rec_noop = r_noop.publication_receipt.as_ref().expect("noop fast path emits PublicationReceipt");
    assert!(rec_noop.covers_segment(&rep_id, &seg_fname));

    // Remote compaction emits a PublicationReceipt whose confirmed_snapshot proves coverage even
    // for a brand-new segment that was compacted directly (never in confirmed_segment_keys).
    upsert_memory(&store, "m_rec_2", "rec.two", "Receipt Two", "Compacted directly", None);
    store.seal_wal()?;
    let seg_direct = OpLogManager::list_sealed_segments(store.store_dir())?
        .into_iter()
        .find(|s| s.filename != seg_fname)
        .expect("newly sealed segment for direct compaction")
        .filename;
    let comp = eng.compact_once(false, true)?;
    let comp_json = serde_json::to_value(&comp)?;
    assert!(comp_json.get("publication_receipt").is_none());
    let rec_comp = comp.publication_receipt.as_ref().expect("compact_once emits PublicationReceipt");
    assert!(rec_comp.confirmed_snapshot.is_some());
    assert!(!rec_comp.confirmed_segment_keys.contains(&format!("{rep_id}/{seg_direct}")));
    assert!(rec_comp.covers_segment(&rep_id, &seg_direct));
    assert!(rec_comp.covers_segment(&rep_id, &seg_fname));

    // Legacy cursor on disk (missing `receipt_verified`) MUST NOT take no-op fast path AND
    // explicit `compact_once` MUST NOT import unverified legacy segment keys into its receipt.
    let state_path = home.join("sync").join("state.json");
    let mut legacy_val: serde_json::Value = serde_json::from_str(&fs::read_to_string(&state_path)?)?;
    legacy_val.as_object_mut().unwrap().remove("receipt_verified");
    legacy_val["last_synced_segments"] = serde_json::json!(["rep_legacy/000099-deadbeef00000000.seg.zst"]);
    fs::write(&state_path, serde_json::to_vec_pretty(&legacy_val)?)?;
    let comp_from_legacy = eng.compact_once(false, true)?;
    let rec_from_legacy = comp_from_legacy
        .publication_receipt
        .as_ref()
        .expect("compact_once receipt");
    assert!(
        !rec_from_legacy.covers_segment("rep_legacy", "000099-deadbeef00000000.seg.zst"),
        "compact_once must not launder unverified legacy last_synced_segments into PublicationReceipt"
    );

    let mut legacy_val2: serde_json::Value = serde_json::from_str(&fs::read_to_string(&state_path)?)?;
    legacy_val2.as_object_mut().unwrap().remove("receipt_verified");
    fs::write(&state_path, serde_json::to_vec_pretty(&legacy_val2)?)?;
    let r_reconciled = eng.sync_once(false)?;
    assert!(!r_reconciled.noop, "legacy cursor without receipt_verified must reconcile before noop");
    assert!(load_cursor_state(&home).receipt_verified);
    let r_noop_again = eng.sync_once(false)?;
    assert!(r_noop_again.noop);
    Ok(())
}

/// Sync hardening regressions:
/// 1) Concurrent `compact_local` during remote bootstrap chunk download is merged (never destroyed!).
/// 2) Failed `maybe_run_auto_compaction` after an NFF retry never pollutes `PublicationReceipt`
///    or certifies an unpublished local snapshot (`needs_snapshot_publish` preserved in cursor).
/// 3) Git global ignore (`*.enc`) cannot block `push_segments` or survive `fetch_and_reset`, and
///    relative `home` paths work cleanly with mirror-relative `GIT_INDEX_FILE`.
#[test]
fn w1_r2_bootstrap_merge_failed_autocompact_isolation_and_git_ignore_relative_home() -> Result<()> {
    let tmp = tempfile::tempdir()?;

    // --- 1. Concurrent local compaction mid-bootstrap preserves local op X ---
    let remote_boot = tmp.path().join("fs-boot");
    fs::create_dir_all(&remote_boot)?;
    let home_a = tmp.path().join("boot-a");
    let home_b = tmp.path().join("boot-b");
    let store_a = Arc::new(Store::open(&home_a)?);
    let store_b = Arc::new(Store::open(&home_b)?);
    let cfg_boot = fs_sync_cfg(&remote_boot, &remote_boot, true);
    upsert_memory(&store_a, "m_r2_remote", "r2.remote", "Remote", "From A", None);
    SyncEngine::new(Arc::clone(&store_a), cfg_boot.clone()).compact_once(false, true)?;

    struct MidDownloadLocalCompactRemote {
        inner: OpenDalControlPlaneRemote,
        store: Arc<Store>,
        injected: Cell<bool>,
    }
    impl ControlPlaneRemote for MidDownloadLocalCompactRemote {
        fn remote_url(&self) -> &str { self.inner.remote_url() }
        fn branch(&self) -> &str { self.inner.branch() }
        fn probe_remote_head(&self) -> Result<Option<String>> { self.inner.probe_remote_head() }
        fn fetch_and_reset(&self) -> Result<Option<String>> { self.inner.fetch_and_reset() }
        fn read_manifest(&self) -> Result<Option<SyncManifest>> { self.inner.read_manifest() }
        fn list_segments(&self) -> Result<Vec<RemoteSegmentEntry>> { self.inner.list_segments() }
        fn read_segment(&self, rel: &str) -> Result<Vec<u8>> { self.inner.read_segment(rel) }
        fn list_snapshot_chunks(&self) -> Result<Vec<String>> { self.inner.list_snapshot_chunks() }
        fn read_snapshot_manifest(&self, n: &str) -> Result<Vec<u8>> { self.inner.read_snapshot_manifest(n) }
        fn read_snapshot_chunks_batch(&self, n: &[String], c: usize) -> Result<Vec<Vec<u8>>> {
            let chunks = self.inner.read_snapshot_chunks_batch(n, c)?;
            if !self.injected.replace(true) {
                upsert_memory(&self.store, "m_r2_local", "r2.local", "Local X", "Compacted mid-download", None);
                self.store.compact_local(30, true)?;
            }
            Ok(chunks)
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

    let boot_remote = MidDownloadLocalCompactRemote {
        inner: OpenDalControlPlaneRemote::from_store(&store_b, &cfg_boot)?,
        store: Arc::clone(&store_b),
        injected: Cell::new(false),
    };
    let boot_rep = SyncEngine::new(Arc::clone(&store_b), cfg_boot.clone()).sync_with_remote(&boot_remote, false)?;
    assert!(boot_rep.compacted, "merged concurrent local snapshot must be published");
    assert!(store_b.get_memory("r2.remote")?.is_some());
    assert!(store_b.get_memory("r2.local")?.is_some());
    // Cold replica C verifies both A's remote op and B's concurrently compacted op X survived on remote!
    let store_c = Arc::new(Store::open(&tmp.path().join("boot-c"))?);
    SyncEngine::new(Arc::clone(&store_c), cfg_boot).sync_once(false)?;
    assert!(store_c.get_memory("r2.remote")?.is_some());
    assert!(store_c.get_memory("r2.local")?.is_some());

    // --- 2. Failed auto-compaction after NFF retry preserves coherent receipt & needs_snapshot_publish ---
    let remote_ac = tmp.path().join("fs-autocompact");
    fs::create_dir_all(&remote_ac)?;
    let home_ac = tmp.path().join("ac-home");
    let store_ac = Arc::new(Store::open(&home_ac)?);
    let mut cfg_ac = fs_sync_cfg(&remote_ac, &remote_ac, true);
    cfg_ac.compact_min_segments = 1;
    cfg_ac.compact_min_interval_secs = 0;
    upsert_memory(&store_ac, "m_ac_1", "ac.one", "AC One", "Synced cleanly", None);

    struct FailingAutoCompactRemote {
        inner: OpenDalControlPlaneRemote,
        store: Arc<Store>,
        comp_calls: Cell<usize>,
        local_snap_id: std::cell::RefCell<Option<String>>,
    }
    impl ControlPlaneRemote for FailingAutoCompactRemote {
        fn remote_url(&self) -> &str { self.inner.remote_url() }
        fn branch(&self) -> &str { self.inner.branch() }
        fn probe_remote_head(&self) -> Result<Option<String>> { self.inner.probe_remote_head() }
        fn fetch_and_reset(&self) -> Result<Option<String>> { self.inner.fetch_and_reset() }
        fn read_manifest(&self) -> Result<Option<SyncManifest>> { self.inner.read_manifest() }
        fn list_segments(&self) -> Result<Vec<RemoteSegmentEntry>> { self.inner.list_segments() }
        fn read_segment(&self, rel: &str) -> Result<Vec<u8>> { self.inner.read_segment(rel) }
        fn list_snapshot_chunks(&self) -> Result<Vec<String>> { self.inner.list_snapshot_chunks() }
        fn read_snapshot_manifest(&self, n: &str) -> Result<Vec<u8>> { self.inner.read_snapshot_manifest(n) }
        fn read_snapshot_chunks_batch(&self, n: &[String], c: usize) -> Result<Vec<Vec<u8>>> {
            self.inner.read_snapshot_chunks_batch(n, c)
        }
        fn push_segments(&self, m: &SyncManifest, u: &[PendingUpload], msg: &str) -> Result<PushOutcome> {
            self.inner.push_segments(m, u, msg)
        }
        fn push_compaction(
            &self,
            _eh: Option<&str>,
            _m: &SyncManifest,
            _s: &SnapshotUpload,
            _del: &[String],
            _msg: &str,
        ) -> Result<CompactionPushOutcome> {
            let n = self.comp_calls.get();
            self.comp_calls.set(n + 1);
            if n == 0 {
                upsert_memory(&self.store, "m_ac_unpub", "ac.unpub", "Unpub", "Local compacted during NFF", None);
                let (_, rep) = self.store.compact_local(30, true)?;
                *self.local_snap_id.borrow_mut() = Some(rep.snapshot_id);
                Ok(CompactionPushOutcome::NonFastForward)
            } else {
                Err(anyhow::anyhow!("simulated persistent compaction rejection"))
            }
        }
    }

    let ac_remote = FailingAutoCompactRemote {
        inner: OpenDalControlPlaneRemote::from_store(&store_ac, &cfg_ac)?,
        store: Arc::clone(&store_ac),
        comp_calls: Cell::new(0),
        local_snap_id: std::cell::RefCell::new(None),
    };
    let ac_rep = SyncEngine::new(Arc::clone(&store_ac), cfg_ac.clone()).sync_with_remote(&ac_remote, false)?;
    assert!(!ac_rep.compacted);
    let unpub_snap = ac_remote.local_snap_id.borrow().clone().unwrap();
    let cur_ac = load_cursor_state(&home_ac);
    assert!(cur_ac.needs_snapshot_publish, "failed auto-compact retry must persist needs_snapshot_publish = true");
    assert!(!cur_ac.receipt_verified);
    assert_ne!(cur_ac.last_local_snapshot_id.as_deref(), Some(unpub_snap.as_str()));
    // Next sync MUST NOT take noop fast path and MUST publish `ac.unpub`!
    let ac_next = SyncEngine::new(Arc::clone(&store_ac), cfg_ac.clone()).sync_once(false)?;
    assert!(!ac_next.noop);
    assert!(ac_next.compacted);
    let store_ac_peer = Arc::new(Store::open(&tmp.path().join("ac-peer"))?);
    SyncEngine::new(Arc::clone(&store_ac_peer), cfg_ac).sync_once(false)?;
    assert!(store_ac_peer.get_memory("ac.unpub")?.is_some());

    // --- 3. Git global ignore (`*.enc`) & relative home path with mirror-relative GIT_INDEX_FILE ---
    let bare = tmp.path().join("bare-r2.git");
    init_bare_repo(&bare);
    let cfg_git = git_sync_cfg(&bare);
    let home_git = tmp.path().join("git-ignore");
    let store_git = Arc::new(Store::open(&home_git)?);
    let eng_git = SyncEngine::new(Arc::clone(&store_git), cfg_git.clone());
    upsert_memory(&store_git, "m_git_seed", "git.seed", "Seed", "Initial commit", None);
    assert_eq!(eng_git.sync_once(false)?.pushed_segments, 1);

    let git_remote = GitControlPlaneRemote::new(&home_git, cfg_git.git.clone())?;
    let ignore_file = tmp.path().join("global-ignore");
    fs::write(&ignore_file, "*.enc\n")?;
    assert!(Command::new("git")
        .current_dir(git_remote.mirror_dir())
        .args(["config", "--local", "core.excludesfile", ignore_file.to_str().unwrap()])
        .status()?
        .success());
    // Plant an ignored untracked segment file on a non-empty mirror: `fetch_and_reset` (`clean -fdx`)
    // must wipe it, and `push_segments` (`git add -f --`) must still stage & push new `*.enc` segments!
    fs::create_dir_all(git_remote.mirror_dir().join("ops/ghost"))?;
    fs::write(git_remote.mirror_dir().join("ops/ghost/000001-0123456789abcdef.seg.zst.enc"), b"junk")?;
    upsert_memory(&store_git, "m_git_ign", "git.ign", "Ignored Ext", "Still committed", None);
    assert_eq!(eng_git.sync_once(false)?.pushed_segments, 1);
    assert!(
        !git_remote.mirror_dir().join("ops/ghost/000001-0123456789abcdef.seg.zst.enc").exists(),
        "clean -fdx must wipe ignored files in mirror"
    );

    // Relative home path pointing into `tmp` (never writing inside the repo) verifies mirror-relative
    // `.git/index.compact-*` succeeds under `cwd = mirror_dir`.
    let cwd = std::env::current_dir()?;
    let depth = cwd.components().count().saturating_sub(1);
    let mut rel_home = std::path::PathBuf::new();
    for _ in 0..depth {
        rel_home.push("..");
    }
    let abs_rel_target = tmp.path().join("rel-home");
    for comp in abs_rel_target.components() {
        if let std::path::Component::Normal(seg) = comp {
            rel_home.push(seg);
        }
    }
    assert!(rel_home.is_relative());
    let store_rel = Arc::new(Store::open(&rel_home)?);
    upsert_memory(&store_rel, "m_rel", "git.rel", "Rel Home", "Body", None);
    let rel_comp = SyncEngine::new(Arc::clone(&store_rel), cfg_git).compact_once(false, true)?;
    assert!(rel_comp.remote_head.is_some());
    Ok(())
}

/// `SEAM_01`: Bootstrap tail segments MUST stay outside `store/ops/` until snapshot activation,
/// contiguous staged tails absorbed during snapshot merge MUST never be written to `store/ops/`
/// while `pulled_segments` still reports the exact incorporated count, and a failed bootstrap
/// MUST leave zero new segment files in `store/ops/`.
#[test]
fn h1_seam_01_bootstrap_stages_tails_outside_ops_and_counts_absorbed_merge_tails() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let remote_root = tmp.path().join("seam01-remote");
    fs::create_dir_all(&remote_root)?;
    let home_a = tmp.path().join("seam01-a");
    let home_b = tmp.path().join("seam01-b");
    let home_c = tmp.path().join("seam01-c-fail");
    let store_a = Arc::new(Store::open(&home_a)?);
    let store_b = Arc::new(Store::open(&home_b)?);
    let store_c = Arc::new(Store::open(&home_c)?);

    let cfg_a = fs_sync_cfg(&remote_root, &remote_root, true);
    let cfg_b = fs_sync_cfg(&remote_root, &remote_root, true);
    let eng_a = SyncEngine::new(Arc::clone(&store_a), cfg_a.clone());
    let eng_b = SyncEngine::new(Arc::clone(&store_b), cfg_b.clone());

    // 1. Machine A compacts S1, then writes 2 contiguous tail segments beyond S1.
    upsert_memory(&store_a, "m_a0", "seam01.a0", "A0", "In S1", None);
    let _comp_a = eng_a.compact_once(false, true)?;
    upsert_memory(&store_a, "m_a1", "seam01.a1", "A1", "Tail 1", None);
    assert_eq!(eng_a.sync_once(false)?.pushed_segments, 1);
    upsert_memory(&store_a, "m_a2", "seam01.a2", "A2", "Tail 2", None);
    assert_eq!(eng_a.sync_once(false)?.pushed_segments, 1);

    // 2. Machine B has an unpublished local compacted snapshot -> sync triggers bootstrap MERGE.
    //    Both contiguous remote tails from A are absorbed into the merged snapshot, so store/ops/
    //    on B MUST contain zero segments for A, yet pulled_segments == 2 and all rows converge!
    upsert_memory(&store_b, "m_b0", "seam01.b0", "B0", "Local B", None);
    let _ = store_b.compact_local(30, true)?;
    let rep_a_id = store_a.replica().replica_id;
    let rep_b = eng_b.sync_once(false)?;
    assert!(rep_b.snapshot_bootstrapped);
    assert_eq!(
        rep_b.pulled_segments, 2,
        "SEAM_01: pulled_segments must count contiguous staged tails absorbed into merged snapshot"
    );
    assert!(store_b.get_memory("seam01.a0")?.is_some());
    assert!(store_b.get_memory("seam01.a1")?.is_some());
    assert!(store_b.get_memory("seam01.a2")?.is_some());
    assert!(store_b.get_memory("seam01.b0")?.is_some());
    let ops_for_a_on_b: Vec<_> = OpLogManager::list_sealed_segments(store_b.store_dir())?
        .into_iter()
        .filter(|s| s.replica_id == rep_a_id)
        .collect();
    assert!(
        ops_for_a_on_b.is_empty(),
        "SEAM_01: contiguous staged tails absorbed into merged snapshot must never land in store/ops/: {:?}",
        ops_for_a_on_b
    );
    assert!(store_b.doctor_verify()?.ok);

    // 3. Machine C attempts bootstrap against a remote whose segment read fails on the 2nd tail:
    //    ZERO files may be written to store/ops/ on C!
    struct FailSecondSegmentRemote {
        inner: OpenDalControlPlaneRemote,
        failed: Cell<bool>,
    }
    impl ControlPlaneRemote for FailSecondSegmentRemote {
        fn remote_url(&self) -> &str { self.inner.remote_url() }
        fn branch(&self) -> &str { self.inner.branch() }
        fn probe_remote_head(&self) -> Result<Option<String>> { self.inner.probe_remote_head() }
        fn fetch_and_reset(&self) -> Result<Option<String>> { self.inner.fetch_and_reset() }
        fn read_manifest(&self) -> Result<Option<SyncManifest>> { self.inner.read_manifest() }
        fn list_segments(&self) -> Result<Vec<RemoteSegmentEntry>> { self.inner.list_segments() }
        fn read_segment(&self, rel: &str) -> Result<Vec<u8>> {
            if !self.failed.replace(true) {
                self.inner.read_segment(rel)
            } else {
                Err(anyhow::anyhow!("injected mid-bootstrap tail read failure"))
            }
        }
        fn list_snapshot_chunks(&self) -> Result<Vec<String>> { self.inner.list_snapshot_chunks() }
        fn read_snapshot_manifest(&self, n: &str) -> Result<Vec<u8>> { self.inner.read_snapshot_manifest(n) }
        fn read_snapshot_chunks_batch(&self, n: &[String], c: usize) -> Result<Vec<Vec<u8>>> {
            self.inner.read_snapshot_chunks_batch(n, c)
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
    // Create a fresh remote with S1 + 2 tails so C must fetch 2 tails during bootstrap
    let remote_fail_root = tmp.path().join("seam01-remote-fail");
    fs::create_dir_all(&remote_fail_root)?;
    let home_src = tmp.path().join("seam01-src");
    let store_src = Arc::new(Store::open(&home_src)?);
    let cfg_fail = fs_sync_cfg(&remote_fail_root, &remote_fail_root, true);
    let eng_src = SyncEngine::new(Arc::clone(&store_src), cfg_fail.clone());
    upsert_memory(&store_src, "m_f0", "seam01.f0", "F0", "Snap", None);
    eng_src.compact_once(false, true)?;
    upsert_memory(&store_src, "m_f1", "seam01.f1", "F1", "Tail 1", None);
    eng_src.sync_once(false)?;
    upsert_memory(&store_src, "m_f2", "seam01.f2", "F2", "Tail 2", None);
    eng_src.sync_once(false)?;

    let wrapped_fail = FailSecondSegmentRemote {
        inner: OpenDalControlPlaneRemote::from_store(&store_c, &cfg_fail)?,
        failed: Cell::new(false),
    };
    let eng_c = SyncEngine::new(Arc::clone(&store_c), cfg_fail);
    assert!(eng_c.sync_with_remote(&wrapped_fail, false).is_err());
    assert!(
        OpLogManager::list_sealed_segments(store_c.store_dir())?.is_empty(),
        "SEAM_01: failed bootstrap tail fetch must leave ZERO files in store/ops/"
    );
    assert!(store_c.latest_local_snapshot()?.is_none());
    Ok(())
}
