//! Permanent regression suite for workstream activity & timeline attribution:
//! - Chunk-level read-side workstream activity attribution across multi-workstream single sessions
//! - Burst clustering with zero terminal padding & zero `now_ms` inflation
//! - Honest count-only unhydrated chunk reporting
//! - Historical `stage_transition` replay compatibility + pre-pagination exclusion
//! - Authoritative `WorkstreamWriteResult` (`previous_parent_workstream_id` & `changed_todos`)

use kernel_app::common::RequestFacts;
use kernel_app::workstream::{
    build_workstream_activity_summary, compute_status_drift_warnings,
    resolve_workstream_action_ctx, upsert_workstream, WorkstreamManageBody,
    WorkstreamWriteLockGuard, WorkstreamWritePermit, WorkstreamWriteResult,
};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_store::{Store, TranscriptIngestInput};
use serde_json::json;
use tempfile::tempdir;

struct TestWsGuard;
impl WorkstreamWriteLockGuard for TestWsGuard {}

fn run_ws_upsert(
    store: &Store,
    req: WorkstreamManageBody,
) -> WorkstreamWriteResult {
    let facts = RequestFacts {
        actor: ActorRef::default(),
        header_scope: Some("project:demo-lab".into()),
        header_cwd: None,
        header_session_id: Some("ses_ws_activity_test".into()),
        if_match_revision: None,
    };
    let ctx = resolve_workstream_action_ctx(store, &facts, &req).expect("ws ctx");
    let guard = TestWsGuard;
    let permit = WorkstreamWritePermit::from_guard(&guard);
    upsert_workstream(store, permit, &facts, &ctx, req).expect("ws upsert")
}

fn write_jsonl_turns(path: &std::path::Path, rows: &[(&str, &str, &str)]) {
    let lines: Vec<String> = rows
        .iter()
        .map(|(role, ts, text)| {
            json!({
                "role": role,
                "timestamp": ts,
                "content": text,
            })
            .to_string()
        })
        .collect();
    std::fs::write(path, format!("{}\n", lines.join("\n"))).unwrap();
}

#[test]
fn chunk_level_activity_splits_multi_workstream_session_without_padding_or_now_inflation() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    let ws_a = run_ws_upsert(
        &store,
        WorkstreamManageBody {
            action: "create".into(),
            slug: Some("ws-alpha".into()),
            title: Some("Alpha Stream".into()),
            ..Default::default()
        },
    )
    .workstream
    .unwrap();
    let ws_b = run_ws_upsert(
        &store,
        WorkstreamManageBody {
            action: "create".into(),
            slug: Some("ws-beta".into()),
            title: Some("Beta Stream".into()),
            ..Default::default()
        },
    )
    .workstream
    .unwrap();

    // Single coding session `ses_multi` works on ws_a for 10 min (turns 0..1),
    // pauses 3 hours, then switches to ws_b for 15 min (turns 2..3),
    // plus a singleton turn 5 hours later (must contribute 0ms — zero 5m padding!).
    let log_path = dir.path().join("ses_multi.jsonl");
    write_jsonl_turns(
        &log_path,
        &[
            ("user", "2026-03-01T09:00:00Z", "Start alpha work"),
            ("assistant", "2026-03-01T09:10:00Z", "Finished alpha burst"),
        ],
    );
    store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &log_path,
            host_hint: "generic",
            session_id_override: Some("ses_multi"),
            workstream_id: Some(&ws_a.id),
            cwd: "/workspace/demo-lab",
            repo_root: "/workspace/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();

    write_jsonl_turns(
        &log_path,
        &[
            ("user", "2026-03-01T09:00:00Z", "Start alpha work"),
            ("assistant", "2026-03-01T09:10:00Z", "Finished alpha burst"),
            ("user", "2026-03-01T12:00:00Z", "Switch to beta work"),
            ("assistant", "2026-03-01T12:15:00Z", "Finished beta burst"),
            ("user", "2026-03-01T17:00:00Z", "Singleton check-in"),
        ],
    );
    store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &log_path,
            host_hint: "generic",
            session_id_override: Some("ses_multi"),
            workstream_id: Some(&ws_b.id),
            cwd: "/workspace/demo-lab",
            repo_root: "/workspace/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();

    // Even after cold snapshot compaction & cache wipe, chunk raw_workstream_id boundaries survive!
    let _ = store.compact_local(30, false).unwrap();
    drop(store);
    std::fs::remove_dir_all(dir.path().join("cache")).unwrap();
    let reopened = Store::open(dir.path()).unwrap();

    let sum_a = build_workstream_activity_summary(&reopened, &ws_a).unwrap();
    let sum_b = build_workstream_activity_summary(&reopened, &ws_b).unwrap();

    assert_eq!(sum_a.active_source, "transcript_turns");
    assert_eq!(sum_a.session_count, 1);
    assert_eq!(sum_a.active_ms, 10 * 60 * 1000, "ws_a must get exact 10m burst only");
    assert_eq!(sum_a.unhydrated_chunk_count, 0);

    assert_eq!(sum_b.active_source, "transcript_turns");
    assert_eq!(sum_b.session_count, 1);
    assert_eq!(
        sum_b.active_ms,
        15 * 60 * 1000,
        "ws_b must get exact 15m burst only (0ms for singleton check-in, no 3h gap, no now_ms inflation)"
    );
    assert_eq!(sum_b.unhydrated_chunk_count, 0);
}

