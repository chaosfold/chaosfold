use crate::open_ro_index;
use crate::wave_d_golden_baseline_and_failure_tests::digests_to_json;
use kernel_core::branding::{OPLOG_SCHEMA_VERSION, SQLITE_SCHEMA_VERSION};
use kernel_core::limits::{zstd_encode_bounded, MAX_RAW_SNAPSHOT_CHUNK_BYTES};
use kernel_core::upgrade::{find_upgrade_required_error, UpgradeLayer, UpgradeSource};
use kernel_store::oplog::OpLogManager;
use kernel_store::{
    inspect_existing_index_db, SnapshotManager, SnapshotManifest, Store, StoreStorageCapabilities,
    READABLE_SNAPSHOT_FORMATS,
};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::tempdir;

const ALL_32_SNAPSHOT_RECORD_TAGS: &[&str] = &[
    "workstream",
    "workstream_id_alias",
    "workstream_ref",
    "todo",
    "memory",
    "memory_content_version",
    "memory_retired_dots_block",
    "memory_id_alias",
    "memory_edge",
    "memory_set_item",
    "memory_activation",
    "activation_citation_days_block",
    "activation_pulse",
    "activation_trace_target",
    "activation_trace_feedback",
    "learning",
    "learning_id_alias",
    "timeline_event",
    "asset",
    "asset_id_alias",
    "scope_redirect",
    "entity_tombstone",
    "recipe",
    "eval_case",
    "eval_run",
    "recall_trace",
    "reflection_proposal",
    "transcript_session",
    "transcript_chunk",
    "transcript_remote_object",
    "dream_run",
    "daily_note",
];

fn read_lf_bytes(path: &Path) -> Vec<u8> {
    fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("failed reading {}: {e}", path.display()))
        .replace("\r\n", "\n")
        .into_bytes()
}

fn compat_snap_fixture_root(format_v: u32) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(format!("../../fixtures/compat_snap_v{format_v}"))
}

fn materialize_compat_snap_home(fixture_root: &Path, dst_home: &Path) {
    let replica: Value =
        serde_json::from_str(&fs::read_to_string(fixture_root.join("replica.json")).unwrap())
            .unwrap();
    let replica_id = replica["replica_id"].as_str().unwrap();

    let ops_dir = dst_home.join("store/ops");
    let rep_ops_dir = ops_dir.join(replica_id);
    let snap_manifests_dir = dst_home.join("store/snapshots/manifests");
    let snap_chunks_dir = dst_home.join("store/snapshots/chunks");
    fs::create_dir_all(&rep_ops_dir).unwrap();
    fs::create_dir_all(&snap_manifests_dir).unwrap();
    fs::create_dir_all(&snap_chunks_dir).unwrap();

    for fname in ["config.toml", "replica.json"] {
        fs::write(dst_home.join(fname), read_lf_bytes(&fixture_root.join(fname))).unwrap();
    }
    fs::write(
        ops_dir.join("current.wal"),
        read_lf_bytes(&fixture_root.join("tail_active.wal")),
    )
    .unwrap();
    fs::write(
        ops_dir.join("seal.state.json"),
        read_lf_bytes(&fixture_root.join("seal.state.json")),
    )
    .unwrap();
    fs::write(
        dst_home.join("store/snapshots/latest.json"),
        read_lf_bytes(&fixture_root.join("latest.json")),
    )
    .unwrap();

    let tail_raw = read_lf_bytes(&fixture_root.join("tail_sealed_ops.jsonl"));
    let tail_zst =
        zstd_encode_bounded(&tail_raw, MAX_RAW_SNAPSHOT_CHUNK_BYTES, 3, "compat-tail").unwrap();
    let tail_hash16 = &blake3::hash(&tail_zst).to_hex().to_string()[..16];
    fs::write(
        rep_ops_dir.join(format!("000002-{tail_hash16}.seg.zst")),
        &tail_zst,
    )
    .unwrap();

    let mut snap_manifest: SnapshotManifest = serde_json::from_str(
        &fs::read_to_string(fixture_root.join("snapshot_manifest.json")).unwrap(),
    )
    .unwrap();
    for ch in &mut snap_manifest.chunks {
        let raw_name = match ch.kind.as_str() {
            "core" => "snapshot_core.jsonl",
            "refs" => "snapshot_refs.jsonl",
            other => panic!("unexpected compat snapshot chunk kind: {other}"),
        };
        let raw = read_lf_bytes(&fixture_root.join(raw_name));
        assert_eq!(raw.len() as u64, ch.raw_bytes, "raw size mismatch on {raw_name}");
        let zst = zstd_encode_bounded(&raw, MAX_RAW_SNAPSHOT_CHUNK_BYTES, 3, raw_name).unwrap();
        let hash = blake3::hash(&zst).to_hex().to_string();
        ch.blake3_hash = hash.clone();
        ch.compressed_bytes = zst.len() as u64;
        fs::write(snap_chunks_dir.join(format!("{hash}.chunk.zst")), &zst).unwrap();
    }
    fs::write(
        snap_manifests_dir.join(format!("{}.json", snap_manifest.snapshot_id)),
        serde_json::to_string_pretty(&snap_manifest).unwrap(),
    )
    .unwrap();
}

