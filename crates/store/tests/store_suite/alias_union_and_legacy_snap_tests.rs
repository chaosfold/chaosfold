use chrono::{Duration, Utc};
use kernel_core::limits::zstd_encode_bounded;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_store::snapshot::{
    AssetIdAliasSnapRow, AssetSnapRow, EntityTombstoneSnapRow, LearningIdAliasSnapRow,
    LearningSnapRow, MemoryIdAliasSnapRow, MemorySnapRow, ReflectionProposalSnapRow,
    RetentionSummary, ScopeRedirectSnapRow, SnapshotChunkMeta, SnapshotManager, SnapshotManifest,
    SnapshotRecord, TodoSnapRow, WorkstreamIdAliasSnapRow, WorkstreamSnapRow, MAX_RAW_CHUNK_BYTES,
    SNAPSHOT_FORMAT_VERSION,
};
use kernel_store::Store;
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use tempfile::tempdir;

fn build_synthetic_snapshot(
    snapshot_id: &str,
    records: &[SnapshotRecord],
) -> (SnapshotManifest, Vec<(String, Vec<u8>)>) {
    let mut raw = Vec::new();
    for rec in records {
        serde_json::to_writer(&mut raw, rec).unwrap();
        raw.push(b'\n');
    }
    let compressed =
        zstd_encode_bounded(&raw, MAX_RAW_CHUNK_BYTES, 3, "test_snapshot_chunk").unwrap();
    let hash = blake3::hash(&compressed).to_hex().to_string();
    let mut covered = BTreeMap::new();
    covered.insert(format!("rep_{snapshot_id}"), 1);
    let mut pruned_map = BTreeMap::new();
    for rec in records {
        if let SnapshotRecord::EntityTombstone(t) = rec {
            if !t.pruned_through_hlc.is_empty() {
                pruned_map.insert(
                    (t.entity_kind.clone(), t.entity_id.clone()),
                    t.pruned_through_hlc.clone(),
                );
            }
        }
    }
    let manifest = SnapshotManifest {
        snapshot_id: snapshot_id.into(),
        format_v: SNAPSHOT_FORMAT_VERSION,
        min_cli_version: None,
        created_at: "2026-02-10T12:00:00Z".into(),
        max_hlc: None,
        covered_frontier: covered.into(),
        covered_segment_names: [format!("rep_{snapshot_id}/000001-0000000000000000.seg.zst")]
            .into_iter()
            .collect(),
        chunks: vec![SnapshotChunkMeta {
            kind: "core".into(),
            bucket: None,
            seq: 0,
            blake3_hash: hash.clone(),
            raw_bytes: raw.len() as u64,
            compressed_bytes: compressed.len() as u64,
            row_count: records.len() as u64,
            remote_epoch: 0,
            origin_snapshot_id: String::new(),
        }],
        table_counts: BTreeMap::new(),
        retention: RetentionSummary::from_pruned_map(&pruned_map),
    };
    (manifest, vec![(hash, compressed)])
}

fn mk_asset_row(
    id: &str,
    uri: &str,
    title: &str,
    rank: i64,
    hlc: &str,
    win_op: &str,
    created: &str,
    deleted: i64,
) -> AssetSnapRow {
    AssetSnapRow {
        id: id.into(),
        scope_id: "personal".into(),
        raw_scope_id: "personal".into(),
        uri: uri.into(),
        title: title.into(),
        description: "service_metrics".into(),
        kind: "structured_dataset".into(),
        storage_mode: "managed".into(),
        source_url: "https://example.com/service_metrics.parquet".into(),
        mount_name: "managed_local".into(),
        remote_prefix: String::new(),
        local_blob_sha256: "abcdef01".into(),
        mime_type: "application/vnd.apache.parquet".into(),
        byte_size: 128,
        object_count: 1,
        etag: format!("etag-{id}"),
        schema_json: "{}".into(),
        descriptor_json: "{}".into(),
        current_version: "v1".into(),
        tags_json: "[]".into(),
        derived_from_json: "[]".into(),
        provenance_json: "{\"versions\":[]}".into(),
        verification_status: "verified".into(),
        revision: format!("rev-{id}"),
        version_rank: rank,
        hlc_sort: hlc.into(),
        winner_op_id: win_op.into(),
        created_at: created.into(),
        updated_at: created.into(),
        deleted,
    }
}

fn mk_ws_row(
    id: &str,
    slug: &str,
    title: &str,
    hlc: &str,
    created: &str,
    deleted: i64,
) -> WorkstreamSnapRow {
    WorkstreamSnapRow {
        id: id.into(),
        scope_id: "personal".into(),
        raw_scope_id: "personal".into(),
        slug: slug.into(),
        title: title.into(),
        status: "active".into(),
        goal: "demo-lab convergence".into(),
        current_state: "active".into(),
        cautions_json: "[]".into(),
        decisions_json: "[]".into(),
        blockers_json: "[]".into(),
        open_questions_json: "[]".into(),
        next_steps_json: "[]".into(),
        touched_files_json: "[]".into(),
        provenance_json: "{}".into(),
        repo_refs_json: "[]".into(),
        canvas_layout_json: "{}".into(),
        revision: format!("rev-{id}"),
        hlc_sort: hlc.into(),
        winner_op_id: String::new(),
        created_at: created.into(),
        updated_at: created.into(),
        deleted,
    }
}

