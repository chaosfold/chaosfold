use crate::handlers_cov::call_json;
use http::{Method, StatusCode};
use kernel_core::protocol::{
    base64url_encode, HEADER_CWD, HEADER_SCOPE, HEADER_SCOPE_B64, HEADER_SESSION_ID,
};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use tempfile::tempdir;

async fn call_router(
    app: &axum::Router,
    tcp_token: Option<&str>,
    method: Method,
    uri: &str,
    body: Option<Value>,
    extra_headers: &[(&str, &str)],
) -> (StatusCode, Value) {
    let mut headers: Vec<(&str, String)> = Vec::new();
    if let Some(tok) = tcp_token {
        headers.push(("Host", "localhost:23653".to_string()));
        headers.push(("Origin", "http://localhost:23653".to_string()));
        headers.push(("Authorization", format!("Bearer {tok}")));
    }
    for (k, v) in extra_headers {
        headers.push((k, (*v).to_string()));
    }
    let borrowed: Vec<(&str, &str)> = headers.iter().map(|(k, v)| (*k, v.as_str())).collect();
    call_json(app, method, uri, body, &borrowed).await
}

fn init_git_repo_with_origin(dir: &Path, origin_url: &str) {
    fs::create_dir_all(dir).unwrap();
    let ok = Command::new("git")
        .args(["init", "-q"])
        .current_dir(dir)
        .status()
        .unwrap()
        .success();
    assert!(ok, "git init failed");
    let ok = Command::new("git")
        .args(["remote", "add", "origin", origin_url])
        .current_dir(dir)
        .status()
        .unwrap()
        .success();
    assert!(ok, "git remote add failed");
}

