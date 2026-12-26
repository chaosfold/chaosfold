use kernel_core::hlc::Hlc;
use kernel_core::ops::{ActorRef, OpEnvelope, OpPayload};
use kernel_store::replay_guard::diff_control_plane_state;
use kernel_store::{SnapshotManager, Store};
use serde_json::json;
use std::fs;
use tempfile::tempdir;

fn make_env(op_id: &str, ms: i64, log: u32, replica: &str, payload: OpPayload) -> OpEnvelope {
    OpEnvelope {
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        op_id: op_id.into(),
        hlc: Hlc::new(ms, log, replica),
        replica_id: replica.into(),
        scope_id: "project:demo-lab".into(),
        actor: ActorRef::default(),
        payload,
    }
}

fn ws_upsert(id: &str, slug: &str, title: &str, ts: &str) -> OpPayload {
    OpPayload::WorkstreamUpsert {
        id: id.into(),
        slug: slug.into(),
        title: title.into(),
        status: "active".into(),
        goal: format!("Goal for {}", title),
        current_state: format!("State {}", title),
        cautions: vec![],
        decisions: vec![],
        blockers: vec![],
        open_questions: vec![],
        next_steps: vec![],
        touched_files: vec![],
        provenance: json!({}),
        repo_refs: vec![],
        canvas_layout: json!({}),
        timestamp: ts.into(),
    }
}

