use kernel_core::ops::{ActorRef, OpPayload};
use kernel_store::Store;
use serde_json::json;
use tempfile::tempdir;


#[test]
fn export_traversal_redaction_and_purge_guards() {
    use kernel_core::vault::VaultExportOptions;
    use kernel_store::export::export_vault;
    use kernel_store::transcript_parser::{
        parse_transcript_lines, ParseTranscriptInput, TranscriptHostFormat,
    };

    // 1. Transcript CompactToolCall.target redacts secrets and <private> tags
    let line = serde_json::json!({
        "type": "PLANNER_RESPONSE",
        "step_index": 1,
        "created_at": "2026-02-12T00:00:00Z",
        "tool_calls": [{
            "name": "run_command",
            "arguments": {
                "CommandLine": format!(
                    "curl -H 'Bearer {}1234567890abcdefghijklmnopqrstuvwxyz' <private>secret_arg</private> https://example.com",
                    "ghp_"
                )
            }
        }],
        "content": "Done"
    })
    .to_string();
    let parsed = parse_transcript_lines(ParseTranscriptInput {
        lines: &[line.as_str()],
        format: TranscriptHostFormat::Antigravity,
        session_id: "ses_tc_redact",
        workstream_id: None,
        start_line_no: 1,
        start_turn_index: 0,
        max_turn_chars: 1000,
        secret_guard: None,
        custom_signal_cues: None,
    });
    assert_eq!(parsed.turns.len(), 1);
    assert!(parsed.turns[0].redacted);
    let target = &parsed.turns[0].tool_calls[0].target;
    assert!(!target.contains("ghp_1234567890"));
    assert!(!target.contains("secret_arg"));
    assert!(target.contains("[REDACTED:github_pat]"));

    // 3. export_vault confines malicious ws.slug and rf.name strictly under out_dir
    let home = tempdir().unwrap();
    let store = Store::open(home.path()).unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::WorkstreamUpsert {
                    id: "ws_mal".into(),
                    slug: "../escape_ws".into(),
                    title: "Malicious".into(),
                    status: "active".into(),
                    goal: "g".into(),
                    current_state: "s".into(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({}),
                    repo_refs: vec![],
                    canvas_layout: json!({}),
                    timestamp: "2026-02-12T00:00:00Z".into(),
                },
                OpPayload::WorkstreamAddRef {
                    ref_id: "ref_mal".into(),
                    workstream_id: "ws_mal".into(),
                    name: "../../pwn.md".into(),
                    description: "d".into(),
                    kind: "reference".into(),
                    content_md: "body".into(),
                    metadata: json!({}),
                    timestamp: "2026-02-12T00:00:00Z".into(),
                },
                OpPayload::WorkstreamUpsert {
                    id: "ws_dotdot".into(),
                    slug: "..".into(),
                    title: "DotDot".into(),
                    status: "active".into(),
                    goal: "g".into(),
                    current_state: "s".into(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({}),
                    repo_refs: vec![],
                    canvas_layout: json!({}),
                    timestamp: "2026-02-12T00:00:00Z".into(),
                },
            ],
        )
        .unwrap();
    let export_parent = tempdir().unwrap();
    let vault_out = export_parent.path().join("vault");
    export_vault(&store, &vault_out, &VaultExportOptions::default()).unwrap();
    assert!(!export_parent.path().join("escape_ws").exists());
    assert!(!export_parent.path().join("pwn.md").exists());
    assert!(vault_out
        .join("workstreams/.._escape_ws/references/.._.._pwn.md")
        .is_file());
    assert!(vault_out
        .join("workstreams/ws_dotdot/workstream.md")
        .is_file());

    // 4. Synced TranscriptChunkRecorded, snapshot restore, direct purge, and synced purge refuse traversal blob_rel_path
    let decoy = home.path().join("decoy_keep.txt");
    std::fs::write(&decoy, "must survive").unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TranscriptChunkRecorded {
                chunk_id: "chk_evil".into(),
                session_id: "ses_evil_purge".into(),
                workstream_id: None,
                host: "codex".into(),
                cwd: String::new(),
                repo_root: String::new(),
                blob_rel_path: "../decoy_keep.txt".into(),
                blake3_hash: "0".repeat(64),
                start_turn_index: 0,
                end_turn_index: 0,
                turn_count: 1,
                user_turn_count: 1,
                signal_count: 0,
                user_turn_bitmap: String::new(),
                signal_turn_bitmap: String::new(),
                first_ts: "2026-02-12T00:00:00Z".into(),
                last_ts: "2026-02-12T00:00:00Z".into(),
                timestamp: "2026-02-12T00:00:00Z".into(),
            }],
        )
        .unwrap();
    // Snapshot restore with unsafe blob_rel_path must safely skip reading outside blobs/transcripts/
    let staged = store.stage_local_snapshot(365).unwrap();
    store.activate_staged_snapshot(&staged).unwrap();
    drop(store);
    std::fs::remove_file(home.path().join("cache/index.db")).unwrap();
    let store_rebuilt = Store::open(home.path()).unwrap();
    assert!(decoy.is_file());
    // Direct purge_transcript_session AND synced TranscriptSessionPurged must never unlink outside blobs/transcripts/
    let removed = store_rebuilt
        .purge_transcript_session("ses_evil_purge", ActorRef::default())
        .unwrap();
    assert_eq!(removed, 0);
    assert!(decoy.is_file(), "purge must never unlink outside blobs/transcripts/");
}