#[test]
fn unhydrated_chunks_report_count_only_and_timeline_pulse_fallback_has_zero_padding() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    let ws_unhyd = run_ws_upsert(
        &store,
        WorkstreamManageBody {
            action: "create".into(),
            slug: Some("ws-unhydrated".into()),
            title: Some("Unhydrated Stream".into()),
            ..Default::default()
        },
    )
    .workstream
    .unwrap();

    // Record a remote transcript chunk without a local blob (so indexed_local = 0)
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![OpPayload::TranscriptChunkRecorded {
                chunk_id: "chk_unhyd_1".into(),
                session_id: "ses_remote_only".into(),
                host: "codex".into(),
                workstream_id: Some(ws_unhyd.id.clone()),
                cwd: "/workspace/demo-lab".into(),
                repo_root: "/workspace/demo-lab".into(),
                blob_rel_path: "blobs/transcripts/ses_remote_only/chk_unhyd_1.jsonl.zst".into(),
                blake3_hash: "0".repeat(64),
                start_turn_index: 0,
                end_turn_index: 9,
                turn_count: 10,
                user_turn_count: 5,
                signal_count: 1,
                user_turn_bitmap: String::new(),
                signal_turn_bitmap: String::new(),
                first_ts: "2026-03-01T08:00:00Z".into(),
                last_ts: "2026-03-01T14:00:00Z".into(),
                timestamp: "2026-03-01T14:00:00Z".into(),
            }],
        )
        .unwrap();

    let sum_unhyd = build_workstream_activity_summary(&store, &ws_unhyd).unwrap();
    assert_eq!(sum_unhyd.active_source, "unhydrated_chunks");
    assert_eq!(sum_unhyd.active_ms, 0, "unhydrated chunks MUST NEVER synthesize span time");
    assert_eq!(sum_unhyd.unhydrated_chunk_count, 1);
    assert_eq!(sum_unhyd.session_count, 1);

    // Workstream with timeline events only (no transcript evidence) uses 15m pulse fallback with 0 padding
    let ws_tl = run_ws_upsert(
        &store,
        WorkstreamManageBody {
            action: "create".into(),
            slug: Some("ws-pulse-only".into()),
            title: Some("Timeline Pulse Only".into()),
            ..Default::default()
        },
    )
    .workstream
    .unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![
                OpPayload::TimelineAppend {
                    id: "tml_p1".into(),
                    timestamp: "2026-03-02T10:00:00Z".into(),
                    workstream_id: Some(ws_tl.id.clone()),
                    todo_id: None,
                    kind: "milestone".into(),
                    summary: "First milestone".into(),
                    details: String::new(),
                    files: vec![],
                    commit_sha: String::new(),
                    metadata: json!({}),
                },
                OpPayload::TimelineAppend {
                    id: "tml_p2".into(),
                    timestamp: "2026-03-02T10:08:00Z".into(),
                    workstream_id: Some(ws_tl.id.clone()),
                    todo_id: None,
                    kind: "decision".into(),
                    summary: "Key decision".into(),
                    details: String::new(),
                    files: vec![],
                    commit_sha: String::new(),
                    metadata: json!({}),
                },
                // Historical stage_transition row MUST replay cleanly yet stay excluded from counts & feeds!
                OpPayload::TimelineAppend {
                    id: "tml_legacy_stage".into(),
                    timestamp: "2026-03-02T10:12:00Z".into(),
                    workstream_id: Some(ws_tl.id.clone()),
                    todo_id: None,
                    kind: "stage_transition".into(),
                    summary: "Legacy transition".into(),
                    details: String::new(),
                    files: vec![],
                    commit_sha: String::new(),
                    metadata: json!({ "stage": "Legacy" }),
                },
            ],
        )
        .unwrap();

    let sum_tl = build_workstream_activity_summary(&store, &ws_tl).unwrap();
    assert_eq!(sum_tl.active_source, "timeline_pulse");
    assert_eq!(sum_tl.active_ms, 8 * 60 * 1000, "stage_transition must not extend pulse");
    assert_eq!(sum_tl.event_count, 2);
    assert_eq!(sum_tl.milestone_count, 1);
    assert_eq!(sum_tl.decision_count, 1);
    assert_eq!(sum_tl.first_event_at.as_deref(), Some("2026-03-02T10:00:00Z"));
    assert_eq!(sum_tl.last_event_at.as_deref(), Some("2026-03-02T10:08:00Z"));

    // Latest milestone in workstream summary & list_timeline both exclude stage_transition pre-pagination
    let feed = store.list_timeline(Some(&ws_tl.id), 10, &ScopeFilter::All).unwrap();
    assert_eq!(feed.len(), 2);
    assert!(feed.iter().all(|e| e.kind != "stage_transition"));
    let summaries = store.list_workstream_summaries(None, &ScopeFilter::All).unwrap();
    let tl_sum = summaries.iter().find(|s| s.id == ws_tl.id).unwrap();
    assert_eq!(tl_sum.latest_milestone, "Key decision");
    // 2 non-stage_transition events + 1 legacy stage_transition (< 3 real events) must NOT trigger drift warning
    assert!(compute_status_drift_warnings(&store, Some(&ws_tl), "project:demo-lab").is_empty());
}

