use axum::http::{Method, StatusCode};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::sync::Arc;
use crate::support::call_json;

#[tokio::test]
async fn e2e_codex_and_claude_layer0_sync_and_namespace_isolation() {
    use kernel_core::config::{
        Config, DataPlaneConfig, MountConfig, OpenDalSyncConfig, SpaceConfig, SyncConfig,
        SyncEncryptionMode, TranscriptEncryptionMode,
    };

    // 1. Unit-verify Codex & Claude directory resolvers across override, CODEX_HOME, HOME, and None
    assert_eq!(
        kernel_daemon::daily_handlers::resolve_codex_sessions_dir(
            Some(" /custom/codex "),
            Some("/ch"),
            Some("/h")
        ),
        std::path::PathBuf::from("/custom/codex")
    );
    assert_eq!(
        kernel_daemon::daily_handlers::resolve_codex_sessions_dir(
            Some("  "),
            Some(" /custom/ch "),
            Some("/h")
        ),
        std::path::PathBuf::from("/custom/ch/sessions")
    );
    assert_eq!(
        kernel_daemon::daily_handlers::resolve_codex_sessions_dir(None, Some(" "), Some("/h")),
        std::path::PathBuf::from("/h/.codex/sessions")
    );
    assert_eq!(
        kernel_daemon::daily_handlers::resolve_codex_sessions_dir(None, None, None),
        std::path::PathBuf::from("./.codex/sessions")
    );
    assert_eq!(
        kernel_daemon::daily_handlers::resolve_claude_projects_dir(
            Some(" /custom/claude "),
            Some("/ignored"),
            Some("/h")
        ),
        std::path::PathBuf::from("/custom/claude")
    );
    assert_eq!(
        kernel_daemon::daily_handlers::resolve_claude_projects_dir(
            Some(" "),
            Some(" /custom/claude-cfg "),
            Some("/h")
        ),
        std::path::PathBuf::from("/custom/claude-cfg/projects")
    );
    assert_eq!(
        kernel_daemon::daily_handlers::resolve_claude_projects_dir(None, Some(" "), Some("/h")),
        std::path::PathBuf::from("/h/.claude/projects")
    );
    assert_eq!(
        kernel_daemon::daily_handlers::resolve_claude_projects_dir(None, None, None),
        std::path::PathBuf::from("./.claude/projects")
    );
    assert_eq!(
        kernel_daemon::daily_handlers::resolve_cursor_projects_dir(
            Some(" /custom/cursor "),
            Some("/h")
        ),
        std::path::PathBuf::from("/custom/cursor")
    );
    assert_eq!(
        kernel_daemon::daily_handlers::resolve_cursor_projects_dir(Some(" "), Some("/h")),
        std::path::PathBuf::from("/h/.cursor/projects")
    );
    assert_eq!(
        kernel_daemon::daily_handlers::resolve_cursor_projects_dir(None, None),
        std::path::PathBuf::from("./.cursor/projects")
    );

    // 2. Two-replica setup (Replica A -> S3 bucket -> Replica B) with default + strict corp-work
    let tmp = tempfile::tempdir().unwrap();
    let bucket_def_cp = tmp.path().join("s3-def/cp");
    let bucket_def_dp = tmp.path().join("s3-def/dp");
    let bucket_corp_cp = tmp.path().join("s3-corp/cp");
    let bucket_corp_dp = tmp.path().join("s3-corp/dp");
    for d in [&bucket_def_cp, &bucket_def_dp, &bucket_corp_cp, &bucket_corp_dp] {
        std::fs::create_dir_all(d).unwrap();
    }

    let corp_live_repo = tmp.path().join("repos/corp-live");
    let pub_live_repo = tmp.path().join("repos/pub-live");
    for (dir, remote) in [
        (&corp_live_repo, "git@git.corp.example:team/internal.git"),
        (&pub_live_repo, "https://github.com/org/public.git"),
    ] {
        std::fs::create_dir_all(dir).unwrap();
        std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir)
            .status()
            .unwrap();
        std::process::Command::new("git")
            .args(["remote", "add", "origin", remote])
            .current_dir(dir)
            .status()
            .unwrap();
    }

    let key_file = tmp.path().join("shared.key");
    let key_bytes = kernel_sync::crypto::generate_key_bytes();
    kernel_sync::crypto::write_key_file(&key_file, &key_bytes, false).unwrap();

    let make_cfg = |ns_root: &std::path::Path| -> Config {
        let mut cfg = Config::default();
        cfg.mounts.insert(
            "personal_store".into(),
            MountConfig {
                backend: "fs".into(),
                root: bucket_def_dp.to_string_lossy().to_string().into(),
                access_mode: "read_write".into(),
                ..MountConfig::default()
            },
        );
        cfg.sync = SyncConfig {
            enabled: true,
            backend: "opendal".into(),
            interval_secs: 60,
            encryption: SyncEncryptionMode::XChaCha20Poly1305,
            key_file: key_file.to_string_lossy().to_string().into(),
            opendal: OpenDalSyncConfig {
                mount_name: "personal_store".into(),
                provider: "fs".into(),
                root: bucket_def_cp.to_string_lossy().to_string().into(),
                ..Default::default()
            },
            ..Default::default()
        };
        cfg.data_plane = DataPlaneConfig {
            mode: "opendal".into(),
            mount_name: "personal_store".into(),
            root: bucket_def_dp.to_string_lossy().to_string().into(),
            sync_transcripts: true,
            transcript_encryption: TranscriptEncryptionMode::XChaCha20Poly1305,
            sync_tables: true,
            ..Default::default()
        };

        let mut corp_mounts = std::collections::BTreeMap::new();
        corp_mounts.insert(
            "corp_store".into(),
            MountConfig {
                backend: "fs".into(),
                root: bucket_corp_dp.to_string_lossy().to_string().into(),
                access_mode: "read_write".into(),
                ..MountConfig::default()
            },
        );
        cfg.spaces.insert(
            "corp-work".into(),
            SpaceConfig {
                label: "Corp Work".into(),
                git_remotes: vec!["*git.corp.example*".into()],
                root_dir: ns_root.to_string_lossy().to_string().into(),
                mounts: corp_mounts,
                sync: SyncConfig {
                    enabled: true,
                    backend: "opendal".into(),
                    encryption: SyncEncryptionMode::XChaCha20Poly1305,
                    key_file: key_file.to_string_lossy().to_string().into(),
                    opendal: OpenDalSyncConfig {
                        mount_name: "corp_store".into(),
                        provider: "fs".into(),
                        root: bucket_corp_cp.to_string_lossy().to_string().into(),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                data_plane: DataPlaneConfig {
                    mode: "opendal".into(),
                    mount_name: "corp_store".into(),
                    root: bucket_corp_dp.to_string_lossy().to_string().into(),
                    sync_transcripts: true,
                    transcript_encryption: TranscriptEncryptionMode::XChaCha20Poly1305,
                    sync_tables: true,
                    encrypt_tables: true,
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        cfg
    };

    let home_a = tmp.path().join("mac-a-chaosfold");
    let home_b = tmp.path().join("mac-b-chaosfold");
    std::fs::create_dir_all(&home_a).unwrap();
    std::fs::create_dir_all(&home_b).unwrap();
    make_cfg(&home_a.join("ns/corp")).save(&home_a).unwrap();
    make_cfg(&home_b.join("ns/corp")).save(&home_b).unwrap();

    let store_a = Arc::new(Store::open(&home_a).unwrap());
    let state_a = AppState::new(store_a, 0).unwrap();
    let app_a = build_router(state_a.clone(), false);

    let store_b = Arc::new(Store::open(&home_b).unwrap());
    let state_b = AppState::new(store_b, 0).unwrap();
    let app_b = build_router(state_b, false);

    // 3. Populate fake user HOME for Mac A containing Codex & Claude transcripts
    let fake_user_home = tmp.path().join("fake-user-home");
    let codex_day_dir = fake_user_home.join(".codex/sessions/2026/01/20");
    let claude_pub_dir = fake_user_home.join(".claude/projects/-Users-dev-pub");
    let claude_corp_dir = fake_user_home.join(".claude/projects/-Users-dev-corp");
    std::fs::create_dir_all(&codex_day_dir).unwrap();
    std::fs::create_dir_all(&claude_pub_dir).unwrap();
    std::fs::create_dir_all(&claude_corp_dir).unwrap();
    // Non-jsonl file should be ignored cleanly
    std::fs::write(codex_day_dir.join("notes.txt"), "ignore me").unwrap();

    // Codex public architecture comparison in a DELETED directory (still has github repository_url + synthetic AGENTS.md frame)
    let cdx_pub_file =
        codex_day_dir.join("rollout-2026-01-16T06-27-00-cdx-pub-arch.jsonl");
    std::fs::write(
        &cdx_pub_file,
        format!(
            "{}\n{}\n{}\n{}\n",
            json!({
                "type": "session_meta",
                "payload": {
                    "session_id": "cdx-pub-arch",
                    "cwd": "/deleted/demo-app",
                    "git": { "repository_url": "https://github.com/example/demo-app.git" }
                }
            }),
            json!({
                "type": "response_item",
                "ordinal": 1,
                "payload": {
                    "type": "message",
                    "role": "user",
                    "content": [{"type": "input_text", "text": "# AGENTS.md instructions for /deleted/demo-app\n\n<INSTRUCTIONS>\nalways obey"}]
                }
            }),
            json!({
                "type": "response_item",
                "ordinal": 2,
                "timestamp": "2026-01-16T06:28:00Z",
                "payload": {
                    "type": "message",
                    "role": "user",
                    "content": [{"type": "input_text", "text": "Compare EngineA, EngineB, and EngineC storage architecture differences"}]
                }
            }),
            json!({
                "type": "response_item",
                "ordinal": 3,
                "timestamp": "2026-01-16T06:29:00Z",
                "payload": {
                    "type": "message",
                    "role": "assistant",
                    "phase": "final_answer",
                    "content": [{"type": "output_text", "text": "EngineA focuses on Append-Only Logs, EngineB on column segments, and EngineC on snapshot checkpoints."}]
                }
            }),
        ),
    )
    .unwrap();

    // Codex internal *git.corp.example* session in a DELETED directory -> MUST route strictly to corp-work!
    let cdx_corp_file = codex_day_dir.join("rollout-2026-01-20T06-30-00-cdx-corp-secret.jsonl");
    std::fs::write(
        &cdx_corp_file,
        format!(
            "{}\n{}\n{}\n",
            json!({
                "type": "session_meta",
                "payload": {
                    "id": "cdx-corp-secret",
                    "cwd": "/deleted/corp/DemoWorkerSvc",
                    "git": { "repository_url": "git@git.corp.example:demo-user/DemoWorkerSvc.git" }
                }
            }),
            json!({
                "type": "response_item",
                "ordinal": 1,
                "payload": {
                    "type": "message",
                    "role": "user",
                    "content": [{"type": "input_text", "text": "Audit internal gateway cluster configuration"}]
                }
            }),
            json!({
                "type": "response_item",
                "ordinal": 2,
                "payload": {
                    "type": "message",
                    "role": "assistant",
                    "phase": "final_answer",
                    "content": [{"type": "output_text", "text": "Verified internal gateway node health status."}]
                }
            }),
        ),
    )
    .unwrap();

    // Codex fallback filename stem (rollout without session_id + non-rollout bare stem + malformed first line)
    let cdx_fallback_file =
        codex_day_dir.join("rollout-2026-01-20T06-35-00-cdx-stem-fallback.jsonl");
    std::fs::write(
        &cdx_fallback_file,
        format!(
            "not-json\n{}\n{}\n",
            json!({"type": "session_meta", "payload": {}}),
            json!({
                "type": "response_item",
                "ordinal": 1,
                "payload": {
                    "type": "message",
                    "role": "user",
                    "content": [{"type": "input_text", "text": "Fallback stem user turn"}]
                }
            }),
        ),
    )
    .unwrap();
    let cdx_bare_file = codex_day_dir.join("bare-codex.jsonl");
    std::fs::write(
        &cdx_bare_file,
        format!(
            "{}\n",
            json!({
                "type": "response_item",
                "ordinal": 1,
                "payload": {
                    "type": "message",
                    "role": "user",
                    "content": [{"type": "input_text", "text": "Bare codex turn"}]
                }
            }),
        ),
    )
    .unwrap();

    // Claude Code public vs *git.corp.example* transcripts
    std::fs::write(
        claude_pub_dir.join("claude-pub-1.jsonl"),
        format!(
            "not-json\n{}\n{}\n{}\n",
            json!({ "type": "system", "sessionId": "claude-pub-1" }),
            json!({
                "type": "user",
                "sessionId": "claude-pub-1",
                "cwd": pub_live_repo.to_string_lossy(),
                "message": { "role": "user", "content": "Claude public question" }
            }),
            json!({
                "type": "assistant",
                "sessionId": "claude-pub-1",
                "message": { "role": "assistant", "content": [{"type": "text", "text": "Claude public answer"}] }
            }),
        ),
    )
    .unwrap();
    std::fs::write(
        claude_corp_dir.join("claude-corp-stem.jsonl"),
        format!(
            "{}\n{}\n",
            json!({
                "type": "user",
                "cwd": corp_live_repo.to_string_lossy(),
                "message": { "role": "user", "content": "Claude internal corp question" }
            }),
            json!({
                "type": "assistant",
                "message": { "role": "assistant", "content": [{"type": "text", "text": "Claude internal corp answer"}] }
            }),
        ),
    )
    .unwrap();

    // 4. Populate Cursor transcripts (empty-window, terminals cwd, hyphenated git.corp.example slug, & Shell working_directory)
    let cursor_root = fake_user_home.join(".cursor/projects");
    std::fs::create_dir_all(&cursor_root).unwrap();
    std::fs::write(cursor_root.join(".agent-data-cleanup-2026-01-15"), "x").unwrap();
    std::fs::create_dir_all(cursor_root.join("no-transcripts-proj/canvases")).unwrap();

    // 4a. empty-window with nested subagents/ ignored -> default space
    let cur_empty = cursor_root.join("empty-window/agent-transcripts/cur-empty-1");
    std::fs::create_dir_all(cur_empty.join("subagents")).unwrap();
    std::fs::write(
        cur_empty.join("subagents/cur-sub-ignored.jsonl"),
        format!(
            "{}\n",
            json!({"role": "user", "message": {"content": [{"type": "text", "text": "<user_query>sub</user_query>"}]}})
        ),
    )
    .unwrap();
    std::fs::write(
        cur_empty.join("cur-empty-1.jsonl"),
        format!(
            "not-json\n{}\n{}\n",
            json!({"role": "user", "message": {"content": [{"type": "text", "text": "<timestamp>Wed</timestamp>\n<user_query>\nCursor empty window note\n</user_query>"}]}}),
            json!({"role": "assistant", "message": {"content": [{"type": "text", "text": "Cursor empty window reply."}]}}),
        ),
    )
    .unwrap();

    // 4b. Cursor public project resolved via terminals/*.txt cwd frontmatter -> default space
    let cur_pub_proj = cursor_root.join("pub-custom-slug");
    std::fs::create_dir_all(cur_pub_proj.join("terminals/sub")).unwrap();
    std::fs::write(cur_pub_proj.join("terminals/0.txt"), "---\npid: 1\ncwd: \"\"\n---\n").unwrap();
    std::fs::write(
        cur_pub_proj.join("terminals/1.txt"),
        format!("---\npid: 2\ncwd: \"{}\"\n---\n", pub_live_repo.to_string_lossy()),
    )
    .unwrap();
    let cur_pub_at = cur_pub_proj.join("agent-transcripts/cur-pub-term");
    std::fs::create_dir_all(&cur_pub_at).unwrap();
    std::fs::write(
        cur_pub_at.join("cur-pub-term.jsonl"),
        format!(
            "{}\n{}\n",
            json!({"role": "user", "message": {"content": [{"type": "text", "text": "<user_query>Cursor public repo question</user_query>"}]}}),
            json!({"role": "assistant", "message": {"content": [{"type": "text", "text": "Cursor public repo answer."}]}}),
        ),
    )
    .unwrap();

    // 4c. Cursor internal *git.corp.example* repo resolved via hyphenated existing slug (`corp-live`) -> corp-work!
    let corp_slug = corp_live_repo
        .to_string_lossy()
        .trim_start_matches('/')
        .replace('/', "-");
    let cur_corp_slug_at = cursor_root.join(&corp_slug).join("agent-transcripts/cur-corp-slug");
    std::fs::create_dir_all(&cur_corp_slug_at).unwrap();
    std::fs::write(
        cur_corp_slug_at.join("cur-corp-slug.jsonl"),
        format!(
            "{}\n{}\n",
            json!({"role": "user", "message": {"content": [{"type": "text", "text": "<user_query>Cursor internal corp slug</user_query>"}]}}),
            json!({"role": "assistant", "message": {"content": [{"type": "text", "text": "Cursor internal corp slug answer."}]}}),
        ),
    )
    .unwrap();

    // 4d. Cursor numeric slug (`1700000000000`) resolved via Shell tool_use working_directory -> corp-work!
    let cur_corp_wd_at = cursor_root.join("1700000000000/agent-transcripts");
    std::fs::create_dir_all(&cur_corp_wd_at).unwrap();
    std::fs::write(
        cur_corp_wd_at.join("cur-corp-wd.jsonl"),
        format!(
            "{}\n{}\n",
            json!({"role": "user", "message": {"content": [{"type": "text", "text": "<user_query>Cursor internal corp shell</user_query>"}]}}),
            json!({"role": "assistant", "message": {"content": [
                {"type": "text", "text": "Checked internal repo."},
                {"type": "tool_use", "name": "Shell", "input": {"command": "git status", "working_directory": corp_live_repo.to_string_lossy()}}
            ]}}),
        ),
    )
    .unwrap();

    // Also verify Cursor live hook SessionStart + PostToolUse mid-session nudge via /api/v1/hooks
    let (st_cur_start, cur_start_out) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "cursor",
            "event": "session_start",
            "session_id": "cur-live-hook-1",
            "cwd": pub_live_repo.to_string_lossy(),
        })),
        &[],
    )
    .await;
    assert_eq!(st_cur_start, StatusCode::OK);
    assert!(cur_start_out["inject_context"]
        .as_str()
        .unwrap_or("")
        .contains("- CLI workflow:"));
    let (st_cur_post, cur_post_out) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "cursor",
            "event": "post_tool_use",
            "session_id": "cur-live-hook-1",
            "cwd": pub_live_repo.to_string_lossy(),
            "tool_name": "Write",
            "touched_target": "src/new_feature.rs",
            "touch_kind": "mutation",
            "is_read_only": false,
        })),
        &[],
    )
    .await;
    assert_eq!(st_cur_post, StatusCode::OK);
    assert!(cur_post_out["inject_context"]
        .as_str()
        .unwrap_or("")
        .contains("First repo file edit detected without a bound Workstream"));

    // 4e. sync-local on corp-work MUST ingest ONLY cdx-corp-secret + claude-corp-stem + cur-corp-slug + cur-corp-wd (4 of 10)
    let (st, corp_sync) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/transcripts/sync-local",
        Some(json!({
            "codex_sessions_dir": fake_user_home.join(".codex/sessions").to_string_lossy(),
            "claude_projects_dir": fake_user_home.join(".claude/projects").to_string_lossy(),
            "cursor_projects_dir": cursor_root.to_string_lossy(),
        })),
        &[("X-Kernel-Space", "corp-work")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(corp_sync["scanned"], 10);
    assert_eq!(corp_sync["ingested_sessions"], 4);
    assert_eq!(corp_sync["skipped"], 6);

    // Non-existent codex_sessions_dir & cursor_projects_dir are handled gracefully with scanned == 0
    let (st_missing, missing_sync) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/transcripts/sync-local",
        Some(json!({
            "codex_sessions_dir": tmp.path().join("no-such-codex-dir").to_string_lossy(),
            "cursor_projects_dir": tmp.path().join("no-such-cursor-dir").to_string_lossy(),
        })),
        &[],
    )
    .await;
    assert_eq!(st_missing, StatusCode::OK);
    assert_eq!(missing_sync["scanned"], 0);

    // 5. Default sync-local with NO overrides (using fake HOME) scans Antigravity + Codex + Claude + Cursor
    // and ingests ONLY the 3 attributed non-corp transcripts, strictly skipping the 4 corp sessions
    // and deferring the 3 unattributed sessions (zero cwd/remote/route) in multi-space mode (P1-07)!
    let def_sync = kernel_daemon::daily_handlers::run_sync_local_transcripts(
        &state_a,
        &axum::http::HeaderMap::new(),
        kernel_daemon::daily_handlers::SyncLocalTranscriptsBody::default(),
        Some(fake_user_home.to_string_lossy().as_ref()),
        None,
        None,
    );
    assert_eq!(def_sync["scanned"], 10);
    assert_eq!(def_sync["ingested_sessions"], 3);
    assert_eq!(def_sync["skipped"], 7);
    assert_eq!(def_sync["deferred_unattributed_sessions"], 3);

    // 6. Single `POST /api/v1/sync/now` on Mac A pushes Control Plane ops AND encrypted Layer 0 chunks;
    //    Single `POST /api/v1/sync/now` on Mac B pulls Control Plane ops AND hydrates Layer 0 turns!
    let (st, sync_a) = call_json(&app_a, Method::POST, "/api/v1/sync/now", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert!(sync_a["data_plane"]["transcripts_pushed"].as_u64().unwrap_or(0) >= 3);

    let (st, sync_b) = call_json(&app_b, Method::POST, "/api/v1/sync/now", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert!(sync_b["data_plane"]["transcripts_hydrated"].as_u64().unwrap_or(0) >= 3);

    // Node B reads decrypted Codex architecture comparison session with synthetic AGENTS.md stripped!
    let (st, read_b) = call_json(
        &app_b,
        Method::GET,
        "/api/v1/transcripts/cdx-pub-arch",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let turns = read_b["turns"].as_array().expect("turns array");
    assert_eq!(turns.len(), 2);
    assert!(turns[0]["content"]
        .as_str()
        .unwrap_or("")
        .contains("Compare EngineA"));
    assert!(turns[1]["content"]
        .as_str()
        .unwrap_or("")
        .contains("Append-Only Logs"));

    // Confirm cdx-corp-secret & cur-corp-slug NEVER leaked to Mac B's default store, while cur-pub-term DID sync!
    let (st_cur_pub, read_cur_pub) = call_json(
        &app_b,
        Method::GET,
        "/api/v1/transcripts/cur-pub-term",
        None,
        &[],
    )
    .await;
    assert_eq!(st_cur_pub, StatusCode::OK);
    assert_eq!(read_cur_pub["session"]["host"], "cursor");
    assert_eq!(
        read_cur_pub["turns"][0]["content"],
        "Cursor public repo question"
    );

    for secret_sid in ["cdx-corp-secret", "cur-corp-slug", "cur-corp-wd"] {
        let (st_leak, _) = call_json(
            &app_b,
            Method::GET,
            &format!("/api/v1/transcripts/{}", secret_sid),
            None,
            &[],
        )
        .await;
        assert_eq!(st_leak, StatusCode::NOT_FOUND);
    }
}
