use anyhow::{Context, Result};
use kernel_core::branding::{CLI_BIN, DAEMON_LOG_NAME, ENV_HOME, PLUGIN_NAME};
use kernel_core::protocol::DAEMON_LOCK_CONTENTION_EXIT_CODE;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const MAX_RESTART_SPAWN_ATTEMPTS: usize = 3;
const ENV_DAEMON_START_TIMEOUT_MS: &str = "CHAOSFOLD_DAEMON_START_TIMEOUT_MS";

pub(super) struct TempDirCleanup(pub PathBuf);

impl Drop for TempDirCleanup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct TempFileCleanup {
    path: PathBuf,
    armed: bool,
}

impl TempFileCleanup {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempFileCleanup {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

pub(super) struct StagedBinary {
    tmp_path: PathBuf,
    armed: bool,
}

impl Drop for StagedBinary {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.tmp_path);
        }
    }
}

struct InstalledBinaryRollback {
    dst: PathBuf,
    bak: Option<PathBuf>,
    armed: bool,
}

impl InstalledBinaryRollback {
    fn commit(mut self) {
        self.armed = false;
        if let Some(bak) = self.bak.take() {
            let _ = fs::remove_file(bak);
        }
    }

    fn rollback_in_place(&mut self) -> Result<&'static str> {
        self.armed = false;
        if let Some(bak) = self.bak.take() {
            fs::rename(&bak, &self.dst).context("restore previous binary from backup")?;
            Ok("restored previous binary from backup")
        } else {
            let _ = fs::remove_file(&self.dst);
            Ok("removed newly installed binary")
        }
    }

    fn rollback(mut self) -> Result<&'static str> {
        self.rollback_in_place()
    }
}

impl Drop for InstalledBinaryRollback {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.rollback_in_place();
        }
    }
}

pub(super) struct PostUpdateOps {
    pub daemon_stopped: bool,
    pub daemon_restarted: bool,
    pub refreshed_hosts: Vec<String>,
    pub hooks_changed_hosts: Vec<String>,
    pub host_refresh_error: Option<String>,
}

/// Parse `<bin> <version> [(<git_sha>)]` printed by Clap's `--version`.
pub fn parse_cli_version_output(stdout: &str) -> Option<(String, Option<String>)> {
    let line = stdout.lines().map(str::trim).find(|l| !l.is_empty())?;
    let mut parts = line.split_whitespace();
    let _name = parts.next()?;
    let version = parts.next()?.trim_start_matches('v').to_string();
    if version.is_empty() {
        return None;
    }
    let sha = parts
        .next()
        .map(|s| s.trim_matches(|c| c == '(' || c == ')').trim().to_string())
        .filter(|s| !s.is_empty());
    Some((version, sha))
}

/// Smoke-test a candidate or installed CLI binary via `--version` and verify its reported
/// version (and git SHA when both expected and observed SHAs are concrete), returning the
/// observed `(version, sha)` pair (`S6_06`).
pub(super) fn verify_binary_version(
    bin: &Path,
    expected_version: &str,
    expected_sha: Option<&str>,
) -> Result<(String, Option<String>)> {
    let out = Command::new(bin)
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("failed to execute `{}` --version smoke test", bin.display()))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        anyhow::bail!(
            "`{}` --version exited with {}: {}",
            bin.display(),
            out.status,
            stderr.trim()
        );
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let (obs_ver, obs_sha) = parse_cli_version_output(&stdout).ok_or_else(|| {
        anyhow::anyhow!(
            "`{}` --version returned unparseable output: '{}'",
            bin.display(),
            stdout.trim()
        )
    })?;
    let exp_ver = expected_version.trim().trim_start_matches('v');
    if obs_ver != exp_ver {
        anyhow::bail!(
            "`{}` reports version '{}' instead of expected '{}'",
            bin.display(),
            obs_ver,
            exp_ver
        );
    }
    if let (Some(exp), Some(obs)) = (
        expected_sha
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("unknown")),
        obs_sha
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("unknown")),
    ) {
        if obs != exp {
            anyhow::bail!(
                "`{}` reports git SHA '{}' instead of expected '{}'",
                bin.display(),
                obs,
                exp
            );
        }
    }
    Ok((obs_ver, obs_sha))
}

