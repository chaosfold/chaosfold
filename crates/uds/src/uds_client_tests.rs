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
                    "/err-400" => ("400 Bad Request", r#"{"error":"invalid query"}"#.to_string()),
                    "/err-422-multi" => (
                        "422 Unprocessable Entity",
                        r#"{"error":"secret_detected","code":"SECRET_GUARD","findings":["token"]}"#
                            .to_string(),
                    ),
                    "/err-409" => (
                        "409 Conflict",
                        r#"{"error":"stale","current_revision":"r2"}"#.to_string(),
                    ),
                    "/err-500" => ("500 Internal Server Error", r#"{"_raw":"disk full"}"#.to_string()),
                    "/redir-302" => ("302 Found", r#"{"location":"/elsewhere"}"#.to_string()),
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
        .request_raw(Method::GET, "/healthz", None, None, None)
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
    let (tx_bound, rx_bound) = std::sync::mpsc::channel();
    let (tx_ready, rx_ready) = tokio::sync::oneshot::channel();
    let bg_bind = tokio::spawn(async move {
        let srv = spawn_mock_uds_server(sock_for_bg).await;
        let _ = tx_bound.send(());
        let _ = tx_ready.send(srv);
    });
    let unlocker = std::thread::spawn(move || {
        let _ = rx_bound.recv_timeout(Duration::from_secs(2));
        std::thread::sleep(Duration::from_millis(25));
        let _ = holder.unlock();
    });
    client
        .ensure_daemon_running_with_bin(
            Path::new("/usr/bin/true"),
            Duration::from_secs(3),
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
            Duration::from_secs(3),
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
            Duration::from_secs(3),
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
            Duration::from_secs(3),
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
    // Pre-warm the freshly created script once so macOS `syspolicyd` caches it before the bounded
    // poll timeout starts under heavy parallel `nextest` load.
    let dir_once = std::env::temp_dir().join(format!("cf-uds-once-{}", ulid::Ulid::new()));
    std::fs::create_dir_all(&dir_once).unwrap();
    let marker = dir_once.join("spawn-count.log");
    let fake_bin = dir_once.join("exit0-daemon.sh");
    std::fs::write(
        &fake_bin,
        format!(
            "#!/bin/sh\nif [ \"${{CF_TEST_WARMUP:-0}}\" = \"1\" ]; then exit 0; fi\necho x >> \"{}\"\nexit 0\n",
            marker.display()
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert!(Command::new(&fake_bin)
        .env("CF_TEST_WARMUP", "1")
        .status()
        .unwrap()
        .success());
    let off_lock2 = try_acquire_instance_lock(&dir_once).unwrap();
    let releaser_once = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(25)).await;
        drop(off_lock2);
    });
    let client_once = UdsClient::new(&dir_once);
    let err_once = client_once
        .ensure_daemon_running_with_bin(
            &fake_bin,
            Duration::from_millis(1000),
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

    // Request variations: JSON, empty body, plain text, headers + fail-closed request_ok()
    assert!(client.healthz().await);
    let (st, val) = client
        .request_raw(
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

    let ok_val = client
        .request_ok(Method::GET, "/healthz", None, None, None)
        .await
        .unwrap();
    assert_eq!(ok_val["ok"], true);
    let ok_empty = client
        .request_ok(Method::GET, "/empty", None, None, None)
        .await
        .unwrap();
    assert!(ok_empty.is_null());

    let err_400 = client
        .request_ok(Method::GET, "/err-400", None, None, None)
        .await
        .unwrap_err()
        .to_string();
    assert_eq!(err_400, "daemon returned HTTP 400: invalid query");

    let err_422 = client
        .request_ok(Method::GET, "/err-422-multi", None, None, None)
        .await
        .unwrap_err()
        .to_string();
    assert!(err_422.starts_with("daemon returned HTTP 422: "));
    assert!(err_422.contains("SECRET_GUARD"));
    assert!(err_422.contains("findings"));

    let err_409 = client
        .request_ok(Method::GET, "/err-409", None, None, None)
        .await
        .unwrap_err()
        .to_string();
    assert!(err_409.starts_with("daemon returned HTTP 409: "));
    assert!(err_409.contains("current_revision"));

    let err_500 = client
        .request_ok(Method::GET, "/err-500", None, None, None)
        .await
        .unwrap_err()
        .to_string();
    assert!(err_500.starts_with("daemon returned HTTP 500: "));
    assert!(err_500.contains("disk full"));

    let err_302 = client
        .request_ok(Method::GET, "/redir-302", None, None, None)
        .await
        .unwrap_err()
        .to_string();
    assert!(err_302.starts_with("daemon returned HTTP 302: "));

    let (st_empty, val_empty) = client
        .request_raw(Method::GET, "/empty", None, None, None)
        .await
        .unwrap();
    assert_eq!(st_empty, StatusCode::NO_CONTENT);
    assert!(val_empty.is_null());

    let (st_plain, val_plain) = client
        .request_raw(Method::GET, "/plain", None, None, None)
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
        .request_raw(Method::GET, "/healthz", None, Some("s1"), None)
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
        .request_raw(Method::GET, "/healthz", None, None, None)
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

#[tokio::test]
async fn running_daemon_matches_expected_fails_closed_without_restarting_stale_daemon() {
    let dir = std::env::temp_dir().join(format!("cf-uds-match-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let client = UdsClient::new(&dir);

    // Offline -> Ok(false) without spawning anything.
    assert!(!client
        .running_daemon_matches_expected("0.2.1", "newsha")
        .await
        .unwrap());

    // Running daemon on older release -> Err without sending shutdown or restarting.
    let srv = spawn_custom_healthz_uds_server(
        resolve_socket_path(&dir),
        r#"{"status":"ok","version":"0.2.0","git_sha":"oldsha","replica_id":"rep_old"}"#
            .to_string(),
        true,
        Some(dir.clone()),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(40)).await;
    let err = client
        .running_daemon_matches_expected("0.2.1", "newsha")
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("release 0.2.0 (oldsha)") && err.contains("restart the daemon explicitly"),
        "unexpected mismatch err: {err}"
    );
    // Matching release -> Ok(true), confirming the stale daemon was never killed.
    assert!(client
        .running_daemon_matches_expected("0.2.0", "oldsha")
        .await
        .unwrap());
    srv.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn w3_non_ascii_b64_context_headers_probe_and_lock_contention_respawn() {
    use std::sync::Mutex;

    let dir = std::env::temp_dir().join(format!("cf-uds-w3-{}", ulid::Ulid::new()));
    std::fs::create_dir_all(dir.join("run")).unwrap();
    let sock = resolve_socket_path(&dir);

    // 1. Offline probe_daemon_for_dispatch returns NotRunning
    let cjk_cwd = "/tmp/中文项目/demo-lab";
    let cjk_scope = "project:local/中文项目-12345678";
    let client = UdsClient::new(&dir).with_cwd(cjk_cwd).with_scope(cjk_scope);
    assert_eq!(
        client.probe_daemon_for_dispatch().await.unwrap(),
        DaemonDispatchState::NotRunning
    );

    // 2. Mock daemon WITHOUT b64_context_headers: /healthz stays context-free and succeeds,
    //    while non-ASCII API request fails closed (never silently dropping UTF-8 headers).
    let seen_headers: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let b64_supported = Arc::new(AtomicBool::new(false));
    let seen_srv = Arc::clone(&seen_headers);
    let b64_srv = Arc::clone(&b64_supported);
    let listener = UnixListener::bind(&sock).unwrap();
    let srv = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let seen_c = Arc::clone(&seen_srv);
            let b64_c = Arc::clone(&b64_srv);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let first = req.lines().next().unwrap_or("");
                let path = first.split_whitespace().nth(1).unwrap_or("/").to_string();
                seen_c.lock().unwrap().push((path.clone(), req));
                let body = if path == "/healthz" {
                    if b64_c.load(Ordering::Acquire) {
                        serde_json::json!({
                            "status": "ok",
                            "version": APP_VERSION,
                            "git_sha": BUILD_GIT_SHA,
                            "b64_context_headers": true,
                        })
                        .to_string()
                    } else {
                        serde_json::json!({
                            "status": "ok",
                            "version": APP_VERSION,
                            "git_sha": BUILD_GIT_SHA,
                        })
                        .to_string()
                    }
                } else {
                    r#"{"ok":true}"#.to_string()
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });

    // Context-free /healthz succeeds even with CJK cwd/scope and sends ZERO cwd/scope headers
    assert!(client.healthz().await);
    assert_eq!(
        client.probe_daemon_for_dispatch().await.unwrap(),
        DaemonDispatchState::Compatible
    );
    {
        let logs = seen_headers.lock().unwrap();
        let (_, health_req) = logs.last().unwrap();
        assert!(!health_req.to_ascii_lowercase().contains("x-kernel-cwd"));
        assert!(!health_req.to_ascii_lowercase().contains("x-kernel-scope"));
    }

    // Without b64_context_headers capability, non-ASCII request fails closed
    let unsupported_err = client
        .request_ok(Method::GET, "/api/v1/status", None, None, None)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        unsupported_err.contains("UTF-8 companion headers (X-Kernel-*-B64)"),
        "expected capability error, got: {unsupported_err}"
    );

    // Enable b64_context_headers -> non-ASCII request negotiates capability and sends X-Kernel-*-B64
    b64_supported.store(true, Ordering::Release);
    let ok_val = client
        .request_ok(Method::GET, "/api/v1/status", None, None, None)
        .await
        .unwrap();
    assert_eq!(ok_val["ok"], true);
    {
        let logs = seen_headers.lock().unwrap();
        let (path, status_req) = logs.last().unwrap();
        assert_eq!(path, "/api/v1/status");
        let lower = status_req.to_ascii_lowercase();
        assert!(lower.contains("x-kernel-cwd-b64:"));
        assert!(lower.contains("x-kernel-scope-b64:"));
        assert!(!lower.contains("\nx-kernel-cwd:"));
        assert!(!lower.contains("\nx-kernel-scope:"));
    }
    srv.abort();
    let _ = std::fs::remove_dir_all(&dir);

    // 3. S6_08: transient offline CLI writer holding daemon.instance.lock causes spawn #1 to exit
    //    non-zero under contention; once lock clears, wait_for_daemon_healthy respawns spawn #2!
    let dir_c = std::env::temp_dir().join(format!("cf-uds-contend-{}", ulid::Ulid::new()));
    std::fs::create_dir_all(dir_c.join("run")).unwrap();
    let count_file = dir_c.join("spawns.log");
    let fake_daemon = dir_c.join("contended-daemon.sh");
    let contended_ready = dir_c.join("contended.ready");
    let spawn1_exiting = dir_c.join("spawn1.exiting");
    std::fs::write(
        &fake_daemon,
        format!(
            "#!/bin/sh\nif [ \"${{CF_TEST_WARMUP:-0}}\" = \"1\" ]; then exit 0; fi\necho s >> \"{}\"\nif [ ! -f \"{}\" ]; then\n  i=0\n  while [ ! -f \"{}\" ] && [ \"$i\" -lt 400 ]; do\n    sleep 0.01\n    i=$((i + 1))\n  done\n  touch \"{}\"\n  exit 1\nfi\nexit 0\n",
            count_file.display(),
            contended_ready.display(),
            contended_ready.display(),
            spawn1_exiting.display(),
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake_daemon, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert!(Command::new(&fake_daemon)
        .env("CF_TEST_WARMUP", "1")
        .status()
        .unwrap()
        .success());

    let client_c = UdsClient::new(&dir_c);
    let dir_c_lock = dir_c.clone();
    let sock_c = resolve_socket_path(&dir_c);
    let count_watch = count_file.clone();
    let contended_ready_bg = contended_ready.clone();
    let spawn1_exiting_bg = spawn1_exiting.clone();
    let contender = tokio::spawn(async move {
        // Wait for spawn #1 to start, acquire instance lock, then release spawn #1 to exit under contention.
        for _ in 0..400 {
            if count_watch.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let lock = try_acquire_instance_lock(&dir_c_lock).unwrap();
        std::fs::write(&contended_ready_bg, b"1").unwrap();
        for _ in 0..400 {
            if spawn1_exiting_bg.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // Keep instance lock held long enough for the 15ms poll loop to observe spawn #1's exit under contention.
        tokio::time::sleep(Duration::from_millis(200)).await;
        drop(lock);
        // Once spawn #2 starts, bring up mock UDS healthz server.
        for _ in 0..400 {
            let n = std::fs::read_to_string(&count_watch)
                .unwrap_or_default()
                .lines()
                .count();
            if n >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        spawn_mock_uds_server(sock_c).await
    });

    client_c
        .ensure_daemon_running_with_bin(
            &fake_daemon,
            Duration::from_secs(5),
            Duration::from_millis(15),
        )
        .await
        .unwrap();
    let mock_srv = contender.await.unwrap();
    mock_srv.abort();
    let spawns = std::fs::read_to_string(&count_file)
        .unwrap_or_default()
        .lines()
        .count();
    assert!(
        spawns >= 2,
        "S6_08: expected bounded respawn after lock contention exit, got {spawns} spawns"
    );
    let _ = std::fs::remove_dir_all(&dir_c);
}

#[tokio::test(flavor = "current_thread")]
async fn ensure_daemon_running_does_not_deadlock_single_thread_runtime_on_daemon_lock() {
    let dir = std::env::temp_dir().join(format!("cf-uds-1t-lock-{}", ulid::Ulid::new()));
    std::fs::create_dir_all(dir.join("run")).unwrap();
    let sock = resolve_socket_path(&dir);
    let client_a = UdsClient::new(&dir);
    let client_b = UdsClient::new(&dir);

    // 1. Bounded lock-contention timeout: while another owner holds `daemon.lock`,
    //    `ensure_daemon_running_with_bin` yields without blocking the single-thread executor
    //    and fails closed with a startup-lock timeout error at `total_timeout`.
    let held = lock_daemon_startup(&dir).unwrap();
    let err = client_a
        .ensure_daemon_running_with_bin(
            Path::new("/nonexistent/must-not-spawn"),
            Duration::from_millis(60),
            Duration::from_millis(10),
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("timed out waiting for daemon startup lock"),
        "expected startup-lock timeout error, got: {err}"
    );
    drop(held);

    // 2. Concurrent `ensure_daemon_running_with_bin` futures on a `current_thread` Tokio runtime:
    //    one task holds `daemon.lock` across `.await` while starting the mock UDS server, and the
    //    peer task on the EXACT SAME thread contends on `daemon.lock`, yields cooperatively, and
    //    succeeds cleanly once the lock is dropped (zero single-thread deadlock).
    let dir_holder = dir.clone();
    let sock_holder = sock.clone();
    let (tx_locked, rx_locked) = tokio::sync::oneshot::channel();
    let holder_task = tokio::spawn(async move {
        let lock = lock_daemon_startup_async(
            &dir_holder,
            std::time::Instant::now() + Duration::from_secs(2),
            Duration::from_millis(5),
        )
        .await
        .unwrap();
        let _ = tx_locked.send(());
        tokio::time::sleep(Duration::from_millis(45)).await;
        let srv = spawn_mock_uds_server(sock_holder).await;
        drop(lock);
        srv
    });

    rx_locked.await.unwrap();
    tokio::time::timeout(
        Duration::from_secs(5),
        client_b.ensure_daemon_running_with_bin(
            Path::new("/nonexistent/must-not-spawn"),
            Duration::from_secs(3),
            Duration::from_millis(10),
        ),
    )
    .await
    .expect("single-thread Tokio runtime must not deadlock waiting on daemon.lock")
    .expect("peer ensure_daemon_running must observe healthy daemon after lock release");

    let srv = holder_task.await.unwrap();
    srv.abort();

    // 3. Expired deadline before spawn: even if the startup lock is free immediately,
    //    `ensure_daemon_running_with_bin` with `Duration::ZERO` must fail closed without spawning.
    let zero_dir = std::env::temp_dir().join(format!("cf-uds-zero-budget-{}", ulid::Ulid::new()));
    std::fs::create_dir_all(zero_dir.join("run")).unwrap();
    let zero_client = UdsClient::new(&zero_dir);
    let zero_err = zero_client
        .ensure_daemon_running_with_bin(
            Path::new("/nonexistent/must-not-spawn"),
            Duration::ZERO,
            Duration::from_millis(5),
        )
        .await
        .unwrap_err();
    assert!(
        zero_err.to_string().contains("timed out"),
        "zero-budget ensure_daemon_running must fail closed before spawn, got: {zero_err}"
    );

    // 4. Stalled healthz socket must NOT exceed `total_timeout` via an unbudgeted 1500ms pre-deadline probe.
    let stall_dir = std::env::temp_dir().join(format!("cf-uds-stall-budget-{}", ulid::Ulid::new()));
    let stall_run = stall_dir.join("run");
    std::fs::create_dir_all(&stall_run).unwrap();
    let stall_sock = resolve_socket_path(&stall_dir);
    let stall_listener = tokio::net::UnixListener::bind(&stall_sock).unwrap();
    let stall_srv = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = stall_listener.accept().await {
            held.push(stream);
        }
    });
    let stall_client = UdsClient::new(&stall_dir);
    let started = std::time::Instant::now();
    let stall_err = stall_client
        .ensure_daemon_running_with_bin(
            Path::new("/nonexistent/must-not-spawn"),
            Duration::from_millis(250),
            Duration::from_millis(10),
        )
        .await
        .unwrap_err();
    let elapsed = started.elapsed();
    stall_srv.abort();
    assert!(
        stall_err.to_string().contains("timed out"),
        "stalled healthz within short budget must time out, got: {stall_err}"
    );
    assert!(
        elapsed < Duration::from_millis(1200),
        "ensure_daemon_running exceeded 250ms total_timeout (took {:?})",
        elapsed
    );

    let _ = std::fs::remove_dir_all(&stall_dir);
    let _ = std::fs::remove_dir_all(&zero_dir);
    let _ = std::fs::remove_dir_all(&dir);
}
