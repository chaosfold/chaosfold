//! Daemon concurrency & watermark regression tests:
//! - P1-05: Dream contiguous local turn watermark never advances past a missing/unhydrated earlier chunk.
//! - P1-06A: Reflection `update_description` / `fix_stale` enforces atomic Memory revision CAS.
//! - P1-06B: Dream `prepare(..., force=true)` atomically aborts & fences superseded lease holder.
//! - P1-07: Single-request `PUT /api/v1/memories/:key` with `promote_learning_ids` atomically
//!          creates Memory + marks Learning promoted while preserving `source_learning_ids`.

use crate::dream_and_transcripts_cov::req_json;
use axum::http::StatusCode;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_daemon::dream::{complete_dream, prepare_dream};
use kernel_daemon::reflection::apply_reflection_proposal;
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;

#[tokio::test]
async fn p1_05_dream_contiguous_watermark_blocks_skipping_missing_earlier_chunk() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();

    // Build chunk B blob (turns 2..3) locally, while chunk A (turns 0..1) is recorded ONLY in
    // Control Plane metadata (`indexed_local = 0`, simulating failed download of earlier chunk!).
    let turns_b = [
        json!({
            "turn_id": "trn_b2", "session_id": "ses_gap_p105", "workstream_id": null,
            "host": "claude", "turn_index": 2, "source_seq": 2, "role": "user", "phase": "",
            "timestamp": "2026-02-10T10:02:00Z", "content": "Chunk B turn 2",
            "tool_calls": [], "signal_tags": ["decision"], "redacted": false, "char_len": 14
        }),
        json!({
            "turn_id": "trn_b3", "session_id": "ses_gap_p105", "workstream_id": null,
            "host": "claude", "turn_index": 3, "source_seq": 3, "role": "assistant", "phase": "",
            "timestamp": "2026-02-10T10:03:00Z", "content": "Chunk B turn 3",
            "tool_calls": [], "signal_tags": [], "redacted": false, "char_len": 14
        }),
    ];
    let raw_b = format!("{}\n{}\n", turns_b[0], turns_b[1]);
    let zst_b = kernel_core::limits::zstd_encode_bounded(
        raw_b.as_bytes(),
        kernel_core::limits::MAX_DECOMPRESSED_TRANSCRIPT_CHUNK_BYTES,
        3,
        "chunk_b",
    )
    .unwrap();
    let hash_b = blake3::hash(&zst_b).to_hex().to_string();
    let rel_b = format!("blobs/transcripts/ses_gap_p105/000002-{}.jsonl.zst", &hash_b[..16]);
    let abs_b = store.data_store_dir().join(&rel_b);
    fs::create_dir_all(abs_b.parent().unwrap()).unwrap();
    fs::write(&abs_b, &zst_b).unwrap();

    // Also prepare chunk A blob bytes (but DO NOT write chunk A to disk yet -> indexed_local = 0!).
    let turns_a = [
        json!({
            "turn_id": "trn_a0", "session_id": "ses_gap_p105", "workstream_id": null,
            "host": "claude", "turn_index": 0, "source_seq": 0, "role": "user", "phase": "",
            "timestamp": "2026-02-10T10:00:00Z", "content": "Chunk A turn 0",
            "tool_calls": [], "signal_tags": ["decision"], "redacted": false, "char_len": 14
        }),
        json!({
            "turn_id": "trn_a1", "session_id": "ses_gap_p105", "workstream_id": null,
            "host": "claude", "turn_index": 1, "source_seq": 1, "role": "assistant", "phase": "",
            "timestamp": "2026-02-10T10:01:00Z", "content": "Chunk A turn 1",
            "tool_calls": [], "signal_tags": [], "redacted": false, "char_len": 14
        }),
    ];
    let raw_a = format!("{}\n{}\n", turns_a[0], turns_a[1]);
    let zst_a = kernel_core::limits::zstd_encode_bounded(
        raw_a.as_bytes(),
        kernel_core::limits::MAX_DECOMPRESSED_TRANSCRIPT_CHUNK_BYTES,
        3,
        "chunk_a",
    )
    .unwrap();
    let hash_a = blake3::hash(&zst_a).to_hex().to_string();
    let rel_a = format!("blobs/transcripts/ses_gap_p105/000001-{}.jsonl.zst", &hash_a[..16]);

    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![
                OpPayload::TranscriptChunkRecorded {
                    chunk_id: "tchk_gap_a".into(),
                    session_id: "ses_gap_p105".into(),
                    host: "claude".into(),
                    workstream_id: None,
                    cwd: "/demo-lab".into(),
                    repo_root: "/demo-lab".into(),
                    blob_rel_path: rel_a.clone(),
                    blake3_hash: hash_a.clone(),
                    start_turn_index: 0,
                    end_turn_index: 1,
                    turn_count: 2,
                    user_turn_count: 1,
                    signal_count: 1,
                    user_turn_bitmap: String::new(),
                    signal_turn_bitmap: String::new(),
                    first_ts: "2026-02-10T10:00:00Z".into(),
                    last_ts: "2026-02-10T10:01:00Z".into(),
                    timestamp: "2026-02-10T10:01:00Z".into(),
                },
                OpPayload::TranscriptChunkRecorded {
                    chunk_id: "tchk_gap_b".into(),
                    session_id: "ses_gap_p105".into(),
                    host: "claude".into(),
                    workstream_id: None,
                    cwd: "/demo-lab".into(),
                    repo_root: "/demo-lab".into(),
                    blob_rel_path: rel_b,
                    blake3_hash: hash_b,
                    start_turn_index: 2,
                    end_turn_index: 3,
                    turn_count: 2,
                    user_turn_count: 1,
                    signal_count: 1,
                    user_turn_bitmap: String::new(),
                    signal_turn_bitmap: String::new(),
                    first_ts: "2026-02-10T10:02:00Z".into(),
                    last_ts: "2026-02-10T10:03:00Z".into(),
                    timestamp: "2026-02-10T10:03:00Z".into(),
                },
            ],
        )
        .unwrap();

    // 1. Before chunk A is hydrated, Dream MUST NOT cover ses_gap_p105 or advance watermark to 3!
    let prep1 = prepare_dream(&state, ActorRef::default(), "exec-a", false, None).unwrap();
    assert_eq!(prep1["sessions_covered"].as_array().unwrap().len(), 0);
    assert_eq!(prep1["remote_unhydrated_sessions"].as_u64().unwrap(), 1);
    let run1 = prep1["run_id"].as_str().unwrap().to_string();
    complete_dream(&state, ActorRef::default(), &run1, vec![], None, "no-op").unwrap();
    assert_eq!(
        store.get_transcript_session("ses_gap_p105").unwrap().unwrap().dreamed_up_to_turn,
        -1
    );

    // 2. Now hydrate chunk A locally -> Dream sees contiguous turns 0..=3 and advances watermark cleanly!
    store.hydrate_local_transcript_chunk("tchk_gap_a", &rel_a, &hash_a, &zst_a).unwrap();
    let prep2 = prepare_dream(&state, ActorRef::default(), "exec-a", false, None).unwrap();
    assert_eq!(prep2["sessions_covered"], json!(["ses_gap_p105"]));
    let run2 = prep2["run_id"].as_str().unwrap().to_string();
    complete_dream(&state, ActorRef::default(), &run2, vec![], None, "done").unwrap();
    assert_eq!(
        store.get_transcript_session("ses_gap_p105").unwrap().unwrap().dreamed_up_to_turn,
        3
    );
}

