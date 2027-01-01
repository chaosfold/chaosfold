use super::dream_and_transcripts_cov::{req_json, write_jsonl};
use axum::http::StatusCode;
use kernel_core::models::now_utc_rfc3339;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_daemon::auto_dream::{build_background_auto_dream_command, ProbedRunner};
use kernel_daemon::dream::prepare_dream;
use kernel_daemon::reflection::{
    apply_reflection_proposal, create_custom_proposal, run_reflection_scan, CustomProposalInput,
};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::{Store, TranscriptIngestInput};
use serde_json::json;
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use tempfile::tempdir;

#[tokio::test]
async fn s4_03_and_s4_12_prepare_dream_bounds_budget_evicted_sessions_and_skewed_signals() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();

    // Seed 20 unsignaled sessions with long cwd/content so a 4,000-char budget evicts tail sessions.
    for i in 0..20 {
        let p = dir.path().join(format!("sess_{:02}.jsonl", i));
        let pad = "a".repeat(220);
        write_jsonl(
            &p,
            &[
                json!({"role": "user", "timestamp": format!("2026-02-{:02}T01:00:00Z", 1 + (i % 20)), "content": format!("session {} prompt {}", i, pad)}),
                json!({"role": "assistant", "timestamp": format!("2026-02-{:02}T01:00:05Z", 1 + (i % 20)), "content": format!("session {} reply {}", i, pad)}),
            ],
        );
        store
            .ingest_transcript_file(TranscriptIngestInput {
                source_path: &p,
                host_hint: "generic",
                session_id_override: Some(&format!("ses_budget_{:02}", i)),
                workstream_id: None,
                cwd: &format!("/demo-lab/long-workspace-path-segment-{:02}-{}", i, "x".repeat(40)),
                repo_root: "/demo-lab",
                actor: ActorRef::default(),
            })
            .unwrap();
    }

    let prep = prepare_dream(&state, ActorRef::default(), "test-exec", true, Some(4_000)).unwrap();
    let used = prep["used_chars"].as_u64().unwrap() as usize;
    let actual_chars = prep["packet"].to_string().chars().count();
    assert_eq!(used, actual_chars);
    assert!(
        used <= 4_000,
        "serialized dream packet ({used}) must strictly obey 4,000-char budget"
    );
    let surviving_ids: HashSet<String> = prep["packet"]["gather"]["undreamed_sessions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["session_id"].as_str().map(ToString::to_string))
        .collect();
    let covered_ids: HashSet<String> = prep["sessions_covered"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str().map(ToString::to_string))
        .collect();
    let wm_ids: HashSet<String> = prep["packet"]["gather"]["session_watermarks"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    assert!(
        covered_ids.is_subset(&surviving_ids),
        "evicted sessions must never be marked covered: covered={covered_ids:?}, surviving={surviving_ids:?}"
    );
    assert_eq!(wm_ids, covered_ids);
    assert!(
        surviving_ids.len() < 20,
        "test fixture should force eviction under 4,000-char budget"
    );
    assert_eq!(prep["truncated"], json!(true));
}

#[tokio::test]
async fn stage_a_signaled_dream_sessions_advance_under_4000_char_budget() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();

    // Seed 15 signaled sessions whose combined session summaries exceed 4,000 chars.
    for i in 0..15 {
        let p = dir.path().join(format!("sig_sess_{:02}.jsonl", i));
        write_jsonl(
            &p,
            &[
                json!({"role": "user", "timestamp": format!("2026-02-{:02}T01:00:00Z", 1 + i), "content": format!("Must always verify invariant {} before merge", i)}),
                json!({"role": "assistant", "timestamp": format!("2026-02-{:02}T01:00:05Z", 1 + i), "content": format!("Confirmed invariant {}", i)}),
            ],
        );
        store
            .ingest_transcript_file(TranscriptIngestInput {
                source_path: &p,
                host_hint: "generic",
                session_id_override: Some(&format!("ses_sig_budget_{:02}", i)),
                workstream_id: None,
                cwd: &format!("/demo-lab/signaled-workspace-{:02}-{}", i, "y".repeat(45)),
                repo_root: "/demo-lab",
                actor: ActorRef::default(),
            })
            .unwrap();
    }

    // Two consecutive prepare -> complete rounds MUST make strictly monotonic forward progress.
    let mut completed_sessions = HashSet::new();
    for round in 0..2 {
        let prep = prepare_dream(&state, ActorRef::default(), "stage-a", true, Some(4_000)).unwrap();
        let used = prep["used_chars"].as_u64().unwrap() as usize;
        assert!(used <= 4_000, "round {round} exceeded 4,000-char budget: {used}");
        let covered: Vec<String> = prep["sessions_covered"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str().map(ToString::to_string))
            .collect();
        assert!(
            !covered.is_empty(),
            "round {round} must preserve at least one signaled session + slice for forward progress"
        );
        let surviving_set: HashSet<String> = prep["packet"]["gather"]["undreamed_sessions"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v["session_id"].as_str().map(ToString::to_string))
            .collect();
        let slices = prep["packet"]["gather"]["high_signal_slices"]
            .as_array()
            .unwrap();
        assert!(
            !slices.is_empty(),
            "round {round} must preserve surviving session high_signal_slices"
        );
        for sl in slices {
            let anchor = sl["anchor_ref"].as_str().unwrap();
            let (anchor_sid, _) = anchor.rsplit_once('#').unwrap();
            assert!(
                surviving_set.contains(anchor_sid),
                "evicted session slice '{anchor}' must not remain in high_signal_slices"
            );
        }
        let run_id = prep["run_id"].as_str().unwrap();
        kernel_daemon::dream::complete_dream(
            &state,
            ActorRef::default(),
            run_id,
            vec![],
            None,
            "progress",
        )
        .unwrap();
        for sid in covered {
            assert!(completed_sessions.insert(sid), "must advance new sessions each round");
        }
    }
    assert!(completed_sessions.len() >= 2);
}

