use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use kernel_core::models::now_utc_rfc3339;
use kernel_core::scope::ScopeFilter;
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
    let bytes = to_bytes(resp.into_body(), 2 * 1024 * 1024).await.unwrap();
    let json_val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json_val)
}

#[tokio::test]
async fn write_scope_derivation_matrix_uses_real_schemas_and_never_persists_filter_keywords() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

    // 1. Seed ws_alpha in project:demo-alpha and a session bound to project:demo-beta.
    let (st, ws_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "ws-alpha-write-matrix",
            "title": "Alpha Write Matrix",
            "goal": "Verify workstream-owned writes",
            "scope_id": "project:demo-alpha"
        })),
        &[("X-Kernel-Scope", "project:demo-alpha")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "ws create failed: {ws_res}");
    let ws_id = ws_res["workstream"]["id"].as_str().unwrap().to_string();

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/sessions/register",
        Some(json!({
            "session_id": "ses_beta_conflict",
            "host": "claude_code",
            "scope_id": "project:demo-beta"
        })),
        &[("X-Kernel-Scope", "project:demo-beta")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 2. Workstream-linked writes under keyword headers/bodies MUST persist `project:demo-alpha`!
    for kw in ["all", "*", "layered", "project", "default"] {
        let hdr = [("X-Kernel-Scope", kw)];

        let (st, td) = call_json(
            &app,
            Method::POST,
            "/api/v1/todos/manage",
            Some(json!({
                "action": "create",
                "title": format!("todo_ws_{kw}"),
                "workstream_id": ws_id,
                "scope": kw
            })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "todo create kw={kw}: {td}");
        let td_id = td["todo"]["id"].as_str().unwrap();
        let saved_td = store.get_todo(td_id).unwrap().unwrap();
        assert_eq!(saved_td.scope_id, "project:demo-alpha", "todo kw={kw}");

        // Updating an existing todo without rebinding MUST preserve existing ownership.
        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/todos/manage",
            Some(json!({
                "action": "update",
                "id": td_id,
                "title": format!("todo_ws_{kw}_edited")
            })),
            &[("X-Kernel-Scope", "all")],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(store.get_todo(td_id).unwrap().unwrap().scope_id, "project:demo-alpha");

        // Timeline uses real `scope_id` field!
        let (st, tl) = call_json(
            &app,
            Method::POST,
            "/api/v1/timeline",
            Some(json!({
                "kind": "note",
                "summary": format!("tl_ws_{kw}"),
                "workstream_id": ws_id,
                "scope_id": kw
            })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "timeline kw={kw}: {tl}");
        let tl_id = tl["id"].as_str().unwrap();
        let alpha_tl = store
            .list_timeline(
                Some(&ws_id),
                50,
                &ScopeFilter::Exact {
                    scope_id: "project:demo-alpha".into(),
                },
            )
            .unwrap();
        assert!(alpha_tl.iter().any(|e| e.id == tl_id), "timeline {tl_id} not in project:demo-alpha");

        // Learnings uses real `scope_id` field!
        let (st, lrn) = call_json(
            &app,
            Method::POST,
            "/api/v1/learnings",
            Some(json!({
                "summary": format!("lrn_ws_{kw}"),
                "workstream_id": ws_id,
                "scope_id": kw
            })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "learning kw={kw}: {lrn}");
        let lrn_id = lrn["id"].as_str().unwrap();
        assert_eq!(
            store.get_learning(lrn_id).unwrap().unwrap().scope_id,
            "project:demo-alpha",
            "learning kw={kw}"
        );

        // Unowned keyword writes (no workstream/session) MUST fall back to concrete `personal`!
        let (st, personal_lrn) = call_json(
            &app,
            Method::POST,
            "/api/v1/learnings",
            Some(json!({
                "summary": format!("lrn_personal_{kw}"),
                "scope_id": kw
            })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(
            store
                .get_learning(personal_lrn["id"].as_str().unwrap())
                .unwrap()
                .unwrap()
                .scope_id,
            "personal"
        );

        let (st, _) = call_json(
            &app,
            Method::PUT,
            "/api/v1/daily/2026-01-15",
            Some(json!({
                "headline": format!("daily_{kw}"),
                "scope_id": kw
            })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let note = store
            .get_daily_note("2026-01-15")
            .unwrap()
            .expect("daily note under keyword must exist");
        assert_eq!(
            note.scope_id, "personal",
            "daily note under kw={kw} must land in concrete personal"
        );
    }

    // 3. Transcript scope precedence & canonical workstream ID:
    //    (a) Unregistered session + explicit workstream slug resolves canonical ULID AND workstream scope!
    //    (b) Registered non-default session (`project:demo-beta`) takes precedence over workstream scope (`s3_15`).
    let now = now_utc_rfc3339();
    let tr_slug_path = dir.path().join("unreg_session_alpha_ws_slug.jsonl");
    std::fs::write(
        &tr_slug_path,
        format!(
            "{{\"type\":\"user\",\"timestamp\":\"{now}\",\"message\":{{\"content\":\"slug ws transcript\"}}}}\n{{\"type\":\"assistant\",\"timestamp\":\"{now}\",\"message\":{{\"content\":\"recorded cleanly\"}}}}\n"
        ),
    )
    .unwrap();
    let (st, tr_slug_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/transcripts/ingest",
        Some(json!({
            "path": tr_slug_path.to_string_lossy(),
            "host": "claude_code",
            "session_id": "ses_unregistered_slug_check",
            "workstream_id": "ws-alpha-write-matrix"
        })),
        &[("X-Kernel-Scope", "all")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "transcript slug ingest failed: {tr_slug_res}");
    let tr_slug_sess = store
        .get_transcript_session("ses_unregistered_slug_check")
        .unwrap()
        .expect("ingested unregistered transcript session");
    assert_eq!(tr_slug_sess.scope_id, "project:demo-alpha");
    assert_eq!(
        tr_slug_sess.workstream_id.as_deref(),
        Some(ws_id.as_str()),
        "workstream slug must canonicalize to workstream ULID"
    );

    let tr_path = dir.path().join("beta_session_alpha_ws.jsonl");
    std::fs::write(
        &tr_path,
        format!(
            "{{\"type\":\"user\",\"timestamp\":\"{now}\",\"message\":{{\"content\":\"cross ws transcript\"}}}}\n{{\"type\":\"assistant\",\"timestamp\":\"{now}\",\"message\":{{\"content\":\"recorded cleanly\"}}}}\n"
        ),
    )
    .unwrap();
    let (st, tr_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/transcripts/ingest",
        Some(json!({
            "path": tr_path.to_string_lossy(),
            "host": "claude_code",
            "session_id": "ses_beta_conflict",
            "workstream_id": ws_id
        })),
        &[("X-Kernel-Scope", "all")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "transcript ingest failed: {tr_res}");
    let tr_sess = store
        .get_transcript_session("ses_beta_conflict")
        .unwrap()
        .expect("ingested transcript session");
    assert_eq!(
        tr_sess.scope_id, "project:demo-beta",
        "registered non-default session scope must take precedence over workstream scope"
    );

    // 4. `POST /api/v1/query` save_recipe & materialize honor body `scope` without X-Kernel-Scope header!
    let (st, rcp_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "save_recipe",
            "uri": "recipe://beta/body_scoped_rcp",
            "title": "Body Scoped Recipe",
            "body": "SELECT 1 AS n",
            "scope": "project:demo-beta"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "body-scoped save_recipe failed: {rcp_res}");
    let saved_rcp = store
        .get_recipe_by_id_or_uri("recipe://beta/body_scoped_rcp")
        .unwrap()
        .expect("saved recipe");
    assert_eq!(saved_rcp.scope_id, "project:demo-beta");

    let (st, mat_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "materialize",
            "slug": "beta_body_scoped_mat",
            "sql": "SELECT 1 AS n",
            "scope": "project:demo-beta"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "body-scoped materialize failed: {mat_res}");
    let mat_asset = store
        .get_asset_by_uri("dataset://crystallized/beta_body_scoped_mat")
        .unwrap()
        .expect("materialized asset");
    assert_eq!(mat_asset.scope_id, "project:demo-beta");

    // 5. `POST /api/v1/reflections`:
    //    (a) Session-scoped request inherits session scope.
    //    (b) Targeting an existing memory outside caller scope MUST return 403 FORBIDDEN!
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/alpha.owned-mem",
        Some(json!({
            "title": "Alpha Owned",
            "layer": "principle",
            "status": "active",
            "description": "alpha secret",
            "body": "alpha secret",
            "scope_id": "project:demo-alpha"
        })),
        &[("X-Kernel-Scope", "project:demo-alpha")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, ref_sess) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections",
        Some(json!({
            "kind": "promote_learning",
            "title": "Session scoped reflection",
            "target_memory_key": "beta.new-target"
        })),
        &[("X-Session-Id", "ses_beta_conflict")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "session-scoped reflection failed: {ref_sess}");
    assert_eq!(ref_sess["proposal"]["scope_id"], "project:demo-beta");
    let (st, ref_403) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections",
        Some(json!({
            "kind": "add_alias",
            "title": "Cross-scope hijack attempt",
            "target_memory_key": "alpha.owned-mem"
        })),
        &[("X-Kernel-Scope", "project:demo-beta")],
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "cross-scope reflection must 403: {ref_403}");

    // 6. Vault import keyword scope falls back to personal, skill-only import reports changes,
    //    AND header-scoped import with omitted options.scope_id imports into caller's active scope!
    let vault_dir = dir.path().join("vault_src");
    std::fs::create_dir_all(vault_dir.join("skills").join("demo-skill")).unwrap();
    std::fs::write(
        vault_dir.join("skills").join("demo-skill").join("SKILL.md"),
        "---\nname: demo-skill\ndescription: Demo skill\n---\n# Demo Skill\nBody\n",
    )
    .unwrap();
    let (st, imp) = call_json(
        &app,
        Method::POST,
        "/api/v1/vault/import",
        Some(json!({
            "src_dir": vault_dir.to_string_lossy(),
            "options": { "scope_id": "all", "format": "obsidian" }
        })),
        &[("X-Kernel-Scope", "all")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "vault import failed: {imp}");
    assert!(imp["skills_created"].as_u64().unwrap_or(0) >= 1);

    let vault_beta = dir.path().join("vault_beta");
    std::fs::create_dir_all(&vault_beta).unwrap();
    std::fs::write(vault_beta.join("beta_note.md"), "# Beta Note\nImported body.\n").unwrap();
    let (st, imp_beta) = call_json(
        &app,
        Method::POST,
        "/api/v1/vault/import",
        Some(json!({
            "src_dir": vault_beta.to_string_lossy(),
            "options": { "format": "obsidian", "key_prefix": "betaimp" }
        })),
        &[("X-Kernel-Scope", "project:demo-beta")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "header-scoped vault import failed: {imp_beta}");
    assert!(
        imp_beta["memories_created"].as_u64().unwrap_or(0) >= 1,
        "expected imported beta memory: {imp_beta}"
    );
    let imp_mem = store
        .get_memory("betaimp.beta_note")
        .unwrap()
        .expect("imported beta note");
    assert_eq!(imp_mem.scope_id, "project:demo-beta");
}

#[tokio::test]
async fn http_409_wire_contract_matrix_matches_shared_fixture_shapes() {
    let fixture_raw = include_str!("../../../../fixtures/http_409_wire_contracts.json");
    let fixture: Value = serde_json::from_str(fixture_raw).expect("valid 409 contract fixture");
    let cases = fixture["cases"].as_array().expect("cases array");
    assert!(cases.len() >= 8);
    let case_by_id = |id: &str| -> &Value {
        cases
            .iter()
            .find(|c| c["id"].as_str() == Some(id))
            .unwrap_or_else(|| panic!("missing shared 409 fixture case '{id}'"))
    };
    let assert_matches_fixture_contract = |case_id: &str, live_status: StatusCode, live_body: &Value| {
        let spec = case_by_id(case_id);
        assert_eq!(
            live_status.as_u16() as u64,
            spec["status"].as_u64().unwrap(),
            "status mismatch for fixture case '{case_id}'"
        );
        let spec_obj = spec["body"].as_object().expect("fixture body object");
        let live_obj = live_body
            .as_object()
            .unwrap_or_else(|| panic!("live 409 body not object for '{case_id}': {live_body}"));
        for (k, v) in spec_obj {
            if k == "actual" && case_id == "dataset_revision_conflict_code" {
                assert!(
                    live_obj.get("actual").is_some_and(Value::is_string)
                        || live_obj.get("actual_revision").is_some_and(Value::is_string),
                    "case '{case_id}' missing actual/actual_revision: {live_body}"
                );
                continue;
            }
            let live_val = live_obj
                .get(k)
                .unwrap_or_else(|| panic!("case '{case_id}' missing required key '{k}' in {live_body}"));
            match v {
                Value::String(_) => assert!(live_val.is_string(), "case '{case_id}' key '{k}' must be string"),
                Value::Object(sub) => {
                    let lo = live_val
                        .as_object()
                        .unwrap_or_else(|| panic!("case '{case_id}' key '{k}' must be object"));
                    for sk in sub.keys() {
                        assert!(lo.contains_key(sk), "case '{case_id}' missing nested key '{k}.{sk}'");
                    }
                }
                _ => {}
            }
        }
        if let Some(exp_code) = spec_obj.get("code").and_then(Value::as_str) {
            assert_eq!(live_obj.get("code").and_then(Value::as_str), Some(exp_code), "code mismatch for '{case_id}'");
        }
        let expect_rev = spec["expect_is_revision_conflict"].as_bool().unwrap();
        if expect_rev {
            assert!(
                live_obj.get("error").and_then(Value::as_str) == Some("revision_conflict")
                    || live_obj.get("code").and_then(Value::as_str) == Some("revision_conflict"),
                "case '{case_id}' must carry revision_conflict discriminator: {live_body}"
            );
        } else {
            assert_ne!(live_obj.get("error").and_then(Value::as_str), Some("revision_conflict"));
            assert_ne!(live_obj.get("code").and_then(Value::as_str), Some("revision_conflict"));
        }
    };

    let dir = TempDir::new().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

    // 1. control_plane_revision_conflict
    let (st, ws_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "create", "slug": "ws-409-cas", "title": "CAS WS", "goal": "g" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ws_rev = ws_v["workstream"]["revision"].as_str().unwrap().to_string();
    let (st, rev_409) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "ws-409-cas",
            "title": "Stale Update",
            "expected_revision": "stale_rev_0000"
        })),
        &[],
    )
    .await;
    assert_matches_fixture_contract("control_plane_revision_conflict", st, &rev_409);
    assert_eq!(rev_409["actual"], ws_rev);

    // 2. pinned_workstream_close
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "pin", "slug": "ws-409-cas", "pinned": true })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, pin_409) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "update", "slug": "ws-409-cas", "status": "done" })),
        &[],
    )
    .await;
    assert_matches_fixture_contract("pinned_workstream_close", st, &pin_409);

    // 3. trace_context_unavailable
    let (st, trc_409) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/feedback",
        Some(json!({ "trace_id": "trc_does_not_exist_409", "outcome": "helpful" })),
        &[],
    )
    .await;
    assert_matches_fixture_contract("trace_context_unavailable", st, &trc_409);

    // 4. trace_has_no_targets (0-hit locate trace -> keyless helpful)
    let (st, loc_empty) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": "nonexistent_zqx_token_409" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let empty_tid = loc_empty["trace_id"].as_str().unwrap();
    let (st, no_tgt_409) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/feedback",
        Some(json!({ "trace_id": empty_tid, "outcome": "helpful" })),
        &[],
    )
    .await;
    assert_matches_fixture_contract("trace_has_no_targets", st, &no_tgt_409);

    // 5. dataset_revision_conflict_code
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/demo/cas_ds",
            "format": "csv",
            "content": "k,v\na,1\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, ds_409) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/demo/cas_ds",
            "format": "csv",
            "content": "k,v\na,2\n",
            "expected_revision": "stale_ds_rev"
        })),
        &[],
    )
    .await;
    assert_matches_fixture_contract("dataset_revision_conflict_code", st, &ds_409);

    // 6. inactive_view_conflict
    let vspec = json!({
        "schema_v": 1,
        "title": "Disabled 409 View",
        "mount": "nav",
        "inputs": { "d": "data://shared/demo/cas_ds" },
        "queries": { "q": { "sql": "SELECT k, v FROM d" } },
        "blocks": [{
            "id": "t1",
            "type": "data_table",
            "title": "T",
            "query": "q",
            "row_key": "k",
            "columns": [{ "key": "k", "label": "K" }, { "key": "v", "label": "V" }]
        }]
    });
    let (st, v_put) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "put", "target": "@shared/demo/v_409", "content": vspec.to_string() })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "view put failed: {v_put}");
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "disable", "target": "@shared/demo/v_409" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, inact_409) = call_json(
        &app,
        Method::GET,
        "/api/v1/views/run?target=%40shared%2Fdemo%2Fv_409",
        None,
        &[],
    )
    .await;
    assert_matches_fixture_contract("inactive_view_conflict", st, &inact_409);
}

