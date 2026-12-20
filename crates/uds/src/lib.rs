use anyhow::{anyhow, Context, Result};
use bytes::Bytes;
use fs2::FileExt;
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use kernel_core::branding::{CLI_BIN, DAEMON_LOG_NAME};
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

    async fn healthz_once(&self, timeout_ms: u64) -> bool {
        matches!(
            tokio::time::timeout(
                Duration::from_millis(timeout_ms),
                self.request(Method::GET, "/healthz", None, None, None),
            )
            .await,
            Ok(Ok((StatusCode::OK, _)))
        )
    }

    /// Ensure the local daemon is running, lazily spawning it guarded by OS `flock`
    /// so concurrent agents never race on startup. Uses a generous deadline (default 120s,
    /// overridable via `CHAOSFOLD_DAEMON_START_TIMEOUT_MS`) so large schema upgrades and
    /// index rebuilds do not trigger premature timeouts.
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
        if self.healthz_once(1500).await {
            return Ok(());
        }

        let run_dir = self.home.join("run");
        std::fs::create_dir_all(&run_dir)?;
        let lock_path = run_dir.join("daemon.lock");
        let open_lock_res = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&lock_path);
        let lock_file = open_lock_res.context("open daemon.lock")?;
        lock_file
            .lock_exclusive()
            .context("acquire flock on daemon.lock")?;

        // Double-checked locking after acquiring flock
        if self.healthz_once(1500).await {
            let _ = lock_file.unlock();
            return Ok(());
        }

        // Only spawn a new daemon if no live daemon process currently holds `daemon.instance.lock`
        let mut spawned = if !is_instance_lock_held(&run_dir) {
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
            Some(
                cmd.spawn()
                    .with_context(|| format!("failed to spawn daemon binary {:?}", daemon_exe))?,
            )
        } else {
            None
        };

        let deadline = tokio::time::Instant::now() + total_timeout;
        let mut attempt = 0u64;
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
            if self.healthz_once(1500).await {
                let _ = lock_file.unlock();
                return Ok(());
            }
            if let Some(child) = spawned.as_mut() {
                if let Ok(Some(exit_status)) = child.try_wait() {
                    if !exit_status.success() && !is_instance_lock_held(&run_dir) {
                        let _ = lock_file.unlock();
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
        }

        let _ = lock_file.unlock();
        Err(anyhow!(
            "timed out waiting for daemon {:?} to become healthy on {:?}",
            daemon_exe,
            self.sock_path
        ))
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

const MAX_DAEMON_LOG_BYTES: u64 = 5 * 1024 * 1024;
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
    if file.try_lock_exclusive().is_err() {
        anyhow::bail!(
            "{} daemon or another offline CLI writer is actively running for {} (holding run/daemon.instance.lock)",
            kernel_core::branding::APP_NAME,
            home.display()
        );
    }
    Ok(file)
}

/// Return `true` when a live daemon or offline writer currently holds `<home>/run/daemon.instance.lock`.
pub fn is_daemon_running(home: &Path) -> bool {
    is_instance_lock_held(&home.join("run"))
}

fn is_instance_lock_held(run_dir: &Path) -> bool {
    let path = run_dir.join("daemon.instance.lock");
    let Ok(file) = OpenOptions::new().read(true).write(true).open(path) else {
        return false;
    };
    match file.try_lock_exclusive() {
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
