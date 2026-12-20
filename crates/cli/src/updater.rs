use anyhow::{Context, Result};
use kernel_core::branding::{
    APP_NAME, APP_VERSION, BUILD_GIT_SHA, CLI_BIN, DAEMON_LOG_NAME, ENV_HOME, ENV_RELEASE_BASE_URL,
    ENV_RELEASE_REPO, ENV_RELEASE_TOKEN, PLUGIN_NAME, RELEASE_REPO,
};
use kernel_core::config::{Config, CredentialsFile};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseTargetAsset {
    pub asset: String,
    pub sha256: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseManifest {
    pub version: String,
    pub tag: String,
    pub git_sha: String,
    #[serde(default)]
    pub built_at: String,
    pub targets: BTreeMap<String, ReleaseTargetAsset>,
}

#[derive(Debug, Clone, Deserialize)]
struct GithubReleaseResponse {
    assets: Vec<GithubReleaseAsset>,
}

#[derive(Debug, Clone, Deserialize)]
struct GithubReleaseAsset {
    name: String,
    url: String,
    #[serde(default)]
    size: u64,
}

#[derive(Debug, Clone)]
pub struct SelfUpdateOptions {
    pub home: PathBuf,
    pub user_home: PathBuf,
    pub install_dir: Option<PathBuf>,
    pub check_only: bool,
    pub tag: Option<String>,
    pub force: bool,
    pub repo_override: Option<String>,
    pub token_override: Option<String>,
    pub base_url_override: Option<String>,
    pub current_version: String,
    pub current_git_sha: String,
    pub target_triple_override: Option<String>,
}

pub fn resolve_user_home(home_env: Option<&str>) -> PathBuf {
    match home_env {
        Some(h) if !h.trim().is_empty() => PathBuf::from(h),
        _ => PathBuf::from("."),
    }
}

impl SelfUpdateOptions {
    pub fn from_cli(
        home: PathBuf,
        install_dir: Option<PathBuf>,
        check_only: bool,
        tag: Option<String>,
        force: bool,
        repo: Option<String>,
        token: Option<String>,
    ) -> Self {
        let env_home = std::env::var("HOME").ok();
        let user_home = resolve_user_home(env_home.as_deref());
        Self {
            home,
            user_home,
            install_dir,
            check_only,
            tag,
            force,
            repo_override: repo,
            token_override: token,
            base_url_override: None,
            current_version: APP_VERSION.to_string(),
            current_git_sha: BUILD_GIT_SHA.to_string(),
            target_triple_override: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SelfUpdateReport {
    pub ok: bool,
    pub updated: bool,
    pub up_to_date: bool,
    pub repo: String,
    pub target: String,
    pub current_version: String,
    pub current_git_sha: String,
    pub latest_version: String,
    pub latest_tag: String,
    pub latest_git_sha: String,
    pub install_dir: String,
    pub daemon_stopped: bool,
    pub daemon_restarted: bool,
    pub refreshed_hosts: Vec<String>,
    #[serde(default)]
    pub hooks_changed_hosts: Vec<String>,
    #[serde(skip)]
    pub elapsed_secs: f64,
}

pub fn format_human_update_summary(report: &SelfUpdateReport) -> String {
    format_human_update_summary_with_color(report, false)
}

pub fn format_human_update_summary_with_color(report: &SelfUpdateReport, color: bool) -> String {
    let (bold_green, bold, dim, yellow, bold_yellow, reset) = if color {
        ("\x1b[1;32m", "\x1b[1m", "\x1b[2m", "\x1b[33m", "\x1b[1;33m", "\x1b[0m")
    } else {
        ("", "", "", "", "", "")
    };
    if !report.updated {
        if report.up_to_date {
            return format!(
                "{bold_green}✓{reset} {} {} ({}) is already up to date ({}, {}).",
                APP_NAME, report.current_version, report.current_git_sha, report.repo, report.target
            );
        }
        return format!(
            "→ Update available: {} ({}) -> {} ({}) ({}, {}).\n  Run `{} update` to install.",
            report.current_version,
            report.current_git_sha,
            report.latest_tag,
            report.latest_git_sha,
            report.repo,
            report.target,
            CLI_BIN
        );
    }
    let daemon_state = if report.daemon_restarted {
        "restarted"
    } else if report.daemon_stopped {
        "stopped (not restarted)"
    } else {
        "not running"
    };
    let hosts_state = if report.refreshed_hosts.is_empty() {
        "none".to_string()
    } else {
        report.refreshed_hosts.join(", ")
    };
    let mut out = format!(
        "{bold_green}✓{reset} {bold}Updated {} {} ({}) -> {} ({}){reset} {dim}in {:.1}s{reset}\n  Install dir: {}\n  Daemon: {}\n  Hosts refreshed: {}",
        APP_NAME,
        report.current_version,
        report.current_git_sha,
        report.latest_tag,
        report.latest_git_sha,
        report.elapsed_secs,
        report.install_dir,
        daemon_state,
        hosts_state
    );
    let mut notices: Vec<&'static str> = Vec::new();
    if report.hooks_changed_hosts.iter().any(|h| h == "antigravity") {
        notices.push(crate::installer::ANTIGRAVITY_INSTALL_NOTICE);
    }
    if report.hooks_changed_hosts.iter().any(|h| h == "codex") {
        notices.push(crate::installer::CODEX_DESKTOP_HOOKS_NOTICE);
    }
    if !notices.is_empty() {
        out.push_str(&format!("\n\n{bold_yellow}! Next steps (hook definitions changed):{reset}"));
        for notice in notices {
            out.push_str(&format!("\n  {bold_yellow}•{reset} {yellow}{notice}{reset}"));
        }
    }
    out
}

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

pub struct Sha256Hasher {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_bytes: u64,
}

impl Sha256Hasher {
    pub fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
                0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_bytes: 0,
        }
    }

    fn compress_block(state: &mut [u32; 8], chunk: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            let off = i * 4;
            w[i] = u32::from_be_bytes([chunk[off], chunk[off + 1], chunk[off + 2], chunk[off + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let mut a = state[0];
        let mut b = state[1];
        let mut c = state[2];
        let mut d = state[3];
        let mut e = state[4];
        let mut f = state[5];
        let mut g = state[6];
        let mut h = state[7];

        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }

    pub fn update(&mut self, data: &[u8]) {
        self.total_bytes = self.total_bytes.wrapping_add(data.len() as u64);
        let mut offset = 0usize;
        if self.buf_len > 0 {
            let need = 64 - self.buf_len;
            let take = need.min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            offset += take;
            if self.buf_len == 64 {
                let block = self.buf;
                Self::compress_block(&mut self.state, &block);
                self.buf_len = 0;
            }
        }
        while offset + 64 <= data.len() {
            let block: [u8; 64] = data[offset..offset + 64].try_into().expect("64-byte block");
            Self::compress_block(&mut self.state, &block);
            offset += 64;
        }
        let rem = data.len() - offset;
        if rem > 0 {
            self.buf[..rem].copy_from_slice(&data[offset..]);
            self.buf_len = rem;
        }
    }

    pub fn finish(mut self) -> String {
        let bit_len = self.total_bytes.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            self.buf[self.buf_len..64].fill(0);
            let block = self.buf;
            Self::compress_block(&mut self.state, &block);
            self.buf_len = 0;
        }
        self.buf[self.buf_len..56].fill(0);
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        Self::compress_block(&mut self.state, &block);

        let mut out = [0u8; 32];
        for (idx, word) in self.state.iter().enumerate() {
            out[idx * 4..idx * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        hex::encode(out)
    }
}

/// Pure FIPS 180-4 SHA-256 digest encoded as lowercase hex.
pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256Hasher::new();
    hasher.update(data);
    hasher.finish()
}

/// Streaming FIPS 180-4 SHA-256 digest of a file on disk (O(1) memory).
pub fn sha256_file(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path).context("failed to open release archive for SHA-256")?;
    let mut hasher = Sha256Hasher::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = file
            .read(&mut buf)
            .context("failed to read release archive for SHA-256")?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finish())
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{} B", bytes)
    }
}

pub fn format_eta(secs: f64) -> String {
    let rounded = secs.max(0.0).round() as u64;
    if rounded >= 60 {
        format!("{}m{:02}s", rounded / 60, rounded % 60)
    } else {
        format!("{}s", rounded)
    }
}

pub fn format_download_progress(
    downloaded: u64,
    total: Option<u64>,
    elapsed_secs: f64,
    bar_width: usize,
) -> String {
    let rate = if elapsed_secs > 0.05 {
        downloaded as f64 / elapsed_secs
    } else {
        0.0
    };
    let rate_str = if rate > 0.0 {
        format!("{}/s", format_bytes(rate.round() as u64))
    } else {
        "-- B/s".to_string()
    };
    if let Some(tot) = total.filter(|&t| t > 0) {
        let frac = (downloaded as f64 / tot as f64).clamp(0.0, 1.0);
        let filled = ((frac * bar_width as f64).round() as usize).min(bar_width);
        let bar = format!("{}{}", "█".repeat(filled), "░".repeat(bar_width - filled));
        let eta_part = if rate > 0.0 && downloaded < tot {
            format!("  ETA {}", format_eta((tot - downloaded) as f64 / rate))
        } else {
            String::new()
        };
        format!(
            "[{}] {:5.1}%  {} / {}  {}{}",
            bar,
            frac * 100.0,
            format_bytes(downloaded),
            format_bytes(tot),
            rate_str,
            eta_part
        )
    } else {
        format!("{} downloaded  {}", format_bytes(downloaded), rate_str)
    }
}

pub fn should_emit_progress(
    is_tty: bool,
    downloaded: u64,
    total: Option<u64>,
    last_bytes: u64,
    since_last_ms: u128,
) -> bool {
    if downloaded <= last_bytes {
        return false;
    }
    if is_tty {
        return since_last_ms >= 80;
    }
    since_last_ms >= 2000
        || total.is_some_and(|t| t > 0 && downloaded.saturating_sub(last_bytes) * 5 >= t)
}

pub fn format_progress_frame(is_tty: bool, line: &str, finished: bool) -> String {
    if is_tty {
        if finished {
            format!("\r\x1b[2K  {}\n", line)
        } else {
            format!("\r\x1b[2K  {}", line)
        }
    } else {
        format!("  {}\n", line)
    }
}

pub fn format_progress_abort_newline(is_tty: bool, emitted: bool) -> &'static str {
    if is_tty && emitted {
        "\n"
    } else {
        ""
    }
}

fn emit_status_line(msg: &str) {
    let mut err = std::io::stderr();
    let _ = writeln!(err, "{}", msg);
    let _ = err.flush();
}

pub fn resolve_target_triple(os: &str, arch: &str) -> Result<&'static str> {
    match (os, arch) {
        ("macos", "aarch64") => Ok("aarch64-apple-darwin"),
        ("macos", "x86_64") => Ok("x86_64-apple-darwin"),
        ("linux", "x86_64") => Ok("x86_64-unknown-linux-gnu"),
        ("linux", "aarch64") => Ok("aarch64-unknown-linux-gnu"),
        _ => {
            anyhow::bail!("unsupported platform for {} update: {}-{}", CLI_BIN, os, arch);
        }
    }
}

