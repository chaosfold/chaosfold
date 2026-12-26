use std::fs;
use std::path::PathBuf;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixListener;

pub(crate) fn short_tempdir() -> TempDir {
    tempfile::Builder::new().prefix("chaosfold").tempdir().unwrap()
}

pub(crate) fn cli_bin() -> &'static str {
    env!("CARGO_BIN_EXE_chaosfold")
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
