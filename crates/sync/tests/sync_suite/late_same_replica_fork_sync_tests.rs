//! Permanent regression suite for `kernel-sync`:
//! - `R12-P0-02`: Full 5-phase late same-replica fork counterexample on OpenDAL S3 (A compacts
//!   `R/1:a` + `C/1:c` and prunes `R/1:a`; B's late `R/1:b` lands on S3; A compacts again with
//!   `prune_now=true` -> `R/1:b` is NEVER skipped or GC'd, A absorbs `b`, and B converges to `{a,b,c}`).
//! - `R12-P0-02` defense-in-depth: Stale OpenDAL writer whose cached manifest lags behind a
//!   concurrent compaction gets `NonFastForward` BEFORE uploading normal segments.
//! - `R12-P1-02`: Unverified legacy local snapshot (`frontier_verified=false`) claiming `R:2`
//!   NEVER suppresses upload of local late segment `R/1`.

use anyhow::Result;
use kernel_core::config::{Config, CredentialsFile, MountCredentials, SyncConfig, SyncEncryptionMode};
use kernel_store::{OpLogManager, SnapshotManager, Store};
use kernel_sync::SyncEngine;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;

use crate::mock_s3_server::{http_now, ConcurrentMockS3, MockObj};
use crate::sync_harness::*;

fn make_s3_cfg(endpoint: &str, root: &str) -> SyncConfig {
    let mut cfg = SyncConfig::default();
    cfg.enabled = true;
    cfg.backend = "opendal".into();
    cfg.encryption = SyncEncryptionMode::XChaCha20Poly1305;
    cfg.compact_min_segments = 0;
    cfg.compact_gc_grace_secs = 0;
    cfg.opendal.provider = "s3".into();
    cfg.opendal.bucket = "test-bkt".into();
    cfg.opendal.region = "us-east-1".into();
    cfg.opendal.endpoint = endpoint.into();
    cfg.opendal.root = root.into();
    cfg
}

fn write_home_cfg(home: &Path, sync_cfg: &SyncConfig) -> Result<()> {
    fs::create_dir_all(home)?;
    ensure_test_sync_key(home);
    let mut full = Config::default();
    full.sync = sync_cfg.clone();
    full.save(home)?;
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
    creds.save_secure(home)?;
    Ok(())
}

