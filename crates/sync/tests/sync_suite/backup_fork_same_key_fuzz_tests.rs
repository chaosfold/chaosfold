//! Cross-mechanism state-machine fuzz & regression proofs for `P0-01`:
//! Same-replica backup fork x same-key Memory concurrent edits x compaction x cold peer bootstrap.
//! Covers both `rescue_and_rotate_replica` (uncompacted backup fork) AND symmetric
//! `absorb_forked_segments_into_local_snapshot` (local-only compacted backup fork) in BOTH HLC
//! orderings (`HLC(Y) > HLC(X)` and `HLC(X) > HLC(Y)`).

use crate::mock_s3_server::ConcurrentMockS3;
use crate::sync_harness::{
    copy_dir_recursive, ensure_test_sync_key, test_actor, test_sync_cipher, upsert_memory,
};
use anyhow::Result;
use kernel_core::config::{Config, CredentialsFile, MountCredentials, SyncConfig, SyncEncryptionMode};
use kernel_core::models::now_utc_rfc3339;
use kernel_core::ops::OpPayload;
use kernel_store::Store;
use kernel_sync::SyncEngine;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

fn make_s3_sync_cfg(endpoint: &str, root: &str) -> SyncConfig {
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

fn write_s3_home_config(home: &Path, sync_cfg: &SyncConfig) -> Result<()> {
    fs::create_dir_all(home)?;
    ensure_test_sync_key(home);
    let mut full_cfg = Config::default();
    full_cfg.sync = sync_cfg.clone();
    fs::write(home.join("config.toml"), toml::to_string_pretty(&full_cfg)?)?;
    let mut creds = CredentialsFile::default();
    creds.mounts.insert(
        "s3".into(),
        MountCredentials {
            access_key_id: "demo-ak".into(),
            secret_access_key: "demo-sk".into(),
            region: "us-east-1".into(),
            endpoint: sync_cfg.opendal.endpoint.clone(),
        },
    );
    fs::write(home.join("credentials.toml"), toml::to_string_pretty(&creds)?)?;
    Ok(())
}

fn upsert_memory_hlc(
    store: &Store,
    id: &str,
    key: &str,
    desc: &str,
    body: &str,
    base_op_id: Option<String>,
) -> Result<String> {
    let envs = store.commit_ops(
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
            causality: None,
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
    )?;
    Ok(envs[0].hlc.sort_key())
}

fn collect_preserved_bodies(store: &Store, key: &str) -> Result<BTreeSet<String>> {
    let mem = store
        .get_memory(key)?
        .ok_or_else(|| anyhow::anyhow!("missing memory '{key}'"))?;
    let mut out = BTreeSet::new();
    out.insert(mem.body);
    for br in mem.conflict_branches {
        out.insert(br.body);
    }
    Ok(out)
}

#[test]
fn p0_01_same_key_backup_fork_preserves_both_bodies_in_both_hlc_directions_and_compaction()
-> Result<()> {
    let tmp = tempfile::tempdir()?;
    let s3 = ConcurrentMockS3::start()?;
    let endpoint = format!("http://{}", s3.addr);

    for (case_name, local_compact, y_written_before_x) in [
        ("uncompacted_y_after_x", false, false),
        ("uncompacted_x_after_y", false, true),
        ("local_compact_y_after_x", true, false),
        ("local_compact_x_after_y", true, true),
    ] {
        let cfg = make_s3_sync_cfg(&endpoint, &format!("p0-same-key-{case_name}"));
        let home_a = tmp.path().join(format!("{case_name}_a"));
        let backup = tmp.path().join(format!("{case_name}_backup"));
        let home_b = tmp.path().join(format!("{case_name}_b"));
        let home_c = tmp.path().join(format!("{case_name}_c"));
        write_s3_home_config(&home_a, &cfg)?;
        write_s3_home_config(&home_c, &cfg)?;

        // 1. Seed shared base memory on Device A, sync, and snapshot a backup of Device A.
        let store_a = Arc::new(Store::open(&home_a)?);
        let orig_rep = store_a.replica().replica_id;
        let base_hlc = upsert_memory_hlc(&store_a, "mem_shared", "demo.shared", "Base", "Base body v0", None)?;
        let base_vv = kernel_store::encode_causal_base_op_id(&base_hlc, "", &[]);
        SyncEngine::new(store_a.clone(), cfg.clone()).sync_once(false)?;
        drop(store_a);
        copy_dir_recursive(&home_a, &backup);
        copy_dir_recursive(&backup, &home_b);

        // 2. Write conflicting same-key edits X (live A) and Y (restored backup B) in the target HLC order.
        let write_a = |body: &str| -> Result<()> {
            let s = Arc::new(Store::open(&home_a)?);
            assert_eq!(s.replica().replica_id, orig_rep);
            upsert_memory(&s, "mem_shared", "demo.shared", "Live A", body, Some(base_vv.clone()));
            SyncEngine::new(s, cfg.clone()).sync_once(false)?;
            Ok(())
        };
        let write_b = |body: &str| -> Result<Arc<Store>> {
            let s = Arc::new(Store::open(&home_b)?);
            assert_eq!(s.replica().replica_id, orig_rep);
            upsert_memory(&s, "mem_shared", "demo.shared", "Backup B", body, Some(base_vv.clone()));
            if local_compact {
                let lc = SyncEngine::compact_local_only(&s, 90)?;
                assert!(lc.local_only);
            }
            Ok(s)
        };

        let store_b = if y_written_before_x {
            // HLC(Y) < HLC(X): B writes Y first offline, then A writes X later and syncs.
            let sb = write_b("Backup fork body Y")?;
            thread::sleep(Duration::from_millis(5));
            write_a("Live remote body X")?;
            sb
        } else {
            // HLC(Y) > HLC(X): A writes X and syncs first, then B writes Y later offline.
            write_a("Live remote body X")?;
            thread::sleep(Duration::from_millis(5));
            write_b("Backup fork body Y")?
        };

        // 3. Restored backup B syncs (detecting same-replica fork), then immediately compacts + GCs.
        let eng_b = SyncEngine::new(store_b.clone(), cfg.clone());
        let rep_b = eng_b.sync_once(false)?;
        assert!(rep_b.replica_rotated, "{case_name}: must rotate forked replica_id");

        let bodies_b = collect_preserved_bodies(&store_b, "demo.shared")?;
        assert!(
            bodies_b.contains("Live remote body X") && bodies_b.contains("Backup fork body Y"),
            "{case_name}: BOTH X and Y must survive on B right after fork sync; got {bodies_b:?}"
        );
        assert!(store_b.doctor_verify()?.ok, "{case_name}: doctor_verify failed on B after sync");

        eng_b.compact_once(false, true)?;
        let bodies_b_post_compact = collect_preserved_bodies(&store_b, "demo.shared")?;
        assert!(
            bodies_b_post_compact.contains("Live remote body X")
                && bodies_b_post_compact.contains("Backup fork body Y"),
            "{case_name}: BOTH X and Y must survive on B after compaction; got {bodies_b_post_compact:?}"
        );
        assert!(
            store_b.doctor_verify()?.ok,
            "{case_name}: doctor_verify failed on B after compaction"
        );

        // 4. Fresh cold Device C bootstraps from the compacted remote and MUST observe both X and Y.
        let store_c = Arc::new(Store::open(&home_c)?);
        SyncEngine::new(store_c.clone(), cfg.clone()).sync_once(false)?;
        let bodies_c = collect_preserved_bodies(&store_c, "demo.shared")?;
        assert_eq!(
            bodies_c, bodies_b_post_compact,
            "{case_name}: cold Device C diverged from compacted B"
        );
        assert!(store_c.doctor_verify()?.ok, "{case_name}: doctor_verify failed on cold C");
    }
    Ok(())
}

struct SplitMix64(u64);
impl SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn coin(&mut self) -> bool {
        (self.next_u64() & 1) == 1
    }
    fn range(&mut self, upper: usize) -> usize {
        (self.next_u64() as usize) % upper
    }
}