struct TempDirCleanup(PathBuf);

impl Drop for TempDirCleanup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn is_homebrew_managed_dir(dir: &Path) -> bool {
    let norm = dir.to_string_lossy().replace('\\', "/");
    norm == "/opt/homebrew/bin"
        || norm.starts_with("/opt/homebrew/")
        || norm.starts_with("/usr/local/Cellar/")
        || norm.starts_with("/home/linuxbrew/")
        || norm.contains("/Cellar/")
}

fn resolve_homebrew_cellar_linked(install_dir: &Path) -> Option<PathBuf> {
    if install_dir.file_name()?.to_str()? != "bin" {
        return None;
    }
    let formula_dir = install_dir.parent()?.parent()?;
    let formula_name = formula_dir.file_name()?;
    let cellar_dir = formula_dir.parent()?;
    if cellar_dir.file_name()?.to_str()? != "Cellar" {
        return None;
    }
    let prefix = cellar_dir.parent()?;
    let linked = prefix.join("bin").join(CLI_BIN);
    if linked.is_file() {
        return Some(linked);
    }
    let opt_linked = prefix.join("opt").join(formula_name).join("bin").join(CLI_BIN);
    opt_linked.is_file().then_some(opt_linked)
}

/// Resolve the stable executable path after `brew upgrade` completes.
/// When `install_dir` is a versioned Cellar dir (`<prefix>/Cellar/<formula>/<ver>/bin`),
/// Homebrew cleanup may remove the old versioned dir, so prefer `<prefix>/bin/<cli>`
/// or `<prefix>/opt/<formula>/bin/<cli>` when present.
pub fn resolve_homebrew_exec_bin(install_dir: &Path) -> PathBuf {
    resolve_homebrew_cellar_linked(install_dir).unwrap_or_else(|| install_dir.join(CLI_BIN))
}

