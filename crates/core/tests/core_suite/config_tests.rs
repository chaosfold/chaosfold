use crate::{restore_env, ENV_LOCK};
use kernel_core::branding::{DEFAULT_HOME_DIR_NAME, DEFAULT_HTTP_PORT, DEFAULT_SPACE_ID, ENV_HOME};
use kernel_core::config::*;
use kernel_core::models::new_ulid;
use kernel_core::scope::ScopeMode;
use std::path::PathBuf;

#[test]
fn config_defaults_and_loading() {
    let _g = ENV_LOCK.lock().unwrap();

    let prev_host = std::env::var("HOSTNAME").ok();
    let prev_comp = std::env::var("COMPUTERNAME").ok();

    std::env::set_var("HOSTNAME", "host-a");
    std::env::remove_var("COMPUTERNAME");
    assert_eq!(Config::default().device_label, "host-a");

    std::env::remove_var("HOSTNAME");
    std::env::set_var("COMPUTERNAME", "comp-b");
    assert_eq!(Config::default().device_label, "comp-b");

    std::env::remove_var("COMPUTERNAME");
    let def = Config::default();
    assert_eq!(def.device_label, "local-device");
    assert_eq!(def.http_port, DEFAULT_HTTP_PORT);
    assert_eq!(def.redact_mode, RedactMode::Block);
    assert_eq!(def.wal_seal_ops, 200);
    assert_eq!(def.wal_seal_idle_secs, 300);
    assert_eq!(def.max_cache_gb, 20);
    assert!(def.mounts.is_empty());
    assert_eq!(def.hooks.stop_nudge, StopNudgeMode::EditsOnly);

    let base = std::env::temp_dir().join(format!("cf-cfg-test-{}", new_ulid()));
    std::fs::create_dir_all(&base).unwrap();

    let missing = Config::load_or_default(&base);
    assert_eq!(missing.http_port, DEFAULT_HTTP_PORT);

    std::fs::write(base.join("config.toml"), "not = [valid toml").unwrap();
    let invalid = Config::load_or_default(&base);
    assert_eq!(invalid.http_port, DEFAULT_HTTP_PORT);

    std::fs::write(
        base.join("config.toml"),
        r#"
[mounts.data]
backend = "s3"
bucket = "bkt"

[hooks]

[transcripts]

[dream]

[sync]
[sync.git]
[data_plane]
"#,
    )
    .unwrap();
    let loaded = Config::load_or_default(&base);
    assert_eq!(loaded.http_port, DEFAULT_HTTP_PORT);
    assert_eq!(loaded.mounts["data"].access_mode, "read_only");
    assert_eq!(loaded.mounts["data"].bucket, "bkt");
    assert_eq!(loaded.hooks.stop_nudge, StopNudgeMode::EditsOnly);
    assert!(loaded.transcripts.enabled);
    assert_eq!(loaded.transcripts.max_turn_chars, 32_768);
    assert_eq!(loaded.dream.nudge_min_sessions, 5);
    assert_eq!(loaded.dream.nudge_min_signal_turns, 10);
    assert_eq!(loaded.dream.lease_ttl_secs, 900);
    assert_eq!(loaded.dream.max_packet_chars, 36_000);
    assert!(!loaded.sync.enabled);
    assert_eq!(loaded.sync.backend, "none");
    assert_eq!(loaded.sync.interval_secs, 60);
    assert_eq!(loaded.sync.encryption.as_str(), "xchacha20poly1305");
    assert_eq!(SyncEncryptionMode::None.as_str(), "none");
    assert_eq!(SyncEncryptionMode::XChaCha20Poly1305.as_str(), "xchacha20poly1305");
    assert_eq!(loaded.sync.key_file, "sync.key");
    assert_eq!(loaded.sync.compact_min_segments, 200);
    assert_eq!(loaded.sync.compact_min_interval_secs, 86_400);
    assert_eq!(loaded.sync.compact_gc_grace_secs, 600);
    assert_eq!(loaded.sync.compact_retention_days, 90);
    assert_eq!(loaded.sync.pull_concurrency, 16);
    assert_eq!(loaded.sync.git.branch, "main");
    assert_eq!(loaded.sync.git.author_name, kernel_core::branding::SYNC_GIT_AUTHOR);
    assert_eq!(loaded.sync.git.author_email, kernel_core::branding::SYNC_GIT_EMAIL);
    assert!(loaded.data_plane.sync_tables);
    assert!(!loaded.data_plane.encrypt_tables);
    assert_eq!(loaded.effective_max_cache_bytes(), 20 * 1024 * 1024 * 1024);

    // Top-level `max_cache_gb` applies when `[data_plane] max_cache_gb` is unset,
    // while explicit `[data_plane]` / per-space `max_cache_gb` (even 20) takes precedence.
    let cfg_top: Config = toml::from_str("max_cache_gb = 1\n").unwrap();
    assert_eq!(cfg_top.effective_max_cache_bytes(), 1024 * 1024 * 1024);
    assert_eq!(
        cfg_top.effective_for_space("work").effective_max_cache_bytes(),
        1024 * 1024 * 1024
    );
    let cfg_override: Config = toml::from_str(
        "max_cache_gb = 5\n[data_plane]\nmax_cache_gb = 20\n[spaces.work.data_plane]\nmax_cache_gb = 2\n",
    )
    .unwrap();
    assert_eq!(cfg_override.effective_max_cache_bytes(), 20 * 1024 * 1024 * 1024);
    assert_eq!(
        cfg_override.effective_for_space("work").effective_max_cache_bytes(),
        2 * 1024 * 1024 * 1024
    );
    // Relative space `root_dir` resolves deterministically against `global_home`, never CWD.
    let cfg_rel_sp: Config = toml::from_str("[spaces.rel]\nroot_dir = \"custom-rel\"\n").unwrap();
    let rel_paths = kernel_core::space::resolve_space_paths(&base, &cfg_rel_sp, "rel").unwrap();
    assert_eq!(rel_paths.memory_dir, base.join("custom-rel"));
    assert_eq!(rel_paths.data_dir, base.join("custom-rel"));
    assert_eq!(loaded.sync.git.max_segment_mb, 10);
    assert_eq!(loaded.data_plane.mode, "local");
    assert!(loaded.data_plane.share_sync_opendal);
    assert!(!loaded.data_plane.sync_transcripts);
    assert_eq!(loaded.data_plane.transcript_encryption, TranscriptEncryptionMode::Unset);
    assert_eq!(TranscriptEncryptionMode::Unset.as_str(), "unset");
    assert_eq!(TranscriptEncryptionMode::None.as_str(), "none");
    assert_eq!(TranscriptEncryptionMode::XChaCha20Poly1305.as_str(), "xchacha20poly1305");

    let mut to_save = loaded.clone();
    to_save.sync.enabled = true;
    to_save.sync.backend = "git".into();
    to_save.sync.encryption = SyncEncryptionMode::XChaCha20Poly1305;
    to_save.sync.git.url = "https://github.com/example/memory-sync.git".into();
    to_save.data_plane.transcript_encryption = TranscriptEncryptionMode::XChaCha20Poly1305;
    to_save.hooks.stop_nudge = StopNudgeMode::All;
    to_save.save(&base).unwrap();
    let reloaded = Config::load_or_default(&base);
    assert!(reloaded.sync.enabled);
    assert_eq!(reloaded.sync.backend, "git");
    assert_eq!(reloaded.sync.encryption, SyncEncryptionMode::XChaCha20Poly1305);
    assert_eq!(reloaded.data_plane.transcript_encryption, TranscriptEncryptionMode::XChaCha20Poly1305);
    assert_eq!(reloaded.hooks.stop_nudge, StopNudgeMode::All);
    assert_eq!(reloaded.sync.git.url, "https://github.com/example/memory-sync.git");

    to_save.hooks.stop_nudge = StopNudgeMode::Off;
    to_save.save(&base).unwrap();
    assert_eq!(Config::load_or_default(&base).hooks.stop_nudge, StopNudgeMode::Off);

    let _ = std::fs::remove_dir_all(&base);
    restore_env("HOSTNAME", prev_host);
    restore_env("COMPUTERNAME", prev_comp);
}

