use kernel_cli::{
    run_cli, Cli, Commands,
};
use kernel_uds::UdsClient;
use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Duration;
use crate::cli_harness::{cli_bin, short_tempdir};

#[tokio::test]
async fn cli_query_catalog_sql_and_materialize_offline_and_online() {
    use kernel_cli::QueryAction;

    let home = short_tempdir();

    // Offline query catalog, sql, materialize (with and without min_rows)
    for cmd in [
        Commands::Query {
            action: QueryAction::Catalog,
        },
        Commands::Query {
            action: QueryAction::Sql {
                sql: "SELECT 1 AS a, 'ok' AS status".into(),
                limit: 10,
                engine: None,
                assets: vec![],
            },
        },
        Commands::Query {
            action: QueryAction::Materialize {
                sql: "SELECT 1 AS a".into(),
                slug: Some("cli_mat_off".into()),
                title: Some("CLI Mat Off".into()),
                virtual_path: Some("Crystallized/CLI".into()),
                min_rows: Some(1),
                expected_revision: None,
                resolve_conflicts: vec![],
            },
        },
        Commands::Query {
            action: QueryAction::Materialize {
                sql: "SELECT 2 AS b".into(),
                slug: Some("cli_mat_draft".into()),
                title: None,
                virtual_path: None,
                min_rows: None,
                expected_revision: None,
                resolve_conflicts: vec![],
            },
        },
    ] {
        assert_eq!(
            run_cli(Cli {
                home: Some(home.path().to_path_buf()),
                space: None,
            session_id: None,
                command: cmd,
            })
            .await
            .unwrap(),
            0
        );
    }

    // Online query subcommands against live daemon over UDS
    let home_str = home.path().to_string_lossy().to_string();
    let mut daemon_child = Command::new(cli_bin())
        .args(["--home", &home_str, "daemon", "--http-port", "0"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let uds = UdsClient::new(home.path());
    for _ in 0..400 {
        if uds.healthz().await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(uds.healthz().await);

    for cmd in [
        Commands::Query {
            action: QueryAction::Catalog,
        },
        Commands::Query {
            action: QueryAction::Sql {
                sql: "SELECT a FROM cli_mat_off".into(),
                limit: 10,
                engine: Some("datafusion".into()),
                assets: vec![],
            },
        },
        Commands::Query {
            action: QueryAction::Materialize {
                sql: "SELECT a FROM cli_mat_off".into(),
                slug: Some("cli_mat_on".into()),
                title: Some("CLI Mat On".into()),
                virtual_path: None,
                min_rows: Some(1),
                expected_revision: None,
                resolve_conflicts: vec![],
            },
        },
    ] {
        assert_eq!(
            run_cli(Cli {
                home: Some(home.path().to_path_buf()),
                space: None,
            session_id: None,
                command: cmd,
            })
            .await
            .unwrap(),
            0
        );
    }

    // Online error propagation (DROP denied by SQL sandbox)
    assert!(run_cli(Cli {
        home: Some(home.path().to_path_buf()),
        space: None,
            session_id: None,
        command: Commands::Query {
            action: QueryAction::Sql {
                sql: "DROP TABLE cli_mat_off".into(),
                limit: 10,
                engine: None,
                assets: vec![],
            },
        },
    })
    .await
    .is_err());

    assert!(run_cli(Cli {
        home: Some(home.path().to_path_buf()),
        space: None,
            session_id: None,
        command: Commands::Query {
            action: QueryAction::Materialize {
                sql: "DROP TABLE cli_mat_off".into(),
                slug: None,
                title: None,
                virtual_path: None,
                min_rows: None,
                expected_revision: None,
                resolve_conflicts: vec![],
            },
        },
    })
    .await
    .is_err());

    let _ = daemon_child.kill();
    let _ = daemon_child.wait();
}

#[test]
fn write_line_safe_ignores_broken_pipe_and_propagates_other_io_errors() {
    struct FailWriter(std::io::ErrorKind);
    impl std::io::Write for FailWriter {
        fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::new(self.0, "simulated"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let mut ok_buf = Vec::new();
    kernel_cli::write_line_safe(&mut ok_buf, "hello").unwrap();
    assert_eq!(String::from_utf8(ok_buf).unwrap(), "hello\n");

    let mut bp = FailWriter(std::io::ErrorKind::BrokenPipe);
    kernel_cli::write_line_safe(&mut bp, "truncated").unwrap();

    let mut perm = FailWriter(std::io::ErrorKind::PermissionDenied);
    assert!(kernel_cli::write_line_safe(&mut perm, "boom").is_err());
}

#[tokio::test]
async fn cli_namespace_init_list_resolve_sync_and_isolation_lifecycle() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("cf-home");
    let mem_dir = tmp.path().join("corp-mem");
    let data_dir = tmp.path().join("corp-data");
    let corp_repo = tmp.path().join("work-corp");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&corp_repo).unwrap();

    // 1. chaosfold ns init creates a split-directory namespace with git_remote + local path rules
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: None,
            session_id: None,
            command: Commands::Space {
                action: kernel_cli::SpaceAction::Init {
                    name: "corp".into(),
                    label: Some("Corp Vault".into()),
                    root_dir: Some(tmp.path().join("unused-root").to_string_lossy().to_string()),
                    memory_dir: Some(mem_dir.to_string_lossy().to_string()),
                    data_dir: Some(data_dir.to_string_lossy().to_string()),
                    credentials_file: Some("corp-creds.toml".into()),
                    git_remotes: vec!["git.example.com/ai".into()],
                    paths: vec![corp_repo.to_string_lossy().to_string()],
                    priority: Some(10),
                },
            },
        })
        .await
        .unwrap(),
        0
    );

    // Re-running `space init` without `--priority` must preserve existing priority (10)
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: None,
            session_id: None,
            command: Commands::Space {
                action: kernel_cli::SpaceAction::Init {
                    name: "corp".into(),
                    label: Some("Corp Vault v2".into()),
                    root_dir: None,
                    memory_dir: None,
                    data_dir: None,
                    credentials_file: None,
                    git_remotes: vec![],
                    paths: vec![],
                    priority: None,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    let reloaded_cfg = kernel_core::config::Config::load_strict(&home).unwrap();
    assert_eq!(reloaded_cfg.spaces["corp"].priority, 10);
    assert_eq!(reloaded_cfg.spaces["corp"].label, "Corp Vault v2");

    // Invalid namespace ID and colliding memory_dir are rejected
    assert!(run_cli(Cli {
        home: Some(home.clone()),
        space: None,
            session_id: None,
        command: Commands::Space {
            action: kernel_cli::SpaceAction::Init {
                name: "default".into(),
                label: None,
                root_dir: None,
                memory_dir: None,
                data_dir: None,
                credentials_file: None,
                git_remotes: vec![],
                paths: vec![],
                priority: None,
            },
        },
    })
    .await
    .is_err());
    assert!(run_cli(Cli {
        home: Some(home.clone()),
        space: None,
            session_id: None,
        command: Commands::Space {
            action: kernel_cli::SpaceAction::Init {
                name: "dup".into(),
                label: None,
                root_dir: None,
                memory_dir: Some(mem_dir.to_string_lossy().to_string()),
                data_dir: None,
                credentials_file: None,
                git_remotes: vec![],
                paths: vec![],
                priority: None,
            },
        },
    })
    .await
    .is_err());

    // Also test root_dir-only init (memory_dir = None), unknown --ns on offline list/resolve/hook
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: None,
            session_id: None,
            command: Commands::Space {
                action: kernel_cli::SpaceAction::Init {
                    name: "simple".into(),
                    label: None,
                    root_dir: Some(tmp.path().join("simple-root").to_string_lossy().to_string()),
                    memory_dir: None,
                    data_dir: None,
                    credentials_file: None,
                    git_remotes: vec![],
                    paths: vec![],
                    priority: None,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: Some("ghost".into()),
            session_id: None,
            command: Commands::Space {
                action: kernel_cli::SpaceAction::List,
            },
        })
        .await
        .unwrap(),
        0
    );
    assert!(run_cli(Cli {
        home: Some(home.clone()),
        space: Some("ghost".into()),
            session_id: None,
        command: Commands::Space {
            action: kernel_cli::SpaceAction::Resolve {
                path: corp_repo.clone(),
            },
        },
    })
    .await
    .is_err());
    // Hook with unknown --space via subprocess (clean piped stdin)
    let dir_hook_fail = short_tempdir();
    fs::write(dir_hook_fail.path().join("run"), "not-a-dir").unwrap();
    let mut ghost_hook = Command::new(cli_bin())
        .args([
            "--home",
            dir_hook_fail.path().to_str().unwrap(),
            "--space",
            "ghost",
            "hook",
            "antigravity",
            "session-start",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    ghost_hook.stdin.as_mut().unwrap().write_all(b"{}").unwrap();
    let ghost_out = ghost_hook.wait_with_output().unwrap();
    assert!(ghost_out.status.success());

    // Legacy --ns flag & `ns` subcommand aliases are removed in v2
    use clap::Parser;
    assert!(Cli::try_parse_from(["chaosfold", "--ns", "corp", "status"]).is_err());
    assert!(Cli::try_parse_from(["chaosfold", "ns", "list"]).is_err());
    assert!(Cli::try_parse_from(["chaosfold", "namespace", "list"]).is_err());

    // 2. Offline ns list, ns resolve, status, sync init/status/keygen/disable, doctor on --ns corp
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: None,
            session_id: None,
            command: Commands::Space {
                action: kernel_cli::SpaceAction::List,
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: None,
            session_id: None,
            command: Commands::Space {
                action: kernel_cli::SpaceAction::Resolve {
                    path: corp_repo.clone(),
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: Some("corp".into()),
            session_id: None,
            command: Commands::Status,
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: Some("corp".into()),
            session_id: None,
            command: Commands::Sync {
                action: kernel_cli::SyncAction::Keygen {
                    force: false,
                    passphrase: None,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: Some("corp".into()),
            session_id: None,
            command: Commands::Sync {
                action: kernel_cli::SyncAction::Init {
                    git: "https://git.example.com/me/sync.git".into(),
                    branch: "main".into(),
                    interval: 60,
                    encrypt: true,
                    no_initial_sync: true,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert!(mem_dir.join("sync.key").exists());
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: Some("corp".into()),
            session_id: None,
            command: Commands::Sync {
                action: kernel_cli::SyncAction::Status,
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: Some("corp".into()),
            session_id: None,
            command: Commands::Sync {
                action: kernel_cli::SyncAction::Disable,
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: Some("corp".into()),
            session_id: None,
            command: Commands::Doctor,
        })
        .await
        .unwrap(),
        0
    );

    // 3. Online daemon: verify ns list, ui --ns corp, and memory upsert isolated to corp
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let h_srv = home.clone();
    let srv = tokio::spawn(async move {
        let _ = kernel_daemon::run_daemon_with_shutdown(&h_srv, Some(0), None, async move {
            let _ = rx.await;
        })
        .await;
    });
    let uds = kernel_uds::UdsClient::new(&home);
    for _ in 0..40 {
        if uds.healthz().await {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(uds.healthz().await);

    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: None,
            session_id: None,
            command: Commands::Space {
                action: kernel_cli::SpaceAction::List,
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: Some("corp".into()),
            session_id: None,
            command: Commands::Ui {
            open: false,
            host: None,
        },
        })
        .await
        .unwrap(),
        0
    );
    // Explicit unknown namespace fails cleanly instead of falling back
    assert!(run_cli(Cli {
        home: Some(home.clone()),
        space: Some("ghost".into()),
            session_id: None,
        command: Commands::Status,
    })
    .await
    .is_err());

    let _ = tx.send(());
    let _ = srv.await;
}
