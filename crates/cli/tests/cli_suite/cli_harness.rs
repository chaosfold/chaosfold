use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixListener;

pub(crate) fn short_tempdir() -> TempDir {
    tempfile::Builder::new().prefix("chaosfold").tempdir().unwrap()
}

pub(crate) fn cli_bin() -> &'static str {
    env!("CARGO_BIN_EXE_chaosfold")
}

fn pick_ephemeral_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn is_addr_in_use_msg(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("address already in use") || lower.contains("addrinuse")
}

/// Start an in-process daemon on a dynamically selected ephemeral HTTP port, retrying ONLY if a
/// concurrent test process claims the port between selection and bind.
pub(crate) async fn spawn_inprocess_daemon_with_ephemeral_port(
    home: &Path,
) -> (u16, tokio::sync::oneshot::Sender<()>, tokio::task::JoinHandle<()>) {
    let uds = kernel_uds::UdsClient::new(home);
    for attempt in 0..5 {
        let http_port = pick_ephemeral_port();
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let (err_tx, mut err_rx) = tokio::sync::oneshot::channel::<Result<(), String>>();
        let h_srv = home.to_path_buf();
        let srv = tokio::spawn(async move {
            let res = kernel_daemon::run_daemon_with_shutdown(&h_srv, Some(http_port), None, async move {
                let _ = rx.await;
            })
            .await
            .map_err(|e| format!("{e:#}"));
            let _ = err_tx.send(res);
        });
        for _ in 0..80 {
            if uds.healthz().await {
                return (http_port, tx, srv);
            }
            if srv.is_finished() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let _ = tx.send(());
        srv.await.expect("in-process daemon task panicked during startup");
        if let Ok(Err(err_msg)) = err_rx.try_recv() {
            assert!(
                is_addr_in_use_msg(&err_msg) && attempt < 4,
                "in-process daemon failed on port {http_port} (attempt {}): {err_msg}",
                attempt + 1
            );
            continue;
        }
        panic!("in-process daemon exited without becoming healthy on port {http_port}");
    }
    unreachable!()
}

/// Spawn `chaosfold daemon --http-port <port>` as a child process, retrying ONLY if a concurrent
/// test claims the ephemeral port between selection and bind.
pub(crate) async fn spawn_cli_daemon_with_ephemeral_port(home: &Path, cwd: &Path) -> (u16, Child) {
    let home_str = home.to_str().unwrap().to_string();
    let uds = kernel_uds::UdsClient::new(home);
    for attempt in 0..5 {
        let http_port = pick_ephemeral_port();
        let http_port_str = http_port.to_string();
        let mut stderr_file = tempfile::tempfile().unwrap();
        let mut child = Command::new(cli_bin())
            .current_dir(cwd)
            .args(["--home", &home_str, "daemon", "--http-port", &http_port_str])
            .env("RUST_LOG", "warn")
            .stdout(Stdio::null())
            .stderr(Stdio::from(stderr_file.try_clone().unwrap()))
            .spawn()
            .unwrap();
        let mut exited_status = None;
        for _ in 0..400 {
            if uds.healthz().await {
                return (http_port, child);
            }
            if let Some(status) = child.try_wait().unwrap() {
                exited_status = Some(status);
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let mut stderr_str = String::new();
        let _ = std::io::Seek::seek(&mut stderr_file, std::io::SeekFrom::Start(0));
        let _ = std::io::Read::read_to_string(&mut stderr_file, &mut stderr_str);
        if let Some(status) = exited_status {
            assert!(
                is_addr_in_use_msg(&stderr_str) && attempt < 4,
                "CLI daemon exited early with {status} on port {http_port}: {stderr_str}"
            );
            continue;
        }
        let _ = child.kill();
        let _ = child.wait();
        panic!("CLI daemon timed out waiting for UDS health on port {http_port}: {stderr_str}");
    }
    unreachable!()
}

pub(crate) async fn spawn_mock_uds_server(
    sock_path: PathBuf,
    mode: &'static str,
) -> tokio::task::JoinHandle<()> {
    let _ = fs::remove_file(&sock_path);
    fs::create_dir_all(sock_path.parent().unwrap()).unwrap();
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
                let path = first_line.split_whitespace().nth(1).unwrap_or("/");

                if (path == "/api/v1/hooks" && mode == "drop_hook")
                    || (path.starts_with("/api/v1/") && mode == "drop_api")
                {
                    let _ = stream.shutdown().await;
                    return;
                }

                let body = match (path, mode) {
                    ("/healthz", _) => r#"{"ok":true}"#.to_string(),
                    ("/api/v1/status", "no_port") => "{}".to_string(),
                    ("/api/v1/auth/pair", "no_port") => r#"{"code":"pair_mock_123"}"#.to_string(),
                    ("/api/v1/hooks", "bad_hook_json") => r#"{"unexpected":true}"#.to_string(),
                    _ => r#"{"ok":true}"#.to_string(),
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
    })
}
