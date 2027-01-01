use anyhow::Result;
use kernel_core::config::{SyncConfig, SyncEncryptionMode};
use kernel_core::models::now_utc_rfc3339;
use kernel_store::Store;
use kernel_sync::transport::{
    CompactionPushOutcome, ControlPlaneRemote, PendingUpload, PushOutcome, SnapshotUpload,
    SyncManifest,
};
use kernel_sync::SyncEngine;
use std::fs;
use std::sync::Arc;

use crate::mock_s3_server::{http_now, http_past_secs, ConcurrentMockS3, MockObj};
use crate::sync_harness::*;

#[test]
fn opendal_fs_hardening_atomic_writes_tmp_filtering_and_mountpoint_guards() -> Result<()> {
    use kernel_core::config::{Config, CredentialsFile};
    use kernel_sync::opendal_remote::OpenDalControlPlaneRemote;

    let tmp = tempfile::tempdir()?;
    let guarded_root = tmp.path().join("guarded-cp");

    // 1. OpenDalControlPlaneRemote fails closed on missing sentinel BEFORE creating root
    let mut bad_cfg = SyncConfig::default();
    bad_cfg.enabled = true;
    bad_cfg.backend = "opendal".into();
    bad_cfg.opendal.provider = "fs".into();
    bad_cfg.opendal.root = guarded_root.to_string_lossy().to_string().into();
    bad_cfg.opendal.mount_sentinel = ".root-sentinel".into();
    assert!(OpenDalControlPlaneRemote::from_configs(
        &Config::default(),
        &CredentialsFile::default(),
        &bad_cfg,
    )
    .is_err());
    assert!(!guarded_root.exists());

    fs::create_dir_all(&guarded_root)?;
    fs::write(guarded_root.join(".root-sentinel"), b"ok")?;

    // 2. Atomic writes via .tmp + strict .tmp/ filtering in list_entries_recursive / list_segments / list_snapshot_chunks
    let home = tmp.path().join("home-fs");
    let store = Arc::new(Store::open(&home)?);
    ensure_test_sync_key(&home);
    let mut cfg = SyncConfig::default();
    cfg.enabled = true;
    cfg.backend = "opendal".into();
    cfg.opendal.provider = "fs".into();
    cfg.opendal.root = guarded_root.to_string_lossy().to_string().into();
    cfg.opendal.mount_sentinel = ".root-sentinel".into();
    cfg.opendal.single_writer = true;

    upsert_memory(&store, "m_fs_1", "fs.hardened", "Hardened FS", "Atomic body", None);
    let eng = SyncEngine::new(store.clone(), cfg.clone());
    assert_eq!(eng.sync_once(false)?.pushed_segments, 1);
    assert!(guarded_root.join(".tmp").is_dir());

    // Plant decoy in-flight .tmp files everywhere (root/.tmp, ops/.tmp, ops/<rep>/.tmp, snapshots/chunks/.tmp, snapshots/manifests/.tmp)
    fs::write(guarded_root.join(".tmp/inflight.seg.zst"), b"partial")?;
    fs::create_dir_all(guarded_root.join("ops/.tmp"))?;
    fs::write(guarded_root.join("ops/.tmp/000099-deadbeef.seg.zst"), b"partial")?;
    fs::create_dir_all(guarded_root.join("ops/rep_decoy/.tmp"))?;
    fs::write(guarded_root.join("ops/rep_decoy/.tmp/000099-deadbeef.seg.zst"), b"partial")?;
    fs::create_dir_all(guarded_root.join("snapshots/chunks/.tmp"))?;
    fs::write(guarded_root.join("snapshots/chunks/.tmp/deadbeef.chunk.zst"), b"partial")?;
    fs::create_dir_all(guarded_root.join("snapshots/manifests/.tmp"))?;
    fs::write(guarded_root.join("snapshots/manifests/.tmp/snap-partial.json"), b"partial")?;

    let remote = OpenDalControlPlaneRemote::from_store(&store, &cfg)?;
    let segs = remote.list_segments()?;
    assert_eq!(segs.len(), 1);
    assert!(!segs.iter().any(|s| s.rel_path.contains(".tmp")));
    assert!(remote.list_snapshot_chunks()?.is_empty());

    // Compaction succeeds cleanly without touching or misclassifying any .tmp decoy
    let comp = eng.compact_once(false, true)?;
    assert!(!comp.local_only);
    let chunks = remote.list_snapshot_chunks()?;
    assert!(!chunks.is_empty());
    assert!(!chunks.iter().any(|c| c.contains("deadbeef")));
    assert!(guarded_root.join("snapshots/chunks/.tmp/deadbeef.chunk.zst").is_file());

    Ok(())
}