fn mk_mem_row(id: &str, key: &str, title: &str, hlc: &str) -> MemorySnapRow {
    MemorySnapRow {
        id: id.into(),
        scope_id: "personal".into(),
        raw_scope_id: "personal".into(),
        key: key.into(),
        name: key.into(),
        title: title.into(),
        layer: "domain".into(),
        status: "active".into(),
        is_init: 1,
        freshness_profile: "evergreen".into(),
        description: title.into(),
        body: format!("body-{id}"),
        pattern_key: String::new(),
        component: String::new(),
        kind: "knowledge".into(),
        stage: String::new(),
        actionability: "reference".into(),
        recurrence_count: 1,
        last_updated_at: "2026-02-10T10:00:00Z".into(),
        last_confirmed_at: None,
        verification_status: "verified".into(),
        provenance_json: "{}".into(),
        body_base_op_id: String::new(),
        conflict_branches_json: "[]".into(),
        revision: format!("rev-{id}"),
        hlc_sort: hlc.into(),
        winner_dot: format!("dot-{id}"),
        meta_hlc_sort: hlc.into(),
        meta_op_id: format!("dot-{id}"),
        deleted: 0,
    }
}

fn mk_todo_row(
    id: &str,
    scope: &str,
    ws_id: Option<&str>,
    title: &str,
    hlc: &str,
    created: &str,
    deleted: i64,
) -> TodoSnapRow {
    TodoSnapRow {
        id: id.into(),
        scope_id: scope.into(),
        raw_scope_id: scope.into(),
        workstream_id: ws_id.map(str::to_string),
        title: title.into(),
        description: "demo-lab todo".into(),
        status: "open".into(),
        priority: 1,
        due_at: None,
        source: "manual".into(),
        blocker_reason: String::new(),
        tags_json: "[]".into(),
        attachments_json: "[]".into(),
        revision: format!("rev-{id}"),
        hlc_sort: hlc.into(),
        winner_op_id: format!("op-{id}"),
        created_at: created.into(),
        updated_at: created.into(),
        deleted,
    }
}

fn install_local_base(store: &Store, snap: &SnapshotManifest, chunks: &[(String, Vec<u8>)]) {
    store.restore_from_remote_snapshot(snap, chunks, false).unwrap();
}

