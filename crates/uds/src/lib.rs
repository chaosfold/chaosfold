use anyhow::{anyhow, Context, Result};
use bytes::Bytes;
use fs2::FileExt;
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use kernel_core::branding::{APP_VERSION, BUILD_GIT_SHA, CLI_BIN, DAEMON_LOG_NAME};
use kernel_core::config::resolve_socket_path;
use kernel_core::protocol::{
    CLI_CLIENT_ID, HEADER_CLIENT, HEADER_CWD, HEADER_SCOPE, HEADER_SESSION_ID, HEADER_SPACE,
};
use serde_json::Value;
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use tokio::net::UnixStream;

/// Lightweight HTTP/1.1 client over the local daemon's Unix Domain Socket (`run/daemon.sock`).
#[derive(Debug, Clone)]
pub struct UdsClient {
    home: PathBuf,
    sock_path: PathBuf,
    scope_id: Option<String>,
    cwd: Option<String>,
    space: Option<String>,
}

impl UdsClient {
    pub fn new(home: &Path) -> Self {
        Self {
            home: home.to_path_buf(),
            sock_path: resolve_socket_path(home),
            scope_id: None,
            cwd: None,
            space: None,
        }
    }

    pub fn with_scope(mut self, scope: impl Into<String>) -> Self {
        let s = scope.into();
        if !s.trim().is_empty() {
            self.scope_id = Some(s.trim().to_string());
        }
        self
    }

    pub fn with_cwd(mut self, cwd: impl Into<String>) -> Self {
        let c = cwd.into();
        if !c.trim().is_empty() {
            self.cwd = Some(c.trim().to_string());
        }
        self
    }

