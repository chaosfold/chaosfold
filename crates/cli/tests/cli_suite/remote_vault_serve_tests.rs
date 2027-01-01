use kernel_cli::{
    run_cli, Cli, Commands, RemoteAction, TailscaleAction,
};
use kernel_uds::UdsClient;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;
use tempfile::TempDir;
use crate::cli_harness::{cli_bin, short_tempdir};

#[tokio::test]
async fn cli_remote_tailscale_and_pair_cover_all_modes_and_errors() {
    let home = short_tempdir();
    let cfg_path = home.path().join("config.toml");
    fs::write(
        &cfg_path,
        "http_port = 23653\nallowed_hosts = [\"node1.tailnet.ts.net\", \"100.64.1.2\", \"custom.local\"]\n",
    )
    .unwrap();

    let script_dir = short_tempdir();
    let mock_ts = script_dir.path().join("mock-tailscale");
    let log_file = script_dir.path().join("calls.log");
    let state_flag = script_dir.path().join("mode.txt");
    fs::write(&state_flag, "https_ok").unwrap();
    fs::write(
        &mock_ts,
        format!(
            r#"#!/bin/sh
echo "$@" >> "{log}"
MODE=$(cat "{flag}")
if [ "$1" = "status" ]; then
  if [ "$MODE" = "stopped" ]; then
    echo '{{"BackendState":"Stopped","Self":{{"DNSName":"node1.tailnet.ts.net.","TailscaleIPs":["100.64.1.2"]}},"CertDomains":[]}}'
    exit 0
  elif [ "$MODE" = "tcp_only" ]; then
    echo '{{"BackendState":"Running","Self":{{"DNSName":"node1.tailnet.ts.net.","TailscaleIPs":["100.64.1.2","fd7a::1"]}},"CertDomains":[]}}'
    exit 0
  elif [ "$MODE" = "fail_stderr" ]; then
    echo "boom stderr" >&2
    exit 1
  elif [ "$MODE" = "fail_stdout" ]; then
    echo "boom stdout"
    exit 1
  else
    echo '{{"BackendState":"Running","Self":{{"DNSName":"node1.tailnet.ts.net.","TailscaleIPs":["100.64.1.2","fd7a::1"]}},"CertDomains":["node1.tailnet.ts.net."]}}'
    exit 0
  fi
fi
if [ "$1" = "debug" ] && [ "$2" = "prefs" ]; then
  echo '{{"CorpDNS":false}}'
  exit 0
fi
if [ "$1" = "serve" ]; then
  if [ "$MODE" = "serve_fail" ]; then
    echo "serve rejected" >&2
    exit 1
  fi
  echo "ok"
  exit 0
fi
exit 0
"#,
            log = log_file.display(),
            flag = state_flag.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&mock_ts, fs::Permissions::from_mode(0o755)).unwrap();

    let prev_ts = std::env::var("TAILSCALE_BIN").ok();
    std::env::set_var("TAILSCALE_BIN", &mock_ts);

    let run = |action: RemoteAction| {
        let h = home.path().to_path_buf();
        async move {
            run_cli(Cli {
                home: Some(h),
                space: None,
                session_id: None,
                command: Commands::Remote { action },
            })
            .await
        }
    };

    // 1. Idempotent `off` when already disabled (both text and json) + status when disabled
    run(RemoteAction::Tailscale {
        action: TailscaleAction::Off { json: false },
    })
    .await
    .unwrap();
    run(RemoteAction::Tailscale {
        action: TailscaleAction::Off { json: true },
    })
    .await
    .unwrap();
    run(RemoteAction::Tailscale {
        action: TailscaleAction::Status { json: false },
    })
    .await
    .unwrap();

    // 2. Validation errors: port=0, invalid mode, stopped backend, failing status stderr/stdout
    assert!(run(RemoteAction::Tailscale {
        action: TailscaleAction::On {
            mode: "auto".into(),
            port: Some(0),
            json: false,
        },
    })
    .await
    .is_err());
    assert!(run(RemoteAction::Tailscale {
        action: TailscaleAction::On {
            mode: "bogus".into(),
            port: None,
            json: false,
        },
    })
    .await
    .is_err());

    fs::write(&state_flag, "stopped").unwrap();
    assert!(run(RemoteAction::Tailscale {
        action: TailscaleAction::On {
            mode: "auto".into(),
            port: None,
            json: false,
        },
    })
    .await
    .is_err());

    fs::write(&state_flag, "fail_stderr").unwrap();
    assert!(run(RemoteAction::Tailscale {
        action: TailscaleAction::On {
            mode: "auto".into(),
            port: None,
            json: false,
        },
    })
    .await
    .is_err());

    fs::write(&state_flag, "fail_stdout").unwrap();
    assert!(run(RemoteAction::Tailscale {
        action: TailscaleAction::On {
            mode: "auto".into(),
            port: None,
            json: false,
        },
    })
    .await
    .is_err());

    // Status works cleanly even when tailscale node is unavailable
    run(RemoteAction::Tailscale {
        action: TailscaleAction::Status { json: false },
    })
    .await
    .unwrap();

    // 3. Auto -> TCP fallback when CertDomains is empty (text + json status)
    fs::write(&state_flag, "tcp_only").unwrap();
    run(RemoteAction::Tailscale {
        action: TailscaleAction::On {
            mode: "auto".into(),
            port: None,
            json: false,
        },
    })
    .await
    .unwrap();
    let st_tcp = kernel_core::remote::load_remote_state(home.path()).unwrap();
    assert_eq!(st_tcp.mode, "tcp");
    assert_eq!(st_tcp.url, "http://100.64.1.2:23653");
    run(RemoteAction::Tailscale {
        action: TailscaleAction::Status { json: true },
    })
    .await
    .unwrap();

    // 4. Auto -> HTTPS upgrade when CertDomains enabled: tears down prior `--tcp=23653 off` non-destructively (never `reset`)!
    fs::write(&state_flag, "https_ok").unwrap();
    run(RemoteAction::Tailscale {
        action: TailscaleAction::On {
            mode: "auto".into(),
            port: None,
            json: true,
        },
    })
    .await
    .unwrap();
    let st_https = kernel_core::remote::load_remote_state(home.path()).unwrap();
    assert_eq!(st_https.mode, "https");
    assert_eq!(st_https.url, "https://node1.tailnet.ts.net");
    assert_eq!(st_https.https_only_hosts, vec!["node1.tailnet.ts.net"]);

    // Status text prints split-tunnel + split-DNS snippets + legacy overlap
    run(RemoteAction::Tailscale {
        action: TailscaleAction::Status { json: false },
    })
    .await
    .unwrap();

    // Explicit `--mode tcp` on top of HTTPS tears down `--https=443 off`, then back to HTTPS for pair test
    run(RemoteAction::Tailscale {
        action: TailscaleAction::On {
            mode: "tcp".into(),
            port: None,
            json: false,
        },
    })
    .await
    .unwrap();
    run(RemoteAction::Tailscale {
        action: TailscaleAction::On {
            mode: "https".into(),
            port: None,
            json: false,
        },
    })
    .await
    .unwrap();

    // 5. Real in-process daemon: test `chaosfold remote pair` (default remote URL + QR, `--json`, `--url` override + `--no-qr`, and localhost fallback after `off`)
    let (_http_port, tx, daemon_task) =
        crate::cli_harness::spawn_inprocess_daemon_with_ephemeral_port(home.path()).await;

    run(RemoteAction::Pair {
        ttl: 60,
        url: None,
        no_qr: false,
        json: false,
    })
    .await
    .unwrap();
    run(RemoteAction::Pair {
        ttl: 90,
        url: Some("https://custom.tailnet.ts.net/".into()),
        no_qr: true,
        json: true,
    })
    .await
    .unwrap();

    // 6. `off` (text & json paths) tears down `--https=443 off` without running `reset`, then `pair` falls back to localhost URL
    run(RemoteAction::Tailscale {
        action: TailscaleAction::Off { json: false },
    })
    .await
    .unwrap();
    assert!(kernel_core::remote::load_remote_state(home.path()).is_none());

    run(RemoteAction::Pair {
        ttl: 45,
        url: None,
        no_qr: true,
        json: false,
    })
    .await
    .unwrap();

    // Also test idempotent same-mode re-enable (no teardown) + clean config.toml (no overlap hint) + `off --json`
    fs::write(home.path().join("config.toml"), "http_port = 23653\n").unwrap();
    run(RemoteAction::Tailscale {
        action: TailscaleAction::On {
            mode: "https".into(),
            port: None,
            json: false,
        },
    })
    .await
    .unwrap();
    run(RemoteAction::Tailscale {
        action: TailscaleAction::On {
            mode: "https".into(),
            port: None,
            json: false,
        },
    })
    .await
    .unwrap();
    run(RemoteAction::Tailscale {
        action: TailscaleAction::Off { json: true },
    })
    .await
    .unwrap();

    let calls = fs::read_to_string(&log_file).unwrap();
    assert!(calls.contains("serve --bg --tcp=23653 tcp://127.0.0.1:23653"));
    assert!(calls.contains("serve --tcp=23653 off"));
    assert!(calls.contains("serve --bg http://127.0.0.1:23653"));
    assert!(calls.contains("serve --https=443 off"));
    assert!(!calls.contains("serve reset"));

    let _ = tx.send(());
    let _ = daemon_task.await;
    match prev_ts {
        Some(v) => std::env::set_var("TAILSCALE_BIN", v),
        None => std::env::remove_var("TAILSCALE_BIN"),
    }
}

#[tokio::test]
async fn cli_vault_export_and_import_cover_offline_daemon_flags_and_errors() {
    let home = TempDir::new().unwrap();
    let work = TempDir::new().unwrap();
    let run_exp = |args: kernel_cli::ExportArgs| {
        let cli = Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Export(args),
        };
        async move { run_cli(cli).await }
    };
    let run_imp = |args: kernel_cli::ImportArgs| {
        let cli = Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Import(args),
        };
        async move { run_cli(cli).await }
    };

    // 1. Flag validation errors (missing out_dir + invalid link_style/format/folder_routers/on_conflict)
    assert!(run_exp(kernel_cli::ExportArgs {
        out_dir: None,
        markdown: None,
        scope: "all".into(),
        link_style: "markdown".into(),
        memories_only: false,
        include_archived: false,
        clean: false,
        json: false,
    })
    .await
    .is_err());
    assert!(run_exp(kernel_cli::ExportArgs {
        out_dir: Some(work.path().join("bad_out")),
        markdown: None,
        scope: "all".into(),
        link_style: "invalid".into(),
        memories_only: false,
        include_archived: false,
        clean: false,
        json: false,
    })
    .await
    .is_err());

    let mk_imp = |src: PathBuf, fmt: &str, fr: &str, conflict: &str, dry: bool, as_json: bool| {
        kernel_cli::ImportArgs {
            src_dir: src,
            format: fmt.into(),
            scope_id: None,
            parent: None,
            key_prefix: None,
            folder_routers: fr.into(),
            freshness: "conceptual".into(),
            on_conflict: conflict.into(),
            preserve_init: false,
            exclude: vec![],
            fail_on_secret: false,
            dry_run: dry,
            json: as_json,
        }
    };
    assert!(run_imp(mk_imp(work.path().to_path_buf(), "bad", "auto", "skip", true, false))
        .await
        .is_err());
    assert!(run_imp(mk_imp(work.path().to_path_buf(), "obsidian", "bad", "skip", true, false))
        .await
        .is_err());
    assert!(run_imp(mk_imp(work.path().to_path_buf(), "obsidian", "auto", "bad", true, false))
        .await
        .is_err());

    // 2. Offline export (no daemon running yet -> uses open_cli_store fallback, text output)
    let offline_out = work.path().join("offline_vault");
    run_exp(kernel_cli::ExportArgs {
        out_dir: Some(offline_out.clone()),
        markdown: None,
        scope: "all".into(),
        link_style: "markdown".into(),
        memories_only: false,
        include_archived: false,
        clean: false,
        json: false,
    })
    .await
    .unwrap();
    assert!(offline_out.join("INDEX.md").is_file());

    // 3. Start real in-process daemon and test UDS import (text + json + 400 error) & export (json + 400 error)
    let (_http_port, tx, daemon_task) =
        crate::cli_harness::spawn_inprocess_daemon_with_ephemeral_port(home.path()).await;

    let src_vault = work.path().join("src_obsidian");
    fs::create_dir_all(&src_vault).unwrap();
    fs::write(src_vault.join("guide.md"), "# Guide\n\nUseful architecture note.\n").unwrap();

    run_imp(mk_imp(src_vault.clone(), "obsidian", "auto", "skip", true, false))
        .await
        .unwrap();
    run_imp(mk_imp(src_vault.clone(), "obsidian", "auto", "skip", false, true))
        .await
        .unwrap();
    assert!(run_imp(mk_imp(
        work.path().join("missing_src"),
        "obsidian",
        "auto",
        "skip",
        false,
        false
    ))
    .await
    .is_err());

    let daemon_out = work.path().join("daemon_vault");
    run_exp(kernel_cli::ExportArgs {
        out_dir: Some(daemon_out.clone()),
        markdown: None,
        scope: "all".into(),
        link_style: "wikilink".into(),
        memories_only: true,
        include_archived: false,
        clean: true,
        json: true,
    })
    .await
    .unwrap();
    assert!(daemon_out.join("INDEX.md").is_file());

    let blocker = work.path().join("blocker_file");
    fs::write(&blocker, "not-a-dir").unwrap();
    assert!(run_exp(kernel_cli::ExportArgs {
        out_dir: Some(blocker),
        markdown: None,
        scope: "all".into(),
        link_style: "markdown".into(),
        memories_only: false,
        include_archived: false,
        clean: false,
        json: false,
    })
    .await
    .is_err());

    let _ = tx.send(());
    let _ = daemon_task.await;
}

