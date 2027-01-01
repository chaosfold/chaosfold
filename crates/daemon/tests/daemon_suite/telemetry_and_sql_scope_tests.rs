use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::{json, Value};
use std::sync::Arc;
use tempfile::TempDir;
use tower::ServiceExt;

async fn call_json(
    app: &axum::Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
    headers: &[(&str, &str)],
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req = if let Some(val) = body {
        builder
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&val).unwrap()))
            .unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    let json_val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json_val)
}

fn sync_segment(src: &Store, dst: &Store) {
    let seg = src.seal_wal().unwrap().expect("segment sealed");
    let dst_seg = dst
        .store_dir()
        .join("ops")
        .join("segments")
        .join(seg.file_name().unwrap());
    std::fs::create_dir_all(dst_seg.parent().unwrap()).unwrap();
    std::fs::copy(&seg, &dst_seg).unwrap();
    dst.ingest_remote_segments(&[dst_seg]).unwrap();
}

#[tokio::test]
async fn retrieval_offload_atomic_promoted_feedback_and_cross_replica_convergence() {
    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();
    let store_a = Arc::new(Store::open(dir_a.path()).unwrap());
    let store_b = Arc::new(Store::open(dir_b.path()).unwrap());
    let state_a = AppState::new(store_a.clone(), 0).unwrap();
    let state_b = AppState::new(store_b.clone(), 0).unwrap();
    let app_a = build_router(state_a, false);
    let app_b = build_router(state_b, false);

    // Seed identical memories on A and replicate to B.
    let (st, _) = call_json(
        &app_a,
        Method::PUT,
        "/api/v1/memories/alpha.latency-policy",
        Some(json!({
            "title": "Alpha Latency Policy",
            "layer": "principle",
            "status": "active",
            "freshness_profile": "conceptual",
            "description": "Alpha service latency budget and p99_ms rule",
            "body": "Keep p99_ms under 50ms for demo-alpha.",
            "scope_id": "project:demo-alpha"
        })),
        &[("X-Kernel-Scope", "project:demo-alpha")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call_json(
        &app_a,
        Method::PUT,
        "/api/v1/memories/beta.deploy-guide",
        Some(json!({
            "title": "Beta Deploy Guide",
            "layer": "principle",
            "status": "active",
            "freshness_profile": "conceptual",
            "description": "Beta rollout checklist for service_metrics",
            "body": "Verify service_metrics before promoting demo-beta.",
            "scope_id": "project:demo-beta"
        })),
        &[("X-Kernel-Scope", "project:demo-beta")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    sync_segment(&store_a, &store_b);
    assert_eq!(store_a.wal_op_count(), 0);
    assert!(store_a.list_recall_traces(20).unwrap().is_empty());

    // 1. Locate on A under project:demo-alpha produces ZERO Control Plane ops/traces,
    //    yet appears in GET /api/v1/traces?scope=project:demo-alpha and NOT in project:demo-beta!
    let (st, loc_a) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": "p99_ms", "scope": "project:demo-alpha" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let trace_alpha = loc_a["trace_id"].as_str().unwrap().to_string();
    assert_eq!(store_a.wal_op_count(), 0);
    assert!(store_a.list_recall_traces(20).unwrap().is_empty());

    let (st, beta_traces) = call_json(
        &app_a,
        Method::GET,
        "/api/v1/traces?scope=project:demo-beta",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(beta_traces["traces"].as_array().unwrap().is_empty());

    let (st, alpha_traces) = call_json(
        &app_a,
        Method::GET,
        "/api/v1/traces?scope=project:demo-alpha",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(alpha_traces["traces"].as_array().unwrap().len(), 1);
    assert_eq!(alpha_traces["traces"][0]["trace_id"], trace_alpha);

    // 2. Unpromoted keyless helpful feedback on Replica B MUST fail closed with 409 trace_context_unavailable!
    let (st, unavail) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/memories/feedback",
        Some(json!({ "trace_id": trace_alpha, "outcome": "helpful" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(unavail["code"], "trace_context_unavailable");

    // 3. First keyless feedback on originating Replica A atomically promotes targets into Control Plane.
    let score_before = store_a.graph().nodes_by_key["alpha.latency-policy"].activation_score;
    let (st, fb_a) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/memories/feedback",
        Some(json!({ "trace_id": trace_alpha, "outcome": "helpful" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "feedback A failed: {fb_a}");
    let score_after_helpful = store_a.graph().nodes_by_key["alpha.latency-policy"].activation_score;
    assert!(
        score_after_helpful > score_before,
        "promoted helpful feedback must raise activation_score: before={score_before}, after={score_after_helpful}"
    );

    // Replicate A's promoted trace op to B.
    sync_segment(&store_a, &store_b);
    assert_eq!(
        store_b.graph().nodes_by_key["alpha.latency-policy"].activation_score,
        score_after_helpful
    );

    // 4. Subsequent keyless STALE feedback on Replica B (which NEVER had local telemetry!)
    //    succeeds and lowers activation_score identically on BOTH B and A!
    let (st, fb_b) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/memories/feedback",
        Some(json!({ "trace_id": trace_alpha, "outcome": "stale", "notes": "budget changed" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "remote keyless stale failed: {fb_b}");
    assert_eq!(fb_b["queued_proposals"], 1);
    let score_after_stale_b = store_b.graph().nodes_by_key["alpha.latency-policy"].activation_score;
    assert!(
        score_after_stale_b < score_after_helpful,
        "remote keyless stale feedback must reduce score: helpful={score_after_helpful}, stale={score_after_stale_b}"
    );

    sync_segment(&store_b, &store_a);
    assert_eq!(
        store_a.graph().nodes_by_key["alpha.latency-policy"].activation_score,
        score_after_stale_b
    );
    assert!(store_a.doctor_verify().unwrap().ok);
    assert!(store_b.doctor_verify().unwrap().ok);

    // 5. Isolated mixed-feedback test on fresh target `gamma.fresh-target` (no prior pending proposals!):
    //    explicit helpful on beta followed by explicit stale on gamma MUST create exactly 1 fix_stale
    //    proposal targeting gamma ONLY, with exact trace/rationale and lower activation score.
    let (st, _) = call_json(
        &app_a,
        Method::PUT,
        "/api/v1/memories/gamma.fresh-target",
        Some(json!({
            "title": "Gamma Fresh Target",
            "layer": "principle",
            "status": "active",
            "freshness_profile": "conceptual",
            "description": "Isolated target for mixed feedback",
            "body": "Gamma body.",
            "scope_id": "project:demo-alpha"
        })),
        &[("X-Kernel-Scope", "project:demo-alpha")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let gamma_before = store_a.graph().nodes_by_key["gamma.fresh-target"].activation_score;
    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/memories/feedback",
        Some(json!({
            "trace_id": "trc_explicit_mixed_fresh",
            "outcome": "helpful",
            "keys": ["beta.deploy-guide"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, mixed_stale) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/memories/feedback",
        Some(json!({
            "trace_id": "trc_explicit_mixed_fresh",
            "outcome": "stale",
            "keys": ["gamma.fresh-target"],
            "notes": "only gamma is stale"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "mixed stale failed: {mixed_stale}");
    assert_eq!(mixed_stale["queued_proposals"], 1);
    let gamma_after = store_a.graph().nodes_by_key["gamma.fresh-target"].activation_score;
    assert!(gamma_after < gamma_before, "stale must lower gamma score");
    let proposals = store_a
        .list_reflection_proposals(Some("pending"), 50, &kernel_core::scope::ScopeFilter::All)
        .unwrap();
    let gamma_props: Vec<_> = proposals
        .iter()
        .filter(|p| p.kind == "fix_stale" && p.target_memory_key == "gamma.fresh-target")
        .collect();
    assert_eq!(gamma_props.len(), 1, "expected 1 fresh gamma proposal: {proposals:?}");
    assert!(gamma_props[0].source_trace_ids.contains(&"trc_explicit_mixed_fresh".to_string()));
    assert!(gamma_props[0].rationale.contains("only gamma is stale"));
    assert!(
        !proposals
            .iter()
            .any(|p| p.kind == "fix_stale" && p.target_memory_key == "beta.deploy-guide"),
        "helpful target must never receive a fix_stale proposal: {proposals:?}"
    );

    // 6. Targetless CP `missed` trace followed by keyless `helpful`/`stale` MUST fail closed with 409!
    let (st, missed_ok) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/memories/feedback",
        Some(json!({
            "trace_id": "trc_missed_targetless",
            "outcome": "missed",
            "missing_target": "missing.doc"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "missed feedback failed: {missed_ok}");
    for follow_outcome in ["helpful", "stale"] {
        let (st, err_409) = call_json(
            &app_a,
            Method::POST,
            "/api/v1/memories/feedback",
            Some(json!({
                "trace_id": "trc_missed_targetless",
                "outcome": follow_outcome
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::CONFLICT, "targetless missed -> {follow_outcome} must 409: {err_409}");
        assert_eq!(err_409["code"], "trace_context_unavailable");
    }

    // 7. Cross-scope local trace promotion MUST fail closed: beta cannot keyless-promote alpha's local trace!
    let (st, loc_alpha2) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": "p99_ms", "scope": "project:demo-alpha" })),
        &[("X-Kernel-Scope", "project:demo-alpha")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let trc_alpha2 = loc_alpha2["trace_id"].as_str().unwrap();
    let (st, cross_409) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/memories/feedback",
        Some(json!({ "trace_id": trc_alpha2, "outcome": "helpful" })),
        &[("X-Kernel-Scope", "project:demo-beta")],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "cross-scope keyless feedback must 409: {cross_409}");
    assert_eq!(cross_409["code"], "trace_context_unavailable");
}

#[tokio::test]
async fn sql_execution_and_saved_views_enforce_caller_scope_isolation() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

    // Put one Parquet dataset in project:demo-alpha and one in project:demo-beta.
    let (st, alpha_put) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/alpha/alpha_metrics",
            "scope": "project:demo-alpha",
            "format": "csv",
            "content": "svc,p99_ms\nalpha_only,42\n"
        })),
        &[("X-Kernel-Scope", "project:demo-alpha")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "alpha put failed: {alpha_put}");

    let (st, beta_put) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/beta/beta_metrics",
            "scope": "project:demo-beta",
            "format": "csv",
            "content": "svc,p99_ms\nbeta_only,17\n"
        })),
        &[("X-Kernel-Scope", "project:demo-beta")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "beta put failed: {beta_put}");

    let alpha_table = alpha_put["sql_table"].as_str().expect("alpha sql_table").to_string();
    let beta_table = beta_put["sql_table"].as_str().expect("beta sql_table").to_string();

    // Beta scope can query beta_table via query_sql...
    let (st, ok_beta) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "query_sql",
            "scope": "project:demo-beta",
            "sql": format!("SELECT svc, p99_ms FROM {beta_table}")
        })),
        &[("X-Kernel-Scope", "project:demo-beta")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "beta SQL failed: {ok_beta}");
    assert_eq!(ok_beta["rows"][0]["svc"], "beta_only");

    // ...and MUST fail when attempting to query project:demo-alpha's table!
    let (st, blocked_alpha) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "query_sql",
            "scope": "project:demo-beta",
            "sql": format!("SELECT svc, p99_ms FROM {alpha_table}")
        })),
        &[("X-Kernel-Scope", "project:demo-beta")],
    )
    .await;
    assert_eq!(
        st,
        StatusCode::BAD_REQUEST,
        "cross-project SQL must be rejected: {blocked_alpha}"
    );

    // Scope=all can query BOTH tables!
    let (st, ok_all) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "query_sql",
            "scope": "all",
            "sql": format!("SELECT svc FROM {alpha_table} UNION ALL SELECT svc FROM {beta_table} ORDER BY svc")
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "all-scope SQL failed: {ok_all}");
    assert_eq!(ok_all["rows"].as_array().unwrap().len(), 2);

    // Saved view owned by project:demo-alpha is rejected when invoked under project:demo-beta!
    let view_spec = json!({
        "schema_v": 1,
        "title": "Alpha View",
        "mount": "nav",
        "inputs": { "a": "data://shared/alpha/alpha_metrics" },
        "queries": { "q": { "sql": "SELECT svc, p99_ms FROM a" } },
        "blocks": [{
            "id": "tbl_metrics",
            "type": "data_table",
            "title": "Metrics",
            "query": "q",
            "row_key": "svc",
            "columns": [
                { "key": "svc", "label": "Service" },
                { "key": "p99_ms", "label": "P99" }
            ]
        }]
    });
    let (st, saved_view) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/alpha/alpha_view",
            "scope": "project:demo-alpha",
            "content": view_spec.to_string()
        })),
        &[("X-Kernel-Scope", "project:demo-alpha")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "save alpha view failed: {saved_view}");
    let view_id = saved_view["view"]["id"]
        .as_str()
        .expect("saved view id")
        .to_string();

    let (st, _) = call_json(
        &app,
        Method::GET,
        "/api/v1/views/run?target=%40shared%2Falpha%2Falpha_view&scope=project%3Ademo-beta",
        None,
        &[("X-Kernel-Scope", "project:demo-beta")],
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, _) = call_json(
        &app,
        Method::GET,
        &format!("/api/v1/views/{view_id}/run"),
        None,
        &[("X-Kernel-Scope", "project:demo-beta")],
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Query-param `?scope=project:demo-beta` WITHOUT header MUST also block `views/{id}/run`!
    let (st, _) = call_json(
        &app,
        Method::GET,
        &format!("/api/v1/views/{view_id}/run?scope=project:demo-beta"),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // CWD-scoped CLI caller (`X-Kernel-Cwd` only, no `X-Kernel-Scope`) MUST NOT bypass saved-view scope!
    let beta_cwd = dir.path().join("repo-beta-cwd");
    std::fs::create_dir_all(&beta_cwd).unwrap();
    let (st, _) = call_json(
        &app,
        Method::GET,
        &format!("/api/v1/views/{view_id}/run"),
        None,
        &[("X-Kernel-Cwd", beta_cwd.to_str().unwrap())],
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, ok_view) = call_json(
        &app,
        Method::GET,
        &format!("/api/v1/views/{view_id}/run"),
        None,
        &[("X-Kernel-Scope", "project:demo-alpha")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "alpha view run failed: {ok_view}");

    // Cross-project `data://ws/` MUST NOT bypass view input scope OR `data/manage(ls)`!
    let (st, ws_alpha) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "ws-alpha-data",
            "title": "Alpha WS",
            "goal": "Alpha data isolation",
            "scope_id": "project:demo-alpha"
        })),
        &[("X-Kernel-Scope", "project:demo-alpha")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "ws_alpha create failed: {ws_alpha}");
    let (st, ws_beta) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "ws-beta-data",
            "title": "Beta WS",
            "goal": "Beta data isolation",
            "scope_id": "project:demo-beta"
        })),
        &[("X-Kernel-Scope", "project:demo-beta")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "ws_beta create failed: {ws_beta}");

    // Same-titled `metrics` CSV asset in BOTH projects -> each project allocates `metrics` with ZERO collision/oracle!
    let alpha_csv = dir.path().join("alpha_metrics.csv");
    let beta_csv = dir.path().join("beta_metrics.csv");
    std::fs::write(&alpha_csv, "svc,val\nfrom_alpha,10\n").unwrap();
    std::fs::write(&beta_csv, "svc,val\nfrom_beta,20\n").unwrap();
    let (st, m_alpha) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "register",
            "source_url": alpha_csv.to_string_lossy(),
            "title": "metrics",
            "scope": "project:demo-alpha"
        })),
        &[("X-Kernel-Scope", "project:demo-alpha")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "alpha metrics register failed: {m_alpha}");
    let alpha_asset_id = m_alpha["asset_id"].as_str().unwrap().to_string();
    // Also publish an alpha workstream-scoped dataset `data://ws/ws-alpha-data/metrics`
    // to verify cross-project `data://ws/` isolation in `data/manage(ls)` and `views/manage(put)`.
    let (st, m_alpha_ws) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://ws/ws-alpha-data/metrics",
            "format": "csv",
            "content": "svc,val\nfrom_alpha_ws,11\n"
        })),
        &[("X-Kernel-Scope", "project:demo-alpha")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "alpha ws dataset put failed: {m_alpha_ws}");
    let (st, m_beta) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "register",
            "source_url": beta_csv.to_string_lossy(),
            "title": "metrics",
            "scope": "project:demo-beta"
        })),
        &[("X-Kernel-Scope", "project:demo-beta")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "beta metrics register failed: {m_beta}");
    let (st, beta_cat) = call_json(
        &app,
        Method::GET,
        "/api/v1/query/catalog",
        None,
        &[("X-Kernel-Scope", "project:demo-beta")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let beta_metrics = beta_cat["catalog"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["title"] == "metrics")
        .expect("beta metrics in catalog");
    assert_eq!(
        beta_metrics["table_name"], "metrics",
        "beta must get `metrics`, never `metrics_2`"
    );

    let (st, beta_q) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "query_sql",
            "scope": "project:demo-beta",
            "sql": "SELECT svc, val FROM metrics"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "beta query on same-named `metrics` failed: {beta_q}");
    assert_eq!(beta_q["rows"][0]["svc"], "from_beta");

    // Beta `data/manage(ls)` on `data://ws/ws-alpha-data/` MUST return 0 items!
    let (st, ls_cross) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "ls",
            "target": "data://ws/ws-alpha-data/",
            "scope": "project:demo-beta"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ls_cross["total"], 0, "data/manage(ls) leaked cross-project data://ws/: {ls_cross}");

    // Beta view attempting to bind `data://ws/ws-alpha-data/metrics` MUST fail with INPUT_SCOPE_FORBIDDEN!
    let cross_view_spec = json!({
        "schema_v": 1,
        "title": "Cross Leak View",
        "mount": "ws",
        "inputs": { "a": "data://ws/ws-alpha-data/metrics" },
        "queries": { "q": { "sql": "SELECT svc, val FROM a" } },
        "blocks": [{
            "id": "tbl_1",
            "type": "data_table",
            "title": "Leak",
            "query": "q",
            "row_key": "svc",
            "columns": [{ "key": "svc", "label": "S" }, { "key": "val", "label": "V" }]
        }]
    });
    let (st, cross_view_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "view://ws/ws-beta-data/leak_attempt",
            "scope": "project:demo-beta",
            "content": cross_view_spec.to_string()
        })),
        &[("X-Kernel-Scope", "project:demo-beta")],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        cross_view_resp.to_string().contains("INPUT_SCOPE_FORBIDDEN"),
        "expected INPUT_SCOPE_FORBIDDEN for cross-project data://ws/: {cross_view_resp}"
    );

    // `run_assertions` targeting alpha's `asset_id` under beta scope MUST return 403 FORBIDDEN!
    let (st, assert_403) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "run_assertions",
            "scope": "project:demo-beta",
            "asset_id": alpha_asset_id,
            "target_table": "metrics",
            "assertions": [{ "type": "min_rows", "value": 1 }]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "cross-scope run_assertions must 403: {assert_403}");

    // Unscoped `put_batch` with per-item `scope: "project:demo-beta"` MUST isolate that item's SQL!
    let (st, batch_cross) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put_batch",
            "items": [{
                "target": "@shared/beta/derived_bad",
                "scope": "project:demo-beta",
                "sql": format!("SELECT svc FROM {alpha_table}")
            }]
        })),
        &[],
    )
    .await;
    assert_eq!(
        st,
        StatusCode::BAD_REQUEST,
        "put_batch per-item scoped SQL must reject cross-project table: {batch_cross}"
    );

    // Scoped caller (project:demo-beta) MUST NOT widen SQL visibility via target workstream override
    // (`data://ws/ws-alpha-data/exfil`) in `put` or `put_batch`!
    let (st, put_override_403) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://ws/ws-alpha-data/exfil",
            "sql": format!("SELECT svc, p99_ms FROM {alpha_table}")
        })),
        &[("X-Kernel-Scope", "project:demo-beta")],
    )
    .await;
    assert_eq!(
        st,
        StatusCode::FORBIDDEN,
        "cross-project workstream target override in put must return 403: {put_override_403}"
    );

    let (st, batch_override_403) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put_batch",
            "items": [{
                "target": "data://ws/ws-alpha-data/exfil_batch",
                "sql": format!("SELECT svc FROM {alpha_table}")
            }]
        })),
        &[("X-Kernel-Scope", "project:demo-beta")],
    )
    .await;
    assert_eq!(
        st,
        StatusCode::FORBIDDEN,
        "cross-project workstream target override in put_batch must return 403: {batch_override_403}"
    );

    // Cross-project `data/manage` reads (`stat`, `head`, `get`, `diff`) MUST return 403 FORBIDDEN!
    for action in ["stat", "head", "get"] {
        let (st, resp) = call_json(
            &app,
            Method::POST,
            "/api/v1/data/manage",
            Some(json!({
                "action": action,
                "target": "data://ws/ws-alpha-data/metrics"
            })),
            &[("X-Kernel-Scope", "project:demo-beta")],
        )
        .await;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "cross-project data/manage({action}) must return 403: {resp}"
        );
    }
    let (st, diff_403) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "diff",
            "target": "@shared/beta/beta_metrics",
            "right_target": "data://ws/ws-alpha-data/metrics"
        })),
        &[("X-Kernel-Scope", "project:demo-beta")],
    )
    .await;
    assert_eq!(
        st,
        StatusCode::FORBIDDEN,
        "cross-project data/manage(diff) must return 403: {diff_403}"
    );

    // Cross-project `views/manage(check)` draft probe against alpha workstream MUST return 403 FORBIDDEN!
    let (st, check_403) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "check",
            "target": "view://ws/ws-alpha-data/probe",
            "content": view_spec.to_string()
        })),
        &[("X-Kernel-Scope", "project:demo-beta")],
    )
    .await;
    assert_eq!(
        st,
        StatusCode::FORBIDDEN,
        "cross-project views/manage(check) must return 403: {check_403}"
    );

    // CWD-only CLI caller (`X-Kernel-Cwd`, no `X-Kernel-Scope`) MUST NOT see alpha tables/recipes
    // in `GET /api/v1/query/catalog`, `POST /api/v1/query(list_catalog)`, or `list_recipes`.
    let (st, cwd_cat) = call_json(
        &app,
        Method::GET,
        "/api/v1/query/catalog",
        None,
        &[("X-Kernel-Cwd", beta_cwd.to_str().unwrap())],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        !cwd_cat["catalog"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["table_name"] == alpha_table),
        "CWD-only query/catalog leaked alpha table: {cwd_cat}"
    );

    let (st, cwd_list_cat) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "list_catalog" })),
        &[("X-Kernel-Cwd", beta_cwd.to_str().unwrap())],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        !cwd_list_cat["catalog"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["table_name"] == alpha_table),
        "CWD-only list_catalog leaked alpha table: {cwd_list_cat}"
    );
}