fn spawn_updated_daemon(home: &Path, dst_bin: &Path) -> Option<std::process::Child> {
    let logs_dir = home.join("logs");
    let _ = fs::create_dir_all(&logs_dir);
    let log_path = logs_dir.join(format!("{}.log", DAEMON_LOG_NAME));
    let mut cmd = Command::new(dst_bin);
    cmd.arg("serve")
        .arg("--home")
        .arg(home)
        .stdin(Stdio::null())
        .stdout(open_daemon_stdio(&log_path))
        .stderr(open_daemon_stdio(&log_path));
    cmd.spawn().ok()
}

fn open_daemon_stdio(log_path: &Path) -> Stdio {
    match fs::OpenOptions::new().create(true).append(true).open(log_path) {
        Ok(f) => Stdio::from(f),
        Err(_) => Stdio::null(),
    }
}

fn healthz_matches_expected(
    sock_path: &Path,
    expected_identity: Option<(&str, &str)>,
    probe_timeout: Duration,
) -> bool {
    let bounded = probe_timeout.clamp(Duration::from_millis(1), Duration::from_millis(1500));
    match expected_identity {
        Some((ver, sha)) => {
            kernel_uds::is_uds_healthz_matching_identity_with_timeout(sock_path, ver, sha, bounded)
        }
        None => kernel_uds::is_uds_healthz_ok_with_timeout(sock_path, bounded),
    }
}