fn build_replica_ops() -> (Vec<OpEnvelope>, Vec<OpEnvelope>, Vec<OpEnvelope>) {
    let ts_base = "2026-02-12T08:55:00Z";
    let ts_a = "2026-02-12T09:00:00Z";
    let ts_b = "2026-02-12T09:05:00Z";
    let ops_base = vec![
        make_env("op_base1", 1_770_000_000_100, 0, "rep_base", OpPayload::LearningCapture {
            id: "lrn_shared".into(),
            external_dl_id: None,
            timestamp: ts_base.into(),
            source_workstream_id: None,
            source_slug: "shared-sprint".into(),
            source_sections: String::new(),
            learning_type: "correction".into(),
            pattern_key: "demo.lrn".into(),
            summary: "Shared learning".into(),
            details: String::new(),
            why_reusable: String::new(),
            suggested_targets: vec![],
            related_files: vec![],
            see_also: String::new(),
            status: "inbox".into(),
            promoted_memory_ids: vec![],
        }),
        make_env("op_base2", 1_770_000_000_200, 0, "rep_base", OpPayload::ReflectionProposalUpsert {
            id: "prp_shared".into(),
            kind: "add_alias".into(),
            status: "pending".into(),
            title: "Add alias".into(),
            rationale: "Improve recall".into(),
            target_memory_key: "demo.rule".into(),
            payload: json!({}),
            source_trace_ids: vec![],
            source_learning_ids: vec![],
            source_turn_refs: vec![],
            dream_run_id: None,
            timestamp: ts_base.into(),
        }),
    ];
    let ops_a = vec![
        make_env("op_a1", 1_770_000_001_000, 0, "rep_a", ws_upsert("ws_001_alpha", "shared-sprint", "Alpha WS", ts_a)),
        make_env("op_a2", 1_770_000_002_000, 0, "rep_a", OpPayload::WorkstreamAddRef {
            ref_id: "ref_001_a".into(),
            workstream_id: "ws_001_alpha".into(),
            name: "design.md".into(),
            description: "alpha design".into(),
            kind: "reference".into(),
            content_md: "Design A".into(),
            metadata: json!({}),
            timestamp: ts_a.into(),
        }),
        make_env("op_a3", 1_770_000_003_000, 0, "rep_a", OpPayload::WorkstreamAddRef {
            ref_id: "ref_002_a".into(),
            workstream_id: "ws_001_alpha".into(),
            name: "alpha-only.md".into(),
            description: "only a".into(),
            kind: "reference".into(),
            content_md: "Only A".into(),
            metadata: json!({}),
            timestamp: ts_a.into(),
        }),
        make_env("op_a4", 1_770_000_004_000, 0, "rep_a", OpPayload::TodoUpsert {
            id: "tod_a".into(),
            workstream_id: Some("ws_001_alpha".into()),
            title: "Task from A".into(),
            description: String::new(),
            status: "inbox".into(),
            priority: 2,
            due_at: None,
            source: "user".into(),
            blocker_reason: String::new(),
            tags: vec![],
            attachments: vec![],
            timestamp: ts_a.into(),
        }),
        make_env("op_a6", 1_770_000_006_000, 0, "rep_a", OpPayload::LearningUpdateStatus {
            id: "lrn_shared".into(),
            status: "promoted".into(),
            promoted_memory_ids: vec!["demo.rule".into()],
        }),
        make_env("op_a8", 1_770_000_008_000, 0, "rep_a", OpPayload::ReflectionProposalResolve {
            id: "prp_shared".into(),
            status: "applied".into(),
            timestamp: ts_a.into(),
        }),
    ];

    let ops_b = vec![
        make_env("op_b1", 1_770_000_011_000, 0, "rep_b", ws_upsert("ws_999_beta", "shared-sprint", "Beta WS Newer", ts_b)),
        make_env("op_b2", 1_770_000_012_000, 0, "rep_b", OpPayload::WorkstreamAddRef {
            ref_id: "ref_999_b".into(),
            workstream_id: "ws_999_beta".into(),
            name: "design.md".into(),
            description: "beta design newer".into(),
            kind: "reference".into(),
            content_md: "Design B Newer".into(),
            metadata: json!({}),
            timestamp: ts_b.into(),
        }),
        make_env("op_b3", 1_770_000_013_000, 0, "rep_b", OpPayload::WorkstreamAddRef {
            ref_id: "ref_998_b".into(),
            workstream_id: "ws_999_beta".into(),
            name: "beta-only.md".into(),
            description: "only b".into(),
            kind: "reference".into(),
            content_md: "Only B".into(),
            metadata: json!({}),
            timestamp: ts_b.into(),
        }),
        make_env("op_b4", 1_770_000_014_000, 0, "rep_b", OpPayload::TodoUpsert {
            id: "tod_b".into(),
            workstream_id: Some("ws_999_beta".into()),
            title: "Task from B".into(),
            description: String::new(),
            status: "done".into(),
            priority: 1,
            due_at: None,
            source: "user".into(),
            blocker_reason: String::new(),
            tags: vec![],
            attachments: vec![],
            timestamp: ts_b.into(),
        }),
        make_env("op_b5", 1_770_000_015_000, 0, "rep_b", OpPayload::TimelineAppend {
            id: "tml_b".into(),
            timestamp: ts_b.into(),
            workstream_id: Some("ws_999_beta".into()),
            todo_id: Some("tod_b".into()),
            kind: "milestone".into(),
            summary: "Beta milestone".into(),
            details: String::new(),
            files: vec![],
            commit_sha: String::new(),
            metadata: json!({}),
        }),
        make_env("op_b6", 1_770_000_016_000, 0, "rep_b", OpPayload::LearningUpdateStatus {
            id: "lrn_shared".into(),
            status: "archived".into(),
            promoted_memory_ids: vec![],
        }),
        make_env("op_b7", 1_770_000_017_000, 0, "rep_b", OpPayload::ReflectionProposalResolve {
            id: "prp_shared".into(),
            status: "rejected".into(),
            timestamp: ts_b.into(),
        }),
    ];
    (ops_base, ops_a, ops_b)
}

fn write_and_apply_batch(store: &Store, replica: &str, seq: u64, ops: &[OpEnvelope]) {
    let seg_dir = store.store_dir().join("ops").join(replica);
    fs::create_dir_all(&seg_dir).unwrap();
    let mut raw = String::new();
    for env in ops {
        raw.push_str(&serde_json::to_string(env).unwrap());
        raw.push('\n');
    }
    let compressed = zstd::encode_all(raw.as_bytes(), 3).unwrap();
    let hash = blake3::hash(&compressed).to_hex().to_string();
    let seg_path = seg_dir.join(format!("{:06}-{}.seg.zst", seq, &hash[..16]));
    fs::write(&seg_path, &compressed).unwrap();
    store.ingest_remote_segments(&[seg_path]).unwrap();
}

