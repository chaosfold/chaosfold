use crate::sync_harness::{ensure_test_sync_key, git_sync_cfg, init_bare_repo};
use kernel_core::config::{Config, CredentialsFile, SyncConfig, SyncEncryptionMode};
use kernel_core::limits::{zstd_encode_bounded, MAX_RAW_SNAPSHOT_CHUNK_BYTES};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::upgrade::{
    find_upgrade_required_error, StorageCapabilitiesSnapshot, UpgradeLayer, UpgradeSource,
};
use kernel_store::Store;
use kernel_sync::crypto::SyncCipher;
use kernel_sync::{
    active_upgrade_pause_for_config, active_upgrade_pause_for_store, load_cursor_state,
    record_upgrade_pause, save_cursor_state, sync_storage_capabilities, SyncEngine,
};
use serde_json::json;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use tempfile::tempdir;

fn opendal_fs_sync_cfg(home: &Path, remote_root: &Path) -> Config {
    ensure_test_sync_key(home);
    let mut cfg = Config::default();
    cfg.sync = SyncConfig {
        enabled: true,
        backend: "opendal".into(),
        interval_secs: 60,
        encryption: SyncEncryptionMode::XChaCha20Poly1305,
        key_file: "sync.key".into(),
        ..SyncConfig::default()
    };
    cfg.sync.opendal.provider = "fs".into();
    cfg.sync.opendal.root = remote_root.to_string_lossy().to_string().into();
    cfg.save(home).unwrap();
    cfg
}

