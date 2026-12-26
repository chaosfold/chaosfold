use kernel_cli::{
    run_cli, Cli, Commands,
};

#[tokio::test]
async fn cli_sync_init_opendal_default_and_named_namespace_lifecycle() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let bucket_def = tmp.path().join("bucket-def");
    let bucket_ns = tmp.path().join("bucket-ns");
    std::fs::create_dir_all(&bucket_def).unwrap();
    std::fs::create_dir_all(&bucket_ns).unwrap();

    // 1. Default namespace: init-opendal without sync.key MUST fail closed; after keygen, E2EE sync succeeds
    let missing_err = run_cli(Cli {
        home: Some(home.clone()),
        space: None,
        session_id: None,
        command: Commands::Sync {
            action: kernel_cli::SyncAction::InitOpendal {
                mount: String::new(),
                provider: "fs".into(),
                bucket: String::new(),
                region: String::new(),
                endpoint: String::new(),
                root: bucket_def.to_string_lossy().to_string(),
                interval: 45,
                encrypt: false,
                key_file: None,
                no_initial_sync: false,
            },
        },
    })
    .await
    .unwrap_err();
    let missing_err_str = missing_err.to_string();
    assert!(missing_err_str.contains("requires a valid XChaCha20-Poly1305 encryption key"));
    assert!(missing_err_str.contains("Cause:"));
    assert!(!bucket_def.join("meta/manifest.json").exists());

    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: None,
            session_id: None,
            command: Commands::Sync {
                action: kernel_cli::SyncAction::Keygen {
                    force: false,
                    passphrase: Some("default-space-pw".into()),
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
            space: None,
            session_id: None,
            command: Commands::Sync {
                action: kernel_cli::SyncAction::InitOpendal {
                    mount: String::new(),
                    provider: "fs".into(),
                    bucket: String::new(),
                    region: String::new(),
                    endpoint: String::new(),
                    root: bucket_def.to_string_lossy().to_string(),
                    interval: 45,
                    encrypt: false,
                    key_file: None,
                    no_initial_sync: false,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert!(bucket_def.join("meta/manifest.json").is_file());

    // 2. Named namespace: explicit keygen then encrypted init-opendal, then reusing shared key
    let ns_dir = tmp.path().join("corp-ns");
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: None,
            session_id: None,
            command: Commands::Space {
                action: kernel_cli::SpaceAction::Init {
                    name: "corp-work".into(),
                    root_dir: Some(ns_dir.to_string_lossy().to_string()),
                    memory_dir: None,
                    data_dir: None,
                    credentials_file: None,
                    git_remotes: vec!["*git.corp.example*".into()],
                    paths: vec![],
                    label: Some("Corp Work".into()),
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
            space: Some("corp-work".into()),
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
            space: Some("corp-work".into()),
            session_id: None,
            command: Commands::Sync {
                action: kernel_cli::SyncAction::InitOpendal {
                    mount: String::new(),
                    provider: "fs".into(),
                    bucket: String::new(),
                    region: String::new(),
                    endpoint: String::new(),
                    root: bucket_ns.to_string_lossy().to_string(),
                    interval: 60,
                    encrypt: true,
                    key_file: None,
                    no_initial_sync: true,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    let generated_key = ns_dir.join("sync.key");
    assert!(generated_key.is_file());

    // Re-init with explicit shared key_file & live sync
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: Some("corp-work".into()),
            session_id: None,
            command: Commands::Sync {
                action: kernel_cli::SyncAction::InitOpendal {
                    mount: String::new(),
                    provider: "fs".into(),
                    bucket: String::new(),
                    region: String::new(),
                    endpoint: String::new(),
                    root: bucket_ns.to_string_lossy().to_string(),
                    interval: 60,
                    encrypt: true,
                    key_file: Some(generated_key.to_string_lossy().to_string()),
                    no_initial_sync: false,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert!(bucket_ns.join("meta/manifest.json").is_file());

    // 3. Single-string Base64 config export (raw + --json + --passphrase) & import onto new Mac home
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: None,
            session_id: None,
            command: Commands::Config {
                action: kernel_cli::ConfigAction::Export {
                    passphrase: None,
                    json: false,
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
            space: None,
            session_id: None,
            command: Commands::Config {
                action: kernel_cli::ConfigAction::Export {
                    passphrase: Some("mig-pw".into()),
                    json: true,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    let exported =
        kernel_sync::bundle::export_config_bundle(&home, Some("mig-pw")).unwrap();
    let new_mac_home = tmp.path().join("new-mac-home");
    // Missing bundle arg fails cleanly
    assert!(run_cli(Cli {
        home: Some(new_mac_home.clone()),
        space: None,
        session_id: None,
        command: Commands::Config {
            action: kernel_cli::ConfigAction::Import {
                bundle: None,
                file: None,
                passphrase: None,
                force: false,
                device_label: None,
            },
        },
    })
    .await
    .is_err());
    // Import single Base64 token directly as CLI positional arg
    assert_eq!(
        run_cli(Cli {
            home: Some(new_mac_home.clone()),
            space: None,
            session_id: None,
            command: Commands::Config {
                action: kernel_cli::ConfigAction::Import {
                    bundle: Some(exported.bundle),
                    file: None,
                    passphrase: Some("mig-pw".into()),
                    force: true,
                    device_label: Some("workstation-2".into()),
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        kernel_core::config::Config::load_or_default(&new_mac_home).device_label,
        "workstation-2"
    );

    // 4. Offline & online `chaosfold sync compact` (remote OpenDAL single_writer + --local-only + error propagation)
    {
        let mut cfg = kernel_core::config::Config::load_strict(&home).unwrap();
        cfg.sync.opendal.single_writer = true;
        cfg.save(&home).unwrap();
    }
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: None,
            session_id: None,
            command: Commands::Sync {
                action: kernel_cli::SyncAction::Compact {
                    local_only: false,
                    prune_now: true,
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
            space: None,
            session_id: None,
            command: Commands::Sync {
                action: kernel_cli::SyncAction::Compact {
                    local_only: true,
                    prune_now: false,
                },
            },
        })
        .await
        .unwrap(),
        0
    );

    // Online daemon compact (ok + bad-backend 400 error branch)
    let (tx_c, rx_c) = tokio::sync::oneshot::channel::<()>();
    let h_c = home.clone();
    let srv_c = tokio::spawn(async move {
        let _ = kernel_daemon::run_daemon_with_shutdown(&h_c, Some(0), None, async move {
            let _ = rx_c.await;
        })
        .await;
    });
    let uds_c = kernel_uds::UdsClient::new(&home);
    for _ in 0..40 {
        if uds_c.healthz().await {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: None,
            session_id: None,
            command: Commands::Sync {
                action: kernel_cli::SyncAction::Compact {
                    local_only: false,
                    prune_now: true,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    // Corrupt sync.backend -> daemon returns 400 -> run_sync_compact bails cleanly
    let mut bad_cfg = kernel_core::config::Config::load_or_default(&home);
    bad_cfg.sync.enabled = true;
    bad_cfg.sync.backend = "unsupported-xyz".into();
    bad_cfg.save(&home).unwrap();
    assert!(run_cli(Cli {
        home: Some(home.clone()),
        space: None,
        session_id: None,
        command: Commands::Sync {
            action: kernel_cli::SyncAction::Compact {
                local_only: false,
                prune_now: false,
            },
        },
    })
    .await
    .is_err());
    let _ = tx_c.send(());
    let _ = srv_c.await;
}