pub fn resolve_brew_bin(env_val: Option<&str>) -> String {
    match env_val.map(str::trim).filter(|s| !s.is_empty()) {
        Some(v) => v.to_string(),
        None => "brew".to_string(),
    }
}

fn run_homebrew_upgrade(brew_bin: &str) -> Result<()> {
    let formula = format!("{}/tap/{}", PLUGIN_NAME, PLUGIN_NAME);
    let out = Command::new(brew_bin)
        .args(["upgrade", &formula])
        .output()
        .with_context(|| format!("failed to execute `{}` upgrade {}", brew_bin, formula))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let detail = if !stderr.trim().is_empty() {
            stderr.trim()
        } else {
            stdout.trim()
        };
        anyhow::bail!("Homebrew upgrade failed (`{} upgrade {}`): {}", brew_bin, formula, detail);
    }
    Ok(())
}

pub fn resolve_default_install_dir(exe_path: Option<&Path>, user_home: &Path) -> PathBuf {
    if let Some(p) = exe_path {
        if p.file_name() == Some(std::ffi::OsStr::new(CLI_BIN)) {
            let parent = p.parent().unwrap_or(Path::new(""));
            if !parent.as_os_str().is_empty() {
                return parent.to_path_buf();
            }
        }
    }
    user_home.join(".local").join("bin")
}

