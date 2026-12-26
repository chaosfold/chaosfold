use http::{Method, StatusCode};
use kernel_store::Store;
use serde_json::json;
use std::fs;
use std::sync::Arc;
use crate::skill_and_data_cov::call_json;

pub(crate) async fn run_skill_lifecycle_transitions(
    app: &axum::Router,
    store: &Arc<Store>,
    sk_dir: &std::path::Path,
    ext_asset: &kernel_core::models::AssetRecord,
) {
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
