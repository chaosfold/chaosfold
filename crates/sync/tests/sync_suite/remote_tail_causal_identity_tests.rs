use crate::mock_s3_server::ConcurrentMockS3;
use crate::multi_replica_convergence_tests::{make_s3_sync_cfg, write_s3_home_config};
use crate::sync_harness::{copy_dir_recursive, upsert_memory};
use anyhow::Result;
use kernel_core::config::SyncEncryptionMode;
use kernel_store::{CompactionDeferredDueToGapsError, OpLogManager, Store};
use kernel_sync::SyncEngine;
use std::fs;
use std::sync::Arc;

/// P1-01 regression (positive + negative control):
/// When Device A has an unpublished local compacted snapshot and merges remote Snapshot(B/1)
/// alongside a NORMAL remote tail segment B/2, B/2 MUST preserve its original replica identity
/// (never rewritten as `B_fk_<hash>`), so subsequent B/3 cleanly supersedes B/2 with zero
/// false conflict branches and converges bit-for-bit identically to a cold-bootstrapped Device C.
#[test]
fn p1_01_normal_remote_tail_preserves_causal_identity_during_unpublished_local_snapshot_merge()
-> Result<()> {
    let srv = ConcurrentMockS3::start()?;
    let tmp = tempfile::tempdir()?;
    let cfg = make_s3_sync_cfg(&srv.endpoint(), "r6-p1-01", SyncEncryptionMode::XChaCha20Poly1305, "");

    let home_a = tmp.path().join("dev_a");
    let home_b = tmp.path().join("dev_b");
    let home_c = tmp.path().join("dev_c");
    write_s3_home_config(&home_a, &cfg)?;
    write_s3_home_config(&home_b, &cfg)?;
    write_s3_home_config(&home_c, &cfg)?;

    let store_a = Arc::new(Store::open(&home_a)?);
    let store_b = Arc::new(Store::open(&home_b)?);
    let rep_b = store_b.replica().replica_id;

    // 1. Device B writes B/1, publishes remote Snapshot(B/1), then writes normal tail B/2 and pushes.
    upsert_memory(&store_b, "mem_shared_b", "shared.note", "Shared", "B1 body", None);
    let eng_b = SyncEngine::new(store_b.clone(), cfg.clone());
    eng_b.compact_once(false, true)?;

    let base_b2 = store_b.memory_base_op_id("shared.note", true)?;
    upsert_memory(
        &store_b,
        "mem_shared_b",
        "shared.note",
        "Shared",
        "B2 body",
        Some(base_b2),
    );
    eng_b.sync_once(false)?;

    let mem_b2_on_b = store_b.get_memory("shared.note")?.unwrap();
    let causal_b2_on_b = store_b.memory_base_op_id("shared.note", true)?;
    assert!(mem_b2_on_b.conflict_branches.is_empty());
    assert!(
        causal_b2_on_b.starts_with("dot:"),
        "baseline B2 causal token must use immutable dot:<op_id>, got {causal_b2_on_b}"
    );
    let _ = &rep_b;

    // 2. Device A independently writes A/1 and locally compacts (unpublished local snapshot).
    upsert_memory(&store_a, "mem_alpha_a", "alpha.only", "Alpha", "A1 body", None);
    store_a.compact_local(30, false)?;

    // 3. Device A syncs against remote (triggers unpublished-local-snapshot merge + normal B/2 tail).
    let eng_a = SyncEngine::new(store_a.clone(), cfg.clone());
    eng_a.sync_once(false)?;

    // Positive + negative control: B/2 kept ORIGINAL replica B identity (NOT `B_fk_*`!).
    let mem_a2 = store_a.get_memory("shared.note")?.unwrap();
    let causal_a2 = store_a.memory_base_op_id("shared.note", true)?;
    assert_eq!(mem_a2.body, "B2 body");
    assert!(mem_a2.conflict_branches.is_empty());
    assert_eq!(
        causal_a2, causal_b2_on_b,
        "P1-01: normal remote tail B/2 MUST keep original HLC/replica identity, never rewritten to _fk_"
    );
    assert!(
        !causal_a2.contains("_fk_"),
        "P1-01 negative control: normal tail must never receive synthetic _fk_ replica suffix: {causal_a2}"
    );
    assert_eq!(mem_a2.revision, mem_b2_on_b.revision);
    assert_eq!(store_a.get_memory("alpha.only")?.unwrap().body, "A1 body");
    assert!(store_a.doctor_verify()?.ok);

    // 4. Device B now commits normal B/3 superseding B/2 and pushes.
    let base_b3 = store_b.memory_base_op_id("shared.note", true)?;
    upsert_memory(
        &store_b,
        "mem_shared_b",
        "shared.note",
        "Shared",
        "B3 body",
        Some(base_b3),
    );
    eng_b.sync_once(false)?;

    // 5. Device A pulls B/3: MUST cleanly supersede B/2 with ZERO false conflict branches!
    eng_a.sync_once(false)?;
    let mem_a3 = store_a.get_memory("shared.note")?.unwrap();
    let causal_a3 = store_a.memory_base_op_id("shared.note", true)?;
    assert_eq!(mem_a3.body, "B3 body");
    assert!(
        mem_a3.conflict_branches.is_empty(),
        "P1-01: B/3 must cleanly supersede B/2 with ZERO false conflict branches, got {:?}",
        mem_a3.conflict_branches
    );
    assert!(store_a.doctor_verify()?.ok);

    // 6. Cold-bootstrapped Device C converges bit-for-bit identically across all control-plane tables!
    let store_c = Arc::new(Store::open(&home_c)?);
    SyncEngine::new(store_c.clone(), cfg.clone()).sync_once(false)?;
    let mem_c3 = store_c.get_memory("shared.note")?.unwrap();
    let causal_c3 = store_c.memory_base_op_id("shared.note", true)?;
    assert_eq!(mem_a3.body, mem_c3.body);
    assert_eq!(mem_a3.revision, mem_c3.revision);
    assert_eq!(mem_a3.conflict_branches, mem_c3.conflict_branches);
    assert_eq!(causal_a3, causal_c3);
    assert_eq!(store_c.get_memory("alpha.only")?.unwrap().body, "A1 body");
    assert!(store_c.doctor_verify()?.ok);
    Ok(())
}