#[test]
fn overlapping_hydrated_and_cold_chunks_enforce_per_turn_hydration_and_unshadowed_cold_counts() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    let ws_first = run_ws_upsert(
        &store,
        WorkstreamManageBody {
            action: "create".into(),
            slug: Some("ws-overlap-a".into()),
            title: Some("Overlap A".into()),
            ..Default::default()
        },
    )
    .workstream
    .unwrap();
    let ws_second = run_ws_upsert(
        &store,
        WorkstreamManageBody {
            action: "create".into(),
            slug: Some("ws-overlap-b".into()),
            title: Some("Overlap B".into()),
            ..Default::default()
        },
    )
    .workstream
    .unwrap();
    let (ws_low, ws_high) = if ws_first.id < ws_second.id {
        (ws_first, ws_second)
    } else {
        (ws_second, ws_first)
    };

    // Hydrate turns 0..=1 under ws_high (10m burst), then turn 2 under ws_low (singleton).
    let log_path = dir.path().join("ses_f1.jsonl");
    write_jsonl_turns(
        &log_path,
        &[
            ("user", "2026-03-01T09:00:00Z", "B turn 0"),
            ("assistant", "2026-03-01T09:10:00Z", "B turn 1"),
        ],
    );
    store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &log_path,
            host_hint: "generic",
            session_id_override: Some("ses_f1"),
            workstream_id: Some(&ws_high.id),
            cwd: "/workspace/demo-lab",
            repo_root: "/workspace/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    write_jsonl_turns(
        &log_path,
        &[
            ("user", "2026-03-01T09:00:00Z", "B turn 0"),
            ("assistant", "2026-03-01T09:10:00Z", "B turn 1"),
            ("user", "2026-03-01T15:00:00Z", "A singleton turn 2"),
        ],
    );
    store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &log_path,
            host_hint: "generic",
            session_id_override: Some("ses_f1"),
            workstream_id: Some(&ws_low.id),
            cwd: "/workspace/demo-lab",
            repo_root: "/workspace/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();

    // Add a COLD chunk A1 (ws_low, turns 0..=1, indexed_local=0) overlapping hydrated B1 (ws_high, 0..=1),
    // PLUS a COLD chunk B_shadowed (ws_high, turn 2..=2, indexed_local=0) shadowed by hydrated A2 (ws_low, 2..=2),
    // PLUS a COLD chunk A_dup (ws_low, turn 2..=2, indexed_local=0) already covered by hydrated A2!
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![
                OpPayload::TranscriptChunkRecorded {
                    chunk_id: "chk_a1_cold".into(),
                    session_id: "ses_f1".into(),
                    host: "generic".into(),
                    workstream_id: Some(ws_low.id.clone()),
                    cwd: "/workspace/demo-lab".into(),
                    repo_root: "/workspace/demo-lab".into(),
                    blob_rel_path: "blobs/transcripts/ses_f1/chk_a1_cold.jsonl.zst".into(),
                    blake3_hash: "1".repeat(64),
                    start_turn_index: 0,
                    end_turn_index: 1,
                    turn_count: 2,
                    user_turn_count: 1,
                    signal_count: 0,
                    user_turn_bitmap: String::new(),
                    signal_turn_bitmap: String::new(),
                    first_ts: "2026-03-01T09:00:00Z".into(),
                    last_ts: "2026-03-01T09:10:00Z".into(),
                    timestamp: "2026-03-01T09:10:00Z".into(),
                },
                OpPayload::TranscriptChunkRecorded {
                    chunk_id: "chk_b_shadowed".into(),
                    session_id: "ses_f1".into(),
                    host: "generic".into(),
                    workstream_id: Some(ws_high.id.clone()),
                    cwd: "/workspace/demo-lab".into(),
                    repo_root: "/workspace/demo-lab".into(),
                    blob_rel_path: "blobs/transcripts/ses_f1/chk_b_shadowed.jsonl.zst".into(),
                    blake3_hash: "2".repeat(64),
                    start_turn_index: 2,
                    end_turn_index: 2,
                    turn_count: 1,
                    user_turn_count: 1,
                    signal_count: 0,
                    user_turn_bitmap: String::new(),
                    signal_turn_bitmap: String::new(),
                    first_ts: "2026-03-01T15:00:00Z".into(),
                    last_ts: "2026-03-01T15:00:00Z".into(),
                    timestamp: "2026-03-01T15:00:00Z".into(),
                },
                OpPayload::TranscriptChunkRecorded {
                    chunk_id: "chk_a_dup_cold".into(),
                    session_id: "ses_f1".into(),
                    host: "generic".into(),
                    workstream_id: Some(ws_low.id.clone()),
                    cwd: "/workspace/demo-lab".into(),
                    repo_root: "/workspace/demo-lab".into(),
                    blob_rel_path: "blobs/transcripts/ses_f1/chk_a_dup_cold.jsonl.zst".into(),
                    blake3_hash: "3".repeat(64),
                    start_turn_index: 2,
                    end_turn_index: 2,
                    turn_count: 1,
                    user_turn_count: 1,
                    signal_count: 0,
                    user_turn_bitmap: String::new(),
                    signal_turn_bitmap: String::new(),
                    first_ts: "2026-03-01T15:00:00Z".into(),
                    last_ts: "2026-03-01T15:00:00Z".into(),
                    timestamp: "2026-03-01T15:00:00Z".into(),
                },
            ],
        )
        .unwrap();

    // ws_low must NOT steal B1's hydrated 10m turns on 0..=1 via cold A1.
    // chk_a_dup_cold (2..=2) is already covered by hydrated A2, so unhydrated_chunk_count == 1 (A1 only).
    let sum_low = build_workstream_activity_summary(&store, &ws_low).unwrap();
    assert_eq!(sum_low.active_source, "transcript_turns");
    assert_eq!(sum_low.active_ms, 0, "cold A1 must never steal B1 hydrated turns");
    assert_eq!(sum_low.unhydrated_chunk_count, 1);
    assert_eq!(sum_low.session_count, 1);

    // ws_high is 100% shadowed by ws_low on 0..=1 AND 2..=2 -> 0 sessions, 0 unhydrated.
    let sum_high = build_workstream_activity_summary(&store, &ws_high).unwrap();
    assert_eq!(sum_high.active_source, "none");
    assert_eq!(sum_high.active_ms, 0);
    assert_eq!(sum_high.unhydrated_chunk_count, 0);
    assert_eq!(sum_high.session_count, 0);
}

