//! Daemon HTTP + Data Plane + Analytical E2E conflict & resolution tests:
//! - Two-replica concurrent Parquet fork -> 409 `dataset_conflict`, `@<pub_id>` head/get/diff,
//!   3rd-branch drift rejection (`R2-B12`), partial ack rejection, keep-conflict promotion,
//!   ack-only keep-head, merged-file `--resolve-conflicts all`, missing-blob fail-closed (`R2-B14`).
//! - Crystallized `dataset://crystallized/*` conflict detection, `@<pub_id>` reads, `data resolve`,
//!   `query materialize --expected-revision --resolve-conflicts` (`R2-B13`).
//! - External `asset register` managed-URI ownership guard & SQL version-table collision guard (`R2-B15`).
//! - Data Plane sync & `--rekey` coverage across conflict branch blobs.

use crate::skill_and_data_cov::call_json;
use http::{Method, StatusCode};
use kernel_core::hlc::Hlc;
use kernel_core::limits::zstd_encode_bounded;
use kernel_core::ops::{ActorRef, OpEnvelope, OpPayload};
use kernel_daemon::data_plane::{sync_data_plane, DataPlaneSyncRequest};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::{
    extract_asset_conflict_branches, extract_head_publication_id, Store, MAX_RAW_CHUNK_BYTES,
};
use serde_json::{json, Value};
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;

fn ingest_envelopes(store: &Store, seq: u64, replica: &str, ops: &[OpEnvelope]) {
    let mut raw = Vec::new();
    for op in ops {
        serde_json::to_writer(&mut raw, op).unwrap();
        raw.push(b'\n');
    }
    let zst = zstd_encode_bounded(&raw, MAX_RAW_CHUNK_BYTES, 3, "test_d2_daemon_seg").unwrap();
    let hash = &blake3::hash(&zst).to_hex()[..16];
    let dir = store.store_dir().join("ops").join(replica);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{:06}-{}.seg.zst", seq, hash));
    fs::write(&path, zst).unwrap();
    store.ingest_remote_segments(&[path]).unwrap();
}

fn make_fork_op_from_asset(
    base_asset: &kernel_core::models::AssetRecord,
    op_id: &str,
    replica_id: &str,
    phys_ms: i64,
    pub_id: &str,
    parent_pub_id: &str,
    version: &str,
    blob_hash: &str,
    object_key: &str,
    row_count: u64,
) -> OpEnvelope {
    let mut versions = base_asset
        .provenance
        .get("versions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let sql_tbl = base_asset
        .provenance
        .get("sql_table")
        .and_then(Value::as_str)
        .unwrap_or("ws_demo_metrics");
    let hlc = Hlc::new(phys_ms, 0, replica_id);
    let hlc_sort = hlc.sort_key();
    let mut entry = json!({
        "publication_id": pub_id,
        "parent_publication_id": parent_pub_id,
        "version": version,
        "kind": base_asset.kind,
        "mime_type": base_asset.mime_type,
        "sql_table": format!("{}_{}", sql_tbl, version),
        "object_key": object_key,
        "source_url": if object_key.is_empty() { String::new() } else { format!("fs:///{}", object_key) },
        "mount_name": if object_key.is_empty() { "managed_local" } else { "m_dp" },
        "local_blob_sha256": blob_hash,
        "blake3": blob_hash,
        "byte_size": 256,
        "row_count": row_count,
        "columns": ["id", "p99_ms"],
        "encrypted": false,
        "note": format!("fork {}", pub_id),
        "hlc_sort": hlc_sort,
        "op_id": op_id,
        "replica_id": replica_id,
        "created_at": "2026-02-10T10:00:00Z",
    });
    if !object_key.is_empty() {
        entry["location_hlc_sort"] = json!(hlc_sort);
    }
    if base_asset.kind == "parquet_dataset" {
        entry["verification_status"] = json!(base_asset.verification_status);
        entry["verification_hlc_sort"] = json!(hlc_sort);
    }
    versions.push(entry);
    let mut prov = base_asset.provenance.as_object().cloned().unwrap_or_default();
    prov.insert("head_publication_id".into(), json!(pub_id));
    prov.insert("latest_blake3".into(), json!(blob_hash));
    if base_asset.kind == "parquet_dataset" {
        prov.insert("blake3_hash".into(), json!(blob_hash));
    }
    prov.insert("row_count".into(), json!(row_count));
    prov.insert("versions".into(), Value::Array(versions));

    OpEnvelope {
        op_id: op_id.into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc,
        replica_id: replica_id.into(),
        actor: ActorRef::default(),
        scope_id: base_asset.scope_id.clone(),
        payload: OpPayload::AssetUpsert {
            id: base_asset.id.clone(),
            uri: base_asset.uri.clone(),
            title: base_asset.title.clone(),
            description: base_asset.description.clone(),
            kind: base_asset.kind.clone(),
            storage_mode: "managed".into(),
            source_url: if object_key.is_empty() {
                String::new()
            } else {
                format!("fs:///{}", object_key)
            },
            mount_name: if object_key.is_empty() {
                "managed_local".into()
            } else {
                "m_dp".into()
            },
            remote_prefix: object_key.into(),
            local_blob_sha256: blob_hash.into(),
            mime_type: base_asset.mime_type.clone(),
            byte_size: 256,
            object_count: 1,
            etag: blob_hash[..16.min(blob_hash.len())].to_string(),
            schema: base_asset.schema.clone(),
            descriptor: base_asset.descriptor.clone(),
            current_version: version.into(),
            tags: base_asset.tags.clone(),
            derived_from: base_asset.derived_from.clone(),
            provenance: Value::Object(prov),
            verification_status: "verified".into(),
            timestamp: "2026-02-10T10:00:00Z".into(),
        },
    }
}

#[tokio::test]
async fn wave1b_two_replica_parquet_conflict_inspect_diff_3rd_branch_409_and_resolve_e2e() {
    let home = tempdir().unwrap();
    let dp_dir = tempdir().unwrap();
    let dp_root = dp_dir.path().to_string_lossy().replace('\\', "/");
    fs::write(
        home.path().join("config.toml"),
        format!(
            "[mounts.m_dp]\nbackend = \"fs\"\naccess_mode = \"read_write\"\nroot = \"{dp_root}\"\n\n\
             [data_plane]\nmode = \"opendal\"\nmount_name = \"m_dp\"\nroot = \"{dp_root}\"\n\
             sync_transcripts = false\ntranscript_encryption = \"none\"\n\
             sync_tables = true\nencrypt_tables = false\nsync_todo_images = false\n"
        ),
    )
    .unwrap();

    let store = Arc::new(Store::open(home.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    // 1. Create workstream + baseline v1 via real `data put`
    let (st_ws, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "create", "slug": "demo-lab", "goal": "d2 conflict e2e" })),
        &[],
    )
    .await;
    assert_eq!(st_ws, StatusCode::OK);

    let (st_v1, v1_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "workstream": "demo-lab",
            "target": "@ws/service_metrics",
            "content": "id,p99_ms\nsvc_a,10\n",
            "format": "csv",
            "role": "intermediate"
        })),
        &[],
    )
    .await;
    assert_eq!(st_v1, StatusCode::OK);
    let base_pub_id = v1_resp["publication_id"].as_str().unwrap().to_string();
    assert!(base_pub_id.starts_with("pub_"));
    let uri = "data://ws/demo-lab/service_metrics";
    let base_ast = store.get_asset_by_uri(uri).unwrap().unwrap();

    // 2. Produce two real Parquet blobs for competing offline branches A and B
    let pq_a = kernel_data::ingest_tabular_bytes_to_parquet(
        b"id,p99_ms\nsvc_a,111\nsvc_b,222\n",
        Some("csv"),
        10_000,
        10_000,
    )
    .await
    .unwrap();
    let pq_b = kernel_data::ingest_tabular_bytes_to_parquet(
        b"id,p99_ms\nsvc_a,999\n",
        Some("csv"),
        10_000,
        10_000,
    )
    .await
    .unwrap();
    let hash_a = store.write_managed_blob(&pq_a.parquet_bytes).unwrap();
    let hash_b = store.write_managed_blob(&pq_b.parquet_bytes).unwrap();

    // Apply concurrent offline ops from rep_a (losing HLC) and rep_b (winning HLC)
    let now_ms = chrono::Utc::now().timestamp_millis() + 10_000;
    let op_a = make_fork_op_from_asset(
        &base_ast,
        "op_fork_a",
        "rep_a",
        now_ms + 100,
        "pub_forka01",
        &base_pub_id,
        "v2",
        &hash_a,
        "",
        2,
    );
    let op_b = make_fork_op_from_asset(
        &base_ast,
        "op_fork_b",
        "rep_b",
        now_ms + 200,
        "pub_forkb01",
        &base_pub_id,
        "v2",
        &hash_b,
        "",
        1,
    );
    ingest_envelopes(&store, 1, "rep_a", &[op_a]);
    ingest_envelopes(&store, 1, "rep_b", &[op_b]);

    // Background data_plane sync MUST upload BOTH Head AND conflict branch blobs (`R2-B14`)!
    let dp_rep = sync_data_plane(&store, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(dp_rep.tables_pushed, 2);

    // 3. `data stat` exposes revision, head_publication_id, has_conflicts=true, and branch availability
    let (st_stat, stat_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "stat", "workstream": "demo-lab", "target": "@ws/service_metrics" })),
        &[],
    )
    .await;
    assert_eq!(st_stat, StatusCode::OK);
    assert_eq!(stat_v["has_conflicts"], json!(true));
    assert_eq!(stat_v["head_publication_id"], json!("pub_forkb01"));
    let rev_ab = stat_v["revision"].as_str().unwrap().to_string();
    assert_eq!(stat_v["conflict_branches"].as_array().unwrap().len(), 1);
    assert_eq!(stat_v["conflict_branches"][0]["publication_id"], json!("pub_forka01"));
    assert_eq!(stat_v["conflict_branches"][0]["availability"], json!("local"));

    // 4. Inspect & diff competing branches directly via `@<pub_id>`!
    let (st_head_a, head_a) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "head", "workstream": "demo-lab", "target": "@ws/service_metrics@pub_forka01" })),
        &[],
    )
    .await;
    assert_eq!(st_head_a, StatusCode::OK);
    assert_eq!(head_a["rows"].as_array().unwrap().len(), 2);

    let (st_get_a, get_a) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "get", "workstream": "demo-lab", "target": "@ws/service_metrics@pub_forka01" })),
        &[],
    )
    .await;
    assert_eq!(st_get_a, StatusCode::OK);
    assert!(std::path::Path::new(get_a["local_path"].as_str().unwrap()).is_file());

    let (st_diff, diff_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "diff",
            "workstream": "demo-lab",
            "target": "@ws/service_metrics@pub_forkb01",
            "right_target": "@ws/service_metrics@pub_forka01",
            "on": ["id"]
        })),
        &[],
    )
    .await;
    assert_eq!(st_diff, StatusCode::OK);
    assert_eq!(diff_v["row_delta"], json!(1));

    // 5. Ordinary `data put` WITHOUT `--resolve-conflicts` MUST fail with 409 `dataset_conflict`!
    let (st_blk, blk_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "workstream": "demo-lab",
            "target": "@ws/service_metrics",
            "content": "id,p99_ms\nsvc_a,500\n",
            "format": "csv"
        })),
        &[],
    )
    .await;
    assert_eq!(st_blk, StatusCode::CONFLICT);
    assert_eq!(blk_v["code"], json!("dataset_conflict"));
    assert_eq!(blk_v["current_revision"], json!(rev_ab));
    assert_eq!(blk_v["conflict_branches"][0]["publication_id"], json!("pub_forka01"));
    assert!(blk_v["recovery_hint"].as_str().unwrap().contains("data resolve"));

    // 6. `--resolve-conflicts` WITHOUT `--expected-revision` MUST fail with 400 (`R2-B12`)!
    let (st_no_rev, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "workstream": "demo-lab",
            "target": "@ws/service_metrics",
            "content": "id,p99_ms\nsvc_a,500\n",
            "format": "csv",
            "resolve_conflicts": ["pub_forka01"]
        })),
        &[],
    )
    .await;
    assert_eq!(st_no_rev, StatusCode::BAD_REQUEST);

    // 7. 3rd offline branch C arrives AFTER Agent read `rev_ab` -> stale `rev_ab` MUST fail with 409 exposing BOTH [A, C]!
    let pq_c = kernel_data::ingest_tabular_bytes_to_parquet(
        b"id,p99_ms\nsvc_a,333\n",
        Some("csv"),
        10_000,
        10_000,
    )
    .await
    .unwrap();
    let hash_c = store.write_managed_blob(&pq_c.parquet_bytes).unwrap();
    let op_c = make_fork_op_from_asset(
        &base_ast,
        "op_fork_c",
        "rep_c",
        now_ms + 150,
        "pub_forkc01",
        &base_pub_id,
        "v2",
        &hash_c,
        "",
        1,
    );
    ingest_envelopes(&store, 1, "rep_c", &[op_c]);

    let (st_drift, drift_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "workstream": "demo-lab",
            "target": "@ws/service_metrics",
            "content": "id,p99_ms\nsvc_a,500\n",
            "format": "csv",
            "expected_revision": rev_ab,
            "resolve_conflicts": ["pub_forka01"]
        })),
        &[],
    )
    .await;
    assert_eq!(st_drift, StatusCode::CONFLICT);
    assert_eq!(drift_v["conflict_branches"].as_array().unwrap().len(), 2);
    let rev_abc = drift_v["current_revision"].as_str().unwrap().to_string();
    assert_ne!(rev_abc, rev_ab);

    // Partial ack (missing pub_forkc01) MUST fail with 400!
    let (st_partial, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "workstream": "demo-lab",
            "target": "@ws/service_metrics",
            "content": "id,p99_ms\nsvc_a,500\n",
            "format": "csv",
            "expected_revision": rev_abc,
            "resolve_conflicts": ["pub_forka01"]
        })),
        &[],
    )
    .await;
    assert_eq!(st_partial, StatusCode::BAD_REQUEST);

    // 8. `data resolve --keep pub_forka01 --expected-revision <rev_abc>` promotes conflict branch A to v3!
    let (st_res_a, res_a) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "resolve",
            "workstream": "demo-lab",
            "target": "@ws/service_metrics",
            "keep": "pub_forka01",
            "expected_revision": rev_abc
        })),
        &[],
    )
    .await;
    assert_eq!(st_res_a, StatusCode::OK, "resolve failed: {}", res_a);
    assert_eq!(res_a["version"], json!("v3"));
    assert_eq!(res_a["remaining_conflicts"], json!(0));
    let resolved_ast = store.get_asset_by_uri(uri).unwrap().unwrap();
    assert_eq!(resolved_ast.local_blob_sha256, hash_a);
    assert!(extract_asset_conflict_branches(&resolved_ast.provenance).is_empty());

    // 9. Late 4th offline branch D (with MISSING blob -> neither local nor remote) arrives after resolution:
    //    `pub_forkd01` MUST surface as a new conflict with `availability: "missing"` (`R2-B14`),
    //    `--keep pub_forkd01` MUST fail closed (400), and `--keep head` ack-only resolves cleanly!
    let missing_hash = "e".repeat(64);
    let op_d = make_fork_op_from_asset(
        &base_ast,
        "op_fork_d",
        "rep_d",
        now_ms + 120,
        "pub_forkd01",
        &base_pub_id,
        "v2",
        &missing_hash,
        "",
        1,
    );
    ingest_envelopes(&store, 1, "rep_d", &[op_d]);
    let ast_d = store.get_asset_by_uri(uri).unwrap().unwrap();
    assert_eq!(extract_asset_conflict_branches(&ast_d.provenance).len(), 1);
    let rev_d = ast_d.revision.clone();

    // Missing branch cannot be promoted!
    let (st_miss, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "resolve",
            "workstream": "demo-lab",
            "target": "@ws/service_metrics",
            "keep": "pub_forkd01",
            "expected_revision": rev_d
        })),
        &[],
    )
    .await;
    assert_eq!(st_miss, StatusCode::BAD_REQUEST);

    // Ack-only `--keep head` clears pub_forkd01 without re-uploading Parquet!
    let (st_keep_h, keep_h) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "resolve",
            "workstream": "demo-lab",
            "target": "@ws/service_metrics",
            "keep": "head",
            "expected_revision": rev_d
        })),
        &[],
    )
    .await;
    assert_eq!(st_keep_h, StatusCode::OK, "keep head failed: {}", keep_h);
    assert_eq!(keep_h["version"], json!("v3"));
    assert_eq!(keep_h["remaining_conflicts"], json!(0));
    let final_ast = store.get_asset_by_uri(uri).unwrap().unwrap();
    assert!(extract_asset_conflict_branches(&final_ast.provenance).is_empty());
    assert!(store.doctor_verify().unwrap().ok);
}

