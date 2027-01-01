mod download;
mod install_ops;
mod progress;
mod resolve;
mod sha256;

use anyhow::{Context, Result};
use download::{curl_download_to_file, resolve_release_artifact, ResolvedRelease};
use install_ops::{
    activate_restart_and_refresh_hosts, stage_sign_and_verify_binary, verify_binary_version,
    PostUpdateOps, StagedBinary, TempDirCleanup,
};
use kernel_core::branding::{
    APP_NAME, APP_VERSION, BUILD_GIT_SHA, CLI_BIN, ENV_RELEASE_BASE_URL, PLUGIN_NAME,
};
use progress::emit_status_line;
use resolve::run_homebrew_upgrade;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

pub(crate) use install_ops::restart_updated_daemon_with_deadline_locked;
pub use install_ops::{
    parse_cli_version_output, restart_updated_daemon, restart_updated_daemon_verified,
};
pub use progress::{
    format_bytes, format_download_progress, format_eta, format_progress_abort_newline,
    format_progress_frame, should_emit_progress,
};
pub use resolve::{
    is_homebrew_managed_dir, resolve_api_release_url, resolve_base_url_override, resolve_brew_bin,
    resolve_default_install_dir, resolve_homebrew_exec_bin, resolve_public_release_prefix,
    resolve_release_repo, resolve_release_token, resolve_target_triple,
};
pub use sha256::{sha256_file, sha256_hex, Sha256Hasher};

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_refresh_error: Option<String>,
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
    let hosts_state = if let Some(ref err) = report.host_refresh_error {
        format!("failed ({})", err)
    } else if report.refreshed_hosts.is_empty() {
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

pub fn run_self_update(opts: &SelfUpdateOptions) -> Result<SelfUpdateReport> {
    run_self_update_with_env(opts, &|k| std::env::var(k).ok())
}

fn download_and_stage_release_binary(
    release: &ResolvedRelease,
    target: &str,
    install_dir: &Path,
) -> Result<(StagedBinary, PathBuf)> {
    let target_entry = &release.manifest.targets[target];
    let asset_name = &target_entry.asset;
    let expected_sha256 = target_entry.sha256.trim().to_ascii_lowercase();

    let stage_dir = std::env::temp_dir().join(format!("cli-update-{}", ulid::Ulid::new()));
    let _stage_cleanup = TempDirCleanup(stage_dir.clone());
    let extract_dir = stage_dir.join("extracted");
    fs::create_dir_all(&extract_dir).context("failed to create update staging directory")?;
    let archive_path = stage_dir.join("release.archive");

    let size_label = match release.expected_size {
        Some(s) => format_bytes(s),
        None => "size unknown".to_string(),
    };
    emit_status_line(&format!(
        "[2/5] Downloading {} ({}) for {} ({})...",
        asset_name, size_label, release.manifest.tag, release.manifest.git_sha
    ));
    curl_download_to_file(
        &release.download_url,
        &release.headers,
        &archive_path,
        release.expected_size,
    )?;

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
        "[4/5] Staging, signing & smoke-testing {} for {}...",
        CLI_BIN,
        install_dir.display()
    ));
    fs::create_dir_all(install_dir).context("failed to create install directory")?;
    let dst_bin = install_dir.join(CLI_BIN);
    let staged = stage_sign_and_verify_binary(
        &staged_bin,
        &dst_bin,
        &release.manifest.version,
        &release.manifest.git_sha,
    )?;
    Ok((staged, dst_bin))
}

struct UpdateRunMeta<'a> {
    opts: &'a SelfUpdateOptions,
    repo: String,
    target: String,
    overall_start: Instant,
}

fn finish_update_report(
    meta: UpdateRunMeta<'_>,
    manifest: ReleaseManifest,
    install_dir: &Path,
    post_ops: Option<PostUpdateOps>,
    up_to_date: bool,
) -> SelfUpdateReport {
    let (updated, daemon_stopped, daemon_restarted, refreshed_hosts, hooks_changed_hosts, host_refresh_error) =
        match post_ops {
            Some(ops) => (
                true,
                ops.daemon_stopped,
                ops.daemon_restarted,
                ops.refreshed_hosts,
                ops.hooks_changed_hosts,
                ops.host_refresh_error,
            ),
            None => (false, false, false, Vec::new(), Vec::new(), None),
        };
    SelfUpdateReport {
        ok: true,
        updated,
        up_to_date,
        repo: meta.repo,
        target: meta.target,
        current_version: meta.opts.current_version.clone(),
        current_git_sha: meta.opts.current_git_sha.clone(),
        latest_version: manifest.version,
        latest_tag: manifest.tag,
        latest_git_sha: manifest.git_sha,
        install_dir: install_dir.to_string_lossy().to_string(),
        daemon_stopped,
        daemon_restarted,
        refreshed_hosts,
        hooks_changed_hosts,
        host_refresh_error,
        elapsed_secs: meta.overall_start.elapsed().as_secs_f64(),
    }
}

