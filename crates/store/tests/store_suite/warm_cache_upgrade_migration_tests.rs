use super::wave_d_golden_baseline_and_failure_tests::{
    digests_to_json, golden_fixture_root, materialize_golden_v021_home,
};
use kernel_core::branding::{OPLOG_SCHEMA_VERSION, SQLITE_SCHEMA_VERSION};
use kernel_core::limits::{
    MAX_RAW_SNAPSHOT_CHUNK_BYTES, zstd_decode_bounded, zstd_encode_bounded,
};
use kernel_core::models::{AssetDescriptor, now_utc_rfc3339};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_store::snapshot::SNAPSHOT_FORMAT_VERSION;
use kernel_store::telemetry::{LocalRecallTraceInput, TraceProvenance};
use kernel_store::{SnapshotManifest, Store};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use tempfile::tempdir;

struct ManagedDatasetSpec<'a> {
    id: &'a str,
    uri: &'a str,
    title: &'a str,
    version: &'a str,
    pub_id: &'a str,
    parent_pub_id: Option<&'a str>,
    hash_char: char,
    byte_size: i64,
    hlc_sort: &'a str,
    op_id: &'a str,
    ts: &'a str,
}

fn managed_asset_upsert_with_legacy_empty_keys(spec: ManagedDatasetSpec<'_>) -> OpPayload {
    let digest = spec.hash_char.to_string().repeat(64);
    let mut entry = json!({
        "publication_id": spec.pub_id,
        "version": spec.version,
        "kind": "structured_dataset",
        "blake3": digest,
        "byte_size": spec.byte_size,
        "note": "",
        "object_key": "",
        "source_url": "",
        "hlc_sort": spec.hlc_sort,
        "op_id": spec.op_id,
    });
    if let Some(parent) = spec.parent_pub_id {
        entry["parent_publication_id"] = json!(parent);
    }
    OpPayload::AssetUpsert {
        id: spec.id.into(),
        uri: spec.uri.into(),
        title: spec.title.into(),
        description: format!("Managed dataset {}", spec.id),
        kind: "structured_dataset".into(),
        storage_mode: "managed".into(),
        source_url: String::new(),
        mount_name: "managed_local".into(),
        remote_prefix: String::new(),
        local_blob_sha256: digest,
        mime_type: "application/vnd.apache.parquet".into(),
        byte_size: spec.byte_size,
        object_count: 1,
        etag: spec.hash_char.to_string().repeat(16),
        schema: json!({"columns": ["service", "p99_ms"]}),
        descriptor: AssetDescriptor::default(),
        current_version: spec.version.into(),
        tags: vec!["demo-lab".into()],
        derived_from: Vec::new(),
        provenance: json!({ "head_publication_id": spec.pub_id, "versions": [entry] }),
        verification_status: "verified".into(),
        timestamp: spec.ts.into(),
    }
}

fn learning_capture_op(
    id: &str,
    external_dl_id: Option<&str>,
    pattern_key: &str,
    summary: &str,
    ts: &str,
) -> OpPayload {
    OpPayload::LearningCapture {
        id: id.into(),
        external_dl_id: external_dl_id.map(str::to_string),
        timestamp: ts.into(),
        source_workstream_id: None,
        source_slug: "demo-lab".into(),
        source_sections: String::new(),
        learning_type: "correction".into(),
        pattern_key: pattern_key.into(),
        summary: summary.into(),
        details: "Details".into(),
        why_reusable: "Reusable".into(),
        suggested_targets: Vec::new(),
        related_files: Vec::new(),
        see_also: String::new(),
        status: "inbox".into(),
        promoted_memory_ids: Vec::new(),
    }
}

fn inject_legacy_v30_empty_keys_into_snapshot_chunks(
    home: &Path,
    expected_asset_id: &str,
    sentinel_revision: &str,
) -> usize {
    let manifests_dir = home.join("store/snapshots/manifests");
    let chunks_dir = home.join("store/snapshots/chunks");
    let mut rewritten = 0usize;
    for entry in fs::read_dir(&manifests_dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let mut manifest: SnapshotManifest =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let mut manifest_changed = false;
        for ch in &mut manifest.chunks {
            let old_chunk_path = chunks_dir.join(format!("{}.chunk.zst", ch.blake3_hash));
            let compressed = fs::read(&old_chunk_path).unwrap();
            let raw = zstd_decode_bounded(
                &compressed,
                MAX_RAW_SNAPSHOT_CHUNK_BYTES,
                "legacy snapshot chunk decode",
            )
            .unwrap();
            let text = String::from_utf8(raw).unwrap();
            let mut out_lines = Vec::new();
            let mut chunk_changed = false;
            for line in text.lines() {
                let mut rec: Value = serde_json::from_str(line).unwrap();
                if rec.get("t").and_then(Value::as_str) == Some("asset")
                    && rec["d"]["id"].as_str() == Some(expected_asset_id)
                {
                    let prov_str = rec["d"]["provenance_json"]
                        .as_str()
                        .expect("snapshot asset row must have string provenance_json");
                    let mut prov: Value = serde_json::from_str(prov_str)
                        .expect("snapshot asset provenance_json must be valid JSON");
                    let versions = prov
                        .get_mut("versions")
                        .and_then(Value::as_array_mut)
                        .expect("snapshot managed asset must have provenance.versions[]");
                    assert!(!versions.is_empty(), "snapshot asset versions[] must be non-empty");
                    let mut inserted = 0usize;
                    for v in versions.iter_mut() {
                        let obj = v.as_object_mut().expect("version entry must be JSON object");
                        for key in ["note", "object_key", "source_url"] {
                            assert!(!obj.contains_key(key), "fresh snapshot must omit '{key}'");
                            obj.insert(key.into(), json!(""));
                            inserted += 1;
                        }
                    }
                    assert_eq!(inserted, versions.len() * 3);
                    rec["d"]["provenance_json"] = Value::String(serde_json::to_string(&prov).unwrap());
                    rec["d"]["revision"] = Value::String(sentinel_revision.into());
                    chunk_changed = true;
                    rewritten += 1;
                }
                out_lines.push(serde_json::to_string(&rec).unwrap());
            }
            if chunk_changed {
                let new_raw = format!("{}\n", out_lines.join("\n")).into_bytes();
                let new_zst = zstd_encode_bounded(
                    &new_raw,
                    MAX_RAW_SNAPSHOT_CHUNK_BYTES,
                    3,
                    "legacy snapshot chunk encode",
                )
                .unwrap();
                let new_hash = blake3::hash(&new_zst).to_hex().to_string();
                let new_chunk_path = chunks_dir.join(format!("{new_hash}.chunk.zst"));
                fs::write(&new_chunk_path, &new_zst).unwrap();
                if new_chunk_path != old_chunk_path {
                    let _ = fs::remove_file(&old_chunk_path);
                }
                ch.blake3_hash = new_hash;
                ch.raw_bytes = new_raw.len() as u64;
                ch.compressed_bytes = new_zst.len() as u64;
                manifest_changed = true;
            }
        }
        if manifest_changed {
            fs::write(&path, serde_json::to_string_pretty(&manifest).unwrap()).unwrap();
        }
    }
    rewritten
}

