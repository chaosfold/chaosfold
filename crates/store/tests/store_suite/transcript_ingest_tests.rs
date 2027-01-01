use kernel_core::models::now_utc_rfc3339;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_store::Store;
use serde_json::json;
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use tempfile::tempdir;


#[test]
fn store_transcript_ingest_incremental_dream_purge_and_golden_rebuild() {
    let dir = tempdir().unwrap();

    // Test disabled transcripts config + exclude_paths
    {
        fs::write(
            dir.path().join("config.toml"),
            "[transcripts]\nenabled = false\n",
        )
        .unwrap();
        let store = Store::open(dir.path()).unwrap();
        let dummy = dir.path().join("t.jsonl");
        let rep = store
            .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &dummy, host_hint: "auto", session_id_override: Some("s0"), workstream_id: None, cwd: "/work", repo_root: "/work", actor: ActorRef::default() })
            .unwrap();
        assert!(rep.skipped);
        assert!(rep.skip_reason.contains("disabled"));
        drop(store);

        // Re-enable with exclude_paths
        fs::write(
            dir.path().join("config.toml"),
            "[transcripts]\nenabled = true\nexclude_paths = [\"/secret-repo\"]\n",
        )
        .unwrap();
        let store2 = Store::open(dir.path()).unwrap();
        let rep2 = store2
            .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &dummy, host_hint: "auto", session_id_override: Some("s0"), workstream_id: None, cwd: "/secret-repo/app", repo_root: "/secret-repo", actor: ActorRef::default() })
            .unwrap();
        assert!(rep2.skipped);
        assert!(rep2.skip_reason.contains("excluded"));

        // Missing file -> error
        let err = store2.ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &dummy, host_hint: "auto", session_id_override: None, workstream_id: None, cwd: "/ok", repo_root: "/ok", actor: ActorRef::default() });
        assert!(err.is_err());

        // Reset config to defaults
        fs::remove_file(dir.path().join("config.toml")).unwrap();
    }

    let store = Store::open(dir.path()).unwrap();

    // Exercise set_session_transcript_path (blank ignored, valid updates transcript_path)
    store
        .upsert_session("sess_hook", "codex", "/repo", "/repo", "personal")
        .unwrap();
    store
        .set_session_transcript_path("sess_hook", "   ", true)
        .unwrap();
    store
        .set_session_transcript_path("sess_hook", "/tmp/rollout.jsonl", false)
        .unwrap();
    let sess = store.get_session("sess_hook").unwrap().unwrap();
    assert_eq!(sess.transcript_path, "/tmp/rollout.jsonl");

    // Create a transcript file with an incomplete trailing line (no '\n') first
    let tpath = dir.path().join("rollout-test.jsonl");
    fs::write(&tpath, "{\"role\":\"user\",\"content\":\"partial").unwrap();
    let rep_partial = store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &tpath, host_hint: "generic", session_id_override: None, workstream_id: Some("ws_1"), cwd: "/repo", repo_root: "/repo", actor: ActorRef::default() })
        .unwrap();
    assert!(rep_partial.skipped);
    assert!(rep_partial.skip_reason.contains("newline"));

    // Overwrite with non-dialogue lines -> advances cursor & skips
    fs::write(
        &tpath,
        format!("{}\n", json!({"role": "system", "content": "ignore me"})),
    )
    .unwrap();
    let rep_nodlg = store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &tpath, host_hint: "generic", session_id_override: None, workstream_id: Some("ws_1"), cwd: "/repo", repo_root: "/repo", actor: ActorRef::default() })
        .unwrap();
    assert!(rep_nodlg.skipped);
    assert!(rep_nodlg.skip_reason.contains("no user/assistant"));

    // Same file size -> no new bytes
    let rep_same = store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &tpath, host_hint: "generic", session_id_override: None, workstream_id: Some("ws_1"), cwd: "/repo", repo_root: "/repo", actor: ActorRef::default() })
        .unwrap();
    assert!(rep_same.skipped);
    assert_eq!(rep_same.skip_reason, "no new bytes");

    // Append real dialogue lines -> creates chunk #1
    {
        let mut f = OpenOptions::new().append(true).open(&tpath).unwrap();
        writeln!(
            f,
            "{}",
            json!({"role": "user", "content": "Hard rule: must always maintain 100% test coverage", "timestamp": "2026-01-17T05:00:00Z"})
        )
        .unwrap();
        writeln!(
            f,
            "{}",
            json!({"role": "assistant", "content": "Understood, added to the coverage gate script.", "timestamp": "2026-01-17T05:00:05Z"})
        )
        .unwrap();
    }
    let rep1 = store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &tpath, host_hint: "generic", session_id_override: None, workstream_id: Some("ws_1"), cwd: "/repo", repo_root: "/repo", actor: ActorRef::default() })
        .unwrap();
    assert!(!rep1.skipped);
    assert_eq!(rep1.new_turns, 2);
    assert_eq!(rep1.new_user_turns, 1);
    assert_eq!(rep1.new_signal_turns, 1);
    assert!(rep1.chunk_id.is_some());
    let sid = rep1.session_id.clone();

    // Truncate file smaller than cursor (simulates rotation) and write a fresh line -> resets offset to 0
    fs::write(
        &tpath,
        format!(
            "{}\n",
            json!({"role": "user", "content": "That's wrong, do not modify .gitignore", "timestamp": "2026-01-17T05:05:00Z"})
        ),
    )
    .unwrap();
    let rep2 = store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &tpath, host_hint: "generic", session_id_override: None, workstream_id: Some("ws_1"), cwd: "/repo", repo_root: "/repo", actor: ActorRef::default() })
        .unwrap();
    assert!(!rep2.skipped);
    assert_eq!(rep2.new_turns, 1);

    // Query sessions (both filtered and unfiltered), turns, undreamed turns
    let (all_sessions, all_total) = store
        .list_transcript_sessions(None, None, false, 20, 0)
        .unwrap();
    assert_eq!(all_total, 1);
    assert_eq!(all_sessions.len(), 1);
    let (sessions, total) = store
        .list_transcript_sessions(Some("generic"), Some("ws_1"), true, 20, 0)
        .unwrap();
    assert_eq!(total, 1);
    assert_eq!(sessions[0].session_id, sid);
    assert_eq!(sessions[0].turn_count, 3);
    assert_eq!(sessions[0].user_turn_count, 2);
    assert_eq!(sessions[0].signal_count, 2);
    assert_eq!(sessions[0].dreamed_up_to_turn, -1);

    let got_sess = store.get_transcript_session(&sid).unwrap().unwrap();
    assert_eq!(got_sess.turn_count, 3);

    let turns = store.read_transcript_turns(&sid, 0, 10).unwrap();
    assert_eq!(turns.len(), 3);
    assert_eq!(turns[0].turn_index, 0);
    assert_eq!(turns[2].turn_index, 2);

    let act_ev = store.workstream_activity_evidence("ws_1").unwrap();
    let act_ts_total: usize = act_ev.session_turn_timestamps.values().map(Vec::len).sum();
    assert_eq!(act_ev.session_count, 1);
    assert_eq!(act_ts_total, 3);

    let all_undreamed = store.list_undreamed_turns(false, 50).unwrap();
    assert_eq!(all_undreamed.len(), 3);
    let sig_undreamed = store.list_undreamed_turns(true, 50).unwrap();
    assert_eq!(sig_undreamed.len(), 2);

    // Dream run lifecycle: running lease -> completed (advances watermark!)
    let run_id = "drm_test_1".to_string();
    let now = now_utc_rfc3339();
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::DreamRunUpsert {
                run_id: run_id.clone(),
                mode: "host_mcp".into(),
                status: "running".into(),
                executor: "antigravity".into(),
                lease_expires_at: "2099-01-01T00:00:00Z".into(),
                sessions_covered: vec![sid.clone()],
                session_watermarks: BTreeMap::new(),
                turns_scanned: 3,
                proposals_created: 0,
                notes: "in progress".into(),
                started_at: now.clone(),
                completed_at: None,
            }],
        )
        .unwrap();
    assert!(store
        .get_active_dream_lease("2026-01-01T00:00:00Z")
        .unwrap()
        .is_some());
    assert!(store.get_dream_run(&run_id).unwrap().is_some());
    assert_eq!(store.list_dream_runs(10).unwrap().len(), 1);

    let mut wm = BTreeMap::new();
    wm.insert(sid.clone(), 2i64);
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::DreamRunUpsert {
                run_id: run_id.clone(),
                mode: "host_mcp".into(),
                status: "completed".into(),
                executor: "antigravity".into(),
                lease_expires_at: "".into(),
                sessions_covered: vec![sid.clone()],
                session_watermarks: wm,
                turns_scanned: 3,
                proposals_created: 1,
                notes: "done".into(),
                started_at: now.clone(),
                completed_at: Some(now.clone()),
            }],
        )
        .unwrap();
    assert!(store
        .get_active_dream_lease("2026-01-01T00:00:00Z")
        .unwrap()
        .is_none());
    let updated_sess = store.get_transcript_session(&sid).unwrap().unwrap();
    assert_eq!(updated_sess.dreamed_up_to_turn, 2);
    assert!(store.list_undreamed_turns(false, 50).unwrap().is_empty());

    // Golden Invariant verification + cache wipe & lossless rebuild (including transcript_turns!)
    let doc = store.doctor_verify().unwrap();
    assert!(doc.ok, "mismatches: {:?}", doc.count_mismatches);
    assert_eq!(doc.live_counts.get("transcript_turns"), Some(&3));
    assert_eq!(doc.live_counts.get("dream_runs"), Some(&1));

    drop(store);
    fs::remove_dir_all(dir.path().join("cache")).unwrap();
    let reopened = Store::open(dir.path()).unwrap();
    assert_eq!(reopened.read_transcript_turns(&sid, 0, 10).unwrap().len(), 3);
    assert_eq!(
        reopened
            .get_transcript_session(&sid)
            .unwrap()
            .unwrap()
            .dreamed_up_to_turn,
        2
    );

    // Durable Control Plane `transcript_remote_objects` survives snapshot + index.db wipe rebuild!
    // Missing or invalid state / empty destination MUST fail closed in v2.
    let chunks_before = reopened.list_transcript_chunks_for_sync().unwrap();
    let first_chk = &chunks_before[0];
    let safe_sid = kernel_store::store::sanitize_session_dir_name(&sid);
    let rk_enc = format!("transcripts/{}/chk0.jsonl.zst.enc", safe_sid);
    assert!(reopened
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::TranscriptRemoteObjectRecorded {
                session_id: sid.clone(),
                chunk_id: first_chk.chunk_id.clone(),
                destination_id: "dest1234".into(),
                remote_key: rk_enc.clone(),
                blake3_hash: first_chk.blake3_hash.clone(),
                encrypted: true,
                state: None,
                key_fingerprint: None,
                timestamp: "2026-02-08T10:00:00Z".into(),
            }],
        )
        .is_err());
    assert!(reopened
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::TranscriptRemoteObjectRecorded {
                session_id: sid.clone(),
                chunk_id: first_chk.chunk_id.clone(),
                destination_id: "".into(),
                remote_key: rk_enc.clone(),
                blake3_hash: first_chk.blake3_hash.clone(),
                encrypted: true,
                state: Some(kernel_store::apply::TX_OBJ_STATE_UPLOADED.into()),
                key_fingerprint: None,
                timestamp: "2026-02-08T10:00:00Z".into(),
            }],
        )
        .is_err());
    assert!(reopened
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::TranscriptRemoteObjectDeleted {
                destination_id: "dest1234".into(),
                remote_key: rk_enc.clone(),
                state: Some("bogus_state".into()),
                timestamp: "2026-02-08T10:00:00Z".into(),
            }],
        )
        .is_err());
    reopened
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::TranscriptRemoteObjectRecorded {
                session_id: sid.clone(),
                chunk_id: first_chk.chunk_id.clone(),
                destination_id: "dest1234".into(),
                remote_key: rk_enc.clone(),
                blake3_hash: first_chk.blake3_hash.clone(),
                encrypted: true,
                state: Some(kernel_store::apply::TX_OBJ_STATE_UPLOADED.into()),
                key_fingerprint: Some("0123456789abcdef".into()),
                timestamp: "2026-02-08T10:00:00Z".into(),
            }],
        )
        .unwrap();
    let staged_snap = reopened.stage_local_snapshot(90).unwrap();
    reopened.activate_staged_snapshot(&staged_snap).unwrap();
    let doc_ok = reopened.doctor_verify().unwrap();
    assert!(doc_ok.ok, "doctor_verify failed: {:?}", doc_ok);
    drop(reopened);
    let idx_dir = dir.path().join("cache");
    for entry in fs::read_dir(&idx_dir).unwrap().flatten() {
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with("index.db")
        {
            let _ = fs::remove_file(entry.path());
        }
    }
    let reopened = Store::open(dir.path()).unwrap();
    let durable_after_rebuild = reopened.list_transcript_remote_objects(&sid).unwrap();
    assert_eq!(durable_after_rebuild.len(), 1);
    assert_eq!(durable_after_rebuild[0].destination_id, "dest1234");
    assert_eq!(durable_after_rebuild[0].remote_key, rk_enc);
    assert!(durable_after_rebuild[0].encrypted);

    // Purge session -> deletes blobs, FTS, turns, chunks, marks purged=1;
    // durable remote object remains tracked until TranscriptRemoteObjectDeleted is committed!
    let removed = reopened
        .purge_transcript_session(&sid, ActorRef::default())
        .unwrap();
    assert_eq!(removed, 2);
    assert_eq!(
        reopened.list_transcript_remote_objects(&sid).unwrap().len(),
        1
    );
    reopened
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::TranscriptRemoteObjectDeleted {
                destination_id: "dest1234".into(),
                remote_key: rk_enc.clone(),
                state: Some(kernel_store::apply::TX_OBJ_STATE_DELETE_CONFIRMED.into()),
                timestamp: "2026-02-08T10:01:00Z".into(),
            }],
        )
        .unwrap();
    assert!(reopened
        .list_transcript_remote_objects(&sid)
        .unwrap()
        .is_empty());

    // Paired raw session IDs (`ses_pair_a_b` vs `ses_pair_a:b`) share sanitized directory `ses_pair_a_b`;
    // purging one must NEVER delete the other's local blob (live or on OpLog replay)!
    let pair_file_under = dir.path().join("pair_under.jsonl");
    let pair_file_colon = dir.path().join("pair_colon.jsonl");
    fs::write(
        &pair_file_under,
        "{\"role\":\"user\",\"timestamp\":\"2026-01-17T09:00:00Z\",\"content\":\"paired under payload\"}\n",
    )
    .unwrap();
    fs::write(
        &pair_file_colon,
        "{\"role\":\"user\",\"timestamp\":\"2026-01-17T09:01:00Z\",\"content\":\"paired colon payload\"}\n",
    )
    .unwrap();
    reopened
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &pair_file_under, host_hint: "generic", session_id_override: Some("ses_pair_a_b"), workstream_id: None, cwd: "/repo", repo_root: "/repo", actor: ActorRef::default() })
        .unwrap();
    reopened
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &pair_file_colon, host_hint: "generic", session_id_override: Some("ses_pair_a:b"), workstream_id: None, cwd: "/repo", repo_root: "/repo", actor: ActorRef::default() })
        .unwrap();
    let pair_chunks = reopened.list_transcript_chunks_for_sync().unwrap();
    let colon_blob_rel = pair_chunks
        .iter()
        .find(|c| c.session_id == "ses_pair_a:b")
        .unwrap()
        .blob_rel_path
        .clone();
    assert_eq!(
        reopened
            .purge_transcript_session("ses_pair_a_b", ActorRef::default())
            .unwrap(),
        1
    );
    assert!(
        reopened.data_store_dir().join(&colon_blob_rel).is_file(),
        "purging ses_pair_a_b must keep ses_pair_a:b local blob intact"
    );
    assert_eq!(
        reopened
            .read_transcript_turns("ses_pair_a:b", 0, 10)
            .unwrap()
            .len(),
        1
    );
    // Purging the remaining sibling removes the last blob and deletes the now-empty shared dir!
    assert_eq!(
        reopened
            .purge_transcript_session("ses_pair_a:b", ActorRef::default())
            .unwrap(),
        1
    );
    assert!(!reopened
        .data_store_dir()
        .join("blobs/transcripts/ses_pair_a_b")
        .exists());
    // Purging again when blobs and session dir are already gone -> 0 removed
    let removed_again = reopened
        .purge_transcript_session(&sid, ActorRef::default())
        .unwrap();
    assert_eq!(removed_again, 0);
    // Re-ingesting a purged session MUST skip without re-creating chunks or turns!
    let reingest_after_purge = reopened
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &tpath, host_hint: "antigravity", session_id_override: Some(&sid), workstream_id: None, cwd: "/repo", repo_root: "/repo", actor: ActorRef::default() })
        .unwrap();
    assert!(reingest_after_purge.skipped);
    assert_eq!(reingest_after_purge.skip_reason, "session was purged");
    assert!(reopened.read_transcript_turns(&sid, 0, 10).unwrap().is_empty());
    assert!(reopened
        .get_transcript_session(&sid)
        .unwrap()
        .unwrap()
        .purged);
    let doc2 = reopened.doctor_verify().unwrap();
    assert!(doc2.ok, "post-purge mismatches: {:?}", doc2.count_mismatches);
    assert_eq!(doc2.live_counts.get("transcript_turns"), Some(&0));

    // Cover sanitize_session_dir_name fallback ("..." -> "session", invalid chars -> '_')
    let dot_file = dir.path().join("special.jsonl");
    fs::write(
        &dot_file,
        format!("{}\n", json!({"role": "user", "content": "hello world"})),
    )
    .unwrap();
    let rep_dots = reopened
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &dot_file, host_hint: "generic", session_id_override: Some("..."), workstream_id: None, cwd: "/repo", repo_root: "/repo", actor: ActorRef::default() })
        .unwrap();
    assert_eq!(rep_dots.session_id, "...");
    assert_eq!(rep_dots.new_turns, 1);
    let slash_file = dir.path().join("special2.jsonl");
    fs::write(
        &slash_file,
        format!("{}\n", json!({"role": "user", "content": "hello again"})),
    )
    .unwrap();
    let rep_slash = reopened
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &slash_file, host_hint: "generic", session_id_override: Some("a/b:c"), workstream_id: None, cwd: "/repo", repo_root: "/repo", actor: ActorRef::default() })
        .unwrap();
    assert_eq!(rep_slash.session_id, "a/b:c");
    assert_eq!(rep_slash.new_turns, 1);
    // Remove the blob manually before purge to also cover `!full.exists()` branch in purge
    let slash_blob_dir = dir.path().join("store/blobs/transcripts/a_b_c");
    for entry in fs::read_dir(&slash_blob_dir).unwrap() {
        fs::remove_file(entry.unwrap().path()).unwrap();
    }
    assert_eq!(
        reopened
            .purge_transcript_session("a/b:c", ActorRef::default())
            .unwrap(),
        0
    );
}

