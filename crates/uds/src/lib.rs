mod errors;
mod lifecycle;

pub use errors::{find_uds_http_error, find_uds_upgrade_required, UdsHttpError};
use errors::format_uds_http_error;

pub use lifecycle::{
    is_daemon_running, is_uds_healthz_matching_identity,
    is_uds_healthz_matching_identity_with_timeout, is_uds_healthz_ok,
    is_uds_healthz_ok_with_timeout, lock_daemon_startup, stop_running_daemon,
    stop_running_daemon_for_upgrade_with_timeout, stop_running_daemon_with_timeout,
    DaemonStartupLock, StopDaemonOutcome,
};
use lifecycle::{is_instance_lock_held, lock_daemon_startup_async, resolve_daemon_binary};
#[cfg(test)]
use lifecycle::resolve_daemon_binary_from;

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
    encode_context_header, CLI_CLIENT_ID, DAEMON_LOCK_CONTENTION_EXIT_CODE, HEADER_CLIENT,
    HEADER_CWD, HEADER_CWD_B64, HEADER_SCOPE, HEADER_SCOPE_B64, HEADER_SESSION_ID, HEADER_SPACE,
    MAX_CONTEXT_HEADER_CWD_BYTES, MAX_CONTEXT_HEADER_SCOPE_BYTES,
};
use serde_json::Value;
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::UnixStream;

/// Outcome of probing the local daemon for dual-mode CLI command dispatch (`SEAM_05`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonDispatchState {
    Compatible,
    NotRunning,
}

/// Lightweight HTTP/1.1 client over the local daemon's Unix Domain Socket (`run/daemon.sock`).
#[derive(Debug, Clone)]
pub struct UdsClient {
    home: PathBuf,
    sock_path: PathBuf,
    scope_id: Option<String>,
    cwd: Option<String>,
    space: Option<String>,
    b64_context_verified: Arc<AtomicBool>,
}