#[tokio::test]
async fn p1_06_reflection_memory_cas_and_dream_lease_force_takeover_fencing() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();

    // 1. P1-06B: Force takeover atomically aborts old dream run so old executor CANNOT complete it!
    let prep_old = prepare_dream(&state, ActorRef::default(), "exec-old", false, None).unwrap();
    let old_run_id = prep_old["run_id"].as_str().unwrap().to_string();
    // Non-force second prepare fails with CONFLICT.
    let err = prepare_dream(&state, ActorRef::default(), "exec-new", false, None).unwrap_err();
    assert!(err.to_string().contains("CONFLICT"));
    // Force takeover supersedes old run atomically.
    let prep_new = prepare_dream(&state, ActorRef::default(), "exec-new", true, None).unwrap();
    let new_run_id = prep_new["run_id"].as_str().unwrap().to_string();
    assert_eq!(store.get_dream_run(&old_run_id).unwrap().unwrap().status, "aborted");
    // Superseded executor attempting to complete old_run_id MUST fail!
    assert!(complete_dream(&state, ActorRef::default(), &old_run_id, vec![], None, "stale").is_err());
    complete_dream(&state, ActorRef::default(), &new_run_id, vec![], None, "winner").unwrap();
    assert_eq!(store.get_dream_run(&new_run_id).unwrap().unwrap().status, "completed");

    // 2. P1-06A: Reflection update_description sets Memory revision CAS (and succeeds cleanly when fresh).
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![
                OpPayload::MemoryUpsert {
                    id: "mem_p106".into(),
                    key: "demo.p106".into(),
                    name: "demo.p106".into(),
                    title: "Demo".into(),
                    layer: "domain".into(),
                    status: "active".into(),
                    is_init: false,
                    freshness_profile: "conceptual".into(),
                    description: "Old desc".into(),
                    body: "User edited body".into(),
                    base_op_id: String::new(),
                    causality: None,
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: "knowledge".into(),
                    stage: String::new(),
                    actionability: "reference".into(),
                    recurrence_count: 1,
                    last_updated_at: "2026-02-10T10:00:00Z".into(),
                    last_confirmed_at: None,
                    verification_status: "verified".into(),
                    provenance: json!({}),
                },
                OpPayload::ReflectionProposalUpsert {
                    id: "prp_p106".into(),
                    kind: "update_description".into(),
                    status: "pending".into(),
                    title: "Improve description".into(),
                    rationale: "Better summary".into(),
                    target_memory_key: "demo.p106".into(),
                    payload: json!({"description": "Refined desc"}),
                    source_trace_ids: vec![],
                    source_learning_ids: vec![],
                    source_turn_refs: vec![],
                    dream_run_id: None,
                    timestamp: "2026-02-10T10:05:00Z".into(),
                },
            ],
        )
        .unwrap();

    // Direct RevisionCheck on stale Memory revision MUST reject cleanly.
    let stale_chk = kernel_store::RevisionCheck {
        target: kernel_store::RevisionTarget::Memory("mem_p106".into()),
        expected_revision: "stale_rev".into(),
    };
    assert!(store
        .commit_scoped_ops_checked(
            ActorRef::default(),
            vec![(
                "personal".into(),
                OpPayload::MemorySetAdd {
                    memory_id: "mem_p106".into(),
                    field: kernel_core::models::MemorySetField::Tags,
                    value: "should-not-apply".into(),
                },
            )],
            Some(&stale_chk),
        )
        .is_err());

    // Applying proposal with live fresh revision succeeds and preserves user body!
    let applied = apply_reflection_proposal(&state, ActorRef::default(), "prp_p106")
        .await
        .unwrap();
    assert_eq!(applied.status, "applied");
    let mem = store.get_memory("demo.p106").unwrap().unwrap();
    assert_eq!(mem.description, "Refined desc");
    assert_eq!(mem.body, "User edited body");
}

