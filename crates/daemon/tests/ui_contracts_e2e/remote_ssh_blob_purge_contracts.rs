use axum::http::{Method, StatusCode};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::sync::Arc;
use tempfile::tempdir;
use crate::support::call_json;

#[tokio::test]
async fn cursor_remote_ssh_detection_git_probe_fail_closed_and_remote_blob_purge_e2e() {
    use kernel_core::config::{
        Config, DataPlaneConfig, MountConfig, SpaceConfig, SyncConfig, SyncEncryptionMode,
        TranscriptEncryptionMode,
    };
    use kernel_sync::crypto::{generate_key_bytes, resolve_key_path, write_key_file};
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempdir().unwrap();
    let home_dir = tmp.path().join("cf-home");
    let dp_bucket = tmp.path().join("dp-bucket");
    let work_space_dir = tmp.path().join("spaces/corp-work");
    std::fs::create_dir_all(&home_dir).unwrap();
    std::fs::create_dir_all(&dp_bucket).unwrap();
    std::fs::create_dir_all(&work_space_dir).unwrap();

    let mut cfg = Config::default();
    cfg.sync = SyncConfig {
        enabled: false,
        encryption: SyncEncryptionMode::XChaCha20Poly1305,
        key_file: "sync.key".into(),
        ..Default::default()
    };
    cfg.mounts.insert(
        "local_dp".into(),
        MountConfig {
            backend: "fs".into(),
            root: dp_bucket.to_string_lossy().to_string().into(),
            access_mode: "read_write".into(),
            ..MountConfig::default()
        },
    );
    cfg.data_plane = DataPlaneConfig {
        mode: "opendal".into(),
        mount_name: "local_dp".into(),
        root: dp_bucket.to_string_lossy().to_string().into(),
        mount_sentinel: String::new().into(),
        share_sync_opendal: false,
        sync_transcripts: true,
        transcript_encryption: TranscriptEncryptionMode::XChaCha20Poly1305,
        sync_tables: false,
        encrypt_tables: false,
        max_cache_gb: Some(2),
            ..Default::default()
    };
    cfg.spaces.insert(
        "corp-work".into(),
        SpaceConfig {
            label: "Corp Work".into(),
            priority: 10,
            git_remotes: vec!["*git.corp.example*".into()],
            paths: vec![],
            root_dir: work_space_dir.to_string_lossy().to_string().into(),
            ..Default::default()
        },
    );
    cfg.save(&home_dir).unwrap();
    write_key_file(
        &resolve_key_path(&home_dir, &"sync.key".into()).unwrap(),
        &generate_key_bytes(),
        true,
    )
    .unwrap();

    // Create mock SSH script early (before concurrent test forks) so kernel never hits transient ETXTBSY on first spawn
    let ssh_log = tmp.path().join("ssh-calls.log");
    let mock_ssh = tmp.path().join("mock-ssh.sh");
    std::fs::write(
        &mock_ssh,
        format!(
            "#!/bin/sh\nif [ \"$1\" = '--warmup' ]; then exit 0; fi\necho \"$*\" >> '{}'\ncase \"$*\" in\n  *devbox1.corp.example*|*devbox2.corp.example*)\n    echo 'https://git.corp.example/acme-web/CheckoutApp.git'\n    exit 0\n    ;;\n  *offline.corp.example*)\n    exit 255\n    ;;\n  *)\n    sleep 8\n    exit 0\n    ;;\nesac\n",
            ssh_log.to_string_lossy()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&mock_ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
    // Warm up one synchronous execve so macOS EndpointSecurity/kernel validates the script before timed probes.
    let warmup_st = std::process::Command::new(&mock_ssh)
        .arg("--warmup")
        .status()
        .expect("warmup mock_ssh exec");
    assert!(warmup_st.success());

    let default_store = Arc::new(Store::open(&home_dir).unwrap());
    let default_state = AppState::new(default_store, 0).unwrap();
    let app = build_router(default_state.clone(), false);

    // Build fake Cursor home with macOS `Library/Application Support/Cursor/User`
    let fake_home = tmp.path().join("fake-mac-home");
    let cursor_projects = fake_home.join(".cursor/projects");
    let cursor_user = fake_home.join("Library/Application Support/Cursor/User");
    std::fs::create_dir_all(&cursor_projects).unwrap();
    std::fs::create_dir_all(cursor_user.join("globalStorage")).unwrap();
    std::fs::create_dir_all(cursor_user.join("workspaceStorage/ws-corp")).unwrap();
    std::fs::create_dir_all(cursor_user.join("workspaceStorage/ws-root")).unwrap();
    std::fs::create_dir_all(cursor_user.join("workspaceStorage/ws-bad-json")).unwrap();
    std::fs::create_dir_all(cursor_user.join("workspaceStorage/ws-no-file")).unwrap();

    // Seed workspaceStorage entries (covering `%2B`, `.code-workspace`, root `/` skip, local-exists skip, invalid %ZZ, & unsafe ssh tokens)
    let existing_local_dir = tmp.path().join("existing-local-only");
    std::fs::create_dir_all(&existing_local_dir).unwrap();
    std::fs::write(
        cursor_user.join("workspaceStorage/ws-corp/workspace.json"),
        json!({
            "workspace": "vscode-remote://ssh-remote%2Broot%40devbox2.corp.example%3A2222/srv/workspace/CheckoutApp/CheckoutApp.code-workspace"
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        cursor_user.join("workspaceStorage/ws-root/workspace.json"),
        json!({
            "folder": "vscode-remote://ssh-remote%2Bplainhost/"
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        cursor_user.join("workspaceStorage/ws-bad-json/workspace.json"),
        "not-valid-json",
    )
    .unwrap();
    std::fs::create_dir_all(cursor_user.join("workspaceStorage/ws-bad-auth")).unwrap();
    std::fs::write(
        cursor_user.join("workspaceStorage/ws-bad-auth/workspace.json"),
        json!({
            "folder": "vscode-remote://ssh-remote%ZZ/data/x"
        })
        .to_string(),
    )
    .unwrap();
    std::fs::create_dir_all(cursor_user.join("workspaceStorage/ws-bad-host")).unwrap();
    std::fs::write(
        cursor_user.join("workspaceStorage/ws-bad-host/workspace.json"),
        json!({
            "folder": "vscode-remote://ssh-remote%2B-badhost/data/x"
        })
        .to_string(),
    )
    .unwrap();
    std::fs::create_dir_all(cursor_user.join("workspaceStorage/ws-empty-obj")).unwrap();
    std::fs::write(
        cursor_user.join("workspaceStorage/ws-empty-obj/workspace.json"),
        "{}",
    )
    .unwrap();
    std::fs::create_dir_all(cursor_user.join("workspaceStorage/ws-bad-user")).unwrap();
    std::fs::write(
        cursor_user.join("workspaceStorage/ws-bad-user/workspace.json"),
        json!({
            "folder": "vscode-remote://ssh-remote%2B-baduser@goodhost/data/x"
        })
        .to_string(),
    )
    .unwrap();
    std::fs::create_dir_all(cursor_user.join("workspaceStorage/ws-bad-port")).unwrap();
    std::fs::write(
        cursor_user.join("workspaceStorage/ws-bad-port/workspace.json"),
        json!({
            "folder": "vscode-remote://ssh-remote%2Bgoodhost:notaport/data/x"
        })
        .to_string(),
    )
    .unwrap();

    // Seed `globalStorage/state.vscdb` with `composerHeaders`
    let vscdb_path = cursor_user.join("globalStorage/state.vscdb");
    {
        let conn = rusqlite::Connection::open(&vscdb_path).unwrap();
        conn.execute(
            "CREATE TABLE composerHeaders (composerId TEXT PRIMARY KEY, value TEXT)",
            [],
        )
        .unwrap();
        let hex_corp = hex::encode(
            json!({"hostName": "devbox1.corp.example", "user": "root", "port": 2222})
                .to_string(),
        );
        let hex_alt_host_key = hex::encode(json!({"host": "offline.corp.example"}).to_string());
        let hex_bad_host = hex::encode(json!({"hostName": "-unsafe"}).to_string());
        let hex_not_json = hex::encode("plain-not-json");
        let rows = vec![
            ("cur-bad-json", "not-json".to_string()),
            ("cur-empty-path", json!({"workspaceIdentifier": {"uri": {"scheme": "file", "path": ""}}}).to_string()),
            (
                "cur-bad-hex-host",
                json!({
                    "workspaceIdentifier": {
                        "uri": {
                            "scheme": "vscode-remote",
                            "authority": format!("ssh-remote+{}", hex_bad_host),
                            "path": "/data/x"
                        }
                    }
                })
                .to_string(),
            ),
            (
                "cur-local-pub",
                json!({
                    "workspaceIdentifier": {
                        "uri": {
                            "scheme": "file",
                            "path": tmp.path().join("pub-repo").to_string_lossy()
                        }
                    }
                })
                .to_string(),
            ),
            (
                "cur-ssh-corp-1",
                json!({
                    "workspaceIdentifier": {
                        "uri": {
                            "scheme": "vscode-remote",
                            "authority": format!("ssh-remote+{}", hex_corp),
                            "path": "/srv/workspace/CheckoutApp/services/DemoWorkerSvc"
                        }
                    }
                })
                .to_string(),
            ),
            (
                "cur-ssh-corp-2",
                json!({
                    "workspaceIdentifier": {
                        "uri": {
                            "scheme": "vscode-remote",
                            "authority": format!("ssh-remote+{}", hex_corp),
                            "path": "/srv/workspace/CheckoutApp/services/DemoWorkerSvc"
                        }
                    }
                })
                .to_string(),
            ),
            (
                "cur-ssh-offline",
                json!({
                    "workspaceIdentifier": {
                        "uri": {
                            "scheme": "vscode-remote",
                            "authority": format!("ssh-remote+{}", hex_alt_host_key),
                            "path": "/data/workspace/OfflineRepo"
                        }
                    }
                })
                .to_string(),
            ),
            (
                "cur-ssh-timeout",
                json!({
                    "workspaceIdentifier": {
                        "uri": {
                            "scheme": "vscode-remote",
                            "authority": format!("ssh-remote+{}", hex_not_json),
                            "path": "/data/workspace/SlowRepo"
                        }
                    }
                })
                .to_string(),
            ),
            (
                "cur-ssh-empty-path",
                json!({
                    "workspaceIdentifier": {
                        "uri": {
                            "scheme": "vscode-remote",
                            "authority": format!("ssh-remote+{}", hex_corp),
                            "path": ""
                        }
                    }
                })
                .to_string(),
            ),
        ];
        for (cid, val) in rows {
            conn.execute(
                "INSERT INTO composerHeaders (composerId, value) VALUES (?1, ?2)",
                [cid, val.as_str()],
            )
            .unwrap();
        }
    }

    // Write transcript files under `empty-window/agent-transcripts/` (including `cur-ws-fallback` not in composerHeaders & `cur-unmatched-local`)
    let make_cursor_jsonl = |dir: &std::path::Path, sid: &str, text: &str, wd: Option<&str>| {
        let sdir = dir.join(sid);
        std::fs::create_dir_all(&sdir).unwrap();
        let line = match wd {
            Some(w) => json!({
                "role": "assistant",
                "message": {"content": [
                    {"type": "text", "text": text},
                    {"type": "tool_use", "name": "Shell", "input": {"working_directory": w}}
                ]}
            }),
            None => json!({
                "role": "user",
                "message": {"content": [{"type": "text", "text": format!("<user_query>{}</user_query>", text)}]}
            }),
        };
        std::fs::write(sdir.join(format!("{}.jsonl", sid)), format!("{}\n", line)).unwrap();
    };
    let ew_at = cursor_projects.join("empty-window/agent-transcripts");
    make_cursor_jsonl(&ew_at, "cur-local-pub", "Local public session", None);
    make_cursor_jsonl(&ew_at, "cur-ssh-corp-1", "Remote corp session 1", None);
    make_cursor_jsonl(&ew_at, "cur-ssh-corp-2", "Remote corp session 2 (hits SSH probe cache)", None);
    make_cursor_jsonl(&ew_at, "cur-ssh-offline", "Remote offline session", None);
    make_cursor_jsonl(&ew_at, "cur-ssh-timeout", "Remote hanging session", None);
    make_cursor_jsonl(&ew_at, "cur-ssh-empty-path", "Remote empty path session", None);
    make_cursor_jsonl(
        &ew_at,
        "cur-ws-fallback",
        "Remote fallback via workspaceStorage prefix",
        Some("/srv/workspace/CheckoutApp/sub"),
    );
    make_cursor_jsonl(
        &ew_at,
        "cur-unmatched-path",
        "Unmatched non-remote path",
        Some("/nonexistent-unmatched-local-dir"),
    );
    make_cursor_jsonl(
        &ew_at,
        "cur-existing-local-fallback",
        "Existing local dir skips remote prefix match",
        Some(existing_local_dir.to_str().unwrap()),
    );

    // 0a. Single-space (`default`-only, ZERO `[spaces.*]` configured) + `cursor_ssh_probe == false`:
    // Neither live Cursor hooks (`SessionStart` / `Stop`) NOR `sync-local` may upload ANY Remote-SSH Layer 0 into `default`!
    let single_home = tempdir().unwrap();
    let single_store = Arc::new(Store::open(single_home.path()).unwrap());
    let single_state = AppState::new(single_store.clone(), 0).unwrap();
    let single_app = build_router(single_state.clone(), false);
    let corp1_tp = ew_at.join("cur-ssh-corp-1/cur-ssh-corp-1.jsonl").to_string_lossy().to_string();
    let ws_fb_tp = ew_at.join("cur-ws-fallback/cur-ws-fallback.jsonl").to_string_lossy().to_string();
    let local_tp = ew_at.join("cur-local-pub/cur-local-pub.jsonl").to_string_lossy().to_string();
    for hook_body in [
        json!({"host": "cursor", "event": "session_start", "session_id": "cur-ssh-corp-1", "cwd": "/srv/workspace/CheckoutApp/services/DemoWorkerSvc", "transcript_path": corp1_tp}),
        json!({"host": "cursor", "event": "stop", "session_id": "cur-ssh-corp-1", "cwd": "/srv/workspace/CheckoutApp/services/DemoWorkerSvc", "transcript_path": corp1_tp}),
        json!({"host": "cursor", "event": "stop", "session_id": "cur-ws-fallback", "cwd": "", "transcript_path": ws_fb_tp}),
        json!({"host": "cursor", "event": "stop", "session_id": "cur-ws-prefix-cwd", "cwd": "/srv/workspace/CheckoutApp/sub", "transcript_path": ws_fb_tp}),
        json!({"host": "cursor", "event": "stop", "session_id": "cur-vscode-uri", "cwd": "vscode-remote://ssh-remote+devbox1/data/repo", "transcript_path": corp1_tp}),
        json!({"host": "cursor", "event": "session_start", "session_id": "cur-local-pub", "cwd": tmp.path().join("pub-repo").to_string_lossy(), "transcript_path": local_tp}),
        json!({"host": "cursor", "event": "session_start", "session_id": "cur-empty-nopath", "cwd": "", "transcript_path": "/tmp/not-cursor/projects/a.jsonl"}),
    ] {
        let (st_h, _) = call_json(&single_app, Method::POST, "/api/v1/hooks", Some(hook_body), &[]).await;
        assert_eq!(st_h, StatusCode::OK);
    }
    assert!(single_state.registry.verified_route_space_for_session("cur-empty-nopath").is_none());
    assert!(single_state.registry.verified_route_space_for_session("cur-ssh-corp-1").is_none());
    for _ in 0..150 {
        if !single_store
            .read_transcript_turns("cur-local-pub", 0, 10)
            .unwrap()
            .is_empty()
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(single_store.read_transcript_turns("cur-local-pub", 0, 10).unwrap().len() >= 1);
    assert!(single_store.read_transcript_turns("cur-ssh-corp-1", 0, 10).unwrap().is_empty());
    assert!(single_store.read_transcript_turns("cur-ws-fallback", 0, 10).unwrap().is_empty());

    let (st_single_sync, single_sync) = call_json(
        &single_app,
        Method::POST,
        "/api/v1/transcripts/sync-local",
        Some(json!({
            "cursor_projects_dir": cursor_projects.to_string_lossy(),
            "cursor_user_dir": cursor_user.to_string_lossy(),
            "ssh_bin": mock_ssh.to_string_lossy(),
            "ssh_timeout_ms": 500
        })),
        &[],
    )
    .await;
    assert_eq!(st_single_sync, StatusCode::OK);
    assert_eq!(single_sync["deferred_remote_sessions"], 6);
    assert!(single_store.read_transcript_turns("cur-ssh-corp-1", 0, 10).unwrap().is_empty());
    assert!(!ssh_log.exists());

    // 0b. Multi-space default `cfg.transcripts.cursor_ssh_probe == false` -> NEVER spawns `ssh` (`!ssh_log.exists()`), ingests 3 local sessions, and blocks all 6 Remote-SSH sessions!
    let (st_probe_off, sync_probe_off) = call_json(
        &app,
        Method::POST,
        "/api/v1/transcripts/sync-local",
        Some(json!({
            "cursor_projects_dir": cursor_projects.to_string_lossy(),
            "cursor_user_dir": cursor_user.to_string_lossy(),
            "ssh_bin": mock_ssh.to_string_lossy(),
            "ssh_timeout_ms": 500
        })),
        &[],
    )
    .await;
    assert_eq!(st_probe_off, StatusCode::OK);
    assert_eq!(sync_probe_off["ingested_sessions"], 3);
    assert_eq!(sync_probe_off["deferred_remote_sessions"], 6);
    assert!(!ssh_log.exists());

    // Enable `cursor_ssh_probe = true` in config.toml for the remaining SSH probe tests
    cfg.transcripts.cursor_ssh_probe = true;
    cfg.save(&home_dir).unwrap();

    // Security regression: HTTP POST /api/v1/transcripts/sync-local MUST ignore caller-supplied `ssh_bin`
    // and never execute arbitrary binaries on the host even when `cursor_ssh_probe = true`.
    let (st_http_sec, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/transcripts/sync-local",
        Some(json!({
            "cursor_projects_dir": cursor_projects.to_string_lossy(),
            "cursor_user_dir": cursor_user.to_string_lossy(),
            "ssh_bin": mock_ssh.to_string_lossy(),
            "ssh_timeout_ms": 50
        })),
        &[],
    )
    .await;
    assert_eq!(st_http_sec, StatusCode::OK);
    assert!(!ssh_log.exists(), "HTTP ssh_bin must never execute caller-controlled binaries");

    // 1. Test missing ssh_bin via internal test helper (all 6 remote sessions defer fail-closed and NEVER leak into default!)
    let empty_hdrs = axum::http::HeaderMap::new();
    let sync_no_ssh = kernel_daemon::daily_handlers::run_sync_local_transcripts_with_ssh_bin(
        &default_state,
        &empty_hdrs,
        kernel_daemon::daily_handlers::SyncLocalTranscriptsBody {
            cursor_projects_dir: Some(cursor_projects.to_string_lossy().to_string()),
            cursor_user_dir: Some(cursor_user.to_string_lossy().to_string()),
            ssh_timeout_ms: Some(40),
            ..Default::default()
        },
        None,
        None,
        None,
        "/nonexistent-cf-ssh-bin",
    );
    assert_eq!(sync_no_ssh["ingested_sessions"], 0); // 3 local sessions were already ingested in step 0b!
    assert_eq!(sync_no_ssh["deferred_remote_sessions"], 6);

    // 2. Sync on `default` with real mock_ssh -> corp sessions route to `corp-work` (skipped on default), offline + timeout + empty-path defer fail-closed!
    let mock_ssh_str = mock_ssh.to_string_lossy().to_string();
    let sync_def = kernel_daemon::daily_handlers::run_sync_local_transcripts_with_ssh_bin(
        &default_state,
        &empty_hdrs,
        kernel_daemon::daily_handlers::SyncLocalTranscriptsBody {
            cursor_projects_dir: Some(cursor_projects.to_string_lossy().to_string()),
            ssh_timeout_ms: Some(3000),
            ..Default::default()
        },
        None,
        None,
        None,
        &mock_ssh_str,
    );
    assert_eq!(sync_def["deferred_remote_sessions"], 3); // cur-ssh-offline + cur-ssh-timeout + cur-ssh-empty-path

    // Verify SSH dedup cache & disk persistence: cur-ssh-corp-1 and cur-ssh-corp-2 share (devbox1, /srv/workspace/CheckoutApp/services/DemoWorkerSvc), so devbox1 was called ONLY ONCE and persisted to `run/ssh_probe_cache.json`!
    assert!(home_dir.join("run/ssh_probe_cache.json").is_file());
    let log_text = std::fs::read_to_string(&ssh_log).unwrap();
    assert_eq!(log_text.lines().filter(|l| l.contains("devbox1.corp.example")).count(), 1);
    assert_eq!(log_text.lines().filter(|l| l.contains("devbox2.corp.example")).count(), 1);
    assert_eq!(log_text.lines().filter(|l| l.contains("offline.corp.example")).count(), 1);

    // 3. Sync on `corp-work` -> ingests all 3 corp Remote-SSH sessions (`cur-ssh-corp-1`, `cur-ssh-corp-2`, `cur-ws-fallback`)
    // via `owner_space_for_session` pre-probe short-circuit AND skips `offline.corp.example` via negative host cooldown TTL!
    let corp_state_for_sync = default_state.registry.resolve(Some("corp-work"), None).unwrap();
    let sync_corp = kernel_daemon::daily_handlers::run_sync_local_transcripts_with_ssh_bin(
        &corp_state_for_sync,
        &empty_hdrs,
        kernel_daemon::daily_handlers::SyncLocalTranscriptsBody {
            cursor_projects_dir: Some(cursor_projects.to_string_lossy().to_string()),
            ssh_timeout_ms: Some(3000),
            ..Default::default()
        },
        None,
        None,
        None,
        &mock_ssh_str,
    );
    assert_eq!(sync_corp["ingested_sessions"], 3);
    let log_after_corp = std::fs::read_to_string(&ssh_log).unwrap();
    assert_eq!(log_after_corp.lines().filter(|l| l.contains("devbox1.corp.example")).count(), 1);
    assert_eq!(log_after_corp.lines().filter(|l| l.contains("offline.corp.example")).count(), 1);

    // Turning `cursor_ssh_probe` OFF even after `cur-ssh-corp-1` was routed MUST block new turns in BOTH `sync-local` and `Stop` hooks on ALL spaces;
    // turning it back ON allows verified `Stop` hook on `corp-work` to archive the new turn!
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(ew_at.join("cur-ssh-corp-1/cur-ssh-corp-1.jsonl"))
            .unwrap();
        writeln!(
            f,
            "{}",
            json!({"role": "user", "message": {"content": [{"type": "text", "text": "<user_query>Second remote turn</user_query>"}]}})
        )
        .unwrap();
    }
    cfg.transcripts.cursor_ssh_probe = false;
    cfg.save(&home_dir).unwrap();
    let (_, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({"host": "cursor", "event": "stop", "session_id": "cur-ssh-corp-1", "cwd": "/srv/workspace/CheckoutApp/services/DemoWorkerSvc", "transcript_path": corp1_tp})),
        &[("X-Kernel-Space", "corp-work")],
    )
    .await;
    let sync_corp_off = kernel_daemon::daily_handlers::run_sync_local_transcripts_with_ssh_bin(
        &corp_state_for_sync,
        &empty_hdrs,
        kernel_daemon::daily_handlers::SyncLocalTranscriptsBody {
            cursor_projects_dir: Some(cursor_projects.to_string_lossy().to_string()),
            ..Default::default()
        },
        None,
        None,
        None,
        &mock_ssh_str,
    );
    assert_eq!(sync_corp_off["ingested_sessions"], 0);
    assert_eq!(sync_corp_off["deferred_remote_sessions"], 6);

    cfg.transcripts.cursor_ssh_probe = true;
    cfg.save(&home_dir).unwrap();
    let (_, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({"host": "cursor", "event": "stop", "session_id": "cur-ssh-corp-1", "cwd": "/srv/workspace/CheckoutApp/services/DemoWorkerSvc", "transcript_path": corp1_tp})),
        &[("X-Kernel-Space", "corp-work")],
    )
    .await;
    let corp_state = default_state.registry.resolve(Some("corp-work"), None).unwrap();
    for _ in 0..150 {
        if corp_state
            .store
            .read_transcript_turns("cur-ssh-corp-1", 0, 10)
            .unwrap()
            .len()
            >= 2
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(corp_state.store.read_transcript_turns("cur-ssh-corp-1", 0, 10).unwrap().len(), 2);

    // Passing `ssh_negative_ttl_ms: 0` expires the negative host cooldown and allows `offline.corp.example` to retry!
    let _ = kernel_daemon::daily_handlers::run_sync_local_transcripts_with_ssh_bin(
        &default_state,
        &empty_hdrs,
        kernel_daemon::daily_handlers::SyncLocalTranscriptsBody {
            cursor_projects_dir: Some(cursor_projects.to_string_lossy().to_string()),
            ssh_timeout_ms: Some(50),
            ssh_negative_ttl_ms: Some(0),
            ..Default::default()
        },
        None,
        None,
        None,
        &mock_ssh_str,
    );
    let log_after_retry = std::fs::read_to_string(&ssh_log).unwrap();
    assert_eq!(log_after_retry.lines().filter(|l| l.contains("offline.corp.example")).count(), 2);

    // Verify disk `run/ssh_probe_cache.json` reload across a fresh daemon home without spawning `ssh`!
    let restart_home = tempdir().unwrap();
    let restart_work_dir = restart_home.path().join("work-sp");
    let mut restart_cfg = cfg.clone();
    restart_cfg
        .spaces
        .get_mut("corp-work")
        .unwrap()
        .root_dir = restart_work_dir.to_string_lossy().to_string().into();
    restart_cfg.save(restart_home.path()).unwrap();
    std::fs::create_dir_all(restart_home.path().join("run")).unwrap();
    let disk_cache_json = std::fs::read_to_string(home_dir.join("run/ssh_probe_cache.json"))
        .unwrap()
        .replace(&*mock_ssh.to_string_lossy(), "/nonexistent-disk-cached-ssh");
    std::fs::write(
        restart_home.path().join("run/ssh_probe_cache.json"),
        disk_cache_json,
    )
    .unwrap();
    let restart_store = Arc::new(Store::open(restart_home.path()).unwrap());
    let restart_state = AppState::new(restart_store, 0).unwrap();
    let restart_corp = restart_state.registry.resolve(Some("corp-work"), None).unwrap();
    let sync_disk_hit = kernel_daemon::daily_handlers::run_sync_local_transcripts_with_ssh_bin(
        &restart_corp,
        &empty_hdrs,
        kernel_daemon::daily_handlers::SyncLocalTranscriptsBody {
            cursor_projects_dir: Some(cursor_projects.to_string_lossy().to_string()),
            cursor_user_dir: Some(cursor_user.to_string_lossy().to_string()),
            ssh_timeout_ms: Some(40),
            ..Default::default()
        },
        None,
        None,
        None,
        "/nonexistent-disk-cached-ssh",
    );
    assert_eq!(sync_disk_hit["ingested_sessions"], 3);

    // 4. Push `default` transcripts to OpenDAL Data Plane, then DELETE `cur-local-pub` -> verifies remote `.enc` blob is deleted from Data Plane AND re-sync never re-ingests it!
    let (st_dp, dp_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/data-plane/sync",
        Some(json!({ "sync_transcripts": true, "sync_tables": false })),
        &[],
    )
    .await;
    assert_eq!(st_dp, StatusCode::OK);
    assert!(dp_res["report"]["transcripts_pushed"].as_u64().unwrap_or(0) >= 2);
    assert!(dp_bucket.join("transcripts/cur-local-pub").is_dir());

    let (st_purge, purge_res) = call_json(
        &app,
        Method::DELETE,
        "/api/v1/transcripts/cur-local-pub",
        None,
        &[],
    )
    .await;
    assert_eq!(st_purge, StatusCode::OK);
    assert_eq!(purge_res["removed_blobs"], 1);
    assert_eq!(purge_res["removed_remote_blobs"], 1);
    // Remote `.enc` file inside `dp_bucket/transcripts/cur-local-pub` is physically gone!
    let rem_entries: Vec<_> = std::fs::read_dir(dp_bucket.join("transcripts/cur-local-pub"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_file())
        .collect();
    assert!(rem_entries.is_empty());

    // Also test `purge_transcript_session_with_remote` when Data Plane is unavailable:
    // durable `transcript_remote_objects` survives index.db wipe rebuild and reports unresolved_remote_blobs = 1!
    let unavail_dir = tempdir().unwrap();
    let mut bad_cfg = Config::default();
    bad_cfg.data_plane.mode = "opendal".into();
    bad_cfg.data_plane.mount_name = "missing_mount".into();
    bad_cfg.save(unavail_dir.path()).unwrap();
    let unavail_store = Store::open(unavail_dir.path()).unwrap();
    unavail_store
        .commit_ops(
            kernel_core::ops::ActorRef::default(),
            None,
            vec![kernel_core::ops::OpPayload::TranscriptRemoteObjectRecorded {
                session_id: "unavail_s1".into(),
                chunk_id: "chk0".into(),
                destination_id: "dest0000".into(),
                remote_key: "transcripts/unavail_s1/chk0.jsonl.zst.enc".into(),
                blake3_hash: "h".into(),
                encrypted: true,
                state: Some(kernel_store::apply::TX_OBJ_STATE_UPLOADED.into()),
                key_fingerprint: Some("0123456789abcdef".into()),
                timestamp: "2026-02-08T10:00:00Z".into(),
            }],
        )
        .unwrap();
    let unavail_rep = kernel_daemon::data_plane::purge_transcript_session_with_remote(
        &unavail_store,
        "unavail_s1",
        kernel_core::ops::ActorRef::default(),
    )
    .await
    .unwrap();
    assert_eq!(unavail_rep.removed_remote_blobs, 0);
    assert_eq!(unavail_rep.unresolved_remote_blobs, 1);
    assert_eq!(
        unavail_store
            .list_transcript_remote_objects("unavail_s1")
            .unwrap()
            .len(),
        1
    );
    drop(unavail_store);
    for entry in std::fs::read_dir(unavail_dir.path().join("cache"))
        .unwrap()
        .flatten()
    {
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with("index.db")
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    let unavail_rebuilt = Store::open(unavail_dir.path()).unwrap();
    assert_eq!(
        unavail_rebuilt
            .list_transcript_remote_objects("unavail_s1")
            .unwrap()
            .len(),
        1
    );
}
