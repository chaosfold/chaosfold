use crate::support::call_json;
use axum::http::{Method, StatusCode};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;

#[tokio::test]
async fn w4_1_seam01_broken_view_422_exposes_revision_and_archive_broken_enforces_cas() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let uds_app = build_router(state.clone(), false);
    let tcp_app = build_router(state.clone(), true);
    let cookie = format!("wb_auth={}", state.auth_token);

    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/service_metrics",
            "format": "csv",
            "content": "service,p99_ms\nSVC-A,120.5\nSVC-B,240.0\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let spec = json!({
        "schema_v": 1,
        "title": "Service Metrics Monitor",
        "inputs": { "m": "data://shared/ops/service_metrics" },
        "queries": {
            "main": {
                "sql": "SELECT service, p99_ms FROM m",
                "assertions": [
                    { "id": "min1", "severity": "error", "rule": { "type": "min_rows", "value": 1 } }
                ]
            }
        },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    });
    let (st, put_res) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/service_metrics_view",
            "content": serde_json::to_string(&spec).unwrap()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "view put failed: {}", put_res);
    let view_rev = store
        .get_recipe_by_id_or_uri("view://shared/ops/service_metrics_view")
        .unwrap()
        .unwrap()
        .revision;

    // Disable input dataset so `GET /api/v1/views/run` fails with 422 structured validation diagnostics.
    let (st, dis_res) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "disable",
            "asset_id": "data://shared/ops/service_metrics",
            "reason": "retired source"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "disable failed: {}", dis_res);

    let (st, run_err) = call_json(
        &uds_app,
        Method::GET,
        "/api/v1/views/run?target=%40shared%2Fops%2Fservice_metrics_view",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(run_err["view_uri"], "view://shared/ops/service_metrics_view");
    assert_eq!(run_err["view_revision"], view_rev);
    assert_eq!(run_err["archivable"], true);
    let diags = run_err["diagnostics"].as_array().expect("diagnostics array");
    assert!(
        diags
            .iter()
            .any(|d| d["code"] == "INACTIVE_INPUT_DATASET"),
        "expected INACTIVE_INPUT_DATASET diagnostic: {:?}",
        diags
    );

    let browser_headers = [
        ("host", "127.0.0.1:23653"),
        ("origin", "http://127.0.0.1:23653"),
        ("cookie", cookie.as_str()),
    ];

    // Stale expected_revision MUST be rejected with 409 Conflict!
    let (st, conflict) = call_json(
        &tcp_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "archive_broken",
            "target": "@shared/ops/service_metrics_view",
            "expected_revision": "stale-rev-from-earlier-load"
        })),
        &browser_headers,
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "expected 409: {}", conflict);
    assert_eq!(conflict["error"], "revision_conflict");
    assert_eq!(
        store
            .get_recipe_by_id_or_uri("view://shared/ops/service_metrics_view")
            .unwrap()
            .unwrap()
            .verification_status,
        "verified"
    );

    // CAS hardening: if another client re-enables the input dataset
    // while view.revision is UNCHANGED, archive_broken MUST reject with 409 Conflict instead of
    // archiving a healthy view!
    let (st, re_en) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "enable",
            "asset_id": "data://shared/ops/service_metrics"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "re-enable failed: {}", re_en);
    let (st, repaired_conflict) = call_json(
        &tcp_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "archive_broken",
            "target": "@shared/ops/service_metrics_view",
            "expected_revision": view_rev
        })),
        &browser_headers,
    )
    .await;
    assert_eq!(
        st,
        StatusCode::CONFLICT,
        "archive_broken must reject concurrently repaired view with 409: {}",
        repaired_conflict
    );
    assert_eq!(
        store
            .get_recipe_by_id_or_uri("view://shared/ops/service_metrics_view")
            .unwrap()
            .unwrap()
            .verification_status,
        "verified"
    );

    // Disable input dataset again so view is genuinely broken; matching revision archives cleanly.
    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "disable",
            "asset_id": "data://shared/ops/service_metrics",
            "reason": "retired again"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, archived) = call_json(
        &tcp_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "archive_broken",
            "target": "@shared/ops/service_metrics_view",
            "expected_revision": view_rev
        })),
        &browser_headers,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "archive failed: {}", archived);
    assert_eq!(archived["verification_status"], "archived");
}

