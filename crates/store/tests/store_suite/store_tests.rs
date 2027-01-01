use kernel_core::models::{new_ulid, now_utc_rfc3339};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_store::Store;
use rusqlite::Connection;
use serde_json::json;
use std::fs;
use tempfile::tempdir;


pub(super) fn sample_memory_upsert(
    id: &str,
    key: &str,
    status: &str,
    is_init: bool,
    updated_at: &str,
) -> OpPayload {
    OpPayload::MemoryUpsert {
        id: id.into(),
        key: key.into(),
        name: key.replace('.', "-"),
        title: format!("Title {}", key),
        layer: "detailed".into(),
        status: status.into(),
        is_init,
        freshness_profile: "workflow".into(),
        description: format!("Description for {}", key),
        body: format!("Body for {}", key),
        base_op_id: String::new(),
        causality: None,
        pattern_key: format!("pat.{}", key),
        component: "store".into(),
        kind: "rule".into(),
        stage: "impl".into(),
        actionability: "high".into(),
        recurrence_count: 1,
        last_updated_at: updated_at.into(),
        last_confirmed_at: None,
        verification_status: "verified".into(),
        provenance: json!({"source": "test"}),
    }
}


#[test]
fn store_accessors_blobs_guard_commit_auto_seal_and_boot_paths() {
    let dir = tempdir().unwrap();
    // Set wal_seal_ops = 2 so commit_ops hits auto-seal threshold!
    fs::write(
        dir.path().join("config.toml"),
        "device_label = \"test-box\"\nwal_seal_ops = 2\n",
    )
    .unwrap();

    let store = Store::open(dir.path()).unwrap();

    // All getters/accessors
    assert_eq!(store.home(), dir.path());
    assert_eq!(store.store_dir(), dir.path().join("store"));
    assert_eq!(store.cache_dir(), dir.path().join("cache"));
    assert_eq!(store.run_dir(), dir.path().join("run"));
    assert_eq!(store.config().device_label, "test-box");
    assert_eq!(store.config().wal_seal_ops, 2);
    assert!(store.replica().replica_id.starts_with("rep_"));
    assert!(!store.data_cache_dir().join("tables.db").exists());
    assert!(store.graph().nodes_by_key.is_empty());
    assert!(store.open_search_session().is_ok());

    // Managed blobs: write new, write duplicate (already exists), short & normal path
    let hash1 = store.write_managed_blob(b"hello managed blob").unwrap();
    let hash2 = store.write_managed_blob(b"hello managed blob").unwrap();
    assert_eq!(hash1, hash2);
    let blob_path = store.managed_blob_path(&hash1);
    assert!(blob_path.exists());
    assert_eq!(fs::read(&blob_path).unwrap(), b"hello managed blob");
    let short_path = store.managed_blob_path("abc");
    assert!(short_path.ends_with("blobs/sha256/abc"));

    // Todo image blobs & MIME helpers: PNG/JPEG/WebP/GIF magic bytes, valid/invalid blob_file, idempotent write, and local_path enrichment
    use kernel_core::models::{
        detect_image_mime, mime_for_valid_image_blob_file, TodoAttachment,
    };
    assert_eq!(
        detect_image_mime(b"\x89PNG\r\n\x1a\nrest"),
        Some(("image/png", "png"))
    );
    assert_eq!(
        detect_image_mime(b"\xFF\xD8\xFF\xE0"),
        Some(("image/jpeg", "jpg"))
    );
    assert_eq!(
        detect_image_mime(b"RIFF\x00\x00\x00\x00WEBP"),
        Some(("image/webp", "webp"))
    );
    assert_eq!(detect_image_mime(b"GIF87a00"), Some(("image/gif", "gif")));
    assert_eq!(detect_image_mime(b"GIF89a00"), Some(("image/gif", "gif")));
    assert_eq!(detect_image_mime(b"plain text"), None);

    let h64 = "a".repeat(64);
    assert_eq!(
        mime_for_valid_image_blob_file(&format!("{}.png", h64)),
        Some("image/png")
    );
    assert_eq!(
        mime_for_valid_image_blob_file(&format!("{}.jpg", h64)),
        Some("image/jpeg")
    );
    assert_eq!(
        mime_for_valid_image_blob_file(&format!("{}.webp", h64)),
        Some("image/webp")
    );
    assert_eq!(
        mime_for_valid_image_blob_file(&format!("{}.gif", h64)),
        Some("image/gif")
    );
    assert_eq!(mime_for_valid_image_blob_file("no-dot"), None);
    assert_eq!(mime_for_valid_image_blob_file("short.png"), None);
    assert_eq!(
        mime_for_valid_image_blob_file(&format!("{}.png", "A".repeat(64))),
        None
    );
    assert_eq!(
        mime_for_valid_image_blob_file(&format!("{}.svg", h64)),
        None
    );

    let (img_bf1, img_p1) = store
        .write_todo_image_blob(b"\x89PNG\r\n\x1a\n1", "png")
        .unwrap();
    let (img_bf2, _) = store
        .write_todo_image_blob(b"\x89PNG\r\n\x1a\n1", "png")
        .unwrap();
    assert_eq!(img_bf1, img_bf2);
    assert!(img_p1.is_file());
    assert!(store.todo_image_blob_path(&img_bf1).is_some());
    assert!(store.todo_image_blob_path("bad").is_none());

    // Secret guard: clean vs secret blocked
    assert_eq!(store.guard_text("safe text").unwrap(), "safe text");
    assert!(store
        .guard_text("key AKIAIOSFODNN7EXAMPLE leaked")
        .is_err());

    // seal_wal on empty WAL -> Ok(None)
    assert!(store.seal_wal().unwrap().is_none());

    // commit_ops with empty payload slice -> Ok(vec![])
    let empty_res = store.commit_ops(ActorRef::default(), None, vec![]).unwrap();
    assert!(empty_res.is_empty());

    // Commit 1 non-graph op (below auto-seal threshold = 2)
    let ts = now_utc_rfc3339();
    let ops1 = store
        .commit_ops(
            ActorRef::default(),
            Some("team-a"),
            vec![OpPayload::TodoUpsert {
                id: "todo_boot".into(),
                workstream_id: None,
                title: "Boot todo".into(),
                description: "desc".into(),
                status: "inbox".into(),
                priority: 1,
                due_at: None,
                source: "user".into(),
                blocker_reason: String::new(),
                tags: vec!["boot".into()],
                attachments: vec![
                    TodoAttachment {
                        blob_file: img_bf1.clone(),
                        filename: "local.png".into(),
                        mime_type: "image/png".into(),
                        byte_size: 9,
                        local_path: "/stale/stripped/on/commit".into(),
                    },
                    TodoAttachment {
                        blob_file: format!("{}.png", "f".repeat(64)),
                        filename: "remote-missing.png".into(),
                        mime_type: "image/png".into(),
                        byte_size: 9,
                        local_path: String::new(),
                    },
                ],
                timestamp: ts.clone(),
            }],
        )
        .unwrap();
    assert_eq!(ops1.len(), 1);
    let loaded_boot = store.get_todo("todo_boot").unwrap().unwrap();
    assert_eq!(loaded_boot.attachments.len(), 2);
    assert!(loaded_boot.attachments[0].local_path.ends_with(&img_bf1));
    assert!(loaded_boot.attachments[1].local_path.is_empty());

    // Commit 1 more op -> reaches wal_seal_ops (2) -> triggers auto-seal!
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![sample_memory_upsert("m_boot", "boot.mem", "active", true, &ts)],
        )
        .unwrap();
    assert!(store.seal_wal().unwrap().is_none()); // already auto-sealed!

    // Add 1 unsealed op to WAL (below threshold) so warm boot replays current.wal
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::TodoUpsert {
                id: "todo_wal".into(),
                workstream_id: None,
                title: "In WAL".into(),
                description: "".into(),
                status: "inbox".into(),
                priority: 2,
                due_at: None,
                source: "user".into(),
                blocker_reason: String::new(),
                tags: vec![],
                attachments: vec![],
                timestamp: ts.clone(),
            }],
        )
        .unwrap();
    drop(store);

    // 1. Warm incremental boot (matching schema_version + sealed_fingerprint, non-empty WAL)
    let warm1 = Store::open(dir.path()).unwrap();
    assert!(warm1.get_todo("todo_wal").unwrap().is_some());
    // Seal WAL, then warm boot again with empty WAL
    assert!(warm1.seal_wal().unwrap().is_some());
    drop(warm1);

    let warm2 = Store::open(dir.path()).unwrap();
    assert!(warm2.get_memory("boot.mem").unwrap().is_some());
    drop(warm2);

    // 2. Warm boot with mismatched sealed_fingerprint (replays full OpLog without schema rebuild)
    {
        let conn = Connection::open(dir.path().join("cache/index.db")).unwrap();
        conn.execute(
            "UPDATE meta_state SET value = 'stale_fp' WHERE key = 'sealed_fingerprint'",
            [],
        )
        .unwrap();
    }
    let fp_rebuilt = Store::open(dir.path()).unwrap();
    assert!(fp_rebuilt.get_memory("boot.mem").unwrap().is_some());
    drop(fp_rebuilt);

    // 3a. Newer schema version (> current) -> refuses to open or overwrite (downgrade guard)
    {
        let conn = Connection::open(dir.path().join("cache/index.db")).unwrap();
        conn.execute(
            "UPDATE meta_state SET value = '9999' WHERE key = 'schema_version'",
            [],
        )
        .unwrap();
    }
    let newer_err = Store::open(dir.path()).err().unwrap();
    assert!(
        kernel_core::upgrade::find_upgrade_required_error(newer_err.as_ref()).is_some(),
        "newer schema_version must return typed UpgradeRequiredError, got: {newer_err:#}"
    );

    // 3b. Older schema version (< current) -> rebuilds index.db from OpLog
    {
        let conn = Connection::open(dir.path().join("cache/index.db")).unwrap();
        conn.execute(
            "UPDATE meta_state SET value = '1' WHERE key = 'schema_version'",
            [],
        )
        .unwrap();
    }
    let schema_rebuilt = Store::open(dir.path()).unwrap();
    assert!(schema_rebuilt.get_memory("boot.mem").unwrap().is_some());
    drop(schema_rebuilt);

    // 4. Corrupt index.db file -> check_schema_version returns false -> deletes and rebuilds
    fs::write(dir.path().join("cache/index.db"), b"corrupt sqlite bytes").unwrap();
    let corrupt_rebuilt = Store::open(dir.path()).unwrap();
    assert!(corrupt_rebuilt.get_memory("boot.mem").unwrap().is_some());
    assert!(corrupt_rebuilt.get_todo("todo_boot").unwrap().is_some());

    // 5. index.db is a directory -> inspect_existing_index_db returns RebuildNeeded on Connection::open Err,
    // and subsequent Connection::open fails cleanly.
    let dir_bad = tempdir().unwrap();
    fs::create_dir_all(dir_bad.path().join("cache/index.db")).unwrap();
    assert!(Store::open(dir_bad.path()).is_err());

    // 6. Exclusive SQLite lock (`SQLITE_BUSY`) MUST return Err instead of unlinking `cache/index.db`!
    let dir_busy = tempdir().unwrap();
    let live_store = Store::open(dir_busy.path()).unwrap();
    live_store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::TodoUpsert {
                id: "todo_busy_guard".into(),
                workstream_id: None,
                title: "Never unlink under SQLITE_BUSY".into(),
                description: String::new(),
                status: "open".into(),
                priority: 1,
                due_at: None,
                source: "test".into(),
                blocker_reason: String::new(),
                tags: vec![],
                attachments: vec![],
                timestamp: ts.clone(),
            }],
        )
        .unwrap();
    let index_path = dir_busy.path().join("cache/index.db");
    #[cfg(unix)]
    let orig_ino = std::os::unix::fs::MetadataExt::ino(&fs::metadata(&index_path).unwrap());
    drop(live_store);

    let lock_conn = Connection::open(&index_path).unwrap();
    lock_conn
        .execute_batch(
            "PRAGMA journal_mode = DELETE; BEGIN EXCLUSIVE; INSERT OR REPLACE INTO meta_state(key, value) VALUES ('_busy_probe', '1');",
        )
        .unwrap();
    let busy_err = kernel_store::inspect_existing_index_db(&index_path, 5).unwrap_err();
    assert!(busy_err.to_string().contains("locked by another process"));
    assert!(Store::open(dir_busy.path()).is_err());
    lock_conn.execute_batch("ROLLBACK;").unwrap();
    drop(lock_conn);

    #[cfg(unix)]
    {
        let after_ino = std::os::unix::fs::MetadataExt::ino(&fs::metadata(&index_path).unwrap());
        assert_eq!(orig_ino, after_ino, "index.db inode must never change on SQLITE_BUSY");
    }
    let reopened_after_unlock = Store::open(dir_busy.path()).unwrap();
    assert!(reopened_after_unlock.get_todo("todo_busy_guard").unwrap().is_some());
}

