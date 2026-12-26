use axum::http::{Method, StatusCode};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;
use crate::support::call_json;

#[tokio::test]
async fn multi_parent_reverse_load_next_active_filtering_and_detach_contract() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

    for (key, status, is_init) in [
        ("personal.router-a", "active", true),
        ("personal.router-b", "active", true),
        ("personal.router-archived", "archived", false),
    ] {
        let (st, _) = call_json(
            &app,
            Method::PUT,
            &format!("/api/v1/memories/{}", key),
            Some(json!({
                "title": key,
                "description": "Router node",
                "body": "Router body",
                "layer": "abstract",
                "status": status,
                "is_init": is_init,
                "freshness_profile": "conceptual",
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }

    let (st_leaf, leaf_up) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.shared-leaf",
        Some(json!({
            "title": "Shared Multi-Parent Leaf",
            "description": "Cross-domain leaf attached to two active routers",
            "body": "Shared leaf body",
            "layer": "detailed",
            "freshness_profile": "conceptual",
            "add_parents": ["personal.router-a", "personal.router-b"],
        })),
        &[],
    )
    .await;
    assert_eq!(st_leaf, StatusCode::OK);
    assert_eq!(
        leaf_up["graph_connectivity"]["parents"],
        json!(["personal.router-a", "personal.router-b"])
    );

    //Archived router with a dangling load_next edge MUST NOT appear as an active parent
    let (st_arch_edge, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.router-archived",
        Some(json!({
            "status": "archived",
            "add_load_next": ["personal.shared-leaf"],
        })),
        &[],
    )
    .await;
    assert_eq!(st_arch_edge, StatusCode::OK);

    let (st_get, got) = call_json(
        &app,
        Method::GET,
        "/api/v1/memories/personal.shared-leaf",
        None,
        &[],
    )
    .await;
    assert_eq!(st_get, StatusCode::OK);
    assert_eq!(got["parents"], json!(["personal.router-a", "personal.router-b"]));
    assert_eq!(got["reachable_from_init"], true);

    let (st_nav, nav) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/navigate",
        Some(json!({ "start_ids": ["personal.shared-leaf"], "depth": 1 })),
        &[],
    )
    .await;
    assert_eq!(st_nav, StatusCode::OK);
    assert_eq!(
        nav["nodes"][0]["reverse_load_next"],
        json!(["personal.router-a", "personal.router-b"])
    );

    // Detaching one parent keeps leaf reachable via remaining parent; detaching last parent marks it unreachable
    let (st_d1, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.router-a",
        Some(json!({
            "remove_edges": [{ "kind": "load_next", "dst": "personal.shared-leaf" }],
        })),
        &[],
    )
    .await;
    assert_eq!(st_d1, StatusCode::OK);
    let (_, got_after_1) = call_json(
        &app,
        Method::GET,
        "/api/v1/memories/personal.shared-leaf",
        None,
        &[],
    )
    .await;
    assert_eq!(got_after_1["parents"], json!(["personal.router-b"]));
    assert_eq!(got_after_1["reachable_from_init"], true);

    let (st_d2, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.router-b",
        Some(json!({
            "remove_edges": [{ "kind": "load_next", "dst": "personal.shared-leaf" }],
        })),
        &[],
    )
    .await;
    assert_eq!(st_d2, StatusCode::OK);
    let (_, got_after_2) = call_json(
        &app,
        Method::GET,
        "/api/v1/memories/personal.shared-leaf",
        None,
        &[],
    )
    .await;
    assert_eq!(got_after_2["parents"], json!([]));
    assert_eq!(got_after_2["reachable_from_init"], false);
    assert!(store.doctor_verify().unwrap().ok);
}

#[tokio::test]
async fn view_smart_categories_classify_and_dream_taxonomy_e2e() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

    let ws_cwd = dir.path().join("cat-repo");
    fs::create_dir_all(&ws_cwd).unwrap();
    let cwd_str = ws_cwd.to_string_lossy().to_string();
    let hdrs: &[(&str, &str)] = &[
        ("X-Session-Id", "ses_cat_e2e"),
        ("X-Kernel-Cwd", &cwd_str),
        ("X-Kernel-Scope", "project:acme/cat"),
    ];

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "cat-ws",
            "title": "Category Workstream",
            "goal": "Test smart categories"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Seed two structured datasets (one ws, one shared)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put_batch",
            "items": [
                { "target": "@ws/ws_metrics", "format": "csv", "content": "id,ms\ns1,12.5\ns2,18.0\n" },
                { "target": "@shared/ops_team/slo_table", "format": "csv", "content": "svc,uptime\napi,0.999\n" }
            ]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 1. Scaffold with `--category` & publish ws view (explicit category) + shared view (uncategorized -> fallback effective_category)
    let (st, scaf_ws) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "scaffold",
            "targets": ["@ws/ws_metrics"],
            "category": "Engineering/Benchmarks"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(scaf_ws["spec"]["category"], "Engineering/Benchmarks");

    // Invalid category on put -> 400
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/metrics_view",
            "category": "L1/L2/L3/L4/L5",
            "content": serde_json::to_string(&scaf_ws["spec"]).unwrap()
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Publish ws view with explicit category via `--category`
    let (st, v_ws_put) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/metrics_view",
            "category": "Engineering/Benchmarks",
            "content": serde_json::to_string(&scaf_ws["spec"]).unwrap()
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v_ws_put["view"]["category"], "Engineering/Benchmarks");
    assert_eq!(v_ws_put["view"]["effective_category"], "Engineering/Benchmarks");

    // Re-put same view without `category` in spec or flag -> inherits existing `Engineering/Benchmarks`!
    let mut spec_no_cat = scaf_ws["spec"].clone();
    spec_no_cat.as_object_mut().unwrap().remove("category");
    let (st, v_ws_v2) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/metrics_view",
            "content": serde_json::to_string(&spec_no_cat).unwrap()
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v_ws_v2["view"]["category"], "Engineering/Benchmarks");

    // Publish uncategorized shared view & uncategorized second ws view (to test fallbacks & dream taxonomy)
    let (st, scaf_shared) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "scaffold", "targets": ["@shared/ops_team/slo_table"] })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(scaf_shared["existing_categories"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["path"] == "Engineering/Benchmarks"));

    let (st, v_shared) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops_team/slo_view",
            "content": serde_json::to_string(&scaf_shared["spec"]).unwrap()
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(v_shared["view"]["category"].is_null());
    assert_eq!(v_shared["view"]["effective_category"], "Ops Team");
    let orig_shared_updated_at = v_shared["view"]["updated_at"].as_str().unwrap().to_string();

    let (st, v_ws_uncat) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/uncat_view",
            "content": serde_json::to_string(&spec_no_cat).unwrap()
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(v_ws_uncat["view"]["category"].is_null());
    assert_eq!(v_ws_uncat["view"]["effective_category"], "Workstreams/cat-ws");

    // Also cover `effective_view_category` edge fallbacks directly (empty/non-standard URI + `___` segment)
    {
        let mut fake_rec = store
            .get_recipe_by_id_or_uri("view://shared/ops_team/slo_view")
            .unwrap()
            .unwrap();
        fake_rec.uri = "view://shared/no_domain".into();
        assert_eq!(
            kernel_daemon::view_handlers::effective_view_category(&fake_rec),
            (None, "Uncategorized".into())
        );
        fake_rec.uri = "view://custom_other".into();
        assert_eq!(
            kernel_daemon::view_handlers::effective_view_category(&fake_rec),
            (None, "Uncategorized".into())
        );
        fake_rec.uri = "view://shared/___/x".into();
        assert_eq!(
            kernel_daemon::view_handlers::effective_view_category(&fake_rec),
            (None, "___".into())
        );
    }

    // 2. `ls` with `scope: "all"` returns BOTH `nav` and `ws` views plus `categories` counts
    let (st, ls_all) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "ls", "scope": "all" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ls_all["total"], 3);
    assert!(ls_all["categories"].as_array().unwrap().len() == 3);

    // 3. `chaosfold dream prepare` surfaces `packet.gather.view_taxonomy` with `uncategorized_count == 2`
    let (st, drm) = call_json(
        &app,
        Method::POST,
        "/api/v1/dream/manage",
        Some(json!({ "action": "prepare", "executor": "test-dream" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let tax = &drm["packet"]["gather"]["view_taxonomy"];
    assert_eq!(tax["total_active_views"], 3);
    assert_eq!(tax["uncategorized_count"], 2);
    assert_eq!(tax["views"].as_array().unwrap().len(), 3);

    // 4. `chaosfold view classify`: error paths + single + batch + prefix rename + preserves `updated_at` & assertions!
    for (bad_cls, expected) in [
        (json!({ "action": "classify" }), StatusCode::BAD_REQUEST),
        (json!({ "action": "classify", "target": "@ws/uncat_view", "category": "///"}), StatusCode::BAD_REQUEST),
        (json!({ "action": "classify", "target": "@ws/missing_view", "category": "Ops/A" }), StatusCode::NOT_FOUND),
        (json!({ "action": "classify", "rename_category": { "from": "///", "to": "Ops" } }), StatusCode::BAD_REQUEST),
        (json!({ "action": "classify", "rename_category": { "from": "Ops", "to": "///" } }), StatusCode::BAD_REQUEST),
        (
            json!({ "action": "classify", "rename_category": { "from": "Engineering", "to": "A/B/C/D" } }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "classify", "target": "@ws/uncat_view", "category": format!("{}0123456789abcdefghijklmnopqrstuvwxyz", "ghp_") }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let (st, _) = call_json(&app, Method::POST, "/api/v1/views/manage", Some(bad_cls), hdrs).await;
        assert_eq!(st, expected);
    }

    // No-op rename (0 matching views) -> ok with updated: 0
    let (st, noop_ren) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "classify", "rename_category": { "from": "NonExistent", "to": "Other" } })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(noop_ren["updated"], 0);

    // Single target classify on uncat_view (also passing its owning workstream verifies non-shared ws resolution)
    let (st, cls_one) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "classify",
            "target": "@ws/uncat_view",
            "category": "Engineering/Diagnostics",
            "workstream": "cat-ws"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cls_one["updated"], 1);

    // Single-entity shared-view Workstream linkage:
    // `@shared/ops_team/slo_view` inherited `cat-ws` automatically while keeping `scope_id == "personal"`!
    assert_eq!(v_shared["view"]["scope_id"], "personal");
    assert_eq!(v_shared["view"]["workstream_slug"], "cat-ws");
    let (st, cat_ws_det) = call_json(&app, Method::GET, "/api/v1/workstreams/cat-ws", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert!(cat_ws_det["active_views"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v["uri"] == "view://shared/ops_team/slo_view"));
    assert!(cat_ws_det["linked_assets"]
        .as_array()
        .unwrap()
        .iter()
        .any(|a| a["asset"]["uri"] == "data://shared/ops_team/slo_table"));

    // Error guards for `put` and `classify` workstream linkage (missing ws -> 404; `@ws/*` without `--category` -> 400)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops_team/slo_view",
            "workstream": "does-not-exist",
            "content": serde_json::to_string(&scaf_shared["spec"]).unwrap()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "classify",
            "target": "@shared/ops_team/slo_view",
            "workstream": "does-not-exist"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "classify",
            "target": "@ws/uncat_view",
            "workstream": "cat-ws"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Detach via `classify --workstream none`, then re-attach via `classify --workstream cat-ws` (preserves `updated_at`!),
    // then verify re-`put` without session preserves existing `cat-ws`, and explicit `put --workstream none` detaches!
    let (st, detach_cls) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "classify",
            "target": "@shared/ops_team/slo_view",
            "workstream": "none"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(detach_cls["items"][0]["workstream_slug"].is_null());
    let (st, cat_ws_after_detach) =
        call_json(&app, Method::GET, "/api/v1/workstreams/cat-ws", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert!(!cat_ws_after_detach["active_views"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v["uri"] == "view://shared/ops_team/slo_view"));

    let (st, attach_cls) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "classify",
            "target": "@shared/ops_team/slo_view",
            "workstream": "cat-ws"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(attach_cls["items"][0]["workstream_slug"], "cat-ws");

    // Batch classify on shared view -> preserves original `updated_at` byte-for-byte!
    let (st, cls_batch) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "classify",
            "items": [
                { "target": "@shared/ops_team/slo_view", "category": "Operations/Reliability" }
            ]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cls_batch["updated"], 1);

    let (st, got_shared) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "get", "target": "@shared/ops_team/slo_view" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(got_shared["category"], "Operations/Reliability");
    assert_eq!(got_shared["spec"]["category"], "Operations/Reliability");
    assert_eq!(got_shared["updated_at"], orig_shared_updated_at);
    assert_eq!(got_shared["workstream_slug"], "cat-ws");

    // Re-put from unbound caller preserves existing `cat-ws`, then explicit `--workstream -` detaches cleanly
    let (st, reput_keep) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops_team/slo_view",
            "content": serde_json::to_string(&scaf_shared["spec"]).unwrap()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(reput_keep["view"]["workstream_slug"], "cat-ws");

    let (st, reput_detach) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops_team/slo_view",
            "workstream": "-",
            "content": serde_json::to_string(&scaf_shared["spec"]).unwrap()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(reput_detach["view"]["workstream_slug"].is_null());

    // Batch classify error branch inside `req.items` (bad category & missing target)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "classify",
            "items": [{ "target": "@shared/ops_team/slo_view", "category": "///" }]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "classify",
            "items": [{ "target": "@ws/does_not_exist", "category": "Ops" }]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Prefix rename (`Engineering` -> `Platform` renames both `Engineering/Benchmarks` & `Engineering/Diagnostics`; exact match rename `Operations/Reliability` -> `SRE`)
    let (st, ren_prefix) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "classify",
            "rename_category": { "from": "Engineering", "to": "Platform" }
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ren_prefix["updated"], 2);

    let (st, ren_exact) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "classify",
            "rename_category": { "from": "Operations/Reliability", "to": "SRE" }
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ren_exact["updated"], 1);

    // Verify all views still pass live check & `dream` taxonomy now shows `uncategorized_count == 0`
    let (st, chk_after) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "check", "target": "@shared/ops_team/slo_view" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(chk_after["ok"], true);

    let tax_after = kernel_daemon::view_handlers::build_view_taxonomy_snapshot(&store);
    assert_eq!(tax_after["uncategorized_count"], 0);
    assert!(store.doctor_verify().unwrap().ok);
}