fn inject_legacy_v30_managed_asset_provenance(
    index_db: &Path,
    target_schema_ver: &str,
    asset_ids: &[&str],
) {
    let conn = Connection::open(index_db).unwrap();
    assert_eq!(
        conn.execute(
            "UPDATE meta_state SET value = ?1 WHERE key = 'schema_version'",
            [target_schema_ver],
        )
        .unwrap(),
        1
    );
    for &asset_id in asset_ids {
        let prov_raw: String = conn
            .query_row("SELECT provenance_json FROM assets WHERE id = ?1", [asset_id], |r| r.get(0))
            .unwrap_or_else(|e| panic!("expected managed asset {asset_id} in index.db: {e}"));
        let mut prov: Value = serde_json::from_str(&prov_raw)
            .unwrap_or_else(|e| panic!("invalid JSON in {asset_id} provenance_json: {e}"));
        let versions = prov
            .get_mut("versions")
            .and_then(Value::as_array_mut)
            .unwrap_or_else(|| panic!("managed asset {asset_id} must have provenance.versions[]"));
        assert!(!versions.is_empty());
        let mut inserted = 0usize;
        for v in versions.iter_mut() {
            let obj = v.as_object_mut().expect("version entry must be JSON object");
            for key in ["note", "object_key", "source_url"] {
                assert!(!obj.contains_key(key), "asset {asset_id} already contained '{key}'");
                obj.insert(key.into(), json!(""));
                inserted += 1;
            }
        }
        assert_eq!(inserted, versions.len() * 3);
        let legacy_prov = serde_json::to_string(&prov).unwrap();
        assert_eq!(
            conn.execute(
                "UPDATE assets SET provenance_json = ?1 WHERE id = ?2",
                params![legacy_prov, asset_id],
            )
            .unwrap(),
            1
        );
    }
}

fn inject_legacy_v30_external_asset_provenance(
    index_db: &Path,
    target_schema_ver: &str,
    asset_id: &str,
) {
    let conn = Connection::open(index_db).unwrap();
    assert_eq!(
        conn.execute(
            "UPDATE meta_state SET value = ?1 WHERE key = 'schema_version'",
            [target_schema_ver],
        )
        .unwrap(),
        1
    );
    let prov_raw: String = conn
        .query_row("SELECT provenance_json FROM assets WHERE id = ?1", [asset_id], |r| r.get(0))
        .unwrap_or_else(|e| panic!("expected external asset {asset_id} in index.db: {e}"));
    let mut prov: Value = serde_json::from_str(&prov_raw)
        .unwrap_or_else(|e| panic!("invalid JSON in {asset_id} provenance_json: {e}"));
    let obj = prov.as_object_mut().expect("external asset provenance must be JSON object");
    assert!(!obj.contains_key("versions"));
    assert_eq!(obj.get("owner_team").and_then(Value::as_str), Some("team-alpha"));
    for key in ["note", "object_key", "source_url"] {
        assert!(!obj.contains_key(key));
        obj.insert(key.into(), json!(""));
    }
    let legacy_prov = serde_json::to_string(&prov).unwrap();
    assert_eq!(
        legacy_prov,
        r#"{"note":"","object_key":"","owner_team":"team-alpha","source_url":""}"#
    );
    assert_eq!(
        conn.execute(
            "UPDATE assets SET provenance_json = ?1 WHERE id = ?2",
            params![legacy_prov, asset_id],
        )
        .unwrap(),
        1
    );
}