#[test]
fn p0_01_backup_fork_same_key_state_machine_fuzz_12_seeds() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let s3 = ConcurrentMockS3::start()?;
    let endpoint = format!("http://{}", s3.addr);

    for seed in 0..12u64 {
        let mut rng = SplitMix64(0xC0DE_5EED_0001u64 + seed * 997);
        let cfg = make_s3_sync_cfg(&endpoint, &format!("p0-fuzz-seed-{seed}"));
        let home_a = tmp.path().join(format!("s{seed}_a"));
        let backup = tmp.path().join(format!("s{seed}_backup"));
        let home_b = tmp.path().join(format!("s{seed}_b"));
        let home_c = tmp.path().join(format!("s{seed}_c"));
        write_s3_home_config(&home_a, &cfg)?;
        write_s3_home_config(&home_c, &cfg)?;

        // Seed base state on Device A and take a backup snapshot.
        let store_a = Arc::new(Store::open(&home_a)?);
        let seed_hlc = upsert_memory_hlc(
            &store_a,
            "mem_f",
            "fuzz.shared",
            "Seed",
            &format!("seed-{seed}-v0"),
            None,
        )?;
        if rng.coin() {
            upsert_memory(&store_a, "mem_aux", "fuzz.aux", "Aux", &format!("aux-{seed}-v0"), None);
        }
        SyncEngine::new(store_a.clone(), cfg.clone()).sync_once(false)?;
        drop(store_a);
        copy_dir_recursive(&home_a, &backup);
        copy_dir_recursive(&backup, &home_b);

        let a_steps = 1 + rng.range(3);
        let b_steps = 1 + rng.range(3);
        let b_first = rng.coin();
        let b_local_compact = rng.coin();
        let a_pre_compact = rng.coin();

        let run_branch_edits = |home: &Path, tag: &str, steps: usize, seal_each: bool| -> Result<(Arc<Store>, String)> {
            let store = Arc::new(Store::open(home)?);
            let mut prev_hlc = seed_hlc.clone();
            let mut prev_base = String::new();
            let mut tip_body = String::new();
            for step in 1..=steps {
                let base_vv = kernel_store::encode_causal_base_op_id(&prev_hlc, &prev_base, &[]);
                tip_body = format!("seed-{seed}-{tag}-step-{step}");
                prev_hlc = upsert_memory_hlc(&store, "mem_f", "fuzz.shared", tag, &tip_body, Some(base_vv.clone()))?;
                prev_base = base_vv;
                if seal_each {
                    let _ = store.seal_wal()?;
                }
                thread::sleep(Duration::from_millis(2));
            }
            Ok((store, tip_body))
        };

        let a_seal_each = rng.coin();
        let b_seal_each = rng.coin();
        let (store_a, tip_a, store_b, tip_b) = if b_first {
            let (sb, tb) = run_branch_edits(&home_b, "B", b_steps, b_seal_each)?;
            if b_local_compact {
                let _ = SyncEngine::compact_local_only(&sb, 90)?;
            }
            thread::sleep(Duration::from_millis(4));
            let (sa, ta) = run_branch_edits(&home_a, "A", a_steps, a_seal_each)?;
            (sa, ta, sb, tb)
        } else {
            let (sa, ta) = run_branch_edits(&home_a, "A", a_steps, a_seal_each)?;
            thread::sleep(Duration::from_millis(4));
            let (sb, tb) = run_branch_edits(&home_b, "B", b_steps, b_seal_each)?;
            if b_local_compact {
                let _ = SyncEngine::compact_local_only(&sb, 90)?;
            }
            (sa, ta, sb, tb)
        };

        // Live A pushes (and optionally compacts) first, then forked backup B syncs + compacts + GCs.
        let eng_a = SyncEngine::new(store_a.clone(), cfg.clone());
        eng_a.sync_once(false)?;
        if a_pre_compact {
            eng_a.compact_once(false, false)?;
        }

        let eng_b = SyncEngine::new(store_b.clone(), cfg.clone());
        let rep_b = eng_b.sync_once(false)?;
        assert!(rep_b.replica_rotated, "seed {seed}: backup fork must rotate replica_id");
        eng_b.compact_once(false, true)?;

        // Live A pulls B's merged state; cold C bootstraps from scratch.
        eng_a.sync_once(false)?;
        let store_c = Arc::new(Store::open(&home_c)?);
        SyncEngine::new(store_c.clone(), cfg.clone()).sync_once(false)?;

        for (label, st) in [("A", &store_a), ("B", &store_b), ("C", &store_c)] {
            let bodies = collect_preserved_bodies(st, "fuzz.shared")?;
            assert!(
                bodies.contains(&tip_a) && bodies.contains(&tip_b),
                "seed {seed} ({label}) [a_steps={a_steps} b_steps={b_steps} b_first={b_first} b_lc={b_local_compact} a_pc={a_pre_compact} a_seal={a_seal_each} b_seal={b_seal_each}]: lost branch tip! expected '{tip_a}' and '{tip_b}', got {bodies:?}; B={:?}, C={:?}",
                collect_preserved_bodies(&store_b, "fuzz.shared")?,
                collect_preserved_bodies(&store_c, "fuzz.shared")?
            );
            assert!(st.doctor_verify()?.ok, "seed {seed} ({label}): doctor_verify failed");
        }
        let mem_a = store_a.get_memory("fuzz.shared")?.unwrap();
        let mem_b = store_b.get_memory("fuzz.shared")?.unwrap();
        let mem_c = store_c.get_memory("fuzz.shared")?.unwrap();
        assert_eq!(mem_b.body, mem_c.body, "seed {seed}: B vs C body diverged");
        assert_eq!(mem_b.revision, mem_c.revision, "seed {seed}: B vs C revision diverged");
        assert_eq!(mem_a.body, mem_c.body, "seed {seed}: A vs C body diverged");
        assert_eq!(mem_a.revision, mem_c.revision, "seed {seed}: A vs C revision diverged");
    }
    Ok(())
}

