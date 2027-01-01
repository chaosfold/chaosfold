//! Dataset conflict permanent convergence proofs:
//! - Commutative/idempotent Set-Union over `provenance.versions[]` + atomic Head projection (`R2-B11`)
//! - Strict associativity across 18 concurrent losing branches + monotonic acks (`R2-B06`, `R2-B07`)
//! - Diamond alias convergence preserving disjoint publication histories (`R2-B09`)
//! - Monotonic location join & rekey never advancing causal rank (`R2-B10`)
//! - Deep lineage beyond 64 versions & deletion epoch isolation (`R2-B05`)

use kernel_core::hlc::Hlc;
use kernel_core::limits::zstd_encode_bounded;
use kernel_core::models::AssetDescriptor;
use kernel_core::ops::{ActorRef, OpEnvelope, OpPayload};
use kernel_store::snapshot::{
    AssetIdAliasSnapRow, AssetSnapRow, SnapshotChunkMeta, SnapshotManifest, SnapshotRecord,
    MAX_RAW_CHUNK_BYTES, SNAPSHOT_FORMAT_VERSION,
};
use kernel_store::{
    extract_asset_conflict_branches, extract_head_publication_id, next_version_label_from_asset,
    Store,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use tempfile::tempdir;

fn ingest_envelopes(store: &Store, seq: u64, replica: &str, ops: &[OpEnvelope]) {
    let mut raw = Vec::new();
    for op in ops {
        serde_json::to_writer(&mut raw, op).unwrap();
        raw.push(b'\n');
    }
    let zst = zstd_encode_bounded(&raw, MAX_RAW_CHUNK_BYTES, 3, "test_d2_seg").unwrap();
    let hash = &blake3::hash(&zst).to_hex()[..16];
    let dir = store.store_dir().join("ops").join(replica);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{:06}-{}.seg.zst", seq, hash));
    fs::write(&path, zst).unwrap();
    store.ingest_remote_segments(&[path]).unwrap();
}

fn make_dataset_op(
    op_id: &str,
    replica_id: &str,
    phys_ms: i64,
    asset_id: &str,
    uri: &str,
    version: &str,
    pub_id: &str,
    parent_pub_id: Option<&str>,
    resolved_ids: &[&str],
    blob_hash: &str,
    object_key: &str,
    encrypted: bool,
    extra_versions: Vec<Value>,
) -> OpEnvelope {
    let hlc = Hlc::new(phys_ms, 0, replica_id);
    let hlc_sort = hlc.sort_key();
    let mut versions = extra_versions;
    let mut entry = json!({
        "publication_id": pub_id,
        "version": version,
        "kind": "structured_dataset",
        "mime_type": "application/vnd.apache.parquet",
        "sql_table": format!("ws_demo_metrics_{}", version),
        "object_key": object_key,
        "source_url": if object_key.is_empty() { "" } else { "fs:///remote/obj" },
        "mount_name": if object_key.is_empty() { "managed_local" } else { "m_fs" },
        "local_blob_sha256": blob_hash,
        "blake3": blob_hash,
        "byte_size": 128,
        "row_count": 5,
        "columns": ["id", "p99_ms"],
        "encrypted": encrypted,
        "note": format!("write {}", pub_id),
        "created_at": "2026-02-10T10:00:00Z",
        "hlc_sort": hlc_sort,
        "op_id": op_id,
        "replica_id": replica_id,
    });
    if !object_key.is_empty() {
        entry
            .as_object_mut()
            .unwrap()
            .insert("location_hlc_sort".into(), json!(hlc_sort));
    }
    if let Some(pid) = parent_pub_id {
        entry
            .as_object_mut()
            .unwrap()
            .insert("parent_publication_id".into(), json!(pid));
    }
    if !resolved_ids.is_empty() {
        entry
            .as_object_mut()
            .unwrap()
            .insert("resolved_publication_ids".into(), json!(resolved_ids));
    }
    versions.push(entry);

    let mut prov = json!({
        "workstream_slug": "demo-lab",
        "sql_table": "ws_demo_metrics",
        "head_publication_id": pub_id,
        "latest_blake3": blob_hash,
        "row_count": 5,
        "columns": ["id", "p99_ms"],
        "encrypted": encrypted,
        "versions": versions,
    });
    if !resolved_ids.is_empty() {
        let mut wms = serde_json::Map::new();
        for rid in resolved_ids {
            wms.insert((*rid).to_string(), json!(format!("{hlc_sort}|{op_id}")));
        }
        prov.as_object_mut()
            .unwrap()
            .insert("resolved_conflict_ids".into(), json!(resolved_ids));
        prov.as_object_mut()
            .unwrap()
            .insert("resolved_conflict_watermarks".into(), Value::Object(wms));
    }

    OpEnvelope {
        op_id: op_id.into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc,
        replica_id: replica_id.into(),
        actor: ActorRef::default(),
        scope_id: "personal".into(),
        payload: OpPayload::AssetUpsert {
            id: asset_id.into(),
            uri: uri.into(),
            title: "service_metrics".into(),
            description: "demo-lab metrics".into(),
            kind: "structured_dataset".into(),
            storage_mode: "managed".into(),
            source_url: if object_key.is_empty() {
                String::new()
            } else {
                "fs:///remote/obj".into()
            },
            mount_name: if object_key.is_empty() {
                "managed_local".into()
            } else {
                "m_fs".into()
            },
            remote_prefix: object_key.into(),
            local_blob_sha256: blob_hash.into(),
            mime_type: "application/vnd.apache.parquet".into(),
            byte_size: 128,
            object_count: 1,
            etag: blob_hash[..16.min(blob_hash.len())].to_string(),
            schema: json!({"columns": ["id", "p99_ms"]}),
            descriptor: AssetDescriptor::default(),
            current_version: version.into(),
            tags: vec!["structured_data".into()],
            derived_from: vec![],
            provenance: prov,
            verification_status: "verified".into(),
            timestamp: "2026-02-10T10:00:00Z".into(),
        },
    }
}

fn build_snap(snap_id: &str, records: &[SnapshotRecord]) -> (SnapshotManifest, Vec<(String, Vec<u8>)>) {
    let mut raw = Vec::new();
    for rec in records {
        serde_json::to_writer(&mut raw, rec).unwrap();
        raw.push(b'\n');
    }
    let compressed = zstd_encode_bounded(&raw, MAX_RAW_CHUNK_BYTES, 3, "test_d2_snap").unwrap();
    let hash = blake3::hash(&compressed).to_hex().to_string();
    let mut covered = BTreeMap::new();
    covered.insert(format!("rep_{snap_id}"), 1);
    let manifest = SnapshotManifest {
        snapshot_id: snap_id.into(),
        format_v: SNAPSHOT_FORMAT_VERSION,
        min_cli_version: None,
        created_at: "2026-02-10T12:00:00Z".into(),
        max_hlc: None,
        covered_frontier: covered.into(),
        covered_segment_names: [format!("rep_{snap_id}/000001-0000000000000000.seg.zst")]
            .into_iter()
            .collect(),
        chunks: vec![SnapshotChunkMeta {
            kind: "core".into(),
            bucket: None,
            seq: 0,
            blake3_hash: hash.clone(),
            raw_bytes: raw.len() as u64,
            compressed_bytes: compressed.len() as u64,
            row_count: records.len() as u64,
            remote_epoch: 0,
            origin_snapshot_id: String::new(),
        }],
        table_counts: BTreeMap::new(),
        retention: kernel_store::RetentionSummary::default(),
    };
    (manifest, vec![(hash, compressed)])
}

fn mk_asset_snap(
    id: &str,
    uri: &str,
    ver: &str,
    blob: &str,
    prov: Value,
    hlc_sort: &str,
    win_op: &str,
) -> AssetSnapRow {
    AssetSnapRow {
        id: id.into(),
        scope_id: "personal".into(),
        raw_scope_id: "personal".into(),
        uri: uri.into(),
        title: "service_metrics".into(),
        description: "demo-lab".into(),
        kind: "structured_dataset".into(),
        storage_mode: "managed".into(),
        source_url: String::new(),
        mount_name: "managed_local".into(),
        remote_prefix: String::new(),
        local_blob_sha256: blob.into(),
        mime_type: "application/vnd.apache.parquet".into(),
        byte_size: 128,
        object_count: 1,
        etag: blob[..16.min(blob.len())].to_string(),
        schema_json: "{}".into(),
        descriptor_json: "{}".into(),
        current_version: ver.into(),
        tags_json: "[]".into(),
        derived_from_json: "[]".into(),
        provenance_json: serde_json::to_string(&prov).unwrap(),
        verification_status: "verified".into(),
        revision: format!("rev-{id}-{win_op}"),
        version_rank: 1,
        hlc_sort: hlc_sort.into(),
        winner_op_id: win_op.into(),
        created_at: "2026-02-10T10:00:00Z".into(),
        updated_at: "2026-02-10T10:00:00Z".into(),
        deleted: 0,
    }
}

#[test]
fn d2_parquet_set_union_commutativity_idempotency_and_head_projection() {
    let uri = "data://ws/demo-lab/service_metrics";
    let h1 = "1".repeat(64);
    let ha = "a".repeat(64);
    let hb = "b".repeat(64);

    let op_base = make_dataset_op(
        "op_1", "rep_a", 1_700_000_001_000, "ast_m1", uri, "v1", "pub_v1", None, &[], &h1,
        "artifacts/ws/demo-lab/service_metrics/v1-1111.parquet", false, vec![],
    );
    // Replica A writes v2 (lower HLC, uploaded to remote)
    let op_a = make_dataset_op(
        "op_2a", "rep_a", 1_700_000_002_000, "ast_m1", uri, "v2", "pub_v2a", Some("pub_v1"), &[],
        &ha, "artifacts/ws/demo-lab/service_metrics/v2-aaaa-ulida.parquet", false, vec![],
    );
    // Replica B concurrently writes v2 (higher HLC, local-only -> empty remote_prefix!)
    let op_b = make_dataset_op(
        "op_2b", "rep_b", 1_700_000_003_000, "ast_m2", uri, "v2", "pub_v2b", Some("pub_v1"), &[],
        &hb, "", false, vec![],
    );

    let dir_ab = tempdir().unwrap();
    let dir_ba = tempdir().unwrap();
    let s_ab = Store::open(dir_ab.path()).unwrap();
    let s_ba = Store::open(dir_ba.path()).unwrap();

    ingest_envelopes(&s_ab, 1, "rep_a", &[op_base.clone()]);
    ingest_envelopes(&s_ab, 2, "rep_a", &[op_a.clone()]);
    ingest_envelopes(&s_ab, 1, "rep_b", &[op_b.clone()]);
    // Duplicate delivery must be 100% idempotent
    ingest_envelopes(&s_ab, 3, "rep_a", &[op_a.clone()]);
    ingest_envelopes(&s_ab, 2, "rep_b", &[op_b.clone()]);

    ingest_envelopes(&s_ba, 1, "rep_a", &[op_base]);
    ingest_envelopes(&s_ba, 1, "rep_b", &[op_b]);
    ingest_envelopes(&s_ba, 2, "rep_a", &[op_a]);

    let ast_ab = s_ab.get_asset_by_uri(uri).unwrap().unwrap();
    let ast_ba = s_ba.get_asset_by_uri(uri).unwrap().unwrap();

    assert_eq!(ast_ab.id, "ast_m1");
    assert_eq!(ast_ab.id, ast_ba.id);
    assert_eq!(ast_ab.revision, ast_ba.revision);
    assert_eq!(ast_ab.provenance, ast_ba.provenance);
    assert_eq!(ast_ab.current_version, "v2");
    assert_eq!(ast_ab.local_blob_sha256, hb);
    // Critical R2-B11 head projection: local-only winner pub_v2b MUST NOT inherit pub_v2a's remote_prefix!
    assert_eq!(ast_ab.remote_prefix, "");
    assert_eq!(ast_ab.mount_name, "managed_local");
    assert_eq!(
        extract_head_publication_id(&ast_ab.provenance).as_deref(),
        Some("pub_v2b")
    );
    let conflicts = extract_asset_conflict_branches(&ast_ab.provenance);
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0]["publication_id"], json!("pub_v2a"));
    assert_eq!(
        conflicts[0]["object_key"],
        json!("artifacts/ws/demo-lab/service_metrics/v2-aaaa-ulida.parquet")
    );
    assert_eq!(ast_ab.provenance["versions"].as_array().unwrap().len(), 3);
    assert_eq!(next_version_label_from_asset(Some(&ast_ab), true).unwrap(), "v3");
    let doc_ab = s_ab.doctor_verify().unwrap();
    assert!(doc_ab.ok, "s_ab doctor_verify failed: {:?}", doc_ab);
    let doc_ba = s_ba.doctor_verify().unwrap();
    assert!(doc_ba.ok, "s_ba doctor_verify failed: {:?}", doc_ba);
}

