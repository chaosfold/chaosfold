use http::{Method, StatusCode};
use kernel_core::ops::ActorRef;
use kernel_daemon::state::AppState;
use serde_json::json;
use crate::handlers_cov::call_json;

pub(crate) async fn run_skill_materialize_checks(
    app: &axum::Router,
    _dir: &tempfile::TempDir,
    state: &AppState,
    skill_tmp: &tempfile::TempDir,
    skill_a: &std::path::Path,
) {
    // Materialize local_fs non-skill file (both root & subpath) + managed asset + unsupported asset
    let local_dir_mat = skill_tmp.path().join("local-data-dir");
    std::fs::create_dir_all(&local_dir_mat).unwrap();
    std::fs::write(local_dir_mat.join("part.csv"), "k,v\n1,2\n").unwrap();
    let (_, reg_local_dir) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "register",
            "source_url": format!("file://{}", local_dir_mat.display())
        })),
        &[],
    )
    .await;
    let (st_mat_fs1, mat_fs1) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "asset_id": reg_local_dir["asset_id"],
            "materialize": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_mat_fs1, StatusCode::OK);
    assert_eq!(mat_fs1["materialized"], false);
    let (st_mat_fs2, mat_fs2) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "asset_id": reg_local_dir["asset_id"],
            "subpath": "part.csv",
            "materialize": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_mat_fs2, StatusCode::OK);
    assert!(mat_fs2["local_path"].as_str().unwrap().ends_with("part.csv"));
    let (st_nomat_fs2, nomat_fs2) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "asset_id": reg_local_dir["asset_id"],
            "subpath": "part.csv"
        })),
        &[],
    )
    .await;
    assert_eq!(st_nomat_fs2, StatusCode::OK);
    assert!(nomat_fs2["local_path"].as_str().unwrap().ends_with("part.csv"));

    let managed_blob_sha = state.store.write_managed_blob(b"blob").unwrap();
    state
        .store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![kernel_core::ops::OpPayload::AssetUpsert {
                id: "ast_managed_local".into(),
                uri: "asset://managed/local-blob".into(),
                title: "Managed Local".into(),
                description: String::new(),
                kind: "raw_blob".into(),
                storage_mode: "managed".into(),
                source_url: String::new(),
                mount_name: String::new(),
                remote_prefix: String::new(),
                local_blob_sha256: managed_blob_sha,
                mime_type: "text/plain".into(),
                byte_size: 4,
                object_count: 1,
                etag: String::new(),
                schema: json!({}),
                descriptor: kernel_core::models::AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: kernel_core::models::now_utc_rfc3339(),
            }],
        )
        .unwrap();
    let (st_nomat_managed, nomat_managed) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "asset_id": "ast_managed_local"
        })),
        &[],
    )
    .await;
    assert_eq!(st_nomat_managed, StatusCode::OK);
    assert!(std::path::Path::new(nomat_managed["local_path"].as_str().unwrap()).is_file());
    let (st_mat_managed, mat_managed) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "asset_id": "ast_managed_local",
            "materialize": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_mat_managed, StatusCode::OK);
    assert_eq!(mat_managed["materialized"], true);

    // Delete original skill_a directory to simulate cross-machine offline execution
    std::fs::remove_dir_all(&skill_a).unwrap();
    std::fs::remove_dir_all(&local_dir_mat).unwrap();

    // Missing non-inline local_fs asset with `materialize: true` -> 400
    let (st_mat_unreach, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "asset_id": reg_local_dir["asset_id"],
            "materialize": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_mat_unreach, StatusCode::BAD_REQUEST);

    // Non-local_fs HTTP asset without inline bundle with `materialize: true` -> 400
    let (_, reg_http_no_bundle) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "register",
            "source_url": "https://example.com/data.csv",
            "uri": "asset://http/no-bundle"
        })),
        &[],
    )
    .await;
    let (st_mat_http_err, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "uri": reg_http_no_bundle["uri"],
            "materialize": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_mat_http_err, StatusCode::BAD_REQUEST);

    // Inspect portable skill without `materialize`: `local_path` is null + `--materialize` hint
    let (st_acc_nomat, acc_nomat) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "uri": "skill://workspace/alpha-skill"
        })),
        &[],
    )
    .await;
    assert_eq!(st_acc_nomat, StatusCode::OK);
    assert!(acc_nomat["local_path"].is_null());
    assert!(acc_nomat["next_hint"].as_str().unwrap().contains("--materialize"));

    // Materialize portable skill bundle -> writes cache dir, cache_hit: false then true, 404 & 400 subpaths
    let (st_mat1, mat1) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "uri": "skill://workspace/alpha-skill",
            "materialize": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_mat1, StatusCode::OK);
    assert_eq!(mat1["materialized"], true);
    assert_eq!(mat1["cache_hit"], false);
    let mat_dir = std::path::PathBuf::from(mat1["local_dir"].as_str().unwrap());
    assert!(mat_dir.join("SKILL.md").is_file());
    assert!(mat_dir.join("scripts/run.sh").is_file());

    let (st_mat2, mat2) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "uri": "skill://workspace/alpha-skill",
            "materialize": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_mat2, StatusCode::OK);
    assert_eq!(mat2["cache_hit"], true);

    let (st_mat_404, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "uri": "skill://workspace/alpha-skill",
            "subpath": "scripts/missing.sh",
            "materialize": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_mat_404, StatusCode::NOT_FOUND);

    let (st_mat_400, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "uri": "skill://workspace/alpha-skill",
            "subpath": ".skill-bundle.json",
            "materialize": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_mat_400, StatusCode::BAD_REQUEST);

    // -------------------------------------------------------------------------
    // Cross-host in-place skill edit inside materialized cache + refresh/re-register + RoutesSkill
    // -------------------------------------------------------------------------
    let (_, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/skill.router.mem",
        Some(json!({
            "title": "Skill Router",
            "description": "Routes portable skills",
            "body": "Skill routing table.",
            "layer": "abstract",
            "scope_id": "project:org/acme-engine"
        })),
        &[],
    )
    .await;

    // Seed portable_rel_path + project scope + custom tags/aliases on alpha-skill, and link via describe
    let skill_src_v1 = skill_tmp.path().join("scoped-skill");
    std::fs::create_dir_all(skill_src_v1.join("scripts")).unwrap();
    std::fs::write(
        skill_src_v1.join("SKILL.md"),
        "---\nname: Scoped Skill\ndescription: Initial description\n---\n# Scoped Skill\n",
    )
    .unwrap();
    std::fs::write(skill_src_v1.join("scripts/job.sh"), "echo v1\n").unwrap();

    let (st_sc_reg, sc_reg) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "register",
            "source_url": format!("file://{}", skill_src_v1.display()),
            "inline_bundle": true,
            "scope_id": "project:org/acme-engine",
            "tags": ["skill", "acme-engine"],
            "aliases": ["scoped-skill", "incident-triage"],
            "link_memory_ids": ["skill.router.mem"]
        })),
        &[],
    )
    .await;
    assert_eq!(st_sc_reg, StatusCode::OK);
    let sc_uri = sc_reg["uri"].as_str().unwrap().to_string();
    assert_eq!(sc_uri, "skill://workspace/scoped-skill");

    // Verify bidirectional RoutesSkill: Memory.linked_skills AND Asset.linked_memories both populated!
    let (st_rm, router_mem_v) = call_json(&app, Method::GET, "/api/v1/memories/skill.router.mem", None, &[]).await;
    assert_eq!(st_rm, StatusCode::OK);
    assert!(router_mem_v["linked_skills"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v == "skill://workspace/scoped-skill"));

    let (_, sc_mat) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "uri": &sc_uri,
            "materialize": true
        })),
        &[],
    )
    .await;
    assert_eq!(sc_mat["linked_memories"][0]["key"], "skill.router.mem");
    let sc_cache_dir = std::path::PathBuf::from(sc_mat["local_dir"].as_str().unwrap());

    // Even while original `skill_src_v1` still exists (`source_missing == false`), editing `sc_cache_dir`
    // triggers `b.bundle_blake3 != prev_hash` so `refresh` picks up the modified cache copy!
    std::fs::write(sc_cache_dir.join("scripts/job.sh"), "echo v1.5\n").unwrap();
    let (st_both_ref, both_ref_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "refresh", "uri": &sc_uri })),
        &[],
    )
    .await;
    assert_eq!(st_both_ref, StatusCode::OK);
    assert_eq!(both_ref_v["source"], "materialized_cache");

    // Delete original source dir so we simulate editing on a remote Linux host
    std::fs::remove_dir_all(&skill_src_v1).unwrap();

    // Secret guard on materialized cache edit during `refresh` -> 422
    std::fs::write(
        sc_cache_dir.join("scripts/job.sh"),
        "echo AKIAIOSFODNN7EXAMPLE\n",
    )
    .unwrap();
    let (st_cache_sec, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "refresh", "uri": &sc_uri })),
        &[],
    )
    .await;
    assert_eq!(st_cache_sec, StatusCode::UNPROCESSABLE_ENTITY);

    // Clean in-place edit in `sc_cache_dir` (removing frontmatter description to test fallback + adding new script)
    std::fs::write(sc_cache_dir.join("SKILL.md"), "# Scoped Skill v2\n").unwrap();
    std::fs::write(sc_cache_dir.join("scripts/job.sh"), "echo v2\n").unwrap();
    std::fs::write(sc_cache_dir.join("scripts/extra.sh"), "echo extra\n").unwrap();

    let (st_cache_ref, cache_ref_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "refresh", "uri": &sc_uri })),
        &[],
    )
    .await;
    assert_eq!(st_cache_ref, StatusCode::OK);
    assert_eq!(cache_ref_v["source"], "materialized_cache");
    assert_eq!(cache_ref_v["asset"]["object_count"], 3);
    assert_eq!(cache_ref_v["asset"]["scope_id"], "project:org/acme-engine");
    assert_eq!(cache_ref_v["asset"]["description"], "Initial description");
    assert!(!cache_ref_v["asset"]["source_url"]
        .as_str()
        .unwrap()
        .contains("/cache/skills/"));

    // Updating description in SKILL.md frontmatter + re-registering directly from cache dir (without --uri or --scope!)
    // preserves `project:org/acme-engine` scope, custom tags, custom aliases, and updates `.skill-bundle.json` -> immediate `cache_hit: true`!
    // Also seed `portable_rel_path` first via a legacy-style skill in cache to cover `portable_rel_path` preservation.
    state
        .store
        .commit_ops(
            ActorRef::default(),
            Some("project:org/acme-engine"),
            vec![kernel_core::ops::OpPayload::AssetUpsert {
                id: cache_ref_v["asset"]["id"].as_str().unwrap().into(),
                uri: sc_uri.clone(),
                title: "Scoped Skill".into(),
                description: "Initial description".into(),
                kind: "skill".into(),
                storage_mode: "external".into(),
                source_url: "./skills/scoped-skill".into(),
                mount_name: "local_fs".into(),
                remote_prefix: "./skills/scoped-skill".into(),
                local_blob_sha256: String::new(),
                mime_type: "text/markdown".into(),
                byte_size: 10,
                object_count: 3,
                etag: String::new(),
                schema: json!({
                    "format": "skill_bundle",
                    "portable_rel_path": "./skills/scoped-skill",
                    "files": { "SKILL.md": "# Scoped Skill v2\n" }
                }),
                descriptor: serde_json::from_value(cache_ref_v["asset"]["descriptor"].clone()).unwrap(),
                current_version: "v1".into(),
                tags: vec!["skill".into(), "acme-engine".into()],
                derived_from: vec![],
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: kernel_core::models::now_utc_rfc3339(),
            }],
        )
        .unwrap();

    std::fs::write(
        sc_cache_dir.join("SKILL.md"),
        "---\nname: Scoped Skill v2.5\ndescription: Refreshed description v2.5\n---\n# Scoped Skill v2.5\n",
    )
    .unwrap();
    // S4_01 regression: stale v1 cache baseline MUST NOT overwrite v2 persisted skill via `asset refresh`!
    let (st_stale_ref, stale_ref_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "refresh", "uri": &sc_uri })),
        &[],
    )
    .await;
    assert_eq!(
        st_stale_ref,
        StatusCode::CONFLICT,
        "stale cache must be rejected with 409 Conflict: {stale_ref_v}"
    );

    // Re-materialize the persisted v2 bundle (clearing the stale dirty cache dir) to bring the
    // local cache baseline up to date, then edit locally and verify `asset refresh` succeeds while
    // preserving `portable_rel_path`.
    std::fs::remove_dir_all(&sc_cache_dir).unwrap();
    let (st_remat, remat_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "use", "target": &sc_uri, "scope": "all" })),
        &[],
    )
    .await;
    assert_eq!(st_remat, StatusCode::OK, "remat={remat_v}");
    std::fs::write(
        sc_cache_dir.join("SKILL.md"),
        "---\nname: Scoped Skill v2.5\ndescription: Refreshed description v2.5\n---\n# Scoped Skill v2.5\n",
    )
    .unwrap();
    let (st_ref_rel, ref_rel_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "refresh", "uri": &sc_uri })),
        &[],
    )
    .await;
    assert_eq!(st_ref_rel, StatusCode::OK, "ref_rel_v={ref_rel_v}");
    assert_eq!(
        ref_rel_v["asset"]["description"],
        "Refreshed description v2.5"
    );
    assert_eq!(
        ref_rel_v["asset"]["schema"]["portable_rel_path"],
        "./skills/scoped-skill"
    );

    // S4_01 regression: disabled skill MUST NOT be resurrected by `asset refresh`!
    let (st_dis, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "disable", "target": &sc_uri, "reason": "paused", "scope": "all" })),
        &[],
    )
    .await;
    assert_eq!(st_dis, StatusCode::OK);
    let (st_dis_ref, dis_ref_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "refresh", "uri": &sc_uri })),
        &[],
    )
    .await;
    assert_eq!(
        st_dis_ref,
        StatusCode::CONFLICT,
        "disabled skill refresh must fail with 409: {dis_ref_v}"
    );
    assert_eq!(
        state.store.get_asset(&sc_uri).unwrap().unwrap().verification_status,
        "disabled"
    );
    let (st_en, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "enable", "target": &sc_uri, "scope": "all" })),
        &[],
    )
    .await;
    assert_eq!(st_en, StatusCode::OK);
    let (st_remat_en, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "use", "target": &sc_uri, "scope": "all" })),
        &[],
    )
    .await;
    assert_eq!(st_remat_en, StatusCode::OK);

    std::fs::write(
        sc_cache_dir.join("SKILL.md"),
        "---\nname: Scoped Skill v3\ndescription: Updated description v3\n---\n# Scoped Skill v3\n",
    )
    .unwrap();
    let (st_rereg, rereg_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "register",
            "source_url": format!("file://{}", sc_cache_dir.display()),
            "inline_bundle": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_rereg, StatusCode::OK, "rereg_v={rereg_v}");
    assert_eq!(rereg_v["uri"], sc_uri);
    assert_eq!(
        rereg_v["schema"]["portable_rel_path"],
        "./skills/scoped-skill"
    );

    // Also test brand-new skill authored directly inside `<cache>/skills/brand-new-in-cache` + `describe` `link_memory_ids`
    let brand_new_cache = state.store.cache_dir().join("skills/brand-new-in-cache");
    std::fs::create_dir_all(&brand_new_cache).unwrap();
    std::fs::write(brand_new_cache.join("SKILL.md"), "# Brand New Cache Skill\n").unwrap();
    let (st_bn, bn_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "register",
            "source_url": format!("file://{}", brand_new_cache.display()),
            "inline_bundle": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_bn, StatusCode::OK);
    assert_eq!(bn_v["uri"], "skill://workspace/brand-new-in-cache");
    let bn_ast = state
        .store
        .get_asset("skill://workspace/brand-new-in-cache")
        .unwrap()
        .unwrap();
    assert_eq!(bn_ast.source_url, "./skills/brand-new-in-cache");

    let (st_desc_sk, desc_sk_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "describe",
            "uri": &sc_uri,
            "link_memory_ids": ["skill.router.mem"]
        })),
        &[],
    )
    .await;
    assert_eq!(st_desc_sk, StatusCode::OK);
    assert_eq!(desc_sk_v["asset"]["scope_id"], "project:org/acme-engine");
    assert_eq!(
        desc_sk_v["asset"]["tags"],
        json!(["skill", "acme-engine"])
    );
    assert_eq!(
        desc_sk_v["asset"]["descriptor"]["aliases"],
        json!(["scoped-skill", "incident-triage"])
    );

    // Subsequent `--materialize` after cache re-register is an immediate `cache_hit: true`!
    let (_, sc_mat_after) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "uri": &sc_uri,
            "materialize": true
        })),
        &[],
    )
    .await;
    assert_eq!(sc_mat_after["cache_hit"], true);
}

