use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixListener;

pub(crate) async fn spawn_mock_uds_server(sock_path: PathBuf) -> tokio::task::JoinHandle<()> {
    let _ = std::fs::remove_file(&sock_path);
    std::fs::create_dir_all(sock_path.parent().unwrap()).unwrap();
    let listener = UnixListener::bind(&sock_path).unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let parts: Vec<&str> = first_line.split_whitespace().collect();
                let path = parts.get(1).copied().unwrap_or("/");
                let (status, body) = match path {
                    "/healthz" => ("200 OK", r#"{"ok":true}"#.to_string()),
                    "/empty" => ("204 No Content", String::new()),
                    "/plain" => ("200 OK", "plain-text-response".to_string()),
                    _ => (
                        "200 OK",
                        serde_json::json!({ "ok": true, "path": path }).to_string(),
                    ),
                };
                let resp = format!(
                    "HTTP/1.1 {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    status,
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn uds_client_requests_and_daemon_lifecycle() {
    let dir = std::env::temp_dir().join(format!("cf-uds-{}", ulid::Ulid::new()));
    std::fs::create_dir_all(dir.join("run")).unwrap();
    let client = UdsClient::new(&dir);
    assert_eq!(client.home(), dir.as_path());
    assert!(!client.healthz().await);

    // Missing socket fails connect
    assert!(client
        .request(Method::GET, "/healthz", None, None, None)
        .await
        .is_err());

    // resolve_daemon_start_timeout clamping and defaults
    assert_eq!(
        resolve_daemon_start_timeout(None),
        Duration::from_millis(DEFAULT_DAEMON_START_TIMEOUT_MS)
    );
    assert_eq!(
        resolve_daemon_start_timeout(Some("not-a-number")),
        Duration::from_millis(DEFAULT_DAEMON_START_TIMEOUT_MS)
    );
    assert_eq!(
        resolve_daemon_start_timeout(Some("200")),
        Duration::from_millis(MIN_DAEMON_START_TIMEOUT_MS)
    );
    assert_eq!(
        resolve_daemon_start_timeout(Some("45000")),
        Duration::from_millis(45_000)
    );
    assert_eq!(
        resolve_daemon_start_timeout(Some("9999999")),
        Duration::from_millis(MAX_DAEMON_START_TIMEOUT_MS)
    );

    // Spawn missing binary fails cleanly
    assert!(client
        .ensure_daemon_running_with_bin(
            Path::new("/nonexistent/cf-daemon-bin"),
            Duration::from_millis(20),
            Duration::from_millis(5),
        )
        .await
        .is_err());

    // Spawn binary that crashes with non-zero status fails fast with premature-exit error
    let crash_err = client
        .ensure_daemon_running_with_bin(
            Path::new("/usr/bin/false"),
            Duration::from_secs(10),
            Duration::from_millis(10),
        )
        .await
        .unwrap_err();
    assert!(crash_err.to_string().contains("exited with"));

    // Spawn binary that stays alive while initializing (simulating slow schema rebuild) keeps polling until deadline
    let slow_script = dir.join("slow-daemon.sh");
    std::fs::write(&slow_script, "#!/bin/sh\nsleep 0.25\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&slow_script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let slow_err = client
        .ensure_daemon_running_with_bin(
            &slow_script,
            Duration::from_millis(40),
            Duration::from_millis(10),
        )
        .await
        .unwrap_err();
    assert!(slow_err.to_string().contains("timed out waiting for daemon"));

    // Spawn binary that exits 0 without binding times out cleanly after deadline
    let timeout_err = client
        .ensure_daemon_running_with_bin(
            Path::new("/usr/bin/true"),
            Duration::from_millis(30),
            Duration::from_millis(5),
        )
        .await
        .unwrap_err();
    assert!(timeout_err.to_string().contains("timed out waiting for daemon"));

    // Double-checked locking branch: hold lock on a separate OS thread while starting server,
    // then release lock so ensure_daemon_running_with_bin sees healthy after flock.
    let lock_path = dir.join("run").join("daemon.lock");
    let holder = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&lock_path)
        .unwrap();
    holder.lock_exclusive().unwrap();

    let sock = resolve_socket_path(&dir);
    let _ = std::fs::remove_file(&sock);

    let sock_for_bg = sock.clone();
    let (tx_ready, rx_ready) = tokio::sync::oneshot::channel();
    let bg_bind = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        let srv = spawn_mock_uds_server(sock_for_bg).await;
        let _ = tx_ready.send(srv);
    });
    let unlocker = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(80));
        let _ = holder.unlock();
    });
    client
        .ensure_daemon_running_with_bin(
            Path::new("/usr/bin/true"),
            Duration::from_millis(200),
            Duration::from_millis(5),
        )
        .await
        .unwrap();
    unlocker.join().unwrap();
    let _ = bg_bind.await;
    let server = rx_ready.await.unwrap();

    // Fast-path already healthy
    client.ensure_daemon_running().await.unwrap();

    // Spawn + poll succeeds when unlocked daemon.instance.lock exists on disk
    let dir2 = std::env::temp_dir().join(format!("cf-uds-poll-{}", ulid::Ulid::new()));
    std::fs::create_dir_all(dir2.join("run")).unwrap();
    std::fs::write(dir2.join("run").join("daemon.instance.lock"), "").unwrap();
    let client2 = UdsClient::new(&dir2);
    let sock2 = resolve_socket_path(&dir2);
    let starter = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        spawn_mock_uds_server(sock2).await
    });
    client2
        .ensure_daemon_running_with_bin(
            Path::new("/usr/bin/true"),
            Duration::from_millis(500),
            Duration::from_millis(15),
        )
        .await
        .unwrap();
    let server2 = starter.await.unwrap();
    server2.abort();
    let _ = std::fs::remove_dir_all(&dir2);

    // Boot-race guard: when `daemon.instance.lock` is ALREADY held by a booting daemon,
    // `ensure_daemon_running_with_bin` MUST NOT spawn a second binary and instead wait for healthz!
    let dir3 = std::env::temp_dir().join(format!("cf-uds-instlock-{}", ulid::Ulid::new()));
    std::fs::create_dir_all(dir3.join("run")).unwrap();
    let inst_lock_file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(dir3.join("run").join("daemon.instance.lock"))
        .unwrap();
    inst_lock_file.lock_exclusive().unwrap();
    let client3 = UdsClient::new(&dir3);
    let sock3 = resolve_socket_path(&dir3);
    let starter3 = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        spawn_mock_uds_server(sock3).await
    });
    client3
        .ensure_daemon_running_with_bin(
            Path::new("/nonexistent/must-not-be-spawned"),
            Duration::from_millis(500),
            Duration::from_millis(15),
        )
        .await
        .unwrap();
    let server3 = starter3.await.unwrap();
    server3.abort();
    let _ = inst_lock_file.unlock();
    let _ = std::fs::remove_dir_all(&dir3);

    // Offline-writer release guard: when a transient offline CLI holds
    // `daemon.instance.lock` initially and releases it WITHOUT starting a daemon,
    // `ensure_daemon_running_with_bin` MUST reconsider spawning once the lock clears instead
    // of polling until timeout!
    let dir_off = std::env::temp_dir().join(format!("cf-uds-offlock-{}", ulid::Ulid::new()));
    let off_lock = try_acquire_instance_lock(&dir_off).unwrap();
    let releaser_off = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        drop(off_lock);
    });
    let client_off = UdsClient::new(&dir_off);
    let err_off = client_off
        .ensure_daemon_running_with_bin(
            Path::new("/nonexistent/spawn-after-offline-release"),
            Duration::from_millis(500),
            Duration::from_millis(15),
        )
        .await
        .unwrap_err();
    releaser_off.await.unwrap();
    assert!(
        err_off
            .to_string()
            .contains("failed to spawn daemon binary"),
        "expected spawn attempt once offline writer released instance lock, got: {err_off}"
    );
    let _ = std::fs::remove_dir_all(&dir_off);

    // Single-spawn invariant: a deferred spawn that exits 0 without binding
    // a socket MUST be invoked strictly once (never fork-bombing across remaining poll ticks).
    let dir_once = std::env::temp_dir().join(format!("cf-uds-once-{}", ulid::Ulid::new()));
    std::fs::create_dir_all(&dir_once).unwrap();
    let marker = dir_once.join("spawn-count.log");
    let fake_bin = dir_once.join("exit0-daemon.sh");
    std::fs::write(
        &fake_bin,
        format!("#!/bin/sh\necho x >> \"{}\"\nexit 0\n", marker.display()),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let off_lock2 = try_acquire_instance_lock(&dir_once).unwrap();
    let releaser_once = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(25)).await;
        drop(off_lock2);
    });
    let client_once = UdsClient::new(&dir_once);
    let err_once = client_once
        .ensure_daemon_running_with_bin(
            &fake_bin,
            Duration::from_millis(2500),
            Duration::from_millis(15),
        )
        .await
        .unwrap_err();
    releaser_once.await.unwrap();
    assert!(err_once.to_string().contains("timed out"));
    let count = std::fs::read_to_string(&marker)
        .unwrap_or_default()
        .lines()
        .count();
    assert_eq!(count, 1, "deferred spawn must run strictly once, got {count}");
    let _ = std::fs::remove_dir_all(&dir_once);

    // `is_daemon_running` & `healthz_with_retry`:
    // 1) Unlocked home -> `is_daemon_running` is false and `healthz_with_retry` returns false without retrying
    let dir_retry = std::env::temp_dir().join(format!("cf-uds-hretry-{}", ulid::Ulid::new()));
    std::fs::create_dir_all(dir_retry.join("run")).unwrap();
    let retry_client = UdsClient::new(&dir_retry);
    assert!(!is_daemon_running(&dir_retry));
    assert!(!retry_client.healthz_with_retry(20, 2, 10).await);

    // 2) Held `daemon.instance.lock` + UDS stays down -> exhausts retries and returns false
    let retry_lock = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(dir_retry.join("run").join("daemon.instance.lock"))
        .unwrap();
    retry_lock.lock_exclusive().unwrap();
    assert!(is_daemon_running(&dir_retry));
    assert!(!retry_client.healthz_with_retry(15, 2, 10).await);

    // 3) Held `daemon.instance.lock` + UDS comes online during retry -> returns true
    let retry_sock = resolve_socket_path(&dir_retry);
    let retry_starter = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(15)).await;
        spawn_mock_uds_server(retry_sock).await
    });
    assert!(retry_client.healthz_with_retry(50, 5, 10).await);
    let retry_srv = retry_starter.await.unwrap();
    retry_srv.abort();
    let _ = retry_lock.unlock();
    let _ = std::fs::remove_dir_all(&dir_retry);

    // Request variations: JSON, empty body, plain text, headers
    assert!(client.healthz().await);
    let (st, val) = client
        .request(
            Method::POST,
            "/api/v1/echo",
            Some(serde_json::json!({"a":1})),
            Some("ses_1"),
            Some("rev_1"),
        )
        .await
        .unwrap();
    assert_eq!(st, StatusCode::OK);
    assert_eq!(val["ok"], true);

    let (st_empty, val_empty) = client
        .request(Method::GET, "/empty", None, None, None)
        .await
        .unwrap();
    assert_eq!(st_empty, StatusCode::NO_CONTENT);
    assert!(val_empty.is_null());

    let (st_plain, val_plain) = client
        .request(Method::GET, "/plain", None, None, None)
        .await
        .unwrap();
    assert_eq!(st_plain, StatusCode::OK);
    assert_eq!(val_plain, Value::String("plain-text-response".to_string()));

    // resolve_daemon_binary_from: direct CLI exe, sibling CLI exe, missing sibling, and None fallback
    let fake_bin = dir.join(CLI_BIN);
    std::fs::write(&fake_bin, "bin").unwrap();
    assert_eq!(resolve_daemon_binary_from(Some(&fake_bin)), fake_bin);
    let sibling_caller = dir.join("other-helper");
    assert_eq!(resolve_daemon_binary_from(Some(&sibling_caller)), fake_bin);
    let empty_dir = dir.join("empty-bin-dir");
    std::fs::create_dir_all(&empty_dir).unwrap();
    assert_eq!(
        resolve_daemon_binary_from(Some(&empty_dir.join("other-helper"))),
        PathBuf::from(CLI_BIN)
    );
    assert_eq!(resolve_daemon_binary_from(None), PathBuf::from(CLI_BIN));

    // with_scope + with_cwd + with_space headers + daemon log rotation and read-only failure fallback
    let scoped_client = UdsClient::new(&dir)
        .with_scope("project:demo")
        .with_scope("  ")
        .with_cwd("/tmp/demo-ws")
        .with_cwd("  ")
        .with_space("corp")
        .with_space("  ");
    let (st_sc, _) = scoped_client
        .request(Method::GET, "/healthz", None, Some("s1"), None)
        .await
        .unwrap();
    assert_eq!(st_sc, StatusCode::OK);

    let log_dir = dir.join("logs");
    std::fs::create_dir_all(&log_dir).unwrap();
    let big_log = log_dir.join(format!("{}.log", DAEMON_LOG_NAME));
    std::fs::write(&big_log, vec![b'x'; (MAX_DAEMON_LOG_BYTES + 16) as usize]).unwrap();
    assert!(open_daemon_log_files(&dir).is_some());
    assert!(log_dir.join(format!("{}.log.1", DAEMON_LOG_NAME)).exists());

    // When <home>/logs is a regular file, open_daemon_log_files returns None gracefully
    let bad_home = dir.join("bad-log-home");
    std::fs::create_dir_all(&bad_home).unwrap();
    std::fs::write(bad_home.join("logs"), "not-a-dir").unwrap();
    assert!(open_daemon_log_files(&bad_home).is_none());
    let bad_client = UdsClient::new(&bad_home);
    assert!(bad_client
        .ensure_daemon_running_with_bin(
            Path::new("/usr/bin/true"),
            Duration::from_millis(20),
            Duration::from_millis(5),
        )
        .await
        .is_err());

    server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn try_acquire_instance_lock_enforces_exclusive_ownership_until_dropped() {
    let dir = std::env::temp_dir().join(format!("cf-uds-lock-{}", ulid::Ulid::new()));
    let guard = try_acquire_instance_lock(&dir).unwrap();
    assert!(is_daemon_running(&dir));
    assert!(try_acquire_instance_lock(&dir).is_err());
    drop(guard);
    assert!(!is_daemon_running(&dir));
    let guard2 = try_acquire_instance_lock(&dir).unwrap();
    drop(guard2);

    // Transient shared lock (as held briefly by a concurrent `is_daemon_running` probe)
    // is absorbed by bounded retry without falsely aborting acquisition.
    let probe_path = dir.join("run").join("daemon.instance.lock");
    let shared_probe = std::fs::OpenOptions::new().read(true).open(&probe_path).unwrap();
    fs2::FileExt::try_lock_shared(&shared_probe).unwrap();
    // Directly assert shared-probe coexistence (reverts to `try_lock_exclusive` fail here).
    assert!(!is_daemon_running(&dir));
    let releaser = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(25));
        let _ = fs2::FileExt::unlock(&shared_probe);
    });
    let guard3 = try_acquire_instance_lock(&dir).expect("transient shared probe must not fail lock");
    drop(guard3);
    releaser.join().unwrap();

    let _ = std::fs::remove_dir_all(&dir);
}