#[test]
fn resolves_socket_and_home_paths() {
    let _g = ENV_LOCK.lock().unwrap();

    let short = PathBuf::from("/tmp/cf-s");
    assert_eq!(resolve_socket_path(&short), short.join("run").join("daemon.sock"));

    let long_missing = PathBuf::from(format!("/tmp/{}", "a".repeat(110)));
    let sock_missing = resolve_socket_path(&long_missing);
    assert!(sock_missing.to_string_lossy().contains("cf-"));
    assert!(sock_missing.to_string_lossy().ends_with(".sock"));

    let long_real = std::env::temp_dir().join(format!("chaosfold-{}-{}", "b".repeat(90), new_ulid()));
    std::fs::create_dir_all(&long_real).unwrap();
    let sock_real = resolve_socket_path(&long_real);
    assert!(sock_real.to_string_lossy().ends_with(".sock"));
    let _ = std::fs::remove_dir_all(&long_real);

    let prev_env = std::env::var(ENV_HOME).ok();
    let prev_home = std::env::var("HOME").ok();

    let explicit = PathBuf::from("/custom/home");
    assert_eq!(resolve_home_dir(Some(&explicit)), explicit);

    std::env::set_var(ENV_HOME, "/env/cf-home");
    assert_eq!(resolve_home_dir(None), PathBuf::from("/env/cf-home"));

    std::env::set_var(ENV_HOME, "   ");
    std::env::set_var("HOME", "/Users/tester");
    assert_eq!(
        resolve_home_dir(None),
        PathBuf::from("/Users/tester").join(DEFAULT_HOME_DIR_NAME)
    );

    std::env::remove_var(ENV_HOME);
    std::env::remove_var("HOME");
    assert_eq!(resolve_home_dir(None), PathBuf::from(".").join(DEFAULT_HOME_DIR_NAME));

    restore_env(ENV_HOME, prev_env);
    restore_env("HOME", prev_home);
}

