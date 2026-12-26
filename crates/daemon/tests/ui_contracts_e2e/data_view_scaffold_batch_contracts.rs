use axum::http::{Method, StatusCode};
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::fs;
use std::sync::Arc;
use crate::support::call_json;
use kernel_core::models::AssetDescriptor;
use kernel_core::ops::{ActorRef, OpPayload};

pub(crate) async fn run_data_view_scaffold_batch(
    app: &axum::Router,
    store: &Arc<Store>,
    _state: &AppState,
    dir: &tempfile::TempDir,
    cwd_str: &str,
    sid: &str,
    hdrs: &[(&str, &str)],
) {
    // 2. `chaosfold view scaffold`: error paths + single-target + multi-target + direct pipe into `chaosfold view put`
    let json_doc_path = dir.path().join("cfg.json");
    fs::write(&json_doc_path, r#"{"mode":"fast"}"#).unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/cfg_json",
            "path": json_doc_path.to_string_lossy()
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, dis_ds) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/disabled_ds",
            "format": "csv",
            "content": "k,v\nA,1\n",
            "role": "intermediate"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "disable", "asset_id": dis_ds["asset_id"], "reason": "paused" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/restricted/other_proj",
            "scope": "project:other/secret",
            "format": "csv",
            "content": "k,v\nA,1\n",
            "role": "intermediate"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Corrupt local parquet + unhydrated missing blob for scaffold error paths
    let bad_blob_hash = store.write_managed_blob(b"corrupt_parquet_bytes").unwrap();
    let now_ts = kernel_core::models::now_utc_rfc3339();
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::AssetUpsert {
                    id: "ast_corrupt_scaf".into(),
                    uri: "data://shared/ops/corrupt_pq".into(),
                    title: "Corrupt".into(),
                    description: "".into(),
                    kind: "structured_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: "".into(),
                    mount_name: "managed_local".into(),
                    remote_prefix: "".into(),
                    local_blob_sha256: bad_blob_hash.clone(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 21,
                    object_count: 1,
                    etag: "deadbeef".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({
                        "versions": [{
                            "publication_id": "pub_corrupt_scaf_1",
                            "version": "v1",
                            "kind": "structured_dataset",
                            "blake3": bad_blob_hash,
                            "local_blob_sha256": bad_blob_hash
                        }]
                    }),
                    verification_status: "verified".into(),
                    timestamp: now_ts.clone(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_unmat_scaf".into(),
                    uri: "data://shared/ops/unmat_pq".into(),
                    title: "Unmat".into(),
                    description: "".into(),
                    kind: "structured_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: "s3://bkt/x.parquet".into(),
                    mount_name: "s3".into(),
                    remote_prefix: "x.parquet".into(),
                    local_blob_sha256: "".into(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 10,
                    object_count: 1,
                    etag: "deadbeef".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({
                        "versions": [{
                            "publication_id": "pub_unmat_scaf_1",
                            "version": "v1",
                            "kind": "structured_dataset",
                            "object_key": "x.parquet",
                            "source_url": "s3://bkt/x.parquet",
                            "mount_name": "s3"
                        }]
                    }),
                    verification_status: "verified".into(),
                    timestamp: now_ts,
                },
            ],
        )
        .unwrap();

    for (bad_scaf, expected) in [
        (json!({ "action": "scaffold", "mount": "bogus", "targets": ["@ws/bench_summary"] }), StatusCode::BAD_REQUEST),
        (json!({ "action": "scaffold" }), StatusCode::BAD_REQUEST),
        (json!({ "action": "scaffold", "targets": ["http://bad"] }), StatusCode::BAD_REQUEST),
        (json!({ "action": "scaffold", "targets": ["@ws/does_not_exist"] }), StatusCode::NOT_FOUND),
        (json!({ "action": "scaffold", "targets": ["@ws/disabled_ds"] }), StatusCode::CONFLICT),
        (json!({ "action": "scaffold", "targets": ["@ws/cfg_json"] }), StatusCode::BAD_REQUEST),
        (json!({ "action": "scaffold", "targets": ["data://shared/restricted/other_proj"] }), StatusCode::FORBIDDEN),
        (json!({ "action": "scaffold", "targets": ["data://shared/ops/unmat_pq"] }), StatusCode::BAD_REQUEST),
        (json!({ "action": "scaffold", "targets": ["data://shared/ops/corrupt_pq"] }), StatusCode::BAD_REQUEST),
        (json!({ "action": "scaffold", "targets": vec!["@ws/bench_summary"; 9] }), StatusCode::BAD_REQUEST),
    ] {
        let (st, _) = call_json(&app, Method::POST, "/api/v1/views/manage", Some(bad_scaf), hdrs).await;
        assert_eq!(st, expected);
    }

    // Valid single-target fallback (`target` field) -> pipe directly into `view put`
    let (st, scaf_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "scaffold",
            "target": "@ws/bench_summary"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(scaf_resp["mount"], "ws");
    assert_eq!(scaf_resp["suggested_target"], "@ws/bench_summary_view");

    // Explicit `--mount nav` override on a `@ws` dataset resolves `@shared/general/<name>_view`
    let (st, scaf_ws_as_nav) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "scaffold",
            "target": "@ws/bench_summary",
            "mount": "nav"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(scaf_ws_as_nav["mount"], "nav");
    assert_eq!(scaf_ws_as_nav["suggested_target"], "@shared/general/bench_summary_view");

    // Re-write `@ws/bench_summary` to re-arm session tracking, then publish the scaffolded view -> clears tracking!
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/bench_summary",
            "format": "csv",
            "content": "service,p95_ms,error_rate\napi,40.0,0.01\nworker,17.0,0.002\n"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, pub_scaf) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/bench_summary_view",
            "mount": "ws",
            "content": serde_json::to_string(&scaf_resp["spec"]).unwrap()
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(pub_scaf["snapshot"]["passed"], true);

    let (st, ws_after_pub) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "status" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ws_after_pub["unlinked_session_datasets"], json!([]));

    // Also test filter_unlinked_dataset_uris edge cases (missing, disabled, intermediate, shared nav nudge formatting)
    let _ = store.record_session_unlinked_datasets(
        Some(sid),
        None,
        &[
            "data://ws/perf-bench/nonexistent_ds".into(),
            "data://ws/perf-bench/disabled_ds".into(),
            "data://ws/perf-bench/grid_sweep".into(),
            "data://ws/perf-bench/bench_summary".into(),
        ],
    );
    let (st, stop_filtered) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "stop",
            "session_id": sid,
            "cwd": cwd_str,
            "scope_id": "project:acme/bench"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(stop_filtered["reminder"].is_null());

    // Shared state dataset tracked & Stop hook formats `--mount nav` + `chaosfold session ack` clears it
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/standing_tracker",
            "format": "csv",
            "content": "item,val\nX,10\n",
            "role": "state"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, scaf_nav) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "scaffold",
            "targets": ["@shared/ops/standing_tracker"]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(scaf_nav["mount"], "nav");
    assert_eq!(scaf_nav["suggested_target"], "@shared/ops/standing_tracker_view");

    let (st, stop_nav) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "stop",
            "session_id": sid,
            "cwd": cwd_str,
            "scope_id": "project:acme/bench"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(stop_nav["reminder"]
        .as_str()
        .unwrap()
        .contains("chaosfold view scaffold @shared/ops/standing_tracker --mount nav"));

    // 3. Atomic Multi-Table `put_batch` with cross-table conservation invariant!
    for (bad_batch, expected) in [
        (json!({ "action": "put_batch", "items": [] }), StatusCode::BAD_REQUEST),
        (json!({ "action": "put_batch", "items": vec![json!({"target": "@ws/x"}); 33] }), StatusCode::BAD_REQUEST),
        (
            json!({
                "action": "put_batch",
                "items": [
                    { "target": "@ws/dup_t", "format": "csv", "content": "k,v\nA,1\n" },
                    { "target": "@ws/dup_t", "format": "csv", "content": "k,v\nA,2\n" }
                ]
            }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({
                "action": "put_batch",
                "items": [{ "target": "bad://uri", "format": "csv", "content": "k,v\nA,1\n" }]
            }),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let (st, _) = call_json(&app, Method::POST, "/api/v1/data/manage", Some(bad_batch), hdrs).await;
        assert_eq!(st, expected);
    }

    // Initial batch creation of two linked shared tables (unlinked -> emits batch next_hint for `@shared/... --mount nav`)
    let (st, init_batch) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put_batch",
            "items": [
                { "target": "@shared/ops/budget_total", "format": "csv", "content": "bucket,total\ncore,100.0\n", "role": "state" },
                { "target": "@shared/ops/budget_items", "format": "csv", "content": "item_id,bucket,amount\ni1,core,40.0\ni2,core,60.0\n", "role": "state" }
            ]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(init_batch["total"], 2);
    assert!(init_batch["next_hint"]
        .as_str()
        .unwrap()
        .contains("chaosfold view scaffold @shared/ops/budget_total @shared/ops/budget_items --mount nav"));

    // Also test `@ws` batch next_hint
    let (st, ws_batch) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put_batch",
            "items": [
                { "target": "@ws/part_1", "format": "csv", "content": "k,v\nA,1\n" },
                { "target": "@ws/part_2", "format": "csv", "content": "k,v\nB,2\n" }
            ]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(ws_batch["next_hint"]
        .as_str()
        .unwrap()
        .contains("chaosfold view scaffold @ws/part_1 @ws/part_2 --mount ws"));

    // Publish cross-table conservation View: SUM(budget_total.total) == SUM(budget_items.amount)
    let cross_view_spec = json!({
        "schema_v": 1,
        "title": "Budget Reconciliation",
        "mount": "nav",
        "inputs": {
            "t": "data://shared/ops/budget_total",
            "i": "data://shared/ops/budget_items"
        },
        "queries": {
            "reconcile": {
                "sql": "SELECT t.bucket, t.total, SUM(i.amount) AS item_sum, ROUND(t.total - SUM(i.amount), 6) AS diff FROM t JOIN i ON t.bucket = i.bucket GROUP BY t.bucket, t.total",
                "assertions": [
                    { "id": "non_empty", "severity": "error", "rule": { "type": "min_rows", "value": 1 } },
                    { "id": "conservation", "label": "Total equals sum of items", "severity": "error", "rule": { "type": "sql_scalar_assert", "sql": "SELECT COUNT(*) FROM __result WHERE ABS(diff) > 0.001", "op": "==", "value": 0.0 } }
                ]
            }
        },
        "blocks": [
            { "id": "h", "type": "assertion_banner", "query": "reconcile" },
            { "id": "tbl", "type": "data_table", "query": "reconcile", "row_key": "bucket", "columns": [
                { "key": "bucket", "label": "Bucket" },
                { "key": "total", "label": "Total", "format": "number:2" },
                { "key": "item_sum", "label": "Item Sum", "format": "number:2" },
                { "key": "diff", "label": "Diff", "format": "number:2" }
            ]}
        ]
    });
    let (st, cv_put) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/budget_reconcile",
            "content": serde_json::to_string(&cross_view_spec).unwrap()
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cv_put["snapshot"]["passed"], true);

    // Serial single-table update breaks cross-table invariant -> 422 AND recommends `chaosfold data put-batch`!
    let (st, serial_err) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/budget_total",
            "format": "csv",
            "content": "bucket,total\ncore,150.0\n"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(serial_err["code"], "LINKED_VIEW_ASSERTION_REGRESSION");
    assert!(serial_err["fix_hint"]
        .as_str()
        .unwrap()
        .contains("chaosfold data put-batch"));

    // Inconsistent `put_batch` fails atomically (422) and leaves BOTH tables untouched at v1!
    let (st, bad_batch_err) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put_batch",
            "items": [
                { "target": "@shared/ops/budget_total", "format": "csv", "content": "bucket,total\ncore,150.0\n" },
                { "target": "@shared/ops/budget_items", "format": "csv", "content": "item_id,bucket,amount\ni1,core,40.0\ni2,core,90.0\n" }
            ]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(bad_batch_err["code"], "LINKED_VIEW_ASSERTION_REGRESSION");
    assert_eq!(
        store.get_asset("data://shared/ops/budget_total").unwrap().unwrap().current_version,
        "v1"
    );
    assert_eq!(
        store.get_asset("data://shared/ops/budget_items").unwrap().unwrap().current_version,
        "v1"
    );

    // Consistent `put_batch` passes joint pre-commit eslo_target and commits BOTH tables atomically to v2!
    let (st, ok_batch) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put_batch",
            "items": [
                { "target": "@shared/ops/budget_total", "title": "Ops Budget Total", "format": "csv", "content": "bucket,total\ncore,150.0\n" },
                { "target": "@shared/ops/budget_items", "format": "csv", "content": "item_id,bucket,amount\ni1,core,60.0\ni2,core,90.0\n" }
            ]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ok_batch["total"], 2);
    assert_eq!(ok_batch["items"][0]["version"], "v2");
    assert_eq!(ok_batch["items"][1]["version"], "v2");
    assert_eq!(ok_batch["linked_views"][0]["status"], "passed");
    assert!(ok_batch["next_hint"].is_null());

    // Live view check reflects new v2 totals cleanly + replayability parity passes 100%
    let (st, live_chk) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "check", "target": "@shared/ops/budget_reconcile" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(live_chk["ok"], true);
    assert_eq!(live_chk["snapshot"]["queries"]["reconcile"]["rows"][0]["total"], 150.0);
    assert!(store.doctor_verify().unwrap().ok);
}