fn read_all_sealed_asset_publications(home: &Path) -> Vec<(String, Value)> {
    let mut publications = Vec::new();
    for entry in fs::read_dir(home.join("store/ops")).unwrap() {
        let p = entry.unwrap().path();
        if !p.is_dir() {
            continue;
        }
        for seg_entry in fs::read_dir(&p).unwrap() {
            let seg_path = seg_entry.unwrap().path();
            if seg_path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".seg.zst"))
            {
                let zst = fs::read(&seg_path).unwrap();
                let raw = zstd_decode_bounded(
                    &zst,
                    MAX_RAW_SNAPSHOT_CHUNK_BYTES,
                    "sealed seg verify",
                )
                .unwrap();
                let text = String::from_utf8(raw).unwrap();
                for line in text.lines().filter(|l| !l.trim().is_empty()) {
                    let op: Value = serde_json::from_str(line)
                        .expect("each sealed segment JSONL line must parse as valid JSON");
                    if op.pointer("/payload/op").and_then(Value::as_str) == Some("asset_upsert") {
                        if let Some(versions) = op
                            .pointer("/payload/data/provenance/versions")
                            .and_then(Value::as_array)
                        {
                            for v in versions {
                                if let Some(pub_id) =
                                    v.get("publication_id").and_then(Value::as_str)
                                {
                                    publications.push((pub_id.to_string(), v.clone()));
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    publications
}

fn assert_sealed_pub_has_legacy_empty_keys(publications: &[(String, Value)], expected_pub_id: &str) {
    let (_, entry) = publications
        .iter()
        .find(|(id, _)| id == expected_pub_id)
        .unwrap_or_else(|| {
            panic!("expected publication '{expected_pub_id}' in parsed sealed segment JSONL")
        });
    for key in ["note", "object_key", "source_url"] {
        assert_eq!(
            entry.get(key).and_then(Value::as_str),
            Some(""),
            "sealed publication '{expected_pub_id}' must retain raw empty string for '{key}'"
        );
    }
}

#[test]
fn warm_cache_upgrade_v30_stale_asset_and_learning_projections_auto_rebuild_to_v31() {
    assert_eq!(OPLOG_SCHEMA_VERSION, 2);
    assert_eq!(SNAPSHOT_FORMAT_VERSION, 4);
    assert_eq!(SQLITE_SCHEMA_VERSION, 31);

    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    // Telemetry lookup enforces a live TTL window against now_utc_rfc3339(); keep this live
    // timestamp isolated solely to telemetry and verify exact verbatim preservation below.
    let telemetry_ts = now_utc_rfc3339();

    // Layer 1 (Snapshot v4): snapshot-only managed dataset (no tail updates!) + learning.
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![
                managed_asset_upsert_with_legacy_empty_keys(ManagedDatasetSpec {
                    id: "ast_snap_only",
                    uri: "data://shared/demo/snap_metrics",
                    title: "Snapshot Metrics",
                    version: "v1",
                    pub_id: "pub_snap_01",
                    parent_pub_id: None,
                    hash_char: 'a',
                    byte_size: 256,
                    hlc_sort: "0001700000010000-00000000-ra",
                    op_id: "op_snap_1",
                    ts: "2026-01-15T10:00:00Z",
                }),
                learning_capture_op(
                    "lrn_upgrade_01",
                    Some("DL-UPGRADE-7"),
                    "upgrade-test",
                    "Initial learning with external_dl_id",
                    "2026-01-15T10:01:00Z",
                ),
            ],
        )
        .unwrap();
    store.seal_wal().unwrap();
    store.compact_local(30, true).unwrap();

    // Layer 2 (Sealed Tail v2): independent sealed-tail-only managed dataset (v1 -> v2).
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![
                managed_asset_upsert_with_legacy_empty_keys(ManagedDatasetSpec {
                    id: "ast_tail_only",
                    uri: "data://shared/demo/tail_metrics",
                    title: "Tail Metrics",
                    version: "v1",
                    pub_id: "pub_tail_01",
                    parent_pub_id: None,
                    hash_char: 'b',
                    byte_size: 384,
                    hlc_sort: "0001700000015000-00000000-ra",
                    op_id: "op_tail_1",
                    ts: "2026-01-15T10:01:15Z",
                }),
                managed_asset_upsert_with_legacy_empty_keys(ManagedDatasetSpec {
                    id: "ast_tail_only",
                    uri: "data://shared/demo/tail_metrics",
                    title: "Tail Metrics",
                    version: "v2",
                    pub_id: "pub_tail_02",
                    parent_pub_id: Some("pub_tail_01"),
                    hash_char: 'c',
                    byte_size: 512,
                    hlc_sort: "0001700000020000-00000000-ra",
                    op_id: "op_tail_2",
                    ts: "2026-01-15T10:01:30Z",
                }),
            ],
        )
        .unwrap();
    store.seal_wal().unwrap();

    // Verify legacy empty optional keys persisted verbatim per publication inside the sealed .seg.zst JSONL.
    let sealed_pubs = read_all_sealed_asset_publications(dir.path());
    assert_sealed_pub_has_legacy_empty_keys(&sealed_pubs, "pub_tail_01");
    assert_sealed_pub_has_legacy_empty_keys(&sealed_pubs, "pub_tail_02");

    // Layer 3 (Active WAL v2): learning update with external_dl_id = None.
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![learning_capture_op(
                "lrn_upgrade_01",
                None,
                "upgrade-test",
                "Updated learning preserving external_dl_id",
                "2026-01-15T10:02:00Z",
            )],
        )
        .unwrap();

    let expected_upload_hash = "c".repeat(64);
    store
        .record_data_plane_upload(
            "dest_demo",
            "tables/ast_tail_only/v2.parquet",
            "table_blob",
            &expected_upload_hash,
            512,
            false,
        )
        .unwrap();
    store
        .record_local_recall_trace(LocalRecallTraceInput {
            trace_id: "trc_survives_v31_rebuild",
            provenance: TraceProvenance::ExactProject("project:demo-lab".into()),
            session_id: Some("ses_upgrade"),
            question: "service_metrics latency",
            step: json!({ "kind": "locate", "hits": ["demo.slo"] }),
            timestamp: &telemetry_ts,
        })
        .unwrap();
    drop(store);

    // Mutate BOTH the v4 Snapshot chunk (with sentinel legacy revision) AND warm v30 index.db.
    assert_eq!(
        inject_legacy_v30_empty_keys_into_snapshot_chunks(
            dir.path(),
            "ast_snap_only",
            "rev_legacy_v30",
        ),
        1
    );
    let index_db = dir.path().join("cache/index.db");
    inject_legacy_v30_managed_asset_provenance(&index_db, "30", &["ast_snap_only", "ast_tail_only"]);
    {
        let conn = Connection::open(&index_db).unwrap();
        assert_eq!(
            conn.execute(
                "UPDATE learnings SET external_dl_id = NULL WHERE id = 'lrn_upgrade_01'",
                [],
            )
            .unwrap(),
            1
        );
        conn.execute(
            "INSERT OR REPLACE INTO cwd_workstream_hints(repo_or_cwd, last_workstream_id, updated_at)
             VALUES ('/demo-lab', 'ws_hint_v30', '2026-01-15T10:03:00Z')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO meta_state(key, value) VALUES ('warm_fast_path_canary', 'pre_upgrade')",
            [],
        )
        .unwrap();
    }

    // Reopen Store -> MUST automatically rebuild cache/index.db from v30 -> v31!
    let upgraded = Store::open(dir.path()).unwrap();
    let doc = upgraded.doctor_verify().unwrap();
    assert!(doc.ok, "doctor_verify failed after v30->v31 auto-rebuild: {doc:?}");
    assert!(doc.content_mismatches.is_empty());

    // 1. Standalone Snapshot-only asset stripped legacy keys AND recomputed canonical revision.
    let snap_asset = upgraded
        .get_asset_by_uri("data://shared/demo/snap_metrics")
        .unwrap()
        .expect("upgraded snapshot-only asset");
    assert_eq!(snap_asset.id, "ast_snap_only");
    assert_eq!(snap_asset.storage_mode, "managed");
    assert_eq!(snap_asset.current_version, "v1");
    assert_ne!(snap_asset.revision, "rev_legacy_v30");
    assert_eq!(snap_asset.provenance["head_publication_id"].as_str(), Some("pub_snap_01"));
    let snap_versions = snap_asset.provenance["versions"].as_array().unwrap();
    assert_eq!(snap_versions.len(), 1);
    assert_eq!(snap_versions[0]["publication_id"].as_str(), Some("pub_snap_01"));
    for key in ["note", "object_key", "source_url"] {
        assert!(snap_versions[0].get(key).is_none());
    }

    // 2. Independent Sealed-Tail-only asset stripped legacy keys and preserved v1 -> v2 lineage.
    let tail_asset = upgraded
        .get_asset_by_uri("data://shared/demo/tail_metrics")
        .unwrap()
        .expect("upgraded sealed-tail-only asset");
    assert_eq!(tail_asset.id, "ast_tail_only");
    assert_eq!(tail_asset.storage_mode, "managed");
    assert_eq!(tail_asset.current_version, "v2");
    assert_eq!(tail_asset.provenance["head_publication_id"].as_str(), Some("pub_tail_02"));
    let tail_versions = tail_asset.provenance["versions"].as_array().unwrap();
    let pub_ids: Vec<&str> = tail_versions
        .iter()
        .map(|v| v["publication_id"].as_str().unwrap())
        .collect();
    assert_eq!(pub_ids, vec!["pub_tail_01", "pub_tail_02"]);
    assert_eq!(tail_versions[1]["parent_publication_id"].as_str(), Some("pub_tail_01"));
    for entry in tail_versions {
        for key in ["note", "object_key", "source_url"] {
            assert!(entry.get(key).is_none());
        }
    }

    // 3. Learning restored monotonically across Snapshot v4 + Active WAL v2.
    let lrn = upgraded.get_learning("lrn_upgrade_01").unwrap().unwrap();
    assert_eq!(lrn.external_dl_id.as_deref(), Some("DL-UPGRADE-7"));
    assert_eq!(lrn.summary, "Updated learning preserving external_dl_id");

    // 4. Machine-local tables AND cache/telemetry.db preserved with exact column fidelity.
    assert_eq!(upgraded.count_data_plane_uploads().unwrap(), (1, 512));
    let trace = upgraded
        .get_local_recall_trace("trc_survives_v31_rebuild")
        .unwrap()
        .expect("telemetry trace must survive index.db rebuild");
    assert_eq!(trace.trace_id, "trc_survives_v31_rebuild");
    assert_eq!(trace.provenance, TraceProvenance::ExactProject("project:demo-lab".into()));
    assert_eq!(trace.session_id.as_deref(), Some("ses_upgrade"));
    assert_eq!(trace.question, "service_metrics latency");
    assert_eq!(trace.steps, vec![json!({ "kind": "locate", "hits": ["demo.slo"] })]);
    assert_eq!(trace.created_at, telemetry_ts);
    assert_eq!(trace.updated_at, telemetry_ts);

    {
        let conn = crate::open_ro_index(&upgraded);
        let ver: String = conn
            .query_row("SELECT value FROM meta_state WHERE key = 'schema_version'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ver, "31");
        let canary: Option<String> = conn
            .query_row("SELECT value FROM meta_state WHERE key = 'warm_fast_path_canary'", [], |r| r.get(0))
            .optional()
            .unwrap();
        assert!(canary.is_none());
        let hint: (String, String) = conn
            .query_row(
                "SELECT last_workstream_id, updated_at FROM cwd_workstream_hints WHERE repo_or_cwd = '/demo-lab'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(hint, ("ws_hint_v30".into(), "2026-01-15T10:03:00Z".into()));
        let upload_row: (String, String, String, String, i64, i64) = conn
            .query_row(
                "SELECT local_key, remote_key, kind, blake3_hash, byte_size, encrypted FROM data_plane_uploads",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )
            .unwrap();
        assert_eq!(
            upload_row,
            (
                "dest_demo".into(),
                "tables/ast_tail_only/v2.parquet".into(),
                "table_blob".into(),
                expected_upload_hash,
                512,
                0,
            )
        );
    }

    // 5. Subsequent reopen at matching v31 MUST stay on fast warm-open path (no rebuild).
    drop(upgraded);
    {
        let conn = Connection::open(&index_db).unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO meta_state(key, value) VALUES ('warm_fast_path_canary', 'still_warm')",
            [],
        )
        .unwrap();
    }
    let warm_reopened = Store::open(dir.path()).unwrap();
    {
        let conn = crate::open_ro_index(&warm_reopened);
        let canary: Option<String> = conn
            .query_row("SELECT value FROM meta_state WHERE key = 'warm_fast_path_canary'", [], |r| r.get(0))
            .optional()
            .unwrap();
        assert_eq!(canary.as_deref(), Some("still_warm"));
    }
    assert!(warm_reopened.doctor_verify().unwrap().ok);
}

#[test]
fn warm_cache_upgrade_golden_v021_baseline_and_missing_bump_negative_control() {
    let fixture_root = golden_fixture_root();
    let manifest: Value =
        serde_json::from_str(&fs::read_to_string(fixture_root.join("manifest.json")).unwrap())
            .unwrap();

    let tmp = tempdir().unwrap();
    let home = tmp.path().join("golden_upgrade_home");
    materialize_golden_v021_home(&fixture_root, &home);

    {
        let initial = Store::open(&home).unwrap();
        assert!(initial.doctor_verify().unwrap().ok);
    }
    let index_db = home.join("cache/index.db");
    inject_legacy_v30_external_asset_provenance(&index_db, "30", "ast_golden_metrics");

    // Reopen -> automatically rebuilds v30 -> v31, restoring 100% golden manifest digest parity!
    {
        let upgraded = Store::open(&home).unwrap();
        let doc = upgraded.doctor_verify().unwrap();
        assert!(doc.ok, "golden v0.2.1 warm upgrade failed doctor_verify: {doc:?}");
        let conn = crate::open_ro_index(&upgraded);
        assert_eq!(digests_to_json(&conn), manifest["expected_digests"]);
    }

    // Negative control: stale projection at current SQLITE_SCHEMA_VERSION MUST fail doctor_verify.
    inject_legacy_v30_external_asset_provenance(
        &index_db,
        &SQLITE_SCHEMA_VERSION.to_string(),
        "ast_golden_metrics",
    );
    let stale_unbumped = Store::open(&home).unwrap();
    let stale_doc = stale_unbumped.doctor_verify().unwrap();
    assert!(!stale_doc.ok);
    assert!(
        stale_doc
            .content_mismatches
            .iter()
            .any(|m| m.starts_with("assets: content digest mismatch")),
        "expected assets digest mismatch in negative control: {stale_doc:?}"
    );
}

#[test]
fn warm_cache_upgrade_v30_without_snapshot_rebuilds_from_sealed_and_active_wal() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    // Sealed Tail v2 only (NO compaction / NO snapshot on disk!) + Active WAL v2.
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![managed_asset_upsert_with_legacy_empty_keys(ManagedDatasetSpec {
                id: "ast_nosnap_01",
                uri: "data://shared/demo/nosnap_metrics",
                title: "No-Snapshot Metrics",
                version: "v1",
                pub_id: "pub_nosnap_01",
                parent_pub_id: None,
                hash_char: 'd',
                byte_size: 128,
                hlc_sort: "0001700000030000-00000000-ra",
                op_id: "op_nosnap_1",
                ts: "2026-01-15T10:05:00Z",
            })],
        )
        .unwrap();
    store.seal_wal().unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![learning_capture_op(
                "lrn_nosnap_01",
                Some("DL-NOSNAP-1"),
                "nosnap-upgrade",
                "Active WAL learning without snapshot",
                "2026-01-15T10:06:00Z",
            )],
        )
        .unwrap();
    drop(store);

    assert!(!dir.path().join("store/snapshots/latest.json").exists());
    let sealed_pubs = read_all_sealed_asset_publications(dir.path());
    assert_sealed_pub_has_legacy_empty_keys(&sealed_pubs, "pub_nosnap_01");

    let index_db = dir.path().join("cache/index.db");
    inject_legacy_v30_managed_asset_provenance(&index_db, "30", &["ast_nosnap_01"]);
    {
        let conn = Connection::open(&index_db).unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO cwd_workstream_hints(repo_or_cwd, last_workstream_id, updated_at)
             VALUES ('/demo-lab/nosnap', 'ws_hint_nosnap', '2026-01-15T10:07:00Z')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO meta_state(key, value) VALUES ('warm_fast_path_canary', 'nosnap_v30')",
            [],
        )
        .unwrap();
    }

    let upgraded = Store::open(dir.path()).unwrap();
    let doc = upgraded.doctor_verify().unwrap();
    assert!(doc.ok, "snapshot-less v30->v31 auto-rebuild failed: {doc:?}");

    let asset = upgraded.get_asset_by_uri("data://shared/demo/nosnap_metrics").unwrap().unwrap();
    let v0 = &asset.provenance["versions"][0];
    assert_eq!(v0["publication_id"].as_str(), Some("pub_nosnap_01"));
    for key in ["note", "object_key", "source_url"] {
        assert!(v0.get(key).is_none());
    }
    assert_eq!(upgraded.get_learning("lrn_nosnap_01").unwrap().unwrap().external_dl_id.as_deref(), Some("DL-NOSNAP-1"));

    let conn = crate::open_ro_index(&upgraded);
    let ver: String = conn
        .query_row("SELECT value FROM meta_state WHERE key = 'schema_version'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ver, "31");
    let canary: Option<String> = conn
        .query_row("SELECT value FROM meta_state WHERE key = 'warm_fast_path_canary'", [], |r| r.get(0))
        .optional()
        .unwrap();
    assert!(canary.is_none());
    let hint: String = conn
        .query_row(
            "SELECT last_workstream_id FROM cwd_workstream_hints WHERE repo_or_cwd = '/demo-lab/nosnap'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(hint, "ws_hint_nosnap");
}

#[test]
fn warm_cache_upgrade_frozen_v31_managed_dataset_warm_parity_catches_unbumped_projection_drift() {
    // Hardcoded literal v31 derived row values + table digests (never computed by production
    // helpers). Any future change to managed-dataset provenance, AssetDescriptor serde,
    // learning projection, or entity_tombstones without bumping SQLITE_SCHEMA_VERSION past 31
    // takes the warm fast path and IMMEDIATELY fails Store::doctor_verify() below.
    const FROZEN_V31_PROV: &str = r#"{"encrypted":false,"head_publication_id":"pub_frozen_v31_02","latest_blake3":"ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff","versions":[{"blake3":"eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee","byte_size":1024,"encrypted":false,"hlc_sort":"0001700000010000-00000000-rep_01MB35V31ORACLE0000000001","kind":"structured_dataset","mime_type":"application/vnd.apache.parquet","op_id":"01MB35V31OP000000000000001","publication_id":"pub_frozen_v31_01","schema":{"columns":["service","p99_ms"]},"version":"v1"},{"blake3":"ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff","byte_size":2048,"encrypted":false,"hlc_sort":"0001700000014000-00000000-rep_01MB35V31ORACLE0000000001","kind":"structured_dataset","mime_type":"application/vnd.apache.parquet","op_id":"01MB35V31OP000000000000005","parent_publication_id":"pub_frozen_v31_01","publication_id":"pub_frozen_v31_02","schema":{"columns":["service","p99_ms"]},"version":"v2"}]}"#;
    const FROZEN_V31_DESC: &str = r#"{"granularity":"artifact","catalog_status":"described","when_to_use":"SLO latency queries","not_for":"","aliases":["latency_v31"],"entities":["service"],"access_recipe":"","coverage":"2026-Q1","virtual_path":"Ops/FrozenV31"}"#;
    const FROZEN_V31_SCHEMA: &str = r#"{"columns":["service","p99_ms"]}"#;
    const FROZEN_V31_REV: &str = "427e7cb7ff9c9677";
    const FROZEN_V31_TOMB_NATKEY: &str = "data://shared/demo/frozen_v31_deleted";
    const FROZEN_V31_TOMB_HLC: &str = "0001700000013000-00000000-rep_01MB35V31ORACLE0000000001";
    const FROZEN_V31_ASSETS_BLAKE3: &str =
        "c02836465d4e0fb9f2b92489ce9f08453d2f11a0da309cb24812c5bdcbed159f";
    const FROZEN_V31_LEARNINGS_BLAKE3: &str =
        "1001e4c484912f79c7f537310160dff86b810dbd7df8290b7ae38bce5edad6c4";
    const FROZEN_V31_TOMB_BLAKE3: &str =
        "ceb02476747ac87a5dfaee00635ba5307cdf7a03680d3b07c58bc2d868132e96";

    let tmp = tempdir().unwrap();
    let home = tmp.path().join("frozen_v31_oracle");
    let ops_dir = home.join("store/ops");
    fs::create_dir_all(&ops_dir).unwrap();
    let rep = "rep_01MB35V31ORACLE0000000001";
    let actor = json!({"kind": "agent", "client": "frozen-v31", "session_id": "sess_frozen_v31"});

    fs::write(
        home.join("replica.json"),
        serde_json::to_string_pretty(&json!({
            "schema_v": 1, "replica_id": rep, "device_label": "demo-lab-frozen-v31",
            "hw_fingerprint_sha256": "0".repeat(64), "created_at": "2026-01-15T10:00:00Z"
        }))
        .unwrap(),
    )
    .unwrap();

    let v2_descriptor = json!({
        "granularity": "table", "catalog_status": "described",
        "when_to_use": "SLO latency queries", "not_for": "",
        "aliases": ["latency_v31"], "entities": ["service"],
        "access_recipe": "", "coverage": "2026-Q1", "virtual_path": "Ops/FrozenV31"
    });
    let v2_provenance = json!({
        "head_publication_id": "pub_frozen_v31_02",
        "versions": [{
            "publication_id": "pub_frozen_v31_02",
            "parent_publication_id": "pub_frozen_v31_01",
            "version": "v2",
            "kind": "structured_dataset", "blake3": "f".repeat(64), "byte_size": 2048,
            "hlc_sort": "0001700000014000-00000000-rep_01MB35V31ORACLE0000000001",
            "op_id": "01MB35V31OP000000000000005"
        }]
    });
    let wal_lines = [
        json!({
            "op_id": "01MB35V31OP000000000000001", "schema_v": 2,
            "hlc": {"physical_ms": 1700000010000_i64, "logical": 0, "replica_id": rep},
            "replica_id": rep, "scope_id": "project:demo-lab", "actor": actor,
            "payload": {"op": "asset_upsert", "data": {
                "id": "ast_frozen_v31_managed", "uri": "data://shared/demo/frozen_v31_metrics",
                "title": "Frozen v31 Managed Metrics",
                "description": "Pinned managed dataset for future unbumped drift detection",
                "kind": "structured_dataset", "storage_mode": "managed", "source_url": "",
                "mount_name": "managed_local", "remote_prefix": "", "local_blob_sha256": "e".repeat(64),
                "mime_type": "application/vnd.apache.parquet", "byte_size": 1024, "object_count": 1,
                "etag": "e".repeat(16), "schema": {"columns": ["service", "p99_ms"]},
                "descriptor": {
                    "granularity": "table", "catalog_status": "described",
                    "when_to_use": "SLO latency queries", "not_for": "",
                    "aliases": ["latency_v31"], "entities": ["service"],
                    "access_recipe": "", "coverage": "2026-Q1", "virtual_path": "Ops/FrozenV31"
                },
                "current_version": "v1", "tags": ["demo-lab", "slo"], "derived_from": [],
                "provenance": {
                    "head_publication_id": "pub_frozen_v31_01",
                    "versions": [{
                        "publication_id": "pub_frozen_v31_01", "version": "v1",
                        "kind": "structured_dataset", "blake3": "e".repeat(64), "byte_size": 1024,
                        "hlc_sort": "0001700000010000-00000000-rep_01MB35V31ORACLE0000000001",
                        "op_id": "01MB35V31OP000000000000001"
                    }]
                },
                "verification_status": "verified", "timestamp": "2026-01-15T10:00:00Z"
            }}
        }),
        json!({
            "op_id": "01MB35V31OP000000000000002", "schema_v": 2,
            "hlc": {"physical_ms": 1700000011000_i64, "logical": 0, "replica_id": rep},
            "replica_id": rep, "scope_id": "project:demo-lab", "actor": actor,
            "payload": {"op": "learning_capture", "data": {
                "id": "lrn_frozen_v31", "external_dl_id": "DL-FROZEN-31",
                "timestamp": "2026-01-15T10:01:00Z", "source_workstream_id": null,
                "source_slug": "demo-lab", "source_sections": "", "learning_type": "correction",
                "pattern_key": "frozen-v31", "summary": "Frozen v31 learning row",
                "details": "Pinned details", "why_reusable": "Reusable",
                "suggested_targets": [], "related_files": [], "see_also": "",
                "status": "inbox", "promoted_memory_ids": []
            }}
        }),
        json!({
            "op_id": "01MB35V31OP000000000000003", "schema_v": 2,
            "hlc": {"physical_ms": 1700000012000_i64, "logical": 0, "replica_id": rep},
            "replica_id": rep, "scope_id": "project:demo-lab", "actor": actor,
            "payload": {"op": "asset_upsert", "data": {
                "id": "ast_frozen_v31_tomb", "uri": "data://shared/demo/frozen_v31_deleted",
                "title": "To Be Deleted", "description": "", "kind": "raw_blob",
                "storage_mode": "external", "source_url": "https://example.com/demo-lab/deleted.jsonl",
                "mount_name": "remote_http", "remote_prefix": "demo-lab/deleted.jsonl",
                "local_blob_sha256": "", "mime_type": "application/x-ndjson", "byte_size": 16,
                "object_count": 1, "etag": "etag_del_v31", "schema": {},
                "descriptor": {
                    "granularity": "artifact", "catalog_status": "undescribed",
                    "when_to_use": "", "not_for": "", "aliases": [], "entities": [],
                    "access_recipe": "", "coverage": "", "virtual_path": ""
                },
                "current_version": "v1", "tags": [], "derived_from": [], "provenance": {},
                "verification_status": "draft", "timestamp": "2026-01-15T10:02:00Z"
            }}
        }),
        json!({
            "op_id": "01MB35V31OP000000000000004", "schema_v": 2,
            "hlc": {"physical_ms": 1700000013000_i64, "logical": 0, "replica_id": rep},
            "replica_id": rep, "scope_id": "project:demo-lab", "actor": actor,
            "payload": {"op": "asset_delete", "data": {
                "id": "ast_frozen_v31_tomb", "timestamp": "2026-01-15T10:03:00Z"
            }}
        }),
        json!({
            "op_id": "01MB35V31OP000000000000005", "schema_v": 2,
            "hlc": {"physical_ms": 1700000014000_i64, "logical": 0, "replica_id": rep},
            "replica_id": rep, "scope_id": "project:demo-lab", "actor": actor,
            "payload": {"op": "asset_upsert", "data": {
                "id": "ast_frozen_v31_managed", "uri": "data://shared/demo/frozen_v31_metrics",
                "title": "Frozen v31 Managed Metrics",
                "description": "Pinned managed dataset for future unbumped drift detection",
                "kind": "structured_dataset", "storage_mode": "managed", "source_url": "",
                "mount_name": "managed_local", "remote_prefix": "", "local_blob_sha256": "f".repeat(64),
                "mime_type": "application/vnd.apache.parquet", "byte_size": 2048, "object_count": 1,
                "etag": "f".repeat(16), "schema": {"columns": ["service", "p99_ms"]},
                "descriptor": v2_descriptor,
                "current_version": "v2", "tags": ["demo-lab", "slo"], "derived_from": [],
                "provenance": v2_provenance,
                "verification_status": "verified", "timestamp": "2026-01-15T10:04:00Z"
            }}
        }),
    ];
    let wal_text = wal_lines.iter().map(|v| serde_json::to_string(v).unwrap()).collect::<Vec<_>>().join("\n") + "\n";
    fs::write(ops_dir.join("current.wal"), wal_text).unwrap();

    {
        let boot = Store::open(&home).unwrap();
        assert!(boot.doctor_verify().unwrap().ok);
        boot.seal_wal().unwrap();
    }
    let index_db = home.join("cache/index.db");
    {
        let conn = Connection::open(&index_db).unwrap();
        assert_eq!(conn.execute("UPDATE meta_state SET value = '31' WHERE key = 'schema_version'", []).unwrap(), 1);
        conn.execute(
            "INSERT OR REPLACE INTO meta_state(key, value) VALUES ('warm_fast_path_canary', 'frozen_v31')",
            [],
        )
        .unwrap();
        assert_eq!(
            conn.execute(
                "UPDATE assets SET provenance_json = ?1, descriptor_json = ?2, schema_json = ?3,
                 revision = ?4, current_version = 'v2', etag = ?5, local_blob_sha256 = ?6,
                 byte_size = 2048, mime_type = 'application/vnd.apache.parquet',
                 verification_status = 'verified' WHERE id = 'ast_frozen_v31_managed'",
                params![FROZEN_V31_PROV, FROZEN_V31_DESC, FROZEN_V31_SCHEMA, FROZEN_V31_REV, "f".repeat(16), "f".repeat(64)],
            )
            .unwrap(),
            1
        );
        assert_eq!(
            conn.execute(
                "UPDATE learnings SET external_dl_id = 'DL-FROZEN-31', summary = 'Frozen v31 learning row', status = 'inbox' WHERE id = 'lrn_frozen_v31'",
                [],
            )
            .unwrap(),
            1
        );
        assert_eq!(
            conn.execute(
                "UPDATE entity_tombstones SET natural_key = ?1, hlc_sort = ?2, terminal_status = 'deleted', payload_json = '' WHERE entity_kind = 'asset' AND entity_id = 'ast_frozen_v31_tomb'",
                params![FROZEN_V31_TOMB_NATKEY, FROZEN_V31_TOMB_HLC],
            )
            .unwrap(),
            1
        );
    }

    let reopened = Store::open(&home).unwrap();
    let doc = reopened.doctor_verify().unwrap();
    assert!(
        doc.ok,
        "frozen v31 warm-cache parity failed doctor_verify (bump SQLITE_SCHEMA_VERSION if projection changed intentionally): {doc:?}"
    );
    assert!(doc.content_mismatches.is_empty());

    let conn = crate::open_ro_index(&reopened);
    let canary: Option<String> = conn
        .query_row("SELECT value FROM meta_state WHERE key = 'warm_fast_path_canary'", [], |r| r.get(0))
        .optional()
        .unwrap();
    if SQLITE_SCHEMA_VERSION == 31 {
        assert_eq!(canary.as_deref(), Some("frozen_v31"));
        let digests = digests_to_json(&conn);
        assert_eq!(digests["assets"], json!({"row_count": 1, "blake3_hash": FROZEN_V31_ASSETS_BLAKE3}));
        assert_eq!(digests["learnings"], json!({"row_count": 1, "blake3_hash": FROZEN_V31_LEARNINGS_BLAKE3}));
        assert_eq!(digests["entity_tombstones"], json!({"row_count": 1, "blake3_hash": FROZEN_V31_TOMB_BLAKE3}));
    } else {
        assert!(SQLITE_SCHEMA_VERSION > 31);
        assert!(canary.is_none());
    }
}

#[test]
fn warm_cache_upgrade_v020_v30_stale_rename_alias_and_recipe_run_state_auto_rebuild_to_v31() {
    assert_eq!(OPLOG_SCHEMA_VERSION, 2);
    assert_eq!(SNAPSHOT_FORMAT_VERSION, 4);
    assert_eq!(SQLITE_SCHEMA_VERSION, 31);

    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let mk_asset = |id: &str, uri: &str, title: &str, ts: &str| OpPayload::AssetUpsert {
        id: id.into(),
        uri: uri.into(),
        title: title.into(),
        description: String::new(),
        kind: "file".into(),
        storage_mode: "reference".into(),
        source_url: format!("file:///example/{id}.csv"),
        mount_name: "local_fs".into(),
        remote_prefix: String::new(),
        local_blob_sha256: String::new(),
        mime_type: "text/csv".into(),
        byte_size: 42,
        object_count: 1,
        etag: "e".repeat(16),
        schema: json!({}),
        descriptor: AssetDescriptor::default(),
        current_version: "v1".into(),
        tags: vec![],
        derived_from: vec![],
        provenance: json!({}),
        verification_status: "verified".into(),
        timestamp: ts.into(),
    };
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![
                mk_asset("ast_v31_a", "data://shared/demo/u2", "Asset A", "2026-01-15T10:00:00Z"),
                mk_asset("ast_v31_b", "data://shared/demo/u1", "Asset B", "2026-01-15T10:01:00Z"),
                OpPayload::RecipeUpsert {
                    id: "rcp_v31_01".into(),
                    uri: "recipe://demo-lab/preserved-run-state".into(),
                    title: "Preserved Recipe".into(),
                    description: String::new(),
                    tier: "sql_view".into(),
                    version: 1,
                    body: "SELECT 1".into(),
                    input_assets: vec![],
                    output_asset: String::new(),
                    assertions: json!([]),
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: "2026-01-15T10:02:00Z".into(),
                },
            ],
        )
        .unwrap();
    drop(store);

    // Simulate a warm cache from the last public release (`v0.2.0`, `SQLITE_SCHEMA_VERSION = 30`)
    // that accumulated a bogus stale-rename alias (`ast_v31_b -> ast_v31_a`) plus machine-local
    // hints and local recipe execution state.
    let db_path = dir.path().join("cache/index.db");
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO asset_id_aliases(alias_id, canonical_id) VALUES ('ast_v31_b', 'ast_v31_a')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO cwd_workstream_hints(repo_or_cwd, last_workstream_id, updated_at)
             VALUES ('/demo-lab/v31-upgrade', 'ws_v31_hint', '2026-01-15T10:03:00Z')",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE recipes SET last_run_at = '2026-01-15T10:04:00Z', last_run_status = 'passed'
             WHERE uri = 'recipe://demo-lab/preserved-run-state'",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE meta_state SET value = '30' WHERE key = 'schema_version'",
            [],
        )
        .unwrap();
    }

    // Reopening under v31 (unreleased v0.2.1 targeting public v0.2.0 baseline = 30) must
    // auto-rebuild, clear the bogus v30 alias, pass doctor_verify, and preserve both
    // machine-local hints AND recipe execution state (`last_run_at`/`last_run_status`).
    let upgraded = Store::open(dir.path()).unwrap();
    let doc = upgraded.doctor_verify().unwrap();
    assert!(doc.ok, "v0.2.0 (v30) -> v31 upgrade must pass doctor_verify: {doc:?}");

    let ro = crate::open_ro_index(&upgraded);
    let ver: String = ro
        .query_row("SELECT value FROM meta_state WHERE key = 'schema_version'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ver, "31");
    let alias_cnt: i64 = ro
        .query_row("SELECT COUNT(*) FROM asset_id_aliases", [], |r| r.get(0))
        .unwrap();
    assert_eq!(alias_cnt, 0, "bogus pre-delta v31 stale-rename alias must be cleared on rebuild");
    let hint_ws: String = ro
        .query_row(
            "SELECT last_workstream_id FROM cwd_workstream_hints WHERE repo_or_cwd = '/demo-lab/v31-upgrade'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(hint_ws, "ws_v31_hint");
    let run_state: (Option<String>, String) = ro
        .query_row(
            "SELECT last_run_at, last_run_status FROM recipes WHERE uri = 'recipe://demo-lab/preserved-run-state'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        run_state,
        (Some("2026-01-15T10:04:00Z".to_string()), "passed".to_string())
    );
}

#[test]
fn data_plane_upload_destination_count_escapes_sql_like_wildcards() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    store
        .record_data_plane_upload(
            "artifact:dest_a:k1",
            "artifacts/k1.parquet",
            "table_blob",
            &"a".repeat(64),
            100,
            false,
        )
        .unwrap();
    store
        .record_data_plane_upload(
            "artifact:destXa:k2",
            "artifacts/k2.parquet",
            "table_blob",
            &"b".repeat(64),
            200,
            false,
        )
        .unwrap();
    store
        .record_data_plane_upload(
            "artifact:dest%1:k3",
            "artifacts/k3.parquet",
            "table_blob",
            &"c".repeat(64),
            300,
            false,
        )
        .unwrap();
    store
        .record_data_plane_upload(
            "artifact:destXYZ1:k4",
            "artifacts/k4.parquet",
            "table_blob",
            &"d".repeat(64),
            400,
            false,
        )
        .unwrap();

    assert_eq!(
        store.count_data_plane_uploads_for_destination("dest_a").unwrap(),
        (1, 100),
        "underscore in destination id must not act as SQL LIKE wildcard"
    );
    assert_eq!(
        store.count_data_plane_uploads_for_destination("dest%1").unwrap(),
        (1, 300),
        "percent in destination id must not act as SQL LIKE wildcard"
    );
}
