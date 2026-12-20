use kernel_core::models::{new_ulid, now_utc_rfc3339, EdgeKind, MemorySetField};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_store::Store;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::fs;
use tempfile::tempdir;

fn sample_memory_upsert(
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
    assert!(store.tables_db().path().ends_with("tables.db"));
    assert!(store.graph().nodes_by_key.is_empty());
    assert!(store.open_read_conn().is_ok());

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

    // 3. Schema version mismatch -> deletes index.db and rebuilds from OpLog
    {
        let conn = Connection::open(dir.path().join("cache/index.db")).unwrap();
        conn.execute(
            "UPDATE meta_state SET value = '9999' WHERE key = 'schema_version'",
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

#[test]
fn store_all_entity_queries_and_doctor_verify() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    let ts1 = "2026-06-01T10:00:00Z".to_string();
    let ts2 = "2026-06-01T11:00:00Z".to_string();
    let ts3 = "2026-06-01T12:00:00Z".to_string();

    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![
                // Memories: active init, active child, inactive archived
                sample_memory_upsert("m1", "mem.active", "active", true, &ts2),
                sample_memory_upsert("m2", "mem.child", "active", false, &ts1),
                sample_memory_upsert("m3", "mem.archived", "archived", false, &ts1),
                // All 6 MemorySetField variants on m1
                OpPayload::MemorySetAdd {
                    memory_id: "m1".into(),
                    field: MemorySetField::Tags,
                    value: "t1".into(),
                },
                OpPayload::MemorySetAdd {
                    memory_id: "m1".into(),
                    field: MemorySetField::Aliases,
                    value: "a1".into(),
                },
                OpPayload::MemorySetAdd {
                    memory_id: "m1".into(),
                    field: MemorySetField::RelatedFiles,
                    value: "src/store.rs".into(),
                },
                OpPayload::MemorySetAdd {
                    memory_id: "m1".into(),
                    field: MemorySetField::RelatedSymbols,
                    value: "Store".into(),
                },
                OpPayload::MemorySetAdd {
                    memory_id: "m1".into(),
                    field: MemorySetField::SourceLearningIds,
                    value: "lrn_1".into(),
                },
                OpPayload::MemorySetAdd {
                    memory_id: "m1".into(),
                    field: MemorySetField::RecentConfirmationIds,
                    value: "conf_1".into(),
                },
                OpPayload::MemorySetAdd {
                    memory_id: "m1".into(),
                    field: MemorySetField::WhenCues,
                    value: "stage:plan_to_exec".into(),
                },
                // Valid load_next edge + dangling active load_next + dangling inactive load_next
                OpPayload::EdgeAdd {
                    src_id: "m1".into(),
                    kind: EdgeKind::LoadNext,
                    dst_id: "m2".into(),
                },
                OpPayload::EdgeAdd {
                    src_id: "m1".into(),
                    kind: EdgeKind::LoadNext,
                    dst_id: "mem.dangling".into(),
                },
                OpPayload::EdgeAdd {
                    src_id: "m3".into(),
                    kind: EdgeKind::LoadNext,
                    dst_id: "mem.ignored_inactive".into(),
                },
                // Workstreams (active with canvas, paused without canvas)
                OpPayload::WorkstreamUpsert {
                    id: "ws1".into(),
                    slug: "ws-active".into(),
                    title: "Active WS".into(),
                    status: "active".into(),
                    goal: "Goal 1".into(),
                    current_state: "State 1".into(),
                    cautions: vec!["C1".into()],
                    decisions: vec!["D1".into()],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec!["N1".into()],
                    touched_files: vec!["f1.rs".into()],
                    provenance: json!({}),
                    repo_refs: vec!["/repo/1".into()],
                    canvas_layout: json!({"x": 1}),
                    timestamp: ts2.clone(),
                },
                OpPayload::WorkstreamUpsert {
                    id: "ws2".into(),
                    slug: "ws-paused".into(),
                    title: "Paused WS".into(),
                    status: "paused".into(),
                    goal: "Goal 2".into(),
                    current_state: "".into(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({}),
                    repo_refs: vec![],
                    canvas_layout: json!({}),
                    timestamp: ts1.clone(),
                },
                // Workstream refs
                OpPayload::WorkstreamAddRef {
                    ref_id: "r1".into(),
                    workstream_id: "ws1".into(),
                    name: "architecture.md".into(),
                    description: "System design overview".into(),
                    kind: "design".into(),
                    content_md: "# Arch".into(),
                    metadata: json!({"author": "test"}),
                    timestamp: ts1.clone(),
                },
                OpPayload::WorkstreamAddRef {
                    ref_id: "r2".into(),
                    workstream_id: "ws1".into(),
                    name: "notes.md".into(),
                    description: "Misc notes".into(),
                    kind: "note".into(),
                    content_md: "Notes body".into(),
                    metadata: json!({}),
                    timestamp: ts2.clone(),
                },
                // Todos (open & done)
                OpPayload::TodoUpsert {
                    id: "td1".into(),
                    workstream_id: Some("ws1".into()),
                    title: "Open task".into(),
                    description: "Do it".into(),
                    status: "in_progress".into(),
                    priority: 1,
                    due_at: None,
                    source: "user".into(),
                    blocker_reason: "".into(),
                    tags: vec!["p1".into()],
                    attachments: vec![],
                    timestamp: ts2.clone(),
                },
                OpPayload::TodoUpsert {
                    id: "td2".into(),
                    workstream_id: Some("ws1".into()),
                    title: "Done task".into(),
                    description: "Finished".into(),
                    status: "done".into(),
                    priority: 2,
                    due_at: None,
                    source: "user".into(),
                    blocker_reason: "".into(),
                    tags: vec![],
                    attachments: vec![],
                    timestamp: ts1.clone(),
                },
                // Learnings (non-empty summary & empty summary for list_unified_activity!)
                OpPayload::LearningCapture {
                    id: "lrn1".into(),
                    external_dl_id: Some("DL-001".into()),
                    timestamp: ts2.clone(),
                    source_workstream_id: Some("ws1".into()),
                    source_slug: "ws-active".into(),
                    source_sections: "s1".into(),
                    learning_type: "correction".into(),
                    pattern_key: "pat.k1".into(),
                    summary: "Always validate schema".into(),
                    details: "Full details here".into(),
                    why_reusable: "Universal".into(),
                    suggested_targets: vec!["mem.active".into()],
                    related_files: vec!["src/store.rs".into()],
                    see_also: "".into(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::LearningCapture {
                    id: "lrn2".into(),
                    external_dl_id: Some("DL-002".into()),
                    timestamp: ts1.clone(),
                    source_workstream_id: None,
                    source_slug: "ws-paused".into(),
                    source_sections: "".into(),
                    learning_type: "observation".into(),
                    pattern_key: "pat.k2".into(),
                    summary: "".into(), // empty summary -> fallback to DL-002 in list_unified_activity!
                    details: "Fallback title test".into(),
                    why_reusable: "".into(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: "".into(),
                    status: "promoted".into(),
                    promoted_memory_ids: vec!["m1".into()],
                },
                // Timeline
                OpPayload::TimelineAppend {
                    id: "tl1".into(),
                    timestamp: ts3.clone(),
                    workstream_id: Some("ws1".into()),
                    todo_id: Some("td1".into()),
                    kind: "checkpoint".into(),
                    summary: "Checkpoint reached".into(),
                    details: "All systems nominal".into(),
                    files: vec!["src/store.rs".into()],
                    commit_sha: "deadbeef".into(),
                    metadata: json!({"step": 1}),
                },
                // Assets
                OpPayload::AssetUpsert {
                    id: "as1".into(),
                    uri: "asset://telemetry/metrics".into(),
                    title: "Service Metrics".into(),
                    description: "Daily p99 latencies".into(),
                    kind: "dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: "https://example.com/metrics".into(),
                    mount_name: "local".into(),
                    remote_prefix: "telemetry/".into(),
                    local_blob_sha256: "abcd".into(),
                    mime_type: "application/parquet".into(),
                    byte_size: 2048,
                    object_count: 2,
                    etag: "etag1".into(),
                    schema: json!({"cols": ["p99_ms"]}),
                    descriptor: Default::default(),
                    current_version: "v1".into(),
                    tags: vec!["telemetry".into()],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: ts2.clone(),
                },
                // Recipe
                OpPayload::RecipeUpsert {
                    id: "rc1".into(),
                    uri: "recipe://telemetry/rollups".into(),
                    title: "Compute Rollups".into(),
                    description: "Hourly rollups".into(),
                    tier: "sql".into(),
                    version: 1,
                    body: "SELECT 1".into(),
                    input_assets: vec!["asset://telemetry/metrics".into()],
                    output_asset: "asset://telemetry/rollups".into(),
                    assertions: json!([]),
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: ts2.clone(),
                },
                // Eval cases
                OpPayload::EvalCaseUpsert {
                    id: "ec1".into(),
                    case_id: "eval.schema.1".into(),
                    suite: "memory-behavior".into(),
                    case_type: "behavior".into(),
                    status: "active".into(),
                    description: "Schema check".into(),
                    question: "What validates schema?".into(),
                    active_answer_id: "a1".into(),
                    current_answer: json!({"answer": "check_schema_version"}),
                    answer_history: json!([]),
                    evidence: json!({}),
                    diagnostics: json!({}),
                    tags: vec!["schema".into()],
                    timestamp: ts2.clone(),
                },
                // Recall trace
                OpPayload::RecallTraceUpsert {
                    trace_id: "tr1".into(),
                    session_id: Some("s1".into()),
                    question: "How is schema checked?".into(),
                    step: Some(json!({"node": "mem.active"})),
                    outcome: Some("hit".into()),
                    notes: Some("Fast".into()),
                    missing_target: Some("".into()),
                    timestamp: ts2.clone(),
                },
                // Reflection proposals
                OpPayload::ReflectionProposalUpsert {
                    id: "rp1".into(),
                    kind: "add_edge".into(),
                    status: "pending".into(),
                    title: "Link child".into(),
                    rationale: "Improve nav".into(),
                    target_memory_key: "mem.active".into(),
                    payload: json!({"dst": "mem.child"}),
                    source_trace_ids: vec!["tr1".into()],
                    source_learning_ids: vec!["lrn1".into()],
                    source_turn_refs: vec!["ses_1#0".into()],
                    dream_run_id: Some("drm_1".into()),
                    timestamp: ts2.clone(),
                },
            ],
        )
        .unwrap();

    // Inject unknown set field and unknown edge kind directly in cache/index.db to test `_ => {}` and `EdgeKind::parse == None` in get_memory
    {
        let conn = Connection::open(dir.path().join("cache/index.db")).unwrap();
        conn.execute(
            "INSERT INTO memory_set_items(memory_id, field, value, last_hlc, deleted)
             VALUES ('m1', 'unknown_field', 'v', '999', 0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO memory_edges(src_id, kind, dst_id, last_hlc, deleted)
             VALUES ('m1', 'unknown_edge_kind', 'm2', '999', 0)",
            [],
        )
        .unwrap();
    }

    // get_memory (found with all 6 set fields + unknown + edges, and missing)
    assert!(store.get_memory("nonexistent").unwrap().is_none());
    let mem = store.get_memory("mem.active").unwrap().unwrap();
    assert_eq!(mem.tags, vec!["t1"]);
    assert_eq!(mem.aliases, vec!["a1"]);
    assert_eq!(mem.related_files, vec!["src/store.rs"]);
    assert_eq!(mem.related_symbols, vec!["Store"]);
    assert_eq!(mem.source_learning_ids, vec!["lrn_1"]);
    assert_eq!(mem.recent_confirmation_ids, vec!["conf_1"]);
    assert_eq!(mem.edges.len(), 2); // unknown_edge_kind skipped!

    // list_memories (active only vs include_inactive)
    assert_eq!(store.list_memories(false).unwrap().len(), 2);
    assert_eq!(store.list_memories(true).unwrap().len(), 3);

    // Workstreams & refs & summaries & search
    assert!(store.get_workstream_by_id_or_slug("missing").unwrap().is_none());
    assert_eq!(
        store.get_workstream_by_id_or_slug("ws-active").unwrap().unwrap().id,
        "ws1"
    );
    assert_eq!(store.list_workstreams(None, &ScopeFilter::All).unwrap().len(), 2);
    assert_eq!(
        store
            .list_workstreams(Some("active"), &ScopeFilter::All)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(store.list_workstream_refs("ws1").unwrap().len(), 2);

    let all_summaries = store
        .list_workstream_summaries(None, &ScopeFilter::All)
        .unwrap();
    assert_eq!(all_summaries.len(), 2);
    let active_summaries = store
        .list_workstream_summaries(Some("active"), &ScopeFilter::All)
        .unwrap();
    assert_eq!(active_summaries.len(), 1);
    assert!(active_summaries[0].has_canvas);
    assert_eq!(active_summaries[0].refs_count, 2);
    assert_eq!(active_summaries[0].open_todos_count, 1);
    assert_eq!(active_summaries[0].cautions_count, 1);
    assert_eq!(active_summaries[0].caution_preview, "C1");
    let pending_corrs = store
        .list_workstream_pending_corrections("ws1", "ws-active", 5)
        .unwrap();
    assert_eq!(pending_corrs.len(), 1);
    assert_eq!(pending_corrs[0].id, "lrn1");
    assert_eq!(
        store
            .list_workstream_summaries(Some(""), &ScopeFilter::All)
            .unwrap()
            .len(),
        2
    );

    let (refs_all, refs_total) = store.search_workstream_refs("ws1", None, 10, 0).unwrap();
    assert_eq!(refs_total, 2);
    assert_eq!(refs_all.len(), 2);
    let (refs_blank, _) = store.search_workstream_refs("ws1", Some("  "), 10, 0).unwrap();
    assert_eq!(refs_blank.len(), 2);
    let (refs_q, refs_q_total) = store
        .search_workstream_refs("ws1", Some("design"), 10, 0)
        .unwrap();
    assert_eq!(refs_q_total, 1);
    assert_eq!(refs_q[0].name, "architecture.md");

    assert!(store.get_workstream_ref("ws1", "missing").unwrap().is_none());
    assert_eq!(
        store
            .get_workstream_ref("ws1", "architecture.md")
            .unwrap()
            .unwrap()
            .id,
        "r1"
    );

    // Todos (verify default ordering: open before done, newest updated_at first ahead of older higher-priority todos)
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::TodoUpsert {
                id: "td3".into(),
                workstream_id: Some("ws1".into()),
                title: "Newer P2 task".into(),
                description: "".into(),
                status: "inbox".into(),
                priority: 2,
                due_at: None,
                source: "user".into(),
                blocker_reason: "".into(),
                tags: vec![],
                attachments: vec![],
                timestamp: ts3.clone(),
            }],
        )
        .unwrap();

    let all_todos = store.list_todos(None, None, 10, &ScopeFilter::All).unwrap();
    assert_eq!(all_todos.len(), 3);
    assert_eq!(all_todos[0].id, "td3");
    assert_eq!(all_todos[1].id, "td1");
    assert_eq!(all_todos[2].id, "td2");
    assert_eq!(
        store
            .list_todos(Some("ws1"), Some("open"), 10, &ScopeFilter::All)
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        store
            .list_todos(Some("ws1"), Some("done"), 10, &ScopeFilter::All)
            .unwrap()
            .len(),
        1
    );
    assert!(store.get_todo("missing").unwrap().is_none());
    assert_eq!(store.get_todo("td1").unwrap().unwrap().title, "Open task");

    // Learnings
    assert_eq!(store.list_learnings(None, 10).unwrap().len(), 2);
    assert_eq!(store.list_learnings(Some("inbox"), 10).unwrap().len(), 1);
    assert_eq!(
        store.find_learning_id_by_external_dl_id("DL-001").unwrap(),
        Some("lrn1".into())
    );
    assert!(store
        .find_learning_id_by_external_dl_id("DL-MISSING")
        .unwrap()
        .is_none());

    let (lrn_all, lrn_tot, lrn_counts) = store
        .search_learnings(None, Some("all"), Some("all"), Some(""), 10, 0, &ScopeFilter::All)
        .unwrap();
    assert_eq!(lrn_tot, 2);
    assert_eq!(lrn_all.len(), 2);
    assert_eq!(lrn_counts.get("inbox"), Some(&1));
    let (lrn_filtered, lrn_ftot, _) = store
        .search_learnings(
            Some("schema"),
            Some("inbox"),
            Some("correction"),
            Some("ws-active"),
            10,
            0,
            &ScopeFilter::All,
        )
        .unwrap();
    assert_eq!(lrn_ftot, 1);
    assert_eq!(lrn_filtered[0].id, "lrn1");

    // Timeline
    assert_eq!(store.list_timeline(None, 10, &ScopeFilter::All).unwrap().len(), 1);
    assert_eq!(
        store
            .list_timeline(Some("ws1"), 10, &ScopeFilter::All)
            .unwrap()
            .len(),
        1
    );

    // Assets
    assert!(store.get_asset("missing").unwrap().is_none());
    assert_eq!(
        store.get_asset("asset://telemetry/metrics").unwrap().unwrap().id,
        "as1"
    );
    assert_eq!(
        store.list_assets(None, None, 10, &ScopeFilter::All).unwrap().len(),
        1
    );
    assert_eq!(
        store
            .list_assets(Some("metrics"), Some("dataset"), 10, &ScopeFilter::All)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        store
            .list_assets(Some("  "), None, 10, &ScopeFilter::All)
            .unwrap()
            .len(),
        1
    );

    // Recipes
    let recipes = store.list_recipes(10).unwrap();
    assert_eq!(recipes.len(), 1);
    assert_eq!(recipes[0].uri, "recipe://telemetry/rollups");

    // Eval cases + runs
    assert_eq!(store.list_eval_cases(10).unwrap().len(), 1);
    assert_eq!(
        store.get_eval_case("eval.schema.1").unwrap().unwrap().id,
        "ec1"
    );
    assert!(store.get_eval_case("missing").unwrap().is_none());
    let run_id = store
        .record_eval_run(
            "eval.schema.1",
            "personal",
            "pass",
            "tr1",
            &serde_json::json!({"verdict": "pass"}),
        )
        .unwrap();
    assert!(!run_id.is_empty());
    let blank_run_id = store
        .record_eval_run(
            "eval.schema.1",
            "   ",
            "pass",
            "tr1",
            &serde_json::json!({"verdict": "pass"}),
        )
        .unwrap();
    assert!(!blank_run_id.is_empty());
    assert_eq!(store.latest_eval_runs(10).unwrap().len(), 1);
    let (ev_all, ev_tot) = store
        .search_eval_cases(None, Some("all"), 10, 0, &ScopeFilter::All)
        .unwrap();
    assert_eq!(ev_tot, 1);
    assert_eq!(ev_all.len(), 1);
    let (ev_filt, ev_ftot) = store
        .search_eval_cases(Some("schema"), Some("active"), 10, 0, &ScopeFilter::All)
        .unwrap();
    assert_eq!(ev_ftot, 1);
    assert_eq!(ev_filt[0].case_id, "eval.schema.1");

    // Recall traces
    assert!(store.get_recall_trace("missing").unwrap().is_none());
    assert_eq!(
        store.get_recall_trace("tr1").unwrap().unwrap().outcome,
        "hit"
    );
    assert_eq!(store.list_recall_traces(10).unwrap().len(), 1);

    // Unified activity (timeline + learning with empty summary + learning with summary + memories)
    let activity = store.list_unified_activity(50, &ScopeFilter::All).unwrap();
    assert!(activity.iter().any(|a| a.source_type == "timeline"));
    assert!(activity.iter().any(|a| a.source_type == "learning" && a.title == "DL-002"));
    assert!(activity
        .iter()
        .any(|a| a.source_type == "learning" && a.title == "Always validate schema"));
    assert!(activity.iter().any(|a| a.source_type == "memory"));

    // Reflection proposals
    assert_eq!(
        store
            .list_reflection_proposals(None, 10, &ScopeFilter::All)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        store
            .list_reflection_proposals(Some("all"), 10, &ScopeFilter::All)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        store
            .list_reflection_proposals(Some("pending"), 10, &ScopeFilter::All)
            .unwrap()
            .len(),
        1
    );
    assert!(store.get_reflection_proposal("missing").unwrap().is_none());
    assert_eq!(
        store.get_reflection_proposal("rp1").unwrap().unwrap().title,
        "Link child"
    );

    // Scope isolation, list_scopes, merge_scope, & entity_history
    let blank_sess = store
        .upsert_session("ses_blank_scope", "cli", "/tmp", "/tmp", "   ")
        .unwrap();
    assert_eq!(blank_sess.scope_id, "personal");
    let scopes = store.list_scopes().unwrap();
    assert!(scopes.iter().any(|s| s.scope_id == "personal" && s.memory_count >= 1));
    assert!(store
        .list_workstreams(
            None,
            &ScopeFilter::Exact {
                scope_id: "project:empty".into()
            }
        )
        .unwrap()
        .is_empty());
    assert!(store
        .merge_scope("personal", "personal", ActorRef::default())
        .is_err());
    let merged = store
        .merge_scope("personal", "project:migrated", ActorRef::default())
        .unwrap();
    assert_eq!(merged["ok"], true);
    let scopes_after = store.list_scopes().unwrap();
    assert!(scopes_after
        .iter()
        .any(|s| s.scope_id == "project:migrated" && s.workstream_count == 2));
    assert!(store.entity_history("   ", 10).unwrap().is_empty());
    let hist = store.entity_history("ws-active", 5).unwrap();
    assert!(!hist.is_empty());
    let mem_hist = store.entity_history("mem.active", 5).unwrap();
    assert!(!mem_hist.is_empty());
    let hist_cap = store.entity_history("project:migrated", 1).unwrap();
    assert_eq!(hist_cap.len(), 1);

    // Clean out the rogue injected edge/set item first, verify doctor_verify ok == true + dangling active load_next + skipped inactive node
    {
        let conn = Connection::open(dir.path().join("cache/index.db")).unwrap();
        conn.execute(
            "DELETE FROM memory_set_items WHERE field = 'unknown_field'",
            [],
        )
        .unwrap();
        conn.execute(
            "DELETE FROM memory_edges WHERE kind = 'unknown_edge_kind'",
            [],
        )
        .unwrap();
    }
    let clean_doc = store.doctor_verify().unwrap();
    assert!(clean_doc.ok);
    assert!(clean_doc.count_mismatches.is_empty());
    assert_eq!(
        clean_doc.dangling_active_load_next,
        vec!["mem.active -> mem.dangling".to_string()]
    );

    // Inject a rogue row into live cache/index.db to verify doctor_verify detects count_mismatches!
    {
        let conn = Connection::open(dir.path().join("cache/index.db")).unwrap();
        conn.execute(
            "INSERT INTO todos(id, scope_id, title, revision, hlc_sort, created_at, updated_at, deleted)
             VALUES (?1, 'personal', 'rogue', 'r', '0', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', 0)",
            params!["rogue_todo"],
        )
        .unwrap();
    }
    let bad_doc = store.doctor_verify().unwrap();
    assert!(!bad_doc.ok);
    assert!(bad_doc
        .count_mismatches
        .iter()
        .any(|m| m.starts_with("todos:")));

    // Confirm Value import used for clean compile check
    let _v: Value = json!(bad_doc);
}

#[test]
fn store_live_config_credentials_asset_candidates_and_source_lookup() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    // live_config & live_credentials reflect disk changes without restart
    assert_eq!(store.live_config().device_label, store.config().device_label);
    assert!(store.live_credentials().mounts.is_empty());
    fs::write(
        dir.path().join("config.toml"),
        "device_label = \"reloaded-mac\"\n",
    )
    .unwrap();
    assert_eq!(store.live_config().device_label, "reloaded-mac");

    // Register a directory asset + file asset to test find_asset_by_source_or_prefix
    let ts = now_utc_rfc3339();
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![
                OpPayload::AssetUpsert {
                    id: "ast_dir".into(),
                    uri: "dataset://fs/events".into(),
                    title: "Events Dir".into(),
                    description: String::new(),
                    kind: "parquet_dataset".into(),
                    storage_mode: "external".into(),
                    source_url: "file:///data/ops/events".into(),
                    mount_name: "local_fs".into(),
                    remote_prefix: "/data/ops/events".into(),
                    local_blob_sha256: String::new(),
                    mime_type: "inode/directory".into(),
                    byte_size: 2048,
                    object_count: 10,
                    etag: "e1".into(),
                    schema: json!({}),
                    descriptor: Default::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: ts.clone(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_analytics".into(),
                    uri: "dataset://bkt/analytics".into(),
                    title: "S3 Analytics".into(),
                    description: String::new(),
                    kind: "parquet_dataset".into(),
                    storage_mode: "external".into(),
                    source_url: "s3://bkt/analytics/".into(),
                    mount_name: "s3:bkt".into(),
                    remote_prefix: "analytics/".into(),
                    local_blob_sha256: String::new(),
                    mime_type: "inode/directory".into(),
                    byte_size: 4096,
                    object_count: 5,
                    etag: "e2".into(),
                    schema: json!({}),
                    descriptor: Default::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: ts,
                },
            ],
        )
        .unwrap();

    assert!(store.find_asset_by_source_or_prefix("   ").unwrap().is_none());
    assert_eq!(
        store
            .find_asset_by_source_or_prefix("/data/ops/events")
            .unwrap()
            .unwrap()
            .id,
        "ast_dir"
    );
    assert_eq!(
        store
            .find_asset_by_source_or_prefix("/data/ops/events/2026/batch.parquet")
            .unwrap()
            .unwrap()
            .id,
        "ast_dir"
    );
    assert_eq!(
        store
            .find_asset_by_source_or_prefix("s3://bkt/analytics/")
            .unwrap()
            .unwrap()
            .id,
        "ast_analytics"
    );
    assert_eq!(
        store
            .find_asset_by_source_or_prefix("s3://bkt/analytics/sub/part.parquet")
            .unwrap()
            .unwrap()
            .id,
        "ast_analytics"
    );
    assert!(store
        .find_asset_by_source_or_prefix("/unrelated/path.csv")
        .unwrap()
        .is_none());

    // Asset candidate lifecycle: record -> bump -> dismiss (stays dismissed) -> list -> mark indexed
    assert!(store
        .record_asset_candidate(
            "/Users/alice/Downloads/metrics.csv",
            "file",
            "csv",
            1024,
            "ses_1",
            "/Users/alice",
            "Analytics/Series",
        )
        .unwrap());
    assert!(store
        .record_asset_candidate(
            "/Users/alice/Downloads/metrics.csv",
            "file",
            "csv",
            2048,
            "ses_1",
            "/Users/alice",
            "",
        )
        .unwrap());
    assert!(store
        .record_asset_candidate(
            "/Users/alice/Reports/q1/summary.pdf",
            "file",
            "pdf",
            512,
            "ses_2",
            "/Users/alice/Reports",
            "Research/Reports",
        )
        .unwrap());

    let pending = store.list_asset_candidates(Some("pending"), 50).unwrap();
    assert_eq!(pending.len(), 2);
    let cand = pending
        .iter()
        .find(|c| c.path == "/Users/alice/Downloads/metrics.csv")
        .unwrap();
    assert_eq!(cand.seen_count, 2);
    assert_eq!(cand.byte_size, 2048);
    assert_eq!(cand.suggested_virtual_path, "Analytics/Series");

    // Dismissing preserves status even if touched again
    assert!(store
        .set_asset_candidate_status("/Users/alice/Downloads/metrics.csv", "dismissed")
        .unwrap());
    assert!(!store
        .set_asset_candidate_status("/Users/alice/does_not_exist.csv", "dismissed")
        .unwrap());
    assert!(!store
        .record_asset_candidate(
            "/Users/alice/Downloads/metrics.csv",
            "file",
            "csv",
            2048,
            "ses_1",
            "/Users/alice",
            "",
        )
        .unwrap());

    assert_eq!(store.list_asset_candidates(Some("pending"), 50).unwrap().len(), 1);
    assert_eq!(store.list_asset_candidates(None, 50).unwrap().len(), 2);
    assert_eq!(store.list_asset_candidates(Some("all"), 50).unwrap().len(), 2);

    // mark_candidates_indexed_for_source: empty -> 0, directory prefix -> marks child pending candidate
    assert_eq!(store.mark_candidates_indexed_for_source("  ").unwrap(), 0);
    assert_eq!(
        store
            .mark_candidates_indexed_for_source("file:///Users/alice/Reports/")
            .unwrap(),
        1
    );
    assert!(store.list_asset_candidates(Some("pending"), 50).unwrap().is_empty());

    // Unnudged candidate listing, one-time nudge marking, external hints, and orphan MCP session correlation
    store
        .record_asset_candidate(
            "/Users/alice/Data/sales.csv",
            "file",
            "csv",
            4096,
            "hook_s1",
            "/Users/alice/Data",
            "Business/Sales",
        )
        .unwrap();
    assert_eq!(store.list_unnudged_asset_candidates(Some("hook_s1"), 10).unwrap().len(), 1);
    assert_eq!(store.list_unnudged_asset_candidates(None, 10).unwrap().len(), 1);
    assert_eq!(store.mark_asset_candidates_nudged(&[]).unwrap(), 0);
    assert_eq!(
        store
            .mark_asset_candidates_nudged(&["/Users/alice/Data/sales.csv".into()])
            .unwrap(),
        1
    );
    assert!(store.list_unnudged_asset_candidates(Some("hook_s1"), 10).unwrap().is_empty());

    assert!(!store.record_session_external_hint("hook_s1", "  ").unwrap());
    assert!(store.record_session_external_hint("hook_s1", "AWS S3 / R2").unwrap());
    assert!(!store.record_session_external_hint("hook_s1", "AWS S3 / R2").unwrap());
    assert_eq!(
        store.take_session_external_hints("hook_s1").unwrap(),
        vec!["AWS S3 / R2".to_string()]
    );
    assert!(store.take_session_external_hints("hook_s1").unwrap().is_empty());
}

#[test]
fn hydrated_cache_and_data_plane_hydration_methods() {
    use kernel_core::models::HydratedCacheEntry;

    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    assert_eq!(store.hydrated_cache_dir(), dir.path().join("cache").join("hydrated"));
    assert!(store.get_hydrated_cache_entry("missing").unwrap().is_none());

    let mk = |key: &str, asset: &str, bytes: i64, pinned: bool, ts: &str| HydratedCacheEntry {
        cache_key: key.into(),
        asset_id: asset.into(),
        source_url: format!("s3://bucket/{key}"),
        bucket: "bucket".into(),
        object_key: format!("data/{key}"),
        etag: "etag1".into(),
        rel_path: format!("ab/{key}"),
        byte_size: bytes,
        pinned,
        created_at: ts.into(),
        last_accessed_at: ts.into(),
    };

    store
        .upsert_hydrated_cache_entry(&mk("k1", "ast_1", 100, false, "2026-01-01T00:00:01Z"))
        .unwrap();
    store
        .upsert_hydrated_cache_entry(&mk("k2", "ast_2", 200, true, "2026-01-01T00:00:02Z"))
        .unwrap();
    store
        .upsert_hydrated_cache_entry(&mk("k3", "ast_3", 150, false, "2026-01-01T00:00:03Z"))
        .unwrap();

    // Touch k1 so k3 becomes oldest unpinned
    store
        .touch_hydrated_cache_entry("k1", "2026-01-01T00:00:09Z")
        .unwrap();
    let fetched = store.get_hydrated_cache_entry("k1").unwrap().unwrap();
    assert_eq!(fetched.last_accessed_at, "2026-01-01T00:00:09Z");
    assert_eq!(store.list_hydrated_cache_entries().unwrap().len(), 3);

    // Budget fits all 450 bytes -> no eviction
    assert!(store.evict_unpinned_cache_entries(500, false).unwrap().is_empty());

    // Budget 320 bytes -> evicts k3 (150 bytes, oldest unpinned), total becomes 300 <= 320
    let ev1 = store.evict_unpinned_cache_entries(320, false).unwrap();
    assert_eq!(ev1, vec![("ab/k3".to_string(), 150)]);

    // Pin/unpin by asset_id and cache_key
    assert_eq!(store.set_hydrated_cache_pin("ast_1", true).unwrap(), 1);
    assert!(store.get_hydrated_cache_entry("k1").unwrap().unwrap().pinned);
    assert_eq!(store.set_hydrated_cache_pin("k1", false).unwrap(), 1);
    assert!(!store.get_hydrated_cache_entry("k1").unwrap().unwrap().pinned);

    // Force-evict unpinned leaves pinned k2 intact
    let ev2 = store.evict_unpinned_cache_entries(10_000, true).unwrap();
    assert_eq!(ev2, vec![("ab/k1".to_string(), 100)]);
    assert_eq!(store.list_hydrated_cache_entries().unwrap().len(), 1);

    // Explicit remove cleans remaining entry
    store.remove_hydrated_cache_entry("k2").unwrap();
    assert!(store.list_hydrated_cache_entries().unwrap().is_empty());

    // Data plane upload ledger
    assert!(!store.is_data_plane_uploaded("chunk:1").unwrap());
    assert_eq!(store.count_data_plane_uploads().unwrap(), (0, 0));
    store
        .record_data_plane_upload(
            "chunk:1",
            "transcripts/s1/c1.jsonl.zst.enc",
            "transcript_chunk",
            "abc123",
            512,
            true,
        )
        .unwrap();
    assert!(store.is_data_plane_uploaded("chunk:1").unwrap());
    assert_eq!(store.count_data_plane_uploads().unwrap(), (1, 512));

    // Transcript chunk hydration: simulate a remote-only chunk op (blob not on disk yet)
    let raw_turn = serde_json::json!({
        "turn_id": "turn_remote_1",
        "session_id": "ses_remote_1",
        "workstream_id": null,
        "host": "codex",
        "turn_index": 0,
        "source_seq": 1,
        "role": "user",
        "phase": "final_answer",
        "timestamp": "2026-01-18T00:00:00Z",
        "content": "Hydrated remote transcript memory check",
        "tool_calls": [],
        "signal_tags": ["decision"],
        "redacted": false,
        "char_len": 39
    });
    let jsonl = format!("{}\n", serde_json::to_string(&raw_turn).unwrap());
    let compressed = zstd::encode_all(jsonl.as_bytes(), 3).unwrap();
    let expected_hash = blake3::hash(&compressed).to_hex().to_string();
    let blob_rel = "blobs/transcripts/ses_remote_1/chunk_0001.jsonl.zst";

    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TranscriptChunkRecorded {
                chunk_id: "chk_remote_1".into(),
                session_id: "ses_remote_1".into(),
                host: "codex".into(),
                cwd: "/tmp/demo".into(),
                repo_root: "/tmp/demo".into(),
                workstream_id: None,
                blob_rel_path: blob_rel.into(),
                blake3_hash: expected_hash.clone(),
                start_turn_index: 0,
                end_turn_index: 0,
                turn_count: 1,
                user_turn_count: 1,
                signal_count: 1,
                first_ts: "2026-01-18T00:00:00Z".into(),
                last_ts: "2026-01-18T00:00:00Z".into(),
                timestamp: "2026-01-18T00:00:00Z".into(),
            }],
        )
        .unwrap();

    let chunks = store.list_transcript_chunks_for_sync().unwrap();
    assert_eq!(chunks.len(), 1);
    assert!(!chunks[0].indexed_local);

    // Path traversal rejected
    assert!(store
        .hydrate_local_transcript_chunk("chk_remote_1", "../escape.zst", &expected_hash, &compressed)
        .is_err());
    // Corrupt BLAKE3 rejected fail-closed
    assert!(store
        .hydrate_local_transcript_chunk("chk_remote_1", blob_rel, "bad_hash", &compressed)
        .is_err());
    assert!(!store.store_dir().join(blob_rel).exists());

    // Valid hydration writes blob, indexes turns + FTS5, flips indexed_local = 1, keeps doctor green!
    let n_turns = store
        .hydrate_local_transcript_chunk("chk_remote_1", blob_rel, &expected_hash, &compressed)
        .unwrap();
    assert_eq!(n_turns, 1);
    assert!(store.store_dir().join(blob_rel).exists());
    let chunks_after = store.list_transcript_chunks_for_sync().unwrap();
    assert!(chunks_after[0].indexed_local);

    let turns = store.read_transcript_turns("ses_remote_1", 0, 10).unwrap();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].content, "Hydrated remote transcript memory check");
    assert_eq!(store.local_indexed_turn_stats("ses_remote_1").unwrap(), (1, 0));
    let fts_cnt: i64 = store
        .open_read_conn()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM transcript_turns_fts WHERE session_id = 'ses_remote_1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(fts_cnt, 1);
    assert!(store.doctor_verify().unwrap().ok);
}

#[test]
fn split_memory_and_data_dir_namespace_layout_and_strict_credentials() {
    let tmp = tempfile::tempdir().unwrap();
    let global_home = tmp.path().join("global-home");
    let mem_dir = tmp.path().join("analytics-memory");
    let data_dir = tmp.path().join("analytics-data");
    std::fs::create_dir_all(&global_home).unwrap();

    let mut cfg = kernel_core::config::Config::default();
    cfg.mounts.insert(
        "personal_storage".into(),
        kernel_core::config::MountConfig {
            backend: "s3".into(),
            bucket: "personal-bkt".into(),
            region: "us-east-1".into(),
            access_mode: "read_write".into(),
            ..kernel_core::config::MountConfig::default()
        },
    );
    let mut ns_cfg = kernel_core::config::SpaceConfig::default();
    ns_cfg.label = "Analytics Split".into();
    ns_cfg.memory_dir = mem_dir.to_string_lossy().to_string();
    ns_cfg.data_dir = data_dir.to_string_lossy().to_string();
    ns_cfg.mounts.insert(
        "telemetry_s3".into(),
        kernel_core::config::MountConfig {
            backend: "s3".into(),
            bucket: "telemetry-bkt".into(),
            region: "us-west-2".into(),
            ..kernel_core::config::MountConfig::default()
        },
    );
    cfg.spaces.insert("analytics".into(), ns_cfg);
    cfg.save(&global_home).unwrap();

    let mut creds = kernel_core::config::CredentialsFile::default();
    creds.mounts.insert(
        "personal_storage".into(),
        kernel_core::config::MountCredentials {
            access_key_id: "p-id".into(),
            secret_access_key: "p-key".into(),
            region: "us-east-1".into(),
            endpoint: String::new(),
        },
    );
    let mut q_creds = kernel_core::config::SpaceCredentials::default();
    q_creds.mounts.insert(
        "telemetry_s3".into(),
        kernel_core::config::MountCredentials {
            access_key_id: "q-id".into(),
            secret_access_key: "q-key".into(),
            region: "us-west-2".into(),
            endpoint: String::new(),
        },
    );
    creds.spaces.insert("analytics".into(), q_creds);
    creds.save_secure(&global_home).unwrap();

    let paths =
        kernel_core::space::resolve_space_paths(&global_home, &cfg, "analytics").unwrap();
    let layout = kernel_store::StoreLayout::for_space(&global_home, &paths);
    let store = Store::open_with_layout(layout).unwrap();

    assert_eq!(store.space_id(), "analytics");
    assert_eq!(store.global_home(), global_home.as_path());
    assert_eq!(store.home(), mem_dir.as_path());
    assert_eq!(store.data_dir(), data_dir.as_path());
    assert_eq!(store.data_store_dir(), data_dir.join("store").as_path());
    assert_eq!(store.hydrated_cache_dir(), data_dir.join("cache/hydrated"));
    assert_eq!(store.run_dir(), global_home.join("run").as_path());

    // Strict config & credentials isolation
    let live_cfg = store.live_config();
    assert!(live_cfg.mounts.contains_key("telemetry_s3"));
    assert!(!live_cfg.mounts.contains_key("personal_storage"));
    let live_creds = store.live_credentials();
    assert_eq!(live_creds.find_mount("telemetry_s3", "").unwrap().access_key_id, "q-id");
    assert!(live_creds.find_mount("personal_storage", "").is_none());

    // Write managed blob -> lands strictly inside data_dir, NOT memory_dir
    let hash = store.write_managed_blob(b"split-data-payload").unwrap();
    let blob_path = store.managed_blob_path(&hash);
    assert!(blob_path.starts_with(&data_dir));
    assert!(blob_path.exists());
    assert!(!mem_dir.join("store/blobs/sha256").exists());

    // Write Control Plane op -> lands strictly inside memory_dir/store/ops
    store
        .commit_ops(
            ActorRef {
                kind: "user".into(),
                client: "test".into(),
                session_id: None,
            },
            Some("personal"),
            vec![OpPayload::TimelineAppend {
                id: "tml_split_1".into(),
                workstream_id: None,
                todo_id: None,
                kind: "note".into(),
                summary: "Split namespace memory op".into(),
                details: String::new(),
                files: vec![],
                commit_sha: String::new(),
                metadata: serde_json::json!({}),
                timestamp: "2026-01-19T00:00:00Z".into(),
            }],
        )
        .unwrap();
    store.seal_wal().unwrap();
    assert!(mem_dir.join("store/ops").exists());
    assert!(data_dir.join("cache/tables.db").exists());
    assert!(store.doctor_verify().unwrap().ok);
}

#[test]
fn store_covers_remote_prefix_lookup_daily_lww_multi_turn_and_purge_without_dir() {
    use kernel_core::hlc::Hlc;
    use kernel_core::models::AssetDescriptor;
    use kernel_core::ops::OpEnvelope;

    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    // 1. find_asset_by_source_or_prefix matching child under remote_prefix
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::AssetUpsert {
                id: "ast_pref_1".into(),
                uri: "asset://s3/b/raw".into(),
                title: "raw".into(),
                description: "raw".into(),
                kind: "parquet_dataset".into(),
                storage_mode: "external".into(),
                source_url: "s3://bucket-a/other".into(),
                mount_name: "m".into(),
                remote_prefix: "datasets/raw".into(),
                local_blob_sha256: String::new(),
                mime_type: "inode/directory".into(),
                byte_size: 10,
                object_count: 1,
                etag: "e".into(),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: "2026-01-19T00:00:00Z".into(),
            }],
        )
        .unwrap();
    let matched = store
        .find_asset_by_source_or_prefix("datasets/raw/2026/part.parquet")
        .unwrap();
    assert_eq!(matched.unwrap().id, "ast_pref_1");

    // 2. Daily transcript with two user turns preserves first_user_preview on second turn
    let src = dir.path().join("two_turns.jsonl");
    std::fs::write(
        &src,
        concat!(
            "{\"role\":\"user\",\"timestamp\":\"2026-01-19T01:00:00Z\",\"content\":\"First user message\"}\n",
            "{\"role\":\"user\",\"timestamp\":\"2026-01-19T01:05:00Z\",\"content\":\"Second user message\"}\n"
        ),
    )
    .unwrap();
    store
        .ingest_transcript_file(
            &src,
            "generic",
            Some("ses_two_user_turns"),
            None,
            "/tmp/repo",
            "/tmp/repo",
            ActorRef::default(),
        )
        .unwrap();
    let day = store
        .daily_detail("2026-01-19", "2026-01-19", 0, &ScopeFilter::All, true)
        .unwrap();
    assert_eq!(day.sessions[0].preview, "First user message");
    assert_eq!(day.sessions[0].latest_preview, "Second user message");
    assert_eq!(day.sessions[0].user_turn_count, 2);

    let subagent_src = dir.path().join("two_assistant_turns.jsonl");
    std::fs::write(
        &subagent_src,
        concat!(
            "{\"role\":\"assistant\",\"timestamp\":\"2026-01-19T02:00:00Z\",\"content\":\"First assistant step\"}\n",
            "{\"role\":\"assistant\",\"timestamp\":\"2026-01-19T02:05:00Z\",\"content\":\"Final assistant report\"}\n"
        ),
    )
    .unwrap();
    store
        .ingest_transcript_file(
            &subagent_src,
            "generic",
            Some("ses_two_assistant_turns"),
            None,
            "/tmp/repo",
            "/tmp/repo",
            ActorRef::default(),
        )
        .unwrap();
    let day_after = store
        .daily_detail("2026-01-19", "2026-01-19", 0, &ScopeFilter::All, true)
        .unwrap();
    let sub_ses = day_after
        .sessions
        .iter()
        .find(|s| s.session_id == "ses_two_assistant_turns")
        .unwrap();
    assert_eq!(sub_ses.preview, "First assistant step");
    assert_eq!(sub_ses.latest_preview, "Final assistant report");

    // 2b. Composite Workstream activity sorting & updated_at: max(w.updated_at, todo, timeline, ref)
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::WorkstreamUpsert {
                    id: "ws_comp_old".into(),
                    slug: "ws-comp-old".into(),
                    title: "Older Base Workstream".into(),
                    status: "active".into(),
                    goal: String::new(),
                    current_state: String::new(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: serde_json::json!({}),
                    repo_refs: vec![],
                    canvas_layout: serde_json::json!({}),
                    timestamp: "2026-01-20T01:00:00Z".into(),
                },
                OpPayload::WorkstreamUpsert {
                    id: "ws_comp_new".into(),
                    slug: "ws-comp-new".into(),
                    title: "Newer Base Workstream".into(),
                    status: "active".into(),
                    goal: String::new(),
                    current_state: String::new(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: serde_json::json!({}),
                    repo_refs: vec![],
                    canvas_layout: serde_json::json!({}),
                    timestamp: "2026-01-20T02:00:00Z".into(),
                },
            ],
        )
        .unwrap();
    let init_sums = store
        .list_workstream_summaries(Some("active"), &ScopeFilter::All)
        .unwrap();
    assert_eq!(init_sums[0].slug, "ws-comp-new");
    assert_eq!(init_sums[1].slug, "ws-comp-old");

    // TodoUpsert under ws_comp_old promotes ws-comp-old to #0 and updates summary.updated_at
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TodoUpsert {
                id: "tod_comp_1".into(),
                workstream_id: Some("ws_comp_old".into()),
                title: "Fresh todo bumps parent ws".into(),
                description: String::new(),
                status: "inbox".into(),
                priority: 1,
                due_at: None,
                source: "user".into(),
                blocker_reason: String::new(),
                tags: vec![],
                attachments: vec![],
                timestamp: "2026-01-20T03:00:00Z".into(),
            }],
        )
        .unwrap();
    let after_todo = store
        .list_workstream_summaries(Some("active"), &ScopeFilter::All)
        .unwrap();
    assert_eq!(after_todo[0].slug, "ws-comp-old");
    assert_eq!(after_todo[0].updated_at, "2026-01-20T03:00:00Z");
    assert_eq!(
        store.list_workstreams(Some("active"), &ScopeFilter::All).unwrap()[0].slug,
        "ws-comp-old"
    );

    // TimelineAppend under ws_comp_new promotes ws-comp-new back to #0
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TimelineAppend {
                id: "tml_comp_1".into(),
                timestamp: "2026-01-20T04:00:00Z".into(),
                workstream_id: Some("ws_comp_new".into()),
                todo_id: None,
                kind: "milestone".into(),
                summary: "Fresh milestone bumps parent ws".into(),
                details: String::new(),
                files: vec![],
                commit_sha: String::new(),
                metadata: serde_json::json!({}),
            }],
        )
        .unwrap();
    let after_tml = store
        .list_workstream_summaries(Some("active"), &ScopeFilter::All)
        .unwrap();
    assert_eq!(after_tml[0].slug, "ws-comp-new");
    assert_eq!(after_tml[0].updated_at, "2026-01-20T04:00:00Z");

    // WorkstreamAddRef under ws_comp_old promotes ws-comp-old to #0 again
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::WorkstreamAddRef {
                ref_id: "ref_comp_1".into(),
                workstream_id: "ws_comp_old".into(),
                name: "fresh-note.md".into(),
                description: String::new(),
                kind: "reference".into(),
                content_md: "# Fresh".into(),
                metadata: serde_json::json!({}),
                timestamp: "2026-01-20T05:00:00Z".into(),
            }],
        )
        .unwrap();
    let after_ref = store
        .list_workstream_summaries(Some("active"), &ScopeFilter::All)
        .unwrap();
    assert_eq!(after_ref[0].slug, "ws-comp-old");
    assert_eq!(after_ref[0].updated_at, "2026-01-20T05:00:00Z");

    // 3. Direct apply_ops_batch_in_tx edge cases: stale DailyNoteUpsert HLC ignored + TranscriptSessionPurged with store_dir=None
    let mut conn = rusqlite::Connection::open_in_memory().unwrap();
    kernel_store::schema::configure_and_init(&conn).unwrap();
    let tx = conn.transaction().unwrap();
    let newer = OpEnvelope {
        schema_v: 1,
        op_id: "op_dn_new".into(),
        replica_id: "r1".into(),
        hlc: Hlc {
            physical_ms: 2_000_000,
            logical: 0,
            replica_id: "r1".into(),
        },
        actor: ActorRef::default(),
        scope_id: "personal".into(),
        payload: OpPayload::DailyNoteUpsert {
            date: "2026-01-19".into(),
            headline: "Newer".into(),
            summary: String::new(),
            user_notes: String::new(),
            highlights: vec![],
            tags: vec![],
            timestamp: "2026-01-19T02:00:00Z".into(),
        },
    };
    let older = OpEnvelope {
        schema_v: 1,
        op_id: "op_dn_old".into(),
        replica_id: "r1".into(),
        hlc: Hlc {
            physical_ms: 1_000_000,
            logical: 0,
            replica_id: "r1".into(),
        },
        actor: ActorRef::default(),
        scope_id: "personal".into(),
        payload: OpPayload::DailyNoteUpsert {
            date: "2026-01-19".into(),
            headline: "Older".into(),
            summary: String::new(),
            user_notes: String::new(),
            highlights: vec![],
            tags: vec![],
            timestamp: "2026-01-19T01:00:00Z".into(),
        },
    };
    let purge = OpEnvelope {
        schema_v: 1,
        op_id: "op_purge_nodir".into(),
        replica_id: "r1".into(),
        hlc: Hlc {
            physical_ms: 3_000_000,
            logical: 0,
            replica_id: "r1".into(),
        },
        actor: ActorRef::default(),
        scope_id: "personal".into(),
        payload: OpPayload::TranscriptSessionPurged {
            session_id: "ses_nodir".into(),
            timestamp: "2026-01-19T03:00:00Z".into(),
        },
    };
    kernel_store::apply::apply_ops_batch_in_tx(&tx, &[newer, older, purge]).unwrap();
    let headline: String = tx
        .query_row(
            "SELECT headline FROM daily_notes WHERE date = '2026-01-19'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(headline, "Newer");
}