fn cleanup_failed_spawned_child(spawned: &mut Option<std::process::Child>) {
    if let Some(mut child) = spawned.take() {
        if matches!(child.try_wait(), Ok(None)) {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

pub(crate) fn restart_updated_daemon_with_deadline_locked(
    home: &Path,
    dst_bin: &Path,
    expected_identity: Option<(&str, &str)>,
    total_timeout: Duration,
    poll_ms: u64,
    _startup_lock: &kernel_uds::DaemonStartupLock,
) -> bool {
    let sock_path = kernel_core::config::resolve_socket_path(home);
    let deadline = Instant::now() + total_timeout;
    let poll_step = Duration::from_millis(poll_ms.max(1));
    let mut spawned: Option<std::process::Child> = None;
    let mut spawn_attempts: usize = 0;
    let mut exited_under_lock_contention = false;

    loop {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            break;
        }
        if healthz_matches_expected(&sock_path, expected_identity, rem) {
            if let Some(ref mut child) = spawned {
                let _ = child.try_wait();
            }
            return true;
        }
        let can_spawn = spawn_attempts == 0
            || (exited_under_lock_contention && spawn_attempts < MAX_RESTART_SPAWN_ATTEMPTS);
        if spawned.is_none()
            && can_spawn
            && Instant::now() < deadline
            && !kernel_uds::is_daemon_running(home)
        {
            spawned = spawn_updated_daemon(home, dst_bin);
            if spawned.is_some() {
                spawn_attempts += 1;
                exited_under_lock_contention = false;
            }
        }
        let rem_sleep = deadline.saturating_duration_since(Instant::now());
        if rem_sleep.is_zero() {
            break;
        }
        std::thread::sleep(poll_step.min(rem_sleep));
        if let Some(status) = spawned.as_mut().and_then(|c| c.try_wait().ok().flatten()) {
            spawned = None;
            if !status.success() {
                let contended = status.code() == Some(DAEMON_LOCK_CONTENTION_EXIT_CODE)
                    || kernel_uds::is_daemon_running(home);
                if contended && spawn_attempts < MAX_RESTART_SPAWN_ATTEMPTS {
                    exited_under_lock_contention = true;
                } else {
                    return false;
                }
            } else if !kernel_uds::is_daemon_running(home) {
                return false;
            }
        }
    }
    cleanup_failed_spawned_child(&mut spawned);
    false
}

pub(crate) fn restart_updated_daemon_verified_locked(
    home: &Path,
    dst_bin: &Path,
    expected_identity: Option<(&str, &str)>,
    max_polls: usize,
    poll_ms: u64,
    startup_lock: &kernel_uds::DaemonStartupLock,
) -> bool {
    let total_ms = (max_polls as u64).saturating_mul(poll_ms.max(1));
    restart_updated_daemon_with_deadline_locked(
        home,
        dst_bin,
        expected_identity,
        Duration::from_millis(total_ms),
        poll_ms,
        startup_lock,
    )
}

pub fn restart_updated_daemon_verified(
    home: &Path,
    dst_bin: &Path,
    expected_identity: Option<(&str, &str)>,
    max_polls: usize,
    poll_ms: u64,
) -> bool {
    let Ok(startup_lock) = kernel_uds::lock_daemon_startup(home) else {
        return false;
    };
    restart_updated_daemon_verified_locked(
        home,
        dst_bin,
        expected_identity,
        max_polls,
        poll_ms,
        &startup_lock,
    )
}

pub fn restart_updated_daemon(
    home: &Path,
    dst_bin: &Path,
    max_polls: usize,
    poll_ms: u64,
) -> bool {
    restart_updated_daemon_verified(home, dst_bin, None, max_polls, poll_ms)
}

pub(super) fn stage_sign_and_verify_binary(
    src: &Path,
    dst: &Path,
    expected_version: &str,
    expected_sha: &str,
) -> Result<StagedBinary> {
    let parent = dst.parent().unwrap_or(Path::new("."));
    let file_name = dst
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(CLI_BIN);
    let tmp = parent.join(format!(".{}.install.{}", file_name, std::process::id()));
    let _ = fs::remove_file(&tmp);
    let staged = StagedBinary {
        tmp_path: tmp.clone(),
        armed: true,
    };

    fs::copy(src, &tmp).context("failed to copy release binary")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755))
            .context("failed to chmod release binary")?;
    }
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("xattr")
            .args(["-d", "com.apple.quarantine"])
            .arg(&tmp)
            .output();
        let sign_out = Command::new("codesign")
            .args(["-s", "-", "-f"])
            .arg(&tmp)
            .output()
            .context("failed to invoke macOS codesign")?;
        if !sign_out.status.success() {
            let stderr = String::from_utf8_lossy(&sign_out.stderr);
            anyhow::bail!("macOS codesign failed: {}", stderr.trim());
        }
    }
    verify_binary_version(&tmp, expected_version, Some(expected_sha))
        .context("staged binary failed pre-swap --version smoke test")?;
    Ok(staged)
}

impl StagedBinary {
    fn install_with_backup(mut self, dst: &Path) -> Result<InstalledBinaryRollback> {
        let mut bak_cleanup: Option<TempFileCleanup> = None;
        let bak = if dst.exists() {
            let parent = dst.parent().unwrap_or(Path::new("."));
            let file_name = dst
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(CLI_BIN);
            let bak_path = parent.join(format!(".{}.bak.{}", file_name, std::process::id()));
            let _ = fs::remove_file(&bak_path);
            let cleanup = TempFileCleanup {
                path: bak_path.clone(),
                armed: true,
            };
            fs::copy(dst, &bak_path).context("failed to back up prior installed binary")?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&bak_path, fs::Permissions::from_mode(0o755));
            }
            bak_cleanup = Some(cleanup);
            Some(bak_path)
        } else {
            None
        };
        fs::rename(&self.tmp_path, dst).context("failed to atomically replace installed binary")?;
        self.armed = false;
        if let Some(ref mut c) = bak_cleanup {
            c.disarm();
        }
        Ok(InstalledBinaryRollback {
            dst: dst.to_path_buf(),
            bak,
            armed: true,
        })
    }
}