#[tokio::test]
async fn wave1b_crystallized_conflict_sql_collision_and_managed_register_guard() {
    let home = tempdir().unwrap();
    let store = Arc::new(Store::open(home.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    // 1. Materialize a crystallized dataset `dataset://crystallized/rollup_demo`
    let (st_m1, m1) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "materialize",
            "sql": "SELECT 1 AS k, 10 AS v",
            "slug": "rollup_demo",
            "title": "Rollup Demo"
        })),
        &[],
    )
    .await;
    assert_eq!(st_m1, StatusCode::OK, "m1 failed: {}", m1);
    let cryst_uri = "dataset://crystallized/rollup_demo";
    let base_cryst = store.get_asset_by_uri(cryst_uri).unwrap().unwrap();
    let base_pid = extract_head_publication_id(&base_cryst.provenance).unwrap();

    // Inject two concurrent crystallized forks -> `query materialize` MUST return 409 `dataset_conflict`!
    let pq_ca = kernel_data::ingest_tabular_bytes_to_parquet(
        b"k,v\n1,100\n",
        Some("csv"),
        10_000,
        10_000,
    )
    .await
    .unwrap();
    let pq_cb = kernel_data::ingest_tabular_bytes_to_parquet(
        b"k,v\n1,200\n",
        Some("csv"),
        10_000,
        10_000,
    )
    .await
    .unwrap();
    let ha = store.write_managed_blob(&pq_ca.parquet_bytes).unwrap();
    let hb = store.write_managed_blob(&pq_cb.parquet_bytes).unwrap();
    let now_ms = chrono::Utc::now().timestamp_millis() + 10_000;
    let op_ca = make_fork_op_from_asset(
        &base_cryst, "op_ca", "rep_a", now_ms + 10, "pub_crysta", &base_pid, "v2", &ha, "", 1,
    );
    let op_cb = make_fork_op_from_asset(
        &base_cryst, "op_cb", "rep_b", now_ms + 20, "pub_crystb", &base_pid, "v2", &hb, "", 1,
    );
    ingest_envelopes(&store, 1, "rep_a", &[op_ca]);
    ingest_envelopes(&store, 1, "rep_b", &[op_cb]);

    // `data head dataset://crystallized/rollup_demo@pub_crysta` works (`R2-B13`)!
    let (st_ch, ch_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "head", "target": "dataset://crystallized/rollup_demo@pub_crysta" })),
        &[],
    )
    .await;
    assert_eq!(st_ch, StatusCode::OK, "cryst head failed: {}", ch_v);
    assert_eq!(ch_v["rows"][0]["v"], json!(100));

    // `data put` rejects crystallized URI cleanly with 400
    let (st_bad_put, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": cryst_uri,
            "content": "k,v\n1,300\n",
            "format": "csv"
        })),
        &[],
    )
    .await;
    assert_eq!(st_bad_put, StatusCode::BAD_REQUEST);

    // Unresolved `query materialize` returns 409 `dataset_conflict`
    let (st_m_blk, m_blk) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "materialize",
            "sql": "SELECT 1 AS k, 300 AS v",
            "slug": "rollup_demo"
        })),
        &[],
    )
    .await;
    assert_eq!(st_m_blk, StatusCode::CONFLICT);
    assert_eq!(m_blk["code"], json!("dataset_conflict"));
    let cryst_rev = m_blk["current_revision"].as_str().unwrap().to_string();

    // Resolving via `query materialize` with `expected_revision` + `resolve_conflicts` succeeds and advances to v3!
    let (st_m_res, m_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "materialize",
            "sql": "SELECT 1 AS k, 300 AS v",
            "slug": "rollup_demo",
            "expected_revision": cryst_rev,
            "resolve_conflicts": ["pub_crysta"]
        })),
        &[],
    )
    .await;
    assert_eq!(st_m_res, StatusCode::OK, "m_res failed: {}", m_res);
    assert_eq!(m_res["version"], json!("v3"));
    let after_cryst = store.get_asset_by_uri(cryst_uri).unwrap().unwrap();
    assert!(extract_asset_conflict_branches(&after_cryst.provenance).is_empty());

    // 2. R2-B15: external `asset register` targeting managed namespaces MUST fail with 400!
    let dummy_csv = home.path().join("ext.csv");
    fs::write(&dummy_csv, "a\n1\n").unwrap();
    for forbidden_uri in [
        "data://shared/demo-lab/hijack",
        "dataset://crystallized/rollup_demo",
        "table://crystallized/legacy_hijack",
    ] {
        let (st_reg, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/assets/register",
            Some(json!({
                "source_url": format!("file://{}", dummy_csv.display()),
                "uri": forbidden_uri
            })),
            &[],
        )
        .await;
        assert_eq!(
            st_reg,
            StatusCode::BAD_REQUEST,
            "external asset register must reject managed URI '{}'",
            forbidden_uri
        );
    }

    // 3. R2-B15: ordinary dataset named `metrics_v1` MUST NOT be shadowed by historical `metrics@v1`!
    let (st_a, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/demo-lab/metrics",
            "content": "val\n11\n",
            "format": "csv",
            "role": "intermediate"
        })),
        &[],
    )
    .await;
    assert_eq!(st_a, StatusCode::OK);
    let (st_b, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/demo-lab/metrics_v1",
            "content": "val\n99\n",
            "format": "csv",
            "role": "intermediate"
        })),
        &[],
    )
    .await;
    assert_eq!(st_b, StatusCode::OK);
    let (st_sql, sql_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "query_sql",
            "sql": "SELECT val FROM shared_demo_lab_metrics_v1"
        })),
        &[],
    )
    .await;
    assert_eq!(st_sql, StatusCode::OK, "sql failed: {}", sql_res);
    assert_eq!(sql_res["rows"][0]["val"], json!(99));
}

