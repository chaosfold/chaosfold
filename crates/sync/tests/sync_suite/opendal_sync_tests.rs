use anyhow::Result;
use kernel_core::config::{GitSyncConfig, SyncConfig, SyncEncryptionMode};
use kernel_core::models::now_utc_rfc3339;
use kernel_store::Store;
use kernel_sync::crypto::{generate_key_bytes, write_key_file};
use kernel_sync::transport::{
    ControlPlaneRemote, PendingUpload, RemoteSegmentEntry,
    SyncManifest, SYNC_PROTOCOL_VERSION,
};
use kernel_sync::{load_cursor_state, SyncEngine, SyncStatus};
use std::cell::RefCell;
use std::fs;
use std::sync::Arc;

use crate::sync_harness::*;

#[test]
fn fetch_reset_recopy_retry_and_fail_closed_integrity_checks() {
    let tmp = tempfile::tempdir().unwrap();
    let home_peer = tmp.path().join("peer");
    let store_peer = Arc::new(Store::open(&home_peer).unwrap());
    upsert_memory(&store_peer, "m_peer", "peer.key", "Peer", "From peer", None);
    let peer_seg_path = store_peer.seal_wal().unwrap().unwrap();
    let peer_seg_bytes = fs::read(&peer_seg_path).unwrap();
    let peer_seg_name = peer_seg_path.file_name().unwrap().to_string_lossy().to_string();
    let peer_rep = store_peer.replica().replica_id;

    let home = tmp.path().join("local");
    let store = Arc::new(Store::open(&home).unwrap());
    ensure_test_sync_key(&home);
    let cipher = test_sync_cipher();
    upsert_memory(&store, "m_local", "local.key", "Local", "From local", None);

    let cfg = SyncConfig {
        enabled: true,
        backend: "git".into(),
        ..SyncConfig::default()
    };
    let engine = SyncEngine::new(store.clone(), cfg);

    // 1) Simulate NonFastForward once while peer lands a concurrent segment -> retry succeeds & pulls peer!
    let peer_remote_name = cipher.remote_filename(&peer_seg_name);
    let peer_enc_bytes = cipher
        .encode_segment(&format!("ops/{}/{}", peer_rep, peer_seg_name), &peer_seg_bytes)
        .unwrap();
    let mock_retry = MockRemote {
        url: "mock://repo".into(),
        branch: "main".into(),
        head: RefCell::new(None),
        manifest: RefCell::new(None),
        segments: RefCell::new(Vec::new()),
        fail_nff_times: RefCell::new(1),
        inject_on_nff: RefCell::new(Some((
            RemoteSegmentEntry {
                replica_id: peer_rep.clone(),
                filename: peer_remote_name.clone(),
                rel_path: format!("ops/{}/{}", peer_rep, peer_remote_name),
                modified_ms: None,
            },
            peer_enc_bytes,
        ))),
    };
    let report = engine.sync_with_remote(&mock_retry, false).unwrap();
    assert_eq!(report.push_retries, 1);
    assert_eq!(report.pulled_segments, 1);
    assert_eq!(report.pushed_segments, 1);
    assert!(store.get_memory("peer.key").unwrap().is_some());
    assert_eq!(
        load_cursor_state(&home).last_remote_head.as_deref(),
        Some("head_after_push")
    );

    // 2) Exhausted retries (3 consecutive NFF) fails cleanly
    upsert_memory(&store, "m_local2", "local.key2", "Local2", "Second", None);
    let mock_exhaust = MockRemote {
        url: "mock://repo".into(),
        branch: "main".into(),
        head: RefCell::new(Some("h1".into())),
        manifest: RefCell::new(None),
        segments: RefCell::new(Vec::new()),
        fail_nff_times: RefCell::new(5),
        inject_on_nff: RefCell::new(None),
    };
    assert!(engine.sync_with_remote(&mock_exhaust, true).is_err());

    // 3) Future protocol version rejected
    let mock_future = MockRemote {
        url: "mock://repo".into(),
        branch: "main".into(),
        head: RefCell::new(Some("h1".into())),
        manifest: RefCell::new(Some(SyncManifest {
            protocol_v: 99,
            min_cli_version: None,
            cipher: cipher.name().into(),
            key_fingerprint: cipher.key_fingerprint(),
            latest_snapshot: None,
            manifest_epoch: 0,
            created_at: "2026-01-01T00:00:00Z".into(),
        })),
        segments: RefCell::new(Vec::new()),
        fail_nff_times: RefCell::new(0),
        inject_on_nff: RefCell::new(None),
    };
    assert!(engine
        .sync_with_remote(&mock_future, true)
        .unwrap_err()
        .to_string()
        .contains("unsupported remote sync protocol_v"));

    // 4) Remote segment with unexpected filename for cipher rejected
    let mock_bad_ext = MockRemote {
        url: "mock://repo".into(),
        branch: "main".into(),
        head: RefCell::new(Some("h1".into())),
        manifest: RefCell::new(None),
        segments: RefCell::new(vec![(
            RemoteSegmentEntry {
                replica_id: "rep_x".into(),
                filename: "000001-0123456789abcdef.seg.zst".into(),
                rel_path: "ops/rep_x/000001-0123456789abcdef.seg.zst".into(),
                modified_ms: None,
            },
            b"plain".to_vec(),
        )]),
        fail_nff_times: RefCell::new(0),
        inject_on_nff: RefCell::new(None),
    };
    assert!(engine
        .sync_with_remote(&mock_bad_ext, true)
        .unwrap_err()
        .to_string()
        .contains("does not match configured cipher"));

    // 5) Remote segment missing sequence prefix & missing blake3 hash suffix rejected
    let mock_no_seq = MockRemote {
        url: "mock://repo".into(),
        branch: "main".into(),
        head: RefCell::new(Some("h1".into())),
        manifest: RefCell::new(None),
        segments: RefCell::new(vec![(
            RemoteSegmentEntry {
                replica_id: "rep_x".into(),
                filename: "badname.seg.zst.enc".into(),
                rel_path: "ops/rep_x/badname.seg.zst.enc".into(),
                modified_ms: None,
            },
            b"data".to_vec(),
        )]),
        fail_nff_times: RefCell::new(0),
        inject_on_nff: RefCell::new(None),
    };
    assert!(engine
        .sync_with_remote(&mock_no_seq, true)
        .unwrap_err()
        .to_string()
        .contains("missing sequence prefix"));

    // 6) Remote segment failing BLAKE3 integrity check rejected
    let tampered_enc = cipher
        .encode_segment("ops/rep_x/000001-0123456789abcdef.seg.zst", b"corrupted bytes")
        .unwrap();
    let mock_tampered = MockRemote {
        url: "mock://repo".into(),
        branch: "main".into(),
        head: RefCell::new(Some("h1".into())),
        manifest: RefCell::new(None),
        segments: RefCell::new(vec![(
            RemoteSegmentEntry {
                replica_id: "rep_x".into(),
                filename: "000001-0123456789abcdef.seg.zst.enc".into(),
                rel_path: "ops/rep_x/000001-0123456789abcdef.seg.zst.enc".into(),
                modified_ms: None,
            },
            tampered_enc,
        )]),
        fail_nff_times: RefCell::new(0),
        inject_on_nff: RefCell::new(None),
    };
    assert!(engine
        .sync_with_remote(&mock_tampered, true)
        .unwrap_err()
        .to_string()
        .contains("BLAKE3 integrity check"));
}

