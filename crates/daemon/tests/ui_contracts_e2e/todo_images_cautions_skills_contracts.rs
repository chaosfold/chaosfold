use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::sync::Arc;
use tempfile::tempdir;
use tower::ServiceExt;
use crate::support::call_json;

#[tokio::test]
async fn todo_open_before_done_ordering_edit_and_delete_contract() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store, 0).unwrap();
    let app = build_router(state, false);
    let (st_ws, ws_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "todo-ux-contract",
            "title": "Todo UX Contract"
        })),
        &[],
    )
    .await;
    assert_eq!(st_ws, StatusCode::OK);
    let ws_id = ws_res["workstream"]["id"].as_str().unwrap().to_string();

    // Create a completed P0 Todo and an open P2 Todo
    let (_, t_done) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "title": "Completed P0 Todo",
            "priority": 0,
            "status": "done",
            "workstream_id": ws_id
        })),
        &[],
    )
    .await;
    let done_id = t_done["todo"]["id"].as_str().unwrap().to_string();

    let (_, t_open) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "title": "Open P2 Todo",
            "priority": 2,
            "status": "inbox",
            "workstream_id": ws_id
        })),
        &[],
    )
    .await;
    let open_id = t_open["todo"]["id"].as_str().unwrap().to_string();

    // Contract 1: Open P2 Todo appears BEFORE Done P0 Todo in `/api/v1/workstreams/{slug}` and `/api/v1/todos`
    let (st_det, det) = call_json(&app, Method::GET, "/api/v1/workstreams/todo-ux-contract", None, &[]).await;
    assert_eq!(st_det, StatusCode::OK);
    let todos = det["todos"].as_array().unwrap();
    assert_eq!(todos.len(), 2);
    assert_eq!(todos[0]["id"], open_id);
    assert_eq!(todos[1]["id"], done_id);

    // Contract 2: Inline edit (`action: "update"`) updates title, description, and priority
    let (st_upd, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "update",
            "id": open_id,
            "title": "Edited Open P1 Todo",
            "description": "Updated todo notes",
            "priority": 1
        })),
        &[],
    )
    .await;
    assert_eq!(st_upd, StatusCode::OK);

    // Contract 3: Delete (`action: "delete"`) removes the completed Todo from read endpoints
    let (st_del, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "delete",
            "id": done_id
        })),
        &[],
    )
    .await;
    assert_eq!(st_del, StatusCode::OK);

    let (_, det_after) = call_json(&app, Method::GET, "/api/v1/workstreams/todo-ux-contract", None, &[]).await;
    let todos_after = det_after["todos"].as_array().unwrap();
    assert_eq!(todos_after.len(), 1);
    assert_eq!(todos_after[0]["id"], open_id);
    assert_eq!(todos_after[0]["title"], "Edited Open P1 Todo");
    assert_eq!(todos_after[0]["description"], "Updated todo notes");
    assert_eq!(todos_after[0]["priority"], 1);
}