    pub fn with_space(mut self, space: impl Into<String>) -> Self {
        let n = space.into();
        if !n.trim().is_empty() {
            self.space = Some(n.trim().to_string());
        }
        self
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub async fn healthz(&self) -> bool {
        self.healthz_with_retry(1500, 3, 100).await
    }

    pub(crate) async fn healthz_with_retry(
        &self,
        timeout_ms: u64,
        lock_retries: usize,
        retry_delay_ms: u64,
    ) -> bool {
        if self.healthz_once(timeout_ms).await {
            return true;
        }
        if !is_daemon_running(&self.home) {
            return false;
        }
        for _ in 0..lock_retries {
            tokio::time::sleep(Duration::from_millis(retry_delay_ms)).await;
            if self.healthz_once(timeout_ms).await {
                return true;
            }
        }
        false
    }

    async fn healthz_json_once(&self, timeout_ms: u64) -> Option<Value> {
        match tokio::time::timeout(
            Duration::from_millis(timeout_ms),
            self.request(Method::GET, "/healthz", None, None, None),
        )
        .await
        {
            Ok(Ok((StatusCode::OK, val))) => Some(val),
            _ => None,
        }
    }

    async fn healthz_once(&self, timeout_ms: u64) -> bool {
        self.healthz_json_once(timeout_ms).await.is_some()
    }

    /// Ensure the local daemon is running, lazily spawning it guarded by OS `flock`
    /// so concurrent agents never race on startup. Also detects version/SHA drift on
    /// an already-running daemon (e.g. after `brew upgrade`) and smoothly hot-restarts
    /// it once under `daemon.lock`. Uses a generous deadline (default 120s, overridable
    /// via `CHAOSFOLD_DAEMON_START_TIMEOUT_MS`) so large schema upgrades and index
    /// rebuilds do not trigger premature timeouts.
    pub async fn ensure_daemon_running(&self) -> Result<()> {
        let daemon_exe = resolve_daemon_binary();
        let timeout = resolve_daemon_start_timeout(
            std::env::var(ENV_DAEMON_START_TIMEOUT_MS).ok().as_deref(),
        );
        self.ensure_daemon_running_with_bin(&daemon_exe, timeout, Duration::from_millis(50))
            .await
    }

    pub(crate) async fn ensure_daemon_running_with_bin(
        &self,
        daemon_exe: &Path,
        total_timeout: Duration,
        base_delay: Duration,
    ) -> Result<()> {
        self.ensure_daemon_running_with_expected(
            daemon_exe,
            total_timeout,
            base_delay,
            APP_VERSION,
            BUILD_GIT_SHA,
        )
        .await
    }

    fn spawn_daemon_if_needed(
        &self,
        daemon_exe: &Path,
        run_dir: &Path,
    ) -> Result<Option<std::process::Child>> {
        if is_instance_lock_held(run_dir) {
            return Ok(None);
        }
        let mut cmd = Command::new(daemon_exe);
        cmd.arg("serve")
            .arg("--home")
            .arg(&self.home)
            .stdin(Stdio::null());
        if let Some((out_f, err_f)) = open_daemon_log_files(&self.home) {
            cmd.stdout(Stdio::from(out_f)).stderr(Stdio::from(err_f));
        } else {
            cmd.stdout(Stdio::null()).stderr(Stdio::null());
        }
        let child = cmd
            .spawn()
            .with_context(|| format!("failed to spawn daemon binary {:?}", daemon_exe))?;
        Ok(Some(child))
    }

    fn format_daemon_start_timeout(
        &self,
        daemon_exe: &Path,
        expected_version: &str,
        expected_sha: &str,
        last_stale_version: Option<String>,
    ) -> anyhow::Error {
        if let Some(stale) = last_stale_version {
            return anyhow!(
                "timed out waiting for replacement daemon {:?} ({}/{}) on {:?}; still observing stale {}",
                daemon_exe,
                expected_version,
                expected_sha,
                self.sock_path,
                stale
            );
        }
        anyhow!(
            "timed out waiting for daemon {:?} to become healthy on {:?}",
            daemon_exe,
            self.sock_path
        )
    }

    async fn wait_for_daemon_healthy(
        &self,
        daemon_exe: &Path,
        run_dir: &Path,
        mut spawned: Option<std::process::Child>,
        total_timeout: Duration,
        base_delay: Duration,
        expected_version: &str,
        expected_sha: &str,
    ) -> Result<()> {
        let deadline = tokio::time::Instant::now() + total_timeout;
        let mut attempt = 0u64;
        let mut spawn_attempts: usize = usize::from(spawned.is_some());
        let mut last_stale_version: Option<String> = None;
        loop {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                break;
            }
            let step_ms = base_delay
                .as_millis()
                .saturating_add((attempt * 25) as u128)
                .min(250) as u64;
            let sleep_dur =
                Duration::from_millis(step_ms).min(deadline.saturating_duration_since(now));
            tokio::time::sleep(sleep_dur).await;
            attempt += 1;
            if let Some(val) = self.healthz_json_once(1500).await {
                if !is_daemon_version_stale(&val, expected_version, expected_sha) {
                    return Ok(());
                }
                last_stale_version = Some(format!(
                    "version={:?}, git_sha={:?}",
                    val.get("version").and_then(Value::as_str),
                    val.get("git_sha").and_then(Value::as_str)
                ));
            }
            if let Some(child) = spawned.as_mut() {
                if let Ok(Some(exit_status)) = child.try_wait() {
                    if !exit_status.success() && !is_instance_lock_held(run_dir) {
                        return Err(anyhow!(
                            "daemon {:?} exited with {} before becoming healthy on {:?}",
                            daemon_exe,
                            exit_status,
                            self.sock_path
                        ));
                    }
                    spawned = None;
                }
            }
            // Reconsider spawning once if a transient offline CLI writer held
            // `daemon.instance.lock` initially and exited without starting a daemon
            // while readiness budget still remains.
            if spawned.is_none()
                && spawn_attempts == 0
                && tokio::time::Instant::now() < deadline
                && !is_instance_lock_held(run_dir)
            {
                spawned = self.spawn_daemon_if_needed(daemon_exe, run_dir)?;
                if spawned.is_some() {
                    spawn_attempts += 1;
                }
            }
        }
        Err(self.format_daemon_start_timeout(
            daemon_exe,
            expected_version,
            expected_sha,
            last_stale_version,
        ))
    }

    pub(crate) async fn ensure_daemon_running_with_expected(
        &self,
        daemon_exe: &Path,
        total_timeout: Duration,
        base_delay: Duration,
        expected_version: &str,
        expected_sha: &str,
    ) -> Result<()> {
        if let Some(val) = self.healthz_json_once(1500).await {
            if !is_daemon_version_stale(&val, expected_version, expected_sha) {
                return Ok(());
            }
        }

        let _startup_lock = lock_daemon_startup(&self.home)?;
        let run_dir = self.home.join("run");

        // Double-checked locking after acquiring flock; hot-restart once if daemon build drifted.
        if let Some(val) = self.healthz_json_once(1500).await {
            if !is_daemon_version_stale(&val, expected_version, expected_sha) {
                return Ok(());
            }
            let stop_home = self.home.clone();
            let stop_timeout = total_timeout.min(Duration::from_secs(10));
            let stop_res = tokio::task::spawn_blocking(move || {
                stop_running_daemon_with_timeout(&stop_home, stop_timeout)
            })
            .await
            .map_err(|e| anyhow!("daemon shutdown task failed: {e}"))?;
            match stop_res {
                Ok(true) if !is_instance_lock_held(&run_dir) => {}
                Ok(_) => {
                    return Err(anyhow!(
                        "failed to stop stale daemon for {} (instance lock still held or UDS shutdown did not complete)",
                        self.home.display()
                    ));
                }
                Err(err) => {
                    return Err(err.context("failed to stop stale daemon before hot-restart"));
                }
            }
        }

        let spawned = self.spawn_daemon_if_needed(daemon_exe, &run_dir)?;
        self.wait_for_daemon_healthy(
            daemon_exe,
            &run_dir,
            spawned,
            total_timeout,
            base_delay,
            expected_version,
            expected_sha,
        )
        .await
    }