#[tokio::test]
async fn p1_07_memory_upsert_promote_learning_ids_atomically_promotes_in_single_request() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::LearningCapture {
                id: "lrn_p107".into(),
                external_dl_id: Some("DL-P107".into()),
                timestamp: "2026-02-10T10:00:00Z".into(),
                source_workstream_id: None,
                source_slug: "demo-lab".into(),
                source_sections: String::new(),
                learning_type: "correction".into(),
                pattern_key: "demo.p107".into(),
                summary: "Atomic learning promote".into(),
                details: String::new(),
                why_reusable: String::new(),
                suggested_targets: vec!["demo.p107".into()],
                related_files: vec![],
                see_also: String::new(),
                status: "inbox".into(),
                promoted_memory_ids: vec![],
            }],
        )
        .unwrap();

    let app = build_router(AppState::new(store.clone(), 0).unwrap(), false);
    let (status, _) = req_json(
        &app,
        "PUT",
        "/api/v1/memories/demo.p107",
        Some(json!({
            "title": "Promoted Atomic",
            "description": "Single request",
            "body": "Body",
            "source_learning_ids": ["DL-P107"],
            "promote_learning_ids": ["lrn_p107"]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let mem = store.get_memory("demo.p107").unwrap().unwrap();
    assert_eq!(mem.source_learning_ids, vec!["DL-P107".to_string()]);
    let lrn = store.get_learning("lrn_p107").unwrap().unwrap();
    assert_eq!(lrn.status, "promoted");
    assert_eq!(lrn.promoted_memory_ids, vec!["demo.p107".to_string()]);
    assert!(store.doctor_verify().unwrap().ok);
}
