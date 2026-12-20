use axum::body::{to_bytes, Body};
use axum::Router;
use base64::Engine;
use http::{header, Method, Request, StatusCode};
use kernel_core::config::{Config, DataPlaneConfig, MountConfig, TranscriptEncryptionMode};
use kernel_core::models::{AssetDescriptor, now_utc_rfc3339};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_daemon::data_handlers::parse_data_uri;
use kernel_daemon::data_plane::{sync_data_plane, DataPlaneSyncRequest};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::{OpLogManager, Store};
use kernel_sync::crypto::{generate_key_bytes, resolve_key_path, write_key_file};
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use tempfile::tempdir;
use tower::ServiceExt;

async fn call_json(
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

    // 4. Materialize (`use`) & `push` in-place edits
    for (bad_use, code) in [
        (json!({ "action": "use" }), StatusCode::BAD_REQUEST),
        (
            json!({ "action": "use", "target": "missing" }),
            StatusCode::NOT_FOUND,
        ),
        (
            json!({ "action": "use", "target": "quality-audit", "subpath": "../bad" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "use", "target": "quality-audit", "subpath": "nope.sh" }),
            StatusCode::NOT_FOUND,
        ),
    ] {
        let (st, _) = call_json(&app, Method::POST, "/api/v1/skills/manage", Some(bad_use), &[]).await;
        assert_eq!(st, code);
    }

    let (st, u1) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "use", "target": "quality-audit" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(u1["cache_hit"], false);
    let local_dir = u1["local_dir"].as_str().unwrap().to_string();

    // Second `use` is a cache hit, and `list` now reports `materialized: true`
    let (st, u2) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "use", "target": "quality-audit" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(u2["cache_hit"], true);
    let (st, insp_mat) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "inspect", "target": "quality-audit" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(insp_mat["materialized"], true);
    assert_eq!(insp_mat["local_dir"], local_dir);
    let (st, sk_list2) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "list" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(sk_list2["skills"]
        .as_array()
        .unwrap()
        .iter()
        .any(|x| x["slug"] == "quality-audit" && x["materialized"] == true));

    // `push` with no changes -> pushed: false; error guards; secret guard; edit -> v2; save from cache dir -> v3
    for (bad_push, code) in [
        (json!({ "action": "push" }), StatusCode::BAD_REQUEST),
        (
            json!({ "action": "push", "target": "missing" }),
            StatusCode::NOT_FOUND,
        ),
        (
            json!({ "action": "push", "target": "quality-audit", "path": "/no/such/dir" }),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let (st, _) = call_json(&app, Method::POST, "/api/v1/skills/manage", Some(bad_push), &[]).await;
        assert_eq!(st, code);
    }

    let (st, p_noop) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "push", "target": "quality-audit" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(p_noop["pushed"], false);

    fs::write(
        format!("{}/SKILL.md", local_dir),
        "# Quality Audit\nSecret AKIAIOSFODNN7EXAMPLE\n",
    )
    .unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "push", "target": "quality-audit" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // Edit without frontmatter description (preserves existing description) -> v2
    fs::write(
        format!("{}/SKILL.md", local_dir),
        "# Quality Audit v2\nUpdated checklist.\n",
    )
    .unwrap();
    let (st, p_v2) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "push", "target": "quality-audit" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(p_v2["pushed"], true);
    assert_eq!(p_v2["version"], "v2");

    // Re-save when SKILL.md has no frontmatter description -> falls back to existing.description
    let (st, s_keep_desc) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "save", "path": local_dir })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(s_keep_desc["description"], "Standard latency diagnostic SOP");

    // Edit with new frontmatter description + save directly from cache_dir -> v3
    fs::write(
        format!("{}/SKILL.md", local_dir),
        "---\ndescription: v3 description\n---\n# Quality Audit v3\n",
    )
    .unwrap();
    let (st, p_v3) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "push", "target": "quality-audit" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(p_v3["version"], "v3");

    fs::write(
        format!("{}/scripts/extra.sh", local_dir),
        "#!/usr/bin/env bash\necho v4\n",
    )
    .unwrap();
    let (st, s_cache) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "save", "path": local_dir })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(s_cache["version"], "v4");

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "unknown_op" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 5. Skill & Asset Lifecycle Management (`disable` / `enable` / `deprecate` + `include_inactive` + MemoryGraph filtering)
    // Link external asset to ops.router via GovernsAsset so both RoutesSkill and GovernsAsset graph filtering are verified
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "describe",
            "asset_id": ext_asset.id,
            "not_for": "Custom boundary",
            "link_memory_ids": ["ops.router"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Validation & secret-guard errors on skill & asset lifecycle transitions
    for (bad_sk, expected) in [
        (json!({ "action": "disable" }), StatusCode::BAD_REQUEST),
        (
            json!({ "action": "disable", "target": "   " }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "enable", "target": "no-such-skill" }),
            StatusCode::NOT_FOUND,
        ),
        (
            json!({
                "action": "deprecate",
                "target": "quality-audit",
                "reason": "Leaked AKIAIOSFODNN7EXAMPLE"
            }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let (st, _) = call_json(&app, Method::POST, "/api/v1/skills/manage", Some(bad_sk), &[]).await;
        assert_eq!(st, expected);
    }

    for (bad_ast, expected) in [
        (json!({ "action": "disable" }), StatusCode::BAD_REQUEST),
        (
            json!({ "action": "deprecate", "asset_id": "   " }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "enable", "asset_id": "ast_does_not_exist" }),
            StatusCode::NOT_FOUND,
        ),
        (
            json!({
                "action": "deprecate",
                "asset_id": ext_asset.id,
                "replaced_by": "AKIAIOSFODNN7EXAMPLE"
            }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let (st, _) = call_json(&app, Method::POST, "/api/v1/assets/manage", Some(bad_ast), &[]).await;
        assert_eq!(st, expected);
    }

    // Materialize `quality-audit` first so we verify `disable` purges local cache directory
    let (st, mat_before) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "use", "target": "quality-audit" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let cached_path = std::path::PathBuf::from(mat_before["local_dir"].as_str().unwrap());
    assert!(cached_path.exists());

    // Disable `quality-audit` with a reason -> purges local cache, hides from default list & memory_get/navigate
    let (st, dis1) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "disable",
            "target": "quality-audit",
            "reason": "Temporarily paused for v5 refactor"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dis1["lifecycle_status"], "disabled");
    assert_eq!(dis1["cache_purged"], true);
    assert_eq!(
        dis1["disabled_reason"],
        "Temporarily paused for v5 refactor"
    );
    assert!(!cached_path.exists());

    // Default skill list excludes disabled `quality-audit`; `include_inactive: true` surfaces it
    let (_, list_active) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "list", "scope": "all" })),
        &[],
    )
    .await;
    assert!(!list_active["skills"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["slug"] == "quality-audit"));

    let (_, list_all) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "list", "scope": "all", "include_inactive": true })),
        &[],
    )
    .await;
    assert!(list_all["skills"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["slug"] == "quality-audit" && s["status"] == "disabled"));

    // `use`, `push`, and `asset access --materialize` all return 409 Conflict with reason, while `inspect` & non-materialize `access` succeed!
    let (st, use_dis) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "use", "target": "quality-audit" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert!(use_dis["error"]
        .as_str()
        .unwrap()
        .contains("Temporarily paused for v5 refactor"));

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "push", "target": "quality-audit", "path": sk_dir.to_string_lossy() })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "uri": "skill://workspace/quality-audit",
            "materialize": true
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    let (st, acc_ro) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "uri": "skill://workspace/quality-audit",
            "materialize": false
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(acc_ro["linked_memories"].as_array().unwrap().len(), 1);

    // Memory `ops.router` omits inactive skill from forward `linked_skills`, while `inspect` keeps `linked_memories`
    let (st, mem_while_dis) = call_json(&app, Method::GET, "/api/v1/memories/ops.router", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert!(mem_while_dis["linked_skills"].as_array().unwrap().is_empty());
    assert!(store
        .graph()
        .nodes_by_key
        .get("ops.router")
        .unwrap()
        .linked_skills
        .is_empty());

    let (st, insp_dis) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "inspect", "target": "quality-audit" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(insp_dis["lifecycle_status"], "disabled");
    assert_eq!(insp_dis["linked_memories"].as_array().unwrap().len(), 1);

    // Disable again without reason (`cache_purged: false`, clears `disabled_reason`), verify 409 message without reason
    let (st, dis2) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "disable", "target": "quality-audit" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dis2["cache_purged"], false);
    assert!(dis2["disabled_reason"].is_null());
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "use", "target": "quality-audit" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Deprecate `quality-audit` with reason + replaced_by (populates empty `descriptor.not_for` -> "Deprecated: ...")
    let (st, dep1) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "deprecate",
            "target": "quality-audit",
            "reason": "Merged into quality-suite",
            "replaced_by": "skill://workspace/quality-suite"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dep1["lifecycle_status"], "deprecated");
    assert_eq!(dep1["deprecation_reason"], "Merged into quality-suite");
    assert_eq!(dep1["replaced_by"], "skill://workspace/quality-suite");
    let (st, use_dep1) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "use", "target": "quality-audit" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    let dep_err = use_dep1["error"].as_str().unwrap();
    assert!(dep_err.contains("Merged into quality-suite"));
    assert!(dep_err.contains("Use 'skill://workspace/quality-suite' instead."));

    // Deprecate without reason/replaced_by -> exercises fallback message branch on `use`
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "deprecate", "asset_id": "quality-audit" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, use_dep2) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "use", "target": "quality-audit" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert!(use_dep2["error"]
        .as_str()
        .unwrap()
        .contains("only if restoring it"));

    // Re-enable `quality-audit` -> restores `verified`, clears `"Deprecated: ..."` `not_for`, restores `linked_skills`!
    let (st, en1) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "enable", "target": "quality-audit" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(en1["lifecycle_status"], "verified");
    assert_eq!(
        store
            .get_asset("skill://workspace/quality-audit")
            .unwrap()
            .unwrap()
            .descriptor
            .not_for,
        ""
    );
    let (_, mem_after_en) = call_json(&app, Method::GET, "/api/v1/memories/ops.router", None, &[]).await;
    assert_eq!(mem_after_en["linked_skills"].as_array().unwrap().len(), 1);

    // Also test external asset disable/deprecate/enable (preserving custom `not_for`) + `include_inactive` on GET /assets, /assets/tree, and discover
    let (st, ast_dis) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "disable",
            "asset_id": ext_asset.id,
            "reason": "Temporarily offline"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ast_dis["lifecycle_status"], "disabled");

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "deprecate",
            "asset_id": ext_asset.id,
            "reason": "Old CSV feed"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        store.get_asset(&ext_asset.id).unwrap().unwrap().descriptor.not_for,
        "Custom boundary"
    );

    let (_, assets_default) = call_json(&app, Method::GET, "/api/v1/assets?exclude_skills=true", None, &[]).await;
    assert_eq!(assets_default["assets"].as_array().unwrap().len(), 0);
    let (_, assets_with_inact) = call_json(
        &app,
        Method::GET,
        "/api/v1/assets?exclude_skills=true&include_inactive=true",
        None,
        &[],
    )
    .await;
    assert_eq!(assets_with_inact["assets"].as_array().unwrap().len(), 1);

    let (_, tree_with_inact) = call_json(
        &app,
        Method::GET,
        "/api/v1/assets/tree?exclude_skills=1&include_inactive=1",
        None,
        &[],
    )
    .await;
    assert_eq!(tree_with_inact["total_assets"], 1);

    let (_, disc_with_inact) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "discover",
            "exclude_skills": true,
            "include_inactive": true
        })),
        &[],
    )
    .await;
    assert_eq!(disc_with_inact["assets"].as_array().unwrap().len(), 1);

    let (_, mem_while_ast_dep) = call_json(&app, Method::GET, "/api/v1/memories/ops.router", None, &[]).await;
    assert!(mem_while_ast_dep["linked_assets"].as_array().unwrap().is_empty());

    let (st, ast_en) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "enable", "asset_id": ext_asset.id })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ast_en["lifecycle_status"], "verified");
    assert_eq!(
        ast_en["asset"]["descriptor"]["not_for"],
        "Custom boundary"
    );
}