/// P1-02 regression:
/// When local snapshot covers `R/1-a` and remote exposes forked `R/1-b` PLUS gapped `R/3-b`
/// (with `R/2-b` missing), absorbing the forked batch MUST NOT advance `covered_frontier["R"]`
/// past `1` over the missing `R/2` gap, MUST NOT mark `R/3-b` covered in the snapshot, MUST
/// durably preserve `R/3-b` outside the snapshot with `doctor_verify` parity, and MUST absorb
/// BOTH `R/2-b` and `R/3-b` contiguously once `R/2-b` arrives!
#[test]
fn p1_02_gapped_forked_tail_preserves_contiguous_frontier_and_recovers_on_gap_fill() -> Result<()> {
    let srv = ConcurrentMockS3::start()?;
    let tmp = tempfile::tempdir()?;
    let cfg = make_s3_sync_cfg(&srv.endpoint(), "r6-p1-02", SyncEncryptionMode::XChaCha20Poly1305, "");

    let home_r = tmp.path().join("dev_r");
    let home_clone = tmp.path().join("dev_r_clone");
    write_s3_home_config(&home_r, &cfg)?;

    // Create initial home_r and clone it BEFORE sealing seq 1 so both share exact replica_id `R`.
    {
        let _init = Store::open(&home_r)?;
    }
    copy_dir_recursive(&home_r, &home_clone);

    let store_r = Arc::new(Store::open(&home_r)?);
    let rep_r = store_r.replica().replica_id;
    upsert_memory(&store_r, "mem_r1a", "r.one_a", "R1a", "Branch A seq 1", None);
    store_r.compact_local(30, false)?;
    let snap_before = store_r.latest_local_snapshot()?.unwrap();
    assert_eq!(snap_before.covered_frontier.claimed_seq_for(&rep_r), 1);

    // Backup clone (same replica_id `R`) writes seq 1 (forked), seq 2, seq 3 and pushes all 3 to S3.
    let store_clone = Arc::new(Store::open(&home_clone)?);
    assert_eq!(store_clone.replica().replica_id, rep_r);
    upsert_memory(&store_clone, "mem_r1b", "r.one_b", "R1b", "Branch B seq 1", None);
    store_clone.seal_wal()?;
    upsert_memory(&store_clone, "mem_r2b", "r.two_b", "R2b", "Branch B seq 2", None);
    store_clone.seal_wal()?;
    upsert_memory(&store_clone, "mem_r3b", "r.three_b", "R3b", "Branch B seq 3", None);
    store_clone.seal_wal()?;
    SyncEngine::new(store_clone.clone(), cfg.clone()).sync_once(false)?;

    // Withhold R/2-b from remote S3 so remote currently exposes ONLY R/1-b and R/3-b (gap at seq 2!).
    let seg2_key = {
        let state = srv.state.lock().unwrap();
        state
            .objects
            .keys()
            .find(|k| k.contains(&format!("/ops/{rep_r}/000002-")))
            .cloned()
            .expect("R/2-b must exist on remote")
    };
    let withheld_seg2 = srv
        .state
        .lock()
        .unwrap()
        .objects
        .remove(&seg2_key)
        .expect("remove R/2-b to simulate gap");

    // Device R syncs while R/2-b is missing: pull absorbs R/1-b and defers R/3-b outside the
    // snapshot, and the subsequent required snapshot publish MUST fail closed with
    // `CompactionDeferredDueToGapsError` rather than publishing a frontier jumping over R/2!
    let eng_r = SyncEngine::new(store_r.clone(), cfg.clone());
    let first_err = eng_r
        .sync_once(false)
        .expect_err("P1-02: sync publish must refuse to compact over missing R/2 gap");
    assert!(
        first_err
            .chain()
            .any(|c| c.downcast_ref::<CompactionDeferredDueToGapsError>().is_some()),
        "expected CompactionDeferredDueToGapsError, got: {first_err:#}"
    );

    // Assert P1-02 invariants:
    // 1) covered_frontier["R"] MUST stay at 1 (NEVER jump to 3 over missing R/2!).
    let snap_mid = store_r.latest_local_snapshot()?.unwrap();
    assert_eq!(
        snap_mid.covered_frontier.claimed_seq_for(&rep_r),
        1,
        "P1-02: covered_frontier['R'] MUST stay 1 when R/2 is missing (got {:?})",
        snap_mid.covered_frontier
    );
    // 2) R/1-a and R/1-b are BOTH covered, while R/3-b is strictly NOT in covered_segment_names!
    let r_seq1_covered = snap_mid
        .covered_segment_names
        .iter()
        .filter(|k| k.starts_with(&format!("{rep_r}/000001-")))
        .count();
    assert_eq!(r_seq1_covered, 2, "both R/1-a and R/1-b must be covered");
    assert!(
        !snap_mid
            .covered_segment_names
            .iter()
            .any(|k| k.starts_with(&format!("{rep_r}/000003-"))),
        "P1-02: gapped R/3-b must NOT be claimed covered by snapshot"
    );
    // 3) R/3-b was durably persisted outside the snapshot into store/ops/R/ (survives fork-stage drop)!
    let local_segs = OpLogManager::list_sealed_segments(store_r.store_dir())?;
    assert!(
        local_segs
            .iter()
            .any(|s| s.replica_id == rep_r && s.filename.starts_with("000003-")),
        "P1-02: deferred R/3-b must be durably preserved under store/ops/{rep_r}/"
    );
    // 4) FrontierState detects gapped seq 3 stranded after missing seq 2 and blocks compaction!
    let frontier_mid = store_r.frontier_state()?;
    assert!(
        frontier_mid
            .gap_seqs
            .get(&rep_r)
            .is_some_and(|gaps| gaps.contains(&3)),
        "P1-02: FrontierState MUST report gapped seq 3 stranded after missing seq 2, got {:?}",
        frontier_mid.gap_seqs
    );
    assert!(!frontier_mid.is_clean_for_compaction());
    // 5) Live projection + full snapshot+tail replay agree 100% (doctor_verify passes)!
    assert!(store_r.doctor_verify()?.ok);
    assert_eq!(store_r.get_memory("r.one_a")?.unwrap().body, "Branch A seq 1");
    assert_eq!(store_r.get_memory("r.one_b")?.unwrap().body, "Branch B seq 1");
    assert_eq!(store_r.get_memory("r.three_b")?.unwrap().body, "Branch B seq 3");

    // 6. Now restore the missing R/2-b on remote and sync again -> contiguous [2, 3] both absorb!
    srv.state.lock().unwrap().objects.insert(seg2_key, withheld_seg2);
    eng_r.sync_once(false)?;

    let snap_final = store_r.latest_local_snapshot()?.unwrap();
    assert_eq!(
        snap_final.covered_frontier.claimed_seq_for(&rep_r),
        3,
        "once R/2-b arrives, contiguous [2, 3] must advance covered_frontier['R'] to 3"
    );
    assert!(store_r.frontier_state()?.is_clean_for_compaction());
    assert!(store_r.doctor_verify()?.ok);
    assert_eq!(store_r.get_memory("r.two_b")?.unwrap().body, "Branch B seq 2");
    assert_eq!(store_r.get_memory("r.three_b")?.unwrap().body, "Branch B seq 3");
    // Ensure persisted deferred R/3-b was cleanly pruned once covered by snap_final!
    let remaining_r3 = fs::read_dir(store_r.store_dir().join("ops").join(&rep_r))
        .ok()
        .map(|it| it.flatten().count())
        .unwrap_or(0);
    assert_eq!(remaining_r3, 0, "covered R/3-b should be pruned once absorbed");

    // 7. A fresh cold-bootstrapping Device C sees ALL 4 memories from the published snapshot!
    let home_c = tmp.path().join("dev_c");
    write_s3_home_config(&home_c, &cfg)?;
    let store_c = Arc::new(Store::open(&home_c)?);
    SyncEngine::new(store_c.clone(), cfg.clone()).sync_once(false)?;
    assert_eq!(store_c.get_memory("r.one_a")?.unwrap().body, "Branch A seq 1");
    assert_eq!(store_c.get_memory("r.one_b")?.unwrap().body, "Branch B seq 1");
    assert_eq!(store_c.get_memory("r.two_b")?.unwrap().body, "Branch B seq 2");
    assert_eq!(store_c.get_memory("r.three_b")?.unwrap().body, "Branch B seq 3");
    assert!(store_c.doctor_verify()?.ok);
    Ok(())
}

