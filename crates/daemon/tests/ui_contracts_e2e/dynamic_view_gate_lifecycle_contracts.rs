use axum::http::{Method, StatusCode};
use serde_json::json;
use crate::support::call_json;

pub(crate) async fn run_dynamic_view_gate_lifecycle(
    uds_app: &axum::Router,
    tcp_app: &axum::Router,
    _token: &str,
    bearer: &str,
    cookie: &str,
    now_ts: &str,
) {
    // 6. `chaosfold data put` Pre-Commit Hard Gate (422 on numeric degradation, missing column, and assertion regression!)
    // 6a. Numeric -> String degradation (`p99_ms` has '150ms') -> 422 DATASET_NUMERIC_DEGRADATION
    let (st, deg_err) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/live_metrics",
            "format": "csv",
            "content": "service,p99_ms,metric_ts\nSVC-A,150ms,2026-01-23T00:00:00Z\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(deg_err["code"], "DATASET_NUMERIC_DEGRADATION");

    // 6b. Breaking column rename (`lower_bound` -> `min_bound` dropping `lower_bound`) -> 422 LINKED_VIEW_BROKEN
    let (st, brk_col) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/service_bounds",
            "format": "csv",
            "content": "service,name,min_bound,upper_bound\nSVC-A,Gateway,165.0,210.0\nSVC-B,AuthEdge,380.0,440.0\nSVC-C,SearchIndex,150.0,195.0\nSVC-D,CacheProxy,170.0,220.0\nSVC-E,WorkerPool,450.0,560.0\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(brk_col["code"], "LINKED_VIEW_BROKEN");

    // 6c. Assertion regression (`service_bounds` drops to 2 rows violating `min5`) -> 422 LINKED_VIEW_ASSERTION_REGRESSION
    let (st, brk_ass) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/service_bounds",
            "format": "csv",
            "content": "service,name,lower_bound,upper_bound\nSVC-A,Gateway,165.0,210.0\nSVC-B,AuthEdge,380.0,440.0\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(brk_ass["code"], "LINKED_VIEW_ASSERTION_REGRESSION");

    // 6d. Valid update updates `linked_views` cleanly!
    let (st, good_q_put) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/live_metrics",
            "format": "csv",
            "content": format!("service,p99_ms,metric_ts\nSVC-A,148.5,{0}\nSVC-B,452.0,{0}\nSVC-C,171.0,{0}\nSVC-D,185.0,{0}\n", now_ts)
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(good_q_put["linked_views"].as_array().unwrap().len(), 2);
    let q_hint = good_q_put["next_hint"].as_str().unwrap();
    assert!(q_hint.contains("Referenced by view(s)"));
    assert!(q_hint.contains("@shared/ops/slo_monitor"));
    assert!(q_hint.contains("@ws/board"));
    assert!(q_hint.contains("chaosfold view check"));

    // 7. Lifecycle: disable -> conflict on run -> enable -> green deprecate -> staleness failure -> CLI deprecate blocked (422) -> Browser-only `archive_broken`!
    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "disable", "target": "@ws/board", "workstream": "service-reliability", "reason": "temp" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(
        &uds_app,
        Method::GET,
        "/api/v1/views/run?target=%40ws%2Fboard&workstream=service-reliability",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "enable", "target": "@ws/board", "workstream": "service-reliability" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, dep_ok) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "deprecate",
            "target": "@ws/board",
            "workstream": "service-reliability",
            "reason": "promoted to shared",
            "replaced_by": "view://shared/ops/slo_monitor"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dep_ok["verification_status"], "deprecated");

    // Publish a tight-freshness view (`max_hours: 0.0006` = 2.16s, seeded at age 1.4s -> green now, stale after 850ms)
    let fresh_now = (chrono::Utc::now() - chrono::Duration::milliseconds(1400)).to_rfc3339();
    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/ephemeral_telemetry",
            "format": "csv",
            "content": format!("service,metric_ts\nSVC-A,{}\n", fresh_now)
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let ephemeral_spec = json!({
        "schema_v": 1,
        "inputs": { "q": "data://shared/ops/ephemeral_telemetry" },
        "queries": {
            "main": {
                "sql": "SELECT service, metric_ts FROM q",
                "assertions": [
                    { "id": "tight_ttl", "severity": "error", "rule": { "type": "freshness_max_hours", "column": "metric_ts", "max_hours": 0.0006 } }
                ]
            }
        },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    });
    let (st, ttl_put_res) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/ttl_monitor",
            "content": serde_json::to_string(&ephemeral_spec).unwrap()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "ttl_monitor put failed: {}", ttl_put_res);

    tokio::time::sleep(std::time::Duration::from_millis(850)).await;

    // CLI `deprecate` MUST be blocked with 422 VIEW_CURRENTLY_FAILING!
    let (st, dep_blocked) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "deprecate", "target": "@shared/ops/ttl_monitor" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(dep_blocked["code"], "VIEW_CURRENTLY_FAILING");

    // Updating `ephemeral_telemetry` with another already-stale timestamp while `ttl_monitor` was ALREADY red
    // is NOT a Green->Red regression: it saves cleanly and records `status: "failed"` on `linked_views`!
    let still_stale_ts = (chrono::Utc::now() - chrono::Duration::seconds(10)).to_rfc3339();
    let (st, stale_upd) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/ephemeral_telemetry",
            "format": "csv",
            "content": format!("service,metric_ts\nSVC-A,{}\nSVC-B,{}\n", still_stale_ts, still_stale_ts)
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(stale_upd["linked_views"][0]["status"], "failed");

    // UDS caller (even forging Origin + Cookie!) MUST get 403 FORBIDDEN on `archive_broken`!
    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "archive_broken", "target": "@shared/ops/ttl_monitor" })),
        &[
            ("host", "127.0.0.1:23653"),
            ("origin", "http://127.0.0.1:23653"),
            ("cookie", &cookie),
        ],
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // TCP caller with Bearer token only (CLI/API script, no browser cookie+origin) MUST also get 403 FORBIDDEN!
    let (st, _) = call_json(
        &tcp_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "archive_broken", "target": "@shared/ops/ttl_monitor" })),
        &[
            ("host", "127.0.0.1:23653"),
            ("authorization", &bearer),
        ],
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Real Browser UI request over TCP (`Host` + allowed `Origin` + valid `wb_auth` Cookie) SUCCEEDS!
    let (st, arch_ok) = call_json(
        &tcp_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "archive_broken",
            "target": "@shared/ops/ttl_monitor",
            "reason": "Human retired stale experimental monitor"
        })),
        &[
            ("host", "127.0.0.1:23653"),
            ("origin", "http://127.0.0.1:23653"),
            ("cookie", &cookie),
        ],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(arch_ok["verification_status"], "archived");
    assert!(arch_ok["archived_snapshot_uri"]
        .as_str()
        .unwrap()
        .contains("#archived-"));

    // Re-creating `@shared/ops/ttl_monitor` after human archive resets cleanly to v1 without old `tight_ttl` ratchet!
    let relaxed_spec = json!({
        "schema_v": 1,
        "inputs": { "q": "data://shared/ops/ephemeral_telemetry" },
        "queries": {
            "main": {
                "sql": "SELECT service, metric_ts FROM q",
                "assertions": [
                    { "id": "min1", "severity": "error", "rule": { "type": "min_rows", "value": 1 } }
                ]
            }
        },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    });
    let (st, reborn) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/ttl_monitor",
            "content": serde_json::to_string(&relaxed_spec).unwrap()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(reborn["view"]["version"], 1);
}