#[test]
fn opendal_push_compaction_atomic_cas_if_match_if_not_exists_retry_and_grace_gc() -> Result<()> {
    use kernel_core::config::{Config, CredentialsFile, MountCredentials};
    use kernel_sync::opendal_remote::OpenDalControlPlaneRemote;

    let srv = ConcurrentMockS3::start()?;
    let state = Arc::clone(&srv.state);

    let tmp = tempfile::tempdir()?;
    let home_a = tmp.path().join("home-s3-a");
    let mut cfg = SyncConfig::default();
    cfg.enabled = true;
    cfg.backend = "opendal".into();
    cfg.encryption = SyncEncryptionMode::XChaCha20Poly1305;
    cfg.key_file = shared_test_key_path(&home_a).into();
    cfg.compact_gc_grace_secs = 3600;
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
    fs::create_dir_all(&home_a)?;
    full_cfg.save(&home_a)?;
    fs::write(
        home_a.join("credentials.toml"),
        format!(
            "[mounts.s3]\naccess_key_id = \"test-ak\"\nsecret_access_key = \"test-sk\"\nregion = \"us-east-1\"\nendpoint = \"{}\"\n",
            cfg.opendal.endpoint
        ),
    )?;
    let store_a = Arc::new(Store::open(&home_a)?);
    let remote = OpenDalControlPlaneRemote::from_configs(&full_cfg, &creds, &cfg)?;

    // 1. Initial push_segments If-None-Match race -> returns NonFastForward (0 segments pushed)
    let cipher = test_sync_cipher();
    state.lock().unwrap().race_on_manifest_create = true;
    let init_manifest = SyncManifest {
        protocol_v: kernel_sync::transport::SYNC_PROTOCOL_VERSION,
        min_cli_version: None,
        cipher: cipher.name().into(),
        key_fingerprint: cipher.key_fingerprint(),
        latest_snapshot: None,
        manifest_epoch: 1,
        created_at: now_utc_rfc3339(),
    };
    let mut enc_seg_bytes = kernel_core::protocol::ENC_MAGIC.to_vec();
    enc_seg_bytes.extend_from_slice(b"seg-bytes");
    let race_seg_out = remote.push_segments(
        &init_manifest,
        &[PendingUpload {
            replica_id: "rep_a".into(),
            remote_filename: "000001-0123456789abcdef.seg.zst.enc".into(),
            bytes: enc_seg_bytes,
        }],
        "init",
    )?;
    assert_eq!(race_seg_out, PushOutcome::NonFastForward);
    assert!(!state
        .lock()
        .unwrap()
        .objects
        .contains_key("cp/ops/rep_a/000001-0123456789abcdef.seg.zst.enc"));
    assert!(state
        .lock()
        .unwrap()
        .if_none_match_headers
        .iter()
        .any(|h| h == "*"));

    // Reset mock bucket cleanly for initial compaction If-None-Match race + success
    state.lock().unwrap().objects.clear();
    state.lock().unwrap().deleted_keys.clear();

    // 2. Initial push_compaction If-None-Match race (another replica creates manifest before Step 3) -> NonFastForward & ZERO deletions!
    state.lock().unwrap().race_on_manifest_create = true;
    let mut enc_snap_bytes = kernel_core::protocol::ENC_MAGIC.to_vec();
    enc_snap_bytes.extend_from_slice(b"{}");
    let mut enc_chunk_bytes = kernel_core::protocol::ENC_MAGIC.to_vec();
    enc_chunk_bytes.extend_from_slice(b"chunk-init");
    let snap_init = SnapshotUpload {
        snapshot_id: "snap-init".into(),
        remote_manifest_filename: "e1-snap-init.json.enc".into(),
        manifest_bytes: enc_snap_bytes,
        chunks: vec![("e1-snap-init-cinit.chunk.zst.enc".into(), enc_chunk_bytes)],
        active_remote_chunk_filenames: vec!["e1-snap-init-cinit.chunk.zst.enc".into()],
        gc_grace_secs: 0,
        gc_max_epoch: None,
    };
    let mut m_init = init_manifest.clone();
    m_init.latest_snapshot = Some("snap-init".into());
    assert_eq!(
        remote.push_compaction(None, &m_init, &snap_init, &[], "init-race")?,
        CompactionPushOutcome::NonFastForward
    );
    assert!(state.lock().unwrap().deleted_keys.is_empty());

    // Reset and run real SyncEngine compaction #1 on empty S3 remote (succeeds via If-None-Match: *)
    state.lock().unwrap().objects.clear();
    state.lock().unwrap().deleted_keys.clear();
    upsert_memory(&store_a, "m_s3_1", "s3.cas.1", "CAS One", "First body", None);
    let eng_a = SyncEngine::new(store_a.clone(), cfg.clone());
    let comp1 = eng_a.compact_once(false, false)?;
    assert!(!comp1.local_only);
    assert_eq!(comp1.push_retries, 0);
    let snap1_manifest_key = format!("cp/snapshots/manifests/e1-{}.json.enc", comp1.snapshot_id);
    assert!(state.lock().unwrap().objects.contains_key(&snap1_manifest_key));

    // 3. Concurrent compaction race on meta/manifest.json via If-Match!
    // Inject a concurrent replica update BETWEEN Step 2 (snapshot manifest PUT) and Step 3 (meta/manifest.json CAS PUT):
    // Step 3 MUST get HTTP 412 -> ErrorKind::ConditionNotMatch -> NonFastForward WITHOUT deleting the concurrent replica's snapshot/chunks,
    // and SyncEngine MUST automatically retry (push_retries == 1) and succeed on attempt 2!
    upsert_memory(&store_a, "m_s3_2", "s3.cas.2", "CAS Two", "Second body", None);
    let peer_snap_key = "cp/snapshots/manifests/e1-snap-peer-winner.json.enc".to_string();
    let peer_chunk_key = "cp/snapshots/chunks/e1-snap-peer-winner-peerchunk.chunk.zst.enc".to_string();
    {
        let mut st = state.lock().unwrap();
        let peer_sk = peer_snap_key.clone();
        let peer_ck = peer_chunk_key.clone();
        let snap1_id = comp1.snapshot_id.clone();
        let peer_cipher_name = cipher.name().to_string();
        let peer_key_fp = cipher.key_fingerprint();
        st.race_on_snap_manifest_put = Some(Box::new(move |objs, seq| {
            let (lm_http, lm_iso) = http_now();
            // Simulate concurrent replica switching meta/manifest.json to a new ETag while keeping a valid readable snapshot
            *seq += 1;
            let new_etag = format!("\"etag-peer-{}\"", *seq);
            let peer_manifest = SyncManifest {
                protocol_v: kernel_sync::transport::SYNC_PROTOCOL_VERSION,
                min_cli_version: None,
                cipher: peer_cipher_name,
                key_fingerprint: peer_key_fp,
                latest_snapshot: Some(snap1_id),
                manifest_epoch: 1,
                created_at: now_utc_rfc3339(),
            };
            objs.insert(
                "cp/meta/manifest.json".into(),
                MockObj {
                    bytes: serde_json::to_vec(&peer_manifest).unwrap(),
                    etag: new_etag,
                    last_modified_http: lm_http.clone(),
                    last_modified_iso: lm_iso.clone(),
                },
            );
            objs.insert(
                peer_sk,
                MockObj {
                    bytes: b"peer-manifest".to_vec(),
                    etag: "\"etag-pm\"".into(),
                    last_modified_http: lm_http.clone(),
                    last_modified_iso: lm_iso.clone(),
                },
            );
            objs.insert(
                peer_ck,
                MockObj {
                    bytes: b"peer-chunk".to_vec(),
                    etag: "\"etag-pc\"".into(),
                    last_modified_http: lm_http,
                    last_modified_iso: lm_iso,
                },
            );
        }));
    }
    let comp2 = eng_a.compact_once(false, false)?;
    assert_eq!(comp2.push_retries, 1);
    assert!(!state.lock().unwrap().if_match_headers.is_empty());
    // Grace window (3600s) preserved the fresh peer & snap1 artifacts during non-prune compaction!
    assert!(state.lock().unwrap().objects.contains_key(&peer_snap_key));
    assert!(state.lock().unwrap().objects.contains_key(&peer_chunk_key));
    assert!(state.lock().unwrap().objects.contains_key(&snap1_manifest_key));

    // 4. Grace-window selective GC: backdate peer_chunk_key beyond 3600s while keeping peer_snap_key fresh
    {
        let mut st = state.lock().unwrap();
        let (old_http, old_iso) = http_past_secs(7200);
        let obj = st.objects.get_mut(&peer_chunk_key).unwrap();
        obj.last_modified_http = old_http;
        obj.last_modified_iso = old_iso;
    }
    upsert_memory(&store_a, "m_s3_3", "s3.cas.3", "CAS Three", "Third body", None);
    let comp3 = eng_a.compact_once(false, false)?;
    assert_eq!(comp3.push_retries, 0);
    assert!(!state.lock().unwrap().objects.contains_key(&peer_chunk_key));
    assert!(state.lock().unwrap().objects.contains_key(&peer_snap_key));

    // 5. Immediate prune (`prune_now = true` -> `gc_grace_secs = 0`) cleans up superseded manifests & chunks right after CAS succeeds
    let comp4 = eng_a.compact_once(false, true)?;
    assert_eq!(comp4.push_retries, 0);
    assert!(!state.lock().unwrap().objects.contains_key(&peer_snap_key));
    assert!(!state.lock().unwrap().objects.contains_key(&snap1_manifest_key));

    // 6. Non-CAS HTTP 500 error propagation on HEAD & PUT meta/manifest.json (must return Err, NOT NonFastForward, and delete ZERO objects)
    let cur_head = remote.probe_remote_head()?;
    let cur_m = remote.read_manifest()?.unwrap();
    state.lock().unwrap().deleted_keys.clear();
    state.lock().unwrap().fail_put_manifest_500 = true;
    assert!(remote
        .push_compaction(cur_head.as_deref(), &cur_m, &snap_init, &[], "err500")
        .is_err());
    assert!(state.lock().unwrap().deleted_keys.is_empty());

    // 6b. Remote compaction failure MUST NOT overwrite local snapshots/latest.json or leave orphan staged manifest,
    //     and Step 5b auto-compact error inside sync_once logs warning cleanly without failing the sync!
    let prev_local_snap = store_a.latest_local_snapshot()?.unwrap().snapshot_id;
    let manifests_before: Vec<_> =
        fs::read_dir(kernel_store::SnapshotManager::manifests_dir(store_a.store_dir()))?
            .filter_map(|e| e.ok())
            .map(|e| e.file_name())
            .collect();
    assert!(eng_a.compact_once(false, false).is_err());
    assert_eq!(
        store_a.latest_local_snapshot()?.unwrap().snapshot_id,
        prev_local_snap
    );
    let manifests_after: Vec<_> =
        fs::read_dir(kernel_store::SnapshotManager::manifests_dir(store_a.store_dir()))?
            .filter_map(|e| e.ok())
            .map(|e| e.file_name())
            .collect();
    assert_eq!(manifests_before, manifests_after);

    // Step 5b auto-compact warning branch when remote push_compaction returns HTTP 500 during sync_once
    upsert_memory(&store_a, "m_s3_auto_err", "s3.cas.auto_err", "Auto Err", "Body", None);
    let mut auto_err_cfg = cfg.clone();
    auto_err_cfg.compact_min_segments = 1;
    auto_err_cfg.compact_min_interval_secs = 0;
    let sync_auto_err = SyncEngine::new(store_a.clone(), auto_err_cfg).sync_once(true)?;
    assert!(!sync_auto_err.compacted);
    assert_eq!(
        store_a.latest_local_snapshot()?.unwrap().snapshot_id,
        prev_local_snap
    );
    state.lock().unwrap().fail_put_manifest_500 = false;

    state.lock().unwrap().fail_head_manifest_500 = true;
    assert!(remote.read_manifest().is_err());
    state.lock().unwrap().fail_head_manifest_500 = false;

    drop(srv);
    Ok(())
}