#[tokio::test]
async fn stage_a_legacy_ws_view_ratchet_and_scope_keyword_guard() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    // 1. Seed workstream `alpha` and dataset `data://ws/alpha/metrics`.
    let (st_ws, _) = req_json(
        &app,
        "POST",
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "alpha",
            "title": "Alpha",
            "goal": "Legacy view update test",
            "scope": "project:demo-lab/alpha"
        })),
    )
    .await;
    assert_eq!(st_ws, StatusCode::OK);

    let (st_put_ds, _) = req_json(
        &app,
        "POST",
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/metrics",
            "workstream": "alpha",
            "format": "json",
            "content": "[{\"service\":\"SVC-A\",\"p99_ms\":12.5}]"
        })),
    )
    .await;
    assert_eq!(st_put_ds, StatusCode::OK);

    // 2. Commit a pre-W2 legacy view whose stored body uses shorthand `"@ws/metrics"` with `base_coverage`.
    let legacy_body = serde_json::to_string(&json!({
        "schema_v": 1,
        "title": "Legacy Panel",
        "inputs": { "v": "@ws/metrics" },
        "queries": {
            "main": {
                "sql": "SELECT service, p99_ms FROM v",
                "base_coverage": { "input": "v" }
            }
        },
        "blocks": [{
            "id": "tbl", "type": "data_table", "query": "main", "row_key": "service",
            "columns": [{ "key": "service", "label": "Service" }, { "key": "p99_ms", "label": "P99" }]
        }]
    }))
    .unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab/alpha"),
            vec![OpPayload::RecipeUpsert {
                id: "rcp_legacy_ws_view".into(),
                uri: "view://ws/alpha/legacy_panel".into(),
                title: "Legacy Panel".into(),
                description: "Pre-W2 legacy view".into(),
                tier: "view_v1".into(),
                body: legacy_body,
                input_assets: vec!["data://ws/alpha/metrics".into()],
                output_asset: String::new(),
                version: 1,
                assertions: json!([]),
                provenance: json!({ "workstream_slug": "alpha", "mount": "ws" }),
                verification_status: "verified".into(),
                timestamp: now_utc_rfc3339(),
            }],
        )
        .unwrap();

    // 3. Updating that legacy view via BOTH `view check` and `view put` with `--scope project`
    //    must succeed (canonicalizing legacy `@ws/metrics` before ratchet) AND never persist
    //    literal `"project"` as `scope_id`.
    let updated_spec = json!({
        "schema_v": 1,
        "title": "Updated Legacy Panel",
        "inputs": { "v": "@ws/metrics" },
        "queries": {
            "main": {
                "sql": "SELECT service, p99_ms FROM v ORDER BY service",
                "base_coverage": { "input": "v" }
            }
        },
        "blocks": [{
            "id": "tbl", "type": "data_table", "query": "main", "row_key": "service",
            "columns": [{ "key": "service", "label": "Service" }, { "key": "p99_ms", "label": "P99" }]
        }]
    });
    let updated_spec_json = serde_json::to_string(&updated_spec).unwrap();
    let (st_chk, v_chk) = req_json(
        &app,
        "POST",
        "/api/v1/views/manage",
        Some(json!({
            "action": "check",
            "target": "@ws/legacy_panel",
            "workstream": "alpha",
            "scope": "project",
            "content": updated_spec_json
        })),
    )
    .await;
    assert_eq!(st_chk, StatusCode::OK, "legacy view check failed: {v_chk}");
    assert_eq!(v_chk["ok"], json!(true));
    assert_eq!(v_chk["mode"], json!("draft_check"));

    let (st_put, v_put) = req_json(
        &app,
        "POST",
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/legacy_panel",
            "workstream": "alpha",
            "scope": "project",
            "content": updated_spec_json
        })),
    )
    .await;
    assert_eq!(st_put, StatusCode::OK, "legacy view put failed: {v_put}");
    let saved = store
        .get_recipe_by_id_or_uri("view://ws/alpha/legacy_panel")
        .unwrap()
        .unwrap();
    assert_eq!(saved.scope_id, "project:demo-lab/alpha");
    assert_eq!(saved.version, 2);

    // 4. Draft vs publish scope parity for a NEW `@ws/alpha/*` view referencing a project-scoped
    //    shared dataset when caller `active_scope` ("personal") differs from `owner_ws.scope_id`
    //    ("project:demo-lab/alpha") and `scope = "project"` is supplied.
    let (st_shared_ds, v_shared_ds) = req_json(
        &app,
        "POST",
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/alpha_only",
            "scope": "project:demo-lab/alpha",
            "format": "json",
            "content": "[{\"service\":\"SVC-A\",\"p99_ms\":9.1}]"
        })),
    )
    .await;
    assert_eq!(st_shared_ds, StatusCode::OK, "seed shared ds: {v_shared_ds}");
    let new_ws_spec = serde_json::to_string(&json!({
        "schema_v": 1,
        "title": "Alpha Scoped Panel",
        "inputs": { "a": "data://shared/ops/alpha_only" },
        "queries": { "main": { "sql": "SELECT service, p99_ms FROM a" } },
        "blocks": [{
            "id": "tbl", "type": "data_table", "query": "main", "row_key": "service",
            "columns": [{ "key": "service", "label": "Service" }, { "key": "p99_ms", "label": "P99" }]
        }]
    }))
    .unwrap();
    let (st_new_chk, v_new_chk) = req_json(
        &app,
        "POST",
        "/api/v1/views/manage",
        Some(json!({
            "action": "check",
            "target": "view://ws/alpha/new_panel",
            "scope": "project",
            "content": new_ws_spec
        })),
    )
    .await;
    assert_eq!(st_new_chk, StatusCode::OK, "new @ws view check failed: {v_new_chk}");
    let (st_new_put, v_new_put) = req_json(
        &app,
        "POST",
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "view://ws/alpha/new_panel",
            "scope": "project",
            "content": new_ws_spec
        })),
    )
    .await;
    assert_eq!(st_new_put, StatusCode::OK, "new @ws view put failed: {v_new_put}");
    let saved_new = store
        .get_recipe_by_id_or_uri("view://ws/alpha/new_panel")
        .unwrap()
        .unwrap();
    assert_eq!(saved_new.scope_id, "project:demo-lab/alpha");
}

