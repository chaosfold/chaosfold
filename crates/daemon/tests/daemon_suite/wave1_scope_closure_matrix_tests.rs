use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use kernel_core::models::now_utc_rfc3339;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::{AssetCandidateInput, Store};
use serde_json::{json, Value};
use std::sync::Arc;
use tempfile::TempDir;
use tower::ServiceExt;

const ALPHA_SCOPE: &str = "project:example.com/demo/alpha";
const BETA_SCOPE: &str = "project:example.com/demo/beta";

async fn call_raw(
    app: &axum::Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
    headers: &[(&str, &str)],
) -> (StatusCode, String, Vec<u8>) {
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
    let ct = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let bytes = to_bytes(resp.into_body(), 2 * 1024 * 1024).await.unwrap().to_vec();
    (status, ct, bytes)
}

async fn call_json(
    app: &axum::Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
    headers: &[(&str, &str)],
) -> (StatusCode, Value) {
    let (status, _, bytes) = call_raw(app, method, uri, body, headers).await;
    let json_val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json_val)
}

fn init_temp_git_repo(path: &std::path::Path, remote_url: &str) -> String {
    std::fs::create_dir_all(path).unwrap();
    let st_init = std::process::Command::new("git")
        .current_dir(path)
        .arg("init")
        .output()
        .unwrap();
    assert!(st_init.status.success(), "git init failed: {st_init:?}");
    let st_remote = std::process::Command::new("git")
        .current_dir(path)
        .args(["remote", "add", "origin", remote_url])
        .output()
        .unwrap();
    assert!(st_remote.status.success(), "git remote add failed: {st_remote:?}");
    std::fs::canonicalize(path)
        .unwrap()
        .to_string_lossy()
        .to_string()
}

fn assert_forbidden_without_leak(
    label: &str,
    status: StatusCode,
    bytes: &[u8],
    check_beta_scope_hidden: bool,
    leak_needles: &[&str],
) {
    let body_text = String::from_utf8_lossy(bytes);
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "[{label}] expected 403 FORBIDDEN, got {status}: {body_text}"
    );
    if check_beta_scope_hidden {
        assert!(
            !body_text.contains(BETA_SCOPE),
            "[{label}] 403 response leaked hidden foreign entity scope '{BETA_SCOPE}': {body_text}"
        );
    }
    for needle in leak_needles {
        assert!(
            !body_text.contains(needle),
            "[{label}] 403 response leaked sensitive sentinel '{needle}': {body_text}"
        );
    }
}

struct ClosureFixture {
    alpha_repo: String,
    beta_repo: String,
    beta_ws_id: String,
    beta_ref_id: String,
    beta_todo_id: String,
    beta_learning_id: String,
    alpha_learning_id: String,
    beta_asset_id: String,
    beta_asset_uri: String,
    beta_dir_asset_id: String,
    beta_tombstoned_todo_id: String,
    beta_pending_prop_id: String,
    beta_rejected_prop_id: String,
    beta_candidate_path: String,
    beta_cryst_slug: String,
}

async fn seed_closure_fixture(app: &axum::Router, store: &Store, dir: &std::path::Path) -> ClosureFixture {
    let alpha_repo = init_temp_git_repo(&dir.join("repo_alpha"), "https://example.com/demo/alpha.git");
    let beta_repo = init_temp_git_repo(&dir.join("repo_beta"), "https://example.com/demo/beta.git");
    let now = now_utc_rfc3339();
    let alpha_hdr = [("X-Kernel-Scope", ALPHA_SCOPE)];
    let beta_hdr = [("X-Kernel-Scope", BETA_SCOPE)];

    // 1. Memories (alpha + beta)
    for (tag, scope, hdr) in [("alpha", ALPHA_SCOPE, &alpha_hdr), ("beta", BETA_SCOPE, &beta_hdr)] {
        let (st, v) = call_json(
            app,
            Method::PUT,
            &format!("/api/v1/memories/{tag}.router"),
            Some(json!({
                "title": format!("SECRET_{tag}_MEM_TITLE"),
                "layer": "abstract",
                "is_init": true,
                "status": "active",
                "description": format!("SECRET_{tag}_MEM_DESC"),
                "body": format!("SECRET_{tag}_MEM_BODY"),
                "scope_id": scope
            })),
            hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "seed memory {tag}: {v}");
    }

    // 2. Workstreams + ref
    let (st, ws_a) = call_json(
        app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "ws-alpha-closure",
            "title": "Alpha Closure WS",
            "goal": "Alpha goal",
            "scope_id": ALPHA_SCOPE
        })),
        &alpha_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "seed ws alpha: {ws_a}");
    let alpha_ws_id = ws_a["workstream"]["id"].as_str().unwrap().to_string();

    let (st, ws_b) = call_json(
        app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "ws-beta-closure",
            "title": "SECRET_beta_WS_TITLE",
            "goal": "SECRET_beta_WS_GOAL",
            "scope_id": BETA_SCOPE
        })),
        &beta_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "seed ws beta: {ws_b}");
    let beta_ws_id = ws_b["workstream"]["id"].as_str().unwrap().to_string();

    let (st, ref_b) = call_json(
        app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "add_ref",
            "slug": "ws-beta-closure",
            "ref_name": "beta_secret_spec.md",
            "ref_description": "SECRET_beta_REF_DESC",
            "ref_content": "SECRET_beta_REF_CONTENT"
        })),
        &beta_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "seed beta ref: {ref_b}");
    let beta_ref_id = ref_b["refs"][0]["id"].as_str().unwrap().to_string();

    // 3. Todos (live + tombstoned beta todo for history scope check)
    let (st, td_b) = call_json(
        app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "title": "SECRET_beta_TODO_TITLE",
            "workstream_id": beta_ws_id,
            "scope": BETA_SCOPE
        })),
        &beta_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "seed beta todo: {td_b}");
    let beta_todo_id = td_b["todo"]["id"].as_str().unwrap().to_string();

    let (st, td_tomb) = call_json(
        app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "title": "SECRET_beta_TOMBSTONE_TODO",
            "workstream_id": beta_ws_id,
            "scope": BETA_SCOPE
        })),
        &beta_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let beta_tombstoned_todo_id = td_tomb["todo"]["id"].as_str().unwrap().to_string();
    let (st, _) = call_json(
        app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({ "action": "delete", "id": beta_tombstoned_todo_id })),
        &beta_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 4. Learnings (alpha + beta)
    let (st, lrn_a) = call_json(
        app,
        Method::POST,
        "/api/v1/learnings",
        Some(json!({
            "summary": "Alpha learning",
            "workstream_id": alpha_ws_id,
            "scope_id": ALPHA_SCOPE
        })),
        &alpha_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let alpha_learning_id = lrn_a["id"].as_str().unwrap().to_string();

    let (st, lrn_b) = call_json(
        app,
        Method::POST,
        "/api/v1/learnings",
        Some(json!({
            "summary": "SECRET_beta_LEARNING_SUMMARY",
            "details": "SECRET_beta_LEARNING_DETAILS",
            "workstream_id": beta_ws_id,
            "scope_id": BETA_SCOPE
        })),
        &beta_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let beta_learning_id = lrn_b["id"].as_str().unwrap().to_string();

    // 5. Local file + directory assets in Beta (tests /content binary bytes AND /objects listing!)
    let beta_file = dir.join("beta_secret_report.csv");
    std::fs::write(&beta_file, "svc,p99_ms\nSECRET_beta_ASSET_PAYLOAD,99\n").unwrap();
    let (st, ast_file) = call_json(
        app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({
            "source_url": beta_file.to_string_lossy(),
            "title": "SECRET_beta_FILE_ASSET",
            "scope_id": BETA_SCOPE
        })),
        &beta_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "seed beta file asset: {ast_file}");
    let beta_asset_id = ast_file["asset_id"].as_str().unwrap().to_string();
    let beta_asset_uri = ast_file["uri"].as_str().unwrap().to_string();

    let beta_dir = dir.join("beta_secret_bundle");
    std::fs::create_dir_all(&beta_dir).unwrap();
    std::fs::write(beta_dir.join("SECRET_beta_OBJECT.txt"), "SECRET_beta_DIR_OBJ_DATA").unwrap();
    let (st, ast_dir) = call_json(
        app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({
            "source_url": beta_dir.to_string_lossy(),
            "title": "SECRET_beta_DIR_ASSET",
            "scope_id": BETA_SCOPE
        })),
        &beta_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "seed beta dir asset: {ast_dir}");
    let beta_dir_asset_id = ast_dir["asset_id"].as_str().unwrap().to_string();

    // 6. Eval case in Beta
    let (st, ev_b) = call_json(
        app,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({
            "action": "record",
            "case_id": "eval_beta_closure",
            "question": "SECRET_beta_EVAL_QUESTION",
            "description": "SECRET_beta_EVAL_DESC",
            "scope": BETA_SCOPE
        })),
        &beta_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "seed beta eval: {ev_b}");

    // 7. Transcripts in Alpha + Beta (shared query token for search_transcripts isolation)
    for (tag, ws_id, hdr) in [
        ("alpha", alpha_ws_id.as_str(), &alpha_hdr),
        ("beta", beta_ws_id.as_str(), &beta_hdr),
    ] {
        let tr_path = dir.join(format!("closure_tr_{tag}.jsonl"));
        std::fs::write(
            &tr_path,
            format!(
                "{{\"type\":\"user\",\"timestamp\":\"{now}\",\"message\":{{\"content\":\"shared_closure_tok SECRET_{tag}_TRANSCRIPT\"}}}}\n{{\"type\":\"assistant\",\"timestamp\":\"{now}\",\"message\":{{\"content\":\"ok SECRET_{tag}_TRANSCRIPT\"}}}}\n"
            ),
        )
        .unwrap();
        let (st, tr_v) = call_json(
            app,
            Method::POST,
            "/api/v1/transcripts/ingest",
            Some(json!({
                "path": tr_path.to_string_lossy(),
                "host": "claude_code",
                "session_id": format!("ses_{tag}_closure"),
                "workstream_id": ws_id
            })),
            hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "seed transcript {tag}: {tr_v}");
    }

    // 8. Reflection proposals in Beta (one pending + one already rejected for 403-before-409)
    let (st, prop_p) = call_json(
        app,
        Method::POST,
        "/api/v1/reflections",
        Some(json!({
            "kind": "add_alias",
            "title": "Beta Pending Proposal",
            "target_memory_key": "beta.router",
            "payload": { "aliases": ["beta-alias-pending"] }
        })),
        &beta_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "seed beta pending prop: {prop_p}");
    let beta_pending_prop_id = prop_p["proposal"]["id"].as_str().unwrap().to_string();

    let (st, prop_r) = call_json(
        app,
        Method::POST,
        "/api/v1/reflections",
        Some(json!({
            "kind": "add_alias",
            "title": "Beta Rejected Proposal",
            "target_memory_key": "beta.router",
            "payload": { "aliases": ["beta-alias-rejected"] }
        })),
        &beta_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let beta_rejected_prop_id = prop_r["proposal"]["id"].as_str().unwrap().to_string();
    let (st, _) = call_json(
        app,
        Method::POST,
        &format!("/api/v1/reflections/{beta_rejected_prop_id}/reject"),
        None,
        &beta_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 9. Beta discovered asset candidate + Beta recipe + Beta crystallized dataset
    let beta_candidate_path = "/data/beta_secret_candidate.csv".to_string();
    store
        .record_asset_candidate(&AssetCandidateInput {
            path: &beta_candidate_path,
            kind_hint: "file",
            ext: "csv",
            byte_size: 256,
            session_id: "ses_beta_closure",
            cwd: &beta_repo,
            suggested_virtual_path: "Data",
        })
        .unwrap();

    let (st, _) = call_json(
        app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "save_recipe",
            "uri": "recipe://beta/closure_rcp",
            "title": "Beta Closure Recipe",
            "body": "SELECT 1 AS n"
        })),
        &beta_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let beta_cryst_slug = "beta_closure_cryst".to_string();
    let (st, mat_b) = call_json(
        app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "materialize",
            "slug": beta_cryst_slug,
            "sql": "SELECT 1 AS n",
            "scope": BETA_SCOPE
        })),
        &beta_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "seed beta crystallized dataset: {mat_b}");

    ClosureFixture {
        alpha_repo,
        beta_repo,
        beta_ws_id,
        beta_ref_id,
        beta_todo_id,
        beta_learning_id,
        alpha_learning_id,
        beta_asset_id,
        beta_asset_uri,
        beta_dir_asset_id,
        beta_tombstoned_todo_id,
        beta_pending_prop_id,
        beta_rejected_prop_id,
        beta_candidate_path,
        beta_cryst_slug,
    }
}

