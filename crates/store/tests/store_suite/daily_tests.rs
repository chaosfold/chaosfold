use chrono::{TimeZone, Utc};
use kernel_core::models::{new_ulid, AssetDescriptor};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_store::daily::{
    default_local_tz_offset_minutes, local_date_bounds_utc, make_tz_offset, resolve_date_spec,
    weekday_short,
};
use kernel_store::Store;
use serde_json::json;
use tempfile::tempdir;

#[test]
fn date_spec_resolution_weekdays_ranges_and_timezone_bounds() {
    let _ = default_local_tz_offset_minutes();
    let _ = make_tz_offset(120);
    // 2026-01-18 is Sunday (in +02:00: 2026-01-18 14:00+02:00 -> 2026-01-18T12:00:00Z)
    let sun_utc = Utc.with_ymd_and_hms(2026, 1, 18, 12, 0, 0).unwrap();

    assert_eq!(
        resolve_date_spec("today", 120, sun_utc).unwrap(),
        ("2026-01-18".into(), "2026-01-18".into())
    );
    assert_eq!(
        resolve_date_spec("", 120, sun_utc).unwrap(),
        ("2026-01-18".into(), "2026-01-18".into())
    );
    assert_eq!(
        resolve_date_spec("yesterday", 120, sun_utc).unwrap(),
        ("2026-01-17".into(), "2026-01-17".into())
    );
    // All 7 weekdays including same-day "last-sunday" -> 7 days prior
    for (spec, expected) in [
        ("last-monday", "2026-01-12"),
        ("last-tuesday", "2026-01-13"),
        ("last-wednesday", "2026-01-14"),
        ("last-thursday", "2026-01-15"),
        ("last-friday", "2026-01-16"),
        ("last-saturday", "2026-01-17"),
        ("last-sunday", "2026-01-11"),
    ] {
        assert_eq!(
            resolve_date_spec(spec, 120, sun_utc).unwrap(),
            (expected.into(), expected.into())
        );
    }
    assert_eq!(
        resolve_date_spec("7d", 120, sun_utc).unwrap(),
        ("2026-01-12".into(), "2026-01-18".into())
    );
    assert_eq!(
        resolve_date_spec("last-3d", 120, sun_utc).unwrap(),
        ("2026-01-16".into(), "2026-01-18".into())
    );
    assert_eq!(
        resolve_date_spec("2026-01-12..2026-01-14", 120, sun_utc).unwrap(),
        ("2026-01-12".into(), "2026-01-14".into())
    );
    // Error paths
    assert!(resolve_date_spec("not-a-date", 120, sun_utc).is_err());
    assert!(resolve_date_spec("badd", 120, sun_utc).is_err());
    assert!(resolve_date_spec("last-funday", 120, sun_utc).is_err());
    assert!(resolve_date_spec("2026-01-16..2026-01-14", 120, sun_utc).is_err());
    assert!(resolve_date_spec("bad..2026-01-14", 120, sun_utc).is_err());
    assert!(resolve_date_spec("2026-01-14..bad", 120, sun_utc).is_err());

    // Local +02:00 bounds for 2026-01-14 -> 2026-01-13T22:00:00.000Z .. 2026-01-14T22:00:00.000Z
    let (s, e) = local_date_bounds_utc("2026-01-14", "2026-01-14", 120).unwrap();
    assert_eq!(s, "2026-01-13T22:00:00.000Z");
    assert_eq!(e, "2026-01-14T22:00:00.000Z");
    assert!(local_date_bounds_utc("bad", "2026-01-14", 120).is_err());
    assert!(local_date_bounds_utc("2026-01-14", "bad", 120).is_err());
    assert!(local_date_bounds_utc("2026-01-15", "2026-01-14", 120).is_err());

    for day in 12..=18 {
        let nd = chrono::NaiveDate::from_ymd_opt(2026, 1, day).unwrap();
        assert_eq!(weekday_short(nd).len(), 3);
    }
}