#[test]
fn wave_a_pull_rejects_inconsistent_remote_and_local_snapshot_manifests() -> Result<()> {
    let srv = ConcurrentMockS3::start()?;
    let tmp = tempfile::tempdir()?;
    let cfg = make_s3_sync_cfg(&srv.endpoint(), "wave-a-manifest", SyncEncryptionMode::XChaCha20Poly1305, "");

    let home_a = tmp.path().join("dev_a");
    let home_b = tmp.path().join("dev_b");
    write_s3_home_config(&home_a, &cfg)?;
    write_s3_home_config(&home_b, &cfg)?;

    let store_a = Arc::new(Store::open(&home_a)?);
    let store_b = Arc::new(Store::open(&home_b)?);
    upsert_memory(&store_a, "mem_wa_1", "wa.sync.one", "One", "Body 1", None);
    let eng_a = SyncEngine::new(store_a.clone(), cfg.clone());
    eng_a.compact_once(false, true)?;

    // 1. Device B syncs cleanly first so it has the same local snapshot_id as remote.
    let eng_b = SyncEngine::new(store_b.clone(), cfg.clone());
    eng_b.sync_once(false)?;
    let valid_snap = store_b.latest_local_snapshot()?.unwrap();

    // 2. Corrupt Device B's LOCAL manifest (same snapshot_id, non-empty covered_segment_names at
    //    seq 1, but claimed frontier inflated to seq 5) -> pull MUST NOT take the same-ID fast path,
    //    and must fail closed with inconsistent snapshot manifest instead of silently skipping!
    let mut bad_local = valid_snap.clone();
    let rep_a = store_a.replica().replica_id;
    bad_local.covered_frontier = kernel_store::ClaimedFrontier::from(
        std::collections::BTreeMap::from([(rep_a.clone(), 5)]),
    );
    let local_manifest_path =
        kernel_store::SnapshotManager::manifest_path(store_b.store_dir(), &valid_snap.snapshot_id);
    fs::write(&local_manifest_path, serde_json::to_vec_pretty(&bad_local)?)?;
    let local_err = eng_b
        .sync_once(false)
        .expect_err("pull must not take same-ID fast path on an inconsistent local manifest");
    assert!(
        local_err.to_string().contains("inconsistent snapshot manifest"),
        "expected inconsistent manifest error for corrupted local manifest, got: {local_err:#}"
    );
    // Restore valid local manifest on B.
    fs::write(&local_manifest_path, serde_json::to_vec_pretty(&valid_snap)?)?;

    // 3. Tamper the REMOTE snapshot manifest object (re-encrypted with the valid key) so
    //    covered_frontier claims seq=5 while covered_segment_names only contains seq=1 ->
    //    a fresh Device C MUST reject the remote manifest before bootstrap!
    let cipher = kernel_sync::crypto::SyncCipher::from_config(&home_a, &cfg)?;
    let manifest_key = srv
        .state
        .lock()
        .unwrap()
        .objects
        .keys()
        .find(|k| k.contains("/snapshots/manifests/") && k.ends_with(".json.enc"))
        .cloned()
        .expect("remote snapshot manifest object");
    let remote_name = manifest_key
        .rsplit('/')
        .next()
        .expect("manifest filename")
        .to_string();
    let plain_name = remote_name.strip_suffix(".enc").expect(".enc suffix");
    let aad = format!("snapshots/manifests/{plain_name}");
    let mut orig_obj = srv
        .state
        .lock()
        .unwrap()
        .objects
        .get(&manifest_key)
        .cloned()
        .unwrap();
    let orig_plain = cipher.decode_segment(&aad, &orig_obj.bytes)?;
    let mut remote_manifest: kernel_store::SnapshotManifest = serde_json::from_slice(&orig_plain)?;
    let rep_a = store_a.replica().replica_id;
    remote_manifest.covered_frontier = kernel_store::ClaimedFrontier::from(
        std::collections::BTreeMap::from([(rep_a, 5)]),
    );
    orig_obj.bytes = cipher.encode_segment(&aad, &serde_json::to_vec(&remote_manifest)?)?;
    srv.state
        .lock()
        .unwrap()
        .objects
        .insert(manifest_key, orig_obj);

    let home_c = tmp.path().join("dev_c");
    write_s3_home_config(&home_c, &cfg)?;
    let store_c = Arc::new(Store::open(&home_c)?);
    let remote_err = SyncEngine::new(store_c.clone(), cfg.clone())
        .sync_once(false)
        .expect_err("pull must fail closed on inconsistent remote snapshot manifest");
    assert!(
        remote_err.to_string().contains("inconsistent snapshot manifest"),
        "expected inconsistent manifest error for tampered remote manifest, got: {remote_err:#}"
    );
    assert!(store_c.latest_local_snapshot()?.is_none());
    Ok(())
}