#[test]
fn credentials_file_save_load_and_lookup() {
    let base = std::env::temp_dir().join(format!("cf-creds-test-{}", new_ulid()));
    let empty = CredentialsFile::load_or_default(&base);
    assert!(empty.mounts.is_empty());
    assert!(empty.find_mount("demo-s3", "bkt").is_none());

    let mut creds = CredentialsFile::default();
    creds.mounts.insert(
        "demo-s3".into(),
        MountCredentials {
            access_key_id: "id-1".into(),
            secret_access_key: "key-1".into(),
            region: "us-east-1".into(),
            endpoint: "https://s3.example.com".into(),
        },
    );
    creds.mounts.insert(
        "fallback-bucket".into(),
        MountCredentials {
            access_key_id: "id-2".into(),
            secret_access_key: "key-2".into(),
            region: String::new(),
            endpoint: String::new(),
        },
    );
    creds.save_secure(&base).unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(base.join("credentials.toml"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    let loaded = CredentialsFile::load_or_default(&base);
    assert_eq!(loaded, creds);
    assert_eq!(loaded.find_mount("demo-s3", "other").unwrap().access_key_id, "id-1");
    assert_eq!(
        loaded.find_mount("unknown-mount", "fallback-bucket").unwrap().access_key_id,
        "id-2"
    );
    assert!(loaded.find_mount("unknown-mount", "").is_none());

    std::fs::write(base.join("credentials.toml"), "[[[invalid toml").unwrap();
    assert!(CredentialsFile::load_or_default(&base).mounts.is_empty());

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn namespace_effective_config_and_strict_credentials_isolation() {
    let base = std::env::temp_dir().join(format!("cf-ns-cfg-{}", new_ulid()));
    std::fs::create_dir_all(&base).unwrap();

    let mut cfg = Config::default();
    cfg.sync.enabled = true;
    cfg.sync.backend = "git".into();
    cfg.sync.git.url = "https://git.example.com/team/sync.git".into();
    cfg.mounts.insert(
        "personal_storage".into(),
        MountConfig {
            backend: "s3".into(),
            bucket: "personal-bkt".into(),
            region: "us-east-1".into(),
            access_mode: "read_write".into(),
            ..MountConfig::default()
        },
    );
    cfg.data_plane.mode = "opendal".into();
    cfg.data_plane.mount_name = "personal_storage".into();

    let mut corp = SpaceConfig::default();
    corp.label = "Corp".into();
    corp.redact_mode = Some(RedactMode::Mask);
    corp.scope_mode = Some(ScopeMode::Unified);
    corp.mounts.insert(
        "corp_s3".into(),
        MountConfig {
            backend: "s3".into(),
            bucket: "corp-bkt".into(),
            region: "us-west-2".into(),
            ..MountConfig::default()
        },
    );
    cfg.spaces.insert("corp".into(), corp);

    let def_eff = cfg.effective_for_space(DEFAULT_SPACE_ID);
    assert!(def_eff.sync.enabled);
    assert!(def_eff.mounts.contains_key("personal_storage"));
    assert_eq!(def_eff.data_plane.mode, "opendal");

    let corp_eff = cfg.effective_for_space("corp");
    assert!(!corp_eff.sync.enabled);
    assert_eq!(corp_eff.sync.backend, "none");
    assert!(corp_eff.mounts.contains_key("corp_s3"));
    assert!(!corp_eff.mounts.contains_key("personal_storage"));
    assert_eq!(corp_eff.data_plane.mode, "local");
    assert_eq!(corp_eff.redact_mode, RedactMode::Mask);
    assert_eq!(corp_eff.scope_mode, ScopeMode::Unified);

    let unknown_eff = cfg.effective_for_space("missing");
    assert!(unknown_eff.mounts.is_empty());
    assert!(!unknown_eff.sync.enabled);

    let mut creds = CredentialsFile::default();
    creds.mounts.insert(
        "personal_storage".into(),
        MountCredentials {
            access_key_id: "personal-id".into(),
            secret_access_key: "personal-key".into(),
            region: "us-east-1".into(),
            endpoint: String::new(),
        },
    );
    let mut corp_ns_creds = SpaceCredentials::default();
    corp_ns_creds.mounts.insert(
        "corp_s3".into(),
        MountCredentials {
            access_key_id: "corp-id".into(),
            secret_access_key: "corp-key".into(),
            region: "us-west-2".into(),
            endpoint: String::new(),
        },
    );
    creds.spaces.insert("corp".into(), corp_ns_creds);
    creds.save_secure(&base).unwrap();

    let def_loaded = CredentialsFile::load_for_space(&base, DEFAULT_SPACE_ID, None);
    assert!(def_loaded.find_mount("personal_storage", "").is_some());
    assert!(def_loaded.find_mount("corp_s3", "").is_none());

    let corp_loaded = CredentialsFile::load_for_space(&base, "corp", None);
    assert_eq!(corp_loaded.find_mount("corp_s3", "").unwrap().access_key_id, "corp-id");
    assert!(corp_loaded.find_mount("personal_storage", "").is_none());

    let empty_loaded = CredentialsFile::load_for_space(&base, "unconfigured", None);
    assert!(empty_loaded.mounts.is_empty());

    let custom_flat = base.join("corp-flat.toml");
    std::fs::write(
        &custom_flat,
        "[mounts.corp_s3]\naccess_key_id = \"flat-id\"\nsecret_access_key = \"flat-key\"\n",
    )
    .unwrap();
    let flat_loaded = CredentialsFile::load_for_space(&base, "corp", Some(&custom_flat));
    assert_eq!(flat_loaded.find_mount("corp_s3", "").unwrap().access_key_id, "flat-id");

    let custom_sp = base.join("corp-sp.toml");
    std::fs::write(
        &custom_sp,
        "[spaces.corp.mounts.corp_s3]\naccess_key_id = \"sp-id\"\nsecret_access_key = \"sp-key\"\n",
    )
    .unwrap();
    let sp_loaded = CredentialsFile::load_for_space(&base, "corp", Some(&custom_sp));
    assert_eq!(sp_loaded.find_mount("corp_s3", "").unwrap().access_key_id, "sp-id");

    // Legacy [namespaces.*] alias is removed in v2
    let legacy_ns = base.join("corp-legacy-ns.toml");
    std::fs::write(
        &legacy_ns,
        "[namespaces.corp.mounts.corp_s3]\naccess_key_id = \"ns-id\"\nsecret_access_key = \"ns-key\"\n",
    )
    .unwrap();
    let ns_loaded = CredentialsFile::load_for_space(&base, "corp", Some(&legacy_ns));
    assert!(ns_loaded.find_mount("corp_s3", "").is_none());

    let mut sc = SyncConfig::default();
    sc.git.url = "https://git.example.com/me/cp.git".into();
    sc.git.branch = "main".into();
    assert_eq!(
        sc.display_target(),
        ("https://git.example.com/me/cp.git".into(), "main".into())
    );
    sc.backend = "opendal".into();
    assert_eq!(sc.display_target(), ("opendal://".into(), "opendal".into()));
    sc.opendal.provider = "fs".into();
    sc.opendal.root = "/tmp/cp-fs".into();
    assert_eq!(sc.display_target(), ("fs:///tmp/cp-fs".into(), "fs".into()));
    sc.opendal.provider = "s3".into();
    sc.opendal.bucket = "demo-bkt".into();
    sc.opendal.root = String::new().into();
    assert_eq!(sc.display_target(), ("s3://demo-bkt".into(), "s3".into()));
    sc.opendal.root = "/control-plane/".into();
    sc.opendal.mount_name = "work_store".into();
    assert_eq!(
        sc.display_target(),
        ("s3://demo-bkt/control-plane".into(), "work_store".into())
    );

    // SyncConfig::display_target_with_mounts & Config::sync_display_target resolve `[mounts.<name>]`
    // including provider, bucket, and combined mount.root + sync.opendal.root prefixes.
    let mut full_cfg = Config::default();
    full_cfg.mounts.insert(
        "alpha_r2".into(),
        MountConfig {
            backend: "r2".into(),
            bucket: "team-alpha-memory".into(),
            root: "chaosfold/".into(),
            ..MountConfig::default()
        },
    );
    full_cfg.mounts.insert(
        "nas_fs".into(),
        MountConfig {
            backend: "fs".into(),
            root: "/Volumes/DemoDrive/cf/".into(),
            ..MountConfig::default()
        },
    );
    full_cfg.sync.backend = "opendal".into();
    full_cfg.sync.opendal.mount_name = "alpha_r2".into();
    assert_eq!(
        full_cfg.sync_display_target(),
        ("r2://team-alpha-memory/chaosfold".into(), "alpha_r2".into())
    );
    full_cfg.sync.opendal.root = "control-plane".into();
    assert_eq!(
        full_cfg.sync_display_target(),
        (
            "r2://team-alpha-memory/chaosfold/control-plane".into(),
            "alpha_r2".into()
        )
    );
    full_cfg.sync.opendal.mount_name = "nas_fs".into();
    full_cfg.sync.opendal.root = "cp".into();
    assert_eq!(
        full_cfg.sync_display_target(),
        ("fs:///Volumes/DemoDrive/cf/cp".into(), "nas_fs".into())
    );
    full_cfg.sync.opendal.root = ConfigPath::default();
    assert_eq!(
        full_cfg.sync_display_target(),
        ("fs:///Volumes/DemoDrive/cf".into(), "nas_fs".into())
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn authority_host_extraction_and_allowed_hosts_normalization() {
    assert_eq!(extract_authority_host(""), None);
    assert_eq!(extract_authority_host("   "), None);
    assert_eq!(extract_authority_host("127.0.0.1:23653"), Some("127.0.0.1".into()));
    assert_eq!(extract_authority_host("LocalHost"), Some("localhost".into()));
    assert_eq!(
        extract_authority_host("Dev-Node.Tail01.ts.net.:443"),
        Some("dev-node.tail01.ts.net".into())
    );
    assert_eq!(extract_authority_host("[::1]:23653"), Some("::1".into()));
    assert_eq!(extract_authority_host("[FD7A:115C::1]"), Some("fd7a:115c::1".into()));

    assert_eq!(extract_authority_host("[::1"), None);
    assert_eq!(extract_authority_host("[]:23653"), None);
    assert_eq!(extract_authority_host("[zz::1]:23653"), None);
    assert_eq!(extract_authority_host("[::1]extra"), None);
    assert_eq!(extract_authority_host("[::1]:99999"), None);
    assert_eq!(extract_authority_host("127.0.0.1:abc"), None);
    assert_eq!(extract_authority_host("fd7a:115c::1"), None);
    assert_eq!(extract_authority_host("..."), None);
    assert_eq!(extract_authority_host("user@localhost"), None);
    assert_eq!(extract_authority_host("localhost/path"), None);
    assert_eq!(extract_authority_host("bad host"), None);

    assert_eq!(
        normalize_allowed_host("  https://Dev-Node.ts.net.:23653/ui "),
        Some("dev-node.ts.net".into())
    );
    assert_eq!(
        normalize_allowed_host("http://100.64.0.42:23653"),
        Some("100.64.0.42".into())
    );
    assert_eq!(
        normalize_allowed_host("2001:DB8::1"),
        Some("2001:db8::1".into())
    );
    assert_eq!(normalize_allowed_host("bad:ipv6:zz"), None);
    assert_eq!(normalize_allowed_host("   "), None);

    let mut cfg = Config::default();
    cfg.allowed_hosts = vec![
        "100.64.0.42".into(),
        "dev-node.tail.ts.net.".into(),
        "   ".into(),
    ];
    let set = cfg.normalized_allowed_hosts();
    assert_eq!(set.len(), 2);
    assert!(set.contains("100.64.0.42"));
    assert!(set.contains("dev-node.tail.ts.net"));
    assert_eq!(cfg.effective_for_space("corp").allowed_hosts, cfg.allowed_hosts);
    cfg.hooks.stop_nudge = StopNudgeMode::Off;
    assert_eq!(cfg.effective_for_space("corp").hooks.stop_nudge, StopNudgeMode::Off);
}

fn assert_toml_keys_subset(left: &toml::Value, right: &toml::Value, prefix: &str) {
    if let (toml::Value::Table(lt), toml::Value::Table(rt)) = (left, right) {
        for (k, lv) in lt {
            let path = if prefix.is_empty() {
                k.clone()
            } else {
                format!("{prefix}.{k}")
            };
            let rv = rt
                .get(k)
                .unwrap_or_else(|| panic!("key '{path}' missing from target schema"));
            assert_toml_keys_subset(lv, rv, &path);
        }
    }
}

fn uncomment_example_toml_lines(raw: &str) -> String {
    raw.lines()
        .map(|line| {
            let trimmed = line.trim_start();
            if let Some(rest) = trimmed.strip_prefix("# ") {
                let is_table = rest.starts_with('[') && rest.ends_with(']');
                let is_assign = rest
                    .split_once(" = ")
                    .is_some_and(|(k, _)| {
                        !k.is_empty()
                            && k.bytes()
                                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
                    });
                if is_table || is_assign {
                    return rest;
                }
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn docs_config_and_credentials_templates_match_live_schema() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();

    // 1. Copy-ready `docs/config.example.toml` parses cleanly as safe local-first defaults with zero unknown keys
    let raw = std::fs::read_to_string(repo_root.join("docs/config.example.toml")).unwrap();
    let active_val: toml::Value = toml::from_str(&raw).expect("docs/config.example.toml must be valid TOML");
    let active_cfg: Config = toml::from_str(&raw).expect("docs/config.example.toml must deserialize into Config");
    let active_roundtrip = toml::Value::try_from(&active_cfg).unwrap();
    assert_toml_keys_subset(&active_val, &active_roundtrip, "active");
    assert_eq!(active_cfg.http_port, DEFAULT_HTTP_PORT);
    assert_eq!(active_cfg.redact_mode, RedactMode::Block);
    assert_eq!(active_cfg.scope_mode, ScopeMode::Layered);
    assert_eq!(active_cfg.hooks.stop_nudge, StopNudgeMode::EditsOnly);
    assert!(active_cfg.transcripts.enabled);
    assert!(!active_cfg.sync.enabled);
    assert_eq!(active_cfg.sync.backend, "none");
    assert_eq!(active_cfg.data_plane.mode, "local");
    assert_eq!(
        active_cfg.data_plane.transcript_encryption,
        TranscriptEncryptionMode::Unset
    );
    assert!(active_cfg.mounts.is_empty());
    assert!(active_cfg.spaces.is_empty());

    // 2. Uncommenting every optional example block parses cleanly with bidirectional key parity
    let uncommented = uncomment_example_toml_lines(&raw);
    let full_val: toml::Value =
        toml::from_str(&uncommented).expect("uncommented docs/config.example.toml must be valid TOML");
    let full_cfg: Config = toml::from_str(&uncommented)
        .expect("uncommented docs/config.example.toml must deserialize into Config");
    let full_roundtrip = toml::Value::try_from(&full_cfg).unwrap();
    assert_toml_keys_subset(&full_val, &full_roundtrip, "uncommented->struct");
    assert_toml_keys_subset(
        full_roundtrip.get("hooks").unwrap(),
        full_val.get("hooks").unwrap(),
        "struct->template.hooks",
    );
    assert_toml_keys_subset(
        full_roundtrip.get("transcripts").unwrap(),
        full_val.get("transcripts").unwrap(),
        "struct->template.transcripts",
    );
    assert_toml_keys_subset(
        full_roundtrip.get("dream").unwrap(),
        full_val.get("dream").unwrap(),
        "struct->template.dream",
    );
    assert_toml_keys_subset(
        full_roundtrip.get("sync").unwrap(),
        full_val.get("sync").unwrap(),
        "struct->template.sync",
    );
    assert_toml_keys_subset(
        full_roundtrip.get("data_plane").unwrap(),
        full_val.get("data_plane").unwrap(),
        "struct->template.data_plane",
    );
    assert_toml_keys_subset(
        full_roundtrip.get("mounts").unwrap().get("demo_s3").unwrap(),
        full_val.get("mounts").unwrap().get("demo_s3").unwrap(),
        "struct->template.mounts.demo_s3",
    );
    for top_key in full_roundtrip.as_table().unwrap().keys() {
        assert!(
            full_val.as_table().unwrap().contains_key(top_key),
            "top-level Config field '{top_key}' missing from docs/config.example.toml"
        );
    }
    let space_rt = full_roundtrip["spaces"]["team_alpha"].as_table().unwrap();
    let space_tpl = full_val["spaces"]["team_alpha"].as_table().unwrap();
    for space_key in space_rt.keys() {
        assert!(
            space_tpl.contains_key(space_key),
            "SpaceConfig field '{space_key}' missing from docs/config.example.toml"
        );
    }
    assert!(full_cfg.mounts.contains_key("demo_s3"));
    assert!(full_cfg.spaces.contains_key("team_alpha"));
    assert_eq!(full_cfg.spaces["team_alpha"].sync.encryption, SyncEncryptionMode::XChaCha20Poly1305);

    // 4. Cross-process `Config::update_locked` serializes concurrent RMW updates without lost writes
    let lock_home = std::env::temp_dir().join(format!("cf-cfg-lock-{}", new_ulid()));
    std::fs::create_dir_all(&lock_home).unwrap();
    let shared_home = std::sync::Arc::new(lock_home.clone());
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
    let mut handles = Vec::new();
    for idx in 0..8usize {
        let h = std::sync::Arc::clone(&shared_home);
        let b = std::sync::Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            b.wait();
            Config::update_locked(&h, |cfg| -> Result<(), kernel_core::error::CoreError> {
                let mut sp = SpaceConfig::default();
                sp.label = format!("Space {idx}");
                cfg.spaces.insert(format!("sp-{idx}"), sp);
                Ok(())
            })
            .unwrap();
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    let final_cfg = Config::load_strict(&lock_home).unwrap();
    assert_eq!(final_cfg.spaces.len(), 8);
    for idx in 0..8usize {
        assert_eq!(final_cfg.spaces[&format!("sp-{idx}")].label, format!("Space {idx}"));
    }
    let guard = lock_config_mutation(&lock_home).unwrap();
    assert!(guard.file().metadata().unwrap().is_file());
    drop(guard);
    let _ = std::fs::remove_dir_all(&lock_home);

    // 3. `credentials.toml` example block in `docs/configuration.md` parses into CredentialsFile cleanly
    let cfg_doc = std::fs::read_to_string(repo_root.join("docs/configuration.md")).unwrap();
    let toml_start = cfg_doc.find("```toml\n").expect("docs/configuration.md must include a ```toml block") + 8;
    let toml_end = cfg_doc[toml_start..].find("\n```").unwrap() + toml_start;
    let cred_toml = &cfg_doc[toml_start..toml_end];
    let cred_val: toml::Value = toml::from_str(cred_toml).expect("credentials.toml snippet must be valid TOML");
    let creds: CredentialsFile =
        toml::from_str(cred_toml).expect("credentials.toml snippet must deserialize into CredentialsFile");
    let cred_roundtrip = toml::Value::try_from(&creds).unwrap();
    assert_toml_keys_subset(&cred_val, &cred_roundtrip, "credentials->struct");
    assert_toml_keys_subset(&cred_roundtrip, &cred_val, "struct->credentials");
    assert!(creds.mounts.contains_key("demo_s3"));
    assert!(creds.spaces["team_alpha"].mounts.contains_key("alpha_r2"));
}
