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
async fn daily_write_to_ui_and_date_locate_contracts() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let mut sse_rx = state.events_tx.subscribe();
    let app = build_router(state.clone(), false);

    // 1. Seed a workstream & timeline milestone on 2026-01-14 (local +02:00)
    let (st, ws_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "daily-e2e-ws",
            "title": "Daily E2E WS",
            "goal": "Validate episodic daily indexing",
            "current_state": "Working on Wednesday cache architecture"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ws_id = ws_res["workstream"]["id"].as_str().unwrap().to_string();

    store
        .commit_ops(
            kernel_core::ops::ActorRef::default(),
            Some("personal"),
            vec![kernel_core::ops::OpPayload::TimelineAppend {
                id: format!("tml_{}", kernel_core::models::new_ulid()),
                timestamp: "2026-01-14T05:00:00Z".into(),
                workstream_id: Some(ws_id.clone()),
                todo_id: None,
                kind: "milestone".into(),
                summary: "Wednesday cache milestone".into(),
                details: "Decided on LRU eviction".into(),
                files: vec![],
                commit_sha: "deadbee".into(),
                metadata: json!({}),
            }],
        )
        .unwrap();

    // 2. Write Daily Note via PUT /api/v1/daily/2026-01-14 + verify partial update preserves headline
    let (st, note_res) = call_json(
        &app,
        Method::PUT,
        "/api/v1/daily/2026-01-14",
        Some(json!({
            "headline": "Wednesday Cache Decisions",
            "summary": "Finalized LRU cache policy.",
            "user_notes": "Synced with team.",
            "highlights": ["Cache v2"],
            "tags": ["cache"],
            "tz_offset": 120
        })),
        &[("X-Kernel-Cwd", "/tmp/daily-ws")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(note_res["note"]["headline"], "Wednesday Cache Decisions");

    // Partial update (only user_notes) preserves headline, summary, highlights, tags
    let (st, note_res2) = call_json(
        &app,
        Method::PUT,
        "/api/v1/daily/2026-01-14",
        Some(json!({
            "user_notes": "Synced with team + reviewed benchmarks.",
            "scope_id": "personal"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(note_res2["note"]["headline"], "Wednesday Cache Decisions");
    assert_eq!(
        note_res2["note"]["user_notes"],
        "Synced with team + reviewed benchmarks."
    );
    let mut saw_daily_sse = false;
    while let Ok(ev) = sse_rx.try_recv() {
        if ev.event_type == "daily_note_updated" && ev.entity_id == "2026-01-14" {
            saw_daily_sse = true;
        }
    }
    assert!(saw_daily_sse, "expected daily_note_updated SSE event");

    // Partial update (only headline, omitting user_notes) preserves existing user_notes
    let (st, note_res3) = call_json(
        &app,
        Method::PUT,
        "/api/v1/daily/2026-01-14",
        Some(json!({ "headline": "Wednesday Cache Decisions" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        note_res3["note"]["user_notes"],
        "Synced with team + reviewed benchmarks."
    );

    // Exercise resolve_antigravity_brain_dir directly (override, home fallback, default ".")
    assert_eq!(
        kernel_daemon::daily_handlers::resolve_antigravity_brain_dir(Some(" /custom/brain "), Some("/home/u")),
        std::path::PathBuf::from("/custom/brain")
    );
    assert_eq!(
        kernel_daemon::daily_handlers::resolve_antigravity_brain_dir(Some("  "), Some("/home/u")),
        std::path::PathBuf::from("/home/u/.gemini/antigravity/brain")
    );
    assert_eq!(
        kernel_daemon::daily_handlers::resolve_antigravity_brain_dir(None, None),
        std::path::PathBuf::from("./.gemini/antigravity/brain")
    );

    // Validation & secret-guard error paths on PUT /api/v1/daily/{date}
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/daily/not-a-date",
        Some(json!({ "headline": "bad" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/daily/2026-01-13..2026-01-14",
        Some(json!({ "headline": "range rejected" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/daily/2026-01-14",
        Some(json!({ "user_notes": "leaked sk-1234567890abcdefghijklmnop" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // 3. Sync local Antigravity transcripts (valid conv, non-dir file, unreadable/error file, missing dir, repeat skip)
    let brain_dir = dir.path().join("agy-brain");
    fs::create_dir_all(&brain_dir).unwrap();
    fs::write(brain_dir.join("stray-file.txt"), "ignore me").unwrap();
    let conv_dir = brain_dir.join("conv-e2e-wed/.system_generated/logs");
    fs::create_dir_all(&conv_dir).unwrap();
    let conv_file = conv_dir.join("transcript.jsonl");
    fs::write(
        &conv_file,
        format!(
            "{}\n{}\n",
            json!({"step_index":0,"type":"USER_INPUT","created_at":"2026-01-14T05:10:00Z","content":"<USER_REQUEST>\nLast Wednesday cache discussion about LRU eviction\n</USER_REQUEST>"}),
            json!({"step_index":1,"type":"PLANNER_RESPONSE","created_at":"2026-01-14T05:11:00Z","content":"Let us adopt LRU eviction."})
        ),
    )
    .unwrap();
    let conv_dir2 = brain_dir.join("conv-e2e-thu/.system_generated/logs");
    fs::create_dir_all(&conv_dir2).unwrap();
    fs::write(
        conv_dir2.join("transcript.jsonl"),
        format!(
            "{}\n",
            json!({"step_index":0,"type":"USER_INPUT","created_at":"2026-01-15T05:10:00Z","content":"<USER_REQUEST>\nThursday follow-up\n</USER_REQUEST>"})
        ),
    )
    .unwrap();
    // Register active session metadata for conv-e2e-wed so sync_local_transcripts links cwd & ws
    store
        .upsert_session(
            "conv-e2e-wed",
            "antigravity",
            "/workspace/daily",
            "/workspace/daily",
            "personal",
        )
        .unwrap();
    store
        .bind_session_workstream("conv-e2e-wed", &ws_id, Some("/workspace/daily"))
        .unwrap();

    let (st, sync1) = call_json(
        &app,
        Method::POST,
        "/api/v1/transcripts/sync-local",
        Some(json!({ "brain_dir": brain_dir.to_string_lossy() })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sync1["ok"], true);
    assert_eq!(sync1["scanned"], 2);
    assert_eq!(sync1["ingested_sessions"], 2);
    assert!(sync1["new_turns"].as_u64().unwrap() >= 3);

    // Re-running sync-local is idempotent (skipped == 2, ingested_sessions == 0)
    let (st, sync2) = call_json(
        &app,
        Method::POST,
        "/api/v1/transcripts/sync-local",
        Some(json!({ "brain_dir": brain_dir.to_string_lossy() })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sync2["skipped"], 2);
    assert_eq!(sync2["ingested_sessions"], 0);

    // Hook background transcript ingest: nonexistent path (safe no-op) + real file (ingests + emits SSE)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "conv-bg-missing",
            "cwd": "/workspace/daily",
            "transcript_path": dir.path().join("does-not-exist.jsonl").to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let bg_file = dir.path().join("bg-hook-transcript.jsonl");
    fs::write(
        &bg_file,
        format!(
            "{}\n{}\n",
            json!({"step_index":0,"type":"USER_INPUT","created_at":"2026-01-16T05:10:00Z","content":"<USER_REQUEST>\nBackground hook archived question\n</USER_REQUEST>"}),
            json!({"step_index":1,"type":"PLANNER_RESPONSE","created_at":"2026-01-16T05:11:00Z","content":"Archived cleanly."})
        ),
    )
    .unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "conv-bg-live",
            "cwd": "/workspace/daily",
            "transcript_path": bg_file.to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let mut bg_ingested = false;
    for _ in 0..40 {
        if store.get_transcript_session("conv-bg-live").ok().flatten().is_some() {
            bg_ingested = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(bg_ingested, "expected background hook transcript ingest to complete");

    // Missing brain_dir returns ok with scanned=0 cleanly
    let (st, sync_missing) = call_json(
        &app,
        Method::POST,
        "/api/v1/transcripts/sync-local",
        Some(json!({ "brain_dir": dir.path().join("no-such-brain").to_string_lossy() })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sync_missing["scanned"], 0);

    // 4. Verify GET /api/v1/daily (days + from/to + bad date) and GET /api/v1/daily/{date}
    let (st, list_default) = call_json(
        &app,
        Method::GET,
        "/api/v1/daily?days=30&tz_offset=120&scope=all",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(list_default["days"].is_array());

    let (st, list_range) = call_json(
        &app,
        Method::GET,
        "/api/v1/daily?from=2026-01-13&to=2026-01-15&tz_offset=120",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(list_range["days"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["date"] == "2026-01-14" && d["session_count"].as_u64().unwrap() >= 1));

    let (st, list_from_only) = call_json(
        &app,
        Method::GET,
        "/api/v1/daily?from=2026-01-14&tz_offset=120",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(list_from_only["days"].is_array());

    let (st, _) = call_json(&app, Method::GET, "/api/v1/daily?from=bad-date", None, &[]).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, detail) = call_json(
        &app,
        Method::GET,
        "/api/v1/daily/2026-01-14?tz_offset=120&scope=all",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(detail["weekday"], "Wed");
    assert_eq!(detail["note"]["headline"], "Wednesday Cache Decisions");
    assert_eq!(detail["sessions"].as_array().unwrap().len(), 1);
    assert!(detail["sessions"][0]["preview"]
        .as_str()
        .unwrap()
        .contains("LRU eviction"));

    let (st, detail_range) = call_json(
        &app,
        Method::GET,
        "/api/v1/daily/2026-01-14?to=2026-01-15&tz_offset=120",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(detail_range["to_date"], "2026-01-15");

    let (st, _) = call_json(&app, Method::GET, "/api/v1/daily/invalid-date", None, &[]).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 5. Verify POST /api/v1/memories/locate supports from/to local calendar dates + error path
    let (st, loc_ok) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({
            "query": "LRU eviction",
            "scopes": ["transcripts"],
            "from": "2026-01-14",
            "to": "2026-01-14",
            "tz_offset": 120
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(!loc_ok["related_evidence"].as_array().unwrap().is_empty());

    let (st, loc_miss) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({
            "query": "LRU eviction",
            "scopes": ["transcripts"],
            "from": "2026-01-06",
            "to": "2026-01-08",
            "tz_offset": 120
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(loc_miss["related_evidence"].as_array().unwrap().is_empty());

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": "LRU", "from": "2026-01-14" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": "LRU", "to": "2026-01-18" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": "LRU", "from": "  ", "to": "  " })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": "LRU", "from": "bad-date" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}