impl UdsClient {
    pub fn new(home: &Path) -> Self {
        Self {
            home: home.to_path_buf(),
            sock_path: resolve_socket_path(home),
            scope_id: None,
            cwd: None,
            space: None,
            b64_context_verified: Arc::new(AtomicBool::new(false)),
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

    /// Single-authority dual-mode CLI dispatch probe (`SEAM_05`): returns `Compatible` when a live
    /// daemon matches this CLI's version/SHA, `NotRunning` when no daemon is reachable, and fails
    /// closed with `Err` when a running daemon is on a stale/mismatched release.
    pub async fn probe_daemon_for_dispatch(&self) -> Result<DaemonDispatchState> {
        if self
            .running_daemon_matches_expected(APP_VERSION, BUILD_GIT_SHA)
            .await?
        {
            Ok(DaemonDispatchState::Compatible)
        } else {
            Ok(DaemonDispatchState::NotRunning)
        }
    }

    /// Probe `/healthz` read-only without spawning or hot-restarting the daemon.
    /// Returns `Ok(false)` when no daemon is reachable, `Ok(true)` when the running daemon matches
    /// the invoking CLI release/SHA, and `Err` when a running daemon is on an older/different
    /// release (refusing to hot-restart with CLI `HOME`/`CHAOSFOLD_SYNC_KEY` env overrides).
    pub async fn running_daemon_matches_cli(&self) -> Result<bool> {
        Ok(matches!(
            self.probe_daemon_for_dispatch().await?,
            DaemonDispatchState::Compatible
        ))
    }

    pub(crate) async fn running_daemon_matches_expected(
        &self,
        expected_version: &str,
        expected_sha: &str,
    ) -> Result<bool> {
        let Some(val) = self.healthz_json_with_retry(1500, 3, 100).await else {
            return Ok(false);
        };
        if is_daemon_version_stale(&val, expected_version, expected_sha) {
            let daemon_ver = val
                .get("version")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let daemon_sha = val
                .get("git_sha")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            return Err(anyhow!(
                "running daemon for {} is on release {} ({}) instead of CLI release {} ({}); refusing to hot-restart with CLI environment — restart the daemon explicitly with your intended environment (`{} serve --restart-if-running`) and retry",
                self.home.display(),
                daemon_ver,
                daemon_sha,
                expected_version,
                expected_sha,
                CLI_BIN
            ));
        }
        if healthz_supports_b64_context(&val) {
            self.b64_context_verified.store(true, Ordering::Release);
        }
        Ok(true)
    }

    pub(crate) async fn healthz_with_retry(
        &self,
        timeout_ms: u64,
        lock_retries: usize,
        retry_delay_ms: u64,
    ) -> bool {
        self.healthz_json_with_retry(timeout_ms, lock_retries, retry_delay_ms)
            .await
            .is_some()
    }

    async fn healthz_json_with_retry(
        &self,
        timeout_ms: u64,
        lock_retries: usize,
        retry_delay_ms: u64,
    ) -> Option<Value> {
        if let Some(val) = self.healthz_json_once(timeout_ms).await {
            return Some(val);
        }
        if !is_daemon_running(&self.home) {
            return None;
        }
        for _ in 0..lock_retries {
            tokio::time::sleep(Duration::from_millis(retry_delay_ms)).await;
            if let Some(val) = self.healthz_json_once(timeout_ms).await {
                return Some(val);
            }
        }
        None
    }

    async fn healthz_json_once(&self, timeout_ms: u64) -> Option<Value> {
        // `/healthz` is intentionally context-free so non-ASCII workspace paths or scopes never
        // break health/version probes (`S6_02`).
        let req = UdsRawRequest {
            method: Method::GET,
            path_and_query: "/healthz",
            body: None,
            session_id: None,
            if_match: None,
            encoded_scope: None,
            encoded_cwd: None,
            include_space: false,
        };
        match tokio::time::timeout(
            Duration::from_millis(timeout_ms),
            self.send_uds_http_request(req),
        )
        .await
        {
            Ok(Ok((StatusCode::OK, val))) => Some(val),
            _ => None,
        }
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
        spec: WaitHealthySpec<'_>,
        mut spawned: Option<std::process::Child>,
    ) -> Result<()> {
        let deadline = tokio::time::Instant::now() + spec.total_timeout;
        let mut attempt = 0u64;
        let mut spawn_attempts: usize = usize::from(spawned.is_some());
        let mut exited_under_lock_contention = false;
        let mut last_stale_version: Option<String> = None;
        while tokio::time::Instant::now() < deadline {
            let step_ms = spec
                .base_delay
                .as_millis()
                .saturating_add((attempt * 25) as u128)
                .min(250) as u64;
            let sleep_dur = Duration::from_millis(step_ms)
                .min(deadline.saturating_duration_since(tokio::time::Instant::now()));
            tokio::time::sleep(sleep_dur).await;
            attempt += 1;
            let probe_ms = deadline
                .saturating_duration_since(tokio::time::Instant::now())
                .as_millis()
                .clamp(1, 1500) as u64;
            if let Some(val) = self.healthz_json_once(probe_ms).await {
                if !is_daemon_version_stale(&val, spec.expected_version, spec.expected_sha) {
                    if healthz_supports_b64_context(&val) {
                        self.b64_context_verified.store(true, Ordering::Release);
                    }
                    return Ok(());
                }
                last_stale_version = Some(format!(
                    "version={:?}, git_sha={:?}",
                    val.get("version").and_then(Value::as_str),
                    val.get("git_sha").and_then(Value::as_str)
                ));
            }
            if self.poll_spawned_daemon_exit(&spec, &mut spawned, spawn_attempts)? {
                exited_under_lock_contention = true;
            }
            let can_spawn = spawn_attempts == 0
                || (exited_under_lock_contention
                    && spawn_attempts < MAX_LOCK_CONTENTION_SPAWN_ATTEMPTS);
            if spawned.is_none()
                && can_spawn
                && tokio::time::Instant::now() < deadline
                && !is_instance_lock_held(spec.run_dir)
            {
                spawned = self.spawn_daemon_if_needed(spec.daemon_exe, spec.run_dir)?;
                if spawned.is_some() {
                    spawn_attempts += 1;
                    exited_under_lock_contention = false;
                }
            }
        }
        Err(self.format_daemon_start_timeout(
            spec.daemon_exe,
            spec.expected_version,
            spec.expected_sha,
            last_stale_version,
        ))
    }

    fn poll_spawned_daemon_exit(
        &self,
        spec: &WaitHealthySpec<'_>,
        spawned: &mut Option<std::process::Child>,
        spawn_attempts: usize,
    ) -> Result<bool> {
        let Some(exit_status) = spawned.as_mut().and_then(|c| c.try_wait().ok().flatten()) else {
            return Ok(false);
        };
        *spawned = None;
        if !exit_status.success() {
            let contended = exit_status.code() == Some(DAEMON_LOCK_CONTENTION_EXIT_CODE)
                || is_instance_lock_held(spec.run_dir);
            if contended && spawn_attempts < MAX_LOCK_CONTENTION_SPAWN_ATTEMPTS {
                return Ok(true);
            }
            return Err(anyhow!(
                "daemon {:?} exited with {} before becoming healthy on {:?}",
                spec.daemon_exe,
                exit_status,
                self.sock_path
            ));
        }
        Ok(false)
    }

    async fn stop_stale_daemon_before_restart(
        &self,
        run_dir: &Path,
        deadline: std::time::Instant,
        total_timeout: Duration,
    ) -> Result<()> {
        let remaining_for_stop = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining_for_stop.is_zero() {
            return Err(anyhow!(
                "timed out after {:?} before stopping stale daemon for {}",
                total_timeout,
                self.home.display()
            ));
        }
        let stop_home = self.home.clone();
        let stop_timeout = remaining_for_stop.min(Duration::from_secs(10));
        let stop_res = tokio::task::spawn_blocking(move || {
            stop_running_daemon_with_timeout(&stop_home, stop_timeout)
        })
        .await
        .map_err(|e| anyhow!("daemon shutdown task failed: {e}"))?;
        match stop_res {
            Ok(true) if !is_instance_lock_held(run_dir) => Ok(()),
            Ok(_) => Err(anyhow!(
                "failed to stop stale daemon for {} (instance lock still held or UDS shutdown did not complete)",
                self.home.display()
            )),
            Err(err) => Err(err.context("failed to stop stale daemon before hot-restart")),
        }
    }

    pub(crate) async fn ensure_daemon_running_with_expected(
        &self,
        daemon_exe: &Path,
        total_timeout: Duration,
        base_delay: Duration,
        expected_version: &str,
        expected_sha: &str,
    ) -> Result<()> {
        let deadline = std::time::Instant::now() + total_timeout;
        let fast_probe_ms = total_timeout.as_millis().min(1500) as u64;
        if fast_probe_ms > 0 {
            if let Some(val) = self.healthz_json_once(fast_probe_ms).await {
                if !is_daemon_version_stale(&val, expected_version, expected_sha) {
                    return Ok(());
                }
            }
        }

        let _startup_lock = lock_daemon_startup_async(&self.home, deadline, base_delay).await?;
        let run_dir = self.home.join("run");

        let remaining_after_lock = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining_after_lock.is_zero() {
            return Err(anyhow!(
                "timed out after {:?} waiting to start daemon for {}",
                total_timeout,
                self.home.display()
            ));
        }

        // Double-checked locking after acquiring flock; hot-restart once if daemon build drifted.
        let probe_ms = remaining_after_lock.as_millis().clamp(1, 1500) as u64;
        if let Some(val) = self.healthz_json_once(probe_ms).await {
            if !is_daemon_version_stale(&val, expected_version, expected_sha) {
                return Ok(());
            }
            self.stop_stale_daemon_before_restart(&run_dir, deadline, total_timeout)
                .await?;
        }

        let remaining_before_spawn = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining_before_spawn.is_zero() {
            return Err(anyhow!(
                "timed out after {:?} before spawning daemon for {}",
                total_timeout,
                self.home.display()
            ));
        }
        let spawned = self.spawn_daemon_if_needed(daemon_exe, &run_dir)?;
        let remaining_timeout = deadline.saturating_duration_since(std::time::Instant::now());
        let spec = WaitHealthySpec {
            daemon_exe,
            run_dir: &run_dir,
            total_timeout: remaining_timeout,
            base_delay,
            expected_version,
            expected_sha,
        };
        self.wait_for_daemon_healthy(spec, spawned).await
    }

    /// Send an HTTP/1.1 request over the local daemon UDS and fail closed on any non-2xx status.
    /// This is the default safe entry point for CLI and agent callers.
    pub async fn request_ok(
        &self,
        method: Method,
        path_and_query: &str,
        body: Option<Value>,
        session_id: Option<&str>,
        if_match: Option<&str>,
    ) -> Result<Value> {
        let (status, val) = self
            .request_raw(method, path_and_query, body, session_id, if_match)
            .await?;
        if status.is_success() {
            return Ok(val);
        }
        Err(format_uds_http_error(status, &val))
    }

    /// Low-level HTTP/1.1 UDS request returning the raw `(StatusCode, Value)` without enforcing
    /// HTTP 2xx success. Restricted by `ARCH-E016` to allowlisted status-inspecting callers.
    pub async fn request_raw(
        &self,
        method: Method,
        path_and_query: &str,
        body: Option<Value>,
        session_id: Option<&str>,
        if_match: Option<&str>,
    ) -> Result<(StatusCode, Value)> {
        let (encoded_scope, encoded_cwd) = self.prepare_context_headers().await?;
        self.send_uds_http_request(UdsRawRequest {
            method,
            path_and_query,
            body,
            session_id,
            if_match,
            encoded_scope,
            encoded_cwd,
            include_space: true,
        })
        .await
    }

    async fn ensure_b64_context_headers_supported(&self) -> Result<()> {
        if self.b64_context_verified.load(Ordering::Acquire) {
            return Ok(());
        }
        let Some(val) = self.healthz_json_once(1500).await else {
            return Err(anyhow!(
                "cannot verify daemon support for UTF-8 context headers on {:?}",
                self.sock_path
            ));
        };
        if !healthz_supports_b64_context(&val) {
            return Err(anyhow!(
                "running daemon for {} does not support UTF-8 companion headers (X-Kernel-*-B64); restart the daemon (`{} serve --restart-if-running`) and retry",
                self.home.display(),
                CLI_BIN
            ));
        }
        self.b64_context_verified.store(true, Ordering::Release);
        Ok(())
    }

    async fn prepare_context_headers(
        &self,
    ) -> Result<(Option<(&'static str, String)>, Option<(&'static str, String)>)> {
        let encoded_scope = self
            .scope_id
            .as_deref()
            .map(|s| {
                encode_context_header(
                    HEADER_SCOPE,
                    HEADER_SCOPE_B64,
                    s,
                    MAX_CONTEXT_HEADER_SCOPE_BYTES,
                )
                .map_err(|e| anyhow!(e))
            })
            .transpose()?;
        let encoded_cwd = self
            .cwd
            .as_deref()
            .map(|c| {
                encode_context_header(
                    HEADER_CWD,
                    HEADER_CWD_B64,
                    c,
                    MAX_CONTEXT_HEADER_CWD_BYTES,
                )
                .map_err(|e| anyhow!(e))
            })
            .transpose()?;
        let uses_b64 = encoded_scope
            .as_ref()
            .is_some_and(|(k, _)| *k == HEADER_SCOPE_B64)
            || encoded_cwd
                .as_ref()
                .is_some_and(|(k, _)| *k == HEADER_CWD_B64);
        if uses_b64 {
            self.ensure_b64_context_headers_supported().await?;
        }
        Ok((encoded_scope, encoded_cwd))
    }

    async fn send_uds_http_request(&self, req_spec: UdsRawRequest<'_>) -> Result<(StatusCode, Value)> {
        let stream = UnixStream::connect(&self.sock_path)
            .await
            .with_context(|| format!("connect UDS {:?}", self.sock_path))?;
        let io = TokioIo::new(stream);
        let (mut sender, conn) = http1::handshake(io).await?;
        tokio::spawn(async move {
            let _ = conn.await;
        });

        let payload = match req_spec.body {
            Some(v) => Bytes::from(serde_json::to_vec(&v)?),
            None => Bytes::new(),
        };

        let mut builder = Request::builder()
            .method(req_spec.method)
            .uri(req_spec.path_and_query)
            .header("Host", "localhost")
            .header("Content-Type", "application/json")
            .header(HEADER_CLIENT, CLI_CLIENT_ID);
        if let Some(sid) = req_spec.session_id {
            builder = builder.header(HEADER_SESSION_ID, sid);
        }
        if let Some((k, v)) = req_spec.encoded_scope {
            builder = builder.header(k, v);
        }
        if let Some((k, v)) = req_spec.encoded_cwd {
            builder = builder.header(k, v);
        }
        if req_spec.include_space {
            if let Some(sp) = self.space.as_deref() {
                builder = builder.header(HEADER_SPACE, sp);
            }
        }
        if let Some(rev) = req_spec.if_match {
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

struct WaitHealthySpec<'a> {
    daemon_exe: &'a Path,
    run_dir: &'a Path,
    total_timeout: Duration,
    base_delay: Duration,
    expected_version: &'a str,
    expected_sha: &'a str,
}

struct UdsRawRequest<'a> {
    method: Method,
    path_and_query: &'a str,
    body: Option<Value>,
    session_id: Option<&'a str>,
    if_match: Option<&'a str>,
    encoded_scope: Option<(&'static str, String)>,
    encoded_cwd: Option<(&'static str, String)>,
    include_space: bool,
}

fn healthz_supports_b64_context(val: &Value) -> bool {
    val.get("b64_context_headers")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

use kernel_core::limits::MAX_DAEMON_LOG_BYTES;
const DEFAULT_DAEMON_START_TIMEOUT_MS: u64 = 120_000;
const MIN_DAEMON_START_TIMEOUT_MS: u64 = 1_000;
const MAX_DAEMON_START_TIMEOUT_MS: u64 = 600_000;
const MAX_LOCK_CONTENTION_SPAWN_ATTEMPTS: usize = 3;
const ENV_DAEMON_START_TIMEOUT_MS: &str = "CHAOSFOLD_DAEMON_START_TIMEOUT_MS";

/// Resolve the configured daemon startup/restart readiness deadline from
/// `CHAOSFOLD_DAEMON_START_TIMEOUT_MS` (shared by UDS auto-start and self-updater restarts).
pub fn daemon_start_timeout() -> Duration {
    resolve_daemon_start_timeout(std::env::var(ENV_DAEMON_START_TIMEOUT_MS).ok().as_deref())
}

/// Resolve a daemon startup/restart readiness deadline from an optional env value
/// (shared by UDS auto-start and self-updater restarts, clamped to `[1s, 600s]`).
pub fn resolve_daemon_start_timeout(env_val: Option<&str>) -> Duration {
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

#[cfg(test)]
#[path = "uds_client_tests.rs"]
pub(crate) mod tests;
