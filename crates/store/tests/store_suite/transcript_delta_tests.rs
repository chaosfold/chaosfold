use kernel_core::hlc::Hlc;
use kernel_core::ops::{ActorRef, OpEnvelope, OpPayload};
use kernel_store::apply::{
    apply_ops_batch_in_tx_with_store, reindex_transcript_turn_fts,
};
use kernel_store::schema::configure_and_init;
use kernel_core::config::SignalCuesConfig;
use kernel_store::transcript_parser::{
    inspect_transcript_dialogue_delta,
    inspect_transcript_dialogue_delta_with_cues, measure_transcript_dialogue_delta, tag_turn_signals,
};
use kernel_store::Store;
use rusqlite::Connection;
use serde_json::json;
use std::fs::{self, OpenOptions};
use std::io::Write;
use tempfile::tempdir;


#[test]
fn apply_transcript_corrupt_hash_and_missing_turn_fts_branches() {
    let dir = tempdir().unwrap();
    let blob_rel = "blobs/transcripts/s1/000001-corrupt.jsonl.zst";
    let blob_abs = dir.path().join(blob_rel);
    fs::create_dir_all(blob_abs.parent().unwrap()).unwrap();
    fs::write(&blob_abs, b"tampered-bytes").unwrap();

    let mut conn = Connection::open_in_memory().unwrap();
    configure_and_init(&conn).unwrap();

    // Missing turn in reindex_transcript_turn_fts -> Ok(())
    {
        let tx = conn.transaction().unwrap();
        reindex_transcript_turn_fts(&tx, "trn_nonexistent").unwrap();
        tx.commit().unwrap();
    }

    // Apply chunk without store_dir (None), and on a purged session, and with missing blob
    let no_blob_env = OpEnvelope {
        op_id: "op_noblob_chunk".into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        replica_id: "r1".into(),
        hlc: Hlc {
            physical_ms: 999,
            logical: 0,
            replica_id: "r1".into(),
        },
        actor: ActorRef::default(),
        scope_id: "default".into(),
        payload: OpPayload::TranscriptChunkRecorded {
            chunk_id: "tchk_missing".into(),
            session_id: "s_missing".into(),
            host: "generic".into(),
            workstream_id: None,
            cwd: "/".into(),
            repo_root: "/".into(),
            blob_rel_path: "blobs/transcripts/s_missing/does-not-exist.jsonl.zst".into(),
            blake3_hash: "0000".into(),
            start_turn_index: 0,
            end_turn_index: 0,
            turn_count: 1,
            user_turn_count: 1,
            signal_count: 0,
            user_turn_bitmap: String::new(),
            signal_turn_bitmap: String::new(),
            first_ts: "2026-01-17T00:00:00Z".into(),
            last_ts: "2026-01-17T00:00:00Z".into(),
            timestamp: "2026-01-17T00:00:00Z".into(),
        },
    };
    let purge_then_chunk = vec![
        OpEnvelope {
            op_id: "op_purge_first".into(),
            schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
            replica_id: "r1".into(),
            hlc: Hlc {
                physical_ms: 998,
                logical: 0,
                replica_id: "r1".into(),
            },
            actor: ActorRef::default(),
            scope_id: "default".into(),
            payload: OpPayload::TranscriptSessionPurged {
                session_id: "s_purged_pre".into(),
                timestamp: "2026-01-17T00:00:00Z".into(),
            },
        },
        OpEnvelope {
            op_id: "op_chunk_after_purge".into(),
            schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
            replica_id: "r1".into(),
            hlc: Hlc {
                physical_ms: 998,
                logical: 1,
                replica_id: "r1".into(),
            },
            actor: ActorRef::default(),
            scope_id: "default".into(),
            payload: OpPayload::TranscriptChunkRecorded {
                chunk_id: "tchk_after_purge".into(),
                session_id: "s_purged_pre".into(),
                host: "generic".into(),
                workstream_id: None,
                cwd: "/".into(),
                repo_root: "/".into(),
                blob_rel_path: blob_rel.into(),
                blake3_hash: "0000".into(),
                start_turn_index: 0,
                end_turn_index: 0,
                turn_count: 1,
                user_turn_count: 1,
                signal_count: 0,
                user_turn_bitmap: String::new(),
                signal_turn_bitmap: String::new(),
                first_ts: "2026-01-17T00:00:00Z".into(),
                last_ts: "2026-01-17T00:00:00Z".into(),
                timestamp: "2026-01-17T00:00:00Z".into(),
            },
        },
    ];
    {
        let tx = conn.transaction().unwrap();
        apply_ops_batch_in_tx_with_store(&tx, &[no_blob_env.clone()], None).unwrap();
        let mut no_blob_2 = no_blob_env;
        no_blob_2.op_id = "op_noblob_chunk_2".into();
        apply_ops_batch_in_tx_with_store(&tx, &[no_blob_2], Some(dir.path())).unwrap();
        apply_ops_batch_in_tx_with_store(&tx, &purge_then_chunk, Some(dir.path())).unwrap();
        tx.commit().unwrap();
    }

    // Corrupt BLAKE3 hash returns Err
    let bad_env = OpEnvelope {
        op_id: "op_bad_chunk".into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        replica_id: "r1".into(),
        hlc: Hlc {
            physical_ms: 1000,
            logical: 0,
            replica_id: "r1".into(),
        },
        actor: ActorRef::default(),
        scope_id: "default".into(),
        payload: OpPayload::TranscriptChunkRecorded {
            chunk_id: "tchk_bad".into(),
            session_id: "s_bad".into(),
            host: "generic".into(),
            workstream_id: None,
            cwd: "/".into(),
            repo_root: "/".into(),
            blob_rel_path: blob_rel.into(),
            blake3_hash: "0000000000000000000000000000000000000000000000000000000000000000".into(),
            start_turn_index: 0,
            end_turn_index: 0,
            turn_count: 1,
            user_turn_count: 1,
            signal_count: 0,
            user_turn_bitmap: String::new(),
            signal_turn_bitmap: String::new(),
            first_ts: "2026-01-17T00:00:00Z".into(),
            last_ts: "2026-01-17T00:00:00Z".into(),
            timestamp: "2026-01-17T00:00:00Z".into(),
        },
    };
    let tx = conn.transaction().unwrap();
    let err = apply_ops_batch_in_tx_with_store(&tx, &[bad_env], Some(dir.path()));
    assert!(err.is_err());
    assert!(err.unwrap_err().to_string().contains("corrupt transcript chunk"));
    drop(tx);

    // Purging a session during replay removes ONLY its owned chunk blobs and deletes the dir when empty
    let purge_dir = dir.path().join("blobs/transcripts/s_disk_purge");
    fs::create_dir_all(&purge_dir).unwrap();
    fs::write(purge_dir.join("000001-abc.jsonl.zst"), b"stale").unwrap();
    conn.execute(
        "INSERT INTO transcript_chunks(chunk_id, session_id, blob_rel_path, blake3_hash, start_turn_index, end_turn_index, turn_count, indexed_local, created_at)
         VALUES ('chk_disk_purge', 's_disk_purge', 'blobs/transcripts/s_disk_purge/000001-abc.jsonl.zst', 'h', 0, 0, 1, 1, '2026-01-17T00:00:00Z')",
        [],
    )
    .unwrap();
    let purge_env = OpEnvelope {
        op_id: "op_purge_disk".into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        replica_id: "r1".into(),
        hlc: Hlc {
            physical_ms: 1001,
            logical: 0,
            replica_id: "r1".into(),
        },
        actor: ActorRef::default(),
        scope_id: "default".into(),
        payload: OpPayload::TranscriptSessionPurged {
            session_id: "s_disk_purge".into(),
            timestamp: "2026-01-17T00:00:00Z".into(),
        },
    };
    {
        let tx = conn.transaction().unwrap();
        let purge_plan =
            apply_ops_batch_in_tx_with_store(&tx, &[purge_env], Some(dir.path())).unwrap();
        tx.commit().unwrap();
        assert!(purge_dir.exists());
        purge_plan.execute();
    }
    assert!(!purge_dir.exists());

    // Store::local_indexed_turn_stats returns (0, -1) for remote-only sessions and (n, max_idx) for local
    let store_dir = tempdir().unwrap();
    let store = Store::open(store_dir.path()).unwrap();
    assert_eq!(store.local_indexed_turn_stats("remote_only").unwrap(), (0, -1));
    let log_file = store_dir.path().join("local_ses.jsonl");
    fs::write(
        &log_file,
        format!(
            "{}\n{}\n",
            json!({"role": "user", "content": "remember this rule"}),
            json!({"role": "assistant", "content": "understood"})
        ),
    )
    .unwrap();
    let rep = store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &log_file, host_hint: "generic", session_id_override: Some("ses_local"), workstream_id: None, cwd: "/", repo_root: "/", actor: ActorRef::default() })
        .unwrap();
    assert_eq!(rep.new_turns, 2);
    assert_eq!(store.local_indexed_turn_stats("ses_local").unwrap(), (2, 1));
}