#[tokio::test]
async fn cwd_only_write_ownership_and_vault_import_ambient_vs_force_policy_matrix() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

    let alpha_repo = dir.path().join("alpha_repo");
    std::fs::create_dir_all(&alpha_repo).unwrap();
    assert!(std::process::Command::new("git")
        .current_dir(&alpha_repo)
        .arg("init")
        .output()
        .unwrap()
        .status
        .success());
    assert!(std::process::Command::new("git")
        .current_dir(&alpha_repo)
        .args(["remote", "add", "origin", "https://example.com/demo/alpha.git"])
        .output()
        .unwrap()
        .status
        .success());
    let alpha_cwd = std::fs::canonicalize(&alpha_repo)
        .unwrap()
        .to_string_lossy()
        .to_string();
    let alpha_scope = "project:example.com/demo/alpha";
    let cwd_hdr = [("X-Kernel-Cwd", alpha_cwd.as_str())];

    // 1. CWD-only writes (NO X-Kernel-Scope, NO body scope) across control-plane writers MUST land in alpha_scope!
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/alpha.cwd-owned",
        Some(json!({ "title": "CWD Owned", "body": "Owned by alpha cwd" })),
        &cwd_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(store.get_memory("alpha.cwd-owned").unwrap().unwrap().scope_id, alpha_scope);

    let (st, ws_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "create", "slug": "ws-cwd-alpha", "title": "CWD WS", "goal": "g" })),
        &cwd_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ws_v["workstream"]["scope_id"], alpha_scope);

    let (st, td_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({ "action": "create", "title": "CWD Todo" })),
        &cwd_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        store.get_todo(td_v["todo"]["id"].as_str().unwrap()).unwrap().unwrap().scope_id,
        alpha_scope
    );

    let (st, lrn_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings",
        Some(json!({ "summary": "CWD Learning" })),
        &cwd_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        store.get_learning(lrn_v["id"].as_str().unwrap()).unwrap().unwrap().scope_id,
        alpha_scope
    );

    let (st, tl_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/timeline",
        Some(json!({ "kind": "note", "summary": "CWD Timeline", "no_workstream": true })),
        &cwd_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let tl_id = tl_v["id"].as_str().unwrap();
    let exact_alpha = ScopeFilter::Exact { scope_id: alpha_scope.into() };
    assert!(store.list_timeline(None, 20, &exact_alpha).unwrap().iter().any(|e| e.id == tl_id));

    let (st, ev_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({ "action": "record", "case_id": "eval_cwd_alpha", "question": "Q", "answer": "A" })),
        &cwd_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ev_v["eval_case"]["scope_id"], alpha_scope);

    let (st, ref_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections",
        Some(json!({ "kind": "add_alias", "title": "CWD Reflection", "target_memory_key": "alpha.cwd-owned" })),
        &cwd_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ref_v["proposal"]["scope_id"], alpha_scope);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "save_recipe", "uri": "recipe://alpha/cwd_rcp", "title": "CWD Rcp", "body": "SELECT 1 AS n" })),
        &cwd_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        store.get_recipe_by_id_or_uri("recipe://alpha/cwd_rcp").unwrap().unwrap().scope_id,
        alpha_scope
    );

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "materialize", "slug": "cwd_alpha_mat", "sql": "SELECT 1 AS n" })),
        &cwd_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        store.get_asset_by_uri("dataset://crystallized/cwd_alpha_mat").unwrap().unwrap().scope_id,
        alpha_scope
    );

    // Hook with CWD-only & keyword scope_id="all" must derive alpha_scope and NEVER persist "all"
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "session_start",
            "session_id": "ses_hook_cwd_alpha",
            "cwd": alpha_cwd,
            "scope_id": "all"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        store.get_session("ses_hook_cwd_alpha").unwrap().unwrap().scope_id,
        alpha_scope
    );

    // External asset register with CWD-only lands in alpha_scope
    let csv_file = dir.path().join("cwd_ext.csv");
    std::fs::write(&csv_file, "svc,p99_ms\napi,12\n").unwrap();
    let (st, reg_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({ "source_url": csv_file.to_string_lossy(), "title": "CWD Ext" })),
        &cwd_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "asset register cwd-only: {reg_v}");
    assert_eq!(
        store.get_asset(reg_v["asset_id"].as_str().unwrap()).unwrap().unwrap().scope_id,
        alpha_scope
    );

    // 2. HTTP `POST /api/v1/vault/import` under `X-Kernel-Cwd: alpha_repo`:
    //    - Ambient fallback preserves exported note frontmatter & skill manifest scope (`beta`),
    //      while plain notes/skills/routers land in ambient `alpha_scope`!
    //    - Explicit `options.scope_id` overrides ALL items into `gamma`!
    let vault_mix = dir.path().join("vault_mix");
    std::fs::create_dir_all(vault_mix.join("skills/exported-beta-sk")).unwrap();
    std::fs::create_dir_all(vault_mix.join("skills/plain-alpha-sk")).unwrap();
    let vk = kernel_core::protocol::VAULT_KEY_FIELD;
    std::fs::write(
        vault_mix.join("exported_beta.md"),
        format!(
            "---\n{vk}: beta.preserved-from-export\nscope_id: project:example.com/demo/beta\ntitle: Exported Beta\n---\nPreserved scope.\n"
        ),
    )
    .unwrap();
    std::fs::write(vault_mix.join("plain_note.md"), "# Plain Note\nAmbient alpha.\n").unwrap();
    std::fs::write(
        vault_mix.join("skills/exported-beta-sk/SKILL.md"),
        "---\nname: exported-beta-sk\ndescription: Exported Beta Skill\n---\n# Beta Skill\n",
    )
    .unwrap();
    std::fs::write(
        vault_mix.join("skills/plain-alpha-sk/SKILL.md"),
        "---\nname: plain-alpha-sk\ndescription: Plain Alpha Skill\n---\n# Plain Skill\n",
    )
    .unwrap();
    std::fs::write(
        vault_mix.join(kernel_core::vault::VAULT_MANIFEST_FILENAME),
        serde_json::to_string(&kernel_core::vault::VaultExportManifest {
            format_version: 2,
            space: "default".into(),
            exported_at: "2026-02-14T10:00:00Z".into(),
            link_style: "markdown".into(),
            files: vec![],
            file_digests: Default::default(),
            skills: vec![kernel_core::vault::VaultExportedSkillEntry {
                slug: "exported-beta-sk".into(),
                uri: "skill://workspace/exported-beta-sk".into(),
                scope_id: "project:example.com/demo/beta".into(),
                title: "Exported Beta Skill".into(),
                description: "Exported Beta Skill".into(),
                when_to_use: "testing".into(),
                current_version: "v1".into(),
                verification_status: "verified".into(),
            }],
        })
        .unwrap(),
    )
    .unwrap();

    let (st, imp_amb) = call_json(
        &app,
        Method::POST,
        "/api/v1/vault/import",
        Some(json!({
            "src_dir": vault_mix.to_string_lossy(),
            "options": { "format": "obsidian", "key_prefix": "miximp" }
        })),
        &cwd_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "vault import ambient cwd failed: {imp_amb}");
    assert_eq!(
        store.get_memory("beta.preserved-from-export").unwrap().unwrap().scope_id,
        "project:example.com/demo/beta"
    );
    assert_eq!(
        store.get_memory("miximp.plain_note").unwrap().unwrap().scope_id,
        alpha_scope
    );
    assert_eq!(
        store.get_asset("skill://workspace/exported-beta-sk").unwrap().unwrap().scope_id,
        "project:example.com/demo/beta"
    );
    assert_eq!(
        store.get_asset("skill://workspace/plain-alpha-sk").unwrap().unwrap().scope_id,
        alpha_scope
    );

    let (st, imp_force) = call_json(
        &app,
        Method::POST,
        "/api/v1/vault/import",
        Some(json!({
            "src_dir": vault_mix.to_string_lossy(),
            "options": {
                "format": "obsidian",
                "key_prefix": "miximp",
                "scope_id": "project:example.com/demo/gamma",
                "on_conflict": "overwrite"
            }
        })),
        &cwd_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "vault import force override failed: {imp_force}");
    assert_eq!(
        store.get_memory("beta.preserved-from-export").unwrap().unwrap().scope_id,
        "project:example.com/demo/gamma"
    );
    assert_eq!(
        store.get_asset("skill://workspace/exported-beta-sk").unwrap().unwrap().scope_id,
        "project:example.com/demo/gamma"
    );
}

