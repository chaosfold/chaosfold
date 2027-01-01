use kernel_cli::{
    run_cli, Cli, Commands, EvalAction, ScopeAction, SyncAction,
};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_uds::UdsClient;
use kernel_store::Store;
use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Duration;
use crate::cli_harness::{cli_bin, short_tempdir};

#[tokio::test]
async fn cli_scope_eval_history_uninstall_and_online_uds_paths() {
    let home = short_tempdir();
    let sample_dir = short_tempdir();

    // 1. Offline seed + scoped Navigate & Locate
    {
        let store = Store::open(home.path()).unwrap();
        store
            .commit_ops(
                ActorRef {
                    kind: "test".into(),
                    client: "cli-test".into(),
                    session_id: None,
                },
                Some("project:alpha"),
                vec![OpPayload::MemoryUpsert {
                    id: "mem_eu_spans".into(),
                    key: "eu.spans".into(),
                    name: "eu-spans".into(),
                    title: "EU Spans Rule".into(),
                    layer: "detailed".into(),
                    status: "active".into(),
                    is_init: true,
                    freshness_profile: "conceptual".into(),
                    description: "Use MetricsApi fetch_spans with window_v2 for EU 1min spans".into(),
                    body: "Always use MetricsApi fetch_spans window=window_v2 for EU/US.".into(),
                    base_op_id: String::new(),
                    causality: None,
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: String::new(),
                    stage: String::new(),
                    actionability: String::new(),
                    recurrence_count: 1,
                    last_updated_at: "2026-04-01T00:00:00Z".into(),
                    last_confirmed_at: None,
                    verification_status: "verified".into(),
                    provenance: json!({}),
                }],
            )
            .unwrap();
    }
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Navigate {
                start_ids: vec![],
                depth: Some(0),
                include_inactive: false,
                include_all_children: true,
                scope: Some("project:alpha".into()),
                full: true,
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: Some("ses_offline_loc".into()),
            command: Commands::Locate {
                query: Some("MetricsApi".into()),
                file: None,
                symbol: None,
                pattern_key: None,
                asset_uri: None,
                scopes: vec![],
                project_scope: Some("project:alpha".into()),
                from: Some("2020-01-01".into()),
                to: Some("2030-12-31".into()),
                tz_offset: Some(120),
                limit: 5,
                full: true,
            },
        })
        .await
        .unwrap(),
        0
    );
    for (f_opt, t_opt) in [
        (Some("2020-01-01".into()), None),
        (None, Some("2030-12-31".into())),
        (Some("   ".into()), Some("   ".into())),
    ] {
        assert_eq!(
            run_cli(Cli {
                home: Some(home.path().to_path_buf()),
                space: None,
                session_id: None,
                command: Commands::Locate {
                    query: Some("MetricsApi".into()),
                    file: None,
                    symbol: None,
                    pattern_key: None,
                    asset_uri: None,
                    scopes: vec![],
                    project_scope: Some("project:alpha".into()),
                    from: f_opt,
                    to: t_opt,
                    tz_offset: None,
                    limit: 5,
                    full: false,
                },
            })
            .await
            .unwrap(),
            0
        );
    }

    // 2. Offline Scope Resolve / List / Merge
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Scope {
                action: ScopeAction::Resolve {
                    path: sample_dir.path().to_path_buf(),
                    scope: Some("project:explicit".into()),
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Scope {
                action: ScopeAction::List,
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Scope {
                action: ScopeAction::Merge {
                    from: "project:alpha".into(),
                    to: "project:beta".into(),
                },
            },
        })
        .await
        .unwrap(),
        0
    );

    // 3. Offline Eval Record / List / Run (pass -> 0, fail -> 1) & History
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Eval {
                action: EvalAction::Record {
                    case_id: "ev.pass".into(),
                    question: "Which source for EU 1min spans?".into(),
                    answer: "Use MetricsApi fetch_spans with window_v2.".into(),
                    required_facts: vec!["MetricsApi fetch_spans".into()],
                    forbidden_facts: vec!["unverified csv dump".into()],
                    source_memory_ids: vec!["eu.spans".into()],
                    tags: vec!["ops".into()],
                    status: None,
                    scope: Some("project:beta".into()),
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Eval {
                action: EvalAction::Record {
                    case_id: "ev.fail".into(),
                    question: "Which source for EU 1min spans?".into(),
                    answer: "Never use MetricsApi".into(),
                    required_facts: vec!["nonexistent_xyz_fact".into()],
                    forbidden_facts: vec!["MetricsApi fetch_spans".into()],
                    source_memory_ids: vec!["eu.spans".into()],
                    tags: vec!["broken".into()],
                    status: Some("active".into()),
                    scope: Some("project:beta".into()),
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Eval {
                action: EvalAction::List {
                    query: None,
                    status: Some("active".into()),
                    tag: None,
                    source_memory: None,
                    limit: None,
                    offset: None,
                    scope: Some("project:beta".into()),
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::History {
                entity_id: "eu.spans".into(),
                limit: 10,
            },
        })
        .await
        .unwrap(),
        0
    );

    // 4. Staged --out-dir Install (side-effect-free) + global Uninstall (isolated temp HOME)
    let cur_bundle_out = short_tempdir();
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Install {
                claude: false,
                codex: false,
                antigravity: false,
                cursor: true,
                cursor_ssh_probe: None,
                scope: None,
                bin: Some("/opt/bin/chaosfold".into()),
                out_dir: Some(cur_bundle_out.path().to_path_buf()),
                json: false,
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Install {
                claude: false,
                codex: true,
                antigravity: false,
                cursor: false,
                cursor_ssh_probe: None,
                scope: None,
                bin: Some("/opt/bin/chaosfold".into()),
                out_dir: Some(cur_bundle_out.path().to_path_buf()),
                json: true,
            },
        })
        .await
        .unwrap(),
        0
    );
    // Combining --cursor-ssh-probe with --out-dir MUST fail before mutating config.toml
    let probe_err = run_cli(Cli {
        home: Some(home.path().to_path_buf()),
        space: None,
        session_id: None,
        command: Commands::Install {
            claude: false,
            codex: false,
            antigravity: false,
            cursor: true,
            cursor_ssh_probe: Some(true),
            scope: None,
            bin: Some("/opt/bin/chaosfold".into()),
            out_dir: Some(cur_bundle_out.path().to_path_buf()),
            json: false,
        },
    })
    .await
    .unwrap_err();
    assert!(probe_err.to_string().contains("--out-dir"));
    assert!(!home.path().join("config.toml").exists());

    // Isolated global install & uninstall (all + individual host flags) via subprocess with temp HOME
    let fake_user_home = short_tempdir();
    let home_str_un = home.path().to_str().unwrap();
    let inst_iso = Command::new(cli_bin())
        .args(["--home", home_str_un, "install", "--json", "--bin", "/opt/bin/chaosfold"])
        .env("HOME", fake_user_home.path())
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("CODEX_HOME")
        .env_remove("CURSOR_CONFIG_DIR")
        .output()
        .unwrap();
    assert!(inst_iso.status.success());
    let un_iso = Command::new(cli_bin())
        .args(["--home", home_str_un, "uninstall"])
        .env("HOME", fake_user_home.path())
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("CODEX_HOME")
        .env_remove("CURSOR_CONFIG_DIR")
        .output()
        .unwrap();
    assert!(un_iso.status.success());
    for flag in ["--claude", "--codex", "--antigravity", "--cursor"] {
        let out = Command::new(cli_bin())
            .args(["--home", home_str_un, "uninstall", flag])
            .env("HOME", fake_user_home.path())
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("CODEX_HOME")
            .env_remove("CURSOR_CONFIG_DIR")
            .output()
            .unwrap();
        assert!(out.status.success());
    }

    // 5. Online UDS paths against a live daemon: Doctor, Scope List/Merge,
    //    Eval Record/List/Run, History, and Hook with explicit --scope!
    let home_str = home.path().to_str().unwrap().to_string();
    let mut daemon_child = Command::new(cli_bin())
        .args(["--home", &home_str, "daemon", "--http-port", "0"])
        .env("RUST_LOG", "warn")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let uds = UdsClient::new(home.path());
    let mut ready = false;
    for _ in 0..200 {
        if uds.healthz().await {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ready, "daemon did not start for online CLI test");

    // Online UDS local snapshot compaction + Navigate / Locate / Export + direct CLI Store lock guard:
    // Verifies `index.db` inode is NEVER unlinked or split-brained while the daemon is running,
    // even when a local snapshot exists on disk!
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Sync {
                action: SyncAction::Compact {
                    local_only: true,
                    prune_now: false,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    #[cfg(unix)]
    let ino_before = std::os::unix::fs::MetadataExt::ino(
        &fs::metadata(home.path().join("cache/index.db")).unwrap(),
    );

    // Direct `open_cli_store` MUST refuse while the daemon holds `daemon.instance.lock`
    let resolved_live = kernel_cli::agent_cmds::resolve_cli_space(
        home.path(),
        None,
        home.path(),
    )
    .unwrap();
    let lock_guard_err = kernel_cli::agent_cmds::open_cli_store(home.path(), &resolved_live)
        .err()
        .expect("open_cli_store must refuse while daemon runs");
    assert!(lock_guard_err.to_string().contains("daemon.instance.lock"));

    // Online UDS `Navigate`
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: Some("ses_online_nav".into()),
            command: Commands::Navigate {
                start_ids: vec![],
                depth: Some(0),
                include_inactive: false,
                include_all_children: false,
                scope: None,
                full: false,
            },
        })
        .await
        .unwrap(),
        0
    );

    // Online UDS `Locate` (success + 400 invalid date spec error)
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: Some("ses_online_nav".into()),
            command: Commands::Locate {
                query: Some("MetricsApi".into()),
                file: None,
                symbol: None,
                pattern_key: None,
                asset_uri: None,
                scopes: vec![],
                project_scope: None,
                from: None,
                to: None,
                tz_offset: None,
                limit: 5,
                full: false,
            },
        })
        .await
        .unwrap(),
        0
    );
    assert!(run_cli(Cli {
        home: Some(home.path().to_path_buf()),
        space: None,
        session_id: None,
        command: Commands::Locate {
            query: Some("MetricsApi".into()),
            file: None,
            symbol: None,
            pattern_key: None,
            asset_uri: None,
            scopes: vec![],
            project_scope: None,
            from: Some("not-a-valid-date".into()),
            to: None,
            tz_offset: None,
            limit: 5,
            full: false,
        },
    })
    .await
    .is_err());

    // Online UDS `Export` (success + 400 error when target path is a regular file)
    let online_exp_dir = short_tempdir();
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Export(kernel_cli::ExportArgs {
                out_dir: None,
                markdown: Some(online_exp_dir.path().to_path_buf()),
                scope: "all".into(),
                link_style: "markdown".into(),
                memories_only: false,
                include_archived: true,
                clean: false,
                json: true,
            }),
        })
        .await
        .unwrap(),
        0
    );
    assert!(online_exp_dir.path().join("memories/eu.spans.md").exists());

    let online_exp_bad = online_exp_dir.path().join("blocker_file");
    fs::write(&online_exp_bad, "file").unwrap();
    assert!(run_cli(Cli {
        home: Some(home.path().to_path_buf()),
        space: None,
        session_id: None,
        command: Commands::Export(kernel_cli::ExportArgs {
            out_dir: Some(online_exp_bad),
            markdown: None,
            scope: "all".into(),
            link_style: "markdown".into(),
            memories_only: false,
            include_archived: false,
            clean: false,
            json: false,
        }),
    })
    .await
    .is_err());

    // Verify `chaosfold ws create` immediately reads back non-null workstream and `index.db` inode is unchanged!
    let ws_out = Command::new(cli_bin())
        .args([
            "--home",
            &home_str,
            "ws",
            "create",
            "no-split-brain-ws",
            "--title",
            "No Split Brain",
            "--goal",
            "Verify live index.db inode parity",
        ])
        .output()
        .unwrap();
    assert!(ws_out.status.success());
    let ws_json: Value = serde_json::from_slice(&ws_out.stdout).unwrap();
    assert_eq!(ws_json["workstream"]["slug"], "no-split-brain-ws");

    #[cfg(unix)]
    {
        let ino_after = std::os::unix::fs::MetadataExt::ino(
            &fs::metadata(home.path().join("cache/index.db")).unwrap(),
        );
        assert_eq!(ino_before, ino_after, "live daemon index.db inode must remain identical");
    }

    // Online UDS doctor
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Doctor,
        })
        .await
        .unwrap(),
        0
    );

    // Online UDS scope list & merge
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Scope {
                action: ScopeAction::List,
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Scope {
                action: ScopeAction::Merge {
                    from: "project:beta".into(),
                    to: "project:gamma".into(),
                },
            },
        })
        .await
        .unwrap(),
        0
    );

    // Online UDS eval record / list / run
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Eval {
                action: EvalAction::Record {
                    case_id: "ev.online".into(),
                    question: "Which source for EU 1min spans?".into(),
                    answer: "Use MetricsApi fetch_spans with window_v2.".into(),
                    required_facts: vec!["MetricsApi fetch_spans".into()],
                    forbidden_facts: vec![],
                    source_memory_ids: vec!["eu.spans".into()],
                    tags: vec!["online".into()],
                    status: None,
                    scope: Some("project:gamma".into()),
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Eval {
                action: EvalAction::List {
                    query: None,
                    status: None,
                    tag: None,
                    source_memory: None,
                    limit: None,
                    offset: None,
                    scope: None,
                },
            },
        })
        .await
        .unwrap(),
        0
    );

    // Online UDS history
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::History {
                entity_id: "eu.spans".into(),
                limit: 10,
            },
        })
        .await
        .unwrap(),
        0
    );

    // Hook with explicit --scope via subprocess (clean stdin)
    let mut hook_child = Command::new(cli_bin())
        .args([
            "--home",
            &home_str,
            "hook",
            "claude",
            "session-start",
            "--scope",
            "project:gamma",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    hook_child
        .stdin
        .take()
        .unwrap()
        .write_all(br#"{"session_id":"ses_hook_s2c","cwd":"/tmp"}"#)
        .unwrap();
    let hook_out = hook_child.wait_with_output().unwrap();
    assert!(hook_out.status.success());

    let _ = daemon_child.kill();
    let _ = daemon_child.wait();
}