#[test]
fn measure_transcript_dialogue_delta_handles_missing_unchanged_truncated_partial_and_appended() {
    let dir = tempdir().unwrap();
    let missing = dir.path().join("does_not_exist.jsonl");
    assert_eq!(measure_transcript_dialogue_delta(&missing, 42), (0, 42));

    // Partial line without trailing newline -> 0 chars, offset unchanged
    let path = dir.path().join("chat.jsonl");
    fs::write(&path, r#"{"role":"user","content":"incomplete"}"#).unwrap();
    assert_eq!(measure_transcript_dialogue_delta(&path, 0), (0, 0));

    // Two complete dialogue turns
    let line1 = format!(
        "{}\n",
        json!({"role": "user", "content": "Hello Chaosfold!"})
    );
    let line2 = format!(
        "{}\n",
        json!({"role": "assistant", "content": "Ready to assist."})
    );
    fs::write(&path, format!("{}{}", line1, line2)).unwrap();
    let expected_chars = ("Hello Chaosfold!".chars().count() + "Ready to assist.".chars().count()) as i64;
    let file_len = fs::metadata(&path).unwrap().len() as i64;
    let (delta1, off1) = measure_transcript_dialogue_delta(&path, 0);
    assert_eq!(delta1, expected_chars);
    assert_eq!(off1, file_len);

    // Unchanged offset -> (0, file_len)
    assert_eq!(measure_transcript_dialogue_delta(&path, off1), (0, file_len));

    // Appending a 3rd turn measures ONLY the newly appended chars
    let line3 = format!(
        "{}\n",
        json!({"role": "user", "content": "Deep strategic discussion turn three."})
    );
    {
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(line3.as_bytes()).unwrap();
    }
    let file_len2 = fs::metadata(&path).unwrap().len() as i64;
    let (delta2, off2) = measure_transcript_dialogue_delta(&path, off1);
    assert_eq!(delta2, "Deep strategic discussion turn three.".chars().count() as i64);
    assert_eq!(off2, file_len2);

    // Negative offset or offset > file_len (rotated/truncated) re-reads from 0
    let total_chars = expected_chars + delta2;
    assert_eq!(measure_transcript_dialogue_delta(&path, -10), (total_chars, file_len2));
    assert_eq!(
        measure_transcript_dialogue_delta(&path, file_len2 + 999),
        (total_chars, file_len2)
    );

    // Self-retraction tagging & delta inspection: assistant-only trailing reply does NOT fire,
    // whereas user prompt + assistant explicit self_retraction DOES fire!
    assert!(tag_turn_signals("assistant", "I retract my earlier recommendation.")
        .contains(&"self_retraction".to_string()));
    assert!(!tag_turn_signals("assistant", "Confirmed: the earlier design holds.").contains(&"self_retraction".to_string()));

    let trailing_asst_only = format!(
        "{}\n",
        json!({"role": "assistant", "content": "I retract my earlier draft; already persisted via memory upsert."})
    );
    {
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(trailing_asst_only.as_bytes()).unwrap();
    }
    let (_, off3, retracted_same_turn) = inspect_transcript_dialogue_delta(&path, off2);
    assert!(!retracted_same_turn);

    let full_reversal_turn = format!(
        "{}\n{}\n",
        json!({"role": "user", "content": "Isn't short polling too expensive for live state sync?"}),
        json!({"role": "assistant", "content": "Good catch — correcting my earlier advice, switch to SSE push."})
    );
    {
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(full_reversal_turn.as_bytes()).unwrap();
    }
    let (_, off4, retracted_unpersisted) = inspect_transcript_dialogue_delta(&path, off3);
    assert!(retracted_unpersisted);

    // Custom multilingual retraction cue via SignalCuesConfig
    let custom_retract_turn = format!(
        "{}\n{}\n",
        json!({"role": "user", "content": "Should we reconsider the polling interval?"}),
        json!({"role": "assistant", "content": "Je retire mon avis précédent sur le polling."})
    );
    {
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(custom_retract_turn.as_bytes()).unwrap();
    }
    let custom_cfg = SignalCuesConfig {
        retraction: vec!["je retire mon avis".into()],
        ..Default::default()
    };
    let (_, _, custom_retracted) =
        inspect_transcript_dialogue_delta_with_cues(&path, off4, Some(&custom_cfg));
    assert!(custom_retracted);
}