    pub async fn request(
        &self,
        method: Method,
        path_and_query: &str,
        body: Option<Value>,
        session_id: Option<&str>,
        if_match: Option<&str>,
    ) -> Result<(StatusCode, Value)> {
        let stream = UnixStream::connect(&self.sock_path)
            .await
            .with_context(|| format!("connect UDS {:?}", self.sock_path))?;
        let io = TokioIo::new(stream);
        let (mut sender, conn) = http1::handshake(io).await?;
        tokio::spawn(async move {
            let _ = conn.await;
        });

        let payload = match body {
            Some(v) => Bytes::from(serde_json::to_vec(&v)?),
            None => Bytes::new(),
        };

        let mut builder = Request::builder()
            .method(method)
            .uri(path_and_query)
            .header("Host", "localhost")
            .header("Content-Type", "application/json")
            .header(HEADER_CLIENT, CLI_CLIENT_ID);
        if let Some(sid) = session_id {
            builder = builder.header(HEADER_SESSION_ID, sid);
        }
        if let Some(scope) = self.scope_id.as_deref() {
            builder = builder.header(HEADER_SCOPE, scope);
        }
        if let Some(cwd) = self.cwd.as_deref() {
            builder = builder.header(HEADER_CWD, cwd);
        }
        if let Some(sp) = self.space.as_deref() {
            builder = builder.header(HEADER_SPACE, sp);
        }
        if let Some(rev) = if_match {
            builder = builder.header("If-Match", rev);
        }

        let req = builder.body(Full::new(payload))?;
        let resp = sender.send_request(req).await?;
        let status = resp.status();
        let bytes = resp.into_body().collect().await?.to_bytes();
        let json_val: Value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).to_string()))
        };
        Ok((status, json_val))
    }
}

use kernel_core::limits::MAX_DAEMON_LOG_BYTES;
const DEFAULT_DAEMON_START_TIMEOUT_MS: u64 = 120_000;
const MIN_DAEMON_START_TIMEOUT_MS: u64 = 1_000;
const MAX_DAEMON_START_TIMEOUT_MS: u64 = 600_000;
const ENV_DAEMON_START_TIMEOUT_MS: &str = "CHAOSFOLD_DAEMON_START_TIMEOUT_MS";

fn resolve_daemon_start_timeout(env_val: Option<&str>) -> Duration {
    let ms = env_val
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_DAEMON_START_TIMEOUT_MS)
        .clamp(MIN_DAEMON_START_TIMEOUT_MS, MAX_DAEMON_START_TIMEOUT_MS);
    Duration::from_millis(ms)
}

/// Open `<home>/logs/daemon.log` (rotating to `daemon.log.1` if larger than 5 MiB) for auto-spawned daemon diagnostics.
fn open_daemon_log_files(home: &Path) -> Option<(std::fs::File, std::fs::File)> {
    let logs_dir = home.join("logs");
    std::fs::create_dir_all(&logs_dir).ok()?;
    let log_path = logs_dir.join(format!("{}.log", DAEMON_LOG_NAME));
    if let Ok(meta) = std::fs::metadata(&log_path) {
        if meta.len() >= MAX_DAEMON_LOG_BYTES {
            let rotated = logs_dir.join(format!("{}.log.1", DAEMON_LOG_NAME));
            let _ = std::fs::rename(&log_path, rotated);
        }
    }
    let out_f = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .ok()?;
    let err_f = out_f.try_clone().ok()?;
    Some((out_f, err_f))
}

/// Acquire the exclusive `<home>/run/daemon.instance.lock` file lock and return the held file guard.
/// Both the daemon and offline CLI `Store` owners hold this lock for their entire lifetime to prevent
/// concurrent WAL truncation, sealing, or `cache/index.db` split-brain.
pub fn try_acquire_instance_lock(home: &Path) -> Result<std::fs::File> {
    let run_dir = home.join("run");
    std::fs::create_dir_all(&run_dir)?;
    let path = run_dir.join("daemon.instance.lock");
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&path)?;
    let mut locked = file.try_lock_exclusive().is_ok();
    if !locked {
        // Brief bounded retry absorbs a transient shared flock held for microseconds by a
        // concurrent `is_daemon_running()` probe without masking a live daemon or writer.
        for _ in 0..15 {
            std::thread::sleep(std::time::Duration::from_millis(10));
            if file.try_lock_exclusive().is_ok() {
                locked = true;
                break;
            }
        }
    }
    if !locked {
        anyhow::bail!(
            "{} daemon or another offline CLI writer is actively running for {} (holding run/daemon.instance.lock)",
            kernel_core::branding::APP_NAME,
            home.display()
        );
    }
    Ok(file)
}

