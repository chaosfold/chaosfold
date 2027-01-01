use crate::handlers_cov::call_json;
use http::{Method, StatusCode};
use kernel_core::models::AssetDescriptor;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::protocol::HEADER_SCOPE;
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use rusqlite::Connection;
use serde_json::json;
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;

fn seed_scoped_asset(store: &Store, scope_id: &str, id: &str, uri: &str, vp: &str) {
    store
        .commit_ops(
            ActorRef {
                kind: "test".into(),
                client: "wave-c".into(),
                session_id: None,
            },
            Some(scope_id),
            vec![OpPayload::AssetUpsert {
                id: id.into(),
                uri: uri.into(),
                title: id.into(),
                description: format!("Asset {id} for demo-lab"),
                kind: "raw_blob".into(),
                storage_mode: "external".into(),
                source_url: format!("file:///tmp/demo-lab/{id}.csv"),
                mount_name: "local_fs".into(),
                remote_prefix: format!("/tmp/demo-lab/{id}.csv"),
                local_blob_sha256: String::new(),
                mime_type: "text/csv".into(),
                byte_size: 32,
                object_count: 1,
                etag: "etag1".into(),
                schema: json!({}),
                descriptor: AssetDescriptor {
                    virtual_path: vp.into(),
                    ..Default::default()
                },
                current_version: "v1".into(),
                tags: vec!["metrics".into()],
                derived_from: vec![],
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: "2026-01-01T00:00:00Z".into(),
            }],
        )
        .unwrap();
}