fn prepare_self_update_install(
    homebrew_managed: bool,
    release: &ResolvedRelease,
    target: &str,
    install_dir: &Path,
    env_lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<(Option<StagedBinary>, PathBuf, PathBuf, String)> {
    if homebrew_managed {
        let brew_env_val = env_lookup("CHAOSFOLD_BREW_BIN");
        let brew_bin = resolve_brew_bin(brew_env_val.as_deref());
        emit_status_line(&format!(
            "[2/3] Upgrading via Homebrew ({}/tap/{})...",
            PLUGIN_NAME, PLUGIN_NAME
        ));
        run_homebrew_upgrade(&brew_bin)?;
        let dst = resolve_homebrew_exec_bin(install_dir);
        let (_, obs_sha) = verify_binary_version(&dst, &release.manifest.version, None)
            .with_context(|| {
                format!(
                    "Homebrew upgrade completed, but installed {} does not match expected release {} (the Homebrew tap may still be lagging behind GitHub releases)",
                    dst.display(),
                    release.manifest.tag
                )
            })?;
        // Match the actual installed Homebrew bottle SHA (or version-only when built without `.git`
        // as `unknown`) so post-upgrade daemon identity checks stay consistent.
        let verified_sha = obs_sha
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("unknown"))
            .unwrap_or_default()
            .to_string();
        let dir = dst.parent().unwrap_or(install_dir).to_path_buf();
        emit_status_line("[3/3] Restarting daemon & refreshing host integrations...");
        Ok((None, dst, dir, verified_sha))
    } else {
        let (staged, dst) = download_and_stage_release_binary(release, target, install_dir)?;
        emit_status_line("[5/5] Installing binary, restarting daemon & refreshing host integrations...");
        Ok((
            Some(staged),
            dst,
            install_dir.to_path_buf(),
            release.manifest.git_sha.clone(),
        ))
    }
}

fn resolve_update_target_and_dir(
    opts: &SelfUpdateOptions,
) -> Result<(String, PathBuf, bool, Option<&str>)> {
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
    let clean_tag = opts
        .tag
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty());
    if !opts.check_only && homebrew_managed && clean_tag.is_some() {
        anyhow::bail!(
            "{} is managed by Homebrew ({}) and cannot pin --tag. Run `{} update` to upgrade via Homebrew, or install via install.sh.",
            CLI_BIN,
            install_dir.display(),
            CLI_BIN
        );
    }
    Ok((target, install_dir, homebrew_managed, clean_tag))
}

pub fn run_self_update_with_env(
    opts: &SelfUpdateOptions,
    env_lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<SelfUpdateReport> {
    let (target, install_dir, homebrew_managed, clean_tag) = resolve_update_target_and_dir(opts)?;
    let env_base = env_lookup(ENV_RELEASE_BASE_URL);
    let base_override =
        resolve_base_url_override(opts.base_url_override.as_deref(), env_base.as_deref());
    let token = resolve_release_token(opts.token_override.as_deref(), env_lookup, &opts.home);
    let repo = resolve_release_repo(opts.repo_override.as_deref(), env_lookup, &opts.home);

    let total_steps = if homebrew_managed { 3 } else { 5 };
    let overall_start = Instant::now();
    emit_status_line(&format!(
        "[1/{}] Checking latest release ({}, {})...",
        total_steps, repo, target
    ));

    let release = resolve_release_artifact(
        token.as_deref(),
        base_override.as_deref(),
        &repo,
        clean_tag,
        &target,
    )?;
    let up_to_date = clean_tag.is_none()
        && release.manifest.version == opts.current_version
        && release.manifest.git_sha == opts.current_git_sha;
    let meta = UpdateRunMeta {
        opts,
        repo,
        target: target.clone(),
        overall_start,
    };

    if opts.check_only || (up_to_date && !opts.force) {
        return Ok(finish_update_report(
            meta,
            release.manifest,
            &install_dir,
            None,
            up_to_date,
        ));
    }

    let (staged, dst_bin, effective_install_dir, verified_sha) =
        prepare_self_update_install(homebrew_managed, &release, &target, &install_dir, env_lookup)?;
    let expected = (release.manifest.version.as_str(), verified_sha.as_str());
    let post_ops = activate_restart_and_refresh_hosts(
        &opts.home,
        &opts.user_home,
        staged,
        &dst_bin,
        expected,
        env_lookup,
    )?;
    Ok(finish_update_report(
        meta,
        release.manifest,
        &effective_install_dir,
        Some(post_ops),
        true,
    ))
}