#[tokio::test]
async fn w4_1_seam04_s701_s712_http_cas_and_promote_append_contracts() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let uds_app = build_router(state, false);

    // 1. SEAM_04: describe returns transactional committed AssetRecord + enforces CAS.
    let sample_csv = dir.path().join("metrics.csv");
    fs::write(&sample_csv, "service,p99_ms\nSVC-A,110\n").unwrap();
    let (st, reg) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({
            "source_url": sample_csv.to_string_lossy(),
            "title": "Initial Metrics"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "register failed: {}", reg);
    let asset_id = reg["asset_id"].as_str().unwrap().to_string();
    let rev1 = store.get_asset_by_id(&asset_id).unwrap().unwrap().revision;

    let (st, desc) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "describe",
            "asset_id": asset_id,
            "title": "Curated Metrics",
            "expected_revision": rev1
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "describe failed: {}", desc);
    let rev2 = desc["asset"]["revision"].as_str().unwrap().to_string();
    assert_ne!(rev2, rev1);
    assert_eq!(desc["asset"]["title"], "Curated Metrics");
    assert_eq!(
        store.get_asset_by_id(&asset_id).unwrap().unwrap().revision,
        rev2
    );

    let (st, stale_desc) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "describe",
            "asset_id": asset_id,
            "title": "Stale Overwrite",
            "expected_revision": rev1
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "expected 409: {}", stale_desc);

    // 2. S7_01: promote_append preserves existing memory, requires expected_revision & active learning.
    let (st, seed_mem) = call_json(
        &uds_app,
        Method::PUT,
        "/api/v1/memories/ops.w4.guide",
        Some(json!({
            "title": "Existing Ops Guide",
            "description": "Original description",
            "body": "Original operational guidance.",
            "layer": "detailed",
            "freshness_profile": "conceptual",
            "add_tags": ["ops"],
            "scope_id": "personal"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "seed memory failed: {}", seed_mem);
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::LearningCapture {
                    id: "lrn_w4_active".into(),
                    external_dl_id: Some("DL-W4-1".into()),
                    timestamp: "2026-02-10T10:01:00Z".into(),
                    source_workstream_id: None,
                    source_slug: "demo-lab".into(),
                    source_sections: String::new(),
                    learning_type: "correction".into(),
                    pattern_key: "ops.w4.guide".into(),
                    summary: "Check queue depth before retry".into(),
                    details: String::new(),
                    why_reusable: String::new(),
                    suggested_targets: vec!["ops.w4.guide".into()],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::LearningCapture {
                    id: "lrn_w4_archived".into(),
                    external_dl_id: Some("DL-W4-2".into()),
                    timestamp: "2026-02-10T10:02:00Z".into(),
                    source_workstream_id: None,
                    source_slug: "demo-lab".into(),
                    source_sections: String::new(),
                    learning_type: "correction".into(),
                    pattern_key: "ops.w4.guide".into(),
                    summary: "Archived item".into(),
                    details: String::new(),
                    why_reusable: String::new(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "archived".into(),
                    promoted_memory_ids: vec![],
                },
            ],
        )
        .unwrap();
    let mem_rev = store.get_memory("ops.w4.guide").unwrap().unwrap().revision;

    let (st, _) = call_json(
        &uds_app,
        Method::PUT,
        "/api/v1/memories/ops.w4.guide",
        Some(json!({
            "promote_append": true,
            "body": "Appended note",
            "promote_learning_ids": ["lrn_w4_active"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = call_json(
        &uds_app,
        Method::PUT,
        "/api/v1/memories/ops.w4.guide",
        Some(json!({
            "promote_append": true,
            "expected_revision": mem_rev,
            "body": "Appended note",
            "promote_learning_ids": ["lrn_does_not_exist"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, _) = call_json(
        &uds_app,
        Method::PUT,
        "/api/v1/memories/ops.w4.guide",
        Some(json!({
            "promote_append": true,
            "expected_revision": mem_rev,
            "body": "Appended note",
            "promote_learning_ids": ["lrn_w4_archived"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    let (st, ok_promote) = call_json(
        &uds_app,
        Method::PUT,
        "/api/v1/memories/ops.w4.guide",
        Some(json!({
            "promote_append": true,
            "expected_revision": mem_rev,
            "title": "Should Not Clobber",
            "description": "Should Not Clobber Desc",
            "body": "Check queue depth before retry.",
            "source_learning_ids": ["DL-W4-1"],
            "promote_learning_ids": ["lrn_w4_active"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "promote_append failed: {}", ok_promote);
    assert_eq!(ok_promote["memory"]["title"], "Existing Ops Guide");
    let merged_body = ok_promote["memory"]["body"].as_str().unwrap();
    assert!(merged_body.contains("Original operational guidance."));
    assert!(merged_body.contains("Check queue depth before retry."));
    assert_eq!(
        store.get_learning("lrn_w4_active").unwrap().unwrap().status,
        "promoted"
    );

    // 3. S7_12: eval record with expected_revision: "" enforces create-only precondition.
    let (st, ev1) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({
            "action": "record",
            "case_id": "eval.w4.create_only",
            "question": "What is the SLO?",
            "answer": "p99 < 250ms",
            "expected_revision": ""
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "eval create failed: {}", ev1);

    let (st, ev_dup) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({
            "action": "record",
            "case_id": "eval.w4.create_only",
            "question": "Clobbered question?",
            "answer": "Wrong",
            "expected_revision": ""
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "expected 409: {}", ev_dup);
    assert_eq!(ev_dup["error"], "revision_conflict");
}
