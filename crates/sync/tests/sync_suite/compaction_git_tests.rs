use anyhow::Result;
use kernel_core::config::SyncConfig;
use kernel_store::Store;
use kernel_sync::git_remote::GitControlPlaneRemote;
use kernel_sync::transport::{
    CompactionPushOutcome, ControlPlaneRemote, PendingUpload, PushOutcome, RemoteSegmentEntry,
    SnapshotUpload, SyncManifest, SyncRemoteError,
};
use kernel_sync::SyncEngine;
use std::cell::RefCell;
use std::fs;
use std::process::Command;
use std::sync::Arc;

use crate::sync_harness::*;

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
    let mut enc_dummy = kernel_core::protocol::ENC_MAGIC.to_vec();
    enc_dummy.extend_from_slice(b"{}");
    let snap_up = SnapshotUpload {
        snapshot_id: "snap-cas".into(),
        remote_manifest_filename: "snap-cas.json.enc".into(),
        manifest_bytes: enc_dummy.clone(),
        chunks: vec![("c.chunk.zst.enc".into(), enc_dummy.clone())],
        active_remote_chunk_filenames: vec!["c.chunk.zst.enc".into()],
        gc_grace_secs: 0,
        gc_max_epoch: Some(0),
    };
    assert_eq!(
        git_remote_a.push_compaction(Some("0000000000000000000000000000000000000000"), &cur_m, &snap_up, &[], "cas")?,
        CompactionPushOutcome::NonFastForward
    );
    let real_head = git_remote_a.fetch_and_reset()?;
    assert!(git_remote_a
        .push_compaction(real_head.as_deref(), &cur_m, &snap_up, &["invalid/rel".into()], "bad")
        .is_err());
    let mut tiny_git = cfg.git.clone();
    tiny_git.max_segment_mb = 1;
    let tiny_git_remote = GitControlPlaneRemote::new(&home_a, tiny_git)?;
    let mut huge_chunk = vec![0u8; 2 * 1024 * 1024];
    huge_chunk[..8].copy_from_slice(kernel_core::protocol::ENC_MAGIC);
    let huge_snap = SnapshotUpload {
        snapshot_id: "snap-huge".into(),
        remote_manifest_filename: "snap-huge.json.enc".into(),
        manifest_bytes: enc_dummy,
        chunks: vec![("huge.chunk.zst.enc".into(), huge_chunk)],
        active_remote_chunk_filenames: vec![],
        gc_grace_secs: 0,
        gc_max_epoch: Some(0),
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
        push_comp_outcome: RefCell<CompactionPushOutcome>,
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
        fn read_segment(&self, rel_path: &str) -> Result<Vec<u8>> {
            Err(anyhow::Error::new(SyncRemoteError::NotFound {
                path: rel_path.to_string(),
            }))
        }
        fn read_segments_batch(&self, rels: &[String], _c: usize) -> Result<Vec<Vec<u8>>> {
            if let Some(snap_id) = self.read_seg_not_found_switch.borrow_mut().take() {
                if !snap_id.is_empty() {
                    let edge_c = test_sync_cipher();
                    *self.manifest.borrow_mut() = Some(SyncManifest {
                        protocol_v: kernel_sync::transport::SYNC_PROTOCOL_VERSION,
                        min_cli_version: None,
                        cipher: edge_c.name().into(),
                        key_fingerprint: edge_c.key_fingerprint(),
                        latest_snapshot: Some(snap_id),
                        manifest_epoch: 1,
                        created_at: "2026-01-21T00:00:00Z".into(),
                    });
                }
            }
            Err(anyhow::Error::new(SyncRemoteError::NotFound {
                path: rels.first().cloned().unwrap_or_else(|| "ops/missing".into()),
            }))
        }
        fn list_snapshot_chunks(&self) -> Result<Vec<String>> {
            Ok(self.snap_chunks.borrow().keys().cloned().collect())
        }
        fn read_snapshot_manifest(&self, name: &str) -> Result<Vec<u8>> {
            self.snap_manifests
                .borrow()
                .get(name)
                .cloned()
                .ok_or_else(|| {
                    anyhow::Error::new(SyncRemoteError::NotFound {
                        path: format!("snapshots/manifests/{}", name),
                    })
                })
        }
        fn read_snapshot_chunks_batch(&self, names: &[String], _c: usize) -> Result<Vec<Vec<u8>>> {
            names
                .iter()
                .map(|n| {
                    self.snap_chunks
                        .borrow()
                        .get(n)
                        .cloned()
                        .ok_or_else(|| {
                            anyhow::Error::new(SyncRemoteError::NotFound {
                                path: format!("snapshots/chunks/{}", n),
                            })
                        })
                })
                .collect()
        }
        fn push_segments(&self, m: &SyncManifest, _u: &[PendingUpload], _msg: &str) -> Result<PushOutcome> {
            let mut q = self.push_seg_outcomes.borrow_mut();
            if !q.is_empty() {
                let out = q.remove(0);
                if matches!(out, PushOutcome::NonFastForward) {
                    if let Some(snap_id) = self.read_seg_not_found_switch.borrow_mut().take() {
                        let edge_c = test_sync_cipher();
                        *self.manifest.borrow_mut() = Some(SyncManifest {
                            protocol_v: kernel_sync::transport::SYNC_PROTOCOL_VERSION,
                            min_cli_version: None,
                            cipher: edge_c.name().into(),
                            key_fingerprint: edge_c.key_fingerprint(),
                            latest_snapshot: Some(snap_id),
                            manifest_epoch: 1,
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
        ) -> Result<CompactionPushOutcome> {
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

    let edge_cipher = test_sync_cipher();
    let edge_home = tmp.path().join("edge_store");
    let edge_store = Arc::new(Store::open(&edge_home)?);
    ensure_test_sync_key(&edge_home);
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
            // Cipher mismatch entry (plaintext .seg.zst when cipher is xchacha20poly1305)
            RemoteSegmentEntry {
                rel_path: "ops/rep_x/00000001-0123456789abcdef.seg.zst".into(),
                replica_id: "rep_x".into(),
                filename: "00000001-0123456789abcdef.seg.zst".into(),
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
        push_comp_outcome: RefCell::new(CompactionPushOutcome::Pushed {
            count: 1,
            deleted_segments: 0,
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
    let edge_snap = edge_store.latest_local_snapshot()?.expect("edge snapshot");
    let covered_edge_key = edge_snap
        .covered_segment_names
        .iter()
        .next()
        .cloned()
        .expect("covered segment name");
    let (rep_id_edge, covered_edge_fname) = covered_edge_key
        .split_once('/')
        .map(|(r, f)| (r.to_string(), f.to_string()))
        .expect("rep/fname");
    let covered_edge_rname = edge_cipher.remote_filename(&covered_edge_fname);
    *edge_remote.segments.borrow_mut() = vec![RemoteSegmentEntry {
        rel_path: format!("ops/{}/{}", rep_id_edge, covered_edge_rname),
        replica_id: rep_id_edge.clone(),
        filename: covered_edge_rname.clone(),
        modified_ms: Some(now_ms),
    }];
    *edge_remote.push_seg_outcomes.borrow_mut() = vec![PushOutcome::NothingToPush];
    *edge_remote.fail_push_comp.borrow_mut() = true;
    let r_auto_err = auto_fail_eng.sync_with_remote(&edge_remote, true)?;
    assert!(!r_auto_err.compacted);
    *edge_remote.fail_push_comp.borrow_mut() = false;

    // Unified sync push exhausted retries
    let exhaust_home = tmp.path().join("edge_exhaust");
    let exhaust_store = Arc::new(Store::open(&exhaust_home)?);
    ensure_test_sync_key(&exhaust_home);
    upsert_memory(&exhaust_store, "mx1", "ex.k1", "Ex", "Body", None);
    let mut exhaust_cfg = SyncConfig::default();
    exhaust_cfg.enabled = true;
    exhaust_cfg.backend = "git".into();
    let exhaust_eng = SyncEngine::new(exhaust_store.clone(), exhaust_cfg);
    *edge_remote.manifest.borrow_mut() = None;
    edge_remote.segments.borrow_mut().clear();
    *edge_remote.push_seg_outcomes.borrow_mut() = vec![PushOutcome::NonFastForward; 16];
    let exhaust_err = exhaust_eng
        .sync_with_remote(&edge_remote, true)
        .unwrap_err()
        .to_string();
    assert!(exhaust_err.contains("remote push rejected after"));

    // Cipher mismatch entry during pull -> fails closed
    *edge_remote.push_seg_outcomes.borrow_mut() = vec![PushOutcome::NothingToPush];
    *edge_remote.segments.borrow_mut() = vec![RemoteSegmentEntry {
        rel_path: "ops/rep_x/00000001-0123456789abcdef.seg.zst".into(),
        replica_id: "rep_x".into(),
        filename: "00000001-0123456789abcdef.seg.zst".into(),
        modified_ms: Some(now_ms),
    }];
    assert!(exhaust_eng.sync_with_remote(&edge_remote, true).is_err());

    // Malformed segment name without seq/hash -> covers 814-819
    *edge_remote.segments.borrow_mut() = vec![RemoteSegmentEntry {
        rel_path: "ops/rep_x/badname.seg.zst.enc".into(),
        replica_id: "rep_x".into(),
        filename: "badname.seg.zst.enc".into(),
        modified_ms: Some(now_ms),
    }];
    assert!(exhaust_eng.sync_with_remote(&edge_remote, true).is_err());

    // In-flight GC NotFound fallback:
    // Case A: refreshed manifest still has no snapshot -> propagates Err (covers 690-692, 703, 705)
    *edge_remote.segments.borrow_mut() = vec![RemoteSegmentEntry {
        rel_path: "ops/rep_x/00000001-0123456789abcdef.seg.zst.enc".into(),
        replica_id: "rep_x".into(),
        filename: "00000001-0123456789abcdef.seg.zst.enc".into(),
        modified_ms: Some(now_ms),
    }];
    *edge_remote.read_seg_not_found_switch.borrow_mut() = Some(String::new());
    assert!(exhaust_eng.sync_with_remote(&edge_remote, true).is_err());

    // Case B: refreshed manifest switches to valid_snap_id (and covered segment is skipped!) -> succeeds via snapshot bootstrap (and hits cached chunk skip!)
    let snap_m_plain_name = edge_cipher.plain_snapshot_manifest_name(1, &valid_snap_id)?;
    let snap_m_rname = edge_cipher.remote_snapshot_manifest_name(1, &valid_snap_id)?;
    let snap_m_wire = edge_remote
        .snap_manifests
        .borrow()
        .get(&snap_m_rname)
        .unwrap()
        .clone();
    let snap_m_bytes = edge_cipher.decode_segment(
        &format!("snapshots/manifests/{snap_m_plain_name}"),
        &snap_m_wire,
    )?;
    let parsed_snap: kernel_store::SnapshotManifest = serde_json::from_slice(&snap_m_bytes)?;
    // Pre-cache first chunk in exhaust_store so bootstrap hits `!chunk_path.exists() == false`!
    let first_ch = &parsed_snap.chunks[0];
    let first_ch_plain_name = edge_cipher.plain_chunk_name(
        first_ch.remote_epoch,
        &first_ch.origin_snapshot_id,
        &first_ch.blake3_hash,
    )?;
    let first_ch_rname = edge_cipher.remote_chunk_name(
        first_ch.remote_epoch,
        &first_ch.origin_snapshot_id,
        &first_ch.blake3_hash,
    )?;
    let first_ch_wire = edge_remote
        .snap_chunks
        .borrow()
        .get(&first_ch_rname)
        .unwrap()
        .clone();
    let first_ch_bytes = edge_cipher.decode_segment(
        &format!("snapshots/chunks/{first_ch_plain_name}"),
        &first_ch_wire,
    )?;
    fs::create_dir_all(kernel_store::SnapshotManager::chunks_dir(
        exhaust_store.store_dir(),
    ))?;
    fs::write(
        kernel_store::SnapshotManager::chunk_path(exhaust_store.store_dir(), &first_ch.blake3_hash),
        first_ch_bytes,
    )?;
    // Segment on remote is covered by valid_snap_id -> hits exact content-addressed skip!
    *edge_remote.segments.borrow_mut() = vec![RemoteSegmentEntry {
        rel_path: format!("ops/{}/{}", rep_id_edge, covered_edge_rname),
        replica_id: rep_id_edge,
        filename: covered_edge_rname,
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
    ensure_test_sync_key(&nff_snap_home);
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
    ensure_test_sync_key(&guard_home);
    let mut guard_cfg = SyncConfig::default();
    guard_cfg.enabled = true;
    guard_cfg.backend = "git".into();
    let guard_eng = SyncEngine::new(guard_store, guard_cfg);

    let mut wrong_id_snap = parsed_snap.clone();
    wrong_id_snap.snapshot_id = "different-id".into();
    let wrong_id_wire = edge_cipher.encode_segment(
        "snapshots/manifests/e1-snap-mismatch.json",
        &serde_json::to_vec(&wrong_id_snap)?,
    )?;
    edge_remote
        .snap_manifests
        .borrow_mut()
        .insert("e1-snap-mismatch.json.enc".into(), wrong_id_wire);
    *edge_remote.manifest.borrow_mut() = Some(SyncManifest {
        protocol_v: kernel_sync::transport::SYNC_PROTOCOL_VERSION,
        min_cli_version: None,
        cipher: edge_cipher.name().into(),
        key_fingerprint: edge_cipher.key_fingerprint(),
        latest_snapshot: Some("snap-mismatch".into()),
        manifest_epoch: 1,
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
    let future_wire = edge_cipher.encode_segment(
        "snapshots/manifests/e1-snap-v99.json",
        &serde_json::to_vec(&future_snap)?,
    )?;
    edge_remote
        .snap_manifests
        .borrow_mut()
        .insert("e1-snap-v99.json.enc".into(), future_wire);
    *edge_remote.manifest.borrow_mut() = Some(SyncManifest {
        protocol_v: kernel_sync::transport::SYNC_PROTOCOL_VERSION,
        min_cli_version: None,
        cipher: edge_cipher.name().into(),
        key_fingerprint: edge_cipher.key_fingerprint(),
        latest_snapshot: Some("snap-v99".into()),
        manifest_epoch: 1,
        created_at: "2026-01-21T00:00:00Z".into(),
    });
    assert!(guard_eng
        .sync_with_remote(&edge_remote, true)
        .unwrap_err()
        .to_string()
        .contains("unsupported snapshot format_v"));

    // Encrypt wrong plaintext under valid key -> AEAD succeeds, chunk BLAKE3 check fails closed
    let tampered_chunk_wire = edge_cipher.encode_segment(
        &format!("snapshots/chunks/{first_ch_plain_name}"),
        b"tampered-chunk",
    )?;
    edge_remote
        .snap_chunks
        .borrow_mut()
        .insert(first_ch_rname, tampered_chunk_wire);
    *edge_remote.manifest.borrow_mut() = Some(SyncManifest {
        protocol_v: kernel_sync::transport::SYNC_PROTOCOL_VERSION,
        min_cli_version: None,
        cipher: edge_cipher.name().into(),
        key_fingerprint: edge_cipher.key_fingerprint(),
        latest_snapshot: Some(valid_snap_id),
        manifest_epoch: 1,
        created_at: "2026-01-21T00:00:00Z".into(),
    });
    assert!(guard_eng
        .sync_with_remote(&edge_remote, true)
        .unwrap_err()
        .to_string()
        .contains("BLAKE3 integrity check"));

    Ok(())
}
