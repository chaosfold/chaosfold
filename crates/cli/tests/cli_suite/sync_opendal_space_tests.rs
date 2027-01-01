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
                action: kernel_cli::SyncAction::Keygen { force: false },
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
                action: kernel_cli::SyncAction::Keygen { force: false },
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
                allow_external_paths: false,
            },
        },
    })
    .await
    .is_err());
    // Bundle contains external space root (`corp-ns`), so default import rejects it without opt-in
    let ext_err = run_cli(Cli {
        home: Some(new_mac_home.clone()),
        space: None,
        session_id: None,
        command: Commands::Config {
            action: kernel_cli::ConfigAction::Import {
                bundle: Some(exported.bundle.clone()),
                file: None,
                passphrase: Some("mig-pw".into()),
                force: true,
                device_label: Some("workstation-2".into()),
                allow_external_paths: false,
            },
        },
    })
    .await
    .unwrap_err()
    .to_string();
    assert!(
        ext_err.contains("--allow-external-paths"),
        "expected external space root guard error, got: {ext_err}"
    );
    // Import single Base64 token directly as CLI positional arg with explicit external-path opt-in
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
                    allow_external_paths: true,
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
    let saved_root = saved_cfg.sync.opendal.root.try_expand_tilde().unwrap();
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
            root: rel_cwd.join("global-fs").to_string_lossy().to_string().into(),
            access_mode: "read_write".into(),
            ..Default::default()
        },
    );
    let mut corp_mounts = std::collections::BTreeMap::new();
    corp_mounts.insert(
        "backup".into(),
        kernel_core::config::MountConfig {
            backend: "s3".into(),
            bucket: "corp-bucket".into(),
            access_mode: "read_write".into(),
            ..Default::default()
        },
    );
    corp_mounts.insert(
        "corp_fs".into(),
        kernel_core::config::MountConfig {
            backend: "fs".into(),
            access_mode: "read_write".into(),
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
            kernel_core::config::Config::load_strict(&rel_home).unwrap().spaces["corp"]
                .sync
                .opendal
                .root
                .try_expand_tilde()
                .unwrap()
        )
        .unwrap(),
        std::fs::canonicalize(rel_cwd.join("rel-fs-backup")).unwrap()
    );

    // Invalid mount name, empty fs root & `..` traversal sub-root fail closed even with `--no-initial-sync`
    for bad_args in [
        vec!["--home", rel_home.to_str().unwrap(), "sync", "init-opendal", "--mount", "missing_mount", "--no-initial-sync"],
        vec!["--home", rel_home.to_str().unwrap(), "sync", "init-opendal", "--mount", "backup", "--root", "../escape", "--no-initial-sync"],
        vec!["--home", rel_home.to_str().unwrap(), "sync", "init-opendal", "--provider", "fs", "--root", "", "--no-initial-sync"],
    ] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_chaosfold"))
            .args(bad_args)
            .output()
            .unwrap();
        assert!(!out.status.success());
    }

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

    // 7. Daemon sync-init recovery-key fingerprint verification:
    //    (a) Running daemon has CHAOSFOLD_SYNC_KEY=key_b while CLI resolves key_a -> fail closed BEFORE saving config.toml
    //    (b) Direct POST /api/v1/sync/now with wrong expected_key_fingerprint -> HTTP 400 BEFORE touching remote
    //    (c) Running daemon has NO CHAOSFOLD_SYNC_KEY while CLI passes CHAOSFOLD_SYNC_KEY=key_a (missing on-disk key) -> fail closed
    let fp_tmp = tempfile::TempDir::new().unwrap();
    let fp_home = fp_tmp.path().join("fp-home");
    let fp_remote = fp_tmp.path().join("fp-remote");
    std::fs::create_dir_all(&fp_home).unwrap();
    std::fs::create_dir_all(&fp_remote).unwrap();
    let key_a = kernel_sync::crypto::generate_key_bytes();
    let key_b = kernel_sync::crypto::generate_key_bytes();
    let key_b_b64 = kernel_sync::crypto::encode_key_base64(&key_b);
    let fp_a = kernel_sync::crypto::key_fingerprint(&key_a);
    let fp_b = kernel_sync::crypto::key_fingerprint(&key_b);
    assert_ne!(fp_a, fp_b);
    kernel_sync::crypto::write_key_file(&fp_home.join("sync.key"), &key_a, false).unwrap();

    // Start daemon with CHAOSFOLD_SYNC_KEY = key_b (mismatched vs on-disk sync.key = key_a)
    let mut daemon_b = std::process::Command::new(env!("CARGO_BIN_EXE_chaosfold"))
        .env(kernel_sync::crypto::SYNC_KEY_ENV, &key_b_b64)
        .args(["--home", fp_home.to_str().unwrap(), "daemon", "--http-port", "0"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let uds_fp = kernel_uds::UdsClient::new(&fp_home);
    for _ in 0..200 {
        if uds_fp.healthz().await {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(uds_fp.healthz().await);

    // CLI without CHAOSFOLD_SYNC_KEY resolves key_a from file; daemon has key_b -> MUST fail closed
    let mismatch_out = std::process::Command::new(env!("CARGO_BIN_EXE_chaosfold"))
        .env_remove(kernel_sync::crypto::SYNC_KEY_ENV)
        .args([
            "--home",
            fp_home.to_str().unwrap(),
            "sync",
            "init-opendal",
            "--provider",
            "fs",
            "--root",
            fp_remote.to_str().unwrap(),
            "--no-initial-sync",
        ])
        .output()
        .unwrap();
    assert!(!mismatch_out.status.success());
    let mismatch_err = String::from_utf8_lossy(&mismatch_out.stderr);
    assert!(
        mismatch_err.contains(&fp_b) && mismatch_err.contains(&fp_a),
        "expected both daemon and CLI key fingerprints in error, got: {mismatch_err}"
    );
    assert!(
        !kernel_core::config::Config::load_strict(&fp_home).unwrap().sync.enabled,
        "config.toml must remain unmodified when daemon key fingerprint mismatches"
    );

    // Enable sync with matching CHAOSFOLD_SYNC_KEY=key_b, then verify daemon rejects wrong expected_key_fingerprint on /api/v1/sync/now
    let match_out = std::process::Command::new(env!("CARGO_BIN_EXE_chaosfold"))
        .env(kernel_sync::crypto::SYNC_KEY_ENV, &key_b_b64)
        .args([
            "--home",
            fp_home.to_str().unwrap(),
            "sync",
            "init-opendal",
            "--provider",
            "fs",
            "--root",
            fp_remote.to_str().unwrap(),
            "--no-initial-sync",
        ])
        .output()
        .unwrap();
    assert!(
        match_out.status.success(),
        "matching env key should succeed, stderr: {}",
        String::from_utf8_lossy(&match_out.stderr)
    );
    let (bad_st, bad_body) = uds_fp
        .request_raw(
            http::Method::POST,
            "/api/v1/sync/now",
            Some(serde_json::json!({ "force": true, "expected_key_fingerprint": fp_a })),
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(bad_st, http::StatusCode::BAD_REQUEST);
    assert!(
        bad_body["error"]
            .as_str()
            .unwrap_or("")
            .contains("key fingerprint mismatch"),
        "expected daemon key fingerprint mismatch error, got: {bad_body}"
    );
    assert!(!fp_remote.join("meta/manifest.json").exists());

    // Blank expected_key_fingerprint fails closed with HTTP 400
    let (empty_st, _) = uds_fp
        .request_raw(
            http::Method::POST,
            "/api/v1/sync/now",
            Some(serde_json::json!({ "force": true, "expected_key_fingerprint": "   " })),
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(empty_st, http::StatusCode::BAD_REQUEST);

    // Matching expected_key_fingerprint succeeds and publishes manifest
    let (ok_st, _) = uds_fp
        .request_raw(
            http::Method::POST,
            "/api/v1/sync/now",
            Some(serde_json::json!({ "force": true, "expected_key_fingerprint": fp_b })),
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(ok_st, http::StatusCode::OK);
    assert!(fp_remote.join("meta/manifest.json").is_file());

    let _ = daemon_b.kill();
    let _ = daemon_b.wait();

    // Also test daemon WITHOUT CHAOSFOLD_SYNC_KEY vs CLI WITH CHAOSFOLD_SYNC_KEY=key_b (different from on-disk key_a)
    let fp_home2 = fp_tmp.path().join("fp-home-2");
    std::fs::create_dir_all(&fp_home2).unwrap();
    kernel_sync::crypto::write_key_file(&fp_home2.join("sync.key"), &key_a, false).unwrap();
    let mut daemon_no_env = std::process::Command::new(env!("CARGO_BIN_EXE_chaosfold"))
        .env_remove(kernel_sync::crypto::SYNC_KEY_ENV)
        .args(["--home", fp_home2.to_str().unwrap(), "daemon", "--http-port", "0"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let uds_fp2 = kernel_uds::UdsClient::new(&fp_home2);
    for _ in 0..200 {
        if uds_fp2.healthz().await {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(uds_fp2.healthz().await);
    let cli_env_mismatch = std::process::Command::new(env!("CARGO_BIN_EXE_chaosfold"))
        .env(kernel_sync::crypto::SYNC_KEY_ENV, &key_b_b64)
        .args([
            "--home",
            fp_home2.to_str().unwrap(),
            "sync",
            "init-opendal",
            "--provider",
            "fs",
            "--root",
            fp_remote.to_str().unwrap(),
            "--no-initial-sync",
        ])
        .output()
        .unwrap();
    assert!(!cli_env_mismatch.status.success());
    assert!(
        !kernel_core::config::Config::load_strict(&fp_home2).unwrap().sync.enabled,
        "config.toml must remain unmodified when CLI env key differs from daemon's on-disk key"
    );
    // Failing initial sync rolls back `sync.enabled` via CAS so background sync is not left armed
    let missing_parent_remote = fp_tmp.path().join("missing-parent").join("unmounted-sub");
    let init_rollback = std::process::Command::new(env!("CARGO_BIN_EXE_chaosfold"))
        .env_remove(kernel_sync::crypto::SYNC_KEY_ENV)
        .args([
            "--home",
            fp_home2.to_str().unwrap(),
            "sync",
            "init-opendal",
            "--provider",
            "fs",
            "--root",
            missing_parent_remote.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!init_rollback.status.success());
    assert!(
        !kernel_core::config::Config::load_strict(&fp_home2).unwrap().sync.enabled,
        "failed initial sync must roll back sync.enabled to false"
    );
    let _ = daemon_no_env.kill();
    let _ = daemon_no_env.wait();

    // Divergent $HOME file-backed key (no CHAOSFOLD_SYNC_KEY): daemon and CLI resolve ~/shared.key
    // under different $HOME dirs -> pre-save check catches mismatch before modifying config.toml
    let home_daemon = fp_tmp.path().join("user-home-daemon");
    let home_cli = fp_tmp.path().join("user-home-cli");
    let fp_home3 = fp_tmp.path().join("fp-home-3");
    std::fs::create_dir_all(&home_daemon).unwrap();
    std::fs::create_dir_all(&home_cli).unwrap();
    std::fs::create_dir_all(&fp_home3).unwrap();
    kernel_sync::crypto::write_key_file(&home_daemon.join("shared.key"), &key_b, false).unwrap();
    kernel_sync::crypto::write_key_file(&home_cli.join("shared.key"), &key_a, false).unwrap();
    let mut cfg_tilde_key = kernel_core::config::Config::default();
    cfg_tilde_key.sync.key_file = "~/shared.key".into();
    cfg_tilde_key.save(&fp_home3).unwrap();
    let mut daemon_home_b = std::process::Command::new(env!("CARGO_BIN_EXE_chaosfold"))
        .env("HOME", &home_daemon)
        .env_remove(kernel_sync::crypto::SYNC_KEY_ENV)
        .args(["--home", fp_home3.to_str().unwrap(), "daemon", "--http-port", "0"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let uds_fp3 = kernel_uds::UdsClient::new(&fp_home3);
    for _ in 0..200 {
        if uds_fp3.healthz().await {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(uds_fp3.healthz().await);
    let home_mismatch = std::process::Command::new(env!("CARGO_BIN_EXE_chaosfold"))
        .env("HOME", &home_cli)
        .env_remove(kernel_sync::crypto::SYNC_KEY_ENV)
        .args([
            "--home",
            fp_home3.to_str().unwrap(),
            "sync",
            "init-opendal",
            "--provider",
            "fs",
            "--root",
            fp_remote.to_str().unwrap(),
            "--no-initial-sync",
        ])
        .output()
        .unwrap();
    assert!(!home_mismatch.status.success());
    assert!(!kernel_core::config::Config::load_strict(&fp_home3).unwrap().sync.enabled);

    // Changing --key-file to a divergent ~/other.key stages enabled=false, verifies daemon,
    // rejects mismatch, and rolls back key_file cleanly so background sync is never armed.
    kernel_sync::crypto::write_key_file(&home_cli.join("other.key"), &key_a, false).unwrap();
    let staged_mismatch = std::process::Command::new(env!("CARGO_BIN_EXE_chaosfold"))
        .env("HOME", &home_cli)
        .env_remove(kernel_sync::crypto::SYNC_KEY_ENV)
        .args([
            "--home",
            fp_home3.to_str().unwrap(),
            "sync",
            "init-opendal",
            "--provider",
            "fs",
            "--root",
            fp_remote.to_str().unwrap(),
            "--key-file",
            "~/other.key",
            "--no-initial-sync",
        ])
        .output()
        .unwrap();
    assert!(!staged_mismatch.status.success());
    let after_staged = kernel_core::config::Config::load_strict(&fp_home3).unwrap();
    assert!(!after_staged.sync.enabled);
    assert_eq!(after_staged.sync.key_file, "~/shared.key");

    // Unsupported mount backend (`http`) is rejected BEFORE saving config.toml even with --no-initial-sync.
    let mut http_mount_cfg = kernel_core::config::Config::load_strict(&fp_home3).unwrap();
    http_mount_cfg.mounts.insert(
        "docs".into(),
        kernel_core::config::MountConfig {
            backend: "http".into(),
            ..Default::default()
        },
    );
    http_mount_cfg.save(&fp_home3).unwrap();
    let bad_mount_init = std::process::Command::new(env!("CARGO_BIN_EXE_chaosfold"))
        .env("HOME", &home_daemon)
        .env_remove(kernel_sync::crypto::SYNC_KEY_ENV)
        .args([
            "--home",
            fp_home3.to_str().unwrap(),
            "sync",
            "init-opendal",
            "--mount",
            "docs",
            "--no-initial-sync",
        ])
        .output()
        .unwrap();
    assert!(!bad_mount_init.status.success());
    assert!(
        String::from_utf8_lossy(&bad_mount_init.stderr).contains("unsupported sync.opendal provider")
    );
    assert!(!kernel_core::config::Config::load_strict(&fp_home3).unwrap().sync.enabled);

    // `chaosfold sync now` and `sync compact` propagate caller's CHAOSFOLD_SYNC_KEY fingerprint
    // and fail closed when it disagrees with the running daemon's key.
    let init_ok = std::process::Command::new(env!("CARGO_BIN_EXE_chaosfold"))
        .env("HOME", &home_daemon)
        .env_remove(kernel_sync::crypto::SYNC_KEY_ENV)
        .args([
            "--home",
            fp_home3.to_str().unwrap(),
            "sync",
            "init-opendal",
            "--provider",
            "fs",
            "--root",
            fp_remote.to_str().unwrap(),
            "--no-initial-sync",
        ])
        .output()
        .unwrap();
    assert!(init_ok.status.success(), "{}", String::from_utf8_lossy(&init_ok.stderr));
    let key_a_b64 = kernel_sync::crypto::encode_key_base64(&key_a);
    let sync_now_mismatch = std::process::Command::new(env!("CARGO_BIN_EXE_chaosfold"))
        .env("HOME", &home_daemon)
        .env(kernel_sync::crypto::SYNC_KEY_ENV, &key_a_b64)
        .args(["--home", fp_home3.to_str().unwrap(), "sync", "now"])
        .output()
        .unwrap();
    assert!(!sync_now_mismatch.status.success());
    assert!(
        String::from_utf8_lossy(&sync_now_mismatch.stderr).contains("fingerprint mismatch"),
        "stderr: {}",
        String::from_utf8_lossy(&sync_now_mismatch.stderr)
    );
    let compact_mismatch = std::process::Command::new(env!("CARGO_BIN_EXE_chaosfold"))
        .env("HOME", &home_daemon)
        .env(kernel_sync::crypto::SYNC_KEY_ENV, &key_a_b64)
        .args(["--home", fp_home3.to_str().unwrap(), "sync", "compact"])
        .output()
        .unwrap();
    assert!(!compact_mismatch.status.success());
    assert!(
        String::from_utf8_lossy(&compact_mismatch.stderr).contains("fingerprint mismatch"),
        "stderr: {}",
        String::from_utf8_lossy(&compact_mismatch.stderr)
    );
    let _ = daemon_home_b.kill();
    let _ = daemon_home_b.wait();

    // Offline `chaosfold space list` fails closed when `[spaces.default]` is defined instead of
    // silently dropping valid named spaces.
    let reserved_home = tmp.path().join("reserved-default-list");
    std::fs::create_dir_all(&reserved_home).unwrap();
    std::fs::write(
        reserved_home.join("config.toml"),
        "[spaces.default]\nlabel = \"Bad\"\n[spaces.corp]\nlabel = \"Corp\"\n",
    )
    .unwrap();
    let list_reserved = std::process::Command::new(env!("CARGO_BIN_EXE_chaosfold"))
        .env("HOME", &home_daemon)
        .args(["--home", reserved_home.to_str().unwrap(), "space", "list"])
        .output()
        .unwrap();
    assert!(!list_reserved.status.success());
    assert!(
        String::from_utf8_lossy(&list_reserved.stderr).contains("reserved for the root home"),
        "stderr: {}",
        String::from_utf8_lossy(&list_reserved.stderr)
    );

    // Offline CLI store opens validate the full space layout and reject colliding `memory_dir`s.
    let collide_home = tmp.path().join("offline-collide-spaces");
    let shared_space_dir = collide_home.join("shared-dir");
    std::fs::create_dir_all(&shared_space_dir).unwrap();
    std::fs::write(
        collide_home.join("config.toml"),
        format!(
            "[spaces.a]\nroot_dir = {:?}\n[spaces.b]\nroot_dir = {:?}\n",
            shared_space_dir.to_string_lossy(),
            shared_space_dir.to_string_lossy()
        ),
    )
    .unwrap();
    let offline_collide = std::process::Command::new(env!("CARGO_BIN_EXE_chaosfold"))
        .env("HOME", &home_daemon)
        .args([
            "--home",
            collide_home.to_str().unwrap(),
            "--space",
            "a",
            "sync",
            "now",
        ])
        .output()
        .unwrap();
    assert!(!offline_collide.status.success());
    assert!(
        String::from_utf8_lossy(&offline_collide.stderr).contains("collides with"),
        "stderr: {}",
        String::from_utf8_lossy(&offline_collide.stderr)
    );
}