#[test]
fn opendal_control_plane_two_replica_encrypted_sync_and_provider_guards() -> Result<()> {
    use kernel_core::config::{
        Config, CredentialsFile, MountConfig, MountCredentials, OpenDalSyncConfig,
    };
    use kernel_sync::opendal_remote::OpenDalControlPlaneRemote;

    let tmp = tempfile::tempdir()?;
    let bucket_dir = tmp.path().join("s3-bucket-sim");
    let shared_key_path = tmp.path().join("shared-sync.key");
    let key = generate_key_bytes();
    write_key_file(&shared_key_path, &key, false)?;

    let sync_cfg = SyncConfig {
        enabled: true,
        backend: "opendal".into(),
        interval_secs: 60,
        encryption: SyncEncryptionMode::XChaCha20Poly1305,
        key_file: shared_key_path.to_string_lossy().to_string().into(),
        git: GitSyncConfig::default(),
        opendal: OpenDalSyncConfig {
            provider: "fs".into(),
            root: bucket_dir.to_string_lossy().to_string().into(),
            ..Default::default()
        },
        ..SyncConfig::default()
    };

    // Status reflects OpenDAL remote_url & branch
    let home_a = tmp.path().join("rep_a");
    let st_init = SyncStatus::from_config(&home_a, &sync_cfg);
    assert_eq!(st_init.backend, "opendal");
    assert!(st_init.remote_url.starts_with("fs://"));
    assert_eq!(st_init.branch, "fs");

    let store_a = Arc::new(Store::open(&home_a)?);
    // Expected key fingerprint verification fails closed BEFORE constructing remote (zero fs side effects)
    let absent_remote = tmp.path().join("untouched-bucket");
    let mut absent_cfg = sync_cfg.clone();
    absent_cfg.opendal.root = absent_remote.to_string_lossy().to_string().into();
    let mismatch_err = SyncEngine::new(store_a.clone(), absent_cfg.clone())
        .with_expected_key_fingerprint(Some("0000000000000000".into()))
        .sync_once(true)
        .unwrap_err();
    assert!(mismatch_err.to_string().contains("key fingerprint mismatch"));
    assert!(
        !absent_remote.exists(),
        "fingerprint mismatch must not create remote fs directory or .tmp"
    );
    let empty_fp_err = SyncEngine::new(store_a.clone(), absent_cfg.clone())
        .with_expected_key_fingerprint(Some("   ".into()))
        .sync_once(true)
        .unwrap_err();
    assert!(empty_fp_err.to_string().contains("key fingerprint mismatch"));
    assert!(!absent_remote.exists());
    // Remote compaction also validates cipher & expected_key_fingerprint before touching remote
    let compact_fp_err = SyncEngine::new(store_a.clone(), absent_cfg)
        .with_expected_key_fingerprint(Some("0000000000000000".into()))
        .compact_once(false, false)
        .unwrap_err();
    assert!(compact_fp_err.to_string().contains("key fingerprint mismatch"));
    assert!(!absent_remote.exists());
    // SyncEngine::from_live_snapshot uses the store's live atomic config snapshot
    let mut live_snap_cfg = kernel_core::config::Config::default();
    live_snap_cfg.sync = sync_cfg.clone();
    live_snap_cfg.save(&home_a)?;
    let snap_fp_err = SyncEngine::from_live_snapshot(store_a.clone())?
        .with_expected_key_fingerprint(Some("0000000000000000".into()))
        .sync_once(true)
        .unwrap_err();
    assert!(snap_fp_err.to_string().contains("key fingerprint mismatch"));

    let eng_a = SyncEngine::new(store_a.clone(), sync_cfg.clone())
        .with_expected_key_fingerprint(Some(kernel_sync::crypto::key_fingerprint(&key)));

    // 0) Initial sync on empty store initializes remote meta/manifest.json cleanly
    let r0 = eng_a.sync_once(true)?;
    assert_eq!(r0.pushed_segments, 0);
    assert!(r0.remote_head.is_some());
    assert!(bucket_dir.join("meta/manifest.json").is_file());
    // Scheduled sync with zero new ops short-circuits via probe_remote_head
    let r0_noop = eng_a.sync_once(false)?;
    assert!(r0_noop.noop);
    // Forced sync with existing manifest & zero new uploads hits NothingToPush
    let r0_force_empty = eng_a.sync_once(true)?;
    assert!(!r0_force_empty.noop);
    assert_eq!(r0_force_empty.pushed_segments, 0);

    // 1) Replica A writes a memory + workstream and syncs encrypted OpLog segments to OpenDAL
    upsert_memory(
        &store_a,
        "mem_corp_1",
        "corp_arch_rule",
        "Corp Internal Rule",
        "Never push internal corp context to GitHub.",
        None,
    );
    // Place stray files/nested paths under ops/ to cover directory/non-segment filtering
    fs::create_dir_all(bucket_dir.join("ops/rep_stray/nested"))?;
    fs::write(bucket_dir.join("ops/rep_stray/notes.txt"), b"ignore")?;
    fs::write(bucket_dir.join("ops/root_stray.txt"), b"ignore")?;

    let r1 = eng_a.sync_once(false)?;
    assert!(!r1.noop);
    assert_eq!(r1.pushed_segments, 1);

    // Push a second segment from Replica A so segment list sorting compares >=2 entries
    upsert_memory(
        &store_a,
        "mem_corp_2",
        "corp_arch_rule_2",
        "Corp Second Rule",
        "Second segment for deterministic multi-segment sorting.",
        None,
    );
    let r2 = eng_a.sync_once(false)?;
    assert_eq!(r2.pushed_segments, 1);

    // Verify encrypted wire files start with KENC01\0\0 (never plaintext)
    let rep_a_id = store_a.replica().replica_id;
    let rep_a_ops_dir = bucket_dir.join("ops").join(&rep_a_id);
    let enc_files: Vec<_> = fs::read_dir(&rep_a_ops_dir)?
        .filter_map(|e| e.ok())
        .collect();
    assert_eq!(enc_files.len(), 2);
    let wire = fs::read(enc_files[0].path())?;
    assert_eq!(&wire[..8], b"KENC01\0\0");

    // 2) Replica B with shared sync.key pulls & decrypts from OpenDAL without Git
    let home_b = tmp.path().join("rep_b");
    let store_b = Arc::new(Store::open(&home_b)?);
    let eng_b = SyncEngine::new(store_b.clone(), sync_cfg.clone());
    let rb = eng_b.sync_once(false)?;
    assert_eq!(rb.pulled_segments, 2);
    assert!(rb.ops_applied >= 2);
    let mem_b = store_b
        .get_memory("corp_arch_rule")?
        .expect("replicated memory on replica B");
    assert_eq!(mem_b.title, "Corp Internal Rule");

    // Unsupported sync.backend fails cleanly
    let mut bad_backend_cfg = sync_cfg.clone();
    bad_backend_cfg.backend = "ftp".into();
    assert!(SyncEngine::new(store_a.clone(), bad_backend_cfg)
        .sync_once(true)
        .unwrap_err()
        .to_string()
        .contains("unsupported sync backend"));

    // 3) Direct ControlPlaneRemote trait uncached methods, error paths, and size/extension guards
    let direct_remote = OpenDalControlPlaneRemote::from_store(&store_a, &sync_cfg)?;
    assert!(direct_remote.remote_url().starts_with("fs://"));
    assert_eq!(direct_remote.branch(), "fs");
    assert!(direct_remote.read_manifest()?.is_some());
    assert_eq!(direct_remote.list_segments()?.len(), 2);
    assert!(direct_remote.read_segment("bad/path").is_err());
    assert!(direct_remote.read_segment("ops/rep_x/missing.seg.zst").is_err());

    let dummy_manifest = SyncManifest {
        protocol_v: SYNC_PROTOCOL_VERSION,
        min_cli_version: None,
        cipher: "xchacha20poly1305".into(),
        key_fingerprint: Some("fp".into()),
        latest_snapshot: None,
        manifest_epoch: 0,
        created_at: now_utc_rfc3339(),
    };
    assert!(direct_remote
        .push_segments(
            &dummy_manifest,
            &[PendingUpload {
                replica_id: "rep_x".into(),
                remote_filename: "evil.txt".into(),
                bytes: vec![1, 2, 3],
            }],
            "msg",
        )
        .is_err());

    let mut tiny_limit_cfg = sync_cfg.clone();
    tiny_limit_cfg.git.max_segment_mb = 1;
    let tiny_remote = OpenDalControlPlaneRemote::from_store(&store_a, &tiny_limit_cfg)?;
    let mut huge_enc = vec![0u8; 2 * 1024 * 1024];
    huge_enc[..8].copy_from_slice(kernel_core::protocol::ENC_MAGIC);
    assert!(tiny_remote
        .push_segments(
            &dummy_manifest,
            &[PendingUpload {
                replica_id: "rep_x".into(),
                remote_filename: "000001-0123456789abcdef.seg.zst.enc".into(),
                bytes: huge_enc,
            }],
            "msg",
        )
        .is_err());

    // Directory collision on meta/manifest.json & file collision on ops trigger non-NotFound I/O errors
    let broken_bucket = tmp.path().join("broken-bucket");
    fs::create_dir_all(broken_bucket.join("meta/manifest.json"))?;
    fs::write(broken_bucket.join("ops"), b"not-a-dir")?;
    let mut broken_cfg = sync_cfg.clone();
    broken_cfg.opendal.root = broken_bucket.to_string_lossy().to_string().into();
    let broken_remote = OpenDalControlPlaneRemote::from_store(&store_a, &broken_cfg)?;
    assert!(broken_remote.read_manifest().is_err());
    let _ = broken_remote.list_segments();

    let unwritable_bucket = tmp.path().join("unwritable-bucket");
    fs::create_dir_all(unwritable_bucket.join("meta"))?;
    fs::write(
        unwritable_bucket.join("meta/manifest.json"),
        serde_json::to_vec(&dummy_manifest)?,
    )?;
    let mut unwritable_cfg = sync_cfg.clone();
    unwritable_cfg.opendal.root = unwritable_bucket.to_string_lossy().to_string().into();
    let unwritable_remote = OpenDalControlPlaneRemote::from_store(&store_a, &unwritable_cfg)?;
    let _ = unwritable_remote.fetch_and_reset()?;
    fs::write(unwritable_bucket.join("ops"), b"file-blocks-ops-dir")?;
    let mut unwritable_enc = kernel_core::protocol::ENC_MAGIC.to_vec();
    unwritable_enc.extend_from_slice(&[1, 2, 3]);
    assert!(unwritable_remote
        .push_segments(
            &dummy_manifest,
            &[PendingUpload {
                replica_id: "rep_x".into(),
                remote_filename: "000001-0123456789abcdef.seg.zst.enc".into(),
                bytes: unwritable_enc,
            }],
            "push",
        )
        .is_err());

    // 4) Provider & credential builder coverage (mount_name inheritance, s3/r2, fs errors, unknown)
    let mut full_cfg = Config::default();
    let mut creds = CredentialsFile::default();

    // Missing mount_name fails cleanly
    let mut bad_mount = sync_cfg.clone();
    bad_mount.opendal.mount_name = "missing_mount".into();
    assert!(OpenDalControlPlaneRemote::from_configs(&full_cfg, &creds, &bad_mount).is_err());

    // Empty fs root fails cleanly
    let mut bad_fs = sync_cfg.clone();
    bad_fs.opendal.root = String::new().into();
    assert!(OpenDalControlPlaneRemote::from_configs(&full_cfg, &creds, &bad_fs).is_err());

    // Unsupported provider fails cleanly
    let mut bad_prov = sync_cfg.clone();
    bad_prov.opendal.provider = "ftp".into();
    assert!(OpenDalControlPlaneRemote::from_configs(&full_cfg, &creds, &bad_prov).is_err());

    // S3-compatible via mount_name + credentials.toml (configured env, cred_val, virtual_host_style, disable_write_with_if_match, missing creds)
    full_cfg.mounts.insert(
        "work_store".into(),
        MountConfig {
            backend: "s3".into(),
            bucket: "demo-work-storage".into(),
            region: "us-east-1".into(),
            access_mode: "read_write".into(),
            access_key_id_env: "CF_TEST_S3_AK_ENV".into(),
            virtual_host_style: true,
            disable_write_with_if_match: true,
            ..MountConfig::default()
        },
    );
    let mut mount_sync = SyncConfig::default();
    mount_sync.enabled = true;
    mount_sync.backend = "opendal".into();
    mount_sync.opendal.mount_name = "work_store".into();
    mount_sync.opendal.root = "control-plane".into();
    // Missing creds -> error
    assert!(OpenDalControlPlaneRemote::from_configs(&full_cfg, &creds, &mount_sync).is_err());

    // Configured env + cred_val + cred endpoint
    std::env::set_var("CF_TEST_S3_AK_ENV", "ak-from-env");
    creds.mounts.insert(
        "work_store".into(),
        MountCredentials {
            access_key_id: String::new(),
            secret_access_key: "sk-from-creds".into(),
            region: "us-east-1".into(),
            endpoint: "https://storage.example.com".into(),
        },
    );
    let mount_remote = OpenDalControlPlaneRemote::from_configs(&full_cfg, &creds, &mount_sync)?;
    assert_eq!(
        mount_remote.remote_url(),
        "s3://demo-work-storage/control-plane"
    );
    assert_eq!(mount_remote.branch(), "work_store");
    std::env::remove_var("CF_TEST_S3_AK_ENV");

    // S3 via cred access_key_id + explicit endpoint
    creds.mounts.get_mut("work_store").unwrap().access_key_id = "ak-cred".into();
    assert!(OpenDalControlPlaneRemote::from_configs(&full_cfg, &creds, &mount_sync).is_ok());
    let mut s3_explicit_ep = mount_sync.clone();
    s3_explicit_ep.opendal.endpoint = "https://s3.example.com".into();
    assert!(OpenDalControlPlaneRemote::from_configs(&full_cfg, &creds, &s3_explicit_ep).is_ok());

    // Direct S3/R2 (missing creds error + fallback env + with & without endpoint + flags)
    let mut s3_sync = SyncConfig::default();
    s3_sync.enabled = true;
    s3_sync.backend = "opendal".into();
    s3_sync.opendal.provider = "s3".into();
    s3_sync.opendal.bucket = "s3-bkt".into();
    assert!(OpenDalControlPlaneRemote::from_configs(&full_cfg, &creds, &s3_sync).is_err());
    std::env::set_var("AWS_ACCESS_KEY_ID", "aws-ak");
    std::env::set_var("AWS_SECRET_ACCESS_KEY", "aws-sk");
    assert!(OpenDalControlPlaneRemote::from_configs(&full_cfg, &creds, &s3_sync).is_ok());
    s3_sync.opendal.provider = "r2".into();
    s3_sync.opendal.endpoint = "https://r2.example.com".into();
    s3_sync.opendal.virtual_host_style = true;
    s3_sync.opendal.disable_write_with_if_match = true;
    assert!(OpenDalControlPlaneRemote::from_configs(&full_cfg, &creds, &s3_sync).is_ok());
    std::env::remove_var("AWS_ACCESS_KEY_ID");
    std::env::remove_var("AWS_SECRET_ACCESS_KEY");

    Ok(())
}