#[tokio::test]
async fn stage_a_staged_disabled_cp_backend_still_fences_live_retiring_transcript() {
    let dir = tempdir().unwrap();
    let dp_root = dir.path().join("dp-remote");
    let cp_root = dir.path().join("cp-remote");
    std::fs::create_dir_all(&dp_root).unwrap();
    std::fs::create_dir_all(&cp_root).unwrap();
    // Simulate `sync init --key-file` staging window: `sync.backend = "opendal"`, `sync.enabled = false`.
    std::fs::write(
        dir.path().join("config.toml"),
        format!(
            "[mounts.dp]\nbackend = \"fs\"\nroot = {:?}\naccess_mode = \"read_write\"\n\n\
             [sync]\nenabled = false\nbackend = \"opendal\"\n\n\
             [sync.opendal]\nprovider = \"fs\"\nroot = {:?}\n\n\
             [data_plane]\nmode = \"opendal\"\nshare_sync_opendal = false\nmount_name = \"dp\"\n\
             sync_transcripts = true\ntranscript_encryption = \"none\"\nsync_tables = false\n",
            dp_root.to_string_lossy(),
            cp_root.to_string_lossy(),
        ),
    )
    .unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let p = dir.path().join("t.jsonl");
    write_jsonl(
        &p,
        &[json!({"role": "user", "timestamp": "2026-02-10T00:00:00Z", "content": "keep retiring fenced"})],
    );
    let ing = store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &p,
            host_hint: "generic",
            session_id_override: Some("ses_stage_fence"),
            workstream_id: None,
            cwd: "/demo-lab",
            repo_root: "/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    let chunk_id = ing.chunk_id.unwrap();

    // First DP sync uploads the transcript chunk.
    let rep1 = kernel_daemon::data_plane::sync_data_plane(
        &store,
        kernel_daemon::data_plane::DataPlaneSyncRequest {
            sync_transcripts: Some(true),
            sync_tables: Some(false),
            sync_todo_images: Some(false),
            rekey: false,
            verify_remote_budget: None,
            expected_key_fingerprint: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(rep1.transcripts_pushed, 1);

    let objs = store.list_transcript_remote_objects("ses_stage_fence").unwrap();
    assert_eq!(objs.len(), 1);
    let old_key = objs[0].remote_key.clone();
    let old_dest = objs[0].destination_id.clone();
    let old_hash = objs[0].blake3_hash.clone();

    // Mark old object `retiring` alongside a surviving replacement copy at `new_key`.
    let new_key = format!("{}-replacement", old_key);
    std::fs::copy(dp_root.join(&old_key), dp_root.join(&new_key)).unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::TranscriptRemoteObjectRecorded {
                    destination_id: old_dest.clone(),
                    remote_key: new_key,
                    session_id: "ses_stage_fence".into(),
                    chunk_id: chunk_id.clone(),
                    blake3_hash: old_hash.clone(),
                    encrypted: false,
                    state: Some("uploaded".into()),
                    key_fingerprint: None,
                    timestamp: now_utc_rfc3339(),
                },
                OpPayload::TranscriptRemoteObjectRecorded {
                    destination_id: old_dest,
                    remote_key: old_key.clone(),
                    session_id: "ses_stage_fence".into(),
                    chunk_id,
                    blake3_hash: old_hash,
                    encrypted: false,
                    state: Some("retiring".into()),
                    key_fingerprint: None,
                    timestamp: now_utc_rfc3339(),
                },
            ],
        )
        .unwrap();

    // Standalone DP sync while `sync.enabled = false` & `sync.backend = "opendal"` MUST NOT delete `old_key`!
    let rep2 = kernel_daemon::data_plane::sync_data_plane(
        &store,
        kernel_daemon::data_plane::DataPlaneSyncRequest {
            sync_transcripts: Some(true),
            sync_tables: Some(false),
            sync_todo_images: Some(false),
            rekey: false,
            verify_remote_budget: None,
            expected_key_fingerprint: None,
        },
    )
    .await
    .unwrap();
    assert!(
        dp_root.join(&old_key).is_file(),
        "retiring remote transcript copy must remain fenced while CP backend is configured (staged disabled); report={rep2:?}"
    );
}

#[test]
fn s4_06_background_auto_dream_command_pins_space_env_and_flag() {
    let runner = ProbedRunner {
        kind: "codex".into(),
        binary_path: "/usr/local/bin/codex".into(),
        args_prefix: vec!["exec".into()],
    };
    let cmd = build_background_auto_dream_command(Path::new("/tmp/demo-cf"), "team-alpha", &runner);
    let envs: Vec<(String, Option<String>)> = cmd
        .get_envs()
        .map(|(k, v)| {
            (
                k.to_string_lossy().to_string(),
                v.map(|val| val.to_string_lossy().to_string()),
            )
        })
        .collect();
    assert!(envs
        .iter()
        .any(|(k, v)| k == "CHAOSFOLD_HOME" && v.as_deref() == Some("/tmp/demo-cf")));
    assert!(envs
        .iter()
        .any(|(k, v)| k == "CHAOSFOLD_SPACE" && v.as_deref() == Some("team-alpha")));
    let args: Vec<String> = cmd
        .get_args()
        .map(|a| a.to_string_lossy().to_string())
        .collect();
    let prompt = args.last().expect("prompt arg");
    assert!(prompt.contains("--space team-alpha dream prepare"));
    assert!(prompt.contains("--space team-alpha dream complete"));
}