#[tokio::test]
async fn wave1b1_promotion_schema_view_gate_assertions_mixed_kind_diff_and_hints() {
    let home = tempdir().unwrap();
    let store = Arc::new(Store::open(home.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    let (st_ws, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "create", "slug": "demo-lab", "goal": "wave1b1 api tests" })),
        &[],
    )
    .await;
    assert_eq!(st_ws, StatusCode::OK);

    // 1. P0-04 + P1-03 + P1-04 + P1-05 + P1-10 + P2-02: dataset + linked view + schema-divergent fork
    let (st_v1, v1) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "workstream": "demo-lab",
            "target": "@ws/metrics_gate",
            "content": "id,p99_ms\nsvc_a,10\n",
            "format": "csv",
            "role": "deliverable"
        })),
        &[],
    )
    .await;
    assert_eq!(st_v1, StatusCode::OK);
    let base_pub_id = v1["publication_id"].as_str().unwrap().to_string();
    let uri = "data://ws/demo-lab/metrics_gate";
    let base_ast = store.get_asset_by_uri(uri).unwrap().unwrap();

    // Publish a passing View selecting `p99_ms`
    let view_spec = json!({
        "schema_v": 1,
        "title": "Latency View",
        "mount": "ws",
        "inputs": { "m": uri },
        "queries": {
            "q": {
                "sql": "SELECT id, p99_ms FROM m ORDER BY id"
            }
        },
        "blocks": [{
            "id": "b1",
            "type": "chart",
            "chart_type": "bar",
            "query": "q",
            "title": "Latency",
            "x_field": "id",
            "y_field": "p99_ms"
        }]
    });
    let (st_vp, vp_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "workstream": "demo-lab",
            "target": "@ws/latency_view",
            "mount": "ws",
            "content": serde_json::to_string(&view_spec).unwrap()
        })),
        &[],
    )
    .await;
    assert_eq!(st_vp, StatusCode::OK, "view put failed: {}", vp_v);

    // P1-04: First v2 branch (A_v2: id,p99_ms = 50), evaluate view -> record fingerprint fp_1
    let pq_a2 = kernel_data::ingest_tabular_bytes_to_parquet(
        b"id,p99_ms\nsvc_a,50\n",
        Some("csv"),
        10_000,
        10_000,
    )
    .await
    .unwrap();
    let hash_a2 = store.write_managed_blob(&pq_a2.parquet_bytes).unwrap();
    let now_ms = chrono::Utc::now().timestamp_millis() + 10_000;
    let op_a2 = make_fork_op_from_asset(
        &base_ast, "op_v2a", "rep_a", now_ms + 10, "pub_v2_a", &base_pub_id, "v2", &hash_a2, "", 1,
    );
    ingest_envelopes(&store, 1, "rep_a", &[op_a2]);
    let (st_run1, run1) = call_json(
        &app,
        Method::GET,
        "/api/v1/views/run?target=view://ws/demo-lab/latency_view",
        None,
        &[],
    )
    .await;
    assert_eq!(st_run1, StatusCode::OK, "run1 failed: {}", run1);
    let fp1 = run1["fingerprint"].as_str().unwrap().to_string();

    // Newer concurrent v2 branch B_v2 (id,p99_ms = 999, 2 rows) takes Head -> fingerprint MUST change!
    let pq_b2 = kernel_data::ingest_tabular_bytes_to_parquet(
        b"id,p99_ms\nsvc_a,999\nsvc_b,888\n",
        Some("csv"),
        10_000,
        10_000,
    )
    .await
    .unwrap();
    let hash_b2 = store.write_managed_blob(&pq_b2.parquet_bytes).unwrap();
    let op_b2 = make_fork_op_from_asset(
        &base_ast, "op_v2b", "rep_b", now_ms + 20, "pub_v2_b", &base_pub_id, "v2", &hash_b2, "", 2,
    );
    ingest_envelopes(&store, 1, "rep_b", &[op_b2]);
    let (st_run2, run2) = call_json(
        &app,
        Method::GET,
        "/api/v1/views/run?target=view://ws/demo-lab/latency_view",
        None,
        &[],
    )
    .await;
    assert_eq!(st_run2, StatusCode::OK);
    let fp2 = run2["fingerprint"].as_str().unwrap().to_string();
    assert_ne!(fp1, fp2, "view fingerprint MUST reflect winning Head v2 publication");

    // P1-05: Default `data diff` (no right_target) after fork MUST diff competing branches, NOT Head vs Head!
    let (st_diff, diff_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "diff",
            "workstream": "demo-lab",
            "target": "@ws/metrics_gate",
            "on": ["id"]
        })),
        &[],
    )
    .await;
    assert_eq!(st_diff, StatusCode::OK, "default diff failed: {}", diff_v);
    assert_eq!(diff_v["row_delta"], json!(1), "expected diff between competing tips: {}", diff_v);

    // P1-03 + P0-04: Inject schema-divergent branch C (`id,p95_ms`, 1 row - lacks `p99_ms`!)
    let pq_c2 = kernel_data::ingest_tabular_bytes_to_parquet(
        b"id,p95_ms\nsvc_c,42\n",
        Some("csv"),
        10_000,
        10_000,
    )
    .await
    .unwrap();
    let hash_c2 = store.write_managed_blob(&pq_c2.parquet_bytes).unwrap();
    let mut op_c2 = make_fork_op_from_asset(
        &base_ast, "op_v2c", "rep_c", now_ms + 15, "pub_v2_c", &base_pub_id, "v2", &hash_c2, "", 1,
    );
    if let OpPayload::AssetUpsert { ref mut schema, ref mut provenance, .. } = op_c2.payload {
        *schema = pq_c2.schema_json.clone();
        let last = provenance["versions"].as_array_mut().unwrap().last_mut().unwrap();
        last["columns"] = json!(["id", "p95_ms"]);
        last["schema"] = pq_c2.schema_json.clone();
    }
    ingest_envelopes(&store, 1, "rep_c", &[op_c2]);
    let rev_with_c = store.get_asset_by_uri(uri).unwrap().unwrap().revision;

    // P1-03: Promoting branch C while linked view requires `p99_ms` MUST fail with HTTP 422!
    let (st_gate, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "resolve",
            "workstream": "demo-lab",
            "target": "@ws/metrics_gate",
            "keep": "pub_v2_c",
            "expected_revision": rev_with_c
        })),
        &[],
    )
    .await;
    assert_eq!(st_gate, StatusCode::UNPROCESSABLE_ENTITY);

    // Disable view, then promote branch C -> MUST succeed and persist branch C's REAL schema (`id,p95_ms`, 1 row)!
    let (st_dis, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "disable",
            "workstream": "demo-lab",
            "target": "@ws/latency_view",
            "reason": "testing branch promotion"
        })),
        &[],
    )
    .await;
    assert_eq!(st_dis, StatusCode::OK);

    let (st_prom, prom_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "resolve",
            "workstream": "demo-lab",
            "target": "@ws/metrics_gate",
            "keep": "pub_v2_c",
            "expected_revision": rev_with_c
        })),
        &[],
    )
    .await;
    assert_eq!(st_prom, StatusCode::OK, "promote failed: {}", prom_v);
    let after_prom = store.get_asset_by_uri(uri).unwrap().unwrap();
    let field_names: Vec<&str> = after_prom.schema["fields"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["name"].as_str())
        .collect();
    assert_eq!(field_names, vec!["id", "p95_ms"]);
    assert_eq!(after_prom.provenance["row_count"], json!(1));

    // P1-10: Stale resolution submitted AFTER conflicts are already resolved MUST return 409 (not 400)!
    let (st_stale_res, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "resolve",
            "workstream": "demo-lab",
            "target": "@ws/metrics_gate",
            "keep": "head",
            "expected_revision": rev_with_c
        })),
        &[],
    )
    .await;
    assert_eq!(st_stale_res, StatusCode::CONFLICT);

    // P2-02: Ack-only `--keep head --note` returns canonical head_pub_id in `kept_publication_id` & persists note!
    let cur_head = extract_head_publication_id(&after_prom.provenance).unwrap();
    let op_d2 = make_fork_op_from_asset(
        &base_ast, "op_v2d", "rep_d", now_ms + 5, "pub_v2_d", &base_pub_id, "v2", &hash_a2, "", 1,
    );
    ingest_envelopes(&store, 1, "rep_d", &[op_d2]);
    let rev_with_d = store.get_asset_by_uri(uri).unwrap().unwrap().revision;
    let (st_ack, ack_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "resolve",
            "workstream": "demo-lab",
            "target": "@ws/metrics_gate",
            "keep": "head",
            "note": "reviewed competing branch d",
            "expected_revision": rev_with_d
        })),
        &[],
    )
    .await;
    assert_eq!(st_ack, StatusCode::OK, "ack failed: {}", ack_v);
    assert_eq!(ack_v["kept_publication_id"], json!(cur_head));
    let after_ack = store.get_asset_by_uri(uri).unwrap().unwrap();
    assert_eq!(
        after_ack.provenance["last_resolution_note"],
        json!("reviewed competing branch d")
    );

    // 2. P0-04 crystallized assertions + P2-01 recovery hint:
    let (st_cm, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "materialize",
            "sql": "SELECT 1 AS k, 100 AS v UNION ALL SELECT 2 AS k, 200 AS v",
            "slug": "assert_rollup",
            "assertions": [{ "type": "min_rows", "value": 2 }]
        })),
        &[],
    )
    .await;
    assert_eq!(st_cm, StatusCode::OK);
    let cryst_uri = "dataset://crystallized/assert_rollup";
    let cryst_ast = store.get_asset_by_uri(cryst_uri).unwrap().unwrap();
    assert_eq!(cryst_ast.verification_status, "verified");
    let cryst_base_pid = extract_head_publication_id(&cryst_ast.provenance).unwrap();
    let pq_small = kernel_data::ingest_tabular_bytes_to_parquet(b"k,v\n9,99\n", Some("csv"), 10_000, 10_000)
        .await
        .unwrap();
    let hash_small = store.write_managed_blob(&pq_small.parquet_bytes).unwrap();
    let op_cs = make_fork_op_from_asset(
        &cryst_ast, "op_cs", "rep_a", now_ms - 5000, "pub_cryst_small", &cryst_base_pid, "v2", &hash_small, "", 1,
    );
    let op_cb = make_fork_op_from_asset(
        &cryst_ast, "op_cb2", "rep_b", now_ms + 50, "pub_cryst_big", &cryst_base_pid, "v2", &cryst_ast.local_blob_sha256, "", 2,
    );
    ingest_envelopes(&store, 2, "rep_a", &[op_cs]);
    ingest_envelopes(&store, 2, "rep_b", &[op_cb]);
    let (st_c409, c409) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "materialize",
            "sql": "SELECT 1 AS k, 1 AS v",
            "slug": "assert_rollup"
        })),
        &[],
    )
    .await;
    assert_eq!(st_c409, StatusCode::CONFLICT);
    let hint = c409["recovery_hint"].as_str().unwrap();
    assert!(hint.contains("query materialize"), "hint={hint}");
    assert!(hint.contains("--resolve-conflicts all"), "hint={hint}");
    let cryst_rev = c409["current_revision"].as_str().unwrap().to_string();
    let (st_cprom, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "resolve",
            "target": cryst_uri,
            "keep": "pub_cryst_small",
            "expected_revision": cryst_rev
        })),
        &[],
    )
    .await;
    assert_eq!(st_cprom, StatusCode::OK);
    let after_cprom = store.get_asset_by_uri(cryst_uri).unwrap().unwrap();
    assert_eq!(after_cprom.verification_status, "unverified");
    assert!(after_cprom.provenance.get("assertions").is_none());

    // 3. P0-05 mixed JSON vs Parquet conflict: head + promotion preserves real Parquet format!
    let mixed_uri = "data://ws/demo-lab/mixed_fmt";
    let (st_js, js_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "workstream": "demo-lab",
            "target": "@ws/mixed_fmt",
            "content": r#"{"env":"prod"}"#,
            "format": "json-doc"
        })),
        &[],
    )
    .await;
    assert_eq!(st_js, StatusCode::OK, "js put failed: {}", js_v);
    let js_ast = store.get_asset_by_uri(mixed_uri).unwrap().unwrap();
    let older_ms = chrono::Utc::now().timestamp_millis() - 60_000;
    let mut op_pq_branch = make_fork_op_from_asset(
        &js_ast, "op_mk_branch", "rep_pq", older_ms, "pub_pq_branch", "", "v1", &hash_a2, "", 1,
    );
    if let OpPayload::AssetUpsert {
        ref mut id,
        ref mut kind,
        ref mut mime_type,
        ref mut provenance,
        ..
    } = op_pq_branch.payload
    {
        *id = "ast_mk_pq_peer".into();
        *kind = "structured_dataset".into();
        *mime_type = "application/vnd.apache.parquet".into();
        provenance["versions"] = json!([{
            "publication_id": "pub_pq_branch",
            "version": "v1",
            "kind": "structured_dataset",
            "mime_type": "application/vnd.apache.parquet",
            "local_blob_sha256": hash_a2,
            "blake3": hash_a2,
            "byte_size": pq_a2.parquet_bytes.len(),
            "row_count": 1,
            "columns": ["id", "p99_ms"],
            "hlc_sort": Hlc::new(older_ms, 0, "rep_pq").sort_key(),
            "op_id": "op_mk_branch",
            "replica_id": "rep_pq"
        }]);
        provenance["head_publication_id"] = json!("pub_pq_branch");
    }
    ingest_envelopes(&store, 1, "rep_pq", &[op_pq_branch]);

    let (st_mh, mh_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "head",
            "workstream": "demo-lab",
            "target": "@ws/mixed_fmt@pub_pq_branch"
        })),
        &[],
    )
    .await;
    assert_eq!(st_mh, StatusCode::OK);
    assert_eq!(mh_v["rows"][0]["p99_ms"], json!(50));

    let mixed_rev = store.get_asset_by_uri(mixed_uri).unwrap().unwrap().revision;
    let (st_mprom, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "resolve",
            "workstream": "demo-lab",
            "target": "@ws/mixed_fmt",
            "keep": "pub_pq_branch",
            "expected_revision": mixed_rev
        })),
        &[],
    )
    .await;
    assert_eq!(st_mprom, StatusCode::OK);
    let after_mixed = store.get_asset_by_uri(mixed_uri).unwrap().unwrap();
    assert_eq!(after_mixed.kind, "structured_dataset");
    assert_eq!(after_mixed.mime_type, "application/vnd.apache.parquet");
}