#[test]
fn snapshot_merge_union_find_converges_diamond_aliases_and_migrates_tombstones() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    // Local snapshot holds one side of each diamond alias equivalence class across assets, workstreams, memories.
    let local_records = vec![
        // Asset class 1: alias ast_b1 (rank 2) beats canon ast_a1 (rank 1)
        SnapshotRecord::Asset(mk_asset_row("ast_b1", "data://demo-lab/uf/a1-b", "B1 Winner", 2, "0000000000002000-00000000-rb", "op_b1", "2026-02-01T09:00:00Z", 0)),
        SnapshotRecord::AssetIdAlias(AssetIdAliasSnapRow { alias_id: "ast_c1".into(), canonical_id: "ast_b1".into() }),
        // Asset class 2: canon ast_a2 (rank 3) beats alias ast_b2 (rank 1)
        SnapshotRecord::Asset(mk_asset_row("ast_a2", "data://demo-lab/uf/a2-a", "A2 Winner", 3, "0000000000003000-00000000-ra", "op_a2", "2026-02-02T10:00:00Z", 0)),
        SnapshotRecord::AssetIdAlias(AssetIdAliasSnapRow { alias_id: "ast_c2".into(), canonical_id: "ast_a2".into() }),
        // Asset class 3: only alias ast_b3 exists + tombstone on ast_c3 migrating onto ast_a3
        SnapshotRecord::Asset(mk_asset_row("ast_b3", "data://demo-lab/uf/a3", "B3 Promoted", 1, "0000000000002500-00000000-rb", "op_b3", "2026-02-01T08:00:00Z", 0)),
        SnapshotRecord::EntityTombstone(EntityTombstoneSnapRow {
            entity_kind: "asset".into(),
            entity_id: "ast_c3".into(),
            natural_key: String::new(),
            hlc_sort: "0000000000001000-00000000-rc".into(),
            source_op_id: "op_del_c3".into(),
            terminal_status: "deleted".into(),
            pruned_through_hlc: "0000000000001000-00000000-rc".into(),
            payload_json: String::new(),
            updated_at: "2026-02-01T07:00:00Z".into(),
        }),
        // Workstream class 1: alias ws_b1 (hlc 2000) beats canon ws_a1 (hlc 1000)
        SnapshotRecord::Workstream(mk_ws_row("ws_b1", "uf-ws-1-b", "WS B1 Winner", "0000000000002000-00000000-rb", "2026-02-01T08:00:00Z", 0)),
        SnapshotRecord::WorkstreamIdAlias(WorkstreamIdAliasSnapRow { alias_id: "ws_c1".into(), canonical_id: "ws_b1".into() }),
        // Workstream class 2: canon ws_a2 (hlc 3000) beats alias ws_b2 (hlc 1000)
        SnapshotRecord::Workstream(mk_ws_row("ws_a2", "uf-ws-2-a", "WS A2 Winner", "0000000000003000-00000000-ra", "2026-02-02T09:00:00Z", 0)),
        SnapshotRecord::WorkstreamIdAlias(WorkstreamIdAliasSnapRow { alias_id: "ws_c2".into(), canonical_id: "ws_a2".into() }),
        // Workstream class 3: only alias ws_b3 exists + tombstone on ws_c3
        SnapshotRecord::Workstream(mk_ws_row("ws_b3", "uf-ws-3", "WS B3 Promoted", "0000000000002500-00000000-rb", "2026-02-01T08:00:00Z", 0)),
        SnapshotRecord::EntityTombstone(EntityTombstoneSnapRow {
            entity_kind: "workstream".into(),
            entity_id: "ws_c3".into(),
            natural_key: String::new(),
            hlc_sort: "0000000000001000-00000000-rc".into(),
            source_op_id: "op_del_wsc3".into(),
            terminal_status: "deleted".into(),
            pruned_through_hlc: "0000000000001000-00000000-rc".into(),
            payload_json: String::new(),
            updated_at: "2026-02-01T07:00:00Z".into(),
        }),
        // Workstream class 4: only canon ws_a4 exists
        SnapshotRecord::Workstream(mk_ws_row("ws_a4", "uf-ws-4", "WS A4 Only", "0000000000002000-00000000-ra", "2026-02-01T08:00:00Z", 0)),
        // Memory class 1: alias mem_b1 (hlc 2000) beats canon mem_a1 (hlc 1000)
        SnapshotRecord::Memory(mk_mem_row("mem_b1", "demo.uf.m1b", "M B1 Winner", "0000000000002000-00000000-rb")),
        SnapshotRecord::MemoryIdAlias(MemoryIdAliasSnapRow { alias_id: "mem_c1".into(), canonical_id: "mem_b1".into() }),
        // Memory class 2: canon mem_a2 (hlc 3000) beats alias mem_b2 (hlc 1000)
        SnapshotRecord::Memory(mk_mem_row("mem_a2", "demo.uf.m2a", "M A2 Winner", "0000000000003000-00000000-ra")),
        SnapshotRecord::MemoryIdAlias(MemoryIdAliasSnapRow { alias_id: "mem_c2".into(), canonical_id: "mem_a2".into() }),
        // Memory class 3 & 4: alias-only and canon-only
        SnapshotRecord::Memory(mk_mem_row("mem_b3", "demo.uf.m3", "M B3 Promoted", "0000000000002500-00000000-rb")),
        SnapshotRecord::Memory(mk_mem_row("mem_a4", "demo.uf.m4", "M A4 Only", "0000000000002000-00000000-ra")),
    ];

    let remote_records = vec![
        SnapshotRecord::Asset(mk_asset_row("ast_a1", "data://demo-lab/uf/a1-a", "A1 Loser", 1, "0000000000001000-00000000-ra", "op_a1", "2026-02-01T10:00:00Z", 0)),
        SnapshotRecord::AssetIdAlias(AssetIdAliasSnapRow { alias_id: "ast_c1".into(), canonical_id: "ast_a1".into() }),
        SnapshotRecord::Asset(mk_asset_row("ast_b2", "data://demo-lab/uf/a2-b", "B2 Loser", 1, "0000000000001000-00000000-rb", "op_b2", "2026-02-01T06:00:00Z", 0)),
        SnapshotRecord::AssetIdAlias(AssetIdAliasSnapRow { alias_id: "ast_c2".into(), canonical_id: "ast_b2".into() }),
        SnapshotRecord::AssetIdAlias(AssetIdAliasSnapRow { alias_id: "ast_b3".into(), canonical_id: "ast_a3".into() }),
        SnapshotRecord::AssetIdAlias(AssetIdAliasSnapRow { alias_id: "ast_c3".into(), canonical_id: "ast_a3".into() }),
        SnapshotRecord::Workstream(mk_ws_row("ws_a1", "uf-ws-1-a", "WS A1 Loser", "0000000000001000-00000000-ra", "2026-02-01T10:00:00Z", 0)),
        SnapshotRecord::WorkstreamIdAlias(WorkstreamIdAliasSnapRow { alias_id: "ws_c1".into(), canonical_id: "ws_a1".into() }),
        SnapshotRecord::Workstream(mk_ws_row("ws_b2", "uf-ws-2-b", "WS B2 Loser", "0000000000001000-00000000-rb", "2026-02-01T06:00:00Z", 0)),
        SnapshotRecord::WorkstreamIdAlias(WorkstreamIdAliasSnapRow { alias_id: "ws_c2".into(), canonical_id: "ws_b2".into() }),
        SnapshotRecord::WorkstreamIdAlias(WorkstreamIdAliasSnapRow { alias_id: "ws_b3".into(), canonical_id: "ws_a3".into() }),
        SnapshotRecord::WorkstreamIdAlias(WorkstreamIdAliasSnapRow { alias_id: "ws_c3".into(), canonical_id: "ws_a3".into() }),
        SnapshotRecord::WorkstreamIdAlias(WorkstreamIdAliasSnapRow { alias_id: "ws_b4".into(), canonical_id: "ws_a4".into() }),
        SnapshotRecord::Memory(mk_mem_row("mem_a1", "demo.uf.m1a", "M A1 Loser", "0000000000001000-00000000-ra")),
        SnapshotRecord::MemoryIdAlias(MemoryIdAliasSnapRow { alias_id: "mem_c1".into(), canonical_id: "mem_a1".into() }),
        SnapshotRecord::Memory(mk_mem_row("mem_b2", "demo.uf.m2b", "M B2 Loser", "0000000000001000-00000000-rb")),
        SnapshotRecord::MemoryIdAlias(MemoryIdAliasSnapRow { alias_id: "mem_c2".into(), canonical_id: "mem_b2".into() }),
        SnapshotRecord::MemoryIdAlias(MemoryIdAliasSnapRow { alias_id: "mem_b3".into(), canonical_id: "mem_a3".into() }),
        SnapshotRecord::MemoryIdAlias(MemoryIdAliasSnapRow { alias_id: "mem_b4".into(), canonical_id: "mem_a4".into() }),
    ];

    let (local_manifest, local_chunks) = build_synthetic_snapshot("snap-uf-local", &local_records);
    let (remote_manifest, remote_chunks) = build_synthetic_snapshot("snap-uf-remote", &remote_records);
    install_local_base(&store, &local_manifest, &local_chunks);
    store
        .merge_remote_snapshot(&remote_manifest, &remote_chunks, &local_manifest, false)
        .unwrap();

    // Verify all diamond classes converged to min(id) with exact winning content & min(created_at).
    let a1 = store.get_asset("ast_a1").unwrap().expect("ast_a1 canonical");
    assert_eq!(a1.title, "B1 Winner");
    assert_eq!(a1.created_at, "2026-02-01T09:00:00Z");
    let a2 = store.get_asset("ast_a2").unwrap().expect("ast_a2 canonical");
    assert_eq!(a2.title, "A2 Winner");
    assert_eq!(a2.created_at, "2026-02-01T06:00:00Z");
    let a3 = store.get_asset("ast_a3").unwrap().expect("ast_a3 promoted");
    assert_eq!(a3.title, "B3 Promoted");
    assert_eq!(a3.created_at, "2026-02-01T07:00:00Z");

    let ws_list = store.list_workstreams(None, &ScopeFilter::All).unwrap();
    let by_id: BTreeMap<String, _> = ws_list.into_iter().map(|w| (w.id.clone(), w)).collect();
    assert_eq!(by_id["ws_a1"].title, "WS B1 Winner");
    assert_eq!(by_id["ws_a2"].title, "WS A2 Winner");
    assert_eq!(by_id["ws_a2"].created_at, "2026-02-01T06:00:00Z");
    assert_eq!(by_id["ws_a3"].title, "WS B3 Promoted");
    assert_eq!(by_id["ws_a3"].created_at, "2026-02-01T07:00:00Z");
    assert_eq!(by_id["ws_a4"].title, "WS A4 Only");

    assert_eq!(store.get_memory("demo.uf.m1b").unwrap().unwrap().id, "mem_a1");
    assert_eq!(store.get_memory("demo.uf.m2a").unwrap().unwrap().id, "mem_a2");
    assert_eq!(store.get_memory("demo.uf.m3").unwrap().unwrap().id, "mem_a3");
    assert_eq!(store.get_memory("demo.uf.m4").unwrap().unwrap().id, "mem_a4");
    assert!(store.doctor_verify().unwrap().ok);
}