/// Round-4 `P0-01`: Exact 3-device cross-snapshot multi-segment delayed backup fork + GC + cold recovery.
/// Device A commits `K=X` (`R/2:a`) and compacts S1 (`prune_now=true`). Cloned Device B (same `R`)
/// writes another key (`R/2:b`) and `K=Y` with `HLC(Y) > HLC(X)` (`R/3:b`), and BOTH delayed segments
/// arrive on remote AFTER S1. Fresh Device C bootstraps from S1 + absorbs BOTH `R/2:b` and `R/3:b` +
/// publishes S2 (`prune_now=true` deleting S1 and raw segments). Cold Device D MUST recover BOTH X and Y.
/// Further, a later `R/4:b` (`K=Z`) arriving after S2 MUST ALSO preserve X because S2 records `R` as forked.
#[test]
fn p0_01_cross_snapshot_multi_segment_delayed_backup_fork_preserves_both_bodies_after_gc_and_cold_recovery()
-> Result<()> {
    let tmp = tempfile::tempdir()?;
    let s3 = ConcurrentMockS3::start()?;
    let endpoint = format!("http://{}", s3.addr);
    let root = "r4-p0-cross-snap-multi-seg";
    let cfg = make_s3_sync_cfg(&endpoint, root);

    let home_a = tmp.path().join("dev_a");
    let home_b = tmp.path().join("dev_b");
    let home_c = tmp.path().join("dev_c");
    let home_d = tmp.path().join("dev_d");
    let home_e = tmp.path().join("dev_e");
    for h in [&home_a, &home_c, &home_d, &home_e] {
        write_s3_home_config(h, &cfg)?;
    }

    // T0: Seed shared base `K=v0` on A (`R/1`), sync to S3, clone A -> B (identical replica_id `R`).
    let store_a = Arc::new(Store::open(&home_a)?);
    let orig_rep = store_a.replica().replica_id;
    let base_hlc = upsert_memory_hlc(&store_a, "mem_k", "demo.k", "Base", "Base v0", None)?;
    let base_vv = kernel_store::encode_causal_base_op_id(&base_hlc, "", &[]);
    SyncEngine::new(store_a.clone(), cfg.clone()).sync_once(false)?;
    drop(store_a);
    copy_dir_recursive(&home_a, &home_b);

    // T1 & T3: Device A writes `K=X` (`R/2:a`), syncs, and compacts S1 (`prune_now=true`).
    let store_a = Arc::new(Store::open(&home_a)?);
    let _x_hlc = upsert_memory_hlc(&store_a, "mem_k", "demo.k", "Fork A", "Body X (Fork A)", Some(base_vv.clone()))?;
    let eng_a = SyncEngine::new(store_a.clone(), cfg.clone());
    eng_a.sync_once(false)?;
    eng_a.compact_once(false, true)?;

    // T2: Cloned Device B (offline, never saw X) writes `demo.other` (`R/2:b`) and `K=Y` with
    //     `HLC(Y) > HLC(X)` (`R/3:b`), plus a later `K=Z` (`R/4:b`) held back until after S2.
    thread::sleep(Duration::from_millis(5));
    let store_b = Arc::new(Store::open(&home_b)?);
    assert_eq!(store_b.replica().replica_id, orig_rep);
    upsert_memory(&store_b, "mem_other", "demo.other", "Other", "Unrelated note", None);
    let seg_2b = store_b.seal_wal()?.expect("seal R/2:b");
    thread::sleep(Duration::from_millis(5));
    let _y_hlc = upsert_memory_hlc(&store_b, "mem_k", "demo.k", "Fork B", "Body Y (Fork B)", Some(base_vv.clone()))?;
    let seg_3b = store_b.seal_wal()?.expect("seal R/3:b");
    thread::sleep(Duration::from_millis(5));
    let _z_hlc = upsert_memory_hlc(&store_b, "mem_k", "demo.k", "Fork B Late", "Body Z (Fork B Late)", Some(base_vv))?;
    let seg_4b = store_b.seal_wal()?.expect("seal R/4:b");

    // T4: Delayed uploads `R/2:b` and `R/3:b` land on S3 AFTER S1 (exact Codex P0-01 scenario!).
    let cipher = test_sync_cipher();
    let inject_seg = |seg_path: &Path| -> Result<()> {
        let fname = seg_path.file_name().unwrap().to_str().unwrap();
        let rname = cipher.remote_filename(fname);
        let key = format!("{root}/ops/{orig_rep}/{rname}");
        let bytes = cipher.encode_segment(&format!("ops/{orig_rep}/{fname}"), &fs::read(seg_path)?)?;
        let (lm_http, lm_iso) = crate::mock_s3_server::http_now();
        let mut st = s3.state.lock().unwrap();
        st.etag_seq += 1;
        let etag = format!("\"etag-{}\"", st.etag_seq);
        st.objects.insert(
            key,
            crate::mock_s3_server::MockObj {
                bytes,
                etag,
                last_modified_http: lm_http,
                last_modified_iso: lm_iso,
            },
        );
        Ok(())
    };
    inject_seg(&seg_2b)?;
    inject_seg(&seg_3b)?;

    // T5: Fresh Device C bootstraps from S1 + absorbs BOTH `R/2:b` & `R/3:b` -> publishes S2 + GC!
    let store_c = Arc::new(Store::open(&home_c)?);
    let eng_c = SyncEngine::new(store_c.clone(), cfg.clone());
    eng_c.sync_once(false)?;
    eng_c.compact_once(false, true)?;

    // Device A syncs S2; brand-new Device D cold-recovers purely from S2 after GC deleted S1 & raw segs!
    eng_a.sync_once(false)?;
    let store_d = Arc::new(Store::open(&home_d)?);
    SyncEngine::new(store_d.clone(), cfg.clone()).sync_once(false)?;

    for (label, st) in [("A", &store_a), ("C", &store_c), ("D (cold)", &store_d)] {
        let bodies = collect_preserved_bodies(st, "demo.k")?;
        assert!(
            bodies.contains("Body X (Fork A)") && bodies.contains("Body Y (Fork B)"),
            "P0-01 ({label}): lost concurrent body across snapshot boundary! got {bodies:?}"
        );
        assert!(st.doctor_verify()?.ok, "P0-01 ({label}): doctor_verify failed");
    }

    // Bonus split-arrival check: `R/4:b` arrives in a SEPARATE sync after S2 already recorded `R` as forked.
    inject_seg(&seg_4b)?;
    let store_e = Arc::new(Store::open(&home_e)?);
    let eng_e = SyncEngine::new(store_e.clone(), cfg);
    eng_e.sync_once(false)?;
    let bodies_e = collect_preserved_bodies(&store_e, "demo.k")?;
    assert!(
        bodies_e.contains("Body X (Fork A)") && bodies_e.contains("Body Z (Fork B Late)"),
        "P0-01 split-arrival R/4:b must preserve Fork A's Body X! got {bodies_e:?}"
    );
    Ok(())
}

