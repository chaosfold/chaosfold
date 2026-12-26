use axum::http::{Method, StatusCode};
use kernel_store::Store;
use serde_json::json;
use std::sync::Arc;
use crate::support::call_json;
use kernel_core::config::Config;
use kernel_core::models::EdgeKind;
use kernel_core::ops::{ActorRef, OpPayload};

pub(crate) async fn run_topology_rebalance_autodream(
    app: &axum::Router,
    home: &tempfile::TempDir,
    store: &Arc<Store>,
) {
    // 5. `POST /api/v1/memories/rebalance`: `apply_plan` validation errors, dry_run, commit + update existing router + supersedes
    let (st_e1, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/rebalance",
        Some(json!({
            "groups": [{ "router_key": "", "parent_root_key": "personal.root", "title": "Bad", "description": "Bad" }]
        })),
        &[],
    )
    .await;
    assert_eq!(st_e1, StatusCode::BAD_REQUEST);

    let (st_e2, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/rebalance",
        Some(json!({
            "groups": [{ "router_key": "personal.git-ops", "parent_root_key": "missing.root", "title": "Git", "description": "Git" }]
        })),
        &[],
    )
    .await;
    assert_eq!(st_e2, StatusCode::BAD_REQUEST);

    let (st_dry, dry_plan) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/rebalance",
        Some(json!({
            "dry_run": true,
            "groups": [{
                "router_key": "personal.git-ops",
                "parent_root_key": "personal.root",
                "title": "Git Worktree & Branch Guardrails",
                "description": "Always sync origin/main and inspect sibling worktrees before coding.",
                "member_keys": ["personal.first-leaf", "personal.second-leaf", "personal.git-ops", "missing.leaf"],
                "supersede_pairs": [["personal.second-leaf", "personal.first-leaf"], ["missing.a", "missing.b"]]
            }]
        })),
        &[],
    )
    .await;
    assert_eq!(st_dry, StatusCode::OK);
    assert_eq!(dry_plan["dry_run"], true);
    assert_eq!(dry_plan["members_moved"], 2);
    assert_eq!(dry_plan["supersedes_added"], 1);

    // Commit plan (creates `personal.git-ops`), then re-apply to exercise `existing.is_some()` branch!
    for _ in 0..2 {
        let (st_ok, applied) = call_json(
            &app,
            Method::POST,
            "/api/v1/memories/rebalance",
            Some(json!({
                "dry_run": false,
                "groups": [{
                    "router_key": "personal.git-ops",
                    "parent_root_key": "personal.root",
                    "title": "Git Worktree & Branch Guardrails",
                    "description": "Always sync origin/main and inspect sibling worktrees before coding.",
                    "member_keys": ["personal.first-leaf", "personal.second-leaf"],
                    "supersede_pairs": [["personal.second-leaf", "personal.first-leaf"]]
                }]
            })),
            &[],
        )
        .await;
        assert_eq!(st_ok, StatusCode::OK);
        assert_eq!(applied["mode"], "apply_plan");
    }

    // Verify `memory_get` & `memory_locate` surface `governing_routers` and `superseded_by`!
    let (_, get_first) = call_json(
        &app,
        Method::GET,
        "/api/v1/memories/personal.first-leaf",
        None,
        &[],
    )
    .await;
    assert_eq!(
        get_first["governing_routers"][0]["key"],
        "personal.git-ops"
    );
    assert_eq!(get_first["superseded_by"], json!(["personal.second-leaf"]));

    let (_, loc_first) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": "Check Remote Main", "scopes": ["memories"] })),
        &[],
    )
    .await;
    assert_eq!(
        loc_first["hits"][0]["governing_routers"][0]["key"],
        "personal.git-ops"
    );
    assert_eq!(
        loc_first["hits"][0]["superseded_by"],
        json!(["personal.second-leaf"])
    );

    // 6. `POST /api/v1/memories/rebalance` physical `flatten` mode:
    // Seed raw legacy OpPayloads:
    // - `detailed` hub with 5 children (`legacy.hub` -> `legacy.h0..h4`) -> promoted to `abstract`
    // - leaf-only `is_init=true, detailed` node (`legacy.leaf-init`) in `personal` -> demoted under `personal.root`
    // - multi-hop diamond chain under `personal.root` (`chain.a` + `chain.a2` -> `chain.b` -> `chain.c`) AND floating chain (`float.a` -> `float.b`)
    let now = kernel_core::models::now_utc_rfc3339();
    let mk_node = |id: &str, key: &str, layer: &str, is_init: bool, rec: i64| OpPayload::MemoryUpsert {
        id: id.into(),
        key: key.into(),
        name: key.into(),
        title: key.into(),
        layer: layer.into(),
        status: "active".into(),
        is_init,
        freshness_profile: "workflow".into(),
        description: format!("Desc for {}", key),
        body: "Body".into(),
        base_op_id: String::new(),
        causality: None,
        pattern_key: String::new(),
        component: String::new(),
        kind: String::new(),
        stage: String::new(),
        actionability: String::new(),
        recurrence_count: rec,
        last_updated_at: now.clone(),
        last_confirmed_at: None,
        verification_status: "verified".into(),
        provenance: json!({}),
    };
    let mut legacy_ops = vec![
        mk_node("lh", "legacy.hub", "detailed", false, 4),
        mk_node("lli", "legacy.leaf-init", "detailed", true, 1),
        mk_node("ca1", "chain.a1", "detailed", false, 1),
        mk_node("ca2", "chain.a2", "detailed", false, 1),
        mk_node("cb", "chain.b", "detailed", false, 1),
        mk_node("cc", "chain.c", "detailed", false, 1),
        mk_node("fa", "float.a", "detailed", false, 1),
        mk_node("fb", "float.b", "detailed", false, 1),
        OpPayload::EdgeAdd {
            src_id: "personal.root".into(),
            kind: EdgeKind::LoadNext,
            dst_id: "legacy.hub".into(),
        },
        OpPayload::EdgeAdd {
            src_id: "personal.root".into(),
            kind: EdgeKind::LoadNext,
            dst_id: "chain.a1".into(),
        },
        OpPayload::EdgeAdd {
            src_id: "personal.root".into(),
            kind: EdgeKind::LoadNext,
            dst_id: "chain.a2".into(),
        },
        OpPayload::EdgeAdd {
            src_id: "chain.a1".into(),
            kind: EdgeKind::LoadNext,
            dst_id: "chain.b".into(),
        },
        OpPayload::EdgeAdd {
            src_id: "chain.a2".into(),
            kind: EdgeKind::LoadNext,
            dst_id: "chain.b".into(),
        },
        OpPayload::EdgeAdd {
            src_id: "chain.b".into(),
            kind: EdgeKind::LoadNext,
            dst_id: "chain.c".into(),
        },
        OpPayload::EdgeAdd {
            src_id: "float.a".into(),
            kind: EdgeKind::LoadNext,
            dst_id: "float.b".into(),
        },
    ];
    for i in 0..5 {
        let hk = format!("legacy.h{}", i);
        legacy_ops.push(mk_node(&format!("lh_{}", i), &hk, "detailed", false, 3));
        legacy_ops.push(OpPayload::MemorySetAdd {
            memory_id: format!("lh_{}", i),
            field: kernel_core::models::MemorySetField::WhenCues,
            value: "stage:plan_to_exec".into(),
        });
        legacy_ops.push(OpPayload::EdgeAdd {
            src_id: "legacy.hub".into(),
            kind: EdgeKind::LoadNext,
            dst_id: hk,
        });
    }
    // Also add 24 more flat leaves under `personal.root` so `personal.root` exceeds 25 flat leaves!
    for i in 0..24 {
        let fk = format!("personal.flat-leaf-{:02}", i);
        legacy_ops.push(mk_node(&format!("pfl_{}", i), &fk, "detailed", false, 1));
        legacy_ops.push(OpPayload::EdgeAdd {
            src_id: "personal.root".into(),
            kind: EdgeKind::LoadNext,
            dst_id: fk,
        });
    }
    store
        .commit_ops(ActorRef::default(), Some("personal"), legacy_ops)
        .unwrap();
    // Sole leaf-only `is_init` node in its own scope MUST NOT be demoted (`alt_root == None`)!
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:solo-init"),
            vec![mk_node("solo1", "solo.only-init", "detailed", true, 1)],
        )
        .unwrap();

    let (st_fdry, f_dry) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/rebalance",
        Some(json!({ "dry_run": true, "scope": "personal" })),
        &[],
    )
    .await;
    assert_eq!(st_fdry, StatusCode::OK);
    assert_eq!(f_dry["mode"], "flatten");
    assert!(f_dry["promoted_routers"]
        .as_array()
        .unwrap()
        .contains(&json!("legacy.hub")));
    assert!(f_dry["demoted_inits"]
        .as_array()
        .unwrap()
        .contains(&json!("legacy.leaf-init")));

    let (st_fexec, f_exec) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/rebalance",
        Some(json!({ "dry_run": false, "scope": "all" })),
        &[],
    )
    .await;
    assert_eq!(st_fexec, StatusCode::OK);
    assert!(f_exec["rehomed_edges"].as_u64().unwrap() >= 4);
    assert!(!f_exec["demoted_inits"]
        .as_array()
        .unwrap()
        .contains(&json!("solo.only-init")));

    // Navigate on `personal.root` (depth=1) folds cold tail (>20 leaves) unless `include_all_children: true`!
    let (_, nav_folded) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/navigate",
        Some(json!({ "start_ids": ["personal.root"], "depth": 1 })),
        &[],
    )
    .await;
    assert!(nav_folded["folded_cold_count"].as_u64().unwrap() > 0);
    assert_eq!(nav_folded["nodes"].as_array().unwrap().len(), 21);

    let (_, nav_all) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/navigate",
        Some(json!({
            "start_ids": ["personal.root"],
            "depth": 1,
            "include_all_children": true
        })),
        &[],
    )
    .await;
    assert_eq!(nav_all["folded_cold_count"], 0);
    assert!(nav_all["nodes"].as_array().unwrap().len() > 26);

    // 7. `dream_manage` `"probe"` & `"prepare"` overloaded_routers detection (with zero crowded_when_cues or graduation_candidates noise)
    let (st_prb, prb) = call_json(
        &app,
        Method::POST,
        "/api/v1/dream/manage",
        Some(json!({ "action": "probe" })),
        &[],
    )
    .await;
    assert_eq!(st_prb, StatusCode::OK);
    assert!(prb["runners"].is_array());

    let (st_prep, prep) = call_json(
        &app,
        Method::POST,
        "/api/v1/dream/manage",
        Some(json!({ "action": "prepare", "executor": "test-funnel" })),
        &[],
    )
    .await;
    assert_eq!(st_prep, StatusCode::OK);
    let g_pkt = &prep["packet"]["gather"];
    assert!(!g_pkt["overloaded_routers"].as_array().unwrap().is_empty());
    assert!(g_pkt.get("crowded_when_cues").is_none());
    assert!(g_pkt.get("graduation_candidates").is_none());

    // Abort lease so Stop-hook AutoDream ladder is unblocked!
    let run_id = prep["run_id"].as_str().unwrap().to_string();
    let (st_abt, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/dream/manage",
        Some(json!({ "action": "abort", "run_id": run_id, "notes": "done" })),
        &[],
    )
    .await;
    assert_eq!(st_abt, StatusCode::OK);

    // 8. 3-Tier AutoDream Stop-Hook Execution Ladder:
    // Default StopNudgeMode::EditsOnly keeps DesktopStopMicroTaxonomy silent (no noisy chat bubbles).
    let mut cfg_quiet = Config::load_or_default(home.path());
    cfg_quiet.hooks.stop_nudge = kernel_core::config::StopNudgeMode::EditsOnly;
    cfg_quiet.save(home.path()).unwrap();
    let (_, desktop_stop_quiet) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "ses-desktop-tax-quiet",
            "cwd": "",
            "scope_id": "personal"
        })),
        &[],
    )
    .await;
    assert!(desktop_stop_quiet["reminder"].is_null());

    // Tier 2 (StopNudgeMode::All + `headless_runner = ""`) -> emits `< 2KB` `DesktopStopMicroTaxonomy` on Stop!
    let mut cfg_tier2 = Config::load_or_default(home.path());
    cfg_tier2.hooks.stop_nudge = kernel_core::config::StopNudgeMode::All;
    cfg_tier2.save(home.path()).unwrap();
    let (_, desktop_stop) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "ses-desktop-tax",
            "cwd": "",
            "scope_id": "personal"
        })),
        &[],
    )
    .await;
    let tax_rem = desktop_stop["reminder"].as_str().unwrap();
    assert!(tax_rem.contains("[Chaosfold Micro-Taxonomy]"));
    assert!(tax_rem.len() < 2000);

    // Tier 1 (`headless_runner = "<mock_script>"`) -> spawns silent background consolidation runner
    // EVEN when `stop_nudge = "off"`!
    let marker = home.path().join("bg-runner-fired.txt");
    let mock_claude = home.path().join("mock-claude");
    std::fs::write(
        &mock_claude,
        format!("#!/bin/sh\necho \"$@\" > \"{}\"\n", marker.display()),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&mock_claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut cfg = Config::load_or_default(home.path());
    cfg.hooks.stop_nudge = kernel_core::config::StopNudgeMode::Off;
    cfg.dream.headless_runner = mock_claude.to_string_lossy().to_string();
    cfg.save(home.path()).unwrap();

    let (_, bg_stop) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "ses-bg-runner",
            "cwd": "",
            "scope_id": "personal"
        })),
        &[],
    )
    .await;
    assert!(bg_stop["reminder"].is_null());
    // Second Stop within 24h hits `__bg_dream__` dedup cooldown without spawning duplicate process
    let (_, bg_stop2) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "ses-bg-runner-2",
            "cwd": "",
            "scope_id": "personal"
        })),
        &[],
    )
    .await;
    assert!(bg_stop2["reminder"].is_null());
    for _ in 0..400 {
        if marker.is_file() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(marker.is_file());
}