#[tokio::test]
async fn wave1b1_encrypt_disabled_guard_rekey_conflict_branch_and_unhydrated_sql_collision() {
    let home = tempdir().unwrap();
    let dp_dir = tempdir().unwrap();
    let dp_root = dp_dir.path().to_string_lossy().replace('\\', "/");
    let write_cfg = |sync_tables: bool, encrypt_tables: bool, tag: &str| {
        fs::write(
            home.path().join("config.toml"),
            format!(
                "# cfg {tag}\n[mounts.m_dp]\nbackend = \"fs\"\naccess_mode = \"read_write\"\nroot = \"{dp_root}\"\n\n\
                 [data_plane]\nmode = \"opendal\"\nmount_name = \"m_dp\"\nroot = \"{dp_root}\"\n\
                 sync_transcripts = false\ntranscript_encryption = \"none\"\n\
                 sync_tables = {sync_tables}\nencrypt_tables = {encrypt_tables}\nsync_todo_images = false\n"
            ),
        )
        .unwrap();
    };
    write_cfg(true, false, "step1");

    let store = Arc::new(Store::open(home.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    // 1. P1-06: Publish plaintext JSON to Data Plane, disable sync_tables, repeat identical put with --encrypt -> MUST fail 400!
    let json_uri = "data://shared/demo-lab/plain_doc";
    let (st_p1, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": json_uri,
            "content": r#"{"mode":"plain"}"#,
            "format": "json-doc"
        })),
        &[],
    )
    .await;
    assert_eq!(st_p1, StatusCode::OK);
    let before_ast = store.get_asset_by_uri(json_uri).unwrap().unwrap();
    assert!(!before_ast.remote_prefix.is_empty());
    assert!(!before_ast.remote_prefix.ends_with(".enc"));

    write_cfg(false, false, "step2-disable-tables");
    assert!(!store.live_config().data_plane.sync_tables);
    let (st_bad_enc, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": json_uri,
            "content": r#"{"mode":"plain"}"#,
            "format": "json-doc",
            "encrypt": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_bad_enc, StatusCode::BAD_REQUEST);
    let after_bad_enc = store.get_asset_by_uri(json_uri).unwrap().unwrap();
    assert_eq!(after_bad_enc.provenance["encrypted"], json!(false));

    // 2. P1-07: Real `--rekey` with `sync.key` across an asset holding an active conflict branch!
    write_cfg(true, true, "step3-rekey-enable-enc-tables");
    let sync_key = [7u8; 32];
    kernel_sync::crypto::write_key_file(&home.path().join("sync.key"), &sync_key, true).unwrap();
    assert!(store.live_config().data_plane.encrypt_tables);
    let pq_a = kernel_data::ingest_tabular_bytes_to_parquet(b"id,v\na,1\n", Some("csv"), 10_000, 10_000)
        .await
        .unwrap();
    let pq_b = kernel_data::ingest_tabular_bytes_to_parquet(b"id,v\nb,2\n", Some("csv"), 10_000, 10_000)
        .await
        .unwrap();
    let hash_a = store.write_managed_blob(&pq_a.parquet_bytes).unwrap();
    let hash_b = store.write_managed_blob(&pq_b.parquet_bytes).unwrap();
    let (st_rk_base, rk_base) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/demo-lab/rekey_fork",
            "content": "id,v\nbase,0\n",
            "format": "csv"
        })),
        &[],
    )
    .await;
    assert_eq!(st_rk_base, StatusCode::OK);
    let rk_uri = "data://shared/demo-lab/rekey_fork";
    let rk_ast = store.get_asset_by_uri(rk_uri).unwrap().unwrap();
    let rk_pid = rk_base["publication_id"].as_str().unwrap().to_string();
    let now_ms = chrono::Utc::now().timestamp_millis() + 10_000;
    let op_rka = make_fork_op_from_asset(&rk_ast, "op_rka", "rep_a", now_ms + 10, "pub_rka", &rk_pid, "v2", &hash_a, "", 1);
    let op_rkb = make_fork_op_from_asset(&rk_ast, "op_rkb", "rep_b", now_ms + 20, "pub_rkb", &rk_pid, "v2", &hash_b, "", 1);
    ingest_envelopes(&store, 1, "rep_a", &[op_rka]);
    ingest_envelopes(&store, 1, "rep_b", &[op_rkb]);

    let rk_rep = sync_data_plane(
        &store,
        DataPlaneSyncRequest {
            sync_transcripts: Some(false),
            sync_tables: Some(true),
            sync_todo_images: Some(false),
            rekey: true, verify_remote_budget: None, expected_key_fingerprint: None
        },
    )
    .await
    .unwrap();
    assert!(!rk_rep.incomplete, "rekey report incomplete: {:?}", rk_rep.notes);
    let rk_after = store.get_asset_by_uri(rk_uri).unwrap().unwrap();
    for v in rk_after.provenance["versions"].as_array().unwrap() {
        let key = v["object_key"].as_str().unwrap();
        assert!(key.ends_with(".enc"), "unrotated version key: {}", key);
        assert_eq!(v["encrypted"], json!(true));
    }

    // 3. P1-08: SQL collision protection MUST hold even when primary `metrics_v1` is unhydrated!
    write_cfg(false, false, "step4-local-unhydrated-sql-guard");
    assert!(!store.live_config().data_plane.sync_tables);
    let (st_m_v1, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/demo-lab/unhyd_v1",
            "content": "val\n99\n",
            "format": "csv",
            "role": "intermediate"
        })),
        &[],
    )
    .await;
    assert_eq!(st_m_v1, StatusCode::OK);
    // Delete local blob for `unhyd_v1` (and it has no remote key -> unhydrated!)
    let unhyd_ast = store
        .get_asset_by_uri("data://shared/demo-lab/unhyd_v1")
        .unwrap()
        .unwrap();
    fs::remove_file(store.managed_blob_path(&unhyd_ast.local_blob_sha256)).unwrap();

    // Put `unhyd`: response MUST suppress colliding `version_sql_table` (`null`), AND SQL MUST NOT alias `unhyd@v1`!
    let (st_m, m_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/demo-lab/unhyd",
            "content": "val\n11\n",
            "format": "csv",
            "role": "intermediate"
        })),
        &[],
    )
    .await;
    assert_eq!(st_m, StatusCode::OK);
    assert!(
        m_resp["version_sql_table"].is_null(),
        "colliding version_sql_table must be suppressed: {}",
        m_resp
    );
    let (st_sql_unhyd, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "query_sql",
            "sql": "SELECT val FROM shared_demo_lab_unhyd_v1"
        })),
        &[],
    )
    .await;
    assert_eq!(
        st_sql_unhyd,
        StatusCode::BAD_REQUEST,
        "historical alias MUST NOT hijack unhydrated primary table name"
    );

    // 4. P1-C: Updating unhydrated `unhyd_v1` MUST preserve its original `shared_demo_lab_unhyd_v1`
    // primary SQL table name instead of slipping to `_2` and leaking `_v1` to `unhyd@v1`!
    let (st_upd_unhyd, upd_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/demo-lab/unhyd_v1",
            "content": "val\n222\n",
            "format": "csv",
            "role": "intermediate"
        })),
        &[],
    )
    .await;
    assert_eq!(st_upd_unhyd, StatusCode::OK, "upd_resp={upd_resp}");
    assert_eq!(upd_resp["sql_table"], json!("shared_demo_lab_unhyd_v1"));
    let (st_sql_ok, sql_ok) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "query_sql",
            "sql": "SELECT val FROM shared_demo_lab_unhyd_v1"
        })),
        &[],
    )
    .await;
    assert_eq!(st_sql_ok, StatusCode::OK, "sql_ok={sql_ok}");
    assert_eq!(sql_ok["rows"][0]["val"], json!(222), "sql_ok={sql_ok}");
}