#[test]
fn pre_pagination_parent_dag_unified_activity_and_mixed_offsets_are_consistent() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    let parent = run_ws_upsert(
        &store,
        WorkstreamManageBody {
            action: "create".into(),
            slug: Some("parent-clean".into()),
            title: Some("Parent Clean".into()),
            ..Default::default()
        },
    )
    .workstream
    .unwrap();
    let child = run_ws_upsert(
        &store,
        WorkstreamManageBody {
            action: "create".into(),
            slug: Some("child-clean".into()),
            title: Some("Child Clean".into()),
            parent_workstream: Some(parent.slug.clone()),
            ..Default::default()
        },
    )
    .workstream
    .unwrap();

    // Seed mixed-offset genuine events + 5 newer historical stage_transition rows (> limit=2)
    let mut ops = vec![
        OpPayload::TimelineAppend {
            id: "tml_early_offset".into(),
            // 2026-03-01T23:00:00Z — chronologically EARLIER despite lexicographically larger string!
            timestamp: "2026-03-02T01:00:00+02:00".into(),
            workstream_id: Some(child.id.clone()),
            todo_id: None,
            kind: "milestone".into(),
            summary: "Earlier offset milestone".into(),
            details: String::new(),
            files: vec![],
            commit_sha: String::new(),
            metadata: json!({}),
        },
        OpPayload::TimelineAppend {
            id: "tml_later_utc".into(),
            timestamp: "2026-03-02T00:10:00Z".into(),
            workstream_id: Some(child.id.clone()),
            todo_id: None,
            kind: "decision".into(),
            summary: "Later UTC decision".into(),
            details: String::new(),
            files: vec![],
            commit_sha: String::new(),
            metadata: json!({}),
        },
    ];
    for i in 1..=5 {
        ops.push(OpPayload::TimelineAppend {
            id: format!("tml_legacy_st_{i}"),
            timestamp: format!("2099-05-0{i}T12:00:00Z"),
            workstream_id: Some(child.id.clone()),
            todo_id: None,
            kind: "stage_transition".into(),
            summary: format!("Legacy noise {i}"),
            details: String::new(),
            files: vec![],
            commit_sha: String::new(),
            metadata: json!({}),
        });
    }
    store
        .commit_ops(ActorRef::default(), Some("project:demo-lab"), ops)
        .unwrap();

    // Instant extrema select 2026-03-02T01:00:00+02:00 as first and 2026-03-02T00:10:00Z as last
    let sum = build_workstream_activity_summary(&store, &child).unwrap();
    assert_eq!(sum.event_count, 2);
    assert_eq!(sum.first_event_at.as_deref(), Some("2026-03-02T01:00:00+02:00"));
    assert_eq!(sum.last_event_at.as_deref(), Some("2026-03-02T00:10:00Z"));

    // limit=2 with 5 newer stage_transitions still returns both genuine events
    let page = store.list_timeline(Some(&child.id), 2, &ScopeFilter::All).unwrap();
    assert_eq!(page.len(), 2);
    assert!(page.iter().all(|e| e.kind != "stage_transition"));

    // list_unified_activity excludes stage_transition pre-pagination
    let unified = store.list_unified_activity(2, &ScopeFilter::All).unwrap();
    assert_eq!(unified.len(), 2);
    assert!(
        unified.iter().all(|i| i.kind != "stage_transition"),
        "unified activity must not leak stage_transition rows"
    );

    // parent summary updated_at is NOT inflated to 2099 by child stage_transition
    let summaries = store.list_workstream_summaries(None, &ScopeFilter::All).unwrap();
    let parent_sum = summaries.iter().find(|s| s.id == parent.id).unwrap();
    assert!(
        !parent_sum.updated_at.starts_with("2099-"),
        "parent updated_at must not be inflated by child stage_transition: {}",
        parent_sum.updated_at
    );

    // Lossless export preserves historical stage_transition rows
    let raw_all = store.list_all_timeline_in_scope(&ScopeFilter::All).unwrap();
    assert_eq!(raw_all.iter().filter(|e| e.kind == "stage_transition").count(), 5);
}