#[test]
fn r13_p2_02_same_size_file_replacement_resets_cursor_and_ingests_new_turns() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let tpath = dir.path().join("reused_session.jsonl");

    // 1. Small file replaced with DIFFERENT content of the EXACT SAME byte size.
    let line_v1 = "{\"role\":\"user\",\"timestamp\":\"2026-02-13T10:00:00Z\",\"content\":\"alpha_payload_1111\"}\n";
    let line_v2 = "{\"role\":\"user\",\"timestamp\":\"2026-02-13T10:01:00Z\",\"content\":\"omega_payload_2222\"}\n";
    assert_eq!(line_v1.len(), line_v2.len());
    fs::write(&tpath, line_v1).unwrap();

    let rep1 = store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput {
            source_path: &tpath,
            host_hint: "generic",
            session_id_override: Some("ses_r13_p202_small"),
            workstream_id: None,
            cwd: "/repo",
            repo_root: "/repo",
            actor: ActorRef::default(),
        })
        .unwrap();
    assert!(!rep1.skipped);
    assert_eq!(rep1.new_turns, 1);

    // Replace with exact same byte length -> prefix fingerprint detects change and ingests v2!
    fs::write(&tpath, line_v2).unwrap();
    let rep2 = store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput {
            source_path: &tpath,
            host_hint: "generic",
            session_id_override: Some("ses_r13_p202_small"),
            workstream_id: None,
            cwd: "/repo",
            repo_root: "/repo",
            actor: ActorRef::default(),
        })
        .unwrap();
    assert!(!rep2.skipped, "same-size file replacement must NOT be skipped");
    assert_eq!(rep2.new_turns, 1);
    let turns = store
        .read_transcript_turns("ses_r13_p202_small", 0, 10)
        .unwrap();
    assert_eq!(turns.len(), 2);
    assert!(turns.iter().any(|t| t.content.contains("omega_payload_2222")));

    // 2. Large (>8 KiB) file where head 4 KiB stays identical and tail changes with same size.
    let big_path = dir.path().join("reused_large.jsonl");
    let shared_head = format!(
        "{{\"role\":\"user\",\"timestamp\":\"2026-02-13T11:00:00Z\",\"content\":\"{}\"}}\n",
        "H".repeat(5000)
    );
    let tail_a = "{\"role\":\"assistant\",\"timestamp\":\"2026-02-13T11:00:01Z\",\"content\":\"tail_aaaa_0001\"}\n";
    let tail_b = "{\"role\":\"assistant\",\"timestamp\":\"2026-02-13T11:00:02Z\",\"content\":\"tail_bbbb_0002\"}\n";
    assert_eq!(tail_a.len(), tail_b.len());
    fs::write(&big_path, format!("{shared_head}{tail_a}")).unwrap();
    let r_big1 = store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput {
            source_path: &big_path,
            host_hint: "generic",
            session_id_override: Some("ses_r13_p202_big"),
            workstream_id: None,
            cwd: "/repo",
            repo_root: "/repo",
            actor: ActorRef::default(),
        })
        .unwrap();
    assert_eq!(r_big1.new_turns, 2);

    fs::write(&big_path, format!("{shared_head}{tail_b}")).unwrap();
    let r_big2 = store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput {
            source_path: &big_path,
            host_hint: "generic",
            session_id_override: Some("ses_r13_p202_big"),
            workstream_id: None,
            cwd: "/repo",
            repo_root: "/repo",
            actor: ActorRef::default(),
        })
        .unwrap();
    assert!(!r_big2.skipped);
    let big_turns = store
        .read_transcript_turns("ses_r13_p202_big", 0, 10)
        .unwrap();
    assert!(big_turns.iter().any(|t| t.content.contains("tail_bbbb_0002")));
}