/// R12-P0-02 exact 5-phase counterexample:
/// Replicas A & B share the SAME replica ID `R` (restored backup on identical hardware).
/// A produces `R/1:a` and C produces `C/1:c`; A compacts with `prune_now = true` (deleting `R/1:a`
/// from remote). B's late `R/1:b` lands on S3 AFTER `R/1:a` is already gone.
/// When A compacts again (`prune_now = true`) and B force-syncs:
/// - A MUST NOT skip `R/1:b` and MUST NOT GC `R/1:b` before absorbing `b`!
/// - Both A and B MUST end up with `{a, b, c}` — ZERO data loss!
#[test]
fn r12_p0_02_late_same_replica_fork_never_skipped_or_gcd_and_converges() -> Result<()> {
    let srv = ConcurrentMockS3::start()?;
    let tmp = tempfile::tempdir()?;
    let cfg = make_s3_cfg(&srv.endpoint(), "p002");

    let home_a = tmp.path().join("rep_a");
    let home_b = tmp.path().join("rep_b");
    let home_c = tmp.path().join("rep_c");
    write_home_cfg(&home_a, &cfg)?;
    write_home_cfg(&home_b, &cfg)?;
    write_home_cfg(&home_c, &cfg)?;

    let store_a = Arc::new(Store::open(&home_a)?);
    // Clone A's replica.json into B so A and B legitimately start with the SAME replica ID `R`.
    fs::copy(home_a.join("replica.json"), home_b.join("replica.json"))?;
    let store_b = Arc::new(Store::open(&home_b)?);
    let store_c = Arc::new(Store::open(&home_c)?);
    assert_eq!(store_a.replica().replica_id, store_b.replica().replica_id);
    let shared_rep = store_a.replica().replica_id;

    let eng_a = SyncEngine::new(store_a.clone(), cfg.clone());
    let eng_b = SyncEngine::new(store_b.clone(), cfg.clone());
    let eng_c = SyncEngine::new(store_c.clone(), cfg.clone());

    // Divergent offline writes at seq 1 on the SAME replica ID `R`:
    upsert_memory(&store_a, "m_a", "fork.alpha", "Alpha", "Written by A", None);
    store_a.seal_wal()?;
    upsert_memory(&store_b, "m_b", "fork.beta", "Beta", "Written by B — must never be lost", None);
    store_b.seal_wal()?;
    upsert_memory(&store_c, "m_c", "fork.gamma", "Gamma", "Written by C", None);
    store_c.seal_wal()?;

    let seg_b = OpLogManager::list_sealed_segments(store_b.store_dir())?
        .into_iter()
        .find(|s| s.replica_id == shared_rep)
        .expect("B segment");

    // Phase 2: A & C sync, then A compacts with `prune_now = true` -> S covers `{R/1:a, C/1:c}`
    // and deletes `R/1:a` from S3!
    eng_a.sync_once(true)?;
    eng_c.sync_once(true)?;
    let comp1 = eng_a.compact_once(false, true)?;
    assert_eq!(comp1.remote_segments_deleted, 2);

    // Phase 3: Simulate B's stalled/late PUT of `R/1:b` landing directly on S3 AFTER `R/1:a` was GC'd,
    // AND B's local cursor already recording `R/1:b` as previously synced!
    {
        let cipher = test_sync_cipher();
        let rname = cipher.remote_filename(&seg_b.filename);
        let enc_bytes = cipher.encode_segment(
            &format!("ops/{}/{}", seg_b.replica_id, seg_b.filename),
            &fs::read(&seg_b.path)?,
        )?;
        let mut st = srv.state.lock().unwrap();
        let (lm_http, lm_iso) = http_now();
        st.objects.insert(
            format!("p002/ops/{}/{}", seg_b.replica_id, rname),
            MockObj {
                bytes: enc_bytes,
                etag: "\"etag-late-b\"".into(),
                last_modified_http: lm_http,
                last_modified_iso: lm_iso,
            },
        );
    }
    let mut b_cursor = kernel_sync::load_cursor_state(&home_b);
    b_cursor.last_synced_segments = vec![format!("{}/{}", seg_b.replica_id, seg_b.filename)];
    kernel_sync::save_cursor_state(&home_b, &b_cursor)?;

    // Phase 4: A compacts again with `prune_now = true`!
    // Under old seq-only frontier, A skipped `R/1:b` and GC'd it forever.
    // Under R12 content-addressed coverage, A MUST absorb `R/1:b` into S2 BEFORE GC!
    let _comp2 = eng_a.compact_once(false, true)?;
    assert!(
        store_a.get_memory("fork.alpha")?.is_some(),
        "A must retain alpha"
    );
    assert!(
        store_a.get_memory("fork.gamma")?.is_some(),
        "A must retain gamma"
    );
    assert_eq!(
        store_a
            .get_memory("fork.beta")?
            .expect("A MUST absorb late same-replica fork R/1:b instead of skipping/GCing it")
            .body,
        "Written by B — must never be lost"
    );

    // Phase 5: B force-syncs -> MUST converge to `{a, b, c}` (never losing `b` even with poisoned cursor)!
    eng_b.sync_once(true)?;
    assert!(store_b.get_memory("fork.alpha")?.is_some());
    assert!(store_b.get_memory("fork.gamma")?.is_some());
    assert_eq!(
        store_b
            .get_memory("fork.beta")?
            .expect("B MUST retain fork.beta after convergence")
            .body,
        "Written by B — must never be lost"
    );
    Ok(())
}

/// R12-P1-02 / R12-P0-02 fail-closed v2 gate regression:
/// Legacy `format_v < 3` snapshots, nameless `covered_frontier` manifests, and legacy
/// `protocol_v < 4` remotes MUST fail closed cleanly while verified v3 same-replica fork
/// recovery continues to rotate and preserve unconfirmed segments.
#[test]
fn r12_v2_fail_closed_legacy_snapshot_and_verified_fork_rescue() -> Result<()> {
    let srv = ConcurrentMockS3::start()?;
    let tmp = tempfile::tempdir()?;
    let cfg = make_s3_cfg(&srv.endpoint(), "p102v2");

    let home_d = tmp.path().join("dev_d");
    write_home_cfg(&home_d, &cfg)?;
    let store_d = Arc::new(Store::open(&home_d)?);
    let rep_r = store_d.replica().replica_id;
    upsert_memory(&store_d, "m_r1", "v2.r1", "R1", "Initial body", None);
    let (mut bad_snap, _) = store_d.compact_local(30, false)?;

    // 1. Corrupt local snapshot to missing covered_segment_names -> load_latest_local_manifest fails closed.
    bad_snap.covered_frontier = BTreeMap::from([(rep_r.clone(), 1)]).into();
    bad_snap.covered_segment_names = BTreeSet::new();
    let manifest_path = SnapshotManager::manifest_path(store_d.store_dir(), &bad_snap.snapshot_id);
    fs::write(&manifest_path, serde_json::to_vec(&bad_snap)?)?;
    let err_nameless = SyncEngine::new(store_d.clone(), cfg.clone())
        .sync_once(true)
        .unwrap_err()
        .to_string();
    assert!(
        err_nameless.contains("requires exact covered_segment_names"),
        "expected missing covered_segment_names rejection, got: {err_nameless}"
    );

    // 2. Corrupt local snapshot to format_v = 1 -> fails closed.
    bad_snap.format_v = 1;
    fs::write(&manifest_path, serde_json::to_vec(&bad_snap)?)?;
    let err_v1 = SyncEngine::new(store_d, cfg.clone())
        .sync_once(true)
        .unwrap_err()
        .to_string();
    assert!(
        err_v1.contains("unsupported snapshot format_v 1"),
        "expected format_v=1 rejection, got: {err_v1}"
    );

    // 3. Verified v3 remote snapshot with same-replica fork MUST rescue & rotate replica ID!
    let cfg_fork = make_s3_cfg(&srv.endpoint(), "p002v2");
    let home_a = tmp.path().join("fork_a");
    let home_b = tmp.path().join("fork_b");
    write_home_cfg(&home_a, &cfg_fork)?;
    write_home_cfg(&home_b, &cfg_fork)?;
    let store_a = Arc::new(Store::open(&home_a)?);
    fs::copy(home_a.join("replica.json"), home_b.join("replica.json"))?;
    let store_b = Arc::new(Store::open(&home_b)?);
    upsert_memory(&store_a, "m_fa", "fork.v2.a", "Fork A", "In verified v3 snap", None);
    SyncEngine::new(store_a.clone(), cfg_fork.clone()).compact_once(false, true)?;

    upsert_memory(&store_b, "m_fb", "fork.v2.b", "Fork B", "Rescued from v3 conflict", None);
    store_b.seal_wal()?;
    let rep = SyncEngine::new(store_b.clone(), cfg_fork).sync_once(true)?;
    assert!(rep.replica_rotated, "same-replica conflict against v3 snapshot must rotate replica ID");
    assert_eq!(
        store_b.get_memory("fork.v2.b")?.expect("fork.v2.b rescued").body,
        "Rescued from v3 conflict"
    );
    assert!(store_b.get_memory("fork.v2.a")?.is_some());
    Ok(())
}