#[tokio::test]
async fn cf_data_local_and_remote_evolution_multiversion_sql_and_nudges() {
    // 1. Unit checks on parse_data_uri edge cases
    assert!(parse_data_uri("", Some("ws1")).is_err());
    assert!(parse_data_uri("@ws/sweep", None).is_err());
    assert!(parse_data_uri("@ws/../bad", Some("ws1")).is_err());
    assert!(parse_data_uri("data://ws/only_one_seg", None).is_err());
    assert!(parse_data_uri("data://shared/only_one_seg", None).is_err());
    assert!(parse_data_uri("data://shared///name", None).is_err());
    assert!(parse_data_uri("bare_name", None).is_err());
    assert!(parse_data_uri("legacy://ws/demo/x", None).is_err());
    assert!(parse_data_uri("my sweep@v2", Some("demo-analytics")).is_err());
    assert!(parse_data_uri("@shared/ops/___", None).is_err());
    assert!(parse_data_uri("@shared/ops/αβ", None).is_err());
    assert!(parse_data_uri("@shared/αβ/ledger", None).is_err());
    let p_bare = parse_data_uri("my_sweep@v2", Some("demo-analytics")).unwrap();
    assert_eq!(p_bare.base_uri, "data://ws/demo-analytics/my_sweep");
    assert_eq!(p_bare.version.as_deref(), Some("v2"));
    let p_sh = parse_data_uri("@shared/ops/deploy/calendar", None).unwrap();
    assert_eq!(p_sh.base_uri, "data://shared/ops/deploy/calendar");
    assert_eq!(
        parse_data_uri("data://ws/demo-analytics/my_sweep@v1", None)
            .unwrap()
            .base_uri,
        "data://ws/demo-analytics/my_sweep"
    );
    assert_eq!(
        parse_data_uri("data://shared/ops/deploy/calendar", None)
            .unwrap()
            .base_uri,
        "data://shared/ops/deploy/calendar"
    );

    // 2. Local-First Replica A -> evolves Parquet v1/v2, Ledger Table, JSON Doc, Hook Nudges & Warnings
    let home_a = tempdir().unwrap();
    let repo_dir = tempdir().unwrap();
    let repo_str = std::fs::canonicalize(repo_dir.path())
        .unwrap()
        .to_string_lossy()
        .to_string();
    let store_a = Arc::new(Store::open(home_a.path()).unwrap());
    let state_a = AppState::new(store_a.clone(), 0).unwrap();
    let app_a = build_router(state_a.clone(), false);

    // Register session `ses-data`, then create & bind Workstream `demo-latency`
    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "session_start",
            "session_id": "ses-data",
            "cwd": repo_str
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "demo-latency",
            "title": "Demo Telemetry",
            "goal": "Deployment boundary metrics"
        })),
        &[("X-Session-Id", "ses-data"), ("X-Kernel-Cwd", &repo_str)],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "bind",
            "slug": "demo-latency",
            "cwd": repo_str
        })),
        &[("X-Session-Id", "ses-data"), ("X-Kernel-Cwd", &repo_str)],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Before saving structured data, adding a ref with >=8 numeric pipe-table rows triggers non-blocking `warnings`!
    let big_md_table = concat!(
        "| service | v1 | v2 |\n|---|---|---|\n",
        "| SVC-A | 1.1 | 1.2 |\n| SVC-B | 1.3 | 1.4 |\n| SVC-C | 0.9 | 1.1 |\n| SVC-D | 1.5 | 1.7 |\n",
        "| SVC-E | 2.0 | 2.1 |\n| SVC-F | 1.8 | 1.9 |\n| SVC-G | 0.7 | 0.8 |\n| SVC-H | 1.2 | 1.6 |\n"
    );
    let (st, ref_warn) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "add_ref",
            "slug": "demo-latency",
            "ref_name": "prose-table.md",
            "ref_content": big_md_table
        })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(ref_warn["warnings"][0]
        .as_str()
        .unwrap()
        .contains("chaosfold data put @ws/<name>"));

    // PostToolUse: first ephemeral-only `/tmp/` candidate (persistent & hints empty), then persistent candidate
    store_a
        .record_asset_candidate(
            "/tmp/ephemeral_only.csv",
            "tabular_csv",
            "csv",
            256,
            "ses-data",
            &repo_str,
            "",
        )
        .unwrap();
    let (st, hook_eph_only) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "post_tool_use",
            "session_id": "ses-data",
            "cwd": repo_str,
            "is_read_only": false,
            "touch_kind": "mutation"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(hook_eph_only["inject_context"]
        .as_str()
        .unwrap()
        .contains("chaosfold data put @ws/<name>"));

    store_a
        .record_asset_candidate(
            "/tmp/ephemeral_sweep.csv",
            "tabular_csv",
            "csv",
            512,
            "ses-data",
            &repo_str,
            "",
        )
        .unwrap();
    store_a
        .record_asset_candidate(
            "/Users/data/archive.parquet",
            "parquet",
            "parquet",
            4096,
            "ses-data",
            &repo_str,
            "Ops/Raw",
        )
        .unwrap();
    let (st, hook_pt) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "post_tool_use",
            "session_id": "ses-data",
            "cwd": repo_str,
            "is_read_only": false,
            "touch_kind": "mutation"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ctx_msg = hook_pt["inject_context"].as_str().unwrap();
    assert!(ctx_msg.contains("chaosfold data put @ws/<name> --file <path>"));
    assert!(ctx_msg.contains("chaosfold asset register"));

    // Validation error branches on data_manage
    for (bad_req, code) in [
        (json!({ "action": "unknown" }), StatusCode::BAD_REQUEST),
        (json!({ "action": "put" }), StatusCode::BAD_REQUEST),
        (
            json!({ "action": "put", "target": "bad://uri" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "put", "target": "@ws/x", "note": "AKIAIOSFODNN7EXAMPLE" }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({ "action": "put", "target": "@ws/x" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "put", "target": "@ws/x", "path": "/no/such/file.csv" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "put", "target": "@ws/x", "content_base64": "%%%bad%%%" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "put", "target": "@ws/x", "content": "bad", "format": "json" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "put", "target": "@ws/x", "content": "bad", "format": "json-doc" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "put", "target": "@ws/x", "content": "{\"k\":\"AKIAIOSFODNN7EXAMPLE\"}", "format": "json-doc" }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({ "action": "put", "target": "@ws/x", "sql": "DROP TABLE x" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "ls", "target": "bad://uri" }),
            StatusCode::BAD_REQUEST,
        ),
        (json!({ "action": "stat" }), StatusCode::BAD_REQUEST),
        (
            json!({ "action": "stat", "target": "@ws/missing", "workstream": "demo-latency" }),
            StatusCode::NOT_FOUND,
        ),
        (json!({ "action": "head" }), StatusCode::BAD_REQUEST),
        (
            json!({ "action": "head", "target": "@ws/missing", "workstream": "demo-latency" }),
            StatusCode::NOT_FOUND,
        ),
        (json!({ "action": "get" }), StatusCode::BAD_REQUEST),
        (
            json!({ "action": "get", "target": "@ws/missing", "workstream": "demo-latency" }),
            StatusCode::NOT_FOUND,
        ),
        (json!({ "action": "diff" }), StatusCode::BAD_REQUEST),
        (
            json!({ "action": "diff", "target": "bad://uri" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "diff", "target": "@ws/missing", "workstream": "demo-latency" }),
            StatusCode::NOT_FOUND,
        ),
        (
            json!({ "action": "put", "target": "@ws/peers_err", "pk": ["service"] }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "put", "target": "@ws/peers_err", "pk": ["service"], "content": "[bad" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "put", "target": "@ws/peers_err", "pk": ["service"], "content": "{bad" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "put", "target": "@ws/peers_err", "pk": ["1bad"], "content": "[{\"1bad\":1}]" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "put", "target": "@ws/peers_err", "pk": ["service"], "content": "[]" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "put", "target": "@ws/peers_err", "pk": ["service"], "content": "[{\"service\":null}]" }),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let (st, _) = call_json(
            &app_a,
            Method::POST,
            "/api/v1/data/manage",
            Some(bad_req),
            &[("X-Session-Id", "ses-data")],
        )
        .await;
        assert_eq!(st, code);
    }

    // 3. Put `@ws/sweep` v1 (inline JSONL) -> idempotent re-put -> evolve v2 (CSV file) -> `--sql` derived `@ws/top_sweep`
    let (st, put_v1) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/sweep",
            "content": "{\"service\":\"ALPHA\",\"p99_ms\":1.4}\n{\"service\":\"BETA\",\"p99_ms\":1.9}\n",
            "format": "jsonl",
            "description": "Cache ratio sweep"
        })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(put_v1["version"], "v1");
    assert_eq!(put_v1["sql_table"], "ws_demo_latency_sweep");

    // Idempotent re-put with explicit `scope` keeps `v1` (`changed == false`)
    let (st, put_v1_dup) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/sweep",
            "content": "{\"service\":\"ALPHA\",\"p99_ms\":1.4}\n{\"service\":\"BETA\",\"p99_ms\":1.9}\n",
            "format": "jsonl",
            "scope": "personal"
        })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(put_v1_dup["changed"], false);

    // `--sql` referencing a non-existent version table fails cleanly during source resolution
    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/bad_sql_src",
            "sql": "SELECT * FROM ws_demo_latency_sweep_v99"
        })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Diff on single-version artifact returns 400
    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "diff", "target": "@ws/sweep" })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Evolve `@ws/sweep` to v2 from CSV file (resolved via `cwd_hint` when session_id is unbound!)
    let v2_csv = home_a.path().join("sweep_v2.csv");
    fs::write(&v2_csv, "service,p99_ms,cache_hit_rate\nALPHA,2.3,0.91\nBETA,1.9,0.88\nGAMMA,2.5,0.95\n").unwrap();
    let (st, put_v2) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/sweep",
            "path": v2_csv.to_string_lossy(),
            "note": "Add cache_hit_rate"
        })),
        &[("X-Session-Id", "ses-unbound"), ("X-Kernel-Cwd", &repo_str)],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(put_v2["version"], "v2");

    // Multi-version DataFusion SQL JOIN (`ws_demo_sweep_v2` JOIN `ws_demo_sweep_v1`)!
    let (st, sql_join) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "query_sql",
            "sql": "SELECT v2.service, ROUND(v2.p99_ms - v1.p99_ms, 2) AS delta FROM ws_demo_latency_sweep_v2 v2 JOIN ws_demo_latency_sweep_v1 v1 USING (service) ORDER BY v2.service ASC"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sql_join["rows"][0]["service"], "ALPHA");
    assert_eq!(sql_join["rows"][0]["delta"], 0.9);

    // Derive `@ws/top_sweep` directly from `--sql` + re-ingest raw Parquet via `content_base64` into `data://shared/ops/top`
    let (st, put_sql) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/top_sweep",
            "sql": "SELECT service, p99_ms FROM ws_demo_latency_sweep WHERE p99_ms > 2.0 ORDER BY service ASC",
            "derived_from": ["data://ws/demo-latency/sweep@v2"]
        })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(put_sql["row_count"], 2);

    let (st, get_top) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "get", "target": "@ws/top_sweep" })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let top_pq_bytes = fs::read(get_top["local_path"].as_str().unwrap()).unwrap();
    let b64_pq = base64::engine::general_purpose::STANDARD.encode(&top_pq_bytes);
    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/ops/top_shared",
            "content_base64": b64_pq
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    // Re-put shared artifact without explicit scope -> inherits `existing.scope_id`
    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/ops/top_shared",
            "content_base64": b64_pq
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 4. Keyed Parquet Copy-on-Write Merge (`--pk`) across JSON array, JSONL, and CSV (100% ZSTD Parquet, never SQLite!)
    let (st, led1) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/peers",
            "pk": ["service", "batch_id"],
            "content": "[{\"service\":\"SVC-A\",\"batch_id\":1,\"p50\":16.5,\"rank\":1}]"
        })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(led1["kind"], "structured_dataset");
    assert_eq!(led1["format"], "parquet");
    assert_eq!(led1["remote_synced"], false);
    assert!(led1["remote_url"].is_null());

    let (st, led2) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/peers",
            "pk": ["service", "batch_id"],
            "content": "{\"service\":\"SVC-A\",\"batch_id\":1,\"p50\":17.2,\"p99\":21.4}\n"
        })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(led2["version"], "v2");
    assert_eq!(led2["added_columns"], json!(["p99"]));

    let led_csv = home_a.path().join("peers.csv");
    fs::write(&led_csv, "service,batch_id,p50,p99\nSVC-C,1,10.5,12.1\n").unwrap();
    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/peers",
            "pk": ["service", "batch_id"],
            "path": led_csv.to_string_lossy()
        })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Inline CSV merge without `format` or `path` exercises tabular fallback in `parse_rows_for_ledger`
    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/peers",
            "pk": ["service", "batch_id"],
            "content": "service,batch_id,p50,p99\nSVC-B,2,18.0,14.2\n"
        })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Subsequent put without `--pk` inherits `pk_columns` from provenance
    let (st, led_head) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "head", "target": "@ws/peers" })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(led_head["row_count"], 3);

    let (st, led_diff) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "diff", "target": "@ws/peers@v1", "right_target": "@ws/peers@v4", "on": ["service"] })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(led_diff["keyed_diff"]["added_keys"], 2);

    let (st, led_get) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "get", "target": "@ws/peers" })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(led_get["local_path"].as_str().unwrap().ends_with(".parquet"));

    // 5. Structured JSON doc (`.json` file) + head & get(.json)
    let cfg_json_path = home_a.path().join("frozen_cfg.json");
    fs::write(&cfg_json_path, "{\"min_cache_hit_rate\": 0.85}").unwrap();
    let (st, jput) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/frozen_cfg",
            "path": cfg_json_path.to_string_lossy()
        })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(jput["kind"], "structured_json");

    let (st, jhead) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "head", "target": "@ws/frozen_cfg" })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(jhead["value"]["min_cache_hit_rate"], 0.85);

    // 6. ls (all variants), stat, head (Parquet + invalid version), diff (1-arg & 2-arg), ws detail/status & SessionStart banner
    for ls_target in [json!(null), json!("data://ws/demo-latency"), json!("data://ws/demo-latency/"), json!("@shared/ops"), json!("@ws/sweep")] {
        let (st, lres) = call_json(
            &app_a,
            Method::POST,
            "/api/v1/data/manage",
            Some(json!({ "action": "ls", "target": ls_target })),
            &[("X-Session-Id", "ses-data")],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(lres["total"].as_u64().unwrap() >= 1);
    }
    let (st, ls_unbound) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "ls", "scope": "all" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(ls_unbound["total"].as_u64().unwrap() >= 4);

    let (st, stat_v) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "stat", "target": "@ws/sweep" })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(stat_v["version"], "v2");

    let (st, head_v1) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "head", "target": "@ws/sweep@v1" })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(head_v1["row_count"], 2);

    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "head", "target": "@ws/sweep@v99" })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, d_auto) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "diff", "target": "@ws/sweep", "on": ["service"] })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(d_auto["keyed_diff"]["added_keys"], 1);

    let (st, d_two) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "diff",
            "target": "@ws/sweep@v1",
            "right_target": "@ws/sweep@v2",
            "on": ["service"]
        })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(d_two["row_delta"], 1);

    // Diff error cases: missing right_target, missing left version, missing right version, non-Parquet JSON doc
    for bad_diff in [
        json!({ "action": "diff", "target": "@ws/sweep", "right_target": "@ws/does_not_exist" }),
        json!({ "action": "diff", "target": "@ws/sweep@v99", "right_target": "@ws/sweep@v2" }),
        json!({ "action": "diff", "target": "@ws/sweep@v1", "right_target": "@ws/sweep@v99" }),
        json!({ "action": "diff", "target": "@ws/sweep", "right_target": "@ws/frozen_cfg" }),
    ] {
        let (st, _) = call_json(
            &app_a,
            Method::POST,
            "/api/v1/data/manage",
            Some(bad_diff),
            &[("X-Session-Id", "ses-data")],
        )
        .await;
        assert!(st == StatusCode::BAD_REQUEST || st == StatusCode::NOT_FOUND);
    }

    // Seed synthetic edge-case assets (missing blob+key, remote-only without DP, broken ledger, corrupt parquet)
    let corrupt_blob = store_a.write_managed_blob(b"not_parquet_at_all").unwrap();
    store_a
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::AssetUpsert {
                    id: "ast_no_blob_key".into(),
                    uri: "data://shared/edge/no_blob_key".into(),
                    title: "NoBlobKey".into(),
                    description: String::new(),
                    kind: "structured_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: String::new(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 0,
                    object_count: 1,
                    etag: "etag1".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: now_utc_rfc3339(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_remote_no_dp".into(),
                    uri: "data://shared/edge/remote_no_dp".into(),
                    title: "RemoteNoDp".into(),
                    description: String::new(),
                    kind: "structured_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "personal_storage".into(),
                    remote_prefix: "artifacts/missing.parquet.enc".into(),
                    local_blob_sha256: String::new(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 0,
                    object_count: 1,
                    etag: "etag2".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({
                        "versions": [{
                            "version": "v1",
                            "local_blob_sha256": "deadbeef",
                            "blake3": "deadbeef"
                        }]
                    }),
                    verification_status: "verified".into(),
                    timestamp: now_utc_rfc3339(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_bad_pq".into(),
                    uri: "data://shared/edge/bad_pq".into(),
                    title: "BadPq".into(),
                    description: String::new(),
                    kind: "structured_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: corrupt_blob.clone(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 18,
                    object_count: 1,
                    etag: "etag3".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({
                        "versions": [{
                            "version": "v1",
                            "local_blob_sha256": corrupt_blob,
                            "blake3": corrupt_blob,
                            "encrypted": true,
                            "object_key": "custom/pre_enc.parquet.enc"
                        }]
                    }),
                    verification_status: "verified".into(),
                    timestamp: now_utc_rfc3339(),
                },
            ],
        )
        .unwrap();

    for (edge_req, exp_st) in [
        (
            json!({ "action": "get", "target": "data://shared/edge/no_blob_key" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "head", "target": "data://shared/edge/remote_no_dp" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "head", "target": "data://shared/edge/bad_pq" }),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let (st, _) = call_json(&app_a, Method::POST, "/api/v1/data/manage", Some(edge_req), &[]).await;
        assert_eq!(st, exp_st);
    }

    // Workstream detail, ws status, and SessionStart banner all expose structured_artifacts!
    let (st, ws_det) = call_json(
        &app_a,
        Method::GET,
        "/api/v1/workstreams/demo-latency",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ws_det["structured_artifacts"].as_array().unwrap().len(), 4);

    let (st, ws_st) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "status", "slug": "demo-latency" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ws_st["structured_artifacts"].as_array().unwrap().len(), 4);

    let (st, hook_ss) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "session_start",
            "session_id": "ses-data",
            "cwd": repo_str
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(hook_ss["inject_context"]
        .as_str()
        .unwrap()
        .contains("Workstream structured data (4"));

    // 7. Cross-Machine Seamless Upgrade: Configure Data Plane on Replica A -> sweep-push offline artifacts -> hydrate & multi-version SQL on Replica B!
    let remote_dp = tempdir().unwrap();
    let mk_dp_cfg = |enc_tables: bool| {
        let mut c = Config::default();
        c.mounts.insert(
            "personal_storage".into(),
            MountConfig {
                backend: "fs".into(),
                bucket: "personal-bkt".into(),
                access_mode: "read_write".into(),
                ..MountConfig::default()
            },
        );
        c.data_plane = DataPlaneConfig {
            mode: "opendal".into(),
            mount_name: "personal_storage".into(),
            root: remote_dp.path().to_string_lossy().to_string(),
            mount_sentinel: String::new(),
            share_sync_opendal: false,
            sync_transcripts: false,
            transcript_encryption: TranscriptEncryptionMode::None,
            sync_tables: true,
            encrypt_tables: enc_tables,
            max_cache_gb: 2,
        };
        c
    };
    mk_dp_cfg(false).save(home_a.path()).unwrap();

    // Encrypted put without sync.key returns 400; after writing sync.key, encrypted put succeeds!
    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/secret_grid",
            "content": "k,v\na,1\n",
            "encrypt": true
        })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let key_bytes = generate_key_bytes();
    write_key_file(&resolve_key_path(home_a.path(), "sync.key"), &key_bytes, true).unwrap();
    let (st, enc_put) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/secret_grid",
            "content": "k,v\na,42\n",
            "encrypt": true
        })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(enc_put["storage_backend"], "personal_storage");
    assert_eq!(enc_put["remote_synced"], true);
    assert!(enc_put["remote_url"]
        .as_str()
        .unwrap()
        .starts_with("fs://personal-bkt/"));

    // Plaintext put with empty-bucket `fs` Data Plane exercises `fs://...` URL + BAD_GATEWAY on write error
    let mut fs_no_bkt = mk_dp_cfg(false);
    fs_no_bkt.mounts.get_mut("personal_storage").unwrap().bucket = String::new();
    fs_no_bkt.save(home_a.path()).unwrap();
    let (st, plain_dp_put) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/ops/plain_dp",
            "content": "k,v\nx,9\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(plain_dp_put["storage_backend"], "personal_storage");

    // Block `artifacts/shared/ops/blocked_dp` with a file so `dp.op.write` fails -> 502 BAD_GATEWAY
    let blocker_parent = remote_dp.path().join("artifacts/shared/ops");
    fs::create_dir_all(&blocker_parent).unwrap();
    fs::write(blocker_parent.join("blocked_dp"), b"not_a_dir").unwrap();
    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/ops/blocked_dp",
            "content": "k,v\nx,9\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_GATEWAY);
    fs::remove_file(blocker_parent.join("blocked_dp")).unwrap();

    // Sweep-push with empty-bucket `fs` first (covers `fs://...` in `data_plane.rs` + `pre_enc` encryption!), then restore bucket
    let sweep_fs = sync_data_plane(&store_a, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert!(sweep_fs.tables_pushed >= 4);
    mk_dp_cfg(false).save(home_a.path()).unwrap();

    // Second sweep-push is idempotent (`is_data_plane_uploaded` skips already-uploaded versions!)
    let sweep_rep = sync_data_plane(&store_a, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(sweep_rep.tables_pushed, 0);

    // Replicate Control Plane OpLog to fresh Replica B (which has ZERO local managed blobs!)
    let home_b = tempdir().unwrap();
    mk_dp_cfg(false).save(home_b.path()).unwrap();
    let store_b = Arc::new(Store::open(home_b.path()).unwrap());
    store_a.seal_wal().unwrap();
    let (ops_a, _, _) = OpLogManager::read_all_ops(store_a.store_dir()).unwrap();
    for entry in ops_a {
        // Strip local_blob_sha256 only conceptually? Note Replica B's store/blobs/ is completely empty!
        store_b
            .commit_ops(ActorRef::default(), Some(&entry.scope_id), vec![entry.payload])
            .unwrap();
    }
    let state_b = AppState::new(store_b.clone(), 0).unwrap();
    let app_b = build_router(state_b.clone(), false);

    // Encrypted artifact on Replica B fails closed before sync.key is provisioned, then succeeds after!
    let (st, _) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "get", "target": "data://ws/demo-latency/secret_grid" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    write_key_file(&resolve_key_path(home_b.path(), "sync.key"), &key_bytes, true).unwrap();
    // Replica B hydrates `@ws/peers` (evolved via `--pk`) directly from Data Plane ZSTD Parquet via SQL!
    let (st, b_peers_sql) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "query_sql",
            "sql": "SELECT service, p50, rank, p99 FROM ws_demo_latency_peers ORDER BY service ASC"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(b_peers_sql["rows"][0]["service"], "SVC-A");
    assert_eq!(b_peers_sql["rows"][0]["p50"], 17.2);
    assert_eq!(b_peers_sql["rows"][0]["rank"], 1);
    assert_eq!(b_peers_sql["rows"][0]["p99"], 21.4);

    let (st, b_sec) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "head", "target": "data://ws/demo-latency/secret_grid" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(b_sec["rows"][0]["v"], 42);

    // Replica B runs unversioned + multi-version SQL JOIN across `ws_demo_sweep`, `ws_demo_sweep_v2`, and `ws_demo_sweep_v1`!
    let (st, b_unver) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "query_sql",
            "sql": "SELECT COUNT(*) AS c FROM ws_demo_latency_sweep"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(b_unver["rows"][0]["c"], 3);

    let (st, b_sql) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "query_sql",
            "sql": "SELECT v2.service, ROUND(v2.p99_ms - v1.p99_ms, 2) AS delta FROM ws_demo_latency_sweep_v2 v2 JOIN ws_demo_latency_sweep_v1 v1 USING (service) ORDER BY v2.service ASC"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(b_sql["rows"][0]["delta"], 0.9);

    // Tampered remote unencrypted artifact fails BLAKE3 verification on Replica B
    fs::write(remote_dp.path().join("artifacts/tampered.parquet"), b"corrupted").unwrap();
    store_b
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::AssetUpsert {
                id: "ast_tampered_dp".into(),
                uri: "data://shared/edge/tampered_dp".into(),
                title: "Tampered".into(),
                description: String::new(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: String::new(),
                mount_name: "personal_storage".into(),
                remote_prefix: "artifacts/tampered.parquet".into(),
                local_blob_sha256: String::new(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: 9,
                object_count: 1,
                etag: "e".repeat(16),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({
                    "sql_table": "shared_edge_tampered",
                    "versions": [{
                        "version": "v1",
                        "object_key": "artifacts/tampered.parquet",
                        "blake3": "f".repeat(64),
                        "encrypted": false
                    }]
                }),
                verification_status: "verified".into(),
                timestamp: now_utc_rfc3339(),
            }],
        )
        .unwrap();
    let (st, _) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "head", "target": "data://shared/edge/tampered_dp" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // `--sql` referencing `shared_edge_tampered` fails in `resolve_sources_for_sql_pub` -> 400
    let (st, _) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/edge/derived_from_tampered",
            "sql": "SELECT * FROM shared_edge_tampered"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn data_hardening_concurrency_fail_closed_sql_isolation_and_prefix_ls() {
    let home = tempdir().unwrap();
    let store = Arc::new(Store::open(home.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    // 1. Long workstream slug SQL table name hashing (> 56 chars) + SQLite table collision dedup
    let long_ws = "very-long-workstream-slug-with-distinct-suffix-alpha-001";
    let long_parsed = parse_data_uri("@ws/detailed_metrics_output", Some(long_ws)).unwrap();
    assert!(long_parsed.default_sql_table.len() <= 56);
    store
        .tables_db()
        .create_table(
            "shared_ops_taken_tbl",
            &[kernel_store::tables_db::ColumnDef {
                name: "k".into(),
                col_type: "TEXT".into(),
            }],
        )
        .unwrap();

    // Create two workstreams sharing the same first token (`order-east`, `order-west`)
    for slug in ["order-east", "order-west"] {
        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/workstreams/manage",
            Some(json!({ "action": "create", "slug": slug, "goal": slug })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }

    // Put `sales` in both workstreams -> distinct stable SQL table names & recipes even after updates!
    let (st, east_v1) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "workstream": "order-east",
            "target": "@ws/sales",
            "content": "id,val\n1,11\n",
            "format": "csv"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(east_v1["sql_table"], "ws_order_east_sales");

    let (st, west_v1) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "workstream": "order-west",
            "target": "@ws/sales",
            "content": "id,val\n1,22\n",
            "format": "csv"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(west_v1["sql_table"], "ws_order_west_sales");

    // Update order-east to 33 and verify order-west's recipe STILL reads 22
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "workstream": "order-east",
            "target": "@ws/sales",
            "content": "id,val\n1,33\n",
            "format": "csv"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, west_q) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "query_sql", "sql": "SELECT val FROM ws_order_west_sales" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(west_q["rows"][0]["val"], 22);

    // SQLite table name collision deduplicates cleanly (`shared_ops_taken_tbl` -> `_2`)
    let (st, dedup_put) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/taken_tbl",
            "content": "k,v\na,1\n",
            "format": "csv"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dedup_put["sql_table"], "shared_ops_taken_tbl_2");

    // 2. Concurrent `--pk` upserts serialize cleanly without losing either writer (#1)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/concurrent_ledger",
            "pk": ["id"],
            "content": "{\"id\":0,\"src\":\"seed\"}\n",
            "format": "jsonl"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let req_a = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/concurrent_ledger",
            "pk": ["id"],
            "content": "{\"id\":1,\"src\":\"writer_a\"}\n",
            "format": "jsonl"
        })),
        &[],
    );
    let req_b = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/concurrent_ledger",
            "pk": ["id"],
            "content": "{\"id\":2,\"src\":\"writer_b\"}\n",
            "format": "jsonl"
        })),
        &[],
    );
    let ((st_a, res_a), (st_b, res_b)) = tokio::join!(req_a, req_b);
    assert_eq!(st_a, StatusCode::OK, "writer A failed: {}", res_a);
    assert_eq!(st_b, StatusCode::OK, "writer B failed: {}", res_b);
    let (st, head_conc) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "head", "target": "@shared/ops/concurrent_ledger", "limit": 20 })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(head_conc["total_rows"], 3, "concurrent upsert lost a row: {}", head_conc);

    // 3. Large HashMap `--pk` merge (400 existing + 400 incoming with updates + inserts + new col) (#16)
    let mut bulk_v1 = String::new();
    for i in 0..400 {
        bulk_v1.push_str(&format!("{{\"id\":{},\"v\":{}}}\n", i, i));
    }
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/bulk_ledger",
            "pk": ["id"],
            "content": bulk_v1,
            "format": "jsonl"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let mut bulk_v2 = String::new();
    for i in 200..600 {
        bulk_v2.push_str(&format!("{{\"id\":{},\"v\":{},\"tag\":\"u\"}}\n", i, i * 10));
    }
    let (st, bulk_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/bulk_ledger",
            "pk": ["id"],
            "content": bulk_v2,
            "format": "jsonl"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(bulk_res["row_count"], 600);

    // 4. Materialized `data get` file is an isolated read-only copy (different inode from managed blob) (#7)
    let (st, got_bulk) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "get", "target": "@shared/ops/bulk_ledger" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let staged_path = PathBuf::from(got_bulk["local_path"].as_str().unwrap());
    let bulk_ast = store
        .get_asset("data://shared/ops/bulk_ledger")
        .unwrap()
        .unwrap();
    let blob_path = store.managed_blob_path(&bulk_ast.local_blob_sha256);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let staged_meta = fs::metadata(&staged_path).unwrap();
        let blob_meta = fs::metadata(&blob_path).unwrap();
        assert_ne!(
            staged_meta.ino(),
            blob_meta.ino(),
            "staged export must not hard-link the authoritative blob"
        );
        assert_eq!(staged_meta.permissions().mode() & 0o222, 0);
        // Even if caller forcibly chmods +w and overwrites staged_path, backing blob stays untouched
        let mut perms = staged_meta.permissions();
        perms.set_mode(0o644);
        fs::set_permissions(&staged_path, perms).unwrap();
        fs::write(&staged_path, b"corrupted-by-external-tool").unwrap();
    }
    let (st, healed_head) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "head", "target": "@shared/ops/bulk_ledger", "limit": 5 })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(healed_head["total_rows"], 600);

    // 5. Fail-closed `--pk` merge when existing blob is missing OR contains undecodable bytes (#2)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/missing_prev_ledger",
            "pk": ["id"],
            "content": "{\"id\":1}\n{\"id\":2}\n",
            "format": "jsonl"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let miss_ast = store
        .get_asset("data://shared/ops/missing_prev_ledger")
        .unwrap()
        .unwrap();
    fs::remove_file(store.managed_blob_path(&miss_ast.local_blob_sha256)).unwrap();
    let (st, err_missing_prev) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/missing_prev_ledger",
            "pk": ["id"],
            "content": "{\"id\":3}\n",
            "format": "jsonl"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "missing prev must abort: {}", err_missing_prev);
    assert_eq!(
        store
            .get_asset("data://shared/ops/missing_prev_ledger")
            .unwrap()
            .unwrap()
            .current_version,
        "v1"
    );

    // Undecodable non-Parquet blob with valid BLAKE3 fails closed with 500 instead of empty merge
    let bogus_bytes = b"not-a-valid-parquet-file";
    let bogus_hash = store.write_managed_blob(bogus_bytes).unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::AssetUpsert {
                id: "ast_bad_pq_merge".into(),
                uri: "data://shared/ops/bad_pq_ledger".into(),
                title: "Bad PQ".into(),
                description: String::new(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: String::new(),
                mount_name: "managed_local".into(),
                remote_prefix: String::new(),
                local_blob_sha256: bogus_hash.clone(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: bogus_bytes.len() as i64,
                object_count: 1,
                etag: bogus_hash.clone(),
                schema: json!({}),
                descriptor: Default::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({ "latest_blake3": bogus_hash }),
                verification_status: "verified".into(),
                timestamp: now_utc_rfc3339(),
            }],
        )
        .unwrap();
    let (st, err_decode_prev) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/bad_pq_ledger",
            "pk": ["id"],
            "content": "{\"id\":1}\n",
            "format": "jsonl"
        })),
        &[],
    )
    .await;
    assert_eq!(
        st,
        StatusCode::INTERNAL_SERVER_ERROR,
        "corrupt parquet decode must abort: {}",
        err_decode_prev
    );

    // 6. Reject cross-kind overwrite on the same URI (#13)
    let (st, err_pq_to_json) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/concurrent_ledger",
            "format": "json-doc",
            "content": "{\"switched\":true}"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "pq->json must reject: {}", err_pq_to_json);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/state_doc",
            "format": "json-doc",
            "content": "{\"ok\":true}"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, err_json_to_pk) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/state_doc",
            "pk": ["id"],
            "content": "{\"id\":1}\n",
            "format": "jsonl"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "json->pk must reject: {}", err_json_to_pk);

    // 7. Reject nonexistent explicit `workstream` in `put` and `put_batch` (#14)
    let (st, err_bad_ws_put) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "workstream": "does-not-exist",
            "target": "@ws/x",
            "content": "a\n1\n",
            "format": "csv"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "bad ws put: {}", err_bad_ws_put);

    let (st, err_bad_ws_batch) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put_batch",
            "workstream": "order-east",
            "items": [
                {
                    "target": "@ws/valid_item",
                    "content": "a\n1\n",
                    "format": "csv"
                },
                {
                    "target": "@ws/typo_item",
                    "workstream": "order-typo",
                    "content": "a\n2\n",
                    "format": "csv"
                }
            ]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "bad ws batch: {}", err_bad_ws_batch);
    assert!(
        store.get_asset("data://ws/order-east/valid_item").unwrap().is_none(),
        "failed batch must not commit partial items"
    );

    // 8. SQL-level URI prefix pushdown with literal `_` escaping in `data ls` (#11)
    for target in ["@shared/a_b/one", "@shared/axb/two"] {
        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/data/manage",
            Some(json!({
                "action": "put",
                "target": target,
                "content": "x\n1\n",
                "format": "csv"
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }
    let (st, ls_ab) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "ls", "target": "@shared/a_b/" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ls_ab["total"], 1);
    assert_eq!(ls_ab["items"][0]["uri"], "data://shared/a_b/one");
}

#[tokio::test]
async fn data_put_unchanged_encoding_cold_hydrate_encrypted_materialize_and_json_key_guard() {
    let remote_dp_1 = tempdir().unwrap();
    let remote_dp_2 = tempdir().unwrap();
    let home = tempdir().unwrap();
    let mk_cfg = |dp_root: &std::path::Path, enc_tables: bool| {
        let mut cfg = Config::default();
        cfg.mounts.insert(
            "personal_storage".into(),
            MountConfig {
                backend: "fs".into(),
                access_mode: "read_write".into(),
                ..MountConfig::default()
            },
        );
        cfg.data_plane = DataPlaneConfig {
            mode: "opendal".into(),
            mount_name: "personal_storage".into(),
            root: dp_root.to_string_lossy().to_string(),
            mount_sentinel: String::new(),
            share_sync_opendal: false,
            sync_transcripts: false,
            transcript_encryption: TranscriptEncryptionMode::None,
            sync_tables: true,
            encrypt_tables: enc_tables,
            max_cache_gb: 2,
        };
        cfg
    };
    mk_cfg(remote_dp_1.path(), false).save(home.path()).unwrap();
    let key_bytes = generate_key_bytes();
    write_key_file(&resolve_key_path(home.path(), "sync.key"), &key_bytes, true).unwrap();

    let store = Arc::new(Store::open(home.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    // Create workstream for `@ws/*` data targets
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "create", "slug": "enc-ws", "title": "Enc WS", "scope_id": "personal" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 1a. `data put --encrypt` followed by identical `data put` WITHOUT `--encrypt`:
    // must preserve encryption, keep ONLY `.parquet.enc` on disk (zero plaintext sibling!), and keep metadata consistent.
    let (st, r1a) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://ws/enc-ws/enc_idemp",
            "encrypt": true,
            "format": "jsonl",
            "content": "{\"a\":1}\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "put 1a failed: {}", r1a);
    let (st, r1b) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://ws/enc-ws/enc_idemp",
            "encrypt": false,
            "format": "jsonl",
            "content": "{\"a\":1}\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "put 1b failed: {}", r1b);
    let enc_ast = store.get_asset("data://ws/enc-ws/enc_idemp").unwrap().unwrap();
    assert_eq!(enc_ast.provenance["encrypted"], json!(true));
    assert!(enc_ast.remote_prefix.ends_with(".parquet.enc"));
    assert_eq!(enc_ast.provenance["versions"][0]["encrypted"], json!(true));
    assert_eq!(
        enc_ast.provenance["versions"][0]["object_key"].as_str(),
        Some(enc_ast.remote_prefix.as_str())
    );
    let enc_dir = remote_dp_1.path().join("artifacts/ws/enc-ws/enc_idemp");
    let files: Vec<String> = fs::read_dir(&enc_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(files.len(), 1, "must never write a plaintext sibling copy: {:?}", files);
    assert!(files[0].ends_with(".parquet.enc"));

    // 1b. Plain `data put` followed by identical `data put --encrypt`:
    // must upgrade BOTH top-level asset AND `versions[0]` to `.parquet.enc` / `encrypted: true`!
    let (st, r2a) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://ws/enc-ws/up_idemp",
            "encrypt": false,
            "format": "jsonl",
            "content": "{\"a\":2}\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "put 2a failed: {}", r2a);
    let (st, r2b) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://ws/enc-ws/up_idemp",
            "encrypt": true,
            "format": "jsonl",
            "content": "{\"a\":2}\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "put 2b failed: {}", r2b);
    let up_ast = store.get_asset("data://ws/enc-ws/up_idemp").unwrap().unwrap();
    assert_eq!(up_ast.provenance["encrypted"], json!(true));
    assert!(up_ast.remote_prefix.ends_with(".parquet.enc"));
    assert_eq!(up_ast.provenance["versions"][0]["encrypted"], json!(true));
    assert_eq!(
        up_ast.provenance["versions"][0]["object_key"].as_str(),
        Some(up_ast.remote_prefix.as_str())
    );
    // Also evolve to v2 and repeat identical v2 with `--encrypt` so multi-version unchanged-write
    // updates ONLY v2 while leaving v1's entry intact!
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://ws/enc-ws/up_idemp",
            "encrypt": false,
            "format": "jsonl",
            "content": "{\"a\":3}\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://ws/enc-ws/up_idemp",
            "encrypt": true,
            "format": "jsonl",
            "content": "{\"a\":3}\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let up_ast_v2 = store.get_asset("data://ws/enc-ws/up_idemp").unwrap().unwrap();
    assert_eq!(up_ast_v2.current_version, "v2");
    assert_eq!(up_ast_v2.provenance["versions"][0]["version"], json!("v1"));
    assert_eq!(up_ast_v2.provenance["versions"][1]["version"], json!("v2"));
    assert_eq!(up_ast_v2.provenance["versions"][1]["encrypted"], json!(true));
    assert_eq!(
        up_ast_v2.provenance["versions"][1]["object_key"].as_str(),
        Some(up_ast_v2.remote_prefix.as_str())
    );

    // 2. Cold `data get` hydrates verified plaintext back into local managed blob so `--rekey` succeeds!
    let enc_blob_path = store.managed_blob_path(&enc_ast.local_blob_sha256);
    fs::remove_file(&enc_blob_path).unwrap();
    assert!(!enc_blob_path.is_file());
    let (st, get_body) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "get", "target": "data://ws/enc-ws/enc_idemp" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "cold data get failed: {}", get_body);
    let got_path = get_body["local_path"].as_str().unwrap();
    assert!(fs::read(got_path).unwrap().starts_with(b"PAR1"));
    assert!(
        enc_blob_path.is_file(),
        "cold data get must repopulate local managed blob for subsequent --rekey"
    );

    // Switch to remote_dp_2 and run `--rekey` (succeeds completely because managed blob was hydrated!)
    mk_cfg(remote_dp_2.path(), false).save(home.path()).unwrap();
    let rekey_rep = kernel_daemon::data_plane::sync_data_plane(
        &store,
        kernel_daemon::data_plane::DataPlaneSyncRequest {
            sync_transcripts: Some(false),
            sync_tables: Some(true),
            sync_todo_images: Some(false),
            rekey: true,
        },
    )
    .await
    .unwrap();
    assert!(!rekey_rep.incomplete);
    assert_eq!(rekey_rep.skipped_missing_blobs, 0);
    assert_eq!(rekey_rep.tables_pushed, 3);

    // 3. `query materialize` with `encrypt_tables = true`: writes `.parquet.enc` + retains local managed blob,
    //    and cold-read across preview, SQL, and `asset access --materialize` decrypts cleanly!
    mk_cfg(remote_dp_2.path(), true).save(home.path()).unwrap();
    let (st, mat_enc) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "materialize",
            "slug": "enc_cryst",
            "sql": "SELECT 7 AS answer"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "materialize failed: {}", mat_enc);
    let cryst_ast = store
        .get_asset("dataset://crystallized/enc_cryst")
        .unwrap()
        .unwrap();
    assert_eq!(cryst_ast.kind, "parquet_dataset");
    assert_eq!(cryst_ast.provenance["encrypted"], json!(true));
    assert!(cryst_ast.remote_prefix.ends_with(".parquet.enc"));
    let cryst_blob = store.managed_blob_path(&cryst_ast.local_blob_sha256);
    assert!(cryst_blob.is_file());
    let remote_enc_bytes = fs::read(remote_dp_2.path().join(&cryst_ast.remote_prefix)).unwrap();
    assert!(!remote_enc_bytes.starts_with(b"PAR1"));

    // Simulate cold replica (remove local managed blob + hydrated cache) and verify preview, SQL, and access
    let wipe_local_copy = || {
        let _ = fs::remove_file(&cryst_blob);
        let _ = fs::remove_dir_all(store.hydrated_cache_dir());
    };
    wipe_local_copy();
    let (st, prev_body) = call_json(
        &app,
        Method::GET,
        &format!("/api/v1/assets/{}/content?preview=1", cryst_ast.id),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "encrypted parquet preview failed: {}", prev_body);
    assert_eq!(prev_body["rows"][0]["answer"], 7);
    assert!(cryst_blob.is_file(), "cold preview must hydrate managed blob");

    wipe_local_copy();
    let (st, sql_body) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "query_sql",
            "sql": "SELECT answer FROM enc_cryst"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "encrypted parquet cold SQL failed: {}", sql_body);
    assert_eq!(sql_body["rows"][0]["answer"], 7);
    assert!(cryst_blob.is_file());

    wipe_local_copy();
    let (st, assert_body) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "run_assertions",
            "sql": "SELECT 1 AS ok",
            "assertions": [{
                "name": "cold_enc_cryst_scalar",
                "type": "sql_scalar_assert",
                "sql": "SELECT answer FROM enc_cryst",
                "op": "==",
                "value": 7
            }]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "cold sql_scalar_assert failed: {}", assert_body);
    assert_eq!(assert_body["ok"], json!(true));

    wipe_local_copy();
    let (st, acc_cold_nomat) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "uri": "dataset://crystallized/enc_cryst",
            "materialize": false
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(acc_cold_nomat["local_path"].is_null());

    let (st, acc_body) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "uri": "dataset://crystallized/enc_cryst",
            "materialize": true
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "encrypted parquet access materialize failed: {}", acc_body);
    let mat_path = acc_body["local_path"].as_str().unwrap();
    assert!(fs::read(mat_path).unwrap().starts_with(b"PAR1"));

    // 4. JSON object field name guard rejects `<private>` or secret keys with 422, and Daily Note tags strip `<private>`
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://ws/enc-ws/bad_key_doc",
            "format": "json-doc",
            "content": "{\"<private>secret_key</private>\":\"val\"}"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://ws/enc-ws/bad_secret_key_doc",
            "format": "json-doc",
            "content": format!("{{\"{}1234567890abcdef1234567890abcdef1234\":\"val\"}}", "ghp_")
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (st, daily_resp) = call_json(
        &app,
        Method::PUT,
        "/api/v1/daily/2026-02-08",
        Some(json!({
            "headline": "Daily guard test",
            "tags": ["public <private>hidden_daily_tag</private> tag"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "daily note failed: {}", daily_resp);
    let saved_tag = daily_resp["note"]["tags"][0].as_str().unwrap();
    assert!(saved_tag.contains("public") && !saved_tag.contains("hidden_daily_tag"));

    // 5. `query materialize` without explicit slug strips `<private>` from title, virtual_path, tags
    //    BEFORE deriving slug/URI/remote folder path and Daily event, and blocks secrets in block mode!
    let (st, mat_priv) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "materialize",
            "title": "Clean <private>hidden_mat_title</private> Report",
            "virtual_path": "Metrics/<private>hidden_vp</private>/Daily",
            "tags": ["safe <private>hidden_mat_tag</private>"],
            "sql": "SELECT 9 AS v"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "materialize private failed: {}", mat_priv);
    let mat_uri = mat_priv["asset_uri"].as_str().unwrap();
    assert!(!mat_uri.contains("hidden_mat_title"));
    let mat_ast = store.get_asset(mat_uri).unwrap().unwrap();
    assert!(!mat_ast.title.contains("hidden_mat_title"));
    assert!(!mat_ast.remote_prefix.contains("hidden_mat_title"));
    assert!(!mat_ast.descriptor.virtual_path.contains("hidden_vp"));
    assert!(!mat_ast.tags.join(",").contains("hidden_mat_tag"));
    let tl_events = store
        .list_timeline(None, 20, &kernel_core::scope::ScopeFilter::All)
        .unwrap();
    assert!(
        !serde_json::to_string(&tl_events)
            .unwrap()
            .contains("hidden_mat_title"),
        "daily timeline event must not leak private materialize title"
    );
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "materialize",
            "title": format!("Leak {}1234567890abcdef1234567890abcdef1234", "ghp_"),
            "sql": "SELECT 1 AS x"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // 6. Warm cached read repairs missing managed blob AND self-heals a corrupted staged cache copy!
    let (st, get_v1) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "get", "target": "data://ws/enc-ws/up_idemp", "version": "v1" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let v1_staged_path = std::path::PathBuf::from(get_v1["local_path"].as_str().unwrap());
    let up_v1_blob_hash = up_ast_v2.provenance["versions"][0]["local_blob_sha256"]
        .as_str()
        .unwrap()
        .to_string();
    let up_v1_blob_path = store.managed_blob_path(&up_v1_blob_hash);
    fs::remove_file(&up_v1_blob_path).unwrap();
    assert!(!up_v1_blob_path.is_file() && v1_staged_path.is_file());
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "get", "target": "data://ws/enc-ws/up_idemp", "version": "v1" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        up_v1_blob_path.is_file(),
        "warm cached read must repopulate missing managed blob"
    );
    // Corrupt staged file -> next read removes bad staged file and re-stages intact PAR1
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&v1_staged_path, fs::Permissions::from_mode(0o644)).unwrap();
    }
    fs::write(&v1_staged_path, b"corrupted_staged").unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "get", "target": "data://ws/enc-ws/up_idemp", "version": "v1" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(fs::read(&v1_staged_path).unwrap().starts_with(b"PAR1"));

    // 6b. Truncated/corrupted local managed blob: `data get` detects BLAKE3 mismatch, removes the damaged
    //     local blob, and recovers intact PAR1 from remote Data Plane (or fails closed when no remote exists)!
    let intact_v1_bytes = fs::read(&up_v1_blob_path).unwrap();
    let _ = fs::remove_file(&v1_staged_path);
    fs::write(&up_v1_blob_path, &intact_v1_bytes[..16]).unwrap();
    let (st, get_healed) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "get", "target": "data://ws/enc-ws/up_idemp", "version": "v1" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "managed blob remote self-heal failed: {}", get_healed);
    assert_eq!(fs::read(&v1_staged_path).unwrap(), intact_v1_bytes);
    assert_eq!(fs::read(&up_v1_blob_path).unwrap(), intact_v1_bytes);

    // 6c. Downloaded `hydrated_cache` hit integrity: withhold managed blob and truncate the isolated
    //     staged/cache file to half length -> next `data get` MUST evict damaged cache hit, re-fetch
    //     from remote Data Plane, and return intact full bytes + regenerate managed blob!
    fs::remove_file(&up_v1_blob_path).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&v1_staged_path, fs::Permissions::from_mode(0o644)).unwrap();
    }
    fs::write(&v1_staged_path, &intact_v1_bytes[..intact_v1_bytes.len() / 2]).unwrap();
    let (st, get_cache_healed) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "get", "target": "data://ws/enc-ws/up_idemp", "version": "v1" })),
        &[],
    )
    .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "corrupted hydrated_cache hit self-heal failed: {}",
        get_cache_healed
    );
    assert_eq!(fs::read(&v1_staged_path).unwrap(), intact_v1_bytes);
    assert_eq!(fs::read(&up_v1_blob_path).unwrap(), intact_v1_bytes);

    // 6d. Local-only artifact (Data Plane disabled -> no remote copy) with modified managed blob
    //     (e.g. valid parseable JSON with trailing newline) -> `data get` MUST fail closed (HTTP 400)
    //     AND preserve the user's last local copy untouched on disk!
    let saved_dp_cfg = store.live_config();
    let mut local_only_cfg = saved_dp_cfg.clone();
    local_only_cfg.data_plane.mode = "local".into();
    local_only_cfg.save(home.path()).unwrap();
    let (st, put_local_only) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://ws/enc-ws/local_only_corrupt",
            "format": "json-doc",
            "content": "{\"safe\":true}"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "local_only_corrupt put failed: {}", put_local_only);
    let local_only_ast = store
        .get_asset("data://ws/enc-ws/local_only_corrupt")
        .unwrap()
        .unwrap();
    let local_only_blob = store.managed_blob_path(&local_only_ast.local_blob_sha256);
    fs::write(&local_only_blob, b"{\"safe\":true}\n").unwrap();
    let (st, corrupt_get_err) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "get", "target": "data://ws/enc-ws/local_only_corrupt" })),
        &[],
    )
    .await;
    assert_eq!(
        st,
        StatusCode::BAD_REQUEST,
        "corrupted local-only blob must fail closed: {}",
        corrupt_get_err
    );
    assert!(
        local_only_blob.is_file(),
        "failed read MUST NOT delete the only remaining local managed blob"
    );
    assert_eq!(fs::read(&local_only_blob).unwrap(), b"{\"safe\":true}\n");
    saved_dp_cfg.save(home.path()).unwrap();

    // 7. Version-specific `asset access --subpath` without `--materialize`:
    //    missing v1 local files returns `local_path: null` (NEVER v2's path!), unknown `v99` returns 400!
    fs::remove_file(&up_v1_blob_path).unwrap();
    fs::remove_file(&v1_staged_path).unwrap();
    let (st, acc_v1_miss) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "uri": "data://ws/enc-ws/up_idemp",
            "subpath": "v1",
            "materialize": false
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "access missing v1 failed: {}", acc_v1_miss);
    assert!(
        acc_v1_miss["local_path"].is_null(),
        "missing v1 must not fall back to v2 local path: {}",
        acc_v1_miss
    );

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "uri": "data://ws/enc-ws/up_idemp",
            "subpath": "v99",
            "materialize": false
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn high_roi_view_ws_gate_disable_red_flip_ratchet_and_l3_table_cache_hit() {
    use kernel_daemon::asset_store::load_crystallized_table_snapshot;
    use kernel_daemon::data_plane::{sync_data_plane, DataPlaneSyncRequest};
    use kernel_store::tables_db::ColumnDef;

    let home = tempdir().unwrap();
    let dp_dir = tempdir().unwrap();
    fs::write(
        home.path().join("config.toml"),
        format!(
            "[mounts.m_fs]\nbackend = \"fs\"\n\n[data_plane]\nmode = \"opendal\"\nmount_name = \"m_fs\"\nroot = {:?}\nsync_tables = true\nencrypt_tables = false\n",
            dp_dir.path().to_string_lossy()
        ),
    )
    .unwrap();

    let store = Arc::new(Store::open(home.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    // 1. Active `@ws/*` view MUST be enforced by `data put-batch` pre-commit gate!
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "create", "slug": "gate-ws", "title": "Gate WS" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let csv_ok = "k,v\na,10\nb,20\n";
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/metrics",
            "workstream": "gate-ws",
            "format": "csv",
            "content": csv_ok
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let ws_view_spec = json!({
        "schema_v": 1,
        "mount": "ws",
        "title": "WS Metrics Board",
        "inputs": { "m": "@ws/metrics" },
        "queries": {
            "main": {
                "sql": "SELECT k, v FROM m",
                "assertions": [
                    { "id": "min_two", "label": "At least 2 rows", "severity": "error", "rule": { "type": "min_rows", "value": 2 } }
                ]
            }
        },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    });
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/metrics_board",
            "workstream": "gate-ws",
            "content": ws_view_spec.to_string()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Also verify legacy `view://ws/<slug>/<name>` records lacking `provenance.workstream_slug`
    // fall back to parsing `<slug>` from the URI during `view check` / pre-commit gate!
    store
        .commit_ops(
            kernel_core::ops::ActorRef::default(),
            Some("personal"),
            vec![kernel_core::ops::OpPayload::RecipeUpsert {
                id: "rcp_legacy_ws_fallback".into(),
                uri: "view://ws/gate-ws/legacy_board".into(),
                title: "Legacy WS Board".into(),
                description: String::new(),
                tier: "view_v1".into(),
                version: 1,
                body: ws_view_spec.to_string(),
                input_assets: vec!["data://ws/gate-ws/metrics".into()],
                output_asset: String::new(),
                assertions: json!([]),
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: "2026-02-12T00:00:00Z".into(),
            }],
        )
        .unwrap();
    let (st, leg_chk) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "check", "target": "view://ws/gate-ws/legacy_board" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "legacy ws view fallback check failed: {}", leg_chk);

    // Pushing 1 row to `@ws/metrics` breaks `@ws/metrics_board`'s `min_rows: 2` assertion -> MUST return 422!
    let (st, gate_err) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/metrics",
            "workstream": "gate-ws",
            "format": "csv",
            "content": "k,v\na,10\n"
        })),
        &[],
    )
    .await;
    assert_eq!(
        st,
        StatusCode::UNPROCESSABLE_ENTITY,
        "@ws/* view must block breaking data put: {}",
        gate_err
    );

    // 2. Disabled view MUST preserve assertion ratchet on subsequent `view put`!
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "disable", "target": "@ws/metrics_board", "workstream": "gate-ws" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let weakened_spec = json!({
        "schema_v": 1,
        "mount": "ws",
        "title": "WS Metrics Board",
        "inputs": { "m": "@ws/metrics" },
        "queries": {
            "main": {
                "sql": "SELECT k, v FROM m WHERE k = 'a'",
                "assertions": []
            }
        },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    });
    let (st, ratchet_err) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/metrics_board",
            "workstream": "gate-ws",
            "content": weakened_spec.to_string()
        })),
        &[],
    )
    .await;
    assert_eq!(
        st,
        StatusCode::UNPROCESSABLE_ENTITY,
        "disabled view must still enforce assertion ratchet: {}",
        ratchet_err
    );
    assert!(
        ratchet_err.to_string().contains("ASSERTION_RATCHET_BLOCKED"),
        "expected ASSERTION_RATCHET_BLOCKED: {}",
        ratchet_err
    );

    // Re-enable, disable the underlying dataset so the view becomes red,
    // and verify `view disable` is REJECTED with 422 VIEW_CURRENTLY_FAILING (Red-Flip Ban)!
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "enable", "target": "@ws/metrics_board", "workstream": "gate-ws" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "disable", "uri": "data://ws/gate-ws/metrics" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, dis_red) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "disable", "target": "@ws/metrics_board", "workstream": "gate-ws" })),
        &[],
    )
    .await;
    assert_eq!(
        st,
        StatusCode::UNPROCESSABLE_ENTITY,
        "failing red view must reject disable from CLI: {}",
        dis_red
    );
    assert_eq!(dis_red["code"], "VIEW_CURRENTLY_FAILING");

    // 3. load_crystallized_table_snapshot caches compressed bytes matching compressed BLAKE3 etag ->
    //    2nd hydrate after dropping local table & removing remote object MUST hit L3 hydrated cache!
    store
        .tables_db()
        .create_table(
            "cache_hit_tbl",
            &[
                ColumnDef { name: "id".into(), col_type: "INTEGER".into() },
                ColumnDef { name: "lbl".into(), col_type: "TEXT".into() },
            ],
        )
        .unwrap();
    let mut row = serde_json::Map::new();
    row.insert("id".into(), json!(42));
    row.insert("lbl".into(), json!("cached_ok"));
    store.tables_db().upsert_rows("cache_hit_tbl", &[row]).unwrap();
    let rep = sync_data_plane(
        &store,
        DataPlaneSyncRequest {
            sync_transcripts: Some(false),
            sync_tables: Some(true),
            sync_todo_images: Some(false),
            rekey: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(rep.tables_pushed, 1);
    let tbl_ast = store
        .get_asset("table://crystallized/cache_hit_tbl")
        .unwrap()
        .unwrap();

    // Drop local table -> 1st load hydrates from Data Plane and populates L3 cache with compressed bytes
    {
        let conn = rusqlite::Connection::open(store.tables_db().path()).unwrap();
        conn.execute("DROP TABLE cache_hit_tbl", []).unwrap();
    }
    let snap1 = load_crystallized_table_snapshot(&state, &tbl_ast).await.unwrap();
    assert_eq!(snap1["rows"][0]["lbl"], "cached_ok");

    // Drop local table AND delete remote object from dp_dir -> 2nd load MUST succeed purely from L3 cache hit!
    {
        let conn = rusqlite::Connection::open(store.tables_db().path()).unwrap();
        conn.execute("DROP TABLE cache_hit_tbl", []).unwrap();
    }
    let remote_snap_key = tbl_ast.provenance["table_snapshot_key"].as_str().unwrap();
    fs::remove_file(dp_dir.path().join(remote_snap_key)).unwrap();
    let snap2 = load_crystallized_table_snapshot(&state, &tbl_ast).await.unwrap();
    assert_eq!(snap2["rows"][0]["lbl"], "cached_ok");

    // 4. `data put --pk` merge ingestion failure (e.g. > max rows or schema error) returns HTTP 400 instead of panicking!
    let (st_put1, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/pk_err_tbl",
            "workstream": "gate-ws",
            "format": "json",
            "pk": ["id"],
            "content": "[{\"id\":1,\"val\":10}]"
        })),
        &[],
    )
    .await;
    assert_eq!(st_put1, StatusCode::OK);

    // Send incompatible nested-object/mixed-type PK merge payload that fails Parquet Arrow schema inference
    let (st_put_bad, bad_body) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/pk_err_tbl",
            "workstream": "gate-ws",
            "format": "json",
            "pk": ["id"],
            "content": "[{\"id\":2,\"val\":{\"nested\":\"incompatible\"}}]"
        })),
        &[],
    )
    .await;
    assert_eq!(
        st_put_bad,
        StatusCode::BAD_REQUEST,
        "incompatible --pk merge must return 400 Bad Request, got: {bad_body}"
    );
    assert!(!bad_body["error"].as_str().unwrap_or("").is_empty());

    // 5. load_crystallized_table_snapshot must NEVER overwrite a table concurrently created
    //    locally while the remote Data Plane fetch was in-flight!
    {
        use kernel_core::config::{CredentialsFile, MountConfig, MountCredentials};
        use kernel_core::models::{now_utc_rfc3339, AssetDescriptor};
        use kernel_core::ops::{ActorRef, OpPayload};
        use kernel_store::tables_db::ColumnDef;
        use serde_json::Map;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let race_dir = tempfile::tempdir().unwrap();
        let race_store = Arc::new(Store::open(race_dir.path()).unwrap());
        let remote_snap = json!({
            "table_name": "race_hydrate_tbl",
            "columns": [
                { "name": "id", "col_type": "INTEGER" },
                { "name": "lbl", "col_type": "TEXT" }
            ],
            "rows": [{ "id": 1, "lbl": "remote_stale" }]
        });
        let zst_bytes =
            zstd::encode_all(serde_json::to_vec(&remote_snap).unwrap().as_slice(), 3).unwrap();
        let remote_hash = blake3::hash(&zst_bytes).to_hex().to_string();
        let remote_key = format!("tables/race_hydrate_tbl/{}.json.zst", remote_hash);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv_store = Arc::clone(&race_store);
        let srv_body = zst_bytes.clone();
        let srv = tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = vec![0u8; 4096];
                let _ = sock.read(&mut buf).await;
                // Concurrent local create/insert happens while remote fetch is in-flight!
                srv_store
                    .tables_db()
                    .create_table(
                        "race_hydrate_tbl",
                        &[
                            ColumnDef { name: "id".into(), col_type: "INTEGER".into() },
                            ColumnDef { name: "lbl".into(), col_type: "TEXT".into() },
                        ],
                    )
                    .unwrap();
                let mut row = Map::new();
                row.insert("id".into(), json!(1));
                row.insert("lbl".into(), json!("local_winner"));
                srv_store
                    .tables_db()
                    .upsert_rows("race_hydrate_tbl", &[row])
                    .unwrap();
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: \"rh\"\r\nConnection: close\r\n\r\n",
                    srv_body.len()
                );
                let _ = sock.write_all(hdr.as_bytes()).await;
                let _ = sock.write_all(&srv_body).await;
                let _ = sock.shutdown().await;
            }
        });

        let mut cfg = kernel_core::config::Config::default();
        cfg.mounts.insert(
            "race_s3".into(),
            MountConfig {
                backend: "s3".into(),
                bucket: "race-bkt".into(),
                region: "us-east-1".into(),
                endpoint: format!("http://{}", addr),
                access_mode: "read_write".into(),
                ..MountConfig::default()
            },
        );
        cfg.data_plane.mode = "opendal".into();
        cfg.data_plane.mount_name = "race_s3".into();
        cfg.save(race_dir.path()).unwrap();
        let mut creds = CredentialsFile::default();
        creds.mounts.insert(
            "race_s3".into(),
            MountCredentials {
                access_key_id: "AKIAEXAMPLE".into(),
                secret_access_key: "SECRETEXAMPLE".into(),
                region: "us-east-1".into(),
                endpoint: format!("http://{}", addr),
            },
        );
        creds.save_secure(race_dir.path()).unwrap();

        race_store
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::AssetUpsert {
                    id: "ast_race_hyd".into(),
                    uri: "table://crystallized/race_hydrate_tbl".into(),
                    title: "race_hydrate_tbl".into(),
                    description: String::new(),
                    kind: "crystallized_table".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "race_s3".into(),
                    remote_prefix: remote_key.clone(),
                    local_blob_sha256: String::new(),
                    mime_type: "application/json".into(),
                    byte_size: zst_bytes.len() as i64,
                    object_count: 1,
                    etag: remote_hash.clone(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({
                        "table_name": "race_hydrate_tbl",
                        "table_snapshot_key": remote_key,
                        "table_snapshot_blake3": remote_hash,
                        "table_snapshot_encrypted": false
                    }),
                    verification_status: "verified".into(),
                    timestamp: now_utc_rfc3339(),
                }],
            )
            .unwrap();

        let race_state = AppState::new(Arc::clone(&race_store), 0).unwrap();
        let race_ast = race_store
            .get_asset("table://crystallized/race_hydrate_tbl")
            .unwrap()
            .unwrap();
        let snap = load_crystallized_table_snapshot(&race_state, &race_ast)
            .await
            .unwrap();
        srv.abort();
        assert_eq!(snap["rows"][0]["lbl"], "local_winner");
        let q = race_store
            .tables_db()
            .query_readonly("SELECT lbl FROM race_hydrate_tbl", 5)
            .unwrap();
        assert_eq!(q.rows[0]["lbl"], "local_winner");
    }
}

