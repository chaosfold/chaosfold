use anyhow::Result;
use kernel_core::config::{GitSyncConfig, SyncConfig, SyncEncryptionMode};
use kernel_core::models::now_utc_rfc3339;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_store::Store;
use kernel_sync::crypto::{generate_key_bytes, resolve_key_path, write_key_file};
use kernel_sync::git_remote::GitControlPlaneRemote;
use kernel_sync::transport::{
    ControlPlaneRemote, PendingUpload, PushOutcome, RemoteSegmentEntry, SnapshotUpload,
    SyncManifest, SYNC_PROTOCOL_VERSION,
};
use kernel_sync::{load_cursor_state, SyncEngine, SyncStatus};
use std::cell::RefCell;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

fn init_bare_repo(path: &Path) {
    fs::create_dir_all(path).unwrap();
    let out = Command::new("git")
        .current_dir(path)
        .args(["init", "--bare", "-q"])
        .output()
        .unwrap();
    assert!(out.status.success(), "git init --bare failed");
}

fn git_ls_tree(bare_repo: &Path, branch: &str) -> Vec<String> {
    let out = Command::new("git")
        .current_dir(bare_repo)
        .args(["ls-tree", "-r", "--name-only", branch])
        .output()
        .unwrap();
    assert!(out.status.success(), "git ls-tree failed");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(ToString::to_string)
        .collect()
}

fn git_sync_cfg(bare_repo: &Path) -> SyncConfig {
    SyncConfig {
        enabled: true,
        backend: "git".into(),
        interval_secs: 60,
        encryption: SyncEncryptionMode::None,
        key_file: "sync.key".into(),
        git: GitSyncConfig {
            url: bare_repo.to_string_lossy().to_string(),
            branch: "main".into(),
            author_name: "Chaosfold Test".into(),
            author_email: "test@chaosfold.local".into(),
            max_segment_mb: 10,
        },
        ..SyncConfig::default()
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if src_path.is_dir() {
            copy_dir_recursive(&src_path, &dst_path);
        } else {
            fs::copy(&src_path, &dst_path).unwrap();
        }
    }
}

fn test_actor() -> ActorRef {
    ActorRef {
        kind: "user".into(),
        client: "test".into(),
        session_id: None,
    }
}