#[tokio::test]
async fn s4_05_reflection_apply_rejects_malformed_edge_and_emits_authoritative_sse() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);
    let now = now_utc_rfc3339();

    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::MemoryUpsert {
                    id: "mem_s405".into(),
                    key: "workspace.s405".into(),
                    name: "s405".into(),
                    title: "S4_05 Node".into(),
                    layer: "abstract".into(),
                    status: "active".into(),
                    is_init: true,
                    freshness_profile: "conceptual".into(),
                    description: "Node".into(),
                    body: "Body".into(),
                    base_op_id: String::new(),
                    causality: None,
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: "router".into(),
                    stage: String::new(),
                    actionability: "high".into(),
                    recurrence_count: 1,
                    last_updated_at: now.clone(),
                    last_confirmed_at: Some(now.clone()),
                    verification_status: "verified".into(),
                    provenance: json!({}),
                },
                OpPayload::LearningCapture {
                    id: "lrn_s405_arch".into(),
                    external_dl_id: None,
                    learning_type: "observation".into(),
                    summary: "Noisy observation to archive".into(),
                    details: String::new(),
                    why_reusable: String::new(),
                    pattern_key: String::new(),
                    source_slug: String::new(),
                    source_sections: String::new(),
                    source_workstream_id: None,
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                    timestamp: now.clone(),
                },
                OpPayload::WorkstreamUpsert {
                    id: "ws_s405".into(),
                    slug: "s405-ws".into(),
                    title: "S405 WS".into(),
                    status: "active".into(),
                    goal: "Goal".into(),
                    current_state: String::new(),
                    next_steps: vec![],
                    decisions: vec![],
                    open_questions: vec![],
                    cautions: vec![],
                    blockers: vec![],
                    repo_refs: vec![],
                    touched_files: vec![],
                    canvas_layout: json!({}),
                    provenance: json!({}),
                    timestamp: now.clone(),
                },
            ],
        )
        .unwrap();

    // 1. Malformed add_edge (bad kind, empty dst, self-edge) MUST fail with 400 and stay pending.
    for (title, payload) in [
        ("Bad kind", json!({ "kind": "bogus_edge", "dst": "workspace.other" })),
        ("Empty dst", json!({ "kind": "load_next", "dst": "   " })),
        ("Self edge", json!({ "kind": "load_next", "dst": "workspace.s405" })),
    ] {
        let p = create_custom_proposal(
            &state,
            ActorRef::default(),
            CustomProposalInput {
                kind: "add_edge".into(),
                title: title.into(),
                rationale: "test".into(),
                target_memory_key: "workspace.s405".into(),
                payload,
                ..Default::default()
            },
        )
        .unwrap();
        let (st, _) = req_json(&app, "POST", &format!("/api/v1/reflections/{}/apply", p.id), None).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "malformed add_edge '{}' must fail 400", title);
        assert_eq!(
            store.get_reflection_proposal(&p.id).unwrap().unwrap().status,
            "pending"
        );
    }

    // 2. archive_learning emits reflection_applied + learning_updated, NEVER bogus memory_upserted.
    let mut rx = state.events_tx.subscribe();
    let p_arch = create_custom_proposal(
        &state,
        ActorRef::default(),
        CustomProposalInput {
            kind: "archive_learning".into(),
            title: "Archive noisy".into(),
            rationale: "cleanup".into(),
            target_memory_key: "inbox:archive".into(),
            payload: json!({}),
            source_learning_ids: vec!["lrn_s405_arch".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let _ = rx.try_recv(); // drain reflection_created
    let (st_arch, _) =
        req_json(&app, "POST", &format!("/api/v1/reflections/{}/apply", p_arch.id), None).await;
    assert_eq!(st_arch, StatusCode::OK);
    let mut events_arch = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events_arch.push((ev.event_type, ev.entity_id));
    }
    assert!(events_arch.iter().any(|(t, id)| t == "reflection_applied" && id == &p_arch.id));
    assert!(events_arch.iter().any(|(t, id)| t == "learning_updated" && id == "lrn_s405_arch"));
    assert!(
        !events_arch.iter().any(|(t, _)| t == "memory_upserted"),
        "archive_learning must NOT emit memory_upserted: {events_arch:?}"
    );

    // 3. Re-applying an already-applied proposal emits ZERO duplicate SSE events.
    let (st_dup, _) =
        req_json(&app, "POST", &format!("/api/v1/reflections/{}/apply", p_arch.id), None).await;
    assert_eq!(st_dup, StatusCode::OK);
    assert!(rx.try_recv().is_err(), "idempotent double-apply must emit zero SSE events");

    // 4. update_ws_cautions emits workstream_updated + reflection_applied, NEVER bogus memory_upserted.
    let p_ws = create_custom_proposal(
        &state,
        ActorRef::default(),
        CustomProposalInput {
            kind: "update_ws_cautions".into(),
            title: "Pin caution".into(),
            rationale: "guard".into(),
            target_memory_key: "ws:s405-ws".into(),
            payload: json!({ "workstream_slug": "s405-ws", "cautions": ["Always run tests"] }),
            ..Default::default()
        },
    )
    .unwrap();
    let _ = rx.try_recv(); // drain reflection_created
    let (st_ws, _) =
        req_json(&app, "POST", &format!("/api/v1/reflections/{}/apply", p_ws.id), None).await;
    assert_eq!(st_ws, StatusCode::OK);
    let mut events_ws = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events_ws.push((ev.event_type, ev.entity_id));
    }
    assert!(events_ws.iter().any(|(t, id)| t == "workstream_updated" && id == "ws_s405"));
    assert!(events_ws.iter().any(|(t, id)| t == "reflection_applied" && id == &p_ws.id));
    assert!(
        !events_ws.iter().any(|(t, _)| t == "memory_upserted"),
        "update_ws_cautions must NOT emit memory_upserted: {events_ws:?}"
    );

    // 5. Malformed non-string cautions array entries -> 400 (must NOT wipe existing cautions).
    let p_ws_bad = create_custom_proposal(
        &state,
        ActorRef::default(),
        CustomProposalInput {
            kind: "update_ws_cautions".into(),
            title: "Malformed caution entry".into(),
            rationale: "guard".into(),
            target_memory_key: "ws:s405-ws".into(),
            payload: json!({ "workstream_slug": "s405-ws", "cautions": [{"text": "retain"}] }),
            ..Default::default()
        },
    )
    .unwrap();
    let (st_ws_bad, _) = req_json(
        &app,
        "POST",
        &format!("/api/v1/reflections/{}/apply", p_ws_bad.id),
        None,
    )
    .await;
    assert_eq!(st_ws_bad, StatusCode::BAD_REQUEST);
    let ws_after = store
        .get_workstream_by_id_or_slug("s405-ws")
        .unwrap()
        .unwrap();
    assert_eq!(ws_after.cautions, vec!["Always run tests".to_string()]);

    // 6. add_alias targeting memory by raw `mem.id` resolves canonical key in `memory_upserted` SSE.
    let p_alias_id = create_custom_proposal(
        &state,
        ActorRef::default(),
        CustomProposalInput {
            kind: "add_alias".into(),
            title: "Alias by raw ID".into(),
            rationale: "sse canonical key".into(),
            target_memory_key: "mem_s405".into(),
            payload: json!({ "aliases": ["canonical-sse-alias"] }),
            ..Default::default()
        },
    )
    .unwrap();
    while rx.try_recv().is_ok() {}
    let (st_alias, _) = req_json(
        &app,
        "POST",
        &format!("/api/v1/reflections/{}/apply", p_alias_id.id),
        None,
    )
    .await;
    assert_eq!(st_alias, StatusCode::OK);
    let mut events_alias = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events_alias.push((ev.event_type, ev.entity_id));
    }
    assert!(
        events_alias
            .iter()
            .any(|(t, id)| t == "memory_upserted" && id == "workspace.s405"),
        "expected canonical memory key in SSE: {events_alias:?}"
    );
    assert!(
        !events_alias
            .iter()
            .any(|(t, id)| t == "memory_upserted" && id == "mem_s405"),
        "must NOT emit raw memory_id in memory_upserted SSE: {events_alias:?}"
    );
}