#[test]
fn wave_a_compat_snap_fixtures_exist_cover_all_32_variants_and_replay_with_exact_digests() {
    let caps = StoreStorageCapabilities::current();
    assert_eq!(caps.readable_snapshots, READABLE_SNAPSHOT_FORMATS);
    assert!(caps.supports_write_snapshot(4));
    assert!(caps.supports_read_oplog(OPLOG_SCHEMA_VERSION));
    assert!(caps.supports_write_oplog(OPLOG_SCHEMA_VERSION));
    assert!(caps.supports_read_wal_batch(1));

    for &format_v in READABLE_SNAPSHOT_FORMATS {
        let root = compat_snap_fixture_root(format_v);
        assert!(
            root.is_dir(),
            "missing required frozen fixture directory {}",
            root.display()
        );
        let manifest: Value = serde_json::from_str(
            &fs::read_to_string(root.join("manifest.json")).expect("read compat manifest.json"),
        )
        .unwrap();
        assert_eq!(manifest["schema_versions"]["snapshot"], format_v);
        assert_eq!(manifest["schema_versions"]["oplog"], OPLOG_SCHEMA_VERSION);

        // Verify all 32 SnapshotRecord tags appear across the frozen snapshot JSONL chunks.
        let mut seen_tags = BTreeSet::new();
        for fname in ["snapshot_core.jsonl", "snapshot_refs.jsonl"] {
            let text = String::from_utf8(read_lf_bytes(&root.join(fname))).unwrap();
            for line in text.lines().filter(|l| !l.trim().is_empty()) {
                let row: Value = serde_json::from_str(line).unwrap();
                seen_tags.insert(row["t"].as_str().unwrap().to_string());
            }
        }
        let expected_tags: BTreeSet<String> = ALL_32_SNAPSHOT_RECORD_TAGS
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        assert_eq!(
            seen_tags, expected_tags,
            "compat_snap_v{format_v} must cover all 32 SnapshotRecord variants"
        );

        // Verify frozen tail_active.wal includes a real wal_batch_v=1 batch frame.
        let wal_text = String::from_utf8(read_lf_bytes(&root.join("tail_active.wal"))).unwrap();
        assert!(
            wal_text.lines().any(|l| l.contains("\"wal_batch_v\":1")),
            "compat_snap_v{format_v} tail_active.wal must exercise frozen WalBatchFrame"
        );

        // Materialize and verify cold build + warm reopen + doctor_verify + exact digests.
        let tmp = tempdir().unwrap();
        let home = tmp.path().join(format!("compat_v{format_v}"));
        materialize_compat_snap_home(&root, &home);

        let snap_manifest = SnapshotManager::load_latest_local_manifest(&home.join("store"))
            .unwrap()
            .expect("latest local snapshot");
        assert_eq!(snap_manifest.format_v, format_v);
        assert!(
            snap_manifest.retention.pruned_count >= 1,
            "compat_snap_v{format_v} must carry non-empty RetentionSummary"
        );

        let cold_digests = {
            let store = Store::open(&home).unwrap();
            let doc = store.doctor_verify().unwrap();
            assert!(doc.ok, "doctor_verify failed: {:?}", doc.count_mismatches);
            let conn = open_ro_index(&store);
            digests_to_json(&conn)
        };
        assert_eq!(
            cold_digests, manifest["expected_digests"],
            "compat_snap_v{format_v} cold rebuild canonical digest drift"
        );

        // Warm reopen must preserve exact digest parity.
        let warm_digests = {
            let store = Store::open(&home).unwrap();
            let doc = store.doctor_verify().unwrap();
            assert!(doc.ok, "warm doctor_verify failed: {:?}", doc.count_mismatches);
            let conn = open_ro_index(&store);
            digests_to_json(&conn)
        };
        assert_eq!(warm_digests, manifest["expected_digests"]);
    }
}