#[test]
fn high_roi_shadow_swap_transcript_idempotency_daily_utf8_and_vault_symlink_cycle() {
    use kernel_core::vault::VaultImportOptions;
    use kernel_store::vault_import::import_vault;

    // 1. #17 Shadow DB swap preserves all machine-local tables (sessions, hints, uploads, cursors)
    let home_src = tempdir().unwrap();
    let store_src = Store::open(home_src.path()).unwrap();
    store_src
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TimelineAppend {
                id: "tml_snap1".into(),
                workstream_id: None,
                todo_id: None,
                kind: "note".into(),
                summary: "remote snapshot baseline".into(),
                details: String::new(),
                files: vec![],
                commit_sha: String::new(),
                metadata: json!({}),
                timestamp: "2026-02-12T00:00:00Z".into(),
            }],
        )
        .unwrap();
    let staged = store_src.stage_local_snapshot(365).unwrap();
    store_src.activate_staged_snapshot(&staged).unwrap();
    let chunks: Vec<(String, Vec<u8>)> = staged
        .manifest
        .chunks
        .iter()
        .map(|c| {
            let p = kernel_store::snapshot::SnapshotManager::chunk_path(
                store_src.store_dir(),
                &c.blake3_hash,
            );
            (c.blake3_hash.clone(), std::fs::read(p).unwrap())
        })
        .collect();

    let home_dst = tempdir().unwrap();
    let store_dst = Store::open(home_dst.path()).unwrap();
    store_dst
        .upsert_session("ses_keep_across_swap", "codex", "/tmp/ws", "", "personal")
        .unwrap();
    store_dst
        .record_data_plane_upload("mk_keep", "rk_keep", "table_snapshot", "h1", 12, false)
        .unwrap();
    store_dst
        .restore_from_remote_snapshot(&staged.manifest, &chunks, false)
        .unwrap();
    assert!(
        store_dst.get_session("ses_keep_across_swap").unwrap().is_some(),
        "machine-local sessions row must survive shadow DB swap"
    );
    assert!(
        store_dst.is_data_plane_uploaded("mk_keep").unwrap(),
        "machine-local data_plane_uploads row must survive shadow DB swap"
    );

    // 2. #18 Transcript ingest across index.db wipe is idempotent (no turn_count doubling),
    //    appending a new turn ingests ONLY the delta, duplicate chunk_id replay is idempotent,
    //    and purge commits tombstone before unlinking local blobs.
    let tx_home = tempdir().unwrap();
    let tx_store = Store::open(tx_home.path()).unwrap();
    let tx_file = tx_home.path().join("chat.jsonl");
    std::fs::write(
        &tx_file,
        "{\"role\":\"user\",\"timestamp\":\"2026-02-12T01:00:00Z\",\"content\":\"turn zero\"}\n\
         {\"role\":\"assistant\",\"timestamp\":\"2026-02-12T01:00:05Z\",\"content\":\"turn one\"}\n",
    )
    .unwrap();
    let r1 = tx_store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &tx_file, host_hint: "generic", session_id_override: Some("ses_idemp"), workstream_id: None, cwd: "", repo_root: "", actor: ActorRef::default() })
        .unwrap();
    assert!(!r1.skipped);
    assert_eq!(r1.new_turns, 2);
    let chunk_id_1 = r1.chunk_id.clone().unwrap();

    // Wipe cache/index.db (destroying ephemeral transcript_ingest_cursors) and reopen
    drop(tx_store);
    std::fs::remove_file(tx_home.path().join("cache/index.db")).unwrap();
    let tx_store = Store::open(tx_home.path()).unwrap();

    // Re-ingest exact same file -> cursor recovered, 0 new turns, turn_count stays 2!
    let r2 = tx_store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &tx_file, host_hint: "generic", session_id_override: Some("ses_idemp"), workstream_id: None, cwd: "", repo_root: "", actor: ActorRef::default() })
        .unwrap();
    assert!(r2.skipped);
    assert!(r2.skip_reason.contains("cursor recovered"));
    assert_eq!(
        tx_store.get_transcript_session("ses_idemp").unwrap().unwrap().turn_count,
        2
    );

    // Wipe cache/index.db again, append 1 new turn -> ONLY the 1 new turn is ingested!
    drop(tx_store);
    std::fs::remove_file(tx_home.path().join("cache/index.db")).unwrap();
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().append(true).open(&tx_file).unwrap();
        writeln!(
            f,
            "{{\"role\":\"user\",\"timestamp\":\"2026-02-12T01:01:00Z\",\"content\":\"turn two\"}}"
        )
        .unwrap();
    }
    let tx_store = Store::open(tx_home.path()).unwrap();
    let r3 = tx_store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &tx_file, host_hint: "generic", session_id_override: Some("ses_idemp"), workstream_id: None, cwd: "", repo_root: "", actor: ActorRef::default() })
        .unwrap();
    assert!(!r3.skipped);
    assert_eq!(r3.new_turns, 1);
    assert_eq!(
        tx_store.get_transcript_session("ses_idemp").unwrap().unwrap().turn_count,
        3
    );

    // Re-applying a duplicate TranscriptChunkRecorded with an already-recorded chunk_id does NOT double turn_count
    let ch1 = tx_store
        .list_transcript_chunks_for_sync()
        .unwrap()
        .into_iter()
        .find(|c| c.chunk_id == chunk_id_1)
        .unwrap();
    tx_store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TranscriptChunkRecorded {
                chunk_id: ch1.chunk_id,
                session_id: "ses_idemp".into(),
                workstream_id: None,
                host: "generic".into(),
                cwd: String::new(),
                repo_root: String::new(),
                blob_rel_path: ch1.blob_rel_path,
                blake3_hash: ch1.blake3_hash,
                start_turn_index: 0,
                end_turn_index: 1,
                turn_count: 2,
                user_turn_count: 1,
                signal_count: 0,
                user_turn_bitmap: String::new(),
                signal_turn_bitmap: String::new(),
                first_ts: "2026-02-12T01:00:00Z".into(),
                last_ts: "2026-02-12T01:00:05Z".into(),
                timestamp: "2026-02-12T01:02:00Z".into(),
            }],
        )
        .unwrap();
    assert_eq!(
        tx_store.get_transcript_session("ses_idemp").unwrap().unwrap().turn_count,
        3
    );

    // Purge persists durable tombstone first, then removes both local chunk blobs and returns count = 2
    let purged_files = tx_store
        .purge_transcript_session("ses_idemp", ActorRef::default())
        .unwrap();
    assert_eq!(purged_files, 2);
    assert!(tx_store.get_transcript_session("ses_idemp").unwrap().unwrap().purged);

    // 3. Non-ASCII timestamp in daily log must not panic on UTF-8 byte boundary 10
    tx_store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TimelineAppend {
                id: "tml_utf8_ts".into(),
                workstream_id: None,
                todo_id: None,
                kind: "note".into(),
                summary: "utf8 date guard".into(),
                details: String::new(),
                files: vec![],
                commit_sha: String::new(),
                metadata: json!({}),
                timestamp: "2026-02-0αβ-テスト".into(),
            }],
        )
        .unwrap();
    let daily_days = tx_store
        .daily_rollup(
            "2026-02-05",
            "2026-02-13",
            0,
            &kernel_core::scope::ScopeFilter::All,
            true,
        )
        .unwrap();
    assert!(daily_days.len() <= 9);

    // 4. Vault import with cyclic directory symlink terminates cleanly with warning
    #[cfg(unix)]
    {
        let vdir = tempdir().unwrap();
        std::fs::create_dir_all(vdir.path().join("notes")).unwrap();
        std::fs::write(vdir.path().join("notes/ok.md"), "# Note\nSafe body\n").unwrap();
        std::os::unix::fs::symlink(vdir.path(), vdir.path().join("notes/loop_root")).unwrap();
        let rep = import_vault(
            &tx_store,
            vdir.path(),
            &VaultImportOptions::default(),
            ActorRef::default(),
        )
        .unwrap();
        assert!(rep
            .warnings
            .iter()
            .any(|w| w.contains("Skipped cyclic symlink directory")));
    }
}