#[test]
fn disjoint_hydrated_chunks_and_non_rfc3339_timeline_fallbacks() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    let ws_a = run_ws_upsert(
        &store,
        WorkstreamManageBody {
            action: "create".into(),
            slug: Some("ws-disjoint-a".into()),
            title: Some("Disjoint A".into()),
            ..Default::default()
        },
    )
    .workstream
    .unwrap();
    let ws_b = run_ws_upsert(
        &store,
        WorkstreamManageBody {
            action: "create".into(),
            slug: Some("ws-disjoint-b".into()),
            title: Some("Disjoint B".into()),
            ..Default::default()
        },
    )
    .workstream
    .unwrap();

    // Create 3 sequential chunks in one session: ws_a (0..=1), ws_b (2..=3), ws_a (4..=5)
    // so ws_a has two DISJOINT hydrated blocker intervals [0..=1] and [4..=5]!
    let log_path = dir.path().join("ses_disjoint.jsonl");
    write_jsonl_turns(
        &log_path,
        &[
            ("user", "2026-03-01T10:00:00Z", "A0"),
            ("assistant", "2026-03-01T10:05:00Z", "A1"),
        ],
    );
    store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &log_path,
            host_hint: "generic",
            session_id_override: Some("ses_disjoint"),
            workstream_id: Some(&ws_a.id),
            cwd: "/workspace/demo-lab",
            repo_root: "/workspace/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    write_jsonl_turns(
        &log_path,
        &[
            ("user", "2026-03-01T10:00:00Z", "A0"),
            ("assistant", "2026-03-01T10:05:00Z", "A1"),
            ("user", "2026-03-01T11:00:00Z", "B2"),
            ("assistant", "2026-03-01T11:04:00Z", "B3"),
        ],
    );
    store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &log_path,
            host_hint: "generic",
            session_id_override: Some("ses_disjoint"),
            workstream_id: Some(&ws_b.id),
            cwd: "/workspace/demo-lab",
            repo_root: "/workspace/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    write_jsonl_turns(
        &log_path,
        &[
            ("user", "2026-03-01T10:00:00Z", "A0"),
            ("assistant", "2026-03-01T10:05:00Z", "A1"),
            ("user", "2026-03-01T11:00:00Z", "B2"),
            ("assistant", "2026-03-01T11:04:00Z", "B3"),
            ("user", "2026-03-01T12:00:00Z", "A4"),
            ("assistant", "2026-03-01T12:06:00Z", "A5"),
        ],
    );
    store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &log_path,
            host_hint: "generic",
            session_id_override: Some("ses_disjoint"),
            workstream_id: Some(&ws_a.id),
            cwd: "/workspace/demo-lab",
            repo_root: "/workspace/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    // Add a cold chunk for ws_a spanning 4..=7 (partially uncovered at 6..=7) -> exercises disjoint blocker merge
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![OpPayload::TranscriptChunkRecorded {
                chunk_id: "chk_disjoint_cold".into(),
                session_id: "ses_disjoint".into(),
                host: "generic".into(),
                workstream_id: Some(ws_a.id.clone()),
                cwd: "/workspace/demo-lab".into(),
                repo_root: "/workspace/demo-lab".into(),
                blob_rel_path: "blobs/transcripts/ses_disjoint/chk_disjoint_cold.jsonl.zst".into(),
                blake3_hash: "4".repeat(64),
                start_turn_index: 4,
                end_turn_index: 7,
                turn_count: 4,
                user_turn_count: 2,
                signal_count: 0,
                user_turn_bitmap: String::new(),
                signal_turn_bitmap: String::new(),
                first_ts: "2026-03-01T12:00:00Z".into(),
                last_ts: "2026-03-01T12:10:00Z".into(),
                timestamp: "2026-03-01T12:10:00Z".into(),
            }],
        )
        .unwrap();

    let sum_a = build_workstream_activity_summary(&store, &ws_a).unwrap();
    assert_eq!(sum_a.active_source, "transcript_turns");
    assert_eq!(sum_a.active_ms, 11 * 60 * 1000, "5m + 6m across disjoint ws_a bursts");
    assert_eq!(sum_a.unhydrated_chunk_count, 1);

    let sum_b = build_workstream_activity_summary(&store, &ws_b).unwrap();
    assert_eq!(sum_b.active_source, "transcript_turns");
    assert_eq!(sum_b.active_ms, 4 * 60 * 1000);
    assert_eq!(sum_b.unhydrated_chunk_count, 0);

    // Non-RFC3339 & empty timeline events fallback cleanly to lexical extrema and active_source == "none"
    let ws_raw = run_ws_upsert(
        &store,
        WorkstreamManageBody {
            action: "create".into(),
            slug: Some("ws-raw-ts".into()),
            title: Some("Raw Timestamps".into()),
            ..Default::default()
        },
    )
    .workstream
    .unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![
                OpPayload::TimelineAppend {
                    id: "tml_empty_ts".into(),
                    timestamp: "".into(),
                    workstream_id: Some(ws_raw.id.clone()),
                    todo_id: None,
                    kind: "note".into(),
                    summary: "Empty ts".into(),
                    details: String::new(),
                    files: vec![],
                    commit_sha: String::new(),
                    metadata: json!({}),
                },
                OpPayload::TimelineAppend {
                    id: "tml_raw_late".into(),
                    timestamp: "2026-03-05".into(),
                    workstream_id: Some(ws_raw.id.clone()),
                    todo_id: None,
                    kind: "milestone".into(),
                    summary: "Date only late".into(),
                    details: String::new(),
                    files: vec![],
                    commit_sha: String::new(),
                    metadata: json!({}),
                },
                OpPayload::TimelineAppend {
                    id: "tml_raw_early".into(),
                    timestamp: "2026-03-01".into(),
                    workstream_id: Some(ws_raw.id.clone()),
                    todo_id: None,
                    kind: "decision".into(),
                    summary: "Date only early".into(),
                    details: String::new(),
                    files: vec![],
                    commit_sha: String::new(),
                    metadata: json!({}),
                },
            ],
        )
        .unwrap();

    let sum_raw = build_workstream_activity_summary(&store, &ws_raw).unwrap();
    assert_eq!(sum_raw.active_source, "none");
    assert_eq!(sum_raw.active_ms, 0);
    assert_eq!(sum_raw.event_count, 3);
    assert_eq!(sum_raw.first_event_at.as_deref(), Some("2026-03-01"));
    assert_eq!(sum_raw.last_event_at.as_deref(), Some("2026-03-05"));
}