#[test]
fn wave_a_header_probes_detect_future_formats_even_with_breaking_shapes_and_guard_gc() {
    // 1. Future SnapshotManifest (v5) with incompatible `chunks` field type + valid semver hint
    let future_snap_bytes = br#"{
        "snapshot_id": "snap-future-v5",
        "format_v": 5,
        "min_cli_version": "v0.3.0",
        "chunks": "not-an-array-in-v5",
        "retention": 42
    }"#;
    let err = SnapshotManager::parse_manifest_bytes_checked(
        future_snap_bytes,
        UpgradeSource::Remote,
    )
    .unwrap_err();
    let upg = find_upgrade_required_error(err.as_ref()).expect("typed UpgradeRequiredError");
    assert_eq!(upg.info.layer, UpgradeLayer::Snapshot);
    assert_eq!(upg.info.source, UpgradeSource::Remote);
    assert_eq!(upg.info.observed_v, 5);
    assert_eq!(upg.info.supported_versions, vec![4]);
    assert_eq!(upg.info.min_cli_version.as_deref(), Some("0.3.0"));

    // 2. Future SnapshotManifest (v6) with malformed non-string min_cli_version degrades hint to None
    let malformed_hint_bytes = br#"{
        "format_v": 6,
        "min_cli_version": ["https://evil.example.com"],
        "chunks": {}
    }"#;
    let err2 = SnapshotManager::parse_manifest_bytes_checked(
        malformed_hint_bytes,
        UpgradeSource::Local,
    )
    .unwrap_err();
    let upg2 = find_upgrade_required_error(err2.as_ref()).expect("typed UpgradeRequiredError");
    assert_eq!(upg2.info.observed_v, 6);
    assert_eq!(upg2.info.min_cli_version, None);

    // 3. Legacy SnapshotManifest (v3) fails as plain legacy error (NOT UpgradeRequired)
    let legacy_snap = br#"{"snapshot_id":"snap-old","format_v":3,"created_at":"2026-01-15T00:00:00Z"}"#;
    let err3 = SnapshotManager::parse_manifest_bytes_checked(legacy_snap, UpgradeSource::Local)
        .unwrap_err();
    assert!(find_upgrade_required_error(err3.as_ref()).is_none());

    // 4. Future compressed OpLog segment (schema_v=3 with unknown payload variant)
    let future_op_line = r#"{"op_id":"op_v3","schema_v":3,"hlc":{"physical_ms":1,"logical":0,"replica_id":"r"},"replica_id":"r","payload":{"op":"future_variant","data":{"x":1}}}"#;
    let zst = zstd_encode_bounded(
        future_op_line.as_bytes(),
        MAX_RAW_SNAPSHOT_CHUNK_BYTES,
        3,
        "future-op",
    )
    .unwrap();
    let seg_err = OpLogManager::decode_and_validate_compressed_segment_with_source(
        &zst,
        "ops/r/000001-deadbeefdeadbeef.seg.zst",
        UpgradeSource::Remote,
    )
    .unwrap_err();
    let seg_upg = find_upgrade_required_error(seg_err.as_ref()).expect("oplog UpgradeRequired");
    assert_eq!(seg_upg.info.layer, UpgradeLayer::Oplog);
    assert_eq!(seg_upg.info.source, UpgradeSource::Remote);
    assert_eq!(seg_upg.info.observed_v, 3);

    // 5. Local snapshot GC refuses to delete a newer v5 manifest or chunks on disk
    let tmp = tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (v4_snap, _) = store.compact_local(0, false).unwrap();
    let future_m_path = SnapshotManager::manifest_path(store.store_dir(), "snap-future-gc-v5");
    fs::write(&future_m_path, future_snap_bytes).unwrap();
    let gc_err = SnapshotManager::gc_old_local_snapshots_protecting_with_warnings(
        store.store_dir(),
        &v4_snap.snapshot_id,
        &HashSet::new(),
    )
    .unwrap_err();
    assert!(find_upgrade_required_error(gc_err.as_ref()).is_some());
    assert!(future_m_path.exists(), "newer manifest must be preserved intact");

    // 6. Protected manifest that is corrupt/unreadable also refuses GC (fail-closed)
    fs::remove_file(&future_m_path).unwrap();
    let corrupt_prot = SnapshotManager::manifest_path(store.store_dir(), "snap-corrupt-prot");
    fs::write(&corrupt_prot, b"{not-json").unwrap();
    let prot_set = HashSet::from(["snap-corrupt-prot".to_string()]);
    assert!(SnapshotManager::gc_old_local_snapshots_protecting_with_warnings(
        store.store_dir(),
        &v4_snap.snapshot_id,
        &prot_set,
    )
    .is_err());
    assert!(corrupt_prot.exists());

    // 7. Non-JSON candidate manifest also refuses GC (fail-closed)
    assert!(SnapshotManager::gc_old_local_snapshots_protecting_with_warnings(
        store.store_dir(),
        &v4_snap.snapshot_id,
        &HashSet::new(),
    )
    .is_err());
    fs::remove_file(&corrupt_prot).unwrap();

    // 8. load_local_manifest_by_id rejects missing manifest and mismatched snapshot_id
    assert!(SnapshotManager::load_local_manifest_by_id(store.store_dir(), "snap-missing").is_err());
    let wrong_id_path = SnapshotManager::manifest_path(store.store_dir(), "snap-wrong-name");
    let valid_raw = fs::read(SnapshotManager::manifest_path(store.store_dir(), &v4_snap.snapshot_id)).unwrap();
    fs::write(&wrong_id_path, &valid_raw).unwrap();
    let mismatch_err =
        SnapshotManager::load_local_manifest_by_id(store.store_dir(), "snap-wrong-name").unwrap_err();
    assert!(mismatch_err.to_string().contains("mismatch"));
    fs::remove_file(&wrong_id_path).unwrap();
}

