use serde_json::json;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use crate::cli_harness::short_tempdir;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ui_host_formatting_and_self_update_full_coverage() {
    use kernel_cli::{format_ui_pair_url, format_ui_url};
    use kernel_cli::updater::{
        format_bytes, format_download_progress, format_eta, format_human_update_summary,
        format_progress_abort_newline, format_progress_frame, parse_cli_version_output,
        resolve_api_release_url, resolve_base_url_override, resolve_default_install_dir,
        resolve_public_release_prefix, resolve_release_repo, resolve_release_token,
        resolve_target_triple, resolve_user_home, sha256_file, sha256_hex, should_emit_progress,
        SelfUpdateReport, Sha256Hasher,
    };
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use tokio::net::TcpListener;

    // 1. format_ui_url covers default, bare IPv4, explicit port, IPv6 bare & bracketed, scheme, and named space
    assert_eq!(
        format_ui_url(23653, "tok1", "default", None),
        "http://127.0.0.1:23653/?token=tok1"
    );
    assert_eq!(
        format_ui_url(23653, "tok1", "corp", Some("   ")),
        "http://127.0.0.1:23653/?token=tok1&space=corp"
    );
    assert_eq!(
        format_ui_url(23653, "tok1", "default", Some("100.64.0.42")),
        "http://100.64.0.42:23653/?token=tok1"
    );
    assert_eq!(
        format_ui_url(23653, "tok1", "default", Some("100.64.0.42:9000")),
        "http://100.64.0.42:9000/?token=tok1"
    );
    assert_eq!(
        format_ui_url(23653, "tok1", "corp", Some("https://node.tail.ts.net/")),
        "https://node.tail.ts.net/?token=tok1&space=corp"
    );
    assert_eq!(
        format_ui_url(23653, "tok1", "default", Some("[fd7a:115c::1]")),
        "http://[fd7a:115c::1]:23653/?token=tok1"
    );
    assert_eq!(
        format_ui_url(23653, "tok1", "default", Some("[fd7a:115c::1]:8899")),
        "http://[fd7a:115c::1]:8899/?token=tok1"
    );
    assert_eq!(
        format_ui_url(23653, "tok1", "default", Some("fd7a:115c::1")),
        "http://[fd7a:115c::1]:23653/?token=tok1"
    );
    assert_eq!(
        format_ui_pair_url(23653, "pair1", "default", None),
        "http://127.0.0.1:23653/?pair=pair1"
    );
    assert_eq!(
        format_ui_pair_url(23653, "pair1", "corp", Some("https://node.tail.ts.net/")),
        "https://node.tail.ts.net/?pair=pair1&space=corp"
    );

    // 2. sha256_hex & streaming sha256_file NIST test vectors (<56 byte, >=56 byte, >64 KiB multi-chunk, error)
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
    let sha_tmp = short_tempdir();
    let multi_chunk_path = sha_tmp.path().join("chunked.bin");
    // 70,000 bytes (> 65536 buffer) with non-block-aligned tail tests partial-buffer carry + streaming
    let multi_chunk_bytes: Vec<u8> = (0..70_000usize).map(|i| (i % 251) as u8).collect();
    fs::write(&multi_chunk_path, &multi_chunk_bytes).unwrap();
    assert_eq!(
        sha256_file(&multi_chunk_path).unwrap(),
        sha256_hex(&multi_chunk_bytes)
    );
    let mut inc = Sha256Hasher::new();
    inc.update(b"a");
    inc.update(b"bc");
    let big_tail = vec![b'z'; 70];
    inc.update(&big_tail);
    let mut combined = b"abc".to_vec();
    combined.extend_from_slice(&big_tail);
    assert_eq!(inc.finish(), sha256_hex(&combined));
    assert!(sha256_file(&sha_tmp.path().join("missing.bin")).is_err());

    // 2b. Progress formatting helpers (B/KB/MB, ETA, known vs unknown total, TTY vs non-TTY)
    assert_eq!(format_bytes(512), "512 B");
    assert_eq!(format_bytes(2048), "2.0 KB");
    assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
    assert_eq!(format_eta(12.4), "12s");
    assert_eq!(format_eta(75.0), "1m15s");
    let prog_known = format_download_progress(5 * 1024 * 1024, Some(10 * 1024 * 1024), 2.0, 10);
    assert!(prog_known.contains("50.0%"));
    assert!(prog_known.contains("ETA 2s"));
    let prog_done = format_download_progress(1024, Some(1024), 0.01, 10);
    assert!(prog_done.contains("100.0%"));
    assert!(prog_done.contains("-- B/s"));
    let prog_unknown = format_download_progress(4096, None, 1.0, 10);
    assert!(prog_unknown.contains("4.0 KB downloaded"));
    assert!(!should_emit_progress(true, 100, Some(1000), 100, 500));
    assert!(should_emit_progress(true, 200, Some(1000), 100, 100));
    assert!(!should_emit_progress(true, 200, Some(1000), 100, 20));
    assert!(should_emit_progress(false, 300, Some(1000), 0, 50));
    assert!(should_emit_progress(false, 10, None, 0, 2500));
    assert!(!should_emit_progress(false, 10, Some(1000), 0, 50));
    assert_eq!(format_progress_frame(true, "bar", false), "\r\x1b[2K  bar");
    assert_eq!(format_progress_frame(true, "bar", true), "\r\x1b[2K  bar\n");
    assert_eq!(format_progress_frame(false, "bar", false), "  bar\n");
    assert_eq!(format_progress_abort_newline(true, true), "\n");
    assert_eq!(format_progress_abort_newline(false, true), "");
    let base_rep = SelfUpdateReport {
        ok: true,
        updated: false,
        up_to_date: true,
        repo: kernel_core::branding::RELEASE_REPO.into(),
        target: "aarch64-apple-darwin".into(),
        current_version: "0.1.0".into(),
        current_git_sha: "abc1234".into(),
        latest_version: "0.1.0".into(),
        latest_tag: "v0.1.0".into(),
        latest_git_sha: "abc1234".into(),
        install_dir: "/tmp/bin".into(),
        daemon_stopped: false,
        daemon_restarted: false,
        refreshed_hosts: Vec::new(),
        hooks_changed_hosts: Vec::new(),
        host_refresh_error: None,
        elapsed_secs: 1.2,
    };
    assert!(format_human_update_summary(&base_rep).contains("already up to date"));
    assert!(kernel_cli::updater::format_human_update_summary_with_color(&base_rep, true)
        .contains("\x1b[1;32m✓\x1b[0m"));
    let avail_rep = SelfUpdateReport {
        up_to_date: false,
        latest_version: "0.2.0".into(),
        latest_tag: "v0.2.0".into(),
        latest_git_sha: "def5678".into(),
        ..base_rep.clone()
    };
    assert!(format_human_update_summary(&avail_rep).contains("Update available:"));
    assert_eq!(
        parse_cli_version_output("chaosfold 0.2.0 (abcdef1)\n"),
        Some(("0.2.0".into(), Some("abcdef1".into())))
    );
    assert_eq!(
        parse_cli_version_output("chaosfold v0.2.0\n"),
        Some(("0.2.0".into(), None))
    );
    assert_eq!(parse_cli_version_output("   "), None);
    let upd_host_err = SelfUpdateReport {
        updated: true,
        host_refresh_error: Some("install failed: permission denied".into()),
        ..avail_rep.clone()
    };
    assert!(format_human_update_summary(&upd_host_err)
        .contains("Hosts refreshed: failed (install failed: permission denied)"));
    let upd_restarted = SelfUpdateReport {
        updated: true,
        daemon_stopped: true,
        daemon_restarted: true,
        refreshed_hosts: vec!["antigravity".into(), "codex".into()],
        hooks_changed_hosts: Vec::new(),
        ..avail_rep.clone()
    };
    let s1 = format_human_update_summary(&upd_restarted);
    assert!(s1.contains("Daemon: restarted") && s1.contains("antigravity, codex"));
    assert!(!s1.contains("Next steps"));
    let upd_hooks_changed = SelfUpdateReport {
        hooks_changed_hosts: vec!["antigravity".into(), "codex".into()],
        ..upd_restarted.clone()
    };
    let s_hooks_color =
        kernel_cli::updater::format_human_update_summary_with_color(&upd_hooks_changed, true);
    assert!(s_hooks_color.contains("\x1b[1;33m! Next steps (hook definitions changed):\x1b[0m"));
    assert!(s_hooks_color.contains("Settings -> Hooks"));
    assert!(s_hooks_color.contains("start a new conversation"));
    let upd_stopped = SelfUpdateReport {
        updated: true,
        daemon_stopped: true,
        daemon_restarted: false,
        refreshed_hosts: Vec::new(),
        ..avail_rep.clone()
    };
    let s2 = format_human_update_summary(&upd_stopped);
    assert!(s2.contains("stopped (not restarted)") && s2.contains("Hosts refreshed: none"));
    let upd_not_running = SelfUpdateReport {
        updated: true,
        daemon_stopped: false,
        daemon_restarted: false,
        refreshed_hosts: Vec::new(),
        ..avail_rep
    };
    assert!(format_human_update_summary(&upd_not_running).contains("Daemon: not running"));

    // 3. Target triple & default install dir & token precedence helpers
    assert_eq!(
        resolve_target_triple("macos", "aarch64").unwrap(),
        "aarch64-apple-darwin"
    );
    assert!(resolve_target_triple("macos", "x86_64")
        .unwrap_err()
        .to_string()
        .contains("Apple Silicon"));
    assert_eq!(
        resolve_target_triple("linux", "x86_64").unwrap(),
        "x86_64-unknown-linux-gnu"
    );
    assert_eq!(
        resolve_target_triple("linux", "aarch64").unwrap(),
        "aarch64-unknown-linux-gnu"
    );
    assert!(resolve_target_triple("windows", "x86_64").is_err());

    let user_home_tmp = short_tempdir();
    assert_eq!(resolve_user_home(Some("/Users/demo")), PathBuf::from("/Users/demo"));
    assert_eq!(resolve_user_home(Some("   ")), PathBuf::from("."));
    assert_eq!(resolve_user_home(None), PathBuf::from("."));
    assert_eq!(resolve_base_url_override(None, None), None);
    assert_eq!(resolve_base_url_override(Some("  "), Some("  ")), None);
    assert_eq!(
        resolve_public_release_prefix(None, "example/custom-releases", None),
        "https://github.com/example/custom-releases/releases/latest/download"
    );
    assert_eq!(
        resolve_api_release_url(None, "example/custom-releases", Some("v0.1.0")),
        "https://api.github.com/repos/example/custom-releases/releases/tags/v0.1.0"
    );
    assert_eq!(
        resolve_default_install_dir(Some(std::path::Path::new("/usr/local/bin/chaosfold")), user_home_tmp.path()),
        PathBuf::from("/usr/local/bin")
    );
    assert_eq!(
        resolve_default_install_dir(Some(std::path::Path::new("chaosfold")), user_home_tmp.path()),
        user_home_tmp.path().join(".local").join("bin")
    );
    assert_eq!(
        resolve_default_install_dir(Some(std::path::Path::new("/tmp/cargo-test-bin")), user_home_tmp.path()),
        user_home_tmp.path().join(".local").join("bin")
    );
    assert_eq!(
        resolve_default_install_dir(None, user_home_tmp.path()),
        user_home_tmp.path().join(".local").join("bin")
    );
    assert!(kernel_cli::updater::is_homebrew_managed_dir(std::path::Path::new(
        "/opt/homebrew/bin"
    )));
    assert!(kernel_cli::updater::is_homebrew_managed_dir(std::path::Path::new(
        "/opt/homebrew/Cellar/chaosfold/0.1.0/bin"
    )));
    assert!(kernel_cli::updater::is_homebrew_managed_dir(std::path::Path::new(
        "/usr/local/Cellar/chaosfold/0.1.0/bin"
    )));
    assert!(kernel_cli::updater::is_homebrew_managed_dir(std::path::Path::new(
        "/home/linuxbrew/.linuxbrew/bin"
    )));
    assert!(!kernel_cli::updater::is_homebrew_managed_dir(std::path::Path::new(
        "/Users/demo/.local/bin"
    )));
    // Exercise resolve_homebrew_exec_bin & resolve_brew_bin across all branches
    assert_eq!(kernel_cli::updater::resolve_brew_bin(None), "brew");
    assert_eq!(kernel_cli::updater::resolve_brew_bin(Some("   ")), "brew");
    assert_eq!(
        kernel_cli::updater::resolve_brew_bin(Some(" /opt/homebrew/bin/brew ")),
        "/opt/homebrew/bin/brew"
    );
    let brew_res_tmp = short_tempdir();
    assert_eq!(
        kernel_cli::updater::resolve_homebrew_exec_bin(brew_res_tmp.path()),
        brew_res_tmp.path().join("chaosfold")
    );
    let non_cellar_bin = brew_res_tmp.path().join("other/chaosfold/0.1.2/bin");
    fs::create_dir_all(&non_cellar_bin).unwrap();
    assert_eq!(
        kernel_cli::updater::resolve_homebrew_exec_bin(&non_cellar_bin),
        non_cellar_bin.join("chaosfold")
    );
    let cellar_d = brew_res_tmp.path().join("Cellar/chaosfold/0.1.2/bin");
    fs::create_dir_all(&cellar_d).unwrap();
    assert_eq!(
        kernel_cli::updater::resolve_homebrew_exec_bin(&cellar_d),
        cellar_d.join("chaosfold")
    );
    let opt_b = brew_res_tmp.path().join("opt/chaosfold/bin/chaosfold");
    fs::create_dir_all(opt_b.parent().unwrap()).unwrap();
    fs::write(&opt_b, "").unwrap();
    assert_eq!(
        kernel_cli::updater::resolve_homebrew_exec_bin(&cellar_d),
        opt_b
    );
    let direct_b = brew_res_tmp.path().join("bin/chaosfold");
    fs::create_dir_all(direct_b.parent().unwrap()).unwrap();
    fs::write(&direct_b, "").unwrap();
    assert_eq!(
        kernel_cli::updater::resolve_homebrew_exec_bin(&cellar_d),
        direct_b
    );

    let tok_home = short_tempdir();
    assert_eq!(
        resolve_release_token(None, &|_| None, tok_home.path()),
        None
    );
    fs::write(
        tok_home.path().join("credentials.toml"),
        "release_token = \"cred-pat\"\n",
    )
    .unwrap();
    assert_eq!(
        resolve_release_token(Some("   "), &|_| Some("   ".into()), tok_home.path()),
        Some("cred-pat".into())
    );
    assert_eq!(
        resolve_release_token(None, &|_| Some("env-pat".into()), tok_home.path()),
        Some("env-pat".into())
    );
    assert_eq!(
        resolve_release_token(Some("explicit-pat"), &|_| Some("env-pat".into()), tok_home.path()),
        Some("explicit-pat".into())
    );

    // Release repo resolution precedence: explicit -> env -> config.toml -> credentials.toml -> RELEASE_REPO
    let repo_home = short_tempdir();
    assert_eq!(
        resolve_release_repo(None, &|_| None, repo_home.path()),
        kernel_core::branding::RELEASE_REPO
    );
    assert_eq!(
        resolve_release_repo(Some("   "), &|_| Some("   ".into()), repo_home.path()),
        kernel_core::branding::RELEASE_REPO
    );
    fs::write(
        repo_home.path().join("credentials.toml"),
        "release_repo = \"org/cred-releases\"\n",
    )
    .unwrap();
    assert_eq!(
        resolve_release_repo(None, &|_| None, repo_home.path()),
        "org/cred-releases"
    );
    fs::write(
        repo_home.path().join("config.toml"),
        "release_repo = \"org/cfg-releases\"\n",
    )
    .unwrap();
    assert_eq!(
        resolve_release_repo(None, &|_| None, repo_home.path()),
        "org/cfg-releases"
    );
    assert_eq!(
        resolve_release_repo(None, &|_| Some("org/env-releases".into()), repo_home.path()),
        "org/env-releases"
    );
    assert_eq!(
        resolve_release_repo(Some("org/cli-releases"), &|_| Some("org/env-releases".into()), repo_home.path()),
        "org/cli-releases"
    );

    // Build valid & incomplete single-binary tar.gz fixtures
    let build_dir = short_tempdir();
    let valid_src = build_dir.path().join("valid_pkg");
    fs::create_dir_all(&valid_src).unwrap();
    let stub_bin = valid_src.join(kernel_core::branding::CLI_BIN);
    fs::write(
        &stub_bin,
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 'chaosfold 0.2.0 (abcdef1)'; exit 0; fi\necho '{\"ok\":true}'\nexit 0\n",
    )
    .unwrap();
    fs::set_permissions(&stub_bin, fs::Permissions::from_mode(0o755)).unwrap();
    let valid_tar = build_dir.path().join("valid.tar.gz");
    assert!(Command::new("tar")
        .args([
            "-czf",
            valid_tar.to_str().unwrap(),
            "-C",
            valid_src.to_str().unwrap(),
            kernel_core::branding::CLI_BIN,
        ])
        .status()
        .unwrap()
        .success());
    let valid_tar_bytes = fs::read(&valid_tar).unwrap();
    let valid_sha = sha256_hex(&valid_tar_bytes);

    // Slow chunked archive for tag v0.1.3 with matching --version output
    let slow_src = build_dir.path().join("slow_pkg");
    fs::create_dir_all(&slow_src).unwrap();
    let slow_bin = slow_src.join(kernel_core::branding::CLI_BIN);
    fs::write(
        &slow_bin,
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 'chaosfold 0.1.3 (slowdl)'; exit 0; fi\necho '{\"ok\":true}'\nexit 0\n",
    )
    .unwrap();
    fs::set_permissions(&slow_bin, fs::Permissions::from_mode(0o755)).unwrap();
    let slow_tar = build_dir.path().join("slow.tar.gz");
    assert!(Command::new("tar")
        .args([
            "-czf",
            slow_tar.to_str().unwrap(),
            "-C",
            slow_src.to_str().unwrap(),
            kernel_core::branding::CLI_BIN,
        ])
        .status()
        .unwrap()
        .success());
    let slow_tar_bytes = fs::read(&slow_tar).unwrap();
    let slow_sha = sha256_hex(&slow_tar_bytes);

    // Variant where new CLI binary passes --version smoke-test but exits 1 on `install`
    // (exercises refresh_installed_global_hosts non-zero branch & host_refresh_error surfacing)
    let fail_hook_src = build_dir.path().join("fail_hook_pkg");
    fs::create_dir_all(&fail_hook_src).unwrap();
    let fail_bin = fail_hook_src.join(kernel_core::branding::CLI_BIN);
    fs::write(
        &fail_bin,
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 'chaosfold 0.1.5 (failhk)'; exit 0; fi\necho 'host permission denied' >&2\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(&fail_bin, fs::Permissions::from_mode(0o755)).unwrap();
    let fail_hook_tar = build_dir.path().join("fail_hook.tar.gz");
    assert!(Command::new("tar")
        .args([
            "-czf",
            fail_hook_tar.to_str().unwrap(),
            "-C",
            fail_hook_src.to_str().unwrap(),
            kernel_core::branding::CLI_BIN,
        ])
        .status()
        .unwrap()
        .success());
    let fail_hook_bytes = fs::read(&fail_hook_tar).unwrap();
    let fail_hook_sha = sha256_hex(&fail_hook_bytes);

    // Archive missing required CLI binary
    let missing_bin_src = build_dir.path().join("missing_pkg");
    fs::create_dir_all(&missing_bin_src).unwrap();
    fs::write(missing_bin_src.join("README.txt"), "empty\n").unwrap();
    let missing_bin_tar = build_dir.path().join("missing.tar.gz");
    assert!(Command::new("tar")
        .args([
            "-czf",
            missing_bin_tar.to_str().unwrap(),
            "-C",
            missing_bin_src.to_str().unwrap(),
            "README.txt",
        ])
        .status()
        .unwrap()
        .success());
    let missing_bin_bytes = fs::read(&missing_bin_tar).unwrap();
    let missing_bin_sha = sha256_hex(&missing_bin_bytes);

    let corrupt_bytes = b"not-a-valid-gzip-stream".to_vec();
    let corrupt_sha = sha256_hex(&corrupt_bytes);

    // Spawn local HTTP release mock server
    let routes: Arc<Mutex<HashMap<String, (u16, Vec<u8>)>>> = Arc::new(Mutex::new(HashMap::new()));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{}", addr);
    let routes_srv = Arc::clone(&routes);
    let srv_handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let map = Arc::clone(&routes_srv);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let path = first_line.split_whitespace().nth(1).unwrap_or("/");
                let auth_ok = !path.starts_with("/api/")
                    || req.lines().any(|l| l.eq_ignore_ascii_case("authorization: bearer secret-pat"));
                let (code, body) = if !auth_ok {
                    (401u16, b"unauthorized".to_vec())
                } else {
                    map.lock()
                        .unwrap()
                        .get(path)
                        .cloned()
                        .unwrap_or((404u16, b"not found".to_vec()))
                };
                let status_text = if code == 200 { "OK" } else { "ERR" };
                let hdr = format!(
                    "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    code,
                    status_text,
                    body.len()
                );
                let _ = stream.write_all(hdr.as_bytes()).await;
                if path.contains("slow-") && body.len() > 16 {
                    let mid = body.len() / 2;
                    let _ = stream.write_all(&body[..mid]).await;
                    let _ = stream.flush().await;
                    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
                    let _ = stream.write_all(&body[mid..]).await;
                } else {
                    let _ = stream.write_all(&body).await;
                }
            });
        }
    });

    let asset_name = "chaosfold-aarch64-apple-darwin.tar.gz";
    let target_entry = json!({
        "asset": asset_name,
        "sha256": valid_sha,
        "size": valid_tar_bytes.len(),
    });
    let manifest_v2 = json!({
        "version": "0.2.0",
        "tag": "v0.2.0",
        "git_sha": "abcdef1",
        "built_at": "2026-01-26T12:00:00Z",
        "targets": {
            "aarch64-apple-darwin": target_entry,
            "x86_64-unknown-linux-gnu": target_entry,
            "aarch64-unknown-linux-gnu": target_entry,
        }
    });
    {
        let mut m = routes.lock().unwrap();
        m.insert(
            "/releases/latest/download/latest.json".into(),
            (200, serde_json::to_vec(&manifest_v2).unwrap()),
        );
        m.insert(
            format!("/releases/latest/download/{}", asset_name),
            (200, valid_tar_bytes.clone()),
        );
        // Specific tag v0.1.9 (corrupt archive) & v0.1.8 (missing binary) & v0.1.7 (bad sha) & v0.1.6 (no target) & v0.1.5 (fail hook)
        m.insert(
            "/releases/download/v0.1.9/latest.json".into(),
            (
                200,
                serde_json::to_vec(&json!({
                    "version": "0.1.9",
                    "tag": "v0.1.9",
                    "git_sha": "corrupt",
                    "targets": { "aarch64-apple-darwin": { "asset": "corrupt.tar.gz", "sha256": corrupt_sha } }
                }))
                .unwrap(),
            ),
        );
        m.insert("/releases/download/v0.1.9/corrupt.tar.gz".into(), (200, corrupt_bytes));
        m.insert(
            "/releases/download/v0.1.8/latest.json".into(),
            (
                200,
                serde_json::to_vec(&json!({
                    "version": "0.1.8",
                    "tag": "v0.1.8",
                    "git_sha": "missbin",
                    "targets": { "aarch64-apple-darwin": { "asset": "missing.tar.gz", "sha256": missing_bin_sha } }
                }))
                .unwrap(),
            ),
        );
        m.insert("/releases/download/v0.1.8/missing.tar.gz".into(), (200, missing_bin_bytes));
        m.insert(
            "/releases/download/v0.1.7/latest.json".into(),
            (
                200,
                serde_json::to_vec(&json!({
                    "version": "0.1.7",
                    "tag": "v0.1.7",
                    "git_sha": "badsha1",
                    "targets": { "aarch64-apple-darwin": { "asset": asset_name, "sha256": "0000" } }
                }))
                .unwrap(),
            ),
        );
        m.insert(format!("/releases/download/v0.1.7/{}", asset_name), (200, valid_tar_bytes.clone()));
        m.insert(
            "/releases/download/v0.1.6/latest.json".into(),
            (
                200,
                serde_json::to_vec(&json!({
                    "version": "0.1.6",
                    "tag": "v0.1.6",
                    "git_sha": "notgt",
                    "targets": {}
                }))
                .unwrap(),
            ),
        );
        m.insert(
            "/releases/download/v0.1.5/latest.json".into(),
            (
                200,
                serde_json::to_vec(&json!({
                    "version": "0.1.5",
                    "tag": "v0.1.5",
                    "git_sha": "failhk",
                    "targets": { "aarch64-apple-darwin": { "asset": "fail_hook.tar.gz", "sha256": fail_hook_sha } }
                }))
                .unwrap(),
            ),
        );
        m.insert("/releases/download/v0.1.5/fail_hook.tar.gz".into(), (200, fail_hook_bytes));
        // Tag v0.1.4: manifest succeeds but archive URL returns 404 (covers curl_download_to_file error path)
        m.insert(
            "/releases/download/v0.1.4/latest.json".into(),
            (
                200,
                serde_json::to_vec(&json!({
                    "version": "0.1.4",
                    "tag": "v0.1.4",
                    "git_sha": "missdl",
                    "targets": { "aarch64-apple-darwin": { "asset": "missing_dl.tar.gz", "sha256": valid_sha } }
                }))
                .unwrap(),
            ),
        );
        // Tag v0.1.3: slow chunked asset (covers curl_download_to_file in-flight progress tick)
        m.insert(
            "/releases/download/v0.1.3/latest.json".into(),
            (
                200,
                serde_json::to_vec(&json!({
                    "version": "0.1.3",
                    "tag": "v0.1.3",
                    "git_sha": "slowdl",
                    "targets": { "aarch64-apple-darwin": { "asset": "slow-archive.tar.gz", "sha256": slow_sha, "size": slow_tar_bytes.len() } }
                }))
                .unwrap(),
            ),
        );
        m.insert("/releases/download/v0.1.3/slow-archive.tar.gz".into(), (200, slow_tar_bytes));

        // Private GitHub API routes (latest + tags/v0.2.0 + tags/no-target + tags/missing-asset)
        let gh_rel = json!({
            "assets": [
                { "name": "latest.json", "url": format!("{}/api/assets/1", base_url), "size": 256 },
                { "name": asset_name, "url": format!("{}/api/assets/2", base_url), "size": valid_tar_bytes.len() }
            ]
        });
        let gh_rel_no_size = json!({
            "assets": [
                { "name": "latest.json", "url": format!("{}/api/assets/1", base_url) },
                { "name": asset_name, "url": format!("{}/api/assets/2", base_url) }
            ]
        });
        let internal_repo = kernel_core::branding::RELEASE_REPO;
        m.insert(
            format!("/api/repos/{}/releases/latest", internal_repo),
            (200, serde_json::to_vec(&gh_rel).unwrap()),
        );
        m.insert(
            format!("/api/repos/{}/releases/tags/v0.2.0", internal_repo),
            (200, serde_json::to_vec(&gh_rel_no_size).unwrap()),
        );
        m.insert(
            format!("/api/repos/{}/releases/tags/no-manifest", internal_repo),
            (200, serde_json::to_vec(&json!({ "assets": [] })).unwrap()),
        );
        m.insert(
            format!("/api/repos/{}/releases/tags/no-target", internal_repo),
            (
                200,
                serde_json::to_vec(&json!({
                    "assets": [{ "name": "latest.json", "url": format!("{}/api/assets/empty_tgt", base_url) }]
                }))
                .unwrap(),
            ),
        );
        m.insert(
            "/api/assets/1".into(),
            (200, serde_json::to_vec(&manifest_v2).unwrap()),
        );
        m.insert("/api/assets/2".into(), (200, valid_tar_bytes.clone()));
        m.insert(
            "/api/assets/empty_tgt".into(),
            (
                200,
                serde_json::to_vec(&json!({
                    "version": "0.2.0",
                    "tag": "v0.2.0",
                    "git_sha": "abcdef1",
                    "targets": {}
                }))
                .unwrap(),
            ),
        );
    }

    crate::cli_updater_install_flows::run_updater_install_flows(&base_url, &build_dir, &routes, &stub_bin, srv_handle).await;
}