#[test]
fn wave_a_opendal_future_sync_protocol_and_snapshot_and_oplog_pause_remote_while_local_stays_usable() {
    let tmp = tempdir().unwrap();
    let home = tmp.path().join("home");
    let remote = tmp.path().join("remote");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(remote.join("meta")).unwrap();
    let cfg = opendal_fs_sync_cfg(&home, &remote);
    let creds = CredentialsFile::default();
    let store = Arc::new(Store::open(&home).unwrap());

    // 1. Future SyncManifest (protocol_v=6) with breaking field shape + valid min_cli_version
    fs::write(
        remote.join("meta/manifest.json"),
        serde_json::to_vec_pretty(&json!({
            "protocol_v": 6,
            "min_cli_version": "0.4.0",
            "cipher": 12345,
            "manifest_epoch": "not-a-number"
        }))
        .unwrap(),
    )
    .unwrap();
    let err = SyncEngine::from_live_snapshot(store.clone())
        .unwrap()
        .sync_once(true)
        .unwrap_err();
    let upg = find_upgrade_required_error(err.as_ref()).expect("SyncProtocol UpgradeRequired");
    assert_eq!(upg.info.layer, UpgradeLayer::SyncProtocol);
    assert_eq!(upg.info.source, UpgradeSource::Remote);
    assert_eq!(upg.info.observed_v, 6);
    assert_eq!(upg.info.min_cli_version.as_deref(), Some("0.4.0"));
    assert_eq!(upg.info.space_id.as_deref(), Some("default"));

    // Pause is recorded and bound to this target; local offline writes STILL work cleanly!
    let pause = active_upgrade_pause_for_store(&store).expect("active target-bound pause");
    assert_eq!(pause.info.layer, UpgradeLayer::SyncProtocol);
    assert!(!pause.reprobe_pending);
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TimelineAppend {
                id: "tml_offline_ok".into(),
                timestamp: "2026-01-15T00:00:00Z".into(),
                workstream_id: None,
                todo_id: None,
                kind: "note".into(),
                summary: "offline write during remote upgrade pause".into(),
                details: String::new(),
                files: vec![],
                commit_sha: String::new(),
                metadata: json!({}),
            }],
        )
        .unwrap();

    // Target change invalidates the old target-bound pause automatically
    let mut other_cfg = cfg.clone();
    other_cfg.sync.opendal.root = tmp.path().join("other-remote").to_string_lossy().to_string().into();
    assert!(active_upgrade_pause_for_config(&home, &other_cfg, &creds).is_none());

    // 2. Future AEAD-encrypted SnapshotManifest (format_v=5 with breaking chunks type)
    let cipher = SyncCipher::XChaCha20Poly1305([0x42u8; 32]);
    let snap_id = "snap-future-v5-remote";
    let epoch = 2u64;
    let plain_mname = cipher.plain_snapshot_manifest_name(epoch, snap_id).unwrap();
    let remote_mname = cipher.remote_snapshot_manifest_name(epoch, snap_id).unwrap();
    let snap_aad = format!("snapshots/manifests/{plain_mname}");
    let future_snap_wire = cipher
        .encode_segment(
            &snap_aad,
            br#"{"snapshot_id":"snap-future-v5-remote","format_v":5,"min_cli_version":"0.3.0","chunks":"future-shape"}"#,
        )
        .unwrap();
    fs::create_dir_all(remote.join("snapshots/manifests")).unwrap();
    fs::write(remote.join("snapshots/manifests").join(&remote_mname), &future_snap_wire).unwrap();
    fs::write(
        remote.join("meta/manifest.json"),
        serde_json::to_vec_pretty(&json!({
            "protocol_v": 5,
            "cipher": cipher.name(),
            "key_fingerprint": cipher.key_fingerprint(),
            "latest_snapshot": snap_id,
            "manifest_epoch": epoch,
            "created_at": "2026-01-15T00:00:00Z"
        }))
        .unwrap(),
    )
    .unwrap();
    let snap_err = SyncEngine::from_live_snapshot(store.clone())
        .unwrap()
        .sync_once(true)
        .unwrap_err();
    let snap_upg = find_upgrade_required_error(snap_err.as_ref()).expect("Snapshot UpgradeRequired");
    assert_eq!(snap_upg.info.layer, UpgradeLayer::Snapshot);
    assert_eq!(snap_upg.info.source, UpgradeSource::Remote);
    assert_eq!(snap_upg.info.observed_v, 5);
    assert_eq!(snap_upg.info.min_cli_version.as_deref(), Some("0.3.0"));

    // 3. Future encrypted remote OpLog segment (schema_v=3)
    fs::write(
        remote.join("meta/manifest.json"),
        serde_json::to_vec_pretty(&json!({
            "protocol_v": 5,
            "cipher": cipher.name(),
            "key_fingerprint": cipher.key_fingerprint(),
            "latest_snapshot": null,
            "manifest_epoch": 1,
            "created_at": "2026-01-15T00:00:00Z"
        }))
        .unwrap(),
    )
    .unwrap();
    let v3_zst = zstd_encode_bounded(
        br#"{"op_id":"op_rem_v3","schema_v":3,"payload":{"FutureOp":{}}}"#,
        MAX_RAW_SNAPSHOT_CHUNK_BYTES,
        3,
        "rem-v3",
    )
    .unwrap();
    let h16 = &blake3::hash(&v3_zst).to_hex().to_string()[..16];
    let local_seg_name = format!("000001-{h16}.seg.zst");
    let remote_seg_name = cipher.remote_filename(&local_seg_name);
    let seg_aad = format!("ops/rep_future_peer/{local_seg_name}");
    let seg_wire = cipher.encode_segment(&seg_aad, &v3_zst).unwrap();
    fs::create_dir_all(remote.join("ops/rep_future_peer")).unwrap();
    fs::write(
        remote.join("ops/rep_future_peer").join(&remote_seg_name),
        &seg_wire,
    )
    .unwrap();
    let op_err = SyncEngine::from_live_snapshot(store.clone())
        .unwrap()
        .sync_once(true)
        .unwrap_err();
    let op_upg = find_upgrade_required_error(op_err.as_ref()).expect("Oplog UpgradeRequired");
    assert_eq!(op_upg.info.layer, UpgradeLayer::Oplog);
    assert_eq!(op_upg.info.source, UpgradeSource::Remote);
    assert_eq!(op_upg.info.observed_v, 3);
}

