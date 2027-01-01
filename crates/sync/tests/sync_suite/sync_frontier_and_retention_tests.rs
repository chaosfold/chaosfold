use anyhow::Result;
use kernel_core::config::{Config, CredentialsFile, MountCredentials, SyncConfig, SyncEncryptionMode};
use kernel_core::models::now_utc_rfc3339;
use kernel_store::{OpLogManager, Store};
use kernel_sync::transport::SyncManifest;
use kernel_sync::SyncEngine;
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

/// P1-01 v2 fail-closed + contiguous-gap regression test:
/// 1. Legacy `protocol_v < 4` or `format_v < 3` remote snapshots fail closed cleanly.
/// 2. When a valid v2 remote holds segments 1 and 3 (with gap at seq 2), Replica B detects the
///    gap, defers compaction/GC without deleting segments, and recovers seq 2 as soon as it arrives.
#[test]
fn p1_01_legacy_v1_rejected_and_v2_gap_defers_compaction_until_healed() -> Result<()> {
    let srv = ConcurrentMockS3::start()?;
    let tmp = tempfile::tempdir()?;
    let cfg = make_s3_cfg(&srv.endpoint(), "p101");

    let home_a = tmp.path().join("rep_a");
    let home_b = tmp.path().join("rep_b");
    write_home_cfg(&home_a, &cfg)?;
    write_home_cfg(&home_b, &cfg)?;

    let store_a = Arc::new(Store::open(&home_a)?);
    let rep_a = store_a.replica().replica_id;

    upsert_memory(&store_a, "m_s1", "gap.seq1", "Seq 1", "Body 1", None);
    store_a.seal_wal()?;
    upsert_memory(&store_a, "m_s2", "gap.missing_seq2", "Seq 2", "Must never be lost!", None);
    store_a.seal_wal()?;
    upsert_memory(&store_a, "m_s3", "gap.seq3", "Seq 3", "Body 3", None);
    store_a.seal_wal()?;

    let segs = OpLogManager::list_sealed_segments(store_a.store_dir())?;
    assert_eq!(segs.len(), 3);

    // 1. Seed a legacy protocol_v = 2 remote manifest -> sync MUST fail closed immediately.
    let cipher = test_sync_cipher();
    let seq2_rname = cipher.remote_filename(&segs[1].filename);
    let seq2_remote_key = format!("p101/ops/{}/{}", rep_a, seq2_rname);
    {
        let mut st = srv.state.lock().unwrap();
        let (lm_http, lm_iso) = http_now();
        for seg in [&segs[0], &segs[2]] {
            let rname = cipher.remote_filename(&seg.filename);
            let key = format!("p101/ops/{}/{}", seg.replica_id, rname);
            let enc_bytes = cipher.encode_segment(
                &format!("ops/{}/{}", seg.replica_id, seg.filename),
                &fs::read(&seg.path)?,
            )?;
            st.objects.insert(
                key,
                MockObj {
                    bytes: enc_bytes,
                    etag: "\"etag-seg\"".into(),
                    last_modified_http: lm_http.clone(),
                    last_modified_iso: lm_iso.clone(),
                },
            );
        }
        let legacy_top = SyncManifest {
            protocol_v: 2,
            min_cli_version: None,
            cipher: cipher.name().into(),
            key_fingerprint: cipher.key_fingerprint(),
            latest_snapshot: None,
            manifest_epoch: 0,
            created_at: now_utc_rfc3339(),
        };
        st.objects.insert(
            "p101/meta/manifest.json".into(),
            MockObj {
                bytes: serde_json::to_vec(&legacy_top)?,
                etag: "\"etag-leg-top\"".into(),
                last_modified_http: lm_http,
                last_modified_iso: lm_iso,
            },
        );
    }

    let store_b = Arc::new(Store::open(&home_b)?);
    let eng_b = SyncEngine::new(store_b.clone(), cfg.clone());
    assert!(eng_b
        .sync_once(false)
        .unwrap_err()
        .to_string()
        .contains("unsupported remote sync protocol_v 2"));

    // 2. Replace manifest with valid v2 protocol_v=4, epoch=1 while seq 2 is still absent ->
    //    sync pulls seq 1 & seq 3, compaction fails closed due to gap (no premature GC!),
    //    then once seq 2 arrives, sync recovers seq 2 and compaction succeeds cleanly!
    {
        let mut st = srv.state.lock().unwrap();
        let (lm_http, lm_iso) = http_now();
        let v2_top = SyncManifest {
            protocol_v: kernel_sync::transport::SYNC_PROTOCOL_VERSION,
            min_cli_version: None,
            cipher: cipher.name().into(),
            key_fingerprint: cipher.key_fingerprint(),
            latest_snapshot: None,
            manifest_epoch: 1,
            created_at: now_utc_rfc3339(),
        };
        st.objects.insert(
            "p101/meta/manifest.json".into(),
            MockObj {
                bytes: serde_json::to_vec(&v2_top)?,
                etag: "\"etag-v2-top\"".into(),
                last_modified_http: lm_http,
                last_modified_iso: lm_iso,
            },
        );
    }
    eng_b.sync_once(false)?;
    assert!(store_b.get_memory("gap.seq1")?.is_some());
    assert!(store_b.get_memory("gap.seq3")?.is_some());
    assert!(store_b.get_memory("gap.missing_seq2")?.is_none());
    assert!(eng_b.compact_once(false, true).is_err());

    // Deliver missing seq 2 -> sync recovers it and compaction now succeeds cleanly!
    {
        let mut st = srv.state.lock().unwrap();
        let (lm_http, lm_iso) = http_now();
        let seq2_enc = cipher.encode_segment(
            &format!("ops/{}/{}", rep_a, segs[1].filename),
            &fs::read(&segs[1].path)?,
        )?;
        st.objects.insert(
            seq2_remote_key,
            MockObj {
                bytes: seq2_enc,
                etag: "\"etag-seg2\"".into(),
                last_modified_http: lm_http,
                last_modified_iso: lm_iso,
            },
        );
    }
    eng_b.sync_once(false)?;
    assert_eq!(
        store_b.get_memory("gap.missing_seq2")?.expect("seq 2 healed").body,
        "Must never be lost!"
    );
    let comp = eng_b.compact_once(false, true)?;
    assert_eq!(comp.remote_segments_deleted, 3);
    assert!(store_b.doctor_verify()?.ok);
    Ok(())
}

