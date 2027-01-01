use kernel_core::hlc::Hlc;
use kernel_core::ops::{ActorRef, OpEnvelope, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_store::{
    compute_linked_todos_state_token, LearningSearchFilter, OpLogManager, RevisionCheck,
    RevisionTarget, SnapshotManager, Store,
};
use serde_json::json;
use std::fs;
use tempfile::tempdir;

fn mk_op(op_id: &str, ms: i64, rep: &str, payload: OpPayload) -> OpEnvelope {
    OpEnvelope {
        op_id: op_id.into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(ms, 0, rep),
        replica_id: rep.into(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload,
    }
}

fn read_snap_chunks(
    store: &Store,
    manifest: &kernel_store::SnapshotManifest,
) -> Vec<(String, Vec<u8>)> {
    manifest
        .chunks
        .iter()
        .map(|c| {
            (
                c.blake3_hash.clone(),
                fs::read(SnapshotManager::chunk_path(store.store_dir(), &c.blake3_hash)).unwrap(),
            )
        })
        .collect()
}

fn ingest_ops(store: &Store, rep: &str, ops: &[OpEnvelope]) {
    let mut mgr = OpLogManager::open(store.store_dir(), rep.into()).unwrap();
    let segs = mgr.seal_envelopes_multi(ops).unwrap();
    store.ingest_remote_segments(&segs).unwrap();
}

#[test]
fn s2_03_suppressed_learning_capture_still_migrates_surviving_row_and_rebuilds_fts() {
    let old_100d = (chrono::Utc::now() - chrono::Duration::days(100))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let now_ts = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

    // Replica A creates `lrn_a` (external_dl_id = "DL-s203") at T1, dismisses it at T2, and prunes it via 30d retention.
    let cap_a_stale = mk_op(
        "op_l_a1",
        1000,
        "rep_a",
        OpPayload::LearningCapture {
            id: "lrn_a".into(),
            external_dl_id: Some("DL-s203".into()),
            timestamp: old_100d.clone(),
            source_workstream_id: None,
            source_slug: String::new(),
            source_sections: String::new(),
            learning_type: "correction".into(),
            pattern_key: "s203.old".into(),
            summary: "Stale pruned learning alpha".into(),
            details: "old_token_alpha".into(),
            why_reusable: String::new(),
            suggested_targets: vec![],
            related_files: vec![],
            see_also: String::new(),
            status: "inbox".into(),
            promoted_memory_ids: vec![],
        },
    );
    let dismiss_a = mk_op(
        "op_l_a2",
        2000,
        "rep_a",
        OpPayload::LearningUpdateStatus {
            id: "lrn_a".into(),
            status: "dismissed".into(),
            promoted_memory_ids: vec![],
        },
    );
    // Replica B creates surviving `lrn_b` (with same natural key `DL-s203`, `lrn_a < lrn_b`) at T3 > T2.
    let cap_b_live = mk_op(
        "op_l_b3",
        3000,
        "rep_b",
        OpPayload::LearningCapture {
            id: "lrn_b".into(),
            external_dl_id: Some("DL-s203".into()),
            timestamp: now_ts,
            source_workstream_id: None,
            source_slug: String::new(),
            source_sections: String::new(),
            learning_type: "correction".into(),
            pattern_key: "s203.live".into(),
            summary: "Surviving learning omega_s203_token".into(),
            details: "live_body_omega_s203".into(),
            why_reusable: String::new(),
            suggested_targets: vec![],
            related_files: vec![],
            see_also: String::new(),
            status: "inbox".into(),
            promoted_memory_ids: vec![],
        },
    );

    // 1. Seed Replica A -> prune `lrn_a` (creates `pruned_through_hlc` tombstone on `lrn_a` with natural_key="DL-s203").
    let dir_a = tempdir().unwrap();
    let store_a = Store::open(dir_a.path()).unwrap();
    ingest_ops(&store_a, "rep_a", &[cap_a_stale.clone(), dismiss_a.clone()]);
    let (man_a, _) = store_a.compact_local(30, true).unwrap();
    assert_eq!(man_a.retention.pruned_count, 1);

    // 2. Seed Replica B with `lrn_b`, merge A's pruned snapshot (WITHOUT stale `cap_a_stale` op yet),
    //    then deliver stale `cap_a_stale` incrementally!
    //    Also build Replica B2 where `cap_a_stale` arrives directly on a store holding `lrn_b` + `lrn_a` pruned tombstone.
    let dir_b = tempdir().unwrap();
    let store_b = Store::open(dir_b.path()).unwrap();
    let chunks_a = read_snap_chunks(&store_a, &man_a);
    store_b
        .restore_from_remote_snapshot(&man_a, &chunks_a, false)
        .unwrap();
    // Simulate a replica that has live `lrn_b` (without `learning_id_aliases` yet) AND pruned tombstone on `lrn_a`
    // by clearing `natural_key` on `lrn_a`? No: in real life `lrn_b` is inserted with `DL-s203`, wait:
    // if `man_a` already has `natural_key = "DL-s203"` on `lrn_a`, ingesting `cap_b_live` converges immediately.
    // To trigger the exact S2_03 race: `lrn_a` tombstone has empty `natural_key` (only `LearningUpdateStatus` arrived
    // and got pruned without `LearningCapture`, OR `lrn_b` was created BEFORE `lrn_a`'s stale capture links `lrn_a` to `DL-s203`!).
    let dir_r1 = tempdir().unwrap();
    let store_r1 = Store::open(dir_r1.path()).unwrap();
    // Replica R1: has `dismiss_a` pruned (tombstone on `lrn_a` with empty `natural_key`, `pruned_through_hlc = T2`)
    // plus live `lrn_b` (`external_dl_id = "DL-s203"`, `hlc = T3 > T2`).
    let dir_tomb = tempdir().unwrap();
    let store_tomb = Store::open(dir_tomb.path()).unwrap();
    ingest_ops(&store_tomb, "rep_a", &[cap_a_stale.clone(), dismiss_a.clone()]);
    // Clear natural_key before compacting? Better: deliver `dismiss_a` alone + `cap_b_live` + later `cap_a_stale`!
    // Wait: `compact_local(30)` only prunes rows in `learnings`. Instead, have `lrn_a` pruned with `external_dl_id = None`
    // on an earlier capture, OR directly test both orders:
    // Order 1: R1 has pruned `lrn_a` (with `DL-s203`) merged with R2 (has live `lrn_b` with `DL-s203`) in both snapshot orders.
    let dir_r2 = tempdir().unwrap();
    let store_r2 = Store::open(dir_r2.path()).unwrap();
    ingest_ops(&store_r2, "rep_b", &[cap_b_live.clone()]);
    let (man_r2, _) = store_r2.compact_local(0, true).unwrap();

    // Also test incremental suppressed capture directly when `lrn_b` is live and `lrn_a` has a pruned tombstone (no natural_key yet)
    // created by pruning `lrn_a` (with no external_dl_id) before a stale capture carrying `id=lrn_a, external_dl_id="DL-s203"` arrives!
    let cap_a_no_dl = mk_op(
        "op_l_a0",
        900,
        "rep_a",
        OpPayload::LearningCapture {
            id: "lrn_a".into(),
            external_dl_id: None,
            timestamp: old_100d,
            source_workstream_id: None,
            source_slug: String::new(),
            source_sections: String::new(),
            learning_type: "correction".into(),
            pattern_key: "s203.nodl".into(),
            summary: "No DL initial".into(),
            details: String::new(),
            why_reusable: String::new(),
            suggested_targets: vec![],
            related_files: vec![],
            see_also: String::new(),
            status: "inbox".into(),
            promoted_memory_ids: vec![],
        },
    );
    ingest_ops(&store_r1, "rep_a", &[cap_a_no_dl, dismiss_a]);
    let (man_r1_pruned, _) = store_r1.compact_local(30, true).unwrap();
    assert_eq!(man_r1_pruned.retention.pruned_count, 1);

    // Now on store_r1: `lrn_a` has pruned_through_hlc=T2 and natural_key="".
    // Ingest live `lrn_b` (`DL-s203`, T3 > T2) -> stays at `lrn_b` because `lrn_a` tombstone has no natural_key yet.
    ingest_ops(&store_r1, "rep_b", &[cap_b_live.clone()]);
    assert!(store_r1.get_learning("lrn_b").unwrap().is_some());

    // Now stale `cap_a_stale` (`id=lrn_a, external_dl_id="DL-s203", hlc=T1 < T2`) arrives!
    // `cap_a_stale` is SUPPRESSED by `lrn_a`'s pruned tombstone, YET it links `lrn_a <-> lrn_b`!
    ingest_ops(&store_r1, "rep_a_late", &[cap_a_stale.clone()]);

    // Surviving row MUST migrate from `lrn_b` to canonical `lrn_a` AND be searchable in `learnings_fts`!
    let live = store_r1.get_learning("lrn_a").unwrap().expect("surviving learning at canonical lrn_a");
    assert_eq!(live.id, "lrn_a");
    assert_eq!(live.summary, "Surviving learning omega_s203_token");
    let fts_hits = store_r1
        .open_search_session()
        .unwrap()
        .search_learnings_fts(
            "\"omega_s203_token\"",
            "\"omega_s203_token\"",
            &ScopeFilter::All,
            (None, None),
            5,
        )
        .unwrap();
    assert_eq!(fts_hits.len(), 1, "migrated learning MUST be indexed in learnings_fts");
    assert_eq!(fts_hits[0].id, "lrn_a");
    let doc = store_r1.doctor_verify().unwrap();
    assert!(
        doc.ok,
        "doctor_verify failed after suppressed learning migration: counts={:?} content={:?}",
        doc.count_mismatches, doc.content_mismatches
    );

    // Also verify snapshot merge in both orders converges cleanly with FTS parity
    let chunks_r2 = read_snap_chunks(&store_r2, &man_r2);
    store_a.merge_remote_snapshot(&man_r2, &chunks_r2, &man_a, false).unwrap();
    store_r2.merge_remote_snapshot(&man_a, &chunks_a, &man_r2, false).unwrap();
    assert!(store_a.diff_control_plane_with(&store_r2, false).unwrap().is_empty());
    assert!(store_a.doctor_verify().unwrap().ok);
    assert!(store_r2.doctor_verify().unwrap().ok);
    assert!(store_b.doctor_verify().unwrap().ok);
    assert!(store_tomb.doctor_verify().unwrap().ok);
}

#[test]
fn s2_12_suppressed_workstream_upsert_rebuilds_fts_for_migrated_surviving_row() {
    // 1. `ws_a` deleted at T2 (tombstone with empty `natural_key`, e.g., delete arrived before upsert).
    // 2. Live `ws_b` (`slug = "s212-shared"`, `ws_a < ws_b`) upserted at T3 > T2 (indexed under `ws_b`).
    // 3. Stale `WorkstreamUpsert(id = ws_a, slug = "s212-shared", hlc = T1 < T2)` arrives ->
    //    suppressed by `ws_a` tombstone, YET converges `ws_b -> ws_a`! `ws_a` MUST remain in `workstreams_fts`!
    let ws_del_a = mk_op(
        "op_w_del",
        2000,
        "rep_a",
        OpPayload::WorkstreamDelete {
            id: "ws_a".into(),
            timestamp: "2026-01-15T00:00:02Z".into(),
        },
    );
    let ws_live_b = mk_op(
        "op_w_b",
        3000,
        "rep_b",
        OpPayload::WorkstreamUpsert {
            id: "ws_b".into(),
            slug: "s212-shared".into(),
            title: "Surviving Stream s212_unique_fts_token".into(),
            status: "active".into(),
            goal: "verify fts migration".into(),
            current_state: "live".into(),
            cautions: vec![],
            decisions: vec![],
            blockers: vec![],
            open_questions: vec![],
            next_steps: vec![],
            touched_files: vec![],
            provenance: json!({}),
            repo_refs: vec![],
            canvas_layout: json!({}),
            timestamp: "2026-01-15T00:00:03Z".into(),
        },
    );
    let ws_stale_a = mk_op(
        "op_w_a",
        1000,
        "rep_a",
        OpPayload::WorkstreamUpsert {
            id: "ws_a".into(),
            slug: "s212-shared".into(),
            title: "Stale Stream".into(),
            status: "active".into(),
            goal: "stale".into(),
            current_state: "stale".into(),
            cautions: vec![],
            decisions: vec![],
            blockers: vec![],
            open_questions: vec![],
            next_steps: vec![],
            touched_files: vec![],
            provenance: json!({}),
            repo_refs: vec![],
            canvas_layout: json!({}),
            timestamp: "2026-01-15T00:00:01Z".into(),
        },
    );

    // Verify all 3! = 6 permutations converge to identical DB + FTS state and pass `doctor_verify`!
    let ops = [ws_del_a, ws_live_b, ws_stale_a];
    let perms = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    let mut stores = Vec::new();
    let mut dirs = Vec::new();
    for (idx, p) in perms.iter().enumerate() {
        let d = tempdir().unwrap();
        let s = Store::open(d.path()).unwrap();
        for (step, &op_idx) in p.iter().enumerate() {
            ingest_ops(&s, &format!("rep_p{idx}_{step}"), &[ops[op_idx].clone()]);
        }
        let ws = s
            .get_workstream_by_id_or_slug("s212-shared")
            .unwrap()
            .expect("surviving workstream must exist");
        assert_eq!(ws.id, "ws_a");
        assert_eq!(ws.title, "Surviving Stream s212_unique_fts_token");

        let hits = s
            .open_search_session()
            .unwrap()
            .search_workstreams_fts(
                "\"s212_unique_fts_token\"",
                "\"s212_unique_fts_token\"",
                &ScopeFilter::All,
                (None, None),
                5,
            )
            .unwrap();
        assert_eq!(
            hits.len(),
            1,
            "perm {:?} must keep migrated workstream searchable in workstreams_fts",
            p
        );
        assert_eq!(hits[0].id, "ws_a");
        let doc = s.doctor_verify().unwrap();
        assert!(
            doc.ok,
            "perm {:?} failed doctor_verify: counts={:?} content={:?}",
            p, doc.count_mismatches, doc.content_mismatches
        );
        stores.push(s);
        dirs.push(d);
    }
    for s in &stores[1..] {
        assert!(
            stores[0].diff_control_plane_with(s, false).unwrap().is_empty(),
            "all 6 permutations must converge to identical Control Plane + FTS state"
        );
    }
    drop(dirs);
}

#[test]
fn s2_05_and_s2_14_workstream_aliases_and_writer_locked_session_scope_resolution() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    // Create two colliding workstreams (`ws_a` and `ws_b` on same slug) so `ws_b` aliases to `ws_a`.
    let op_ws_b = mk_op(
        "op_alias_wb",
        1000,
        "rep_b",
        OpPayload::WorkstreamUpsert {
            id: "ws_b".into(),
            slug: "shared-alias-ws".into(),
            title: "Alias WS B".into(),
            status: "active".into(),
            goal: "alias test".into(),
            current_state: "b".into(),
            cautions: vec![],
            decisions: vec![],
            blockers: vec![],
            open_questions: vec![],
            next_steps: vec![],
            touched_files: vec![],
            provenance: json!({}),
            repo_refs: vec![],
            canvas_layout: json!({}),
            timestamp: "2026-01-15T00:00:01Z".into(),
        },
    );
    let op_ws_a = mk_op(
        "op_alias_wa",
        2000,
        "rep_a",
        OpPayload::WorkstreamUpsert {
            id: "ws_a".into(),
            slug: "shared-alias-ws".into(),
            title: "Alias WS A".into(),
            status: "active".into(),
            goal: "alias test".into(),
            current_state: "a".into(),
            cautions: vec![],
            decisions: vec![],
            blockers: vec![],
            open_questions: vec![],
            next_steps: vec![],
            touched_files: vec![],
            provenance: json!({}),
            repo_refs: vec![],
            canvas_layout: json!({}),
            timestamp: "2026-01-15T00:00:02Z".into(),
        },
    );
    ingest_ops(&store, "rep_init", &[op_ws_b, op_ws_a]);

    // Attach Todo, Ref, Timeline, Correction Learning, and Transcript Session using canonical `ws_a`
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::TodoUpsert {
                    id: "tod_s205".into(),
                    workstream_id: Some("ws_a".into()),
                    title: "Linked todo".into(),
                    description: String::new(),
                    status: "pending".into(),
                    priority: 1,
                    due_at: None,
                    source: "manual".into(),
                    blocker_reason: String::new(),
                    tags: vec![],
                    attachments: vec![],
                    timestamp: "2026-01-15T00:00:03Z".into(),
                },
                OpPayload::WorkstreamAddRef {
                    ref_id: "ref_s205".into(),
                    workstream_id: "ws_a".into(),
                    name: "design-doc".into(),
                    description: "alias ref".into(),
                    kind: "reference".into(),
                    content_md: "# Alias Ref".into(),
                    metadata: json!({}),
                    timestamp: "2026-01-15T00:00:03Z".into(),
                },
                OpPayload::TimelineAppend {
                    id: "tml_s205".into(),
                    timestamp: "2026-01-15T00:00:04Z".into(),
                    workstream_id: Some("ws_a".into()),
                    todo_id: None,
                    kind: "milestone".into(),
                    summary: "Reached milestone".into(),
                    details: String::new(),
                    files: vec![],
                    commit_sha: String::new(),
                    metadata: json!({}),
                },
                OpPayload::LearningCapture {
                    id: "lrn_s205".into(),
                    external_dl_id: None,
                    timestamp: "2026-01-15T00:00:05Z".into(),
                    source_workstream_id: Some("ws_a".into()),
                    source_slug: "shared-alias-ws".into(),
                    source_sections: String::new(),
                    learning_type: "correction".into(),
                    pattern_key: "s205".into(),
                    summary: "Correction on ws_a".into(),
                    details: String::new(),
                    why_reusable: String::new(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::TranscriptChunkRecorded {
                    chunk_id: "chk_s205".into(),
                    session_id: "sess_s205".into(),
                    host: "codex".into(),
                    workstream_id: Some("ws_a".into()),
                    cwd: "/workspace/demo-lab".into(),
                    repo_root: "/workspace/demo-lab".into(),
                    blob_rel_path: "blobs/transcripts/sess_s205/chk_s205.zst".into(),
                    blake3_hash: "0123456789abcdef".into(),
                    start_turn_index: 0,
                    end_turn_index: 1,
                    turn_count: 2,
                    user_turn_count: 1,
                    signal_count: 1,
                    user_turn_bitmap: "10".into(),
                    signal_turn_bitmap: "01".into(),
                    first_ts: "2026-01-15T00:00:06Z".into(),
                    last_ts: "2026-01-15T00:00:07Z".into(),
                    timestamp: "2026-01-15T00:00:07Z".into(),
                },
            ],
        )
        .unwrap();

    // Every workstream-ID read path MUST resolve losing alias `ws_b` -> `ws_a`!
    let ws = store.get_workstream_by_id_or_slug("ws_b").unwrap().unwrap();
    assert_eq!(ws.id, "ws_a");
    let todos = store.list_todos(Some("ws_b"), None, 20, &ScopeFilter::All).unwrap();
    assert_eq!(todos.len(), 1);
    assert_eq!(todos[0].id, "tod_s205");
    assert_eq!(store.list_all_todos_for_workstream("ws_b").unwrap().len(), 1);
    assert_eq!(store.list_timeline(Some("ws_b"), 20, &ScopeFilter::All).unwrap().len(), 1);
    assert_eq!(store.list_workstream_refs("ws_b").unwrap().len(), 1);
    assert_eq!(store.search_workstream_refs("ws_b", None, 20, 0).unwrap().1, 1);
    assert!(store.get_workstream_ref("ws_b", "design-doc").unwrap().is_some());
    assert_eq!(store.list_workstream_pending_corrections("ws_b", "", 10).unwrap().len(), 1);
    assert_eq!(
        store
            .search_learnings(
                &LearningSearchFilter {
                    source_slug: Some("ws_b"),
                    limit: 10,
                    ..Default::default()
                },
                &ScopeFilter::All,
            )
            .unwrap()
            .1,
        1
    );
    assert_eq!(store.list_transcript_sessions(None, Some("ws_b"), false, 10, 0).unwrap().1, 1);
    let ev_b = store.workstream_activity_evidence("ws_b").unwrap();
    assert_eq!(ev_b.session_count, 1);
    assert_eq!(
        ev_b.session_turn_timestamps.values().map(Vec::len).sum::<usize>()
            + ev_b.unhydrated_chunk_count,
        1
    );

    // CAS checks using losing alias `ws_b` MUST match canonical `ws_a` and reject stale revisions!
    let linked_token = compute_linked_todos_state_token(&[(
        todos[0].id.as_str(),
        todos[0].status.as_str(),
        todos[0].revision.as_str(),
    )]);
    assert!(store
        .commit_ops_checked_many(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TimelineAppend {
                id: "tml_cas_ok".into(),
                timestamp: "2026-01-15T00:00:08Z".into(),
                workstream_id: Some("ws_b".into()),
                todo_id: None,
                kind: "note".into(),
                summary: "cas ok".into(),
                details: String::new(),
                files: vec![],
                commit_sha: String::new(),
                metadata: json!({}),
            }],
            &[
                RevisionCheck {
                    target: RevisionTarget::Workstream("ws_b".into()),
                    expected_revision: ws.revision.clone(),
                },
                RevisionCheck {
                    target: RevisionTarget::WorkstreamLinkedTodos("ws_b".into()),
                    expected_revision: linked_token,
                },
            ],
        )
        .is_ok());
    assert!(store
        .commit_ops_checked(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TimelineAppend {
                id: "tml_cas_bad".into(),
                timestamp: "2026-01-15T00:00:09Z".into(),
                workstream_id: Some("ws_b".into()),
                todo_id: None,
                kind: "note".into(),
                summary: "cas bad".into(),
                details: String::new(),
                files: vec![],
                commit_sha: String::new(),
                metadata: json!({}),
            }],
            &RevisionCheck {
                target: RevisionTarget::Workstream("ws_b".into()),
                expected_revision: "stale-rev".into(),
            },
        )
        .is_err());

    // Session bind/unbind via losing alias `ws_b` canonicalizes to `ws_a`
    store
        .bind_session_workstream("ses_s205", "ws_b", Some("/workspace/demo-lab"))
        .unwrap();
    let sess = store.get_session("ses_s205").unwrap().unwrap();
    assert_eq!(sess.bound_workstream_id.as_deref(), Some("ws_a"));
    assert_eq!(
        store.get_cwd_hint_workstream("/workspace/demo-lab").unwrap().unwrap().id,
        "ws_a"
    );
    assert_eq!(store.unbind_sessions_from_workstream("ws_b").unwrap(), 1);
    assert!(store.get_session("ses_s205").unwrap().unwrap().bound_workstream_id.is_none());

    // S2_14: ScopeMerged redirect resolves inside Store::writer for upsert_session
    store
        .merge_scope("project:demo-old", "project:demo-new", ActorRef::default())
        .unwrap();
    let upserted = store
        .upsert_session(
            "ses_s214",
            "codex",
            "/workspace/demo-lab",
            "/workspace/demo-lab",
            "project:demo-old",
        )
        .unwrap();
    assert_eq!(upserted.scope_id, "project:demo-new");

    // S2_01 same-store diff short-circuit (zero nested-reader deadlock) & MVCC read-snapshot paths
    assert!(store.diff_control_plane_with(&store, false).unwrap().is_empty());
    let missing_causality = store
        .memory_causality(
            "nonexistent.memory.key",
            kernel_core::ops::MemoryContentIntent::ContentUpdate,
        )
        .unwrap();
    assert!(missing_causality.observed_heads.is_empty());

    // Direct Store::restore_or_merge_remote_snapshot preserves concurrent local snapshot
    let dir_r = tempdir().unwrap();
    let store_r = Store::open(dir_r.path()).unwrap();
    store_r
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TimelineAppend {
                id: "tml_remote_snap".into(),
                timestamp: "2026-01-15T00:00:10Z".into(),
                workstream_id: None,
                todo_id: None,
                kind: "note".into(),
                summary: "remote".into(),
                details: String::new(),
                files: vec![],
                commit_sha: String::new(),
                metadata: json!({}),
            }],
        )
        .unwrap();
    let (remote_man, _) = store_r.compact_local(30, false).unwrap();
    let remote_chunks: Vec<(String, Vec<u8>)> = remote_man
        .chunks
        .iter()
        .map(|c| {
            let p = kernel_store::SnapshotManager::chunk_path(store_r.store_dir(), &c.blake3_hash);
            (c.blake3_hash.clone(), std::fs::read(p).unwrap())
        })
        .collect();
    let (local_man, _) = store.compact_local(30, true).unwrap();
    let (_, merged_concurrent) = store
        .restore_or_merge_remote_snapshot(&remote_man, &remote_chunks, None, true)
        .unwrap();
    assert!(merged_concurrent, "divergent live local snapshot must merge instead of overwrite");
    assert_ne!(
        store.latest_local_snapshot().unwrap().unwrap().snapshot_id,
        local_man.snapshot_id
    );
    let (_, merged_clean) = store_r
        .restore_or_merge_remote_snapshot(
            &remote_man,
            &remote_chunks,
            Some(remote_man.snapshot_id.as_str()),
            false,
        )
        .unwrap();
    assert!(!merged_clean);
}
