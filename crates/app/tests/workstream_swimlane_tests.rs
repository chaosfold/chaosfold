use kernel_app::common::RequestFacts;
use kernel_app::todo::{upsert_todo, TodoManageBody};
use kernel_app::workstream::{
    build_workstream_swimlane, compute_status_drift_warnings, resolve_workstream_action_ctx,
    upsert_workstream, WorkstreamManageBody, WorkstreamWriteLockGuard, WorkstreamWritePermit,
    STAGE_TRANSITION_KIND,
};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_store::Store;
use serde_json::json;
use tempfile::TempDir;

fn open_test_store() -> (TempDir, Store) {
    let tmp = TempDir::new().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    (tmp, store)
}

fn demo_facts(sid: &str) -> RequestFacts {
    RequestFacts {
        actor: ActorRef {
            kind: "agent".into(),
            client: "test".into(),
            session_id: Some(sid.into()),
        },
        header_scope: Some("project:demo-lab".into()),
        header_cwd: Some("/workspace/demo-lab".into()),
        header_session_id: Some(sid.into()),
        if_match_revision: None,
    }
}

struct TestWsWriteGuard;
impl WorkstreamWriteLockGuard for TestWsWriteGuard {}

fn upsert_ws(
    store: &Store,
    facts: &RequestFacts,
    req: WorkstreamManageBody,
) -> kernel_app::workstream::WorkstreamWriteResult {
    let ctx = resolve_workstream_action_ctx(store, facts, &req);
    let lock = TestWsWriteGuard;
    let permit = WorkstreamWritePermit::from_guard(&lock);
    upsert_workstream(store, permit, facts, &ctx, req).unwrap()
}

fn upsert_td(
    store: &Store,
    facts: &RequestFacts,
    req: TodoManageBody,
    sess_ws: Option<String>,
) -> kernel_app::todo::TodoWriteResult {
    let lock = TestWsWriteGuard;
    let permit = WorkstreamWritePermit::from_guard(&lock);
    upsert_todo(store, permit, facts, req, sess_ws, "project:demo-lab").unwrap()
}

fn ts_ms(iso: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(iso)
        .unwrap()
        .timestamp_millis()
}

