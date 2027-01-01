use anyhow::{anyhow, Context, Result};
use fs2::FileExt;
use kernel_core::branding::CLI_BIN;
use kernel_core::config::resolve_socket_path;
use serde_json::Value;
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn uds_http_response_sync_with_timeout(
    sock_path: &Path,
    method: &str,
    path: &str,
    timeout: Duration,
) -> Result<(u16, String)> {
    use std::io::{Read, Write};
    let mut stream = std::os::unix::net::UnixStream::connect(sock_path)
        .with_context(|| format!("connect UDS {:?}", sock_path))?;
    let io_timeout = Some(timeout.max(Duration::from_millis(1)));
    let _ = stream.set_read_timeout(io_timeout);
    let _ = stream.set_write_timeout(io_timeout);
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(req.as_bytes())?;
    let _ = stream.flush();
    let mut raw = Vec::new();
    let _ = stream.take(16 * 1024).read_to_end(&mut raw);
    let text = String::from_utf8_lossy(&raw);
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status_line = head.lines().next().unwrap_or("");
    let code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| anyhow!("invalid HTTP response over UDS: '{}'", status_line))?;
    Ok((code, body.to_string()))
}

fn uds_http_status_sync_with_timeout(
    sock_path: &Path,
    method: &str,
    path: &str,
    timeout: Duration,
) -> Result<u16> {
    uds_http_response_sync_with_timeout(sock_path, method, path, timeout).map(|(code, _)| code)
}

/// Synchronously verify that a live daemon on `sock_path` answers HTTP 200 to `GET /healthz`.
pub fn is_uds_healthz_ok(sock_path: &Path) -> bool {
    is_uds_healthz_ok_with_timeout(sock_path, Duration::from_millis(1500))
}

/// Synchronously verify `GET /healthz` over UDS bounded by `timeout`.
pub fn is_uds_healthz_ok_with_timeout(sock_path: &Path, timeout: Duration) -> bool {
    matches!(
        uds_http_status_sync_with_timeout(sock_path, "GET", "/healthz", timeout),
        Ok(200)
    )
}

/// Synchronously fetch `GET /healthz` over UDS and require POSITIVE build-identity equality for
/// both `version` and (when non-empty) `git_sha` (`P1-06`). Rejects empty/incomplete payloads.
pub fn is_uds_healthz_matching_identity(
    sock_path: &Path,
    expected_version: &str,
    expected_sha: &str,
) -> bool {
    is_uds_healthz_matching_identity_with_timeout(
        sock_path,
        expected_version,
        expected_sha,
        Duration::from_millis(1500),
    )
}

/// Synchronously verify `GET /healthz` build identity over UDS bounded by `timeout`.
pub fn is_uds_healthz_matching_identity_with_timeout(
    sock_path: &Path,
    expected_version: &str,
    expected_sha: &str,
    timeout: Duration,
) -> bool {
    let Ok((200, body)) = uds_http_response_sync_with_timeout(sock_path, "GET", "/healthz", timeout)
    else {
        return false;
    };
    let json_slice = body
        .find('{')
        .and_then(|s| body.rfind('}').map(|e| &body[s..=e]))
        .unwrap_or(body.trim());
    let Ok(val) = serde_json::from_str::<Value>(json_slice) else {
        return false;
    };
    let running_ver = val
        .get("version")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if running_ver != Some(expected_version) {
        return false;
    }
    if !expected_sha.is_empty() {
        let running_sha = val
            .get("git_sha")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if running_sha != Some(expected_sha) {
            return false;
        }
    }
    true
}

/// Outcome of gracefully shutting down a running daemon during an upgrade.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopDaemonOutcome {
    /// No daemon was running for `home`.
    NotRunning,
    /// Running daemon acknowledged shutdown, exited, and released `daemon.instance.lock`.
    Stopped,
    /// Running daemon acknowledged `HTTP 200 /api/v1/admin/shutdown`, but `daemon.instance.lock`
    /// remained held through the shutdown window (e.g., `launchd` KeepAlive immediately relaunched
    /// the replacement binary into cold `Store::open`). Callers must reconcile replacement health
    /// across the full startup readiness deadline before deciding to roll back.
    ShutdownAcknowledgedLockHeld,
}

/// Gracefully stop the live daemon bound to `home`'s own Unix Domain Socket via
/// `POST /api/v1/admin/shutdown`, distinguishing an acknowledged shutdown whose lock stayed held
/// (e.g. immediate `launchd` KeepAlive replacement) from a rejected or unreachable shutdown.
pub fn stop_running_daemon_for_upgrade_with_timeout(
    home: &Path,
    timeout: Duration,
) -> Result<StopDaemonOutcome> {
    let deadline = std::time::Instant::now() + timeout;
    let sock_path = resolve_socket_path(home);
    let shutdown_timeout = timeout.min(Duration::from_millis(1500));
    match uds_http_status_sync_with_timeout(
        &sock_path,
        "POST",
        "/api/v1/admin/shutdown",
        shutdown_timeout,
    ) {
        Ok(200) => {}
        Ok(code) => {
            return Err(anyhow!(
                "daemon on {:?} rejected /api/v1/admin/shutdown with HTTP {}",
                sock_path,
                code
            ));
        }
        Err(err) => {
            if !is_daemon_running(home) {
                return Ok(StopDaemonOutcome::NotRunning);
            }
            return Err(anyhow!(
                "daemon instance lock is held for {} but UDS shutdown socket {:?} is unreachable: {}",
                home.display(),
                sock_path,
                err
            ));
        }
    }
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if !is_daemon_running(home) {
            let probe = remaining.clamp(Duration::from_millis(1), Duration::from_millis(1500));
            if !is_uds_healthz_ok_with_timeout(&sock_path, probe) {
                return Ok(StopDaemonOutcome::Stopped);
            }
        }
        if remaining.is_zero() {
            return Ok(StopDaemonOutcome::ShutdownAcknowledgedLockHeld);
        }
        std::thread::sleep(remaining.min(Duration::from_millis(20)));
    }
}