#[test]
fn d2_associativity_across_18_concurrent_branches_and_no_ack_resurrection() {
    let uri = "data://ws/demo-lab/assoc_18";
    let base_pub = json!({
        "publication_id": "pub_root",
        "version": "v1",
        "kind": "structured_dataset",
        "mime_type": "application/vnd.apache.parquet",
        "blake3": "0".repeat(64),
        "local_blob_sha256": "0".repeat(64),
        "hlc_sort": "0000170000000001-00000000-r0",
        "op_id": "op_root",
    });
    let mk_branch = |i: usize| {
        let h = format!("{:064x}", i + 100);
        json!({
            "publication_id": format!("pub_c{:02}", i),
            "parent_publication_id": "pub_root",
            "version": "v2",
            "kind": "structured_dataset",
            "mime_type": "application/vnd.apache.parquet",
            "blake3": h,
            "local_blob_sha256": h,
            "hlc_sort": format!("{:016}-00000000-r{:02}", 1_700_000_000_000i64 + (i as i64 * 10), i),
            "op_id": format!("op_c{:02}", i),
        })
    };
    let head_pub = json!({
        "publication_id": "pub_head",
        "parent_publication_id": "pub_root",
        "version": "v2",
        "kind": "structured_dataset",
        "mime_type": "application/vnd.apache.parquet",
        "blake3": "f".repeat(64),
        "local_blob_sha256": "f".repeat(64),
        "hlc_sort": "0000170000099999-00000000-rz",
        "op_id": "op_head",
    });

    // X holds head + C01..C16, Y holds head + C17..C18, R acknowledges C01 (R2-B06 & R2-B07 counterexample!)
    let mut x_vers = vec![base_pub.clone(), head_pub.clone()];
    for i in 1..=16 {
        x_vers.push(mk_branch(i));
    }
    let y_vers = vec![base_pub.clone(), head_pub.clone(), mk_branch(17), mk_branch(18)];
    let r_vers = vec![base_pub.clone(), head_pub.clone()];

    let snap_x = build_snap(
        "sx",
        &[SnapshotRecord::Asset(mk_asset_snap(
            "ast_assoc", uri, "v2", &"f".repeat(64),
            json!({"head_publication_id": "pub_head", "versions": x_vers}),
            "0000170000099999-00000000-rz", "op_x",
        ))],
    );
    let snap_y = build_snap(
        "sy",
        &[SnapshotRecord::Asset(mk_asset_snap(
            "ast_assoc", uri, "v2", &"f".repeat(64),
            json!({"head_publication_id": "pub_head", "versions": y_vers}),
            "0000170000099999-00000000-rz", "op_y",
        ))],
    );
    let snap_r = build_snap(
        "sr",
        &[SnapshotRecord::Asset(mk_asset_snap(
            "ast_assoc", uri, "v2", &"f".repeat(64),
            json!({
                "head_publication_id": "pub_head",
                "versions": r_vers,
                "resolved_conflict_ids": ["pub_c01"],
                "resolved_conflict_watermarks": {
                    "pub_c01": "0000170000100000-00000000-rz|op_r"
                }
            }),
            "0000170000100000-00000000-rz", "op_r",
        ))],
    );

    // Grouping 1: (X ⊔ Y) ⊔ R
    let d1 = tempdir().unwrap();
    let s1 = Store::open(d1.path()).unwrap();
    s1.restore_from_remote_snapshot(&snap_x.0, &snap_x.1, false).unwrap();
    let loc1 = kernel_store::SnapshotManager::load_latest_local_manifest(s1.store_dir())
        .unwrap()
        .unwrap();
    s1.merge_remote_snapshot(&snap_y.0, &snap_y.1, &loc1, false).unwrap();
    let loc1b = kernel_store::SnapshotManager::load_latest_local_manifest(s1.store_dir())
        .unwrap()
        .unwrap();
    s1.merge_remote_snapshot(&snap_r.0, &snap_r.1, &loc1b, false).unwrap();

    // Grouping 2: X ⊔ (Y ⊔ R)
    let d2 = tempdir().unwrap();
    let s2 = Store::open(d2.path()).unwrap();
    s2.restore_from_remote_snapshot(&snap_y.0, &snap_y.1, false).unwrap();
    let loc2 = kernel_store::SnapshotManager::load_latest_local_manifest(s2.store_dir())
        .unwrap()
        .unwrap();
    s2.merge_remote_snapshot(&snap_r.0, &snap_r.1, &loc2, false).unwrap();
    let loc2b = kernel_store::SnapshotManager::load_latest_local_manifest(s2.store_dir())
        .unwrap()
        .unwrap();
    s2.merge_remote_snapshot(&snap_x.0, &snap_x.1, &loc2b, false).unwrap();

    let a1 = s1.get_asset_by_uri(uri).unwrap().unwrap();
    let a2 = s2.get_asset_by_uri(uri).unwrap().unwrap();
    assert_eq!(a1.provenance, a2.provenance, "provenance mismatch");
    assert_eq!(a1.revision, a2.revision, "revision mismatch:\n  a1={:?}\n  a2={:?}", a1, a2);
    let conflicts = extract_asset_conflict_branches(&a1.provenance);
    assert_eq!(conflicts.len(), 17, "must retain all 17 unacknowledged branches (C02..C18)");
    assert!(!conflicts.iter().any(|c| c["publication_id"] == json!("pub_c01")));

    // Replaying old snapshot X containing C01 MUST NOT resurrect C01 (R2-B07)
    let loc1c = kernel_store::SnapshotManager::load_latest_local_manifest(s1.store_dir())
        .unwrap()
        .unwrap();
    s1.merge_remote_snapshot(&snap_x.0, &snap_x.1, &loc1c, false).unwrap();
    let after_replay = s1.get_asset_by_uri(uri).unwrap().unwrap();
    assert_eq!(after_replay.revision, a1.revision);
    assert_eq!(extract_asset_conflict_branches(&after_replay.provenance).len(), 17);
}