#[test]
fn swimlane_computes_exact_wall_active_blocked_durations_with_overlapping_sessions() {
    let (_tmp, store) = open_test_store();
    let actor = ActorRef {
        kind: "agent".into(),
        client: "test".into(),
        session_id: None,
    };
    let ws_id = "ws_01SWIMEXACT00000000000001";
    let t0 = "2026-03-01T00:00:00.000Z";
    let t1 = "2026-03-01T02:00:00.000Z"; // +2h: Design -> Implementation
    let t2 = "2026-03-01T05:00:00.000Z"; // +3h: Implementation -> Blocked
    let t3 = "2026-03-01T06:00:00.000Z"; // +1h: Blocked -> Verification
    let t4 = "2026-03-01T08:00:00.000Z"; // +2h: Closed (Done)

    // Total wall = 8h = 28_800_000 ms
    store
        .commit_ops(
            actor.clone(),
            Some("project:demo-lab"),
            vec![
                OpPayload::WorkstreamUpsert {
                    id: ws_id.into(),
                    slug: "swim-exact".into(),
                    title: "Exact Stage Math".into(),
                    status: "done".into(),
                    goal: "Verify stage math".into(),
                    current_state: "Finished".into(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({ "stage": "Verification" }),
                    repo_refs: vec![],
                    canvas_layout: json!({}),
                    timestamp: t0.into(),
                },
                // Update updated_at to t4 on close
                OpPayload::WorkstreamUpsert {
                    id: ws_id.into(),
                    slug: "swim-exact".into(),
                    title: "Exact Stage Math".into(),
                    status: "done".into(),
                    goal: "Verify stage math".into(),
                    current_state: "Finished".into(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({ "stage": "Verification" }),
                    repo_refs: vec![],
                    canvas_layout: json!({}),
                    timestamp: t4.into(),
                },
                OpPayload::TimelineAppend {
                    id: "tml_01SWIM01".into(),
                    timestamp: t1.into(),
                    workstream_id: Some(ws_id.into()),
                    todo_id: None,
                    kind: STAGE_TRANSITION_KIND.into(),
                    summary: "Stage -> Implementation".into(),
                    details: String::new(),
                    files: vec![],
                    commit_sha: String::new(),
                    metadata: json!({
                        "entity": "workstream",
                        "stage": "Implementation",
                        "from_status": "planned",
                        "to_status": "active",
                    }),
                },
                OpPayload::TimelineAppend {
                    id: "tml_01SWIM02".into(),
                    timestamp: t2.into(),
                    workstream_id: Some(ws_id.into()),
                    todo_id: None,
                    kind: STAGE_TRANSITION_KIND.into(),
                    summary: "Blocked on external review".into(),
                    details: String::new(),
                    files: vec![],
                    commit_sha: String::new(),
                    metadata: json!({
                        "entity": "workstream",
                        "stage": "Blocked",
                        "from_status": "active",
                        "to_status": "blocked",
                    }),
                },
                OpPayload::TimelineAppend {
                    id: "tml_01SWIM03".into(),
                    timestamp: t3.into(),
                    workstream_id: Some(ws_id.into()),
                    todo_id: None,
                    kind: STAGE_TRANSITION_KIND.into(),
                    summary: "Stage -> Verification".into(),
                    details: String::new(),
                    files: vec![],
                    commit_sha: String::new(),
                    metadata: json!({
                        "entity": "workstream",
                        "stage": "Verification",
                        "from_status": "blocked",
                        "to_status": "active",
                    }),
                },
                // Two OVERLAPPING transcript sessions during Implementation:
                // s1: 02:30..03:30 (60m), s2: 03:00..04:00 (60m) -> merged union MUST be 90m (5_400_000 ms), NOT 120m!
                OpPayload::TranscriptChunkRecorded {
                    chunk_id: "tchk_01SWIM01".into(),
                    session_id: "ses_overlap_1".into(),
                    host: "codex".into(),
                    workstream_id: Some(ws_id.into()),
                    cwd: "/workspace/demo-lab".into(),
                    repo_root: "/workspace/demo-lab".into(),
                    blob_rel_path: "blobs/transcripts/s1.zst".into(),
                    blake3_hash: "a".repeat(64),
                    start_turn_index: 0,
                    end_turn_index: 3,
                    turn_count: 4,
                    user_turn_count: 2,
                    signal_count: 1,
                    user_turn_bitmap: "05".into(),
                    signal_turn_bitmap: "01".into(),
                    first_ts: "2026-03-01T02:30:00.000Z".into(),
                    last_ts: "2026-03-01T03:30:00.000Z".into(),
                    timestamp: t4.into(),
                },
                OpPayload::TranscriptChunkRecorded {
                    chunk_id: "tchk_01SWIM02".into(),
                    session_id: "ses_overlap_2".into(),
                    host: "codex".into(),
                    workstream_id: Some(ws_id.into()),
                    cwd: "/workspace/demo-lab".into(),
                    repo_root: "/workspace/demo-lab".into(),
                    blob_rel_path: "blobs/transcripts/s2.zst".into(),
                    blake3_hash: "b".repeat(64),
                    start_turn_index: 0,
                    end_turn_index: 3,
                    turn_count: 4,
                    user_turn_count: 2,
                    signal_count: 0,
                    user_turn_bitmap: "05".into(),
                    signal_turn_bitmap: String::new(),
                    first_ts: "2026-03-01T03:00:00.000Z".into(),
                    last_ts: "2026-03-01T04:00:00.000Z".into(),
                    timestamp: t4.into(),
                },
                // One session during Verification: 06:30..07:00 (30m = 1_800_000 ms)
                OpPayload::TranscriptChunkRecorded {
                    chunk_id: "tchk_01SWIM03".into(),
                    session_id: "ses_verify_1".into(),
                    host: "antigravity".into(),
                    workstream_id: Some(ws_id.into()),
                    cwd: "/workspace/demo-lab".into(),
                    repo_root: "/workspace/demo-lab".into(),
                    blob_rel_path: "blobs/transcripts/s3.zst".into(),
                    blake3_hash: "c".repeat(64),
                    start_turn_index: 0,
                    end_turn_index: 1,
                    turn_count: 2,
                    user_turn_count: 1,
                    signal_count: 0,
                    user_turn_bitmap: "01".into(),
                    signal_turn_bitmap: String::new(),
                    first_ts: "2026-03-01T06:30:00.000Z".into(),
                    last_ts: "2026-03-01T07:00:00.000Z".into(),
                    timestamp: t4.into(),
                },
            ],
        )
        .unwrap();

    let ws = store.get_workstream_by_id_or_slug(ws_id).unwrap().unwrap();
    let sw = build_workstream_swimlane(&store, &ws, ts_ms("2026-03-01T10:00:00.000Z"));

    assert_eq!(sw.workstream_id, ws_id);
    assert_eq!(sw.summary.total_wall_ms, 8 * 3_600_000);
    // 90m (overlapping union) + 30m = 120m = 7_200_000 ms
    assert_eq!(sw.summary.total_active_ms, 2 * 3_600_000);
    // Blocked span is 05:00..06:00 = 1h = 3_600_000 ms
    assert_eq!(sw.summary.total_blocked_ms, 3_600_000);
    assert!((sw.summary.efficiency_ratio - 0.25).abs() < 1e-9);
    assert_eq!(sw.summary.session_count, 3);
    assert_eq!(sw.summary.active_source, "transcript_session");
    assert!(sw.summary.has_explicit_transitions);
    assert_eq!(sw.summary.transition_count, 3);

    let primary = &sw.lanes[0];
    assert_eq!(primary.lane_kind, "workstream");
    assert_eq!(primary.spans.len(), 4);
    assert_eq!(primary.spans[0].stage, "Planned");
    assert_eq!(primary.spans[0].wall_ms, 2 * 3_600_000);
    assert_eq!(primary.spans[0].active_ms, 0);
    assert_eq!(primary.spans[1].stage, "Implementation");
    assert_eq!(primary.spans[1].wall_ms, 3 * 3_600_000);
    assert_eq!(primary.spans[1].active_ms, 5_400_000);
    assert_eq!(primary.spans[2].stage, "Blocked");
    assert_eq!(primary.spans[2].wall_ms, 3_600_000);
    assert_eq!(primary.spans[2].blocked_ms, 3_600_000);
    assert_eq!(primary.spans[3].stage, "Verification");
    assert_eq!(primary.spans[3].wall_ms, 2 * 3_600_000);
    assert_eq!(primary.spans[3].active_ms, 1_800_000);
    assert!(!primary.spans[3].ongoing);
    assert_eq!(sw.stage_totals.len(), 4);
}

#[test]
fn upsert_workstream_and_todo_emit_stage_transitions_without_triggering_drift_warnings() {
    let (_tmp, store) = open_test_store();
    let facts = demo_facts("sess_trans");

    // 1. Create workstream with initial stage -> MUST NOT emit redundant transition on creation
    let created = upsert_ws(
        &store,
        &facts,
        WorkstreamManageBody {
            action: "create".into(),
            slug: Some("alpha-swim".into()),
            title: Some("Alpha Swimlane".into()),
            goal: Some("Track stages".into()),
            stage: Some("Design".into()),
            ..Default::default()
        },
    );
    let ws = created.workstream.unwrap();
    assert_eq!(ws.provenance["stage"], "Design");
    assert_eq!(
        store
            .list_timeline(Some(&ws.id), 20, &ScopeFilter::All)
            .unwrap()
            .len(),
        0
    );

    // 2. Advance stage + toggle blocker + clear blocker + close -> emits 3+ stage_transition events
    upsert_ws(
        &store,
        &facts,
        WorkstreamManageBody {
            action: "update".into(),
            slug: Some("alpha-swim".into()),
            stage: Some("Implementation".into()),
            ..Default::default()
        },
    );
    upsert_ws(
        &store,
        &facts,
        WorkstreamManageBody {
            action: "update".into(),
            slug: Some("alpha-swim".into()),
            blockers: Some(vec!["Waiting on review".into()]),
            ..Default::default()
        },
    );
    upsert_ws(
        &store,
        &facts,
        WorkstreamManageBody {
            action: "update".into(),
            slug: Some("alpha-swim".into()),
            blockers: Some(vec![]),
            ..Default::default()
        },
    );

    // 3. Create todo (no transition) -> move to in_progress -> blocked -> done (3 todo transitions)
    let td = upsert_td(
        &store,
        &facts,
        TodoManageBody {
            action: "create".into(),
            title: Some("Build swimlane chart".into()),
            workstream_id: Some(ws.id.clone()),
            status: Some("inbox".into()),
            ..Default::default()
        },
        Some(ws.id.clone()),
    );
    for st in ["in_progress", "blocked", "done"] {
        upsert_td(
            &store,
            &facts,
            TodoManageBody {
                action: "update".into(),
                id: Some(td.id.clone()),
                status: Some(st.into()),
                ..Default::default()
            },
            Some(ws.id.clone()),
        );
    }

    let events = store
        .list_timeline(Some(&ws.id), 50, &ScopeFilter::All)
        .unwrap();
    let tx_events: Vec<_> = events
        .iter()
        .filter(|e| e.kind == STAGE_TRANSITION_KIND)
        .collect();
    assert_eq!(tx_events.len(), 6);
    assert!(
        tx_events.iter().any(|e| {
            e.metadata.get("from_stage").and_then(|v| v.as_str()) == Some("Design")
                && e.metadata.get("stage").and_then(|v| v.as_str()) == Some("Implementation")
        }),
        "workstream stage transition must preserve from_stage for initial span recovery"
    );

    // Auto stage_transition events MUST NOT falsely trigger "3+ logged milestones" drift warning!
    let ws_now = store.get_workstream_by_id_or_slug(&ws.id).unwrap().unwrap();
    let warnings = compute_status_drift_warnings(&store, Some(&ws_now), "project:demo-lab");
    assert!(warnings.is_empty(), "unexpected drift warnings: {:?}", warnings);

    // Swimlane MUST include primary workstream lane + todo lane with explicit transitions
    let sw = build_workstream_swimlane(&store, &ws_now, chrono::Utc::now().timestamp_millis() + 60_000);
    assert!(sw.summary.has_explicit_transitions);
    assert_eq!(sw.summary.transition_count, 6);
    assert_eq!(sw.lanes.len(), 2);
    assert_eq!(sw.lanes[0].lane_kind, "workstream");
    assert_eq!(sw.lanes[1].lane_kind, "todo");
    assert_eq!(sw.lanes[1].id, td.id);
    assert!(sw.lanes[1].spans.iter().any(|s| s.status == "blocked"));
    assert!(sw.lanes[1].spans.iter().any(|s| s.status == "done"));
}

#[test]
fn swimlane_handles_historical_milestones_child_workstreams_and_pulse_fallback() {
    let (_tmp, store) = open_test_store();
    let actor = ActorRef {
        kind: "agent".into(),
        client: "test".into(),
        session_id: None,
    };
    let master_id = "ws_01MASTERHISTORICAL000001";
    let child_id = "ws_01CHILDHISTORICAL0000001";

    store
        .commit_ops(
            actor,
            Some("project:demo-lab"),
            vec![
                OpPayload::WorkstreamUpsert {
                    id: master_id.into(),
                    slug: "master-hist".into(),
                    title: "Master Historical".into(),
                    status: "active".into(),
                    goal: "Historical stream".into(),
                    current_state: "Ongoing".into(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({}),
                    repo_refs: vec![],
                    canvas_layout: json!({}),
                    timestamp: "2026-03-02T00:00:00.000Z".into(),
                },
                OpPayload::WorkstreamUpsert {
                    id: child_id.into(),
                    slug: "child-wave1".into(),
                    title: "Child Wave 1".into(),
                    status: "done".into(),
                    goal: "Wave 1".into(),
                    current_state: "Done".into(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({ "parent_workstream_id": master_id }),
                    repo_refs: vec![],
                    canvas_layout: json!({}),
                    timestamp: "2026-03-02T01:00:00.000Z".into(),
                },
                OpPayload::WorkstreamUpsert {
                    id: child_id.into(),
                    slug: "child-wave1".into(),
                    title: "Child Wave 1".into(),
                    status: "done".into(),
                    goal: "Wave 1".into(),
                    current_state: "Done".into(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({ "parent_workstream_id": master_id }),
                    repo_refs: vec![],
                    canvas_layout: json!({}),
                    timestamp: "2026-03-02T02:00:00.000Z".into(),
                },
                OpPayload::TimelineAppend {
                    id: "tml_01HIST01".into(),
                    timestamp: "2026-03-02T01:00:00.000Z".into(),
                    workstream_id: Some(master_id.into()),
                    todo_id: None,
                    kind: "milestone".into(),
                    summary: "Design Spec: Frozen architecture contract".into(),
                    details: String::new(),
                    files: vec![],
                    commit_sha: String::new(),
                    metadata: json!({}),
                },
                OpPayload::TimelineAppend {
                    id: "tml_01HIST02".into(),
                    timestamp: "2026-03-02T03:00:00.000Z".into(),
                    workstream_id: Some(master_id.into()),
                    todo_id: None,
                    kind: "decision".into(),
                    summary: "Implementation Complete: Core logic ready".into(),
                    details: String::new(),
                    files: vec![],
                    commit_sha: String::new(),
                    metadata: json!({}),
                },
            ],
        )
        .unwrap();

    let master = store.get_workstream_by_id_or_slug(master_id).unwrap().unwrap();
    let sw = build_workstream_swimlane(&store, &master, ts_ms("2026-03-02T05:00:00.000Z"));

    assert!(!sw.summary.has_explicit_transitions);
    assert_eq!(sw.summary.active_source, "timeline_pulse");
    assert_eq!(sw.summary.total_wall_ms, 5 * 3_600_000);
    assert!(sw.summary.total_active_ms > 0);
    assert!(sw.summary.total_active_ms <= sw.summary.total_wall_ms);
    // Primary lane + 1 child_workstream lane
    assert_eq!(sw.lanes.len(), 2);
    assert_eq!(sw.lanes[0].spans.len(), 3);
    assert_eq!(sw.lanes[0].spans[0].stage, "Design & Plan");
    assert_eq!(sw.lanes[0].spans[1].stage, "Implementation Complete");
    assert_eq!(sw.lanes[0].spans[2].stage, "Current Stage");
    assert!(sw.lanes[0].spans[2].ongoing);
    assert_eq!(sw.lanes[1].lane_kind, "child_workstream");
    assert_eq!(sw.lanes[1].slug.as_deref(), Some("child-wave1"));
    assert_eq!(sw.lanes[1].wall_ms, 3_600_000);
    assert_eq!(sw.markers.len(), 2);
}

#[test]
fn swimlane_splits_multiday_session_overnight_gaps_and_coalesces_noisy_milestones() {
    let (_tmp, store) = open_test_store();
    let actor = ActorRef {
        kind: "agent".into(),
        client: "test".into(),
        session_id: None,
    };
    let ws_id = "ws_01MULTIDAY00000000000001";
    let mut ops = vec![
        OpPayload::WorkstreamUpsert {
            id: ws_id.into(),
            slug: "multiday-stream".into(),
            title: "Multi-Day Stream".into(),
            status: "done".into(),
            goal: "Verify multi-day burst split and phase coalescing".into(),
            current_state: "Done".into(),
            cautions: vec![],
            decisions: vec![],
            blockers: vec![],
            open_questions: vec![],
            next_steps: vec![],
            touched_files: vec![],
            provenance: json!({}),
            repo_refs: vec![],
            canvas_layout: json!({}),
            timestamp: "2026-03-01T10:00:00.000Z".into(),
        },
        // 500ms micro-shard right after creation -> MUST be swallowed into next phase!
        OpPayload::TimelineAppend {
            id: "tml_01MD00".into(),
            timestamp: "2026-03-01T10:00:00.500Z".into(),
            workstream_id: Some(ws_id.into()),
            todo_id: None,
            kind: "milestone".into(),
            summary: "Initialized branch".into(),
            details: String::new(),
            files: vec![],
            commit_sha: String::new(),
            metadata: json!({}),
        },
        // Two consecutive Wave 1 milestones -> MUST coalesce into ONE "Wave 1" stage!
        OpPayload::TimelineAppend {
            id: "tml_01MD01".into(),
            timestamp: "2026-03-01T10:30:00.000Z".into(),
            workstream_id: Some(ws_id.into()),
            todo_id: None,
            kind: "milestone".into(),
            summary: "Completed Wave 1 part A".into(),
            details: String::new(),
            files: vec![],
            commit_sha: String::new(),
            metadata: json!({}),
        },
        OpPayload::TimelineAppend {
            id: "tml_01MD02".into(),
            timestamp: "2026-03-01T11:00:00.000Z".into(),
            workstream_id: Some(ws_id.into()),
            todo_id: None,
            kind: "milestone".into(),
            summary: "Completed Wave 1 part B".into(),
            details: String::new(),
            files: vec![],
            commit_sha: String::new(),
            metadata: json!({}),
        },
        // Next morning after 14h overnight gap: Wave 2 + Cutover
        OpPayload::TimelineAppend {
            id: "tml_01MD03".into(),
            timestamp: "2026-03-02T01:00:00.000Z".into(),
            workstream_id: Some(ws_id.into()),
            todo_id: None,
            kind: "milestone".into(),
            summary: "Shipped Wave 2 core".into(),
            details: String::new(),
            files: vec![],
            commit_sha: String::new(),
            metadata: json!({}),
        },
        OpPayload::TimelineAppend {
            id: "tml_01MD04".into(),
            timestamp: "2026-03-02T01:15:00.000Z".into(),
            workstream_id: Some(ws_id.into()),
            todo_id: None,
            kind: "milestone".into(),
            summary: "Live cutover finished".into(),
            details: String::new(),
            files: vec![],
            commit_sha: String::new(),
            metadata: json!({}),
        },
        // Long 15h+ multi-day transcript session (> 90m split threshold)
        OpPayload::TranscriptChunkRecorded {
            chunk_id: "tchk_01MD01".into(),
            session_id: "ses_multiday_1".into(),
            host: "antigravity".into(),
            workstream_id: Some(ws_id.into()),
            cwd: "/workspace/demo-lab".into(),
            repo_root: "/workspace/demo-lab".into(),
            blob_rel_path: "blobs/transcripts/md1.zst".into(),
            blake3_hash: "d".repeat(64),
            start_turn_index: 0,
            end_turn_index: 5,
            turn_count: 6,
            user_turn_count: 3,
            signal_count: 1,
            user_turn_bitmap: "07".into(),
            signal_turn_bitmap: "01".into(),
            first_ts: "2026-03-01T10:00:00.000Z".into(),
            last_ts: "2026-03-02T01:15:00.000Z".into(),
            timestamp: "2026-03-02T01:15:00.000Z".into(),
        },
    ];
    // Close workstream at 01:15 next day
    ops.push(OpPayload::WorkstreamUpsert {
        id: ws_id.into(),
        slug: "multiday-stream".into(),
        title: "Multi-Day Stream".into(),
        status: "done".into(),
        goal: "Verify multi-day burst split and phase coalescing".into(),
        current_state: "Done".into(),
        cautions: vec![],
        decisions: vec![],
        blockers: vec![],
        open_questions: vec![],
        next_steps: vec![],
        touched_files: vec![],
        provenance: json!({}),
        repo_refs: vec![],
        canvas_layout: json!({}),
        timestamp: "2026-03-02T01:15:00.000Z".into(),
    });
    store.commit_ops(actor, Some("project:demo-lab"), ops).unwrap();

    let ws = store.get_workstream_by_id_or_slug(ws_id).unwrap().unwrap();
    let sw = build_workstream_swimlane(&store, &ws, ts_ms("2026-03-02T02:00:00.000Z"));
    let primary = &sw.lanes[0];

    // 1. Multi-day session MUST NOT claim 100% active across the 14h overnight gap!
    assert_eq!(sw.summary.active_source, "transcript_session");
    assert!(
        sw.summary.total_active_ms < 3 * 3_600_000,
        "overnight idle gap must be excluded from active_ms, got {}",
        sw.summary.total_active_ms
    );
    assert!(
        primary.activity_segments.len() >= 2,
        "expected separate Day 1 and Day 2 active bursts, got {:?}",
        primary.activity_segments
    );

    // 2. Micro-shard swallowed + consecutive Wave 1 milestones merged into one clean "Wave 1"
    let stages: Vec<&str> = primary.spans.iter().map(|s| s.stage.as_str()).collect();
    assert_eq!(stages, vec!["Wave 1", "Wave 2", "Migration & Cutover"]);
    assert!(primary.spans.iter().all(|s| s.wall_ms >= 2 * 60_000));
}