pub fn resolve_base_url_override(
    explicit: Option<&str>,
    env_val: Option<&str>,
) -> Option<String> {
    if let Some(u) = explicit {
        let trimmed = u.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    if let Some(u) = env_val {
        let trimmed = u.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    None
}

pub fn resolve_public_release_prefix(
    base_override: Option<&str>,
    repo: &str,
    tag: Option<&str>,
) -> String {
    let public_root = match base_override {
        Some(b) => b.to_string(),
        None => format!("https://github.com/{}", repo),
    };
    match tag {
        Some(t) => format!("{}/releases/download/{}", public_root, t),
        None => format!("{}/releases/latest/download", public_root),
    }
}

pub fn resolve_api_release_url(
    base_override: Option<&str>,
    repo: &str,
    tag: Option<&str>,
) -> String {
    let api_root = match base_override {
        Some(b) => format!("{}/api/repos/{}", b, repo),
        None => format!("https://api.github.com/repos/{}", repo),
    };
    match tag {
        Some(t) => format!("{}/releases/tags/{}", api_root, t),
        None => format!("{}/releases/latest", api_root),
    }
}

pub fn resolve_release_token(
    explicit: Option<&str>,
    env_lookup: &dyn Fn(&str) -> Option<String>,
    home: &Path,
) -> Option<String> {
    if let Some(tok) = explicit {
        let clean = tok.trim();
        if !clean.is_empty() {
            return Some(clean.to_string());
        }
    }
    if let Some(env_tok) = env_lookup(ENV_RELEASE_TOKEN) {
        let clean = env_tok.trim();
        if !clean.is_empty() {
            return Some(clean.to_string());
        }
    }
    let cred_tok = CredentialsFile::load_or_default(home).release_token;
    let clean = cred_tok.trim();
    if !clean.is_empty() {
        return Some(clean.to_string());
    }
    None
}

pub fn resolve_release_repo(
    explicit: Option<&str>,
    env_lookup: &dyn Fn(&str) -> Option<String>,
    home: &Path,
) -> String {
    if let Some(r) = explicit {
        let clean = r.trim();
        if !clean.is_empty() {
            return clean.to_string();
        }
    }
    if let Some(env_r) = env_lookup(ENV_RELEASE_REPO) {
        let clean = env_r.trim();
        if !clean.is_empty() {
            return clean.to_string();
        }
    }
    let cfg_repo = Config::load_or_default(home).release_repo;
    let clean_cfg = cfg_repo.trim();
    if !clean_cfg.is_empty() {
        return clean_cfg.to_string();
    }
    let cred_repo = CredentialsFile::load_or_default(home).release_repo;
    let clean_cred = cred_repo.trim();
    if !clean_cred.is_empty() {
        return clean_cred.to_string();
    }
    RELEASE_REPO.to_string()
}

fn curl_get_bytes(url: &str, headers: &[(&str, String)]) -> Result<Vec<u8>> {
    let mut cmd = Command::new("curl");
    cmd.args([
        "-fsSL",
        "--compressed",
        "--connect-timeout",
        "20",
        "--max-time",
        "600",
        "--retry",
        "2",
    ]);
    for (k, v) in headers {
        cmd.arg("-H").arg(format!("{}: {}", k, v));
    }
    cmd.arg(url);
    let output = cmd.output().context("failed to execute curl")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("HTTP download failed for {}: {}", url, stderr.trim());
    }
    Ok(output.stdout)
}

fn curl_download_to_file(
    url: &str,
    headers: &[(&str, String)],
    dst_path: &Path,
    expected_bytes: Option<u64>,
) -> Result<()> {
    let mut cmd = Command::new("curl");
    cmd.args([
        "-fsSL",
        "--connect-timeout",
        "20",
        "--max-time",
        "600",
        "--retry",
        "2",
        "-o",
    ]);
    cmd.arg(dst_path);
    for (k, v) in headers {
        cmd.arg("-H").arg(format!("{}: {}", k, v));
    }
    cmd.arg(url)
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn().context("failed to execute curl")?;
    let started = Instant::now();
    let mut last_emit = started;
    let mut last_bytes = 0u64;
    let mut emitted = false;
    let is_tty = std::io::stderr().is_terminal();

    let status = loop {
        if let Some(st) = child.try_wait().context("failed waiting for curl")? {
            break st;
        }
        std::thread::sleep(Duration::from_millis(60));
        let downloaded = fs::metadata(dst_path).map(|m| m.len()).unwrap_or(0);
        if should_emit_progress(
            is_tty,
            downloaded,
            expected_bytes,
            last_bytes,
            last_emit.elapsed().as_millis(),
        ) {
            let line =
                format_download_progress(downloaded, expected_bytes, started.elapsed().as_secs_f64(), 24);
            let mut err = std::io::stderr();
            let _ = write!(err, "{}", format_progress_frame(is_tty, &line, false));
            let _ = err.flush();
            last_bytes = downloaded;
            last_emit = Instant::now();
            emitted = true;
        }
    };

    if !status.success() {
        let mut err_buf = String::new();
        let mut pipe = child.stderr.take().expect("curl stderr piped");
        let _ = pipe.read_to_string(&mut err_buf);
        let mut err = std::io::stderr();
        let _ = write!(err, "{}", format_progress_abort_newline(is_tty, emitted));
        let _ = err.flush();
        anyhow::bail!("HTTP download failed for {}: {}", url, err_buf.trim());
    }

    let final_bytes = fs::metadata(dst_path).map(|m| m.len()).unwrap_or(0);
    let final_line = format_download_progress(
        final_bytes,
        expected_bytes.or(Some(final_bytes)),
        started.elapsed().as_secs_f64(),
        24,
    );
    let mut err = std::io::stderr();
    let _ = write!(err, "{}", format_progress_frame(is_tty, &final_line, true));
    let _ = err.flush();
    Ok(())
}

fn find_github_asset<'a>(
    assets: &'a [GithubReleaseAsset],
    name: &str,
) -> Result<&'a GithubReleaseAsset> {
    for asset in assets {
        if asset.name == name {
            return Ok(asset);
        }
    }
    anyhow::bail!("release asset '{}' not found in GitHub release metadata", name);
}