#[test]
fn opendal_fs_non_cas_skips_remote_gc_even_with_prune_now() -> Result<()> {
    use kernel_sync::opendal_remote::OpenDalControlPlaneRemote;

    let tmp = tempfile::tempdir()?;
    let remote_root = tmp.path().join("non-cas-fs-remote");
    let home = tmp.path().join("home-non-cas");
    fs::create_dir_all(&remote_root)?;
    let store = Arc::new(Store::open(&home)?);

    let mut cfg = SyncConfig::default();
    cfg.enabled = true;
    cfg.backend = "opendal".into();
    cfg.encryption = SyncEncryptionMode::XChaCha20Poly1305;
    cfg.key_file = shared_test_key_path(&remote_root).into();
    cfg.compact_gc_grace_secs = 1;
    cfg.opendal.provider = "fs".into();
    cfg.opendal.root = remote_root.to_string_lossy().to_string().into();

    upsert_memory(&store, "m_nc_1", "nc.one", "One", "Body one", None);
    let eng = SyncEngine::new(store.clone(), cfg.clone());
    assert_eq!(eng.sync_once(false)?.pushed_segments, 1);

    let remote = OpenDalControlPlaneRemote::from_store(&store, &cfg)?;
    let segs_before = remote.list_segments()?;
    assert_eq!(segs_before.len(), 1);

    // Wait past grace window so any CAS-capable backend would delete the covered segment
    std::thread::sleep(std::time::Duration::from_secs(2));

    // Without `single_writer = true`, remote compaction on non-CAS `fs` backend MUST fail closed (`B03-1`)!
    let refuse_err = eng.compact_once(false, false).unwrap_err().to_string();
    assert!(
        refuse_err.contains("single_writer = true"),
        "non-CAS compaction without single_writer must fail closed: {refuse_err}"
    );

    // With explicit `single_writer = true`, automatic compaction (`prune_now = false`) on non-CAS `fs`
    // succeeds while STILL skipping remote GC, reporting `remote_segments_deleted == 0`, and keeping
    // cached head aligned with live remote!
    cfg.opendal.single_writer = true;
    let eng = SyncEngine::new(store.clone(), cfg.clone());
    let auto_comp = eng.compact_once(false, false)?;
    assert!(!auto_comp.local_only);
    assert_eq!(auto_comp.remote_segments_deleted, 0);
    assert_eq!(remote.list_segments()?.len(), 1);
    assert_eq!(auto_comp.remote_head, remote.probe_remote_head()?);

    // Even explicit `--prune-now` (`prune_now = true`) on non-CAS backends MUST skip remote GC
    // so a concurrent compactor cannot have its newly uploaded manifest deleted mid-publish (P1-06).
    let prune_comp = eng.compact_once(false, true)?;
    assert!(!prune_comp.local_only);
    assert_eq!(prune_comp.remote_segments_deleted, 0);
    assert_eq!(remote.list_segments()?.len(), 1);
    assert_eq!(prune_comp.remote_head, remote.probe_remote_head()?);
    Ok(())
}
