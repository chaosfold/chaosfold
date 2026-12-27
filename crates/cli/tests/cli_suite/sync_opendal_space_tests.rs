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

    // 5. `sync init-opendal --provider fs --root <relative>` resolves relative root against CLI CWD
    let rel_tmp = tempfile::TempDir::new().unwrap();
    let rel_home = rel_tmp.path().join("cf-home");
    let rel_cwd = rel_tmp.path().join("workspace-cwd");
    std::fs::create_dir_all(&rel_home).unwrap();
    std::fs::create_dir_all(rel_cwd.join("rel-fs-backup")).unwrap();
    let keygen_rel = std::process::Command::new(env!("CARGO_BIN_EXE_chaosfold"))
        .args(["--home", rel_home.to_str().unwrap(), "sync", "keygen"])
        .output()
        .unwrap();
    assert!(keygen_rel.status.success());
    let init_rel = std::process::Command::new(env!("CARGO_BIN_EXE_chaosfold"))
        .current_dir(&rel_cwd)
        .args([
            "--home",
            rel_home.to_str().unwrap(),
            "sync",
            "init-opendal",
            "--provider",
            "fs",
            "--root",
            "./rel-fs-backup",
            "--no-initial-sync",
        ])
        .output()
        .unwrap();
    assert!(
        init_rel.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&init_rel.stderr)
    );
    let saved_cfg = kernel_core::config::Config::load_strict(&rel_home).unwrap();
    let saved_root = std::path::PathBuf::from(&saved_cfg.sync.opendal.root);
    assert!(
        saved_root.is_absolute(),
        "fs --root must be persisted as an absolute path, got: {}",
        saved_cfg.sync.opendal.root
    );
    assert_eq!(
        std::fs::canonicalize(&saved_root).unwrap(),
        std::fs::canonicalize(rel_cwd.join("rel-fs-backup")).unwrap()
    );

    // 5b. Cross-space mount isolation + mounted fs sub-prefix preservation + unset HOME tilde rejection
    let mut cfg_mounts = kernel_core::config::Config::load_strict(&rel_home).unwrap();
    cfg_mounts.mounts.insert(
        "backup".into(),
        kernel_core::config::MountConfig {
            backend: "fs".into(),
            root: rel_cwd.join("global-fs").to_string_lossy().to_string(),
            ..Default::default()
        },
    );
    let mut corp_mounts = std::collections::BTreeMap::new();
    corp_mounts.insert(
        "backup".into(),
        kernel_core::config::MountConfig {
            backend: "s3".into(),
            bucket: "corp-bucket".into(),
            ..Default::default()
        },
    );
    corp_mounts.insert(
        "corp_fs".into(),
        kernel_core::config::MountConfig {
            backend: "fs".into(),
            ..Default::default()
        },
    );
    cfg_mounts.spaces.insert(
        "corp".into(),
        kernel_core::config::SpaceConfig {
            mounts: corp_mounts,
            ..Default::default()
        },
    );
    cfg_mounts.save(&rel_home).unwrap();
    let corp_keygen = std::process::Command::new(env!("CARGO_BIN_EXE_chaosfold"))
        .args(["--home", rel_home.to_str().unwrap(), "--space", "corp", "sync", "keygen"])
        .output()
        .unwrap();
    assert!(corp_keygen.status.success());

    // Default space mount `backup` has explicit `root`: relative `--root control-plane` stays a sub-prefix
    let sub_pref = std::process::Command::new(env!("CARGO_BIN_EXE_chaosfold"))
        .current_dir(&rel_cwd)
        .args([
            "--home",
            rel_home.to_str().unwrap(),
            "sync",
            "init-opendal",
            "--mount",
            "backup",
            "--root",
            "control-plane",
            "--no-initial-sync",
        ])
        .output()
        .unwrap();
    assert!(sub_pref.status.success(), "stderr: {}", String::from_utf8_lossy(&sub_pref.stderr));
    assert_eq!(
        kernel_core::config::Config::load_strict(&rel_home)
            .unwrap()
            .sync
            .opendal
            .root,
        "control-plane"
    );

    // Named space `corp` mount `backup` is S3 (despite global `backup` being fs): prefix MUST stay relative
    let corp_s3 = std::process::Command::new(env!("CARGO_BIN_EXE_chaosfold"))
        .current_dir(&rel_cwd)
        .args([
            "--home",
            rel_home.to_str().unwrap(),
            "--space",
            "corp",
            "sync",
            "init-opendal",
            "--mount",
            "backup",
            "--root",
            "s3-prefix",
            "--no-initial-sync",
        ])
        .output()
        .unwrap();
    assert!(corp_s3.status.success(), "stderr: {}", String::from_utf8_lossy(&corp_s3.stderr));
    assert_eq!(
        kernel_core::config::Config::load_strict(&rel_home).unwrap().spaces["corp"]
            .sync
            .opendal
            .root,
        "s3-prefix"
    );

    // Named space `corp` mount `corp_fs` (fs, no mount root): relative `--root` resolves against CLI CWD
    let corp_fs = std::process::Command::new(env!("CARGO_BIN_EXE_chaosfold"))
        .current_dir(&rel_cwd)
        .args([
            "--home",
            rel_home.to_str().unwrap(),
            "--space",
            "corp",
            "sync",
            "init-opendal",
            "--mount",
            "corp_fs",
            "--root",
            "./rel-fs-backup",
            "--no-initial-sync",
        ])
        .output()
        .unwrap();
    assert!(corp_fs.status.success(), "stderr: {}", String::from_utf8_lossy(&corp_fs.stderr));
    assert_eq!(
        std::fs::canonicalize(
            &kernel_core::config::Config::load_strict(&rel_home).unwrap().spaces["corp"]
                .sync
                .opendal
                .root
        )
        .unwrap(),
        std::fs::canonicalize(rel_cwd.join("rel-fs-backup")).unwrap()
    );

    // Unset HOME with `--provider fs --root ~/sync` fails closed instead of joining `<cwd>/~/sync`
    let bad_tilde = std::process::Command::new(env!("CARGO_BIN_EXE_chaosfold"))
        .current_dir(&rel_cwd)
        .env_remove("HOME")
        .args([
            "--home",
            rel_home.to_str().unwrap(),
            "sync",
            "init-opendal",
            "--provider",
            "fs",
            "--root",
            "~/sync",
            "--no-initial-sync",
        ])
        .output()
        .unwrap();
    assert!(!bad_tilde.status.success());

    // 6. Isolated subprocess tilde (`~/...`) config bundle export -> import round-trip (zero writes to real $HOME)
    let fake_src_user_home = rel_tmp.path().join("fake-user-home-a");
    let fake_dst_user_home = rel_tmp.path().join("fake-user-home-b");
    let tilde_src_cf = fake_src_user_home.join(".chaosfold");
    let tilde_dst_cf = fake_dst_user_home.join(".chaosfold");
    std::fs::create_dir_all(tilde_src_cf.join("spaces/work")).unwrap();
    std::fs::create_dir_all(&tilde_dst_cf).unwrap();
    let k_tilde = kernel_sync::crypto::generate_key_bytes();
    kernel_sync::crypto::write_key_file(&tilde_src_cf.join("spaces/work/custom.key"), &k_tilde, true)
        .unwrap();
    let mut cfg_tilde = kernel_core::config::Config::default();
    cfg_tilde.spaces.insert(
        "work".into(),
        kernel_core::config::SpaceConfig {
            root_dir: "~/.chaosfold/spaces/work".into(),
            sync: kernel_core::config::SyncConfig {
                key_file: "~/.chaosfold/spaces/work/custom.key".into(),
                ..Default::default()
            },
            ..Default::default()
        },
    );
    cfg_tilde.save(&tilde_src_cf).unwrap();
    let exp_out = std::process::Command::new(env!("CARGO_BIN_EXE_chaosfold"))
        .env("HOME", &fake_src_user_home)
        .args(["--home", tilde_src_cf.to_str().unwrap(), "config", "export", "--json"])
        .output()
        .unwrap();
    assert!(exp_out.status.success(), "stderr: {}", String::from_utf8_lossy(&exp_out.stderr));
    let exp_v: serde_json::Value = serde_json::from_slice(&exp_out.stdout).unwrap();
    assert!(exp_v["key_slots"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s == "space:work:custom.key"));
    let bundle_tok = exp_v["bundle"].as_str().unwrap();
    let imp_out = std::process::Command::new(env!("CARGO_BIN_EXE_chaosfold"))
        .env("HOME", &fake_dst_user_home)
        .args([
            "--home",
            tilde_dst_cf.to_str().unwrap(),
            "config",
            "import",
            bundle_tok,
            "--force",
        ])
        .output()
        .unwrap();
    assert!(imp_out.status.success(), "stderr: {}", String::from_utf8_lossy(&imp_out.stderr));
    let imported_cfg = kernel_core::config::Config::load_strict(&tilde_dst_cf).unwrap();
    assert_eq!(imported_cfg.spaces["work"].root_dir, "spaces/work");
    assert_eq!(imported_cfg.spaces["work"].sync.key_file, "custom.key");
    let restored_key = kernel_sync::crypto::decode_key_base64(
        &std::fs::read_to_string(tilde_dst_cf.join("spaces/work/custom.key")).unwrap(),
    )
    .unwrap();
    assert_eq!(restored_key, k_tilde);
}