fn upsert_memory(
    store: &Store,
    id: &str,
    key: &str,
    desc: &str,
    body: &str,
    base_op_id: Option<String>,
) {
    store
        .commit_ops(
            test_actor(),
            None,
            vec![OpPayload::MemoryUpsert {
                id: id.into(),
                key: key.into(),
                name: key.into(),
                title: desc.into(),
                layer: "domain".into(),
                status: "active".into(),
                is_init: true,
                freshness_profile: "evergreen".into(),
                description: desc.into(),
                body: body.into(),
                base_op_id: base_op_id.unwrap_or_default(),
                pattern_key: String::new(),
                component: String::new(),
                kind: "knowledge".into(),
                stage: String::new(),
                actionability: "reference".into(),
                recurrence_count: 1,
                last_updated_at: now_utc_rfc3339(),
                last_confirmed_at: None,
                verification_status: "verified".into(),
                provenance: serde_json::json!({}),
            }],
        )
        .unwrap();
}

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

    // Verify HARD BOUNDARY: bare repo has ONLY README.md, meta/manifest.json, ops/<repA>/*.seg.zst
    let files = git_ls_tree(&bare, "main");
    assert!(files.iter().any(|f| f == "README.md"));
    assert!(files.iter().any(|f| f == "meta/manifest.json"));
    assert!(files.iter().any(|f| f.starts_with("ops/") && f.ends_with(".seg.zst")));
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

    // Disjoint Markdown section concurrent edits on Mac A & Mac B -> deterministic auto-merge!
    let base_rev = mem_b.revision.clone();
    upsert_memory(
        &store_a,
        "mem_sync_1",
        "workspace.sync.architecture",
        "Sync design",
        "# Overview\nBase line\n\n## Mac A Notes\nAlpha detail\n",
        Some(base_rev.clone()),
    );
    upsert_memory(
        &store_b,
        "mem_sync_1",
        "workspace.sync.architecture",
        "Sync design",
        "# Overview\nBase line\n\n## Mac B Notes\nBeta detail\n",
        Some(base_rev),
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
    assert!(merged_a.body.contains("## Mac A Notes"));
    assert!(merged_a.body.contains("## Mac B Notes"));
    assert!(merged_a.conflict_branches.is_empty());
    assert!(merged_b.conflict_branches.is_empty());

    // Colliding concurrent edits on SAME text -> identical winner + preserved conflict branch on BOTH Macs!
    let shared_rev = merged_a.revision.clone();
    upsert_memory(
        &store_a,
        "mem_sync_1",
        "workspace.sync.architecture",
        "Sync design A",
        "# Overview\nMac A rewrite of overview",
        Some(shared_rev.clone()),
    );
    upsert_memory(
        &store_b,
        "mem_sync_1",
        "workspace.sync.architecture",
        "Sync design B",
        "# Overview\nMac B conflicting rewrite of overview",
        Some(shared_rev),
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
    upsert_memory(
        &store_a,
        "mem_sync_1",
        "workspace.sync.architecture",
        "Sync design resolved",
        "# Overview\nFinal reconciled text",
        Some(conf_a.revision.clone()),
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
    write_key_file(&resolve_key_path(&mac_a_home, "sync.key"), &key, false).unwrap();

    let mut cfg_enc = git_sync_cfg(&bare);
    cfg_enc.encryption = SyncEncryptionMode::XChaCha20Poly1305;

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

    // Mac B configured as unencrypted must fail closed on cipher mismatch
    let cfg_plain = git_sync_cfg(&bare);
    let eng_b_plain = SyncEngine::new(store_b.clone(), cfg_plain);
    let err_plain = eng_b_plain.sync_once(false).unwrap_err().to_string();
    assert!(err_plain.contains("does not match local config"));

    // Mac B with wrong key must fail closed on key fingerprint mismatch
    let wrong_key = generate_key_bytes();
    write_key_file(&resolve_key_path(&mac_b_home, "sync.key"), &wrong_key, true).unwrap();
    let eng_b_wrong = SyncEngine::new(store_b.clone(), cfg_enc.clone());
    let err_key = eng_b_wrong.sync_once(false).unwrap_err().to_string();
    assert!(err_key.contains("key fingerprint mismatch"));

    // Mac B with matching key succeeds and decrypts cleanly
    write_key_file(&resolve_key_path(&mac_b_home, "sync.key"), &key, true).unwrap();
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

    let manifest = SyncManifest {
        protocol_v: SYNC_PROTOCOL_VERSION,
        cipher: "none".into(),
        key_fingerprint: None,
        latest_snapshot: None,
        created_at: "2026-01-01T00:00:00Z".into(),
    };
    let seg_a = PendingUpload {
        replica_id: "rep_a".into(),
        remote_filename: "000001-0123456789abcdef.seg.zst".into(),
        bytes: b"seg-a".to_vec(),
    };
    let seg_b = PendingUpload {
        replica_id: "rep_b".into(),
        remote_filename: "000001-fedcba9876543210.seg.zst".into(),
        bytes: b"seg-b".to_vec(),
    };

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
    let huge = PendingUpload {
        replica_id: "rep_a".into(),
        remote_filename: "000002-0123456789abcdef.seg.zst".into(),
        bytes: vec![0u8; 1024 * 1024 + 10],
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
        remote_filename: "000001-0123456789abcdef.seg.zst".into(),
        bytes: b"seg-a".to_vec(),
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

struct MockRemote {
    url: String,
    branch: String,
    head: RefCell<Option<String>>,
    manifest: RefCell<Option<SyncManifest>>,
    segments: RefCell<Vec<(RemoteSegmentEntry, Vec<u8>)>>,
    fail_nff_times: RefCell<usize>,
    inject_on_nff: RefCell<Option<(RemoteSegmentEntry, Vec<u8>)>>,
}

impl ControlPlaneRemote for MockRemote {
    fn remote_url(&self) -> &str {
        &self.url
    }
    fn branch(&self) -> &str {
        &self.branch
    }
    fn probe_remote_head(&self) -> Result<Option<String>> {
        Ok(self.head.borrow().clone())
    }
    fn fetch_and_reset(&self) -> Result<Option<String>> {
        Ok(self.head.borrow().clone())
    }
    fn read_manifest(&self) -> Result<Option<SyncManifest>> {
        Ok(self.manifest.borrow().clone())
    }
    fn list_segments(&self) -> Result<Vec<RemoteSegmentEntry>> {
        Ok(self
            .segments
            .borrow()
            .iter()
            .map(|(e, _)| e.clone())
            .collect())
    }
    fn read_segment(&self, rel_path: &str) -> Result<Vec<u8>> {
        self.segments
            .borrow()
            .iter()
            .find(|(e, _)| e.rel_path == rel_path)
            .map(|(_, b)| b.clone())
            .ok_or_else(|| anyhow::anyhow!("missing {}", rel_path))
    }
    fn list_snapshot_chunks(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
    fn read_snapshot_manifest(&self, name: &str) -> Result<Vec<u8>> {
        Err(anyhow::anyhow!("not found: {}", name))
    }
    fn read_snapshot_chunks_batch(
        &self,
        _names: &[String],
        _concurrency: usize,
    ) -> Result<Vec<Vec<u8>>> {
        Ok(Vec::new())
    }
    fn push_segments(
        &self,
        manifest: &SyncManifest,
        uploads: &[PendingUpload],
        _commit_message: &str,
    ) -> Result<PushOutcome> {
        let mut nff = self.fail_nff_times.borrow_mut();
        if *nff > 0 {
            *nff -= 1;
            if let Some(extra) = self.inject_on_nff.borrow_mut().take() {
                self.segments.borrow_mut().push(extra);
                *self.head.borrow_mut() = Some("head_concurrent".into());
            }
            return Ok(PushOutcome::NonFastForward);
        }
        if self.manifest.borrow().is_none() {
            *self.manifest.borrow_mut() = Some(manifest.clone());
        }
        for u in uploads {
            self.segments.borrow_mut().push((
                RemoteSegmentEntry {
                    replica_id: u.replica_id.clone(),
                    filename: u.remote_filename.clone(),
                    rel_path: format!("ops/{}/{}", u.replica_id, u.remote_filename),
                    modified_ms: None,
                },
                u.bytes.clone(),
            ));
        }
        *self.head.borrow_mut() = Some("head_after_push".into());
        Ok(PushOutcome::Pushed {
            count: uploads.len(),
            head: Some("head_after_push".into()),
        })
    }
    fn push_compaction(
        &self,
        _expected_head: Option<&str>,
        manifest: &SyncManifest,
        _snapshot: &SnapshotUpload,
        _delete_segment_rel_paths: &[String],
        _commit_message: &str,
    ) -> Result<PushOutcome> {
        let mut nff = self.fail_nff_times.borrow_mut();
        if *nff > 0 {
            *nff -= 1;
            return Ok(PushOutcome::NonFastForward);
        }
        *self.manifest.borrow_mut() = Some(manifest.clone());
        Ok(PushOutcome::Pushed {
            count: 1,
            head: Some("head_after_compact".into()),
        })
    }
}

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
    upsert_memory(&store, "m_local", "local.key", "Local", "From local", None);

    let cfg = SyncConfig {
        enabled: true,
        backend: "git".into(),
        ..SyncConfig::default()
    };
    let engine = SyncEngine::new(store.clone(), cfg);

    // 1) Simulate NonFastForward once while peer lands a concurrent segment -> retry succeeds & pulls peer!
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
                filename: peer_seg_name.clone(),
                rel_path: format!("ops/{}/{}", peer_rep, peer_seg_name),
                modified_ms: None,
            },
            peer_seg_bytes.clone(),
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
            cipher: "none".into(),
            key_fingerprint: None,
            latest_snapshot: None,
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
        .contains("newer than supported"));

    // 4) Remote segment with unexpected filename for cipher rejected
    let mock_bad_ext = MockRemote {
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
            b"enc".to_vec(),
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
                filename: "badname.seg.zst".into(),
                rel_path: "ops/rep_x/badname.seg.zst".into(),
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
    let mock_tampered = MockRemote {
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
            b"corrupted bytes".to_vec(),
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
        key_file: shared_key_path.to_string_lossy().to_string(),
        git: GitSyncConfig::default(),
        opendal: OpenDalSyncConfig {
            provider: "fs".into(),
            root: bucket_dir.to_string_lossy().to_string(),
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
    let eng_a = SyncEngine::new(store_a.clone(), sync_cfg.clone());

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
        cipher: "xchacha20poly1305".into(),
        key_fingerprint: Some("fp".into()),
        latest_snapshot: None,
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
    assert!(tiny_remote
        .push_segments(
            &dummy_manifest,
            &[PendingUpload {
                replica_id: "rep_x".into(),
                remote_filename: "000001-0123456789abcdef.seg.zst.enc".into(),
                bytes: vec![0u8; 2 * 1024 * 1024],
            }],
            "msg",
        )
        .is_err());

    // Directory collision on meta/manifest.json & file collision on ops trigger non-NotFound I/O errors
    let broken_bucket = tmp.path().join("broken-bucket");
    fs::create_dir_all(broken_bucket.join("meta/manifest.json"))?;
    fs::write(broken_bucket.join("ops"), b"not-a-dir")?;
    let mut broken_cfg = sync_cfg.clone();
    broken_cfg.opendal.root = broken_bucket.to_string_lossy().to_string();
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
    unwritable_cfg.opendal.root = unwritable_bucket.to_string_lossy().to_string();
    let unwritable_remote = OpenDalControlPlaneRemote::from_store(&store_a, &unwritable_cfg)?;
    let _ = unwritable_remote.fetch_and_reset()?;
    fs::write(unwritable_bucket.join("ops"), b"file-blocks-ops-dir")?;
    assert!(unwritable_remote
        .push_segments(
            &dummy_manifest,
            &[PendingUpload {
                replica_id: "rep_x".into(),
                remote_filename: "000001-0123456789abcdef.seg.zst.enc".into(),
                bytes: vec![1, 2, 3],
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
    bad_fs.opendal.root = String::new();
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
fn opendal_encrypted_chunked_snapshot_compaction_bootstrap_and_diff_upload() -> Result<()> {
    use kernel_core::config::OpenDalSyncConfig;
    use kernel_sync::opendal_remote::OpenDalControlPlaneRemote;

    let tmp = tempfile::tempdir()?;
    let bucket_dir = tmp.path().join("s3-snap-bucket");
    let shared_key = tmp.path().join("snap.key");
    write_key_file(&shared_key, &generate_key_bytes(), false)?;

    let mut cfg = SyncConfig {
        enabled: true,
        backend: "opendal".into(),
        interval_secs: 60,
        encryption: SyncEncryptionMode::XChaCha20Poly1305,
        key_file: shared_key.to_string_lossy().to_string(),
        compact_min_segments: 0,
        compact_gc_grace_secs: 3600,
        pull_concurrency: 16,
        opendal: OpenDalSyncConfig {
            provider: "fs".into(),
            root: bucket_dir.to_string_lossy().to_string(),
            ..Default::default()
        },
        ..SyncConfig::default()
    };

    let home_a = tmp.path().join("mac_a");
    let home_b = tmp.path().join("mac_b_active");
    let home_c = tmp.path().join("linux_c_cold");
    let store_a = Arc::new(Store::open(&home_a)?);
    let store_b = Arc::new(Store::open(&home_b)?);

    // Mac A writes 2 workstreams + refs + memories across 2 sealed segments
    store_a.commit_ops(
        test_actor(),
        None,
        vec![
            OpPayload::WorkstreamUpsert {
                id: "ws_alpha".into(),
                slug: "alpha".into(),
                title: "Alpha".into(),
                status: "active".into(),
                goal: "Goal A".into(),
                current_state: "State A".into(),
                cautions: vec![],
                decisions: vec![],
                blockers: vec![],
                open_questions: vec![],
                next_steps: vec![],
                touched_files: vec![],
                provenance: serde_json::json!({}),
                repo_refs: vec![],
                canvas_layout: serde_json::json!({}),
                timestamp: now_utc_rfc3339(),
            },
            OpPayload::WorkstreamAddRef {
                ref_id: "ref_alpha_1".into(),
                workstream_id: "ws_alpha".into(),
                name: "spec.md".into(),
                description: "Spec".into(),
                kind: "reference".into(),
                content_md: "# Spec\nImmutable historical report.\n".repeat(10),
                metadata: serde_json::json!({}),
                timestamp: now_utc_rfc3339(),
            },
        ],
    )?;
    let eng_a = SyncEngine::new(store_a.clone(), cfg.clone());
    eng_a.sync_once(false)?;

    upsert_memory(&store_a, "mem_a1", "snap.alpha", "Alpha Mem", "Body v1", None);
    eng_a.sync_once(false)?;

    // Active Mac B syncs BEFORE compaction so its frontier already covers {MacA: 2}
    let eng_b = SyncEngine::new(store_b.clone(), cfg.clone());
    assert_eq!(eng_b.sync_once(false)?.pulled_segments, 2);

    // 1. Compact WITHOUT prune_now (grace_secs=3600 keeps fresh remote segments if modified_ms present, or prunes if None; test both!)
    let comp_1 = eng_a.compact_once(false, false)?;
    assert!(!comp_1.local_only);
    assert!(comp_1.chunks_total >= 2);
    assert_eq!(comp_1.chunks_uploaded, comp_1.chunks_total);

    // Force immediate remote segment GC (`prune_now = true`) + small delta on Memory ONLY
    upsert_memory(&store_a, "mem_a1", "snap.alpha", "Alpha Mem", "Body v2", None);
    let comp_2 = eng_a.compact_once(false, true)?;
    // Unchanged `workstream_refs` chunk is ALREADY on remote -> 0-byte re-upload!
    assert!(comp_2.chunks_uploaded < comp_2.chunks_total);
    assert!(bucket_dir.join("snapshots/manifests").is_dir());

    // 2. Brand-new Linux C cold-bootstraps from encrypted chunked snapshot (`ops/` was pruned!)
    let store_c = Arc::new(Store::open(&home_c)?);
    let eng_c = SyncEngine::new(store_c.clone(), cfg.clone());
    let rc = eng_c.sync_once(false)?;
    assert!(rc.snapshot_bootstrapped);
    assert_eq!(rc.snapshot_id.as_deref(), Some(comp_2.snapshot_id.as_str()));
    assert_eq!(store_c.get_memory("snap.alpha")?.unwrap().body, "Body v2");
    assert!(store_c.get_workstream_by_id_or_slug("alpha")?.is_some());
    assert!(store_c.doctor_verify()?.ok);

    // 3. Active Mac B (was at {MacA: 2}, behind {MacA: 3} while seg 3 was pruned!) fast-forwards via snapshot while preserving its own local unpushed edit!
    upsert_memory(&store_b, "mem_b_local", "snap.beta_local", "Beta Local", "Unpushed local op", None);
    let rb_ff = eng_b.sync_once(false)?;
    assert!(rb_ff.snapshot_bootstrapped);
    assert_eq!(rb_ff.pushed_segments, 1);
    assert_eq!(store_b.get_memory("snap.alpha")?.unwrap().body, "Body v2");
    assert!(store_b.get_memory("snap.beta_local")?.is_some());

    // 4. Clone/fork rotation during snapshot bootstrap when remote snapshot covers higher seq for same replica_id!
    let home_clone = tmp.path().join("mac_a_cloned_stale");
    fs::create_dir_all(&home_clone)?;
    fs::copy(home_a.join("replica.json"), home_clone.join("replica.json"))?;
    let store_clone = Arc::new(Store::open(&home_clone)?);
    assert_eq!(store_clone.replica().replica_id, store_a.replica().replica_id);
    let r_clone = SyncEngine::new(store_clone.clone(), cfg.clone()).sync_once(false)?;
    assert!(r_clone.snapshot_bootstrapped);
    assert!(r_clone.replica_rotated);
    assert_ne!(store_clone.replica().replica_id, store_a.replica().replica_id);

    // 5. Auto-compaction inside `sync_once` when `compact_min_segments` threshold is met (and interval throttle check!)
    cfg.compact_min_segments = 1;
    cfg.compact_min_interval_secs = 86_400;
    let eng_auto_throttled = SyncEngine::new(store_a.clone(), cfg.clone());
    // Recently compacted on store_a -> throttled (`compacted == false`)
    let r_throt = eng_auto_throttled.sync_once(true)?;
    assert!(!r_throt.compacted);

    cfg.compact_min_interval_secs = 0;
    upsert_memory(&store_c, "mem_c1", "snap.gamma", "Gamma", "Trigger auto compact", None);
    let eng_auto = SyncEngine::new(store_c.clone(), cfg.clone());
    let r_auto = eng_auto.sync_once(false)?;
    assert!(r_auto.compacted);
    assert!(r_auto.snapshot_id.is_some());

    // Second auto-compact when `last_compacted_at` is Some(...) and elapsed >= 0, plus non-RFC3339 fallback
    let r_auto_2 = eng_auto.sync_once(true)?;
    assert!(r_auto_2.compacted);
    let mut bad_ts_cursor = kernel_sync::load_cursor_state(&home_c);
    bad_ts_cursor.last_compacted_at = Some("not-a-valid-rfc3339".into());
    kernel_sync::save_cursor_state(&home_c, &bad_ts_cursor)?;
    let _ = eng_auto.sync_once(true)?;

    // Push one uncovered segment so `od_remote.list_segments()` and `read_segment()` have a live segment
    upsert_memory(&store_c, "mem_c2", "snap.delta", "Delta", "Uncovered seg", None);
    let mut no_compact_cfg = cfg.clone();
    no_compact_cfg.compact_min_segments = 0;
    SyncEngine::new(store_c.clone(), no_compact_cfg).sync_once(false)?;

    // 6. Local-only compaction & disabled/bad backend branches on `compact_once`
    let local_only_rep = eng_auto.compact_once(true, false)?;
    assert!(local_only_rep.local_only);
    let disabled_cfg = SyncConfig::default();
    assert!(SyncEngine::new(store_c.clone(), disabled_cfg).compact_once(false, false)?.local_only);
    let mut bad_cfg = cfg.clone();
    bad_cfg.backend = "ftp".into();
    assert!(SyncEngine::new(store_c.clone(), bad_cfg).compact_once(false, false).is_err());

    // 6b. Local-only auto-compaction threshold, interval throttle, and cursor persistence
    let local_home = tmp.path().join("local_only_auto_compact");
    let local_store = Arc::new(Store::open(&local_home)?);
    let mut local_cfg = SyncConfig::default();
    local_cfg.compact_min_segments = 0;
    assert!(!SyncEngine::should_auto_compact_local(&local_home, &local_cfg));

    local_cfg.compact_min_segments = 2;
    local_cfg.compact_min_interval_secs = 86_400;
    assert!(!SyncEngine::should_auto_compact_local(&local_home, &local_cfg));
    upsert_memory(&local_store, "mem_l1", "local.one", "One", "Local body 1", None);
    local_store.seal_wal()?;
    assert!(!SyncEngine::should_auto_compact_local(&local_home, &local_cfg));
    upsert_memory(&local_store, "mem_l2", "local.two", "Two", "Local body 2", None);
    local_store.seal_wal()?;
    assert!(SyncEngine::should_auto_compact_local(&local_home, &local_cfg));

    let lc_rep = SyncEngine::compact_local_only(&local_store, 90)?;
    assert!(lc_rep.local_only);
    assert_eq!(lc_rep.local_segments_pruned, 2);
    let lc_cursor = kernel_sync::load_cursor_state(&local_home);
    assert_eq!(lc_cursor.last_snapshot_id.as_deref(), Some(lc_rep.snapshot_id.as_str()));
    assert!(lc_cursor.last_compacted_at.is_some());

    // Newly sealed segments within cooldown window stay throttled until interval elapses
    upsert_memory(&local_store, "mem_l3", "local.three", "Three", "Local body 3", None);
    local_store.seal_wal()?;
    upsert_memory(&local_store, "mem_l4", "local.four", "Four", "Local body 4", None);
    local_store.seal_wal()?;
    assert!(!SyncEngine::should_auto_compact_local(&local_home, &local_cfg));

    // Deleting sync/state.json still falls back to snapshots/latest.json created_at cooldown!
    fs::remove_file(local_home.join("sync").join("state.json"))?;
    assert!(!SyncEngine::should_auto_compact_local(&local_home, &local_cfg));

    local_cfg.compact_min_interval_secs = 0;
    assert!(SyncEngine::should_auto_compact_local(&local_home, &local_cfg));

    // Only UNCOVERED segments count toward threshold: simulate 2 stale already-covered segments on disk
    let lc_rep2 = SyncEngine::compact_local_only(&local_store, 90)?;
    assert_eq!(lc_rep2.local_segments_pruned, 2);
    let rep_dir = local_store
        .store_dir()
        .join("ops")
        .join(local_store.replica().replica_id);
    fs::write(rep_dir.join("000001-0123456789abcdef.seg.zst"), b"stale1")?;
    fs::write(rep_dir.join("000002-0123456789abcdef.seg.zst"), b"stale2")?;
    assert!(!SyncEngine::should_auto_compact_local(&local_home, &local_cfg));
    fs::remove_file(rep_dir.join("000001-0123456789abcdef.seg.zst"))?;
    fs::remove_file(rep_dir.join("000002-0123456789abcdef.seg.zst"))?;

    // Corrupt snapshots/latest.json or unreadable ops/ causes should_auto_compact_local to fail-safe (false)
    let broken_home = tmp.path().join("broken_auto_compact");
    fs::create_dir_all(broken_home.join("store").join("snapshots"))?;
    fs::write(
        broken_home.join("store").join("snapshots").join("latest.json"),
        "{corrupt",
    )?;
    assert!(!SyncEngine::should_auto_compact_local(&broken_home, &local_cfg));
    fs::remove_file(broken_home.join("store").join("snapshots").join("latest.json"))?;
    fs::write(broken_home.join("store").join("ops"), b"not-a-dir")?;
    assert!(!SyncEngine::should_auto_compact_local(&broken_home, &local_cfg));

    // compact_local_only propagates cursor-save failure instead of silently swallowing it
    let cursor_err_home = tmp.path().join("cursor_err_compact");
    let cursor_err_store = Arc::new(Store::open(&cursor_err_home)?);
    fs::write(cursor_err_home.join("sync"), b"blocking-file")?;
    assert!(SyncEngine::compact_local_only(&cursor_err_store, 90)
        .unwrap_err()
        .to_string()
        .contains("persist sync cursor state"));

    // 7. OpenDalControlPlaneRemote push_compaction guardrails & batch/segment helpers
    let od_remote = OpenDalControlPlaneRemote::from_store(&store_c, &cfg)?;
    assert!(od_remote.read_snapshot_chunks_batch(&[], 4)?.is_empty());
    let live_segs = od_remote.list_segments()?;
    assert!(!live_segs.is_empty());
    assert!(!od_remote.read_segment(&live_segs[0].rel_path)?.is_empty());
    let nested_chunk_dir = bucket_dir.join("snapshots").join("chunks").join("nested");
    fs::create_dir_all(&nested_chunk_dir)?;
    fs::write(nested_chunk_dir.join("ignore.bin"), b"x")?;
    fs::write(bucket_dir.join("snapshots").join("chunks").join(".tmp"), b"x")?;
    let _ = od_remote.list_snapshot_chunks()?;

    let dummy_m = od_remote.read_manifest()?.unwrap();
    let existing_snap_id = dummy_m.latest_snapshot.clone().unwrap();
    let existing_m_fname = format!("{}.json.enc", existing_snap_id);
    let existing_m_bytes = od_remote.read_snapshot_manifest(&existing_m_fname)?;
    let existing_chunks = od_remote.list_snapshot_chunks()?;
    let idemp_head = od_remote.probe_remote_head()?;
    let idemp_snap = SnapshotUpload {
        snapshot_id: existing_snap_id,
        remote_manifest_filename: existing_m_fname,
        manifest_bytes: existing_m_bytes,
        chunks: Vec::new(),
        active_remote_chunk_filenames: existing_chunks,
        gc_grace_secs: 0,
    };
    let _ = od_remote.push_compaction(idemp_head.as_deref(), &dummy_m, &idemp_snap, &[], "idemp")?;

    let dummy_snap = SnapshotUpload {
        snapshot_id: "snap-1".into(),
        remote_manifest_filename: "snap-1.json.enc".into(),
        manifest_bytes: vec![1, 2, 3],
        chunks: vec![("c1.chunk.zst.enc".into(), vec![1, 2])],
        active_remote_chunk_filenames: vec!["c1.chunk.zst.enc".into()],
        gc_grace_secs: 0,
    };
    assert_eq!(
        od_remote.push_compaction(Some("stale-head"), &dummy_m, &dummy_snap, &[], "msg")?,
        PushOutcome::NonFastForward
    );
    let live_head = od_remote.probe_remote_head()?;
    assert!(od_remote
        .push_compaction(
            live_head.as_deref(),
            &dummy_m,
            &dummy_snap,
            &["bad/path".into()],
            "msg"
        )
        .is_err());
    let mut tiny_od_cfg = cfg.clone();
    tiny_od_cfg.git.max_segment_mb = 1;
    let tiny_od = OpenDalControlPlaneRemote::from_store(&store_c, &tiny_od_cfg)?;
    let huge_snap = SnapshotUpload {
        snapshot_id: "snap-huge".into(),
        remote_manifest_filename: "snap-huge.json.enc".into(),
        manifest_bytes: vec![1],
        chunks: vec![("huge.chunk.zst.enc".into(), vec![0u8; 2 * 1024 * 1024])],
        active_remote_chunk_filenames: vec![],
        gc_grace_secs: 0,
    };
    assert!(tiny_od
        .push_compaction(live_head.as_deref(), &dummy_m, &huge_snap, &[], "msg")
        .is_err());

    Ok(())
}

#[test]
fn git_orphan_commit_compaction_cas_retry_and_inflight_gc_fallback() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let bare = tmp.path().join("orphan.git");
    init_bare_repo(&bare);

    let home_a = tmp.path().join("git_a");
    let home_b = tmp.path().join("git_b");
    let home_c = tmp.path().join("git_c_cold");
    let store_a = Arc::new(Store::open(&home_a)?);
    let store_b = Arc::new(Store::open(&home_b)?);

    let cfg = git_sync_cfg(&bare);
    let eng_a = SyncEngine::new(store_a.clone(), cfg.clone());
    let eng_b = SyncEngine::new(store_b.clone(), cfg.clone());

    // Push 3 distinct commits to Git remote
    for idx in 1..=3 {
        upsert_memory(
            &store_a,
            &format!("m_git_{}", idx),
            &format!("git.key.{}", idx),
            "Git Mem",
            &format!("Body {}", idx),
            None,
        );
        eng_a.sync_once(false)?;
    }
    eng_b.sync_once(false)?;

    // Compact on empty remote first (covers `expected_head == None` branch on Git push_compaction!)
    let bare_fresh = tmp.path().join("fresh_empty.git");
    init_bare_repo(&bare_fresh);
    let home_fresh = tmp.path().join("git_fresh");
    let store_fresh = Arc::new(Store::open(&home_fresh)?);
    upsert_memory(&store_fresh, "mf1", "fresh.k1", "Fresh", "Body", None);
    let rep_fresh = SyncEngine::new(store_fresh.clone(), git_sync_cfg(&bare_fresh))
        .compact_once(false, true)?;
    assert!(rep_fresh.remote_head.is_some());

    // Compact `bare` with `prune_now = true` -> creates Orphan Root Commit (`rev-list --count main == 1`!)
    let comp_git = eng_a.compact_once(false, true)?;
    assert_eq!(comp_git.remote_segments_deleted, 3);
    let rev_count = Command::new("git")
        .current_dir(&bare)
        .args(["rev-list", "--count", "main"])
        .output()?;
    assert_eq!(String::from_utf8_lossy(&rev_count.stdout).trim(), "1");
    let tree_files = git_ls_tree(&bare, "main");
    assert!(tree_files.iter().any(|f| f.starts_with("snapshots/manifests/")));
    assert!(tree_files.iter().any(|f| f.starts_with("snapshots/chunks/")));
    assert!(!tree_files.iter().any(|f| f.starts_with("ops/")));

    // Machine B already pulled segments 1..=3 (`frontier_covers == true`), so syncing against `comp_git` skips downloading the snapshot!
    let rb_caught_up = eng_b.sync_once(true)?;
    assert!(!rb_caught_up.snapshot_bootstrapped);

    // Second compaction on Git cleans up previous snapshot manifest & orphan chunks in mirror!
    upsert_memory(&store_a, "m_git_4", "git.key.4", "Git Mem 4", "Body 4", None);
    let comp_git_2 = eng_a.compact_once(false, true)?;
    assert_ne!(comp_git_2.snapshot_id, comp_git.snapshot_id);
    let tree_files_2 = git_ls_tree(&bare, "main");
    let manifest_files: Vec<_> = tree_files_2
        .iter()
        .filter(|f| f.starts_with("snapshots/manifests/"))
        .collect();
    assert_eq!(manifest_files.len(), 1);

    // Cold Machine C clones shallowly & restores everything; existing Machine B fetches orphan rewrite & pushes incremental segment!
    let store_c = Arc::new(Store::open(&home_c)?);
    let eng_c = SyncEngine::new(store_c.clone(), cfg.clone());
    let rc = eng_c.sync_once(false)?;
    assert!(rc.snapshot_bootstrapped);
    assert!(store_c.get_memory("git.key.4")?.is_some());

    upsert_memory(&store_b, "m_git_b", "git.key.b", "From B", "After orphan reset", None);
    let rb = eng_b.sync_once(false)?;
    assert_eq!(rb.pushed_segments, 1);
    assert_eq!(eng_c.sync_once(false)?.pulled_segments, 1);
    assert!(store_c.get_memory("git.key.b")?.is_some());

    // Verify Git push_compaction guardrails (--force-with-lease CAS conflict, size limit, bad delete path, dead remote)
    let git_remote_a = GitControlPlaneRemote::new(&home_a, cfg.git.clone())?;
    let mirror_chunks = git_remote_a.mirror_dir().join("snapshots").join("chunks");
    fs::create_dir_all(mirror_chunks.join("subdir"))?;
    fs::write(mirror_chunks.join(".tmp-nonchunk"), b"x")?;
    assert!(!git_remote_a.list_snapshot_chunks()?.is_empty());

    let cur_m = git_remote_a.read_manifest()?.unwrap();
    let snap_up = SnapshotUpload {
        snapshot_id: "snap-cas".into(),
        remote_manifest_filename: "snap-cas.json".into(),
        manifest_bytes: b"{}".to_vec(),
        chunks: vec![("c.chunk.zst".into(), b"z".to_vec())],
        active_remote_chunk_filenames: vec!["c.chunk.zst".into()],
        gc_grace_secs: 0,
    };
    assert_eq!(
        git_remote_a.push_compaction(Some("0000000000000000000000000000000000000000"), &cur_m, &snap_up, &[], "cas")?,
        PushOutcome::NonFastForward
    );
    let real_head = git_remote_a.probe_remote_head()?;
    assert!(git_remote_a
        .push_compaction(real_head.as_deref(), &cur_m, &snap_up, &["invalid/rel".into()], "bad")
        .is_err());
    let mut tiny_git = cfg.git.clone();
    tiny_git.max_segment_mb = 1;
    let tiny_git_remote = GitControlPlaneRemote::new(&home_a, tiny_git)?;
    let huge_snap = SnapshotUpload {
        snapshot_id: "snap-huge".into(),
        remote_manifest_filename: "snap-huge.json".into(),
        manifest_bytes: b"{}".to_vec(),
        chunks: vec![("huge.chunk.zst".into(), vec![0u8; 2 * 1024 * 1024])],
        active_remote_chunk_filenames: vec![],
        gc_grace_secs: 0,
    };
    assert!(tiny_git_remote
        .push_compaction(real_head.as_deref(), &cur_m, &huge_snap, &[], "huge")
        .is_err());

    // Fatal non-CAS git push failure when bare remote is removed
    fs::remove_dir_all(&bare)?;
    assert!(git_remote_a
        .push_compaction(real_head.as_deref(), &cur_m, &snap_up, &[], "dead-origin")
        .is_err());

    // Cover MockRemote compaction NFF retry + exhausted compaction retries + snapshot integrity error branches
    let mock_comp_retry = MockRemote {
        url: "mock://comp".into(),
        branch: "main".into(),
        head: RefCell::new(Some("h1".into())),
        manifest: RefCell::new(None),
        segments: RefCell::new(Vec::new()),
        fail_nff_times: RefCell::new(1),
        inject_on_nff: RefCell::new(None),
    };
    let rep_retry = eng_a.compact_with_remote(&mock_comp_retry, true)?;
    assert_eq!(rep_retry.push_retries, 1);

    let mock_comp_exhaust = MockRemote {
        url: "mock://comp".into(),
        branch: "main".into(),
        head: RefCell::new(Some("h1".into())),
        manifest: RefCell::new(None),
        segments: RefCell::new(Vec::new()),
        fail_nff_times: RefCell::new(5),
        inject_on_nff: RefCell::new(None),
    };
    assert!(eng_a.compact_with_remote(&mock_comp_exhaust, true).is_err());

    // Exercise protocol edge cases: pre-compact segment push (NothingToPush, NFF retry, NFF exhaust),
    // head=None compaction outcome, NFF retry with remote snapshot, in-flight GC NotFound fallback,
    // remote snapshot manifest/chunk integrity failures, cached chunk skip, covered/malformed segments, and GC filter branches.
    struct EdgeRemote {
        head: RefCell<Option<String>>,
        manifest: RefCell<Option<SyncManifest>>,
        segments: RefCell<Vec<RemoteSegmentEntry>>,
        snap_manifests: RefCell<std::collections::HashMap<String, Vec<u8>>>,
        snap_chunks: RefCell<std::collections::HashMap<String, Vec<u8>>>,
        push_seg_outcomes: RefCell<Vec<PushOutcome>>,
        push_comp_outcome: RefCell<PushOutcome>,
        fail_push_comp: RefCell<bool>,
        read_seg_not_found_switch: RefCell<Option<String>>,
    }
    impl ControlPlaneRemote for EdgeRemote {
        fn remote_url(&self) -> &str {
            "mock://edge"
        }
        fn branch(&self) -> &str {
            "main"
        }
        fn probe_remote_head(&self) -> Result<Option<String>> {
            Ok(self.head.borrow().clone())
        }
        fn fetch_and_reset(&self) -> Result<Option<String>> {
            Ok(self.head.borrow().clone())
        }
        fn read_manifest(&self) -> Result<Option<SyncManifest>> {
            Ok(self.manifest.borrow().clone())
        }
        fn list_segments(&self) -> Result<Vec<RemoteSegmentEntry>> {
            Ok(self.segments.borrow().clone())
        }
        fn read_segment(&self, _rel_path: &str) -> Result<Vec<u8>> {
            Err(anyhow::anyhow!("not found"))
        }
        fn read_segments_batch(&self, _rels: &[String], _c: usize) -> Result<Vec<Vec<u8>>> {
            if let Some(snap_id) = self.read_seg_not_found_switch.borrow_mut().take() {
                if !snap_id.is_empty() {
                    *self.manifest.borrow_mut() = Some(SyncManifest {
                        protocol_v: 2,
                        cipher: "none".into(),
                        key_fingerprint: None,
                        latest_snapshot: Some(snap_id),
                        created_at: "2026-01-21T00:00:00Z".into(),
                    });
                }
            }
            Err(anyhow::anyhow!("segment not found (GC'd)"))
        }
        fn list_snapshot_chunks(&self) -> Result<Vec<String>> {
            Ok(self.snap_chunks.borrow().keys().cloned().collect())
        }
        fn read_snapshot_manifest(&self, name: &str) -> Result<Vec<u8>> {
            self.snap_manifests
                .borrow()
                .get(name)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("missing snap manifest"))
        }
        fn read_snapshot_chunks_batch(&self, names: &[String], _c: usize) -> Result<Vec<Vec<u8>>> {
            names
                .iter()
                .map(|n| {
                    self.snap_chunks
                        .borrow()
                        .get(n)
                        .cloned()
                        .ok_or_else(|| anyhow::anyhow!("missing chunk"))
                })
                .collect()
        }
        fn push_segments(&self, m: &SyncManifest, _u: &[PendingUpload], _msg: &str) -> Result<PushOutcome> {
            let mut q = self.push_seg_outcomes.borrow_mut();
            if !q.is_empty() {
                let out = q.remove(0);
                if matches!(out, PushOutcome::NonFastForward) {
                    if let Some(snap_id) = self.read_seg_not_found_switch.borrow_mut().take() {
                        *self.manifest.borrow_mut() = Some(SyncManifest {
                            protocol_v: 2,
                            cipher: "none".into(),
                            key_fingerprint: None,
                            latest_snapshot: Some(snap_id),
                            created_at: "2026-01-21T00:00:00Z".into(),
                        });
                    }
                }
                return Ok(out);
            }
            *self.manifest.borrow_mut() = Some(m.clone());
            Ok(PushOutcome::NothingToPush)
        }
        fn push_compaction(
            &self,
            _eh: Option<&str>,
            m: &SyncManifest,
            s: &SnapshotUpload,
            _del: &[String],
            _msg: &str,
        ) -> Result<PushOutcome> {
            if *self.fail_push_comp.borrow() {
                return Err(anyhow::anyhow!("simulated push_compaction failure"));
            }
            *self.manifest.borrow_mut() = Some(m.clone());
            self.snap_manifests
                .borrow_mut()
                .insert(s.remote_manifest_filename.clone(), s.manifest_bytes.clone());
            for (k, v) in &s.chunks {
                self.snap_chunks.borrow_mut().insert(k.clone(), v.clone());
            }
            Ok(self.push_comp_outcome.borrow().clone())
        }
    }

    let edge_home = tmp.path().join("edge_store");
    let edge_store = Arc::new(Store::open(&edge_home)?);
    upsert_memory(&edge_store, "me1", "edge.k1", "Edge", "Body", None);
    let mut edge_cfg = SyncConfig::default();
    edge_cfg.enabled = true;
    edge_cfg.backend = "git".into();
    edge_cfg.compact_gc_grace_secs = 600;
    let edge_eng = SyncEngine::new(edge_store.clone(), edge_cfg);

    let now_ms = chrono::Utc::now().timestamp_millis();
    let edge_remote = EdgeRemote {
        head: RefCell::new(Some("h0".into())),
        manifest: RefCell::new(None),
        segments: RefCell::new(vec![
            // Cipher mismatch entry (.enc when cipher is none) -> line 956
            RemoteSegmentEntry {
                rel_path: "ops/rep_x/00000001-0123456789abcdef.seg.zst.enc".into(),
                replica_id: "rep_x".into(),
                filename: "00000001-0123456789abcdef.seg.zst.enc".into(),
                modified_ms: Some(now_ms),
            },
        ]),
        snap_manifests: RefCell::new(Default::default()),
        snap_chunks: RefCell::new(Default::default()),
        // Pre-compact push: 1st NFF -> retry -> 2nd NothingToPush (covers 381, 389-397), and push_compaction head: None (covers 526)
        push_seg_outcomes: RefCell::new(vec![
            PushOutcome::NonFastForward,
            PushOutcome::NothingToPush,
        ]),
        push_comp_outcome: RefCell::new(PushOutcome::Pushed {
            count: 1,
            head: None,
        }),
        fail_push_comp: RefCell::new(false),
        read_seg_not_found_switch: RefCell::new(None),
    };
    edge_remote.segments.borrow_mut().clear();
    let comp_edge = edge_eng.compact_with_remote(&edge_remote, false)?;
    assert_eq!(comp_edge.remote_head.as_deref(), Some("h0"));
    let valid_snap_id = comp_edge.snapshot_id.clone();

    // Auto-compaction inside `sync_with_remote` gracefully ignores `Err` from `execute_remote_compaction_locked` (covers sync/src/lib.rs:318)
    let mut auto_fail_cfg = SyncConfig::default();
    auto_fail_cfg.enabled = true;
    auto_fail_cfg.backend = "git".into();
    auto_fail_cfg.compact_min_segments = 1;
    auto_fail_cfg.compact_min_interval_secs = 0;
    let auto_fail_eng = SyncEngine::new(edge_store.clone(), auto_fail_cfg);
    let rep_id_edge = edge_store.replica().replica_id;
    *edge_remote.segments.borrow_mut() = vec![RemoteSegmentEntry {
        rel_path: format!("ops/{}/00000001-0123456789abcdef.seg.zst", rep_id_edge),
        replica_id: rep_id_edge,
        filename: "00000001-0123456789abcdef.seg.zst".into(),
        modified_ms: Some(now_ms),
    }];
    *edge_remote.push_seg_outcomes.borrow_mut() = vec![PushOutcome::NothingToPush];
    *edge_remote.fail_push_comp.borrow_mut() = true;
    let r_auto_err = auto_fail_eng.sync_with_remote(&edge_remote, true)?;
    assert!(!r_auto_err.compacted);
    *edge_remote.fail_push_comp.borrow_mut() = false;

    // Pre-compact push exhausted retries (covers 383-388)
    let exhaust_home = tmp.path().join("edge_exhaust");
    let exhaust_store = Arc::new(Store::open(&exhaust_home)?);
    upsert_memory(&exhaust_store, "mx1", "ex.k1", "Ex", "Body", None);
    let mut exhaust_cfg = SyncConfig::default();
    exhaust_cfg.enabled = true;
    exhaust_cfg.backend = "git".into();
    let exhaust_eng = SyncEngine::new(exhaust_store.clone(), exhaust_cfg);
    *edge_remote.manifest.borrow_mut() = None;
    edge_remote.segments.borrow_mut().clear();
    *edge_remote.push_seg_outcomes.borrow_mut() = vec![PushOutcome::NonFastForward; 16];
    let exhaust_err = exhaust_eng
        .compact_with_remote(&edge_remote, false)
        .unwrap_err()
        .to_string();
    assert!(exhaust_err.contains("pre-compaction push rejected"));

    // GC filter branches during compaction (956 cipher mismatch, 959 non-seq, 963 seq > covered, 967-969 grace window)
    *edge_remote.push_seg_outcomes.borrow_mut() = vec![PushOutcome::NothingToPush];
    *edge_remote.segments.borrow_mut() = vec![
        RemoteSegmentEntry {
            rel_path: "ops/rep_x/00000001-0123456789abcdef.seg.zst.enc".into(),
            replica_id: "rep_x".into(),
            filename: "00000001-0123456789abcdef.seg.zst.enc".into(),
            modified_ms: Some(now_ms),
        },
        RemoteSegmentEntry {
            rel_path: "ops/rep_x/notaseq.seg.zst".into(),
            replica_id: "rep_x".into(),
            filename: "notaseq.seg.zst".into(),
            modified_ms: Some(now_ms),
        },
        RemoteSegmentEntry {
            rel_path: "ops/rep_other/00000099-0123456789abcdef.seg.zst".into(),
            replica_id: "rep_other".into(),
            filename: "00000099-0123456789abcdef.seg.zst".into(),
            modified_ms: Some(now_ms),
        },
        RemoteSegmentEntry {
            rel_path: format!(
                "ops/{}/00000001-0123456789abcdef.seg.zst",
                edge_store.replica().replica_id
            ),
            replica_id: edge_store.replica().replica_id,
            filename: "00000001-0123456789abcdef.seg.zst".into(),
            modified_ms: Some(now_ms),
        },
    ];
    // Run execute_remote_compaction via compact_with_remote when segments list is empty during pull, or test select_segments_for_remote_gc via compact_with_remote after clearing segments for pull:
    // Note: compact_with_remote calls pull_or_bootstrap first, which validates segment filenames; so test GC filter on valid segments first, and malformed segment error separately!
    *edge_remote.segments.borrow_mut() = vec![
        RemoteSegmentEntry {
            rel_path: "ops/rep_x/00000001-0123456789abcdef.seg.zst.enc".into(),
            replica_id: "rep_x".into(),
            filename: "00000001-0123456789abcdef.seg.zst.enc".into(),
            modified_ms: Some(now_ms),
        },
    ];
    assert!(exhaust_eng.sync_with_remote(&edge_remote, true).is_err());

    // Malformed segment name without seq/hash -> covers 814-819
    *edge_remote.segments.borrow_mut() = vec![RemoteSegmentEntry {
        rel_path: "ops/rep_x/badname.seg.zst".into(),
        replica_id: "rep_x".into(),
        filename: "badname.seg.zst".into(),
        modified_ms: Some(now_ms),
    }];
    assert!(exhaust_eng.sync_with_remote(&edge_remote, true).is_err());

    // In-flight GC NotFound fallback:
    // Case A: refreshed manifest still has no snapshot -> propagates Err (covers 690-692, 703, 705)
    *edge_remote.segments.borrow_mut() = vec![RemoteSegmentEntry {
        rel_path: "ops/rep_x/00000001-0123456789abcdef.seg.zst".into(),
        replica_id: "rep_x".into(),
        filename: "00000001-0123456789abcdef.seg.zst".into(),
        modified_ms: Some(now_ms),
    }];
    *edge_remote.read_seg_not_found_switch.borrow_mut() = Some(String::new());
    assert!(exhaust_eng.sync_with_remote(&edge_remote, true).is_err());

    // Case B: refreshed manifest switches to valid_snap_id (and covered segment is skipped at 815!) -> succeeds via snapshot bootstrap (covers 690-702 & 815 & 738 when chunk cached!)
    let snap_m_bytes = edge_remote
        .snap_manifests
        .borrow()
        .get(&format!("{}.json", valid_snap_id))
        .unwrap()
        .clone();
    let parsed_snap: kernel_store::SnapshotManifest = serde_json::from_slice(&snap_m_bytes)?;
    // Pre-cache first chunk in exhaust_store so bootstrap hits `!chunk_path.exists() == false` (738)!
    let first_ch = &parsed_snap.chunks[0];
    let first_ch_bytes = edge_remote
        .snap_chunks
        .borrow()
        .get(&format!("{}.chunk.zst", first_ch.blake3_hash))
        .unwrap()
        .clone();
    fs::create_dir_all(kernel_store::SnapshotManager::chunks_dir(
        exhaust_store.store_dir(),
    ))?;
    fs::write(
        kernel_store::SnapshotManager::chunk_path(exhaust_store.store_dir(), &first_ch.blake3_hash),
        first_ch_bytes,
    )?;
    // Segment on remote is covered by valid_snap_id -> hits `seg_seq <= covered_seq { continue; }` (815)!
    *edge_remote.segments.borrow_mut() = vec![RemoteSegmentEntry {
        rel_path: format!(
            "ops/{}/00000001-0123456789abcdef.seg.zst",
            edge_store.replica().replica_id
        ),
        replica_id: edge_store.replica().replica_id,
        filename: "00000001-0123456789abcdef.seg.zst".into(),
        modified_ms: Some(now_ms),
    }];
    *edge_remote.manifest.borrow_mut() = None;
    *edge_remote.read_seg_not_found_switch.borrow_mut() = Some(valid_snap_id.clone());
    *edge_remote.push_seg_outcomes.borrow_mut() = vec![PushOutcome::NothingToPush];
    let r_inflight = exhaust_eng.sync_with_remote(&edge_remote, true)?;
    assert!(r_inflight.snapshot_bootstrapped);

    // Push NFF retry where concurrent peer compacted (covers 298: `retry_pull.snapshot_id.is_some()`)
    let nff_snap_home = tmp.path().join("edge_nff_snap");
    let nff_snap_store = Arc::new(Store::open(&nff_snap_home)?);
    upsert_memory(&nff_snap_store, "mn1", "nff.k1", "NFF", "Body", None);
    let mut nff_cfg = SyncConfig::default();
    nff_cfg.enabled = true;
    nff_cfg.backend = "git".into();
    let nff_eng = SyncEngine::new(nff_snap_store, nff_cfg);
    *edge_remote.manifest.borrow_mut() = None;
    edge_remote.segments.borrow_mut().clear();
    *edge_remote.read_seg_not_found_switch.borrow_mut() = Some(valid_snap_id.clone());
    *edge_remote.push_seg_outcomes.borrow_mut() = vec![
        PushOutcome::NonFastForward,
        PushOutcome::NothingToPush,
    ];
    let r_nff_snap = nff_eng.sync_with_remote(&edge_remote, true)?;
    assert_eq!(r_nff_snap.snapshot_id.as_deref(), Some(valid_snap_id.as_str()));

    // Snapshot manifest integrity checks: id mismatch (640-644), future format_v (647-651), chunk BLAKE3 mismatch (747-751)
    let guard_home = tmp.path().join("edge_guard");
    let guard_store = Arc::new(Store::open(&guard_home)?);
    let mut guard_cfg = SyncConfig::default();
    guard_cfg.enabled = true;
    guard_cfg.backend = "git".into();
    let guard_eng = SyncEngine::new(guard_store, guard_cfg);

    let mut wrong_id_snap = parsed_snap.clone();
    wrong_id_snap.snapshot_id = "different-id".into();
    edge_remote.snap_manifests.borrow_mut().insert(
        "snap-mismatch.json".into(),
        serde_json::to_vec(&wrong_id_snap)?,
    );
    *edge_remote.manifest.borrow_mut() = Some(SyncManifest {
        protocol_v: 2,
        cipher: "none".into(),
        key_fingerprint: None,
        latest_snapshot: Some("snap-mismatch".into()),
        created_at: "2026-01-21T00:00:00Z".into(),
    });
    assert!(guard_eng
        .sync_with_remote(&edge_remote, true)
        .unwrap_err()
        .to_string()
        .contains("id mismatch"));

    let mut future_snap = parsed_snap.clone();
    future_snap.snapshot_id = "snap-v99".into();
    future_snap.format_v = 99;
    edge_remote
        .snap_manifests
        .borrow_mut()
        .insert("snap-v99.json".into(), serde_json::to_vec(&future_snap)?);
    *edge_remote.manifest.borrow_mut() = Some(SyncManifest {
        protocol_v: 2,
        cipher: "none".into(),
        key_fingerprint: None,
        latest_snapshot: Some("snap-v99".into()),
        created_at: "2026-01-21T00:00:00Z".into(),
    });
    assert!(guard_eng
        .sync_with_remote(&edge_remote, true)
        .unwrap_err()
        .to_string()
        .contains("newer than supported"));

    // Tamper remote chunk bytes -> chunk BLAKE3 check fails closed (747-751)
    edge_remote.snap_chunks.borrow_mut().insert(
        format!("{}.chunk.zst", first_ch.blake3_hash),
        b"tampered-chunk".to_vec(),
    );
    *edge_remote.manifest.borrow_mut() = Some(SyncManifest {
        protocol_v: 2,
        cipher: "none".into(),
        key_fingerprint: None,
        latest_snapshot: Some(valid_snap_id),
        created_at: "2026-01-21T00:00:00Z".into(),
    });
    assert!(guard_eng
        .sync_with_remote(&edge_remote, true)
        .unwrap_err()
        .to_string()
        .contains("BLAKE3 integrity check"));

    Ok(())
}

#[test]
fn opendal_fs_hardening_atomic_writes_tmp_filtering_and_mountpoint_guards() -> Result<()> {
    use kernel_sync::opendal_remote::{
        build_hardened_fs_operator, detect_volume_mountpoint, OpenDalControlPlaneRemote,
    };
    use std::path::{Path, PathBuf};

    // 1. Standard OS volume mountpoint detection across macOS & Linux conventions
    assert_eq!(detect_volume_mountpoint(Path::new("relative/sync")), None);
    assert_eq!(detect_volume_mountpoint(Path::new("/tmp/local-sync")), None);
    assert_eq!(detect_volume_mountpoint(Path::new("/run/other/sync")), None);
    assert_eq!(
        detect_volume_mountpoint(Path::new("/Volumes/SyncDrive/memory-sync/cp")),
        Some(PathBuf::from("/Volumes/SyncDrive"))
    );
    assert_eq!(
        detect_volume_mountpoint(Path::new("/mnt/smb_share/cp")),
        Some(PathBuf::from("/mnt/smb_share"))
    );
    assert_eq!(
        detect_volume_mountpoint(Path::new("/media/demo/drive1/cp")),
        Some(PathBuf::from("/media/demo/drive1"))
    );
    assert_eq!(
        detect_volume_mountpoint(Path::new("/run/media/demo/drive2/cp")),
        Some(PathBuf::from("/run/media/demo/drive2"))
    );

    let tmp = tempfile::tempdir()?;

    // 2. Fail closed on empty root, unmounted volume, non-directory file root, missing parent, and missing sentinel
    assert!(build_hardened_fs_operator("   ", "").is_err());
    let unmounted_vol_root = "/Volumes/__cf_definitely_unmounted_test_vol_999__/memory-sync/cp";
    let err_vol = build_hardened_fs_operator(unmounted_vol_root, "").unwrap_err();
    assert!(err_vol.to_string().contains("unmounted volume"));
    assert!(!Path::new("/Volumes/__cf_definitely_unmounted_test_vol_999__").exists());

    let file_as_root = tmp.path().join("not_a_dir");
    fs::write(&file_as_root, b"occupied")?;
    assert!(build_hardened_fs_operator(&file_as_root.to_string_lossy(), "")
        .unwrap_err()
        .to_string()
        .contains("not a directory"));

    let missing_ancestor = tmp.path().join("disconnected_nas").join("cp");
    assert!(build_hardened_fs_operator(&missing_ancestor.to_string_lossy(), "")
        .unwrap_err()
        .to_string()
        .contains("parent directory"));
    assert!(!tmp.path().join("disconnected_nas").exists());

    // Relative & absolute mount_sentinel checks (fail closed BEFORE creating root or .tmp)
    let guarded_root = tmp.path().join("guarded-cp");
    let abs_sentinel = tmp.path().join("nas-online.flag");
    assert!(build_hardened_fs_operator(
        &guarded_root.to_string_lossy(),
        &abs_sentinel.to_string_lossy()
    )
    .is_err());
    assert!(!guarded_root.exists());
    assert!(build_hardened_fs_operator(&guarded_root.to_string_lossy(), ".mounted").is_err());
    assert!(!guarded_root.exists());

    // Present absolute sentinel succeeds and initializes leaf root + .tmp atomic write dir
    fs::write(&abs_sentinel, b"online")?;
    let _op_abs = build_hardened_fs_operator(
        &guarded_root.to_string_lossy(),
        &abs_sentinel.to_string_lossy(),
    )?;
    assert!(guarded_root.join(".tmp").is_dir());

    // Relative sentinel in parent directory OR inside root directory both succeed
    fs::write(tmp.path().join(".parent-sentinel"), b"ok")?;
    let _op_rel_parent =
        build_hardened_fs_operator(&guarded_root.to_string_lossy(), ".parent-sentinel")?;
    fs::write(guarded_root.join(".root-sentinel"), b"ok")?;
    let _op_rel_root =
        build_hardened_fs_operator(&guarded_root.to_string_lossy(), ".root-sentinel")?;

    // 3. Atomic writes via .tmp + strict .tmp/ filtering in list_entries_recursive / list_segments / list_snapshot_chunks
    let home = tmp.path().join("home-fs");
    let store = Arc::new(Store::open(&home)?);
    let mut cfg = SyncConfig::default();
    cfg.enabled = true;
    cfg.backend = "opendal".into();
    cfg.opendal.provider = "fs".into();
    cfg.opendal.root = guarded_root.to_string_lossy().to_string();
    cfg.opendal.mount_sentinel = ".root-sentinel".into();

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
    use std::collections::BTreeMap;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;

    #[derive(Clone)]
    struct MockObj {
        bytes: Vec<u8>,
        etag: String,
        last_modified_http: String,
        last_modified_iso: String,
    }

    struct MockS3State {
        objects: BTreeMap<String, MockObj>,
        etag_seq: u64,
        deleted_keys: Vec<String>,
        if_match_headers: Vec<String>,
        if_none_match_headers: Vec<String>,
        /// One-shot race hook triggered right when a snapshot manifest PUT finishes (between Step 2 & Step 3)
        race_on_snap_manifest_put: Option<Box<dyn FnOnce(&mut BTreeMap<String, MockObj>, &mut u64) + Send>>,
        /// One-shot race hook triggered right before initial meta/manifest.json PUT
        race_on_manifest_create: bool,
        fail_head_manifest_500: bool,
        fail_put_manifest_500: bool,
    }

    fn http_now() -> (String, String) {
        let now = chrono::Utc::now();
        (
            now.format("%a, %d %b %Y %H:%M:%S GMT").to_string(),
            now.format("%Y-%m-%dT%H:%M:%S.000Z").to_string(),
        )
    }

    fn http_past_secs(secs_ago: i64) -> (String, String) {
        let dt = chrono::Utc::now() - chrono::Duration::seconds(secs_ago);
        (
            dt.format("%a, %d %b %Y %H:%M:%S GMT").to_string(),
            dt.format("%Y-%m-%dT%H:%M:%S.000Z").to_string(),
        )
    }

    fn percent_decode(raw: &str) -> String {
        let bytes = raw.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' && i + 2 < bytes.len() {
                if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                    if let Ok(v) = u8::from_str_radix(hex, 16) {
                        out.push(v);
                        i += 3;
                        continue;
                    }
                }
            }
            out.push(bytes[i]);
            i += 1;
        }
        String::from_utf8_lossy(&out).to_string()
    }

    let state = Arc::new(Mutex::new(MockS3State {
        objects: BTreeMap::new(),
        etag_seq: 0,
        deleted_keys: Vec::new(),
        if_match_headers: Vec::new(),
        if_none_match_headers: Vec::new(),
        race_on_snap_manifest_put: None,
        race_on_manifest_create: false,
        fail_head_manifest_500: false,
        fail_put_manifest_500: false,
    }));
    let shutdown = Arc::new(AtomicBool::new(false));
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    listener.set_nonblocking(true)?;

    let srv_state = Arc::clone(&state);
    let srv_shutdown = Arc::clone(&shutdown);
    let srv_handle = std::thread::spawn(move || {
        while !srv_shutdown.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut req_line = String::new();
                    if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                        continue;
                    }
                    let mut parts = req_line.split_whitespace();
                    let method = parts.next().unwrap_or("").to_string();
                    let target = parts.next().unwrap_or("/").to_string();
                    let mut headers: BTreeMap<String, String> = BTreeMap::new();
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 {
                            break;
                        }
                        let trimmed = line.trim_end_matches(['\r', '\n']);
                        if trimmed.is_empty() {
                            break;
                        }
                        if let Some((k, v)) = trimmed.split_once(':') {
                            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
                        }
                    }
                    let content_len: usize = headers
                        .get("content-length")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(0);
                    let mut body = vec![0u8; content_len];
                    if content_len > 0 {
                        let _ = reader.read_exact(&mut body);
                    }

                    let (raw_path, query) = target.split_once('?').unwrap_or((&target, ""));
                    let decoded_path = percent_decode(raw_path);
                    let key = decoded_path
                        .trim_start_matches('/')
                        .strip_prefix("test-bkt/")
                        .or_else(|| decoded_path.trim_start_matches('/').strip_prefix("test-bkt"))
                        .unwrap_or("")
                        .trim_start_matches('/')
                        .to_string();

                    let mut st = srv_state.lock().unwrap();
                    let resp: Vec<u8> = match method.as_str() {
                        "HEAD" => {
                            if st.fail_head_manifest_500 && key.ends_with("meta/manifest.json") {
                                b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
                            } else if let Some(obj) = st.objects.get(&key) {
                                format!(
                                    "HTTP/1.1 200 OK\r\nETag: {}\r\nContent-Length: {}\r\nLast-Modified: {}\r\nConnection: close\r\n\r\n",
                                    obj.etag,
                                    obj.bytes.len(),
                                    obj.last_modified_http
                                )
                                .into_bytes()
                            } else {
                                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
                            }
                        }
                        "GET" if query.contains("list-type=2") => {
                            let prefix = query
                                .split('&')
                                .find_map(|kv| kv.strip_prefix("prefix="))
                                .map(percent_decode)
                                .unwrap_or_default();
                            let mut xml = String::from(
                                "<?xml version=\"1.0\" encoding=\"UTF-8\"?><ListBucketResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><Name>test-bkt</Name><IsTruncated>false</IsTruncated>",
                            );
                            for (k, obj) in &st.objects {
                                if k.starts_with(&prefix) {
                                    xml.push_str(&format!(
                                        "<Contents><Key>{}</Key><LastModified>{}</LastModified><ETag>{}</ETag><Size>{}</Size></Contents>",
                                        k,
                                        obj.last_modified_iso,
                                        obj.etag,
                                        obj.bytes.len()
                                    ));
                                }
                            }
                            xml.push_str("</ListBucketResult>");
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                xml.len(),
                                xml
                            )
                            .into_bytes()
                        }
                        "GET" => {
                            if let Some(obj) = st.objects.get(&key) {
                                let mut out = format!(
                                    "HTTP/1.1 200 OK\r\nETag: {}\r\nContent-Length: {}\r\nLast-Modified: {}\r\nConnection: close\r\n\r\n",
                                    obj.etag,
                                    obj.bytes.len(),
                                    obj.last_modified_http
                                )
                                .into_bytes();
                                out.extend_from_slice(&obj.bytes);
                                out
                            } else {
                                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
                            }
                        }
                        "PUT" => {
                            if st.fail_put_manifest_500 && key.ends_with("meta/manifest.json") {
                                b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
                            } else {
                                if st.race_on_manifest_create
                                    && key.ends_with("meta/manifest.json")
                                    && !st.objects.contains_key(&key)
                                {
                                    st.race_on_manifest_create = false;
                                    st.etag_seq += 1;
                                    let (lm_http, lm_iso) = http_now();
                                    let raced_m = SyncManifest {
                                        protocol_v: 2,
                                        cipher: "none".into(),
                                        key_fingerprint: None,
                                        latest_snapshot: None,
                                        created_at: now_utc_rfc3339(),
                                    };
                                    let et = format!("\"etag-{}\"", st.etag_seq);
                                    st.objects.insert(
                                        key.clone(),
                                        MockObj {
                                            bytes: serde_json::to_vec(&raced_m).unwrap(),
                                            etag: et,
                                            last_modified_http: lm_http,
                                            last_modified_iso: lm_iso,
                                        },
                                    );
                                }

                                let if_none_match = headers.get("if-none-match").cloned();
                                let if_match = headers.get("if-match").cloned();
                                if let Some(v) = &if_none_match {
                                    st.if_none_match_headers.push(v.clone());
                                }
                                if let Some(v) = &if_match {
                                    st.if_match_headers.push(v.clone());
                                }

                                let precondition_failed = (if_none_match.as_deref() == Some("*")
                                    && st.objects.contains_key(&key))
                                    || if_match.as_deref().is_some_and(|want| {
                                        st.objects.get(&key).map(|o| o.etag.as_str()) != Some(want)
                                    });

                                if precondition_failed {
                                    b"HTTP/1.1 412 Precondition Failed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
                                } else {
                                    st.etag_seq += 1;
                                    let etag = format!("\"etag-{}\"", st.etag_seq);
                                    let (lm_http, lm_iso) = http_now();
                                    st.objects.insert(
                                        key.clone(),
                                        MockObj {
                                            bytes: body,
                                            etag: etag.clone(),
                                            last_modified_http: lm_http,
                                            last_modified_iso: lm_iso,
                                        },
                                    );
                                    if key.contains("/snapshots/manifests/") {
                                        if let Some(hook) = st.race_on_snap_manifest_put.take() {
                                            let mut seq = st.etag_seq;
                                            hook(&mut st.objects, &mut seq);
                                            st.etag_seq = seq;
                                        }
                                    }
                                    format!(
                                        "HTTP/1.1 200 OK\r\nETag: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                        etag
                                    )
                                    .into_bytes()
                                }
                            }
                        }
                        "DELETE" => {
                            st.objects.remove(&key);
                            st.deleted_keys.push(key);
                            b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
                        }
                        _ => b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
                    };
                    drop(st);
                    let _ = stream.write_all(&resp);
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let tmp = tempfile::tempdir()?;
    let home_a = tmp.path().join("home-s3-a");
    let mut cfg = SyncConfig::default();
    cfg.enabled = true;
    cfg.backend = "opendal".into();
    cfg.encryption = SyncEncryptionMode::None;
    cfg.compact_gc_grace_secs = 3600;
    cfg.opendal.provider = "s3".into();
    cfg.opendal.bucket = "test-bkt".into();
    cfg.opendal.region = "us-east-1".into();
    cfg.opendal.endpoint = format!("http://127.0.0.1:{}", addr.port());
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
    state.lock().unwrap().race_on_manifest_create = true;
    let init_manifest = SyncManifest {
        protocol_v: 2,
        cipher: "none".into(),
        key_fingerprint: None,
        latest_snapshot: None,
        created_at: now_utc_rfc3339(),
    };
    let race_seg_out = remote.push_segments(
        &init_manifest,
        &[PendingUpload {
            replica_id: "rep_a".into(),
            remote_filename: "000001-0123456789abcdef.seg.zst".into(),
            bytes: b"seg-bytes".to_vec(),
        }],
        "init",
    )?;
    assert_eq!(race_seg_out, PushOutcome::NonFastForward);
    assert!(!state
        .lock()
        .unwrap()
        .objects
        .contains_key("cp/ops/rep_a/000001-0123456789abcdef.seg.zst"));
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
    let snap_init = SnapshotUpload {
        snapshot_id: "snap-init".into(),
        remote_manifest_filename: "snap-init.json".into(),
        manifest_bytes: b"{}".to_vec(),
        chunks: vec![("c-init.chunk.zst".into(), b"chunk-init".to_vec())],
        active_remote_chunk_filenames: vec!["c-init.chunk.zst".into()],
        gc_grace_secs: 0,
    };
    let mut m_init = init_manifest.clone();
    m_init.latest_snapshot = Some("snap-init".into());
    assert_eq!(
        remote.push_compaction(None, &m_init, &snap_init, &[], "init-race")?,
        PushOutcome::NonFastForward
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
    let snap1_manifest_key = format!("cp/snapshots/manifests/{}.json", comp1.snapshot_id);
    assert!(state.lock().unwrap().objects.contains_key(&snap1_manifest_key));

    // 3. Concurrent compaction race on meta/manifest.json via If-Match!
    // Inject a concurrent replica update BETWEEN Step 2 (snapshot manifest PUT) and Step 3 (meta/manifest.json CAS PUT):
    // Step 3 MUST get HTTP 412 -> ErrorKind::ConditionNotMatch -> NonFastForward WITHOUT deleting the concurrent replica's snapshot/chunks,
    // and SyncEngine MUST automatically retry (push_retries == 1) and succeed on attempt 2!
    upsert_memory(&store_a, "m_s3_2", "s3.cas.2", "CAS Two", "Second body", None);
    let peer_snap_key = "cp/snapshots/manifests/snap-peer-winner.json".to_string();
    let peer_chunk_key = "cp/snapshots/chunks/peer-winner.chunk.zst".to_string();
    {
        let mut st = state.lock().unwrap();
        let peer_sk = peer_snap_key.clone();
        let peer_ck = peer_chunk_key.clone();
        let snap1_id = comp1.snapshot_id.clone();
        st.race_on_snap_manifest_put = Some(Box::new(move |objs, seq| {
            let (lm_http, lm_iso) = http_now();
            // Simulate concurrent replica switching meta/manifest.json to a new ETag while keeping a valid readable snapshot
            *seq += 1;
            let new_etag = format!("\"etag-peer-{}\"", *seq);
            let peer_manifest = SyncManifest {
                protocol_v: 2,
                cipher: "none".into(),
                key_fingerprint: None,
                latest_snapshot: Some(snap1_id),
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

    shutdown.store(true, Ordering::Relaxed);
    let _ = srv_handle.join();
    Ok(())
}

#[test]
fn partial_segment_batch_failure_retry_and_corrupt_cached_chunk_recovery() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let bucket_dir = tmp.path().join("od_bucket");
    fs::create_dir_all(&bucket_dir)?;

    let mut cfg = SyncConfig::default();
    cfg.enabled = true;
    cfg.backend = "opendal".into();
    cfg.opendal.provider = "fs".into();
    cfg.opendal.root = bucket_dir.to_string_lossy().to_string();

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
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("zst"))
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
    assert!(first_err.to_string().contains("BLAKE3 integrity check"));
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
    fs::copy(&remote_segs[0], c_rep_a_dir.join(remote_segs[0].file_name().unwrap()))?;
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
    cfg_empty.opendal.provider = "fs".into();
    cfg_empty.opendal.root = empty_bucket.to_string_lossy().to_string();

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
    cfg_div.opendal.provider = "fs".into();
    cfg_div.opendal.root = div_bucket.to_string_lossy().to_string();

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
    cfg.opendal.provider = "fs".into();
    cfg.opendal.root = bucket.to_string_lossy().to_string();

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
        ) -> Result<PushOutcome> {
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
    cfg.opendal.provider = "fs".into();
    cfg.opendal.root = bucket.to_string_lossy().to_string();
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
    assert!(comp_b.remote_segments_deleted >= 1);
    let check_remote = OpenDalControlPlaneRemote::from_store(&store_b, &cfg)?;
    assert!(
        check_remote.list_segments()?.is_empty(),
        "remote segments should be GC'd after Mac B compact --prune-now"
    );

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
        ) -> Result<PushOutcome> {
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
