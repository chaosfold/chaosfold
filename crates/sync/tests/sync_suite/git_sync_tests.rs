use kernel_core::config::{GitSyncConfig, SyncConfig, SyncEncryptionMode};
use kernel_core::models::now_utc_rfc3339;
use kernel_core::ops::OpPayload;
use kernel_store::Store;
use kernel_sync::crypto::{generate_key_bytes, resolve_key_path, write_key_file};
use kernel_sync::git_remote::GitControlPlaneRemote;
use kernel_sync::transport::{
    ControlPlaneRemote, PendingUpload, PushOutcome,
    SyncManifest, SYNC_PROTOCOL_VERSION,
};
use kernel_sync::{load_cursor_state, SyncEngine, SyncStatus};
use std::fs;
use std::sync::Arc;

use crate::sync_harness::*;

#[test]
fn two_macs_bare_git_convergence_conflicts_and_noop_short_circuit() {
    let tmp = tempfile::tempdir().unwrap();
    let bare = tmp.path().join("remote.git");
    init_bare_repo(&bare);

    let mac_a_home = tmp.path().join("mac_a");
    let mac_b_home = tmp.path().join("mac_b");
    let store_a = Arc::new(Store::open(&mac_a_home).unwrap());
    let store_b = Arc::new(Store::open(&mac_b_home).unwrap());

    // Create a managed blob & raw transcript on Mac A to prove hard Git exclusion boundary.
    let _blob_hash = store_a.write_managed_blob(b"large binary parquet payload").unwrap();
    fs::write(
        store_a.store_dir().join("blobs").join("transcripts").join("sess.jsonl.zst"),
        b"cold transcript bytes",
    )
    .unwrap();

    // Mac A writes initial Control Plane entities
    upsert_memory(
        &store_a,
        "mem_sync_1",
        "workspace.sync.architecture",
        "Sync design",
        "# Overview\nBase line\n",
        None,
    );
    store_a
        .commit_ops(
            test_actor(),
            None,
            vec![
                OpPayload::WorkstreamUpsert {
                    id: "ws_1".into(),
                    slug: "cp-sync".into(),
                    title: "Control Plane Sync".into(),
                    status: "active".into(),
                    goal: "Ship multi-machine git sync".into(),
                    current_state: "In progress".into(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: serde_json::json!({}),
                    repo_refs: vec!["Chaosfold".into()],
                    canvas_layout: serde_json::json!({}),
                    timestamp: now_utc_rfc3339(),
                },
                OpPayload::TodoUpsert {
                    id: "td_1".into(),
                    workstream_id: Some("ws_1".into()),
                    title: "Verify dual-mac convergence".into(),
                    description: String::new(),
                    status: "open".into(),
                    priority: 1,
                    due_at: None,
                    source: "user".into(),
                    blocker_reason: String::new(),
                    tags: vec![],
                    attachments: vec![],
                    timestamp: now_utc_rfc3339(),
                },
            ],
        )
        .unwrap();

    let cfg = git_sync_cfg(&bare);
    let eng_a = SyncEngine::new(store_a.clone(), cfg.clone());
    let eng_b = SyncEngine::new(store_b.clone(), cfg.clone());

    // Mac A initial push to empty bare Git repo
    let r1 = eng_a.sync_once(false).unwrap();
    assert!(!r1.noop);
    assert_eq!(r1.pushed_segments, 1);
    assert_eq!(r1.pulled_segments, 0);
    assert!(r1.remote_head.is_some());

    // Verify SyncStatus::from_config reads persisted cursor
    let status_a = SyncStatus::from_config(&mac_a_home, &cfg);
    assert!(status_a.enabled);
    assert_eq!(status_a.last_remote_head, r1.remote_head);
    assert!(status_a.last_sync_at.is_some());

    // Verify HARD BOUNDARY: bare repo has ONLY README.md, meta/manifest.json, ops/<repA>/*.seg.zst.enc
    let files = git_ls_tree(&bare, "main");
    assert!(files.iter().any(|f| f == "README.md"));
    assert!(files.iter().any(|f| f == "meta/manifest.json"));
    assert!(files.iter().any(|f| f.starts_with("ops/") && f.ends_with(".seg.zst.enc")));
    assert!(!files.iter().any(|f| f.contains("blobs") || f.contains("transcripts")));

    // Step 0 short-circuit when neither local nor remote changed
    let r_noop = eng_a.sync_once(false).unwrap();
    assert!(r_noop.noop);
    assert_eq!(r_noop.pushed_segments, 0);
    assert_eq!(r_noop.pulled_segments, 0);
    assert_eq!(r_noop.remote_head, r1.remote_head);

    // Forced sync bypasses short-circuit and hits PushOutcome::NothingToPush cleanly
    let r_forced = eng_a.sync_once(true).unwrap();
    assert!(!r_forced.noop);
    assert_eq!(r_forced.pushed_segments, 0);
    assert_eq!(r_forced.pulled_segments, 0);

    // Mac B joins and pulls Mac A's Control Plane state
    let rb1 = eng_b.sync_once(false).unwrap();
    assert!(!rb1.noop);
    assert_eq!(rb1.pulled_segments, 1);
    assert_eq!(rb1.pushed_segments, 0);
    assert!(rb1.graph_changed);
    assert!(rb1.ops_applied >= 3);

    let mem_b = store_b.get_memory("workspace.sync.architecture").unwrap().unwrap();
    assert_eq!(mem_b.body, "# Overview\nBase line\n");
    assert!(mem_b.conflict_branches.is_empty());
    assert!(store_b.doctor_verify().unwrap().ok);

    // Disjoint Markdown section concurrent edits on Mac A & Mac B -> deterministic conflict preservation!
    let base_a = store_a.memory_base_op_id("workspace.sync.architecture", true).unwrap();
    let base_b = store_b.memory_base_op_id("workspace.sync.architecture", true).unwrap();
    upsert_memory(
        &store_a,
        "mem_sync_1",
        "workspace.sync.architecture",
        "Sync design",
        "# Overview\nBase line\n\n## Mac A Notes\nAlpha detail\n",
        Some(base_a),
    );
    upsert_memory(
        &store_b,
        "mem_sync_1",
        "workspace.sync.architecture",
        "Sync design",
        "# Overview\nBase line\n\n## Mac B Notes\nBeta detail\n",
        Some(base_b),
    );

    assert_eq!(eng_a.sync_once(false).unwrap().pushed_segments, 1);
    let rb2 = eng_b.sync_once(false).unwrap();
    assert_eq!(rb2.pulled_segments, 1);
    assert_eq!(rb2.pushed_segments, 1);
    let ra2 = eng_a.sync_once(false).unwrap();
    assert_eq!(ra2.pulled_segments, 1);

    let merged_a = store_a.get_memory("workspace.sync.architecture").unwrap().unwrap();
    let merged_b = store_b.get_memory("workspace.sync.architecture").unwrap().unwrap();
    assert_eq!(merged_a.body, merged_b.body);
    assert_eq!(merged_a.conflict_branches, merged_b.conflict_branches);
    assert_eq!(merged_a.conflict_branches.len(), 1);
    assert!(
        merged_a.body.contains("## Mac B Notes")
            && merged_a.conflict_branches[0].body.contains("## Mac A Notes")
            || merged_a.body.contains("## Mac A Notes")
                && merged_a.conflict_branches[0].body.contains("## Mac B Notes")
    );

    // Colliding concurrent edits on SAME text -> identical winner + preserved conflict branch on BOTH Macs!
    let shared_base_a = store_a.memory_base_op_id("workspace.sync.architecture", true).unwrap();
    let shared_base_b = store_b.memory_base_op_id("workspace.sync.architecture", true).unwrap();
    upsert_memory(
        &store_a,
        "mem_sync_1",
        "workspace.sync.architecture",
        "Sync design A",
        "# Overview\nMac A rewrite of overview",
        Some(shared_base_a),
    );
    upsert_memory(
        &store_b,
        "mem_sync_1",
        "workspace.sync.architecture",
        "Sync design B",
        "# Overview\nMac B conflicting rewrite of overview",
        Some(shared_base_b),
    );

    eng_a.sync_once(false).unwrap();
    eng_b.sync_once(false).unwrap();
    eng_a.sync_once(false).unwrap();

    let conf_a = store_a.get_memory("workspace.sync.architecture").unwrap().unwrap();
    let conf_b = store_b.get_memory("workspace.sync.architecture").unwrap().unwrap();
    assert_eq!(conf_a.body, conf_b.body);
    assert_eq!(conf_a.conflict_branches.len(), 1);
    assert_eq!(conf_a.conflict_branches, conf_b.conflict_branches);

    // Sequential follow-up edit on Mac A resolves conflict branches on both Macs
    let resolved_base = store_a
        .memory_base_op_id("workspace.sync.architecture", true)
        .unwrap();
    upsert_memory(
        &store_a,
        "mem_sync_1",
        "workspace.sync.architecture",
        "Sync design resolved",
        "# Overview\nFinal reconciled text",
        Some(resolved_base),
    );
    eng_a.sync_once(false).unwrap();
    eng_b.sync_once(false).unwrap();

    let res_a = store_a.get_memory("workspace.sync.architecture").unwrap().unwrap();
    let res_b = store_b.get_memory("workspace.sync.architecture").unwrap().unwrap();
    assert_eq!(res_a.body, "# Overview\nFinal reconciled text");
    assert_eq!(res_b.body, "# Overview\nFinal reconciled text");
    assert!(res_a.conflict_branches.is_empty());
    assert!(res_b.conflict_branches.is_empty());
    assert!(store_a.doctor_verify().unwrap().ok);
    assert!(store_b.doctor_verify().unwrap().ok);
}

#[test]
fn encrypted_xchacha20_two_macs_and_key_mismatch_guards() {
    let tmp = tempfile::tempdir().unwrap();
    let bare = tmp.path().join("enc.git");
    init_bare_repo(&bare);

    let mac_a_home = tmp.path().join("mac_a");
    let mac_b_home = tmp.path().join("mac_b");
    let store_a = Arc::new(Store::open(&mac_a_home).unwrap());
    let store_b = Arc::new(Store::open(&mac_b_home).unwrap());

    let key = generate_key_bytes();
    write_key_file(&resolve_key_path(&mac_a_home, &"sync.key".into()).unwrap(), &key, false).unwrap();

    let mut cfg_enc = git_sync_cfg(&bare);
    cfg_enc.encryption = SyncEncryptionMode::XChaCha20Poly1305;
    cfg_enc.key_file = "sync.key".into();

    upsert_memory(
        &store_a,
        "mem_secret_1",
        "workspace.secret.note",
        "Encrypted note",
        "Confidential strategy notes",
        None,
    );

    let eng_a = SyncEngine::new(store_a.clone(), cfg_enc.clone());
    let ra = eng_a.sync_once(false).unwrap();
    assert_eq!(ra.pushed_segments, 1);

    let files = git_ls_tree(&bare, "main");
    assert!(files.iter().any(|f| f.ends_with(".seg.zst.enc")));

    // Mac B configured as unencrypted must fail closed immediately (plaintext sync forbidden)
    let mut cfg_plain = cfg_enc.clone();
    cfg_plain.encryption = SyncEncryptionMode::None;
    let eng_b_plain = SyncEngine::new(store_b.clone(), cfg_plain);
    let err_plain = eng_b_plain.sync_once(false).unwrap_err().to_string();
    assert!(err_plain.contains("plaintext Control Plane remote sync"));

    // Mac B with wrong key must fail closed on key fingerprint mismatch
    let wrong_key = generate_key_bytes();
    write_key_file(&resolve_key_path(&mac_b_home, &"sync.key".into()).unwrap(), &wrong_key, true).unwrap();
    let eng_b_wrong = SyncEngine::new(store_b.clone(), cfg_enc.clone());
    let err_key = eng_b_wrong.sync_once(false).unwrap_err().to_string();
    assert!(err_key.contains("key fingerprint mismatch"));

    // Mac B with matching key succeeds and decrypts cleanly
    write_key_file(&resolve_key_path(&mac_b_home, &"sync.key".into()).unwrap(), &key, true).unwrap();
    let eng_b_ok = SyncEngine::new(store_b.clone(), cfg_enc);
    let rb = eng_b_ok.sync_once(false).unwrap();
    assert_eq!(rb.pulled_segments, 1);
    let mem_b = store_b.get_memory("workspace.secret.note").unwrap().unwrap();
    assert_eq!(mem_b.body, "Confidential strategy notes");
}

#[test]
fn clone_fork_detection_rotates_replica_id_without_data_loss() {
    let tmp = tempfile::tempdir().unwrap();
    let bare = tmp.path().join("clone.git");
    init_bare_repo(&bare);

    let mac_a_home = tmp.path().join("mac_a");
    let store_a = Arc::new(Store::open(&mac_a_home).unwrap());
    upsert_memory(&store_a, "m1", "k1", "d1", "initial", None);

    let cfg = git_sync_cfg(&bare);
    let eng_a = SyncEngine::new(store_a.clone(), cfg.clone());
    eng_a.sync_once(false).unwrap();

    // Simulate user copying ~/.chaosfold directly to Mac B (duplicate replica.json!)
    let mac_b_home = tmp.path().join("mac_b_clone");
    copy_dir_recursive(&mac_a_home, &mac_b_home);
    let store_b = Arc::new(Store::open(&mac_b_home).unwrap());
    let cloned_rep = store_b.replica().replica_id;
    assert_eq!(cloned_rep, store_a.replica().replica_id);

    // Mac A writes seg 2 and pushes
    upsert_memory(&store_a, "m2", "k2", "d2", "from mac A", None);
    eng_a.sync_once(false).unwrap();

    // Mac B writes locally under cloned replica_id, then syncs -> must auto-rotate replica_id!
    upsert_memory(&store_b, "m3", "k3", "d3", "from cloned mac B", None);
    let eng_b = SyncEngine::new(store_b.clone(), cfg.clone());
    let rb = eng_b.sync_once(false).unwrap();
    assert!(rb.replica_rotated);
    assert_ne!(store_b.replica().replica_id, cloned_rep);
    assert_eq!(rb.pulled_segments, 1);
    assert_eq!(rb.pushed_segments, 1);

    // Mac A pulls Mac B's segment -> both have m1, m2, m3!
    let ra = eng_a.sync_once(false).unwrap();
    assert_eq!(ra.pulled_segments, 1);
    assert!(store_a.get_memory("k3").unwrap().is_some());
    assert!(store_b.get_memory("k2").unwrap().is_some());
}

#[test]
fn mirror_corruption_and_url_change_auto_heal_and_empty_remote_resets() {
    let tmp = tempfile::tempdir().unwrap();
    let bare1 = tmp.path().join("bare1.git");
    let bare2 = tmp.path().join("bare2.git");
    init_bare_repo(&bare1);
    init_bare_repo(&bare2);

    let home = tmp.path().join("home");
    let store = Arc::new(Store::open(&home).unwrap());
    upsert_memory(&store, "m1", "k1", "d1", "body", None);

    let cfg1 = git_sync_cfg(&bare1);
    let eng1 = SyncEngine::new(store.clone(), cfg1.clone());
    eng1.sync_once(false).unwrap();

    // Corrupt mirror `.git` directory -> next sync auto-wipes & re-initializes mirror!
    let mirror_dir = home.join("sync").join("git-mirror");
    fs::write(mirror_dir.join(".git").join("HEAD"), "corrupt-ref-garbage").unwrap();
    // Also place junk file and sub-dir inside ops to cover list_segments filters
    let r_heal = eng1.sync_once(true).unwrap();
    assert!(!r_heal.noop);

    // Switch remote URL to brand-new empty bare2 -> detects URL mismatch, wipes mirror, clears empty worktree, pushes!
    let cfg2 = git_sync_cfg(&bare2);
    let remote2 = GitControlPlaneRemote::new(&home, cfg2.git.clone()).unwrap();
    assert_eq!(remote2.mirror_dir(), mirror_dir.as_path());
    // Leave stale file + dir inside mirror before empty remote fetch_and_reset
    fs::write(mirror_dir.join("stale.txt"), "x").unwrap();
    fs::create_dir_all(mirror_dir.join("stale_dir")).unwrap();
    let eng2 = SyncEngine::new(store.clone(), cfg2);
    let r2 = eng2.sync_once(false).unwrap();
    assert_eq!(r2.pushed_segments, 1);

    // Empty remote also handles mirror that ALREADY has bare2 URL + leftover worktree files/index
    let bare3 = tmp.path().join("bare3.git");
    init_bare_repo(&bare3);
    let cfg3 = git_sync_cfg(&bare3);
    let remote3 = GitControlPlaneRemote::new(&home, cfg3.git.clone()).unwrap();
    assert!(remote3.fetch_and_reset().unwrap().is_none());
    fs::write(mirror_dir.join("extra.txt"), "x").unwrap();
    fs::create_dir_all(mirror_dir.join("extra_dir")).unwrap();
    fs::write(mirror_dir.join(".git").join("index"), b"fake").unwrap();
    assert!(remote3.fetch_and_reset().unwrap().is_none());
    assert!(!mirror_dir.join("extra.txt").exists());
    assert!(!mirror_dir.join("extra_dir").exists());
}

#[test]
fn real_git_non_fast_forward_push_and_guardrails() {
    let tmp = tempfile::tempdir().unwrap();
    let bare = tmp.path().join("race.git");
    init_bare_repo(&bare);

    let home_a = tmp.path().join("home_a");
    let home_b = tmp.path().join("home_b");
    let store_a = Arc::new(Store::open(&home_a).unwrap());
    let store_b = Arc::new(Store::open(&home_b).unwrap());

    let cfg = git_sync_cfg(&bare);
    let remote_a = GitControlPlaneRemote::new(&home_a, cfg.git.clone()).unwrap();
    let remote_b = GitControlPlaneRemote::new(&home_b, cfg.git.clone()).unwrap();

    // Both fetch empty remote simultaneously (dual empty-repo init race!)
    assert!(remote_a.fetch_and_reset().unwrap().is_none());
    assert!(remote_b.fetch_and_reset().unwrap().is_none());

    let mut enc_a = kernel_core::protocol::ENC_MAGIC.to_vec();
    enc_a.extend_from_slice(b"seg-a");
    let mut enc_b = kernel_core::protocol::ENC_MAGIC.to_vec();
    enc_b.extend_from_slice(b"seg-b");
    let manifest = SyncManifest {
        protocol_v: SYNC_PROTOCOL_VERSION,
        min_cli_version: None,
        cipher: "xchacha20poly1305".into(),
        key_fingerprint: Some("test-fp".into()),
        latest_snapshot: None,
        manifest_epoch: 0,
        created_at: "2026-01-01T00:00:00Z".into(),
    };
    let seg_a = PendingUpload {
        replica_id: "rep_a".into(),
        remote_filename: "000001-0123456789abcdef.seg.zst.enc".into(),
        bytes: enc_a.clone(),
    };
    let seg_b = PendingUpload {
        replica_id: "rep_b".into(),
        remote_filename: "000001-fedcba9876543210.seg.zst.enc".into(),
        bytes: enc_b,
    };

    // Transport-layer defense-in-depth rejects plaintext manifest, `.seg.zst` filename, or non-KENC01 wire bytes
    let mut plain_manifest = manifest.clone();
    plain_manifest.cipher = "none".into();
    assert!(remote_a
        .push_segments(&plain_manifest, std::slice::from_ref(&seg_a), "plain-m")
        .is_err());
    assert!(remote_a
        .push_segments(
            &manifest,
            &[PendingUpload {
                replica_id: "rep_a".into(),
                remote_filename: "000001-0123456789abcdef.seg.zst".into(),
                bytes: enc_a.clone(),
            }],
            "plain-ext"
        )
        .is_err());
    assert!(remote_a
        .push_segments(
            &manifest,
            &[PendingUpload {
                replica_id: "rep_a".into(),
                remote_filename: "000001-0123456789abcdef.seg.zst.enc".into(),
                bytes: b"not-encrypted".to_vec(),
            }],
            "plain-bytes"
        )
        .is_err());

    // A pushes first -> succeeds
    let out_a = remote_a
        .push_segments(&manifest, &[seg_a], "sync(a)")
        .unwrap();
    assert!(matches!(out_a, PushOutcome::Pushed { count: 1, .. }));

    // B tries to push against stale empty base -> real git returns NonFastForward!
    let out_b = remote_b
        .push_segments(&manifest, &[seg_b.clone()], "sync(b)")
        .unwrap();
    assert_eq!(out_b, PushOutcome::NonFastForward);

    // Verify GitControlPlaneRemote guardrails
    assert!(GitControlPlaneRemote::new(&home_a, GitSyncConfig::default()).is_err());
    assert!(remote_a.read_segment("meta/manifest.json").is_err());
    assert!(remote_a.read_segment("ops/../secret").is_err());
    assert!(remote_a
        .read_segment("ops/rep_missing/000001-0123456789abcdef.seg.zst")
        .is_err());

    // Corrupt sync/state.json falls back to default cursor cleanly
    fs::create_dir_all(home_a.join("sync")).unwrap();
    fs::write(home_a.join("sync").join("state.json"), "{not-valid-json").unwrap();
    assert!(load_cursor_state(&home_a).last_remote_head.is_none());

    // Invalid non-segment upload filename & oversized segment guard
    let bad_name = PendingUpload {
        replica_id: "rep_a".into(),
        remote_filename: "not-a-segment.parquet".into(),
        bytes: b"x".to_vec(),
    };
    assert!(remote_a.push_segments(&manifest, &[bad_name], "bad").is_err());

    let mut tiny_cfg = cfg.git.clone();
    tiny_cfg.max_segment_mb = 1;
    let tiny_remote = GitControlPlaneRemote::new(&home_a, tiny_cfg).unwrap();
    let mut huge_bytes = vec![0u8; 1024 * 1024 + 10];
    huge_bytes[..8].copy_from_slice(kernel_core::protocol::ENC_MAGIC);
    let huge = PendingUpload {
        replica_id: "rep_a".into(),
        remote_filename: "000002-0123456789abcdef.seg.zst.enc".into(),
        bytes: huge_bytes,
    };
    assert!(tiny_remote.push_segments(&manifest, &[huge], "huge").is_err());

    // Push to a nonexistent remote URL triggers non-NFF git push error
    let mut broken_cfg = cfg.git.clone();
    broken_cfg.url = tmp.path().join("missing.git").to_string_lossy().to_string();
    let broken_remote = GitControlPlaneRemote::new(&home_a, broken_cfg).unwrap();
    assert!(broken_remote.probe_remote_head().is_err());

    // Non-segment & non-dir entries inside mirror ops/ are ignored cleanly
    let ops_dir = remote_a.mirror_dir().join("ops");
    fs::write(ops_dir.join("stray-file.txt"), "ignore").unwrap();
    fs::create_dir_all(ops_dir.join("rep_a").join("nested-dir")).unwrap();
    fs::write(ops_dir.join("rep_a").join("notes.txt"), "ignore").unwrap();
    let listed = remote_a.list_segments().unwrap();
    assert_eq!(listed.len(), 1);

    // Push with identical already-committed segment hits status.is_empty() -> NothingToPush
    let seg_a_dup = PendingUpload {
        replica_id: "rep_a".into(),
        remote_filename: "000001-0123456789abcdef.seg.zst.enc".into(),
        bytes: enc_a,
    };
    assert_eq!(
        remote_a
            .push_segments(&manifest, &[seg_a_dup], "dup")
            .unwrap(),
        PushOutcome::NothingToPush
    );

    // Non-NFF git push failure (remote deleted after mirror init)
    let dead_bare = tmp.path().join("dead.git");
    init_bare_repo(&dead_bare);
    let mut dead_cfg = cfg.git.clone();
    dead_cfg.url = dead_bare.to_string_lossy().to_string();
    let dead_home = tmp.path().join("dead_home");
    let dead_remote = GitControlPlaneRemote::new(&dead_home, dead_cfg).unwrap();
    assert!(dead_remote.fetch_and_reset().unwrap().is_none());
    fs::remove_dir_all(&dead_bare).unwrap();
    assert!(dead_remote.push_segments(&manifest, &[seg_b], "fail").is_err());

    // Disabled & unsupported backend errors
    let mut disabled = SyncConfig::default();
    assert!(SyncEngine::new(store_a.clone(), disabled.clone()).sync_once(false).is_err());
    disabled.enabled = true;
    disabled.backend = "opendal".into();
    assert!(SyncEngine::new(store_b, disabled).sync_once(false).is_err());
}