/// Return `true` when a running daemon's `/healthz` response indicates a different Chaosfold build
/// than the invoking CLI binary (version mismatch, commit SHA mismatch, or pre-0.1.2 daemon
/// reporting `replica_id` without a `version` field). Lightweight mock servers returning e.g.
/// `{"ok": true}` without `version` or `replica_id` are treated as non-stale.
pub fn is_daemon_version_stale(
    healthz: &Value,
    expected_version: &str,
    expected_sha: &str,
) -> bool {
    let ver = healthz
        .get("version")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(running_ver) = ver {
        if running_ver != expected_version {
            return true;
        }
        let running_sha = healthz
            .get("git_sha")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        return match running_sha {
            Some(sha) if !expected_sha.is_empty() => sha != expected_sha,
            _ => false,
        };
    }
    healthz
        .get("replica_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .is_some_and(|s| !s.is_empty())
}

fn uds_http_response_sync(sock_path: &Path, method: &str, path: &str) -> Result<(u16, String)> {
    use std::io::{Read, Write};
    let mut stream = std::os::unix::net::UnixStream::connect(sock_path)
        .with_context(|| format!("connect UDS {:?}", sock_path))?;
    let io_timeout = Some(Duration::from_millis(1500));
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

fn uds_http_status_sync(sock_path: &Path, method: &str, path: &str) -> Result<u16> {
    uds_http_response_sync(sock_path, method, path).map(|(code, _)| code)
}

/// Synchronously verify that a live daemon on `sock_path` answers HTTP 200 to `GET /healthz`.
pub fn is_uds_healthz_ok(sock_path: &Path) -> bool {
    matches!(uds_http_status_sync(sock_path, "GET", "/healthz"), Ok(200))
}

/// Synchronously fetch `GET /healthz` over UDS and require POSITIVE build-identity equality for
/// both `version` and (when non-empty) `git_sha` (`P1-06`). Rejects empty/incomplete payloads.
pub fn is_uds_healthz_matching_identity(
    sock_path: &Path,
    expected_version: &str,
    expected_sha: &str,
) -> bool {
    let Ok((200, body)) = uds_http_response_sync(sock_path, "GET", "/healthz") else {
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

/// Gracefully stop the live daemon bound to `home`'s own Unix Domain Socket via
/// `POST /api/v1/admin/shutdown` and wait until BOTH `run/daemon.instance.lock` is released AND
/// the UDS socket stops answering `/healthz` (`P1-06`). Never signals an unverified OS PID.
/// Returns `Ok(true)` when a running daemon stopped cleanly, `Ok(false)` when no daemon was
/// running, and `Err(...)` when shutdown failed, was refused, or timed out.
pub fn stop_running_daemon_with_timeout(home: &Path, timeout: Duration) -> Result<bool> {
    let sock_path = resolve_socket_path(home);
    match uds_http_status_sync(&sock_path, "POST", "/api/v1/admin/shutdown") {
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
                return Ok(false);
            }
            return Err(anyhow!(
                "daemon instance lock is held for {} but UDS shutdown socket {:?} is unreachable: {}",
                home.display(),
                sock_path,
                err
            ));
        }
    }
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if !is_daemon_running(home) && !is_uds_healthz_ok(&sock_path) {
            return Ok(true);
        }
        if std::time::Instant::now() >= deadline {
            return Err(anyhow!(
                "timed out after {:?} waiting for daemon to exit and release run/daemon.instance.lock for {}",
                timeout,
                home.display()
            ));
        }
        std::thread::sleep(Duration::from_millis(20));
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

/// Acquire the shared exclusive startup/restart coordination lock (`run/daemon.lock`) for `home`.
pub fn lock_daemon_startup(home: &Path) -> Result<DaemonStartupLock> {
    let run_dir = home.join("run");
    std::fs::create_dir_all(&run_dir)?;
    let lock_path = run_dir.join("daemon.lock");
    let lock_file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&lock_path)
        .context("open daemon.lock")?;
    lock_file
        .lock_exclusive()
        .context("acquire flock on daemon.lock")?;
    Ok(DaemonStartupLock(lock_file))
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

fn is_instance_lock_held(run_dir: &Path) -> bool {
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

fn resolve_daemon_binary() -> PathBuf {
    let cur = std::env::current_exe().ok();
    resolve_daemon_binary_from(cur.as_deref())
}

fn resolve_daemon_binary_from(cur_exe: Option<&Path>) -> PathBuf {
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

#[cfg(test)]
#[path = "uds_client_tests.rs"]
pub(crate) mod tests;