#[test]
fn pull_repairs_recoverable_gap_only_local_manifest_when_missing_segment_arrives() -> Result<()> {
    let srv = ConcurrentMockS3::start()?;
    let tmp = tempfile::tempdir()?;
    let cfg = make_s3_sync_cfg(&srv.endpoint(), "r1-gap-heal", SyncEncryptionMode::XChaCha20Poly1305, "");

    let home_a = tmp.path().join("dev_a");
    let home_b = tmp.path().join("dev_b");
    write_s3_home_config(&home_a, &cfg)?;
    write_s3_home_config(&home_b, &cfg)?;

    let store_a = Arc::new(Store::open(&home_a)?);
    let rep_a = store_a.replica().replica_id;
    for seq in 1..=3u64 {
        upsert_memory(
            &store_a,
            &format!("mem_heal_{seq}"),
            &format!("heal.k{seq}"),
            &format!("Heal {seq}"),
            &format!("Body {seq}"),
            None,
        );
        store_a.seal_wal()?;
    }
    // Push all 3 segments to remote without publishing any remote snapshot.
    SyncEngine::new(store_a.clone(), cfg.clone()).sync_once(false)?;

    // Device B pulls all 3 segments, compacts locally (without pushing snapshot), then we corrupt
    // B's local manifest into a legacy gap-only manifest claiming R=3 with covered_segment_names={1,3}
    // and remove local seg 2.
    let store_b = Arc::new(Store::open(&home_b)?);
    SyncEngine::new(store_b.clone(), cfg.clone()).sync_once(false)?;
    store_b.compact_local(30, true)?;

    let local_snap = store_b.latest_local_snapshot()?.expect("local snapshot on B");
    let seg2_key = local_snap
        .covered_segment_names
        .iter()
        .find(|k| k.starts_with(&format!("{rep_a}/000002-")))
        .cloned()
        .expect("seg 2 in local snapshot");
    let mut gapped = local_snap.clone();
    gapped.covered_segment_names.remove(&seg2_key);
    let manifest_path =
        kernel_store::SnapshotManager::manifest_path(store_b.store_dir(), &gapped.snapshot_id);
    fs::write(&manifest_path, serde_json::to_vec_pretty(&gapped)?)?;
    // Ensure seg 2 is absent locally (compaction already pruned it, remove defensively).
    let seg2_fname = seg2_key.split_once('/').unwrap().1;
    let seg2_local = store_b.store_dir().join("ops").join(&rep_a).join(seg2_fname);
    let _ = fs::remove_file(&seg2_local);
    assert!(!seg2_local.exists(), "seg 2 must be absent locally before gap heal");

    // Without seg 2 on disk, shadow absorption MUST still fail closed.
    let unhealed_err = store_b
        .absorb_uncovered_tails_into_local_snapshot(&gapped, true)
        .expect_err("unhealed gap-only local manifest must fail closed");
    assert!(
        unhealed_err.to_string().contains("inconsistent snapshot manifest"),
        "unexpected error: {unhealed_err:#}"
    );

    // Pull downloads missing seg 2 from remote and heals the gap-only local snapshot cleanly!
    SyncEngine::new(store_b.clone(), cfg.clone()).sync_once(true)?;
    let healed = store_b.latest_local_snapshot()?.expect("healed local snapshot");
    kernel_store::FrontierState::ensure_manifest_consistent(&healed)?;
    assert!(healed.covered_segment_names.contains(&seg2_key));
    let doc = store_b.doctor_verify()?;
    assert!(doc.ok, "doctor_verify mismatch after gap heal: {doc:?}");
    Ok(())
}