#[test]
fn legacy_unlabelled_chunks_and_aliased_session_fallback_attribute_correctly() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let log_path = dir.path().join("ses_legacy_alias.jsonl");
    fs::write(
        &log_path,
        concat!(
            "{\"role\":\"user\",\"timestamp\":\"2026-03-01T10:00:00Z\",\"content\":\"turn 0\"}\n",
            "{\"role\":\"assistant\",\"timestamp\":\"2026-03-01T10:05:00Z\",\"content\":\"turn 1\"}\n",
        ),
    )
    .unwrap();
    store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput {
            source_path: &log_path,
            host_hint: "generic",
            session_id_override: Some("ses_legacy_alias"),
            workstream_id: None,
            cwd: "/repo",
            repo_root: "/repo",
            actor: ActorRef::default(),
        })
        .unwrap();
    fs::write(
        &log_path,
        concat!(
            "{\"role\":\"user\",\"timestamp\":\"2026-03-01T10:00:00Z\",\"content\":\"turn 0\"}\n",
            "{\"role\":\"assistant\",\"timestamp\":\"2026-03-01T10:05:00Z\",\"content\":\"turn 1\"}\n",
            "{\"role\":\"user\",\"timestamp\":\"2026-03-01T10:10:00Z\",\"content\":\"turn 2\"}\n",
            "{\"role\":\"assistant\",\"timestamp\":\"2026-03-01T10:15:00Z\",\"content\":\"turn 3\"}\n",
        ),
    )
    .unwrap();
    store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput {
            source_path: &log_path,
            host_hint: "generic",
            session_id_override: Some("ses_legacy_alias"),
            workstream_id: None,
            cwd: "/repo",
            repo_root: "/repo",
            actor: ActorRef::default(),
        })
        .unwrap();
    // Simulate legacy pre-raw_workstream_id session row pointing at an aliased workstream ID
    // across legacy unlabelled chunk enter/expire sweep paths.
    let conn = rusqlite::Connection::open(dir.path().join("cache/index.db")).unwrap();
    conn.execute(
        "INSERT OR REPLACE INTO workstream_id_aliases (alias_id, canonical_id)
         VALUES ('ws_legacy_old', 'ws_legacy_canon')",
        [],
    )
    .unwrap();
    conn.execute(
        "UPDATE transcript_sessions SET workstream_id = 'ws_legacy_old' WHERE session_id = 'ses_legacy_alias'",
        [],
    )
    .unwrap();
    drop(conn);

    let ev = store.workstream_activity_evidence("ws_legacy_old").unwrap();
    assert_eq!(ev.session_count, 1);
    assert_eq!(ev.unhydrated_chunk_count, 0);
    let ts_list = ev.session_turn_timestamps.get("ses_legacy_alias").unwrap();
    assert_eq!(ts_list.len(), 4);

    // Sub-millisecond instant extrema and single-snapshot timeline+activity pulse fallback
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::TimelineAppend {
                    id: "tml_subms_late".into(),
                    timestamp: "2026-03-02T00:00:00.0009Z".into(),
                    workstream_id: Some("ws_pulse_snap".into()),
                    todo_id: None,
                    kind: "milestone".into(),
                    summary: "Later sub-ms".into(),
                    details: String::new(),
                    files: vec![],
                    commit_sha: String::new(),
                    metadata: serde_json::json!({}),
                },
                OpPayload::TimelineAppend {
                    id: "tml_subms_early".into(),
                    timestamp: "2026-03-02T00:00:00Z".into(),
                    workstream_id: Some("ws_pulse_snap".into()),
                    todo_id: None,
                    kind: "decision".into(),
                    summary: "Earlier exact second".into(),
                    details: String::new(),
                    files: vec![],
                    commit_sha: String::new(),
                    metadata: serde_json::json!({}),
                },
            ],
        )
        .unwrap();
    let (feed, stats, pulse_ev, pulse_ts) = store
        .workstream_timeline_and_activity("ws_pulse_snap", 10)
        .unwrap();
    assert_eq!(feed.len(), 2);
    assert_eq!(stats.event_count, 2);
    assert_eq!(stats.first_event_at.as_deref(), Some("2026-03-02T00:00:00Z"));
    assert_eq!(stats.last_event_at.as_deref(), Some("2026-03-02T00:00:00.0009Z"));
    assert_eq!(pulse_ev.session_count, 0);
    assert_eq!(pulse_ts.len(), 2);
}