async fn spawn_custom_healthz_uds_server(
    sock_path: PathBuf,
    healthz_body: String,
    allow_shutdown: bool,
    instance_lock_home: Option<PathBuf>,
) -> tokio::task::JoinHandle<()> {
    let _ = std::fs::remove_file(&sock_path);
    std::fs::create_dir_all(sock_path.parent().unwrap()).unwrap();
    let listener = UnixListener::bind(&sock_path).unwrap();
    let held_lock = instance_lock_home.map(|h| try_acquire_instance_lock(&h).unwrap());
    tokio::spawn(async move {
        let _lock = held_lock;
        let (tx, mut rx) = tokio::sync::watch::channel(false);
        loop {
            tokio::select! {
                _ = rx.changed() => {
                    if *rx.borrow() {
                        break;
                    }
                }
                accept_res = listener.accept() => {
                    let Ok((mut stream, _)) = accept_res else {
                        break;
                    };
                    let body = healthz_body.clone();
                    let tx_req = tx.clone();
                    tokio::spawn(async move {
                        let mut buf = vec![0u8; 4096];
                        let n = stream.read(&mut buf).await.unwrap_or(0);
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let first_line = req.lines().next().unwrap_or("");
                        let (status, resp_body) = if first_line.starts_with("POST /api/v1/admin/shutdown ") {
                            if allow_shutdown {
                                let _ = tx_req.send(true);
                                ("200 OK", r#"{"ok":true,"shutting_down":true}"#.to_string())
                            } else {
                                ("404 Not Found", r#"{"error":"unsupported"}"#.to_string())
                            }
                        } else {
                            ("200 OK", body)
                        };
                        let resp = format!(
                            "HTTP/1.1 {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            status,
                            resp_body.len(),
                            resp_body
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                        let _ = stream.shutdown().await;
                    });
                }
            }
        }
        let _ = std::fs::remove_file(&sock_path);
    })
}

#[test]
fn is_daemon_version_stale_truth_table_and_pid_guards() {
    use serde_json::json;

    // Matching version & SHA -> not stale
    assert!(!is_daemon_version_stale(
        &json!({"status": "ok", "version": "0.1.2", "git_sha": "abc1234", "replica_id": "rep_1"}),
        "0.1.2",
        "abc1234"
    ));
    // Matching version, mismatched SHA -> stale
    assert!(is_daemon_version_stale(
        &json!({"status": "ok", "version": "0.1.2", "git_sha": "old0000", "replica_id": "rep_1"}),
        "0.1.2",
        "abc1234"
    ));
    // Matching version, omitted SHA or empty expected SHA -> not stale
    assert!(!is_daemon_version_stale(
        &json!({"status": "ok", "version": "0.1.2", "replica_id": "rep_1"}),
        "0.1.2",
        "abc1234"
    ));
    assert!(!is_daemon_version_stale(
        &json!({"status": "ok", "version": "0.1.2", "git_sha": "abc1234", "replica_id": "rep_1"}),
        "0.1.2",
        ""
    ));
    // Mismatched version -> stale
    assert!(is_daemon_version_stale(
        &json!({"status": "ok", "version": "0.1.1", "git_sha": "abc1234", "replica_id": "rep_1"}),
        "0.1.2",
        "abc1234"
    ));
    // Pre-0.1.2 real daemon (replica_id present, no version) -> stale
    assert!(is_daemon_version_stale(
        &json!({"status": "ok", "app": "Chaosfold", "replica_id": "rep_legacy"}),
        "0.1.2",
        "abc1234"
    ));
    // Lightweight mock server (no version, no replica_id) -> never stale
    assert!(!is_daemon_version_stale(&json!({"ok": true}), "0.1.2", "abc1234"));

    // stop_running_daemon refuses missing socket and NEVER kills an unrelated process via stale daemon.pid!
    let dir = std::env::temp_dir().join(format!("cf-uds-stop-{}", ulid::Ulid::new()));
    std::fs::create_dir_all(dir.join("run")).unwrap();
    assert!(!stop_running_daemon(&dir));
    let mut unrelated = Command::new("sleep").arg("30").spawn().unwrap();
    let pid_file = dir.join("run/daemon.pid");
    std::fs::write(&pid_file, format!("{}\n", unrelated.id())).unwrap();
    assert!(
        !stop_running_daemon(&dir),
        "stale daemon.pid without live UDS socket must never report stopped"
    );
    assert!(
        unrelated.try_wait().unwrap().is_none(),
        "P1-06: unrelated process referenced by stale daemon.pid MUST NOT receive SIGTERM"
    );
    let _ = unrelated.kill();
    let _ = unrelated.wait();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ensure_daemon_running_uses_uds_shutdown_verifies_lock_and_rejects_stale_replacement() {
    let dir = std::env::temp_dir().join(format!("cf-uds-drift-{}", ulid::Ulid::new()));
    std::fs::create_dir_all(dir.join("run")).unwrap();
    let sock = resolve_socket_path(&dir);
    let client = UdsClient::new(&dir);

    let old_body = r#"{"status":"ok","app":"Chaosfold","version":"0.1.1","git_sha":"oldsha","replica_id":"rep_1"}"#.to_string();
    let new_body = r#"{"status":"ok","app":"Chaosfold","version":"0.1.2","git_sha":"newsha","replica_id":"rep_1"}"#.to_string();

    // 1. Stale daemon that rejects /api/v1/admin/shutdown MUST return Err (never false Ok!)
    let stubborn_srv =
        spawn_custom_healthz_uds_server(sock.clone(), old_body.clone(), false, Some(dir.clone()))
            .await;
    let err = client
        .ensure_daemon_running_with_expected(
            Path::new("/nonexistent/must-not-spawn"),
            Duration::from_millis(400),
            Duration::from_millis(10),
            "0.1.2",
            "newsha",
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("failed to stop stale daemon"),
        "expected explicit shutdown failure, got: {err}"
    );
    stubborn_srv.abort();
    let _ = stubborn_srv.await;
    let _ = std::fs::remove_file(&sock);

    // 2. Stale daemon accepting UDS shutdown releases daemon.instance.lock cleanly, spawns
    //    new binary, and waits until replacement reports matching version & git_sha!
    let old_srv =
        spawn_custom_healthz_uds_server(sock.clone(), old_body.clone(), true, Some(dir.clone()))
            .await;
    assert!(is_daemon_running(&dir), "old mock daemon must hold instance lock");

    let spawned_marker = dir.join("new-daemon-spawned");
    let new_daemon_script = dir.join("new-daemon.sh");
    std::fs::write(
        &new_daemon_script,
        format!("#!/bin/sh\ntouch \"{}\"\nexit 0\n", spawned_marker.display()),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&new_daemon_script, std::fs::Permissions::from_mode(0o755))
            .unwrap();
    }

    let sock_watch = sock.clone();
    let marker_watch = spawned_marker.clone();
    let new_body_bg = new_body.clone();
    let dir_bg = dir.clone();
    let upgrade_task = tokio::spawn(async move {
        for _ in 0..500 {
            if marker_watch.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(marker_watch.exists(), "new daemon script was never spawned");
        spawn_custom_healthz_uds_server(sock_watch, new_body_bg, true, Some(dir_bg)).await
    });

    client
        .ensure_daemon_running_with_expected(
            &new_daemon_script,
            Duration::from_secs(5),
            Duration::from_millis(15),
            "0.1.2",
            "newsha",
        )
        .await
        .unwrap();

    old_srv.await.unwrap();
    let new_srv = upgrade_task.await.unwrap();

    // 3. Verify upgraded daemon answers expected version and fast-path skips restart
    let (st, val) = client
        .request(Method::GET, "/healthz", None, None, None)
        .await
        .unwrap();
    assert_eq!(st, StatusCode::OK);
    assert_eq!(val["version"], "0.1.2");
    assert_eq!(val["git_sha"], "newsha");
    client
        .ensure_daemon_running_with_expected(
            Path::new("/nonexistent/must-not-spawn"),
            Duration::from_millis(200),
            Duration::from_millis(10),
            "0.1.2",
            "newsha",
        )
        .await
        .unwrap();

    // Cleanly stop upgraded mock daemon via UDS shutdown and verify lock release!
    let dir_stop = dir.clone();
    let stopped = tokio::task::spawn_blocking(move || stop_running_daemon(&dir_stop))
        .await
        .unwrap();
    assert!(stopped, "stop_running_daemon must verify clean UDS shutdown + lock release");
    assert!(!is_daemon_running(&dir));
    new_srv.await.unwrap();

    // 4. Held instance lock without reachable UDS shutdown socket returns Err (never false Ok!)
    let _dangling_lock = try_acquire_instance_lock(&dir).unwrap();
    assert!(stop_running_daemon_with_timeout(&dir, Duration::from_millis(100)).is_err());
    drop(_dangling_lock);

    // 5. P1-06: `is_uds_healthz_matching_identity` requires POSITIVE equality for both version and git_sha;
    //    empty JSON, `{"ok":true}`, missing `git_sha`, and mismatched `git_sha` MUST all return false!
    for (body, expected_ok) in [
        ("{}", false),
        ("{\"ok\":true}", false),
        ("{\"version\":\"0.1.2\"}", false),
        ("{\"version\":\"0.1.2\",\"git_sha\":\"wrongsha\"}", false),
        ("{\"version\":\"0.1.2\",\"git_sha\":\"newsha\"}", true),
    ] {
        let probe_sock = resolve_socket_path(&dir);
        let _ = std::fs::remove_file(&probe_sock);
        let listener = tokio::net::UnixListener::bind(&probe_sock).unwrap();
        let body_owned = body.to_string();
        let srv = tokio::spawn(async move {
            if let Ok((mut s, _)) = listener.accept().await {
                let mut buf = [0u8; 512];
                let _ = s.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body_owned.len(),
                    body_owned
                );
                let _ = s.write_all(resp.as_bytes()).await;
            }
        });
        let probe_path = probe_sock.clone();
        let matched = tokio::task::spawn_blocking(move || {
            is_uds_healthz_matching_identity(&probe_path, "0.1.2", "newsha")
        })
        .await
        .unwrap();
        let _ = srv.await;
        let _ = std::fs::remove_file(&probe_sock);
        assert_eq!(
            matched, expected_ok,
            "P1-06: healthz body {body} matching expected identity must be {expected_ok}"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}
