use crate::handlers_cov::call_json;
use axum::body::{to_bytes, Body};
use http::{header, HeaderValue, Method, Request, StatusCode};
use kernel_core::protocol::{HEADER_CWD, HEADER_SCOPE};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use tempfile::tempdir;
use tower::ServiceExt;

async fn call_with_raw_headers(
    app: &axum::Router,
    tcp_token: Option<&str>,
    method: Method,
    uri: &str,
    body: Option<Value>,
    headers: &[(&str, HeaderValue)],
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(tok) = tcp_token {
        builder = builder
            .header("Host", "localhost:23653")
            .header("Origin", "http://localhost:23653")
            .header("Authorization", format!("Bearer {tok}"));
    }
    for (k, v) in headers {
        builder = builder.header(*k, v.clone());
    }
    let req = match body {
        Some(v) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&v).unwrap()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let val = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "_raw": String::from_utf8_lossy(&bytes).to_string() }));
    (status, val)
}

fn init_git_repo(dir: &Path, origin_url: &str) {
    fs::create_dir_all(dir).unwrap();
    assert!(Command::new("git")
        .args(["init", "-q"])
        .current_dir(dir)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args(["remote", "add", "origin", origin_url])
        .current_dir(dir)
        .status()
        .unwrap()
        .success());
}

async fn run_strict_if_match_matrix(enforce_tcp_security: bool) {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store, 23653).unwrap();
    let token = state.auth_token.clone();
    let tcp_tok = enforce_tcp_security.then_some(token.as_str());
    let app = build_router(state, enforce_tcp_security);
    let label = if enforce_tcp_security { "tcp" } else { "uds" };

    // 1. Malformed / duplicate / non-ASCII / wildcard / comma / unbalanced-quote If-Match headers
    //    must fail closed with 400 Bad Request inside validate_context_headers_middleware
    let bad_cases: Vec<(&str, Vec<(&str, HeaderValue)>)> = vec![
        (
            "duplicate If-Match headers",
            vec![
                ("If-Match", HeaderValue::from_static("\"rev_a\"")),
                ("If-Match", HeaderValue::from_static("\"rev_b\"")),
            ],
        ),
        (
            "non-ASCII If-Match bytes",
            vec![("If-Match", HeaderValue::from_bytes(b"rev_\xff").unwrap())],
        ),
        ("empty If-Match", vec![("If-Match", HeaderValue::from_static(""))]),
        (
            "empty quoted If-Match",
            vec![("If-Match", HeaderValue::from_static("\"\""))],
        ),
        (
            "wildcard If-Match",
            vec![("If-Match", HeaderValue::from_static("*"))],
        ),
        (
            "comma list If-Match",
            vec![("If-Match", HeaderValue::from_static("\"rev_a\", \"rev_b\""))],
        ),
        (
            "weak ETag If-Match",
            vec![("If-Match", HeaderValue::from_static("W/\"rev_a\""))],
        ),
        (
            "repeated quote runs",
            vec![("If-Match", HeaderValue::from_static("\"\"\"rev_a\"\"\""))],
        ),
        (
            "unbalanced quote",
            vec![("If-Match", HeaderValue::from_static("\"rev_a"))],
        ),
    ];
    for (case_name, hdrs) in bad_cases {
        let (st, resp) = call_with_raw_headers(
            &app,
            tcp_tok,
            Method::GET,
            "/api/v1/workstreams",
            None,
            &hdrs,
        )
        .await;
        assert_eq!(
            st,
            StatusCode::BAD_REQUEST,
            "[{label}] {case_name} must fail closed 400: {resp}"
        );
    }

    // 2. Conflicting If-Match vs body expected_revision (including If-Match + "" CreateOnly)
    //    must return 400 Bad Request uniformly across every mutable resource endpoint
    let conflict_endpoints: Vec<(Method, &str, Value)> = vec![
        (
            Method::PUT,
            "/api/v1/memories/demo.conflict",
            json!({ "title": "t", "body": "b", "expected_revision": "rev_body" }),
        ),
        (
            Method::PUT,
            "/api/v1/memories/demo.conflict",
            json!({ "title": "t", "body": "b", "expected_revision": "" }),
        ),
        (
            Method::POST,
            "/api/v1/workstreams/manage",
            json!({ "action": "create", "slug": "demo-c", "title": "t", "expected_revision": "" }),
        ),
        (
            Method::POST,
            "/api/v1/todos/manage",
            json!({ "action": "create", "title": "t", "expected_revision": "" }),
        ),
        (
            Method::PUT,
            "/api/v1/daily/2026-01-15",
            json!({ "body": "hello", "expected_revision": "" }),
        ),
        (
            Method::POST,
            "/api/v1/learnings/lrn_x/status",
            json!({ "status": "archived", "expected_revision": "rev_body" }),
        ),
        (
            Method::POST,
            "/api/v1/evals/manage",
            json!({ "action": "record", "case_id": "eval_x", "query": "q", "expected_revision": "" }),
        ),
        (
            Method::POST,
            "/api/v1/assets/manage",
            json!({ "action": "describe", "asset_id": "ast_x", "expected_revision": "rev_body" }),
        ),
        (
            Method::POST,
            "/api/v1/views/manage",
            json!({ "action": "put", "target": "view://shared/ops/c", "content": "{}", "expected_revision": "" }),
        ),
        (
            Method::POST,
            "/api/v1/data/manage",
            json!({ "action": "put", "target": "data://shared/ops/c", "format": "jsonl", "content": "", "expected_revision": "" }),
        ),
        (
            Method::POST,
            "/api/v1/query",
            json!({ "action": "save_recipe", "uri": "recipe://ops/c", "body": "SELECT 1", "expected_revision": "" }),
        ),
        (
            Method::POST,
            "/api/v1/skills/manage",
            json!({ "action": "save", "path": "/tmp/nope", "expected_revision": "" }),
        ),
    ];
    for (method, path, body) in conflict_endpoints {
        let (st, resp) = call_with_raw_headers(
            &app,
            tcp_tok,
            method,
            path,
            Some(body),
            &[("If-Match", HeaderValue::from_static("\"rev_header\""))],
        )
        .await;
        assert_eq!(
            st,
            StatusCode::BAD_REQUEST,
            "[{label}] conflicting If-Match vs expected_revision on {path} must return 400: {resp}"
        );
        let msg = resp["error"].as_str().unwrap_or_default().to_lowercase();
        assert!(
            msg.contains("if-match") || msg.contains("expected_revision"),
            "[{label}] conflict error on {path} must cite If-Match/expected_revision, got: {resp}"
        );
    }
}