fn spawn_updated_daemon(
    home: &Path,
    dst_bin: &Path,
    sock_path: &Path,
) -> Option<std::process::Child> {
    let _ = fs::remove_file(sock_path);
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

struct TempFileCleanup(PathBuf);

impl Drop for TempFileCleanup {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub fn restart_updated_daemon(
    home: &Path,
    dst_bin: &Path,
    max_polls: usize,
    poll_ms: u64,
) -> bool {
    let sock_path = kernel_core::config::resolve_socket_path(home);
    let mut spawned: Option<std::process::Child> = None;

    for _ in 0..max_polls {
        if std::os::unix::net::UnixStream::connect(&sock_path).is_ok() {
            return true;
        }
        if spawned.is_none() && !kernel_uds::is_daemon_running(home) {
            spawned = spawn_updated_daemon(home, dst_bin, &sock_path);
        }
        std::thread::sleep(std::time::Duration::from_millis(poll_ms));
        if let Some(ref mut child) = spawned {
            if matches!(child.try_wait(), Ok(Some(_))) && !kernel_uds::is_daemon_running(home) {
                return false;
            }
        }
    }
    std::os::unix::net::UnixStream::connect(&sock_path).is_ok()
}

fn install_single_binary(src: &Path, dst: &Path) -> Result<()> {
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

fn refresh_installed_global_hosts(
    home: &Path,
    user_home: &Path,
    new_cli_bin: &Path,
    dirs: &HostConfigDirs,
) -> (Vec<String>, Vec<String>) {
    let claude_dir = &dirs.claude;
    let agy_dir = &dirs.antigravity;
    let codex_dir = &dirs.codex;
    let cursor_dir = &dirs.cursor;

    let mut flags: Vec<&'static str> = Vec::new();
    let mut tracked: Vec<(&'static str, PathBuf, Option<Vec<u8>>)> = Vec::new();

    if claude_dir
        .join("skills")
        .join(PLUGIN_NAME)
        .join("SKILL.md")
        .is_file()
    {
        flags.push("--claude");
        let hook_file = claude_dir.join("settings.json");
        let before = fs::read(&hook_file).ok();
        tracked.push(("claude", hook_file, before));
    }
    if agy_dir.join("plugin.json").is_file() {
        flags.push("--antigravity");
        let hook_file = agy_dir.join("hooks.json");
        let before = fs::read(&hook_file).ok();
        tracked.push(("antigravity", hook_file, before));
    }
    if codex_dir
        .join("skills")
        .join(PLUGIN_NAME)
        .join("SKILL.md")
        .is_file()
    {
        flags.push("--codex");
        let hook_file = codex_dir.join("hooks.json");
        let before = fs::read(&hook_file).ok();
        tracked.push(("codex", hook_file, before));
    }
    if cursor_dir
        .join("skills")
        .join(PLUGIN_NAME)
        .join("SKILL.md")
        .is_file()
    {
        flags.push("--cursor");
        let hook_file = cursor_dir.join("hooks.json");
        let before = fs::read(&hook_file).ok();
        tracked.push(("cursor", hook_file, before));
    }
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
    cmd.env("CLAUDE_CONFIG_DIR", &claude_dir);
    cmd.env("CODEX_HOME", &codex_dir);
    cmd.env("CURSOR_CONFIG_DIR", &cursor_dir);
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

fn restart_and_refresh_hosts(
    home: &Path,
    user_home: &Path,
    dst_bin: &Path,
    env_lookup: &dyn Fn(&str) -> Option<String>,
) -> (bool, bool, Vec<String>, Vec<String>) {
    let dirs = resolve_host_config_dirs(user_home, env_lookup);
    let daemon_stopped = kernel_uds::stop_running_daemon(home);
    let (daemon_restarted, (refreshed_hosts, hooks_changed_hosts)) = std::thread::scope(|s| {
        let h_hosts = s.spawn(|| refresh_installed_global_hosts(home, user_home, dst_bin, &dirs));
        let restarted = if daemon_stopped {
            restart_updated_daemon(home, dst_bin, 400, 25)
        } else {
            false
        };
        let hosts = h_hosts.join().expect("refresh hosts thread");
        (restarted, hosts)
    });
    (
        daemon_stopped,
        daemon_restarted,
        refreshed_hosts,
        hooks_changed_hosts,
    )
}

pub fn run_self_update(opts: &SelfUpdateOptions) -> Result<SelfUpdateReport> {
    run_self_update_with_env(opts, &|k| std::env::var(k).ok())
}

pub fn run_self_update_with_env(
    opts: &SelfUpdateOptions,
    env_lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<SelfUpdateReport> {
    let target = match opts.target_triple_override.as_deref() {
        Some(t) => t.to_string(),
        None => resolve_target_triple(std::env::consts::OS, std::env::consts::ARCH)?.to_string(),
    };

    let exe_opt = std::env::current_exe().ok();
    let install_dir = match opts.install_dir.as_ref() {
        Some(dir) => dir.clone(),
        None => resolve_default_install_dir(exe_opt.as_deref(), &opts.user_home),
    };
    let homebrew_managed = is_homebrew_managed_dir(&install_dir);
    let clean_tag = match opts.tag.as_deref() {
        Some(t) if !t.trim().is_empty() => Some(t.trim()),
        _ => None,
    };
    if !opts.check_only && homebrew_managed && clean_tag.is_some() {
        anyhow::bail!(
            "{} is managed by Homebrew ({}) and cannot pin --tag. Run `{} update` to upgrade via Homebrew, or install via install.sh.",
            CLI_BIN,
            install_dir.display(),
            CLI_BIN
        );
    }

    let env_base = env_lookup(ENV_RELEASE_BASE_URL);
    let base_override =
        resolve_base_url_override(opts.base_url_override.as_deref(), env_base.as_deref());
    let token = resolve_release_token(opts.token_override.as_deref(), env_lookup, &opts.home);
    let repo = resolve_release_repo(
        opts.repo_override.as_deref(),
        env_lookup,
        &opts.home,
    );

    let total_steps = if homebrew_managed { 3 } else { 5 };
    let overall_start = Instant::now();
    emit_status_line(&format!(
        "[1/{}] Checking latest release ({}, {})...",
        total_steps, repo, target
    ));

    let (manifest, asset_download_url, asset_headers, expected_size): (
        ReleaseManifest,
        String,
        Vec<(&'static str, String)>,
        Option<u64>,
    ) = match token {
        None => {
            let prefix = resolve_public_release_prefix(base_override.as_deref(), &repo, clean_tag);
            let manifest_bytes = curl_get_bytes(&format!("{}/latest.json", prefix), &[])?;
            let parsed: ReleaseManifest =
                serde_json::from_slice(&manifest_bytes).context("invalid latest.json manifest")?;
            let Some(entry) = parsed.targets.get(&target) else {
                anyhow::bail!("no release asset published for target '{}'", target);
            };
            let asset_url = format!("{}/{}", prefix, entry.asset);
            let size_opt = (entry.size > 0).then_some(entry.size);
            (parsed, asset_url, Vec::new(), size_opt)
        }
        Some(tok) => {
            let meta_url = resolve_api_release_url(base_override.as_deref(), &repo, clean_tag);
            let auth_hdr = format!("Bearer {}", tok);
            let json_headers = vec![
                ("Authorization", auth_hdr.clone()),
                ("Accept", "application/vnd.github+json".to_string()),
                ("X-GitHub-Api-Version", "2022-11-28".to_string()),
            ];
            let rel_bytes = curl_get_bytes(&meta_url, &json_headers)?;
            let rel: GithubReleaseResponse =
                serde_json::from_slice(&rel_bytes).context("invalid GitHub release metadata")?;

            let stream_headers = vec![
                ("Authorization", auth_hdr),
                ("Accept", "application/octet-stream".to_string()),
                ("X-GitHub-Api-Version", "2022-11-28".to_string()),
            ];
            let manifest_asset = find_github_asset(&rel.assets, "latest.json")?;
            let manifest_bytes = curl_get_bytes(&manifest_asset.url, &stream_headers)?;
            let parsed: ReleaseManifest =
                serde_json::from_slice(&manifest_bytes).context("invalid latest.json manifest")?;
            let Some(entry) = parsed.targets.get(&target) else {
                anyhow::bail!("no release asset published for target '{}'", target);
            };
            let tar_asset = find_github_asset(&rel.assets, &entry.asset)?;
            let raw_size = if tar_asset.size > 0 {
                tar_asset.size
            } else {
                entry.size
            };
            let size_opt = (raw_size > 0).then_some(raw_size);
            (parsed, tar_asset.url.clone(), stream_headers, size_opt)
        }
    };

    let target_entry = &manifest.targets[&target];
    let asset_name = target_entry.asset.clone();
    let expected_sha256 = target_entry.sha256.trim().to_ascii_lowercase();
    let up_to_date = clean_tag.is_none()
        && manifest.version == opts.current_version
        && manifest.git_sha == opts.current_git_sha;

    if opts.check_only || (up_to_date && !opts.force) {
        return Ok(SelfUpdateReport {
            ok: true,
            updated: false,
            up_to_date,
            repo: repo.clone(),
            target,
            current_version: opts.current_version.clone(),
            current_git_sha: opts.current_git_sha.clone(),
            latest_version: manifest.version,
            latest_tag: manifest.tag,
            latest_git_sha: manifest.git_sha,
            install_dir: install_dir.to_string_lossy().to_string(),
            daemon_stopped: false,
            daemon_restarted: false,
            refreshed_hosts: Vec::new(),
            hooks_changed_hosts: Vec::new(),
            elapsed_secs: overall_start.elapsed().as_secs_f64(),
        });
    }

    if homebrew_managed {
        let brew_env_val = env_lookup("CHAOSFOLD_BREW_BIN");
        let brew_bin = resolve_brew_bin(brew_env_val.as_deref());
        emit_status_line(&format!(
            "[2/3] Upgrading via Homebrew ({}/tap/{})...",
            PLUGIN_NAME, PLUGIN_NAME
        ));
        run_homebrew_upgrade(&brew_bin)?;
        let dst_bin = resolve_homebrew_exec_bin(&install_dir);
        let effective_install_dir = dst_bin.parent().unwrap_or(&install_dir);

        emit_status_line("[3/3] Restarting daemon & refreshing host integrations...");
        let (daemon_stopped, daemon_restarted, refreshed_hosts, hooks_changed_hosts) =
            restart_and_refresh_hosts(&opts.home, &opts.user_home, &dst_bin, env_lookup);

        return Ok(SelfUpdateReport {
            ok: true,
            updated: true,
            up_to_date: true,
            repo,
            target,
            current_version: opts.current_version.clone(),
            current_git_sha: opts.current_git_sha.clone(),
            latest_version: manifest.version,
            latest_tag: manifest.tag,
            latest_git_sha: manifest.git_sha,
            install_dir: effective_install_dir.to_string_lossy().to_string(),
            daemon_stopped,
            daemon_restarted,
            refreshed_hosts,
            hooks_changed_hosts,
            elapsed_secs: overall_start.elapsed().as_secs_f64(),
        });
    }

    let stage_dir = std::env::temp_dir().join(format!("cli-update-{}", ulid::Ulid::new()));
    let _stage_cleanup = TempDirCleanup(stage_dir.clone());
    let extract_dir = stage_dir.join("extracted");
    fs::create_dir_all(&extract_dir).context("failed to create update staging directory")?;
    let archive_path = stage_dir.join("release.archive");

    let size_label = match expected_size {
        Some(s) => format_bytes(s),
        None => "size unknown".to_string(),
    };
    emit_status_line(&format!(
        "[2/5] Downloading {} ({}) for {} ({})...",
        asset_name, size_label, manifest.tag, manifest.git_sha
    ));
    curl_download_to_file(&asset_download_url, &asset_headers, &archive_path, expected_size)?;

    emit_status_line("[3/5] Verifying SHA-256 checksum & extracting archive...");
    let actual_sha256 = sha256_file(&archive_path)?;
    if actual_sha256 != expected_sha256 {
        anyhow::bail!(
            "SHA-256 checksum mismatch for release archive: expected {}, got {}",
            expected_sha256,
            actual_sha256
        );
    }

    let tar_out = Command::new("tar")
        .arg("-xf")
        .arg(&archive_path)
        .arg("-C")
        .arg(&extract_dir)
        .output()
        .context("failed to execute tar")?;
    if !tar_out.status.success() {
        let stderr = String::from_utf8_lossy(&tar_out.stderr);
        anyhow::bail!("failed to extract release archive: {}", stderr.trim());
    }

    let staged_bin = extract_dir.join(CLI_BIN);
    if !staged_bin.is_file() {
        anyhow::bail!("release archive missing required {} binary", CLI_BIN);
    }

    emit_status_line(&format!(
        "[4/5] Installing & signing {} into {}...",
        CLI_BIN,
        install_dir.display()
    ));
    fs::create_dir_all(&install_dir).context("failed to create install directory")?;
    let dst_bin = install_dir.join(CLI_BIN);
    // Atomically stage + sign + rename the unified binary BEFORE signaling the running daemon,
    // so macOS `launchd` KeepAlive (if present) immediately launches the updated binary.
    install_single_binary(&staged_bin, &dst_bin)?;

    emit_status_line("[5/5] Restarting daemon & refreshing host integrations...");
    let (daemon_stopped, daemon_restarted, refreshed_hosts, hooks_changed_hosts) =
        restart_and_refresh_hosts(&opts.home, &opts.user_home, &dst_bin, env_lookup);

    Ok(SelfUpdateReport {
        ok: true,
        updated: true,
        up_to_date: true,
        repo,
        target,
        current_version: opts.current_version.clone(),
        current_git_sha: opts.current_git_sha.clone(),
        latest_version: manifest.version,
        latest_tag: manifest.tag,
        latest_git_sha: manifest.git_sha,
        install_dir: install_dir.to_string_lossy().to_string(),
        daemon_stopped,
        daemon_restarted,
        refreshed_hosts,
        hooks_changed_hosts,
        elapsed_secs: overall_start.elapsed().as_secs_f64(),
    })
}
