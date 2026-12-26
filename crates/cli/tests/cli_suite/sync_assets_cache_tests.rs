use kernel_cli::{
    run_cli, AssetAction, Cli, Commands, SyncAction,
};
use kernel_uds::UdsClient;
use kernel_store::Store;
use std::fs;
use std::process::{Command, Stdio};
use std::time::Duration;
use crate::cli_harness::{cli_bin, short_tempdir};

#[tokio::test]
async fn cli_sync_subcommands_cover_offline_and_online_uds() {
    let dir = short_tempdir();
    let bare = dir.path().join("remote.git");
    fs::create_dir_all(&bare).unwrap();
    let init_out = Command::new("git")
        .current_dir(&bare)
        .args(["init", "--bare", "-q"])
        .output()
        .unwrap();
    assert!(init_out.status.success());

    let home = short_tempdir();
    let bare_url = bare.to_string_lossy().to_string();

    // 1. Offline status (disabled)
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Sync {
                action: SyncAction::Status,
            },
        })
        .await
        .unwrap(),
        0
    );

    // 2. Offline init WITHOUT an encryption key MUST fail closed without writing config.toml or sync.key
    let missing_key_err = run_cli(Cli {
        home: Some(home.path().to_path_buf()),
        space: None,
        session_id: None,
        command: Commands::Sync {
            action: SyncAction::Init {
                git: bare_url.clone(),
                branch: "main".into(),
                interval: 60,
                encrypt: false,
                no_initial_sync: true,
            },
        },
    })
    .await
    .unwrap_err();
    let missing_err_str = missing_key_err.to_string();
    assert!(missing_err_str.contains("requires a valid XChaCha20-Poly1305 encryption key"));
    assert!(missing_err_str.contains("Cause:"));
    assert!(!home.path().join("sync.key").exists());
    assert!(!home.path().join("config.toml").exists());

    // 2b. Explicit keygen creates chmod 0600 sync.key, after which sync init succeeds with E2EE enforced
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Sync {
                action: SyncAction::Keygen {
                    force: false,
                    passphrase: None,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert!(home.path().join("sync.key").exists());
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Sync {
                action: SyncAction::Init {
                    git: bare_url.clone(),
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

    // 2c. Re-running init preserves existing sync.key without regenerating
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Sync {
                action: SyncAction::Init {
                    git: bare_url.clone(),
                    branch: "main".into(),
                    interval: 60,
                    encrypt: false,
                    no_initial_sync: true,
                },
            },
        })
        .await
        .unwrap(),
        0
    );

    // 3. Keygen --force overwrites key cleanly (random + passphrase-derived)
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Sync {
                action: SyncAction::Keygen {
                    force: true,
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
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Sync {
                action: SyncAction::Keygen {
                    force: true,
                    passphrase: Some("my-custom-passphrase".into()),
                },
            },
        })
        .await
        .unwrap(),
        0
    );

    // 4. Re-init without --encrypt flag STILL enforces E2EE + runs immediate offline initial sync
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Sync {
                action: SyncAction::Init {
                    git: bare_url.clone(),
                    branch: "main".into(),
                    interval: 60,
                    encrypt: false,
                    no_initial_sync: false,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    let saved_cfg = kernel_core::config::Config::load_strict(home.path()).unwrap();
    assert_eq!(
        saved_cfg.sync.encryption,
        kernel_core::config::SyncEncryptionMode::XChaCha20Poly1305
    );

    // 5. Offline `chaosfold sync now`
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Sync {
                action: SyncAction::Now { force: false },
            },
        })
        .await
        .unwrap(),
        0
    );

    // 6. Start live daemon and exercise online UDS status, now (ok), disable, and now (error)
    let home_str = home.path().to_string_lossy().to_string();
    let mut daemon_child = Command::new(cli_bin())
        .args(["--home", &home_str, "daemon", "--http-port", "0"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let uds = kernel_uds::UdsClient::new(home.path());
    for _ in 0..200 {
        if uds.healthz().await {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(uds.healthz().await);

    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Sync {
                action: SyncAction::Status,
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
            command: Commands::Sync {
                action: SyncAction::Now { force: true },
            },
        })
        .await
        .unwrap(),
        0
    );

    // Disable -> online `chaosfold sync now` returns error cleanly
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Sync {
                action: SyncAction::Disable,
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
        command: Commands::Sync {
            action: SyncAction::Now { force: true },
        },
    })
    .await
    .is_err());

    let _ = daemon_child.kill();
    let _ = daemon_child.wait();
}