/// P1-02 3-replica sync retention convergence regression test:
/// - Replica A prunes trace X (`retention = {X}`), publishes compacted remote snapshot.
/// - Replica B (independently) prunes trace Y (`retention = {Y}`).
/// - Replica B syncs against remote `{X}` -> merges `{X}` + `{Y}` into `{X, Y}` and publishes.
/// - Replica A syncs against merged `{X, Y}` -> pulls `{X, Y}` without unnecessary re-publication!
/// - Cold Replica C bootstraps from remote -> converges identically to A and B; idle re-sync is pure no-op!
#[test]
fn p1_02_three_replica_retention_sync_converges_without_republication_loop() -> Result<()> {
    let srv = ConcurrentMockS3::start()?;
    let tmp = tempfile::tempdir()?;
    let cfg = make_s3_cfg(&srv.endpoint(), "p102sync");

    let home_a = tmp.path().join("ret_a");
    let home_b = tmp.path().join("ret_b");
    let home_c = tmp.path().join("ret_c");
    for h in [&home_a, &home_b, &home_c] {
        write_home_cfg(h, &cfg)?;
    }

    let store_a = Arc::new(Store::open(&home_a)?);
    let store_b = Arc::new(Store::open(&home_b)?);
    let old_ts = (chrono::Utc::now() - chrono::Duration::days(120)).to_rfc3339();
    let fresh_ts = chrono::Utc::now().to_rfc3339();

    // Seed two old traces X (on A) and Y (on B), plus one fresh trace Z.
    store_a.commit_ops(
        kernel_core::ops::ActorRef::default(),
        Some("personal"),
        vec![
            kernel_core::ops::OpPayload::RecallTraceUpsert {
                trace_id: "trc_p102_x".into(),
                session_id: None,
                question: "trace X".into(),
                step: None,
                outcome: Some("helpful".into()),
                notes: None,
                missing_target: None,
                timestamp: old_ts.clone(),
            },
            kernel_core::ops::OpPayload::RecallTraceUpsert {
                trace_id: "trc_p102_z".into(),
                session_id: None,
                question: "trace Z".into(),
                step: None,
                outcome: Some("helpful".into()),
                notes: None,
                missing_target: None,
                timestamp: fresh_ts,
            },
        ],
    )?;
    store_b.commit_ops(
        kernel_core::ops::ActorRef::default(),
        Some("personal"),
        vec![kernel_core::ops::OpPayload::RecallTraceUpsert {
            trace_id: "trc_p102_y".into(),
            session_id: None,
            question: "trace Y".into(),
            step: None,
            outcome: Some("helpful".into()),
            notes: None,
            missing_target: None,
            timestamp: old_ts,
        }],
    )?;

    // Both A and B sync raw segments so both initially hold {X, Y, Z}.
    let eng_a = SyncEngine::new(store_a.clone(), cfg.clone());
    let eng_b = SyncEngine::new(store_b.clone(), cfg.clone());
    eng_a.sync_once(true)?;
    eng_b.sync_once(true)?;
    eng_a.sync_once(true)?;
    assert_eq!(store_a.list_recall_traces(20)?.len(), 3);
    assert_eq!(store_b.list_recall_traces(20)?.len(), 3);

    // B publishes a confirmed 0-day retention snapshot (`pruned_count == 0`), then A publishes
    // a 30-day retention snapshot (`pruned_count == 2`) over the SAME segment frontier.
    let mut cfg_ret0 = cfg.clone();
    cfg_ret0.compact_retention_days = 0;
    let eng_b_ret0 = SyncEngine::new(store_b.clone(), cfg_ret0);
    let _ = eng_b_ret0.compact_once(false, false)?;
    let mut cfg_ret30 = cfg.clone();
    cfg_ret30.compact_retention_days = 30;
    let eng_a_ret = SyncEngine::new(store_a.clone(), cfg_ret30);
    let comp_a = eng_a_ret.compact_once(false, true)?;
    assert!(comp_a.expired_rows_pruned >= 2);
    assert_eq!(store_a.list_recall_traces(20)?.len(), 1);

    // B syncs: even though B covers the SAME segment frontier as A's snapshot, B has 0 prunes
    // while remote has 2 prunes -> B MUST download & merge A's retention snapshot (never skip!),
    // AND because remote strictly dominates B's retention, B MUST NOT trigger a redundant publish!
    let rep_b = eng_b.sync_once(true)?;
    assert!(rep_b.snapshot_bootstrapped, "B must apply remote snapshot with strictly stronger retention");
    assert!(!rep_b.compacted, "B must not redundantly republish when remote dominates local retention");
    assert_eq!(store_b.list_recall_traces(20)?.len(), 1);
    assert_eq!(store_b.list_recall_traces(20)?[0].trace_id, "trc_p102_z");

    // Subsequent idle syncs on A and B are pure no-ops (zero bootstrap, zero push, zero compact).
    let idle_a = eng_a.sync_once(false)?;
    let idle_b = eng_b.sync_once(false)?;
    assert!(!idle_a.snapshot_bootstrapped && !idle_a.compacted && idle_a.pushed_segments == 0);
    assert!(!idle_b.snapshot_bootstrapped && !idle_b.compacted && idle_b.pushed_segments == 0);

    // Cold Replica C bootstraps from remote and converges 100% identically to A and B!
    let store_c = Arc::new(Store::open(&home_c)?);
    let eng_c = SyncEngine::new(store_c.clone(), cfg);
    let rep_c = eng_c.sync_once(false)?;
    assert!(rep_c.snapshot_bootstrapped);
    assert!(store_a.diff_control_plane_with(&store_b, false)?.is_empty());
    assert!(store_a.diff_control_plane_with(&store_c, false)?.is_empty());
    assert!(store_a.doctor_verify()?.ok);
    assert!(store_b.doctor_verify()?.ok);
    assert!(store_c.doctor_verify()?.ok);

    // Part 2: Disjoint incomparable prunes (`{X2}` on A, `{Y2}` on B) -> B merges `{X2, Y2}`
    // and republishes, A pulls `{X2, Y2}` with exact dominance (zero re-publish), C cold-restores!
    let cfg_disj = make_s3_cfg(&srv.endpoint(), "p102disj");
    let d_a = tmp.path().join("disj_a");
    let d_b = tmp.path().join("disj_b");
    let d_c = tmp.path().join("disj_c");
    for h in [&d_a, &d_b, &d_c] {
        write_home_cfg(h, &cfg_disj)?;
    }
    let sa = Arc::new(Store::open(&d_a)?);
    let sb = Arc::new(Store::open(&d_b)?);
    let old_100d = (chrono::Utc::now() - chrono::Duration::days(100)).to_rfc3339();
    sa.commit_ops(
        kernel_core::ops::ActorRef::default(),
        Some("personal"),
        vec![kernel_core::ops::OpPayload::RecallTraceUpsert {
            trace_id: "trc_disj_x".into(),
            session_id: None,
            question: "disj X".into(),
            step: None,
            outcome: Some("helpful".into()),
            notes: None,
            missing_target: None,
            timestamp: old_100d.clone(),
        }],
    )?;
    sb.commit_ops(
        kernel_core::ops::ActorRef::default(),
        Some("personal"),
        vec![kernel_core::ops::OpPayload::RecallTraceUpsert {
            trace_id: "trc_disj_y".into(),
            session_id: None,
            question: "disj Y".into(),
            step: None,
            outcome: Some("helpful".into()),
            notes: None,
            missing_target: None,
            timestamp: old_100d,
        }],
    )?;
    // A compacts & pushes `{X}` to remote; B compacts locally `{Y}` offline.
    let mut cfg_disj_ret = cfg_disj.clone();
    cfg_disj_ret.compact_retention_days = 30;
    let ea = SyncEngine::new(sa.clone(), cfg_disj_ret.clone());
    let eb = SyncEngine::new(sb.clone(), cfg_disj_ret);
    let _ = ea.compact_once(false, true)?;
    let (sb_local, _) = sb.compact_local(30, false)?;
    assert_eq!(sb_local.retention.pruned_count, 1);

    // B syncs against remote `{X}` -> merges into `{X, Y}` and publishes merged snapshot!
    let rb = eb.sync_once(true)?;
    assert!(rb.snapshot_bootstrapped);
    assert!(rb.compacted, "B must republish merged {{X, Y}} snapshot");
    assert_eq!(sb.pruned_retention_map()?.len(), 2);

    // A syncs against merged `{X, Y}` -> pulls `{X, Y}` WITHOUT redundant republication!
    let ra = ea.sync_once(true)?;
    assert!(ra.snapshot_bootstrapped);
    assert!(!ra.compacted, "A must NOT republish when remote {{X, Y}} strictly dominates local {{X}}");
    assert_eq!(sa.pruned_retention_map()?.len(), 2);

    // Idle re-syncs are pure no-ops and cold C matches A & B identically!
    let ra_idle = ea.sync_once(false)?;
    let rb_idle = eb.sync_once(false)?;
    assert!(!ra_idle.snapshot_bootstrapped && !ra_idle.compacted && ra_idle.pushed_segments == 0);
    assert!(!rb_idle.snapshot_bootstrapped && !rb_idle.compacted && rb_idle.pushed_segments == 0);

    let sc = Arc::new(Store::open(&d_c)?);
    SyncEngine::new(sc.clone(), cfg_disj).sync_once(false)?;
    assert!(sa.diff_control_plane_with(&sb, false)?.is_empty());
    assert!(sa.diff_control_plane_with(&sc, false)?.is_empty());
    assert!(sc.doctor_verify()?.ok);
    Ok(())
}
