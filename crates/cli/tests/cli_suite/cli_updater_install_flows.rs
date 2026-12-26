use kernel_cli::Cli;
use kernel_core::config::resolve_socket_path;
use kernel_uds::UdsClient;
use serde_json::json;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Stdio;
use std::time::Duration;
use tempfile::TempDir;
use crate::cli_harness::{cli_bin, short_tempdir};

pub(crate) async fn run_updater_install_flows(
    base_url: &String,
    build_dir: &TempDir,
    routes: &std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, (u16, Vec<u8>)>>>,
    stub_bin: &std::path::PathBuf,
    srv_handle: tokio::task::JoinHandle<()>,
) {
    use kernel_cli::updater::*;
    use std::path::PathBuf;
    use std::process::Command;
    let cf_home = short_tempdir();
    let fake_user_home = short_tempdir();
    let install_dir = short_tempdir();

    let make_opts = || SelfUpdateOptions {
        home: cf_home.path().to_path_buf(),
        user_home: fake_user_home.path().to_path_buf(),
        install_dir: Some(install_dir.path().to_path_buf()),
        check_only: false,
        tag: None,
        force: false,
        repo_override: None,
        token_override: None,
        base_url_override: Some(base_url.clone()),
        current_version: "0.1.0".into(),
        current_git_sha: "0123456".into(),
        target_triple_override: Some("aarch64-apple-darwin".into()),
    };

    // A. `--check` mode (no download, reports up_to_date = false); also allowed for Homebrew install_dir
    let mut check_opts = make_opts();
    check_opts.check_only = true;
    check_opts.install_dir = Some(PathBuf::from("/opt/homebrew/bin"));
    let rep_check = run_self_update_with_env(&check_opts, &|_| None).unwrap();
    assert!(!rep_check.updated);
    assert!(!rep_check.up_to_date);
    assert_eq!(rep_check.latest_version, "0.2.0");

    // Homebrew --tag pinning fails closed cleanly
    let mut brew_tag_opts = make_opts();
    brew_tag_opts.install_dir = Some(PathBuf::from("/opt/homebrew/bin"));
    brew_tag_opts.tag = Some("v0.2.0".into());
    let brew_tag_err = run_self_update_with_env(&brew_tag_opts, &|_| None).unwrap_err();
    assert!(brew_tag_err.to_string().contains("cannot pin --tag"));

    // Homebrew upgrade failure paths (missing binary, stderr error, stdout-only error)
    let brew_sim = short_tempdir();
    let brew_cellar = brew_sim.path().join("Cellar/chaosfold/0.1.1/bin");
    let brew_linked_dir = brew_sim.path().join("bin");
    fs::create_dir_all(&brew_cellar).unwrap();
    fs::create_dir_all(&brew_linked_dir).unwrap();
    let mut brew_opts = make_opts();
    brew_opts.install_dir = Some(brew_cellar.clone());
    assert!(run_self_update_with_env(&brew_opts, &|k| {
        if k == "CHAOSFOLD_BREW_BIN" {
            Some(brew_sim.path().join("missing-brew").to_string_lossy().to_string())
        } else {
            None
        }
    })
    .is_err());

    let mock_brew_err = brew_sim.path().join("mock-brew-err.sh");
    fs::write(&mock_brew_err, "#!/bin/sh\necho 'brew stderr failure' >&2\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&mock_brew_err, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let e_stderr = run_self_update_with_env(&brew_opts, &|k| {
        (k == "CHAOSFOLD_BREW_BIN").then(|| mock_brew_err.to_string_lossy().to_string())
    })
    .unwrap_err();
    assert!(e_stderr.to_string().contains("brew stderr failure"));

    let mock_brew_out = brew_sim.path().join("mock-brew-out.sh");
    fs::write(&mock_brew_out, "#!/bin/sh\necho 'brew stdout failure'\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&mock_brew_out, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let e_stdout = run_self_update_with_env(&brew_opts, &|k| {
        (k == "CHAOSFOLD_BREW_BIN").then(|| mock_brew_out.to_string_lossy().to_string())
    })
    .unwrap_err();
    assert!(e_stdout.to_string().contains("brew stdout failure"));

    // Full Homebrew upgrade happy path + custom host config env dirs + hooks_changed_hosts detection
    let brew_user_home = short_tempdir();
    let custom_claude = brew_sim.path().join("custom-claude");
    let custom_codex = brew_sim.path().join("custom-codex");
    let custom_cursor = brew_sim.path().join("custom-cursor");
    let agy_plugin = brew_user_home.path().join(".gemini/config/plugins/chaosfold");
    fs::create_dir_all(custom_claude.join("skills/chaosfold")).unwrap();
    fs::create_dir_all(custom_codex.join("skills/chaosfold")).unwrap();
    fs::create_dir_all(custom_cursor.join("skills/chaosfold")).unwrap();
    fs::create_dir_all(&agy_plugin).unwrap();
    fs::write(custom_claude.join("skills/chaosfold/SKILL.md"), "old").unwrap();
    fs::write(custom_codex.join("skills/chaosfold/SKILL.md"), "old").unwrap();
    fs::write(custom_cursor.join("skills/chaosfold/SKILL.md"), "old").unwrap();
    fs::write(agy_plugin.join("plugin.json"), "{}").unwrap();
    fs::write(custom_codex.join("hooks.json"), "{\"hooks\":{}}\n").unwrap();
    fs::write(agy_plugin.join("hooks.json"), "{\"chaosfold\":{}}\n").unwrap();

    // Mock upgraded binary writes updated codex/agy hooks on first run and stays unchanged on second run
    let brew_stub_bin = brew_linked_dir.join("chaosfold");
    let mock_brew_ok = brew_sim.path().join("mock-brew-ok.sh");
    let seen_home_file = brew_sim.path().join("seen-home.txt");
    fs::write(
        &brew_stub_bin,
        format!(
            "#!/bin/sh\nprintf '%s' \"$CHAOSFOLD_HOME\" > \"{}\"\nprintf '{{\"hooks\":{{\"Stop\":[]}}}}\\n' > \"$CODEX_HOME/hooks.json\"\nprintf '{{\"chaosfold\":{{\"Stop\":[]}}}}\\n' > \"$HOME/.gemini/config/plugins/chaosfold/hooks.json\"\nexit 0\n",
            seen_home_file.display()
        ),
    )
    .unwrap();
    fs::write(&mock_brew_ok, "#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&brew_stub_bin, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&mock_brew_ok, fs::Permissions::from_mode(0o755)).unwrap();
    }
    brew_opts.user_home = brew_user_home.path().to_path_buf();
    let brew_env = |k: &str| match k {
        "CHAOSFOLD_BREW_BIN" => Some(mock_brew_ok.to_string_lossy().to_string()),
        "CLAUDE_CONFIG_DIR" => Some(custom_claude.to_string_lossy().to_string()),
        "CODEX_HOME" => Some(custom_codex.to_string_lossy().to_string()),
        "CURSOR_CONFIG_DIR" => Some(custom_cursor.to_string_lossy().to_string()),
        _ => None,
    };
    let rep_brew_1 = run_self_update_with_env(&brew_opts, &brew_env).unwrap();
    assert!(rep_brew_1.updated);
    assert_eq!(
        fs::read_to_string(&seen_home_file).unwrap(),
        brew_opts.home.to_string_lossy()
    );
    assert_eq!(rep_brew_1.install_dir, brew_linked_dir.to_string_lossy());
    assert_eq!(
        rep_brew_1.refreshed_hosts,
        vec!["claude", "antigravity", "codex", "cursor"]
    );
    assert_eq!(
        rep_brew_1.hooks_changed_hosts,
        vec!["antigravity", "codex"]
    );

    // Second forced Homebrew update with unchanged hooks.json -> hooks_changed_hosts is empty!
    brew_opts.force = true;
    let rep_brew_2 = run_self_update_with_env(&brew_opts, &brew_env).unwrap();
    assert!(rep_brew_2.updated);
    assert!(rep_brew_2.hooks_changed_hosts.is_empty());

    // B. Already up-to-date short-circuit without `--force`
    let mut same_opts = make_opts();
    same_opts.current_version = "0.2.0".into();
    same_opts.current_git_sha = "abcdef1".into();
    let rep_same = run_self_update_with_env(&same_opts, &|_| None).unwrap();
    assert!(!rep_same.updated);
    assert!(rep_same.up_to_date);

    // C. Daemon PID edge cases: non-numeric, pid <= 1, dead pid, and live child pid
    fs::create_dir_all(cf_home.path().join("run")).unwrap();
    fs::write(cf_home.path().join("run/daemon.pid"), "not-a-pid\n").unwrap();
    let rep_bad_pid = run_self_update_with_env(&make_opts(), &|_| None).unwrap();
    assert!(rep_bad_pid.updated);
    assert!(!rep_bad_pid.daemon_stopped);
    assert!(rep_bad_pid.refreshed_hosts.is_empty());

    fs::write(cf_home.path().join("run/daemon.pid"), "1\n").unwrap();
    let rep_pid1 = run_self_update_with_env(&make_opts(), &|_| None).unwrap();
    assert!(!rep_pid1.daemon_stopped);

    fs::write(cf_home.path().join("run/daemon.pid"), "999999\n").unwrap();
    let rep_dead_pid = run_self_update_with_env(&make_opts(), &|_| None).unwrap();
    assert!(!rep_dead_pid.daemon_stopped);

    // P1-06: Stale daemon.pid pointing at an unrelated live process without a live UDS socket
    // MUST NOT signal that PID, while all 4 host marker files still refresh!
    let mut sleeper = Command::new("sleep").arg("30").spawn().unwrap();
    fs::write(
        cf_home.path().join("run/daemon.pid"),
        format!("{}\n", sleeper.id()),
    )
    .unwrap();
    fs::create_dir_all(fake_user_home.path().join(".claude/skills/chaosfold")).unwrap();
    fs::write(fake_user_home.path().join(".claude/skills/chaosfold/SKILL.md"), "s").unwrap();
    fs::create_dir_all(fake_user_home.path().join(".gemini/config/plugins/chaosfold")).unwrap();
    fs::write(
        fake_user_home.path().join(".gemini/config/plugins/chaosfold/plugin.json"),
        "{}",
    )
    .unwrap();
    fs::create_dir_all(fake_user_home.path().join(".codex/skills/chaosfold")).unwrap();
    fs::write(fake_user_home.path().join(".codex/skills/chaosfold/SKILL.md"), "s").unwrap();
    fs::create_dir_all(fake_user_home.path().join(".cursor/skills/chaosfold")).unwrap();
    fs::write(fake_user_home.path().join(".cursor/skills/chaosfold/SKILL.md"), "s").unwrap();

    let rep_live = run_self_update_with_env(&make_opts(), &|_| None).unwrap();
    assert!(!rep_live.daemon_stopped);
    assert!(!rep_live.daemon_restarted);
    assert!(
        sleeper.try_wait().unwrap().is_none(),
        "P1-06: unrelated process referenced by stale daemon.pid MUST NOT be terminated"
    );
    let _ = sleeper.kill();
    let _ = sleeper.wait();
    assert_eq!(
        rep_live.refreshed_hosts,
        vec!["claude", "antigravity", "codex", "cursor"]
    );
    fs::remove_file(cf_home.path().join("run/daemon.pid")).unwrap();

    // Live real-daemon hot-upgrade (`v0.3.0` single-binary wrapper forwarding `serve` to real CLI `--http-port 0`):
    // Verifies `update` atomically installs the new single binary first, stops the old daemon, and automatically
    // spawns & verifies the new daemon (`daemon_stopped == true && daemon_restarted == true`)!
    let live_daemon_pkg = build_dir.path().join("live_daemon_pkg");
    fs::create_dir_all(&live_daemon_pkg).unwrap();
    let wrap_bin = live_daemon_pkg.join(kernel_core::branding::CLI_BIN);
    fs::write(
        &wrap_bin,
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"serve\" ]; then\n  shift\n  exec \"{}\" serve \"$@\" --http-port 0\nfi\necho '{{\"ok\":true}}'\nexit 0\n",
            cli_bin()
        ),
    )
    .unwrap();
    fs::set_permissions(&wrap_bin, fs::Permissions::from_mode(0o755)).unwrap();
    let live_daemon_tar = build_dir.path().join("live_daemon.tar.gz");
    assert!(Command::new("tar")
        .args([
            "-czf",
            live_daemon_tar.to_str().unwrap(),
            "-C",
            live_daemon_pkg.to_str().unwrap(),
            kernel_core::branding::CLI_BIN,
        ])
        .status()
        .unwrap()
        .success());
    let live_daemon_bytes = fs::read(&live_daemon_tar).unwrap();
    let live_daemon_sha = sha256_hex(&live_daemon_bytes);
    {
        let mut m = routes.lock().unwrap();
        m.insert(
            "/releases/download/v0.3.0/latest.json".into(),
            (
                200,
                serde_json::to_vec(&json!({
                    "version": kernel_core::branding::APP_VERSION,
                    "tag": "v0.3.0",
                    "git_sha": kernel_core::branding::BUILD_GIT_SHA,
                    "targets": { "aarch64-apple-darwin": { "asset": "live_daemon.tar.gz", "sha256": live_daemon_sha } }
                }))
                .unwrap(),
            ),
        );
        m.insert(
            "/releases/download/v0.3.0/live_daemon.tar.gz".into(),
            (200, live_daemon_bytes),
        );
    }

    let hot_home = short_tempdir();
    let hot_install = short_tempdir();
    let mut old_daemon = Command::new(cli_bin())
        .args([
            "--home",
            hot_home.path().to_str().unwrap(),
            "serve",
            "--http-port",
            "0",
        ])
        .env("RUST_LOG", "error")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let hot_uds = UdsClient::new(hot_home.path());
    for _ in 0..200 {
        if hot_uds.healthz().await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(hot_uds.healthz().await);
    let old_pid: u32 = fs::read_to_string(hot_home.path().join("run/daemon.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();

    let mut hot_opts = make_opts();
    hot_opts.home = hot_home.path().to_path_buf();
    hot_opts.install_dir = Some(hot_install.path().to_path_buf());
    hot_opts.tag = Some("v0.3.0".into());
    let rep_hot = run_self_update_with_env(&hot_opts, &|_| None).unwrap();
    let _ = old_daemon.wait();
    assert!(rep_hot.updated);
    assert!(rep_hot.daemon_stopped);
    assert!(rep_hot.daemon_restarted);
    assert!(hot_uds.healthz().await);

    // Also cover `restart_updated_daemon` when `daemon.instance.lock` is ALREADY held (launchd KeepAlive path):
    // 1) Socket present -> returns true immediately without spawning
    assert!(restart_updated_daemon(
        hot_home.path(),
        std::path::Path::new("/nonexistent"),
        2,
        5
    ));
    // P1-06: Identity-verified restart MUST reject a healthy competing daemon with a mismatched build!
    assert!(
        !kernel_cli::updater::restart_updated_daemon_verified(
            hot_home.path(),
            std::path::Path::new("/nonexistent"),
            Some(("9.9.9", "wrongsha")),
            2,
            5,
        ),
        "P1-06: restart_updated_daemon_verified must reject mismatched /healthz version/SHA"
    );
    assert!(
        kernel_cli::updater::restart_updated_daemon_verified(
            hot_home.path(),
            std::path::Path::new("/nonexistent"),
            Some((
                kernel_core::branding::APP_VERSION,
                kernel_core::branding::BUILD_GIT_SHA,
            )),
            2,
            5,
        ),
        "P1-06: restart_updated_daemon_verified must accept matching /healthz version/SHA"
    );
    // 2) Socket unlinked while lock still held -> exhausts polls and returns false
    let _ = fs::remove_file(resolve_socket_path(hot_home.path()));
    assert!(!restart_updated_daemon(
        hot_home.path(),
        std::path::Path::new("/nonexistent"),
        2,
        5
    ));

    // P1-06: When an older running daemon rejects `/api/v1/admin/shutdown` (HTTP 404), the updater
    // MUST propagate an explicit error instead of claiming "not running" with ok=true!
    {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::UnixListener;

        let reject_home = short_tempdir();
        let reject_install = short_tempdir();
        let _lock = kernel_uds::try_acquire_instance_lock(reject_home.path()).unwrap();
        let reject_sock = resolve_socket_path(reject_home.path());
        if let Some(parent) = reject_sock.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let listener = UnixListener::bind(&reject_sock).unwrap();
        let mock_old_daemon = tokio::spawn(async move {
            if let Ok((mut s, _)) = listener.accept().await {
                let mut buf = [0u8; 512];
                let _ = s.read(&mut buf).await;
                let _ = s
                    .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
            }
        });
        let mut rej_opts = make_opts();
        rej_opts.home = reject_home.path().to_path_buf();
        rej_opts.install_dir = Some(reject_install.path().to_path_buf());
        let rej_err = tokio::task::spawn_blocking(move || run_self_update_with_env(&rej_opts, &|_| None))
            .await
            .unwrap()
            .unwrap_err();
        mock_old_daemon.abort();
        let msg = format!("{:#}", rej_err);
        assert!(
            msg.contains("rejected /api/v1/admin/shutdown with HTTP 404"),
            "P1-06: updater must propagate shutdown failure instead of false success, got: {msg}"
        );
    }

    let new_pid: u32 = fs::read_to_string(hot_home.path().join("run/daemon.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_ne!(old_pid, new_pid);
    let _ = Command::new("kill").args(["-TERM", &new_pid.to_string()]).status();
    // Also exercise both `<home>/logs` regular-file Err->null fallback and normal directory Ok(file) branch
    let bad_log_home = short_tempdir();
    fs::write(bad_log_home.path().join("logs"), "not-a-dir").unwrap();
    assert!(!restart_updated_daemon(
        bad_log_home.path(),
        &stub_bin,
        2,
        5
    ));
    let ok_log_home = short_tempdir();
    assert!(!restart_updated_daemon(
        ok_log_home.path(),
        &stub_bin,
        2,
        5
    ));

    // Refresh host non-zero exit fallback (v0.1.5 stub chaosfold exits 1)
    let mut fail_hk_opts = make_opts();
    fail_hk_opts.tag = Some("v0.1.5".into());
    let rep_fail_hk = run_self_update_with_env(&fail_hk_opts, &|_| None).unwrap();
    assert!(rep_fail_hk.updated);
    assert!(rep_fail_hk.refreshed_hosts.is_empty());

    // D. Private Token mode (latest + explicit tag + base_url via env lookup + default install_dir)
    let mut tok_opts = make_opts();
    tok_opts.base_url_override = None;
    tok_opts.install_dir = None;
    tok_opts.target_triple_override = None;
    tok_opts.token_override = Some("secret-pat".into());
    let base_for_env = base_url.clone();
    let rep_tok = run_self_update_with_env(&tok_opts, &move |k| {
        if k == "CHAOSFOLD_RELEASE_BASE_URL" {
            Some(base_for_env.clone())
        } else {
            None
        }
    })
    .unwrap();
    assert!(rep_tok.updated);

    let mut tok_tag_opts = make_opts();
    tok_tag_opts.token_override = Some("secret-pat".into());
    tok_tag_opts.tag = Some("v0.2.0".into());
    assert!(run_self_update_with_env(&tok_tag_opts, &|_| None).unwrap().updated);

    // E. Error branches: HTTP 404/401, missing asset, missing target, SHA mismatch, corrupt tar, missing binary
    let mut bad_tok_opts = make_opts();
    bad_tok_opts.token_override = Some("wrong-pat".into());
    assert!(run_self_update_with_env(&bad_tok_opts, &|_| None).is_err());

    let mut no_man_opts = make_opts();
    no_man_opts.token_override = Some("secret-pat".into());
    no_man_opts.tag = Some("no-manifest".into());
    assert!(run_self_update_with_env(&no_man_opts, &|_| None).is_err());

    let mut no_tgt_api = make_opts();
    no_tgt_api.token_override = Some("secret-pat".into());
    no_tgt_api.tag = Some("no-target".into());
    assert!(run_self_update_with_env(&no_tgt_api, &|_| None).is_err());

    // Slow chunked download tag v0.1.3 exercises live progress tick in curl_download_to_file
    let mut slow_opts = make_opts();
    slow_opts.tag = Some("v0.1.3".into());
    assert!(run_self_update_with_env(&slow_opts, &|_| None).unwrap().updated);

    for bad_tag in ["v0.1.9", "v0.1.8", "v0.1.7", "v0.1.6", "v0.1.4", "v9.9.9"] {
        let mut o = make_opts();
        o.tag = Some(bad_tag.into());
        assert!(run_self_update_with_env(&o, &|_| None).is_err(), "tag={}", bad_tag);
    }

    // F. End-to-end `chaosfold update` CLI subcommand (with legacy `self-update` & `upgrade` aliases removed) + `codesign` failure
    use clap::Parser;
    assert!(Cli::try_parse_from(["chaosfold", "update", "--check"]).is_ok());
    assert!(Cli::try_parse_from(["chaosfold", "self-update"]).is_err());
    assert!(Cli::try_parse_from(["chaosfold", "upgrade"]).is_err());

    let cli_home = short_tempdir();
    let out_sub = Command::new(cli_bin())
        .args([
            "--home",
            cli_home.path().to_str().unwrap(),
            "update",
            "--check",
        ])
        .env("CHAOSFOLD_RELEASE_BASE_URL", &base_url)
        .output()
        .unwrap();
    assert!(
        out_sub.status.success(),
        "chaosfold update --check failed: {}",
        String::from_utf8_lossy(&out_sub.stderr)
    );
    let human_stdout = String::from_utf8_lossy(&out_sub.stdout);
    assert!(
        human_stdout.contains("Update available:") && !human_stdout.trim_start().starts_with('{'),
        "default chaosfold update should print human summary, got: {}",
        human_stdout
    );

    let out_sub_json = Command::new(cli_bin())
        .args([
            "--home",
            cli_home.path().to_str().unwrap(),
            "update",
            "--check",
            "--json",
        ])
        .env("CHAOSFOLD_RELEASE_BASE_URL", &base_url)
        .output()
        .unwrap();
    assert!(out_sub_json.status.success());
    let parsed_json: serde_json::Value = serde_json::from_slice(&out_sub_json.stdout).unwrap();
    assert_eq!(parsed_json["ok"], true);
    assert_eq!(parsed_json["latest_tag"], "v0.2.0");

    // Also invoke subprocess `update` with fake failing `codesign` in PATH on macOS to cover codesign failure branch
    // and assert atomic temp-file install preserves the pre-existing installed binary and leaves no `.install.*` file!
    #[cfg(target_os = "macos")]
    {
        let existing_bin = install_dir.path().join(kernel_core::branding::CLI_BIN);
        let prior_bytes = fs::read(&existing_bin).unwrap();
        let fake_sign_dir = short_tempdir();
        let fake_codesign = fake_sign_dir.path().join("codesign");
        fs::write(&fake_codesign, "#!/bin/sh\necho 'mock codesign err' >&2\nexit 1\n").unwrap();
        fs::set_permissions(&fake_codesign, fs::Permissions::from_mode(0o755)).unwrap();
        let bad_sign_path = format!(
            "{}:{}",
            fake_sign_dir.path().display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let fail_sign_out = Command::new(cli_bin())
            .args([
                "--home",
                cli_home.path().to_str().unwrap(),
                "update",
                "--install-dir",
                install_dir.path().to_str().unwrap(),
                "--force",
            ])
            .env("CHAOSFOLD_RELEASE_BASE_URL", &base_url)
            .env("PATH", &bad_sign_path)
            .output()
            .unwrap();
        assert!(!fail_sign_out.status.success());
        assert_eq!(fs::read(&existing_bin).unwrap(), prior_bytes);
        let leftover_tmp = fs::read_dir(install_dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .any(|e| e.file_name().to_string_lossy().contains(".install."));
        assert!(!leftover_tmp, "failed atomic install must remove temp file");
    }

    srv_handle.abort();
}
