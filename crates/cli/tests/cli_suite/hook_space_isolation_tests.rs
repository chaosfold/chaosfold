//! Permanent regression test for `kernel-cli`:
//! - `R12-P1-11`: `chaosfold --space <unknown> hook ...` MUST fail closed (emit empty hook
//!   decision + stderr diagnostic) and NEVER fall back to `default` space or call `/api/v1/hooks`.

use crate::cli_harness::{cli_bin, short_tempdir};
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::AsyncReadExt;
use tokio::net::UnixListener;

#[tokio::test]
async fn r12_p1_11_hook_unknown_explicit_space_never_falls_back_to_default() {
    let home = short_tempdir();
    let run_dir = home.path().join("run");
    std::fs::create_dir_all(&run_dir).unwrap();
    let sock_path = run_dir.join("kernel.sock");
    let listener = UnixListener::bind(&sock_path).unwrap();
    let hit_count = Arc::new(AtomicUsize::new(0));
    let hit_clone = Arc::clone(&hit_count);

    let srv = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            hit_clone.fetch_add(1, Ordering::SeqCst);
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf).await;
        }
    });

    let bin = cli_bin().to_string();
    let home_path = home.path().to_path_buf();
    let out = tokio::task::spawn_blocking(move || {
        let mut child = Command::new(bin)
            .env("CHAOSFOLD_HOME", &home_path)
            .env_remove("CHAOSFOLD_SPACE")
            .args(["--space", "unknown-team-alpha", "hook", "claude", "stop"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let payload = serde_json::json!({
            "session_id": "ses_r12_p111",
            "cwd": home_path.to_string_lossy(),
            "transcript_path": home_path.join("transcript.jsonl").to_string_lossy(),
        });
        child
            .stdin
            .take()
            .unwrap()
            .write_all(payload.to_string().as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    })
    .await
    .unwrap();

    srv.abort();
    assert!(
        out.status.success(),
        "hook must return clean empty host output; stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("space resolution failed"),
        "expected space resolution warning on stderr, got: {stderr}"
    );
    assert_eq!(
        hit_count.load(Ordering::SeqCst),
        0,
        "unknown explicit --space MUST NEVER fall back to default space or contact daemon"
    );
}