#[tokio::test]
async fn wave1b2_reverse_json_promotion_mixed_consumers_empty_batch_precond_and_cryst_hints() {
    let home = tempdir().unwrap();
    let dp_dir = tempdir().unwrap();
    let dp_root = dp_dir.path().to_string_lossy().replace('\\', "/");
    fs::write(
        home.path().join("config.toml"),
        format!(
            "[mounts.m_dp]\nbackend = \"fs\"\naccess_mode = \"read_write\"\nroot = \"{dp_root}\"\n\n\
             [data_plane]\nmode = \"opendal\"\nmount_name = \"m_dp\"\nroot = \"{dp_root}\"\n\
             sync_transcripts = false\ntranscript_encryption = \"none\"\n\
             sync_tables = true\nencrypt_tables = false\nsync_todo_images = false\n"
        ),
    )
    .unwrap();
    let store = Arc::new(Store::open(home.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    // 1. P1-A + P1-B: Parquet Head with default omitted role + 0 views + competing JSON branch
    let uri_no_view = "data://shared/demo-lab/rev_mix_free";
    let (st_pq, pq_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": uri_no_view,
            "content": "id,v\n1,10\n",
            "format": "csv"
        })),
        &[],
    )
    .await;
    assert_eq!(st_pq, StatusCode::OK, "pq_resp={pq_resp}");
    let pq_ast = store.get_asset_by_uri(uri_no_view).unwrap().unwrap();
    let json_bytes = br#"{"mode":"json_branch","ok":true}"#;
    let json_hash = store.write_managed_blob(json_bytes).unwrap();
    let base_ms = chrono::Utc::now().timestamp_millis() - 50_000;
    let mut op_js_branch = make_fork_op_from_asset(
        &pq_ast, "op_rev_js", "rep_b", base_ms, "pub_rev_js", "", "v1", &json_hash, "", 1,
    );
    if let OpPayload::AssetUpsert { ref mut kind, ref mut mime_type, ref mut provenance, .. } = op_js_branch.payload {
        *kind = "structured_json".into();
        *mime_type = "application/json".into();
        provenance["sql_table"] = Value::Null;
        if let Some(last) = provenance["versions"].as_array_mut().and_then(|a| a.last_mut()) {
            last["kind"] = json!("structured_json");
            last["mime_type"] = json!("application/json");
        }
    }
    ingest_envelopes(&store, 1, "rep_b", &[op_js_branch]);

    // P1-B: `data get @pub_rev_js` MUST report `kind: "structured_json"` and `sql_table: null`!
    let (st_get_js, get_js) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "get",
            "target": format!("{uri_no_view}@pub_rev_js")
        })),
        &[],
    )
    .await;
    assert_eq!(st_get_js, StatusCode::OK, "get_js={get_js}");
    assert_eq!(get_js["kind"], json!("structured_json"));
    assert!(get_js["sql_table"].is_null());
    assert!(get_js["local_path"].as_str().unwrap().ends_with(".json"));

    // P1-B: Background sync MUST upload the JSON branch with a `.json` object key (NOT `.parquet`)!
    let sync_rep = sync_data_plane(
        &store,
        DataPlaneSyncRequest {
            sync_transcripts: Some(false),
            sync_tables: Some(true),
            sync_todo_images: Some(false),
            rekey: false, verify_remote_budget: None, expected_key_fingerprint: None
        },
    )
    .await
    .unwrap();
    assert!(!sync_rep.incomplete);
    let after_sync = store.get_asset_by_uri(uri_no_view).unwrap().unwrap();
    let synced_js_entry = after_sync.provenance["versions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["publication_id"] == json!("pub_rev_js"))
        .unwrap();
    assert!(
        synced_js_entry["object_key"].as_str().unwrap().ends_with(".json"),
        "JSON conflict branch MUST sync with .json key: {}",
        synced_js_entry
    );

    // P1-A: Promoting JSON branch with default omitted role and 0 views MUST succeed 200 (NOT false 422)!
    let (st_prom_ok, prom_ok) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "resolve",
            "target": uri_no_view,
            "keep": "pub_rev_js",
            "expected_revision": after_sync.revision
        })),
        &[],
    )
    .await;
    assert_eq!(st_prom_ok, StatusCode::OK, "prom_ok={prom_ok}");
    let after_prom = store.get_asset_by_uri(uri_no_view).unwrap().unwrap();
    assert_eq!(after_prom.kind, "structured_json");

    // P1-A: Conversely, Parquet Head (default omitted role) WITH an active view MUST return 422!
    let uri_with_view = "data://shared/demo-lab/rev_mix_linked";
    let (st_pq2, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": uri_with_view,
            "content": "id,v\n1,10\n",
            "format": "csv"
        })),
        &[],
    )
    .await;
    assert_eq!(st_pq2, StatusCode::OK);
    let (st_vw, vw_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/demo-lab/rev_mix_view",
            "mount": "nav",
            "content": serde_json::to_string(&json!({
                "schema_v": 1,
                "title": "Linked View",
                "inputs": { "t": uri_with_view },
                "queries": { "main": { "sql": "SELECT id, v FROM t", "base_coverage": { "input": "t" } } },
                "blocks": [
                    { "id": "b1", "type": "data_table", "query": "main", "row_key": "id",
                      "columns": [{ "key": "id", "label": "ID" }, { "key": "v", "label": "V" }] }
                ]
            })).unwrap()
        })),
        &[],
    )
    .await;
    assert_eq!(st_vw, StatusCode::OK, "vw_resp={vw_resp}");
    let pq2_ast = store.get_asset_by_uri(uri_with_view).unwrap().unwrap();
    let mut op_js_linked = make_fork_op_from_asset(
        &pq2_ast, "op_rev_js2", "rep_b", base_ms, "pub_rev_js2", "", "v1", &json_hash, "", 1,
    );
    if let OpPayload::AssetUpsert { ref mut kind, ref mut mime_type, ref mut provenance, .. } = op_js_linked.payload {
        *kind = "structured_json".into();
        *mime_type = "application/json".into();
        provenance["sql_table"] = Value::Null;
        if let Some(last) = provenance["versions"].as_array_mut().and_then(|a| a.last_mut()) {
            last["kind"] = json!("structured_json");
            last["mime_type"] = json!("application/json");
        }
    }
    ingest_envelopes(&store, 2, "rep_b", &[op_js_linked]);
    let linked_fork = store.get_asset_by_uri(uri_with_view).unwrap().unwrap();
    let (st_prom_422, prom_422) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "resolve",
            "target": uri_with_view,
            "keep": "pub_rev_js2",
            "expected_revision": linked_fork.revision
        })),
        &[],
    )
    .await;
    assert_eq!(st_prom_422, StatusCode::UNPROCESSABLE_ENTITY, "prom_422={prom_422}");

    // 2. P1-E (HTTP): Empty create-only `"expected_version": ""` / `"expected_revision": ""`
    // MUST be rejected on `put_batch` (400 Bad Request)!
    for body in [
        json!({ "action": "put_batch", "expected_version": "", "items": [{ "target": "@shared/demo-lab/x", "content": "a\n1\n", "format": "csv" }] }),
        json!({ "action": "put_batch", "expected_revision": "", "items": [{ "target": "@shared/demo-lab/x", "content": "a\n1\n", "format": "csv" }] }),
    ] {
        let (st_b, b_resp) = call_json(&app, Method::POST, "/api/v1/data/manage", Some(body), &[]).await;
        assert_eq!(st_b, StatusCode::BAD_REQUEST, "empty outer precondition must be rejected: {b_resp}");
    }

    // 3. P2-A + P0-F (E2E): Crystallized conflict hint uses positional `<SQL>` (NOT `--sql`),
    // and offline `describe` on old verified head never reattaches `verified` or `assertions`!
    let (st_m, m_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "materialize",
            "slug": "p2a_p0f_rollup",
            "sql": "SELECT 1 AS k UNION ALL SELECT 2 AS k",
            "assertions": [{ "type": "min_rows", "value": 2 }]
        })),
        &[],
    )
    .await;
    assert_eq!(st_m, StatusCode::OK, "m_resp={m_resp}");
    let cryst_uri = "dataset://crystallized/p2a_p0f_rollup";
    let cryst_before = store.get_asset_by_uri(cryst_uri).unwrap().unwrap();
    assert_eq!(cryst_before.verification_status, "verified");
    let one_row_pq = kernel_data::ingest_tabular_bytes_to_parquet(b"k\n9\n", Some("csv"), 10_000, 10_000)
        .await
        .unwrap();
    let one_row_hash = store.write_managed_blob(&one_row_pq.parquet_bytes).unwrap();
    let op_cryst_fork = make_fork_op_from_asset(
        &cryst_before, "op_cf_1r", "rep_c", base_ms, "pub_cf_1r", "", "v1", &one_row_hash, "", 1,
    );
    ingest_envelopes(&store, 1, "rep_c", &[op_cryst_fork]);
    let cryst_forked = store.get_asset_by_uri(cryst_uri).unwrap().unwrap();

    // Verify P2-A recovery hint on BOTH `query materialize` 409 AND `data resolve` 409!
    let (st_409_q, q409) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "materialize",
            "slug": "p2a_p0f_rollup",
            "sql": "SELECT 1 AS k"
        })),
        &[],
    )
    .await;
    assert_eq!(st_409_q, StatusCode::CONFLICT, "q409={q409}");
    let q_hint = q409["recovery_hint"].as_str().unwrap();
    assert!(q_hint.contains("query materialize '<SQL>' --slug p2a_p0f_rollup"), "q_hint={q_hint}");
    assert!(!q_hint.contains("--sql"), "q_hint must not use invalid --sql: {q_hint}");

    let (st_409_r, r409) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "resolve",
            "target": cryst_uri,
            "keep": "head",
            "expected_revision": "stale_rev"
        })),
        &[],
    )
    .await;
    assert_eq!(st_409_r, StatusCode::CONFLICT, "r409={r409}");
    let r_hint = r409["recovery_hint"].as_str().unwrap();
    assert!(r_hint.contains("query materialize '<SQL>' --slug p2a_p0f_rollup"), "r_hint={r_hint}");
    assert!(!r_hint.contains("--sql"), "r_hint must not use invalid --sql: {r_hint}");

    // Promote competing 1-row branch -> becomes unverified & drops assertions/sql/recipe_uri
    let (st_cp, cp_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "resolve",
            "target": cryst_uri,
            "keep": "pub_cf_1r",
            "expected_revision": cryst_forked.revision
        })),
        &[],
    )
    .await;
    assert_eq!(st_cp, StatusCode::OK, "cp_resp={cp_resp}");

    // Late offline `describe` based on old verified `cryst_before` at higher HLC MUST NOT reattach `verified` or `assertions`!
    let future_ms = chrono::Utc::now().timestamp_millis() + 60_000;
    let offline_desc = OpEnvelope {
        op_id: "op_offline_desc_cryst".into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(future_ms, 0, "rep_old"),
        replica_id: "rep_old".into(),
        actor: ActorRef::default(),
        scope_id: cryst_before.scope_id.clone(),
        payload: OpPayload::AssetUpsert {
            id: cryst_before.id.clone(),
            uri: cryst_before.uri.clone(),
            title: cryst_before.title.clone(),
            description: "offline peer note".into(),
            kind: cryst_before.kind.clone(),
            storage_mode: cryst_before.storage_mode.clone(),
            source_url: cryst_before.source_url.clone(),
            mount_name: cryst_before.mount_name.clone(),
            remote_prefix: cryst_before.remote_prefix.clone(),
            local_blob_sha256: cryst_before.local_blob_sha256.clone(),
            mime_type: cryst_before.mime_type.clone(),
            byte_size: cryst_before.byte_size,
            object_count: cryst_before.object_count,
            etag: cryst_before.etag.clone(),
            schema: cryst_before.schema.clone(),
            descriptor: cryst_before.descriptor.clone(),
            current_version: cryst_before.current_version.clone(),
            tags: cryst_before.tags.clone(),
            derived_from: cryst_before.derived_from.clone(),
            provenance: cryst_before.provenance.clone(),
            verification_status: "verified".into(),
            timestamp: "2026-02-10T12:00:00Z".into(),
        },
    };
    ingest_envelopes(&store, 1, "rep_old", &[offline_desc]);
    let after_desc = store.get_asset_by_uri(cryst_uri).unwrap().unwrap();
    assert_eq!(after_desc.description, "offline peer note");
    assert_eq!(after_desc.verification_status, "unverified");
    assert!(after_desc.provenance.get("assertions").is_none());
    assert!(after_desc.provenance.get("sql").is_none());
}