#[test]
fn wave2e_sync_engine_and_opendal_shutdown_cancellation() -> Result<()> {
    use kernel_sync::opendal_remote::OpenDalControlPlaneRemote;
    let tmp = tempfile::tempdir()?;
    let remote_dir = tmp.path().join("remote-shutdown");
    fs::create_dir_all(&remote_dir)?;
    let home_dir = tmp.path().join("home-shutdown");
    let store = Arc::new(Store::open(&home_dir)?);
    let mut cfg = SyncConfig::default();
    cfg.enabled = true;
    cfg.backend = "opendal".into();
    cfg.key_file = shared_test_key_path(&remote_dir).into();
    cfg.opendal.provider = "fs".into();
    cfg.opendal.root = remote_dir.to_string_lossy().to_string().into();

    let (tx, rx) = tokio::sync::watch::channel(false);

    // Non-signaled shutdown channel allows normal remote fetch & sync
    let active_remote = OpenDalControlPlaneRemote::from_store(&store, &cfg)?
        .with_shutdown(Some(rx.clone()));
    assert!(active_remote.fetch_and_reset()?.is_none());

    // Signaling shutdown cancels OpenDAL remote ops, SyncEngine::sync_once, and compact_once immediately
    tx.send(true).unwrap();
    let err_remote = active_remote
        .fetch_and_reset()
        .expect_err("signaled shutdown must cancel OpenDAL run_async");
    assert!(err_remote.to_string().contains("cancelled by daemon shutdown"));

    let engine = SyncEngine::new(Arc::clone(&store), cfg.clone()).with_shutdown(rx);
    let err_sync = engine
        .sync_once(true)
        .expect_err("signaled shutdown must abort sync_once");
    assert!(err_sync.to_string().contains("cancelled by daemon shutdown"));

    let err_compact = engine
        .compact_once(false, false)
        .expect_err("signaled shutdown must abort compact_once");
    assert!(err_compact.to_string().contains("cancelled by daemon shutdown"));

    // P1-02 Git remote shutdown cancellation: normal run with rx=false, immediate cancel with rx=true,
    // and mid-flight child process kill when shutdown fires during a blocking git command!
    use kernel_sync::git_remote::GitControlPlaneRemote;
    let bare_repo = tmp.path().join("bare-shutdown.git");
    assert!(std::process::Command::new("git")
        .args(["init", "--bare", bare_repo.to_str().unwrap()])
        .status()?
        .success());
    let git_home = tmp.path().join("home-git-shutdown");
    let _git_store = Store::open(&git_home)?;
    let git_cfg = GitSyncConfig {
        url: bare_repo.to_string_lossy().to_string(),
        branch: "main".into(),
        max_segment_mb: 16,
        ..GitSyncConfig::default()
    };
    let (gtx, grx) = tokio::sync::watch::channel(false);
    let git_remote = GitControlPlaneRemote::new(&git_home, git_cfg.clone())?
        .with_shutdown(Some(grx.clone()));
    assert!(git_remote.fetch_and_reset()?.is_none());

    // Pre-signaled shutdown aborts immediately
    gtx.send(true).unwrap();
    let err_git_pre = git_remote
        .fetch_and_reset()
        .expect_err("signaled shutdown must cancel Git remote");
    assert!(err_git_pre.to_string().contains("cancelled by daemon shutdown"));

    // Mid-flight shutdown kills BOTH git AND descendant helpers holding inherited pipe FDs!
    // Seed 1 real commit on bare_repo/main so `git fetch` genuinely invokes upload-pack.
    let seed_repo = tmp.path().join("seed-repo");
    fs::create_dir_all(&seed_repo)?;
    assert!(std::process::Command::new("git")
        .current_dir(&seed_repo)
        .args(["init", "-b", "main"])
        .status()?
        .success());
    fs::write(seed_repo.join("README.md"), "seed\n")?;
    assert!(std::process::Command::new("git")
        .current_dir(&seed_repo)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "add", "README.md"])
        .status()?
        .success());
    assert!(std::process::Command::new("git")
        .current_dir(&seed_repo)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-m", "init"])
        .status()?
        .success());
    assert!(std::process::Command::new("git")
        .current_dir(&seed_repo)
        .args(["push", bare_repo.to_str().unwrap(), "HEAD:main"])
        .status()?
        .success());

    let (mid_tx, mid_rx) = tokio::sync::watch::channel(false);
    let marker_path = tmp.path().join("upload-pack-entered.marker");
    let slow_script = tmp.path().join("slow-upload-pack.sh");
    fs::write(
        &slow_script,
        format!(
            "#!/bin/sh\necho entered > \"{}\"\n(sleep 15) &\nwait\n",
            marker_path.display()
        ),
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&slow_script, fs::Permissions::from_mode(0o755))?;
    }
    let slow_home = tmp.path().join("home-git-slow");
    let _slow_store = Store::open(&slow_home)?;
    let slow_remote = GitControlPlaneRemote::new(&slow_home, git_cfg)?
        .with_shutdown(Some(mid_rx));
    let _ = slow_remote.fetch_and_reset()?;
    assert!(std::process::Command::new("git")
        .current_dir(slow_remote.mirror_dir())
        .args(["config", "remote.origin.uploadpack", slow_script.to_str().unwrap()])
        .status()?
        .success());
    let marker_wait = marker_path.clone();
    let signal_thread = std::thread::spawn(move || {
        for _ in 0..100 {
            if marker_wait.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let _ = mid_tx.send(true);
    });
    let t0 = std::time::Instant::now();
    let err_mid = slow_remote
        .fetch_and_reset()
        .expect_err("mid-flight shutdown must kill blocking git + descendant pipe holder");
    let elapsed = t0.elapsed();
    let _ = signal_thread.join();
    assert!(marker_path.exists(), "git fetch must actually enter slow-upload-pack.sh");
    assert!(err_mid.to_string().contains("cancelled by daemon shutdown"));
    assert!(elapsed.as_secs() < 5, "git kill hung on descendant pipe: {elapsed:?}");

    Ok(())
}