#[test]
fn wave_a_git_remote_future_protocol_and_reprobe_pending_capability_membership_and_recovery() {
    let tmp = tempdir().unwrap();
    let bare = tmp.path().join("remote.git");
    init_bare_repo(&bare);

    // Seed a bare repo branch with a future protocol_v=7 manifest
    let work = tmp.path().join("seed_work");
    fs::create_dir_all(work.join("meta")).unwrap();
    fs::write(
        work.join("meta/manifest.json"),
        r#"{"protocol_v":7,"min_cli_version":"0.5.0","cipher":{"future":true}}"#,
    )
    .unwrap();
    let run_git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&work)
            .env("GIT_AUTHOR_NAME", "Demo")
            .env("GIT_AUTHOR_EMAIL", "demo@example.com")
            .env("GIT_COMMITTER_NAME", "Demo")
            .env("GIT_COMMITTER_EMAIL", "demo@example.com")
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {:?} failed: {}", args, String::from_utf8_lossy(&out.stderr));
    };
    run_git(&["init", "-q", "-b", "main"]);
    run_git(&["add", "."]);
    run_git(&["commit", "-q", "-m", "seed future protocol"]);
    run_git(&["remote", "add", "origin", &bare.to_string_lossy()]);
    run_git(&["push", "-q", "origin", "main"]);

    let home = tmp.path().join("git_home");
    fs::create_dir_all(&home).unwrap();
    let mut cfg = Config::default();
    cfg.sync = git_sync_cfg(&bare);
    cfg.save(&home).unwrap();
    let store = Arc::new(Store::open(&home).unwrap());

    let err = SyncEngine::from_live_snapshot(store.clone())
        .unwrap()
        .sync_once(true)
        .unwrap_err();
    let upg = find_upgrade_required_error(err.as_ref()).expect("git SyncProtocol UpgradeRequired");
    assert_eq!(upg.info.layer, UpgradeLayer::SyncProtocol);
    assert_eq!(upg.info.observed_v, 7);
    assert_eq!(upg.info.min_cli_version.as_deref(), Some("0.5.0"));

    // Verify sparse capability membership in active_upgrade_pause (supports [4, 7] does NOT support 5!)
    let cursor = load_cursor_state(&home);
    let pause_raw = cursor.upgrade_pause.as_ref().expect("persisted pause");
    let sparse_without_7 = StorageCapabilitiesSnapshot {
        readable_snapshots: vec![4],
        writable_snapshots: vec![4],
        readable_oplogs: vec![2],
        writable_oplogs: vec![2],
        readable_wal_batches: vec![1],
        supported_sync_protocols: vec![5, 8],
        sqlite_schema_version: 31,
    };
    let still_paused = cursor
        .active_upgrade_pause(
            &pause_raw.target_digest,
            pause_raw.key_fingerprint.as_deref(),
            &sparse_without_7,
        )
        .unwrap();
    assert!(!still_paused.reprobe_pending, "sparse [5, 8] must NOT match observed_v=7");

    let sparse_with_7 = StorageCapabilitiesSnapshot {
        supported_sync_protocols: vec![5, 7],
        ..sparse_without_7
    };
    let pending = cursor
        .active_upgrade_pause(
            &pause_raw.target_digest,
            pause_raw.key_fingerprint.as_deref(),
            &sparse_with_7,
        )
        .unwrap();
    assert!(pending.reprobe_pending, "membership match sets reprobe_pending=true without clearing");

    // Verify ReprobePending recovery on a live OpenDAL remote:
    // 1. Sync cleanly to establish verified cursor & remote_head.
    let home2 = tmp.path().join("reprobe_home");
    let remote2 = tmp.path().join("reprobe_remote");
    fs::create_dir_all(&home2).unwrap();
    fs::create_dir_all(&remote2).unwrap();
    let cfg2 = opendal_fs_sync_cfg(&home2, &remote2);
    let store2 = Arc::new(Store::open(&home2).unwrap());
    SyncEngine::from_live_snapshot(store2.clone())
        .unwrap()
        .sync_once(true)
        .unwrap();

    // 2. Simulate persisted pause whose layer/version is now supported by this binary (v4 snapshot)
    let digest2 = SyncEngine::sync_target_digest(&cfg2, &CredentialsFile::default());
    let key_fp2 = kernel_sync::crypto::resolved_key_fingerprint_status(&home2, &cfg2.sync);
    let mut cur2 = load_cursor_state(&home2);
    assert!(cur2.receipt_verified);
    record_upgrade_pause(
        &home2,
        digest2,
        key_fp2,
        kernel_core::upgrade::UpgradeRequiredInfo::new(
            UpgradeLayer::Snapshot,
            UpgradeSource::Remote,
            4,
            vec![3],
            None,
        ),
    )
    .unwrap();
    let p2 = active_upgrade_pause_for_store(&store2).expect("reprobe_pending pause");
    assert!(p2.reprobe_pending);
    assert!(sync_storage_capabilities().supports_read(UpgradeLayer::Snapshot, 4));

    // 3. Non-force sync_once(false) MUST bypass no-op fast path, verify remote live, and clear pause!
    let rep = SyncEngine::from_live_snapshot(store2.clone())
        .unwrap()
        .sync_once(false)
        .unwrap();
    assert!(!rep.noop, "reprobe_pending must bypass no-op fast path");
    assert!(active_upgrade_pause_for_store(&store2).is_none());
    cur2 = load_cursor_state(&home2);
    assert!(cur2.upgrade_pause.is_none());
    save_cursor_state(&home2, &cur2).unwrap();

    // Exercise protocol version checks, manifest parser errors, disabled-sync pause lookup,
    // and sync types serde/method contracts.
    assert!(kernel_sync::transport::check_sync_protocol_version(5, None).is_ok());
    let leg_proto = kernel_sync::transport::check_sync_protocol_version(4, None).unwrap_err();
    assert!(find_upgrade_required_error(leg_proto.as_ref()).is_none());
    assert!(kernel_sync::transport::parse_sync_manifest_checked(b"not-json").is_err());
    let leg_manifest = kernel_sync::transport::parse_sync_manifest_checked(
        br#"{"protocol_v":4,"cipher":"xchacha20poly1305","created_at":"2026-01-15T00:00:00Z"}"#,
    )
    .unwrap_err();
    assert!(find_upgrade_required_error(leg_manifest.as_ref()).is_none());
    let ok_manifest = kernel_sync::transport::parse_sync_manifest_checked(
        br#"{"protocol_v":5,"cipher":"xchacha20poly1305","created_at":"2026-01-15T00:00:00Z"}"#,
    )
    .unwrap();
    assert_eq!(ok_manifest.protocol_v, 5);

    let disabled_cfg = Config::default();
    assert!(
        kernel_sync::active_upgrade_pause_for_config(
            &home2,
            &disabled_cfg,
            &CredentialsFile::default()
        )
        .is_none()
    );
    assert_eq!(p2, p2.clone());
    assert!(format!("{p2:?}").contains("SyncUpgradePauseState"));

    let st_full = kernel_sync::SyncStatus::from_full_config(&home2, &cfg2);
    let st_cfg = kernel_sync::SyncStatus::from_config(&home2, &cfg2.sync);
    let st_rt: kernel_sync::SyncStatus =
        serde_json::from_str(&serde_json::to_string(&st_full).unwrap()).unwrap();
    assert_eq!(st_rt.backend, st_cfg.backend);
    let rep_rt: kernel_sync::SyncReport =
        serde_json::from_str(&serde_json::to_string(&rep).unwrap()).unwrap();
    assert_eq!(rep_rt.noop, rep.noop);
    let comp_def = kernel_sync::CompactReport::default();
    let comp_rt: kernel_sync::CompactReport =
        serde_json::from_str(&serde_json::to_string(&comp_def).unwrap()).unwrap();
    assert_eq!(comp_rt.snapshot_id, comp_def.snapshot_id);
    let receipt = rep.publication_receipt.as_ref().expect("publication receipt");
    assert!(receipt.covers_all_segments(&[]));
    let dummy_snap = kernel_store::SnapshotManifest {
        snapshot_id: "snap-missing".into(),
        format_v: 4,
        min_cli_version: None,
        created_at: "2026-01-15T00:00:00Z".into(),
        max_hlc: None,
        covered_frontier: Default::default(),
        covered_segment_names: Default::default(),
        chunks: Vec::new(),
        table_counts: Default::default(),
        retention: Default::default(),
    };
    assert!(!receipt.covers_local_snapshot(&dummy_snap));
}