#[tokio::test]
async fn data_pk_guards_view_put_lock_and_io_500_propagation() {
    let home = tempdir().unwrap();
    let store = Arc::new(Store::open(home.path()).unwrap());
    let state = AppState::new(Arc::clone(&store), 0).unwrap();
    let app = build_router(state.clone(), false);

    // 1. data put colliding with a registered CSV asset allocates distinct catalog table name
    let ext_csv = home.path().join("shared_ops_svc_rollout.csv");
    fs::write(&ext_csv, "svc,val\nfrom_csv,10\n").unwrap();
    let (st_reg, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({
            "source_url": format!("file://{}", ext_csv.display()),
            "title": "shared_ops_svc_rollout"
        })),
        &[],
    )
    .await;
    assert_eq!(st_reg, StatusCode::OK);

    let (st_put_col, put_col) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/svc_rollout",
            "format": "csv",
            "content": "svc,val\nfrom_data_put,42\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st_put_col, StatusCode::OK);
    assert_eq!(put_col["sql_table"], "shared_ops_svc_rollout_2");
    assert_eq!(
        put_col["access_recipe"],
        "SELECT * FROM shared_ops_svc_rollout_2 LIMIT 50"
    );
    let (st_q_col, q_col) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "query_sql", "sql": put_col["access_recipe"] })),
        &[],
    )
    .await;
    assert_eq!(st_q_col, StatusCode::OK);
    assert_eq!(q_col["rows"][0]["svc"], "from_data_put");

    // 2. Existing Parquet with NULL PK or duplicate PK MUST fail closed on subsequent `--pk` merge
    let (st_dup, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/dup_pk_tbl",
            "format": "csv",
            "content": "service,p99_ms\napi,10.0\napi,20.0\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st_dup, StatusCode::OK);
    let (st_dup_merge, dup_err) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/dup_pk_tbl",
            "format": "csv",
            "pk": ["service"],
            "content": "service,p99_ms\napi,30.0\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st_dup_merge, StatusCode::BAD_REQUEST, "dup PK must reject: {dup_err}");
    assert!(dup_err["error"].as_str().unwrap().contains("duplicate --pk key"));

    let (st_null, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/null_pk_tbl",
            "format": "jsonl",
            "content": "{\"service\":\"api\",\"p99_ms\":10.0}\n{\"service\":null,\"p99_ms\":20.0}\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st_null, StatusCode::OK);
    let (st_null_merge, null_err) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/null_pk_tbl",
            "format": "jsonl",
            "pk": ["service"],
            "content": "{\"service\":\"api\",\"p99_ms\":30.0}\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st_null_merge, StatusCode::BAD_REQUEST, "null PK must reject: {null_err}");
    assert!(null_err["error"].as_str().unwrap().contains("non-null --pk column"));

    // 3. `--pk` rejects incoming nested JSONL values AND existing nested Parquet columns
    let (st_inc_nest, inc_nest_err) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/nested_inc_tbl",
            "format": "jsonl",
            "pk": ["service"],
            "content": "{\"service\":\"api\",\"tags\":[\"a\",\"b\"]}\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st_inc_nest, StatusCode::BAD_REQUEST);
    assert!(inc_nest_err["error"].as_str().unwrap().contains("only supports scalar columns"));

    let (st_ex_nest, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/nested_existing_tbl",
            "format": "jsonl",
            "content": "{\"service\":\"api\",\"tags\":[\"a\",\"b\"]}\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st_ex_nest, StatusCode::OK);
    let (st_ex_nest_pk, ex_nest_err) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/nested_existing_tbl",
            "format": "jsonl",
            "pk": ["service"],
            "content": "{\"service\":\"api\"}\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st_ex_nest_pk, StatusCode::BAD_REQUEST);
    assert!(ex_nest_err["error"].as_str().unwrap().contains("only supports scalar columns"));

    // Scalar column type mismatch during merged JSONL -> Parquet re-ingest returns 400 cleanly
    let (st_type_a, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/type_conflict_pk",
            "format": "jsonl",
            "pk": ["service"],
            "content": "{\"service\":\"api\",\"val\":10}\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st_type_a, StatusCode::OK);
    let (st_type_b, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/type_conflict_pk",
            "format": "jsonl",
            "pk": ["service"],
            "content": "{\"service\":\"edge\",\"val\":\"not_a_number\"}\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st_type_b, StatusCode::BAD_REQUEST);

    // 4. `view put` serializes on `state.data_put_lock` so it waits for an in-flight data write
    let view_spec_str = json!({
        "schema_v": 1,
        "mount": "nav",
        "category": "Operations/Reliability",
        "title": "Rollout View",
        "inputs": { "r": "data://shared/ops/svc_rollout" },
        "queries": { "main": { "sql": "SELECT svc, val FROM r" } },
        "blocks": [
            { "id": "b1", "type": "chart", "query": "main", "chart_type": "bar", "x_field": "svc", "y_field": "val" }
        ]
    })
    .to_string();
    let hold_guard = state.data_put_lock.lock().await;
    let view_app = app.clone();
    let view_task = tokio::spawn(async move {
        call_json(
            &view_app,
            Method::POST,
            "/api/v1/views/manage",
            Some(json!({
                "action": "put",
                "target": "@shared/ops/rollout_view",
                "content": view_spec_str
            })),
            &[],
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    assert!(!view_task.is_finished(), "view put MUST wait while data_put_lock is held");
    drop(hold_guard);
    let (st_vp, vp_v) = view_task.await.unwrap();
    assert_eq!(st_vp, StatusCode::OK, "view put failed after lock release: {vp_v}");

    // 5. Managed blob IO failure & Control Plane WAL commit failure MUST return 500 (never panic!)
    let blobs_dir = store.data_store_dir().join("blobs");
    let blobs_backup = home.path().join("blobs_backup");
    fs::rename(&blobs_dir, &blobs_backup).unwrap();
    fs::write(&blobs_dir, b"file-blocks-blobs-dir").unwrap();
    let (st_blob_err, blob_err_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/io_fail_blob",
            "format": "csv",
            "content": "service,p99_ms\napi,12.0\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st_blob_err, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(blob_err_v["error"].as_str().unwrap().contains("write managed blob failed"));
    fs::remove_file(&blobs_dir).unwrap();
    fs::rename(&blobs_backup, &blobs_dir).unwrap();

    let wal_path = store.store_dir().join("ops").join("current.wal");
    let _ = fs::remove_file(&wal_path);
    fs::create_dir_all(&wal_path).unwrap();
    let (st_wal_err, wal_err_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/io_fail_wal",
            "format": "csv",
            "content": "service,p99_ms\napi,12.0\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st_wal_err, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(wal_err_v["error"].as_str().unwrap().contains("commit data put ops failed"));
}