#[test]
fn pull_heals_recoverable_gap_only_local_manifest_via_published_remote_snapshot() -> Result<()> {
    let srv = ConcurrentMockS3::start()?;
    let tmp = tempfile::tempdir()?;
    let cfg = make_s3_sync_cfg(
        &srv.endpoint(),
        "remote-snap-gap-heal",
        SyncEncryptionMode::XChaCha20Poly1305,
        "",
    );
    let home_a = tmp.path().join("dev_a");
    let home_b = tmp.path().join("dev_b");
    write_s3_home_config(&home_a, &cfg)?;
    write_s3_home_config(&home_b, &cfg)?;

    let store_a = Arc::new(Store::open(&home_a)?);
    let rep_a = store_a.replica().replica_id;
    for seq in 1..=3u64 {
        upsert_memory(
            &store_a,
            &format!("mem_sheal_{seq}"),
            &format!("sheal.k{seq}"),
            &format!("SHeal {seq}"),
            &format!("Body {seq}"),
            None,
        );
        store_a.seal_wal()?;
    }
    // Publish a complete remote snapshot covering rep_a sequences 1..=3.
    SyncEngine::new(store_a.clone(), cfg.clone()).sync_once(true)?;
    let compact_rep = SyncEngine::new(store_a.clone(), cfg.clone()).compact_once(false, true)?;
    assert!(!compact_rep.local_only, "device A must publish remote snapshot");
    assert!(
        !compact_rep.snapshot_id.is_empty(),
        "device A must record published remote snapshot id"
    );

    // Device B bootstraps from the published remote snapshot, then simulates a recoverable
    // gap-only local manifest claiming rep_a=3 with covered_segment_names missing seq 2.
    let store_b = Arc::new(Store::open(&home_b)?);
    let boot = SyncEngine::new(store_b.clone(), cfg.clone()).sync_once(false)?;
    assert!(boot.snapshot_bootstrapped, "device B must bootstrap from A's remote snapshot");
    store_b.compact_local(30, true)?;

    let local_snap = store_b.latest_local_snapshot()?.expect("local snapshot on B");
    let seg2_key = local_snap
        .covered_segment_names
        .iter()
        .find(|k| k.starts_with(&format!("{rep_a}/000002-")))
        .cloned()
        .expect("seg 2 in local snapshot");
    let mut gapped = local_snap.clone();
    gapped.covered_segment_names.remove(&seg2_key);
    let manifest_path =
        kernel_store::SnapshotManager::manifest_path(store_b.store_dir(), &gapped.snapshot_id);
    fs::write(&manifest_path, serde_json::to_vec_pretty(&gapped)?)?;
    let seg2_fname = seg2_key.split_once('/').unwrap().1;
    let seg2_local_b = store_b.store_dir().join("ops").join(&rep_a).join(seg2_fname);
    let _ = fs::remove_file(&seg2_local_b);
    assert!(!seg2_local_b.exists(), "seg 2 must be absent from B tail before remote-snapshot heal");

    // Pull MUST heal the gap-only local snapshot via the published remote snapshot (never deadlock).
    let heal_rep = SyncEngine::new(store_b.clone(), cfg.clone()).sync_once(false)?;
    assert!(
        heal_rep.snapshot_bootstrapped,
        "gap-only local manifest must heal via published remote snapshot merge"
    );
    let healed = store_b.latest_local_snapshot()?.expect("healed local snapshot");
    kernel_store::FrontierState::ensure_manifest_consistent(&healed)?;
    assert!(healed.covered_segment_names.contains(&seg2_key));
    assert!(store_b.get_memory("sheal.k2")?.is_some());
    let doc = store_b.doctor_verify()?;
    assert!(doc.ok, "doctor_verify mismatch after remote-snapshot gap heal: {doc:?}");
    Ok(())
}