#[test]
fn single_session_aba_breaks_burst_clustering_across_hydrated_and_unhydrated_other_ws() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    let ws_a = run_ws_upsert(
        &store,
        WorkstreamManageBody {
            action: "create".into(),
            slug: Some("ws-aba-a".into()),
            title: Some("ABA Alpha".into()),
            ..Default::default()
        },
    )
    .workstream
    .unwrap();
    let ws_b = run_ws_upsert(
        &store,
        WorkstreamManageBody {
            action: "create".into(),
            slug: Some("ws-aba-b".into()),
            title: Some("ABA Beta".into()),
            ..Default::default()
        },
    )
    .workstream
    .unwrap();

    // 1. Hydrated A (10:00..10:01) -> B (10:02..10:17) -> A (10:18..10:19):
    //    17m gap between A runs is < 20m threshold, so without run splitting A would
    //    claim 19m and B 15m (34m inside a 19m session!). Must yield A=2m, B=15m.
    let log_path = dir.path().join("ses_aba.jsonl");
    write_jsonl_turns(
        &log_path,
        &[
            ("user", "2026-03-02T10:00:00Z", "A1"),
            ("assistant", "2026-03-02T10:01:00Z", "A2"),
        ],
    );
    store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &log_path,
            host_hint: "generic",
            session_id_override: Some("ses_aba"),
            workstream_id: Some(&ws_a.id),
            cwd: "/workspace/demo-lab",
            repo_root: "/workspace/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();

    write_jsonl_turns(
        &log_path,
        &[
            ("user", "2026-03-02T10:00:00Z", "A1"),
            ("assistant", "2026-03-02T10:01:00Z", "A2"),
            ("user", "2026-03-02T10:02:00Z", "B1"),
            ("assistant", "2026-03-02T10:17:00Z", "B2"),
        ],
    );
    store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &log_path,
            host_hint: "generic",
            session_id_override: Some("ses_aba"),
            workstream_id: Some(&ws_b.id),
            cwd: "/workspace/demo-lab",
            repo_root: "/workspace/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();

    write_jsonl_turns(
        &log_path,
        &[
            ("user", "2026-03-02T10:00:00Z", "A1"),
            ("assistant", "2026-03-02T10:01:00Z", "A2"),
            ("user", "2026-03-02T10:02:00Z", "B1"),
            ("assistant", "2026-03-02T10:17:00Z", "B2"),
            ("user", "2026-03-02T10:18:00Z", "A3"),
            ("assistant", "2026-03-02T10:19:00Z", "A4"),
        ],
    );
    store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &log_path,
            host_hint: "generic",
            session_id_override: Some("ses_aba"),
            workstream_id: Some(&ws_a.id),
            cwd: "/workspace/demo-lab",
            repo_root: "/workspace/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();

    let sum_a = build_workstream_activity_summary(&store, &ws_a).unwrap();
    let sum_b = build_workstream_activity_summary(&store, &ws_b).unwrap();
    assert_eq!(sum_a.active_ms, 2 * 60 * 1000, "A must get 1m + 1m = 2m, never bridging across B");
    assert_eq!(sum_b.active_ms, 15 * 60 * 1000, "B must get exact 15m");

    // 2. Intervening unhydrated peer chunk for B between hydrated A runs (turns 0..1 and 4..5)
    let unhyd_log = dir.path().join("ses_aba_unhyd.jsonl");
    write_jsonl_turns(
        &unhyd_log,
        &[
            ("user", "2026-03-03T10:00:00Z", "U-A1"),
            ("assistant", "2026-03-03T10:01:00Z", "U-A2"),
        ],
    );
    store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &unhyd_log,
            host_hint: "generic",
            session_id_override: Some("ses_aba_unhyd"),
            workstream_id: Some(&ws_a.id),
            cwd: "/workspace/demo-lab",
            repo_root: "/workspace/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    // Simulate a remote peer's unhydrated chunk covering turns 2..3 for ws_b (no local turns)
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![OpPayload::TranscriptChunkRecorded {
                chunk_id: "chk_peer_b".into(),
                session_id: "ses_aba_unhyd".into(),
                host: "generic".into(),
                workstream_id: Some(ws_b.id.clone()),
                cwd: "/workspace/demo-lab".into(),
                repo_root: "/workspace/demo-lab".into(),
                blob_rel_path: "blobs/transcripts/ses_aba_unhyd/chk_peer_b.jsonl.zst".into(),
                blake3_hash: "b".repeat(64),
                start_turn_index: 2,
                end_turn_index: 3,
                turn_count: 2,
                user_turn_count: 1,
                signal_count: 0,
                user_turn_bitmap: String::new(),
                signal_turn_bitmap: String::new(),
                first_ts: "2026-03-03T10:02:00Z".into(),
                last_ts: "2026-03-03T10:17:00Z".into(),
                timestamp: "2026-03-03T10:17:00Z".into(),
            }],
        )
        .unwrap();
    // Hydrate turns 4..5 for ws_a in the same session (17m after turn 1)
    let blob_rel = "blobs/transcripts/ses_aba_unhyd/chk_a_part2.jsonl.zst";
    let payload_jsonl = format!(
        "{}\n{}\n",
        json!({
            "turn_id": "trn_aba_4",
            "session_id": "ses_aba_unhyd",
            "workstream_id": ws_a.id,
            "host": "generic",
            "turn_index": 4,
            "source_seq": 4,
            "role": "user",
            "phase": "",
            "timestamp": "2026-03-03T10:18:00Z",
            "content": "U-A3",
            "char_len": 4
        }),
        json!({
            "turn_id": "trn_aba_5",
            "session_id": "ses_aba_unhyd",
            "workstream_id": ws_a.id,
            "host": "generic",
            "turn_index": 5,
            "source_seq": 5,
            "role": "assistant",
            "phase": "",
            "timestamp": "2026-03-03T10:19:00Z",
            "content": "U-A4",
            "char_len": 4
        }),
    );
    let compressed = kernel_core::limits::zstd_encode_bounded(
        payload_jsonl.as_bytes(),
        kernel_core::limits::MAX_DECOMPRESSED_TRANSCRIPT_CHUNK_BYTES,
        3,
        "transcript chunk",
    )
    .unwrap();
    let hash = blake3::hash(&compressed).to_hex().to_string();
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![OpPayload::TranscriptChunkRecorded {
                chunk_id: "chk_a_part2".into(),
                session_id: "ses_aba_unhyd".into(),
                host: "generic".into(),
                workstream_id: Some(ws_a.id.clone()),
                cwd: "/workspace/demo-lab".into(),
                repo_root: "/workspace/demo-lab".into(),
                blob_rel_path: blob_rel.into(),
                blake3_hash: hash.clone(),
                start_turn_index: 4,
                end_turn_index: 5,
                turn_count: 2,
                user_turn_count: 1,
                signal_count: 0,
                user_turn_bitmap: String::new(),
                signal_turn_bitmap: String::new(),
                first_ts: "2026-03-03T10:18:00Z".into(),
                last_ts: "2026-03-03T10:19:00Z".into(),
                timestamp: "2026-03-03T10:19:00Z".into(),
            }],
        )
        .unwrap();
    let hydrated = store
        .hydrate_local_transcript_chunk("chk_a_part2", blob_rel, &hash, &compressed)
        .unwrap();
    assert_eq!(hydrated, kernel_store::HydrateChunkOutcome::Hydrated(2));

    let sum_a_after = build_workstream_activity_summary(&store, &ws_a).unwrap();
    let sum_b_after = build_workstream_activity_summary(&store, &ws_b).unwrap();
    // ses_aba (2m) + ses_aba_unhyd (1m + 1m = 2m, broken by intervening unhydrated chk_peer_b) = 4m
    assert_eq!(
        sum_a_after.active_ms,
        4 * 60 * 1000,
        "intervening unhydrated peer chunk must also break burst clustering"
    );
    assert_eq!(sum_a_after.unhydrated_chunk_count, 0);
    assert_eq!(sum_b_after.unhydrated_chunk_count, 1);
}

