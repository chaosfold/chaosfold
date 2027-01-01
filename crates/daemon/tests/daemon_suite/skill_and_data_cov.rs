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

#[tokio::test]
async fn skill_detach_host_refuses_unbundled_preserves_divergent_and_protects_dirty_cache() {
    let home = tempdir().unwrap();
    let store = Arc::new(Store::open(home.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = kernel_daemon::router::build_router(state, false);

    let ws_cwd = home.path().join("workspace-detach-safety");
    let claude_unbundled = ws_cwd.join(".claude/skills/doc-bundle");
    fs::create_dir_all(&claude_unbundled).unwrap();
    fs::write(claude_unbundled.join("SKILL.md"), "# Doc Bundle\n").unwrap();
    fs::write(claude_unbundled.join("spec.pdf"), b"%PDF-1.7 keep me").unwrap();

    // 1. `--detach-host` on a host dir containing an unbundled binary file MUST fail with 409
    //    and leave every file on disk untouched.
    let (st, err_body) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "save",
            "path": claude_unbundled.to_string_lossy(),
            "slug": "doc-bundle",
            "detach_host": true
        })),
        &[(kernel_core::protocol::HEADER_CWD, &ws_cwd.to_string_lossy())],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert!(err_body["error"].as_str().unwrap().contains("spec.pdf"));
    assert!(claude_unbundled.join("spec.pdf").is_file());
    assert!(claude_unbundled.join("SKILL.md").is_file());

    // 2. Saving without `--detach-host` succeeds, leaves host dir intact, and returns `skipped_files`
    let (st, ok_body) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "save",
            "path": claude_unbundled.to_string_lossy(),
            "slug": "doc-bundle"
        })),
        &[(kernel_core::protocol::HEADER_CWD, &ws_cwd.to_string_lossy())],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(ok_body["skipped_files"].is_array());
    assert!(claude_unbundled.join("spec.pdf").is_file());

    // 3. Verified source host dir detaches cleanly while a divergent same-slug host copy is preserved
    let claude_clean = ws_cwd.join(".claude/skills/dual-host");
    let codex_divergent = ws_cwd.join(".codex/skills/dual-host");
    fs::create_dir_all(&claude_clean).unwrap();
    fs::create_dir_all(&codex_divergent).unwrap();
    fs::write(claude_clean.join("SKILL.md"), "# Canonical Dual Host\n").unwrap();
    fs::write(codex_divergent.join("SKILL.md"), "# Divergent Local Codex Copy\n").unwrap();
    let (st, det) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "save",
            "path": claude_clean.to_string_lossy(),
            "slug": "dual-host",
            "detach_host": true
        })),
        &[(kernel_core::protocol::HEADER_CWD, &ws_cwd.to_string_lossy())],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(!claude_clean.exists(), "verified source copy should detach");
    assert!(
        codex_divergent.join("SKILL.md").is_file(),
        "divergent same-slug host copy must never be deleted"
    );
    assert_eq!(det["detached_host_paths"].as_array().unwrap().len(), 1);
    assert_eq!(det["skipped_host_detaches"].as_array().unwrap().len(), 1);
    assert!(det["host_pollution_warning"].is_string());

    // 4. Local edits inside materialized cache must not be wiped when stored version advances
    let (st, used) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "use", "target": "dual-host" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let local_dir = std::path::PathBuf::from(used["local_dir"].as_str().unwrap());
    fs::write(local_dir.join("SKILL.md"), "# Unpushed Cache Edit\n").unwrap();

    let ext_v2 = home.path().join("ext-v2");
    fs::create_dir_all(&ext_v2).unwrap();
    fs::write(ext_v2.join("SKILL.md"), "# Remote V2\n").unwrap();
    let (st, pushed) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "push",
            "target": "dual-host",
            "path": ext_v2.to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(pushed["pushed"], true);
    assert!(
        !ext_v2.join(kernel_core::skill_bundle::BUNDLE_MANIFEST_FILE).exists(),
        "push --path outside skills cache must not drop manifest files into user dirs"
    );

    let (st, conflict) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "use", "target": "dual-host" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert!(conflict["error"].as_str().unwrap().contains("unpushed")
        || conflict["error"].as_str().unwrap().contains("modified"));
    assert_eq!(
        fs::read_to_string(local_dir.join("SKILL.md")).unwrap(),
        "# Unpushed Cache Edit\n"
    );

    // 5. Dirty cache preflight on `save --detach-host` MUST fail BEFORE committing to Store!
    let preflight_host = ws_cwd.join(".claude/skills/dual-host");
    fs::create_dir_all(&preflight_host).unwrap();
    fs::write(preflight_host.join("SKILL.md"), "# Attempted V3 Over Dirty Cache\n").unwrap();
    let before_asset = store.get_asset("skill://workspace/dual-host").unwrap().unwrap();
    let (st, pre_err) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "save",
            "path": preflight_host.to_string_lossy(),
            "slug": "dual-host",
            "detach_host": true
        })),
        &[(kernel_core::protocol::HEADER_CWD, &ws_cwd.to_string_lossy())],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert!(pre_err["error"].as_str().unwrap().contains("modified"));
    let after_asset = store.get_asset("skill://workspace/dual-host").unwrap().unwrap();
    assert_eq!(
        after_asset.revision, before_asset.revision,
        "preflight dirty-cache 409 must occur BEFORE committing AssetUpsert to Store"
    );
    assert_eq!(
        after_asset.source_url, "./skills/dual-host",
        "managed inline skill metadata must store portable relative path, never absolute host paths"
    );
    assert!(preflight_host.join("SKILL.md").is_file());

    // 6. No-op `skill push` refreshes a stale cache manifest without deadlock!
    fs::write(local_dir.join("SKILL.md"), "# Remote V2\n").unwrap();
    let (st, noop_push) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "push", "target": "dual-host" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(noop_push["pushed"], false);
    let (st, ok_use) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "use", "target": "dual-host" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ok_use["cache_hit"], true);

    // 7. First-time save directly from unmanifested ~/.chaosfold/cache/skills/<slug> with
    //    `--detach-host` succeeds (200 OK) and detaches matching host copy.
    let fresh_cache_dir = store.cache_dir().join("skills/authored-cache");
    fs::create_dir_all(&fresh_cache_dir).unwrap();
    fs::write(fresh_cache_dir.join("SKILL.md"), "# Authored In Cache\n").unwrap();
    let fresh_host_copy = ws_cwd.join(".claude/skills/authored-cache");
    fs::create_dir_all(&fresh_host_copy).unwrap();
    fs::write(fresh_host_copy.join("SKILL.md"), "# Authored In Cache\n").unwrap();
    let (st, save_fresh) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "save",
            "path": fresh_cache_dir.to_string_lossy(),
            "detach_host": true
        })),
        &[(kernel_core::protocol::HEADER_CWD, &ws_cwd.to_string_lossy())],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "unexpected error: {save_fresh}");
    assert!(!fresh_host_copy.exists());
    assert!(fresh_cache_dir.join("SKILL.md").is_file());

    // 8. Disabling a skill commits under skill_fs_lock, purges cache, and blocks subsequent
    //    `skill use` and `asset access --materialize` with 409 Conflict.
    let (st, dis) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "disable", "target": "authored-cache", "reason": "retired" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dis["cache_purged"], true);
    assert!(!fresh_cache_dir.exists());
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "use", "target": "authored-cache" })),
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
            "uri": "skill://workspace/authored-cache",
            "materialize": true
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    // 9. Disabling a skill with unpushed local cache edits MUST preserve the dirty dir!
    let dirty_src = home.path().join("dirty-disable-src");
    fs::create_dir_all(&dirty_src).unwrap();
    fs::write(dirty_src.join("SKILL.md"), "# Saved V1\n").unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "save", "path": dirty_src.to_string_lossy(), "slug": "dirty-disable" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, used_dd) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "use", "target": "dirty-disable" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let dd_dir = std::path::PathBuf::from(used_dd["local_dir"].as_str().unwrap());
    fs::write(dd_dir.join("SKILL.md"), "# Unpushed Draft Kept Safe\n").unwrap();
    let (st, dis_dirty) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "disable", "target": "dirty-disable" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dis_dirty["cache_purged"], false);
    assert_eq!(
        fs::read_to_string(dd_dir.join("SKILL.md")).unwrap(),
        "# Unpushed Draft Kept Safe\n"
    );

    // 10. Stale materialized cache, malformed non-ASCII manifest, missing manifest, SKILL.md
    //     file path push, and skipped tracked file guards.
    let stale_src = home.path().join("stale-push-src");
    fs::create_dir_all(stale_src.join("scripts")).unwrap();
    fs::write(stale_src.join("SKILL.md"), "# Version A\n").unwrap();
    fs::write(stale_src.join("scripts/check.sh"), "#!/bin/sh\necho ok\n").unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "save", "path": stale_src.to_string_lossy(), "slug": "stale-push" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, used_sp) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "use", "target": "stale-push" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let sp_mat_dir = std::path::PathBuf::from(used_sp["local_dir"].as_str().unwrap());
    fs::write(stale_src.join("SKILL.md"), "# Version B Newer\n").unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "save", "path": stale_src.to_string_lossy(), "slug": "stale-push" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, stale_err) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "push", "target": "stale-push" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "stale push must be rejected: {stale_err}");
    assert!(stale_err["error"].as_str().unwrap().contains("stale"));

    // Non-ASCII malformed manifest (exact 64 bytes with byte 12 inside 'α') must return 409 without panic
    let bad_utf8_hash = "0123456789aαbcdef0123456789abcdef0123456789abcdef0123456789abcd";
    assert_eq!(bad_utf8_hash.len(), 64);
    assert!(!bad_utf8_hash.is_char_boundary(12));
    fs::write(
        sp_mat_dir.join(kernel_core::skill_bundle::BUNDLE_MANIFEST_FILE),
        format!(
            "{{\"uri\":\"skill://workspace/stale-push\",\"bundle_blake3\":\"{}\",\"file_count\":2}}",
            bad_utf8_hash
        ),
    )
    .unwrap();
    let (st, bad_m_err) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "push", "target": "stale-push" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "malformed manifest must be 409: {bad_m_err}");

    // Missing manifest on implicit cache push must return 409 instead of bypassing stale guard
    fs::remove_file(sp_mat_dir.join(kernel_core::skill_bundle::BUNDLE_MANIFEST_FILE)).unwrap();
    let (st, miss_m_err) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "push", "target": "stale-push" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "missing manifest must be 409: {miss_m_err}");

    // Multi-file skill rejects `--path <dir>/SKILL.md` so companion scripts cannot be silently dropped
    fs::write(stale_src.join("SKILL.md"), "# Version C Via Entry\n").unwrap();
    let (st, entry_reject) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "push",
            "target": "stale-push",
            "path": stale_src.join("SKILL.md").to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "multi-file SKILL.md push must be 400: {entry_reject}");

    // Single-file skill `--path <dir>/SKILL.md` collects ONLY SKILL.md (never unrelated sibling files)
    let single_src = home.path().join("single-file-skill");
    fs::create_dir_all(&single_src).unwrap();
    fs::write(single_src.join("SKILL.md"), "# Single V1\n").unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "save", "path": single_src.to_string_lossy(), "slug": "single-only" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let foreign_dir = home.path().join("foreign-entry-dir");
    fs::create_dir_all(&foreign_dir).unwrap();
    fs::write(foreign_dir.join("SKILL.md"), "# Single V2\n").unwrap();
    fs::write(foreign_dir.join("unrelated-notes.md"), "Do not sweep me\n").unwrap();
    let (st, single_push) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "push",
            "target": "single-only",
            "path": foreign_dir.join("SKILL.md").to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "single-file push failed: {single_push}");
    assert_eq!(single_push["file_count"], 1);

    // Pushing a single-file skill via `--path <cache>/SKILL.md` refreshes manifest and enforces ownership/stale checks
    let (st, used_single) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "use", "target": "single-only" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let single_cache_dir = std::path::PathBuf::from(used_single["local_dir"].as_str().unwrap());
    fs::write(single_cache_dir.join("SKILL.md"), "# Single V3 Cached\n").unwrap();
    let (st, push_cached_entry) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "push",
            "target": "single-only",
            "path": single_cache_dir.join("SKILL.md").to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "cached single-file push failed: {push_cached_entry}");
    // Manifest must have been refreshed so a follow-up implicit edit + push succeeds cleanly
    fs::write(single_cache_dir.join("SKILL.md"), "# Single V4 Followup\n").unwrap();
    let (st, push_followup) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "push", "target": "single-only" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "follow-up implicit push failed: {push_followup}");

    // File-only no-op push must NOT overwrite a distinct stale parent manifest when parent dir
    // contains extra obsolete files
    let prior_hash = push_cached_entry["bundle_blake3"].as_str().unwrap().to_string();
    let current_hash = push_followup["bundle_blake3"].as_str().unwrap().to_string();
    assert_ne!(prior_hash, current_hash);
    fs::write(
        single_cache_dir.join(kernel_core::skill_bundle::BUNDLE_MANIFEST_FILE),
        format!(
            "{{\"uri\":\"skill://workspace/single-only\",\"bundle_blake3\":\"{}\",\"file_count\":1}}",
            prior_hash
        ),
    )
    .unwrap();
    fs::write(single_cache_dir.join("obsolete.txt"), "stale companion\n").unwrap();
    let (st, noop_file_push) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "push",
            "target": "single-only",
            "path": single_cache_dir.join("SKILL.md").to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(noop_file_push["pushed"], false);
    assert_eq!(
        kernel_core::skill_bundle::read_skill_cache_manifest_hash(
            &single_cache_dir,
            "skill://workspace/single-only"
        )
        .unwrap(),
        prior_hash
    );
    fs::remove_file(single_cache_dir.join("obsolete.txt")).unwrap();
    // Restore current manifest after testing stale-file-noop preservation
    fs::write(
        single_cache_dir.join(kernel_core::skill_bundle::BUNDLE_MANIFEST_FILE),
        format!(
            "{{\"uri\":\"skill://workspace/single-only\",\"bundle_blake3\":\"{}\",\"file_count\":1}}",
            current_hash
        ),
    )
    .unwrap();

    // Symlinked single-file `--path .../SKILL.md` and trailing-slash dir symlink must be rejected
    #[cfg(unix)]
    {
        let sym_entry_dir = home.path().join("sym-entry-push");
        fs::create_dir_all(&sym_entry_dir).unwrap();
        let secret_target = home.path().join("unrelated-target.txt");
        fs::write(&secret_target, "# Do not publish\n").unwrap();
        std::os::unix::fs::symlink(&secret_target, sym_entry_dir.join("SKILL.md")).unwrap();
        let (st, sym_entry_err) = call_json(
            &app,
            Method::POST,
            "/api/v1/skills/manage",
            Some(json!({
                "action": "push",
                "target": "single-only",
                "path": sym_entry_dir.join("SKILL.md").to_string_lossy()
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::CONFLICT, "symlinked SKILL.md push must be 409: {sym_entry_err}");

        let real_dir_src = home.path().join("real-dir-target");
        fs::create_dir_all(&real_dir_src).unwrap();
        fs::write(real_dir_src.join("SKILL.md"), "# Symlink Dir\n").unwrap();
        let sym_dir_link = home.path().join("sym-dir-link");
        std::os::unix::fs::symlink(&real_dir_src, &sym_dir_link).unwrap();
        let (st, sym_dir_err) = call_json(
            &app,
            Method::POST,
            "/api/v1/skills/manage",
            Some(json!({
                "action": "push",
                "target": "single-only",
                "path": format!("{}/", sym_dir_link.display())
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::CONFLICT, "trailing-slash symlink dir must be 409: {sym_dir_err}");
    }

    // No-op push against another skill's cache dir (or its SKILL.md) MUST return 409 and never hijack its manifest
    let twin_src = home.path().join("single-twin-src");
    fs::create_dir_all(&twin_src).unwrap();
    fs::write(twin_src.join("SKILL.md"), "# Single V4 Followup\n").unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "save", "path": twin_src.to_string_lossy(), "slug": "single-twin" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, used_twin) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "use", "target": "single-twin" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let twin_dir = std::path::PathBuf::from(used_twin["local_dir"].as_str().unwrap());
    for bad_path in [twin_dir.clone(), twin_dir.join("SKILL.md")] {
        let (st, hijack_err) = call_json(
            &app,
            Method::POST,
            "/api/v1/skills/manage",
            Some(json!({
                "action": "push",
                "target": "single-only",
                "path": bad_path.to_string_lossy()
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::CONFLICT, "cross-skill push must be 409: {hijack_err}");
    }
    assert!(kernel_core::skill_bundle::is_owned_skill_cache_dir(
        &twin_dir,
        "skill://workspace/single-twin"
    ));

    // Symlinked subdirectory replacing tracked `scripts/` must be rejected on push
    #[cfg(unix)]
    {
        let sym_src = home.path().join("sym-scripts-src");
        fs::create_dir_all(&sym_src).unwrap();
        fs::write(sym_src.join("SKILL.md"), "# Version C Sym\n").unwrap();
        let real_scripts = home.path().join("external-scripts-target");
        fs::create_dir_all(&real_scripts).unwrap();
        fs::write(real_scripts.join("check.sh"), "#!/bin/sh\necho sym\n").unwrap();
        std::os::unix::fs::symlink(&real_scripts, sym_src.join("scripts")).unwrap();
        let (st, sym_err) = call_json(
            &app,
            Method::POST,
            "/api/v1/skills/manage",
            Some(json!({
                "action": "push",
                "target": "stale-push",
                "path": sym_src.to_string_lossy()
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "symlinked tracked subdir must be rejected: {sym_err}");
        assert!(sym_err["error"].as_str().unwrap().contains("scripts/check.sh"));
    }

    // Turning a previously tracked file into a binary file must reject push instead of silent drop
    fs::write(stale_src.join("scripts/check.sh"), [0x00, 0xff, 0x01]).unwrap();
    let (st, skip_err) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "push",
            "target": "stale-push",
            "path": stale_src.to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "skipped tracked file must be rejected: {skip_err}");
    assert!(skip_err["error"].as_str().unwrap().contains("scripts/check.sh"));

    // 11. Duplicate short slug across URIs emits canonical URI hints/access_recipe (in ANY save order)
    //     and rejects ambiguous short slugs!
    let col_a = home.path().join("col-a");
    let col_b = home.path().join("col-b");
    fs::create_dir_all(&col_a).unwrap();
    fs::create_dir_all(&col_b).unwrap();
    fs::write(col_a.join("SKILL.md"), "# Workspace Review\n").unwrap();
    fs::write(col_b.join("SKILL.md"), "# Team Review\n").unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "save", "path": col_a.to_string_lossy(), "uri": "skill://workspace/collide" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, saved_team) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "save", "path": col_b.to_string_lossy(), "uri": "skill://team/collide" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(saved_team["slug"], "collide");
    assert!(saved_team["next_hint"].as_str().unwrap().contains("skill://team/collide"));
    let ws_asset = store.get_asset("skill://workspace/collide").unwrap().unwrap();
    assert_eq!(
        ws_asset.descriptor.access_recipe,
        "chaosfold skill use skill://workspace/collide"
    );
    let (st, used_team) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "use", "target": "skill://team/collide" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(used_team["next_hint"].as_str().unwrap().contains("skill://team/collide"));
    let (st, ambig_err) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "use", "target": "collide" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert!(ambig_err["error"].as_str().unwrap().contains("ambiguous"));
    let (st, asset_ambig_err) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "disable", "uri": "collide" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert!(asset_ambig_err["error"].as_str().unwrap().contains("ambiguous"));

    // Saving a skill from a scratch dir with `detach_host: true` and 0 host exposures MUST
    // still materialize it into `~/.chaosfold/cache/skills/<slug>` matching CLI help contract.
    let scratch_skill = home.path().join("scratch-detach-skill");
    fs::create_dir_all(&scratch_skill).unwrap();
    fs::write(scratch_skill.join("SKILL.md"), "# Scratch Detach\n").unwrap();
    let (st, save_scratch) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "save",
            "path": scratch_skill.to_string_lossy(),
            "slug": "scratch-detach-zero-exp",
            "detach_host": true
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "scratch detach_host save failed: {save_scratch}");
    assert!(
        store
            .cache_dir()
            .join("skills/scratch-detach-zero-exp/SKILL.md")
            .is_file(),
        "detach_host: true must materialize local skill cache even with 0 host exposures"
    );
}