#[tokio::test]
async fn s4_14_fix_stale_confirm_fresh_closes_stale_trace_and_init_root() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();

    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::MemoryUpsert {
                    id: "mem_s414_init".into(),
                    key: "workspace.s414-init".into(),
                    name: "s414-init".into(),
                    title: "Stale Init Root".into(),
                    layer: "abstract".into(),
                    status: "active".into(),
                    is_init: true,
                    freshness_profile: "volatile".into(),
                    description: "Volatile root".into(),
                    body: "Body".into(),
                    base_op_id: String::new(),
                    causality: None,
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: "router".into(),
                    stage: String::new(),
                    actionability: "high".into(),
                    recurrence_count: 1,
                    last_updated_at: "2025-01-01T00:00:00Z".into(),
                    last_confirmed_at: None,
                    verification_status: "verified".into(),
                    provenance: json!({}),
                },
                OpPayload::MemoryUpsert {
                    id: "mem_s414_traced".into(),
                    key: "workspace.s414-traced".into(),
                    name: "s414-traced".into(),
                    title: "Traced Stale Leaf".into(),
                    layer: "detail".into(),
                    status: "active".into(),
                    is_init: false,
                    freshness_profile: "conceptual".into(),
                    description: "Flagged stale in trace".into(),
                    body: "Body".into(),
                    base_op_id: String::new(),
                    causality: None,
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: "note".into(),
                    stage: String::new(),
                    actionability: "medium".into(),
                    recurrence_count: 1,
                    last_updated_at: "2026-01-01T00:00:00Z".into(),
                    last_confirmed_at: None,
                    verification_status: "verified".into(),
                    provenance: json!({}),
                },
            ],
        )
        .unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::RecallTraceUpsert {
                trace_id: "trc_s414".into(),
                session_id: Some("test-session".into()),
                question: "How does s414 work?".into(),
                step: Some(json!({"kind": "feedback_target", "target_keys": ["workspace.s414-traced"]})),
                outcome: Some("stale".into()),
                notes: Some("Please verify freshness".into()),
                missing_target: None,
                timestamp: "2026-01-10T00:00:00Z".into(),
            }],
        )
        .unwrap();

    let created1 = run_reflection_scan(&state, ActorRef::default()).unwrap();
    let fix_stale_1: Vec<_> = created1.iter().filter(|p| p.kind == "fix_stale").collect();
    assert_eq!(fix_stale_1.len(), 2);

    // Approve both `fix_stale` proposals with `confirm_fresh: true` (updates `last_confirmed_at` only).
    for prop in &fix_stale_1 {
        apply_reflection_proposal(&state, ActorRef::default(), &prop.id)
            .await
            .unwrap();
    }

    // Re-running reflection scan MUST NOT recreate either `fix_stale` proposal!
    let created2 = run_reflection_scan(&state, ActorRef::default()).unwrap();
    let fix_stale_2: Vec<_> = created2.iter().filter(|p| p.kind == "fix_stale").collect();
    assert!(
        fix_stale_2.is_empty(),
        "confirmed memories must not re-trigger fix_stale proposals: {fix_stale_2:?}"
    );
}