#[test]
fn d2_diamond_alias_convergence_preserves_both_publication_histories() {
    let uri = "data://ws/demo-lab/diamond_pq";
    let ha = "a".repeat(64);
    let hb = "b".repeat(64);

    let snap_a = build_snap(
        "s_a",
        &[SnapshotRecord::Asset(mk_asset_snap(
            "ast_a",
            uri,
            "v1",
            &ha,
            json!({
                "head_publication_id": "pub_a",
                "versions": [{
                    "publication_id": "pub_a",
                    "version": "v1",
                    "kind": "structured_dataset",
                    "mime_type": "application/vnd.apache.parquet",
                    "blake3": ha,
                    "local_blob_sha256": ha,
                    "hlc_sort": "0000170000001000-00000000-ra",
                    "op_id": "op_a"
                }]
            }),
            "0000170000001000-00000000-ra",
            "op_a",
        ))],
    );
    let snap_b = build_snap(
        "s_b",
        &[
            SnapshotRecord::Asset(mk_asset_snap(
                "ast_b",
                "data://ws/demo-lab/diamond_pq_alias",
                "v1",
                &hb,
                json!({
                    "head_publication_id": "pub_b",
                    "versions": [{
                        "publication_id": "pub_b",
                        "version": "v1",
                        "kind": "structured_dataset",
                        "mime_type": "application/vnd.apache.parquet",
                        "blake3": hb,
                        "local_blob_sha256": hb,
                        "hlc_sort": "0000170000002000-00000000-rb",
                        "op_id": "op_b"
                    }]
                }),
                "0000170000002000-00000000-rb",
                "op_b",
            )),
            SnapshotRecord::AssetIdAlias(AssetIdAliasSnapRow {
                alias_id: "ast_b".into(),
                canonical_id: "ast_a".into(),
            }),
        ],
    );

    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    store.restore_from_remote_snapshot(&snap_a.0, &snap_a.1, false).unwrap();
    let loc_a = kernel_store::SnapshotManager::load_latest_local_manifest(store.store_dir())
        .unwrap()
        .unwrap();
    store.merge_remote_snapshot(&snap_b.0, &snap_b.1, &loc_a, false).unwrap();

    let merged = store.get_asset_by_id("ast_a").unwrap().unwrap();
    assert_eq!(store.get_asset_by_id("ast_b").unwrap().unwrap().id, "ast_a");
    assert_eq!(merged.provenance["versions"].as_array().unwrap().len(), 2);
    assert_eq!(
        extract_head_publication_id(&merged.provenance).as_deref(),
        Some("pub_b")
    );
    let conflicts = extract_asset_conflict_branches(&merged.provenance);
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0]["publication_id"], json!("pub_a"));
}