#[tokio::test]
async fn wave_b_strict_if_match_and_conflict_matrix_uds_and_tcp() {
    run_strict_if_match_matrix(false).await;
    run_strict_if_match_matrix(true).await;
}

#[tokio::test]
async fn wave_b_skill_save_enforces_precondition_before_fs_side_effects() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 23653).unwrap();
    let app = build_router(state.clone(), false);

    let skill_dir = dir.path().join("demo-skill");
    fs::create_dir_all(&skill_dir).unwrap();
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: demo-skill\ndescription: v1 skill\n---\n# Demo Skill v1\n",
    )
    .unwrap();

    // Create-only save succeeds on first save
    let (st, saved1) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "save",
            "path": skill_dir.to_str().unwrap(),
            "expected_revision": ""
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "initial create-only skill save failed: {saved1}");
    let uri = saved1["uri"].as_str().unwrap().to_string();
    let rev1 = store.get_asset(&uri).unwrap().unwrap().revision;

    // Duplicate create-only (`""`) or stale `If-Match` MUST return 409 revision_conflict BEFORE
    // touching the host skill directory even when `detach_host: true`
    let (st_dup, dup_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "save",
            "path": skill_dir.to_str().unwrap(),
            "expected_revision": "",
            "detach_host": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_dup, StatusCode::CONFLICT, "duplicate create-only must 409: {dup_resp}");
    assert_eq!(dup_resp["error"], "revision_conflict");
    assert!(
        skill_dir.join("SKILL.md").is_file(),
        "failed create-only precondition must never detach or delete host skill files"
    );

    let (st_stale, stale_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "save",
            "path": skill_dir.to_str().unwrap(),
            "detach_host": true
        })),
        &[("If-Match", "\"stale_rev\"")],
    )
    .await;
    assert_eq!(st_stale, StatusCode::CONFLICT, "stale If-Match must 409: {stale_resp}");
    assert_eq!(stale_resp["error"], "revision_conflict");
    assert!(skill_dir.join("SKILL.md").is_file());

    // Valid matching If-Match succeeds
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: demo-skill\ndescription: v2 skill\n---\n# Demo Skill v2\n",
    )
    .unwrap();
    let quoted_rev1 = format!("\"{rev1}\"");
    let (st_ok, saved2) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "save",
            "path": skill_dir.to_str().unwrap()
        })),
        &[("If-Match", quoted_rev1.as_str())],
    )
    .await;
    assert_eq!(st_ok, StatusCode::OK, "matching If-Match skill save must succeed: {saved2}");

    // Metadata-only save (identical bundle files, updated title) MUST report changed=true
    // and emit asset_registered SSE with the new revision; identical re-save emits zero SSE
    let mut rx = state.events_tx.subscribe();
    let (st_meta, saved_meta) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "save",
            "path": skill_dir.to_str().unwrap(),
            "title": "Demo Skill Renamed"
        })),
        &[],
    )
    .await;
    assert_eq!(st_meta, StatusCode::OK, "metadata-only skill save failed: {saved_meta}");
    assert_eq!(saved_meta["changed"], true);
    let ev_meta = rx
        .try_recv()
        .expect("metadata-only skill save must emit asset_registered SSE");
    assert_eq!(ev_meta.event_type, "asset_registered");
    assert!(ev_meta.revision.is_some());

    let (st_same, saved_same) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "save",
            "path": skill_dir.to_str().unwrap(),
            "title": "Demo Skill Renamed"
        })),
        &[],
    )
    .await;
    assert_eq!(st_same, StatusCode::OK, "identical skill re-save failed: {saved_same}");
    assert_eq!(saved_same["changed"], false);
    assert!(
        rx.try_recv().is_err(),
        "identical skill re-save must not emit spurious SSE event"
    );
}