#[tokio::test]
async fn wave2a_same_version_assertions_mixed_view_resolve_and_legacy_ack_scoping() {
    let home = tempdir().unwrap();
    let store = Arc::new(Store::open(home.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    // 1. Finding A: Same-version `v2` fork — `run_assertions` with `asset_id` MUST update Head `v2`
    // (`pub_v2_head`) rather than an earlier non-head `v2` entry (`pub_v2_loser`)!
    let (st_m, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "materialize",
            "slug": "same_ver_assert",
            "sql": "SELECT 1 AS k"
        })),
        &[],
    )
    .await;
    assert_eq!(st_m, StatusCode::OK);
    let cryst_uri = "dataset://crystallized/same_ver_assert";
    let base_ast = store.get_asset_by_uri(cryst_uri).unwrap().unwrap();
    assert!(
        base_ast.provenance.get("recipe_uri").is_none(),
        "Finding C: null recipe_uri must not be stored on initial crystallized insert: {}",
        base_ast.provenance
    );
    let pq_a = kernel_data::ingest_tabular_bytes_to_parquet(b"k\n10\n", Some("csv"), 10_000, 10_000)
        .await
        .unwrap();
    let pq_b = kernel_data::ingest_tabular_bytes_to_parquet(b"k\n20\nk2\n", Some("csv"), 10_000, 10_000)
        .await
        .unwrap();
    let h_a = store.write_managed_blob(&pq_a.parquet_bytes).unwrap();
    let h_b = store.write_managed_blob(&pq_b.parquet_bytes).unwrap();
    let base_pid = extract_head_publication_id(&base_ast.provenance).unwrap();
    let now_ms = chrono::Utc::now().timestamp_millis() + 10_000;
    let mut op_v2_loser = make_fork_op_from_asset(
        &base_ast, "op_sv_a", "rep_a", now_ms + 10, "pub_v2_loser", &base_pid, "v2", &h_a, "", 1,
    );
    let mut op_v2_head = make_fork_op_from_asset(
        &base_ast, "op_sv_b", "rep_b", now_ms + 20, "pub_v2_head", &base_pid, "v2", &h_b, "", 2,
    );
    for op in [&mut op_v2_loser, &mut op_v2_head] {
        if let OpPayload::AssetUpsert {
            ref mut verification_status,
            ref mut provenance,
            ..
        } = op.payload
        {
            *verification_status = "draft".into();
            if let Some(last) = provenance["versions"].as_array_mut().and_then(|a| a.last_mut()) {
                last["verification_status"] = json!("draft");
            }
            if let Some(m) = provenance.as_object_mut() {
                m.remove("assertions");
            }
        }
    }
    ingest_envelopes(&store, 1, "rep_a", &[op_v2_loser]);
    ingest_envelopes(&store, 1, "rep_b", &[op_v2_head]);

    let forked = store.get_asset_by_uri(cryst_uri).unwrap().unwrap();
    assert_eq!(
        extract_head_publication_id(&forked.provenance).as_deref(),
        Some("pub_v2_head")
    );
    let (st_as, as_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "run_assertions",
            "target_table": "same_ver_assert",
            "asset_id": forked.id,
            "assertions": [{ "type": "min_rows", "value": 1 }]
        })),
        &[],
    )
    .await;
    assert_eq!(st_as, StatusCode::OK, "as_resp={as_resp}");
    let after_as = store.get_asset_by_uri(cryst_uri).unwrap().unwrap();
    let vers = after_as.provenance["versions"].as_array().unwrap();
    let loser_e = vers.iter().find(|v| v["publication_id"] == json!("pub_v2_loser")).unwrap();
    let head_e = vers.iter().find(|v| v["publication_id"] == json!("pub_v2_head")).unwrap();
    assert_eq!(head_e["verification_status"], json!("verified"));
    assert_eq!(head_e["assertions"]["total"], json!(1));
    assert_eq!(loser_e["verification_status"], json!("draft"));
    assert!(
        loser_e.get("assertions").is_none(),
        "non-head v2 entry MUST NOT steal assertion evidence: {loser_e}"
    );

    // 2. Finding B: View resolver MUST check publication format (`eff_kind`) rather than row `asset.kind`:
    // (a) Parquet Head + pinned `@json_pid` -> rejected with UNSUPPORTED_INPUT_KIND
    // (b) JSON Head + pinned `@pq_pid` -> succeeds and queries Parquet rows!
    let mix_uri = "data://shared/demo-lab/view_mix_pub_kind";
    let (st_p1, p1_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": mix_uri,
            "content": "id,score\n1,42\n",
            "format": "csv"
        })),
        &[],
    )
    .await;
    assert_eq!(st_p1, StatusCode::OK, "p1_resp={p1_resp}");
    let pq_pid = p1_resp["publication_id"].as_str().unwrap().to_string();
    let mix_ast = store.get_asset_by_uri(mix_uri).unwrap().unwrap();
    let js_hash = store.write_managed_blob(br#"{"not":"parquet"}"#).unwrap();
    let mut op_js_branch = make_fork_op_from_asset(
        &mix_ast, "op_vm_js", "rep_b", now_ms - 5_000, "pub_vm_js", "", "v1", &js_hash, "", 1,
    );
    if let OpPayload::AssetUpsert { ref mut kind, ref mut mime_type, ref mut provenance, .. } = op_js_branch.payload {
        *kind = "structured_json".into();
        *mime_type = "application/json".into();
        provenance["sql_table"] = Value::Null;
        if let Some(last) = provenance["versions"].as_array_mut().and_then(|a| a.last_mut()) {
            last["kind"] = json!("structured_json");
            last["mime_type"] = json!("application/json");
        }
    }
    ingest_envelopes(&store, 2, "rep_b", &[op_js_branch]);

    // Check view pinning `@pub_vm_js` on Parquet Head -> MUST reject with UNSUPPORTED_INPUT_KIND!
    let bad_view_spec = serde_json::to_string(&json!({
        "schema_v": 1,
        "title": "Bad Pinned JSON",
        "inputs": { "t": format!("{mix_uri}@pub_vm_js") },
        "queries": { "main": { "sql": "SELECT id, score FROM t", "base_coverage": { "input": "t" } } },
        "blocks": [
            { "id": "b1", "type": "data_table", "query": "main", "row_key": "id",
              "columns": [{ "key": "id", "label": "ID" }, { "key": "score", "label": "Score" }] }
        ]
    }))
    .unwrap();
    let (st_bad_v, bad_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "check",
            "target": "@shared/demo-lab/bad_pinned_json",
            "content": bad_view_spec
        })),
        &[],
    )
    .await;
    assert_eq!(st_bad_v, StatusCode::UNPROCESSABLE_ENTITY, "bad_v={bad_v}");
    assert!(bad_v.to_string().contains("UNSUPPORTED_INPUT_KIND"), "bad_v={bad_v}");

    // Promote JSON branch to Head, then check view pinning historical Parquet `@{pq_pid}` -> MUST succeed!
    let mix_fork = store.get_asset_by_uri(mix_uri).unwrap().unwrap();
    let (st_pr, pr_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "resolve",
            "target": mix_uri,
            "keep": "pub_vm_js",
            "expected_revision": mix_fork.revision
        })),
        &[],
    )
    .await;
    assert_eq!(st_pr, StatusCode::OK, "pr_resp={pr_resp}");
    let good_view_spec = serde_json::to_string(&json!({
        "schema_v": 1,
        "title": "Pinned Historical Parquet",
        "inputs": { "t": format!("{mix_uri}@{pq_pid}") },
        "queries": { "main": { "sql": "SELECT id, score FROM t", "base_coverage": { "input": "t" } } },
        "blocks": [
            { "id": "b1", "type": "data_table", "query": "main", "row_key": "id",
              "columns": [{ "key": "id", "label": "ID" }, { "key": "score", "label": "Score" }] }
        ]
    }))
    .unwrap();
    let (st_good_v, good_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "check",
            "target": "@shared/demo-lab/good_pinned_pq",
            "content": good_view_spec
        })),
        &[],
    )
    .await;
    assert_eq!(st_good_v, StatusCode::OK, "good_v={good_v}");

    // 3. E2E: `data resolve --keep head` against concurrent `pub_e2e_1` persists exact publication_id
    //    ack so unseen concurrent `pub_e2e_2` still surfaces as conflict!
    let leg_uri = "dataset://crystallized/modern_ack_e2e";
    let (st_lm, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "materialize",
            "slug": "modern_ack_e2e",
            "sql": "SELECT 1 AS k"
        })),
        &[],
    )
    .await;
    assert_eq!(st_lm, StatusCode::OK);
    let lm_ast = store.get_asset_by_uri(leg_uri).unwrap().unwrap();
    let mk_pub_env = |op_id: &str, rep: &str, ms: i64, pid: &str, h: &str| OpEnvelope {
        op_id: op_id.into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(ms, 0, rep),
        replica_id: rep.into(),
        actor: ActorRef::default(),
        scope_id: lm_ast.scope_id.clone(),
        payload: OpPayload::AssetUpsert {
            id: lm_ast.id.clone(),
            uri: lm_ast.uri.clone(),
            title: lm_ast.title.clone(),
            description: String::new(),
            kind: "parquet_dataset".into(),
            storage_mode: "managed".into(),
            source_url: String::new(),
            mount_name: "managed_local".into(),
            remote_prefix: String::new(),
            local_blob_sha256: h.into(),
            mime_type: "application/vnd.apache.parquet".into(),
            byte_size: 64,
            object_count: 1,
            etag: h[..16].to_string(),
            schema: json!({}),
            descriptor: lm_ast.descriptor.clone(),
            current_version: "v1".into(),
            tags: vec![],
            derived_from: vec![],
            provenance: json!({
                "head_publication_id": pid,
                "blake3_hash": h,
                "versions": [{
                    "publication_id": pid,
                    "version": "v1",
                    "kind": "parquet_dataset",
                    "mime_type": "application/vnd.apache.parquet",
                    "blake3": h,
                    "local_blob_sha256": h,
                    "byte_size": 64,
                    "hlc_sort": Hlc::new(ms, 0, rep).sort_key(),
                    "op_id": op_id,
                    "replica_id": rep
                }]
            }),
            verification_status: "verified".into(),
            timestamp: "2026-02-10T10:00:00Z".into(),
        },
    };
    ingest_envelopes(&store, 1, "rep_leg1", &[mk_pub_env("op_le1", "rep_leg1", now_ms - 50_000, "pub_e2e_1", &h_a)]);
    let leg_fork1 = store.get_asset_by_uri(leg_uri).unwrap().unwrap();
    let (st_ack1, ack1_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "resolve",
            "target": leg_uri,
            "keep": "head",
            "expected_revision": leg_fork1.revision
        })),
        &[],
    )
    .await;
    assert_eq!(st_ack1, StatusCode::OK, "ack1_resp={ack1_resp}");
    assert_eq!(ack1_resp["resolved_conflict_ids"], json!(["pub_e2e_1"]));

    // Unseen newer concurrent `pub_e2e_2` arrives -> MUST surface as conflict instead of being swallowed!
    ingest_envelopes(&store, 1, "rep_leg2", &[mk_pub_env("op_le2", "rep_leg2", now_ms - 40_000, "pub_e2e_2", &h_b)]);
    let leg_fork2 = store.get_asset_by_uri(leg_uri).unwrap().unwrap();
    let cbs_leg2 = extract_asset_conflict_branches(&leg_fork2.provenance);
    assert_eq!(cbs_leg2.len(), 1, "unseen concurrent publication MUST surface as conflict");
    assert_eq!(cbs_leg2[0]["publication_id"], json!("pub_e2e_2"));

    // Wave 2C: Unified WritePrecondition — single `data put` & `query materialize` MUST enforce
    // `CreateOnly` (`expected_revision: ""`) and reject conflicting `If-Match` + empty revision!
    let co_uri = "data://shared/demo-lab/wave2c_create_only";
    let (st_co1, co1_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": co_uri,
            "content": "id,val\n1,10\n",
            "format": "csv",
            "expected_revision": ""
        })),
        &[],
    )
    .await;
    assert_eq!(st_co1, StatusCode::OK, "create-only put on new dataset must succeed: {co1_resp}");
    let co1_rev = co1_resp["revision"].as_str().unwrap().to_string();

    let (st_co2, co2_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": co_uri,
            "content": "id,val\n1,20\n",
            "format": "csv",
            "expected_revision": ""
        })),
        &[],
    )
    .await;
    assert_eq!(
        st_co2,
        StatusCode::CONFLICT,
        "create-only put on existing dataset MUST return 409 Conflict (never silently dropped): {co2_resp}"
    );

    let (st_co_bad, co_bad_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": co_uri,
            "content": "id,val\n1,30\n",
            "format": "csv",
            "expected_revision": ""
        })),
        &[("If-Match", co1_rev.as_str())],
    )
    .await;
    assert_eq!(
        st_co_bad,
        StatusCode::BAD_REQUEST,
        "conflicting empty expected_revision + If-Match MUST return 400: {co_bad_resp}"
    );

    // Same unified WritePrecondition on `query materialize`!
    let (st_m1, m1_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "materialize",
            "slug": "wave2c_cryst_create_only",
            "sql": "SELECT 1 AS k",
            "expected_revision": ""
        })),
        &[],
    )
    .await;
    assert_eq!(st_m1, StatusCode::OK, "create-only materialize must succeed: {m1_resp}");
    let m1_rev = m1_resp["revision"].as_str().unwrap().to_string();

    let (st_m2, m2_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "materialize",
            "slug": "wave2c_cryst_create_only",
            "sql": "SELECT 2 AS k",
            "expected_revision": ""
        })),
        &[],
    )
    .await;
    assert_eq!(
        st_m2,
        StatusCode::CONFLICT,
        "create-only materialize on existing crystallized dataset MUST return 409: {m2_resp}"
    );

    let (st_m3, m3_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "materialize",
            "slug": "wave2c_cryst_create_only",
            "sql": "SELECT 3 AS k"
        })),
        &[("If-Match", m1_rev.as_str())],
    )
    .await;
    assert_eq!(st_m3, StatusCode::OK, "materialize with matching If-Match header must succeed: {m3_resp}");

    // P2-06 + P2-07 + S5_05 regression: mutable Head/alias/version selectors return
    // `private, no-store` + `Vary: X-Kernel-Space`, while immutable PublicationId selectors
    // (`subpath=<pq_pid>`) under the promoted JSON Head return `application/vnd.apache.parquet`
    // and `private, max-age=31536000, immutable`.
    let mix_after_promote = store.get_asset_by_uri(mix_uri).unwrap().unwrap();
    assert_eq!(mix_after_promote.mime_type, "application/json");

    // Mutable Head request -> `private, no-store` + `Vary: X-Kernel-Space` + JSON MIME
    let head_req = axum::http::Request::builder()
        .method(Method::GET)
        .uri(format!("/api/v1/assets/{}/content?preview=1", mix_after_promote.id))
        .body(axum::body::Body::empty())
        .unwrap();
    let head_resp = tower::ServiceExt::oneshot(app.clone(), head_req).await.unwrap();
    assert_eq!(head_resp.status(), StatusCode::OK);
    assert_eq!(head_resp.headers()["cache-control"], "private, no-store");
    assert_eq!(head_resp.headers()["vary"], "X-Kernel-Space");
    assert_eq!(head_resp.headers()["content-type"], "application/json");

    // S5_05 regression: mutable alias (`?subpath=latest`, `?subpath=head`) and version label
    // (`?subpath=v1`) selectors MUST NOT receive `immutable` caching.
    for mutable_sel in ["latest", "head", "v1"] {
        let alias_req = axum::http::Request::builder()
            .method(Method::GET)
            .uri(format!(
                "/api/v1/assets/{}/content?subpath={mutable_sel}",
                mix_after_promote.id
            ))
            .body(axum::body::Body::empty())
            .unwrap();
        let alias_resp = tower::ServiceExt::oneshot(app.clone(), alias_req).await.unwrap();
        assert_eq!(
            alias_resp.status(),
            StatusCode::OK,
            "selector {mutable_sel} must succeed"
        );
        assert_eq!(
            alias_resp.headers()["cache-control"],
            "private, no-store",
            "mutable selector {mutable_sel} must never be cached as immutable"
        );
        assert_eq!(alias_resp.headers()["vary"], "X-Kernel-Space");
    }

    // Historical Parquet download under JSON Head -> Parquet MIME + immutable cache + Vary
    let hist_req = axum::http::Request::builder()
        .method(Method::GET)
        .uri(format!(
            "/api/v1/assets/{}/content?subpath={pq_pid}",
            mix_after_promote.id
        ))
        .body(axum::body::Body::empty())
        .unwrap();
    let hist_resp = tower::ServiceExt::oneshot(app.clone(), hist_req).await.unwrap();
    assert_eq!(hist_resp.status(), StatusCode::OK);
    assert_eq!(
        hist_resp.headers()["cache-control"],
        "private, max-age=31536000, immutable"
    );
    assert_eq!(hist_resp.headers()["vary"], "X-Kernel-Space");
    assert_eq!(
        hist_resp.headers()["content-type"],
        "application/vnd.apache.parquet"
    );

    // Zero-allowlist CAS regression: `save_recipe` MUST enforce `expected_revision` (409 on stale revision)
    let rcp_uri = "recipe://demo-lab/cas_guard";
    let (st_r1, r1) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "save_recipe",
            "uri": rcp_uri,
            "title": "CAS Recipe",
            "body": "SELECT 1 AS a",
            "expected_revision": ""
        })),
        &[],
    )
    .await;
    assert_eq!(st_r1, StatusCode::OK, "r1={r1}");
    assert_eq!(r1["version"], json!(1));

    let (st_r_conflict, r_conf) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "save_recipe",
            "uri": rcp_uri,
            "title": "CAS Recipe Stale",
            "body": "SELECT 2 AS a",
            "expected_revision": "stale_rev_does_not_match"
        })),
        &[],
    )
    .await;
    assert_eq!(
        st_r_conflict,
        StatusCode::CONFLICT,
        "stale expected_revision on save_recipe must return 409: {r_conf}"
    );

    // P1-01 regression: Historical dataset assertion (service_metrics_v1 with 60 rows) MUST NOT
    // certify the failing current HEAD (v2 with 1 row) or overwrite top-level verification_status!
    let p101_uri = "data://shared/demo-lab/p101_metrics";
    let mut csv_v1 = String::from("id,p99_ms\n");
    for i in 1..=60 {
        csv_v1.push_str(&format!("{i},20\n"));
    }
    let (st_v1, v1_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": p101_uri,
            "content": csv_v1,
            "format": "csv"
        })),
        &[],
    )
    .await;
    assert_eq!(st_v1, StatusCode::OK, "v1={v1_resp}");
    let v1_pid = v1_resp["publication_id"].as_str().unwrap().to_string();

    let (st_v2, v2_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": p101_uri,
            "content": "id,p99_ms\n1,99\n",
            "format": "csv"
        })),
        &[],
    )
    .await;
    assert_eq!(st_v2, StatusCode::OK, "v2={v2_resp}");
    let v2_pid = v2_resp["publication_id"].as_str().unwrap().to_string();
    let ast_before = store.get_asset_by_uri(p101_uri).unwrap().unwrap();

    // Fail assertion on current HEAD v2 (1 row < 50) -> HEAD v2 becomes `failed`.
    assert_eq!(v1_resp["sql_table"], json!("shared_demo_lab_p101_metrics"));
    let (st_v2_fail, v2_fail_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "run_assertions",
            "target_table": "shared_demo_lab_p101_metrics",
            "asset_id": ast_before.id,
            "assertions": [{ "type": "min_rows", "value": 50 }]
        })),
        &[],
    )
    .await;
    assert_eq!(st_v2_fail, StatusCode::OK, "v2_fail={v2_fail_resp}");
    assert_eq!(v2_fail_resp["ok"], json!(false));
    let ast_v2_failed = store.get_asset_by_uri(p101_uri).unwrap().unwrap();
    assert_eq!(ast_v2_failed.verification_status, "failed");

    // Passing assertion on historical v1 (60 rows >= 50) MUST certify ONLY v1 and MUST NOT
    // flip failing HEAD v2 back to `verified`!
    let (st_hist, hist_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "run_assertions",
            "target_table": "shared_demo_lab_p101_metrics_v1",
            "asset_id": ast_before.id,
            "assertions": [{ "type": "min_rows", "value": 50 }]
        })),
        &[],
    )
    .await;
    assert_eq!(st_hist, StatusCode::OK, "hist_resp={hist_resp}");
    assert_eq!(hist_resp["ok"], json!(true));

    let ast_after = store.get_asset_by_uri(p101_uri).unwrap().unwrap();
    assert_eq!(
        ast_after.verification_status, "failed",
        "P1-01: passing assertion on historical v1 MUST NOT certify failing HEAD v2!"
    );
    let vers = ast_after.provenance["versions"].as_array().unwrap();
    let e_v1 = vers.iter().find(|v| v["publication_id"] == json!(v1_pid)).unwrap();
    let e_v2 = vers.iter().find(|v| v["publication_id"] == json!(v2_pid)).unwrap();
    assert_eq!(e_v1["verification_status"], json!("verified"), "historical v1 entry receives verified");
    assert_eq!(e_v2["verification_status"], json!("failed"), "HEAD v2 entry MUST remain failed");
    assert_eq!(
        e_v2["assertions"]["passed"], json!(false),
        "HEAD v2 entry MUST keep its failed assertion evidence: {e_v2}"
    );

    // P1-01 (Hole 1): A `sql_scalar_assert` querying historical `v1` (or a constant `SELECT 100`)
    // MUST NOT certify HEAD `v2` when `asset_id` is supplied!
    for bad_sql in [
        "SELECT COUNT(*) FROM shared_demo_lab_p101_metrics_v1",
        "SELECT 100",
    ] {
        let (st_bad, bad_resp) = call_json(
            &app,
            Method::POST,
            "/api/v1/query",
            Some(json!({
                "action": "run_assertions",
                "target_table": "shared_demo_lab_p101_metrics",
                "asset_id": ast_before.id,
                "assertions": [{
                    "type": "sql_scalar_assert",
                    "sql": bad_sql,
                    "op": ">=",
                    "value": 50
                }]
            })),
            &[],
        )
        .await;
        assert_eq!(
            st_bad,
            StatusCode::BAD_REQUEST,
            "P1-01: cross-table/constant certifying sql_scalar_assert ({bad_sql}) must return 400: {bad_resp}"
        );
    }
    let ast_still_failed = store.get_asset_by_uri(p101_uri).unwrap().unwrap();
    assert_eq!(
        ast_still_failed.verification_status, "failed",
        "HEAD v2 MUST remain failed after rejected cross-table sql_scalar_assert"
    );

    // Valid CTE sql_scalar_assert referencing ONLY HEAD evaluates HEAD accurately (1 < 50 -> failed)
    let (st_cte, cte_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "run_assertions",
            "target_table": "shared_demo_lab_p101_metrics",
            "asset_id": ast_before.id,
            "assertions": [{
                "type": "sql_scalar_assert",
                "sql": "WITH head_rows AS (SELECT * FROM shared_demo_lab_p101_metrics) SELECT COUNT(*) FROM head_rows",
                "op": ">=",
                "value": 50
            }]
        })),
        &[],
    )
    .await;
    assert_eq!(st_cte, StatusCode::OK, "valid single-target CTE assertion must run: {cte_resp}");
    assert_eq!(cte_resp["ok"], json!(false));
}