#[tokio::test]
async fn w2_r1_asset_refresh_skips_control_plane_probe_without_cache_dir() {
    use kernel_daemon::router::build_router;
    use kernel_store::Store;
    use std::sync::Arc;

    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    let src = dir.path().join("cp-skill-src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(
        src.join("SKILL.md"),
        "---\nname: cp-probe-guard\ndescription: Control plane skill\n---\n# CP Skill\n",
    )
    .unwrap();
    let (st_save, save_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "save",
            "path": src.display().to_string(),
            "slug": "cp-probe-guard"
        })),
        &[],
    )
    .await;
    assert_eq!(st_save, StatusCode::OK, "save_v={save_v}");
    let uri = save_v["uri"].as_str().unwrap().to_string();

    // Remove any cached copy so refresh hits the non-cache branch on a control_plane skill whose
    // `source_url` is portable `./skills/cp-probe-guard` (NOT a path in daemon CWD!).
    let cache_dir = state.store.cache_dir().join("skills/cp-probe-guard");
    let _ = std::fs::remove_dir_all(&cache_dir);

    let (st_ref, ref_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "refresh", "uri": &uri })),
        &[],
    )
    .await;
    assert_eq!(
        st_ref,
        StatusCode::OK,
        "control_plane skill refresh must NOT probe ./skills/<slug> in daemon CWD: {ref_v}"
    );
    assert_eq!(ref_v["refreshed"], false);

    // Registering an external skill via `file://.../SKILL.md` with `inline_bundle: true`
    // persists the expanded bundle directory as `source_url`, so a subsequent refresh (with no
    // materialized cache) keeps companion scripts instead of collapsing to a single-file bundle!
    let ext_skill_dir = dir.path().join("ext-multi-skill");
    std::fs::create_dir_all(ext_skill_dir.join("scripts")).unwrap();
    std::fs::write(
        ext_skill_dir.join("SKILL.md"),
        "---\nname: ext-multi-skill\ndescription: Multi-file skill\n---\n# Multi Skill\n",
    )
    .unwrap();
    std::fs::write(ext_skill_dir.join("scripts/helper.sh"), "echo ok\n").unwrap();
    let (st_reg_ext, reg_ext) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "register",
            "source_url": format!("file://{}", ext_skill_dir.join("SKILL.md").display()),
            "inline_bundle": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_reg_ext, StatusCode::OK, "reg_ext={reg_ext}");
    assert_eq!(reg_ext["object_count"], 2);
    let ext_uri = reg_ext["uri"].as_str().unwrap().to_string();

    let (st_ref_ext, ref_ext) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "refresh", "uri": &ext_uri })),
        &[],
    )
    .await;
    assert_eq!(st_ref_ext, StatusCode::OK, "ref_ext={ref_ext}");
    assert_eq!(ref_ext["refreshed"], true);
    assert_eq!(
        ref_ext["asset"]["object_count"], 2,
        "refresh must preserve companion script files"
    );

    // Directory path containing `#` (`skills/C#`) MUST NOT be corrupted by raw `file://`
    // interpolation into resolving a sibling `C` directory on refresh!
    let sibling_c = dir.path().join("C");
    let hash_dir = dir.path().join("C#");
    std::fs::create_dir_all(&sibling_c).unwrap();
    std::fs::create_dir_all(&hash_dir).unwrap();
    std::fs::write(sibling_c.join("SKILL.md"), "# Wrong Sibling C\n").unwrap();
    std::fs::write(hash_dir.join("SKILL.md"), "# Right C-Sharp Skill\n").unwrap();
    let (st_reg_hash, reg_hash) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "register",
            "source_url": hash_dir.display().to_string(),
            "uri": "skill://workspace/csharp-skill",
            "inline_bundle": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_reg_hash, StatusCode::OK, "reg_hash={reg_hash}");
    let (st_ref_hash, ref_hash) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "refresh", "uri": "skill://workspace/csharp-skill" })),
        &[],
    )
    .await;
    assert_eq!(st_ref_hash, StatusCode::OK, "ref_hash={ref_hash}");
    let content_md = ref_hash["asset"]["schema"]["files"]["SKILL.md"]
        .as_str()
        .unwrap_or_default();
    assert!(
        content_md.contains("Right C-Sharp Skill"),
        "refresh of directory containing `#` must keep exact directory, got: {content_md}"
    );
}
