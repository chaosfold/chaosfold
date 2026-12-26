use kernel_core::ops::{ActorRef, OpPayload};
use kernel_store::{
    RevisionCheck, RevisionConflictError, RevisionTarget, SnapshotManager, Store,
};
use serde_json::json;
use std::fs;
use tempfile::tempdir;


#[test]
fn commit_ops_checked_covers_all_revision_targets_and_conflict_display() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let now = "2026-02-05T00:00:00Z".to_string();

    // Create initial Memory, Workstream, Todo, DailyNote with expected_revision == ""
    store
        .commit_ops_checked(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::MemoryUpsert {
                id: "m_cas".into(),
                key: "cas.mem".into(),
                name: "cas.mem".into(),
                title: "CAS Mem".into(),
                layer: "detailed".into(),
                status: "active".into(),
                is_init: false,
                freshness_profile: "workflow".into(),
                description: String::new(),
                body: "v1".into(),
                base_op_id: String::new(),
                causality: None,
                pattern_key: String::new(),
                component: String::new(),
                kind: "memory".into(),
                stage: String::new(),
                actionability: String::new(),
                recurrence_count: 1,
                last_updated_at: now.clone(),
                last_confirmed_at: None,
                verification_status: "verified".into(),
                provenance: json!({}),
            }],
            Some(&RevisionCheck {
                target: RevisionTarget::Memory("cas.mem".into()),
                expected_revision: String::new(),
            }),
        )
        .unwrap();
    let dummy_op = OpPayload::TodoDelete {
        id: "tod_noop".into(),
        timestamp: now.clone(),
    };
    let m_rev = store.get_memory("cas.mem").unwrap().unwrap().revision;
    let err_m = store
        .commit_ops_checked(
            ActorRef::default(),
            Some("personal"),
            vec![dummy_op.clone()],
            Some(&RevisionCheck {
                target: RevisionTarget::Memory("cas.mem".into()),
                expected_revision: "wrong_rev".into(),
            }),
        )
        .unwrap_err();
    let conflict = err_m.downcast_ref::<RevisionConflictError>().unwrap();
    assert_eq!(conflict.expected, "wrong_rev");
    assert_eq!(conflict.actual, m_rev);
    assert!(conflict.to_string().contains("revision conflict"));

    // Workstream target
    store
        .commit_scoped_ops_checked(
            ActorRef::default(),
            vec![(
                "personal".into(),
                OpPayload::WorkstreamUpsert {
                    id: "ws_cas".into(),
                    slug: "cas-ws".into(),
                    title: "CAS WS".into(),
                    status: "active".into(),
                    goal: String::new(),
                    current_state: String::new(),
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
            )],
            Some(&RevisionCheck {
                target: RevisionTarget::Workstream("cas-ws".into()),
                expected_revision: String::new(),
            }),
        )
        .unwrap();
    assert!(store
        .commit_scoped_ops_checked(
            ActorRef::default(),
            vec![("personal".into(), dummy_op.clone())],
            Some(&RevisionCheck {
                target: RevisionTarget::Workstream("cas-ws".into()),
                expected_revision: "stale".into(),
            }),
        )
        .unwrap_err()
        .downcast_ref::<RevisionConflictError>()
        .is_some());

    // Todo target
    store
        .commit_scoped_ops_checked(
            ActorRef::default(),
            vec![(
                "personal".into(),
                OpPayload::TodoUpsert {
                    id: "tod_cas".into(),
                    workstream_id: Some("ws_cas".into()),
                    title: "CAS Todo".into(),
                    description: String::new(),
                    status: "next".into(),
                    priority: 2,
                    due_at: None,
                    source: "user".into(),
                    blocker_reason: String::new(),
                    tags: vec![],
                    attachments: vec![],
                    timestamp: now.clone(),
                },
            )],
            Some(&RevisionCheck {
                target: RevisionTarget::Todo("tod_cas".into()),
                expected_revision: String::new(),
            }),
        )
        .unwrap();
    assert!(store
        .commit_scoped_ops_checked(
            ActorRef::default(),
            vec![("personal".into(), dummy_op.clone())],
            Some(&RevisionCheck {
                target: RevisionTarget::Todo("tod_cas".into()),
                expected_revision: "stale".into(),
            }),
        )
        .unwrap_err()
        .downcast_ref::<RevisionConflictError>()
        .is_some());

    // DailyNote target
    store
        .commit_ops_checked(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::DailyNoteUpsert {
                date: "2026-02-05".into(),
                headline: "CAS Daily".into(),
                summary: String::new(),
                user_notes: String::new(),
                highlights: vec![],
                tags: vec![],
                timestamp: now,
            }],
            Some(&RevisionCheck {
                target: RevisionTarget::DailyNote("2026-02-05".into()),
                expected_revision: String::new(),
            }),
        )
        .unwrap();
    assert!(store
        .commit_ops_checked(
            ActorRef::default(),
            Some("personal"),
            vec![dummy_op.clone()],
            Some(&RevisionCheck {
                target: RevisionTarget::DailyNote("2026-02-05".into()),
                expected_revision: "stale".into(),
            }),
        )
        .unwrap_err()
        .downcast_ref::<RevisionConflictError>()
        .is_some());

    // Asset target (including tags changing computed revision)
    let make_asset_op = |tags: Vec<String>| OpPayload::AssetUpsert {
        id: "ast_cas".into(),
        uri: "data://shared/cas/metrics".into(),
        title: "CAS Asset".into(),
        description: "Baseline".into(),
        kind: "structured_dataset".into(),
        storage_mode: "managed".into(),
        source_url: "file:///tmp/metrics.csv".into(),
        mount_name: String::new(),
        remote_prefix: String::new(),
        local_blob_sha256: String::new(),
        mime_type: "text/csv".into(),
        byte_size: 42,
        object_count: 1,
        etag: "e1".into(),
        schema: json!({}),
        descriptor: kernel_core::models::AssetDescriptor::default(),
        current_version: "v1".into(),
        tags,
        derived_from: vec![],
        provenance: json!({"versions": []}),
        verification_status: "verified".into(),
        timestamp: "2026-02-05T00:01:00Z".into(),
    };
    store
        .commit_ops_checked(
            ActorRef::default(),
            Some("personal"),
            vec![make_asset_op(vec![])],
            Some(&RevisionCheck {
                target: RevisionTarget::Asset("ast_cas".into()),
                expected_revision: String::new(),
            }),
        )
        .unwrap();
    let rev_before = store.get_asset("ast_cas").unwrap().unwrap().revision;
    assert!(store
        .commit_ops_checked(
            ActorRef::default(),
            Some("personal"),
            vec![dummy_op],
            Some(&RevisionCheck {
                target: RevisionTarget::Asset("ast_cas".into()),
                expected_revision: "stale".into(),
            }),
        )
        .unwrap_err()
        .downcast_ref::<RevisionConflictError>()
        .is_some());
    store
        .commit_ops_checked(
            ActorRef::default(),
            Some("personal"),
            vec![make_asset_op(vec!["tier1".into()])],
            Some(&RevisionCheck {
                target: RevisionTarget::Asset("data://shared/cas/metrics".into()),
                expected_revision: rev_before.clone(),
            }),
        )
        .unwrap();
    let rev_after = store.get_asset("ast_cas").unwrap().unwrap().revision;
    assert_ne!(rev_before, rev_after, "updating tags must advance Asset revision");
}