#[test]
fn multi_replica_convergence_matrix_for_workstreams_learnings_and_reflections() {
    let (ops_base, ops_a, ops_b) = build_replica_ops();

    // 1. Order A -> B
    let dir_ab = tempdir().unwrap();
    let store_ab = Store::open(dir_ab.path()).unwrap();
    write_and_apply_batch(&store_ab, "rep_base", 1, &ops_base);
    write_and_apply_batch(&store_ab, "rep_a", 1, &ops_a);
    write_and_apply_batch(&store_ab, "rep_b", 1, &ops_b);

    // 2. Reverse order B -> A (Beta arrives BEFORE Alpha, forcing canonical ID migration ws_999_beta -> ws_001_alpha!)
    let dir_ba = tempdir().unwrap();
    let store_ba = Store::open(dir_ba.path()).unwrap();
    write_and_apply_batch(&store_ba, "rep_base", 1, &ops_base);
    write_and_apply_batch(&store_ba, "rep_b", 1, &ops_b);
    write_and_apply_batch(&store_ba, "rep_a", 1, &ops_a);

    // 3. Diverged snapshot merge (both B merges A AND A merges B!)
    let dir_snap_a = tempdir().unwrap();
    let store_snap_a = Store::open(dir_snap_a.path()).unwrap();
    write_and_apply_batch(&store_snap_a, "rep_base", 1, &ops_base);
    write_and_apply_batch(&store_snap_a, "rep_a", 1, &ops_a);
    let (man_a, _) = store_snap_a.compact_local(0, false).unwrap();
    let chunks_a: Vec<(String, Vec<u8>)> = man_a
        .chunks
        .iter()
        .map(|c| {
            (
                c.blake3_hash.clone(),
                fs::read(SnapshotManager::chunk_path(store_snap_a.store_dir(), &c.blake3_hash)).unwrap(),
            )
        })
        .collect();

    let dir_snap_b = tempdir().unwrap();
    let store_snap_b = Store::open(dir_snap_b.path()).unwrap();
    write_and_apply_batch(&store_snap_b, "rep_base", 1, &ops_base);
    write_and_apply_batch(&store_snap_b, "rep_b", 1, &ops_b);
    let (man_b, _) = store_snap_b.compact_local(0, false).unwrap();
    let chunks_b: Vec<(String, Vec<u8>)> = man_b
        .chunks
        .iter()
        .map(|c| {
            (
                c.blake3_hash.clone(),
                fs::read(SnapshotManager::chunk_path(store_snap_b.store_dir(), &c.blake3_hash)).unwrap(),
            )
        })
        .collect();
    store_snap_b
        .merge_remote_snapshot(&man_a, &chunks_a, &man_b, false)
        .unwrap();
    store_snap_a
        .merge_remote_snapshot(&man_b, &chunks_b, &man_a, false)
        .unwrap();

    // Verify canonical ID convergence, alias lookup, refs, todos, learning & proposal HLC winners
    for s in [&store_ab, &store_ba, &store_snap_a, &store_snap_b] {
        let ws = s.get_workstream_by_id_or_slug("shared-sprint").unwrap().unwrap();
        assert_eq!(ws.id, "ws_001_alpha");
        assert_eq!(ws.title, "Beta WS Newer");
        assert_eq!(ws.created_at, "2026-02-12T09:00:00Z");
        // Alias lookup by losing ID still resolves cleanly!
        assert_eq!(s.get_workstream_by_id_or_slug("ws_999_beta").unwrap().unwrap().id, "ws_001_alpha");
        let refs = s.list_workstream_refs("ws_001_alpha").unwrap();
        assert_eq!(refs.len(), 3);
        let design = s.get_workstream_ref("ws_999_beta", "design.md").unwrap().unwrap();
        assert_eq!(design.id, "ref_999_b");
        assert_eq!(design.content_md, "Design B Newer");
        assert_eq!(s.get_todo("tod_b").unwrap().unwrap().workstream_id.as_deref(), Some("ws_001_alpha"));
        assert_eq!(s.get_learning("lrn_shared").unwrap().unwrap().status, "archived");
        let props = s.list_reflection_proposals(None, 20, &kernel_core::scope::ScopeFilter::All).unwrap();
        assert_eq!(props.iter().find(|p| p.id == "prp_shared").unwrap().status, "rejected");
        assert!(s.doctor_verify().unwrap().ok);
    }

    // Exact canonical row-by-row parity across A->B, B->A, snap_a.merge(snap_b), and snap_b.merge(snap_a)!
    let conn_ab = rusqlite::Connection::open(dir_ab.path().join("cache/index.db")).unwrap();
    let conn_ba = rusqlite::Connection::open(dir_ba.path().join("cache/index.db")).unwrap();
    let conn_sa = rusqlite::Connection::open(dir_snap_a.path().join("cache/index.db")).unwrap();
    let conn_sb = rusqlite::Connection::open(dir_snap_b.path().join("cache/index.db")).unwrap();
    assert!(diff_control_plane_state(&conn_ab, &conn_ba, true).unwrap().is_empty());
    assert!(diff_control_plane_state(&conn_ab, &conn_sa, true).unwrap().is_empty());
    assert!(diff_control_plane_state(&conn_ab, &conn_sb, true).unwrap().is_empty());

    // Exact canonical parity after cache-wipe rebuild!
    drop(conn_ba);
    drop(store_ba);
    fs::remove_dir_all(dir_ba.path().join("cache")).unwrap();
    let rebuilt_ba = Store::open(dir_ba.path()).unwrap();
    assert!(rebuilt_ba.doctor_verify().unwrap().ok);
    let conn_rebuilt = rusqlite::Connection::open(dir_ba.path().join("cache/index.db")).unwrap();
    let diffs_rebuild = diff_control_plane_state(&conn_ab, &conn_rebuilt, true).unwrap();
    assert!(diffs_rebuild.is_empty(), "A->B vs cache-wipe rebuild diverged: {:?}", diffs_rebuild);
}