#[test]
fn snapshot_rejects_legacy_deleted_or_unclocked_rows_and_enforces_tombstones() {
    // 1. Fail-closed verification: legacy deleted=1 rows and empty-HLC clocked rows MUST be rejected.
    let bad_cases: Vec<(&str, SnapshotRecord, &str)> = vec![
        (
            "workstream deleted=1",
            SnapshotRecord::Workstream(mk_ws_row(
                "ws_bad_del",
                "ws-bad-del",
                "Deleted",
                "0000000000002000-00000000-rb",
                "2026-02-02T10:00:00Z",
                1,
            )),
            "unsupported soft-deleted workstream",
        ),
        (
            "todo deleted=1",
            SnapshotRecord::Todo(mk_todo_row(
                "tod_bad_del",
                "personal",
                None,
                "Deleted",
                "0000000000002000-00000000-rb",
                "2026-02-02T10:00:00Z",
                1,
            )),
            "unsupported soft-deleted todo",
        ),
        (
            "asset deleted=1",
            SnapshotRecord::Asset(mk_asset_row(
                "ast_bad_del",
                "data://demo-lab/legacy/del",
                "Deleted",
                1,
                "0000000000002000-00000000-rb",
                "op_del",
                "2026-02-02T10:00:00Z",
                1,
            )),
            "unsupported soft-deleted asset",
        ),
        (
            "asset empty hlc",
            SnapshotRecord::Asset(mk_asset_row(
                "ast_bad_hlc",
                "data://demo-lab/legacy/v1",
                "Legacy V1 Asset",
                0,
                "",
                "",
                "2026-02-01T12:00:00Z",
                0,
            )),
            "invalid snapshot asset HLC",
        ),
    ];
    for (label, bad_rec, expected_err) in bad_cases {
        let bad_dir = tempdir().unwrap();
        let bad_store = Store::open(bad_dir.path()).unwrap();
        let (m, ch) = build_synthetic_snapshot("snap-bad-row", &[bad_rec]);
        let err = bad_store
            .restore_from_remote_snapshot(&m, &ch, false)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains(expected_err),
            "[{label}] expected '{expected_err}', got '{err}'"
        );
    }

    // 2. Valid v2 tombstones: deletion, recreation anchoring, created_at min-pulling,
    //    scope redirect, and monotonic pruned_through_hlc enforcement on learning/proposal.
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    let local_records = vec![
        SnapshotRecord::Workstream(mk_ws_row("ws_del", "ws-del", "To Delete", "0000000000001000-00000000-ra", "2026-02-01T10:00:00Z", 0)),
        SnapshotRecord::Todo(mk_todo_row("tod_del", "personal", None, "Todo Delete", "0000000000001000-00000000-ra", "2026-02-01T10:00:00Z", 0)),
        SnapshotRecord::Asset(mk_asset_row("ast_del", "data://demo-lab/legacy/del", "Asset Del", 1, "0000000000001000-00000000-ra", "op_a", "2026-02-01T10:00:00Z", 0)),
        SnapshotRecord::Workstream(mk_ws_row("ws_rec", "ws-rec", "WS Recreated", "0000000000005000-00000000-ra", "2026-02-05T10:00:00Z", 0)),
        SnapshotRecord::Todo(mk_todo_row("tod_rec", "personal", None, "Todo Recreated", "0000000000005000-00000000-ra", "2026-02-05T10:00:00Z", 0)),
        SnapshotRecord::Asset(mk_asset_row("ast_rec", "data://demo-lab/legacy/rec", "Asset Rec", 1, "0000000000005000-00000000-ra", "op_rec", "2026-02-05T10:00:00Z", 0)),
        SnapshotRecord::Workstream(mk_ws_row("ws_keep", "ws-keep", "WS Newer", "0000000000006000-00000000-ra", "2026-02-06T10:00:00Z", 0)),
        SnapshotRecord::Todo(mk_todo_row("tod_keep", "personal", None, "Todo Newer", "0000000000006000-00000000-ra", "2026-02-06T10:00:00Z", 0)),
        SnapshotRecord::Learning(LearningSnapRow {
            id: "lrn_prune".into(),
            scope_id: "personal".into(),
            raw_scope_id: "personal".into(),
            external_dl_id: None,
            timestamp: "2026-02-01T10:00:00Z".into(),
            source_workstream_id: None,
            source_slug: String::new(),
            source_sections: String::new(),
            learning_type: "correction".into(),
            pattern_key: "p1".into(),
            summary: "Pruned Learning".into(),
            details: String::new(),
            why_reusable: String::new(),
            suggested_targets_json: "[]".into(),
            related_files_json: "[]".into(),
            see_also: String::new(),
            status: "inbox".into(),
            promoted_memory_ids_json: "[]".into(),
            hlc_sort: "0000000000001000-00000000-ra".into(),
        }),
        SnapshotRecord::Learning(LearningSnapRow {
            id: "lrn_res".into(),
            scope_id: "personal".into(),
            raw_scope_id: "personal".into(),
            external_dl_id: None,
            timestamp: "2026-02-01T10:00:00Z".into(),
            source_workstream_id: None,
            source_slug: String::new(),
            source_sections: String::new(),
            learning_type: "correction".into(),
            pattern_key: "p2".into(),
            summary: "Resolved Learning".into(),
            details: String::new(),
            why_reusable: String::new(),
            suggested_targets_json: "[]".into(),
            related_files_json: "[]".into(),
            see_also: String::new(),
            status: "inbox".into(),
            promoted_memory_ids_json: "[]".into(),
            hlc_sort: "0000000000001000-00000000-ra".into(),
        }),
        SnapshotRecord::ReflectionProposal(ReflectionProposalSnapRow {
            id: "prp_prune".into(),
            scope_id: "personal".into(),
            raw_scope_id: "personal".into(),
            kind: "add_alias".into(),
            status: "pending".into(),
            title: "Pruned Proposal".into(),
            rationale: String::new(),
            target_memory_key: "demo.key".into(),
            payload_json: "{}".into(),
            source_trace_ids_json: "[]".into(),
            source_learning_ids_json: "[]".into(),
            source_turn_refs_json: "[]".into(),
            dream_run_id: None,
            created_at: "2026-02-01T10:00:00Z".into(),
            resolved_at: None,
            hlc_sort: "0000000000001000-00000000-ra".into(),
        }),
        SnapshotRecord::ReflectionProposal(ReflectionProposalSnapRow {
            id: "prp_res".into(),
            scope_id: "personal".into(),
            raw_scope_id: "personal".into(),
            kind: "add_alias".into(),
            status: "pending".into(),
            title: "Resolved Proposal".into(),
            rationale: String::new(),
            target_memory_key: "demo.key".into(),
            payload_json: "{}".into(),
            source_trace_ids_json: "[]".into(),
            source_learning_ids_json: "[]".into(),
            source_turn_refs_json: "[]".into(),
            dream_run_id: None,
            created_at: "2026-02-01T10:00:00Z".into(),
            resolved_at: None,
            hlc_sort: "0000000000001000-00000000-ra".into(),
        }),
    ];

    let remote_records = vec![
        SnapshotRecord::EntityTombstone(EntityTombstoneSnapRow {
            entity_kind: "workstream".into(),
            entity_id: "ws_del".into(),
            natural_key: "ws-del".into(),
            hlc_sort: "0000000000002000-00000000-rb".into(),
            source_op_id: "op_del_ws".into(),
            terminal_status: "deleted".into(),
            pruned_through_hlc: "0000000000002000-00000000-rb".into(),
            payload_json: String::new(),
            updated_at: "2026-02-02T10:00:00Z".into(),
        }),
        SnapshotRecord::EntityTombstone(EntityTombstoneSnapRow {
            entity_kind: "todo".into(),
            entity_id: "tod_del".into(),
            natural_key: String::new(),
            hlc_sort: "0000000000002000-00000000-rb".into(),
            source_op_id: "op_del_tod".into(),
            terminal_status: "deleted".into(),
            pruned_through_hlc: "0000000000002000-00000000-rb".into(),
            payload_json: String::new(),
            updated_at: "2026-02-02T10:00:00Z".into(),
        }),
        SnapshotRecord::EntityTombstone(EntityTombstoneSnapRow {
            entity_kind: "asset".into(),
            entity_id: "ast_del".into(),
            natural_key: "data://demo-lab/legacy/del".into(),
            hlc_sort: "0000000000002000-00000000-rb".into(),
            source_op_id: "op_del_ast".into(),
            terminal_status: "deleted".into(),
            pruned_through_hlc: "0000000000002000-00000000-rb".into(),
            payload_json: String::new(),
            updated_at: "2026-02-02T10:00:00Z".into(),
        }),
        SnapshotRecord::Workstream(mk_ws_row("ws_keep", "ws-keep", "WS Older", "0000000000001000-00000000-rb", "2026-02-01T05:00:00Z", 0)),
        SnapshotRecord::Todo(mk_todo_row("tod_keep", "personal", None, "Todo Older", "0000000000001000-00000000-rb", "2026-02-01T05:00:00Z", 0)),
        SnapshotRecord::ScopeRedirect(ScopeRedirectSnapRow {
            from_scope: "project:demo-old".into(),
            to_scope: "project:demo-lab".into(),
            hlc_sort: "0000000000003000-00000000-rb".into(),
            source_op_id: "op_sr".into(),
            updated_at: "2026-02-03T00:00:00Z".into(),
        }),
        SnapshotRecord::Todo(mk_todo_row("tod_redir", "project:demo-old", None, "Redirected Todo", "0000000000002000-00000000-rb", "2026-02-02T00:00:00Z", 0)),
        SnapshotRecord::EntityTombstone(EntityTombstoneSnapRow {
            entity_kind: "workstream".into(),
            entity_id: "ws_rec".into(),
            natural_key: String::new(),
            hlc_sort: "0000000000002000-00000000-rb".into(),
            source_op_id: "op_tw".into(),
            terminal_status: "deleted".into(),
            pruned_through_hlc: "0000000000002000-00000000-rb".into(),
            payload_json: String::new(),
            updated_at: "2026-02-02T04:00:00Z".into(),
        }),
        SnapshotRecord::EntityTombstone(EntityTombstoneSnapRow {
            entity_kind: "todo".into(),
            entity_id: "tod_rec".into(),
            natural_key: String::new(),
            hlc_sort: "0000000000002000-00000000-rb".into(),
            source_op_id: "op_tt".into(),
            terminal_status: "deleted".into(),
            pruned_through_hlc: "0000000000002000-00000000-rb".into(),
            payload_json: String::new(),
            updated_at: "2026-02-02T04:00:00Z".into(),
        }),
        SnapshotRecord::EntityTombstone(EntityTombstoneSnapRow {
            entity_kind: "asset".into(),
            entity_id: "ast_rec".into(),
            natural_key: String::new(),
            hlc_sort: "0000000000002000-00000000-rb".into(),
            source_op_id: "op_ta".into(),
            terminal_status: "deleted".into(),
            pruned_through_hlc: "0000000000002000-00000000-rb".into(),
            payload_json: String::new(),
            updated_at: "2026-02-02T04:00:00Z".into(),
        }),
        SnapshotRecord::EntityTombstone(EntityTombstoneSnapRow {
            entity_kind: "learning".into(),
            entity_id: "lrn_prune".into(),
            natural_key: String::new(),
            hlc_sort: "0000000000002000-00000000-rb".into(),
            source_op_id: "op_tl1".into(),
            terminal_status: "promoted".into(),
            pruned_through_hlc: "0000000000002000-00000000-rb".into(),
            payload_json: "[\"mem_x\"]".into(),
            updated_at: "2026-02-02T04:00:00Z".into(),
        }),
        SnapshotRecord::EntityTombstone(EntityTombstoneSnapRow {
            entity_kind: "learning".into(),
            entity_id: "lrn_res".into(),
            natural_key: String::new(),
            hlc_sort: "0000000000002000-00000000-rb".into(),
            source_op_id: "op_tl2".into(),
            terminal_status: "promoted".into(),
            pruned_through_hlc: String::new(),
            payload_json: "[\"mem_y\"]".into(),
            updated_at: "2026-02-02T04:00:00Z".into(),
        }),
        SnapshotRecord::EntityTombstone(EntityTombstoneSnapRow {
            entity_kind: "reflection_proposal".into(),
            entity_id: "prp_prune".into(),
            natural_key: String::new(),
            hlc_sort: "0000000000002000-00000000-rb".into(),
            source_op_id: "op_tp1".into(),
            terminal_status: "applied".into(),
            pruned_through_hlc: "0000000000002000-00000000-rb".into(),
            payload_json: String::new(),
            updated_at: "2026-02-02T04:00:00Z".into(),
        }),
        SnapshotRecord::EntityTombstone(EntityTombstoneSnapRow {
            entity_kind: "reflection_proposal".into(),
            entity_id: "prp_res".into(),
            natural_key: String::new(),
            hlc_sort: "0000000000002000-00000000-rb".into(),
            source_op_id: "op_tp2".into(),
            terminal_status: "applied".into(),
            pruned_through_hlc: String::new(),
            payload_json: String::new(),
            updated_at: "2026-02-02T04:00:00Z".into(),
        }),
    ];

    let (local_manifest, local_chunks) = build_synthetic_snapshot("snap-v2-local", &local_records);
    let (remote_manifest, remote_chunks) = build_synthetic_snapshot("snap-v2-remote", &remote_records);
    install_local_base(&store, &local_manifest, &local_chunks);
    store
        .merge_remote_snapshot(&remote_manifest, &remote_chunks, &local_manifest, false)
        .unwrap();

    assert!(store.get_asset("ast_del").unwrap().is_none());
    assert_eq!(store.get_asset("ast_rec").unwrap().unwrap().created_at, "2026-02-02T04:00:00Z");

    let ws_by_id: BTreeMap<String, _> = store
        .list_workstreams(None, &ScopeFilter::All)
        .unwrap()
        .into_iter()
        .map(|w| (w.id.clone(), w))
        .collect();
    assert!(!ws_by_id.contains_key("ws_del"));
    assert_eq!(ws_by_id["ws_rec"].created_at, "2026-02-02T04:00:00Z");
    assert_eq!(ws_by_id["ws_keep"].title, "WS Newer");
    assert_eq!(ws_by_id["ws_keep"].created_at, "2026-02-01T05:00:00Z");

    let todos_by_id: BTreeMap<String, _> = store
        .list_todos(None, None, 100, &ScopeFilter::All)
        .unwrap()
        .into_iter()
        .map(|t| (t.id.clone(), t))
        .collect();
    assert!(!todos_by_id.contains_key("tod_del"));
    assert_eq!(todos_by_id["tod_rec"].created_at, "2026-02-02T04:00:00Z");
    assert_eq!(todos_by_id["tod_keep"].created_at, "2026-02-01T05:00:00Z");
    assert_eq!(todos_by_id["tod_redir"].scope_id, "project:demo-lab");

    let learnings = store.list_learnings(None, 100).unwrap();
    assert!(!learnings.iter().any(|l| l.id == "lrn_prune"));
    let lrn_res = learnings.iter().find(|l| l.id == "lrn_res").unwrap();
    assert_eq!(lrn_res.status, "promoted");
    assert_eq!(lrn_res.promoted_memory_ids, vec!["mem_y".to_string()]);

    let proposals = store.list_reflection_proposals(None, 50, &ScopeFilter::All).unwrap();
    assert!(!proposals.iter().any(|p| p.id == "prp_prune"));
    let prp_res = proposals.iter().find(|p| p.id == "prp_res").unwrap();
    assert_eq!(prp_res.status, "applied");
    assert_eq!(prp_res.resolved_at.as_deref(), Some("2026-02-02T04:00:00Z"));
    assert!(store.doctor_verify().unwrap().ok);
}