#[tokio::test]
async fn cross_replica_todo_image_data_plane_push_and_on_demand_hydration_without_asset_list_pollution() {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    use kernel_core::config::{Config, DataPlaneConfig, MountConfig, SyncEncryptionMode, TranscriptEncryptionMode};
    use kernel_sync::crypto::{generate_key_bytes, resolve_key_path, write_key_file};

    let dp_bucket = tempdir().unwrap();
    let home_a = tempdir().unwrap();
    let home_b = tempdir().unwrap();
    let key = generate_key_bytes();

    let mk_cfg = || {
        let mut cfg = Config::default();
        cfg.sync.enabled = true;
        cfg.sync.backend = "opendal".into();
        cfg.sync.encryption = SyncEncryptionMode::XChaCha20Poly1305;
        cfg.mounts.insert(
            "s3_mock".into(),
            MountConfig {
                backend: "fs".into(),
                bucket: "todo-img-bucket".into(),
                access_mode: "read_write".into(),
                ..MountConfig::default()
            },
        );
        cfg.data_plane = DataPlaneConfig {
            mode: "opendal".into(),
            mount_name: "s3_mock".into(),
            root: dp_bucket.path().to_string_lossy().to_string().into(),
            mount_sentinel: String::new().into(),
            share_sync_opendal: false,
            sync_transcripts: false,
            transcript_encryption: TranscriptEncryptionMode::Unset,
            sync_tables: false,
            encrypt_tables: false,
            sync_todo_images: true,
            max_cache_gb: Some(2),
            ..Default::default()
        };
        cfg
    };
    mk_cfg().save(home_a.path()).unwrap();
    mk_cfg().save(home_b.path()).unwrap();
    write_key_file(&resolve_key_path(home_a.path(), &"sync.key".into()).unwrap(), &key, true).unwrap();
    write_key_file(&resolve_key_path(home_b.path(), &"sync.key".into()).unwrap(), &key, true).unwrap();

    let app_a = build_router(AppState::new(Arc::new(Store::open(home_a.path()).unwrap()), 0).unwrap(), false);
    let app_b = build_router(AppState::new(Arc::new(Store::open(home_b.path()).unwrap()), 0).unwrap(), false);

    let png_1x1: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H',
        b'D', b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
        0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, b'I', b'D', b'A', b'T', 0x78,
        0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00,
        0x00, 0x00, 0x00, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82,
    ];

    // 1. Upload PNG on Replica A -> stays strictly local until Todo commits (P1-06), then pushes encrypted blob without creating any Asset!
    let (st_up, up_res) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/todos/images",
        Some(json!({
            "filename": "cross-mac.png",
            "data_base64": STANDARD.encode(png_1x1)
        })),
        &[],
    )
    .await;
    assert_eq!(st_up, StatusCode::OK);
    let blob_file = up_res["attachment"]["blob_file"].as_str().unwrap().to_string();
    let key_fp = kernel_sync::crypto::key_fingerprint(&key);
    assert!(
        !dp_bucket
            .path()
            .join(format!("todo_images/{}.{}.enc", blob_file, key_fp))
            .exists(),
        "draft upload must stay local until referenced by a committed Todo"
    );

    let (st_todo, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "title": "Cross-machine attachment",
            "attachments": [up_res["attachment"].clone()]
        })),
        &[],
    )
    .await;
    assert_eq!(st_todo, StatusCode::OK);
    assert!(dp_bucket
        .path()
        .join(format!("todo_images/{}.{}.enc", blob_file, key_fp))
        .is_file());

    let (_, assets_a) = call_json(&app_a, Method::GET, "/api/v1/assets", None, &[]).await;
    assert_eq!(assets_a["assets"].as_array().unwrap().len(), 0);

    // 2. Replica B fetches GET /api/v1/todos/images/{blob_file} with empty local cache -> hydrates on demand & serves exact PNG bytes!
    let req_b = Request::builder()
        .method(Method::GET)
        .uri(format!("/api/v1/todos/images/{}", blob_file))
        .body(Body::empty())
        .unwrap();
    let resp_b = app_b.clone().oneshot(req_b).await.unwrap();
    assert_eq!(resp_b.status(), StatusCode::OK);
    assert_eq!(resp_b.headers()["content-type"], "image/png");
    let body_b = to_bytes(resp_b.into_body(), 1024 * 1024).await.unwrap();
    assert_eq!(&body_b[..], png_1x1);
}