#[test]
fn store_sessions_and_cwd_workstream_hints() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let ts = now_utc_rfc3339();

    let ws_id = new_ulid();
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::WorkstreamUpsert {
                id: ws_id.clone(),
                slug: "session-ws".into(),
                title: "Session WS".into(),
                status: "active".into(),
                goal: "Track sessions".into(),
                current_state: "Running".into(),
                cautions: vec![],
                decisions: vec![],
                blockers: vec![],
                open_questions: vec![],
                next_steps: vec![],
                touched_files: vec![],
                provenance: json!({}),
                repo_refs: vec!["/repo/session".into()],
                canvas_layout: json!({}),
                timestamp: ts,
            }],
        )
        .unwrap();

    // Missing session returns None
    assert!(store.get_session("no_such_session").unwrap().is_none());

    // Upsert new session, then update preserving non-empty fields and updating non-empty ones
    let s1 = store
        .upsert_session("s1", "claude", "/repo/session", "/repo", "project:alpha")
        .unwrap();
    assert_eq!(s1.client_name, "claude");
    assert_eq!(s1.scope_id, "project:alpha");
    assert_eq!(s1.status, "active");

    let s1_upd = store
        .upsert_session("s1", "", "", "/repo/updated", "")
        .unwrap();
    assert_eq!(s1_upd.client_name, "claude");
    assert_eq!(s1_upd.cwd, "/repo/session");
    assert_eq!(s1_upd.repo_root, "/repo/updated");

    // Second session for active list
    store
        .upsert_session("s2", "codex", "/repo/two", "/repo/two", "personal")
        .unwrap();
    assert_eq!(store.list_active_sessions().unwrap().len(), 2);

    // End s2 -> only s1 remains active
    store.end_session("s2").unwrap();
    let active = store.list_active_sessions().unwrap();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].session_id, "s1");

    // bind_session_workstream: with cwd, with whitespace cwd, with None
    store
        .bind_session_workstream("s1", &ws_id, Some("/repo/session"))
        .unwrap();
    store
        .bind_session_workstream("s3_new", &ws_id, Some("   "))
        .unwrap();
    store.bind_session_workstream("s4_new", &ws_id, None).unwrap();

    // get_cwd_hint_workstream: empty, missing, found
    assert!(store.get_cwd_hint_workstream("").unwrap().is_none());
    assert!(store.get_cwd_hint_workstream("   ").unwrap().is_none());
    assert!(store.get_cwd_hint_workstream("/unknown/path").unwrap().is_none());
    let hinted = store
        .get_cwd_hint_workstream("/repo/session")
        .unwrap()
        .unwrap();
    assert_eq!(hinted.slug, "session-ws");

    // record_session_touch: brand new session, empty string, duplicate, and >100 drain!
    store.record_session_touch("s_touch", "").unwrap();
    store.record_session_touch("s_touch", "file_0.rs").unwrap();
    store.record_session_touch("s_touch", "file_0.rs").unwrap(); // duplicate ignored
    for i in 1..=105 {
        store
            .record_session_touch("s_touch", &format!("file_{}.rs", i))
            .unwrap();
    }
    let touched_rec = store.get_session("s_touch").unwrap().unwrap();
    assert_eq!(touched_rec.touched_files.len(), 100);
    assert_eq!(touched_rec.touched_files[0], "file_6.rs");
    assert_eq!(touched_rec.touched_files[99], "file_105.rs");

    // mark_session_persisted clears touched_files and sets last_persisted_at
    store.mark_session_persisted("s_touch").unwrap();
    let persisted = store.get_session("s_touch").unwrap().unwrap();
    assert!(persisted.touched_files.is_empty());
    assert!(persisted.last_persisted_at.is_some());

    // mark_cwd_sessions_persisted ignores empty cwd and clears active sessions matching cwd/repo_root
    store.mark_cwd_sessions_persisted("   ").unwrap();
    store
        .upsert_session("s_cli_cwd", "antigravity", "/repo/cli-first", "/repo/cli-first", "project:cli")
        .unwrap();
    store.record_session_touch("s_cli_cwd", "src/main.rs").unwrap();
    store
        .mark_cwd_sessions_persisted("/repo/cli-first/crates/cli")
        .unwrap();
    let cleared_cli = store.get_session("s_cli_cwd").unwrap().unwrap();
    assert!(cleared_cli.touched_files.is_empty());
    assert!(cleared_cli.last_persisted_at.is_some());

    // clear_session_touches clears touched_files & exploration_count without overwriting last_persisted_at
    store.record_session_touch("s_clear_only", "a.rs").unwrap();
    assert_eq!(store.record_session_exploration("s_clear_only").unwrap(), 1);
    assert_eq!(store.record_session_exploration("s_clear_only").unwrap(), 2);
    store.clear_session_touches("s_clear_only").unwrap();
    let cleared = store.get_session("s_clear_only").unwrap().unwrap();
    assert!(cleared.touched_files.is_empty());
    assert_eq!(cleared.exploration_count, 0);
    assert!(cleared.last_persisted_at.is_none());

    // Chat density tracking, cooldown, ack_sessions, and find_latest_active_session_for_cwd
    assert!(store.find_latest_active_session_for_cwd("   ").unwrap().is_none());
    store
        .upsert_session("default", "cli", "/repo/iso", "/repo/iso", "personal")
        .unwrap();
    store
        .upsert_session("default:personal", "cli", "/repo/iso", "/repo/iso", "personal")
        .unwrap();
    // default / default:* must be ignored by find_latest_active_session_for_cwd
    assert!(store.find_latest_active_session_for_cwd("/repo/iso").unwrap().is_none());
    store
        .upsert_session("hook_iso_1", "antigravity", "/repo/iso", "/repo/iso", "project:iso")
        .unwrap();
    let found_iso = store
        .find_latest_active_session_for_cwd("/repo/iso/crates/sub")
        .unwrap()
        .unwrap();
    assert_eq!(found_iso.session_id, "hook_iso_1");

    let tfile = dir.path().join("hook_iso_1.jsonl");
    fs::write(&tfile, "{\"role\":\"user\",\"content\":\"hello\"}\n").unwrap();
    let tfile_len = fs::metadata(&tfile).unwrap().len() as i64;
    store
        .set_session_transcript_path("hook_iso_1", tfile.to_str().unwrap(), true)
        .unwrap();
    // Updating transcript_path a second time preserves chat_transcript_byte_off
    store
        .set_session_transcript_path("hook_iso_1", tfile.to_str().unwrap(), false)
        .unwrap();

    assert_eq!(
        store.advance_session_chat_density("hook_iso_1", 1200, tfile_len).unwrap(),
        (1, 1200, 1, 0)
    );
    assert_eq!(
        store.advance_session_chat_density("hook_iso_1", 1400, tfile_len).unwrap(),
        (2, 2600, 2, 0)
    );
    store.set_session_chat_cooldown("hook_iso_1", 7).unwrap();
    let after_cd = store.get_session("hook_iso_1").unwrap().unwrap();
    assert_eq!(after_cd.chat_turns_since_persist, 0);
    assert_eq!(after_cd.chat_chars_since_persist, 0);
    assert_eq!(after_cd.chat_nudge_cooldown_until, 7);

    // Append more bytes to transcript file, dirty counters, then ack_sessions by sid + cwd (deduped)
    fs::write(
        &tfile,
        "{\"role\":\"user\",\"content\":\"hello\"}\n{\"role\":\"assistant\",\"content\":\"world!\"}\n",
    )
    .unwrap();
    let tfile_len2 = fs::metadata(&tfile).unwrap().len() as i64;
    store.record_session_touch("hook_iso_1", "src/x.rs").unwrap();
    store.record_session_exploration("hook_iso_1").unwrap();
    store.advance_session_chat_density("hook_iso_1", 500, tfile_len).unwrap();
    // Explicit session_id MUST target ONLY that session (never unioning sibling cwd sessions!)
    let acked_single = store
        .ack_sessions(Some("hook_iso_1"), Some("/repo/iso/crates/sub"))
        .unwrap();
    assert_eq!(acked_single, 1);
    // Explicit nonexistent session_id returns 0 even when cwd has active sessions!
    assert_eq!(
        store
            .ack_sessions(Some("does_not_exist"), Some("/repo/iso/crates/sub"))
            .unwrap(),
        0
    );
    // Omitting session_id falls back to all active sessions matching cwd
    let acked_cwd = store
        .ack_sessions(None, Some("/repo/iso/crates/sub"))
        .unwrap();
    assert_eq!(acked_cwd, 3);
    let after_ack = store.get_session("hook_iso_1").unwrap().unwrap();
    assert!(after_ack.touched_files.is_empty());
    assert_eq!(after_ack.exploration_count, 0);
    assert_eq!(after_ack.chat_turns_since_persist, 0);
    assert_eq!(after_ack.chat_chars_since_persist, 0);
    assert_eq!(after_ack.chat_nudge_cooldown_until, after_ack.chat_total_turns + 5);
    assert_eq!(after_ack.chat_transcript_byte_off, tfile_len2);

    // Also ack a second session matched only via cwd (no transcript_path -> byte_off stays 0)
    store
        .upsert_session("hook_iso_2", "codex", "/repo/iso2", "/repo/iso2", "project:iso2")
        .unwrap();
    assert_eq!(store.ack_sessions(None, Some("/repo/iso2")).unwrap(), 1);
    assert_eq!(store.ack_sessions(None, None).unwrap(), 0);

    // MCP <-> Host Hook session correlation:
    // 1. Unregistered ses_* and client_name='unknown' do not affect other hook sessions
    store
        .upsert_session("agy-win-a", "antigravity", "/repo/a", "/repo/a", "project:a")
        .unwrap();
    store.record_session_touch("agy-win-a", "a.rs").unwrap();
    store
        .upsert_session("agy-win-b", "antigravity", "/repo/b", "/repo/b", "project:b")
        .unwrap();
    store.record_session_touch("agy-win-b", "b.rs").unwrap();
    store
        .upsert_session("claude-win", "claude-code", "/repo/a", "/repo/a", "project:a")
        .unwrap();
    store.record_session_touch("claude-win", "c.rs").unwrap();

    store.mark_session_persisted("ses_unregistered").unwrap();
    store
        .upsert_session("ses_unknown", "unknown", "/repo/a", "/repo/a", "project:a")
        .unwrap();
    store.mark_session_persisted("ses_unknown").unwrap();
    assert_eq!(store.get_session("agy-win-a").unwrap().unwrap().touched_files.len(), 1);

    // 2. Exact workspace/scope match clears ONLY the matching window (multi-window isolation)
    store
        .upsert_session("ses_mcp_a", "antigravity", "/repo/a", "/repo/a", "project:a")
        .unwrap();
    store.bind_session_workstream("ses_mcp_a", &ws_id, Some("/repo/a")).unwrap();
    assert_eq!(
        store.get_session("agy-win-a").unwrap().unwrap().bound_workstream_id.as_deref(),
        Some(ws_id.as_str())
    );
    assert!(store.get_session("agy-win-b").unwrap().unwrap().bound_workstream_id.is_none());
    store.mark_session_persisted("ses_mcp_a").unwrap();
    let after_a = store.get_session("agy-win-a").unwrap().unwrap();
    assert!(after_a.touched_files.is_empty());
    assert!(after_a.last_persisted_at.is_some());
    assert_eq!(store.get_session("agy-win-b").unwrap().unwrap().touched_files.len(), 1);
    assert_eq!(store.get_session("claude-win").unwrap().unwrap().touched_files.len(), 1);

    // 3. Global-plugin fallback: MCP spawned in plugin dir clears the most recent dirty hook
    //    session for the same host client (and propagates workstream binding + cwd hint)
    std::thread::sleep(std::time::Duration::from_millis(5));
    store.record_session_touch("agy-win-b", "b2.rs").unwrap();
    store
        .upsert_session(
            "ses_mcp_global",
            "antigravity",
            "/plugins/chaosfold",
            "/plugins/chaosfold",
            "project:local/chaosfold",
        )
        .unwrap();
    store
        .bind_session_workstream("ses_mcp_global", &ws_id, Some("/plugins/chaosfold"))
        .unwrap();
    assert_eq!(
        store.get_session("agy-win-b").unwrap().unwrap().bound_workstream_id.as_deref(),
        Some(ws_id.as_str())
    );
    assert_eq!(
        store.get_cwd_hint_workstream("/repo/b").unwrap().unwrap().id,
        ws_id
    );
    store.mark_session_persisted("ses_mcp_global").unwrap();
    assert!(store.get_session("agy-win-b").unwrap().unwrap().touched_files.is_empty());
    // Different host client remains untouched
    assert_eq!(store.get_session("claude-win").unwrap().unwrap().touched_files.len(), 1);

    // 4. Correlated hook session with empty cwd still binds workstream without creating an empty cwd hint
    std::thread::sleep(std::time::Duration::from_millis(5));
    store
        .upsert_session("agy-no-cwd", "antigravity", "", "", "project:local/chaosfold")
        .unwrap();
    store
        .bind_session_workstream("ses_mcp_global", &ws_id, None)
        .unwrap();
    assert_eq!(
        store.get_session("agy-no-cwd").unwrap().unwrap().bound_workstream_id.as_deref(),
        Some(ws_id.as_str())
    );
}