#[test]
fn overlapping_shadowed_inverted_and_unbound_cold_chunks_respect_exact_gap_ownership() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    let ws_first = run_ws_upsert(
        &store,
        WorkstreamManageBody {
            action: "create".into(),
            slug: Some("ws-gap-low".into()),
            title: Some("Gap Low".into()),
            ..Default::default()
        },
    )
    .workstream
    .unwrap();
    let ws_second = run_ws_upsert(
        &store,
        WorkstreamManageBody {
            action: "create".into(),
            slug: Some("ws-gap-high".into()),
            title: Some("Gap High".into()),
            ..Default::default()
        },
    )
    .workstream
    .unwrap();
    let (ws_low, ws_high) = if ws_first.id < ws_second.id {
        (ws_first, ws_second)
    } else {
        (ws_second, ws_first)
    };

    let seed_two_a_chunks = |sid: &str, day: &str| {
        let log1 = dir.path().join(format!("{sid}_p1.jsonl"));
        write_jsonl_turns(
            &log1,
            &[
                ("user", &format!("{day}T10:00:00Z"), "A1"),
                ("assistant", &format!("{day}T10:01:00Z"), "A2"),
            ],
        );
        store
            .ingest_transcript_file(TranscriptIngestInput {
                source_path: &log1,
                host_hint: "generic",
                session_id_override: Some(sid),
                workstream_id: Some(&ws_low.id),
                cwd: "/workspace/demo-lab",
                repo_root: "/workspace/demo-lab",
                actor: ActorRef::default(),
            })
            .unwrap();
        let blob_rel = format!("blobs/transcripts/{sid}/chk_a_p2.jsonl.zst");
        let payload_jsonl = format!(
            "{}\n{}\n",
            json!({
                "turn_id": format!("trn_{sid}_4"),
                "session_id": sid,
                "workstream_id": ws_low.id,
                "host": "generic",
                "turn_index": 4,
                "source_seq": 4,
                "role": "user",
                "phase": "",
                "timestamp": format!("{day}T10:18:00Z"),
                "content": "A3",
                "char_len": 2
            }),
            json!({
                "turn_id": format!("trn_{sid}_5"),
                "session_id": sid,
                "workstream_id": ws_low.id,
                "host": "generic",
                "turn_index": 5,
                "source_seq": 5,
                "role": "assistant",
                "phase": "",
                "timestamp": format!("{day}T10:19:00Z"),
                "content": "A4",
                "char_len": 2
            }),
        );
        let compressed = kernel_core::limits::zstd_encode_bounded(
            payload_jsonl.as_bytes(),
            kernel_core::limits::MAX_DECOMPRESSED_TRANSCRIPT_CHUNK_BYTES,
            3,
            "transcript chunk",
        )
        .unwrap();
        let hash = blake3::hash(&compressed).to_hex().to_string();
        let cid = format!("chk_{sid}_a_p2");
        store
            .commit_ops(
                ActorRef::default(),
                Some("project:demo-lab"),
                vec![OpPayload::TranscriptChunkRecorded {
                    chunk_id: cid.clone(),
                    session_id: sid.into(),
                    host: "generic".into(),
                    workstream_id: Some(ws_low.id.clone()),
                    cwd: "/workspace/demo-lab".into(),
                    repo_root: "/workspace/demo-lab".into(),
                    blob_rel_path: blob_rel.clone(),
                    blake3_hash: hash.clone(),
                    start_turn_index: 4,
                    end_turn_index: 5,
                    turn_count: 2,
                    user_turn_count: 1,
                    signal_count: 0,
                    user_turn_bitmap: String::new(),
                    signal_turn_bitmap: String::new(),
                    first_ts: format!("{day}T10:18:00Z"),
                    last_ts: format!("{day}T10:19:00Z"),
                    timestamp: format!("{day}T10:19:00Z"),
                }],
            )
            .unwrap();
        assert_eq!(
            store
                .hydrate_local_transcript_chunk(&cid, &blob_rel, &hash, &compressed)
                .unwrap(),
            kernel_store::HydrateChunkOutcome::Hydrated(2)
        );
    };

    let record_cold = |sid: &str, cid: &str, ws_id: Option<String>, s: i64, e: i64, day: &str| {
        store
            .commit_ops(
                ActorRef::default(),
                Some("project:demo-lab"),
                vec![OpPayload::TranscriptChunkRecorded {
                    chunk_id: cid.into(),
                    session_id: sid.into(),
                    host: "generic".into(),
                    workstream_id: ws_id,
                    cwd: "/workspace/demo-lab".into(),
                    repo_root: "/workspace/demo-lab".into(),
                    blob_rel_path: format!("blobs/transcripts/{sid}/{cid}.jsonl.zst"),
                    blake3_hash: "c".repeat(64),
                    start_turn_index: s,
                    end_turn_index: e,
                    turn_count: (e - s + 1).max(0),
                    user_turn_count: 1,
                    signal_count: 0,
                    user_turn_bitmap: String::new(),
                    signal_turn_bitmap: String::new(),
                    first_ts: format!("{day}T10:02:00Z"),
                    last_ts: format!("{day}T10:17:00Z"),
                    timestamp: format!("{day}T10:17:00Z"),
                }],
            )
            .unwrap();
    };

    // 1-3: Left (1..=3), right (2..=4), and both-sides (1..=4) overlapping unhydrated ws_high chunks
    // MUST split ws_low even though ws_low < ws_high wins the endpoint ties at turns 1 and/or 4!
    for (idx, (sid, day, s, e)) in [
        ("ses_gap_left", "2026-03-04", 1, 3),
        ("ses_gap_right", "2026-03-05", 2, 4),
        ("ses_gap_both", "2026-03-06", 1, 4),
    ]
    .into_iter()
    .enumerate()
    {
        seed_two_a_chunks(sid, day);
        record_cold(sid, &format!("chk_b_{idx}"), Some(ws_high.id.clone()), s, e, day);
    }

    // 4: Unhydrated unbound chunk (None) covering 2..=3 in a chunk-labelled session MUST split ws_low
    seed_two_a_chunks("ses_gap_unbound", "2026-03-07");
    record_cold("ses_gap_unbound", "chk_unbound", None, 2, 3, "2026-03-07");

    // 4 split sessions * 2m each = 8m (would be 76m if any bridged across 10:00..10:19!)
    let sum_split = build_workstream_activity_summary(&store, &ws_low).unwrap();
    assert_eq!(sum_split.active_ms, 8 * 60 * 1000);

    // 5: Completely shadowed cold ws_high (2..=3) under a covering ws_low (0..=5) MUST NOT falsely split ws_low
    seed_two_a_chunks("ses_gap_shadowed", "2026-03-08");
    record_cold("ses_gap_shadowed", "chk_low_cover", Some(ws_low.id.clone()), 0, 5, "2026-03-08");
    record_cold("ses_gap_shadowed", "chk_high_shadow", Some(ws_high.id.clone()), 2, 3, "2026-03-08");

    // 6: Malformed inverted ws_high (3..=2) MUST be ignored and MUST NOT falsely split ws_low
    seed_two_a_chunks("ses_gap_inverted", "2026-03-09");
    record_cold("ses_gap_inverted", "chk_high_inv", Some(ws_high.id.clone()), 3, 2, "2026-03-09");

    // + 19m (shadowed) + 19m (inverted) = 8m + 38m = 46m
    let sum_final = build_workstream_activity_summary(&store, &ws_low).unwrap();
    assert_eq!(
        sum_final.active_ms,
        46 * 60 * 1000,
        "shadowed and inverted peer chunks must never falsely split ws_low"
    );
}
