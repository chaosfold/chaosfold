use axum::body::{to_bytes, Body};
use axum::Router;
use http::{header, Method, Request, StatusCode};
use kernel_core::models::{AssetDescriptor, now_utc_rfc3339};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::{json, Value};
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;
use tower::ServiceExt;

pub(crate) async fn call_json(
    app: &Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
    headers: &[(&str, &str)],
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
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

#[tokio::test]
async fn skill_manage_and_pure_asset_filtering_full_lifecycle() {
    let home = tempdir().unwrap();
    let store = Arc::new(Store::open(home.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

    // Seed a Memory router & a plain CSV external asset
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/ops.router",
        Some(json!({
            "title": "Ops Router",
            "layer": "abstract",
            "description": "Ops SOP router",
            "body": "Router body"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let csv_file = home.path().join("ext_events.csv");
    fs::write(&csv_file, "service,p99_ms\nALPHA,120\n").unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({
            "source_url": format!("file://{}", csv_file.display()),
            "title": "External Events"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Prepare a skill bundle directory with SKILL.md + executable script
    let sk_dir = home.path().join("quality-audit");
    fs::create_dir_all(sk_dir.join("scripts")).unwrap();
    fs::write(
        sk_dir.join("SKILL.md"),
        "---\nname: Quality Audit\ndescription: Standard latency diagnostic SOP\n---\n\n# Quality Audit\nRun audit.\n",
    )
    .unwrap();
    fs::write(
        sk_dir.join("scripts/audit.sh"),
        "#!/usr/bin/env bash\necho ok\n",
    )
    .unwrap();

    // Error guards on skill save
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "save" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "save", "path": "/nonexistent/skill/dir" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "save",
            "path": sk_dir.to_string_lossy(),
            "description": "Leaky AKIAIOSFODNN7EXAMPLE"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // 1. Save via SKILL.md file path + link_memory_ids -> v1
    let (st, s1) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "save",
            "path": sk_dir.join("SKILL.md").to_string_lossy(),
            "link_memory_ids": ["ops.router"],
            "scope": "personal"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(s1["uri"], "skill://workspace/quality-audit");
    assert_eq!(s1["version"], "v1");
    assert_eq!(s1["changed"], true);
    assert_eq!(s1["file_count"], 2);
    assert!(s1["routing_warning"].is_null());
    assert!(s1["host_pollution_warning"].is_null());

    // Host skill directory exposure warning & `--detach-host` cleanup (symlink + directory) + orphan `routing_warning`
    let ws_host_cwd = home.path().join("proj-with-host-skill");
    let host_claude_sk = ws_host_cwd.join(".claude/skills/host-leaked-sop");
    fs::create_dir_all(&host_claude_sk).unwrap();
    fs::write(
        host_claude_sk.join("SKILL.md"),
        "---\nname: Host Leaked SOP\ndescription: Should live only in Chaosfold Control Plane\n---\n# Leaked\n",
    )
    .unwrap();
    let host_agy_dir = ws_host_cwd.join(".agents/skills");
    fs::create_dir_all(&host_agy_dir).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&sk_dir, host_agy_dir.join("host-leaked-sop")).unwrap();

    // Also exercise `skill_bundle` helpers directly inside integration binary instantiation for 100% LLVM 23 coverage
    assert_eq!(
        kernel_core::skill_bundle::infer_host_user_home(&home.path().join(".chaosfold")),
        Some(home.path().to_path_buf())
    );
    assert!(!kernel_core::skill_bundle::is_host_auto_skill_entry(
        std::path::Path::new("bare")
    ));
    assert!(!kernel_core::skill_bundle::is_host_auto_skill_entry(
        std::path::Path::new(".claude/skills/chaosfold")
    ));
    assert!(kernel_core::skill_bundle::is_host_auto_skill_entry(
        std::path::Path::new(".claude/skills/host-leaked-sop")
    ));
    assert!(kernel_core::skill_bundle::find_host_skill_exposures(
        std::path::Path::new(".claude/skills/chaosfold"),
        "chaosfold",
        None,
        None
    )
    .is_empty());
    assert!(!kernel_core::skill_bundle::detach_host_skill_exposure(&sk_dir).unwrap());
    assert!(!kernel_core::skill_bundle::detach_host_skill_exposure(
        &ws_host_cwd.join(".codex/skills/missing")
    )
    .unwrap());

    // First save WITHOUT `--detach-host` or `--link-memory` -> emits BOTH `host_pollution_warning` and `routing_warning`
    let (st, s_warn) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "save",
            "path": host_claude_sk.to_string_lossy(),
            "slug": "host-leaked-sop"
        })),
        &[(kernel_core::protocol::HEADER_CWD, &ws_host_cwd.to_string_lossy())],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(s_warn["host_pollution_warning"]
        .as_str()
        .unwrap()
        .contains("Host skill auto-scan exposure detected"));
    assert!(s_warn["routing_warning"]
        .as_str()
        .unwrap()
        .contains("RoutesSkill"));

    // Re-save WITH `detach_host: true` + `link_memory_ids` -> materializes to cache, removes host copy & symlink (preserving sk_dir!), clears both warnings
    let (st, s_det) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "save",
            "path": host_claude_sk.to_string_lossy(),
            "slug": "host-leaked-sop",
            "link_memory_ids": ["ops.router"],
            "detach_host": true
        })),
        &[(kernel_core::protocol::HEADER_CWD, &ws_host_cwd.to_string_lossy())],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(s_det["detached_host_paths"].as_array().unwrap().len(), 2);
    assert!(s_det["host_pollution_warning"].is_null());
    assert!(s_det["routing_warning"].is_null());
    assert!(!host_claude_sk.exists());
    assert!(!host_agy_dir.join("host-leaked-sop").exists());
    assert!(sk_dir.join("SKILL.md").is_file());
    assert!(store
        .cache_dir()
        .join("skills/host-leaked-sop/SKILL.md")
        .is_file());
    // Clean up test skill so downstream count assertions (`total == 2`) remain unchanged
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "deprecate",
            "target": "host-leaked-sop",
            "reason": "test cleanup"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Re-saving identical bundle is idempotent (changed == false, stays v1)
    let (st, s1_dup) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "save",
            "path": sk_dir.to_string_lossy(),
            "slug": "quality-audit",
            "uri": "quality-audit"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(s1_dup["version"], "v1");
    assert_eq!(s1_dup["changed"], false);

    // Save a custom-namespaced skill in a project scope to exercise cross-scope & custom-URI slug resolution
    let (st, s_custom) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "save",
            "path": sk_dir.to_string_lossy(),
            "uri": "skill://team/custom-ops",
            "title": "Custom Ops",
            "when_to_use": "Team ops",
            "scope": "project:other"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(s_custom["uri"], "skill://team/custom-ops");

    // Verify store::resolve_skill_asset branches directly (empty, non-skill, exact, workspace, custom/cross-scope, missing)
    assert!(store
        .resolve_skill_asset("   ", &ScopeFilter::All)
        .unwrap()
        .is_none());
    let ext_asset = store
        .list_assets(Some("External Events"), None, 10, &ScopeFilter::All)
        .unwrap()
        .pop()
        .unwrap();
    assert!(store
        .resolve_skill_asset(&ext_asset.id, &ScopeFilter::All)
        .unwrap()
        .is_none());
    assert!(store
        .resolve_skill_asset("skill://workspace/quality-audit", &ScopeFilter::All)
        .unwrap()
        .is_some());
    let personal_only = ScopeFilter::Exact {
        scope_id: "personal".into(),
    };
    assert!(store
        .resolve_skill_asset("quality-audit", &personal_only)
        .unwrap()
        .is_some());
    assert!(store
        .resolve_skill_asset("custom-ops", &personal_only)
        .unwrap()
        .is_some());
    assert!(store
        .resolve_skill_asset("does-not-exist", &personal_only)
        .unwrap()
        .is_none());
    assert!(store
        .resolve_skill_asset("skill://missing/nope", &ScopeFilter::All)
        .unwrap()
        .is_none());
    assert!(store
        .resolve_skill_asset(
            "quality-audit",
            &ScopeFilter::Exact {
                scope_id: "project:other".into()
            }
        )
        .unwrap()
        .is_some());

    // 2. Pure `chaosfold asset` filtering (`exclude_skills`) vs `skill_manage(action="list")`
    let (st, tree_no_sk) = call_json(
        &app,
        Method::GET,
        "/api/v1/assets/tree?exclude_skills=1",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tree_no_sk["total_assets"], 1);

    let (st, disc_no_sk) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "discover", "exclude_skills": true })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(disc_no_sk["assets"].as_array().unwrap().len(), 1);

    let (st, list_no_sk) = call_json(
        &app,
        Method::GET,
        "/api/v1/assets?exclude_skills=true",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list_no_sk["assets"].as_array().unwrap().len(), 1);

    let (st, list_no_sk_num) = call_json(
        &app,
        Method::GET,
        "/api/v1/assets?exclude_skills=1",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list_no_sk_num["assets"].as_array().unwrap().len(), 1);

    let (st, sk_list1) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "list", "scope": "all" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sk_list1["total"], 2);
    assert_eq!(sk_list1["skills"][0]["materialized"], false);

    // 3. Inspect (default SKILL.md, explicit script, error branches, and non-inline legacy skill)
    let (st, insp) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "inspect", "target": "quality-audit" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(insp["content"].as_str().unwrap().contains("# Quality Audit"));

    let (st, insp_sh) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "inspect", "target": "quality-audit", "file": "scripts/audit.sh" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(insp_sh["content"].as_str().unwrap().contains("echo ok"));

    for (bad_body, code) in [
        (json!({ "action": "inspect" }), StatusCode::BAD_REQUEST),
        (
            json!({ "action": "inspect", "target": "missing" }),
            StatusCode::NOT_FOUND,
        ),
        (
            json!({ "action": "inspect", "target": "quality-audit", "file": "../evil" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "inspect", "target": "quality-audit", "file": "missing.py" }),
            StatusCode::NOT_FOUND,
        ),
    ] {
        let (st, _) = call_json(&app, Method::POST, "/api/v1/skills/manage", Some(bad_body), &[]).await;
        assert_eq!(st, code);
    }

    // Seed a legacy empty-schema skill to cover non-inline error branches on inspect & use + custom version bump
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::AssetUpsert {
                id: "ast_legacy_sk".into(),
                uri: "skill://workspace/legacy-no-inline".into(),
                title: "Legacy".into(),
                description: "Legacy".into(),
                kind: "skill".into(),
                storage_mode: "external".into(),
                source_url: String::new(),
                mount_name: "local_fs".into(),
                remote_prefix: String::new(),
                local_blob_sha256: String::new(),
                mime_type: "text/markdown".into(),
                byte_size: 0,
                object_count: 0,
                etag: String::new(),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "custom".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: now_utc_rfc3339(),
            }],
        )
        .unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "inspect", "target": "legacy-no-inline" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "use", "target": "legacy-no-inline" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Legacy local-disk skill (empty schema, valid remote_prefix dir or SKILL.md) falls back cleanly on inspect
    for (legacy_id, legacy_slug, prefix_path) in [
        (
            "ast_legacy_dir",
            "legacy-local-dir",
            sk_dir.to_string_lossy().to_string(),
        ),
        (
            "ast_legacy_file",
            "legacy-local-file",
            sk_dir.join("SKILL.md").to_string_lossy().to_string(),
        ),
    ] {
        store
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::AssetUpsert {
                    id: legacy_id.into(),
                    uri: format!("skill://workspace/{}", legacy_slug),
                    title: "Legacy Local".into(),
                    description: "Legacy Local".into(),
                    kind: "skill".into(),
                    storage_mode: "external".into(),
                    source_url: prefix_path.clone(),
                    mount_name: "local_fs".into(),
                    remote_prefix: prefix_path,
                    local_blob_sha256: String::new(),
                    mime_type: "text/markdown".into(),
                    byte_size: 0,
                    object_count: 2,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: now_utc_rfc3339(),
                }],
            )
            .unwrap();
        let (st, leg_insp) = call_json(
            &app,
            Method::POST,
            "/api/v1/skills/manage",
            Some(json!({ "action": "inspect", "target": legacy_slug })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(leg_insp["inline_portable"], false);
        assert_eq!(leg_insp["files"].as_array().unwrap().len(), 2);
    }

    // Upgrade legacy-no-inline via save (`"custom" -> "v2"`)
    let (st, upg) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "save", "path": sk_dir.to_string_lossy(), "slug": "legacy-no-inline" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(upg["version"], "v2");

    crate::skill_lifecycle_transitions_cov::run_skill_lifecycle_transitions(&app, &store, &sk_dir, &ext_asset).await;
}
