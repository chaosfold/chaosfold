use base64::Engine;
use http::{Method, StatusCode};
use kernel_daemon::data_handlers::parse_data_uri;
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;
use crate::skill_and_data_cov::call_json;

#[tokio::test]
async fn cf_data_local_and_remote_evolution_multiversion_sql_and_nudges() {
    // 1. Unit checks on parse_data_uri edge cases
    assert!(parse_data_uri("", Some("ws1")).is_err());
    assert!(parse_data_uri("@ws/sweep", None).is_err());
    assert!(parse_data_uri("@ws/../bad", Some("ws1")).is_err());
    assert!(parse_data_uri("data://ws/only_one_seg", None).is_err());
    assert!(parse_data_uri("data://shared/only_one_seg", None).is_err());
    assert!(parse_data_uri("data://shared///name", None).is_err());
    assert!(parse_data_uri("bare_name", None).is_err());
    assert!(parse_data_uri("legacy://ws/demo/x", None).is_err());
    assert!(parse_data_uri("my sweep@v2", Some("demo-analytics")).is_err());
    assert!(parse_data_uri("@shared/ops/___", None).is_err());
    assert!(parse_data_uri("@shared/ops/αβ", None).is_err());
    assert!(parse_data_uri("@shared/αβ/ledger", None).is_err());
    let p_bare = parse_data_uri("my_sweep@v2", Some("demo-analytics")).unwrap();
    assert_eq!(p_bare.base_uri, "data://ws/demo-analytics/my_sweep");
    assert_eq!(p_bare.version.as_deref(), Some("v2"));
    let p_sh = parse_data_uri("@shared/ops/deploy/calendar", None).unwrap();
    assert_eq!(p_sh.base_uri, "data://shared/ops/deploy/calendar");
    assert_eq!(
        parse_data_uri("data://ws/demo-analytics/my_sweep@v1", None)
            .unwrap()
            .base_uri,
        "data://ws/demo-analytics/my_sweep"
    );
    assert_eq!(
        parse_data_uri("data://shared/ops/deploy/calendar", None)
            .unwrap()
            .base_uri,
        "data://shared/ops/deploy/calendar"
    );

    // 2. Local-First Replica A -> evolves Parquet v1/v2, Ledger Table, JSON Doc, Hook Nudges & Warnings
    let home_a = tempdir().unwrap();
    let repo_dir = tempdir().unwrap();
    let repo_str = std::fs::canonicalize(repo_dir.path())
        .unwrap()
        .to_string_lossy()
        .to_string();
    let store_a = Arc::new(Store::open(home_a.path()).unwrap());
    let state_a = AppState::new(store_a.clone(), 0).unwrap();
    let app_a = build_router(state_a.clone(), false);

    // Register session `ses-data`, then create & bind Workstream `demo-latency`
    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "session_start",
            "session_id": "ses-data",
            "cwd": repo_str
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "demo-latency",
            "title": "Demo Telemetry",
            "goal": "Deployment boundary metrics"
        })),
        &[("X-Session-Id", "ses-data"), ("X-Kernel-Cwd", &repo_str)],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "bind",
            "slug": "demo-latency",
            "cwd": repo_str
        })),
        &[("X-Session-Id", "ses-data"), ("X-Kernel-Cwd", &repo_str)],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Before saving structured data, adding a ref with >=8 numeric pipe-table rows triggers non-blocking `warnings`!
    let big_md_table = concat!(
        "| service | v1 | v2 |\n|---|---|---|\n",
        "| SVC-A | 1.1 | 1.2 |\n| SVC-B | 1.3 | 1.4 |\n| SVC-C | 0.9 | 1.1 |\n| SVC-D | 1.5 | 1.7 |\n",
        "| SVC-E | 2.0 | 2.1 |\n| SVC-F | 1.8 | 1.9 |\n| SVC-G | 0.7 | 0.8 |\n| SVC-H | 1.2 | 1.6 |\n"
    );
    let (st, ref_warn) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "add_ref",
            "slug": "demo-latency",
            "ref_name": "prose-table.md",
            "ref_content": big_md_table
        })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(ref_warn["warnings"][0]
        .as_str()
        .unwrap()
        .contains("chaosfold data put @ws/<name>"));

    // PostToolUse: first ephemeral-only `/tmp/` candidate (persistent & hints empty), then persistent candidate
    store_a
        .record_asset_candidate(&kernel_store::AssetCandidateInput { path: "/tmp/ephemeral_only.csv", kind_hint: "tabular_csv", ext: "csv", byte_size: 256, session_id: "ses-data", cwd: &repo_str, suggested_virtual_path: "" })
        .unwrap();
    let (st, hook_eph_only) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "post_tool_use",
            "session_id": "ses-data",
            "cwd": repo_str,
            "is_read_only": false,
            "touch_kind": "mutation"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(hook_eph_only["inject_context"]
        .as_str()
        .unwrap()
        .contains("chaosfold data put @ws/<name>"));

    store_a
        .record_asset_candidate(&kernel_store::AssetCandidateInput { path: "/tmp/ephemeral_sweep.csv", kind_hint: "tabular_csv", ext: "csv", byte_size: 512, session_id: "ses-data", cwd: &repo_str, suggested_virtual_path: "" })
        .unwrap();
    store_a
        .record_asset_candidate(&kernel_store::AssetCandidateInput { path: "/Users/data/archive.parquet", kind_hint: "parquet", ext: "parquet", byte_size: 4096, session_id: "ses-data", cwd: &repo_str, suggested_virtual_path: "Ops/Raw" })
        .unwrap();
    let (st, hook_pt) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "post_tool_use",
            "session_id": "ses-data",
            "cwd": repo_str,
            "is_read_only": false,
            "touch_kind": "mutation"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ctx_msg = hook_pt["inject_context"].as_str().unwrap();
    assert!(ctx_msg.contains("chaosfold data put @ws/<name> --file <path>"));
    assert!(ctx_msg.contains("chaosfold asset register"));

    // Validation error branches on data_manage
    for (bad_req, code) in [
        (json!({ "action": "unknown" }), StatusCode::BAD_REQUEST),
        (json!({ "action": "put" }), StatusCode::BAD_REQUEST),
        (
            json!({ "action": "put", "target": "bad://uri" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "put", "target": "@ws/x", "note": "AKIAIOSFODNN7EXAMPLE" }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({ "action": "put", "target": "@ws/x" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "put", "target": "@ws/x", "path": "/no/such/file.csv" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "put", "target": "@ws/x", "content_base64": "%%%bad%%%" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "put", "target": "@ws/x", "content": "bad", "format": "json" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "put", "target": "@ws/x", "content": "bad", "format": "json-doc" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "put", "target": "@ws/x", "content": "{\"k\":\"AKIAIOSFODNN7EXAMPLE\"}", "format": "json-doc" }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({ "action": "put", "target": "@ws/x", "sql": "DROP TABLE x" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "ls", "target": "bad://uri" }),
            StatusCode::BAD_REQUEST,
        ),
        (json!({ "action": "stat" }), StatusCode::BAD_REQUEST),
        (
            json!({ "action": "stat", "target": "@ws/missing", "workstream": "demo-latency" }),
            StatusCode::NOT_FOUND,
        ),
        (json!({ "action": "head" }), StatusCode::BAD_REQUEST),
        (
            json!({ "action": "head", "target": "@ws/missing", "workstream": "demo-latency" }),
            StatusCode::NOT_FOUND,
        ),
        (json!({ "action": "get" }), StatusCode::BAD_REQUEST),
        (
            json!({ "action": "get", "target": "@ws/missing", "workstream": "demo-latency" }),
            StatusCode::NOT_FOUND,
        ),
        (json!({ "action": "diff" }), StatusCode::BAD_REQUEST),
        (
            json!({ "action": "diff", "target": "bad://uri" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "diff", "target": "@ws/missing", "workstream": "demo-latency" }),
            StatusCode::NOT_FOUND,
        ),
        (
            json!({ "action": "put", "target": "@ws/peers_err", "pk": ["service"] }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "put", "target": "@ws/peers_err", "pk": ["service"], "content": "[bad" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "put", "target": "@ws/peers_err", "pk": ["service"], "content": "{bad" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "put", "target": "@ws/peers_err", "pk": ["1bad"], "content": "[{\"1bad\":1}]" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "put", "target": "@ws/peers_err", "pk": ["service"], "content": "[]" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "put", "target": "@ws/peers_err", "pk": ["service"], "content": "[{\"service\":null}]" }),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let (st, _) = call_json(
            &app_a,
            Method::POST,
            "/api/v1/data/manage",
            Some(bad_req),
            &[("X-Session-Id", "ses-data")],
        )
        .await;
        assert_eq!(st, code);
    }

    // 3. Put `@ws/sweep` v1 (inline JSONL) -> idempotent re-put -> evolve v2 (CSV file) -> `--sql` derived `@ws/top_sweep`
    let (st, put_v1) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/sweep",
            "content": "{\"service\":\"ALPHA\",\"p99_ms\":1.4}\n{\"service\":\"BETA\",\"p99_ms\":1.9}\n",
            "format": "jsonl",
            "description": "Cache ratio sweep"
        })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(put_v1["version"], "v1");
    assert_eq!(put_v1["sql_table"], "ws_demo_latency_sweep");

    // Idempotent re-put with explicit `scope` keeps `v1` (`changed == false`)
    let (st, put_v1_dup) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/sweep",
            "content": "{\"service\":\"ALPHA\",\"p99_ms\":1.4}\n{\"service\":\"BETA\",\"p99_ms\":1.9}\n",
            "format": "jsonl",
            "scope": "personal"
        })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(put_v1_dup["changed"], false);

    // `--sql` referencing a non-existent version table fails cleanly during source resolution
    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/bad_sql_src",
            "sql": "SELECT * FROM ws_demo_latency_sweep_v99"
        })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Diff on single-version artifact returns 400
    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "diff", "target": "@ws/sweep" })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Evolve `@ws/sweep` to v2 from CSV file (resolved via `cwd_hint` when session_id is unbound!)
    let v2_csv = home_a.path().join("sweep_v2.csv");
    fs::write(&v2_csv, "service,p99_ms,cache_hit_rate\nALPHA,2.3,0.91\nBETA,1.9,0.88\nGAMMA,2.5,0.95\n").unwrap();
    let (st, put_v2) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/sweep",
            "path": v2_csv.to_string_lossy(),
            "note": "Add cache_hit_rate"
        })),
        &[("X-Session-Id", "ses-unbound"), ("X-Kernel-Cwd", &repo_str)],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(put_v2["version"], "v2");

    // Multi-version DataFusion SQL JOIN (`ws_demo_sweep_v2` JOIN `ws_demo_sweep_v1`)!
    let (st, sql_join) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "query_sql",
            "sql": "SELECT v2.service, ROUND(v2.p99_ms - v1.p99_ms, 2) AS delta FROM ws_demo_latency_sweep_v2 v2 JOIN ws_demo_latency_sweep_v1 v1 USING (service) ORDER BY v2.service ASC"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sql_join["rows"][0]["service"], "ALPHA");
    assert_eq!(sql_join["rows"][0]["delta"], 0.9);

    // Derive `@ws/top_sweep` directly from `--sql` + re-ingest raw Parquet via `content_base64` into `data://shared/ops/top`
    let (st, put_sql) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/top_sweep",
            "sql": "SELECT service, p99_ms FROM ws_demo_latency_sweep WHERE p99_ms > 2.0 ORDER BY service ASC",
            "derived_from": ["data://ws/demo-latency/sweep@v2"]
        })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(put_sql["row_count"], 2);

    let (st, get_top) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "get", "target": "@ws/top_sweep" })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let top_pq_bytes = fs::read(get_top["local_path"].as_str().unwrap()).unwrap();
    let b64_pq = base64::engine::general_purpose::STANDARD.encode(&top_pq_bytes);
    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/ops/top_shared",
            "content_base64": b64_pq
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    // Re-put shared artifact without explicit scope -> inherits `existing.scope_id`
    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/ops/top_shared",
            "content_base64": b64_pq
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 4. Keyed Parquet Copy-on-Write Merge (`--pk`) across JSON array, JSONL, and CSV (100% ZSTD Parquet, never SQLite!)
    let (st, led1) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/peers",
            "pk": ["service", "batch_id"],
            "content": "[{\"service\":\"SVC-A\",\"batch_id\":1,\"p50\":16.5,\"rank\":1}]"
        })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(led1["kind"], "structured_dataset");
    assert_eq!(led1["format"], "parquet");
    assert_eq!(led1["remote_synced"], false);
    assert!(led1["remote_url"].is_null());

    let (st, led2) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/peers",
            "pk": ["service", "batch_id"],
            "content": "{\"service\":\"SVC-A\",\"batch_id\":1,\"p50\":17.2,\"p99\":21.4}\n"
        })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(led2["version"], "v2");
    assert_eq!(led2["added_columns"], json!(["p99"]));

    let led_csv = home_a.path().join("peers.csv");
    fs::write(&led_csv, "service,batch_id,p50,p99\nSVC-C,1,10.5,12.1\n").unwrap();
    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/peers",
            "pk": ["service", "batch_id"],
            "path": led_csv.to_string_lossy()
        })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Inline CSV merge without `format` or `path` exercises tabular fallback in `parse_rows_for_ledger`
    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/peers",
            "pk": ["service", "batch_id"],
            "content": "service,batch_id,p50,p99\nSVC-B,2,18.0,14.2\n"
        })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Subsequent put without `--pk` inherits `pk_columns` from provenance
    let (st, led_head) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "head", "target": "@ws/peers" })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(led_head["row_count"], 3);

    let (st, led_diff) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "diff", "target": "@ws/peers@v1", "right_target": "@ws/peers@v4", "on": ["service"] })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(led_diff["keyed_diff"]["added_keys"], 2);

    let (st, led_get) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "get", "target": "@ws/peers" })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(led_get["local_path"].as_str().unwrap().ends_with(".parquet"));

    crate::data_evolution_sync_hydrate_cov::run_data_evolution_sync_hydrate(&app_a, &home_a, &store_a, &repo_str).await;
}