/// Gracefully stop the live daemon bound to `home`'s own Unix Domain Socket via
/// `POST /api/v1/admin/shutdown` and wait until BOTH `run/daemon.instance.lock` is released AND
/// the UDS socket stops answering `/healthz` (`P1-06`). Never signals an unverified OS PID.
/// Returns `Ok(true)` when a running daemon stopped cleanly, `Ok(false)` when no daemon was
/// running, and `Err(...)` when shutdown failed, was refused, or timed out.
pub fn stop_running_daemon_with_timeout(home: &Path, timeout: Duration) -> Result<bool> {
    match stop_running_daemon_for_upgrade_with_timeout(home, timeout)? {
        StopDaemonOutcome::NotRunning => Ok(false),
        StopDaemonOutcome::Stopped => Ok(true),
        StopDaemonOutcome::ShutdownAcknowledgedLockHeld => Err(anyhow!(
            "timed out after {:?} waiting for daemon to exit and release run/daemon.instance.lock for {}",
            timeout,
            home.display()
        )),
    }
}

/// Exclusive advisory lock guard on `<home>/run/daemon.lock` serializing daemon auto-start,
/// installer restart (`serve --restart-if-running`), and self-update restarts.
pub struct DaemonStartupLock(std::fs::File);

impl Drop for DaemonStartupLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

fn open_daemon_startup_lock_file(home: &Path) -> Result<std::fs::File> {
    let run_dir = home.join("run");
    std::fs::create_dir_all(&run_dir)?;
    let lock_path = run_dir.join("daemon.lock");
    OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&lock_path)
        .context("open daemon.lock")
}

/// Acquire the shared exclusive startup/restart coordination lock (`run/daemon.lock`) for `home`.
pub fn lock_daemon_startup(home: &Path) -> Result<DaemonStartupLock> {
    let lock_file = open_daemon_startup_lock_file(home)?;
    lock_file
        .lock_exclusive()
        .context("acquire flock on daemon.lock")?;
    Ok(DaemonStartupLock(lock_file))
}

fn is_lock_contended(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::WouldBlock
        || err.raw_os_error() == fs2::lock_contended_error().raw_os_error()
}

/// Non-blocking async acquisition of `run/daemon.lock` bounded by `deadline`, yielding to the
/// Tokio runtime between retries so concurrent `ensure_daemon_running` futures on a single-thread
/// executor can never deadlock while holding the lock across `.await` points.
pub(crate) async fn lock_daemon_startup_async(
    home: &Path,
    deadline: std::time::Instant,
    base_delay: Duration,
) -> Result<DaemonStartupLock> {
    let lock_file = open_daemon_startup_lock_file(home)?;
    let mut delay = base_delay.clamp(Duration::from_millis(5), Duration::from_millis(25));
    let mut attempts = 0usize;
    loop {
        if attempts > 0 && std::time::Instant::now() >= deadline {
            return Err(anyhow!(
                "timed out waiting for daemon startup lock on {}",
                home.display()
            ));
        }
        attempts += 1;
        match lock_file.try_lock_exclusive() {
            Ok(()) => return Ok(DaemonStartupLock(lock_file)),
            Err(err) if is_lock_contended(&err) => {
                let now = std::time::Instant::now();
                if now >= deadline {
                    return Err(anyhow!(
                        "timed out waiting for daemon startup lock on {}",
                        home.display()
                    ));
                }
                let sleep_for = delay.min(deadline.saturating_duration_since(now));
                tokio::time::sleep(sleep_for).await;
                delay = (delay * 2).min(Duration::from_millis(50));
            }
            Err(err) => {
                return Err(anyhow::Error::new(err).context("acquire flock on daemon.lock"));
            }
        }
    }
}

/// Gracefully stop the running daemon for `home` via its own UDS admin shutdown endpoint and wait
/// up to 10 seconds for verified `run/daemon.instance.lock` release.
pub fn stop_running_daemon(home: &Path) -> bool {
    stop_running_daemon_with_timeout(home, Duration::from_secs(10)).unwrap_or(false)
}

/// Return `true` when a live daemon or offline writer currently holds `<home>/run/daemon.instance.lock`.
pub fn is_daemon_running(home: &Path) -> bool {
    is_instance_lock_held(&home.join("run"))
}

pub(crate) fn is_instance_lock_held(run_dir: &Path) -> bool {
    let path = run_dir.join("daemon.instance.lock");
    let Ok(file) = OpenOptions::new().read(true).open(path) else {
        return false;
    };
    match file.try_lock_shared() {
        Ok(()) => {
            let _ = file.unlock();
            false
        }
        Err(_) => true,
    }
}

pub(crate) fn resolve_daemon_binary() -> PathBuf {
    let cur = std::env::current_exe().ok();
    resolve_daemon_binary_from(cur.as_deref())
}

pub(crate) fn resolve_daemon_binary_from(cur_exe: Option<&Path>) -> PathBuf {
    let Some(exe) = cur_exe else {
        return PathBuf::from(CLI_BIN);
    };
    if exe.file_name() == Some(std::ffi::OsStr::new(CLI_BIN)) && exe.is_file() {
        return exe.to_path_buf();
    }
    if let Some(sibling) = exe
        .parent()
        .map(|dir| dir.join(CLI_BIN))
        .filter(|p| p.is_file())
    {
        return sibling;
    }
    PathBuf::from(CLI_BIN)
}
