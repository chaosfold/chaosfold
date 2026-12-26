use http::{Method, StatusCode};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;
use crate::skill_and_data_cov::call_json;

#[tokio::test]
async fn high_roi_view_ws_gate_disable_red_flip_ratchet_and_l3_table_cache_hit() {
    let home = tempdir().unwrap();
    let dp_dir = tempdir().unwrap();
    fs::write(
        home.path().join("config.toml"),
        format!(
            "[mounts.m_fs]\nbackend = \"fs\"\n\n[data_plane]\nmode = \"opendal\"\nmount_name = \"m_fs\"\nroot = {:?}\nsync_tables = true\nencrypt_tables = false\n",
            dp_dir.path().to_string_lossy()
        ),
    )
    .unwrap();

    let store = Arc::new(Store::open(home.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    // 1. Active `@ws/*` view MUST be enforced by `data put-batch` pre-commit gate!
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "create", "slug": "gate-ws", "title": "Gate WS" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let csv_ok = "k,v\na,10\nb,20\n";
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/metrics",
            "workstream": "gate-ws",
            "format": "csv",
            "content": csv_ok
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let ws_view_spec = json!({
        "schema_v": 1,
        "mount": "ws",
        "title": "WS Metrics Board",
        "inputs": { "m": "@ws/metrics" },
        "queries": {
            "main": {
                "sql": "SELECT k, v FROM m",
                "assertions": [
                    { "id": "min_two", "label": "At least 2 rows", "severity": "error", "rule": { "type": "min_rows", "value": 2 } }
                ]
            }
        },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    });
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/metrics_board",
            "workstream": "gate-ws",
            "content": ws_view_spec.to_string()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Also verify legacy `view://ws/<slug>/<name>` records lacking `provenance.workstream_slug`
    // fall back to parsing `<slug>` from the URI during `view check` / pre-commit gate!
    store
        .commit_ops(
            kernel_core::ops::ActorRef::default(),
            Some("personal"),
            vec![kernel_core::ops::OpPayload::RecipeUpsert {
                id: "rcp_legacy_ws_fallback".into(),
                uri: "view://ws/gate-ws/legacy_board".into(),
                title: "Legacy WS Board".into(),
                description: String::new(),
                tier: "view_v1".into(),
                version: 1,
                body: ws_view_spec.to_string(),
                input_assets: vec!["data://ws/gate-ws/metrics".into()],
                output_asset: String::new(),
                assertions: json!([]),
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: "2026-02-12T00:00:00Z".into(),
            }],
        )
        .unwrap();
    let (st, leg_chk) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "check", "target": "view://ws/gate-ws/legacy_board" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "legacy ws view fallback check failed: {}", leg_chk);

    // Pushing 1 row to `@ws/metrics` breaks `@ws/metrics_board`'s `min_rows: 2` assertion -> MUST return 422!
    let (st, gate_err) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/metrics",
            "workstream": "gate-ws",
            "format": "csv",
            "content": "k,v\na,10\n"
        })),
        &[],
    )
    .await;
    assert_eq!(
        st,
        StatusCode::UNPROCESSABLE_ENTITY,
        "@ws/* view must block breaking data put: {}",
        gate_err
    );

    // 2. Disabled view MUST preserve assertion ratchet on subsequent `view put`!
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "disable", "target": "@ws/metrics_board", "workstream": "gate-ws" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let weakened_spec = json!({
        "schema_v": 1,
        "mount": "ws",
        "title": "WS Metrics Board",
        "inputs": { "m": "@ws/metrics" },
        "queries": {
            "main": {
                "sql": "SELECT k, v FROM m WHERE k = 'a'",
                "assertions": []
            }
        },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    });
    let (st, ratchet_err) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/metrics_board",
            "workstream": "gate-ws",
            "content": weakened_spec.to_string()
        })),
        &[],
    )
    .await;
    assert_eq!(
        st,
        StatusCode::UNPROCESSABLE_ENTITY,
        "disabled view must still enforce assertion ratchet: {}",
        ratchet_err
    );
    assert!(
        ratchet_err.to_string().contains("ASSERTION_RATCHET_BLOCKED"),
        "expected ASSERTION_RATCHET_BLOCKED: {}",
        ratchet_err
    );

    // Re-enable, disable the underlying dataset so the view becomes red,
    // and verify `view disable` is REJECTED with 422 VIEW_CURRENTLY_FAILING (Red-Flip Ban)!
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "enable", "target": "@ws/metrics_board", "workstream": "gate-ws" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "disable", "uri": "data://ws/gate-ws/metrics" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, dis_red) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "disable", "target": "@ws/metrics_board", "workstream": "gate-ws" })),
        &[],
    )
    .await;
    assert_eq!(
        st,
        StatusCode::UNPROCESSABLE_ENTITY,
        "failing red view must reject disable from CLI: {}",
        dis_red
    );
    assert_eq!(dis_red["code"], "VIEW_CURRENTLY_FAILING");

    // P2-04: Re-enable dataset -> disable green view -> disable dataset again -> `enable` MUST
    // re-execute assertions and reject with 422 VIEW_CURRENTLY_FAILING (never mark red view verified)!
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "enable", "uri": "data://ws/gate-ws/metrics" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "disable", "target": "@ws/metrics_board", "workstream": "gate-ws" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "disable", "uri": "data://ws/gate-ws/metrics" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, en_red) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "enable", "target": "@ws/metrics_board", "workstream": "gate-ws" })),
        &[],
    )
    .await;
    assert_eq!(
        st,
        StatusCode::UNPROCESSABLE_ENTITY,
        "P2-04: enabling a disabled view whose assertions fail must return 422: {}",
        en_red
    );
    assert_eq!(en_red["code"], "VIEW_CURRENTLY_FAILING");
    assert_eq!(
        store
            .get_recipe_by_id_or_uri("view://ws/gate-ws/metrics_board")
            .unwrap()
            .unwrap()
            .verification_status,
        "disabled"
    );

    // 3. `data put --pk` merge ingestion failure (e.g. > max rows or schema error) returns HTTP 400 instead of panicking!
    let (st_put1, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/pk_err_tbl",
            "workstream": "gate-ws",
            "format": "json",
            "pk": ["id"],
            "content": "[{\"id\":1,\"val\":10}]"
        })),
        &[],
    )
    .await;
    assert_eq!(st_put1, StatusCode::OK);

    // Send incompatible nested-object/mixed-type PK merge payload that fails Parquet Arrow schema inference
    let (st_put_bad, bad_body) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/pk_err_tbl",
            "workstream": "gate-ws",
            "format": "json",
            "pk": ["id"],
            "content": "[{\"id\":2,\"val\":{\"nested\":\"incompatible\"}}]"
        })),
        &[],
    )
    .await;
    assert_eq!(
        st_put_bad,
        StatusCode::BAD_REQUEST,
        "incompatible --pk merge must return 400 Bad Request, got: {bad_body}"
    );
    assert!(!bad_body["error"].as_str().unwrap_or("").is_empty());
}

