use super::progress::{
    format_download_progress, format_progress_abort_newline, format_progress_frame,
    should_emit_progress,
};
use super::resolve::{resolve_api_release_url, resolve_public_release_prefix};
use super::ReleaseManifest;
use anyhow::{Context, Result};
use serde::Deserialize;
use std::fs;
use std::io::{IsTerminal, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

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

pub(super) struct ResolvedRelease {
    pub manifest: ReleaseManifest,
    pub download_url: String,
    pub headers: Vec<(&'static str, String)>,
    pub expected_size: Option<u64>,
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

fn spawn_curl_download(url: &str, headers: &[(&str, String)], dst_path: &Path) -> Result<Child> {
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
        .stderr(Stdio::piped())
        .spawn()
        .context("failed to execute curl")
}

pub(super) fn curl_download_to_file(
    url: &str,
    headers: &[(&str, String)],
    dst_path: &Path,
    expected_bytes: Option<u64>,
) -> Result<()> {
    let mut child = spawn_curl_download(url, headers, dst_path)?;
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
            let line = format_download_progress(
                downloaded,
                expected_bytes,
                started.elapsed().as_secs_f64(),
                24,
            );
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

fn fetch_public_release(
    base_override: Option<&str>,
    repo: &str,
    clean_tag: Option<&str>,
    target: &str,
) -> Result<ResolvedRelease> {
    let prefix = resolve_public_release_prefix(base_override, repo, clean_tag);
    let manifest_bytes = curl_get_bytes(&format!("{}/latest.json", prefix), &[])?;
    let parsed: ReleaseManifest =
        serde_json::from_slice(&manifest_bytes).context("invalid latest.json manifest")?;
    let Some(entry) = parsed.targets.get(target) else {
        anyhow::bail!("no release asset published for target '{}'", target);
    };
    let download_url = format!("{}/{}", prefix, entry.asset);
    let expected_size = (entry.size > 0).then_some(entry.size);
    Ok(ResolvedRelease {
        manifest: parsed,
        download_url,
        headers: Vec::new(),
        expected_size,
    })
}

fn fetch_authenticated_release(
    base_override: Option<&str>,
    repo: &str,
    clean_tag: Option<&str>,
    target: &str,
    tok: &str,
) -> Result<ResolvedRelease> {
    let meta_url = resolve_api_release_url(base_override, repo, clean_tag);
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
    let Some(entry) = parsed.targets.get(target) else {
        anyhow::bail!("no release asset published for target '{}'", target);
    };
    let tar_asset = find_github_asset(&rel.assets, &entry.asset)?;
    let raw_size = if tar_asset.size > 0 {
        tar_asset.size
    } else {
        entry.size
    };
    let expected_size = (raw_size > 0).then_some(raw_size);
    Ok(ResolvedRelease {
        manifest: parsed,
        download_url: tar_asset.url.clone(),
        headers: stream_headers,
        expected_size,
    })
}

pub(super) fn resolve_release_artifact(
    token: Option<&str>,
    base_override: Option<&str>,
    repo: &str,
    clean_tag: Option<&str>,
    target: &str,
) -> Result<ResolvedRelease> {
    match token {
        None => fetch_public_release(base_override, repo, clean_tag, target),
        Some(tok) => fetch_authenticated_release(base_override, repo, clean_tag, target, tok),
    }
}
