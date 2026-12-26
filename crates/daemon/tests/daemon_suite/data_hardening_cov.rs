use http::{Method, StatusCode};
use kernel_core::models::now_utc_rfc3339;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_daemon::data_handlers::parse_data_uri;
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use tempfile::tempdir;
use crate::skill_and_data_cov::call_json;

#[tokio::test]
async fn data_hardening_concurrency_fail_closed_sql_isolation_and_prefix_ls() {
    let home = tempdir().unwrap();
    let store = Arc::new(Store::open(home.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    // 1. Long workstream slug SQL table name hashing (> 56 chars) + catalog table collision dedup
    let long_ws = "very-long-workstream-slug-with-distinct-suffix-alpha-001";
    let long_parsed = parse_data_uri("@ws/detailed_metrics_output", Some(long_ws)).unwrap();
    assert!(long_parsed.default_sql_table.len() <= 56);
    let taken_csv = home.path().join("shared_ops_taken_tbl.csv");
    fs::write(&taken_csv, "k\na\n").unwrap();
    let (st_reg_taken, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({
            "source_url": format!("file://{}", taken_csv.display()),
            "title": "shared_ops_taken_tbl"
        })),
        &[],
    )
    .await;
    assert_eq!(st_reg_taken, StatusCode::OK);

    // Create two workstreams sharing the same first token (`order-east`, `order-west`)
    for slug in ["order-east", "order-west"] {
        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/workstreams/manage",
            Some(json!({ "action": "create", "slug": slug, "goal": slug })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }

    // Put `sales` in both workstreams -> distinct stable SQL table names & recipes even after updates!
    let (st, east_v1) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "workstream": "order-east",
            "target": "@ws/sales",
            "content": "id,val\n1,11\n",
            "format": "csv"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(east_v1["sql_table"], "ws_order_east_sales");

    let (st, west_v1) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "workstream": "order-west",
            "target": "@ws/sales",
            "content": "id,val\n1,22\n",
            "format": "csv"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(west_v1["sql_table"], "ws_order_west_sales");

    // Update order-east to 33 and verify order-west's recipe STILL reads 22
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "workstream": "order-east",
            "target": "@ws/sales",
            "content": "id,val\n1,33\n",
            "format": "csv"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, west_q) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "query_sql", "sql": "SELECT val FROM ws_order_west_sales" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(west_q["rows"][0]["val"], 22);

    // SQLite table name collision deduplicates cleanly (`shared_ops_taken_tbl` -> `_2`)
    let (st, dedup_put) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/taken_tbl",
            "content": "k,v\na,1\n",
            "format": "csv"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dedup_put["sql_table"], "shared_ops_taken_tbl_2");

    // 2. Concurrent `--pk` upserts serialize cleanly without losing either writer (#1)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/concurrent_ledger",
            "pk": ["id"],
            "content": "{\"id\":0,\"src\":\"seed\"}\n",
            "format": "jsonl"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let req_a = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/concurrent_ledger",
            "pk": ["id"],
            "content": "{\"id\":1,\"src\":\"writer_a\"}\n",
            "format": "jsonl"
        })),
        &[],
    );
    let req_b = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/concurrent_ledger",
            "pk": ["id"],
            "content": "{\"id\":2,\"src\":\"writer_b\"}\n",
            "format": "jsonl"
        })),
        &[],
    );
    let ((st_a, res_a), (st_b, res_b)) = tokio::join!(req_a, req_b);
    assert_eq!(st_a, StatusCode::OK, "writer A failed: {}", res_a);
    assert_eq!(st_b, StatusCode::OK, "writer B failed: {}", res_b);
    let (st, head_conc) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "head", "target": "@shared/ops/concurrent_ledger", "limit": 20 })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(head_conc["total_rows"], 3, "concurrent upsert lost a row: {}", head_conc);

    // 3. Large HashMap `--pk` merge (400 existing + 400 incoming with updates + inserts + new col) (#16)
    let mut bulk_v1 = String::new();
    for i in 0..400 {
        bulk_v1.push_str(&format!("{{\"id\":{},\"v\":{}}}\n", i, i));
    }
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/bulk_ledger",
            "pk": ["id"],
            "content": bulk_v1,
            "format": "jsonl"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let mut bulk_v2 = String::new();
    for i in 200..600 {
        bulk_v2.push_str(&format!("{{\"id\":{},\"v\":{},\"tag\":\"u\"}}\n", i, i * 10));
    }
    let (st, bulk_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/bulk_ledger",
            "pk": ["id"],
            "content": bulk_v2,
            "format": "jsonl"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(bulk_res["row_count"], 600);

    // 4. Materialized `data get` file is an isolated read-only copy (different inode from managed blob) (#7)
    let (st, got_bulk) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "get", "target": "@shared/ops/bulk_ledger" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let staged_path = PathBuf::from(got_bulk["local_path"].as_str().unwrap());
    let bulk_ast = store
        .get_asset("data://shared/ops/bulk_ledger")
        .unwrap()
        .unwrap();
    let blob_path = store.managed_blob_path(&bulk_ast.local_blob_sha256);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let staged_meta = fs::metadata(&staged_path).unwrap();
        let blob_meta = fs::metadata(&blob_path).unwrap();
        assert_ne!(
            staged_meta.ino(),
            blob_meta.ino(),
            "staged export must not hard-link the authoritative blob"
        );
        assert_eq!(staged_meta.permissions().mode() & 0o222, 0);
        // Even if caller forcibly chmods +w and overwrites staged_path, backing blob stays untouched
        let mut perms = staged_meta.permissions();
        perms.set_mode(0o644);
        fs::set_permissions(&staged_path, perms).unwrap();
        fs::write(&staged_path, b"corrupted-by-external-tool").unwrap();
    }
    let (st, healed_head) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "head", "target": "@shared/ops/bulk_ledger", "limit": 5 })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(healed_head["total_rows"], 600);

    // 5. Fail-closed `--pk` merge when existing blob is missing OR contains undecodable bytes (#2)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/missing_prev_ledger",
            "pk": ["id"],
            "content": "{\"id\":1}\n{\"id\":2}\n",
            "format": "jsonl"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let miss_ast = store
        .get_asset("data://shared/ops/missing_prev_ledger")
        .unwrap()
        .unwrap();
    fs::remove_file(store.managed_blob_path(&miss_ast.local_blob_sha256)).unwrap();
    let (st, err_missing_prev) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/missing_prev_ledger",
            "pk": ["id"],
            "content": "{\"id\":3}\n",
            "format": "jsonl"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "missing prev must abort: {}", err_missing_prev);
    assert_eq!(
        store
            .get_asset("data://shared/ops/missing_prev_ledger")
            .unwrap()
            .unwrap()
            .current_version,
        "v1"
    );

    // Undecodable non-Parquet blob with valid BLAKE3 fails closed with 500 instead of empty merge
    let bogus_bytes = b"not-a-valid-parquet-file";
    let bogus_hash = store.write_managed_blob(bogus_bytes).unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::AssetUpsert {
                id: "ast_bad_pq_merge".into(),
                uri: "data://shared/ops/bad_pq_ledger".into(),
                title: "Bad PQ".into(),
                description: String::new(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: String::new(),
                mount_name: "managed_local".into(),
                remote_prefix: String::new(),
                local_blob_sha256: bogus_hash.clone(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: bogus_bytes.len() as i64,
                object_count: 1,
                etag: bogus_hash.clone(),
                schema: json!({}),
                descriptor: Default::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({
                    "head_publication_id": "pub_bad_pq_1",
                    "latest_blake3": bogus_hash,
                    "versions": [{
                        "publication_id": "pub_bad_pq_1",
                        "version": "v1",
                        "kind": "structured_dataset",
                        "mime_type": "application/vnd.apache.parquet",
                        "blake3": bogus_hash,
                        "local_blob_sha256": bogus_hash
                    }]
                }),
                verification_status: "verified".into(),
                timestamp: now_utc_rfc3339(),
            }],
        )
        .unwrap();
    let (st, err_decode_prev) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/bad_pq_ledger",
            "pk": ["id"],
            "content": "{\"id\":1}\n",
            "format": "jsonl"
        })),
        &[],
    )
    .await;
    assert_eq!(
        st,
        StatusCode::INTERNAL_SERVER_ERROR,
        "corrupt parquet decode must abort: {}",
        err_decode_prev
    );

    // 6. Reject cross-kind overwrite on the same URI (#13)
    let (st, err_pq_to_json) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/concurrent_ledger",
            "format": "json-doc",
            "content": "{\"switched\":true}"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "pq->json must reject: {}", err_pq_to_json);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/state_doc",
            "format": "json-doc",
            "content": "{\"ok\":true}"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, err_json_to_pk) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/state_doc",
            "pk": ["id"],
            "content": "{\"id\":1}\n",
            "format": "jsonl"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "json->pk must reject: {}", err_json_to_pk);

    // 7. Reject nonexistent explicit `workstream` in `put` and `put_batch` (#14)
    let (st, err_bad_ws_put) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "workstream": "does-not-exist",
            "target": "@ws/x",
            "content": "a\n1\n",
            "format": "csv"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "bad ws put: {}", err_bad_ws_put);

    let (st, err_bad_ws_batch) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put_batch",
            "workstream": "order-east",
            "items": [
                {
                    "target": "@ws/valid_item",
                    "content": "a\n1\n",
                    "format": "csv"
                },
                {
                    "target": "@ws/typo_item",
                    "workstream": "order-typo",
                    "content": "a\n2\n",
                    "format": "csv"
                }
            ]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "bad ws batch: {}", err_bad_ws_batch);
    assert!(
        store.get_asset("data://ws/order-east/valid_item").unwrap().is_none(),
        "failed batch must not commit partial items"
    );

    // 8. SQL-level URI prefix pushdown with literal `_` escaping in `data ls` (#11)
    for target in ["@shared/a_b/one", "@shared/axb/two"] {
        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/data/manage",
            Some(json!({
                "action": "put",
                "target": target,
                "content": "x\n1\n",
                "format": "csv"
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }
    let (st, ls_ab) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "ls", "target": "@shared/a_b/" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ls_ab["total"], 1);
    assert_eq!(ls_ab["items"][0]["uri"], "data://shared/a_b/one");

    // 9. Wave 1A same-machine Parquet CAS (`expected_revision`, `expected_version`, `If-Match`, batch 409)
    let (st, cas_v1) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/cas_metrics",
            "content": "service,p99_ms\nSVC-A,10.0\n",
            "format": "csv"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let rev_v1 = cas_v1["revision"].as_str().unwrap().to_string();
    assert!(!rev_v1.is_empty());
    let persisted_v1 = store.get_asset_by_uri("data://shared/ops/cas_metrics").unwrap().unwrap();
    assert_eq!(rev_v1, persisted_v1.revision);

    // Stale expected_revision returns structured 409 Conflict with live head metadata
    let (st, cas_err_rev) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/cas_metrics",
            "expected_revision": "stale_rev_999",
            "content": "service,p99_ms\nSVC-A,11.0\n",
            "format": "csv"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "stale expected_revision must 409: {cas_err_rev}");
    assert_eq!(cas_err_rev["code"], "revision_conflict");
    assert_eq!(cas_err_rev["current_revision"], rev_v1);
    assert_eq!(cas_err_rev["current_version"], "v1");
    assert_eq!(cas_err_rev["uri"], "data://shared/ops/cas_metrics");
    assert_eq!(cas_err_rev["blake3"], persisted_v1.local_blob_sha256);

    // Stale expected_version returns structured 409 Conflict
    let (st, cas_err_ver) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/cas_metrics",
            "expected_version": "v9",
            "content": "service,p99_ms\nSVC-A,12.0\n",
            "format": "csv"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "stale expected_version must 409: {cas_err_ver}");
    assert_eq!(cas_err_ver["current_version"], "v1");

    // Stale If-Match header returns structured 409 Conflict
    let (st, cas_err_hdr) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/cas_metrics",
            "content": "service,p99_ms\nSVC-A,13.0\n",
            "format": "csv"
        })),
        &[("If-Match", "\"stale-etag-rev\"")],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "stale If-Match must 409: {cas_err_hdr}");
    assert_eq!(cas_err_hdr["current_revision"], rev_v1);

    // Matching expected_revision + expected_version advances to v2 with a fresh revision
    let (st, cas_v2) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/cas_metrics",
            "expected_revision": rev_v1,
            "expected_version": "v1",
            "content": "service,p99_ms\nSVC-A,20.0\n",
            "format": "csv"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "matching CAS must succeed: {cas_v2}");
    assert_eq!(cas_v2["version"], "v2");
    assert_ne!(cas_v2["revision"].as_str().unwrap(), rev_v1.as_str());

    // Batch put with one stale expected_revision aborts the entire batch with 409 Conflict
    let (st, batch_cas_err) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put_batch",
            "items": [
                {
                    "target": "@shared/ops/cas_batch_clean",
                    "content": "k\n1\n",
                    "format": "csv"
                },
                {
                    "target": "@shared/ops/cas_metrics",
                    "expected_revision": rev_v1,
                    "content": "service,p99_ms\nSVC-A,30.0\n",
                    "format": "csv"
                }
            ]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "stale batch CAS must 409: {batch_cas_err}");
    assert!(
        store.get_asset_by_uri("data://shared/ops/cas_batch_clean").unwrap().is_none(),
        "409 batch must not commit partial items"
    );

    // P1-09: Conflicting If-Match vs expected_revision, wildcard If-Match, and outer put_batch If-Match -> 400
    let (st_conflict_hdr, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/cas_metrics",
            "expected_revision": cas_v2["revision"],
            "content": "service,p99_ms\nSVC-A,40.0\n",
            "format": "csv"
        })),
        &[("If-Match", "\"different_rev\"")],
    )
    .await;
    assert_eq!(st_conflict_hdr, StatusCode::BAD_REQUEST);

    let (st_wild_hdr, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/cas_metrics",
            "content": "service,p99_ms\nSVC-A,41.0\n",
            "format": "csv"
        })),
        &[("If-Match", "*")],
    )
    .await;
    assert_eq!(st_wild_hdr, StatusCode::BAD_REQUEST);

    let (st_batch_outer_hdr, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put_batch",
            "items": [{
                "target": "@shared/ops/cas_metrics",
                "content": "service,p99_ms\nSVC-A,42.0\n",
                "format": "csv"
            }]
        })),
        &[("If-Match", "\"stale_batch_hdr\"")],
    )
    .await;
    assert_eq!(st_batch_outer_hdr, StatusCode::BAD_REQUEST);
}
