use anyhow::{Context, Result};
use kernel_core::branding::{
    CLI_BIN, ENV_RELEASE_REPO, ENV_RELEASE_TOKEN, PLUGIN_NAME, RELEASE_REPO,
};
use kernel_core::config::{Config, CredentialsFile};
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn resolve_target_triple(os: &str, arch: &str) -> Result<&'static str> {
    match (os, arch) {
        ("macos", "aarch64") => Ok("aarch64-apple-darwin"),
        ("macos", "x86_64") => {
            anyhow::bail!(
                "prebuilt macOS binaries for {} update require Apple Silicon (aarch64); on Intel Macs, build from source",
                CLI_BIN
            );
        }
        ("linux", "x86_64") => Ok("x86_64-unknown-linux-gnu"),
        ("linux", "aarch64") => Ok("aarch64-unknown-linux-gnu"),
        _ => {
            anyhow::bail!("unsupported platform for {} update: {}-{}", CLI_BIN, os, arch);
        }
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

pub(super) fn run_homebrew_upgrade(brew_bin: &str) -> Result<()> {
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
        anyhow::bail!(
            "Homebrew upgrade failed (`{} upgrade {}`): {}",
            brew_bin,
            formula,
            detail
        );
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