/// Round-4 `P2-03`: Compaction `NonFastForward` retry MUST propagate `PullStats` into `SyncReport`
/// instead of discarding `pull_or_bootstrap`'s return value (`let _ = ...`).
#[test]
fn p2_03_compaction_non_fast_forward_retry_preserves_pull_stats() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let s3 = ConcurrentMockS3::start()?;
    let endpoint = format!("http://{}", s3.addr);
    let root = "r4-p2-03-compact-retry-stats";
    let mut cfg = make_s3_sync_cfg(&endpoint, root);
    cfg.compact_min_segments = 1;
    cfg.compact_min_interval_secs = 0;

    let home_a = tmp.path().join("peer_a");
    let home_b = tmp.path().join("peer_b");
    write_s3_home_config(&home_a, &cfg)?;
    write_s3_home_config(&home_b, &cfg)?;

    let store_a = Arc::new(Store::open(&home_a)?);
    upsert_memory(&store_a, "mem_a1", "demo.a1", "A1", "Alpha body", None);
    let store_b = Arc::new(Store::open(&home_b)?);
    let rep_b = store_b.replica().replica_id;
    upsert_memory(&store_b, "mem_b1", "demo.b1", "B1", "Beta concurrent body", None);
    let cipher = test_sync_cipher();
    let seg_b_path = store_b.seal_wal()?.expect("seal B segment");
    let seg_b_fname = seg_b_path.file_name().unwrap().to_str().unwrap().to_string();
    let seg_b_rname = cipher.remote_filename(&seg_b_fname);
    let seg_b_bytes = cipher.encode_segment(&format!("ops/{rep_b}/{seg_b_fname}"), &fs::read(&seg_b_path)?)?;

    // First sync A without auto-compact so baseline manifest exists (epoch 1)
    let mut cfg_init = cfg.clone();
    cfg_init.compact_min_segments = 0;
    SyncEngine::new(store_a.clone(), cfg_init).sync_once(false)?;

    // Install one-shot race hook: right when A uploads its compaction snapshot manifest, inject B's
    // segment AND bump remote `meta/manifest.json` ETag/epoch so A's compaction CAS returns 412!
    let manifest_key = format!("{root}/meta/manifest.json");
    let seg_b_key = format!("{root}/ops/{rep_b}/{seg_b_rname}");
    s3.state.lock().unwrap().race_on_snap_manifest_put = Some(Box::new(move |objects, etag_seq| {
        let (lm_http, lm_iso) = crate::mock_s3_server::http_now();
        *etag_seq += 1;
        objects.insert(
            seg_b_key,
            crate::mock_s3_server::MockObj {
                bytes: seg_b_bytes,
                etag: format!("\"etag-{}\"", *etag_seq),
                last_modified_http: lm_http.clone(),
                last_modified_iso: lm_iso.clone(),
            },
        );
        let cur_bytes = objects.get(&manifest_key).expect("manifest exists").bytes.clone();
        let mut m: kernel_sync::transport::SyncManifest = serde_json::from_slice(&cur_bytes).unwrap();
        m.manifest_epoch += 1;
        *etag_seq += 1;
        objects.insert(
            manifest_key,
            crate::mock_s3_server::MockObj {
                bytes: serde_json::to_vec(&m).unwrap(),
                etag: format!("\"etag-{}\"", *etag_seq),
                last_modified_http: lm_http,
                last_modified_iso: lm_iso,
            },
        );
    }));

    // Run A's sync with auto-compact enabled: initial pull sees 0 remote ops; compaction hits 412,
    // retries pull (ingesting B's segment!), and succeeds. SyncReport MUST report the retried pull!
    let rep = SyncEngine::new(store_a.clone(), cfg).sync_once(true)?;
    assert!(rep.compacted, "auto-compaction must succeed on retry");
    assert!(
        rep.pulled_segments >= 1 && rep.ops_applied >= 1 && rep.graph_changed,
        "P2-03: compaction NonFastForward retry must merge PullStats into SyncReport, got: {:?}",
        rep
    );
    assert!(
        store_a.get_memory("demo.b1")?.is_some(),
        "concurrent B memory pulled during compaction retry must exist in Store A"
    );
    Ok(())
}