#[test]
fn d2_rekey_location_join_is_monotonic_and_deep_lineage_over_64_never_false_conflicts() {
    let uri = "data://ws/demo-lab/deep_and_rekey";
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    // Build 68 sequential versions (> 64) to verify delayed ancestor P2 never becomes a conflict (R2-B05)
    let mut prev_pub: Option<String> = None;
    let mut op_v2: Option<OpEnvelope> = None;
    for i in 1..=68usize {
        let pid = format!("pub_v{:02}", i);
        let hash = format!("{:064x}", i);
        let op = make_dataset_op(
            &format!("op_{:02}", i),
            "rep_a",
            1_700_000_000_000 + (i as i64 * 100),
            "ast_deep",
            uri,
            &format!("v{}", i),
            &pid,
            prev_pub.as_deref(),
            &[],
            &hash,
            &format!("artifacts/ws/demo-lab/deep/v{}-{}.parquet", i, &hash[..16]),
            false,
            vec![],
        );
        if i == 2 {
            op_v2 = Some(op.clone());
        }
        ingest_envelopes(&store, i as u64, "rep_a", &[op]);
        prev_pub = Some(pid);
    }
    // Replay delayed v2 op AFTER v68 -> must remain ancestor (0 conflicts!)
    ingest_envelopes(&store, 69, "rep_a", &[op_v2.unwrap()]);
    let deep = store.get_asset_by_uri(uri).unwrap().unwrap();
    assert_eq!(deep.current_version, "v68");
    assert_eq!(deep.provenance["versions"].as_array().unwrap().len(), 68);
    assert!(extract_asset_conflict_branches(&deep.provenance).is_empty());

    // R2-B10: Monotonic encryption on location join (encrypted beats plaintext even with lower location HLC!)
    let mut enc_prov = deep.provenance.clone();
    let last_idx = enc_prov["versions"].as_array().unwrap().len() - 1;
    enc_prov["versions"][last_idx]["object_key"] = json!("artifacts/ws/demo-lab/deep/v68-enc.parquet.enc");
    enc_prov["versions"][last_idx]["encrypted"] = json!(true);
    enc_prov["versions"][last_idx]["location_hlc_sort"] = json!("0000170000000500-00000000-rb");
    let enc_snap = build_snap(
        "s_enc",
        &[SnapshotRecord::Asset(mk_asset_snap(
            "ast_deep", uri, "v68", &format!("{:064x}", 68), enc_prov,
            "0000170000009000-00000000-rb", "op_enc",
        ))],
    );
    let (loc_m, _) = store.compact_local(365, false).unwrap();
    store.merge_remote_snapshot(&enc_snap.0, &enc_snap.1, &loc_m, false).unwrap();
    let after_enc = store.get_asset_by_uri(uri).unwrap().unwrap();
    assert!(after_enc.remote_prefix.ends_with(".parquet.enc"));
    assert_eq!(after_enc.provenance["encrypted"], json!(true));

    // Deletion epoch isolation: delete URI then recreate v1 -> old 68-version lineage MUST NOT resurrect!
    ingest_envelopes(
        &store,
        70,
        "rep_a",
        &[OpEnvelope {
            op_id: "op_del_deep".into(),
            schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
            hlc: Hlc::new(1_700_000_020_000, 0, "rep_a"),
            replica_id: "rep_a".into(),
            actor: ActorRef::default(),
            scope_id: "personal".into(),
            payload: OpPayload::AssetDelete {
                id: "ast_deep".into(),
                timestamp: "2026-02-11T00:00:00Z".into(),
            },
        }],
    );
    assert!(store.get_asset_by_uri(uri).unwrap().is_none());
    let fresh_hash = "9".repeat(64);
    let recreate = make_dataset_op(
        "op_recreate", "rep_a", 1_700_000_030_000, "ast_deep_new", uri, "v1", "pub_fresh", None,
        &[], &fresh_hash, "", false, vec![],
    );
    ingest_envelopes(&store, 71, "rep_a", &[recreate]);
    // Replaying old pre-delete encrypted snapshot MUST be suppressed by tombstone epoch!
    let (loc_fresh, _) = store.compact_local(365, false).unwrap();
    store.merge_remote_snapshot(&enc_snap.0, &enc_snap.1, &loc_fresh, false).unwrap();
    let fresh = store.get_asset_by_uri(uri).unwrap().unwrap();
    assert_eq!(fresh.current_version, "v1");
    assert_eq!(
        extract_head_publication_id(&fresh.provenance).as_deref(),
        Some("pub_fresh")
    );
    assert_eq!(fresh.provenance["versions"].as_array().unwrap().len(), 1);
}

#[test]
fn wave1b1_deletion_epoch_all_6_permutations_and_snapshot_merge_parity() {
    let uri = "data://ws/demo-lab/del_perm_6";
    let ha = "a".repeat(64);
    let hb = "b".repeat(64);
    let op_a = make_dataset_op(
        "op_a", "rep_a", 1_700_000_001_000, "ast_a", uri, "v1", "pub_a", None, &[], &ha,
        "artifacts/ws/demo-lab/del_perm_6/v1-a.parquet", false, vec![],
    );
    let op_d = OpEnvelope {
        op_id: "op_d".into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(1_700_000_002_000, 0, "rep_a"),
        replica_id: "rep_a".into(),
        actor: ActorRef::default(),
        scope_id: "personal".into(),
        payload: OpPayload::AssetDelete {
            id: "ast_a".into(),
            timestamp: "2026-02-10T11:00:00Z".into(),
        },
    };
    let op_b = make_dataset_op(
        "op_b", "rep_b", 1_700_000_003_000, "ast_b", uri, "v1", "pub_b", None, &[], &hb,
        "artifacts/ws/demo-lab/del_perm_6/v1-b.parquet", false, vec![],
    );

    let all_ops = [op_a.clone(), op_d.clone(), op_b.clone()];
    let perms = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    let mut baseline: Option<(String, String, String, Value)> = None;
    for (idx, p) in perms.iter().enumerate() {
        let dir = tempdir().unwrap();
        let st = Store::open(dir.path()).unwrap();
        for (seq, &op_idx) in p.iter().enumerate() {
            let op = &all_ops[op_idx];
            ingest_envelopes(&st, (seq + 1) as u64, &format!("p{idx}_r{op_idx}"), &[op.clone()]);
        }
        let ast = st.get_asset_by_uri(uri).unwrap().unwrap();
        let vers = ast.provenance["versions"].as_array().unwrap();
        assert_eq!(vers.len(), 1, "perm {:?} leaked pre-delete pub: {:?}", p, vers);
        assert_eq!(vers[0]["publication_id"], json!("pub_b"));
        assert!(extract_asset_conflict_branches(&ast.provenance).is_empty());
        assert_eq!(ast.id, "ast_a");
        assert_eq!(ast.created_at, "2026-02-10T11:00:00Z");
        assert!(st.doctor_verify().unwrap().ok);
        let cur = (ast.id, ast.revision, ast.created_at, ast.provenance);
        if let Some(ref base) = baseline {
            assert_eq!(&cur, base, "perm {:?} diverged from baseline", p);
        } else {
            baseline = Some(cur);
        }
    }

    // Snapshot merge S(A, B) ⊔ S(D) must match all 6 OpLog delivery orders bit-for-bit!
    let dir_ab = tempdir().unwrap();
    let st_ab = Store::open(dir_ab.path()).unwrap();
    ingest_envelopes(&st_ab, 1, "rep_a", &[op_a]);
    ingest_envelopes(&st_ab, 1, "rep_b", &[op_b]);
    let (man_ab, _) = st_ab.compact_local(365, false).unwrap();

    let dir_d = tempdir().unwrap();
    let st_d = Store::open(dir_d.path()).unwrap();
    ingest_envelopes(&st_d, 1, "rep_a", &[op_d]);
    let (man_d, _) = st_d.compact_local(365, false).unwrap();
    let chunks_d: Vec<(String, Vec<u8>)> = man_d
        .chunks
        .iter()
        .map(|c| {
            let p = kernel_store::SnapshotManager::chunk_path(st_d.store_dir(), &c.blake3_hash);
            (c.blake3_hash.clone(), fs::read(p).unwrap())
        })
        .collect();
    st_ab.merge_remote_snapshot(&man_d, &chunks_d, &man_ab, false).unwrap();
    let merged_ast = st_ab.get_asset_by_uri(uri).unwrap().unwrap();
    let cur = (
        merged_ast.id,
        merged_ast.revision,
        merged_ast.created_at,
        merged_ast.provenance,
    );
    assert_eq!(Some(cur), baseline);
    assert!(st_ab.doctor_verify().unwrap().ok);
}