#[test]
fn privacy_fail_closed_glob_exclude_purge_finality_and_vault_frontmatter_guard() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("config.toml"),
        "redact_mode = \"block\"\n\n[transcripts]\nexclude_paths = [\"**/secrets/**\"]\n",
    )
    .unwrap();
    let store = Store::open(dir.path()).unwrap();

    // 1. Glob exclude_paths blocks **/secrets/** but allows /mysecrets/
    let secret_dir = dir.path().join("app/secrets");
    let benign_dir = dir.path().join("app/mysecrets");
    fs::create_dir_all(&secret_dir).unwrap();
    fs::create_dir_all(&benign_dir).unwrap();
    let line = "{\"role\":\"user\",\"content\":\"hello\",\"timestamp\":\"2026-02-12T10:00:00Z\"}\n";
    let secret_src = secret_dir.join("s1.jsonl");
    let benign_src = benign_dir.join("s2.jsonl");
    fs::write(&secret_src, line).unwrap();
    fs::write(&benign_src, line).unwrap();

    let res_excluded = store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &secret_src, host_hint: "generic", session_id_override: Some("ses_excl"), workstream_id: None, cwd: &secret_dir.to_string_lossy(), repo_root: &secret_dir.to_string_lossy(), actor: ActorRef::default() })
        .unwrap();
    assert!(res_excluded.skipped);
    let res_allowed = store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &benign_src, host_hint: "generic", session_id_override: Some("ses_ok"), workstream_id: None, cwd: &benign_dir.to_string_lossy(), repo_root: &benign_dir.to_string_lossy(), actor: ActorRef::default() })
        .unwrap();
    assert!(!res_allowed.skipped);
    assert_eq!(res_allowed.new_turns, 1);

    // 2. Corrupt config.toml on disk: live_config() retains last known-good config (still excludes **/secrets/**),
    //    and opening a fresh Store on a corrupt config dir fails closed on config parsing!
    fs::write(dir.path().join("config.toml"), "redact_mode = [corrupt").unwrap();
    assert_eq!(store.live_config().transcripts.exclude_paths, vec!["**/secrets/**".to_string()]);
    let dir_corrupt = tempdir().unwrap();
    fs::write(dir_corrupt.path().join("config.toml"), "redact_mode = [corrupt").unwrap();
    let corrupt_err = Store::open(dir_corrupt.path()).err().expect("corrupt config must fail");
    assert!(
        !corrupt_err.to_string().contains("storage_writer_locked"),
        "expected config parse error, got: {corrupt_err}"
    );
    fs::write(dir.path().join("config.toml"), "redact_mode = \"block\"\n").unwrap();

    // 3. Purge finality: hydrating a chunk after session purge returns 0 and leaves no turns/blobs,
    //    and read_transcript_turns returns empty for purged sessions.
    let chunks = store.list_transcript_chunks_for_sync().unwrap();
    assert_eq!(chunks.len(), 1);
    let chunk = &chunks[0];
    let blob_path = store.data_store_dir().join(&chunk.blob_rel_path);
    let saved_blob = fs::read(&blob_path).unwrap();
    store.purge_transcript_session("ses_ok", ActorRef::default()).unwrap();
    assert!(store.read_transcript_turns("ses_ok", 0, 50).unwrap().is_empty());
    let hydrated = store
        .hydrate_local_transcript_chunk(
            &chunk.chunk_id,
            &chunk.blob_rel_path,
            &chunk.blake3_hash,
            &saved_blob,
        )
        .unwrap();
    assert_eq!(hydrated, kernel_store::HydrateChunkOutcome::SkippedPurged);
    assert!(!blob_path.exists());
    assert!(store.read_transcript_turns("ses_ok", 0, 50).unwrap().is_empty());

    // 4. Exhaustive OpPayload SecretGuard choke-point: blocks secret in MemoryUpsert provenance,
    //    masks secret in RecallTraceUpsert even in Block mode.
    let secret = format!("{}1234567890abcdef1234567890abcdef1234", "ghp_");
    let blocked_mem = store.commit_ops(
        ActorRef::default(),
        Some("personal"),
        vec![OpPayload::MemoryUpsert {
            id: "mem_sec".into(),
            key: "demo.sec".into(),
            name: "demo-sec".into(),
            title: "Clean title".into(),
            layer: "detailed".into(),
            status: "active".into(),
            is_init: false,
            freshness_profile: "conceptual".into(),
            description: "Clean desc".into(),
            body: "Clean body".into(),
            base_op_id: String::new(),
            causality: None,
            pattern_key: String::new(),
            component: String::new(),
            kind: String::new(),
            stage: String::new(),
            actionability: String::new(),
            recurrence_count: 1,
            last_updated_at: "2026-02-12T10:00:00Z".into(),
            last_confirmed_at: None,
            verification_status: "verified".into(),
            provenance: json!({"leaked": secret}),
        }],
    );
    assert!(blocked_mem.is_err());

    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::RecallTraceUpsert {
                trace_id: "trc_mask".into(),
                session_id: None,
                question: format!("lookup {}", secret),
                step: Some(json!({"query": secret})),
                outcome: Some("pending".into()),
                notes: Some(format!("note {}", secret)),
                missing_target: None,
                timestamp: "2026-02-12T10:00:00Z".into(),
            }],
        )
        .unwrap();
    let trc = store.list_recall_traces(10).unwrap().into_iter().find(|t| t.trace_id == "trc_mask").unwrap();
    assert!(!trc.question.contains(&secret));
    assert!(trc.question.contains("[REDACTED:"));

    // 5. Vault import guards frontmatter provenance, tags, aliases, related_files, related_symbols
    let vault_dir = tempdir().unwrap();
    let note_md = format!(
        "---\nkey: demo.vault.sec\ntitle: Vault Note\ntags:\n  - tag-{0}\naliases:\n  - alias-{0}\nrelated_files:\n  - src/{0}.rs\nrelated_symbols:\n  - sym_{0}\nprovenance:\n  token: {0}\n---\nClean body\n",
        secret
    );
    fs::write(vault_dir.path().join("demo.md"), note_md).unwrap();
    let mut import_opts = kernel_core::vault::VaultImportOptions::default();
    import_opts.fail_on_secret = true;
    let import_err = kernel_store::import_vault(
        &store,
        vault_dir.path(),
        &import_opts,
        ActorRef::default(),
    );
    assert!(import_err.is_err());
}