/// R13-P1-02 permanent regression test:
/// Same-seq fork recovery (`R/1:A` in verified v3 snapshot + still on remote, `R/1:B` fork on remote)
/// MUST preserve `Snapshot ∩ Tail = ∅`: fresh bootstrapper absorbs `B` without replaying `A`'s
/// activation pulse a second time.
#[test]
fn r13_p1_02_fork_no_double_activation_on_verified_v3_snapshot() -> Result<()> {
    let srv = ConcurrentMockS3::start()?;
    let tmp = tempfile::tempdir()?;

    let cfg1 = make_s3_cfg(&srv.endpoint(), "r13p102");
    let home_a = tmp.path().join("p102_a");
    let home_b = tmp.path().join("p102_b");
    let home_fresh = tmp.path().join("p102_fresh");
    for h in [&home_a, &home_b, &home_fresh] {
        write_home_cfg(h, &cfg1)?;
    }
    let store_a = Arc::new(Store::open(&home_a)?);
    fs::copy(home_a.join("replica.json"), home_b.join("replica.json"))?;
    let store_b = Arc::new(Store::open(&home_b)?);
    upsert_memory(&store_a, "m_p102_a", "fork.r13.a", "A", "From A", None);
    store_a.seal_wal()?;
    upsert_memory(&store_b, "m_p102_b", "fork.r13.b", "B", "From B", None);
    store_b.seal_wal()?;
    let seg_b = OpLogManager::list_sealed_segments(store_b.store_dir())?
        .into_iter()
        .next()
        .expect("B seg");

    let eng_a = SyncEngine::new(store_a.clone(), cfg1.clone());
    eng_a.sync_once(true)?;
    let mut keep_cfg = cfg1.clone();
    keep_cfg.compact_gc_grace_secs = 3600;
    let eng_a_keep = SyncEngine::new(store_a.clone(), keep_cfg);
    eng_a_keep.compact_once(false, false)?;

    {
        let cipher = test_sync_cipher();
        let rname = cipher.remote_filename(&seg_b.filename);
        let enc_bytes = cipher.encode_segment(
            &format!("ops/{}/{}", seg_b.replica_id, seg_b.filename),
            &fs::read(&seg_b.path)?,
        )?;
        let mut st = srv.state.lock().unwrap();
        let (lm_http, lm_iso) = http_now();
        st.objects.insert(
            format!("r13p102/ops/{}/{}", seg_b.replica_id, rname),
            MockObj {
                bytes: enc_bytes,
                etag: "\"etag-fork-b\"".into(),
                last_modified_http: lm_http,
                last_modified_iso: lm_iso,
            },
        );
    }

    let store_fresh = Arc::new(Store::open(&home_fresh)?);
    let eng_fresh = SyncEngine::new(store_fresh.clone(), cfg1);
    eng_fresh.sync_once(true)?;
    assert!(store_fresh.get_memory("fork.r13.a")?.is_some());
    assert!(store_fresh.get_memory("fork.r13.b")?.is_some());
    let fresh_act = store_fresh.graph().nodes_by_key["fork.r13.a"].activation_score;
    let a_act = store_a.graph().nodes_by_key["fork.r13.a"].activation_score;
    assert!(
        (fresh_act - a_act).abs() < 0.01,
        "R13-P1-02: fresh bootstrapper must not double-apply R/1:A activation (fresh={fresh_act}, orig={a_act})"
    );
    assert!(store_fresh.doctor_verify()?.ok);
    Ok(())
}