fn resolve_host_config_dir(
    env_lookup: &dyn Fn(&str) -> Option<String>,
    env_key: &str,
    fallback: PathBuf,
) -> PathBuf {
    env_lookup(env_key)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or(fallback)
}

struct HostConfigDirs {
    claude: PathBuf,
    antigravity: PathBuf,
    codex: PathBuf,
    cursor: PathBuf,
}

fn resolve_host_config_dirs(
    user_home: &Path,
    env_lookup: &dyn Fn(&str) -> Option<String>,
) -> HostConfigDirs {
    HostConfigDirs {
        claude: resolve_host_config_dir(env_lookup, "CLAUDE_CONFIG_DIR", user_home.join(".claude")),
        antigravity: user_home
            .join(".gemini")
            .join("config")
            .join("plugins")
            .join(PLUGIN_NAME),
        codex: resolve_host_config_dir(env_lookup, "CODEX_HOME", user_home.join(".codex")),
        cursor: resolve_host_config_dir(env_lookup, "CURSOR_CONFIG_DIR", user_home.join(".cursor")),
    }
}

type TrackedHost = (&'static str, PathBuf, Option<Vec<u8>>);

fn collect_installed_hosts(dirs: &HostConfigDirs) -> (Vec<&'static str>, Vec<TrackedHost>) {
    let candidates = [
        (
            dirs.claude.join("skills").join(PLUGIN_NAME).join("SKILL.md"),
            "--claude",
            "claude",
            dirs.claude.join("settings.json"),
        ),
        (
            dirs.antigravity.join("plugin.json"),
            "--antigravity",
            "antigravity",
            dirs.antigravity.join("hooks.json"),
        ),
        (
            dirs.codex.join("skills").join(PLUGIN_NAME).join("SKILL.md"),
            "--codex",
            "codex",
            dirs.codex.join("hooks.json"),
        ),
        (
            dirs.cursor.join("skills").join(PLUGIN_NAME).join("SKILL.md"),
            "--cursor",
            "cursor",
            dirs.cursor.join("hooks.json"),
        ),
    ];
    let mut flags = Vec::new();
    let mut tracked = Vec::new();
    for (marker, flag, name, hook_file) in candidates {
        if marker.is_file() {
            flags.push(flag);
            let before = fs::read(&hook_file).ok();
            tracked.push((name, hook_file, before));
        }
    }
    (flags, tracked)
}

fn refresh_installed_global_hosts(
    home: &Path,
    user_home: &Path,
    new_cli_bin: &Path,
    dirs: &HostConfigDirs,
) -> (Vec<String>, Vec<String>, Option<String>) {
    let (flags, tracked) = collect_installed_hosts(dirs);
    if flags.is_empty() {
        return (Vec::new(), Vec::new(), None);
    }

    let mut cmd = Command::new(new_cli_bin);
    cmd.arg("install");
    for flag in &flags {
        cmd.arg(flag);
    }
    cmd.env("HOME", user_home);
    cmd.env(ENV_HOME, home);
    cmd.env("CLAUDE_CONFIG_DIR", &dirs.claude);
    cmd.env("CODEX_HOME", &dirs.codex);
    cmd.env("CURSOR_CONFIG_DIR", &dirs.cursor);
    match cmd.output() {
        Ok(out) if out.status.success() => {
            let names: Vec<String> = tracked.iter().map(|(n, _, _)| (*n).to_string()).collect();
            let changed: Vec<String> = tracked
                .into_iter()
                .filter_map(|(name, hook_file, before)| {
                    let after = fs::read(&hook_file).ok();
                    (after != before).then(|| name.to_string())
                })
                .collect();
            (names, changed, None)
        }
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let stdout = String::from_utf8_lossy(&out.stdout);
            let detail = if !stderr.trim().is_empty() {
                stderr.trim()
            } else {
                stdout.trim()
            };
            let msg = if detail.is_empty() {
                format!("`{} install` exited with {}", CLI_BIN, out.status)
            } else {
                format!("`{} install` exited with {}: {}", CLI_BIN, out.status, detail)
            };
            (Vec::new(), Vec::new(), Some(msg))
        }
        Err(err) => (
            Vec::new(),
            Vec::new(),
            Some(format!("failed to invoke `{} install`: {}", CLI_BIN, err)),
        ),
    }
}