#[tokio::test]
async fn cli_asset_tree_classify_candidates_and_objects_cover_offline_and_online() {
    let home = short_tempdir();
    let data_dir = short_tempdir();
    let csv = data_dir.path().join("events.csv");
    fs::write(&csv, "svc,ms\nAPI,120\n").unwrap();

    // Seed a pending candidate offline
    {
        let store = Store::open(home.path()).unwrap();
        store
            .record_asset_candidate(&kernel_store::AssetCandidateInput { path: &csv.to_string_lossy(), kind_hint: "file", ext: "csv", byte_size: 16, session_id: "ses_cli", cwd: &data_dir.path().to_string_lossy(), suggested_virtual_path: "Analytics/Events" })
            .unwrap();
    }

    // Offline paths: Tree, Candidates, DismissCandidate succeed; Classify/RenameFolder/Objects return clean Err
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Asset {
                action: AssetAction::Tree {
                    query: None,
                    kind: None,
                    include_skills: false,
                    include_inactive: false,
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
            command: Commands::Asset {
                action: AssetAction::Candidates {
                    status: "pending".into(),
                    limit: 20,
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
            command: Commands::Asset {
                action: AssetAction::DismissCandidate {
                    path: csv.to_string_lossy().to_string(),
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    for offline_only in [
        AssetAction::Classify {
            asset_id: "ast_1".into(),
            virtual_path: "Analytics/Events".into(),
        },
        AssetAction::RenameFolder {
            from: "Analytics".into(),
            to: "Research".into(),
        },
        AssetAction::Objects {
            asset_id: "ast_1".into(),
            prefix: None,
            limit: 10,
        },
        AssetAction::Disable {
            asset_id: "ast_1".into(),
            reason: Some("pause".into()),
        },
        AssetAction::Enable {
            asset_id: "ast_1".into(),
        },
        AssetAction::Deprecate {
            asset_id: "ast_1".into(),
            reason: Some("retired".into()),
            replaced_by: None,
        },
    ] {
        assert!(run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Asset {
                action: offline_only,
            },
        })
        .await
        .is_err());
    }

    // Online paths against live daemon over UDS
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

    // Register local directory via AssetRegister with --virtual-path
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::AssetRegister {
                source_url: format!("file://{}", data_dir.path().display()),
                uri: Some("dataset://fs/cli-events".into()),
                title: Some("CLI Events".into()),
                description: None,
                virtual_path: Some("Analytics/Raw".into()),
                link_memories: vec![],
            },
        })
        .await
        .unwrap(),
        0
    );

    for online_action in [
        AssetAction::Tree {
            query: None,
            kind: None,
            include_skills: false,
            include_inactive: false,
        },
        AssetAction::Classify {
            asset_id: "dataset://fs/cli-events".into(),
            virtual_path: "Analytics/Clean".into(),
        },
        AssetAction::RenameFolder {
            from: "Analytics/Clean".into(),
            to: "Analytics/Verified".into(),
        },
        AssetAction::Candidates {
            status: "all".into(),
            limit: 20,
        },
        AssetAction::DismissCandidate {
            path: csv.to_string_lossy().to_string(),
        },
        AssetAction::Objects {
            asset_id: "dataset://fs/cli-events".into(),
            prefix: None,
            limit: 20,
        },
    ] {
        assert_eq!(
            run_cli(Cli {
                home: Some(home.path().to_path_buf()),
                space: None,
            session_id: None,
                command: Commands::Asset {
                    action: online_action,
                },
            })
            .await
            .unwrap(),
            0
        );
    }

    // Online `chaosfold asset access` on an unknown/invalid asset or subpath MUST return Err (non-zero CLI exit)!
    assert!(run_cli(Cli {
        home: Some(home.path().to_path_buf()),
        space: None,
        session_id: None,
        command: Commands::Asset {
            action: AssetAction::Access {
                asset_id: "dataset://fs/nonexistent".into(),
                subpath: Some("v99".into()),
                materialize: false,
            },
        },
    })
    .await
    .is_err());

    let _ = daemon_child.kill();
    let _ = daemon_child.wait();
}

#[tokio::test]
async fn cli_cache_and_data_plane_offline_and_online() {
    use kernel_cli::{CacheAction, DataPlaneAction};
    use kernel_core::config::{Config, DataPlaneConfig, MountConfig};

    let home = short_tempdir();

    // Offline cache & data-plane commands
    for cmd in [
        Commands::Cache {
            action: CacheAction::Status,
        },
        Commands::Cache {
            action: CacheAction::Pin {
                target: "ck_demo".into(),
            },
        },
        Commands::Cache {
            action: CacheAction::Unpin {
                target: "ck_demo".into(),
            },
        },
        Commands::Cache {
            action: CacheAction::Prune {
                force_unpinned: true,
            },
        },
        Commands::DataPlane {
            action: DataPlaneAction::Status,
        },
        Commands::DataPlane {
            action: DataPlaneAction::Sync {
                transcripts_only: false,
                tables_only: false,
                rekey: false,
            },
        },
        Commands::DataPlane {
            action: DataPlaneAction::Sync {
                transcripts_only: true,
                tables_only: false,
                rekey: false,
            },
        },
        Commands::DataPlane {
            action: DataPlaneAction::Sync {
                transcripts_only: false,
                tables_only: true,
                rekey: false,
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
    // `--rekey` against local-only data_plane must fail cleanly rather than silently reporting skipped
    assert!(run_cli(Cli {
        home: Some(home.path().to_path_buf()),
        space: None,
        session_id: None,
        command: Commands::DataPlane {
            action: DataPlaneAction::Sync {
                transcripts_only: false,
                tables_only: true,
                rekey: true,
            },
        },
    })
    .await
    .is_err());

    // Online paths against live daemon over UDS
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
        Commands::Cache {
            action: CacheAction::Status,
        },
        Commands::Cache {
            action: CacheAction::Pin {
                target: "ck_demo".into(),
            },
        },
        Commands::Cache {
            action: CacheAction::Unpin {
                target: "ck_demo".into(),
            },
        },
        Commands::Cache {
            action: CacheAction::Prune {
                force_unpinned: false,
            },
        },
        Commands::DataPlane {
            action: DataPlaneAction::Status,
        },
        Commands::DataPlane {
            action: DataPlaneAction::Sync {
                transcripts_only: false,
                tables_only: false,
                rekey: false,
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

    // Online data-plane sync error propagation (400 when opendal mount is missing creds)
    let mut cfg = Config::default();
    cfg.mounts.insert(
        "bad_dp".into(),
        MountConfig {
            backend: "s3".into(),
            bucket: "b".into(),
            access_mode: "read_write".into(),
            ..MountConfig::default()
        },
    );
    cfg.data_plane = DataPlaneConfig {
        mode: "opendal".into(),
        mount_name: "bad_dp".into(),
        ..Default::default()
    };
    cfg.save(home.path()).unwrap();
    assert!(run_cli(Cli {
        home: Some(home.path().to_path_buf()),
        space: None,
            session_id: None,
        command: Commands::DataPlane {
            action: DataPlaneAction::Sync {
                transcripts_only: false,
                tables_only: false,
                rekey: false,
            },
        },
    })
    .await
    .is_err());

    let _ = daemon_child.kill();
    let _ = daemon_child.wait();
}