#[tokio::test]
async fn wave_b_views_run_honors_cwd_fallback_and_gated_sse_suppresses_noops() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 23653).unwrap();
    let app = build_router(state.clone(), false);

    // 1. GET /api/v1/views/run derives project scope from X-Kernel-Cwd when X-Kernel-Scope is absent
    //    and resolves the project workstream for `@ws/<name>` shorthands
    let scope_alpha = "project:github.com/demo-lab/team-alpha";
    let scope_beta = "project:github.com/demo-lab/team-beta";
    let alpha_repo = dir.path().join("team-alpha-repo");
    init_git_repo(&alpha_repo, "https://github.com/demo-lab/team-alpha.git");

    let (st_ws, resp_ws) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "alpha-ws",
            "title": "Alpha WS",
            "goal": "Verify views/run CWD fallback"
        })),
        &[(HEADER_SCOPE, scope_alpha)],
    )
    .await;
    assert_eq!(st_ws, StatusCode::OK, "seed workstream failed: {resp_ws}");

    let (st_data, resp_data) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/ops/service_metrics",
            "scope": scope_alpha,
            "format": "jsonl",
            "content": "{\"service\":\"api\",\"p99_ms\":11.2}\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st_data, StatusCode::OK, "seed dataset failed: {resp_data}");

    let view_spec = json!({
        "schema_v": 1,
        "mount": "ws",
        "title": "Alpha Metrics View",
        "inputs": { "m": "data://shared/ops/service_metrics" },
        "queries": { "main": { "sql": "SELECT service, p99_ms FROM m" } },
        "blocks": [{
            "id": "tbl",
            "type": "data_table",
            "title": "Metrics",
            "query": "main",
            "row_key": "service",
            "columns": [
                { "key": "service", "label": "Service" },
                { "key": "p99_ms", "label": "P99" }
            ]
        }]
    });
    let (st_put, resp_put) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "view://ws/alpha-ws/alpha_view",
            "scope": scope_alpha,
            "mount": "ws",
            "content": view_spec.to_string()
        })),
        &[],
    )
    .await;
    assert_eq!(st_put, StatusCode::OK, "seed view failed: {resp_put}");

    let (st_run_cwd, run_cwd) = call_json(
        &app,
        Method::GET,
        "/api/v1/views/run?target=@ws/alpha_view",
        None,
        &[(HEADER_CWD, alpha_repo.to_str().unwrap())],
    )
    .await;
    assert_eq!(
        st_run_cwd,
        StatusCode::OK,
        "GET /api/v1/views/run must honor X-Kernel-Cwd fallback for @ws shorthand: {run_cwd}"
    );
    assert_eq!(run_cwd["uri"], "view://ws/alpha-ws/alpha_view");

    let (st_run_other, _) = call_json(
        &app,
        Method::GET,
        "/api/v1/views/run?target=@ws/alpha_view",
        None,
        &[(HEADER_SCOPE, scope_beta)],
    )
    .await;
    assert_eq!(
        st_run_other,
        StatusCode::BAD_REQUEST,
        "scope_beta without an active workstream must not resolve alpha-ws @ws shorthand"
    );

    // 2. Gated SSE: idempotent repeat learning archive must NOT emit a duplicate learning_updated event
    let (st_lrn, lrn_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings",
        Some(json!({
            "summary": "Check p99_ms regression",
            "learning_type": "correction"
        })),
        &[],
    )
    .await;
    assert_eq!(st_lrn, StatusCode::OK, "capture learning failed: {lrn_resp}");
    let lrn_id = lrn_resp["id"].as_str().unwrap().to_string();

    let mut rx = state.events_tx.subscribe();
    let (st_arch1, _) = call_json(
        &app,
        Method::POST,
        &format!("/api/v1/learnings/{lrn_id}/status"),
        Some(json!({ "status": "archived" })),
        &[],
    )
    .await;
    assert_eq!(st_arch1, StatusCode::OK);
    let ev1 = rx.try_recv().expect("first archive must emit learning_updated SSE");
    assert_eq!(ev1.event_type, "learning_updated");
    assert_eq!(ev1.entity_id, lrn_id);

    // Second identical archive -> no persisted state change -> zero SSE emission
    let (st_arch2, _) = call_json(
        &app,
        Method::POST,
        &format!("/api/v1/learnings/{lrn_id}/status"),
        Some(json!({ "status": "archived" })),
        &[],
    )
    .await;
    assert_eq!(st_arch2, StatusCode::OK);
    assert!(
        rx.try_recv().is_err(),
        "idempotent no-op learning archive must not emit spurious SSE event"
    );

    // 3. First live no-op `inbox -> inbox` status update emits zero SSE, and explicit archive IDs
    //    enforce X-Kernel-Scope isolation
    let (st_lrn2, lrn2_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings",
        Some(json!({
            "summary": "Alpha-only learning",
            "learning_type": "observation",
            "scope_id": scope_alpha
        })),
        &[],
    )
    .await;
    assert_eq!(st_lrn2, StatusCode::OK, "capture alpha learning failed: {lrn2_resp}");
    let lrn2_id = lrn2_resp["id"].as_str().unwrap().to_string();
    let _ = rx.try_recv(); // drain learning_captured

    let (st_noop, _) = call_json(
        &app,
        Method::POST,
        &format!("/api/v1/learnings/{lrn2_id}/status"),
        Some(json!({ "status": "inbox" })),
        &[],
    )
    .await;
    assert_eq!(st_noop, StatusCode::OK);
    assert!(
        rx.try_recv().is_err(),
        "first live no-op inbox->inbox update must not emit spurious SSE event"
    );

    let (st_cross, cross_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings/archive-batch",
        Some(json!({ "ids": [lrn2_id], "dry_run": true })),
        &[(HEADER_SCOPE, scope_beta)],
    )
    .await;
    assert_eq!(st_cross, StatusCode::OK);
    assert_eq!(
        cross_resp["matched_count"], 0,
        "explicit ids in archive-batch must honor X-Kernel-Scope: {cross_resp}"
    );

    // 4. Unsupported explicit preconditions fail closed with 400 Bad Request
    for (path, body) in [
        (
            "/api/v1/query",
            json!({
                "action": "run_assertions",
                "target_table": "m",
                "assertions": [],
                "expected_revision": "rev_x"
            }),
        ),
        (
            "/api/v1/learnings/archive-batch",
            json!({ "ids": [lrn2_id], "dry_run": true }),
        ),
        (
            "/api/v1/workstreams/manage",
            json!({ "action": "bind", "slug": "alpha-ws" }),
        ),
        (
            "/api/v1/assets/candidates/dismiss",
            json!({ "path": "/tmp/demo.csv" }),
        ),
    ] {
        let (st, resp) = call_json(
            &app,
            Method::POST,
            path,
            Some(body),
            &[("If-Match", "\"rev_x\"")],
        )
        .await;
        assert_eq!(
            st,
            StatusCode::BAD_REQUEST,
            "unsupported explicit precondition on {path} must fail closed 400: {resp}"
        );
    }
}