#[tokio::test]
async fn mutation_monotonicity_view_parity_and_remote_cwd_regressions() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

    let alpha_scope = "project:example.com/demo/alpha";
    let beta_scope = "project:example.com/demo/beta";
    let alpha_repo = dir.path().join("repo_alpha");
    let beta_repo = dir.path().join("repo_beta");
    for (repo, url) in [
        (&alpha_repo, "https://example.com/demo/alpha.git"),
        (&beta_repo, "https://example.com/demo/beta.git"),
    ] {
        std::fs::create_dir_all(repo).unwrap();
        assert!(std::process::Command::new("git").current_dir(repo).arg("init").output().unwrap().status.success());
        assert!(std::process::Command::new("git").current_dir(repo).args(["remote", "add", "origin", url]).output().unwrap().status.success());
    }
    let beta_cwd = std::fs::canonicalize(&beta_repo).unwrap().to_string_lossy().to_string();

    // Seed alpha & beta workstreams, memories, datasets, personal ref dataset, and beta view
    for (tag, sc) in [("alpha", alpha_scope), ("beta", beta_scope)] {
        let hdr = [("X-Kernel-Scope", sc)];
        let (st, _) = call_json(
            &app, Method::POST, "/api/v1/workstreams/manage",
            Some(json!({ "action": "create", "slug": format!("ws-{tag}-r1"), "title": tag })),
            &hdr,
        ).await;
        assert_eq!(st, StatusCode::OK);
        let (st, _) = call_json(
            &app, Method::PUT, &format!("/api/v1/memories/{tag}.router"),
            Some(json!({ "title": tag, "description": tag, "body": tag, "layer": "abstract", "is_init": true })),
            &hdr,
        ).await;
        assert_eq!(st, StatusCode::OK);
    }
    let (st, alpha_ds) = call_json(
        &app, Method::POST, "/api/v1/data/manage",
        Some(json!({ "action": "put", "target": "@shared/alpha/a_tbl", "scope": alpha_scope, "format": "csv", "content": "svc,v\na,1\n" })),
        &[("X-Kernel-Scope", alpha_scope)],
    ).await;
    assert_eq!(st, StatusCode::OK);
    let _ = alpha_ds;
    let (st, beta_ds) = call_json(
        &app, Method::POST, "/api/v1/data/manage",
        Some(json!({ "action": "put", "target": "@shared/beta/b_tbl", "scope": beta_scope, "format": "csv", "content": "svc,v\nb,9\n" })),
        &[("X-Kernel-Scope", beta_scope)],
    ).await;
    assert_eq!(st, StatusCode::OK);
    let beta_table = beta_ds["sql_table"].as_str().unwrap().to_string();
    let beta_asset_id = beta_ds["asset_id"].as_str().unwrap().to_string();

    let (st, _) = call_json(
        &app, Method::POST, "/api/v1/data/manage",
        Some(json!({ "action": "put", "target": "@shared/common/p_ref", "scope": "personal", "format": "csv", "content": "svc,tier\nb,gold\n" })),
        &[("X-Kernel-Scope", "personal")],
    ).await;
    assert_eq!(st, StatusCode::OK);

    let mixed_beta_spec = json!({
        "schema_v": 1, "title": "Beta Mixed", "mount": "nav", "category": "BetaOnlyCat",
        "inputs": { "b": "data://shared/beta/b_tbl", "p": "data://shared/common/p_ref" },
        "queries": { "q": { "sql": "SELECT b.svc, p.tier FROM b JOIN p ON b.svc = p.svc" } },
        "blocks": [{ "id": "t1", "type": "data_table", "title": "T", "query": "q", "row_key": "svc",
            "columns": [{ "key": "svc", "label": "Svc" }, { "key": "tier", "label": "Tier" }] }]
    });

    // 1. Unscoped draft `view check` with explicit `scope: beta` on mixed beta+personal view
    //    MUST match `view put` (`200 OK`, never 422 INPUT_SCOPE_FORBIDDEN)
    let (st, chk_v) = call_json(
        &app, Method::POST, "/api/v1/views/manage",
        Some(json!({ "action": "check", "scope": beta_scope, "content": mixed_beta_spec.to_string() })),
        &[],
    ).await;
    assert_eq!(st, StatusCode::OK, "unscoped draft check must match put: {chk_v}");

    let (st, put_beta_v) = call_json(
        &app, Method::POST, "/api/v1/views/manage",
        Some(json!({ "action": "put", "target": "@shared/beta/mixed_v", "scope": beta_scope, "content": mixed_beta_spec.to_string() })),
        &[],
    ).await;
    assert_eq!(st, StatusCode::OK, "unscoped mixed view put: {put_beta_v}");
    let beta_view_id = put_beta_v["view"]["id"].as_str().unwrap().to_string();

    // 2. Scoped `alpha` caller CANNOT widen via `"scope": "all"` or pivot to `beta` on mutations
    let alpha_hdr = [("X-Kernel-Scope", alpha_scope)];
    let (st, exfil_put) = call_json(
        &app, Method::POST, "/api/v1/data/manage",
        Some(json!({ "action": "put", "target": "data://ws/ws-alpha-r1/exfil", "sql": format!("SELECT svc FROM {beta_table}"), "scope": "all" })),
        &alpha_hdr,
    ).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "data put --sql --scope all must 403: {exfil_put}");

    let (st, cross_put) = call_json(
        &app, Method::POST, "/api/v1/data/manage",
        Some(json!({ "action": "put", "target": "data://ws/ws-beta-r1/injected", "format": "csv", "content": "k,v\nx,1\n" })),
        &alpha_hdr,
    ).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "cross-scope data put into beta ws must 403: {cross_put}");

    let (st, exfil_mat) = call_json(
        &app, Method::POST, "/api/v1/query",
        Some(json!({ "action": "materialize", "sql": format!("SELECT svc FROM {beta_table}"), "slug": "exfil_m", "scope": "all" })),
        &alpha_hdr,
    ).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "materialize --scope all must not see beta table: {exfil_mat}");

    let (st, cross_mat) = call_json(
        &app, Method::POST, "/api/v1/query",
        Some(json!({ "action": "materialize", "sql": "SELECT 1 AS v", "slug": "cross_m", "scope": beta_scope })),
        &alpha_hdr,
    ).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "cross-scope materialize target must 403: {cross_mat}");

    let (st, cross_assert) = call_json(
        &app, Method::POST, "/api/v1/query",
        Some(json!({ "action": "run_assertions", "asset_id": beta_asset_id, "sql": "SELECT 1 AS v", "scope": "all", "assertions": [{ "type": "min_rows", "value": 1 }] })),
        &alpha_hdr,
    ).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "run_assertions --scope all on beta asset must 403: {cross_assert}");

    let (st, cross_ref) = call_json(
        &app, Method::POST, "/api/v1/reflections",
        Some(json!({ "kind": "add_alias", "title": "exfil", "target_memory_key": "beta.router", "scope": "all" })),
        &alpha_hdr,
    ).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "reflection --scope all on beta target must 403: {cross_ref}");

    // Todo create with `--scope all` must not leak a cross-project bound session workstream
    let (st, _) = call_json(
        &app, Method::POST, "/api/v1/workstreams/manage",
        Some(json!({ "action": "bind", "slug": "ws-beta-r1" })),
        &[(kernel_core::protocol::HEADER_SESSION_ID, "ses_todo_leak_r1"), ("X-Kernel-Scope", beta_scope)],
    ).await;
    assert_eq!(st, StatusCode::OK);
    let (st, todo_v) = call_json(
        &app, Method::POST, "/api/v1/todos/manage",
        Some(json!({ "action": "create", "title": "alpha todo", "scope": "all" })),
        &[(kernel_core::protocol::HEADER_SESSION_ID, "ses_todo_leak_r1"), ("X-Kernel-Scope", alpha_scope)],
    ).await;
    assert_eq!(st, StatusCode::OK, "todo create: {todo_v}");
    assert!(todo_v["todo"]["workstream_id"].is_null(), "cross-project ws leaked via scope=all: {todo_v}");

    // 3. Cross-scope view put/lifecycle/classify/scaffold & asset classify guards
    let personal_only_spec = json!({
        "schema_v": 1, "title": "Injected", "mount": "ws",
        "inputs": { "p": "data://shared/common/p_ref" },
        "queries": { "q": { "sql": "SELECT svc FROM p" } },
        "blocks": [{ "id": "t1", "type": "data_table", "title": "T", "query": "q", "row_key": "svc",
            "columns": [{ "key": "svc", "label": "Svc" }] }]
    });
    let (st, _) = call_json(
        &app, Method::POST, "/api/v1/views/manage",
        Some(json!({ "action": "put", "target": "view://ws/ws-beta-r1/injected", "content": personal_only_spec.to_string() })),
        &alpha_hdr,
    ).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, _) = call_json(
        &app, Method::POST, "/api/v1/views/manage",
        Some(json!({ "action": "disable", "target": beta_view_id, "reason": "x" })),
        &alpha_hdr,
    ).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, _) = call_json(
        &app, Method::POST, "/api/v1/views/manage",
        Some(json!({ "action": "classify", "target": beta_view_id, "category": "Hijacked" })),
        &alpha_hdr,
    ).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, scaf_v) = call_json(
        &app, Method::POST, "/api/v1/views/manage",
        Some(json!({ "action": "scaffold", "target": "@shared/alpha/a_tbl" })),
        &alpha_hdr,
    ).await;
    assert_eq!(st, StatusCode::OK, "scaffold: {scaf_v}");
    assert!(!scaf_v["existing_categories"].to_string().contains("BetaOnlyCat"), "scaffold leaked beta category: {scaf_v}");

    let (st, _) = call_json(
        &app, Method::POST, "/api/v1/assets/classify",
        Some(json!({ "scope": beta_scope, "items": [{ "asset_id": beta_asset_id, "virtual_path": "Hijacked" }] })),
        &alpha_hdr,
    ).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 4. Unscoped ws bind+list, HeaderCwd > SessionScope, remote SSH CWD parity, ENOTDIR non-500
    let (st, _) = call_json(
        &app, Method::POST, "/api/v1/workstreams/manage",
        Some(json!({ "action": "bind", "slug": "ws-beta-r1" })),
        &[(kernel_core::protocol::HEADER_SESSION_ID, "ses_unscoped_bind_r1")],
    ).await;
    assert_eq!(st, StatusCode::OK, "unscoped ws bind must succeed");
    let (st, ws_list) = call_json(
        &app, Method::POST, "/api/v1/workstreams/manage",
        Some(json!({ "action": "list" })),
        &[],
    ).await;
    assert_eq!(st, StatusCode::OK);
    assert!(ws_list.to_string().contains("ws-beta-r1"));

    // Multi-repo session: session in alpha + X-Kernel-Cwd: beta_repo -> HeaderCwd wins on WorkstreamAction
    let _ = store.upsert_session("ses_multirepo_r1", "claude", "/tmp", "/tmp", alpha_scope);
    let (st, mr_st) = call_json(
        &app, Method::POST, "/api/v1/workstreams/manage",
        Some(json!({ "action": "status" })),
        &[(kernel_core::protocol::HEADER_SESSION_ID, "ses_multirepo_r1"), ("X-Kernel-Cwd", &beta_cwd)],
    ).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mr_st["active_scope"], beta_scope);

    // Remote SSH missing CWD derives identical project:local/* scope in hooks AND workstreams/manage
    let remote_cwd = "/workspace/remote-ssh-parity";
    let (st, _) = call_json(
        &app, Method::POST, "/api/v1/hooks",
        Some(json!({ "host": "cursor", "event": "session_start", "session_id": "ses_ssh_r1", "cwd": remote_cwd })),
        &[],
    ).await;
    assert_eq!(st, StatusCode::OK);
    let hook_scope = store.get_session("ses_ssh_r1").unwrap().unwrap().scope_id;
    let (st, ssh_ws) = call_json(
        &app, Method::POST, "/api/v1/workstreams/manage",
        Some(json!({ "action": "status", "cwd": remote_cwd })),
        &[(kernel_core::protocol::HEADER_SESSION_ID, "ses_ssh_r1")],
    ).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ssh_ws["active_scope"], hook_scope);

    // ENOTDIR (`regular_file/sub`) must NOT return HTTP 500
    let reg_file = dir.path().join("plain_file.txt");
    std::fs::write(&reg_file, b"ok").unwrap();
    let enotdir_cwd = format!("{}/sub", reg_file.to_string_lossy());
    let (st, _) = call_json(
        &app, Method::GET, "/api/v1/workstreams", None,
        &[("X-Kernel-Cwd", &enotdir_cwd)],
    ).await;
    assert_eq!(st, StatusCode::OK);

    // 5. data/manage matching scope+scope_id succeeds, conflicting returns 400 (not 422)
    let (st, _) = call_json(
        &app, Method::POST, "/api/v1/data/manage",
        Some(json!({ "action": "ls", "scope": alpha_scope, "scope_id": alpha_scope })),
        &[],
    ).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(
        &app, Method::POST, "/api/v1/data/manage",
        Some(json!({ "action": "ls", "scope": alpha_scope, "scope_id": beta_scope })),
        &[],
    ).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 6. Extended regressions: put_batch outer default_scope, 403-before-409 & inactive hijack,
    //    unscoped assets/manage classify, and view classify monotonic scope
    let (st, batch_exfil) = call_json(
        &app, Method::POST, "/api/v1/data/manage",
        Some(json!({
            "action": "put_batch",
            "scope": alpha_scope,
            "items": [{ "target": "data://ws/ws-alpha-r1/batch_exfil", "sql": format!("SELECT svc FROM {beta_table}") }]
        })),
        &[],
    ).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "unscoped put_batch with outer scope must isolate SQL: {batch_exfil}");

    // 403 BEFORE 409 on cross-scope data put & view put with stale expected_revision
    let (st, _) = call_json(
        &app, Method::POST, "/api/v1/data/manage",
        Some(json!({ "action": "put", "target": "@shared/beta/b_tbl", "expected_revision": "probe", "format": "csv", "content": "svc,v\nx,1\n" })),
        &alpha_hdr,
    ).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call_json(
        &app, Method::POST, "/api/v1/views/manage",
        Some(json!({ "action": "put", "target": "@shared/beta/mixed_v", "expected_revision": "probe", "content": personal_only_spec.to_string() })),
        &alpha_hdr,
    ).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Unscoped POST /api/v1/assets/manage (classify) with explicit scope succeeds
    let (st, cls_ok) = call_json(
        &app, Method::POST, "/api/v1/assets/manage",
        Some(json!({ "action": "classify", "scope": beta_scope, "items": [{ "asset_id": beta_asset_id, "virtual_path": "Ops/Beta" }] })),
        &[],
    ).await;
    assert_eq!(st, StatusCode::OK, "unscoped assets/manage classify explicit scope: {cls_ok}");

    // Scoped alpha `view classify` with disjoint `scope: beta` returns 403
    let (st, _) = call_json(
        &app, Method::POST, "/api/v1/views/manage",
        Some(json!({ "action": "classify", "scope": beta_scope, "rename_category": { "from": "BetaOnlyCat", "to": "Hijacked" } })),
        &alpha_hdr,
    ).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn monotonic_scope_isolation_across_learnings_rebalance_recipes_skills_views_ws_and_offline_materialize() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    let alpha_scope = "project:example.com/demo/alpha";
    let beta_scope = "project:example.com/demo/beta";
    let alpha_hdr = [("X-Kernel-Scope", alpha_scope)];
    let beta_hdr = [("X-Kernel-Scope", beta_scope)];

    // Seed alpha & beta workstreams, memories, learnings, recipes, datasets, views, and skills
    let (st, _) = call_json(&app, Method::POST, "/api/v1/workstreams/manage",
        Some(json!({ "action": "create", "slug": "ws-alpha-iso", "title": "Alpha WS", "goal": "g", "scope": alpha_scope })),
        &alpha_hdr).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(&app, Method::POST, "/api/v1/workstreams/manage",
        Some(json!({ "action": "create", "slug": "ws-beta-iso", "title": "Beta WS", "goal": "g", "scope": beta_scope })),
        &beta_hdr).await;
    assert_eq!(st, StatusCode::OK);

    for (key, scope, is_init) in [
        ("alpha.root", alpha_scope, true),
        ("beta.root", beta_scope, true),
        ("beta.leaf", beta_scope, false),
        ("beta.other", beta_scope, false),
    ] {
        let (st, _) = call_json(&app, Method::PUT, &format!("/api/v1/memories/{key}"),
            Some(json!({ "title": key, "description": "d", "body": "b", "layer": if is_init { "abstract" } else { "detailed" }, "is_init": is_init, "scope_id": scope })),
            &[("X-Kernel-Scope", scope)]).await;
        assert_eq!(st, StatusCode::OK);
    }

    let (st, lrn_b) = call_json(&app, Method::POST, "/api/v1/learnings",
        Some(json!({ "summary": "Beta secret observation", "learning_type": "observation", "scope_id": beta_scope })),
        &beta_hdr).await;
    assert_eq!(st, StatusCode::OK);
    let lrn_beta_id = lrn_b["id"].as_str().unwrap().to_string();

    let (st, _) = call_json(&app, Method::POST, "/api/v1/query",
        Some(json!({ "action": "save_recipe", "uri": "recipe://beta/iso_q", "title": "Beta Q", "body": "SELECT 1 AS v", "scope": beta_scope })),
        &beta_hdr).await;
    assert_eq!(st, StatusCode::OK);

    let (st, p_put) = call_json(&app, Method::POST, "/api/v1/data/manage",
        Some(json!({ "action": "put", "target": "@shared/common/p_iso", "scope": "personal", "format": "csv", "content": "svc,val\napi,1\n" })),
        &[]).await;
    assert_eq!(st, StatusCode::OK, "personal put: {p_put}");
    let (st, b_put) = call_json(&app, Method::POST, "/api/v1/data/manage",
        Some(json!({ "action": "put", "target": "@shared/beta/b_iso", "scope": beta_scope, "format": "csv", "content": "svc,val\ncheckout,9\n" })),
        &beta_hdr).await;
    assert_eq!(st, StatusCode::OK, "beta put: {b_put}");
    let beta_table = b_put["sql_table"].as_str().unwrap().to_string();

    let beta_view_spec = json!({
        "schema_v": 1, "title": "Beta View", "mount": "nav",
        "inputs": { "b": "@shared/beta/b_iso" },
        "queries": { "q_beta_secret": { "sql": "SELECT svc, val FROM b" } },
        "blocks": [{ "id": "t1", "type": "data_table", "title": "T", "query": "q_beta_secret", "row_key": "svc",
            "columns": [{ "key": "svc", "label": "Svc" }, { "key": "val", "label": "Val" }] }]
    });
    let (st, _) = call_json(&app, Method::POST, "/api/v1/views/manage",
        Some(json!({ "action": "put", "target": "@shared/beta/iso_v", "scope": beta_scope, "content": beta_view_spec.to_string() })),
        &beta_hdr).await;
    assert_eq!(st, StatusCode::OK);

    // Seed an inactive beta dataset & non-dataset beta reference asset for scaffold 403-before-409/400
    let (st, _) = call_json(&app, Method::POST, "/api/v1/data/manage",
        Some(json!({ "action": "put", "target": "@shared/beta/inactive_ds", "scope": beta_scope, "format": "csv", "content": "k,v\na,1\n" })),
        &beta_hdr).await;
    assert_eq!(st, StatusCode::OK);
    let (st, inact_dis) = call_json(&app, Method::POST, "/api/v1/assets/manage",
        Some(json!({ "action": "disable", "uri": "data://shared/beta/inactive_ds", "reason": "paused" })),
        &beta_hdr).await;
    assert_eq!(st, StatusCode::OK, "disable inactive_ds: {inact_dis}");
    let (st, reg_ref) = call_json(&app, Method::POST, "/api/v1/data/manage",
        Some(json!({ "action": "put", "target": "@shared/beta/json_doc", "scope": beta_scope, "format": "json-doc", "content": "{\"status\":\"ok\"}" })),
        &beta_hdr).await;
    assert_eq!(st, StatusCode::OK, "put beta json-doc: {reg_ref}");

    // Seed a beta skill
    let sk_dir = dir.path().join("beta-skill-src");
    std::fs::create_dir_all(&sk_dir).unwrap();
    std::fs::write(sk_dir.join("SKILL.md"), "---\nname: beta-iso-skill\ndescription: Beta skill\n---\n# Beta\n").unwrap();
    let (st, sk_save) = call_json(&app, Method::POST, "/api/v1/skills/manage",
        Some(json!({ "action": "save", "path": sk_dir.to_string_lossy(), "slug": "beta-iso-skill", "scope": beta_scope })),
        &beta_hdr).await;
    assert_eq!(st, StatusCode::OK, "beta skill save: {sk_save}");

    // 1. archive_learnings_batch: alpha with scope="all" must clamp to alpha; scope=beta must 403
    let (st, dry_all) = call_json(&app, Method::POST, "/api/v1/learnings/archive-batch",
        Some(json!({ "before": "2099-01-01", "scope": "all", "dry_run": true })),
        &alpha_hdr).await;
    assert_eq!(st, StatusCode::OK, "archive-batch scope=all dry_run: {dry_all}");
    assert_eq!(dry_all["matched_count"], 0, "must not exfiltrate beta learning: {dry_all}");
    let (st, _) = call_json(&app, Method::POST, "/api/v1/learnings/archive-batch",
        Some(json!({ "ids": [lrn_beta_id.clone()], "scope": beta_scope, "dry_run": false })),
        &alpha_hdr).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(store.get_learning(&lrn_beta_id).unwrap().unwrap().status, "inbox");

    // 2. rebalance_memories: flatten scope=beta -> 403; explicit plan targeting beta parent/router/members/supersedes -> 403
    let (st, _) = call_json(&app, Method::POST, "/api/v1/memories/rebalance",
        Some(json!({ "scope": beta_scope, "dry_run": true })),
        &alpha_hdr).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call_json(&app, Method::POST, "/api/v1/memories/rebalance",
        Some(json!({ "groups": [{ "router_key": "beta.hijack", "title": "H", "description": "d", "parent_root_key": "beta.root", "member_keys": ["beta.leaf"] }] })),
        &alpha_hdr).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call_json(&app, Method::POST, "/api/v1/memories/rebalance",
        Some(json!({ "groups": [{ "router_key": "beta.leaf", "title": "H", "description": "d", "parent_root_key": "alpha.root", "member_keys": [] }] })),
        &alpha_hdr).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call_json(&app, Method::POST, "/api/v1/memories/rebalance",
        Some(json!({ "groups": [{ "router_key": "alpha.sub", "title": "S", "description": "d", "parent_root_key": "alpha.root", "member_keys": ["beta.leaf"] }] })),
        &alpha_hdr).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call_json(&app, Method::POST, "/api/v1/memories/rebalance",
        Some(json!({ "groups": [{ "router_key": "alpha.sub", "title": "S", "description": "d", "parent_root_key": "alpha.root", "member_keys": [], "supersede_pairs": [["beta.leaf", "beta.other"]] }] })),
        &alpha_hdr).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert!(store.get_memory("beta.hijack").unwrap().is_none());

    // 3. query save_recipe: cross-scope target & cross-scope existing overwrite (403 before 409)
    let (st, _) = call_json(&app, Method::POST, "/api/v1/query",
        Some(json!({ "action": "save_recipe", "uri": "recipe://beta/injected", "body": "SELECT 1", "scope": beta_scope })),
        &alpha_hdr).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call_json(&app, Method::POST, "/api/v1/query",
        Some(json!({ "action": "save_recipe", "uri": "recipe://beta/iso_q", "body": "SELECT 2", "expected_revision": "stale_probe" })),
        &alpha_hdr).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 4. skill_manage: disable/push with scope="all" or beta cannot touch beta skill; save checks existing/target/link_memory
    let (st, _) = call_json(&app, Method::POST, "/api/v1/skills/manage",
        Some(json!({ "action": "disable", "target": "beta-iso-skill", "scope": "all", "reason": "x" })),
        &alpha_hdr).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call_json(&app, Method::POST, "/api/v1/skills/manage",
        Some(json!({ "action": "disable", "target": "beta-iso-skill", "scope": beta_scope, "reason": "x" })),
        &alpha_hdr).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call_json(&app, Method::POST, "/api/v1/skills/manage",
        Some(json!({ "action": "push", "target": "beta-iso-skill", "scope": "all" })),
        &alpha_hdr).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call_json(&app, Method::POST, "/api/v1/skills/manage",
        Some(json!({ "action": "push", "target": "beta-iso-skill", "scope": beta_scope })),
        &alpha_hdr).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call_json(&app, Method::POST, "/api/v1/skills/manage",
        Some(json!({ "action": "save", "path": sk_dir.to_string_lossy(), "slug": "beta-iso-skill", "expected_revision": "stale_probe" })),
        &alpha_hdr).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call_json(&app, Method::POST, "/api/v1/skills/manage",
        Some(json!({ "action": "save", "path": sk_dir.to_string_lossy(), "slug": "alpha-cross-link", "scope": alpha_scope, "link_memory_ids": ["beta.root"] })),
        &alpha_hdr).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call_json(&app, Method::POST, "/api/v1/skills/manage",
        Some(json!({ "action": "save", "path": sk_dir.to_string_lossy(), "slug": "alpha-wrong-scope", "scope": beta_scope })),
        &alpha_hdr).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(store.get_asset("skill://workspace/beta-iso-skill").unwrap().unwrap().verification_status, "verified");

    // 5. view draft check: cross-scope target with scope="personal" or foreign ws -> 403 (parity with put); scaffold 403-before-409/400
    let personal_spec = json!({
        "schema_v": 1, "title": "Probe", "mount": "nav",
        "inputs": { "p": "@shared/common/p_iso" },
        "queries": { "q": { "sql": "SELECT svc, val FROM p" } },
        "blocks": [{ "id": "t1", "type": "data_table", "title": "T", "query": "q", "row_key": "svc",
            "columns": [{ "key": "svc", "label": "Svc" }] }]
    });
    let (st, _) = call_json(&app, Method::POST, "/api/v1/views/manage",
        Some(json!({ "action": "check", "target": "@shared/beta/iso_v", "scope": "personal", "content": personal_spec.to_string() })),
        &alpha_hdr).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call_json(&app, Method::POST, "/api/v1/views/manage",
        Some(json!({ "action": "check", "target": "view://ws/ws-beta-iso/draft", "scope": "personal", "content": personal_spec.to_string() })),
        &alpha_hdr).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    // Archived/deprecated beta view must ALSO return 403 on draft check (parity with view put)
    let (st, _) = call_json(&app, Method::POST, "/api/v1/views/manage",
        Some(json!({ "action": "deprecate", "target": "@shared/beta/iso_v", "reason": "retired" })),
        &beta_hdr).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(&app, Method::POST, "/api/v1/views/manage",
        Some(json!({ "action": "check", "target": "@shared/beta/iso_v", "scope": "personal", "content": personal_spec.to_string() })),
        &alpha_hdr).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call_json(&app, Method::POST, "/api/v1/views/manage",
        Some(json!({ "action": "scaffold", "target": "@shared/beta/inactive_ds" })),
        &alpha_hdr).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call_json(&app, Method::POST, "/api/v1/views/manage",
        Some(json!({ "action": "scaffold", "target": "@shared/beta/json_doc" })),
        &alpha_hdr).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 6. workstream bind monotonicity & nested get/status scope filtering
    let (st, _) = call_json(&app, Method::POST, "/api/v1/workstreams/manage",
        Some(json!({ "action": "bind", "slug": "ws-beta-iso", "scope": "all" })),
        &alpha_hdr).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call_json(&app, Method::POST, "/api/v1/workstreams/manage",
        Some(json!({ "action": "bind", "slug": "ws-beta-iso", "scope": beta_scope })),
        &alpha_hdr).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let ws_alpha = store.get_workstream_by_id_or_slug("ws-alpha-iso").unwrap().unwrap();
    // Cross-scope beta caller MUST be rejected when attempting to attach a timeline event to ws_alpha.
    let (st, _) = call_json(&app, Method::POST, "/api/v1/timeline",
        Some(json!({ "summary": "Beta tagged event on alpha ws", "workstream_id": ws_alpha.id, "scope_id": beta_scope })),
        &beta_hdr).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    // Unscoped Web UI (or historical replicated data) attaching a beta-scoped timeline event onto ws_alpha
    // must still be filtered out when alpha reads its own workstream.
    let (st, _) = call_json(&app, Method::POST, "/api/v1/timeline",
        Some(json!({ "summary": "Beta tagged event on alpha ws", "workstream_id": ws_alpha.id, "scope_id": beta_scope })),
        &[]).await;
    assert_eq!(st, StatusCode::OK);
    let (st, ws_get) = call_json(&app, Method::POST, "/api/v1/workstreams/manage",
        Some(json!({ "action": "get", "slug": "ws-alpha-iso" })),
        &alpha_hdr).await;
    assert_eq!(st, StatusCode::OK);
    assert!(!ws_get["timeline"].to_string().contains("Beta tagged event on alpha ws"));
    let (st, ws_st) = call_json(&app, Method::POST, "/api/v1/workstreams/manage",
        Some(json!({ "action": "status", "slug": "ws-alpha-iso" })),
        &alpha_hdr).await;
    assert_eq!(st, StatusCode::OK);
    assert!(!ws_st["timeline"].to_string().contains("Beta tagged event on alpha ws"));

    // 7. Offline materialize_and_verify & run_recipe_assertions enforce caller scope_id parity
    let actor = kernel_core::ops::ActorRef::default();
    let mat_req: kernel_daemon::analytical::MaterializeRequest = serde_json::from_value(json!({
        "slug": "offline_exfil",
        "sql": format!("SELECT svc FROM {beta_table}"),
    }))
    .unwrap();
    let mat_err = kernel_daemon::analytical::materialize_and_verify(
        &state,
        actor.clone(),
        alpha_scope,
        &mat_req,
    )
    .await
    .unwrap_err();
    assert!(
        mat_err.to_string().contains("not found") || mat_err.to_string().contains("unknown") || mat_err.to_string().contains("scope"),
        "offline materialize must reject cross-project table: {mat_err}"
    );
    let assert_req: kernel_daemon::analytical::RunAssertionsRequest = serde_json::from_value(json!({
        "sql": format!("SELECT svc FROM {beta_table}"),
    }))
    .unwrap();
    let assert_err = kernel_daemon::analytical::run_recipe_assertions(
        &state,
        actor,
        alpha_scope,
        &assert_req,
    )
    .await
    .unwrap_err();
    assert!(
        assert_err.to_string().contains("not found") || assert_err.to_string().contains("unknown") || assert_err.to_string().contains("scope"),
        "offline run_recipe_assertions must reject cross-project table: {assert_err}"
    );
}
