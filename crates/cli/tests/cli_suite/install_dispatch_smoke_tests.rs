use kernel_cli::{
    run_cli, Cli, Commands, DreamAction,
};
use kernel_core::config::resolve_socket_path;
use serde_json::Value;
use std::fs;
use std::process::Command;
use crate::cli_harness::{cli_bin, short_tempdir, spawn_mock_uds_server};

fn isolated_host_cmd(home_str: &str, user_home: &std::path::Path) -> Command {
    let mut cmd = Command::new(cli_bin());
    cmd.args(["--home", home_str])
        .env("HOME", user_home)
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("CODEX_HOME")
        .env_remove("CURSOR_CONFIG_DIR");
    cmd
}

#[test]
fn install_subcommand_covers_global_and_out_dir_combinations() {
    let home = short_tempdir();
    let home_str = home.path().to_str().unwrap();
    let fake_user_home = short_tempdir();

    // 1. Explicit --bin override on staged --out-dir install
    let out_custom_bin = short_tempdir();
    let out_pbin = isolated_host_cmd(home_str, fake_user_home.path())
        .args([
            "install",
            "--json",
            "--out-dir",
            out_custom_bin.path().to_str().unwrap(),
            "--antigravity",
            "--bin",
            "/custom/global/chaosfold",
        ])
        .output()
        .unwrap();
    assert!(out_pbin.status.success());
    let vpbin: Value = serde_json::from_slice(&out_pbin.stdout).unwrap();
    assert_eq!(vpbin["antigravity"]["bin"].as_str(), Some("/custom/global/chaosfold"));

    // 2. --out-dir with all
    let out_all = short_tempdir();
    let r2 = isolated_host_cmd(home_str, fake_user_home.path())
        .args([
            "install",
            "--json",
            "--out-dir",
            out_all.path().to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(r2.status.success());
    let v2: Value = serde_json::from_slice(&r2.stdout).unwrap();
    assert!(v2.get("claude").is_some());
    assert!(v2.get("antigravity").is_some());
    assert_eq!(
        v2["antigravity"]["notice"].as_str(),
        Some(kernel_cli::installer::ANTIGRAVITY_INSTALL_NOTICE)
    );
    assert!(v2.get("codex").is_some());
    assert_eq!(
        v2["codex"]["notice"].as_str(),
        Some(kernel_cli::installer::CODEX_DESKTOP_HOOKS_NOTICE)
    );
    let r2_err = String::from_utf8_lossy(&r2.stderr);
    assert!(r2_err.contains("start a new conversation"));
    assert!(r2_err.contains("Settings -> Hooks"));
    assert!(v2.get("cursor").is_some());
    assert!(
        v2["cursor"].get("cursor_ssh_probe").is_none(),
        "staged --out-dir bundle metadata must not leak ambient global config"
    );

    // 4. Individual global install & uninstall flags with isolated temp HOME and cleared host env overrides
    for (flag, expected_key) in [
        ("--claude", "claude"),
        ("--antigravity", "antigravity"),
        ("--codex", "codex"),
        ("--cursor", "cursor"),
    ] {
        let out = isolated_host_cmd(home_str, fake_user_home.path())
            .args(["install", "--json", flag])
            .output()
            .unwrap();
        assert!(out.status.success());
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v.as_object().unwrap().len(), 1);
        assert!(v.get(expected_key).is_some());
        assert!(
            std::path::Path::new(v[expected_key]["bin"].as_str().unwrap()).is_absolute(),
            "global install {} must embed absolute bin, got {:?}",
            flag,
            v[expected_key]["bin"]
        );
        let err_s = String::from_utf8_lossy(&out.stderr);
        if flag == "--codex" {
            assert_eq!(
                v["codex"]["notice"].as_str(),
                Some(kernel_cli::installer::CODEX_DESKTOP_HOOKS_NOTICE)
            );
            assert!(err_s.contains("restart Codex Desktop"));
            assert!(err_s.contains("Settings -> Hooks"));
            assert!(err_s.contains("Codex CLI"));
        } else if flag == "--antigravity" {
            assert_eq!(
                v["antigravity"]["notice"].as_str(),
                Some(kernel_cli::installer::ANTIGRAVITY_INSTALL_NOTICE)
            );
            assert!(err_s.contains("start a new conversation"));
            assert!(err_s.contains("restart Antigravity"));
        } else {
            assert!(err_s.trim().is_empty());
        }

        let un_out = isolated_host_cmd(home_str, fake_user_home.path())
            .args(["uninstall", flag])
            .output()
            .unwrap();
        assert!(un_out.status.success());
        let uv: Value = serde_json::from_slice(&un_out.stdout).unwrap();
        assert_eq!(uv.as_object().unwrap().len(), 1);
        assert!(uv.get(expected_key).is_some());
    }

    // 5. Global install all + legacy integrations/codex bundle cleanup on global uninstall all
    let all_home = short_tempdir();
    fs::create_dir_all(home.path().join("integrations/codex")).unwrap();
    fs::write(home.path().join("integrations/codex/hooks.json"), "{}").unwrap();
    let inst_all = isolated_host_cmd(home_str, all_home.path())
        .args(["install", "--json"])
        .output()
        .unwrap();
    assert!(inst_all.status.success());
    assert!(all_home.path().join(".codex/hooks.json").exists());
    assert!(all_home.path().join(".cursor/hooks.json").exists());

    // 5b. Default human-readable summary (no --json): plain when piped, ANSI green/yellow under CLICOLOR_FORCE,
    //     suppressed under NO_COLOR, and no Next steps block for hosts without notices
    let inst_human = isolated_host_cmd(home_str, all_home.path())
        .args([
            "install",
            "--claude",
            "--codex",
            "--cursor",
            "--antigravity",
        ])
        .env_remove("CLICOLOR_FORCE")
        .env_remove("FORCE_COLOR")
        .env_remove("NO_COLOR")
        .output()
        .unwrap();
    assert!(inst_human.status.success());
    let human_out = String::from_utf8_lossy(&inst_human.stdout);
    let human_err = String::from_utf8_lossy(&inst_human.stderr);
    assert!(!human_out.trim_start().starts_with('{'));
    assert!(human_out.contains("✓ Installed Chaosfold hooks"));
    assert!(human_out.contains("✓ Claude Code"));
    assert!(human_out.contains("✓ Codex"));
    assert!(human_out.contains("✓ Cursor"));
    assert!(human_out.contains("✓ Antigravity"));
    assert!(human_out.contains("! Next steps:"));
    assert!(human_out.contains("Settings -> Hooks"));
    assert!(human_out.contains("start a new conversation"));
    assert!(!human_out.contains("\x1b["));
    assert!(human_err.trim().is_empty());

    let inst_color = isolated_host_cmd(home_str, all_home.path())
        .args(["install", "--codex"])
        .env("CLICOLOR_FORCE", "1")
        .env_remove("NO_COLOR")
        .env("TERM", "xterm-256color")
        .output()
        .unwrap();
    assert!(inst_color.status.success());
    let color_out = String::from_utf8_lossy(&inst_color.stdout);
    assert!(color_out.contains("\x1b[1;32m✓\x1b[0m"));
    assert!(color_out.contains("\x1b[1;33m! Next steps:\x1b[0m"));
    assert!(color_out.contains("\x1b[33m"));

    let inst_nocolor = isolated_host_cmd(home_str, all_home.path())
        .args(["install", "--claude"])
        .env("CLICOLOR_FORCE", "1")
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(inst_nocolor.status.success());
    let nocolor_out = String::from_utf8_lossy(&inst_nocolor.stdout);
    assert!(!nocolor_out.contains("\x1b["));
    assert!(!nocolor_out.contains("! Next steps:"));

    // Verify `--cursor-ssh-probe` toggle on `chaosfold install --cursor` (defaults to false, can be enabled & disabled)
    let v_all: Value = serde_json::from_slice(&inst_all.stdout).unwrap();
    assert_eq!(v_all["cursor"]["cursor_ssh_probe"], false);

    let inst_probe_on = isolated_host_cmd(home_str, all_home.path())
        .args(["install", "--json", "--cursor", "--cursor-ssh-probe"])
        .output()
        .unwrap();
    assert!(inst_probe_on.status.success());
    let v_probe_on: Value = serde_json::from_slice(&inst_probe_on.stdout).unwrap();
    assert_eq!(v_probe_on["cursor"]["cursor_ssh_probe"], true);
    assert!(kernel_core::config::Config::load_or_default(home.path())
        .transcripts
        .cursor_ssh_probe);

    let inst_probe_off = isolated_host_cmd(home_str, all_home.path())
        .args(["install", "--json", "--cursor", "--cursor-ssh-probe=false"])
        .output()
        .unwrap();
    assert!(inst_probe_off.status.success());
    let v_probe_off: Value = serde_json::from_slice(&inst_probe_off.stdout).unwrap();
    assert_eq!(v_probe_off["cursor"]["cursor_ssh_probe"], false);
    assert!(!kernel_core::config::Config::load_or_default(home.path())
        .transcripts
        .cursor_ssh_probe);
    assert!(all_home
        .path()
        .join(".gemini/config/plugins/chaosfold/plugin.json")
        .exists());
    assert!(all_home.path().join(".claude/settings.json").exists());
    assert!(all_home.path().join(".claude/CLAUDE.md").exists());

    let uninst_all = isolated_host_cmd(home_str, all_home.path())
        .args(["uninstall"])
        .output()
        .unwrap();
    assert!(uninst_all.status.success());
    assert!(!all_home.path().join(".codex/hooks.json").exists());
    assert!(!all_home.path().join(".cursor/hooks.json").exists());
    assert!(!all_home
        .path()
        .join(".gemini/config/plugins/chaosfold")
        .exists());
    assert!(!all_home.path().join(".claude/settings.json").exists());
    assert!(!all_home.path().join(".claude/CLAUDE.md").exists());
    assert!(!home.path().join("integrations/codex").exists());
}

#[tokio::test]
async fn run_cli_in_process_smoke_and_error_paths() {
    let home = short_tempdir();

    // Direct in-process call to run_cli for Status and Doctor
    let code = run_cli(Cli {
        home: Some(home.path().to_path_buf()),
        space: None,
            session_id: None,
        command: Commands::Status,
    })
    .await
    .unwrap();
    assert_eq!(code, 0);

    let code = run_cli(Cli {
        home: Some(home.path().to_path_buf()),
        space: None,
            session_id: None,
        command: Commands::Doctor,
    })
    .await
    .unwrap();
    assert_eq!(code, 0);

    let code = run_cli(Cli {
        home: Some(home.path().to_path_buf()),
        space: None,
        session_id: None,
        command: Commands::Dream {
            action: DreamAction::Probe,
        },
    })
    .await
    .unwrap();
    assert_eq!(code, 0);

    // AssetRegister fails fast when home/run is a regular file (daemon cannot start)
    let broken_home = short_tempdir();
    fs::write(broken_home.path().join("run"), "blocker").unwrap();
    let err = run_cli(Cli {
        home: Some(broken_home.path().to_path_buf()),
        space: None,
            session_id: None,
        command: Commands::AssetRegister {
            source_url: "file:///tmp/x".into(),
            uri: None,
            title: None,
            description: None,
            virtual_path: None,
            link_memories: vec![],
        },
    })
    .await;
    assert!(err.is_err());

    // Ui fails fast when home/run is a regular file
    let ui_err = run_cli(Cli {
        home: Some(broken_home.path().to_path_buf()),
        space: None,
            session_id: None,
        command: Commands::Ui {
            open: false,
            host: None,
        },
    })
    .await;
    assert!(ui_err.is_err());

    // Store::open and Daemon error paths when --home is a regular file
    let file_home_dir = short_tempdir();
    let file_home = file_home_dir.path().join("home-file");
    fs::write(&file_home, "not a dir").unwrap();

    assert!(run_cli(Cli {
        home: Some(file_home.clone()),
        space: None,
            session_id: None,
        command: Commands::Serve {
            http_port: Some(0),
            ui_dir: None,
            restart_if_running: false,
        },
    })
    .await
    .is_err());
    assert!(run_cli(Cli {
        home: Some(file_home.clone()),
        space: None,
            session_id: None,
        command: Commands::Status,
    })
    .await
    .is_err());
    assert!(run_cli(Cli {
        home: Some(file_home.clone()),
        space: None,
            session_id: None,
        command: Commands::Navigate {
            start_ids: vec![],
            depth: None,
            include_inactive: false,
            include_all_children: false,
            scope: None,
            full: false,
        },
    })
    .await
    .is_err());
    assert!(run_cli(Cli {
        home: Some(file_home.clone()),
        space: None,
            session_id: None,
        command: Commands::Locate {
            query: Some("x".into()),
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
    .is_err());
    assert!(run_cli(Cli {
        home: Some(file_home.clone()),
        space: None,
        session_id: None,
        command: Commands::Export(kernel_cli::ExportArgs {
            out_dir: None,
            markdown: Some(file_home_dir.path().to_path_buf()),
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
    assert!(run_cli(Cli {
        home: Some(file_home.clone()),
        space: None,
        session_id: None,
        command: Commands::Doctor,
    })
    .await
    .is_err());

    // Export error when --markdown target is a regular file
    assert!(run_cli(Cli {
        home: Some(home.path().to_path_buf()),
        space: None,
        session_id: None,
        command: Commands::Export(kernel_cli::ExportArgs {
            out_dir: None,
            markdown: Some(file_home.clone()),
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

    // Install error paths: --out-dir and --cursor-ssh-probe config.save pointing to a regular file
    assert!(run_cli(Cli {
        home: Some(file_home.clone()),
        space: None,
        session_id: None,
        command: Commands::Install {
            claude: false,
            codex: false,
            antigravity: false,
            cursor: true,
            cursor_ssh_probe: Some(true),
            scope: None,
            bin: None,
            out_dir: None,
            json: false,
        },
    })
    .await
    .is_err());

    for (claude, antigravity, codex, cursor) in [
        (true, false, false, false),
        (false, true, false, false),
        (false, false, true, false),
        (false, false, false, true),
    ] {
        assert!(run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Install {
                claude,
                codex,
                antigravity,
                cursor,
                cursor_ssh_probe: None,
                scope: None,
                bin: None,
                out_dir: Some(file_home.clone()),
                json: false,
            },
        })
        .await
        .is_err());
    }

    // Mock UDS server dropping /api/v1/* requests covers UDS request error propagation in Ui, Status, AssetRegister
    let drop_dir = short_tempdir();
    let drop_sock = resolve_socket_path(drop_dir.path());
    let drop_srv = spawn_mock_uds_server(drop_sock, "drop_api").await;

    assert!(run_cli(Cli {
        home: Some(drop_dir.path().to_path_buf()),
        space: None,
            session_id: None,
        command: Commands::Ui {
            open: false,
            host: None,
        },
    })
    .await
    .is_err());
    assert!(run_cli(Cli {
        home: Some(drop_dir.path().to_path_buf()),
        space: None,
            session_id: None,
        command: Commands::Status,
    })
    .await
    .is_err());
    assert!(run_cli(Cli {
        home: Some(drop_dir.path().to_path_buf()),
        space: None,
            session_id: None,
        command: Commands::AssetRegister {
            source_url: "file:///tmp/x".into(),
            uri: None,
            title: None,
            description: None,
            virtual_path: None,
            link_memories: vec![],
        },
    })
    .await
    .is_err());
    drop_srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn serve_restart_if_running_noops_when_idle_and_restarts_live_daemon_via_uds() {
    let home = short_tempdir();
    let mut cfg = kernel_core::config::Config::default();
    cfg.http_port = 0;
    cfg.save(home.path()).unwrap();

    // 1. No daemon running: `--restart-if-running` exits 0 and does NOT spawn a daemon.
    let out_idle = std::process::Command::new(crate::cli_harness::cli_bin())
        .args([
            "--home",
            home.path().to_str().unwrap(),
            "serve",
            "--restart-if-running",
        ])
        .output()
        .unwrap();
    assert!(
        out_idle.status.success(),
        "idle --restart-if-running failed: {}",
        String::from_utf8_lossy(&out_idle.stderr)
    );
    let uds = kernel_uds::UdsClient::new(home.path());
    assert!(!uds.healthz().await, "idle --restart-if-running must not spawn a daemon");

    // 2. Live daemon running: stops old daemon via UDS, spawns verified replacement, new PID!
    let mut old_daemon = std::process::Command::new(crate::cli_harness::cli_bin())
        .args(["--home", home.path().to_str().unwrap(), "serve"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    for _ in 0..240 {
        if uds.healthz().await {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(uds.healthz().await);
    let old_pid: u32 = fs::read_to_string(home.path().join("run/daemon.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();

    let out_restart = std::process::Command::new(crate::cli_harness::cli_bin())
        .args([
            "--home",
            home.path().to_str().unwrap(),
            "serve",
            "--restart-if-running",
        ])
        .output()
        .unwrap();
    if !out_restart.status.success() {
        let _ = old_daemon.kill();
        let _ = old_daemon.wait();
        panic!(
            "live --restart-if-running failed: {}",
            String::from_utf8_lossy(&out_restart.stderr)
        );
    }
    let _ = old_daemon.wait();
    assert!(uds.healthz().await);
    let new_pid: u32 = fs::read_to_string(home.path().join("run/daemon.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_ne!(old_pid, new_pid, "replacement daemon must run under a fresh PID");

    // 3. Concurrent installer restart + hook auto-start MUST serialize on `run/daemon.lock`
    // and never unlink a live daemon's UDS socket.
    let restart_home = home.path().to_path_buf();
    let restart_task = tokio::task::spawn_blocking(move || {
        std::process::Command::new(crate::cli_harness::cli_bin())
            .args([
                "--home",
                restart_home.to_str().unwrap(),
                "serve",
                "--restart-if-running",
            ])
            .output()
            .unwrap()
    });
    let hook_uds = kernel_uds::UdsClient::new(home.path());
    let hook_task = tokio::spawn(async move {
        let mut results = Vec::new();
        for _ in 0..4 {
            results.push(hook_uds.ensure_daemon_running().await);
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        results
    });
    let restart_out = restart_task.await.unwrap();
    let hook_results = hook_task.await.unwrap();
    assert!(
        restart_out.status.success(),
        "concurrent --restart-if-running failed: {}",
        String::from_utf8_lossy(&restart_out.stderr)
    );
    for (idx, res) in hook_results.into_iter().enumerate() {
        assert!(
            res.is_ok(),
            "concurrent hook ensure_daemon_running attempt {idx} failed: {:?}",
            res
        );
    }
    assert!(
        uds.healthz().await,
        "live daemon UDS socket must remain reachable after overlapping restart and hook startup"
    );

    // Cleanly stop replacement daemon.
    let home_stop = home.path().to_path_buf();
    assert!(tokio::task::spawn_blocking(move || {
        kernel_uds::stop_running_daemon_with_timeout(&home_stop, std::time::Duration::from_secs(10))
    })
    .await
    .unwrap()
    .unwrap());

    // 4. Offline writer holds `daemon.instance.lock` transiently and releases it
    // without starting a daemon -> concurrent CLI auto-start (`ws status`) spawns the real daemon!
    let off_lock = kernel_uds::try_acquire_instance_lock(home.path()).unwrap();
    let lock_probe_path = home.path().join("run").join("daemon.lock");
    let releaser = tokio::spawn(async move {
        // Wait until the CLI subprocess enters `ensure_daemon_running` (acquires `run/daemon.lock`),
        // then wait one poll tick before releasing `daemon.instance.lock` so contention is deterministic.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline {
            if let Ok(f) = fs::OpenOptions::new().read(true).open(&lock_probe_path) {
                if fs2::FileExt::try_lock_shared(&f).is_err() {
                    break;
                }
                let _ = fs2::FileExt::unlock(&f);
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        drop(off_lock);
    });
    let auto_home = home.path().to_path_buf();
    let auto_out = tokio::task::spawn_blocking(move || {
        std::process::Command::new(crate::cli_harness::cli_bin())
            .args(["--home", auto_home.to_str().unwrap(), "ws", "status"])
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    releaser.await.unwrap();
    assert!(
        auto_out.status.success(),
        "CLI auto-start must spawn daemon once transient offline lock clears: {}",
        String::from_utf8_lossy(&auto_out.stderr)
    );
    assert!(uds.healthz().await);

    let home_stop2 = home.path().to_path_buf();
    assert!(tokio::task::spawn_blocking(move || {
        kernel_uds::stop_running_daemon_with_timeout(&home_stop2, std::time::Duration::from_secs(10))
    })
    .await
    .unwrap()
    .unwrap());

    // 5. Online `purge-transcript` MUST exit non-zero when daemon returns HTTP 500!
    let err_home = short_tempdir();
    let err_sock = kernel_core::config::resolve_socket_path(err_home.path());
    fs::create_dir_all(err_sock.parent().unwrap()).unwrap();
    let listener = tokio::net::UnixListener::bind(&err_sock).unwrap();
    let mock_srv = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for _ in 0..2 {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut buf = [0u8; 2048];
            let n = stream.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let resp = if req.starts_with("GET /healthz ") {
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 15\r\nConnection: close\r\n\r\n{\"status\":\"ok\"}"
            } else {
                "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: 31\r\nConnection: close\r\n\r\n{\"error\":\"purge backend error\"}"
            };
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });
    let err_home_path = err_home.path().to_path_buf();
    let purge_err_out = tokio::task::spawn_blocking(move || {
        std::process::Command::new(crate::cli_harness::cli_bin())
            .args([
                "--home",
                err_home_path.to_str().unwrap(),
                "purge-transcript",
                "ses_mock_500",
            ])
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    mock_srv.abort();
    assert!(
        !purge_err_out.status.success(),
        "online purge-transcript must exit non-zero on HTTP 500"
    );
    assert!(
        String::from_utf8_lossy(&purge_err_out.stderr).contains("purge backend error"),
        "expected error message in stderr, got: {}",
        String::from_utf8_lossy(&purge_err_out.stderr)
    );
}