#[tokio::test]
async fn s4_04_and_s4_15_error_status_fidelity_and_list_error_propagation() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    // 1. Dream complete with secret payload -> 422 (NOT 400).
    let (st_prep, v_prep) = req_json(
        &app,
        "POST",
        "/api/v1/dream/manage",
        Some(json!({ "action": "prepare", "executor": "s404" })),
    )
    .await;
    assert_eq!(st_prep, StatusCode::OK);
    let run_id = v_prep["run_id"].as_str().unwrap().to_string();

    let (st_secret, v_secret) = req_json(
        &app,
        "POST",
        "/api/v1/dream/manage",
        Some(json!({
            "action": "complete",
            "run_id": run_id,
            "proposals": [{
                "kind": "add_alias",
                "title": "Leak ghp_abcdefghijklmnopqrstuvwxyz0123456789",
                "target_memory_key": "workspace.demo"
            }]
        })),
    )
    .await;
    assert_eq!(st_secret, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(v_secret["error"], json!("secret_detected"));

    // 2. Abort active run -> 200; aborting it again -> 409 (NOT 400); aborting missing -> 404.
    let (st_abort1, _) = req_json(
        &app,
        "POST",
        "/api/v1/dream/manage",
        Some(json!({ "action": "abort", "run_id": run_id })),
    )
    .await;
    assert_eq!(st_abort1, StatusCode::OK);
    let (st_abort2, _) = req_json(
        &app,
        "POST",
        "/api/v1/dream/manage",
        Some(json!({ "action": "abort", "run_id": run_id })),
    )
    .await;
    assert_eq!(st_abort2, StatusCode::CONFLICT);
    let (st_abort_missing, _) = req_json(
        &app,
        "POST",
        "/api/v1/dream/manage",
        Some(json!({ "action": "abort", "run_id": "drm_nonexistent" })),
    )
    .await;
    assert_eq!(st_abort_missing, StatusCode::NOT_FOUND);

    // 3. Reflection apply secret_detected -> 422; storage failure -> 500 (NOT 400).
    //    Seed a pending proposal before registering a custom secret in credentials.toml so
    //    `apply_reflection` hits `CoreError::SecretDetected` at commit time.
    let p_secret = create_custom_proposal(
        &state,
        ActorRef::default(),
        CustomProposalInput {
            kind: "promote_learning".into(),
            title: "Secret body".into(),
            rationale: "test".into(),
            target_memory_key: "workspace.s404-sec".into(),
            payload: json!({
                "title": "Sec",
                "description": "Desc",
                "body": "Token custom_s404_secret_token_998877"
            }),
            ..Default::default()
        },
    )
    .unwrap();
    std::fs::write(
        dir.path().join("credentials.toml"),
        "[mounts.demo_s3]\naccess_key_id = \"demo_s404_id_112233\"\nsecret_access_key = \"custom_s404_secret_token_998877\"\n",
    )
    .unwrap();
    let _ = store.live_security();
    let (st_ref_sec, v_ref_sec) = req_json(
        &app,
        "POST",
        &format!("/api/v1/reflections/{}/apply", p_secret.id),
        None,
    )
    .await;
    assert_eq!(st_ref_sec, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(v_ref_sec["error"], json!("secret_detected"));

    // 3b. Direct reflection create with secret -> 422 (NOT 500); malformed non-string add_edge
    //     kind or non-string cautions array entries -> 400.
    let (st_create_sec, v_create_sec) = req_json(
        &app,
        "POST",
        "/api/v1/reflections",
        Some(json!({
            "kind": "add_alias",
            "title": "Secret ghp_abcdefghijklmnopqrstuvwxyz0123456789",
            "target_memory_key": "workspace.s404-sec"
        })),
    )
    .await;
    assert_eq!(st_create_sec, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(v_create_sec["error"], json!("secret_detected"));

    let p_bad_kind = create_custom_proposal(
        &state,
        ActorRef::default(),
        CustomProposalInput {
            kind: "add_edge".into(),
            title: "Non-string edge kind".into(),
            rationale: "test".into(),
            target_memory_key: "workspace.s404-sec".into(),
            payload: json!({ "kind": 17, "dst": "workspace.other" }),
            ..Default::default()
        },
    )
    .unwrap();
    let (st_bad_kind, _) = req_json(
        &app,
        "POST",
        &format!("/api/v1/reflections/{}/apply", p_bad_kind.id),
        None,
    )
    .await;
    assert_eq!(st_bad_kind, StatusCode::BAD_REQUEST);

    // 4. S4_15 + S4_04 storage failure: Dropping backing tables must return HTTP 500 on manage
    //    list/get/dismiss actions (NOT 200/404) AND HTTP 500 on reflection apply storage error.
    {
        let conn = rusqlite::Connection::open(store.cache_dir().join("index.db")).unwrap();
        conn.execute_batch(
            "DROP TABLE todos;
             DROP TABLE workstreams;
             DROP TABLE workstream_refs;
             DROP TABLE reflection_proposals;
             DROP TABLE recipes;
             DROP TABLE assets;
             DROP TABLE asset_candidates;",
        )
        .unwrap();
    }
    let (st_ref_500, _) = req_json(
        &app,
        "POST",
        &format!("/api/v1/reflections/{}/apply", p_secret.id),
        None,
    )
    .await;
    assert_eq!(st_ref_500, StatusCode::INTERNAL_SERVER_ERROR);
    for (uri, body) in [
        ("/api/v1/todos/manage", json!({ "action": "list" })),
        ("/api/v1/workstreams/manage", json!({ "action": "list" })),
        ("/api/v1/workstreams/manage", json!({ "action": "get", "slug": "demo" })),
        ("/api/v1/workstreams/manage", json!({ "action": "get_ref", "ref_name": "ref_missing" })),
        ("/api/v1/reflections/manage", json!({ "action": "list" })),
        ("/api/v1/query", json!({ "action": "list_recipes" })),
        ("/api/v1/assets/manage", json!({ "action": "discover" })),
        ("/api/v1/assets/manage", json!({ "action": "candidates" })),
        ("/api/v1/assets/manage", json!({ "action": "dismiss_candidate", "path": "/demo-lab/a.csv" })),
        ("/api/v1/assets/manage", json!({ "action": "list_objects", "asset_id": "ast_1" })),
    ] {
        let (st, _) = req_json(&app, "POST", uri, Some(body)).await;
        assert_eq!(
            st,
            StatusCode::INTERNAL_SERVER_ERROR,
            "{uri} list action must propagate store errors as HTTP 500 instead of 200 []"
        );
    }
}

#[tokio::test]
async fn stage_b_cross_file_contracts_cas_scope_tags_and_classify_plan() {
    use axum::body::{to_bytes, Body};
    use axum::http::Request;
    use tower::ServiceExt;

    let dir = tempdir().unwrap();
    let other_cwd = dir.path().join("other-repo");
    std::fs::create_dir_all(&other_cwd).unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    let req_with_headers = |app: axum::Router,
                            uri: &'static str,
                            hdrs: Vec<(&'static str, String)>,
                            body: serde_json::Value| async move {
        let mut builder = Request::builder()
            .method("POST")
            .uri(uri)
            .header("content-type", "application/json");
        for (k, v) in hdrs {
            builder = builder.header(k, v);
        }
        let req = builder
            .body(Body::from(serde_json::to_vec(&body).unwrap()))
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let val: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or(json!({}));
        (status, val)
    };

    // 1. X-Kernel-Scope MUST take precedence over X-Kernel-Cwd on data ls & view scaffold.
    let (st_put_ds, v_put_ds) = req_json(
        &app,
        "POST",
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/scope_override_tbl",
            "scope": "project:demo-lab/override",
            "format": "json",
            "content": "[{\"service\":\"SVC-A\",\"p99_ms\":14.2}]"
        })),
    )
    .await;
    assert_eq!(st_put_ds, StatusCode::OK, "seed dataset: {v_put_ds}");

    let scope_cwd_hdrs = vec![
        ("x-kernel-scope", "project:demo-lab/override".to_string()),
        ("x-kernel-cwd", other_cwd.to_string_lossy().to_string()),
    ];
    let (st_ls, v_ls) = req_with_headers(
        app.clone(),
        "/api/v1/data/manage",
        scope_cwd_hdrs.clone(),
        json!({ "action": "ls" }),
    )
    .await;
    assert_eq!(st_ls, StatusCode::OK, "data ls failed: {v_ls}");
    let uris: Vec<&str> = v_ls["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|d| d["uri"].as_str())
        .collect();
    assert!(
        uris.contains(&"data://shared/ops/scope_override_tbl"),
        "X-Kernel-Scope dataset missing when X-Kernel-Cwd points elsewhere: {v_ls}"
    );
    let (st_scaf, v_scaf) = req_with_headers(
        app.clone(),
        "/api/v1/views/manage",
        scope_cwd_hdrs.clone(),
        json!({ "action": "scaffold", "target": "@shared/ops/scope_override_tbl" }),
    )
    .await;
    assert_eq!(st_scaf, StatusCode::OK, "view scaffold failed: {v_scaf}");

    // 2. `skill save --scope project` must resolve active scope instead of persisting "project".
    let sk_dir = dir.path().join("demo-skill");
    std::fs::create_dir_all(&sk_dir).unwrap();
    std::fs::write(
        sk_dir.join("SKILL.md"),
        "---\nname: demo-scope-skill\ndescription: scope guard test\n---\n# Body\n",
    )
    .unwrap();
    let (st_sk, v_sk) = req_with_headers(
        app.clone(),
        "/api/v1/skills/manage",
        scope_cwd_hdrs.clone(),
        json!({
            "action": "save",
            "path": sk_dir.to_string_lossy(),
            "scope": "project"
        }),
    )
    .await;
    assert_eq!(st_sk, StatusCode::OK, "skill save failed: {v_sk}");
    let saved_skill_uri = v_sk["uri"].as_str().unwrap();
    let saved_skill = store.get_asset(saved_skill_uri).unwrap().unwrap();
    assert_eq!(saved_skill.scope_id, "project:demo-lab/override");

    // 3. Mixed `view classify` plan applies BOTH rename_category & items atomically,
    //    and `view put` enforces explicit expected_revision while `view classify` rejects it.
    let make_view = |title: &str, cat: &str| {
        serde_json::to_string(&json!({
            "schema_v": 1,
            "title": title,
            "category": cat,
            "inputs": { "m": "data://shared/ops/scope_override_tbl" },
            "queries": { "main": { "sql": "SELECT service, p99_ms FROM m" } },
            "blocks": [{
                "id": "tbl", "type": "data_table", "query": "main", "row_key": "service",
                "columns": [{ "key": "service", "label": "Service" }, { "key": "p99_ms", "label": "P99" }]
            }]
        }))
        .unwrap()
    };
    for (target, title, cat) in [
        ("@shared/ops/v_rename", "V Rename", "OldOps/Core"),
        ("@shared/ops/v_item", "V Item", "Misc/A"),
    ] {
        let (st, v) = req_with_headers(
            app.clone(),
            "/api/v1/views/manage",
            scope_cwd_hdrs.clone(),
            json!({
                "action": "put",
                "target": target,
                "scope": "project:demo-lab/override",
                "content": make_view(title, cat)
            }),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "seed view {target}: {v}");
    }
    let (st_stale_vp, v_stale_vp) = req_with_headers(
        app.clone(),
        "/api/v1/views/manage",
        scope_cwd_hdrs.clone(),
        json!({
            "action": "put",
            "target": "@shared/ops/v_rename",
            "scope": "project:demo-lab/override",
            "expected_revision": "stale_rev_000",
            "content": make_view("V Rename 2", "OldOps/Core")
        }),
    )
    .await;
    assert_eq!(st_stale_vp, StatusCode::CONFLICT, "stale view put must 409: {v_stale_vp}");
    assert_eq!(v_stale_vp["error"], json!("revision_conflict"));

    let (st_bad_vc, _) = req_json(
        &app,
        "POST",
        "/api/v1/views/manage",
        Some(json!({
            "action": "classify",
            "target": "view://shared/ops/v_item",
            "category": "NewOps/Direct",
            "expected_revision": "rev_unsupported"
        })),
    )
    .await;
    assert_eq!(st_bad_vc, StatusCode::BAD_REQUEST);

    let (st_plan, v_plan) = req_json(
        &app,
        "POST",
        "/api/v1/views/manage",
        Some(json!({
            "action": "classify",
            "rename_category": { "from": "OldOps", "to": "NewOps" },
            "items": [{ "target": "view://shared/ops/v_item", "category": "NewOps/Direct" }]
        })),
    )
    .await;
    assert_eq!(st_plan, StatusCode::OK, "mixed classify plan failed: {v_plan}");
    assert_eq!(v_plan["updated"], json!(2));
    let v_r = store
        .get_recipe_by_id_or_uri("view://shared/ops/v_rename")
        .unwrap()
        .unwrap();
    let v_i = store
        .get_recipe_by_id_or_uri("view://shared/ops/v_item")
        .unwrap()
        .unwrap();
    assert_eq!(v_r.provenance["category"], json!("NewOps/Core"));
    assert_eq!(v_i.provenance["category"], json!("NewOps/Direct"));

    // 4. Clearing final asset tag with `tags: []` persists empty tags, and
    //    explicit `expected_revision` is enforced on asset register, lifecycle, and refresh.
    let csv_file = dir.path().join("metrics.csv");
    std::fs::write(&csv_file, "service,p99_ms\nSVC-A,11.2\n").unwrap();
    let src_url = format!("file://{}", csv_file.display());
    let (st_reg, v_reg) = req_json(
        &app,
        "POST",
        "/api/v1/assets/manage",
        Some(json!({
            "action": "register",
            "source_url": src_url,
            "tags": ["alpha"]
        })),
    )
    .await;
    assert_eq!(st_reg, StatusCode::OK, "register asset: {v_reg}");
    let ast_id = v_reg["asset_id"].as_str().unwrap().to_string();
    assert_eq!(store.get_asset(&ast_id).unwrap().unwrap().tags, vec!["alpha"]);

    let (st_clr, v_clr) = req_json(
        &app,
        "POST",
        "/api/v1/assets/manage",
        Some(json!({
            "action": "describe",
            "asset_id": ast_id,
            "tags": []
        })),
    )
    .await;
    assert_eq!(st_clr, StatusCode::OK, "clear final tag failed: {v_clr}");
    assert_eq!(v_clr["asset"]["tags"], json!([]));
    assert!(store.get_asset(&ast_id).unwrap().unwrap().tags.is_empty());

    let (st_reg_409, v_reg_409) = req_json(
        &app,
        "POST",
        "/api/v1/assets/manage",
        Some(json!({
            "action": "register",
            "source_url": src_url,
            "expected_revision": "stale_reg_rev"
        })),
    )
    .await;
    assert_eq!(st_reg_409, StatusCode::CONFLICT, "stale register must 409: {v_reg_409}");

    let (st_dis_409, v_dis_409) = req_json(
        &app,
        "POST",
        "/api/v1/assets/manage",
        Some(json!({
            "action": "disable",
            "asset_id": ast_id,
            "expected_revision": "stale_disable_rev"
        })),
    )
    .await;
    assert_eq!(st_dis_409, StatusCode::CONFLICT, "stale disable must 409: {v_dis_409}");
    assert_eq!(v_dis_409["error"], json!("revision_conflict"));

    let (st_ref_409, v_ref_409) = req_json(
        &app,
        "POST",
        "/api/v1/assets/manage",
        Some(json!({
            "action": "refresh",
            "asset_id": ast_id,
            "expected_revision": "stale_refresh_rev"
        })),
    )
    .await;
    assert_eq!(st_ref_409, StatusCode::CONFLICT, "stale refresh must 409: {v_ref_409}");

    let (st_cls_400, _) = req_json(
        &app,
        "POST",
        "/api/v1/assets/manage",
        Some(json!({
            "action": "classify",
            "asset_id": ast_id,
            "virtual_path": "Ops",
            "expected_revision": "rev_unsupported"
        })),
    )
    .await;
    assert_eq!(st_cls_400, StatusCode::BAD_REQUEST);

    // Dedicated `/api/v1/assets/classify` endpoint MUST also reject both body expected_revision
    // (including empty "") and If-Match with 400 Bad Request.
    let (st_cls_ep_400, _) = req_json(
        &app,
        "POST",
        "/api/v1/assets/classify",
        Some(json!({
            "asset_id": ast_id,
            "virtual_path": "Ops",
            "expected_revision": ""
        })),
    )
    .await;
    assert_eq!(st_cls_ep_400, StatusCode::BAD_REQUEST);
    let (st_cls_ifm_400, _) = req_with_headers(
        app.clone(),
        "/api/v1/assets/classify",
        vec![("if-match", "rev_hdr".to_string())],
        json!({ "asset_id": ast_id, "virtual_path": "Ops" }),
    )
    .await;
    assert_eq!(st_cls_ifm_400, StatusCode::BAD_REQUEST);

    // Empty `expected_revision: ""` sentinel MUST fail closed on duplicate view put / asset
    // register / lifecycle / refresh, and return 400 on view classify.
    let (st_empty_vp_409, _) = req_with_headers(
        app.clone(),
        "/api/v1/views/manage",
        scope_cwd_hdrs.clone(),
        json!({
            "action": "put",
            "target": "@shared/ops/v_rename",
            "scope": "project:demo-lab/override",
            "expected_revision": "",
            "content": make_view("Dup Create", "NewOps/Core")
        }),
    )
    .await;
    assert_eq!(st_empty_vp_409, StatusCode::CONFLICT);
    let (st_empty_reg_409, _) = req_json(
        &app,
        "POST",
        "/api/v1/assets/manage",
        Some(json!({
            "action": "register",
            "source_url": src_url,
            "expected_revision": ""
        })),
    )
    .await;
    assert_eq!(st_empty_reg_409, StatusCode::CONFLICT);
    let (st_empty_dis_409, _) = req_json(
        &app,
        "POST",
        "/api/v1/assets/manage",
        Some(json!({
            "action": "disable",
            "asset_id": ast_id,
            "expected_revision": ""
        })),
    )
    .await;
    assert_eq!(st_empty_dis_409, StatusCode::CONFLICT);
    let (st_empty_vc_400, _) = req_json(
        &app,
        "POST",
        "/api/v1/views/manage",
        Some(json!({
            "action": "classify",
            "target": "view://shared/ops/v_item",
            "category": "NewOps/Direct",
            "expected_revision": ""
        })),
    )
    .await;
    assert_eq!(st_empty_vc_400, StatusCode::BAD_REQUEST);

    // Cached skill refresh via `push_skill_from_path` MUST enforce caller `If-Match` atomically.
    let (st_skill_ref_409, _) = req_with_headers(
        app.clone(),
        "/api/v1/skills/manage",
        vec![
            ("x-kernel-scope", "project:demo-lab/override".to_string()),
            ("if-match", "stale_skill_rev".to_string()),
        ],
        json!({
            "action": "push",
            "target": saved_skill_uri,
            "path": sk_dir.to_string_lossy()
        }),
    )
    .await;
    assert_eq!(st_skill_ref_409, StatusCode::CONFLICT);

    // Matching explicit expected_revision on disable succeeds cleanly.
    let cur_rev = store.get_asset(&ast_id).unwrap().unwrap().revision;
    let (st_dis_ok, v_dis_ok) = req_json(
        &app,
        "POST",
        "/api/v1/assets/manage",
        Some(json!({
            "action": "disable",
            "asset_id": ast_id,
            "expected_revision": cur_rev
        })),
    )
    .await;
    assert_eq!(st_dis_ok, StatusCode::OK, "exact rev disable failed: {v_dis_ok}");
}
