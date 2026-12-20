use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use kernel_core::models::{new_ulid, now_utc_rfc3339};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_daemon::dream::{
    abort_dream, complete_dream, dream_status, prepare_dream, DreamProposalInput,
};
use kernel_daemon::reflection::run_reflection_scan;
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_hooks::{HookEventKind, HostKind, NormalizedHookInput};
use kernel_store::Store;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;
use tower::ServiceExt;

async fn req_json(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    let body_bytes = match body {
        Some(v) => {
            builder = builder.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let resp = app
        .clone()
        .oneshot(builder.body(body_bytes).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or(json!({}));
    (status, parsed)
}

fn write_jsonl(path: &std::path::Path, lines: &[Value]) {
    let mut s = String::new();
    for l in lines {
        s.push_str(&l.to_string());
        s.push('\n');
    }
    fs::write(path, s).unwrap();
}

#[tokio::test]
async fn mode0_transcript_reflection_and_mode1_dream_engine_full_lifecycle() {
    let dir = tempdir().unwrap();
    // Low thresholds so we can test both threshold branches concisely
    fs::write(
        dir.path().join("config.toml"),
        "[dream]\nnudge_min_sessions = 3\nnudge_min_signal_turns = 2\nlease_ttl_secs = 900\nmax_packet_chars = 36000\n",
    )
    .unwrap();

    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    // Seed an active memory (covering "coveredword"), a stale memory, an active workstream,
    // an inbox learning, and a missed recall trace for DreamPacket Orient+Gather.
    let now = now_utc_rfc3339();
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![
                OpPayload::MemoryUpsert {
                    id: new_ulid(),
                    key: "workspace.covered".into(),
                    name: "covered".into(),
                    title: "Covered Topic".into(),
                    layer: "abstract".into(),
                    status: "active".into(),
                    is_init: true,
                    freshness_profile: "conceptual".into(),
                    description: "Covers coveredword completely".into(),
                    body: "coveredword is already curated".into(),
                    base_op_id: String::new(),
                    pattern_key: "cov".into(),
                    component: "core".into(),
                    kind: "workflow".into(),
                    stage: "design".into(),
                    actionability: "required".into(),
                    recurrence_count: 1,
                    last_updated_at: now.clone(),
                    last_confirmed_at: Some(now.clone()),
                    verification_status: "verified".into(),
                    provenance: json!({}),
                },
                OpPayload::MemoryUpsert {
                    id: new_ulid(),
                    key: "workspace.stale-node".into(),
                    name: "stale-node".into(),
                    title: "Stale Node".into(),
                    layer: "detailed".into(),
                    status: "active".into(),
                    is_init: false,
                    freshness_profile: "code-env".into(),
                    description: "Old code env rule".into(),
                    body: "Needs review".into(),
                    base_op_id: String::new(),
                    pattern_key: "stale".into(),
                    component: "core".into(),
                    kind: "workflow".into(),
                    stage: "design".into(),
                    actionability: "advisory".into(),
                    recurrence_count: 1,
                    last_updated_at: "2020-01-01T00:00:00Z".into(),
                    last_confirmed_at: None,
                    verification_status: "unverified".into(),
                    provenance: json!({}),
                },
                OpPayload::MemoryUpsert {
                    id: new_ulid(),
                    key: "workspace.archived-node".into(),
                    name: "archived-node".into(),
                    title: "Archived".into(),
                    layer: "detailed".into(),
                    status: "archived".into(),
                    is_init: false,
                    freshness_profile: "code-env".into(),
                    description: "Skip inactive".into(),
                    body: "Inactive".into(),
                    base_op_id: String::new(),
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: String::new(),
                    stage: String::new(),
                    actionability: String::new(),
                    recurrence_count: 1,
                    last_updated_at: "2020-01-01T00:00:00Z".into(),
                    last_confirmed_at: None,
                    verification_status: "unverified".into(),
                    provenance: json!({}),
                },
                OpPayload::WorkstreamUpsert {
                    id: "ws_dream".into(),
                    slug: "dream-ws".into(),
                    title: "Dream Workstream".into(),
                    status: "active".into(),
                    goal: "Test dreaming".into(),
                    current_state: "Running".into(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({}),
                    repo_refs: vec![],
                    canvas_layout: json!({}),
                    timestamp: now.clone(),
                },
                OpPayload::LearningCapture {
                    id: "lrn_dream".into(),
                    external_dl_id: Some("DL-DREAM-1".into()),
                    timestamp: now.clone(),
                    source_workstream_id: None,
                    source_slug: "dream-ws".into(),
                    source_sections: String::new(),
                    learning_type: "correction".into(),
                    pattern_key: "pat.dream".into(),
                    summary: "Inbox learning for dream".into(),
                    details: "Details".into(),
                    why_reusable: "Reusable".into(),
                    suggested_targets: vec!["workspace.covered".into()],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::RecallTraceUpsert {
                    trace_id: "trc_dream_miss".into(),
                    session_id: None,
                    question: "missing topic".into(),
                    step: Some(json!({"kind": "locate", "term_doc_freq": {"zerohit": 0}})),
                    outcome: Some("missed".into()),
                    notes: None,
                    missing_target: Some("workspace.missing".into()),
                    timestamp: now.clone(),
                },
            ],
        )
        .unwrap();

    // Below threshold initially
    let st0 = dream_status(&state).unwrap();
    assert!(!st0.recommended);
    assert!(st0.recommendation_reason.contains("below threshold"));

    // Ingest session 1 via REST API with 6 high-signal rule/correction turns + 1 preference-only turn
    // + assistant turn + repeated terms (coveredword, repeatalpha, repeatbeta, repeatgamma, repeatdelta)
    let f1 = dir.path().join("s1.jsonl");
    write_jsonl(
        &f1,
        &[
            json!({"role": "user", "content": "I prefer concise output without filler"}),
            json!({"role": "user", "content": "Hard rule 1: repeatalpha repeatbeta repeatgamma repeatdelta coveredword x"}),
            json!({"role": "assistant", "content": "Understood rule 1."}),
            json!({"role": "user", "content": "Always run rule 2: coverage gate repeatalpha"}),
            json!({"role": "user", "content": "That's wrong, rule 3: don't edit gitignore"}),
            json!({"role": "user", "content": "Hard rule 4: never bypass sandbox"}),
            json!({"role": "user", "content": "Hard rule 5: keep docs in English"}),
            json!({"role": "user", "content": "Hard rule 6: sixth rule triggers cap 5"}),
        ],
    );
    let (code, rep1) = req_json(
        &app,
        "POST",
        "/api/v1/transcripts/ingest",
        Some(json!({
            "path": f1.to_string_lossy(),
            "session_id": "ses_d1",
            "cwd": "/work/repo"
        })),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(rep1["new_turns"], 8);

    // Re-ingest same file -> skipped (no new bytes)
    let (code_skip, rep_skip) = req_json(
        &app,
        "POST",
        "/api/v1/transcripts/ingest",
        Some(json!({
            "path": f1.to_string_lossy(),
            "host": "generic",
            "session_id": "ses_d1",
            "cwd": "/work/repo",
            "repo_root": "/work/repo"
        })),
    )
    .await;
    assert_eq!(code_skip, StatusCode::OK);
    assert_eq!(rep_skip["skipped"], true);

    // Missing file -> 400
    let (code_bad, _) = req_json(
        &app,
        "POST",
        "/api/v1/transcripts/ingest",
        Some(json!({"path": "/nonexistent/transcript.jsonl"})),
    )
    .await;
    assert_eq!(code_bad, StatusCode::BAD_REQUEST);

    // Signal threshold (>= 2 signal turns) is now met with 1 session!
    let st_sig = dream_status(&state).unwrap();
    assert!(st_sig.recommended);
    assert!(st_sig.recommendation_reason.contains("high-signal"));

    // Ingest sessions 2 and 3 so session count >= 3 AND recurring terms span >= 2 sessions
    let f2 = dir.path().join("s2.jsonl");
    write_jsonl(
        &f2,
        &[
            json!({"role": "user", "content": "repeatalpha repeatbeta repeatgamma repeatdelta coveredword"}),
            json!({"role": "assistant", "content": "Acknowledged in session 2."}),
        ],
    );
    let f3 = dir.path().join("s3.jsonl");
    write_jsonl(
        &f3,
        &[
            json!({"role": "user", "content": "Third session dialogue with repeatalpha"}),
            json!({"role": "assistant", "content": "Acknowledged in session 3."}),
        ],
    );
    for (p, sid, ws) in [(&f2, "ses_d2", Some("ws_dream")), (&f3, "ses_d3", None)] {
        let (c, _) = req_json(
            &app,
            "POST",
            "/api/v1/transcripts/ingest",
            Some(json!({"path": p.to_string_lossy(), "session_id": sid, "workstream_id": ws, "cwd": "/work"})),
        )
        .await;
        assert_eq!(c, StatusCode::OK);
    }

    // Session count threshold (>= 3) takes precedence!
    let (c_ds, ds_val) = req_json(&app, "GET", "/api/v1/dream/status", None).await;
    assert_eq!(c_ds, StatusCode::OK);
    assert_eq!(ds_val["recommended"], true);
    assert!(ds_val["recommendation_reason"]
        .as_str()
        .unwrap()
        .contains("conversation session"));

    // Run Mode 0 CPU reflection scan: scan 1 hits cap-5 rules + cap-3 recurring topics,
    // scan 2 picks up the remaining capped items, scan 3 dedups completely to 0!
    let scanned1 = run_reflection_scan(&state, ActorRef::default()).unwrap();
    assert!(scanned1.iter().any(|p| !p.source_turn_refs.is_empty()));
    let _scanned2 = run_reflection_scan(&state, ActorRef::default()).unwrap();
    let scanned3 = run_reflection_scan(&state, ActorRef::default()).unwrap();
    assert!(scanned3.is_empty());

    // Transcripts REST list, get, 404, search
    let (c_list, v_list) = req_json(
        &app,
        "GET",
        "/api/v1/transcripts?host=generic&undreamed_only=true&limit=10&offset=0",
        None,
    )
    .await;
    assert_eq!(c_list, StatusCode::OK);
    assert_eq!(v_list["total"], 3);

    let (c_list_ws, v_list_ws) = req_json(
        &app,
        "GET",
        "/api/v1/transcripts?workstream_id=ws_dream",
        None,
    )
    .await;
    assert_eq!(c_list_ws, StatusCode::OK);
    assert_eq!(v_list_ws["total"], 1);

    let (c_get, v_get) = req_json(&app, "GET", "/api/v1/transcripts/ses_d1?from_turn=0&limit=5", None).await;
    assert_eq!(c_get, StatusCode::OK);
    assert_eq!(v_get["turns"].as_array().unwrap().len(), 5);

    let (c_404, _) = req_json(&app, "GET", "/api/v1/transcripts/ses_missing", None).await;
    assert_eq!(c_404, StatusCode::NOT_FOUND);

    let (c_search, v_search) = req_json(
        &app,
        "POST",
        "/api/v1/transcripts/search",
        Some(json!({"query": "repeatalpha", "limit": 5})),
    )
    .await;
    assert_eq!(c_search, StatusCode::OK);
    assert!(!v_search["hits"].as_array().unwrap().is_empty());

    // Hook tests: SessionStart saves transcript_path + injects Dream backlog nudge!
    let hook_file = dir.path().join("hook-session.jsonl");
    write_jsonl(
        &hook_file,
        &[
            json!({"type": "response_item", "ordinal": 1, "timestamp": "2026-01-17T07:00:00Z", "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "Hard rule: hook auto-archive test"}]}}),
            json!({"type": "response_item", "ordinal": 2, "timestamp": "2026-01-17T07:00:02Z", "payload": {"type": "message", "role": "assistant", "phase": "final_answer", "content": [{"type": "output_text", "text": "Acknowledged, archived cleanly."}]}}),
        ],
    );
    let (c_hs, v_hs) = req_json(
        &app,
        "POST",
        "/api/v1/hooks",
        Some(
            serde_json::to_value(NormalizedHookInput {
                host: HostKind::Codex,
                event: HookEventKind::SessionStart,
                session_id: "ses_hook_bg".into(),
                cwd: "/work/repo".into(),
                scope_id: None,
                tool_name: None,
                touched_target: None,
                raw_command: None,
                is_read_only: false,
                touch_kind: kernel_hooks::ToolTouchKind::None,
                turn_chars: None,
                transcript_path: Some(hook_file.to_string_lossy().to_string()),
                suppress_stop_nudge: false,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(c_hs, StatusCode::OK);
    assert!(v_hs["inject_context"]
        .as_str()
        .unwrap()
        .contains("Dream backlog:"));

    // Hook Stop without explicit transcript_path falls back to saved session.transcript_path and spawns bg ingest!
    let (c_stop, _) = req_json(
        &app,
        "POST",
        "/api/v1/hooks",
        Some(
            serde_json::to_value(NormalizedHookInput {
                host: HostKind::Codex,
                event: HookEventKind::Stop,
                session_id: "ses_hook_bg".into(),
                cwd: "/work/repo".into(),
                scope_id: None,
                tool_name: None,
                touched_target: None,
                raw_command: None,
                is_read_only: false,
                touch_kind: kernel_hooks::ToolTouchKind::None,
                turn_chars: None,
                transcript_path: None,
                suppress_stop_nudge: true,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(c_stop, StatusCode::OK);
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    assert!(store.get_transcript_session("ses_hook_bg").unwrap().is_some());

    // Stop again on same unchanged file -> bg ingest skips (no new bytes) + explicit non-existent file path
    let _ = req_json(
        &app,
        "POST",
        "/api/v1/hooks",
        Some(
            serde_json::to_value(NormalizedHookInput {
                host: HostKind::Codex,
                event: HookEventKind::Stop,
                session_id: "ses_hook_bg".into(),
                cwd: "/work/repo".into(),
                scope_id: None,
                tool_name: None,
                touched_target: None,
                raw_command: None,
                is_read_only: false,
                touch_kind: kernel_hooks::ToolTouchKind::None,
                turn_chars: None,
                transcript_path: None,
                suppress_stop_nudge: true,
            })
            .unwrap(),
        ),
    )
    .await;
    let _ = req_json(
        &app,
        "POST",
        "/api/v1/hooks",
        Some(
            serde_json::to_value(NormalizedHookInput {
                host: HostKind::Codex,
                event: HookEventKind::Stop,
                session_id: "ses_hook_missing".into(),
                cwd: "/work/repo".into(),
                scope_id: None,
                tool_name: None,
                touched_target: None,
                raw_command: None,
                is_read_only: false,
                touch_kind: kernel_hooks::ToolTouchKind::None,
                turn_chars: None,
                transcript_path: Some("/nonexistent/missing.jsonl".into()),
                suppress_stop_nudge: true,
            })
            .unwrap(),
        ),
    )
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;

    // Dream manage via HTTP: status, prepare (with tiny max_chars triggering truncation!), conflict 409,
    // force prepare, read_transcript, search_transcripts, abort, prepare again, complete!
    let (c_dm_st, _) = req_json(&app, "POST", "/api/v1/dream/manage", Some(json!({"action": "status"}))).await;
    assert_eq!(c_dm_st, StatusCode::OK);

    // Prepare with small budget (4000 chars) + blank executor -> truncated = true, executor = "host-agent"
    let prep1 = prepare_dream(&state, ActorRef::default(), "   ", false, Some(4000)).unwrap();
    let run1 = prep1["run_id"].as_str().unwrap().to_string();
    assert_eq!(prep1["executor"], "host-agent");
    assert_eq!(prep1["truncated"], true);

    // Active lease means dream_status recommends false ("in progress")
    let st_running = dream_status(&state).unwrap();
    assert!(!st_running.recommended);
    assert!(st_running.active_lease.is_some());

    // Second prepare without force -> 409 CONFLICT
    let (c_conf, _) = req_json(
        &app,
        "POST",
        "/api/v1/dream/manage",
        Some(json!({"action": "prepare", "executor": "codex"})),
    )
    .await;
    assert_eq!(c_conf, StatusCode::CONFLICT);

    // Prepare with force=true WHILE run1 is still active -> overrides active lease!
    let (c_p2, v_p2) = req_json(
        &app,
        "POST",
        "/api/v1/dream/manage",
        Some(json!({"action": "prepare", "executor": "antigravity", "force": true})),
    )
    .await;
    assert_eq!(c_p2, StatusCode::OK);
    let run2 = v_p2["run_id"].as_str().unwrap().to_string();

    // Abort run1 with blank notes -> succeeds without advancing watermarks
    let (c_ab1, v_ab1) = req_json(
        &app,
        "POST",
        "/api/v1/dream/manage",
        Some(json!({"action": "abort", "run_id": run1})),
    )
    .await;
    assert_eq!(c_ab1, StatusCode::OK);
    assert_eq!(v_ab1["status"], "aborted");
    // Aborting again (not running) -> 400
    let (c_ab_dup, _) = req_json(
        &app,
        "POST",
        "/api/v1/dream/manage",
        Some(json!({"action": "abort", "run_id": run1, "notes": "again"})),
    )
    .await;
    assert_eq!(c_ab_dup, StatusCode::BAD_REQUEST);
    // Abort missing run_id -> 400; missing run in DB -> 400
    assert_eq!(
        req_json(&app, "POST", "/api/v1/dream/manage", Some(json!({"action": "abort"})))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    assert!(abort_dream(&state, ActorRef::default(), "drm_missing", "x").is_err());

    // read_transcript & search_transcripts via dream_manage (missing args, defaults, and explicit paging)
    assert_eq!(
        req_json(&app, "POST", "/api/v1/dream/manage", Some(json!({"action": "read_transcript"})))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    let (c_rt_def, _) = req_json(
        &app,
        "POST",
        "/api/v1/dream/manage",
        Some(json!({"action": "read_transcript", "session_id": "ses_d1"})),
    )
    .await;
    assert_eq!(c_rt_def, StatusCode::OK);
    let (c_rt, v_rt) = req_json(
        &app,
        "POST",
        "/api/v1/dream/manage",
        Some(json!({"action": "read_transcript", "session_id": "ses_d1", "from_turn": 1, "limit": 2})),
    )
    .await;
    assert_eq!(c_rt, StatusCode::OK);
    assert_eq!(v_rt["turns"].as_array().unwrap().len(), 2);

    assert_eq!(
        req_json(&app, "POST", "/api/v1/dream/manage", Some(json!({"action": "search_transcripts"})))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    let (c_st, v_st) = req_json(
        &app,
        "POST",
        "/api/v1/dream/manage",
        Some(json!({"action": "search_transcripts", "query": "repeatalpha", "session_id": "ses_d1", "limit": 5})),
    )
    .await;
    assert_eq!(c_st, StatusCode::OK);
    assert!(!v_st["hits"].as_array().unwrap().is_empty());

    // Unknown action -> 400
    assert_eq!(
        req_json(&app, "POST", "/api/v1/dream/manage", Some(json!({"action": "mystery"})))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );

    // complete_dream validation errors: missing run_id, unknown run, non-running run, bad kind, empty title
    assert_eq!(
        req_json(&app, "POST", "/api/v1/dream/manage", Some(json!({"action": "complete"})))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    assert!(complete_dream(&state, ActorRef::default(), "drm_missing", vec![], None, "").is_err());
    assert!(complete_dream(&state, ActorRef::default(), &run1, vec![], None, "").is_err());
    let (c_bad_kind, _) = req_json(
        &app,
        "POST",
        "/api/v1/dream/manage",
        Some(json!({
            "action": "complete",
            "run_id": run2,
            "proposals": [{"kind": "invalid_kind", "title": "t", "target_memory_key": "k"}]
        })),
    )
    .await;
    assert_eq!(c_bad_kind, StatusCode::BAD_REQUEST);

    assert!(complete_dream(
        &state,
        ActorRef::default(),
        &run2,
        vec![DreamProposalInput {
            kind: "add_alias".into(),
            title: "   ".into(),
            rationale: String::new(),
            target_memory_key: "workspace.covered".into(),
            payload: Value::Null,
            source_trace_ids: vec![],
            source_learning_ids: vec![],
            source_turn_refs: vec![],
        }],
        None,
        ""
    )
    .is_err());

    // Purge ses_d3 before completing run2 so auto-watermark skips purged/0-turn session!
    let (c_del, v_del) = req_json(&app, "DELETE", "/api/v1/transcripts/ses_d3", None).await;
    assert_eq!(c_del, StatusCode::OK);
    assert_eq!(v_del["ok"], true);

    // Complete run2 with 3 proposals (one null payload, one duplicate, one non-null payload), auto watermarks
    let (c_comp, v_comp) = req_json(
        &app,
        "POST",
        "/api/v1/dream/manage",
        Some(json!({
            "action": "complete",
            "run_id": run2,
            "proposals": [
                {
                    "kind": "add_alias",
                    "title": "Dream alias for covered",
                    "rationale": "Consolidated from cold sessions",
                    "target_memory_key": "workspace.covered",
                    "payload": null,
                    "source_turn_refs": ["ses_d1#1"]
                },
                {
                    "kind": "add_alias",
                    "title": "Dream alias for covered",
                    "rationale": "Duplicate should be skipped",
                    "target_memory_key": "workspace.covered",
                    "payload": {"aliases": ["repeatalpha"]}
                },
                {
                    "kind": "add_alias",
                    "title": "Dream alias with payload",
                    "rationale": "Non-null payload branch",
                    "target_memory_key": "workspace.covered",
                    "payload": {"aliases": ["repeatalpha"]},
                    "source_turn_refs": ["ses_d1#1"]
                }
            ]
        })),
    )
    .await;
    assert_eq!(c_comp, StatusCode::OK);
    assert_eq!(v_comp["proposals_created"], 2);
    assert_eq!(v_comp["skipped_duplicates"], 1);
    assert!(v_comp["watermarks_advanced"].as_u64().unwrap() >= 2);

    // Prepare + complete with explicit session_watermarks & custom notes; also test uncovered-session & purged-covered guards
    for (fname, sid) in [("s4.jsonl", "ses_d4"), ("s5.jsonl", "ses_d5")] {
        let fp = dir.path().join(fname);
        write_jsonl(
            &fp,
            &[
                json!({"role":"user","timestamp":"2026-01-18T01:00:00Z","content": format!("Need explicit watermark coverage for {sid}.")}),
                json!({"role":"assistant","timestamp":"2026-01-18T01:01:00Z","content": format!("Recorded explicit watermark test turn for {sid}.")}),
            ],
        );
        let (c_ing, _) = req_json(
            &app,
            "POST",
            "/api/v1/transcripts/ingest",
            Some(json!({"path": fp.to_string_lossy(), "session_id": sid, "cwd": "/work"})),
        )
        .await;
        assert_eq!(c_ing, StatusCode::OK);
    }
    let prep3 = prepare_dream(&state, ActorRef::default(), "codex", false, None).unwrap();
    let run3 = prep3["run_id"].as_str().unwrap().to_string();
    // Omit covered ses_d5 from explicit_wm (covers partial override skip) and pass an uncovered rogue session (watermark guard)
    let mut explicit_wm = BTreeMap::new();
    explicit_wm.insert("ses_d4".into(), 7i64);
    explicit_wm.insert("ses_uncovered_rogue".into(), 99i64);
    let comp3 = complete_dream(
        &state,
        ActorRef::default(),
        &run3,
        vec![],
        Some(explicit_wm),
        "explicit watermark run",
    )
    .unwrap();
    assert_eq!(comp3["watermarks_advanced"], 1);
    assert!(store.get_dream_run(&run3).unwrap().unwrap().session_watermarks.get("ses_uncovered_rogue").is_none());
    assert!(store.get_dream_run(&run3).unwrap().unwrap().session_watermarks.get("ses_d5").is_none());

    let prep4 = prepare_dream(&state, ActorRef::default(), "codex", false, None).unwrap();
    let run4 = prep4["run_id"].as_str().unwrap().to_string();
    let ab4 = abort_dream(&state, ActorRef::default(), &run4, "manual cancel").unwrap();
    assert_eq!(ab4["status"], "aborted");

    // Layer 0 Dream Watermark Guard:
    // Record a remote-only session (no local transcript chunk blob on disk -> indexed_local = 0)
    // Verify dream_status & prepare_dream report remote_unhydrated_sessions and complete_dream NEVER advances its watermark!
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::TranscriptChunkRecorded {
                chunk_id: "tchk_remote_only".into(),
                session_id: "ses_remote_only".into(),
                host: "antigravity".into(),
                workstream_id: None,
                cwd: "/remote".into(),
                repo_root: "/remote".into(),
                blob_rel_path: "blobs/transcripts/ses_remote_only/000001-deadbeef.jsonl.zst".into(),
                blake3_hash: "0000000000000000000000000000000000000000000000000000000000000000".into(),
                start_turn_index: 0,
                end_turn_index: 5,
                turn_count: 6,
                user_turn_count: 3,
                signal_count: 2,
                first_ts: "2026-01-18T00:00:00Z".into(),
                last_ts: "2026-01-18T00:10:00Z".into(),
                timestamp: "2026-01-18T00:10:00Z".into(),
            }],
        )
        .unwrap();
    let ds_remote = dream_status(&state).unwrap();
    assert_eq!(ds_remote.remote_unhydrated_sessions, 1);

    let prep_rem = prepare_dream(&state, ActorRef::default(), "antigravity", false, None).unwrap();
    assert_eq!(prep_rem["remote_unhydrated_sessions"], 1);
    assert!(!prep_rem["sessions_covered"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v == "ses_remote_only"));
    let run_rem = prep_rem["run_id"].as_str().unwrap().to_string();
    let mut bad_override = BTreeMap::new();
    bad_override.insert("ses_remote_only".into(), 5i64);
    let comp_rem = complete_dream(
        &state,
        ActorRef::default(),
        &run_rem,
        vec![],
        Some(bad_override),
        "remote guard check",
    )
    .unwrap();
    assert_eq!(comp_rem["watermarks_advanced"], 0);
    assert_eq!(
        store
            .get_transcript_session("ses_remote_only")
            .unwrap()
            .unwrap()
            .dreamed_up_to_turn,
        -1
    );

    // Dream prepare/complete watermark cap: turns arriving AFTER prepare_dream MUST NOT be marked dreamed!
    let tp_mid = dir.path().join("mid-dream.jsonl");
    fs::write(
        &tp_mid,
        concat!(
            r#"{"role":"user","content":"Initial turn before dream prepare","timestamp":"2026-02-12T08:00:00Z"}"#,
            "\n",
            r#"{"role":"assistant","content":"Initial reply","timestamp":"2026-02-12T08:01:00Z"}"#,
            "\n"
        ),
    )
    .unwrap();
    store
        .ingest_transcript_file(
            &tp_mid,
            "generic",
            Some("ses_mid_dream"),
            None,
            "/ws",
            "/ws",
            ActorRef::default(),
        )
        .unwrap();
    let prep_mid = prepare_dream(&state, ActorRef::default(), "host", true, None).unwrap();
    let run_mid = prep_mid["run_id"].as_str().unwrap().to_string();

    // New turn arrives mid-dream (turn_index = 2) AFTER prepare_dream!
    let mut f_mid = fs::OpenOptions::new().append(true).open(&tp_mid).unwrap();
    use std::io::Write;
    writeln!(
        f_mid,
        r#"{{"role":"user","content":"New turn arriving mid-dream","timestamp":"2026-02-12T08:05:00Z"}}"#
    )
    .unwrap();
    store
        .ingest_transcript_file(
            &tp_mid,
            "generic",
            Some("ses_mid_dream"),
            None,
            "/ws",
            "/ws",
            ActorRef::default(),
        )
        .unwrap();
    assert_eq!(
        store
            .get_transcript_session("ses_mid_dream")
            .unwrap()
            .unwrap()
            .turn_count,
        3
    );

    // Even if caller passes a higher watermark (99) or None, complete_dream caps to prepared watermark (1)!
    let mut inflated = BTreeMap::new();
    inflated.insert("ses_mid_dream".into(), 99i64);
    let comp_mid = complete_dream(
        &state,
        ActorRef::default(),
        &run_mid,
        vec![],
        Some(inflated),
        "mid-dream cap check",
    )
    .unwrap();
    assert_eq!(comp_mid["watermarks_advanced"], 1);
    assert_eq!(
        store
            .get_transcript_session("ses_mid_dream")
            .unwrap()
            .unwrap()
            .dreamed_up_to_turn,
        1,
        "mid-dream turn_index=2 must remain undreamed!"
    );
    // And verify doctor_verify parity on dream_runs.session_watermarks_json
    assert!(store.doctor_verify().unwrap().ok);

    // Fault-injection 500 error paths for new handlers (corrupt cache/index.db & current.wal)
    let index_db = dir.path().join("cache").join("index.db");
    fs::remove_file(&index_db).unwrap();
    fs::create_dir(&index_db).unwrap();
    assert_eq!(
        req_json(&app, "GET", "/api/v1/transcripts", None).await.0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        req_json(&app, "GET", "/api/v1/transcripts/ses_d1", None).await.0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        req_json(
            &app,
            "POST",
            "/api/v1/transcripts/search",
            Some(json!({"query": "repeatalpha"}))
        )
        .await
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        req_json(&app, "DELETE", "/api/v1/transcripts/ses_d1", None).await.0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        req_json(&app, "GET", "/api/v1/dream/status", None).await.0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        req_json(&app, "POST", "/api/v1/dream/manage", Some(json!({"action": "prepare"})))
            .await
            .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
}