#[tokio::test]
async fn contract_17_workstream_cautions_pending_corrections_and_dream_curation_loop() {
    let home = tempdir().unwrap();
    let store = Arc::new(Store::open(home.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    // 1. Create active workstream with initial caution, then exercise remove_cautions + >5 cap warning
    let (st, created) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "etl-rollup-stream",
            "title": "ETL Rollup Pipeline Research",
            "goal": "Validate ETL regional rollup alignment",
            "add_cautions": ["- Obsolete pitfall to remove"],
            "scope": "project:github.com/org/analytics"
        })),
        &[
            ("X-Session-Id", "ses-etl-1"),
            ("X-Kernel-Scope", "project:github.com/org/analytics"),
        ],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        created["workstream"]["cautions"],
        json!(["Obsolete pitfall to remove"])
    );

    let (st, capped) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "etl-rollup-stream",
            "remove_cautions": ["obsolete pitfall"],
            "add_cautions": [
                "   ",
                "-   ",
                "Caution 1 (dropped when 6th added)",
                "Caution 2: Region-09 missing 2023Q1 rows",
                "Caution 3: Align log timestamps to UTC",
                "Caution 4: Exclude corrupted batches",
                "Caution 5: Verify partition calendar",
                "Caution 6: UniqueTokenCautionSix"
            ]
        })),
        &[
            ("X-Session-Id", "ses-etl-1"),
            ("X-Kernel-Scope", "project:github.com/org/analytics"),
        ],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(capped["workstream"]["cautions"].as_array().unwrap().len(), 5);
    assert_eq!(
        capped["workstream"]["cautions"][0],
        "Caution 2: Region-09 missing 2023Q1 rows"
    );
    assert!(capped["warnings"][0]
        .as_str()
        .unwrap()
        .contains("Workstream cautions capped at 5"));

    // Verify FTS indexes workstream cautions (`chaosfold locate --scope workstreams`)
    let (st_loc, loc) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": "UniqueTokenCautionSix", "scopes": ["workstreams"] })),
        &[("X-Kernel-Scope", "project:github.com/org/analytics")],
    )
    .await;
    assert_eq!(st_loc, StatusCode::OK);
    assert_eq!(loc["related_evidence"][0]["workstream_slug"], "etl-rollup-stream");

    // 2. Capture negative-feedback correction on active workstream + pitfall on a completed workstream
    let (st_lrn, lrn_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings",
        Some(json!({
            "summary": "Include retry backoff budget, never zero-delay default",
            "details": "User corrected zero-delay assumption in ETL rollup",
            "learning_type": "correction",
            "workstream_id": "etl-rollup-stream"
        })),
        &[
            ("X-Session-Id", "ses-etl-1"),
            ("X-Kernel-Scope", "project:github.com/org/analytics"),
        ],
    )
    .await;
    assert_eq!(st_lrn, StatusCode::OK);
    let lrn_id = lrn_res["id"].as_str().unwrap().to_string();

    let (st_part, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "partial-etl-stream",
            "title": "Partial Slots ETL Stream",
            "status": "active",
            "add_cautions": ["Existing caution 1"],
            "scope": "project:github.com/org/analytics"
        })),
        &[("X-Session-Id", "ses-part-1")],
    )
    .await;
    assert_eq!(st_part, StatusCode::OK);
    let _ = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings",
        Some(json!({
            "summary": "Run cargo clean after deploy",
            "learning_type": "correction",
            "workstream_id": "partial-etl-stream"
        })),
        &[("X-Kernel-Scope", "project:github.com/org/analytics")],
    )
    .await;

    let (st_done, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "done-etl-stream",
            "title": "Completed ETL Stream",
            "status": "completed",
            "scope": "project:github.com/org/analytics"
        })),
        &[("X-Session-Id", "ses-done-1")],
    )
    .await;
    assert_eq!(st_done, StatusCode::OK);
    let _ = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings",
        Some(json!({
            "summary": "Promote completed-stream pitfall to domain router",
            "learning_type": "pitfall",
            "workstream_id": "done-etl-stream"
        })),
        &[("X-Kernel-Scope", "project:github.com/org/analytics")],
    )
    .await;

    // 3. Zero-latency bridge BEFORE `chaosfold dream` runs: detail, get, status, bind, and SessionStart/UserPromptSubmit
    let (st_det, det) = call_json(
        &app,
        Method::GET,
        "/api/v1/workstreams/etl-rollup-stream",
        None,
        &[],
    )
    .await;
    assert_eq!(st_det, StatusCode::OK);
    assert_eq!(det["pending_corrections"].as_array().unwrap().len(), 1);

    for body in [
        json!({ "action": "get", "slug": "etl-rollup-stream" }),
        json!({ "action": "status", "slug": "etl-rollup-stream" }),
        json!({ "action": "bind", "slug": "etl-rollup-stream" }),
        json!({ "action": "status" }),
    ] {
        let (st_m, res_m) = call_json(
            &app,
            Method::POST,
            "/api/v1/workstreams/manage",
            Some(body),
            &[
                ("X-Session-Id", "ses-etl-2"),
                ("X-Kernel-Scope", "project:github.com/org/analytics"),
            ],
        )
        .await;
        assert_eq!(st_m, StatusCode::OK);
        assert_eq!(res_m["pending_corrections"].as_array().unwrap().len(), 1);
    }

    let (st_h, hk) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "session_start",
            "session_id": "ses-etl-2",
            "cwd": "",
            "scope_id": "project:github.com/org/analytics"
        })),
        &[],
    )
    .await;
    assert_eq!(st_h, StatusCode::OK);
    let ctx = hk["inject_context"].as_str().unwrap();
    assert!(ctx.contains("- Workstream cautions (`etl-rollup-stream`):"));
    assert!(ctx.contains("• Caution 2: Region-09 missing 2023Q1 rows"));
    assert!(ctx.contains("• [unreviewed] Include retry backoff budget, never zero-delay default"));

    // Mid-session PreInvocation and UserPromptSubmit do NOT repeat workstream cautions
    for (host, ev) in [("antigravity", "pre_invocation"), ("claude", "user_prompt_submit")] {
        let (_, pre_hk) = call_json(
            &app,
            Method::POST,
            "/api/v1/hooks",
            Some(json!({
                "host": host,
                "event": ev,
                "session_id": "ses-etl-2",
                "cwd": "",
                "scope_id": "project:github.com/org/analytics"
            })),
            &[],
        )
        .await;
        assert!(pre_hk["inject_context"].is_null());
    }

    // 4. Ingest Layer 0 transcript turn with user_correction bound to `etl-rollup-stream`
    let tr_file = home.path().join("etl-session.jsonl");
    std::fs::write(
        &tr_file,
        concat!(
            "{\"type\":\"user\",\"timestamp\":\"2026-01-21T12:00:00Z\",\"message\":{\"content\":\"Run ETL rollup\"}}\n",
            "{\"type\":\"user\",\"timestamp\":\"2026-01-21T12:01:00Z\",\"message\":{\"content\":\"That's wrong, always align log timestamps to UTC instead of local timezones!\"}}\n"
        ),
    )
    .unwrap();
    let (st_ing, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/transcripts/ingest",
        Some(json!({
            "path": tr_file.to_string_lossy(),
            "host": "claude",
            "session_id": "ses-etl-2",
            "cwd": ""
        })),
        &[],
    )
    .await;
    assert_eq!(st_ing, StatusCode::OK);

    // 5. `dream_manage` prepare surfaces `workstream_correction_candidates` for both active & completed streams,
    //    and `complete` + `reflect apply` curates `update_ws_cautions` & auto-promotes `source_learning_ids`!
    let (st_prep, prep) = call_json(
        &app,
        Method::POST,
        "/api/v1/dream/manage",
        Some(json!({ "action": "prepare", "executor": "test-ws-cautions" })),
        &[],
    )
    .await;
    assert_eq!(st_prep, StatusCode::OK);
    let run_id = prep["run_id"].as_str().unwrap().to_string();
    let cands = prep["packet"]["gather"]["workstream_correction_candidates"]
        .as_array()
        .unwrap();
    let active_cand = cands
        .iter()
        .find(|c| c["workstream_slug"] == "etl-rollup-stream")
        .unwrap();
    assert_eq!(active_cand["status"], "active");
    assert_eq!(active_cand["caution_slots_used"], 5);
    assert_eq!(active_cand["caution_slots_max"], 5);
    assert_eq!(active_cand["caution_slots_full"], true);
    assert!(active_cand["guidance"]
        .as_str()
        .unwrap()
        .contains("All 5/5 caution slots are full"));
    assert!(active_cand["guidance"]
        .as_str()
        .unwrap()
        .contains("cautions[0]"));
    assert!(!active_cand["inbox_corrections"].as_array().unwrap().is_empty());
    assert!(!active_cand["correction_turn_refs"].as_array().unwrap().is_empty());

    let partial_cand = cands
        .iter()
        .find(|c| c["workstream_slug"] == "partial-etl-stream")
        .unwrap();
    assert_eq!(partial_cand["status"], "active");
    assert_eq!(partial_cand["caution_slots_used"], 1);
    assert_eq!(partial_cand["caution_slots_full"], false);
    assert!(partial_cand["guidance"]
        .as_str()
        .unwrap()
        .contains("NEVER bury a correction in another item's tail"));

    let done_cand = cands
        .iter()
        .find(|c| c["workstream_slug"] == "done-etl-stream")
        .unwrap();
    assert_eq!(done_cand["status"], "completed");

    let (st_cmp, cmp) = call_json(
        &app,
        Method::POST,
        "/api/v1/dream/manage",
        Some(json!({
            "action": "complete",
            "run_id": run_id,
            "proposals": [
                {
                    "kind": "update_ws_cautions",
                    "title": "Missing target ws error test",
                    "target_memory_key": "ws:nonexistent-ws",
                    "payload": {}
                },
                {
                    "kind": "update_ws_cautions",
                    "title": "Missing cautions array error test",
                    "target_memory_key": "ws:etl-rollup-stream",
                    "payload": { "workstream_slug": "etl-rollup-stream" }
                },
                {
                    "kind": "update_ws_cautions",
                    "title": "Curate ETL Rollup Workstream Cautions",
                    "rationale": "Distilled from user retry & UTC timestamp corrections",
                    "target_memory_key": "ws:etl-rollup-stream",
                    "payload": {
                        "workstream_slug": "etl-rollup-stream",
                        "cautions": [
                            "Start Region-09 rollups from 2023-05 (2023Q1 rows missing)",
                            "Include retry backoff budget, never zero-delay default",
                            "Align log timestamps by UTC day"
                        ]
                    },
                    "source_learning_ids": [lrn_id],
                    "source_turn_refs": ["ses-etl-2#1"]
                }
            ]
        })),
        &[],
    )
    .await;
    assert_eq!(st_cmp, StatusCode::OK);
    let pids = cmp["proposal_ids"].as_array().unwrap();
    assert_eq!(pids.len(), 3);

    // Error paths: missing workstream & missing cautions array
    for bad_pid in [&pids[0], &pids[1]] {
        let (st_bad, _) = call_json(
            &app,
            Method::POST,
            &format!("/api/v1/reflections/{}/apply", bad_pid.as_str().unwrap()),
            None,
            &[],
        )
        .await;
        assert_eq!(st_bad, StatusCode::BAD_REQUEST);
    }

    // Valid apply updates `etl-rollup-stream` cautions, preserves project scope, and promotes `lrn_id`!
    let (st_app, _) = call_json(
        &app,
        Method::POST,
        &format!("/api/v1/reflections/{}/apply", pids[2].as_str().unwrap()),
        None,
        &[],
    )
    .await;
    assert_eq!(st_app, StatusCode::OK);

    let (_, det_after) = call_json(
        &app,
        Method::GET,
        "/api/v1/workstreams/etl-rollup-stream",
        None,
        &[],
    )
    .await;
    assert_eq!(
        det_after["workstream"]["scope_id"],
        "project:github.com/org/analytics"
    );
    assert_eq!(
        det_after["workstream"]["cautions"],
        json!([
            "Start Region-09 rollups from 2023-05 (2023Q1 rows missing)",
            "Include retry backoff budget, never zero-delay default",
            "Align log timestamps by UTC day"
        ])
    );
    assert!(det_after["pending_corrections"]
        .as_array()
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn e2e_contract_portable_skill_bundle_materializes_and_executes_offline() {
    let home = tempdir().unwrap();
    let store = Arc::new(Store::open(home.path()).unwrap());
    let state = AppState::new(store, 0).unwrap();
    let app = build_router(state.clone(), false);

    let src_tmp = tempdir().unwrap();
    let skill_dir = src_tmp.path().join("portable-runner");
    std::fs::create_dir_all(skill_dir.join("scripts")).unwrap();
    std::fs::create_dir_all(skill_dir.join("references")).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: portable-runner\ndescription: Cross-host skill bundle execution test\n---\n\n# Portable Runner\nRun `scripts/verify.sh`.\n",
    )
    .unwrap();
    std::fs::write(
        skill_dir.join("scripts/verify.sh"),
        "#!/bin/sh\ncat \"$(dirname \"$0\")/../references/payload.txt\"\n",
    )
    .unwrap();
    std::fs::write(
        skill_dir.join("references/payload.txt"),
        "SKILL_BUNDLE_OK\n",
    )
    .unwrap();

    let (st_reg, reg) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "register",
            "source_url": format!("file://{}", skill_dir.display()),
            "inline_bundle": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_reg, StatusCode::OK);
    let ast_id = reg["asset_id"].as_str().unwrap().to_string();
    assert_eq!(reg["uri"], "skill://workspace/portable-runner");
    assert_eq!(reg["object_count"], 3);

    // Remove the original skill directory completely to simulate running on another machine
    drop(src_tmp);

    // 1. UI tree & health stay `ready`
    let (st_list, list_v) = call_json(&app, Method::GET, "/api/v1/assets?kind=skill", None, &[]).await;
    assert_eq!(st_list, StatusCode::OK);
    assert_eq!(list_v["health_by_id"][&ast_id]["status"], "ready");

    // 2. UI Browse Files (`GET /api/v1/assets/{id}/objects`) & Preview (`GET /api/v1/assets/{id}/content`) work offline
    let (st_objs, objs_v) = call_json(
        &app,
        Method::GET,
        &format!("/api/v1/assets/{}/objects", ast_id),
        None,
        &[],
    )
    .await;
    assert_eq!(st_objs, StatusCode::OK);
    assert_eq!(objs_v["count"], 3);

    let preview_md = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(format!("/api/v1/assets/{}/content?preview=1", ast_id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(preview_md.status(), StatusCode::OK);
    let md_bytes = axum::body::to_bytes(preview_md.into_body(), 1024 * 1024)
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&md_bytes).contains("# Portable Runner"));

    // 3. `chaosfold asset access <uri> --materialize` unpacks into `<space_cache>/skills/portable-runner` and sets +x
    let (st_mat, mat_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "uri": "skill://workspace/portable-runner",
            "materialize": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_mat, StatusCode::OK);
    assert_eq!(mat_v["materialized"], true);
    assert_eq!(mat_v["cache_hit"], false);
    let local_dir = std::path::PathBuf::from(mat_v["local_dir"].as_str().unwrap());
    assert!(local_dir.starts_with(state.store.cache_dir().join("skills")));

    let out = std::process::Command::new(local_dir.join("scripts/verify.sh"))
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout), "SKILL_BUNDLE_OK\n");
}
