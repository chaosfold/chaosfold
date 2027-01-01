use axum::http::{Method, StatusCode};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::{json, Value};
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;
use crate::support::call_json;

#[tokio::test]
async fn dynamic_view_v1_end_to_end_contracts_pre_commit_gates_and_browser_escape_hatch() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let uds_app = build_router(state.clone(), false);
    let tcp_app = build_router(state.clone(), true);
    let token = state.auth_token.clone();
    let bearer = format!("Bearer {}", token);
    let cookie = format!("other=1; wb_auth={}", token);

    // 1. Create workstream & register session
    let (st, ws_res) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "service-reliability",
            "title": "Service Reliability",
            "goal": "Systematic SLO monitoring",
            "scope": "project:local/demo-lab"
        })),
        &[("x-session-id", "ses_view_e2e")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let _ws_id = ws_res["workstream"]["id"].as_str().unwrap().to_string();

    // 2. Schema endpoint (plain + example) & unknown action
    let (st, sch_plain) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "schema" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(sch_plain.get("example").is_none());

    let (st, sch_ex) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "schema", "example": true })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(sch_ex.get("example").is_some());

    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "unknown_op" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 3. Seed shared datasets (`@shared/...` defaults to `"personal"` scope even with project cwd!)
    //    Also verify crystallization hint triggers at >=3 versions, >=5 rows, >=4 cols, 0 linked views.
    let csv_v1 = "service,name,lower_bound,upper_bound\nSVC-A,Gateway,160.0,210.0\nSVC-B,AuthEdge,380.0,440.0\nSVC-C,SearchIndex,150.0,195.0\nSVC-D,CacheProxy,170.0,220.0\nSVC-E,WorkerPool,450.0,560.0\n";
    let csv_v2 = "service,name,lower_bound,upper_bound\nSVC-A,Gateway,162.0,210.0\nSVC-B,AuthEdge,380.0,440.0\nSVC-C,SearchIndex,150.0,195.0\nSVC-D,CacheProxy,170.0,220.0\nSVC-E,WorkerPool,450.0,560.0\n";
    let csv_v3 = "service,name,lower_bound,upper_bound\nSVC-A,Gateway,165.0,210.0\nSVC-B,AuthEdge,380.0,440.0\nSVC-C,SearchIndex,150.0,195.0\nSVC-D,CacheProxy,170.0,220.0\nSVC-E,WorkerPool,450.0,560.0\n";
    let mut last_put = Value::Null;
    for payload in [csv_v1, csv_v2, csv_v3] {
        let (st, res) = call_json(
            &uds_app,
            Method::POST,
            "/api/v1/data/manage",
            Some(json!({
                "action": "put",
                "target": "@shared/ops/service_bounds",
                "format": "csv",
                "content": payload
            })),
            &[(kernel_core::protocol::HEADER_CWD, dir.path().to_str().unwrap())],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        last_put = res;
    }
    assert!(last_put["next_hint"]
        .as_str()
        .unwrap()
        .contains("0 linked views"));
    let bounds_asset = store.get_asset("data://shared/ops/service_bounds").unwrap().unwrap();
    assert_eq!(bounds_asset.scope_id, "personal");

    let now_ts = chrono::Utc::now().to_rfc3339();
    let metrics_csv = format!(
        "service,p99_ms,metric_ts\nSVC-A,150.0,{0}\nSVC-B,450.0,{0}\nSVC-C,170.0,{0}\nSVC-D,185.0,{0}\n",
        now_ts
    );
    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/live_metrics",
            "format": "csv",
            "content": metrics_csv
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Also seed a structured_json doc, a project-scoped dataset, a disabled dataset, and an unhydrated remote stub
    let json_doc_file = dir.path().join("cfg.json");
    fs::write(&json_doc_file, "{\"alpha\":1}").unwrap();
    let (st, json_doc_put) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/cfg_doc",
            "path": json_doc_file.to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(json_doc_put["next_hint"].is_null());

    let (st, priv_put) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/secret/proj_only",
            "scope": "project:secret/other",
            "format": "csv",
            "content": "k,v\nA,1\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(priv_put["next_hint"]
        .as_str()
        .unwrap()
        .contains("linked_views is empty"));
    assert!(priv_put["next_hint"]
        .as_str()
        .unwrap()
        .contains("chaosfold view scaffold @shared/secret/proj_only --mount nav"));
    let _priv_id = priv_put["asset_id"].as_str().unwrap();

    let (st, dis_put) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/disabled_tbl",
            "format": "csv",
            "content": "k,v\nA,1\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "disable",
            "asset_id": dis_put["asset_id"],
            "reason": "paused"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    store
        .commit_ops(
            kernel_core::ops::ActorRef::default(),
            Some("personal"),
            vec![kernel_core::ops::OpPayload::AssetUpsert {
                id: "ast_remote_unhydrated".into(),
                uri: "data://shared/ops/remote_telemetry".into(),
                title: "Remote Telemetry".into(),
                description: "".into(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: "s3://bkt/k.parquet".into(),
                mount_name: "s3".into(),
                remote_prefix: "artifacts/k.parquet".into(),
                local_blob_sha256: String::new(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: 100,
                object_count: 1,
                etag: "deadbeef".into(),
                schema: json!({}),
                descriptor: kernel_core::models::AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({
                    "versions": [{
                        "publication_id": "pub_rem_unh_1",
                        "version": "v1",
                        "kind": "structured_dataset",
                        "object_key": "artifacts/k.parquet",
                        "source_url": "s3://bkt/k.parquet",
                        "mount_name": "s3"
                    }]
                }),
                verification_status: "verified".into(),
                timestamp: now_ts.clone(),
            }],
        )
        .unwrap();

    // 4. Error & edge-case coverage on `put`, `check`, `ls`, `get`
    for (bad_body, expected_status) in [
        (json!({ "action": "put" }), StatusCode::BAD_REQUEST),
        (json!({ "action": "put", "target": "bad://uri" }), StatusCode::BAD_REQUEST),
        (json!({ "action": "put", "target": "@shared/ops/v", "mount": "bad" }), StatusCode::BAD_REQUEST),
        (json!({ "action": "put", "target": "@shared/ops/v" }), StatusCode::BAD_REQUEST),
        (json!({ "action": "put", "target": "@shared/ops/v", "path": "/no/such/spec.json" }), StatusCode::BAD_REQUEST),
        (json!({ "action": "put", "target": "@shared/ops/v", "content": "{bad" }), StatusCode::UNPROCESSABLE_ENTITY),
        (json!({ "action": "put", "target": "view://ws/missing_ws/v", "content": serde_json::to_string(&sch_ex["example"]).unwrap() }), StatusCode::NOT_FOUND),
        (json!({ "action": "ls", "mount": "floating" }), StatusCode::BAD_REQUEST),
        (json!({ "action": "ls", "target": "bad://uri" }), StatusCode::BAD_REQUEST),
        (json!({ "action": "get" }), StatusCode::BAD_REQUEST),
        (json!({ "action": "get", "target": "@shared/ops/missing_v" }), StatusCode::NOT_FOUND),
        (json!({ "action": "check", "target": "bad://uri", "content": "{}" }), StatusCode::BAD_REQUEST),
        (json!({ "action": "check", "content": "{bad" }), StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        let (st, _) = call_json(&uds_app, Method::POST, "/api/v1/views/manage", Some(bad_body), &[]).await;
        assert_eq!(st, expected_status);
    }

    // Input resolution diagnostics (invalid URI, missing, disabled, scope-forbidden, json-doc, unhydrated)
    let bad_inputs_spec = json!({
        "schema_v": 1,
        "inputs": {
            "i_bad": "http://bad",
            "i_miss": "data://shared/ops/does_not_exist",
            "i_dis": "data://shared/ops/disabled_tbl",
            "i_priv": "data://shared/secret/proj_only",
            "i_json": "data://shared/ops/cfg_doc",
            "i_rem": "data://shared/ops/remote_telemetry"
        },
        "queries": { "main": { "sql": "SELECT 1 AS k" } },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    });
    let (st, bad_in_rep) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "check",
            "target": "@shared/ops/test_in",
            "content": serde_json::to_string(&bad_inputs_spec).unwrap()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(bad_in_rep["error_count"], 6);

    // Put blocked when error assertion fails on initial publish (`ASSERTION_FAILED_ON_PUT`) or secret detected
    let failing_v1_spec = json!({
        "schema_v": 1,
        "inputs": { "v": "data://shared/ops/service_bounds" },
        "queries": {
            "main": {
                "sql": "SELECT service FROM v WHERE 1 = 0",
                "assertions": [{ "id": "must_have_rows", "severity": "error", "rule": { "type": "min_rows", "value": 1 } }]
            }
        },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    });
    let (st, fail_put_rep) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/slo_monitor",
            "content": serde_json::to_string(&failing_v1_spec).unwrap()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(fail_put_rep["diagnostics"][0]["code"], "ASSERTION_FAILED_ON_PUT");

    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/slo_monitor",
            "title": "sk-abcdefghijklmnopqrstuvwxyz123456",
            "content": serde_json::to_string(&failing_v1_spec).unwrap()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // 5. Publish real Service SLO Monitor (`@shared/ops/slo_monitor`) + Draft check + Peer duplicate warning
    let monitor_spec = json!({
        "schema_v": 1,
        "title": "Service SLO Monitor",
        "description": "LEFT JOIN monitor with base_coverage",
        "inputs": {
            "v": "data://shared/ops/service_bounds",
            "q": "data://shared/ops/live_metrics"
        },
        "queries": {
            "main": {
                "sql": "SELECT v.service, v.name, q.p99_ms, v.lower_bound, v.upper_bound, ROUND((q.p99_ms - v.lower_bound) / v.lower_bound, 4) AS vs_low_pct, CASE WHEN q.p99_ms IS NULL THEN 'MISSING_METRIC' WHEN q.p99_ms < v.lower_bound THEN 'BELOW_TARGET' WHEN q.p99_ms > v.upper_bound THEN 'ABOVE_TARGET' ELSE 'NOMINAL_ZONE' END AS signal, q.metric_ts FROM v LEFT JOIN q ON v.service = q.service",
                "base_coverage": { "input": "v" },
                "assertions": [
                    { "id": "min5", "severity": "error", "rule": { "type": "min_rows", "value": 5 } }
                ]
            }
        },
        "blocks": [
            { "id": "health", "type": "assertion_banner", "query": "main" },
            { "id": "kpis", "type": "kpi_strip", "query": "main", "items": [
                { "label": "Missing Telemetry", "agg": "count_where", "column": "signal", "eq": "MISSING_METRIC", "tone": "amber" }
            ]},
            { "id": "grid", "type": "data_table", "query": "main", "row_key": "service",
              "columns": [
                  { "key": "service", "label": "Service", "format": "mono" },
                  { "key": "vs_low_pct", "label": "Vs Low", "format": "percent:1" },
                  { "key": "signal", "label": "Signal", "format": "badge" }
              ]
            },
            {
                "id": "composed_p99",
                "type": "chart",
                "query": "main",
                "title": "Latency vs Target Band",
                "span": 1,
                "x_field": "service",
                "layers": [
                    { "kind": "bar", "y_field": "p99_ms", "color_by_sign": true },
                    { "kind": "line", "y_field": "lower_bound", "tone": "indigo", "style": "dashed" }
                ],
                "ref_lines": [{ "value": 150.0, "label": "Ref 150", "tone": "amber", "style": "dotted" }],
                "regions": [{ "y_min": 140.0, "y_max": 220.0, "label": "Target Band", "tone": "emerald" }],
                "sub_pane": {
                    "title": "SLO Target Gap",
                    "layers": [{ "kind": "bar", "y_field": "vs_low_pct", "color_by_sign": true }]
                }
            },
            {
                "id": "gap_hbar",
                "type": "chart",
                "query": "main",
                "title": "Gap HBar",
                "span": 1,
                "chart_type": "hbar",
                "x_field": "service",
                "y_field": "vs_low_pct",
                "color_by_sign": true
            }
        ]
    });
    let spec_file = dir.path().join("monitor_spec.json");
    fs::write(&spec_file, serde_json::to_string_pretty(&monitor_spec).unwrap()).unwrap();

    let (st, draft_ok) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "check",
            "path": spec_file.to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(draft_ok["mode"], "draft_check");

    let (st, put_v1) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/slo_monitor",
            "path": spec_file.to_string_lossy()
        })),
        &[("x-session-id", "ses_view_e2e")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let view_id = put_v1["view"]["id"].as_str().unwrap().to_string();
    assert_eq!(put_v1["view"]["version"], 1);

    // Evolve 6 times to cover bounded 5-version history trimming + title/description/mount overrides
    for idx in 2..=6 {
        let (st, up) = call_json(
            &uds_app,
            Method::POST,
            "/api/v1/views/manage",
            Some(json!({
                "action": "put",
                "target": "@shared/ops/slo_monitor",
                "title": format!("Service SLO Monitor r{}", idx),
                "description": "Updated desc",
                "mount": "nav",
                "path": spec_file.to_string_lossy()
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(up["view"]["version"], idx);
    }

    // Scope ownership guard: trying to overwrite `personal` view from `project:other` returns 403
    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/slo_monitor",
            "scope": "project:other/intruder",
            "path": spec_file.to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Hard cross-mount mirror guard: mirroring exact `{service_bounds, telemetry}` to `@ws/board` returns 422 `CROSS_MOUNT_MIRROR_VIEW`
    let (st, mirror_block) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/board",
            "content": serde_json::to_string(&monitor_spec).unwrap()
        })),
        &[("x-session-id", "ses_view_e2e")],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(mirror_block["diagnostics"][0]["code"], "CROSS_MOUNT_MIRROR_VIEW");
    assert!(mirror_block["diagnostics"][0]["fix_hint"]
        .as_str()
        .unwrap()
        .contains("chaosfold view classify"));

    // Distinct input set (`{service_bounds, telemetry, board_extra}`) sharing primary input emits `DUPLICATE_PRIMARY_INPUT_VIEW` warning + binds to `@ws/board`
    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/board_extra",
            "format": "csv",
            "content": "service,note\nSVC-A,core\n"
        })),
        &[("x-session-id", "ses_view_e2e")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let mut ws_board_spec = monitor_spec.clone();
    ws_board_spec["inputs"]["z_extra"] = json!("data://ws/service-reliability/board_extra");
    let (st, ws_view_put) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/board",
            "content": serde_json::to_string(&ws_board_spec).unwrap()
        })),
        &[("x-session-id", "ses_view_e2e")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ws_view_put["warnings"][0]["code"], "DUPLICATE_PRIMARY_INPUT_VIEW");

    // Cross-scope guard: a default `personal` `@shared/*` view MUST NOT bind project-scoped `@ws/board_extra`
    let (st, cross_scope_block) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/board_dup",
            "content": serde_json::to_string(&ws_board_spec).unwrap()
        })),
        &[("x-session-id", "ses_view_e2e")],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        cross_scope_block["diagnostics"][0]["code"],
        "INPUT_SCOPE_FORBIDDEN"
    );

    // Reverse cross-mount mirror guard (same project scope): mirroring `@ws/board`'s exact 3-input set into `@shared/*` returns 422 `CROSS_MOUNT_MIRROR_VIEW`
    let (st, rev_mirror_block) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/board_dup",
            "scope": "project:local/demo-lab",
            "content": serde_json::to_string(&ws_board_spec).unwrap()
        })),
        &[("x-session-id", "ses_view_e2e")],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        rev_mirror_block["diagnostics"][0]["code"],
        "CROSS_MOUNT_MIRROR_VIEW"
    );
    assert!(rev_mirror_block["diagnostics"][0]["fix_hint"]
        .as_str()
        .unwrap()
        .contains("chaosfold view deprecate"));

    // Verify `ws status`, `getWorkstreamDetail`, `locate` (`entity_type == "view"`), `ls`, `get`, `check`, and `/api/v1/views/run`
    // Single-entity linkage: `@shared/ops/slo_monitor` (created while bound to `service-reliability`) AND `@ws/board` both surface in `active_views`!
    let (st, ws_det) = call_json(&uds_app, Method::GET, "/api/v1/workstreams/service-reliability", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ws_det["active_views"].as_array().unwrap().len(), 2);

    let (st, ws_st) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "status" })),
        &[("x-session-id", "ses_view_e2e")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ws_st["active_views"].as_array().unwrap().len(), 2);
    assert_eq!(ws_st["nav_views"].as_array().unwrap().len(), 1);
    assert_eq!(
        ws_st["nav_views"][0]["shorthand"],
        "@shared/ops/slo_monitor"
    );
    assert_eq!(ws_st["nav_views"][0]["health_status"], "passed");

    let (st, ws_slug_st) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "status", "slug": "service-reliability" })),
        &[("x-session-id", "ses_view_e2e")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ws_slug_st["active_views"].as_array().unwrap().len(), 2);
    assert_eq!(ws_slug_st["nav_views"].as_array().unwrap().len(), 1);

    let (st, hook_start) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "session_start",
            "session_id": "ses_view_e2e",
            "cwd": dir.path().to_str().unwrap(),
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(hook_start["inject_context"]
        .as_str()
        .unwrap()
        .contains("`@shared/ops/slo_monitor` (passed)"));

    let (st, loc_views) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": "SLO Target Monitor", "scopes": ["views"], "scope": "all" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(loc_views["related_evidence"]
        .as_array()
        .unwrap()
        .iter()
        .any(|h| h["entity_type"] == "view"));

    for ls_body in [
        json!({ "action": "ls" }),
        json!({ "action": "ls", "mount": "nav" }),
        json!({ "action": "ls", "mount": "ws", "target": "@ws" }),
        json!({ "action": "ls", "target": "@shared/ops" }),
        json!({ "action": "ls", "target": "view://shared/ops/slo_monitor" }),
        json!({ "action": "ls", "target": "@ws/board", "workstream": "service-reliability" }),
    ] {
        let (st, ls_res) = call_json(&uds_app, Method::POST, "/api/v1/views/manage", Some(ls_body), &[]).await;
        assert_eq!(st, StatusCode::OK);
        assert!(ls_res["total"].as_u64().unwrap() >= 1);
    }

    let (st, get_by_id) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "get", "target": view_id })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(get_by_id["provenance"]["versions"].as_array().unwrap().len(), 5);

    let (st, saved_chk) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "check", "target": "@shared/ops/slo_monitor" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(saved_chk["mode"], "saved_check");

    let (st, run_q) = call_json(
        &uds_app,
        Method::GET,
        "/api/v1/views/run?target=view%3A%2F%2Fshared%2Fops%2Fslo_monitor",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(run_q["passed"], true);
    assert_eq!(run_q["spec"]["blocks"][3]["chart_type"], "composed");
    assert_eq!(run_q["spec"]["blocks"][3]["span"], 1);
    assert_eq!(run_q["spec"]["blocks"][4]["chart_type"], "hbar");

    let (st, run_id) = call_json(
        &uds_app,
        Method::GET,
        &format!("/api/v1/views/{}/run", view_id),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(run_id["uri"], "view://shared/ops/slo_monitor");

    crate::dynamic_view_gate_lifecycle_contracts::run_dynamic_view_gate_lifecycle(&uds_app, &tcp_app, &token, &bearer, &cookie, &now_ts).await;
    crate::dynamic_view_errors_hydration_contracts::run_dynamic_view_errors_hydration(&uds_app, &store).await;
}