#[test]
fn wave1b1_d2_crystallized_associativity_and_snapshot_norm() {
    let uri = "dataset://crystallized/d2_mix_rollup";
    let ha = "a".repeat(64);
    let hb = "b".repeat(64);
    let hc = "c".repeat(64);

    let mk_cryst_snap = |id: &str, pid: &str, parent: Option<&str>, ver: &str, h: &str, hlc: &str, op: &str| {
        let mut entry = json!({
            "publication_id": pid,
            "version": ver,
            "kind": "parquet_dataset",
            "mime_type": "application/vnd.apache.parquet",
            "blake3": h,
            "local_blob_sha256": h,
            "hlc_sort": hlc,
            "op_id": op
        });
        if let Some(p) = parent {
            entry["parent_publication_id"] = json!(p);
        }
        let mut row = mk_asset_snap(
            id,
            uri,
            ver,
            h,
            json!({
                "head_publication_id": pid,
                "blake3_hash": h,
                "versions": [entry]
            }),
            hlc,
            op,
        );
        row.kind = "parquet_dataset".into();
        row.remote_prefix = format!("crystallized/d2_mix_rollup/{}-{}.parquet", ver, &h[..8]);
        SnapshotRecord::Asset(row)
    };
    let snap_a = build_snap(
        "s_la",
        &[mk_cryst_snap(
            "ast_c", "pub_a", None, "v1", &ha, "0000170000001000-00000000-ra", "op_la",
        )],
    );
    let snap_b = build_snap(
        "s_lb",
        &[mk_cryst_snap(
            "ast_c", "pub_b", Some("pub_a"), "v2", &hb, "0000170000002000-00000000-rb", "op_lb",
        )],
    );
    let snap_c = build_snap(
        "s_lc",
        &[mk_cryst_snap(
            "ast_c", "pub_c", None, "v3", &hc, "0000170000003000-00000000-rc", "op_lc",
        )],
    );

    // Grouping 1: (A ⊔ B) ⊔ C
    let d1 = tempdir().unwrap();
    let s1 = Store::open(d1.path()).unwrap();
    s1.restore_from_remote_snapshot(&snap_a.0, &snap_a.1, false).unwrap();
    let m1 = kernel_store::SnapshotManager::load_latest_local_manifest(s1.store_dir()).unwrap().unwrap();
    s1.merge_remote_snapshot(&snap_b.0, &snap_b.1, &m1, false).unwrap();
    let m1b = kernel_store::SnapshotManager::load_latest_local_manifest(s1.store_dir()).unwrap().unwrap();
    // Linear v1 -> v2 must have ZERO false conflicts!
    let ab_only = s1.get_asset_by_uri(uri).unwrap().unwrap();
    assert!(extract_asset_conflict_branches(&ab_only.provenance).is_empty());
    assert_eq!(
        kernel_store::extract_head_publication_id_for_asset(&ab_only).as_deref(),
        Some("pub_b")
    );
    s1.merge_remote_snapshot(&snap_c.0, &snap_c.1, &m1b, false).unwrap();

    // Grouping 2: A ⊔ (B ⊔ C)
    let d2 = tempdir().unwrap();
    let s2 = Store::open(d2.path()).unwrap();
    s2.restore_from_remote_snapshot(&snap_b.0, &snap_b.1, false).unwrap();
    let m2 = kernel_store::SnapshotManager::load_latest_local_manifest(s2.store_dir()).unwrap().unwrap();
    s2.merge_remote_snapshot(&snap_c.0, &snap_c.1, &m2, false).unwrap();
    let m2b = kernel_store::SnapshotManager::load_latest_local_manifest(s2.store_dir()).unwrap().unwrap();
    s2.merge_remote_snapshot(&snap_a.0, &snap_a.1, &m2b, false).unwrap();

    let a1 = s1.get_asset_by_uri(uri).unwrap().unwrap();
    let a2 = s2.get_asset_by_uri(uri).unwrap().unwrap();
    assert_eq!(a1.provenance, a2.provenance);
    assert_eq!(a1.revision, a2.revision);
    assert_eq!(a1.provenance["versions"].as_array().unwrap().len(), 3);
    assert!(s1.doctor_verify().unwrap().ok);
    assert!(s2.doctor_verify().unwrap().ok);

    // Pure v2 fail-closed: unmigrated snapshot row missing publication_id/kind/hlc_sort MUST fail on restore!
    let legacy_struct_snap = build_snap(
        "s_lstruct",
        &[SnapshotRecord::Asset(mk_asset_snap(
            "ast_ls",
            "data://ws/demo-lab/legacy_snap_norm",
            "v1",
            &ha,
            json!({
                "latest_blake3": ha,
                "versions": [{ "version": "v1", "blake3": ha, "local_blob_sha256": ha }]
            }),
            "0000170000001000-00000000-ra",
            "op_ls",
        ))],
    );
    let d3 = tempdir().unwrap();
    let s3 = Store::open(d3.path()).unwrap();
    assert!(
        s3.restore_from_remote_snapshot(&legacy_struct_snap.0, &legacy_struct_snap.1, false).is_err(),
        "pre-v2 unstamped dataset snapshot MUST fail closed"
    );
    let mut external_rec = a1.clone();
    external_rec.kind = "file".into();
    external_rec.provenance = json!({});
    assert_eq!(kernel_store::extract_head_publication_id_for_asset(&external_rec), None);
}