#[test]
fn staged_snapshot_prune_precondition_mismatch_on_learning_and_proposal_rebuilds_cleanly() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let old_ts = (Utc::now() - Duration::days(120)).to_rfc3339();
    let now_ts = Utc::now().to_rfc3339();

    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::LearningCapture {
                    id: "lrn_mm".into(),
                    external_dl_id: None,
                    timestamp: old_ts.clone(),
                    source_workstream_id: None,
                    source_slug: String::new(),
                    source_sections: String::new(),
                    learning_type: "correction".into(),
                    pattern_key: "p_mm".into(),
                    summary: "Mismatch Learning".into(),
                    details: String::new(),
                    why_reusable: String::new(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::LearningUpdateStatus {
                    id: "lrn_mm".into(),
                    status: "dismissed".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::ReflectionProposalUpsert {
                    id: "prp_mm".into(),
                    kind: "add_alias".into(),
                    status: "pending".into(),
                    title: "Mismatch Proposal".into(),
                    rationale: String::new(),
                    target_memory_key: "demo.key".into(),
                    payload: json!({}),
                    source_trace_ids: vec![],
                    source_learning_ids: vec![],
                    source_turn_refs: vec![],
                    dream_run_id: None,
                    timestamp: old_ts.clone(),
                },
                OpPayload::ReflectionProposalResolve {
                    id: "prp_mm".into(),
                    status: "dismissed".into(),
                    timestamp: old_ts.clone(),
                },
            ],
        )
        .unwrap();

    // Stage snapshot with 30-day retention (captures preconditions for lrn_mm & prp_mm).
    let staged = store.stage_local_snapshot(30).unwrap();
    assert_eq!(staged.prune_plan.learnings.len(), 1);
    assert_eq!(staged.prune_plan.reflection_proposals.len(), 1);

    // Mutate BOTH rows before activating so execute_prune_plan_checked detects precondition mismatches.
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::LearningUpdateStatus {
                    id: "lrn_mm".into(),
                    status: "promoted".into(),
                    promoted_memory_ids: vec!["mem_late".into()],
                },
                OpPayload::ReflectionProposalResolve {
                    id: "prp_mm".into(),
                    status: "applied".into(),
                    timestamp: now_ts,
                },
            ],
        )
        .unwrap();

    store.activate_staged_snapshot(&staged).unwrap();
    assert!(store.doctor_verify().unwrap().ok);

    // Confirm latest.json points to staged snapshot and cold rebuild agrees 100%.
    let snap_id = SnapshotManager::load_latest_local_manifest(store.store_dir())
        .unwrap()
        .unwrap()
        .snapshot_id;
    assert_eq!(snap_id, staged.manifest.snapshot_id);
    drop(store);
    fs::remove_file(dir.path().join("cache").join("index.db")).unwrap();
    let reopened = Store::open(dir.path()).unwrap();
    assert!(reopened.doctor_verify().unwrap().ok);
}