fn format_rollback_suffix(rollback_guard: Option<InstalledBinaryRollback>) -> String {
    match rollback_guard {
        Some(guard) => match guard.rollback() {
            Ok(note) => format!(" ({})", note),
            Err(rb_err) => format!(" (rollback failed: {})", rb_err),
        },
        None => String::new(),
    }
}

pub(super) fn activate_restart_and_refresh_hosts(
    home: &Path,
    user_home: &Path,
    staged: Option<StagedBinary>,
    dst_bin: &Path,
    expected_identity: (&str, &str),
    env_lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<PostUpdateOps> {
    let dirs = resolve_host_config_dirs(user_home, env_lookup);
    let restart_timeout =
        kernel_uds::resolve_daemon_start_timeout(env_lookup(ENV_DAEMON_START_TIMEOUT_MS).as_deref());
    let (daemon_stopped, daemon_restarted) = {
        let startup_lock =
            kernel_uds::lock_daemon_startup(home).context("acquire daemon startup lock")?;
        // Atomically stage + sign + rename the unified binary BEFORE signaling the running daemon,
        // so macOS `launchd` KeepAlive (if present) immediately launches the updated binary.
        let rollback_guard = match staged {
            Some(s) => Some(s.install_with_backup(dst_bin)?),
            None => None,
        };
        let stop_timeout = Duration::from_secs(10)
            .min(restart_timeout / 2)
            .max(Duration::from_millis(250));
        let (daemon_stopped, daemon_restarted) = match kernel_uds::stop_running_daemon_for_upgrade_with_timeout(
            home,
            stop_timeout,
        ) {
            Ok(kernel_uds::StopDaemonOutcome::NotRunning) => (false, false),
            Ok(
                kernel_uds::StopDaemonOutcome::Stopped
                | kernel_uds::StopDaemonOutcome::ShutdownAcknowledgedLockHeld,
            ) => {
                // Reconcile replacement readiness across the full configured `restart_timeout`
                // whether the old daemon exited cleanly OR `launchd` KeepAlive immediately
                // relaunched the replacement binary into cold `Store::open`.
                let restarted = restart_updated_daemon_with_deadline_locked(
                    home,
                    dst_bin,
                    Some(expected_identity),
                    restart_timeout,
                    25,
                    &startup_lock,
                );
                (true, restarted)
            }
            Err(err) => {
                let rb = format_rollback_suffix(rollback_guard);
                return Err(err.context(format!(
                    "stopping the running daemon failed{}; stop the old daemon manually and retry",
                    rb
                )));
            }
        };
        if daemon_stopped && !daemon_restarted {
            let rb = format_rollback_suffix(rollback_guard);
            anyhow::bail!(
                "stopped previous daemon, but replacement daemon did not become healthy with expected release {} ({}){}",
                expected_identity.0,
                expected_identity.1,
                rb
            );
        }
        if let Some(guard) = rollback_guard {
            guard.commit();
        }
        (daemon_stopped, daemon_restarted)
    };
    let (refreshed_hosts, hooks_changed_hosts, host_refresh_error) =
        refresh_installed_global_hosts(home, user_home, dst_bin, &dirs);
    Ok(PostUpdateOps {
        daemon_stopped,
        daemon_restarted,
        refreshed_hosts,
        hooks_changed_hosts,
        host_refresh_error,
    })
}
