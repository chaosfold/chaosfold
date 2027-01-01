use kernel_daemon::{run_daemon, run_daemon_with_shutdown};
use kernel_uds::UdsClient;
use std::fs;
use std::net::TcpListener as StdTcpListener;
use std::time::Duration;
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::oneshot;

fn allocate_free_port() -> u16 {
    let listener = StdTcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

async fn raw_http_get(port: u16, path: &str, headers: &[(&str, &str)]) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut req = format!(
        "GET {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n",
        path, port
    );
    for (k, v) in headers {
        req.push_str(&format!("{}: {}\r\n", k, v));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.unwrap();
    String::from_utf8_lossy(&buf).to_string()
}

#[tokio::test]
async fn daemon_run_uds_tcp_bind_conflict_disabled_and_clean_shutdown() {
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_test_writer()
        .try_init();

    // 1. Cover run_daemon() wrapper fast-error path (home is a regular file)
    let tmp_file_dir = tempdir().unwrap();
    let bad_home = tmp_file_dir.path().join("not-a-dir");
    fs::write(&bad_home, "file").unwrap();
    assert!(run_daemon(&bad_home, Some(0)).await.is_err());

    // 1b. Cover instance_lock open(?), AppState::new_with_ui(?), pid_path write(?), and UnixListener::bind(?) errors
    {
        let err_dir = tempdir().unwrap();
        let run_dir = err_dir.path().join("run");
        fs::create_dir_all(&run_dir).unwrap();
        fs::create_dir(run_dir.join("daemon.instance.lock")).unwrap();
        assert!(
            run_daemon_with_shutdown(err_dir.path(), Some(0), None, async {}).await.is_err()
        );
        fs::remove_dir(run_dir.join("daemon.instance.lock")).unwrap();

        fs::create_dir(run_dir.join("auth.token")).unwrap();
        assert!(
            run_daemon_with_shutdown(err_dir.path(), Some(0), None, async {}).await.is_err()
        );
        fs::remove_dir(run_dir.join("auth.token")).unwrap();

        fs::create_dir(run_dir.join("daemon.pid")).unwrap();
        assert!(
            run_daemon_with_shutdown(err_dir.path(), Some(0), None, async {}).await.is_err()
        );
        fs::remove_dir(run_dir.join("daemon.pid")).unwrap();

        let sock = kernel_core::config::resolve_socket_path(err_dir.path());
        if let Some(p) = sock.parent() {
            fs::create_dir_all(p).unwrap();
        }
        fs::create_dir_all(sock.join("nonempty")).unwrap();
        assert!(
            run_daemon_with_shutdown(err_dir.path(), Some(0), None, async {}).await.is_err()
        );
        fs::remove_dir_all(&sock).unwrap();
    }

    // 2. Full UDS + TCP startup with pre-existing stale socket file + real requests + clean shutdown
    let dir = tempdir().unwrap();
    let sock_path = kernel_core::config::resolve_socket_path(dir.path());
    if let Some(parent) = sock_path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(&sock_path, b"stale").unwrap();

    let port = allocate_free_port();
    let (tx, rx) = oneshot::channel::<()>();
    let home_path = dir.path().to_path_buf();
    let handle = tokio::spawn(async move {
        run_daemon_with_shutdown(&home_path, Some(port), None, async move {
            let _ = rx.await;
        })
        .await
    });

    let client = UdsClient::new(dir.path());
    let mut ready = false;
    for _ in 0..80 {
        if client.healthz().await {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(ready, "daemon UDS did not become healthy");

    let pid_path = dir.path().join("run").join("daemon.pid");
    assert!(pid_path.exists());

    // 2b. Second concurrent daemon on the SAME home MUST fail immediately on daemon.instance.lock
    //     without unlinking daemon.sock or breaking the live daemon!
    let dup_err = run_daemon_with_shutdown(dir.path(), Some(0), None, async {})
        .await
        .expect_err("duplicate daemon instance must fail");
    assert!(dup_err.to_string().contains("already running"));
    assert!(sock_path.exists());
    assert!(pid_path.exists());
    assert!(client.healthz().await);

    // Real TCP /healthz + /auth/exchange + authenticated /api/v1/status
    let mut tcp_ready = false;
    for _ in 0..40 {
        if TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
            tcp_ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(tcp_ready, "daemon TCP did not become ready");

    let health_resp = raw_http_get(port, "/healthz", &[]).await;
    assert!(health_resp.contains("200 OK"));
    assert!(health_resp.contains("\"status\":\"ok\""));

    let token = fs::read_to_string(dir.path().join("run").join("auth.token"))
        .unwrap()
        .trim()
        .to_string();
    let ex_resp = raw_http_get(port, &format!("/auth/exchange?token={}", token), &[]).await;
    assert!(ex_resp.contains("200 OK"));
    let expected_cookie = kernel_core::protocol::auth_cookie_name_for_home(dir.path(), false);
    assert!(ex_resp.contains(&format!("{}={}", expected_cookie, token)));

    let auth_hdr = format!("Bearer {}", token);
    let status_resp = raw_http_get(port, "/api/v1/status", &[("Authorization", &auth_hdr)]).await;
    assert!(status_resp.contains("200 OK"));

    // Hold a live SSE `/api/v1/events` stream open on TCP (regression: open browser SSE must NOT hang graceful shutdown!)
    let mut sse_stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let sse_req = format!(
        "GET /api/v1/events HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: {}\r\nAccept: text/event-stream\r\n\r\n",
        port, auth_hdr
    );
    sse_stream.write_all(sse_req.as_bytes()).await.unwrap();
    let mut sse_hdr_buf = [0u8; 512];
    let n_hdr = sse_stream.read(&mut sse_hdr_buf).await.unwrap();
    let sse_hdr = String::from_utf8_lossy(&sse_hdr_buf[..n_hdr]);
    assert!(sse_hdr.contains("200 OK"), "unexpected SSE header: {sse_hdr}");
    assert!(sse_hdr.to_ascii_lowercase().contains("text/event-stream"));

    // Trigger graceful shutdown while SSE stream is still open — must finish promptly without hanging!
    let _ = tx.send(());
    tokio::time::timeout(Duration::from_secs(3), handle)
        .await
        .expect("daemon hung on open SSE connection during graceful shutdown")
        .unwrap()
        .unwrap();
    let mut sse_tail = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), sse_stream.read_to_end(&mut sse_tail))
        .await
        .expect("SSE TCP socket must close cleanly on shutdown")
        .unwrap();
    assert!(!pid_path.exists());
    assert!(!sock_path.exists());

    // 3a. Transient TCP port conflict (dying predecessor releases port within ~60ms) -> retry succeeds!
    {
        let dir_retry = tempdir().unwrap();
        let transient_holder = StdTcpListener::bind("127.0.0.1:0").unwrap();
        let retry_port = transient_holder.local_addr().unwrap().port();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(70));
            drop(transient_holder);
        });
        let (tx_r, rx_r) = oneshot::channel::<()>();
        let home_r = dir_retry.path().to_path_buf();
        let handle_r = tokio::spawn(async move {
            run_daemon_with_shutdown(&home_r, Some(retry_port), None, async move {
                let _ = rx_r.await;
            })
            .await
        });
        let client_r = UdsClient::new(dir_retry.path());
        for _ in 0..80 {
            if client_r.healthz().await {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(client_r.healthz().await);
        let retry_health = raw_http_get(retry_port, "/healthz", &[]).await;
        assert!(retry_health.contains("200 OK"));
        let _ = tx_r.send(());
        handle_r.await.unwrap().unwrap();
        releaser.join().unwrap();
    }

    // 3b. Persistent TCP port already occupied -> warns, falls back to UDS-only cleanly, and reports http_port=0
    let dir2 = tempdir().unwrap();
    let occupied = StdTcpListener::bind("127.0.0.1:0").unwrap();
    let busy_port = occupied.local_addr().unwrap().port();
    let (tx2, rx2) = oneshot::channel::<()>();
    let home2 = dir2.path().to_path_buf();
    let handle2 = tokio::spawn(async move {
        run_daemon_with_shutdown(&home2, Some(busy_port), None, async move {
            let _ = rx2.await;
        })
        .await
    });
    let client2 = UdsClient::new(dir2.path());
    let mut ready2 = false;
    for _ in 0..80 {
        if client2.healthz().await {
            ready2 = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(ready2);
    let _ = tx2.send(());
    handle2.await.unwrap().unwrap();
    drop(occupied);

    // 4. http_port = 0 (TCP disabled branch)
    let dir3 = tempdir().unwrap();
    let (tx3, rx3) = oneshot::channel::<()>();
    let home3 = dir3.path().to_path_buf();
    let handle3 = tokio::spawn(async move {
        run_daemon_with_shutdown(&home3, Some(0), None, async move {
            let _ = rx3.await;
        })
        .await
    });
    let client3 = UdsClient::new(dir3.path());
    let mut ready3 = false;
    for _ in 0..80 {
        if client3.healthz().await {
            ready3 = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(ready3);
    let _ = tx3.send(());
    handle3.await.unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_releases_store_writer_lock_before_instance_lock() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    let dir = tempdir().unwrap();
    let home = dir.path().to_path_buf();

    // Continuously hammer `is_daemon_running()` in parallel to prove lock probes can never abort
    // a booting daemon's `acquire_daemon_instance_lock()` (`flock` probe-vs-acquire race).
    struct ProbeThreadGuard {
        stop: Arc<AtomicBool>,
        handle: Option<std::thread::JoinHandle<()>>,
    }
    impl Drop for ProbeThreadGuard {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(h) = self.handle.take() {
                if std::thread::panicking() {
                    let _ = h.join();
                } else {
                    h.join().expect("probe thread panicked");
                }
            }
        }
    }
    let stop_probe = Arc::new(AtomicBool::new(false));
    let probe_flag = Arc::clone(&stop_probe);
    let probe_home = home.clone();
    let _probe_guard = ProbeThreadGuard {
        stop: stop_probe,
        handle: Some(std::thread::spawn(move || {
            while !probe_flag.load(Ordering::Relaxed) {
                let _ = kernel_uds::is_daemon_running(&probe_home);
                std::thread::yield_now();
            }
        })),
    };

    for cycle in 0..5 {
        let (_tx, rx) = oneshot::channel::<()>();
        let home_srv = home.clone();
        let handle = tokio::spawn(async move {
            run_daemon_with_shutdown(&home_srv, Some(0), None, async move {
                let _ = rx.await;
            })
            .await
        });

        let client = UdsClient::new(&home);
        for _ in 0..400 {
            if client.healthz().await {
                break;
            }
            if handle.is_finished() {
                panic!(
                    "daemon exited early on cycle {cycle}: {:?}",
                    handle.await
                );
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(client.healthz().await, "daemon did not become healthy on cycle {cycle}");

        let home_stop = home.clone();
        let stopped = tokio::task::spawn_blocking(move || {
            kernel_uds::stop_running_daemon_with_timeout(&home_stop, Duration::from_secs(10))
        })
        .await
        .unwrap()
        .unwrap();
        assert!(stopped);

        // Immediately after `daemon.instance.lock` is released, `store.writer.lock` MUST already
        // be free so a hot-restarting replacement daemon never fails `Store::open`.
        let reopened = kernel_store::Store::open(&home)
            .expect("Store::open must succeed immediately once daemon.instance.lock is released");
        drop(reopened);

        handle.await.unwrap().unwrap();
    }
}

#[test]
fn shared_instance_lock_stays_held_until_last_store_releases_writer_lock() {
    use fs2::FileExt;
    use std::fs::OpenOptions;
    use std::sync::Arc;

    let dir = tempdir().unwrap();
    let home = dir.path();
    let run_dir = home.join("run");
    fs::create_dir_all(&run_dir).unwrap();
    let lock_path = run_dir.join("daemon.instance.lock");
    let lock_file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&lock_path)
        .unwrap();
    lock_file.try_lock_exclusive().unwrap();
    let shared_lock = Arc::new(kernel_store::InstanceLockGuard::new(lock_file));

    // Attach shared lock to default Store AND a secondary space Store via SpaceRegistry.
    let space_mem = home.join("spaces").join("work");
    let space_data = home.join("spaces").join("work");
    fs::write(
        home.join("config.toml"),
        format!(
            "[spaces.work]\nmemory_dir = \"{}\"\ndata_dir = \"{}\"\n",
            space_mem.display(),
            space_data.display()
        ),
    )
    .unwrap();
    let default_store = Arc::new(
        kernel_store::Store::open(home)
            .unwrap()
            .with_shared_instance_lock(Arc::clone(&shared_lock)),
    );
    let app = kernel_daemon::state::AppState::new(Arc::clone(&default_store), 0).unwrap();
    let work_slot = app.registry.resolve(Some("work"), None).unwrap();
    let dangling_default_clone = Arc::clone(&default_store);
    let dangling_work_clone = Arc::clone(&work_slot.store);

    // Simulate run_daemon_inner dropping state, store, and its own instance_lock while an axum
    // connection task still holds an Arc<Store> clone for default and work spaces.
    drop(work_slot);
    drop(app);
    drop(default_store);
    drop(shared_lock);

    assert!(
        kernel_uds::is_daemon_running(home),
        "daemon.instance.lock must remain locked while any Arc<Store> still holds store.writer.lock"
    );
    assert!(kernel_store::Store::open(home).is_err());

    drop(dangling_default_clone);
    assert!(
        kernel_uds::is_daemon_running(home),
        "daemon.instance.lock must remain locked while secondary space Store is still alive"
    );

    drop(dangling_work_clone);
    assert!(
        !kernel_uds::is_daemon_running(home),
        "daemon.instance.lock must unlock once the last Store has dropped"
    );
    // Both default and secondary space store.writer.lock MUST already be free immediately.
    let _ = kernel_store::Store::open(home).expect("default store writer lock must be free");
    let _ = kernel_store::Store::open(&space_mem).expect("work store writer lock must be free");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aborting_daemon_future_releases_instance_and_writer_locks_in_live_runtime() {
    let dir = tempdir().unwrap();
    let home = dir.path().to_path_buf();
    let (_tx, rx) = oneshot::channel::<()>();
    let home_srv = home.clone();
    let handle = tokio::spawn(async move {
        run_daemon_with_shutdown(&home_srv, Some(0), None, async move {
            let _ = rx.await;
        })
        .await
    });

    let client = UdsClient::new(&home);
    for _ in 0..200 {
        if client.healthz().await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(client.healthz().await);

    // Hard-cancel the daemon task while the Tokio runtime stays alive.
    handle.abort();
    let _ = handle.await;

    // Background tasks must unwind via DaemonCancelGuard so both locks release promptly.
    for _ in 0..100 {
        if !kernel_uds::is_daemon_running(&home) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        !kernel_uds::is_daemon_running(&home),
        "daemon.instance.lock must release after daemon future cancellation"
    );
    let reopened = kernel_store::Store::open(&home)
        .expect("Store::open must succeed after daemon future cancellation");
    drop(reopened);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_drains_in_flight_background_transcript_ingest_before_releasing_instance_lock() {
    let dir = tempdir().unwrap();
    let home = dir.path().to_path_buf();
    let transcript_path = dir.path().join("bg_drain_session.jsonl");
    let mut lines = String::new();
    for i in 0..80 {
        let role = if i % 2 == 0 { "user" } else { "assistant" };
        lines.push_str(&format!(
            "{{\"role\":\"{role}\",\"content\":\"Background drain turn {i} payload\",\"timestamp\":\"2026-02-12T10:{:02}:{:02}Z\"}}\n",
            i / 60,
            i % 60
        ));
    }
    fs::write(&transcript_path, &lines).unwrap();

    let (_tx, rx) = oneshot::channel::<()>();
    let home_srv = home.clone();
    let handle = tokio::spawn(async move {
        run_daemon_with_shutdown(&home_srv, Some(0), None, async move {
            let _ = rx.await;
        })
        .await
    });

    let client = UdsClient::new(&home);
    for _ in 0..240 {
        if client.healthz().await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(client.healthz().await);

    // Trigger hook-spawned background transcript ingestion right before shutting down via UDS.
    let (status, _) = client
        .request_raw(
            http::Method::POST,
            "/api/v1/hooks",
            Some(serde_json::json!({
                "host": "claude",
                "event": "stop",
                "session_id": "ses_bg_drain",
                "cwd": dir.path().to_string_lossy(),
                "transcript_path": transcript_path.to_string_lossy(),
            })),
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(status, 200);

    let home_stop = home.clone();
    let stopped = tokio::task::spawn_blocking(move || {
        kernel_uds::stop_running_daemon_with_timeout(&home_stop, Duration::from_secs(10))
    })
    .await
    .unwrap()
    .unwrap();
    assert!(stopped);

    // Once `daemon.instance.lock` is released, the background ingest MUST have drained cleanly
    // (dropping its `Arc<Store>` and persisting all 80 turns before WAL seal).
    let reopened = kernel_store::Store::open(&home)
        .expect("Store::open must succeed immediately after background transcript ingest drains");
    let turns = reopened.read_transcript_turns("ses_bg_drain", 0, 200).unwrap();
    assert_eq!(turns.len(), 80);
    drop(reopened);

    handle.await.unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn drain_background_tasks_waits_for_cancelled_spawn_blocking_and_rejects_post_shutdown_spawns() {
    let dir = tempdir().unwrap();
    let store = std::sync::Arc::new(kernel_store::Store::open(dir.path()).unwrap());
    let state = kernel_daemon::state::AppState::new(store, 0).unwrap();
    let registry = state.registry.clone();

    // 1. Tracked blocking task whose caller drops its JoinHandle (simulating a cancelled HTTP request).
    let (blk_started_tx, blk_started_rx) = std::sync::mpsc::channel::<()>();
    let (blk_release_tx, blk_release_rx) = std::sync::mpsc::channel::<()>();
    let blk_handle = registry.spawn_blocking_tracked(move || {
        let _ = blk_started_tx.send(());
        let _ = blk_release_rx.recv();
    });
    blk_started_rx.recv().unwrap();
    drop(blk_handle);

    // 2. Tracked async background task holding an overlap gate.
    let (bg_started_tx, bg_started_rx) = oneshot::channel::<()>();
    let (bg_release_tx, bg_release_rx) = oneshot::channel::<()>();
    assert!(registry.spawn_background_task(async move {
        let _ = bg_started_tx.send(());
        let _ = bg_release_rx.await;
    }));
    bg_started_rx.await.unwrap();

    // 3. Notify shutdown: new background spawns are rejected; drain stays pending until BOTH tasks finish.
    registry.notify_shutdown();
    assert!(!registry.spawn_background_task(async {}));

    let drain_reg = registry.clone();
    let mut drain_fut = Box::pin(async move { drain_reg.drain_background_tasks().await });
    assert!(
        tokio::time::timeout(Duration::from_millis(50), &mut drain_fut)
            .await
            .is_err(),
        "drain must stay pending while async background task and cancelled blocking task run"
    );

    let _ = bg_release_tx.send(());
    assert!(
        tokio::time::timeout(Duration::from_millis(50), &mut drain_fut)
            .await
            .is_err(),
        "drain must still stay pending while cancelled spawn_blocking_tracked holds its guard"
    );

    let _ = blk_release_tx.send(());
    tokio::time::timeout(Duration::from_secs(2), drain_fut)
        .await
        .expect("drain must complete promptly once all tracked tasks finish");

    // 4. Stress-test level-triggered drain: immediate blocking completions racing drain without
    // pre-polling must never hang on a lost wakeup.
    for _ in 0..200 {
        let h = registry.spawn_blocking_tracked(|| {});
        drop(h);
        tokio::time::timeout(Duration::from_secs(2), registry.drain_background_tasks())
            .await
            .expect("drain_background_tasks must never lose wakeup on immediate blocking completion");
    }
}

#[tokio::test]
async fn per_space_scheduled_sync_honors_individual_intervals_and_live_config_reload() {
    let dir = tempdir().unwrap();
    let mut cfg = kernel_core::config::Config::default();
    cfg.sync.interval_secs = 60;
    let mut fast_sp = kernel_core::config::SpaceConfig::default();
    fast_sp.sync.interval_secs = 15;
    let mut hourly_sp = kernel_core::config::SpaceConfig::default();
    hourly_sp.sync.interval_secs = 3600;
    cfg.spaces.insert("fast".into(), fast_sp);
    cfg.spaces.insert("hourly".into(), hourly_sp);
    cfg.save(dir.path()).unwrap();

    let store = std::sync::Arc::new(kernel_store::Store::open(dir.path()).unwrap());
    let state = kernel_daemon::state::AppState::new(store, 0).unwrap();
    let reg = state.registry.clone();
    let t0 = std::time::Instant::now();

    // First tick: all spaces due immediately.
    assert_eq!(reg.next_scheduled_sync_sleep_at(t0), Duration::ZERO);
    let ran0 = reg
        .run_due_scheduled_syncs_at(t0, Duration::from_secs(60))
        .await;
    assert_eq!(ran0.len(), 3);

    // 5s later: nothing due yet; shortest wait is 10s (for `fast`).
    assert_eq!(
        reg.next_scheduled_sync_sleep_at(t0 + Duration::from_secs(5)),
        Duration::from_secs(10)
    );
    assert!(reg
        .run_due_scheduled_syncs_at(t0 + Duration::from_secs(5), Duration::from_secs(60))
        .await
        .is_empty());

    // 16s later: ONLY `fast` runs; `default` (60s) and `hourly` (3600s) do NOT run.
    let ran1 = reg
        .run_due_scheduled_syncs_at(t0 + Duration::from_secs(16), Duration::from_secs(60))
        .await;
    assert_eq!(ran1, vec!["fast".to_string()]);

    // 61s later: `default` and `fast` are due; `hourly` is still skipped.
    let ran2 = reg
        .run_due_scheduled_syncs_at(t0 + Duration::from_secs(61), Duration::from_secs(60))
        .await;
    assert!(ran2.contains(&"default".to_string()));
    assert!(ran2.contains(&"fast".to_string()));
    assert!(!ran2.contains(&"hourly".to_string()));

    // Live config edit lowering `hourly` interval from 3600s to 5s makes `hourly` immediately due
    // (62s elapsed since t0 > 5s) and executes it cleanly on the next tick.
    cfg.spaces.get_mut("hourly").unwrap().sync.interval_secs = 5;
    cfg.save(dir.path()).unwrap();
    assert_eq!(
        reg.next_scheduled_sync_sleep_at(t0 + Duration::from_secs(62)),
        Duration::ZERO
    );
    let ran3 = reg
        .run_due_scheduled_syncs_at(t0 + Duration::from_secs(62), Duration::from_secs(60))
        .await;
    assert_eq!(ran3, vec!["hourly".to_string()]);
    // Subsequent wait for `hourly` is now 5s (until t0 + 67s), and it runs again at t0 + 67s!
    assert_eq!(
        reg.next_scheduled_sync_sleep_at(t0 + Duration::from_secs(63)),
        Duration::from_secs(4)
    );
    let ran4 = reg
        .run_due_scheduled_syncs_at(t0 + Duration::from_secs(67), Duration::from_secs(60))
        .await;
    assert_eq!(ran4, vec!["hourly".to_string()]);

    // Extreme `interval_secs = i64::MAX as u64` (max TOML int) must saturate cleanly without Instant overflow panic.
    let mut cfg_extreme = kernel_core::config::Config::load_strict(dir.path()).unwrap();
    cfg_extreme.sync.interval_secs = i64::MAX as u64;
    for sp in cfg_extreme.spaces.values_mut() {
        sp.sync.interval_secs = i64::MAX as u64;
    }
    cfg_extreme.save(dir.path()).unwrap();
    assert_eq!(
        reg.next_scheduled_sync_sleep_at(t0 + Duration::from_secs(68)),
        Duration::from_secs(60)
    );
    let ran_extreme = reg
        .run_due_scheduled_syncs_at(t0 + Duration::from_secs(68), Duration::from_secs(60))
        .await;
    assert!(ran_extreme.is_empty());
}

#[tokio::test]
async fn demo_daemon_fails_fast_when_requested_http_port_is_occupied() {
    let dir = tempdir().unwrap();
    let occupied = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let occupied_port = occupied.local_addr().unwrap().port();
    let err = kernel_daemon::run_demo_daemon(dir.path(), occupied_port)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains(&occupied_port.to_string()),
        "expected occupied port in error, got: {err}"
    );
    drop(occupied);
}

#[tokio::test]
async fn dream_manage_complete_accepts_null_and_omitted_notes() {
    use axum::body::Body;
    use axum::http::{Method, Request, StatusCode};
    use tower::ServiceExt;

    let dir = tempdir().unwrap();
    let store = std::sync::Arc::new(kernel_store::Store::open(dir.path()).unwrap());
    let state = kernel_daemon::state::AppState::new(store, 0).unwrap();
    let app = kernel_daemon::router::build_router(state, false);

    for payload_notes in [Some(serde_json::Value::Null), None] {
        let prep_req = Request::builder()
            .method(Method::POST)
            .uri("/api/v1/dream/manage")
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::json!({ "action": "prepare", "force": true }).to_string(),
            ))
            .unwrap();
        let prep_resp = app.clone().oneshot(prep_req).await.unwrap();
        assert_eq!(prep_resp.status(), StatusCode::OK);
        let prep_bytes = axum::body::to_bytes(prep_resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let prep_val: serde_json::Value = serde_json::from_slice(&prep_bytes).unwrap();
        let run_id = prep_val["run_id"].as_str().unwrap().to_string();

        let mut comp_body = serde_json::Map::new();
        comp_body.insert("action".into(), serde_json::json!("complete"));
        comp_body.insert("run_id".into(), serde_json::json!(run_id));
        if let Some(n) = payload_notes {
            comp_body.insert("notes".into(), n);
        }
        let comp_req = Request::builder()
            .method(Method::POST)
            .uri("/api/v1/dream/manage")
            .header("content-type", "application/json")
            .body(Body::from(serde_json::Value::Object(comp_body).to_string()))
            .unwrap();
        let comp_resp = app.clone().oneshot(comp_req).await.unwrap();
        assert_eq!(comp_resp.status(), StatusCode::OK);
    }
}