#[test]
fn store_graph_reachability_deep_discussion_and_session_helpers() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    // 1. Graph reachability: init -> child -> grandchild (reachable), standalone island & related-only (unreachable), archived (ignored)
    let ts = now_utc_rfc3339();
    let mk_mem = |id: &str, key: &str, _scope: &str, is_init: bool, status: &str| {
        OpPayload::MemoryUpsert {
            id: id.into(),
            key: key.into(),
            name: key.into(),
            title: key.into(),
            layer: "detailed".into(),
            status: status.into(),
            is_init,
            freshness_profile: "conceptual".into(),
            description: "desc".into(),
            body: "body".into(),
            base_op_id: String::new(),
            pattern_key: String::new(),
            component: String::new(),
            kind: String::new(),
            stage: String::new(),
            actionability: String::new(),
            recurrence_count: 1,
            last_updated_at: ts.clone(),
            last_confirmed_at: Some(ts.clone()),
            verification_status: "verified".into(),
            provenance: json!({}),
        }
    };
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                mk_mem("m_root", "personal.root", "personal", true, "active"),
                mk_mem("m_child", "personal.child", "personal", false, "active"),
                mk_mem("m_grand", "personal.grand", "personal", false, "active"),
                mk_mem("m_island", "personal.island", "personal", false, "active"),
                mk_mem("m_rel_only", "personal.rel-only", "personal", false, "active"),
                mk_mem("m_arch", "personal.archived", "personal", false, "archived"),
                OpPayload::EdgeAdd {
                    src_id: "personal.root".into(),
                    kind: EdgeKind::LoadNext,
                    dst_id: "personal.child".into(),
                },
                OpPayload::EdgeAdd {
                    src_id: "personal.child".into(),
                    kind: EdgeKind::LoadNext,
                    dst_id: "personal.grand".into(),
                },
                OpPayload::EdgeAdd {
                    src_id: "personal.root".into(),
                    kind: EdgeKind::Related,
                    dst_id: "personal.rel-only".into(),
                },
            ],
        )
        .unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:other"),
            vec![
                mk_mem("m_other", "other.child", "project:other", false, "active"),
                OpPayload::EdgeAdd {
                    src_id: "personal.root".into(),
                    kind: EdgeKind::LoadNext,
                    dst_id: "other.child".into(),
                },
            ],
        )
        .unwrap();

    let g = store.graph();
    let personal_filter = ScopeFilter::Exact {
        scope_id: "personal".into(),
    };
    let reach = g.reachable_from_init(&personal_filter);
    assert!(reach.contains("personal.root"));
    assert!(reach.contains("personal.child"));
    assert!(reach.contains("personal.grand"));
    assert!(!reach.contains("other.child"));
    assert!(!reach.contains("personal.island"));
    assert!(!reach.contains("personal.rel-only"));
    let orphans = g.unreachable_active_keys(&personal_filter);
    assert_eq!(
        orphans,
        vec![
            "personal.island".to_string(),
            "personal.rel-only".to_string()
        ]
    );

    // 2. Deep-discussion signal detection: long prose tagged, long stacktrace dump NOT tagged, short NOT tagged
    let prose = "Architectural trade-off analysis for persistent local-first memory graphs and cognitive recall loops. ".repeat(16);
    let stacktrace = (0..30)
        .map(|i| format!("    at crate::module::fn_{} (src/lib.rs:{})", i, i + 10))
        .collect::<Vec<_>>()
        .join("\n");
    let tr_file = dir.path().join("deep_discussion.jsonl");
    fs::write(
        &tr_file,
        format!(
            "{}\n{}\n{}\n{}\n",
            json!({"role":"user","timestamp":"2026-01-19T04:00:00Z","content":"Explain cognitive memory graph tradeoffs."}),
            json!({"role":"assistant","timestamp":"2026-01-19T04:01:00Z","content": prose}),
            json!({"role":"assistant","timestamp":"2026-01-19T04:02:00Z","content": stacktrace}),
            json!({"role":"assistant","timestamp":"2026-01-19T04:03:00Z","content": "Short summary reply."}),
        ),
    )
    .unwrap();
    store
        .ingest_transcript_file(
            &tr_file,
            "generic",
            Some("ses_deep_prose"),
            None,
            "",
            "",
            ActorRef::default(),
        )
        .unwrap();
    let turns = store.read_transcript_turns("ses_deep_prose", 0, 10).unwrap();
    assert!(turns[1].signal_tags.contains(&"deep_discussion".to_string()));
    assert!(!turns[2].signal_tags.contains(&"deep_discussion".to_string()));
    assert!(!turns[3].signal_tags.contains(&"deep_discussion".to_string()));
    assert!(kernel_store::transcript_parser::tag_turn_signals("system", "sys prompt").is_empty());

    let (total_chars, first_u, last_a) = store
        .transcript_session_detail_stats("ses_deep_prose")
        .unwrap();
    assert!(total_chars > 2500);
    assert!(first_u.contains("cognitive memory graph"));
    assert!(last_a.contains("Short summary reply"));
    assert_eq!(
        store.transcript_session_detail_stats("ses_missing").unwrap(),
        (0, String::new(), String::new())
    );
    let day = store
        .daily_detail("2026-01-19", "2026-01-19", 0, &ScopeFilter::All, true)
        .unwrap();
    assert!(day.sessions[0].deep_discussion);
    assert!(day.sessions[0].total_chars > 2500);

    // 3. Session helpers: is_repo_file_touch, unbound_nudge, last_reminded, recalled_conceptual (cap 3), no-project fallback
    assert!(!kernel_store::is_repo_file_touch(""));
    assert!(!kernel_store::is_repo_file_touch("cmd:git status"));
    assert!(kernel_store::is_repo_file_touch("src/main.rs"));

    store
        .upsert_session("ses_np", "antigravity", "", "", "personal")
        .unwrap();
    store
        .record_session_recalled_conceptual(None, Some("/"), &[])
        .unwrap();
    store
        .record_session_recalled_conceptual(
            None,
            Some("/"),
            &[
                "personal.k1".into(),
                "personal.k2".into(),
                "personal.k3".into(),
                "personal.k4".into(),
                "personal.k5".into(),
                "personal.root".into(),
                "personal.root".into(),
            ],
        )
        .unwrap();
    let s_np = store.get_session("ses_np").unwrap().unwrap();
    assert_eq!(
        s_np.recalled_conceptual_keys,
        vec![
            "personal.k2",
            "personal.k3",
            "personal.k4",
            "personal.k5",
            "personal.root"
        ]
    );

    // No-project fallback matches ses_np from "/" on ack_sessions (sets +5 cooldown)
    // and mark_cwd_sessions_persisted / mark_session_persisted (resets cooldown to 0 while keeping anchors!)
    assert_eq!(store.ack_sessions(None, Some("/")).unwrap(), 1);
    assert_eq!(
        store
            .get_session("ses_np")
            .unwrap()
            .unwrap()
            .chat_nudge_cooldown_until,
        5
    );
    store.mark_cwd_sessions_persisted("/").unwrap();
    let after_cwd_persist = store.get_session("ses_np").unwrap().unwrap();
    assert_eq!(after_cwd_persist.chat_nudge_cooldown_until, 0);
    assert_eq!(after_cwd_persist.recalled_conceptual_keys.len(), 5);
    assert_eq!(store.ack_sessions(Some("ses_np"), None).unwrap(), 1);
    assert_eq!(
        store
            .get_session("ses_np")
            .unwrap()
            .unwrap()
            .chat_nudge_cooldown_until,
        5
    );
    store.mark_session_persisted("ses_np").unwrap();
    assert_eq!(
        store
            .get_session("ses_np")
            .unwrap()
            .unwrap()
            .chat_nudge_cooldown_until,
        0
    );

    // Project session helpers: has_active_project_file_touches (missing, personal, project), unbound_nudge_sent, last_reminded_touch_count
    assert!(!store
        .has_active_project_file_touches(Some("ses_does_not_exist"), None)
        .unwrap());
    assert!(!store
        .has_active_project_file_touches(Some("ses_np"), None)
        .unwrap());
    store
        .upsert_session("ses_proj", "antigravity", "/tmp/worktree-a", "/tmp/worktree-a", "project:acme/app")
        .unwrap();
    assert!(!store
        .has_active_project_file_touches(Some("ses_proj"), None)
        .unwrap());
    store.record_session_touch("ses_proj", "src/lib.rs").unwrap();
    assert!(store
        .has_active_project_file_touches(Some("ses_proj"), None)
        .unwrap());
    assert!(store
        .has_active_project_file_touches(None, Some("/tmp/worktree-a"))
        .unwrap());
    store.mark_session_unbound_nudge_sent("ses_proj").unwrap();
    store.set_session_last_reminded_touch_count("ses_proj", 1).unwrap();
    let s_proj = store.get_session("ses_proj").unwrap().unwrap();
    assert!(s_proj.unbound_nudge_sent);
    assert_eq!(s_proj.last_reminded_touch_count, 1);

    // Also exercise bind_session_workstream when workstream row does not exist -> defaults scope_id to personal
    store
        .bind_session_workstream("ses_missing_ws_row", "ws_nonexistent_row", None)
        .unwrap();
    assert_eq!(
        store.get_session("ses_missing_ws_row").unwrap().unwrap().scope_id,
        "personal"
    );

    // Worktree scope workstream ranking: empty/personal scope -> empty; repo_ref prefix match + personal legacy repo_hint match
    assert!(store
        .list_recent_workstreams_for_scope("personal", "/tmp/x", 3)
        .unwrap()
        .is_empty());
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::WorkstreamUpsert {
                id: "ws_legacy_personal".into(),
                slug: "ws-legacy-app".into(),
                title: "Legacy Personal App WS".into(),
                status: "active".into(),
                goal: "g".into(),
                current_state: String::new(),
                cautions: vec![],
                decisions: vec![],
                blockers: vec![],
                open_questions: vec![],
                next_steps: vec![],
                touched_files: vec![],
                provenance: json!({}),
                repo_refs: vec!["/Users/dev/repos/app".into()],
                canvas_layout: json!({}),
                timestamp: "2026-01-19T03:00:00Z".into(),
            }],
        )
        .unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:acme/app"),
            vec![
                OpPayload::WorkstreamUpsert {
                    id: "ws_other_dir".into(),
                    slug: "ws-other".into(),
                    title: "Other Dir".into(),
                    status: "active".into(),
                    goal: "g".into(),
                    current_state: String::new(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({}),
                    repo_refs: vec!["/tmp/other-wt".into()],
                    canvas_layout: json!({}),
                    timestamp: "2026-01-19T05:00:00Z".into(),
                },
                OpPayload::WorkstreamUpsert {
                    id: "ws_same_dir".into(),
                    slug: "ws-same".into(),
                    title: "Same Dir".into(),
                    status: "active".into(),
                    goal: "g".into(),
                    current_state: String::new(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({}),
                    repo_refs: vec!["/tmp/worktree-a".into()],
                    canvas_layout: json!({}),
                    timestamp: "2026-01-19T04:00:00Z".into(),
                },
            ],
        )
        .unwrap();
    let ranked = store
        .list_recent_workstreams_for_scope("project:acme/app", "/tmp/worktree-a/sub", 3)
        .unwrap();
    assert_eq!(ranked.len(), 3);
    assert_eq!(ranked[0].slug, "ws-same");
    assert!(ranked.iter().any(|w| w.slug == "ws-legacy-app"));

    // Verify `get_cwd_hint_workstream` filters out `done` / `completed` workstreams and `unbind_sessions_from_workstream` clears bindings & hints
    store
        .bind_session_workstream("ses_close_test", "ws_same_dir", Some("/tmp/close-hint-dir"))
        .unwrap();
    assert_eq!(
        store
            .get_cwd_hint_workstream("/tmp/close-hint-dir")
            .unwrap()
            .unwrap()
            .id,
        "ws_same_dir"
    );
    for closed_st in ["done", "completed"] {
        store
            .commit_ops(
                ActorRef::default(),
                Some("project:acme/app"),
                vec![OpPayload::WorkstreamUpsert {
                    id: "ws_same_dir".into(),
                    slug: "ws-same".into(),
                    title: "Same Dir".into(),
                    status: closed_st.into(),
                    goal: "g".into(),
                    current_state: String::new(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({}),
                    repo_refs: vec!["/tmp/worktree-a".into()],
                    canvas_layout: json!({}),
                    timestamp: "2026-01-19T06:00:00Z".into(),
                }],
            )
            .unwrap();
        assert!(store
            .get_cwd_hint_workstream("/tmp/close-hint-dir")
            .unwrap()
            .is_none());
    }
    let unbound_n = store.unbind_sessions_from_workstream("ws_same_dir").unwrap();
    assert_eq!(unbound_n, 1);
    assert!(store
        .get_session("ses_close_test")
        .unwrap()
        .unwrap()
        .bound_workstream_id
        .is_none());
    assert!(store
        .get_cwd_hint_workstream("/tmp/close-hint-dir")
        .unwrap()
        .is_none());
}

#[test]
fn session_graph_delta_nudge_covers_drift_router_children_long_gap_self_write_and_caps() {
    use chrono::{DateTime, Duration};
    use kernel_core::models::EdgeKind;
    use kernel_core::scope::ScopeFilter;

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let scope = ScopeFilter::Exact {
        scope_id: "personal".into(),
    };
    let t0 = DateTime::parse_from_rfc3339("2026-01-19T11:45:00.000Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    let t0_iso = t0.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

    // 1. Uninitialized session initializes watermark & returns None; empty/unmatched read/write guards
    assert!(store
        .take_session_graph_delta_nudge("ses_uninit", &scope, t0)
        .unwrap()
        .is_none());
    store
        .record_session_graph_reads(Some("ses_a"), None, &[], &[])
        .unwrap();
    store
        .record_session_graph_reads(None, None, &["missing".into()], &[])
        .unwrap();
    store
        .record_session_graph_self_write(None, None, "missing")
        .unwrap();
    store
        .record_session_graph_self_write(Some("ses_a"), None, "missing")
        .unwrap();

    // Seed router + 6 initial leaves at t0
    let mut seed_ops = vec![OpPayload::MemoryUpsert {
        id: "m_router".into(),
        key: "demo.architecture".into(),
        name: "demo-arch".into(),
        title: "Architecture Router".into(),
        layer: "abstract".into(),
        status: "active".into(),
        is_init: true,
        freshness_profile: "conceptual".into(),
        description: "Root".into(),
        body: "Root".into(),
        base_op_id: String::new(),
        pattern_key: String::new(),
        component: String::new(),
        kind: String::new(),
        stage: String::new(),
        actionability: String::new(),
        recurrence_count: 1,
        last_updated_at: t0_iso.clone(),
        last_confirmed_at: None,
        verification_status: "verified".into(),
        provenance: json!({}),
    }];
    for i in 1..=6 {
        let key = format!("chaosfold.leaf{}", i);
        seed_ops.push(OpPayload::MemoryUpsert {
            id: format!("m_leaf{}", i),
            key: key.clone(),
            name: key.replace('.', "-"),
            title: format!("Leaf {}", i),
            layer: "detailed".into(),
            status: "active".into(),
            is_init: false,
            freshness_profile: "conceptual".into(),
            description: "d".into(),
            body: "v1".into(),
            base_op_id: String::new(),
            pattern_key: String::new(),
            component: String::new(),
            kind: String::new(),
            stage: String::new(),
            actionability: String::new(),
            recurrence_count: 1,
            last_updated_at: t0_iso.clone(),
            last_confirmed_at: None,
            verification_status: "verified".into(),
            provenance: json!({}),
        });
        seed_ops.push(OpPayload::EdgeAdd {
            src_id: "demo.architecture".into(),
            kind: EdgeKind::LoadNext,
            dst_id: key,
        });
    }
    store
        .commit_ops(ActorRef::default(), Some("personal"), seed_ops)
        .unwrap();

    // Session A starts at t0 and reads router + all 6 leaves (plus non-router & missing in router_keys)
    store.init_session_graph_watermark("ses_a", &t0_iso).unwrap();
    let read_keys: Vec<String> = (1..=6)
        .map(|i| format!("chaosfold.leaf{}", i))
        .chain(["demo.architecture".into(), "chaosfold.missing".into()])
        .collect();
    store
        .record_session_graph_reads(
            Some("ses_a"),
            None,
            &read_keys,
            &["demo.architecture".into(), "chaosfold.leaf1".into(), "chaosfold.missing".into()],
        )
        .unwrap();

    // 2. Self-write by Session A (both on router itself and adding a self-authored child) MUST NOT echo!
    let t_self = (t0 + Duration::minutes(5)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::MemoryUpsert {
                    id: "m_router".into(),
                    key: "demo.architecture".into(),
                    name: "demo-arch".into(),
                    title: "Architecture Router Updated By Self".into(),
                    layer: "abstract".into(),
                    status: "active".into(),
                    is_init: true,
                    freshness_profile: "conceptual".into(),
                    description: "Root".into(),
                    body: "Root v2".into(),
                    base_op_id: String::new(),
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: String::new(),
                    stage: String::new(),
                    actionability: String::new(),
                    recurrence_count: 2,
                    last_updated_at: t_self.clone(),
                    last_confirmed_at: None,
                    verification_status: "verified".into(),
                    provenance: json!({}),
                },
                OpPayload::MemoryUpsert {
                    id: "m_self_child".into(),
                    key: "chaosfold.self-child".into(),
                    name: "cf-self-child".into(),
                    title: "Self Child".into(),
                    layer: "detailed".into(),
                    status: "active".into(),
                    is_init: false,
                    freshness_profile: "conceptual".into(),
                    description: "d".into(),
                    body: "self".into(),
                    base_op_id: String::new(),
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: String::new(),
                    stage: String::new(),
                    actionability: String::new(),
                    recurrence_count: 1,
                    last_updated_at: t_self,
                    last_confirmed_at: None,
                    verification_status: "verified".into(),
                    provenance: json!({}),
                },
                OpPayload::EdgeAdd {
                    src_id: "demo.architecture".into(),
                    kind: EdgeKind::LoadNext,
                    dst_id: "chaosfold.self-child".into(),
                },
            ],
        )
        .unwrap();
    store
        .record_session_graph_self_write(Some("ses_a"), None, "demo.architecture")
        .unwrap();
    store
        .record_session_graph_self_write(Some("ses_a"), None, "chaosfold.self-child")
        .unwrap();
    assert!(store
        .take_session_graph_delta_nudge("ses_a", &scope, t0 + Duration::minutes(10))
        .unwrap()
        .is_none());

    // 3. External session modifies all 6 read leaves (active, superseded, archived -> >5 cap) & adds 2 new router children
    let t_ext = (t0 + Duration::minutes(20)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let mut ext_ops = Vec::new();
    for i in 1..=6 {
        let key = format!("chaosfold.leaf{}", i);
        let status = if i == 2 { "archived" } else { "active" };
        ext_ops.push(OpPayload::MemoryUpsert {
            id: format!("m_leaf{}", i),
            key,
            name: format!("chaosfold-leaf{}", i),
            title: format!("Leaf {} v2", i),
            layer: "detailed".into(),
            status: status.into(),
            is_init: false,
            freshness_profile: "conceptual".into(),
            description: "d".into(),
            body: "v2 external".into(),
            base_op_id: String::new(),
            pattern_key: String::new(),
            component: String::new(),
            kind: String::new(),
            stage: String::new(),
            actionability: String::new(),
            recurrence_count: 2,
            last_updated_at: t_ext.clone(),
            last_confirmed_at: None,
            verification_status: "verified".into(),
            provenance: json!({}),
        });
    }
    for (id, key, title) in [
        ("m_new1", "chaosfold.tool_a", "ToolA Benchmark"),
        ("m_new2", "chaosfold.tool_b", "ToolB Benchmark"),
    ] {
        ext_ops.push(OpPayload::MemoryUpsert {
            id: id.into(),
            key: key.into(),
            name: key.replace('.', "-"),
            title: title.into(),
            layer: "detailed".into(),
            status: "active".into(),
            is_init: false,
            freshness_profile: "conceptual".into(),
            description: "d".into(),
            body: "comp".into(),
            base_op_id: String::new(),
            pattern_key: String::new(),
            component: String::new(),
            kind: String::new(),
            stage: String::new(),
            actionability: String::new(),
            recurrence_count: 1,
            last_updated_at: t_ext.clone(),
            last_confirmed_at: None,
            verification_status: "verified".into(),
            provenance: json!({}),
        });
        ext_ops.push(OpPayload::EdgeAdd {
            src_id: "demo.architecture".into(),
            kind: EdgeKind::LoadNext,
            dst_id: key.into(),
        });
    }
    ext_ops.push(OpPayload::EdgeAdd {
        src_id: "chaosfold.tool_a".into(),
        kind: EdgeKind::Supersedes,
        dst_id: "chaosfold.leaf1".into(),
    });
    store
        .commit_ops(ActorRef::default(), Some("personal"), ext_ops)
        .unwrap();

    // Out-of-scope check returns None without consuming pending personal deltas
    let other_scope = ScopeFilter::Exact {
        scope_id: "project:unrelated".into(),
    };
    assert!(store
        .take_session_graph_delta_nudge("ses_a", &other_scope, t0 + Duration::minutes(24))
        .unwrap()
        .is_none());

    let delta1 = store
        .take_session_graph_delta_nudge("ses_a", &scope, t0 + Duration::minutes(25))
        .unwrap()
        .expect("should emit drift + router child delta");
    assert!(delta1.contains("[Chaosfold Graph Delta]"));
    assert!(delta1.contains("Updated externally since read (6):"));
    assert!(delta1.contains("(+1 more)"));
    assert!(delta1.contains("`chaosfold.leaf1` (superseded -> `chaosfold.tool_a`)"));
    assert!(delta1.contains("`chaosfold.leaf2` (archived)"));
    assert!(delta1.contains("New under router `demo.architecture` (+2):"));
    assert!(delta1.contains("`chaosfold.tool_a`"));
    assert!(delta1.contains("`chaosfold.tool_b`"));

    // Immediate next prompt has zero new changes -> None
    assert!(store
        .take_session_graph_delta_nudge("ses_a", &scope, t0 + Duration::minutes(26))
        .unwrap()
        .is_none());

    // 4. Long-Gap Resume (>= 1h) on an unvisited router/branch + empty last_prompt_at fallback
    store
        .open_read_conn()
        .unwrap();
    let t_idle_write = (t0 + Duration::minutes(90)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::MemoryUpsert {
                    id: "m_unvisited_1".into(),
                    key: "other.topic-a".into(),
                    name: "other-topic-a".into(),
                    title: "Other Topic A".into(),
                    layer: "detailed".into(),
                    status: "active".into(),
                    is_init: false,
                    freshness_profile: "conceptual".into(),
                    description: "d".into(),
                    body: "b".into(),
                    base_op_id: String::new(),
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: String::new(),
                    stage: String::new(),
                    actionability: String::new(),
                    recurrence_count: 1,
                    last_updated_at: t_idle_write.clone(),
                    last_confirmed_at: None,
                    verification_status: "verified".into(),
                    provenance: json!({}),
                },
                OpPayload::MemoryUpsert {
                    id: "m_unvisited_2".into(),
                    key: "other.topic-b".into(),
                    name: "other-topic-b".into(),
                    title: "Other Topic B".into(),
                    layer: "detailed".into(),
                    status: "active".into(),
                    is_init: false,
                    freshness_profile: "conceptual".into(),
                    description: "d".into(),
                    body: "b".into(),
                    base_op_id: String::new(),
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: String::new(),
                    stage: String::new(),
                    actionability: String::new(),
                    recurrence_count: 1,
                    last_updated_at: t_idle_write,
                    last_confirmed_at: None,
                    verification_status: "verified".into(),
                    provenance: json!({}),
                },
            ],
        )
        .unwrap();

    // Clear last_prompt_at on a second session to exercise the `st.last_prompt_at.is_empty()` fallback to `last_watermark_at`
    store.init_session_graph_watermark("ses_b", &t0_iso).unwrap();
    {
        let conn = rusqlite::Connection::open(dir.path().join("cache/index.db")).unwrap();
        conn.execute(
            "UPDATE session_graph_state SET last_prompt_at = '' WHERE session_id = 'ses_b'",
            [],
        )
        .unwrap();
    }
    let delta_idle = store
        .take_session_graph_delta_nudge("ses_b", &scope, t0 + Duration::hours(3))
        .unwrap()
        .expect("should emit long-gap resume delta");
    assert!(delta_idle.contains("Added/updated while session idle"));
    assert!(delta_idle.contains("`other.topic-a`"));
    assert!(delta_idle.contains("`other.topic-b`"));

    // Subsequent prompt after long-gap resume (even >= 1h later with 0 new writes) stays silent
    assert!(store
        .take_session_graph_delta_nudge("ses_b", &scope, t0 + Duration::hours(5))
        .unwrap()
        .is_none());
}

#[test]
fn commit_scoped_ops_and_session_unlinked_datasets_lifecycle() {
    use kernel_core::models::AssetDescriptor;

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    // 1. `commit_scoped_ops` empty no-op + atomic multi-scope commit
    assert!(store
        .commit_scoped_ops(ActorRef::default(), vec![])
        .unwrap()
        .is_empty());
    let ts = "2026-01-29T06:00:00Z".to_string();
    let ops = vec![
        (
            "project:acme/app".to_string(),
            OpPayload::AssetUpsert {
                id: "ast_scoped_1".into(),
                uri: "data://ws/s1/a".into(),
                title: "A".into(),
                description: "".into(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: "".into(),
                mount_name: "managed_local".into(),
                remote_prefix: "".into(),
                local_blob_sha256: "h1".into(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: 10,
                object_count: 1,
                etag: "e1".into(),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: ts.clone(),
            },
        ),
        (
            "personal".to_string(),
            OpPayload::AssetUpsert {
                id: "ast_scoped_2".into(),
                uri: "data://shared/ops/b".into(),
                title: "B".into(),
                description: "".into(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: "".into(),
                mount_name: "managed_local".into(),
                remote_prefix: "".into(),
                local_blob_sha256: "h2".into(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: 10,
                object_count: 1,
                etag: "e2".into(),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: ts,
            },
        ),
    ];
    let envs = store.commit_scoped_ops(ActorRef::default(), ops).unwrap();
    assert_eq!(envs.len(), 2);
    assert_eq!(store.get_asset("data://ws/s1/a").unwrap().unwrap().scope_id, "project:acme/app");
    assert_eq!(store.get_asset("data://shared/ops/b").unwrap().unwrap().scope_id, "personal");

    // 2. Session unlinked datasets tracking, deduplication, correlated hook session propagation, partial clear, one-shot drain, and ack clear
    store
        .upsert_session("hook_unlinked_1", "claude-code", "/tmp/unlinked-repo", "/tmp/unlinked-repo", "project:acme/app")
        .unwrap();
    store
        .upsert_session("ses_cli_unlinked", "claude-code", "/tmp/unlinked-repo", "/tmp/unlinked-repo", "project:acme/app")
        .unwrap();

    assert_eq!(
        store.record_session_unlinked_datasets(Some("hook_unlinked_1"), None, &[]).unwrap(),
        0
    );
    assert_eq!(
        store
            .record_session_unlinked_datasets(
                Some("ses_cli_unlinked"),
                None,
                &["data://ws/s1/a".into(), "data://shared/ops/b".into(), "".into()],
            )
            .unwrap(),
        2
    );
    // Deduplication: re-recording same URIs changes 0 rows
    assert_eq!(
        store
            .record_session_unlinked_datasets(
                Some("hook_unlinked_1"),
                None,
                &["data://ws/s1/a".into()],
            )
            .unwrap(),
        0
    );
    // Mark persisted MUST NOT wipe pending_unlinked_datasets_json!
    store.mark_session_persisted("hook_unlinked_1").unwrap();
    store.mark_cwd_sessions_persisted("/tmp/unlinked-repo").unwrap();
    let listed = store
        .list_session_unlinked_datasets(None, Some("/tmp/unlinked-repo"))
        .unwrap();
    assert_eq!(listed, vec!["data://ws/s1/a".to_string(), "data://shared/ops/b".to_string()]);

    // Clear empty is no-op; partial clear removes only the linked URI
    assert_eq!(
        store.clear_session_unlinked_datasets(Some("hook_unlinked_1"), None, &[]).unwrap(),
        0
    );
    assert_eq!(
        store
            .clear_session_unlinked_datasets(
                Some("hook_unlinked_1"),
                None,
                &["data://ws/s1/a".into()],
            )
            .unwrap(),
        1
    );
    // One-shot drain on Stop hook
    let drained = store.take_session_unlinked_datasets("hook_unlinked_1").unwrap();
    assert_eq!(drained, vec!["data://shared/ops/b".to_string()]);
    assert!(store
        .take_session_unlinked_datasets("hook_unlinked_1")
        .unwrap()
        .is_empty());

    // Record again and verify `ack_sessions` clears pending_unlinked_datasets_json
    store
        .record_session_unlinked_datasets(Some("hook_unlinked_1"), None, &["data://ws/s1/a".into()])
        .unwrap();
    store.ack_sessions(Some("hook_unlinked_1"), None).unwrap();
    assert!(store
        .list_session_unlinked_datasets(Some("hook_unlinked_1"), None)
        .unwrap()
        .is_empty());
    assert!(store.doctor_verify().unwrap().ok);
}

#[test]
fn todo_list_status_all_and_unbounded_scope_query() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::TodoUpsert {
                    id: "tod_01STOREOPEN00000000000001".into(),
                    workstream_id: None,
                    title: "Open task".into(),
                    description: "Open detail".into(),
                    status: "open".into(),
                    priority: 1,
                    due_at: None,
                    source: "user".into(),
                    blocker_reason: String::new(),
                    tags: vec![],
                    attachments: vec![],
                    timestamp: "2026-01-27T00:00:00Z".into(),
                },
                OpPayload::TodoUpsert {
                    id: "tod_01STOREDONE00000000000002".into(),
                    workstream_id: None,
                    title: "Done task".into(),
                    description: String::new(),
                    status: "done".into(),
                    priority: 2,
                    due_at: None,
                    source: "agent".into(),
                    blocker_reason: String::new(),
                    tags: vec![],
                    attachments: vec![],
                    timestamp: "2026-01-28T00:00:00Z".into(),
                },
            ],
        )
        .unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:alpha"),
            vec![OpPayload::TodoUpsert {
                id: "tod_01STOREPROJ00000000000003".into(),
                workstream_id: None,
                title: "Project task".into(),
                description: String::new(),
                status: "blocked".into(),
                priority: 0,
                due_at: None,
                source: "agent".into(),
                blocker_reason: "Waiting".into(),
                tags: vec![],
                attachments: vec![],
                timestamp: "2026-01-29T00:00:00Z".into(),
            }],
        )
        .unwrap();

    // `status = Some("all")` behaves identically to `None` (no status filter)
    let all_status = store
        .list_todos(None, Some("all"), 50, &ScopeFilter::All)
        .unwrap();
    assert_eq!(all_status.len(), 3);

    // `list_all_todos_in_scope` respects scope filtering
    let personal_only = store
        .list_all_todos_in_scope(&ScopeFilter::Exact {
            scope_id: "personal".into(),
        })
        .unwrap();
    assert_eq!(personal_only.len(), 2);
    assert!(store.doctor_verify().unwrap().ok);
}

#[test]
fn tables_db_atomic_import_export_traversal_redaction_and_purge_guards() {
    use kernel_core::vault::VaultExportOptions;
    use kernel_store::export::{export_markdown, export_vault};
    use kernel_store::tables_db::{ColumnDef, TablesDb};
    use kernel_store::transcript_parser::{
        parse_transcript_lines, ParseTranscriptInput, TranscriptHostFormat,
    };

    let dir = tempdir().unwrap();

    // 1. Atomic TablesDb::import_table_snapshot: schema evolution succeeds, failed import rolls back cleanly,
    //    and SQLite authorizer denies querying `_cf_table_sync_meta`.
    let tdb = TablesDb::open(dir.path()).unwrap();
    tdb.create_table(
        "metrics",
        &[
            ColumnDef {
                name: "id".into(),
                col_type: "INTEGER".into(),
            },
            ColumnDef {
                name: "val".into(),
                col_type: "TEXT".into(),
            },
        ],
    )
    .unwrap();
    let mut r1 = serde_json::Map::new();
    r1.insert("id".into(), json!(1));
    r1.insert("val".into(), json!("orig"));
    tdb.upsert_rows("metrics", &[r1]).unwrap();
    assert_eq!(tdb.upsert_rows("metrics", &[serde_json::Map::new()]).unwrap(), 0);
    assert!(tdb.get_table_sync_meta("metrics").unwrap().unwrap().local_dirty);

    // Snapshot missing rows array fails cleanly
    assert!(tdb
        .import_table_snapshot(&json!({
            "table_name": "metrics",
            "columns": [{"name": "id", "col_type": "INTEGER"}]
        }))
        .is_err());

    // Invalid snapshot row referencing non-existent column must fail AND preserve original row!
    let bad_snap = json!({
        "table_name": "metrics",
        "columns": [{"name": "id", "col_type": "INTEGER"}],
        "rows": [{"id": 2, "missing_col": "boom"}]
    });
    assert!(tdb.import_table_snapshot(&bad_snap).is_err());
    let after_fail = tdb.query_readonly("SELECT id, val FROM metrics", 10).unwrap();
    assert_eq!(after_fail.row_count, 1);
    assert_eq!(after_fail.rows[0]["val"], "orig");

    // Valid snapshot with an added column succeeds atomically and updates sync metadata
    let evolved_snap = json!({
        "table_name": "metrics",
        "columns": [
            {"name": "id", "col_type": "INTEGER"},
            {"name": "val", "col_type": "TEXT"},
            {"name": "extra", "col_type": "REAL"}
        ],
        "rows": [{"id": 10, "val": "v2", "extra": 3.5}]
    });
    assert_eq!(
        tdb.import_table_snapshot_with_hash(&evolved_snap, Some("hash_v2"))
            .unwrap(),
        1
    );
    let meta = tdb.get_table_sync_meta("metrics").unwrap().unwrap();
    assert!(!meta.local_dirty);
    assert_eq!(meta.base_snapshot_blake3, "hash_v2");
    assert_eq!(tdb.import_table_snapshot(&evolved_snap).unwrap(), 1);
    assert!(tdb.get_table_sync_meta("metrics").unwrap().unwrap().local_dirty);
    assert!(tdb
        .query_readonly("SELECT * FROM _cf_table_sync_meta", 10)
        .is_err());

    // Legacy tables.db without `_cf_table_sync_meta` returns None cleanly
    let legacy_dir = tempdir().unwrap();
    {
        let conn = rusqlite::Connection::open(legacy_dir.path().join("tables.db")).unwrap();
        conn.execute("CREATE TABLE legacy_tbl (id INTEGER)", []).unwrap();
    }
    let legacy_tdb = TablesDb::open(legacy_dir.path()).unwrap();
    {
        let conn = rusqlite::Connection::open(legacy_dir.path().join("tables.db")).unwrap();
        conn.execute("DROP TABLE _cf_table_sync_meta", []).unwrap();
    }
    assert!(legacy_tdb.get_table_sync_meta("legacy_tbl").unwrap().is_none());

    // 2. Transcript CompactToolCall.target redacts secrets and <private> tags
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

    // 3. export_vault & export_markdown confine malicious ws.slug and rf.name strictly under out_dir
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
    let md_out = export_parent.path().join("md");
    export_vault(&store, &vault_out, &VaultExportOptions::default()).unwrap();
    export_markdown(&store, &md_out).unwrap();
    assert!(!export_parent.path().join("escape_ws").exists());
    assert!(!export_parent.path().join("pwn.md").exists());
    assert!(vault_out
        .join("workstreams/.._escape_ws/references/.._.._pwn.md")
        .is_file());
    assert!(vault_out
        .join("workstreams/ws_dotdot/workstream.md")
        .is_file());
    assert!(md_out
        .join("workstreams/.._escape_ws/references/.._.._pwn.md")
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
        .ingest_transcript_file(&tx_file, "generic", Some("ses_idemp"), None, "", "", ActorRef::default())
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
        .ingest_transcript_file(&tx_file, "generic", Some("ses_idemp"), None, "", "", ActorRef::default())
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
        .ingest_transcript_file(&tx_file, "generic", Some("ses_idemp"), None, "", "", ActorRef::default())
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