fn mk_lrn_row(id: &str, ext_dl: Option<&str>, summary: &str, status: &str, hlc: &str) -> LearningSnapRow {
    LearningSnapRow {
        id: id.into(),
        scope_id: "personal".into(),
        raw_scope_id: "personal".into(),
        external_dl_id: ext_dl.map(str::to_string),
        timestamp: "2026-02-01T10:00:00Z".into(),
        source_workstream_id: None,
        source_slug: String::new(),
        source_sections: String::new(),
        learning_type: "correction".into(),
        pattern_key: format!("pk-{id}"),
        summary: summary.into(),
        details: String::new(),
        why_reusable: String::new(),
        suggested_targets_json: "[]".into(),
        related_files_json: "[]".into(),
        see_also: String::new(),
        status: status.into(),
        promoted_memory_ids_json: "[]".into(),
        hlc_sort: hlc.into(),
    }
}

#[test]
fn r13_p1_04_05_two_snapshot_learning_aliases_and_natural_key_tombstones_converge() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    // Exercise all 3 branches of `converge_learning_alias_classes` (alias beats canon, canon beats
    // alias, alias-only promoted to canon) PLUS natural-key tombstone convergence across
    // workstream, asset, and learning when merging two snapshots!
    let local_records = vec![
        // Class 1: alias lrn_b1 (hlc 2000) beats canon lrn_a1 (hlc 1000)
        SnapshotRecord::Learning(mk_lrn_row("lrn_b1", Some("dl_c1"), "B1 Winner", "promoted", "0000000000002000-00000000-rb")),
        SnapshotRecord::LearningIdAlias(LearningIdAliasSnapRow { alias_id: "lrn_b1".into(), canonical_id: "lrn_a1".into() }),
        // Class 2: canon lrn_a2 (hlc 3000) beats alias lrn_b2 (hlc 1000)
        SnapshotRecord::Learning(mk_lrn_row("lrn_a2", Some("dl_c2"), "A2 Winner", "promoted", "0000000000003000-00000000-ra")),
        // Class 3: alias-only lrn_b3 promoted into canon lrn_a3
        SnapshotRecord::Learning(mk_lrn_row("lrn_b3", Some("dl_c3"), "B3 Promoted", "inbox", "0000000000002500-00000000-rb")),
        // Natural-key tombstones for ws/asset/learning that share natural_key with remote live rows
        SnapshotRecord::EntityTombstone(EntityTombstoneSnapRow {
            entity_kind: "workstream".into(),
            entity_id: "ws_nk_a".into(),
            natural_key: "nk-ws-shared".into(),
            hlc_sort: "0000000000009000-00000000-ra".into(),
            source_op_id: "op_del_ws_nk".into(),
            terminal_status: "deleted".into(),
            pruned_through_hlc: String::new(),
            payload_json: String::new(),
            updated_at: "2026-02-12T10:00:00Z".into(),
        }),
        SnapshotRecord::EntityTombstone(EntityTombstoneSnapRow {
            entity_kind: "asset".into(),
            entity_id: "ast_nk_a".into(),
            natural_key: "data://demo-lab/nk-shared".into(),
            hlc_sort: "0000000000009000-00000000-ra".into(),
            source_op_id: "op_del_ast_nk".into(),
            terminal_status: "deleted".into(),
            pruned_through_hlc: String::new(),
            payload_json: String::new(),
            updated_at: "2026-02-12T10:00:00Z".into(),
        }),
        SnapshotRecord::EntityTombstone(EntityTombstoneSnapRow {
            entity_kind: "learning".into(),
            entity_id: "lrn_nk_a".into(),
            natural_key: "dl_nk_shared".into(),
            hlc_sort: "0000000000009000-00000000-ra".into(),
            source_op_id: "op_del_lrn_nk".into(),
            terminal_status: "archived".into(),
            pruned_through_hlc: "0000000000009000-00000000-ra".into(),
            payload_json: String::new(),
            updated_at: "2026-02-12T10:00:00Z".into(),
        }),
    ];
    let remote_records = vec![
        SnapshotRecord::Learning(mk_lrn_row("lrn_a1", Some("dl_c1"), "A1 Loser", "inbox", "0000000000001000-00000000-ra")),
        SnapshotRecord::Learning(mk_lrn_row("lrn_b2", Some("dl_c2"), "B2 Loser", "inbox", "0000000000001000-00000000-rb")),
        SnapshotRecord::LearningIdAlias(LearningIdAliasSnapRow { alias_id: "lrn_b2".into(), canonical_id: "lrn_a2".into() }),
        SnapshotRecord::LearningIdAlias(LearningIdAliasSnapRow { alias_id: "lrn_b3".into(), canonical_id: "lrn_a3".into() }),
        SnapshotRecord::Workstream(mk_ws_row("ws_nk_b", "nk-ws-shared", "WS NK Stale", "0000000000001000-00000000-rb", "2026-02-01T10:00:00Z", 0)),
        SnapshotRecord::Asset(mk_asset_row("ast_nk_b", "data://demo-lab/nk-shared", "AST NK Stale", 1, "0000000000001000-00000000-rb", "op_ast_nk", "2026-02-01T10:00:00Z", 0)),
        SnapshotRecord::Learning(mk_lrn_row("lrn_nk_b", Some("dl_nk_shared"), "LRN NK Stale", "inbox", "0000000000001000-00000000-rb")),
    ];

    let (local_m, local_c) = build_synthetic_snapshot("snap-r13-lrn-l", &local_records);
    let (remote_m, remote_c) = build_synthetic_snapshot("snap-r13-lrn-r", &remote_records);
    install_local_base(&store, &local_m, &local_c);
    store
        .merge_remote_snapshot(&remote_m, &remote_c, &local_m, false)
        .unwrap();

    let lrns = store.list_learnings(None, 50).unwrap();
    let by_id: BTreeMap<String, _> = lrns.into_iter().map(|l| (l.id.clone(), l)).collect();
    assert_eq!(by_id["lrn_a1"].summary, "B1 Winner");
    assert_eq!(by_id["lrn_a2"].summary, "A2 Winner");
    assert_eq!(by_id["lrn_a3"].summary, "B3 Promoted");
    assert!(!by_id.contains_key("lrn_nk_b"), "natural-key tombstone must sweep lrn_nk_b");
    assert!(store.get_workstream_by_id_or_slug("nk-ws-shared").unwrap().is_none());
    assert!(store.get_asset("data://demo-lab/nk-shared").unwrap().is_none());
}