#[tokio::test]
async fn data_pk_guards_view_put_lock_and_io_500_propagation() {
    let home = tempdir().unwrap();
    let store = Arc::new(Store::open(home.path()).unwrap());
    let state = AppState::new(Arc::clone(&store), 0).unwrap();
    let app = build_router(state.clone(), false);

    // 1. data put colliding with a registered CSV asset allocates distinct catalog table name
    let ext_csv = home.path().join("shared_ops_svc_rollout.csv");
    fs::write(&ext_csv, "svc,val\nfrom_csv,10\n").unwrap();
    let (st_reg, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({
            "source_url": format!("file://{}", ext_csv.display()),
            "title": "shared_ops_svc_rollout"
        })),
        &[],
    )
    .await;
    assert_eq!(st_reg, StatusCode::OK);

    let (st_put_col, put_col) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/svc_rollout",
            "format": "csv",
            "content": "svc,val\nfrom_data_put,42\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st_put_col, StatusCode::OK);
    assert_eq!(put_col["sql_table"], "shared_ops_svc_rollout_2");
    assert_eq!(
        put_col["access_recipe"],
        "SELECT * FROM shared_ops_svc_rollout_2 LIMIT 50"
    );
    let (st_q_col, q_col) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "query_sql", "sql": put_col["access_recipe"] })),
        &[],
    )
    .await;
    assert_eq!(st_q_col, StatusCode::OK);
    assert_eq!(q_col["rows"][0]["svc"], "from_data_put");

    // 2. Existing Parquet with NULL PK or duplicate PK MUST fail closed on subsequent `--pk` merge
    let (st_dup, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/dup_pk_tbl",
            "format": "csv",
            "content": "service,p99_ms\napi,10.0\napi,20.0\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st_dup, StatusCode::OK);
    let (st_dup_merge, dup_err) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/dup_pk_tbl",
            "format": "csv",
            "pk": ["service"],
            "content": "service,p99_ms\napi,30.0\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st_dup_merge, StatusCode::BAD_REQUEST, "dup PK must reject: {dup_err}");
    assert!(dup_err["error"].as_str().unwrap().contains("duplicate --pk key"));

    let (st_null, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/null_pk_tbl",
            "format": "jsonl",
            "content": "{\"service\":\"api\",\"p99_ms\":10.0}\n{\"service\":null,\"p99_ms\":20.0}\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st_null, StatusCode::OK);
    let (st_null_merge, null_err) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/null_pk_tbl",
            "format": "jsonl",
            "pk": ["service"],
            "content": "{\"service\":\"api\",\"p99_ms\":30.0}\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st_null_merge, StatusCode::BAD_REQUEST, "null PK must reject: {null_err}");
    assert!(null_err["error"].as_str().unwrap().contains("non-null --pk column"));

    // 3. `--pk` rejects incoming nested JSONL values AND existing nested Parquet columns
    let (st_inc_nest, inc_nest_err) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/nested_inc_tbl",
            "format": "jsonl",
            "pk": ["service"],
            "content": "{\"service\":\"api\",\"tags\":[\"a\",\"b\"]}\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st_inc_nest, StatusCode::BAD_REQUEST);
    assert!(inc_nest_err["error"].as_str().unwrap().contains("only supports scalar columns"));

    let (st_ex_nest, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/nested_existing_tbl",
            "format": "jsonl",
            "content": "{\"service\":\"api\",\"tags\":[\"a\",\"b\"]}\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st_ex_nest, StatusCode::OK);
    let (st_ex_nest_pk, ex_nest_err) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/nested_existing_tbl",
            "format": "jsonl",
            "pk": ["service"],
            "content": "{\"service\":\"api\"}\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st_ex_nest_pk, StatusCode::BAD_REQUEST);
    assert!(ex_nest_err["error"].as_str().unwrap().contains("only supports scalar columns"));

    // Scalar column type mismatch during merged JSONL -> Parquet re-ingest returns 400 cleanly
    let (st_type_a, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/type_conflict_pk",
            "format": "jsonl",
            "pk": ["service"],
            "content": "{\"service\":\"api\",\"val\":10}\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st_type_a, StatusCode::OK);
    let (st_type_b, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/type_conflict_pk",
            "format": "jsonl",
            "pk": ["service"],
            "content": "{\"service\":\"edge\",\"val\":\"not_a_number\"}\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st_type_b, StatusCode::BAD_REQUEST);

    // 4. `view put` serializes on `state.data_put_lock` so it waits for an in-flight data write
    let view_spec_str = json!({
        "schema_v": 1,
        "mount": "nav",
        "category": "Operations/Reliability",
        "title": "Rollout View",
        "inputs": { "r": "data://shared/ops/svc_rollout" },
        "queries": { "main": { "sql": "SELECT svc, val FROM r" } },
        "blocks": [
            { "id": "b1", "type": "chart", "query": "main", "chart_type": "bar", "x_field": "svc", "y_field": "val" }
        ]
    })
    .to_string();
    let hold_guard = state.data_put_lock.lock().await;
    let view_app = app.clone();
    let view_task = tokio::spawn(async move {
        call_json(
            &view_app,
            Method::POST,
            "/api/v1/views/manage",
            Some(json!({
                "action": "put",
                "target": "@shared/ops/rollout_view",
                "content": view_spec_str
            })),
            &[],
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    assert!(!view_task.is_finished(), "view put MUST wait while data_put_lock is held");
    drop(hold_guard);
    let (st_vp, vp_v) = view_task.await.unwrap();
    assert_eq!(st_vp, StatusCode::OK, "view put failed after lock release: {vp_v}");

    // 5. Managed blob IO failure & Control Plane WAL commit failure MUST return 500 (never panic!)
    let blobs_dir = store.data_store_dir().join("blobs");
    let blobs_backup = home.path().join("blobs_backup");
    fs::rename(&blobs_dir, &blobs_backup).unwrap();
    fs::write(&blobs_dir, b"file-blocks-blobs-dir").unwrap();
    let (st_blob_err, blob_err_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/io_fail_blob",
            "format": "csv",
            "content": "service,p99_ms\napi,12.0\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st_blob_err, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(blob_err_v["error"].as_str().unwrap().contains("write managed blob failed"));
    fs::remove_file(&blobs_dir).unwrap();
    fs::rename(&blobs_backup, &blobs_dir).unwrap();

    let wal_path = store.store_dir().join("ops").join("current.wal");
    let _ = fs::remove_file(&wal_path);
    fs::create_dir_all(&wal_path).unwrap();
    let (st_wal_err, wal_err_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/io_fail_wal",
            "format": "csv",
            "content": "service,p99_ms\napi,12.0\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st_wal_err, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(wal_err_v["error"].as_str().unwrap().contains("commit data put ops failed"));
}