async fn run_baseline_suite(enforce_tcp_security: bool) {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 23653).unwrap();
    let token = state.auth_token.clone();
    let tcp_tok = if enforce_tcp_security {
        Some(token.as_str())
    } else {
        None
    };
    let app = build_router(state, enforce_tcp_security);
    let label = if enforce_tcp_security { "tcp" } else { "uds" };

    // 0. Prove TCP middleware vs UDS permissive routing independently of Host/Origin
    let (st_no_auth, _) = call_json(
        &app,
        Method::GET,
        "/api/v1/workstreams",
        None,
        &[("Host", "localhost:23653"), ("Origin", "http://localhost:23653")],
    )
    .await;
    if enforce_tcp_security {
        assert_eq!(
            st_no_auth,
            StatusCode::UNAUTHORIZED,
            "[tcp] unauthenticated protected request must return 401"
        );
        let (st_bad_host, _) = call_json(
            &app,
            Method::GET,
            "/api/v1/workstreams",
            None,
            &[
                ("Host", "attacker.example:23653"),
                ("Authorization", &format!("Bearer {token}")),
            ],
        )
        .await;
        assert_eq!(
            st_bad_host,
            StatusCode::FORBIDDEN,
            "[tcp] invalid Host must return 403 even with valid Bearer token"
        );
    } else {
        assert_eq!(
            st_no_auth,
            StatusCode::OK,
            "[uds] local socket request must not require TCP Bearer auth"
        );
    }

    // 1. Unknown action across all 4 flat manage endpoints MUST return 400 (never Axum 422)
    for (path, payload) in [
        ("/api/v1/assets/manage", json!({ "action": "unknown_op" })),
        ("/api/v1/views/manage", json!({ "action": "unknown_op" })),
        ("/api/v1/evals/manage", json!({ "action": "unknown_op" })),
        ("/api/v1/skills/manage", json!({ "action": "unknown_op" })),
    ] {
        let (st, resp) =
            call_router(&app, tcp_tok, Method::POST, path, Some(payload), &[]).await;
        assert_eq!(
            st, StatusCode::BAD_REQUEST,
            "[{label}] {path} unknown action must stay 400, got {st}: {resp}"
        );
    }

    // 2. Missing `action` on /api/v1/assets/manage defaults to register
    let sample_csv = dir.path().join("service_metrics.csv");
    fs::write(&sample_csv, "service,p99_ms\napi,12.5\n").unwrap();
    let (st, reg_resp) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "source_url": sample_csv.to_str().unwrap(),
            "title": "Service Metrics Baseline",
            "virtual_path": "Ops/Metrics"
        })),
        &[],
    )
    .await;
    assert_eq!(
        st, StatusCode::OK,
        "[{label}] missing-action assets/manage default register must succeed: {reg_resp}"
    );
    let asset_id = reg_resp["asset_id"]
        .as_str()
        .expect("asset_register must return asset_id")
        .to_string();

    // 3. Seed real dataset + real Dynamic View, prove success WITHOUT preconditions,
    //    then prove explicit revision preconditions (`"rev_1"`, `""`, `If-Match`) are rejected on classify & put_batch
    let (st, batch_ok) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put_batch",
            "items": [{
                "target": "data://shared/ops/service_metrics",
                "format": "jsonl",
                "content": "{\"service\":\"api\",\"p99_ms\":12.5}\n",
                "title": "Service Metrics Table"
            }]
        })),
        &[],
    )
    .await;
    assert_eq!(
        st, StatusCode::OK,
        "[{label}] valid non-empty put_batch without top-level precondition must succeed: {batch_ok}"
    );

    let view_spec = json!({
        "schema_v": 1,
        "mount": "nav",
        "title": "Service Overview",
        "inputs": { "m": "data://shared/ops/service_metrics" },
        "queries": {
            "main": { "sql": "SELECT service, p99_ms FROM m" }
        },
        "blocks": [
            {
                "id": "tbl",
                "type": "data_table",
                "title": "Metrics",
                "query": "main",
                "row_key": "service",
                "columns": [
                    { "key": "service", "label": "Service" },
                    { "key": "p99_ms", "label": "P99 ms" }
                ]
            }
        ]
    });
    let (st, view_ok) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "view://shared/ops/service_overview",
            "mount": "nav",
            "category": "Ops/Baseline",
            "content": view_spec.to_string()
        })),
        &[],
    )
    .await;
    assert_eq!(
        st, StatusCode::OK,
        "[{label}] seeding valid Dynamic View must succeed: {view_ok}"
    );

    // Confirm classify succeeds without preconditions first
    let (st, cls_ok) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "classify",
            "target": "view://shared/ops/service_overview",
            "category": "Ops/Baseline2"
        })),
        &[],
    )
    .await;
    assert_eq!(
        st, StatusCode::OK,
        "[{label}] views/manage classify without precondition must succeed: {cls_ok}"
    );

    for (rev_body, extra_hdrs, case_label) in [
        (
            json!({ "asset_id": asset_id, "virtual_path": "Ops/Renamed", "expected_revision": "rev_1" }),
            &[][..],
            "non-empty expected_revision",
        ),
        (
            json!({ "asset_id": asset_id, "virtual_path": "Ops/Renamed", "expected_revision": "" }),
            &[][..],
            "empty expected_revision",
        ),
        (
            json!({ "asset_id": asset_id, "virtual_path": "Ops/Renamed" }),
            &[("If-Match", "\"rev_1\"")][..],
            "If-Match header",
        ),
    ] {
        let (st, resp) = call_router(
            &app,
            tcp_tok,
            Method::POST,
            "/api/v1/assets/classify",
            Some(rev_body),
            extra_hdrs,
        )
        .await;
        assert_eq!(
            st, StatusCode::BAD_REQUEST,
            "[{label}] assets/classify must reject {case_label}: {resp}"
        );
        let msg = resp["error"].as_str().unwrap_or_default().to_lowercase();
        assert!(
            msg.contains("revision") || msg.contains("if-match"),
            "[{label}] assets/classify {case_label} 400 must cite revision/If-Match, got: {resp}"
        );
    }

    for (view_body, extra_hdrs, case_label) in [
        (
            json!({ "action": "classify", "target": "view://shared/ops/service_overview", "category": "Ops/X", "expected_revision": "rev_1" }),
            &[][..],
            "non-empty expected_revision",
        ),
        (
            json!({ "action": "classify", "target": "view://shared/ops/service_overview", "category": "Ops/X", "expected_revision": "" }),
            &[][..],
            "empty expected_revision",
        ),
        (
            json!({ "action": "classify", "target": "view://shared/ops/service_overview", "category": "Ops/X" }),
            &[("If-Match", "\"rev_1\"")][..],
            "If-Match header",
        ),
    ] {
        let (st, resp) = call_router(
            &app,
            tcp_tok,
            Method::POST,
            "/api/v1/views/manage",
            Some(view_body),
            extra_hdrs,
        )
        .await;
        assert_eq!(
            st, StatusCode::BAD_REQUEST,
            "[{label}] views/manage classify must reject {case_label}: {resp}"
        );
        let msg = resp["error"].as_str().unwrap_or_default().to_lowercase();
        assert!(
            msg.contains("revision") || msg.contains("if-match"),
            "[{label}] views/manage classify {case_label} 400 must cite revision/If-Match, got: {resp}"
        );
    }

    let valid_batch_items = json!([{
        "target": "data://shared/ops/service_metrics",
        "format": "jsonl",
        "content": "{\"service\":\"api\",\"p99_ms\":13.0}\n",
        "title": "Service Metrics Table"
    }]);
    for (batch_body, extra_hdrs, case_label) in [
        (
            json!({ "action": "put_batch", "expected_revision": "rev_1", "items": valid_batch_items }),
            &[][..],
            "non-empty expected_revision",
        ),
        (
            json!({ "action": "put_batch", "expected_revision": "", "items": valid_batch_items }),
            &[][..],
            "empty expected_revision",
        ),
        (
            json!({ "action": "put_batch", "items": valid_batch_items }),
            &[("If-Match", "\"rev_1\"")][..],
            "If-Match header",
        ),
    ] {
        let (st, resp) = call_router(
            &app,
            tcp_tok,
            Method::POST,
            "/api/v1/data/manage",
            Some(batch_body),
            extra_hdrs,
        )
        .await;
        assert_eq!(
            st, StatusCode::BAD_REQUEST,
            "[{label}] data/manage put_batch must reject top-level {case_label}: {resp}"
        );
        let msg = resp["error"].as_str().unwrap_or_default().to_lowercase();
        assert!(
            msg.contains("put_batch") && (msg.contains("expected_revision") || msg.contains("if-match")),
            "[{label}] data/manage put_batch {case_label} 400 must cite top-level precondition error, got: {resp}"
        );
    }

    // 4. CreateOnly (`""`), valid If-Match, stale If-Match (`revision_conflict` + state preserved), vs generic 409 (pinned close)
    let (st, ws1) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "baseline-ws",
            "title": "Baseline WS",
            "goal": "Lock pre-refactor router contracts",
            "expected_revision": ""
        })),
        &[(HEADER_SESSION_ID, "ses_baseline")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "[{label}] create-only ws must succeed: {ws1}");
    let rev1 = ws1["workstream"]["revision"].as_str().unwrap().to_string();

    let (st, dup_resp) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "baseline-ws",
            "title": "Duplicate WS",
            "expected_revision": ""
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "[{label}] duplicate create-only must 409: {dup_resp}");
    assert_eq!(dup_resp["error"], "revision_conflict");

    let quoted_rev1 = format!("\"{rev1}\"");
    let (st, ws2) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "baseline-ws",
            "goal": "Updated goal via If-Match"
        })),
        &[("If-Match", quoted_rev1.as_str())],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "[{label}] matching If-Match must succeed: {ws2}");
    let rev2 = ws2["workstream"]["revision"].as_str().unwrap().to_string();
    assert_ne!(rev1, rev2);

    let (st, stale_resp) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "baseline-ws",
            "goal": "Stale write"
        })),
        &[("If-Match", quoted_rev1.as_str())],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "[{label}] stale If-Match must 409: {stale_resp}");
    assert_eq!(stale_resp["error"], "revision_conflict");

    // Verify rejected stale write left persisted workstream completely untouched
    let (st_after, ws_after) = call_router(
        &app,
        tcp_tok,
        Method::GET,
        "/api/v1/workstreams/baseline-ws",
        None,
        &[],
    )
    .await;
    assert_eq!(st_after, StatusCode::OK);
    assert_eq!(ws_after["workstream"]["revision"], rev2);
    assert_eq!(ws_after["workstream"]["goal"], "Updated goal via If-Match");

    // Pin workstream, then attempt close -> generic 409 (NOT revision_conflict)
    let (st, pin_resp) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "pin", "slug": "baseline-ws" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "[{label}] pin must succeed: {pin_resp}");

    let (st, pinned_close) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "update", "slug": "baseline-ws", "status": "done" })),
        &[],
    )
    .await;
    assert_eq!(
        st, StatusCode::CONFLICT,
        "[{label}] closing pinned workstream must 409: {pinned_close}"
    );
    assert_ne!(
        pinned_close["error"], "revision_conflict",
        "[{label}] pinned close 409 must remain distinguishable from revision_conflict: {pinned_close}"
    );

    // 5. Scoped reads via X-Kernel-Scope, X-Kernel-Scope-B64, independent X-Kernel-Cwd, and malformed B64 fail-closed
    let scope_a = "project:github.com/demo-lab/team-alpha";
    let scope_b = "project:github.com/demo-lab/team-beta";
    let cwd_repo_dir = dir.path().join("team-alpha-repo");
    init_git_repo_with_origin(&cwd_repo_dir, "https://github.com/demo-lab/team-alpha.git");

    for (key, scope) in [("alpha.baseline", scope_a), ("beta.baseline", scope_b)] {
        let (st, resp) = call_router(
            &app,
            tcp_tok,
            Method::PUT,
            &format!("/api/v1/memories/{key}"),
            Some(json!({
                "title": key,
                "body": "baseline body",
                "scope_id": scope,
                "is_init": true
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK, "[{label}] seed memory {key} failed: {resp}");
    }

    // Explicit X-Kernel-Scope header alone
    let (st_raw, nav_raw) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/memories/navigate",
        Some(json!({ "scope": "project" })),
        &[(HEADER_SCOPE, scope_a)],
    )
    .await;
    assert_eq!(st_raw, StatusCode::OK, "[{label}] raw scope header navigate failed: {nav_raw}");
    let raw_keys: Vec<&str> = nav_raw["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|n| n["key"].as_str())
        .collect();
    assert_eq!(raw_keys, vec!["alpha.baseline"]);

    // Independent X-Kernel-Cwd alone (no X-Kernel-Scope) resolves team-alpha via resolve_read_scope_with_cwd_fallback
    let (st_seed_dp, seed_dp) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/ops/cwd_scoped_metrics",
            "scope": scope_a,
            "format": "jsonl",
            "content": "{\"service\":\"alpha\",\"p99_ms\":9.0}\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st_seed_dp, StatusCode::OK, "[{label}] seed scoped dataset failed: {seed_dp}");

    let (st_cwd, ls_cwd) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "ls", "scope": "project" })),
        &[(HEADER_CWD, cwd_repo_dir.to_str().unwrap())],
    )
    .await;
    assert_eq!(st_cwd, StatusCode::OK, "[{label}] cwd-only data/manage ls failed: {ls_cwd}");
    let cwd_uris: Vec<&str> = ls_cwd["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["uri"].as_str())
        .collect();
    assert!(
        cwd_uris.contains(&"data://shared/ops/cwd_scoped_metrics"),
        "[{label}] cwd-only project scope must find team-alpha dataset, got: {ls_cwd}"
    );
    let (st_other, ls_other) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "ls", "scope": "project" })),
        &[(HEADER_SCOPE, scope_b)],
    )
    .await;
    assert_eq!(st_other, StatusCode::OK);
    let other_uris: Vec<&str> = ls_other["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["uri"].as_str())
        .collect();
    assert!(
        !other_uris.contains(&"data://shared/ops/cwd_scoped_metrics"),
        "[{label}] scope_b must not see team-alpha dataset: {ls_other}"
    );

    // Base64URL companion header X-Kernel-Scope-B64
    let scope_b64 = base64url_encode(scope_b.as_bytes());
    let (st_b64, nav_b64) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/memories/navigate",
        Some(json!({ "scope": "project" })),
        &[(HEADER_SCOPE_B64, scope_b64.as_str())],
    )
    .await;
    assert_eq!(st_b64, StatusCode::OK, "[{label}] b64 scope header navigate failed: {nav_b64}");
    let b64_keys: Vec<&str> = nav_b64["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|n| n["key"].as_str())
        .collect();
    assert_eq!(b64_keys, vec!["beta.baseline"]);

    // Malformed X-Kernel-Scope-B64 with the EXACT same valid body MUST fail closed 400 with header error
    let (st_bad, bad_resp) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/memories/navigate",
        Some(json!({ "scope": "project" })),
        &[(HEADER_SCOPE_B64, "!!!not-valid-base64!!!")],
    )
    .await;
    assert_eq!(
        st_bad, StatusCode::BAD_REQUEST,
        "[{label}] malformed X-Kernel-Scope-B64 must fail closed 400: {bad_resp}"
    );
    let bad_msg = bad_resp["error"].as_str().unwrap_or_default().to_lowercase();
    assert!(
        bad_msg.contains("x-kernel-scope-b64") || bad_msg.contains("base64"),
        "[{label}] malformed B64 400 must cite header error, got: {bad_resp}"
    );
}

#[tokio::test]
async fn pre_refactor_differential_router_baselines_uds_and_tcp() {
    run_baseline_suite(false).await;
    run_baseline_suite(true).await;
}