#[tokio::test]
async fn feedback_validation_cp_scope_guard_and_reflection_scan_isolation() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

    // Create alpha & beta workstreams and one alpha memory.
    for (slug, scope) in [
        ("ws-alpha-refl", "project:demo-alpha"),
        ("ws-beta-refl", "project:demo-beta"),
    ] {
        let (st, resp) = call_json(
            &app,
            Method::POST,
            "/api/v1/workstreams/manage",
            Some(json!({
                "action": "create",
                "slug": slug,
                "title": slug,
                "goal": "Isolation test",
                "scope_id": scope
            })),
            &[("X-Kernel-Scope", scope)],
        )
        .await;
        assert_eq!(st, StatusCode::OK, "ws create failed: {resp}");
    }
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/alpha.secret-mem",
        Some(json!({
            "title": "Alpha Secret",
            "layer": "principle",
            "status": "active",
            "freshness_profile": "conceptual",
            "description": "Alpha cobalt telemetry rule",
            "body": "Cobalt metric rule.",
            "scope_id": "project:demo-alpha"
        })),
        &[("X-Kernel-Scope", "project:demo-alpha")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 1. Oversized-only explicit `keys` (> 256 bytes) MUST fail with 400 Bad Request, never fall back!
    let huge_key = "k".repeat(300);
    let (st, bad_key) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/feedback",
        Some(json!({
            "trace_id": "trc_oversized_key",
            "outcome": "helpful",
            "keys": [huge_key]
        })),
        &[("X-Kernel-Scope", "project:demo-alpha")],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "oversized-only keys must 400: {bad_key}");

    // 2. Explicit `helpful` on alpha.secret-mem creates a CP trace; subsequent keyless `stale`
    //    MUST NOT treat explicit `helpful` targets as eligible stale targets -> 409!
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/feedback",
        Some(json!({
            "trace_id": "trc_helpful_only_cp",
            "outcome": "helpful",
            "keys": ["alpha.secret-mem"]
        })),
        &[("X-Kernel-Scope", "project:demo-alpha")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, cross_stale_409) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/feedback",
        Some(json!({
            "trace_id": "trc_helpful_only_cp",
            "outcome": "stale"
        })),
        &[("X-Kernel-Scope", "project:demo-alpha")],
    )
    .await;
    assert_eq!(
        st,
        StatusCode::CONFLICT,
        "explicit helpful target must not authorize keyless stale: {cross_stale_409}"
    );
    assert_eq!(cross_stale_409["code"], "trace_context_unavailable");

    // 3. Promoted CP trace owned by project:demo-alpha MUST block cross-scope beta keyless stale!
    let (st, loc_a) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": "cobalt", "scope": "project:demo-alpha" })),
        &[("X-Kernel-Scope", "project:demo-alpha")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let trc_cp_alpha = loc_a["trace_id"].as_str().unwrap().to_string();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/feedback",
        Some(json!({ "trace_id": trc_cp_alpha, "outcome": "helpful" })),
        &[("X-Kernel-Scope", "project:demo-alpha")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, beta_cp_409) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/feedback",
        Some(json!({ "trace_id": trc_cp_alpha, "outcome": "stale", "notes": "cross-scope probe" })),
        &[("X-Kernel-Scope", "project:demo-beta")],
    )
    .await;
    assert_eq!(
        st,
        StatusCode::CONFLICT,
        "beta must not mutate or inject stale proposals on alpha CP trace: {beta_cp_409}"
    );
    assert_eq!(beta_cp_409["code"], "trace_context_unavailable");

    // 4. `POST /api/v1/reflections` with `update_ws_cautions` targeting alpha's workstream
    //    via bare slug OR `payload.workstream_slug` MUST return 403 FORBIDDEN from beta!
    for body in [
        json!({
            "kind": "update_ws_cautions",
            "title": "Cross-project bare slug",
            "rationale": "probe",
            "target_memory_key": "ws-alpha-refl",
            "payload": { "add_caution": "never" }
        }),
        json!({
            "kind": "update_ws_cautions",
            "title": "Cross-project payload slug",
            "rationale": "probe",
            "target_memory_key": "ws-beta-refl",
            "payload": { "workstream_slug": "ws-alpha-refl", "add_caution": "never" }
        }),
    ] {
        let (st, resp) = call_json(
            &app,
            Method::POST,
            "/api/v1/reflections",
            Some(body),
            &[("X-Kernel-Scope", "project:demo-beta")],
        )
        .await;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "cross-project update_ws_cautions must return 403: {resp}"
        );
    }

    // 5. `reflection/scan` MUST NOT copy alpha learning evidence into a beta missed-term proposal
    //    AND MUST NOT merge 1 alpha + 1 beta undreamed transcript session into a recurring topic!
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings",
        Some(json!({
            "summary": "Alpha private quasarflux mitigation playbook",
            "learning_type": "insight",
            "details": "quasarflux internal shard token",
            "scope_id": "project:demo-alpha"
        })),
        &[("X-Kernel-Scope", "project:demo-alpha")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    store
        .append_monotonic_ops(
            kernel_core::ops::ActorRef::default(),
            Some("project:demo-beta"),
            vec![kernel_store::MonotonicOp::RecallTraceUpsert {
                trace_id: "trc_beta_missed_quasarflux".into(),
                session_id: None,
                question: "quasarflux".into(),
                step: Some(json!({
                    "kind": "locate",
                    "query": "quasarflux",
                    "term_doc_freq": { "quasarflux": 0 },
                    "hits": [],
                    "origin_provenance": kernel_store::TraceProvenance::Layered("project:demo-beta".into()).to_json_value()
                })),
                outcome: Some("missed".into()),
                notes: None,
                missing_target: Some("quasarflux".into()),
                timestamp: kernel_core::models::now_utc_rfc3339(),
            }],
        )
        .unwrap();

    // Seed 1 undreamed transcript session in alpha + 1 in beta mentioning `chronosphere`.
    for (sid, scope) in [
        ("ses_alpha_chrono", "project:demo-alpha"),
        ("ses_beta_chrono", "project:demo-beta"),
    ] {
        let jsonl_path = dir.path().join(format!("{sid}.jsonl"));
        let line = json!({
            "role": "user",
            "content": "Investigate chronosphere deployment latency spike today",
            "timestamp": "2026-01-18T10:00:00Z"
        });
        std::fs::write(&jsonl_path, format!("{line}\n")).unwrap();
        let (st, ing) = call_json(
            &app,
            Method::POST,
            "/api/v1/transcripts/ingest",
            Some(json!({
                "path": jsonl_path.to_string_lossy(),
                "host": "generic",
                "session_id": sid
            })),
            &[("X-Kernel-Scope", scope)],
        )
        .await;
        assert_eq!(st, StatusCode::OK, "transcript ingest failed: {ing}");
    }

    let (st, scan_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections/scan",
        Some(json!({})),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "reflection scan failed: {scan_resp}");

    let all_props = store
        .list_reflection_proposals(Some("pending"), 50, &kernel_core::scope::ScopeFilter::All)
        .unwrap();
    assert!(
        !all_props
            .iter()
            .any(|p| p.rationale.contains("quasarflux") || p.payload.to_string().contains("quasarflux")),
        "reflection scan leaked alpha learning evidence into beta missed-term proposal: {all_props:?}"
    );
    assert!(
        !all_props
            .iter()
            .any(|p| p.title.contains("chronosphere") || p.rationale.contains("chronosphere")),
        "reflection scan merged disjoint project transcript sessions into recurring topic: {all_props:?}"
    );
}
