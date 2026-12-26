use anyhow::{Context, Result};
use kernel_core::branding::{CLI_BIN, DAEMON_LOG_NAME, ENV_HOME, PLUGIN_NAME};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub(super) struct TempDirCleanup(pub PathBuf);

impl Drop for TempDirCleanup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct TempFileCleanup(PathBuf);

impl Drop for TempFileCleanup {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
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
) -> bool {
    match expected_identity {
        Some((ver, sha)) => kernel_uds::is_uds_healthz_matching_identity(sock_path, ver, sha),
        None => kernel_uds::is_uds_healthz_ok(sock_path),
    }
}

pub(crate) fn restart_updated_daemon_verified_locked(
    home: &Path,
    dst_bin: &Path,
    expected_identity: Option<(&str, &str)>,
    max_polls: usize,
    poll_ms: u64,
    _startup_lock: &kernel_uds::DaemonStartupLock,
) -> bool {
    let sock_path = kernel_core::config::resolve_socket_path(home);
    let mut spawned: Option<std::process::Child> = None;

    for _ in 0..max_polls {
        if healthz_matches_expected(&sock_path, expected_identity) {
            return true;
        }
        if spawned.is_none() && !kernel_uds::is_daemon_running(home) {
            spawned = spawn_updated_daemon(home, dst_bin);
        }
        std::thread::sleep(std::time::Duration::from_millis(poll_ms));
        if let Some(ref mut child) = spawned {
            if matches!(child.try_wait(), Ok(Some(_))) && !kernel_uds::is_daemon_running(home) {
                return false;
            }
        }
    }
    healthz_matches_expected(&sock_path, expected_identity)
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

pub(super) fn install_single_binary(src: &Path, dst: &Path) -> Result<()> {
    let parent = dst.parent().unwrap_or(Path::new("."));
    let file_name = dst
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(CLI_BIN);
    let tmp = parent.join(format!(".{}.install.{}", file_name, std::process::id()));
    let _ = fs::remove_file(&tmp);
    let _tmp_cleanup = TempFileCleanup(tmp.clone());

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
    fs::rename(&tmp, dst).context("failed to atomically replace installed binary")?;
    Ok(())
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
) -> (Vec<String>, Vec<String>) {
    let (flags, tracked) = collect_installed_hosts(dirs);
    if flags.is_empty() {
        return (Vec::new(), Vec::new());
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
            (names, changed)
        }
        _ => (Vec::new(), Vec::new()),
    }
}

pub(super) fn restart_and_refresh_hosts(
    home: &Path,
    user_home: &Path,
    dst_bin: &Path,
    expected_identity: (&str, &str),
    env_lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<(bool, bool, Vec<String>, Vec<String>)> {
    let dirs = resolve_host_config_dirs(user_home, env_lookup);
    let startup_lock =
        kernel_uds::lock_daemon_startup(home).context("acquire daemon startup lock")?;
    let daemon_stopped =
        kernel_uds::stop_running_daemon_with_timeout(home, std::time::Duration::from_secs(10))
            .context(
                "installed updated binary, but stopping the running daemon failed; stop the old daemon manually and restart it",
            )?;
    let (daemon_restarted, (refreshed_hosts, hooks_changed_hosts)) = std::thread::scope(|s| {
        let h_hosts = s.spawn(|| refresh_installed_global_hosts(home, user_home, dst_bin, &dirs));
        let restarted = if daemon_stopped {
            restart_updated_daemon_verified_locked(
                home,
                dst_bin,
                Some(expected_identity),
                400,
                25,
                &startup_lock,
            )
        } else {
            false
        };
        let hosts = h_hosts.join().expect("refresh hosts thread");
        (restarted, hosts)
    });
    if daemon_stopped && !daemon_restarted {
        anyhow::bail!(
            "installed updated binary and stopped previous daemon, but replacement daemon did not become healthy with expected release {} ({})",
            expected_identity.0,
            expected_identity.1
        );
    }
    Ok((
        daemon_stopped,
        daemon_restarted,
        refreshed_hosts,
        hooks_changed_hosts,
    ))
}