#[test]
fn asset_upsert_lww_in_place_rename_and_snapshot_merge() {
    use kernel_core::models::AssetDescriptor;
    use kernel_core::ops::OpPayload;

    let tmp = tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let ts_created = "2026-01-27T00:00:00Z".to_string();
    let ts_renamed = "2026-01-28T00:00:00Z".to_string();

    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::AssetUpsert {
                id: "ast_lww_metrics".into(),
                uri: "data://shared/ops/metrics_v1".into(),
                title: "Metrics".into(),
                description: "Latency series".into(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: String::new(),
                mount_name: "managed_local".into(),
                remote_prefix: "artifacts/shared/ops/metrics/v1-abc.parquet".into(),
                local_blob_sha256: "deadbeef".into(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: 128,
                object_count: 1,
                etag: "e1".into(),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({"versions": []}),
                verification_status: "verified".into(),
                timestamp: ts_created.clone(),
            }],
        )
        .unwrap();

    // Newer AssetUpsert with the SAME id performs LWW in-place URI rename preserving id & created_at
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::AssetUpsert {
                id: "ast_lww_metrics".into(),
                uri: "data://shared/ops/metrics".into(),
                title: "Metrics".into(),
                description: "Latency series".into(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: String::new(),
                mount_name: "managed_local".into(),
                remote_prefix: "artifacts/shared/ops/metrics/v1-abc.parquet".into(),
                local_blob_sha256: "deadbeef".into(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: 128,
                object_count: 1,
                etag: "e1".into(),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({"versions": []}),
                verification_status: "verified".into(),
                timestamp: ts_renamed.clone(),
            }],
        )
        .unwrap();

    let renamed = store.get_asset("data://shared/ops/metrics").unwrap().unwrap();
    assert_eq!(renamed.id, "ast_lww_metrics");
    assert_eq!(renamed.created_at, ts_created);
    assert_eq!(renamed.uri, "data://shared/ops/metrics");
    assert!(store.get_asset("data://shared/ops/metrics_v1").unwrap().is_none());

    // Stale out-of-order replay of an older-HLC AssetUpsert with the SAME id MUST be ignored!
    let stale_env = kernel_core::ops::OpEnvelope {
        op_id: "op_stale_asset_lww".into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: kernel_core::hlc::Hlc {
            physical_ms: 1_577_836_800_000,
            logical: 0,
            replica_id: "rep_stale_asset".into(),
        },
        replica_id: "rep_stale_asset".into(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload: OpPayload::AssetUpsert {
            id: "ast_lww_metrics".into(),
            uri: "data://shared/ops/metrics_v1".into(),
            title: "Stale Older Replay".into(),
            description: "stale".into(),
            kind: "structured_dataset".into(),
            storage_mode: "managed".into(),
            source_url: String::new(),
            mount_name: "managed_local".into(),
            remote_prefix: String::new(),
            local_blob_sha256: "deadbeef".into(),
            mime_type: "application/vnd.apache.parquet".into(),
            byte_size: 128,
            object_count: 1,
            etag: "stale".into(),
            schema: json!({}),
            descriptor: AssetDescriptor::default(),
            current_version: "v1".into(),
            tags: vec![],
            derived_from: vec![],
            provenance: json!({"versions": []}),
            verification_status: "verified".into(),
            timestamp: "2020-01-01T00:00:00Z".into(),
        },
    };
    let mut stale_mgr =
        kernel_store::OpLogManager::open(&tmp.path().join("store"), "rep_stale_asset".into())
            .unwrap();
    let stale_segs = stale_mgr.seal_envelopes_multi(&[stale_env.clone()]).unwrap();
    store.ingest_remote_segments(&stale_segs).unwrap();
    assert_eq!(
        store.get_asset("ast_lww_metrics").unwrap().unwrap().uri,
        "data://shared/ops/metrics"
    );

    assert!(store.doctor_verify().unwrap().ok);
    store.seal_wal().unwrap();
    let (local_manifest, _) = store.compact_local(30, true).unwrap();
    assert!(store.doctor_verify().unwrap().ok);

    // Older-HLC remote snapshot having the same asset id MUST NOT overwrite newer local Asset row
    let older_tmp = tempdir().unwrap();
    let older_store = Store::open(older_tmp.path()).unwrap();
    let mut older_mgr = kernel_store::OpLogManager::open(
        &older_tmp.path().join("store"),
        "rep_stale_asset".into(),
    )
    .unwrap();
    let older_segs = older_mgr.seal_envelopes_multi(&[stale_env]).unwrap();
    older_store.ingest_remote_segments(&older_segs).unwrap();
    older_store.seal_wal().unwrap();
    let (older_manifest, _) = older_store.compact_local(30, true).unwrap();
    let older_chunks: Vec<(String, Vec<u8>)> = older_manifest
        .chunks
        .iter()
        .map(|c| {
            (
                c.blake3_hash.clone(),
                fs::read(SnapshotManager::chunk_path(
                    &older_tmp.path().join("store"),
                    &c.blake3_hash,
                ))
                .unwrap(),
            )
        })
        .collect();
    store
        .merge_remote_snapshot(&older_manifest, &older_chunks, &local_manifest, true)
        .unwrap();
    assert_eq!(
        store.get_asset("ast_lww_metrics").unwrap().unwrap().uri,
        "data://shared/ops/metrics"
    );
    assert!(store.doctor_verify().unwrap().ok);
}


#[test]
fn compaction_heals_corrupted_local_snapshot_chunk_instead_of_reusing_it() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![
                OpPayload::WorkstreamUpsert {
                    id: "ws_chunk_heal".into(),
                    slug: "chunk-heal-ws".into(),
                    title: "Chunk Heal".into(),
                    status: "active".into(),
                    goal: "ensure corrupt chunk is overwritten on compaction".into(),
                    current_state: "ok".into(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({}),
                    repo_refs: vec![],
                    canvas_layout: json!({}),
                    timestamp: kernel_core::models::now_utc_rfc3339(),
                },
                OpPayload::WorkstreamAddRef {
                    ref_id: "ref_chunk_heal".into(),
                    workstream_id: "ws_chunk_heal".into(),
                    name: "notes.md".into(),
                    description: "unchanged ref bucket".into(),
                    kind: "reference".into(),
                    content_md: "# Stable Ref\nContent for chunk hash verification.".into(),
                    metadata: json!({}),
                    timestamp: kernel_core::models::now_utc_rfc3339(),
                },
            ],
        )
        .unwrap();

    // 1. First compaction writes valid chunks
    let (m1, _) = store.compact_local(30, false).unwrap();
    let ref_chunk = m1
        .chunks
        .iter()
        .find(|c| c.kind == "refs")
        .expect("refs chunk must exist");
    let chunk_path = SnapshotManager::chunk_path(&store.store_dir(), &ref_chunk.blake3_hash);
    assert!(SnapshotManager::has_valid_local_chunk(
        &store.store_dir(),
        &ref_chunk.blake3_hash
    ));

    // 2. Corrupt the on-disk ref chunk file (same path, truncated garbage bytes) while SQLite remains healthy
    fs::write(&chunk_path, b"corrupted-truncated-chunk").unwrap();
    assert!(!SnapshotManager::has_valid_local_chunk(
        &store.store_dir(),
        &ref_chunk.blake3_hash
    ));

    // 3. Second compaction produces the identical ref chunk hash -> MUST detect mismatch and atomically heal the file!
    let (m2, _) = store.compact_local(30, true).unwrap();
    let ref_chunk2 = m2
        .chunks
        .iter()
        .find(|c| c.kind == "refs")
        .unwrap();
    assert_eq!(ref_chunk2.blake3_hash, ref_chunk.blake3_hash);
    assert!(SnapshotManager::has_valid_local_chunk(
        &store.store_dir(),
        &ref_chunk2.blake3_hash
    ));

    // 4. Wipe cache/index.db and reopen -> full snapshot rebuild MUST succeed cleanly!
    drop(store);
    fs::remove_file(dir.path().join("cache/index.db")).unwrap();
    let rebuilt = Store::open(dir.path()).unwrap();
    let r = rebuilt.get_workstream_ref("ws_chunk_heal", "ref_chunk_heal").unwrap().unwrap();
    assert!(r.content_md.contains("chunk hash verification"));
    assert!(rebuilt.doctor_verify().unwrap().ok);
}