#[tokio::test]
async fn policy1_all_eleven_entity_get_routes_and_dream_transcripts_enforce_scope_isolation() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);
    let fx = seed_closure_fixture(&app, &store, dir.path()).await;

    // All 11 tightened single-entity GET routes (`RouteClass::ScopedEntityRead`)
    let entity_gets: Vec<(&str, String, &str)> = vec![
        ("GET /api/v1/history/{entity_id}", format!("/api/v1/history/{}", fx.beta_todo_id), "SECRET_beta_TODO_TITLE"),
        ("GET /api/v1/memories/{id_or_key}", "/api/v1/memories/beta.router".into(), "SECRET_beta_MEM_BODY"),
        ("GET /api/v1/learnings/{id}", format!("/api/v1/learnings/{}", fx.beta_learning_id), "SECRET_beta_LEARNING_SUMMARY"),
        ("GET /api/v1/workstreams/{id_or_slug}", "/api/v1/workstreams/ws-beta-closure".into(), "SECRET_beta_WS_TITLE"),
        ("GET /api/v1/workstreams/{id_or_slug}/dag", "/api/v1/workstreams/ws-beta-closure/dag".into(), "SECRET_beta_WS_TITLE"),
        ("GET /api/v1/workstreams/{id_or_slug}/refs", "/api/v1/workstreams/ws-beta-closure/refs".into(), "beta_secret_spec.md"),
        ("GET /api/v1/workstreams/{id_or_slug}/refs/{ref_id}", format!("/api/v1/workstreams/ws-beta-closure/refs/{}", fx.beta_ref_id), "SECRET_beta_REF_CONTENT"),
        ("GET /api/v1/assets/{id}/content", format!("/api/v1/assets/{}/content", fx.beta_asset_id), "SECRET_beta_ASSET_PAYLOAD"),
        ("GET /api/v1/assets/{id}/objects", format!("/api/v1/assets/{}/objects", fx.beta_dir_asset_id), "SECRET_beta_OBJECT.txt"),
        ("GET /api/v1/evals/{case_id}", "/api/v1/evals/eval_beta_closure".into(), "SECRET_beta_EVAL_QUESTION"),
        ("GET /api/v1/transcripts/{session_id}", "/api/v1/transcripts/ses_beta_closure".into(), "SECRET_beta_TRANSCRIPT"),
    ];
    assert_eq!(entity_gets.len(), 11, "must cover all 11 Policy 1 tightened entity GET routes");

    let alpha_hdr = [("X-Kernel-Scope", ALPHA_SCOPE)];
    let alpha_cwd = [("X-Kernel-Cwd", fx.alpha_repo.as_str())];
    let personal_hdr = [("X-Kernel-Scope", "personal")];
    let beta_hdr = [("X-Kernel-Scope", BETA_SCOPE)];
    let beta_cwd = [("X-Kernel-Cwd", fx.beta_repo.as_str())];

    for (label, uri, sentinel) in &entity_gets {
        // 1. Cross-project scope header -> 403, zero leak
        let (st, _, bytes) = call_raw(&app, Method::GET, uri, None, &alpha_hdr).await;
        assert_forbidden_without_leak(&format!("{label} [alpha header]"), st, &bytes, true, &[sentinel]);

        // 2. Cross-project CWD-only header -> 403, zero leak
        let (st, _, bytes) = call_raw(&app, Method::GET, uri, None, &alpha_cwd).await;
        assert_forbidden_without_leak(&format!("{label} [alpha cwd]"), st, &bytes, true, &[sentinel]);

        // 3. Explicit personal header -> 403, zero leak
        let (st, _, bytes) = call_raw(&app, Method::GET, uri, None, &personal_hdr).await;
        assert_forbidden_without_leak(&format!("{label} [personal header]"), st, &bytes, true, &[sentinel]);

        // 4. Attempted widening (`X-Kernel-Scope: alpha` + `?scope=all`) -> STILL 403, zero leak
        let sep = if uri.contains('?') { '&' } else { '?' };
        let widened_uri = format!("{uri}{sep}scope=all");
        let (st, _, bytes) = call_raw(&app, Method::GET, &widened_uri, None, &alpha_hdr).await;
        assert_forbidden_without_leak(&format!("{label} [alpha + ?scope=all]"), st, &bytes, true, &[sentinel]);

        // 5. Owning beta header & beta CWD -> 200 OK with expected sentinel
        let (st, _, bytes) = call_raw(&app, Method::GET, uri, None, &beta_hdr).await;
        assert_eq!(st, StatusCode::OK, "[{label} beta header] failed: {}", String::from_utf8_lossy(&bytes));
        assert!(
            String::from_utf8_lossy(&bytes).contains(sentinel),
            "[{label} beta header] missing sentinel '{sentinel}'"
        );
        let (st, _, bytes) = call_raw(&app, Method::GET, uri, None, &beta_cwd).await;
        assert_eq!(st, StatusCode::OK, "[{label} beta cwd] failed: {}", String::from_utf8_lossy(&bytes));

        // 6. Unscoped Web UI ("All scopes") -> 200 OK positive control
        let (st, _, bytes) = call_raw(&app, Method::GET, uri, None, &[]).await;
        assert_eq!(st, StatusCode::OK, "[{label} web ui all-scopes] failed: {}", String::from_utf8_lossy(&bytes));
        assert!(
            String::from_utf8_lossy(&bytes).contains(sentinel),
            "[{label} web ui all-scopes] missing sentinel '{sentinel}'"
        );
    }

    // Side-effect invariant: denied CLI `GET /api/v1/memories/beta.router` MUST NOT record citation
    let before_citations = store
        .graph()
        .nodes_by_key
        .get("beta.router")
        .map(|n| n.citation_days)
        .unwrap_or(0);
    let (st, _, bytes) = call_raw(
        &app,
        Method::GET,
        "/api/v1/memories/beta.router",
        None,
        &[
            ("X-Kernel-Scope", ALPHA_SCOPE),
            ("X-Chaosfold-Client", "cli"),
            ("X-Session-Id", "ses_alpha_cli_probe"),
        ],
    )
    .await;
    assert_forbidden_without_leak("memory_get cli side-effect probe", st, &bytes, true, &["SECRET_beta_MEM_BODY"]);
    let after_citations = store
        .graph()
        .nodes_by_key
        .get("beta.router")
        .map(|n| n.citation_days)
        .unwrap_or(0);
    assert_eq!(before_citations, after_citations, "denied memory_get must not record citations");

    // Tombstoned foreign entity history -> 403 for alpha, 200 for beta & unscoped Web UI
    let tomb_uri = format!("/api/v1/history/{}", fx.beta_tombstoned_todo_id);
    let (st, _, bytes) = call_raw(&app, Method::GET, &tomb_uri, None, &alpha_hdr).await;
    assert_forbidden_without_leak("tombstoned entity history [alpha]", st, &bytes, true, &["SECRET_beta_TOMBSTONE_TODO"]);
    let (st, _, _) = call_raw(&app, Method::GET, &tomb_uri, None, &beta_hdr).await;
    assert_eq!(st, StatusCode::OK, "tombstoned entity history [beta]");
    let (st, _, _) = call_raw(&app, Method::GET, &tomb_uri, None, &[]).await;
    assert_eq!(st, StatusCode::OK, "tombstoned entity history [web ui]");

    // `dream/manage` transcript read & search obey CallerScopeCap
    let (st, _, bytes) = call_raw(
        &app,
        Method::POST,
        "/api/v1/dream/manage",
        Some(json!({ "action": "read_transcript", "session_id": "ses_beta_closure", "scope": "all" })),
        &alpha_hdr,
    )
    .await;
    assert_forbidden_without_leak("dream/manage read_transcript [alpha]", st, &bytes, true, &["SECRET_beta_TRANSCRIPT"]);
    let (st, dr_ok) = call_json(
        &app,
        Method::POST,
        "/api/v1/dream/manage",
        Some(json!({ "action": "read_transcript", "session_id": "ses_beta_closure" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "dream/manage read_transcript [web ui]: {dr_ok}");
    assert!(dr_ok.to_string().contains("SECRET_beta_TRANSCRIPT"));

    let (st, ds_alpha) = call_json(
        &app,
        Method::POST,
        "/api/v1/dream/manage",
        Some(json!({ "action": "search_transcripts", "query": "shared_closure_tok", "scope": "all" })),
        &alpha_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "dream/manage search_transcripts [alpha]: {ds_alpha}");
    let ds_alpha_str = ds_alpha.to_string();
    assert!(ds_alpha_str.contains("SECRET_alpha_TRANSCRIPT"));
    assert!(!ds_alpha_str.contains("SECRET_beta_TRANSCRIPT"), "dream search leaked beta: {ds_alpha_str}");

    let (st, ds_all) = call_json(
        &app,
        Method::POST,
        "/api/v1/dream/manage",
        Some(json!({ "action": "search_transcripts", "query": "shared_closure_tok", "scope": "all" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ds_all_str = ds_all.to_string();
    assert!(ds_all_str.contains("SECRET_alpha_TRANSCRIPT") && ds_all_str.contains("SECRET_beta_TRANSCRIPT"));
}

#[tokio::test]
async fn wave1_write_endpoints_enforce_cross_scope_403_no_mutation_and_no_leak() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);
    let fx = seed_closure_fixture(&app, &store, dir.path()).await;
    let alpha_hdr = [("X-Kernel-Scope", ALPHA_SCOPE)];
    let beta_hdr = [("X-Kernel-Scope", BETA_SCOPE)];
    let alpha_file = dir.path().join("alpha_probe_file.csv");
    std::fs::write(&alpha_file, "svc,val\nalpha,1\n").unwrap();
    let now = now_utc_rfc3339();
    let tr_probe = dir.path().join("alpha_probe_tr.jsonl");
    std::fs::write(
        &tr_probe,
        format!("{{\"type\":\"user\",\"timestamp\":\"{now}\",\"message\":{{\"content\":\"probe\"}}}}\n"),
    )
    .unwrap();

    // 1. Assets, Todos, Learnings, Transcripts, Evals — cross-scope 403 matrix
    let s4_02_cases: Vec<(&str, Method, String, Option<Value>)> = vec![
        ("assets/manage access beta", Method::POST, "/api/v1/assets/manage".into(), Some(json!({ "action": "access", "asset_id": fx.beta_asset_id }))),
        ("assets/manage list_objects beta", Method::POST, "/api/v1/assets/manage".into(), Some(json!({ "action": "list_objects", "asset_id": fx.beta_dir_asset_id }))),
        ("assets/manage describe beta (stale rev -> 403-before-409)", Method::POST, "/api/v1/assets/manage".into(), Some(json!({ "action": "describe", "asset_id": fx.beta_asset_id, "title": "Hijacked", "expected_revision": "stale-rev" }))),
        ("assets/manage disable beta", Method::POST, "/api/v1/assets/manage".into(), Some(json!({ "action": "disable", "asset_id": fx.beta_asset_id }))),
        ("assets/manage enable beta", Method::POST, "/api/v1/assets/manage".into(), Some(json!({ "action": "enable", "asset_id": fx.beta_asset_id }))),
        ("assets/manage deprecate beta", Method::POST, "/api/v1/assets/manage".into(), Some(json!({ "action": "deprecate", "asset_id": fx.beta_asset_id }))),
        ("assets/manage refresh beta", Method::POST, "/api/v1/assets/manage".into(), Some(json!({ "action": "refresh", "asset_id": fx.beta_asset_id }))),
        ("assets/manage register overwrite beta uri", Method::POST, "/api/v1/assets/manage".into(), Some(json!({ "action": "register", "source_url": alpha_file.to_string_lossy(), "uri": fx.beta_asset_uri }))),
        ("assets/manage register target beta scope", Method::POST, "/api/v1/assets/manage".into(), Some(json!({ "action": "register", "source_url": alpha_file.to_string_lossy(), "scope_id": BETA_SCOPE }))),
        ("assets/manage register link beta memory", Method::POST, "/api/v1/assets/manage".into(), Some(json!({ "action": "register", "source_url": alpha_file.to_string_lossy(), "link_memory_ids": ["beta.router"] }))),
        ("POST /api/v1/assets/register target beta scope", Method::POST, "/api/v1/assets/register".into(), Some(json!({ "source_url": alpha_file.to_string_lossy(), "scope_id": BETA_SCOPE }))),
        ("assets/manage dismiss_candidate beta", Method::POST, "/api/v1/assets/manage".into(), Some(json!({ "action": "dismiss_candidate", "path": fx.beta_candidate_path }))),
        ("POST /api/v1/assets/candidates/dismiss beta", Method::POST, "/api/v1/assets/candidates/dismiss".into(), Some(json!({ "path": fx.beta_candidate_path }))),
        ("todos/manage get beta", Method::POST, "/api/v1/todos/manage".into(), Some(json!({ "action": "get", "id": fx.beta_todo_id }))),
        ("todos/manage create foreign ws", Method::POST, "/api/v1/todos/manage".into(), Some(json!({ "action": "create", "title": "Hijack", "workstream_id": fx.beta_ws_id }))),
        ("todos/manage create foreign scope", Method::POST, "/api/v1/todos/manage".into(), Some(json!({ "action": "create", "title": "Hijack", "scope": BETA_SCOPE }))),
        ("todos/manage update beta (stale rev -> 403-before-409)", Method::POST, "/api/v1/todos/manage".into(), Some(json!({ "action": "update", "id": fx.beta_todo_id, "title": "Hijack", "expected_revision": "stale-rev" }))),
        ("todos/manage delete beta", Method::POST, "/api/v1/todos/manage".into(), Some(json!({ "action": "delete", "id": fx.beta_todo_id }))),
        ("POST /api/v1/learnings foreign ws", Method::POST, "/api/v1/learnings".into(), Some(json!({ "summary": "Hijack", "workstream_id": fx.beta_ws_id }))),
        ("POST /api/v1/learnings foreign scope", Method::POST, "/api/v1/learnings".into(), Some(json!({ "summary": "Hijack", "scope_id": BETA_SCOPE }))),
        ("POST /api/v1/learnings/{id}/status beta (stale rev)", Method::POST, format!("/api/v1/learnings/{}/status", fx.beta_learning_id), Some(json!({ "status": "archived", "expected_revision": "stale-rev" }))),
        ("POST /api/v1/learnings/{id}/status foreign promoted memory", Method::POST, format!("/api/v1/learnings/{}/status", fx.alpha_learning_id), Some(json!({ "status": "promoted", "promoted_memory_ids": ["beta.router"] }))),
        ("POST /api/v1/transcripts/ingest foreign ws", Method::POST, "/api/v1/transcripts/ingest".into(), Some(json!({ "path": tr_probe.to_string_lossy(), "host": "claude_code", "session_id": "ses_probe_1", "workstream_id": fx.beta_ws_id }))),
        ("POST /api/v1/transcripts/ingest foreign cwd", Method::POST, "/api/v1/transcripts/ingest".into(), Some(json!({ "path": tr_probe.to_string_lossy(), "host": "claude_code", "session_id": "ses_probe_2", "cwd": fx.beta_repo }))),
        ("DELETE /api/v1/transcripts/{session_id} beta", Method::DELETE, "/api/v1/transcripts/ses_beta_closure".into(), None),
        ("evals/manage get beta", Method::POST, "/api/v1/evals/manage".into(), Some(json!({ "action": "get", "case_id": "eval_beta_closure" }))),
        ("evals/manage record foreign scope", Method::POST, "/api/v1/evals/manage".into(), Some(json!({ "action": "record", "case_id": "eval_hijack_1", "question": "q", "scope": BETA_SCOPE }))),
        ("evals/manage record foreign source memory", Method::POST, "/api/v1/evals/manage".into(), Some(json!({ "action": "record", "case_id": "eval_hijack_2", "question": "q", "source_memory_ids": ["beta.router"] }))),
        ("evals/manage update beta (stale rev -> 403-before-409)", Method::POST, "/api/v1/evals/manage".into(), Some(json!({ "action": "update", "case_id": "eval_beta_closure", "question": "Hijack", "expected_revision": "stale-rev" }))),
        // 2. Workstreams
        ("workstreams/manage create foreign scope", Method::POST, "/api/v1/workstreams/manage".into(), Some(json!({ "action": "create", "slug": "ws-hijack-1", "title": "H", "goal": "g", "scope": BETA_SCOPE }))),
        ("workstreams/manage create foreign parent", Method::POST, "/api/v1/workstreams/manage".into(), Some(json!({ "action": "create", "slug": "ws-hijack-2", "title": "H", "goal": "g", "parent": "ws-beta-closure" }))),
        ("workstreams/manage create foreign depends_on", Method::POST, "/api/v1/workstreams/manage".into(), Some(json!({ "action": "create", "slug": "ws-hijack-3", "title": "H", "goal": "g", "depends_on": ["ws-beta-closure"] }))),
        ("workstreams/manage create foreign linked_asset", Method::POST, "/api/v1/workstreams/manage".into(), Some(json!({ "action": "create", "slug": "ws-hijack-4", "title": "H", "goal": "g", "linked_assets": [fx.beta_asset_uri] }))),
        ("workstreams/manage update beta (stale rev)", Method::POST, "/api/v1/workstreams/manage".into(), Some(json!({ "action": "update", "slug": "ws-beta-closure", "title": "Hijack", "expected_revision": "stale-rev" }))),
        ("workstreams/manage move alpha -> beta", Method::POST, "/api/v1/workstreams/manage".into(), Some(json!({ "action": "update", "slug": "ws-alpha-closure", "scope": BETA_SCOPE }))),
        ("workstreams/manage pin beta", Method::POST, "/api/v1/workstreams/manage".into(), Some(json!({ "action": "pin", "slug": "ws-beta-closure" }))),
        ("workstreams/manage unpin beta", Method::POST, "/api/v1/workstreams/manage".into(), Some(json!({ "action": "unpin", "slug": "ws-beta-closure" }))),
        ("workstreams/manage add_ref beta", Method::POST, "/api/v1/workstreams/manage".into(), Some(json!({ "action": "add_ref", "slug": "ws-beta-closure", "ref_name": "hijack.md", "ref_content": "bad" }))),
        ("workstreams/manage compact beta", Method::POST, "/api/v1/workstreams/manage".into(), Some(json!({ "action": "compact", "slug": "ws-beta-closure" }))),
        // 3. Reflections
        ("POST /api/v1/reflections/{id}/apply beta pending", Method::POST, format!("/api/v1/reflections/{}/apply", fx.beta_pending_prop_id), None),
        ("POST /api/v1/reflections/{id}/reject beta pending", Method::POST, format!("/api/v1/reflections/{}/reject", fx.beta_pending_prop_id), None),
        ("POST /api/v1/reflections/{id}/apply beta rejected (403-before-409)", Method::POST, format!("/api/v1/reflections/{}/apply", fx.beta_rejected_prop_id), None),
        ("reflections/manage apply beta", Method::POST, "/api/v1/reflections/manage".into(), Some(json!({ "action": "apply", "id": fx.beta_pending_prop_id }))),
        ("reflections/manage reject beta", Method::POST, "/api/v1/reflections/manage".into(), Some(json!({ "action": "reject", "id": fx.beta_pending_prop_id, "archive_sources": true }))),
        // 4. Query materialize
        ("POST /api/v1/query materialize foreign recipe", Method::POST, "/api/v1/query".into(), Some(json!({ "action": "materialize", "slug": "alpha_mat_1", "sql": "SELECT 1 AS n", "recipe_uri": "recipe://beta/closure_rcp" }))),
        ("POST /api/v1/query materialize foreign scope", Method::POST, "/api/v1/query".into(), Some(json!({ "action": "materialize", "slug": "alpha_mat_2", "sql": "SELECT 1 AS n", "scope": BETA_SCOPE }))),
        ("POST /api/v1/query materialize overwrite beta dataset (stale rev)", Method::POST, "/api/v1/query".into(), Some(json!({ "action": "materialize", "slug": fx.beta_cryst_slug, "sql": "SELECT 2 AS n", "expected_revision": "stale-rev" }))),
        // 5. Additional closed write routes (memory upsert, timeline, daily, vault/import)
        ("PUT /api/v1/memories/beta.router (stale rev -> 403-before-409)", Method::PUT, "/api/v1/memories/beta.router".into(), Some(json!({ "title": "Hijack", "expected_revision": "stale-rev" }))),
        ("PUT /api/v1/memories/alpha.hijack foreign scope", Method::PUT, "/api/v1/memories/alpha.hijack".into(), Some(json!({ "title": "H", "scope_id": BETA_SCOPE }))),
        ("PUT /api/v1/memories/alpha.hijack foreign parent", Method::PUT, "/api/v1/memories/alpha.hijack".into(), Some(json!({ "title": "H", "add_parents": ["beta.router"] }))),
        ("PUT /api/v1/memories/alpha.hijack foreign edge", Method::PUT, "/api/v1/memories/alpha.hijack".into(), Some(json!({ "title": "H", "add_related": ["beta.router"] }))),
        ("PUT /api/v1/memories/alpha.hijack foreign learning", Method::PUT, "/api/v1/memories/alpha.hijack".into(), Some(json!({ "title": "H", "promote_learning_ids": [fx.beta_learning_id] }))),
        ("POST /api/v1/timeline foreign ws", Method::POST, "/api/v1/timeline".into(), Some(json!({ "summary": "Hijack", "workstream_id": fx.beta_ws_id }))),
        ("POST /api/v1/timeline foreign todo", Method::POST, "/api/v1/timeline".into(), Some(json!({ "summary": "Hijack", "todo_id": fx.beta_todo_id }))),
        ("POST /api/v1/timeline foreign scope", Method::POST, "/api/v1/timeline".into(), Some(json!({ "summary": "Hijack", "scope_id": BETA_SCOPE }))),
        ("PUT /api/v1/daily/2026-03-01 foreign scope", Method::PUT, "/api/v1/daily/2026-03-01".into(), Some(json!({ "headline": "Hijack", "scope_id": BETA_SCOPE }))),
    ];

    for (label, method, uri, body) in s4_02_cases {
        let caller_sent_beta_scope = body
            .as_ref()
            .is_some_and(|b| b.to_string().contains(BETA_SCOPE));
        let (st, _, bytes) = call_raw(&app, method, &uri, body, &alpha_hdr).await;
        assert_forbidden_without_leak(
            label,
            st,
            &bytes,
            !caller_sent_beta_scope,
            &[
                "SECRET_beta_MEM_BODY",
                "SECRET_beta_WS_TITLE",
                "SECRET_beta_TODO_TITLE",
                "SECRET_beta_LEARNING_SUMMARY",
                "SECRET_beta_FILE_ASSET",
                "SECRET_beta_EVAL_QUESTION",
            ],
        );
    }

    // Verify zero DB state mutation after every rejected cross-scope write
    assert_eq!(store.get_memory("beta.router").unwrap().unwrap().title, "SECRET_beta_MEM_TITLE");
    assert_eq!(store.get_workstream_by_id_or_slug("ws-beta-closure").unwrap().unwrap().title, "SECRET_beta_WS_TITLE");
    assert_eq!(store.get_todo(&fx.beta_todo_id).unwrap().unwrap().title, "SECRET_beta_TODO_TITLE");
    assert_eq!(store.get_learning(&fx.beta_learning_id).unwrap().unwrap().status, "inbox");
    assert_eq!(store.get_asset(&fx.beta_asset_id).unwrap().unwrap().title, "SECRET_beta_FILE_ASSET");
    assert!(store.get_transcript_session("ses_beta_closure").unwrap().is_some());
    assert_eq!(store.get_reflection_proposal(&fx.beta_pending_prop_id).unwrap().unwrap().status, "pending");
    assert_eq!(
        store.get_asset_candidate(&fx.beta_candidate_path).unwrap().unwrap().status,
        "pending"
    );

    // 6. View `put` governance guard isolation:
    //    Beta creates a `nav` view over a shared personal dataset; Alpha MUST be able to create its
    //    own `nav` view over the same personal dataset without hitting Beta's governance guard or seeing Beta's URI!
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/common/shared_gov_ds",
            "scope": "personal",
            "format": "csv",
            "content": "svc,p99_ms\napi,12\n"
        })),
        &[("X-Kernel-Scope", "personal")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let make_gov_view = |title: &str| {
        json!({
            "schema_v": 1,
            "title": title,
            "mount": "nav",
            "inputs": { "m": "data://shared/common/shared_gov_ds" },
            "queries": { "q": { "sql": "SELECT svc, p99_ms FROM m" } },
            "blocks": [{
                "id": "tbl_gov",
                "type": "data_table",
                "title": "Gov",
                "query": "q",
                "row_key": "svc",
                "columns": [
                    { "key": "svc", "label": "Service" },
                    { "key": "p99_ms", "label": "P99" }
                ]
            }]
        })
    };
    let (st, vb) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/beta/beta_gov_mirror",
            "scope": BETA_SCOPE,
            "content": make_gov_view("Beta Gov View").to_string()
        })),
        &beta_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "beta gov view put: {vb}");

    let (st, va) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/alpha/alpha_gov_mirror",
            "scope": ALPHA_SCOPE,
            "content": make_gov_view("Alpha Gov View").to_string()
        })),
        &alpha_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "alpha view put must NOT be blocked by beta view over personal dataset: {va}");
    assert!(!va.to_string().contains("beta_gov_mirror"), "alpha view put leaked beta view URI: {va}");

    // 7. Positive controls: project:alpha -> personal move allowed; Web UI (&[]) cross-project move allowed
    let (st, move_personal) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "update", "slug": "ws-alpha-closure", "scope": "personal" })),
        &alpha_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "project:alpha -> personal move must succeed: {move_personal}");
    assert_eq!(store.get_workstream_by_id_or_slug("ws-alpha-closure").unwrap().unwrap().scope_id, "personal");

    let (st, move_webui) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "update", "slug": "ws-alpha-closure", "scope": BETA_SCOPE })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "Web UI unscoped move must succeed: {move_webui}");
    assert_eq!(store.get_workstream_by_id_or_slug("ws-alpha-closure").unwrap().unwrap().scope_id, BETA_SCOPE);

    // 8. Store non-empty checks guard: checked_many with non-empty ops and `&[]` MUST fail
    let empty_chk_err = store
        .commit_scoped_ops_checked_many_with_outcome(
            ActorRef::default(),
            vec![(
                ALPHA_SCOPE.to_string(),
                OpPayload::TodoDelete {
                    id: "tod_nonexistent_policy2".into(),
                    timestamp: now.clone(),
                },
            )],
            &[],
        )
        .unwrap_err();
    assert!(
        empty_chk_err.to_string().contains("RevisionCheck"),
        "checked_many with empty checks must fail defensively: {empty_chk_err}"
    );

    // 9. Skills inspect/use cross-project 403 (direct ID, skill:// URI, and beta-only slug),
    //    memory feedback explicit keys 403, reflection propose payload refs 403, asset candidates
    //    array filtering, personal memory.edges filtering, view put non-leaking 403, and
    //    transcript ingest file-derived session_id 403!
    let beta_skill_dir = dir.path().join("beta_only_skill_src");
    std::fs::create_dir_all(&beta_skill_dir).unwrap();
    std::fs::write(
        beta_skill_dir.join("SKILL.md"),
        "---\nname: beta-only-closure-skill\ndescription: Beta secret skill\n---\n# SECRET_beta_SKILL_BODY\n",
    )
    .unwrap();
    let (st, sk_b) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "save",
            "path": beta_skill_dir.to_string_lossy(),
            "slug": "beta-only-closure-skill",
            "scope": BETA_SCOPE
        })),
        &beta_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "seed beta-only skill: {sk_b}");
    let beta_skill_id = sk_b["skill_id"].as_str().unwrap().to_string();
    let beta_skill_uri = sk_b["uri"].as_str().unwrap().to_string();

    for (label, target, action) in [
        ("skills/manage inspect beta skill by id", beta_skill_id.as_str(), "inspect"),
        ("skills/manage inspect beta skill by uri", beta_skill_uri.as_str(), "inspect"),
        ("skills/manage inspect beta-only slug", "beta-only-closure-skill", "inspect"),
        ("skills/manage use beta skill by id", beta_skill_id.as_str(), "use"),
        ("skills/manage use beta skill by uri", beta_skill_uri.as_str(), "use"),
        ("skills/manage use beta-only slug", "beta-only-closure-skill", "use"),
    ] {
        let (st, _, bytes) = call_raw(
            &app,
            Method::POST,
            "/api/v1/skills/manage",
            Some(json!({ "action": action, "target": target })),
            &alpha_hdr,
        )
        .await;
        assert_forbidden_without_leak(label, st, &bytes, true, &["SECRET_beta_SKILL_BODY"]);
    }
    // Positive controls for skills inspect/use (beta owner & unscoped Web UI)
    let (st, sk_ok) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "inspect", "target": "beta-only-closure-skill" })),
        &beta_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "beta owner inspect: {sk_ok}");
    assert!(sk_ok.to_string().contains("SECRET_beta_SKILL_BODY"));

    // Memory feedback explicit keys targeting foreign beta memory -> 403 & zero reflection proposal created
    let before_props = store
        .list_reflection_proposals(Some("pending"), 200, &kernel_core::scope::ScopeFilter::All)
        .unwrap()
        .len();
    let (st, _, bytes) = call_raw(
        &app,
        Method::POST,
        "/api/v1/memories/feedback",
        Some(json!({
            "trace_id": "trc_alpha_poison_probe",
            "outcome": "stale",
            "keys": ["beta.router"],
            "notes": "cross-scope stale poison attempt"
        })),
        &alpha_hdr,
    )
    .await;
    assert_forbidden_without_leak("memories/feedback explicit foreign key", st, &bytes, true, &["SECRET_beta_MEM_BODY"]);
    let after_props = store
        .list_reflection_proposals(Some("pending"), 200, &kernel_core::scope::ScopeFilter::All)
        .unwrap()
        .len();
    assert_eq!(before_props, after_props, "denied feedback must not enqueue reflection proposals");

    // Reflection propose payload refs targeting beta learning / beta memory / beta target_scope -> 403
    for (label, body) in [
        ("reflections propose foreign source_learning_ids", json!({ "kind": "promote_learning", "title": "P", "target_memory_key": "alpha.new1", "source_learning_ids": [fx.beta_learning_id] })),
        ("reflections propose foreign payload.dst", json!({ "kind": "add_edge", "title": "P", "target_memory_key": "alpha.router", "payload": { "dst": "beta.router" } })),
        ("reflections propose foreign payload.superseded_by", json!({ "kind": "supersede_memory", "title": "P", "target_memory_key": "alpha.router", "payload": { "superseded_by": "beta.router" } })),
        ("reflections propose foreign payload.target_scope", json!({ "kind": "promote_scope", "title": "P", "target_memory_key": "alpha.router", "payload": { "target_scope": BETA_SCOPE } })),
    ] {
        let caller_sent_beta = body.to_string().contains(BETA_SCOPE);
        let (st, _, bytes) = call_raw(&app, Method::POST, "/api/v1/reflections", Some(body), &alpha_hdr).await;
        assert_forbidden_without_leak(label, st, &bytes, !caller_sent_beta, &["SECRET_beta_MEM_BODY"]);
    }

    // GET /api/v1/assets/candidates filters out beta candidate paths for alpha callers
    let (st, alpha_cands) = call_json(&app, Method::GET, "/api/v1/assets/candidates?status=pending", None, &alpha_hdr).await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        !alpha_cands.to_string().contains("beta_secret_candidate.csv"),
        "alpha candidates list leaked beta candidate: {alpha_cands}"
    );
    let (st, beta_cands) = call_json(&app, Method::GET, "/api/v1/assets/candidates?status=pending", None, &beta_hdr).await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        beta_cands.to_string().contains("beta_secret_candidate.csv"),
        "beta candidates list missing own candidate: {beta_cands}"
    );

    // GET /api/v1/memories/{personal_router} filters out outgoing edges pointing to beta memories
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.shared-root",
        Some(json!({
            "title": "Personal Shared Root",
            "layer": "abstract",
            "is_init": true,
            "status": "active",
            "body": "Shared personal router",
            "scope_id": "personal",
            "add_related": ["alpha.router", "beta.router"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, p_get) = call_json(&app, Method::GET, "/api/v1/memories/personal.shared-root", None, &alpha_hdr).await;
    assert_eq!(st, StatusCode::OK);
    let edges_str = p_get["memory"]["edges"].to_string();
    assert!(edges_str.contains("alpha.router"), "expected alpha edge visible: {edges_str}");
    assert!(!edges_str.contains("beta.router"), "personal memory.edges leaked beta target: {edges_str}");

    // views/manage put targeting active beta view from alpha scope returns non-leaking 403
    let (st, _, bytes) = call_raw(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/beta/beta_gov_mirror",
            "scope": ALPHA_SCOPE,
            "content": make_gov_view("Hijack Beta View").to_string()
        })),
        &alpha_hdr,
    )
    .await;
    assert_forbidden_without_leak("views/manage put active beta view with alpha scope", st, &bytes, true, &[]);

    // transcript ingest with omitted session_id targeting a file previously ingested into beta
    // (cursor/file-derived session_id owned by beta) -> 403 and no new turns ingested!
    let tr_derived = dir.path().join("beta_derived_closure.jsonl");
    let first_line = format!(
        "{{\"type\":\"user\",\"timestamp\":\"{now}\",\"message\":{{\"content\":\"beta turn 1\"}}}}\n"
    );
    std::fs::write(&tr_derived, &first_line).unwrap();
    let (st, beta_ing) = call_json(
        &app,
        Method::POST,
        "/api/v1/transcripts/ingest",
        Some(json!({
            "path": tr_derived.to_string_lossy(),
            "host": "claude_code",
            "workstream_id": fx.beta_ws_id
        })),
        &beta_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "beta initial derived-session ingest: {beta_ing}");
    let derived_sid = beta_ing["session_id"].as_str().unwrap().to_string();
    std::fs::write(
        &tr_derived,
        format!(
            "{first_line}{{\"type\":\"user\",\"timestamp\":\"{now}\",\"message\":{{\"content\":\"alpha hijack turn\"}}}}\n"
        ),
    )
    .unwrap();
    let (st, _, bytes) = call_raw(
        &app,
        Method::POST,
        "/api/v1/transcripts/ingest",
        Some(json!({ "path": tr_derived.to_string_lossy(), "host": "claude_code" })),
        &alpha_hdr,
    )
    .await;
    assert_forbidden_without_leak("transcripts/ingest cursor/file-derived beta session_id", st, &bytes, true, &[]);
    let after_ts = store.get_transcript_session(&derived_sid).unwrap().unwrap();
    assert_eq!(after_ts.turn_count, 1, "denied derived-session ingest must not append turns");

    // transcript ingest with omitted repo_root but beta cwd -> 403!
    let beta_repo_dir = dir.path().join("beta_cwd_repo");
    std::fs::create_dir_all(&beta_repo_dir).unwrap();
    let _ = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&beta_repo_dir)
        .status();
    let _ = std::process::Command::new("git")
        .args(["remote", "add", "origin", "https://example.com/team-beta/closure-repo.git"])
        .current_dir(&beta_repo_dir)
        .status();
    let tr_cwd = dir.path().join("alpha_cwd_probe.jsonl");
    std::fs::write(&tr_cwd, &first_line).unwrap();
    let (st, _, bytes) = call_raw(
        &app,
        Method::POST,
        "/api/v1/transcripts/ingest",
        Some(json!({
            "path": tr_cwd.to_string_lossy(),
            "host": "claude_code",
            "cwd": beta_repo_dir.to_string_lossy()
        })),
        &alpha_hdr,
    )
    .await;
    assert_forbidden_without_leak("transcripts/ingest beta cwd without repo_root", st, &bytes, true, &[]);

    // memory upsert conflicting path/body key targeting foreign beta.router returns 403 (not 400 existence oracle)
    let (st, _, bytes) = call_raw(
        &app,
        Method::PUT,
        "/api/v1/memories/beta.router",
        Some(json!({ "key": "alpha.other", "title": "Probe" })),
        &alpha_hdr,
    )
    .await;
    assert_forbidden_without_leak("PUT /api/v1/memories foreign path_key with differing body.key", st, &bytes, true, &[]);

    // memory upsert add_edges/remove_edges targeting foreign beta asset/skill via governs_asset/routes_skill -> 403
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.shared-root",
        Some(json!({
            "add_edges": [{ "kind": "routes_skill", "dst": beta_skill_uri }]
        })),
        &beta_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "beta links personal root to beta skill");
    for (label, path, body) in [
        (
            "PUT /api/v1/memories add_edges governs_asset targeting beta asset",
            "/api/v1/memories/alpha.router",
            json!({ "add_edges": [{ "kind": "governs_asset", "dst": fx.beta_asset_uri }] }),
        ),
        (
            "PUT /api/v1/memories remove_edges routes_skill targeting beta skill",
            "/api/v1/memories/personal.shared-root",
            json!({ "remove_edges": [{ "kind": "routes_skill", "dst": beta_skill_uri }] }),
        ),
    ] {
        let (st, _, bytes) = call_raw(&app, Method::PUT, path, Some(body), &alpha_hdr).await;
        assert_forbidden_without_leak(label, st, &bytes, true, &["SECRET_beta_SKILL_BODY"]);
    }

    // memories/feedback cannot hijack beta's local recall trace via explicit keys or outcome="missed"
    let (st, beta_loc) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": "beta router", "limit": 5 })),
        &beta_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let beta_trace_id = beta_loc["trace_id"].as_str().unwrap().to_string();
    for (label, body) in [
        (
            "memories/feedback hijack local beta trace via explicit keys",
            json!({ "trace_id": beta_trace_id, "outcome": "helpful", "keys": ["alpha.router"] }),
        ),
        (
            "memories/feedback hijack local beta trace via outcome=missed",
            json!({ "trace_id": beta_trace_id, "outcome": "missed" }),
        ),
    ] {
        let (st, body_json) =
            call_json(&app, Method::POST, "/api/v1/memories/feedback", Some(body), &alpha_hdr).await;
        assert_eq!(st, StatusCode::CONFLICT, "{label}: expected 409, got {body_json}");
        assert_eq!(body_json["code"], "trace_context_unavailable");
    }
    let (st, beta_fb_ok) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/feedback",
        Some(json!({ "trace_id": beta_trace_id, "outcome": "helpful" })),
        &beta_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "beta owner feedback must still succeed: {beta_fb_ok}");

    // skills/manage save on a shared personal skill linked to beta.router filters linked_memories for alpha callers
    let shared_sk_dir = dir.path().join("personal-shared-skill");
    std::fs::create_dir_all(&shared_sk_dir).unwrap();
    std::fs::write(
        shared_sk_dir.join("SKILL.md"),
        "---\nname: personal-shared-skill\ndescription: Shared personal skill\n---\n# Shared\n",
    )
    .unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "save",
            "path": shared_sk_dir.to_string_lossy(),
            "scope": "personal",
            "link_memory_ids": ["beta.router"]
        })),
        &beta_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, alpha_save) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "save",
            "path": shared_sk_dir.to_string_lossy(),
            "scope": "personal"
        })),
        &alpha_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "alpha save on personal skill: {alpha_save}");
    assert!(
        !alpha_save["linked_memories"].to_string().contains("beta.router"),
        "skills/manage save leaked beta.router in linked_memories: {alpha_save}"
    );

    // GET /api/v1/assets pending_candidates_count filters out beta candidates for alpha callers
    let (st, alpha_assets) = call_json(&app, Method::GET, "/api/v1/assets", None, &alpha_hdr).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        alpha_assets["pending_candidates_count"], 0,
        "alpha GET /api/v1/assets leaked beta pending candidate count: {alpha_assets}"
    );
    let (st, beta_assets) = call_json(&app, Method::GET, "/api/v1/assets", None, &beta_hdr).await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        beta_assets["pending_candidates_count"].as_u64().unwrap() >= 1,
        "beta GET /api/v1/assets missing own pending candidate count: {beta_assets}"
    );
}

