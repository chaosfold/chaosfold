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
    assert!(ex_resp.contains("wb_auth="));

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