#[test]
fn wave1b1_metadata_update_never_advances_origin_and_mixed_kind_head() {
    let uri = "data://ws/demo-lab/p1_01_origin";
    let ha = "a".repeat(64);
    let hb = "b".repeat(64);
    let t10_hlc = Hlc::new(1_700_000_010_000, 0, "rep_a").sort_key();
    let op_a10 = make_dataset_op(
        "op_a10", "rep_a", 1_700_000_010_000, "ast_p101", uri, "v1", "pub_a", None, &[],
        &ha, "artifacts/v1-a.parquet", false, vec![],
    );
    let op_b20 = make_dataset_op(
        "op_b20", "rep_b", 1_700_000_020_000, "ast_p101", uri, "v1", "pub_b", None, &[],
        &hb, "artifacts/v1-b.parquet", false, vec![],
    );
    // Metadata-only update at t30 carries pub_a's original t10 origin & location clock
    let mut op_a30 = make_dataset_op(
        "op_a30", "rep_a", 1_700_000_030_000, "ast_p101", uri, "v1", "pub_a", None, &[],
        &ha, "artifacts/v1-a.parquet", false, vec![],
    );
    if let OpPayload::AssetUpsert { ref mut description, ref mut provenance, .. } = op_a30.payload {
        *description = "classified".into();
        provenance["versions"][0]["hlc_sort"] = json!(t10_hlc);
        provenance["versions"][0]["op_id"] = json!("op_a10");
        provenance["versions"][0]["location_hlc_sort"] = json!(t10_hlc);
    }

    let d_fwd = tempdir().unwrap();
    let s_fwd = Store::open(d_fwd.path()).unwrap();
    ingest_envelopes(&s_fwd, 1, "rep_a", &[op_a10.clone()]);
    ingest_envelopes(&s_fwd, 1, "rep_b", &[op_b20.clone()]);
    ingest_envelopes(&s_fwd, 2, "rep_a", &[op_a30.clone()]);

    let d_rev = tempdir().unwrap();
    let s_rev = Store::open(d_rev.path()).unwrap();
    ingest_envelopes(&s_rev, 2, "rep_a", &[op_a30]);
    ingest_envelopes(&s_rev, 1, "rep_b", &[op_b20]);
    ingest_envelopes(&s_rev, 1, "rep_a", &[op_a10]);

    let af = s_fwd.get_asset_by_uri(uri).unwrap().unwrap();
    let ar = s_rev.get_asset_by_uri(uri).unwrap().unwrap();
    assert_eq!(af.revision, ar.revision);
    assert_eq!(af.provenance, ar.provenance);
    // B (hlc 20) MUST remain Head despite A's metadata update at hlc 30!
    assert_eq!(extract_head_publication_id(&af.provenance).as_deref(), Some("pub_b"));
    let a_entry = af.provenance["versions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["blake3"] == json!(ha))
        .unwrap();
    assert_eq!(a_entry["location_hlc_sort"], json!(t10_hlc));
    let _ = s_fwd.compact_local(30, false).unwrap();
    assert!(s_fwd.doctor_verify().unwrap().ok);

    // P0-05: concurrent structured_dataset (Parquet) vs structured_json preserves per-pub kind/mime_type
    let mk_uri = "data://ws/demo-lab/mixed_kind_store";
    let pq_op = make_dataset_op(
        "op_mk_pq", "rep_a", 1_700_000_010_000, "ast_mk1", mk_uri, "v1", "pub_mk_pq", None, &[],
        &ha, "", false, vec![],
    );
    let mut json_op = make_dataset_op(
        "op_mk_js", "rep_b", 1_700_000_020_000, "ast_mk2", mk_uri, "v1", "pub_mk_js", None, &[],
        &hb, "", false, vec![],
    );
    if let OpPayload::AssetUpsert {
        ref mut kind,
        ref mut mime_type,
        ref mut provenance,
        ..
    } = json_op.payload
    {
        *kind = "structured_json".into();
        *mime_type = "application/json".into();
        provenance["sql_table"] = Value::Null;
        provenance["versions"][0]["kind"] = json!("structured_json");
        provenance["versions"][0]["mime_type"] = json!("application/json");
    }
    let dm = tempdir().unwrap();
    let sm = Store::open(dm.path()).unwrap();
    ingest_envelopes(&sm, 1, "rep_a", &[pq_op]);
    ingest_envelopes(&sm, 1, "rep_b", &[json_op]);
    let mk = sm.get_asset_by_uri(mk_uri).unwrap().unwrap();
    assert_eq!(mk.kind, "structured_json");
    assert_eq!(mk.mime_type, "application/json");
    let cbs = extract_asset_conflict_branches(&mk.provenance);
    assert_eq!(cbs.len(), 1);
    assert_eq!(cbs[0]["kind"], json!("structured_dataset"));
    assert_eq!(cbs[0]["mime_type"], json!("application/vnd.apache.parquet"));
}

#[test]
fn wave1b2_snapshot_tail_parity_compact_idempotency_and_rekey() {
    // 1. P0-A + P0-B: Snapshot after metadata edit + uncovered concurrent tail B20 MUST match full
    // OpLog replay (Y wins over X) AND remain bit-for-bit identical across a second compact + restore!
    let uri = "data://ws/demo-lab/p0ab_snap_tail";
    let hx = "1".repeat(64);
    let hy = "2".repeat(64);
    let t10_ts = "2023-11-14T22:13:30Z";
    let t20_ts = "2023-11-14T22:13:40Z";
    let t30_ts = "2023-11-14T22:13:50Z";
    let t10_hlc = Hlc::new(1_700_000_010_000, 0, "rep_a").sort_key();
    let t20_hlc = Hlc::new(1_700_000_020_000, 0, "rep_b").sort_key();
    let t30_hlc = Hlc::new(1_700_000_030_000, 0, "rep_a").sort_key();

    let op_a10 = make_dataset_op(
        "op_a10", "rep_a", 1_700_000_010_000, "ast_p0ab", uri, "v1", "pub_x", None, &[],
        &hx, "artifacts/v1-x.parquet", false, vec![],
    );
    let op_b20 = make_dataset_op(
        "op_b20", "rep_b", 1_700_000_020_000, "ast_p0ab", uri, "v1", "pub_y", None, &[],
        &hy, "artifacts/v1-y.parquet", false, vec![],
    );
    let mut op_a30 = make_dataset_op(
        "op_a30", "rep_a", 1_700_000_030_000, "ast_p0ab", uri, "v1", "pub_x", None, &[],
        &hx, "artifacts/v1-x.parquet", false, vec![],
    );
    if let OpPayload::AssetUpsert { ref mut description, ref mut provenance, .. } = op_a30.payload {
        *description = "described".into();
        provenance["versions"][0]["hlc_sort"] = json!(t10_hlc);
        provenance["versions"][0]["op_id"] = json!("op_a10");
        provenance["versions"][0]["location_hlc_sort"] = json!(t10_hlc);
    }

    // Full replay reference
    let d_full = tempdir().unwrap();
    let s_full = Store::open(d_full.path()).unwrap();
    ingest_envelopes(&s_full, 1, "rep_a", &[op_a10]);
    ingest_envelopes(&s_full, 1, "rep_b", &[op_b20.clone()]);
    ingest_envelopes(&s_full, 2, "rep_a", &[op_a30]);
    let full_ast = s_full.get_asset_by_uri(uri).unwrap().unwrap();
    assert_eq!(extract_head_publication_id(&full_ast.provenance).as_deref(), Some("pub_y"));

    // Snapshot containing A30 (metadata edit carrying X with original t10 clock) + uncovered tail B20
    let mut snap_row = mk_asset_snap(
        "ast_p0ab",
        uri,
        "v1",
        &hx,
        json!({
            "head_publication_id": "pub_x",
            "latest_blake3": hx,
            "versions": [{
                "publication_id": "pub_x",
                "version": "v1",
                "kind": "structured_dataset",
                "mime_type": "application/vnd.apache.parquet",
                "blake3": hx,
                "local_blob_sha256": hx,
                "object_key": "artifacts/v1-x.parquet",
                "source_url": "fs:///artifacts/v1-x.parquet",
                "mount_name": "m_dp",
                "hlc_sort": t10_hlc,
                "op_id": "op_a10",
                "replica_id": "rep_a",
                "location_hlc_sort": t10_hlc,
                "created_at": t10_ts
            }]
        }),
        &t30_hlc,
        "op_a30",
    );
    snap_row.description = "described".into();
    snap_row.remote_prefix = "artifacts/v1-x.parquet".into();
    snap_row.source_url = "fs:///artifacts/v1-x.parquet".into();
    snap_row.mount_name = "m_dp".into();
    snap_row.created_at = t10_ts.into();
    snap_row.updated_at = t30_ts.into();
    let (v2_mf, v2_chunks) = build_snap("snap_v2_a30", &[SnapshotRecord::Asset(snap_row)]);

    let d_mig = tempdir().unwrap();
    let s_mig = Store::open(d_mig.path()).unwrap();
    s_mig.restore_from_remote_snapshot(&v2_mf, &v2_chunks, false).unwrap();
    let before_compact = s_mig.get_asset_by_uri(uri).unwrap().unwrap();
    let (mf2, _) = s_mig.compact_local(30, false).unwrap();
    let chunks2: Vec<(String, Vec<u8>)> = mf2
        .chunks
        .iter()
        .map(|c| {
            let bytes = std::fs::read(kernel_store::SnapshotManager::chunk_path(
                s_mig.store_dir(),
                &c.blake3_hash,
            ))
            .unwrap();
            (c.blake3_hash.clone(), bytes)
        })
        .collect();
    let d_re = tempdir().unwrap();
    let s_re = Store::open(d_re.path()).unwrap();
    s_re.restore_from_remote_snapshot(&mf2, &chunks2, false).unwrap();
    let after_re = s_re.get_asset_by_uri(uri).unwrap().unwrap();
    assert_eq!(after_re.provenance, before_compact.provenance);
    assert_eq!(after_re.revision, before_compact.revision);
    assert!(s_re.doctor_verify().unwrap().ok);

    // Ingest uncovered B20 tail -> Y MUST win over X just like full replay!
    ingest_envelopes(&s_mig, 1, "rep_b", &[op_b20]);
    let mig_ast = s_mig.get_asset_by_uri(uri).unwrap().unwrap();
    assert_eq!(extract_head_publication_id(&mig_ast.provenance).as_deref(), Some("pub_y"));
    assert_eq!(extract_asset_conflict_branches(&mig_ast.provenance).len(), 1);
    assert_eq!(mig_ast.description, "described");
    assert!(s_mig.doctor_verify().unwrap().ok);

    // 2. P0-C: Encrypted rekey `z/...enc` (location HLC 10) -> `a/...enc` (location HLC 20) MUST pick `a/`!
    let rk_uri = "data://ws/demo-lab/p0c_rekey";
    let mut rk_snap_row = mk_asset_snap(
        "ast_p0c",
        rk_uri,
        "v1",
        &hx,
        json!({
            "head_publication_id": "pub_rk",
            "latest_blake3": hx,
            "encrypted": true,
            "versions": [{
                "publication_id": "pub_rk",
                "version": "v1",
                "kind": "structured_dataset",
                "mime_type": "application/vnd.apache.parquet",
                "blake3": hx,
                "local_blob_sha256": hx,
                "object_key": "z/artifacts/v1-old.parquet.enc",
                "source_url": "fs:///z/artifacts/v1-old.parquet.enc",
                "mount_name": "m_dp",
                "encrypted": true,
                "hlc_sort": t10_hlc,
                "op_id": "op_rk_old",
                "replica_id": "rep_a",
                "location_hlc_sort": t10_hlc,
                "created_at": t10_ts
            }]
        }),
        &t10_hlc,
        "op_rk_old",
    );
    rk_snap_row.remote_prefix = "z/artifacts/v1-old.parquet.enc".into();
    rk_snap_row.source_url = "fs:///z/artifacts/v1-old.parquet.enc".into();
    rk_snap_row.mount_name = "m_dp".into();
    let (rk_mf, rk_chunks) = build_snap("snap_v2_rekey", &[SnapshotRecord::Asset(rk_snap_row)]);
    let mut op_rk_new = make_dataset_op(
        "op_rk_new", "rep_a", 1_700_000_020_000, "ast_p0c", rk_uri, "v1", "pub_rk", None, &[],
        &hx, "a/artifacts/v1-new.parquet.enc", true, vec![],
    );
    if let OpPayload::AssetUpsert { ref mut provenance, .. } = op_rk_new.payload {
        provenance["versions"][0]["hlc_sort"] = json!(t10_hlc);
        provenance["versions"][0]["op_id"] = json!("op_rk_old");
        provenance["versions"][0]["location_hlc_sort"] = json!(Hlc::new(1_700_000_020_000, 0, "rep_a").sort_key());
    }
    let d_rk = tempdir().unwrap();
    let s_rk = Store::open(d_rk.path()).unwrap();
    s_rk.restore_from_remote_snapshot(&rk_mf, &rk_chunks, false).unwrap();
    ingest_envelopes(&s_rk, 1, "rep_a", &[op_rk_new]);
    let rk_ast = s_rk.get_asset_by_uri(rk_uri).unwrap().unwrap();
    assert_eq!(rk_ast.remote_prefix, "a/artifacts/v1-new.parquet.enc");
    assert_eq!(
        rk_ast.provenance["versions"][0]["object_key"],
        json!("a/artifacts/v1-new.parquet.enc")
    );
    let _ = s_rk.compact_local(30, false).unwrap();
    assert!(s_rk.doctor_verify().unwrap().ok);

    // 3. P1-B (store): Parquet v1->v2 snapshot preserves per-entry format identity when v3 JSON wins!
    let hist_uri = "data://ws/demo-lab/p1b_hist_kind";
    let h_v1 = "3".repeat(64);
    let h_v2 = "4".repeat(64);
    let h_js = "5".repeat(64);
    let hist_snap = build_snap(
        "snap_v2_hist",
        &[SnapshotRecord::Asset(mk_asset_snap(
            "ast_hist",
            hist_uri,
            "v2",
            &h_v2,
            json!({
                "head_publication_id": "pub_h2",
                "latest_blake3": h_v2,
                "versions": [
                    {
                        "publication_id": "pub_h1",
                        "version": "v1",
                        "kind": "structured_dataset",
                        "mime_type": "application/vnd.apache.parquet",
                        "blake3": h_v1,
                        "local_blob_sha256": h_v1,
                        "hlc_sort": t10_hlc,
                        "op_id": "op_h1",
                        "replica_id": "rep_a",
                        "created_at": t10_ts
                    },
                    {
                        "publication_id": "pub_h2",
                        "parent_publication_id": "pub_h1",
                        "version": "v2",
                        "kind": "structured_dataset",
                        "mime_type": "application/vnd.apache.parquet",
                        "blake3": h_v2,
                        "local_blob_sha256": h_v2,
                        "hlc_sort": t20_hlc,
                        "op_id": "op_h2",
                        "replica_id": "rep_a",
                        "created_at": t20_ts
                    }
                ]
            }),
            &t20_hlc,
            "op_h2",
        ))],
    );
    let mut js_win = make_dataset_op(
        "op_h3_js", "rep_b", 1_700_000_030_000, "ast_hist", hist_uri, "v3", "pub_h3_js", None, &[],
        &h_js, "", false, vec![],
    );
    if let OpPayload::AssetUpsert {
        ref mut kind,
        ref mut mime_type,
        ref mut provenance,
        ..
    } = js_win.payload
    {
        *kind = "structured_json".into();
        *mime_type = "application/json".into();
        provenance["sql_table"] = Value::Null;
        provenance["versions"][0]["kind"] = json!("structured_json");
        provenance["versions"][0]["mime_type"] = json!("application/json");
    }
    let d_h = tempdir().unwrap();
    let s_h = Store::open(d_h.path()).unwrap();
    s_h.restore_from_remote_snapshot(&hist_snap.0, &hist_snap.1, false).unwrap();
    ingest_envelopes(&s_h, 1, "rep_b", &[js_win]);
    let h_ast = s_h.get_asset_by_uri(hist_uri).unwrap().unwrap();
    assert_eq!(h_ast.kind, "structured_json");
    let v1_entry = h_ast.provenance["versions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["blake3"] == json!(h_v1))
        .unwrap();
    assert_eq!(v1_entry["kind"], json!("structured_dataset"));
    assert_eq!(v1_entry["mime_type"], json!("application/vnd.apache.parquet"));
}

#[test]
fn wave1b2_tombstone_empty_pruning_legacy_columns_ancestry_and_verified_evidence() {
    // 1. P0-D: A10 -> D20 -> M30 (metadata-only carrying A10) -> B40 MUST converge identically to
    // M30 -> B40 -> D20 and leave ZERO readable A10 payload!
    let uri_d = "data://ws/demo-lab/p0d_empty_prune";
    let ha = "a".repeat(64);
    let hb = "b".repeat(64);
    let op_a10 = make_dataset_op(
        "op_d_a10", "rep_a", 1_700_000_010_000, "ast_p0d", uri_d, "v1", "pub_a10", None, &[],
        &ha, "artifacts/v1-a.parquet", false, vec![],
    );
    let op_d20 = OpEnvelope {
        op_id: "op_d_d20".into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(1_700_000_020_000, 0, "rep_a"),
        replica_id: "rep_a".into(),
        actor: ActorRef::default(),
        scope_id: "personal".into(),
        payload: OpPayload::AssetDelete {
            id: "ast_p0d".into(),
            timestamp: "2026-02-10T10:02:00Z".into(),
        },
    };
    let mut op_m30 = make_dataset_op(
        "op_d_m30", "rep_c", 1_700_000_030_000, "ast_p0d", uri_d, "v1", "pub_a10", None, &[],
        &ha, "artifacts/v1-a.parquet", false, vec![],
    );
    if let OpPayload::AssetUpsert { ref mut provenance, ref mut description, .. } = op_m30.payload {
        *description = "offline meta".into();
        let t10_hlc = Hlc::new(1_700_000_010_000, 0, "rep_a").sort_key();
        provenance["versions"][0]["hlc_sort"] = json!(t10_hlc);
        provenance["versions"][0]["op_id"] = json!("op_d_a10");
        provenance["versions"][0]["replica_id"] = json!("rep_a");
        provenance["versions"][0]["location_hlc_sort"] = json!(t10_hlc);
    }
    let op_b40 = make_dataset_op(
        "op_d_b40", "rep_b", 1_700_000_040_000, "ast_p0d", uri_d, "v1", "pub_b40", None, &[],
        &hb, "artifacts/v1-b.parquet", false, vec![],
    );

    let d_ord1 = tempdir().unwrap();
    let s1 = Store::open(d_ord1.path()).unwrap();
    ingest_envelopes(&s1, 1, "rep_a", &[op_a10, op_d20.clone()]);
    ingest_envelopes(&s1, 1, "rep_c", &[op_m30.clone()]);
    let after_m30 = s1.get_asset_by_uri(uri_d).unwrap().unwrap();
    assert!(after_m30.provenance["versions"].as_array().unwrap().is_empty());
    assert_eq!(after_m30.local_blob_sha256, "");
    assert_eq!(after_m30.remote_prefix, "");
    assert_eq!(after_m30.current_version, "");
    assert!(after_m30.provenance.get("latest_blake3").is_none());
    assert!(after_m30.provenance.get("head_publication_id").is_none());
    ingest_envelopes(&s1, 1, "rep_b", &[op_b40.clone()]);

    let d_ord2 = tempdir().unwrap();
    let s2 = Store::open(d_ord2.path()).unwrap();
    ingest_envelopes(&s2, 1, "rep_c", &[op_m30]);
    ingest_envelopes(&s2, 1, "rep_b", &[op_b40]);
    ingest_envelopes(&s2, 1, "rep_a", &[op_d20]);

    let r1 = s1.get_asset_by_uri(uri_d).unwrap().unwrap();
    let r2 = s2.get_asset_by_uri(uri_d).unwrap().unwrap();
    assert_eq!(r1.provenance, r2.provenance);
    assert_eq!(r1.revision, r2.revision);
    assert_eq!(r1.provenance["versions"].as_array().unwrap().len(), 1);
    assert!(extract_asset_conflict_branches(&r1.provenance).is_empty());

    // 2. P0-F: Offline `describe` at HLC 50 carrying old verified head NEVER reattaches
    // `verification_status="verified"` or stale `assertions`/`sql`/`recipe_uri` onto promoted bytes!
    let uri_f = "dataset://crystallized/p0f_verify";
    let mut op_ver20 = make_dataset_op(
        "op_f20", "rep_a", 1_700_000_020_000, "ast_p0f", uri_f, "v1", "pub_f20", None, &[],
        &ha, "", false, vec![],
    );
    if let OpPayload::AssetUpsert { ref mut kind, ref mut provenance, ref mut verification_status, .. } = op_ver20.payload {
        *kind = "parquet_dataset".into();
        *verification_status = "verified".into();
        provenance["assertions"] = json!({"min_rows": 2, "passed": true});
        provenance["sql"] = json!("SELECT 1 UNION SELECT 2");
        provenance["recipe_uri"] = json!("recipe://demo/r1");
        provenance["versions"][0]["kind"] = json!("parquet_dataset");
        provenance["versions"][0]["verification_status"] = json!("verified");
        provenance["versions"][0]["assertions"] = json!({"min_rows": 2, "passed": true});
        provenance["versions"][0]["sql"] = json!("SELECT 1 UNION SELECT 2");
        provenance["versions"][0]["recipe_uri"] = json!("recipe://demo/r1");
        provenance["versions"][0]["verification_hlc_sort"] =
            json!(Hlc::new(1_700_000_020_000, 0, "rep_a").sort_key());
    }
    let mut op_prom40 = make_dataset_op(
        "op_f40", "rep_b", 1_700_000_040_000, "ast_p0f", uri_f, "v2", "pub_f40",
        Some("pub_f20"), &[], &hb, "", false, vec![],
    );
    if let OpPayload::AssetUpsert { ref mut kind, ref mut provenance, ref mut verification_status, .. } = op_prom40.payload {
        *kind = "parquet_dataset".into();
        *verification_status = "unverified".into();
        provenance["versions"][0]["kind"] = json!("parquet_dataset");
        provenance["versions"][0]["verification_status"] = json!("unverified");
        provenance["versions"][0]["verification_hlc_sort"] =
            json!(Hlc::new(1_700_000_040_000, 0, "rep_b").sort_key());
    }
    let mut op_desc50 = op_ver20.clone();
    op_desc50.op_id = "op_f50".into();
    op_desc50.hlc = Hlc::new(1_700_000_050_000, 0, "rep_a");
    if let OpPayload::AssetUpsert { ref mut description, ref mut provenance, .. } = op_desc50.payload {
        *description = "offline described".into();
        provenance["versions"][0]["hlc_sort"] = json!(Hlc::new(1_700_000_020_000, 0, "rep_a").sort_key());
        provenance["versions"][0]["op_id"] = json!("op_f20");
    }
    let df1 = tempdir().unwrap();
    let sf1 = Store::open(df1.path()).unwrap();
    ingest_envelopes(&sf1, 1, "rep_a", &[op_ver20.clone()]);
    ingest_envelopes(&sf1, 1, "rep_b", &[op_prom40.clone()]);
    ingest_envelopes(&sf1, 2, "rep_a", &[op_desc50.clone()]);
    let df2 = tempdir().unwrap();
    let sf2 = Store::open(df2.path()).unwrap();
    ingest_envelopes(&sf2, 2, "rep_a", &[op_desc50]);
    ingest_envelopes(&sf2, 1, "rep_b", &[op_prom40.clone()]);
    ingest_envelopes(&sf2, 1, "rep_a", &[op_ver20]);

    let f1 = sf1.get_asset_by_uri(uri_f).unwrap().unwrap();
    let f2 = sf2.get_asset_by_uri(uri_f).unwrap().unwrap();
    assert_eq!(f1.provenance, f2.provenance);
    assert_eq!(f1.revision, f2.revision);
    assert_eq!(f1.description, "offline described");
    assert_eq!(f1.verification_status, "unverified");
    assert!(f1.provenance.get("assertions").is_none());
    assert!(f1.provenance.get("sql").is_none());
    assert!(f1.provenance.get("recipe_uri").is_none());

    // Subsequent re-verification via run_assertions on `pub_f40` at HLC 60 promotes cleanly!
    let mut op_reverify60 = op_prom40;
    op_reverify60.op_id = "op_f60".into();
    op_reverify60.hlc = Hlc::new(1_700_000_060_000, 0, "rep_b");
    if let OpPayload::AssetUpsert { ref mut verification_status, ref mut provenance, .. } = op_reverify60.payload {
        *verification_status = "verified".into();
        provenance["assertions"] = json!({"min_rows": 1, "passed": true});
        provenance["versions"][0]["hlc_sort"] = json!(Hlc::new(1_700_000_040_000, 0, "rep_b").sort_key());
        provenance["versions"][0]["op_id"] = json!("op_f40");
        provenance["versions"][0]["verification_status"] = json!("verified");
        provenance["versions"][0]["assertions"] = json!({"min_rows": 1, "passed": true});
        provenance["versions"][0]["verification_hlc_sort"] =
            json!(Hlc::new(1_700_000_060_000, 0, "rep_b").sort_key());
    }
    ingest_envelopes(&sf1, 2, "rep_b", &[op_reverify60]);
    let f_verified = sf1.get_asset_by_uri(uri_f).unwrap().unwrap();
    assert_eq!(f_verified.verification_status, "verified");
    assert_eq!(f_verified.provenance["assertions"]["min_rows"], json!(1));
}