#[test]
fn wave_a_wal_raw_value_checksum_and_ambiguous_discriminator_guards() {
    let dir = tempdir().unwrap();
    let store_dir = dir.path();
    let ops_dir = store_dir.join("ops");
    fs::create_dir_all(&ops_dir).unwrap();
    let wal_path = ops_dir.join("current.wal");

    // 1. Historical WalBatchFrame omitting optional fields (`workstream_id`, `todo_id`) that
    //    Rust's serializer WOULD re-emit as `null` if reserialized before hashing.
    let legacy_ops_raw = r#"[{"op_id":"op_raw_1","schema_v":2,"hlc":{"physical_ms":1770000000000,"logical":0,"replica_id":"rep_hist"},"replica_id":"rep_hist","scope_id":"personal","actor":{"kind":"system","client":"daemon"},"payload":{"op":"timeline_append","data":{"id":"tml_raw_1","timestamp":"2026-01-15T00:00:00Z","kind":"note","summary":"frozen historical batch","details":"","files":[],"commit_sha":"","metadata":{}}}}]"#;
    let legacy_hash = blake3::hash(legacy_ops_raw.as_bytes()).to_hex().to_string();
    let raw_batch_line = format!(
        r#"{{"wal_batch_v":1,"ops":{},"blake3":"{}"}}"#,
        legacy_ops_raw, legacy_hash
    );
    fs::write(&wal_path, format!("{raw_batch_line}\n")).unwrap();
    let recovered = OpLogManager::read_wal_only(store_dir).unwrap();
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].op_id, "op_raw_1");
    let reserialized_hash = blake3::hash(serde_json::to_string(&recovered).unwrap().as_bytes())
        .to_hex()
        .to_string();
    assert_ne!(
        reserialized_hash, legacy_hash,
        "reserialization must diverge from raw bytes, proving RawValue hash verification"
    );

    // 2. Future wal_batch_v=2 without trailing newline -> UpgradeRequired(WalBatch) & bytes preserved
    let future_batch = r#"{"wal_batch_v":2,"payload":"opaque-v2"}"#;
    fs::write(&wal_path, future_batch.as_bytes()).unwrap();
    let err = OpLogManager::open(store_dir, "rep_test".into()).err().unwrap();
    let upg = find_upgrade_required_error(err.as_ref()).expect("WalBatch UpgradeRequired");
    assert_eq!(upg.info.layer, UpgradeLayer::WalBatch);
    assert_eq!(upg.info.observed_v, 2);
    assert_eq!(fs::read_to_string(&wal_path).unwrap(), future_batch);

    // 3. Valid-checksum wal_batch_v=1 containing schema_v=3 op -> UpgradeRequired(Oplog) & bytes preserved
    let v3_ops_raw = r#"[{"op_id":"op_b_v3","schema_v":3,"payload":{"FutureOp":true}}]"#;
    let v3_hash = blake3::hash(v3_ops_raw.as_bytes()).to_hex().to_string();
    let v3_batch = format!(r#"{{"wal_batch_v":1,"ops":{},"blake3":"{}"}}"#, v3_ops_raw, v3_hash);
    fs::write(&wal_path, v3_batch.as_bytes()).unwrap();
    let err_v3 = OpLogManager::open(store_dir, "rep_test".into()).err().unwrap();
    let upg_v3 = find_upgrade_required_error(err_v3.as_ref()).expect("Oplog UpgradeRequired");
    assert_eq!(upg_v3.info.layer, UpgradeLayer::Oplog);
    assert_eq!(upg_v3.info.observed_v, 3);
    assert_eq!(fs::read_to_string(&wal_path).unwrap(), v3_batch);

    // 4. Ambiguous/duplicate discriminators fail closed without truncating
    for bad in [
        r#"{"wal_batch_v":1,"schema_v":2,"ops":[],"blake3":"00"}"#,
        r#"{"wal_batch_v":1,"wal_batch_v":2,"ops":[],"blake3":"00"}"#,
        r#"{"schema_v":2,"schema_v":3,"op_id":"dup"}"#,
        r#"{"wal_batch_v":"1","ops":[],"blake3":"00"}"#,
    ] {
        fs::write(&wal_path, bad.as_bytes()).unwrap();
        let e = OpLogManager::open(store_dir, "rep_test".into()).err().unwrap();
        assert!(
            e.to_string().contains("ambiguous or duplicate"),
            "unexpected error for {bad}: {e}"
        );
        assert_eq!(fs::read_to_string(&wal_path).unwrap(), bad);
    }
}

