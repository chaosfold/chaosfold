use axum::http::{Method, StatusCode};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::sync::Arc;
use tempfile::tempdir;
use crate::support::call_json;

#[tokio::test]
async fn memory_activation_piggyback_ranking_dream_and_two_replica_sync_convergence() {
    use kernel_core::config::{Config, OpenDalSyncConfig, SyncConfig, SyncEncryptionMode};

    let tmp = tempdir().unwrap();
    let cp_bucket = tmp.path().join("cp-sync-bucket");
    std::fs::create_dir_all(&cp_bucket).unwrap();

    let make_sync_cfg = || {
        let mut cfg = Config::default();
        cfg.sync = SyncConfig {
            enabled: true,
            backend: "opendal".into(),
            encryption: SyncEncryptionMode::XChaCha20Poly1305,
            opendal: OpenDalSyncConfig {
                provider: "fs".into(),
                root: cp_bucket.to_string_lossy().to_string().into(),
                ..Default::default()
            },
            ..Default::default()
        };
        cfg
    };

    let home_a = tmp.path().join("rep-a");
    let home_b = tmp.path().join("rep-b");
    std::fs::create_dir_all(&home_a).unwrap();
    std::fs::create_dir_all(&home_b).unwrap();
    make_sync_cfg().save(&home_a).unwrap();
    make_sync_cfg().save(&home_b).unwrap();
    let sync_key = kernel_sync::crypto::generate_key_bytes();
    kernel_sync::crypto::write_key_file(&home_a.join("sync.key"), &sync_key, true).unwrap();
    kernel_sync::crypto::write_key_file(&home_b.join("sync.key"), &sync_key, true).unwrap();

    let store_a = Arc::new(Store::open(&home_a).unwrap());
    let state_a = AppState::new(store_a.clone(), 0).unwrap();
    let app_a = build_router(state_a.clone(), false);

    let store_b = Arc::new(Store::open(&home_b).unwrap());
    let state_b = AppState::new(store_b.clone(), 0).unwrap();
    let app_b = build_router(state_b.clone(), false);

    // 1. Seed graph on Replica A: init router -> level-1 router -> 2 level-2 leaf memories + 1 file-anchored landmine
    for (key, title, is_init, parents, files) in [
        ("analytics.root", "Analytics Root", true, vec![], vec![]),
        ("analytics.mid", "Analytics Mid Router", false, vec!["analytics.root"], vec![]),
        (
            "analytics.cold-alpha",
            "Simulation Execution Rule Alpha",
            false,
            vec!["analytics.mid"],
            vec![],
        ),
        (
            "analytics.hot-zeta",
            "Simulation Execution Rule Zeta",
            false,
            vec!["analytics.mid"],
            vec![],
        ),
        (
            "analytics.file-landmine",
            "Loader Landmine Guard",
            false,
            vec!["analytics.mid"],
            vec!["src/simulation/loader.py"],
        ),
    ] {
        let (st, _) = call_json(
            &app_a,
            Method::PUT,
            &format!("/api/v1/memories/{}", key),
            Some(json!({
                "title": title,
                "layer": if is_init || key == "analytics.mid" { "abstract" } else { "detailed" },
                "status": "active",
                "is_init": is_init,
                "freshness_profile": "conceptual",
                "description": format!("{} shared simulation execution policy", title),
                "body": format!("# {}\nShared simulation execution policy.", title),
                "add_parents": parents,
                "add_related_files": files,
                "scope_id": "personal"
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }

    // Bare init_set navigate must NOT append noisy RecallTraceUpsert ops
    let traces_before = store_a.list_recall_traces(50).unwrap().len();
    let (st, init_nav) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/memories/navigate",
        Some(json!({ "start_ids": [], "scope": "all" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(init_nav["nodes"][0]["key"], "analytics.root");
    assert_eq!(store_a.list_recall_traces(50).unwrap().len(), traces_before);

    // 2. Web UI GET (no X-Kernel-Client) does NOT buffer citations; CLI GET (X-Kernel-Client: kernel-cli) buffers with 0 WAL writes
    store_a.seal_wal().unwrap();
    assert_eq!(store_a.wal_op_count(), 0);
    let (st, web_get) = call_json(
        &app_a,
        Method::GET,
        "/api/v1/memories/analytics.hot-zeta",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(web_get["activation_score"].as_f64().unwrap() > 0.0);
    assert_eq!(state_a.citations.pending_count(), 0);

    // CLI GET twice on the same UTC day -> buffered once, 0 WAL writes until piggyback flush!
    for _ in 0..2 {
        let (st, _) = call_json(
            &app_a,
            Method::GET,
            "/api/v1/memories/analytics.hot-zeta",
            None,
            &[("X-Kernel-Client", "kernel-cli")],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }
    assert_eq!(state_a.citations.pending_count(), 1);
    assert_eq!(store_a.wal_op_count(), 0);

    // Background-style sync_now(force=false) MUST NOT flush idle citations when WAL is clean!
    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/sync/now",
        Some(json!({ "force": false })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(state_a.citations.pending_count(), 1);
    assert_eq!(store_a.wal_op_count(), 0);

    // Also CLI-read analytics.file-landmine once today so two depth-2 nodes reach >=3 citation days
    let (st, _) = call_json(
        &app_a,
        Method::GET,
        "/api/v1/memories/analytics.file-landmine",
        None,
        &[("X-Kernel-Client", "kernel-cli")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(state_a.citations.pending_count(), 2);

    // Piggyback flush via POST /api/v1/sessions/ack -> flushes citation batch into OpLog!
    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/sessions/ack",
        Some(json!({ "reason": "read-only check" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(state_a.citations.pending_count(), 0);
    assert_eq!(store_a.wal_op_count(), 1);
    assert_eq!(
        store_a.graph().nodes_by_key["analytics.hot-zeta"].citation_days,
        1
    );

    // Add historical distinct-day citations so analytics.hot-zeta (4d) & analytics.file-landmine (3d) sort in /chaosfold-dream
    for (past_day, keys) in [
        ("2026-01-06", vec!["analytics.hot-zeta", "analytics.file-landmine"]),
        ("2026-01-08", vec!["analytics.hot-zeta"]),
        ("2026-01-11", vec!["analytics.hot-zeta", "analytics.file-landmine"]),
    ] {
        store_a
            .commit_ops(
                kernel_core::ops::ActorRef::default(),
                Some("personal"),
                vec![kernel_core::ops::OpPayload::RecallTraceUpsert {
                    trace_id: format!("trc_hist_{}", past_day),
                    session_id: None,
                    question: String::new(),
                    step: Some(json!({ "kind": "get_batch", "day": past_day, "keys": keys })),
                    outcome: None,
                    notes: None,
                    missing_target: None,
                    timestamp: format!("{}T12:00:00Z", past_day),
                }],
            )
            .unwrap();
    }
    assert_eq!(
        store_a.graph().nodes_by_key["analytics.hot-zeta"].citation_days,
        4
    );

    // 3. Verify SessionStart injects Recent hot memories (72h), navigate orders hot-zeta before cold-alpha,
    //    locate boosts hot-zeta while preserving exact file-landmine priority, and /chaosfold-dream surfaces high_citation_deep_nodes!
    let (st, hook_start) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "session_start",
            "session_id": "ses-act-1",
            "cwd": tmp.path().to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let injected = hook_start["inject_context"].as_str().unwrap_or("");
    assert!(injected.contains("Recent hot memories (72h"));
    assert!(injected.contains("`analytics.hot-zeta`"));

    let (st, mid_nav) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/memories/navigate",
        Some(json!({ "start_ids": ["analytics.mid"], "depth": 1, "scope": "all" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mid_nav["nodes"][1]["key"], "analytics.hot-zeta");
    assert_eq!(mid_nav["nodes"][1]["citation_days"], 4);

    // Equal text query -> hot-zeta outranks cold-alpha; exact file anchor -> file-landmine STILL #1!
    let (st, loc_kw) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": "shared simulation execution policy", "scope": "all" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(loc_kw["hits"][0]["key"], "analytics.hot-zeta");

    let (st, loc_file) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({
            "query": "shared simulation execution policy",
            "file": "src/simulation/loader.py",
            "scope": "all"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(loc_file["hits"][0]["key"], "analytics.file-landmine");

    // Dream prepare surfaces analytics.hot-zeta (depth 2, citation_days 3) in high_citation_deep_nodes
    let (st, dream_prep) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/dream/manage",
        Some(json!({ "action": "prepare" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let deep_nodes = dream_prep["packet"]["gather"]["high_citation_deep_nodes"]
        .as_array()
        .expect("high_citation_deep_nodes array");
    assert!(deep_nodes.iter().any(|n| n["key"] == "analytics.hot-zeta" && n["depth_from_init"] == 2));

    // 4. Multi-replica sync convergence: sync A -> B, then BOTH A & B cite analytics.hot-zeta on the same day,
    //    AND B logs `stale` feedback on analytics.cold-alpha before syncing in both orders!
    let (st, _) = call_json(&app_a, Method::POST, "/api/v1/sync/now", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(&app_b, Method::POST, "/api/v1/sync/now", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        store_b.graph().nodes_by_key["analytics.hot-zeta"].citation_days,
        4
    );

    // Replica B cites analytics.hot-zeta on the SAME UTC day via CLI GET + Stop hook flush, AND marks cold-alpha stale
    let (st, _) = call_json(
        &app_b,
        Method::GET,
        "/api/v1/memories/analytics.hot-zeta",
        None,
        &[("X-Kernel-Client", "kernel-cli")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, nav_b) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/memories/navigate",
        Some(json!({ "start_ids": ["analytics.cold-alpha"], "depth": 0, "scope": "all" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let trace_b = nav_b["trace_id"].as_str().unwrap().to_string();
    let (st, _) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/memories/feedback",
        Some(json!({ "trace_id": trace_b, "outcome": "stale", "notes": "outdated alpha" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "ses-b",
            "cwd": tmp.path().to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Bidirectional sync (B pushes, A pulls) -> same-day citation from B deduplicates cleanly (citation_days stays 3!)
    let (st, _) = call_json(&app_b, Method::POST, "/api/v1/sync/now", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(&app_a, Method::POST, "/api/v1/sync/now", None, &[]).await;
    assert_eq!(st, StatusCode::OK);

    let ga = store_a.graph();
    let gb = store_b.graph();
    assert_eq!(ga.nodes_by_key["analytics.hot-zeta"].citation_days, 4);
    assert_eq!(gb.nodes_by_key["analytics.hot-zeta"].citation_days, 4);
    assert_eq!(
        ga.nodes_by_key["analytics.cold-alpha"].activation_score,
        gb.nodes_by_key["analytics.cold-alpha"].activation_score
    );

    // Golden Invariant (`chaosfold doctor`) passes on both replicas
    for app in [&app_a, &app_b] {
        let (st, doc) = call_json(app, Method::POST, "/api/v1/doctor", None, &[]).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(doc["ok"], true, "doctor report failed: {}", doc);
    }
}