#[cfg(unix)]
#[tokio::test]
async fn serve_binary_sigint_sigterm_alias_and_error_exit() {
    let bin = cli_bin();

    // 1. Spawn `serve` without RUST_LOG -> wait healthy -> send SIGINT (covers ctrl_c & default "info" filter)
    let dir1 = short_tempdir();
    let mut child1 = Command::new(&bin)
        .arg("serve")
        .arg("--home")
        .arg(dir1.path())
        .arg("--http-port")
        .arg("0")
        .env_remove("RUST_LOG")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let client1 = UdsClient::new(dir1.path());
    let mut ready1 = false;
    for _ in 0..400 {
        if client1.healthz().await {
            ready1 = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ready1, "serve (SIGINT test) did not become healthy");

    let status_kill = Command::new("/bin/kill")
        .args(["-INT", &child1.id().to_string()])
        .status()
        .unwrap();
    assert!(status_kill.success());
    let exit1 = child1.wait().unwrap();
    assert!(exit1.success(), "serve did not exit cleanly on SIGINT: {:?}", exit1);
    assert!(!dir1.path().join("run").join("daemon.pid").exists());

    // 2. Spawn `daemon` visible alias with RUST_LOG=warn & --ui-dir -> wait healthy -> send SIGTERM
    let dir2 = short_tempdir();
    let ui_dir = dir2.path().join("ui");
    fs::create_dir_all(&ui_dir).unwrap();
    fs::write(ui_dir.join("index.html"), "<h1>daemon</h1>").unwrap();
    let mut child2 = Command::new(&bin)
        .arg("daemon")
        .arg("--home")
        .arg(dir2.path())
        .arg("--http-port")
        .arg("0")
        .arg("--ui-dir")
        .arg(&ui_dir)
        .env("RUST_LOG", "warn")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let client2 = UdsClient::new(dir2.path());
    let mut ready2 = false;
    for _ in 0..400 {
        if client2.healthz().await {
            ready2 = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ready2, "daemon alias (SIGTERM test) did not become healthy");

    let status_term = Command::new("/bin/kill")
        .args(["-TERM", &child2.id().to_string()])
        .status()
        .unwrap();
    assert!(status_term.success());
    let exit2 = child2.wait().unwrap();
    assert!(exit2.success(), "daemon alias did not exit cleanly on SIGTERM: {:?}", exit2);
    assert!(!dir2.path().join("run").join("daemon.pid").exists());

    // 3. Invalid home (regular file) -> exits non-zero cleanly
    let dir3 = short_tempdir();
    let bad_home = dir3.path().join("file-home");
    fs::write(&bad_home, "x").unwrap();
    let exit3 = Command::new(&bin)
        .arg("serve")
        .arg("--home")
        .arg(&bad_home)
        .arg("--http-port")
        .arg("0")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(!exit3.success());
}

#[cfg(unix)]
#[tokio::test]
async fn skill_save_detects_project_host_exposure_via_kernel_cwd_header() {
    let bin = cli_bin();
    let user_home_dir = short_tempdir();
    let app_home = user_home_dir.path().join(".chaosfold");
    fs::create_dir_all(&app_home).unwrap();
    let project_dir = short_tempdir();
    let nested_src = project_dir.path().join("src/nested");
    fs::create_dir_all(project_dir.path().join(".git")).unwrap();
    fs::create_dir_all(&nested_src).unwrap();
    let src_dir = short_tempdir();

    // Seed BOTH a project-root host entry (`<project>/.claude/skills/proj-leak`) AND a
    // user-level host entry (`<user_home>/.codex/skills/proj-leak`) under a renamed `.chaosfold` home.
    let host_skill = project_dir.path().join(".claude/skills/proj-leak");
    fs::create_dir_all(&host_skill).unwrap();
    fs::write(
        host_skill.join("SKILL.md"),
        "---\nname: proj-leak\ndescription: Leaked in project host dir\n---\n# Body\n",
    )
    .unwrap();
    let user_host_skill = user_home_dir.path().join(".codex/skills/proj-leak");
    fs::create_dir_all(&user_host_skill).unwrap();
    fs::write(
        user_host_skill.join("SKILL.md"),
        "---\nname: proj-leak\ndescription: Leaked in user host dir\n---\n# Body\n",
    )
    .unwrap();
    let clean_src = src_dir.path().join("proj-leak");
    fs::create_dir_all(&clean_src).unwrap();
    fs::write(
        clean_src.join("SKILL.md"),
        "---\nname: proj-leak\ndescription: Clean source copy\n---\n# Body\n",
    )
    .unwrap();

    let mut daemon = Command::new(&bin)
        .args([
            "serve",
            "--home",
            app_home.to_str().unwrap(),
            "--http-port",
            "0",
        ])
        .env("HOME", user_home_dir.path())
        .env("RUST_LOG", "error")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let uds = UdsClient::new(&app_home);
    let mut ready = false;
    for _ in 0..400 {
        if uds.healthz().await {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ready, "daemon did not start for skill save regression test");

    // Run from a nested subdirectory inside the Git repository!
    let out = Command::new(&bin)
        .current_dir(&nested_src)
        .env("HOME", user_home_dir.path())
        .args([
            "--home",
            app_home.to_str().unwrap(),
            "skill",
            "save",
            clean_src.to_str().unwrap(),
            "--slug",
            "proj-leak",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "skill save failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let parsed: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let warn = parsed["host_pollution_warning"].as_str().unwrap_or("");
    assert!(
        warn.contains("Host skill auto-scan exposure detected")
            && warn.contains(".claude/skills/proj-leak")
            && warn.contains(".codex/skills/proj-leak"),
        "expected both project-root and user-level host exposure paths from nested subdir + renamed home, got: {}",
        parsed
    );

    let _ = Command::new("/bin/kill")
        .args(["-TERM", &daemon.id().to_string()])
        .status();
    let _ = daemon.wait();
}

fn strip_git_repo_env_std(cmd: &mut Command) -> &mut Command {
    for var in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_CONFIG",
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_PARAMETERS",
    ] {
        cmd.env_remove(var);
    }
    cmd
}

fn strip_git_repo_env_tokio(cmd: &mut tokio::process::Command) -> &mut tokio::process::Command {
    for var in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_CONFIG",
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_PARAMETERS",
    ] {
        cmd.env_remove(var);
    }
    cmd
}

#[tokio::test]
async fn cli_import_context_headers_sessions_and_locate_help() {
    let home = short_tempdir();
    let work = short_tempdir();
    let bin = cli_bin();

    // Verify `chaosfold locate --help` clearly distinguishes `--scope` vs `--project-scope`.
    let help_out = Command::new(bin)
        .args(["locate", "--help"])
        .output()
        .unwrap();
    assert!(help_out.status.success());
    let help_str = String::from_utf8_lossy(&help_out.stdout);
    assert!(
        help_str.contains("Entity categories to search") && help_str.contains("excludes transcripts"),
        "missing --scope help clarification: {help_str}"
    );
    assert!(
        help_str.contains("logical project scope filter") && help_str.contains("defaults to all projects"),
        "missing --project-scope help clarification: {help_str}"
    );

    // Seed an isolated Git repo so ambient CWD resolves to `project:example.com/demo-lab/import-app`.
    let repo_dir = work.path().join("import-app");
    fs::create_dir_all(&repo_dir).unwrap();
    let mut init_cmd = Command::new("git");
    strip_git_repo_env_std(&mut init_cmd)
        .current_dir(&repo_dir)
        .args(["init", "-q"]);
    assert!(init_cmd.status().unwrap().success());
    let mut remote_cmd = Command::new("git");
    strip_git_repo_env_std(&mut remote_cmd)
        .current_dir(&repo_dir)
        .args([
            "remote",
            "add",
            "origin",
            "https://example.com/demo-lab/import-app.git",
        ]);
    assert!(remote_cmd.status().unwrap().success());

    let vault_a = work.path().join("vault-a");
    fs::create_dir_all(&vault_a).unwrap();
    fs::write(vault_a.join("arch.md"), "# Arch Note\n\nAmbient project note.\n").unwrap();

    let vault_b = work.path().join("vault-b");
    fs::create_dir_all(&vault_b).unwrap();
    fs::write(vault_b.join("habit.md"), "# Personal Habit\n\nExplicit personal note.\n").unwrap();

    // Seed dirty touches on two sessions BEFORE starting daemon (single-writer lock invariant).
    {
        let store = kernel_store::Store::open(home.path()).unwrap();
        store
            .record_session_touch("ses_import_explicit", "src/lib.rs")
            .unwrap();
        store
            .record_session_touch("ses_import_env_only", "src/main.rs")
            .unwrap();
    }

    let (_http_port, tx, daemon_task) =
        crate::cli_harness::spawn_inprocess_daemon_with_ephemeral_port(home.path()).await;
    let uds = UdsClient::new(home.path());

    let stop_touched = |sid: &str| {
        let uds = uds.clone();
        let cwd = repo_dir.to_string_lossy().into_owned();
        let sid = sid.to_string();
        async move {
            let v = uds
                .request_ok(
                    http::Method::POST,
                    "/api/v1/hooks",
                    Some(serde_json::json!({
                        "host": "claude",
                        "event": "stop",
                        "session_id": sid,
                        "cwd": cwd
                    })),
                    Some(&sid),
                    None,
                )
                .await
                .unwrap();
            v["touched_count"].as_u64().expect("numeric touched_count")
        }
    };

    // 1. `--dry-run` MUST NOT clear dirty touches on `ses_import_explicit`.
    let mut dry_cmd = tokio::process::Command::new(bin);
    let dry = strip_git_repo_env_tokio(&mut dry_cmd)
        .current_dir(&repo_dir)
        .env_remove("CHAOSFOLD_SCOPE")
        .env_remove("CHAOSFOLD_SESSION_ID")
        .env_remove("CLAUDE_SESSION_ID")
        .env_remove("ANTIGRAVITY_CONVERSATION_ID")
        .args([
            "--home",
            home.path().to_str().unwrap(),
            "--session-id",
            "ses_import_explicit",
            "import",
            vault_a.to_str().unwrap(),
            "--dry-run",
            "--json",
        ])
        .output()
        .await
        .unwrap();
    assert!(
        dry.status.success(),
        "dry-run import failed: {}",
        String::from_utf8_lossy(&dry.stderr)
    );
    assert!(
        stop_touched("ses_import_explicit").await > 0,
        "dry-run must not clear session dirty touches"
    );

    // 2. Real import WITHOUT `--scope-id` with explicit `--session-id`:
    //    must assign ambient `project:example.com/demo-lab/import-app` scope AND clear `ses_import_explicit`!
    let mut live_explicit_cmd = tokio::process::Command::new(bin);
    let live_explicit = strip_git_repo_env_tokio(&mut live_explicit_cmd)
        .current_dir(&repo_dir)
        .env_remove("CHAOSFOLD_SCOPE")
        .env_remove("CHAOSFOLD_SESSION_ID")
        .env_remove("CLAUDE_SESSION_ID")
        .env_remove("ANTIGRAVITY_CONVERSATION_ID")
        .args([
            "--home",
            home.path().to_str().unwrap(),
            "--session-id",
            "ses_import_explicit",
            "import",
            vault_a.to_str().unwrap(),
            "--json",
        ])
        .output()
        .await
        .unwrap();
    assert!(
        live_explicit.status.success(),
        "live import failed: {}",
        String::from_utf8_lossy(&live_explicit.stderr)
    );
    assert_eq!(
        stop_touched("ses_import_explicit").await,
        0,
        "real import must clear explicit session dirty touches"
    );

    // 3. Zero-change import (all notes excluded -> 0 memories/edges/skills mutated) must NOT clear dirty touches!
    uds.request_ok(
        http::Method::POST,
        "/api/v1/hooks",
        Some(serde_json::json!({
            "host": "claude",
            "event": "post_tool_use",
            "session_id": "ses_import_explicit",
            "cwd": repo_dir.to_string_lossy(),
            "tool_name": "Write",
            "touched_target": "src/unchanged.rs"
        })),
        Some("ses_import_explicit"),
        None,
    )
    .await
    .unwrap();
    let vault_empty = work.path().join("vault-empty");
    fs::create_dir_all(&vault_empty).unwrap();
    let mut unchanged_cmd = tokio::process::Command::new(bin);
    let unchanged = strip_git_repo_env_tokio(&mut unchanged_cmd)
        .current_dir(&repo_dir)
        .env_remove("CHAOSFOLD_SCOPE")
        .env_remove("CHAOSFOLD_SESSION_ID")
        .env_remove("CLAUDE_SESSION_ID")
        .env_remove("ANTIGRAVITY_CONVERSATION_ID")
        .args([
            "--home",
            home.path().to_str().unwrap(),
            "--session-id",
            "ses_import_explicit",
            "import",
            vault_empty.to_str().unwrap(),
            "--json",
        ])
        .output()
        .await
        .unwrap();
    assert!(unchanged.status.success());
    let unchanged_rep: serde_json::Value = serde_json::from_slice(&unchanged.stdout).unwrap();
    assert_eq!(unchanged_rep["memories_created"], 0);
    assert_eq!(unchanged_rep["edges_created"], 0);
    assert!(
        stop_touched("ses_import_explicit").await > 0,
        "unchanged import must not clear dirty touches"
    );

    // 4. Env-only `CLAUDE_SESSION_ID` + explicit `--scope-id personal` override:
    //    must persist under `personal` AND clear `ses_import_env_only` dirty touches!
    let mut live_env_cmd = tokio::process::Command::new(bin);
    let live_env = strip_git_repo_env_tokio(&mut live_env_cmd)
        .current_dir(&repo_dir)
        .env_remove("CHAOSFOLD_SCOPE")
        .env_remove("CHAOSFOLD_SESSION_ID")
        .env_remove("ANTIGRAVITY_CONVERSATION_ID")
        .env("CLAUDE_SESSION_ID", "ses_import_env_only")
        .args([
            "--home",
            home.path().to_str().unwrap(),
            "import",
            vault_b.to_str().unwrap(),
            "--scope-id",
            "personal",
            "--json",
        ])
        .output()
        .await
        .unwrap();
    assert!(
        live_env.status.success(),
        "env-session import failed: {}",
        String::from_utf8_lossy(&live_env.stderr)
    );
    assert_eq!(
        stop_touched("ses_import_env_only").await,
        0,
        "env-only session must clear dirty touches"
    );

    let _ = tx.send(());
    let _ = daemon_task.await;

    // Verify persisted memory scopes directly in store after daemon shutdown.
    let store = kernel_store::Store::open(home.path()).unwrap();
    let arch_mem = store.get_memory("obsidian.arch").unwrap().expect("imported arch note");
    assert_eq!(arch_mem.scope_id, "project:example.com/demo-lab/import-app");
    let habit_mem = store.get_memory("obsidian.habit").unwrap().expect("imported habit note");
    assert_eq!(habit_mem.scope_id, "personal");
}