#[test]
fn wave_a_sqlite_downgrade_guard_rejects_newer_schema_in_open_inspect_and_quarantine() {
    let dir = tempdir().unwrap();
    {
        let _store = Store::open(dir.path()).unwrap();
    }
    let db_path = dir.path().join("cache/index.db");
    let future_v = SQLITE_SCHEMA_VERSION + 1;
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO meta_state(key, value) VALUES ('schema_version', ?1)",
            [future_v.to_string()],
        )
        .unwrap();
    }

    // Both Store::open and inspect_existing_index_db must return typed SqliteProjection UpgradeRequired
    let open_err = Store::open(dir.path()).err().unwrap();
    let upg = find_upgrade_required_error(open_err.as_ref()).expect("SqliteProjection UpgradeRequired");
    assert_eq!(upg.info.layer, UpgradeLayer::SqliteProjection);
    assert_eq!(upg.info.source, UpgradeSource::Local);
    assert_eq!(upg.info.observed_v, future_v);

    let inspect_err = inspect_existing_index_db(&db_path, 1500).unwrap_err();
    let upg2 = find_upgrade_required_error(inspect_err.as_ref()).expect("inspect UpgradeRequired");
    assert_eq!(upg2.info.observed_v, future_v);

    // Malformed non-numeric schema_version fails with explicit metadata error
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO meta_state(key, value) VALUES ('schema_version', 'not-a-num')",
            [],
        )
        .unwrap();
    }
    let mal_err = Store::open(dir.path()).err().unwrap();
    assert!(mal_err.to_string().contains("malformed schema_version"));

    // Missing schema_version row triggers clean rebuild
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute("DELETE FROM meta_state WHERE key = 'schema_version'", [])
            .unwrap();
    }
    assert!(Store::open(dir.path()).is_ok());

    // Interrupted quarantine recovery preserves a newer staged shadow DB instead of publishing it
    let q_dir = tempdir().unwrap();
    {
        let _store = Store::open(q_dir.path()).unwrap();
    }
    let q_cache = q_dir.path().join("cache");
    let q_index = q_cache.join("index.db");
    let gen_name = "gen-01J00000000000000000000001";
    let gen_dir = q_cache.join("corrupt").join(gen_name);
    fs::create_dir_all(&gen_dir).unwrap();
    let shadow_name = "index.db.rebuild-01J00000000000000000000002";
    let shadow_path = q_cache.join(shadow_name);
    fs::copy(&q_index, &shadow_path).unwrap();
    {
        let conn = Connection::open(&shadow_path).unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO meta_state(key, value) VALUES ('schema_version', ?1)",
            [future_v.to_string()],
        )
        .unwrap();
    }
    fs::rename(&q_index, gen_dir.join("index.db")).unwrap();
    fs::write(
        gen_dir.join("intent.json"),
        serde_json::to_vec(&json!({
            "generation": gen_name,
            "evidence": "simulated corrupt",
            "shadow_filename": shadow_name,
        }))
        .unwrap(),
    )
    .unwrap();
    let q_err = Store::open(q_dir.path()).err().unwrap();
    let q_upg = find_upgrade_required_error(q_err.as_ref()).expect("quarantine UpgradeRequired");
    assert_eq!(q_upg.info.layer, UpgradeLayer::SqliteProjection);
    assert_eq!(q_upg.info.observed_v, future_v);
    assert!(shadow_path.exists(), "newer staged shadow DB must be preserved");
    assert!(!q_index.exists(), "must not publish newer shadow over live index");

    // 2. Downgrade rejection on newer cache/index.db MUST happen BEFORE WAL mutation or temp cleanup
    let wal_dir = tempdir().unwrap();
    {
        let store = Store::open(wal_dir.path()).unwrap();
        let _ = store.commit_ops(
            kernel_core::ops::ActorRef::default(),
            Some("personal"),
            vec![kernel_core::ops::OpPayload::TimelineAppend {
                id: "tml_wal_preserve".into(),
                workstream_id: None,
                todo_id: None,
                kind: "note".into(),
                summary: "wal preservation probe".into(),
                details: String::new(),
                commit_sha: String::new(),
                files: vec![],
                metadata: json!({}),
                timestamp: "2026-02-12T15:00:00Z".into(),
            }],
        ).unwrap();
    }
    let wal_path = wal_dir.path().join("store/ops/current.wal");
    let mut wal_bytes = fs::read(&wal_path).unwrap();
    while wal_bytes.last() == Some(&b'\n') {
        wal_bytes.pop();
    }
    fs::write(&wal_path, &wal_bytes).unwrap();
    let abandoned_shadow = wal_dir.path().join("cache/index.db.rebuild-01J00000000000000000000099");
    fs::write(&abandoned_shadow, b"newer-version-temp").unwrap();
    {
        let conn = Connection::open(wal_dir.path().join("cache/index.db")).unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO meta_state(key, value) VALUES ('schema_version', ?1)",
            [future_v.to_string()],
        )
        .unwrap();
    }
    let preflight_err = Store::open(wal_dir.path()).err().unwrap();
    assert_eq!(
        find_upgrade_required_error(preflight_err.as_ref()).expect("UpgradeRequired").info.layer,
        UpgradeLayer::SqliteProjection
    );
    assert_eq!(
        fs::read(&wal_path).unwrap(),
        wal_bytes,
        "failed downgrade open must preserve store/ops/current.wal byte-for-byte"
    );
    assert!(
        abandoned_shadow.exists(),
        "failed downgrade open must not delete temp files from a newer version"
    );

    // 3. Interrupted quarantine recovery ignores a corrupt staged shadow instead of promoting it
    let cq_dir = tempdir().unwrap();
    {
        let _store = Store::open(cq_dir.path()).unwrap();
    }
    let cq_cache = cq_dir.path().join("cache");
    let cq_index = cq_cache.join("index.db");
    let cq_gen = "gen-01J00000000000000000000010";
    let cq_gen_dir = cq_cache.join("corrupt").join(cq_gen);
    fs::create_dir_all(&cq_gen_dir).unwrap();
    let bad_shadow_name = "index.db.rebuild-01J00000000000000000000011";
    fs::write(cq_cache.join(bad_shadow_name), b"not-a-valid-sqlite-database").unwrap();
    fs::rename(&cq_index, cq_gen_dir.join("index.db")).unwrap();
    fs::write(
        cq_gen_dir.join("intent.json"),
        serde_json::to_vec(&json!({
            "generation": cq_gen,
            "evidence": "simulated corrupt",
            "shadow_filename": bad_shadow_name,
        }))
        .unwrap(),
    )
    .unwrap();
    let _recovered = Store::open(cq_dir.path()).expect("corrupt staged shadow should be skipped cleanly");
    let gen_count = fs::read_dir(cq_cache.join("corrupt")).unwrap().count();
    assert_eq!(gen_count, 1, "skipping corrupt staged shadow must not burn an extra quarantine slot");
}