#[tokio::test]
async fn h1_s4_01_s4_02_s4_09_overflow_managed_skill_ownership_and_concrete_write_scopes() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 23653).unwrap();
    let app = build_router(state, false);

    // 1. S4_01: Extreme relative `--before` day offsets fail closed with 400 Bad Request (no panic!)
    for bad_before in ["1000000000d", "9999999999999999999999d"] {
        let (st, resp) = call_json(
            &app,
            Method::POST,
            "/api/v1/learnings/archive-batch",
            Some(json!({ "before": bad_before, "dry_run": true })),
            &[],
        )
        .await;
        assert_eq!(
            st,
            StatusCode::BAD_REQUEST,
            "S4_01: extreme --before '{bad_before}' must return 400 without panicking: {resp}"
        );
    }

    // 2. S4_02: External skill -> modify & push -> portable managed metadata + immune to external revert/refresh
    let ext_skill_dir = dir.path().join("demo-lab-ext-skill");
    fs::create_dir_all(&ext_skill_dir).unwrap();
    let v1_md = "---\nname: demo-ext-skill\ndescription: External v1\n---\n# External Skill v1\n";
    let v2_md = "---\nname: demo-ext-skill\ndescription: Managed v2\n---\n# Managed Skill v2\n";
    fs::write(ext_skill_dir.join("SKILL.md"), v1_md).unwrap();

    let (st_reg, reg_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({
            "source_url": format!("file://{}", ext_skill_dir.display()),
            "uri": "skill://demo-lab/demo-ext-skill",
            "title": "Demo External Skill"
        })),
        &[],
    )
    .await;
    assert_eq!(st_reg, StatusCode::OK, "register external skill failed: {reg_resp}");
    let reg_asset = store
        .get_asset("skill://demo-lab/demo-ext-skill")
        .unwrap()
        .expect("registered external skill asset must exist");
    let skill_id = reg_asset.id.clone();
    assert_eq!(reg_asset.storage_mode, "external");

    // 2a. Identical-content `skill push` on an external skill transitions ownership to managed
    let (st_mig, mig_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "push",
            "target": "skill://demo-lab/demo-ext-skill",
            "path": ext_skill_dir.to_str().unwrap()
        })),
        &[],
    )
    .await;
    assert_eq!(st_mig, StatusCode::OK, "identical-content external->managed push failed: {mig_resp}");
    assert_eq!(mig_resp["pushed"], true);
    let after_mig = store.get_asset(&skill_id).unwrap().unwrap();
    assert_eq!(after_mig.storage_mode, "managed");
    assert_eq!(after_mig.mount_name, "control_plane");
    assert_eq!(after_mig.source_url, "./skills/demo-ext-skill");
    assert_eq!(after_mig.remote_prefix, "./skills/demo-ext-skill");

    // Second identical `skill push` on the now-managed skill is a clean no-op (zero version bump!)
    let (st_noop, noop_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "push",
            "target": "skill://demo-lab/demo-ext-skill",
            "path": ext_skill_dir.to_str().unwrap()
        })),
        &[],
    )
    .await;
    assert_eq!(st_noop, StatusCode::OK);
    assert_eq!(noop_resp["pushed"], false);
    assert_eq!(noop_resp["version"], after_mig.current_version);

    // 2b. Modify & push v2 -> revert external dir to v1 -> asset refresh MUST NOT roll back!
    fs::write(ext_skill_dir.join("SKILL.md"), v2_md).unwrap();
    let (st_v2, v2_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "push",
            "target": "skill://demo-lab/demo-ext-skill",
            "path": ext_skill_dir.to_str().unwrap()
        })),
        &[],
    )
    .await;
    assert_eq!(st_v2, StatusCode::OK, "v2 push failed: {v2_resp}");
    assert_eq!(v2_resp["pushed"], true);
    let v2_hash = v2_resp["bundle_blake3"].as_str().unwrap().to_string();
    fs::write(ext_skill_dir.join("SKILL.md"), v1_md).unwrap();

    let (st_ref, ref_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "refresh", "asset_id": skill_id })),
        &[],
    )
    .await;
    assert_eq!(st_ref, StatusCode::OK, "asset refresh on managed skill failed: {ref_resp}");
    assert_eq!(ref_resp["refreshed"], false);
    let persisted = store.get_asset(&skill_id).unwrap().unwrap();
    assert_eq!(
        kernel_core::skill_bundle::effective_skill_bundle_hash(&persisted.schema).as_deref(),
        Some(v2_hash.as_str()),
        "S4_02: asset refresh must NEVER roll back a managed skill from an old external directory"
    );

    // 2c. Legacy pre-fix managed skill row retaining external source_url/mount_name is NEVER probed!
    let legacy_dir = dir.path().join("legacy-managed-dir");
    fs::create_dir_all(&legacy_dir).unwrap();
    fs::write(legacy_dir.join("SKILL.md"), v1_md).unwrap();
    let legacy_bundle = kernel_core::skill_bundle::collect_skill_bundle(&legacy_dir).unwrap();
    store
        .commit_ops(
            kernel_core::ops::ActorRef::default(),
            Some("personal"),
            vec![kernel_core::ops::OpPayload::AssetUpsert {
                id: "ast_legacy_managed".into(),
                uri: "skill://demo-lab/legacy-managed".into(),
                title: "Legacy Managed".into(),
                description: "v2".into(),
                kind: "skill".into(),
                storage_mode: "managed".into(),
                source_url: legacy_dir.to_str().unwrap().into(),
                mount_name: "local_fs".into(),
                remote_prefix: legacy_dir.to_str().unwrap().into(),
                local_blob_sha256: String::new(),
                mime_type: "text/markdown".into(),
                byte_size: legacy_bundle.total_bytes,
                object_count: 1,
                etag: "bundle:legacy".into(),
                schema: legacy_bundle.to_schema_json(None),
                descriptor: Default::default(),
                current_version: "v2".into(),
                tags: vec!["skill".into()],
                derived_from: vec![],
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: "2026-02-15T10:00:00Z".into(),
            }],
        )
        .unwrap();
    fs::write(legacy_dir.join("SKILL.md"), v2_md).unwrap();
    let (st_leg_ref, leg_ref_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "refresh", "asset_id": "ast_legacy_managed" })),
        &[],
    )
    .await;
    assert_eq!(st_leg_ref, StatusCode::OK);
    assert_eq!(
        leg_ref_resp["refreshed"], false,
        "S4_02: legacy managed skill with external source_url must never be externally probed: {leg_ref_resp}"
    );

    // 3. S4_09: All 5 scope filter keywords (`all`, `*`, `project`, `layered`, `default`)
    //    must NEVER be persisted as concrete write scopes across timeline, learning, daily, and reflection!
    let concrete_scope = "project:github.com/demo-lab/team-alpha";
    let filter_keywords = ["all", "*", "project", "layered", "default"];
    for (idx, kw) in filter_keywords.iter().enumerate() {
        let (st_tl, tl_resp) = call_json(
            &app,
            Method::POST,
            "/api/v1/timeline",
            Some(json!({
                "summary": format!("Timeline kw {kw}"),
                "scope_id": kw,
                "no_workstream": true
            })),
            &[(HEADER_SCOPE, concrete_scope)],
        )
        .await;
        assert_eq!(st_tl, StatusCode::OK, "timeline failed for {kw}: {tl_resp}");
        let tl_id = tl_resp["id"].as_str().unwrap();
        let tl_ev = store
            .list_timeline(None, 50, &kernel_core::scope::ScopeFilter::All)
            .unwrap()
            .into_iter()
            .find(|e| e.id == tl_id)
            .unwrap();
        assert_eq!(
            tl_ev.scope_id, concrete_scope,
            "S4_09: timeline must ignore filter keyword '{kw}' and fall back to active concrete scope"
        );

        let (st_lrn, lrn_resp) = call_json(
            &app,
            Method::POST,
            "/api/v1/learnings",
            Some(json!({
                "summary": format!("Learning kw {kw}"),
                "scope_id": kw
            })),
            &[(HEADER_SCOPE, concrete_scope)],
        )
        .await;
        assert_eq!(st_lrn, StatusCode::OK, "learning failed for {kw}: {lrn_resp}");
        let lrn_id = lrn_resp["id"].as_str().unwrap();
        let lrn = store.get_learning(lrn_id).unwrap().unwrap();
        assert_eq!(
            lrn.scope_id, concrete_scope,
            "S4_09: learning must ignore filter keyword '{kw}' and fall back to active concrete scope"
        );

        let date_str = format!("2026-02-{:02}", 10 + idx);
        let (st_day, day_resp) = call_json(
            &app,
            Method::PUT,
            &format!("/api/v1/daily/{date_str}"),
            Some(json!({
                "headline": format!("Daily kw {kw}"),
                "scope_id": kw
            })),
            &[(HEADER_SCOPE, concrete_scope)],
        )
        .await;
        assert_eq!(st_day, StatusCode::OK, "daily failed for {kw}: {day_resp}");
        let note = store.get_daily_note(&date_str).unwrap().unwrap();
        assert_eq!(
            note.scope_id, concrete_scope,
            "S4_09: daily note must ignore filter keyword '{kw}' and fall back to active concrete scope"
        );

        // Reflection promote_scope op must map filter keywords to DEFAULT_SCOPE_ID ("personal")
        let dummy_mem = kernel_core::models::MemoryRecord {
            id: "mem_s409".into(),
            scope_id: concrete_scope.into(),
            key: "demo.s409".into(),
            name: "demo.s409".into(),
            title: "S409".into(),
            layer: "detailed".into(),
            status: "active".into(),
            is_init: false,
            freshness_profile: "conceptual".into(),
            description: "desc".into(),
            body: "body".into(),
            revision: "rev_1".into(),
            aliases: vec![],
            tags: vec![],
            related_files: vec![],
            related_symbols: vec![],
            edges: vec![],
            pattern_key: String::new(),
            component: String::new(),
            kind: String::new(),
            stage: String::new(),
            actionability: String::new(),
            recurrence_count: 1,
            last_updated_at: "2026-02-15T00:00:00Z".into(),
            last_confirmed_at: None,
            verification_status: "verified".into(),
            provenance: json!({}),
            conflict_branches: vec![],
            recent_confirmation_ids: vec![],
            source_learning_ids: vec![],
        };
        let prop = kernel_core::models::ReflectionProposal {
            id: format!("prop_s409_{idx}"),
            scope_id: concrete_scope.into(),
            kind: "promote_scope".into(),
            status: "pending".into(),
            title: "Promote".into(),
            rationale: "test".into(),
            target_memory_key: "demo.s409".into(),
            payload: json!({ "target_scope": kw }),
            source_trace_ids: vec![],
            source_learning_ids: vec![],
            source_turn_refs: vec![],
            dream_run_id: Some("drm_1".into()),
            created_at: "2026-02-15T00:00:00Z".into(),
            resolved_at: None,
        };
        let (promoted_scope, _, _) =
            kernel_app::knowledge::memory_ops::build_reflection_promote_scope_op(
                &store,
                &dummy_mem,
                &prop,
                "2026-02-15T00:00:00Z",
            )
            .unwrap();
        assert_eq!(
            promoted_scope,
            kernel_core::branding::DEFAULT_SCOPE_ID,
            "S4_09: reflection promote_scope must fall back to personal for keyword '{kw}'"
        );
    }
}