#[tokio::test]
async fn wave_c_scoped_atomic_rename_folder_uri_classify_and_sse_gating() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let mut sse_rx = state.events_tx.subscribe();
    let app = build_router(state, false);

    seed_scoped_asset(
        &store,
        "project:demo-lab",
        "ast_demo_m1",
        "data://demo-lab/service_metrics",
        "Analytics/Metrics/Latency",
    );
    seed_scoped_asset(
        &store,
        "project:team-alpha",
        "ast_alpha_m1",
        "data://team-alpha/service_metrics",
        "Analytics/Metrics/Latency",
    );
    seed_scoped_asset(
        &store,
        "personal",
        "ast_personal_m1",
        "data://personal/service_metrics",
        "Analytics/Metrics/Shared",
    );

    // 1. Scoped rename_folder via REST `scope_id` MUST mutate ONLY project:demo-lab
    let (st, r1) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/classify",
        Some(json!({
            "rename_folder": { "from": "Analytics/Metrics", "to": "Ops/SLO" },
            "scope_id": "project:demo-lab"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "scoped rename_folder failed: {r1}");
    assert_eq!(r1["updated_count"], 1);
    assert_eq!(r1["updated_ids"], json!(["ast_demo_m1"]));
    assert_eq!(
        store.get_asset("ast_demo_m1").unwrap().unwrap().descriptor.virtual_path,
        "Ops/SLO/Latency"
    );
    assert_eq!(
        store.get_asset("ast_alpha_m1").unwrap().unwrap().descriptor.virtual_path,
        "Analytics/Metrics/Latency"
    );
    let ev1 = sse_rx.try_recv().expect("expected SSE on real rename");
    assert_eq!(ev1.event_type, "asset_updated");
    assert_eq!(ev1.entity_id, "ast_demo_m1");
    assert!(ev1.revision.is_some());
    assert!(sse_rx.try_recv().is_err());

    // 2. No-op rename_folder (`from == to`) AND 0-match rename_folder MUST emit ZERO SSE
    for payload in [
        json!({ "rename_folder": { "from": "Ops/SLO", "to": "Ops/SLO" }, "scope_id": "project:demo-lab" }),
        json!({ "rename_folder": { "from": "Missing/Folder", "to": "Ops/New" }, "scope_id": "project:demo-lab" }),
    ] {
        let (st, r) = call_json(&app, Method::POST, "/api/v1/assets/classify", Some(payload), &[]).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(r["updated_count"], 0);
        assert_eq!(r["updated_ids"], json!([]));
        assert!(sse_rx.try_recv().is_err(), "no-op rename_folder must not emit SSE");
    }

    // 3. `/api/v1/assets/manage` `action="classify"` honors `X-Kernel-Scope` strictly (exact write
    //    scope: MUST NOT mutate layered `personal` assets!).
    let (st, r2) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "classify",
            "rename_folder": { "from": "Analytics/Metrics", "to": "Alpha/SLO" }
        })),
        &[(HEADER_SCOPE, "project:team-alpha")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "manage rename_folder failed: {r2}");
    assert_eq!(r2["updated_count"], 1);
    assert_eq!(r2["updated_ids"], json!(["ast_alpha_m1"]));
    assert_eq!(
        store.get_asset("ast_alpha_m1").unwrap().unwrap().descriptor.virtual_path,
        "Alpha/SLO/Latency"
    );
    assert_eq!(
        store.get_asset("ast_personal_m1").unwrap().unwrap().descriptor.virtual_path,
        "Analytics/Metrics/Shared",
        "project-scoped rename_folder must never mutate personal assets"
    );
    let _ = sse_rx.try_recv();

    // 3b. Cross-scope explicit item classify MUST fail closed with 403 Forbidden
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/classify",
        Some(json!({
            "scope_id": "project:demo-lab",
            "uri": "data://team-alpha/service_metrics",
            "virtual_path": "Hijacked/Path"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(
        store.get_asset("ast_alpha_m1").unwrap().unwrap().descriptor.virtual_path,
        "Alpha/SLO/Latency"
    );

    // 4. REST `POST /api/v1/assets/classify` supports `uri` (even with empty `asset_id: ""` and
    //    surrounding whitespace), rejects blank `items[].asset_id` with 400, preserves 404-before-422
    //    precedence, and deduplicates overlapping rename_folder + duplicate ID/URI items atomically.
    let (st, r_uri) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/classify",
        Some(json!({
            "asset_id": "",
            "uri": " data://demo-lab/service_metrics ",
            "virtual_path": "Ops/DirectUri"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "REST classify by uri failed: {r_uri}");
    assert_eq!(r_uri["updated_count"], 1);
    assert_eq!(
        store.get_asset("ast_demo_m1").unwrap().unwrap().descriptor.virtual_path,
        "Ops/DirectUri"
    );

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/classify",
        Some(json!({ "items": [{ "asset_id": "   ", "virtual_path": "Ops/X" }] })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Blank singleton alongside rename_folder MUST fail closed with 400 (no partial rename!)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/classify",
        Some(json!({
            "asset_id": "   ",
            "virtual_path": "Ops/X",
            "rename_folder": { "from": "Ops/DirectUri", "to": "Ops/ShouldNotHappen" },
            "scope_id": "project:demo-lab"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(
        store.get_asset("ast_demo_m1").unwrap().unwrap().descriptor.virtual_path,
        "Ops/DirectUri"
    );

    // Conflicting scope vs scope_id MUST fail closed with 400 even on non-scope actions (disable/apply/evals)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "disable",
            "asset_id": "ast_demo_m1",
            "scope": "project:demo-lab",
            "scope_id": "project:team-alpha"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(
        store.get_asset("ast_demo_m1").unwrap().unwrap().verification_status,
        "verified"
    );

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections/manage",
        Some(json!({
            "action": "apply",
            "id": "rfl_any",
            "scope": "project:demo-lab",
            "scope_id": "project:team-alpha"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = call_json(
        &app,
        Method::GET,
        "/api/v1/evals?scope=project:demo-lab&scope_id=project:team-alpha",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Describe 409 conflict with empty `asset_id: ""` + valid `uri` still returns non-null `current`
    let (st, desc_409) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "describe",
            "asset_id": "",
            "uri": " data://demo-lab/service_metrics ",
            "title": "Updated",
            "expected_revision": "stale_rev_999"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(desc_409["error"], "revision_conflict");
    assert_eq!(desc_409["current"]["id"], "ast_demo_m1");

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/classify",
        Some(json!({
            "items": [
                { "asset_id": "ast_does_not_exist", "virtual_path": "Ops/X" },
                { "asset_id": "ast_demo_m1", "virtual_path": "AKIAIOSFODNN7EXAMPLE" }
            ]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, r_dedup) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/classify",
        Some(json!({
            "scope_id": "project:demo-lab",
            "rename_folder": { "from": "Ops/DirectUri", "to": "Ops/FromRename" },
            "items": [
                { "asset_id": "ast_demo_m1", "virtual_path": "Ops/FirstItem" },
                { "asset_id": "data://demo-lab/service_metrics", "virtual_path": "Ops/FinalItem" }
            ]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "dedup classify failed: {r_dedup}");
    assert_eq!(r_dedup["updated_count"], 1);
    assert_eq!(r_dedup["updated_ids"], json!(["ast_demo_m1"]));
    assert_eq!(
        store.get_asset("ast_demo_m1").unwrap().unwrap().descriptor.virtual_path,
        "Ops/FinalItem"
    );

    // 5. Batch cap (> 500 items) fails closed with 400 Bad Request
    let too_many: Vec<_> = (0..501)
        .map(|i| json!({ "asset_id": format!("ast_{i}"), "virtual_path": "Overflow/Cap" }))
        .collect();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/classify",
        Some(json!({ "items": too_many })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn wave_c_sibling_parity_typed_commands_eval_clear_and_db_error_propagation() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

    seed_scoped_asset(
        &store,
        "project:demo-lab",
        "ast_demo_tree",
        "data://demo-lab/tree_item",
        "Demo/Tree",
    );
    seed_scoped_asset(
        &store,
        "project:team-alpha",
        "ast_alpha_tree",
        "data://team-alpha/tree_item",
        "Alpha/Tree",
    );

    // 1. `assets/manage` `tree` and `discover` honor `scope_id`
    let (st, tree_demo) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "tree", "scope_id": "project:demo-lab" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tree_demo["total_assets"], 1);
    assert_eq!(tree_demo["folders"], json!(["Demo", "Demo/Tree"]));

    let (st, disc_alpha) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "discover", "scope_id": "project:team-alpha" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(disc_alpha["assets"].as_array().unwrap().len(), 1);
    assert_eq!(disc_alpha["assets"][0]["id"], "ast_alpha_tree");

    // 2. `reflections/manage` `list` honors `scope` (and alias `scope_id`) and `limit`
    for (i, scope) in [
        (1, "project:demo-lab"),
        (2, "project:demo-lab"),
        (3, "project:team-alpha"),
    ] {
        store
            .commit_ops(
                ActorRef {
                    kind: "test".into(),
                    client: "wave-c".into(),
                    session_id: None,
                },
                Some(scope),
                vec![OpPayload::ReflectionProposalUpsert {
                    id: format!("rfl_wave_c_{i}"),
                    kind: "memory_update".into(),
                    status: "pending".into(),
                    title: format!("Proposal {i}"),
                    rationale: "test".into(),
                    target_memory_key: "personal.root".into(),
                    payload: json!({}),
                    source_trace_ids: vec![],
                    source_learning_ids: vec![],
                    source_turn_refs: vec![],
                    dream_run_id: None,
                    timestamp: format!("2026-01-01T00:00:0{i}Z"),
                }],
            )
            .unwrap();
    }
    let (st, rfl_demo_lim) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections/manage",
        Some(json!({ "action": "list", "scope": "project:demo-lab", "limit": 1 })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(rfl_demo_lim["proposals"].as_array().unwrap().len(), 1);
    assert_eq!(rfl_demo_lim["proposals"][0]["scope_id"], "project:demo-lab");

    let (st, rfl_alpha) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections/manage",
        Some(json!({ "action": "list", "scope_id": "project:team-alpha" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(rfl_alpha["proposals"].as_array().unwrap().len(), 1);
    assert_eq!(rfl_alpha["proposals"][0]["id"], "rfl_wave_c_3");

    // 2b. Scope alias reconciliation: matching scope + scope_id succeeds (no Serde 422),
    //     conflicting scope vs scope_id returns 400, and GET ?scope_id= is honored!
    let (st, rfl_both_ok) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections/manage",
        Some(json!({
            "action": "list",
            "scope": "project:team-alpha",
            "scope_id": "project:team-alpha"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(rfl_both_ok["proposals"].as_array().unwrap().len(), 1);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections/manage",
        Some(json!({
            "action": "list",
            "scope": "project:demo-lab",
            "scope_id": "project:team-alpha"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, tree_q_sid) = call_json(
        &app,
        Method::GET,
        "/api/v1/assets/tree?scope_id=project:demo-lab",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tree_q_sid["total_assets"], 1);

    let (st, rfl_q_sid) = call_json(
        &app,
        Method::GET,
        "/api/v1/reflections?scope_id=project:team-alpha",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(rfl_q_sid["proposals"].as_array().unwrap().len(), 1);
    assert_eq!(rfl_q_sid["proposals"][0]["id"], "rfl_wave_c_3");

    // 2c. Candidates preserve explicit `?status=` (all), scope `existing_folders`, and reject
    //     body `expected_revision` on REST `candidates/dismiss`.
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/sessions/register",
        Some(json!({
            "session_id": "ses_c1",
            "host": "claude_code",
            "scope_id": "project:demo-lab"
        })),
        &[("X-Kernel-Scope", "project:demo-lab")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    store
        .record_asset_candidate(&kernel_store::AssetCandidateInput {
            path: "/tmp/demo-lab/cand_a.csv",
            kind_hint: "structured_dataset",
            ext: "csv",
            byte_size: 16,
            session_id: "ses_c1",
            cwd: "/tmp/demo-lab",
            suggested_virtual_path: "Demo/Tree",
        })
        .unwrap();
    store
        .record_asset_candidate(&kernel_store::AssetCandidateInput {
            path: "/tmp/demo-lab/cand_b.csv",
            kind_hint: "structured_dataset",
            ext: "csv",
            byte_size: 16,
            session_id: "ses_c1",
            cwd: "/tmp/demo-lab",
            suggested_virtual_path: "Demo/Tree",
        })
        .unwrap();
    store
        .set_asset_candidate_status("/tmp/demo-lab/cand_b.csv", "dismissed")
        .unwrap();
    let (st, cands_all) = call_json(
        &app,
        Method::GET,
        "/api/v1/assets/candidates?status=&scope_id=project:demo-lab",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cands_all["total"], 2);
    assert_eq!(cands_all["existing_folders"], json!(["Demo", "Demo/Tree"]));

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/candidates/dismiss",
        Some(json!({ "path": "/tmp/demo-lab/cand_a.csv", "expected_revision": "" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 3. Wire-compatible typed commands: unknown actions MUST remain HTTP 400 (never Axum 422),
    //    nullable clear flags MUST NOT 422, and missing action on `assets/manage` defaults to `register`.
    for (route, body) in [
        ("/api/v1/assets/manage", json!({ "action": "bogus_action" })),
        ("/api/v1/views/manage", json!({ "action": "bogus_action" })),
        (
            "/api/v1/evals/manage",
            json!({ "action": "bogus_action", "clear_tags": null, "clear_source_memory_ids": null }),
        ),
        ("/api/v1/skills/manage", json!({ "action": "bogus_action" })),
    ] {
        let (st, _) = call_json(&app, Method::POST, route, Some(body), &[]).await;
        assert_eq!(
            st,
            StatusCode::BAD_REQUEST,
            "{route} unknown action must return 400 (not 422)"
        );
    }
    let (st, missing_src) = call_json(&app, Method::POST, "/api/v1/assets/manage", Some(json!({})), &[]).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(missing_src["error"].as_str().unwrap_or("").contains("source_url"));

    // 4. `evals/manage` update clear_tags / clear_source_memory_ids via HTTP
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({
            "action": "record",
            "case_id": "eval.http-clear",
            "question": "p99_ms budget?",
            "answer": "50ms",
            "tags": ["slo"],
            "source_memory_ids": ["mem.a"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, cleared) = call_json(
        &app,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({
            "action": "update",
            "case_id": "eval.http-clear",
            "clear_tags": true,
            "clear_source_memory_ids": true
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "eval clear failed: {cleared}");
    assert_eq!(cleared["eval_case"]["tags"], json!([]));
    assert_eq!(cleared["eval_case"]["evidence"]["source_memory_ids"], json!([]));

    // 5. Skill save via SkillCommand still validates expected_revision before FS work
    let skill_dir = dir.path().join("demo-skill");
    fs::create_dir_all(&skill_dir).unwrap();
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: demo-skill\ndescription: demo\n---\n# Demo\n",
    )
    .unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "save", "path": skill_dir.to_string_lossy() })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "save",
            "path": skill_dir.to_string_lossy(),
            "expected_revision": ""
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    // 6. REST + `/manage` candidate dismiss & list propagate DB errors (never swallow via unwrap_or)
    {
        let conn = Connection::open(dir.path().join("cache/index.db")).unwrap();
        conn.execute("DROP TABLE asset_candidates", []).unwrap();
    }
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/candidates/dismiss",
        Some(json!({ "path": "/tmp/demo.csv" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
    let (st, _) = call_json(&app, Method::GET, "/api/v1/assets/candidates", None, &[]).await;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
    let (st, _) = call_json(&app, Method::GET, "/api/v1/assets/tree", None, &[]).await;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
}