#[tokio::test]
async fn cross_scope_daily_reflection_alias_upsert_routing_and_opaque_id_403_regressions() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);
    let fx = seed_closure_fixture(&app, &store, dir.path()).await;

    let alpha_hdr = [("X-Kernel-Scope", ALPHA_SCOPE)];
    let beta_hdr = [("X-Kernel-Scope", BETA_SCOPE)];

    // 1. Beta owns daily note 2026-06-01 -> Alpha PUT omitting scope_id, passing ALPHA_SCOPE,
    //    or passing a stale expected_revision MUST all return 403 without leaking beta's scope or body.
    let (st, beta_daily) = call_json(
        &app,
        Method::PUT,
        "/api/v1/daily/2026-06-01",
        Some(json!({ "scope_id": BETA_SCOPE, "headline": "SECRET_BETA_DAILY_HEADLINE", "body": "SECRET_BETA_DAILY_BODY" })),
        &beta_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "seed beta daily note failed: {beta_daily}");
    for (label, body) in [
        ("omit scope_id", json!({ "headline": "probe-overwrite" })),
        ("own scope_id", json!({ "scope_id": ALPHA_SCOPE, "headline": "probe-own" })),
        ("stale rev", json!({ "headline": "probe-rev", "expected_revision": "stale_rev_0" })),
    ] {
        let (st, _, raw) = call_raw(
            &app,
            Method::PUT,
            "/api/v1/daily/2026-06-01",
            Some(body),
            &alpha_hdr,
        )
        .await;
        assert_forbidden_without_leak(
            &format!("PUT /api/v1/daily/2026-06-01 [{label}]"),
            st,
            &raw,
            true,
            &["SECRET_BETA_DAILY_HEADLINE", "SECRET_BETA_DAILY_BODY", BETA_SCOPE],
        );
    }
    let unchanged = store.get_daily_note("2026-06-01").unwrap().unwrap();
    assert_eq!(unchanged.headline, "SECRET_BETA_DAILY_HEADLINE");

    // 2. Reflection apply opaque-ID bypass (add_edge) & reflection manage scope narrowing on reject.
    let beta_mem_id = store.get_memory("beta.router").unwrap().unwrap().id;
    let (st, alpha_mem) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/alpha.node",
        Some(json!({ "scope_id": ALPHA_SCOPE, "title": "Alpha Node", "body": "Alpha body" })),
        &alpha_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "seed alpha.node: {alpha_mem}");
    let (st, edge_prop) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections/manage",
        Some(json!({
            "action": "propose",
            "kind": "add_edge",
            "title": "Link alpha to beta opaque id",
            "target_memory_key": "alpha.node",
            "payload": { "kind": "related", "dst": beta_mem_id }
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "seed opaque-id edge proposal: {edge_prop}");
    let edge_prop_id = edge_prop["proposal"]["id"].as_str().unwrap().to_string();
    let (st, _, raw) = call_raw(
        &app,
        Method::POST,
        "/api/v1/reflections/manage",
        Some(json!({ "action": "apply", "id": edge_prop_id })),
        &alpha_hdr,
    )
    .await;
    assert_forbidden_without_leak(
        "reflection add_edge via foreign opaque memory id",
        st,
        &raw,
        true,
        &["beta.router", BETA_SCOPE],
    );

    // Unscoped caller explicitly narrowed via body.scope=alpha MUST NOT reject a beta proposal
    let (st, beta_prop) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections/manage",
        Some(json!({
            "action": "propose",
            "kind": "add_alias",
            "title": "Beta alias proposal",
            "target_memory_key": "beta.router",
            "payload": { "aliases": ["beta-extra-alias"] }
        })),
        &beta_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let beta_prop_id = beta_prop["proposal"]["id"].as_str().unwrap().to_string();
    let (st, _, raw) = call_raw(
        &app,
        Method::POST,
        "/api/v1/reflections/manage",
        Some(json!({ "action": "reject", "id": beta_prop_id, "scope": ALPHA_SCOPE })),
        &[],
    )
    .await;
    assert_forbidden_without_leak(
        "reflection manage reject narrowed to alpha",
        st,
        &raw,
        true,
        &["beta.router", BETA_SCOPE],
    );

    // 3. Opaque-ID GET 403 MUST NOT leak stored foreign memory key, workstream slug, or asset URI.
    let beta_mem = store.get_memory("beta.router").unwrap().unwrap();
    let beta_ws = store.get_workstream_by_id_or_slug("ws-beta-closure").unwrap().unwrap();
    let beta_asset = store.get_asset(&fx.beta_asset_id).unwrap().unwrap();
    for (label, uri, leaked_name) in [
        ("memory opaque id", format!("/api/v1/memories/{}", beta_mem.id), "beta.router"),
        ("workstream opaque id", format!("/api/v1/workstreams/{}", beta_ws.id), "ws-beta-closure"),
        ("asset opaque id", format!("/api/v1/assets/{}/content", beta_asset.id), beta_asset.uri.as_str()),
    ] {
        let (st, _, raw) = call_raw(&app, Method::GET, &uri, None, &alpha_hdr).await;
        assert_forbidden_without_leak(label, st, &raw, true, &[leaked_name, BETA_SCOPE]);
    }

    // 4. Upsert on shared personal router linked to beta.router MUST NOT leak beta.router in response/conflict.
    let (st, shared_seed) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.shared-edge-node",
        Some(json!({
            "scope_id": "personal",
            "title": "Shared Personal Node",
            "body": "Body",
            "add_edges": [{ "kind": "related", "dst": "beta.router" }]
        })),
        &beta_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "seed shared personal node: {shared_seed}");
    let (st, alpha_upd) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.shared-edge-node",
        Some(json!({ "scope_id": "personal", "title": "Updated By Alpha" })),
        &alpha_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "alpha upsert on personal node: {alpha_upd}");
    assert!(
        !alpha_upd.to_string().contains("beta.router"),
        "alpha upsert response leaked foreign edge beta.router: {alpha_upd}"
    );
    let (st, alpha_conflict) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.shared-edge-node",
        Some(json!({ "scope_id": "personal", "title": "Stale", "expected_revision": "stale_rev_xyz" })),
        &alpha_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert!(
        !alpha_conflict.to_string().contains("beta.router"),
        "alpha upsert 409 conflict leaked foreign edge beta.router: {alpha_conflict}"
    );

    // 5. Dismissing a non-existent candidate returns dismissed=false without modifying store.
    let (st, miss_dismiss) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/candidates/dismiss",
        Some(json!({ "path": "/nonexistent/never-seen.csv" })),
        &alpha_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "missing candidate dismiss: {miss_dismiss}");
    assert_eq!(miss_dismiss["dismissed"], false);

    // 6. Asset classify opaque-ID 403 MUST NOT leak foreign asset URI.
    let (st, _, raw) = call_raw(
        &app,
        Method::POST,
        "/api/v1/assets/classify",
        Some(json!({
            "items": [{ "asset_id": beta_asset.id, "virtual_path": "Alpha/Hijack" }]
        })),
        &alpha_hdr,
    )
    .await;
    assert_forbidden_without_leak(
        "assets/classify opaque beta id",
        st,
        &raw,
        true,
        &[beta_asset.uri.as_str(), BETA_SCOPE],
    );

    // 7. Scoped workstream detail activity_summary MUST exclude cross-scope timeline events.
    let (st, personal_ws) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "ws-personal-stats-check",
            "title": "Personal Stats Stream",
            "scope_id": "personal"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "create personal ws: {personal_ws}");
    let pws_id = personal_ws["workstream"]["id"].as_str().unwrap().to_string();
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TimelineAppend {
                id: format!("tml_{}", kernel_core::models::new_ulid()),
                timestamp: "2026-06-02T10:00:00Z".into(),
                workstream_id: Some(pws_id.clone()),
                todo_id: None,
                kind: "milestone".into(),
                summary: "Personal milestone".into(),
                details: String::new(),
                files: vec![],
                commit_sha: String::new(),
                metadata: json!({}),
            }],
        )
        .unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some(BETA_SCOPE),
            vec![OpPayload::TimelineAppend {
                id: format!("tml_{}", kernel_core::models::new_ulid()),
                timestamp: "2026-06-02T12:00:00Z".into(),
                workstream_id: Some(pws_id.clone()),
                todo_id: None,
                kind: "decision".into(),
                summary: "Beta secret decision".into(),
                details: String::new(),
                files: vec![],
                commit_sha: String::new(),
                metadata: json!({}),
            }],
        )
        .unwrap();
    let (st, alpha_ws_detail) = call_json(
        &app,
        Method::GET,
        &format!("/api/v1/workstreams/{pws_id}"),
        None,
        &alpha_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "alpha get personal ws: {alpha_ws_detail}");
    assert_eq!(alpha_ws_detail["timeline"].as_array().unwrap().len(), 1);
    assert_eq!(
        alpha_ws_detail["activity_summary"]["event_count"].as_u64(),
        Some(1),
        "activity_summary must exclude beta timeline events: {alpha_ws_detail}"
    );
    assert_eq!(
        alpha_ws_detail["activity_summary"]["decision_count"].as_u64(),
        Some(0),
        "activity_summary must exclude beta decision count: {alpha_ws_detail}"
    );
    assert_eq!(
        alpha_ws_detail["activity_summary"]["last_event_at"].as_str(),
        Some("2026-06-02T10:00:00Z"),
        "activity_summary must exclude beta timestamp: {alpha_ws_detail}"
    );

    // 8. Superseding a personal memory with beta.router MUST NOT leak beta.router via provenance.superseded_by to alpha.
    let (st, sup_prop) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections/manage",
        Some(json!({
            "action": "propose",
            "kind": "supersede_memory",
            "title": "Supersede personal with beta",
            "target_memory_key": "personal.shared-edge-node",
            "payload": { "superseded_by": "beta.router" }
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "propose supersede: {sup_prop}");
    let sup_prop_id = sup_prop["proposal"]["id"].as_str().unwrap().to_string();
    let (st, sup_applied) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections/manage",
        Some(json!({ "action": "apply", "id": sup_prop_id })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "apply supersede: {sup_applied}");
    let (st, alpha_sup_mem) = call_json(
        &app,
        Method::GET,
        "/api/v1/memories/personal.shared-edge-node",
        None,
        &alpha_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        !alpha_sup_mem.to_string().contains("beta.router"),
        "alpha GET memory leaked foreign beta.router via provenance.superseded_by: {alpha_sup_mem}"
    );
    // Listing or idempotently re-applying the applied personal proposal as alpha MUST NOT leak beta.router!
    let (st, alpha_list_props) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections/manage",
        Some(json!({ "action": "list", "status": "applied" })),
        &alpha_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        !alpha_list_props.to_string().contains("beta.router"),
        "alpha reflection list leaked foreign beta.router in proposal payload: {alpha_list_props}"
    );
    let (st, alpha_reapply) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections/manage",
        Some(json!({ "action": "apply", "id": sup_prop_id })),
        &alpha_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        !alpha_reapply.to_string().contains("beta.router"),
        "alpha idempotent reflection apply leaked foreign beta.router: {alpha_reapply}"
    );

    // 9. Scoped reflection scan MUST enforce caller ambient ceiling (reject cross-project scope,
    //    clamp scope=all to caller's Layered(alpha)) and NEVER exfiltrate a beta inbox learning
    //    targeting an existing shared personal memory.
    let (st, beta_lrn) = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings",
        Some(json!({
            "scope_id": BETA_SCOPE,
            "summary": "SECRET_BETA_LEARNING_SUMMARY",
            "details": "SECRET_BETA_LEARNING_DETAILS",
            "suggested_targets": ["personal.shared-edge-node"]
        })),
        &beta_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "seed beta learning targeting personal: {beta_lrn}");

    let (st, _, raw) = call_raw(
        &app,
        Method::POST,
        "/api/v1/reflections/manage",
        Some(json!({ "action": "scan", "scope": BETA_SCOPE })),
        &alpha_hdr,
    )
    .await;
    assert_forbidden_without_leak(
        "reflection manage scan explicit foreign scope",
        st,
        &raw,
        false,
        &["SECRET_BETA_LEARNING"],
    );

    let (st, alpha_scan_all) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections/manage",
        Some(json!({ "action": "scan", "scope": "all" })),
        &alpha_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "alpha reflection scan scope=all clamped: {alpha_scan_all}");
    assert!(
        !alpha_scan_all.to_string().contains("SECRET_BETA_LEARNING"),
        "alpha reflection scan scope=all widened and exfiltrated beta learning: {alpha_scan_all}"
    );

    let (st, alpha_scan) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections/manage",
        Some(json!({ "action": "scan" })),
        &alpha_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "alpha reflection scan: {alpha_scan}");
    assert!(
        !alpha_scan.to_string().contains("SECRET_BETA_LEARNING"),
        "alpha reflection scan exfiltrated beta inbox learning: {alpha_scan}"
    );

    // Authorized beta caller DOES scan its own beta inbox learning targeting personal.shared-edge-node,
    // and the generated proposal MUST stay scoped to BETA_SCOPE (never downgraded to personal / leaked to alpha).
    let (st, beta_scan) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections/manage",
        Some(json!({ "action": "scan" })),
        &beta_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "beta reflection scan: {beta_scan}");
    assert!(
        beta_scan.to_string().contains("SECRET_BETA_LEARNING_SUMMARY"),
        "beta reflection scan should create proposal for its own learning: {beta_scan}"
    );
    let (st, alpha_after_beta_scan) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections/manage",
        Some(json!({ "action": "list", "status": "pending" })),
        &alpha_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        !alpha_after_beta_scan.to_string().contains("SECRET_BETA_LEARNING"),
        "beta scan downgraded beta learning into personal proposal visible to alpha: {alpha_after_beta_scan}"
    );

    // 10. Pending personal proposal with foreign payload.superseded_by / payload.target_scope:
    //     - list strips target_scope & superseded_by for alpha,
    //     - apply returns 403 WITHOUT echoing foreign 'beta.router' or BETA_SCOPE,
    //     - unscoped AllOrUnknown stale trace is never scanned or exposed to alpha!
    let (st, pending_sup) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections/manage",
        Some(json!({
            "action": "propose",
            "kind": "supersede_memory",
            "title": "Pending personal supersede with beta target",
            "target_memory_key": "personal.shared-edge-node",
            "payload": { "superseded_by": "beta.router", "target_scope": BETA_SCOPE }
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "seed pending personal supersede: {pending_sup}");
    let pending_sup_id = pending_sup["proposal"]["id"].as_str().unwrap().to_string();
    let (st, alpha_pending) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections/manage",
        Some(json!({ "action": "list", "status": "pending" })),
        &alpha_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let alpha_pending_str = alpha_pending.to_string();
    assert!(!alpha_pending_str.contains("beta.router"), "list leaked superseded_by: {alpha_pending}");
    assert!(!alpha_pending_str.contains(BETA_SCOPE), "list leaked target_scope: {alpha_pending}");
    let (st, _, raw) = call_raw(
        &app,
        Method::POST,
        "/api/v1/reflections/manage",
        Some(json!({ "action": "apply", "id": pending_sup_id })),
        &alpha_hdr,
    )
    .await;
    assert_forbidden_without_leak(
        "alpha apply pending personal proposal with foreign superseded_by",
        st,
        &raw,
        true,
        &["beta.router"],
    );

    // Seed an unscoped (AllOrUnknown) stale trace referencing personal.shared-edge-node:
    // alpha scan MUST NOT see or downgrade it to personal!
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::RecallTraceUpsert {
                trace_id: "trc_all_or_unknown_stale".into(),
                session_id: None,
                question: "admin stale note".into(),
                step: Some(json!({ "kind": "navigate", "nodes": ["personal.shared-edge-node"] })),
                outcome: Some("stale".into()),
                notes: Some("SECRET_ADMIN_UNSCOPED_STALE_NOTE".into()),
                missing_target: Some("personal.shared-edge-node".into()),
                timestamp: now_utc_rfc3339(),
            }],
        )
        .unwrap();
    let (st, alpha_scan_trc) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections/manage",
        Some(json!({ "action": "scan" })),
        &alpha_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        !alpha_scan_trc.to_string().contains("SECRET_ADMIN_UNSCOPED_STALE_NOTE"),
        "alpha reflection scan downgraded AllOrUnknown trace to personal: {alpha_scan_trc}"
    );

    // 11. Transcript session_id containing '#' (`ses#beta#1`) MUST be resolved via `rsplit_once('#')`
    //     on create/list/apply, and purged sessions MUST be rejected consistently on create!
    let hash_tr_path = dir.path().join("beta_hash_tr.jsonl");
    let tr_now = now_utc_rfc3339();
    std::fs::write(
        &hash_tr_path,
        format!(
            "{{\"type\":\"user\",\"timestamp\":\"{tr_now}\",\"message\":{{\"content\":\"SECRET_HASH_BETA_TURN\"}}}}\n"
        ),
    )
    .unwrap();
    let (st, ing) = call_json(
        &app,
        Method::POST,
        "/api/v1/transcripts/ingest",
        Some(json!({
            "path": hash_tr_path.to_string_lossy(),
            "host": "claude_code",
            "session_id": "ses#beta#1",
            "workstream_id": fx.beta_ws_id
        })),
        &beta_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "ingest ses#beta#1: {ing}");
    let (st, _, raw) = call_raw(
        &app,
        Method::POST,
        "/api/v1/reflections/manage",
        Some(json!({
            "action": "propose",
            "kind": "update_description",
            "title": "Try linking beta hash session",
            "target_memory_key": "personal.shared-edge-node",
            "source_turn_refs": ["ses#beta#1#0"],
            "payload": { "description": "desc" }
        })),
        &alpha_hdr,
    )
    .await;
    assert_forbidden_without_leak(
        "alpha propose referencing beta session_id containing #",
        st,
        &raw,
        true,
        &[],
    );
    store
        .purge_transcript_session_atomic("ses#beta#1", ActorRef::default())
        .unwrap();
    let (st, _, raw) = call_raw(
        &app,
        Method::POST,
        "/api/v1/reflections/manage",
        Some(json!({
            "action": "propose",
            "kind": "update_description",
            "title": "Try linking purged beta hash session",
            "target_memory_key": "personal.shared-edge-node",
            "source_turn_refs": ["ses#beta#1#0"],
            "payload": { "description": "desc" }
        })),
        &alpha_hdr,
    )
    .await;
    assert_forbidden_without_leak(
        "alpha propose referencing purged session",
        st,
        &raw,
        true,
        &[],
    );
    let (st, _, raw) = call_raw(
        &app,
        Method::POST,
        "/api/v1/reflections/manage",
        Some(json!({
            "action": "propose",
            "kind": "update_description",
            "title": "Beta referencing own purged session",
            "target_memory_key": "personal.shared-edge-node",
            "source_turn_refs": ["ses#beta#1#0"],
            "payload": { "description": "desc" }
        })),
        &beta_hdr,
    )
    .await;
    assert_forbidden_without_leak(
        "beta same-scope propose referencing purged session",
        st,
        &raw,
        false,
        &[],
    );
}
