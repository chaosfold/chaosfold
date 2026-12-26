use axum::http::StatusCode;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_daemon::dream::{
    abort_dream, complete_dream, dream_status, prepare_dream, DreamProposalInput,
};
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::sync::Arc;
use crate::dream_and_transcripts_cov::{req_json, write_jsonl};

pub(crate) async fn run_dream_watermark_completion(
    app: &axum::Router,
    dir: &tempfile::TempDir,
    state: &AppState,
    store: &Arc<Store>,
    run1: &str,
    run2: &str,
) {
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
                user_turn_bitmap: String::new(),
                signal_turn_bitmap: String::new(),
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
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &tp_mid, host_hint: "generic", session_id_override: Some("ses_mid_dream"), workstream_id: None, cwd: "/ws", repo_root: "/ws", actor: ActorRef::default() })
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
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &tp_mid, host_hint: "generic", session_id_override: Some("ses_mid_dream"), workstream_id: None, cwd: "/ws", repo_root: "/ws", actor: ActorRef::default() })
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

#[test]
fn p2_02_p2_03_dream_prepare_enforces_hard_unicode_budget_and_clamps_omitted_signaled_watermarks() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();

    // Ingest 150 signaled turns with multibyte UTF-8 characters so both SQL window & total char cap trigger!
    let fp = dir.path().join("overflow_signaled.jsonl");
    let mut lines = String::new();
    for i in 0..150usize {
        lines.push_str(&format!(
            "{{\"role\":\"user\",\"timestamp\":\"2026-02-12T{:02}:{:02}:{:02}Z\",\"content\":\"That's wrong — always preserve invariant ±{i} across résumé/λ checkpoints and never skip omitted turns!\"}}\n",
            i / 3600,
            (i / 60) % 60,
            i % 60
        ));
    }
    fs::write(&fp, lines).unwrap();
    store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput {
            source_path: &fp,
            host_hint: "generic",
            session_id_override: Some("ses_overflow"),
            workstream_id: None,
            cwd: "/demo-lab",
            repo_root: "/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    assert_eq!(
        store
            .get_transcript_session("ses_overflow")
            .unwrap()
            .unwrap()
            .signal_count,
        150
    );

    // Round 1 under tight 5,000-char budget
    let prep1 = prepare_dream(&state, ActorRef::default(), "host", false, Some(5_000)).unwrap();
    let used1 = prep1["used_chars"].as_u64().unwrap() as usize;
    let actual_chars1 = prep1["packet"].to_string().chars().count();
    assert_eq!(used1, actual_chars1, "P2-03: used_chars must report Unicode char count");
    assert!(
        used1 <= 5_000,
        "P2-03: total compiled DreamPacket ({used1} chars) MUST NOT exceed budget_chars (5000)"
    );
    assert_eq!(prep1["truncated"], true);

    let wm1 = prep1["packet"]["gather"]["session_watermarks"]["ses_overflow"]
        .as_i64()
        .expect("covered session must advance through oldest signaled prefix");
    assert!(
        (0..149).contains(&wm1),
        "P2-02: clamped default watermark ({wm1}) must advance (> -1) without skipping omitted signaled turns (< 149)"
    );
    let run1 = prep1["run_id"].as_str().unwrap().to_string();
    complete_dream(&state, ActorRef::default(), &run1, vec![], None, "round 1").unwrap();
    assert_eq!(
        store
            .get_transcript_session("ses_overflow")
            .unwrap()
            .unwrap()
            .dreamed_up_to_turn,
        wm1
    );

    // Round 2 advances strictly further along the remaining undreamed prefix!
    let prep2 = prepare_dream(&state, ActorRef::default(), "host", false, Some(5_000)).unwrap();
    let used2 = prep2["used_chars"].as_u64().unwrap() as usize;
    assert!(used2 <= 5_000);
    let wm2 = prep2["packet"]["gather"]["session_watermarks"]["ses_overflow"]
        .as_i64()
        .expect("round 2 must continue advancing");
    assert!(
        wm2 > wm1 && wm2 < 149,
        "P2-02: round 2 must make strict monotonic forward progress (wm1={wm1}, wm2={wm2})"
    );
}