#[test]
fn daily_rollup_detail_notes_imported_filter_tz_and_doctor_golden_invariant() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let ws_id = format!("ws_{}", new_ulid());
    let imported_ws_id = format!("ws_{}", new_ulid());

    // 2026-01-13T22:30:00Z is 2026-01-14 00:30 in UTC+02:00 (Wednesday)
    let wed_local_ts = "2026-01-13T22:30:00Z";
    let wed_midday_ts = "2026-01-14T06:00:00Z";
    let tue_ts = "2026-01-13T06:00:00Z";

    store
        .commit_ops(
            ActorRef::default(),
            Some("project:alpha"),
            vec![
                OpPayload::WorkstreamUpsert {
                    id: ws_id.clone(),
                    slug: "daily-ws".into(),
                    title: "Daily Workstream".into(),
                    status: "active".into(),
                    goal: "Ship daily episodic view".into(),
                    current_state: "Working on Wednesday".into(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({}),
                    repo_refs: vec![],
                    canvas_layout: json!({}),
                    timestamp: wed_local_ts.into(),
                },
                OpPayload::WorkstreamUpsert {
                    id: imported_ws_id.clone(),
                    slug: "imported-ws".into(),
                    title: "Imported Historical WS".into(),
                    status: "active".into(),
                    goal: "Legacy import".into(),
                    current_state: "Imported".into(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({ "imported_from": "/old/context.md" }),
                    repo_refs: vec![],
                    canvas_layout: json!({}),
                    timestamp: wed_midday_ts.into(),
                },
                OpPayload::WorkstreamAddRef {
                    ref_id: format!("ref_{}", new_ulid()),
                    workstream_id: ws_id.clone(),
                    name: "wed-design.md".into(),
                    description: "Wednesday architecture doc".into(),
                    kind: "reference".into(),
                    content_md: "# Wed Design".into(),
                    metadata: json!({}),
                    timestamp: wed_midday_ts.into(),
                },
                OpPayload::WorkstreamAddRef {
                    ref_id: format!("ref_{}", new_ulid()),
                    workstream_id: imported_ws_id.clone(),
                    name: "imported-ref.md".into(),
                    description: "Legacy ref".into(),
                    kind: "reference".into(),
                    content_md: "# Old".into(),
                    metadata: json!({}),
                    timestamp: wed_midday_ts.into(),
                },
                OpPayload::WorkstreamAddRef {
                    ref_id: format!("ref_{}", new_ulid()),
                    workstream_id: imported_ws_id.clone(),
                    name: "legacy-meta-ref.md".into(),
                    description: "Legacy migrated ref added ms after ws_created".into(),
                    kind: "reference".into(),
                    content_md: "# Legacy migrated".into(),
                    metadata: json!({ "legacy_source": "archive-v0" }),
                    timestamp: "2026-01-14T06:00:01Z".into(),
                },
                OpPayload::TimelineAppend {
                    id: format!("tml_{}", new_ulid()),
                    timestamp: wed_local_ts.into(),
                    workstream_id: Some(ws_id.clone()),
                    todo_id: None,
                    kind: "milestone".into(),
                    summary: "Finished cache redesign at 02:30 local".into(),
                    details: "Detailed milestone".into(),
                    files: vec![],
                    commit_sha: "abc1234".into(),
                    metadata: json!({}),
                },
                OpPayload::TodoUpsert {
                    id: format!("tod_{}", new_ulid()),
                    workstream_id: Some(ws_id.clone()),
                    title: "Verify Wednesday rollout".into(),
                    description: "Check metrics".into(),
                    status: "done".into(),
                    priority: 1,
                    due_at: None,
                    source: "user".into(),
                    blocker_reason: String::new(),
                    tags: vec![],
                    attachments: vec![],
                    timestamp: wed_midday_ts.into(),
                },
                OpPayload::LearningCapture {
                    id: format!("lrn_{}", new_ulid()),
                    external_dl_id: Some("DL-20260114-01".into()),
                    timestamp: "2026-01-14".into(), // date-only legacy learning
                    source_workstream_id: Some(ws_id.clone()),
                    source_slug: String::new(),
                    source_sections: String::new(),
                    learning_type: "best-practice".into(),
                    pattern_key: "daily.tz".into(),
                    summary: "Always bucket by local timezone".into(),
                    details: "Avoid UTC date shift".into(),
                    why_reusable: "Universal".into(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::LearningCapture {
                    id: format!("lrn_{}", new_ulid()),
                    external_dl_id: None,
                    timestamp: wed_midday_ts.into(),
                    source_workstream_id: None,
                    source_slug: "custom-slug".into(),
                    source_sections: String::new(),
                    learning_type: "pitfall".into(),
                    pattern_key: "daily.unassigned".into(),
                    summary: "Standalone learning".into(),
                    details: "Details".into(),
                    why_reusable: "Yes".into(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::MemoryUpsert {
                    id: new_ulid(),
                    key: "daily.real-memory".into(),
                    name: "real-memory".into(),
                    title: "Real Wed Memory".into(),
                    layer: "detailed".into(),
                    status: "active".into(),
                    is_init: false,
                    freshness_profile: "workflow".into(),
                    description: "Created on Wed".into(),
                    body: "Body".into(),
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: String::new(),
                    stage: String::new(),
                    actionability: String::new(),
                    recurrence_count: 1,
                    verification_status: "verified".into(),
                    provenance: json!({}),
                    base_op_id: String::new(),
                    causality: None,
                    last_updated_at: wed_midday_ts.into(),
                    last_confirmed_at: None,
                },
                OpPayload::MemoryUpsert {
                    id: new_ulid(),
                    key: "daily.imported-memory".into(),
                    name: "imported-memory".into(),
                    title: "Imported Memory".into(),
                    layer: "detailed".into(),
                    status: "active".into(),
                    is_init: false,
                    freshness_profile: "workflow".into(),
                    description: "Migrated".into(),
                    body: "Body".into(),
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: String::new(),
                    stage: String::new(),
                    actionability: String::new(),
                    recurrence_count: 1,
                    verification_status: "verified".into(),
                    provenance: json!({ "imported_from": "/old/mem.md" }),
                    base_op_id: String::new(),
                    causality: None,
                    last_updated_at: wed_midday_ts.into(),
                    last_confirmed_at: None,
                },
                OpPayload::AssetUpsert {
                    id: format!("ast_{}", new_ulid()),
                    uri: "dataset://daily/wed-table".into(),
                    title: "Wed Table".into(),
                    description: "Real dataset".into(),
                    kind: "parquet_dataset".into(),
                    storage_mode: "external".into(),
                    source_url: "file:///tmp/wed.parquet".into(),
                    mount_name: "local_fs".into(),
                    remote_prefix: "/tmp/wed.parquet".into(),
                    local_blob_sha256: String::new(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 100,
                    object_count: 1,
                    etag: "e1".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: wed_midday_ts.into(),
                },
                OpPayload::AssetUpsert {
                    id: format!("ast_{}", new_ulid()),
                    uri: "dataset://daily/imported-table".into(),
                    title: "Imported Table".into(),
                    description: "Legacy dataset".into(),
                    kind: "raw_blob".into(),
                    storage_mode: "external".into(),
                    source_url: "file:///tmp/old.csv".into(),
                    mount_name: "local_fs".into(),
                    remote_prefix: "/tmp/old.csv".into(),
                    local_blob_sha256: String::new(),
                    mime_type: "text/csv".into(),
                    byte_size: 50,
                    object_count: 1,
                    etag: "e2".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({ "imported_from": "/old/data.csv" }),
                    verification_status: "verified".into(),
                    timestamp: wed_midday_ts.into(),
                },
                // Tuesday entities across ALL 8 source types + malformed timestamp (exercising strict local-date boundary exclusion)
                OpPayload::TimelineAppend {
                    id: format!("tml_{}", new_ulid()),
                    timestamp: tue_ts.into(),
                    workstream_id: Some("ws_deleted_or_missing".into()),
                    todo_id: None,
                    kind: "decision".into(),
                    summary: "Tuesday decision".into(),
                    details: String::new(),
                    files: vec![],
                    commit_sha: String::new(),
                    metadata: json!({}),
                },
                OpPayload::TimelineAppend {
                    id: format!("tml_{}", new_ulid()),
                    timestamp: "2026-01-1a".into(), // malformed 10-char timestamp inside SQL wide window
                    workstream_id: None,
                    todo_id: None,
                    kind: "note".into(),
                    summary: "Malformed ts skipped".into(),
                    details: String::new(),
                    files: vec![],
                    commit_sha: String::new(),
                    metadata: json!({}),
                },
                OpPayload::TimelineAppend {
                    id: format!("tml_{}", new_ulid()),
                    timestamp: "2026-01-2".into(), // malformed 9-char timestamp inside SQL wide window
                    workstream_id: None,
                    todo_id: None,
                    kind: "note".into(),
                    summary: "Short ts skipped".into(),
                    details: String::new(),
                    files: vec![],
                    commit_sha: String::new(),
                    metadata: json!({}),
                },
                OpPayload::WorkstreamUpsert {
                    id: "ws_tue_only".into(),
                    slug: "tue-ws".into(),
                    title: "Tuesday Workstream".into(),
                    status: "active".into(),
                    goal: "Tuesday work".into(),
                    current_state: "Done Tuesday".into(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({}),
                    repo_refs: vec![],
                    canvas_layout: json!({}),
                    timestamp: tue_ts.into(),
                },
                OpPayload::WorkstreamAddRef {
                    ref_id: format!("ref_{}", new_ulid()),
                    workstream_id: "ws_tue_only".into(),
                    name: "tue-ref.md".into(),
                    description: "Tuesday ref".into(),
                    kind: "reference".into(),
                    content_md: "# Tue".into(),
                    metadata: json!({}),
                    timestamp: tue_ts.into(),
                },
                OpPayload::TodoUpsert {
                    id: format!("tod_{}", new_ulid()),
                    workstream_id: Some("ws_tue_only".into()),
                    title: "Tuesday todo".into(),
                    description: String::new(),
                    status: "open".into(),
                    priority: 2,
                    due_at: None,
                    source: "user".into(),
                    blocker_reason: String::new(),
                    tags: vec![],
                    attachments: vec![],
                    timestamp: tue_ts.into(),
                },
                OpPayload::LearningCapture {
                    id: format!("lrn_{}", new_ulid()),
                    external_dl_id: None,
                    timestamp: tue_ts.into(),
                    source_workstream_id: None,
                    source_slug: String::new(),
                    source_sections: String::new(),
                    learning_type: "pitfall".into(),
                    pattern_key: "tue.only".into(),
                    summary: "Tuesday learning".into(),
                    details: String::new(),
                    why_reusable: String::new(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::MemoryUpsert {
                    id: new_ulid(),
                    key: "daily.tue-memory".into(),
                    name: "tue-memory".into(),
                    title: "Tuesday Memory".into(),
                    layer: "detailed".into(),
                    status: "active".into(),
                    is_init: false,
                    freshness_profile: "workflow".into(),
                    description: "Tue".into(),
                    body: "Body".into(),
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: String::new(),
                    stage: String::new(),
                    actionability: String::new(),
                    recurrence_count: 1,
                    verification_status: "verified".into(),
                    provenance: json!({}),
                    base_op_id: String::new(),
                    causality: None,
                    last_updated_at: tue_ts.into(),
                    last_confirmed_at: None,
                },
                OpPayload::AssetUpsert {
                    id: format!("ast_{}", new_ulid()),
                    uri: "dataset://daily/tue-table".into(),
                    title: "Tuesday Table".into(),
                    description: "Tue".into(),
                    kind: "raw_blob".into(),
                    storage_mode: "external".into(),
                    source_url: "file:///tmp/tue.csv".into(),
                    mount_name: "local_fs".into(),
                    remote_prefix: "/tmp/tue.csv".into(),
                    local_blob_sha256: String::new(),
                    mime_type: "text/csv".into(),
                    byte_size: 10,
                    object_count: 1,
                    etag: "et".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: tue_ts.into(),
                },
                // Daily Note for Wednesday + empty-event Thursday note
                OpPayload::DailyNoteUpsert {
                    date: "2026-01-14".into(),
                    headline: "Cache redesign & daily index".into(),
                    summary: "Completed cache overhaul.".into(),
                    user_notes: "Met with team at 3pm.".into(),
                    highlights: vec!["Shipped cache".into()],
                    tags: vec!["architecture".into()],
                    timestamp: wed_midday_ts.into(),
                },
                OpPayload::DailyNoteUpsert {
                    date: "2026-01-15".into(),
                    headline: "Quiet planning day".into(),
                    summary: String::new(),
                    user_notes: "Reading papers".into(),
                    highlights: vec![],
                    tags: vec![],
                    timestamp: "2026-01-15T06:00:00Z".into(),
                },
            ],
        )
        .unwrap();

    // Ingest two real Layer 0 transcript sessions (one with user text, one assistant-only for fallback title)
    let t1 = dir.path().join("wed-chat.jsonl");
    std::fs::write(
        &t1,
        format!(
            "{}\n{}\n",
            json!({"step_index":0,"type":"USER_INPUT","created_at":"2026-01-14T04:00:00Z","content":format!("<USER_REQUEST>\nI prefer LRU cache: {}\n</USER_REQUEST>", "Discuss cache invalidation ".repeat(12))}),
            json!({"step_index":1,"type":"PLANNER_RESPONSE","created_at":"2026-01-14T04:01:00Z","content":"Sounds great."})
        ),
    )
    .unwrap();
    store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &t1, host_hint: "antigravity", session_id_override: Some("conv_wed_1"), workstream_id: Some(&ws_id), cwd: "/workspace/app", repo_root: "/workspace/app", actor: ActorRef::default() })
        .unwrap();

    let t2 = dir.path().join("wed-span.jsonl");
    std::fs::write(
        &t2,
        format!(
            "{}\n{}\n{}\n",
            json!({"role":"assistant","timestamp":"2026-01-14T02:00:00Z","content":"boot"}),
            json!({"role":"user","timestamp":"2026-01-16T02:00:00Z","content":"Friday follow-up"}),
            json!({"role":"user","timestamp":"2026-01-16T03:00:00Z","content":"Friday wrap-up"})
        ),
    )
    .unwrap();
    store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &t2, host_hint: "generic", session_id_override: Some("conv_span_2"), workstream_id: None, cwd: "/workspace/other", repo_root: "/workspace/other", actor: ActorRef::default() })
        .unwrap();

    // Tuesday-only session with malformed first_ts (exercises first_ld fallback + date-range skip)
    let t3 = dir.path().join("tue-only.jsonl");
    std::fs::write(
        &t3,
        format!(
            "{}\n{}\n",
            json!({"role":"user","timestamp":"2026-01-1a","content":"tue start"}),
            json!({"role":"assistant","timestamp":"2026-01-13T06:00:00Z","content":"tue end"})
        ),
    )
    .unwrap();
    store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &t3, host_hint: "generic", session_id_override: Some("conv_tue_only"), workstream_id: None, cwd: "/workspace/tue", repo_root: "/workspace/tue", actor: ActorRef::default() })
        .unwrap();

    // Invalid date bounds error paths on daily_rollup / daily_detail
    assert!(store
        .daily_rollup("bad", "2026-01-14", 120, &ScopeFilter::All, false)
        .is_err());
    assert!(store
        .daily_detail("bad", "2026-01-14", 120, &ScopeFilter::All, false)
        .is_err());

    // Daily rollup in +02:00 (excluding imported by default)
    let days = store
        .daily_rollup("2026-01-13", "2026-01-20", 120, &ScopeFilter::All, false)
        .unwrap();
    assert!(days.iter().any(|d| d.date == "2026-01-14" && d.weekday == "Wed" && d.has_note && d.imported_events == 5));
    assert!(days.iter().any(|d| d.date == "2026-01-15" && d.has_note && d.total_events == 0));
    assert!(days.iter().any(|d| d.date == "2026-01-16" && d.session_count == 1));
    // Verify multi-day session does NOT produce phantom activity on idle middle day (2026-01-15)
    let thu = store
        .daily_detail("2026-01-15", "2026-01-15", 120, &ScopeFilter::All, false)
        .unwrap();
    assert!(thu.sessions.is_empty());
    let fri = store
        .daily_detail("2026-01-16", "2026-01-16", 120, &ScopeFilter::All, false)
        .unwrap();
    assert_eq!(fri.sessions.len(), 1);
    assert_eq!(fri.sessions[0].turn_count, 2);
    assert_eq!(fri.sessions[0].session_turn_count, 3);
    assert_eq!(fri.sessions[0].preview, "Friday follow-up");
    assert_eq!(fri.sessions[0].latest_preview, "Friday wrap-up");
    assert_eq!(fri.sessions[0].first_turn_index, 1);
    assert_eq!(fri.sessions[0].last_turn_index, 2);
    assert_eq!(fri.items[0].title, "Friday wrap-up");
    assert!(fri.items[0].summary.starts_with("Started: Friday follow-up · 2 turns"));

    // Wednesday detail (excluding imported)
    let wed = store
        .daily_detail("2026-01-14", "2026-01-14", 120, &ScopeFilter::All, false)
        .unwrap();
    assert_eq!(wed.weekday, "Wed");
    assert_eq!(wed.imported_events_hidden, 5);
    assert!(wed.note.is_some());
    assert_eq!(wed.sessions.len(), 2);
    assert!(wed.sessions.iter().any(|s| s.session_id == "conv_wed_1" && s.preview.ends_with('…')));
    assert!(wed.sessions.iter().any(|s| {
        s.session_id == "conv_span_2"
            && s.preview == "boot"
            && s.turn_count == 1
            && s.session_turn_count == 3
            && s.latest_preview.is_empty()
    }));
    assert!(wed.items.iter().any(|i| i.title.contains("Finished cache redesign at 02:30 local")));
    assert!(wed.items.iter().any(|i| i.title.contains("Always bucket by local timezone")));
    assert!(!wed.items.iter().any(|i| i.title == "Tuesday decision"));
    assert!(!wed.workstream_groups.is_empty());
    assert!(!wed.unassigned_items.is_empty());

    // Including imported reveals all 5 imported entities (including legacy_source ref written after ws_created)
    let wed_all = store
        .daily_detail("2026-01-14", "2026-01-14", 120, &ScopeFilter::All, true)
        .unwrap();
    assert_eq!(wed_all.imported_events_hidden, 0);
    assert_eq!(wed_all.total_events, wed.total_events + 5);

    // Multi-day range detail (including missing ws fallback group for Tuesday decision)
    let range = store
        .daily_detail("2026-01-13", "2026-01-14", 120, &ScopeFilter::All, false)
        .unwrap();
    assert_eq!(range.weekday, "Tue..Wed");
    assert!(range.note.is_none());
    assert!(range.workstream_groups.iter().any(|g| g.workstream_id == "ws_deleted_or_missing"));

    // Daily rollup when only imported items exist on a day (verify empty-after-filter skip vs include)
    let imported_only_dir = tempdir().unwrap();
    let s2 = Store::open(imported_only_dir.path()).unwrap();
    s2.commit_ops(
        ActorRef::default(),
        None,
        vec![OpPayload::MemoryUpsert {
            id: new_ulid(),
            key: "imp.only".into(),
            name: "imp".into(),
            title: "Imp Only".into(),
            layer: "detailed".into(),
            status: "active".into(),
            is_init: false,
            freshness_profile: "workflow".into(),
            description: "d".into(),
            body: "b".into(),
            pattern_key: String::new(),
            component: String::new(),
            kind: String::new(),
            stage: String::new(),
            actionability: String::new(),
            recurrence_count: 1,
            verification_status: "verified".into(),
            provenance: json!({ "imported_from": "/old.md" }),
            base_op_id: String::new(),
            causality: None,
            last_updated_at: "2026-01-14T05:00:00Z".into(),
            last_confirmed_at: None,
        }],
    )
    .unwrap();
    assert!(s2
        .daily_rollup("2026-01-14", "2026-01-14", 120, &ScopeFilter::All, false)
        .unwrap()
        .is_empty());
    assert_eq!(
        s2.daily_rollup("2026-01-14", "2026-01-14", 120, &ScopeFilter::All, true)
            .unwrap()
            .len(),
        1
    );

    // Scope merge updates daily_notes + doctor_verify passes Golden Invariant with daily_notes!
    store.merge_scope("project:alpha", "project:beta", ActorRef::default()).unwrap();
    let note_after = store.get_daily_note("2026-01-14").unwrap().unwrap();
    assert_eq!(note_after.scope_id, "project:beta");
    let report = store.doctor_verify().unwrap();
    assert!(report.ok, "doctor failed: {:?}", report.count_mismatches);
    assert_eq!(report.live_counts.get("daily_notes"), Some(&2));
}

#[test]
fn identical_hlc_daily_note_upserts_are_strictly_commutative_across_oplog_and_snapshot_merge() {
    use kernel_core::hlc::Hlc;
    use kernel_core::ops::OpEnvelope;
    use kernel_store::replay_guard::diff_control_plane_state;
    use kernel_store::SnapshotManager;
    use std::collections::BTreeMap;

    let hlc = Hlc::new(1_770_000_000_000, 7, "rep_same");
    let mk_daily = |op_id: &str, scope: &str, headline: &str, summary: &str, ts: &str| OpEnvelope {
        op_id: op_id.into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: hlc.clone(),
        replica_id: "rep_same".into(),
        scope_id: scope.into(),
        actor: ActorRef::default(),
        payload: OpPayload::DailyNoteUpsert {
            date: "2026-02-14".into(),
            headline: headline.into(),
            summary: summary.into(),
            user_notes: String::new(),
            highlights: vec![],
            tags: vec![],
            timestamp: ts.into(),
        },
    };

    // Case (a): identical HLC, different body (tie-broken by revision)
    // Case (b): identical HLC + body, different updated_at (tie-broken by updated_at)
    // Case (c): identical HLC + body + updated_at, different raw_scope_id (tie-broken by raw_scope_id)
    let cases = [
        (
            "diff-body",
            mk_daily("op_a1", "personal", "Alpha", "Body Alpha", "2026-02-14T10:00:00Z"),
            mk_daily("op_b1", "personal", "Beta", "Body Beta", "2026-02-14T10:00:00Z"),
        ),
        (
            "diff-updated-at",
            mk_daily("op_a2", "personal", "Same", "Same Body", "2026-02-14T10:00:00Z"),
            mk_daily("op_b2", "personal", "Same", "Same Body", "2026-02-14T10:05:00Z"),
        ),
        (
            "diff-raw-scope",
            mk_daily("op_a3", "project:alpha", "Same", "Same Body", "2026-02-14T10:00:00Z"),
            mk_daily("op_b3", "project:zeta", "Same", "Same Body", "2026-02-14T10:00:00Z"),
        ),
    ];

    for (label, op_a, op_b) in cases {
        let ab = crate::convergence_harness::replay_ops_one_per_tx(
            &[op_a.clone(), op_b.clone()],
            None,
        );
        let ba = crate::convergence_harness::replay_ops_one_per_tx(
            &[op_b.clone(), op_a.clone()],
            None,
        );
        let op_diffs = diff_control_plane_state(&ab, &ba, false).unwrap();
        assert!(op_diffs.is_empty(), "[{label}] incremental AB != BA: {op_diffs:#?}");

        // Snapshot merge commutativity: merge(snap(A), snap(B)) == merge(snap(B), snap(A)) == AB
        let snap_dir = tempdir().unwrap();
        let conn_a = crate::convergence_harness::replay_ops_one_per_tx(&[op_a], None);
        let conn_b = crate::convergence_harness::replay_ops_one_per_tx(&[op_b], None);
        let snap_a = SnapshotManager::write_staged_local_snapshot(
            &conn_a,
            snap_dir.path(),
            BTreeMap::new(),
            std::collections::BTreeSet::new(),
            None,
            64 * 1024,
        )
        .unwrap();
        let snap_b = SnapshotManager::write_staged_local_snapshot(
            &conn_b,
            snap_dir.path(),
            BTreeMap::new(),
            std::collections::BTreeSet::new(),
            None,
            64 * 1024,
        )
        .unwrap();

        let merge = |first: &kernel_store::SnapshotManifest,
                     second: &kernel_store::SnapshotManifest| {
            let mut c = rusqlite::Connection::open_in_memory().unwrap();
            kernel_store::schema::configure_and_init(&c).unwrap();
            let tx = c.transaction().unwrap();
            SnapshotManager::restore_snapshot_in_tx(&tx, snap_dir.path(), None, first).unwrap();
            SnapshotManager::merge_snapshot_in_tx(&tx, snap_dir.path(), None, second).unwrap();
            tx.commit().unwrap();
            c
        };
        let m_ab = merge(&snap_a, &snap_b);
        let m_ba = merge(&snap_b, &snap_a);
        assert!(
            diff_control_plane_state(&m_ab, &m_ba, false).unwrap().is_empty(),
            "[{label}] snapshot merge(A,B) != merge(B,A)"
        );
        assert!(
            diff_control_plane_state(&ab, &m_ab, false).unwrap().is_empty(),
            "[{label}] incremental replay != snapshot merge"
        );
    }
}

#[test]
fn daily_log_excludes_historical_stage_transition_timeline_events() {
    let tmp = tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::TimelineAppend {
                    id: "tml_hist_stage".into(),
                    timestamp: "2026-03-05T10:00:00Z".into(),
                    workstream_id: None,
                    todo_id: None,
                    kind: "stage_transition".into(),
                    summary: "Stage: coding -> testing".into(),
                    details: String::new(),
                    files: vec![],
                    commit_sha: String::new(),
                    metadata: serde_json::json!({}),
                },
                OpPayload::TimelineAppend {
                    id: "tml_real_ms".into(),
                    timestamp: "2026-03-05T10:05:00Z".into(),
                    workstream_id: None,
                    todo_id: None,
                    kind: "milestone".into(),
                    summary: "Shipped clean daily collector".into(),
                    details: String::new(),
                    files: vec![],
                    commit_sha: String::new(),
                    metadata: serde_json::json!({}),
                },
            ],
        )
        .unwrap();

    let day = store
        .daily_detail("2026-03-05", "2026-03-05", 0, &ScopeFilter::All, true)
        .unwrap();
    assert_eq!(day.total_events, 1);
    assert_eq!(day.items.len(), 1);
    assert_eq!(day.items[0].id, "tml_real_ms");
    assert!(!day.items.iter().any(|e| e.kind == "stage_transition"));

    let rollup = store
        .daily_rollup("2026-03-05", "2026-03-05", 0, &ScopeFilter::All, true)
        .unwrap();
    assert_eq!(rollup.len(), 1);
    assert_eq!(rollup[0].total_events, 1);
}
