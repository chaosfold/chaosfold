use crate::agent_cmds::{print_stdout_line, uds_client_for_space};
use anyhow::{bail, Result};
use clap::Subcommand;
use http::Method;
use kernel_core::config::{normalize_allowed_host, Config};
use kernel_core::models::now_utc_rfc3339;
use kernel_core::remote::{
    clear_remote_state, load_remote_state, save_remote_state, RemoteAccessState,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Subcommand, Debug, Clone)]
pub enum RemoteAction {
    /// Manage local Tailscale Serve (auto L7 HTTPS or zero-CT L4 TCP over WireGuard)
    Tailscale {
        #[command(subcommand)]
        action: TailscaleAction,
    },
    /// Mint a 60-second single-use QR pairing link for iPad / iPhone Workbench login
    Pair {
        /// Pairing link TTL in seconds (clamped to 15..=300, default: 60)
        #[arg(long, default_value_t = 60)]
        ttl: u64,
        /// Explicit base URL override (default: active remote URL or http://127.0.0.1:<port>)
        #[arg(long)]
        url: Option<String>,
        /// Skip rendering the terminal QR code
        #[arg(long)]
        no_qr: bool,
        /// Output structured JSON instead of human-readable text + QR
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug, Clone)]
pub enum TailscaleAction {
    /// Enable Tailscale Serve for local Chaosfold Workbench and write run/remote.state.json
    On {
        /// Mode: `auto` (HTTPS if CertDomains ready, else TCP), `https`, or `tcp`
        #[arg(long, default_value = "auto")]
        mode: String,
        /// Override local Chaosfold HTTP port (default: config.toml http_port)
        #[arg(long)]
        port: Option<u16>,
        /// Output structured JSON
        #[arg(long)]
        json: bool,
    },
    /// Disable Chaosfold's managed Tailscale Serve rule and clear run/remote.state.json
    Off {
        /// Output structured JSON
        #[arg(long)]
        json: bool,
    },
    /// Inspect managed Tailscale status, active URL, and routing / split-DNS guidance
    Status {
        /// Output structured JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailscaleNodeInfo {
    pub backend_state: String,
    pub dns_name: String,
    pub tailscale_ips: Vec<String>,
    pub cert_domains: Vec<String>,
    pub corp_dns: Option<bool>,
}

impl TailscaleNodeInfo {
    pub fn has_https_cert(&self) -> bool {
        !self.dns_name.is_empty() && self.cert_domains.iter().any(|d| d == &self.dns_name)
    }

    pub fn primary_ip_authority(&self) -> Option<String> {
        if let Some(v4) = self.tailscale_ips.iter().find(|ip| !ip.contains(':')) {
            return Some(v4.clone());
        }
        self.tailscale_ips.first().map(|v6| format!("[{}]", v6))
    }

    pub fn ipv4(&self) -> Option<&str> {
        self.tailscale_ips
            .iter()
            .find(|ip| !ip.contains(':'))
            .map(String::as_str)
    }
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

pub fn default_tailscale_candidates(path_env: Option<&str>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(raw) = path_env {
        for dir in std::env::split_paths(raw) {
            if !dir.as_os_str().is_empty() {
                out.push(dir.join("tailscale"));
            }
        }
    }
    for fixed in [
        "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
        "/opt/homebrew/bin/tailscale",
        "/usr/local/bin/tailscale",
    ] {
        out.push(PathBuf::from(fixed));
    }
    out
}

pub fn probe_tailscale_binary_in(
    override_bin: Option<&str>,
    candidates: &[PathBuf],
) -> Result<PathBuf> {
    if let Some(raw) = override_bin.map(str::trim).filter(|s| !s.is_empty()) {
        let p = PathBuf::from(raw);
        if is_executable_file(&p) {
            return Ok(p);
        }
        bail!("TAILSCALE_BIN is not an executable file: {}", raw);
    }
    for cand in candidates {
        if is_executable_file(cand) {
            return Ok(cand.clone());
        }
    }
    bail!(
        "tailscale CLI not found (checked PATH, /Applications/Tailscale.app/Contents/MacOS/Tailscale, /opt/homebrew/bin, /usr/local/bin)"
    );
}

fn probe_tailscale_binary() -> Result<PathBuf> {
    let env_bin = std::env::var("TAILSCALE_BIN").ok();
    let path_env = std::env::var("PATH").ok();
    let candidates = default_tailscale_candidates(path_env.as_deref());
    probe_tailscale_binary_in(env_bin.as_deref(), &candidates)
}

fn run_tailscale_cmd(bin: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new(bin).args(args).output()?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        bail!("tailscale {} failed: {}", args.join(" "), detail);
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

pub fn parse_tailscale_status_json(raw: &str, corp_dns: Option<bool>) -> Result<TailscaleNodeInfo> {
    let v: Value = serde_json::from_str(raw)?;
    let backend_state = v
        .get("BackendState")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let dns_name = v
        .get("Self")
        .and_then(|s| s.get("DNSName"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let tailscale_ips: Vec<String> = v
        .get("Self")
        .and_then(|s| s.get("TailscaleIPs"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect();
    let cert_domains: Vec<String> = v
        .get("CertDomains")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|s| s.trim().trim_end_matches('.').to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    Ok(TailscaleNodeInfo {
        backend_state,
        dns_name,
        tailscale_ips,
        cert_domains,
        corp_dns,
    })
}

pub fn inspect_tailscale_node(bin: &Path) -> Result<TailscaleNodeInfo> {
    let raw = run_tailscale_cmd(bin, &["status", "--json"])?;
    let corp_dns = Command::new(bin)
        .args(["debug", "prefs"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| serde_json::from_slice::<Value>(&o.stdout).ok())
        .and_then(|v| v.get("CorpDNS").and_then(Value::as_bool));
    parse_tailscale_status_json(&raw, corp_dns)
}

fn teardown_managed_serve_rule(bin: &Path, state: &RemoteAccessState) -> Result<()> {
    let flag = if state.mode == "https" {
        format!("--https={}", state.serve_port)
    } else {
        format!("--tcp={}", state.serve_port)
    };
    let _ = run_tailscale_cmd(bin, &["serve", &flag, "off"])?;
    Ok(())
}

/// Render a high-contrast, terminal-theme-independent QR code using 256-color full-cell
/// background blocks (`#000000` black on `#ffffff` white, 2 spaces per module, 2-module
/// quiet zone). Cell backgrounds fill the entire line height without horizontal cracks
/// on light or dark terminals regardless of font metrics or line spacing.
pub fn render_terminal_qr(url: &str) -> Result<String> {
    const BG_DARK: &str = "\x1b[48;5;16m";
    const BG_LIGHT: &str = "\x1b[48;5;231m";
    const RESET: &str = "\x1b[0m";
    const QUIET: usize = 2;

    let code = qrcode::QrCode::with_error_correction_level(url.as_bytes(), qrcode::EcLevel::L)?;
    let w = code.width();
    let colors = code.to_colors();
    let total = w + QUIET * 2;
    let mut lines = Vec::with_capacity(total);

    for row in 0..total {
        let mut line = String::with_capacity(total * 4 + 16);
        let mut cur_dark: Option<bool> = None;
        for col in 0..total {
            let is_dark = row >= QUIET
                && row < QUIET + w
                && col >= QUIET
                && col < QUIET + w
                && colors[(row - QUIET) * w + (col - QUIET)] == qrcode::Color::Dark;
            if cur_dark != Some(is_dark) {
                line.push_str(if is_dark { BG_DARK } else { BG_LIGHT });
                cur_dark = Some(is_dark);
            }
            line.push_str("  ");
        }
        line.push_str(RESET);
        lines.push(line);
    }
    Ok(lines.join("\n"))
}

pub fn legacy_allowed_hosts_overlap(cfg: &Config, state: &RemoteAccessState) -> Vec<String> {
    let (https_only, tcp) = state.normalized_host_sets();
    let mut overlap = Vec::new();
    for raw in &cfg.allowed_hosts {
        if let Some(norm) = normalize_allowed_host(raw) {
            if https_only.contains(&norm) || tcp.contains(&norm) {
                overlap.push(raw.clone());
            }
        }
    }
    overlap
}

pub fn build_remote_snippets(
    state: Option<&RemoteAccessState>,
    node: Option<&TailscaleNodeInfo>,
) -> Value {
    let Some(st) = state else {
        return json!({});
    };
    if st.mode == "https" {
        let ipv4 = node.and_then(TailscaleNodeInfo::ipv4).unwrap_or("<tailscale_ipv4>");
        let host_rule = format!(
            "Direct route: 100.64.0.0/10 (Tailscale CGNAT) and {} -> {}",
            st.dns_name, ipv4
        );
        let split_dns = if node.and_then(|n| n.corp_dns) == Some(false) {
            Some(
                "Split-DNS: forward *.ts.net queries to Tailscale MagicDNS (100.100.100.100) and bypass any local VPN/proxy for 100.64.0.0/10"
                    .to_string(),
            )
        } else {
            None
        };
        json!({
            "host_rule": host_rule,
            "split_dns": split_dns,
        })
    } else {
        json!({
            "host_rule": "Direct route: 100.64.0.0/10 (Tailscale CGNAT; no hostname override required in TCP mode)",
            "split_dns": Value::Null,
        })
    }
}

fn build_state_for_mode(
    info: &TailscaleNodeInfo,
    mode: &str,
    local_port: u16,
) -> Result<RemoteAccessState> {
    if mode == "https" {
        if !info.has_https_cert() {
            bail!(
                "Tailscale HTTPS certificates are not enabled for '{}' (CertDomains is empty). Enable DNS -> HTTPS Certificates in Tailscale Admin Console, or pass `--mode tcp` for zero-CT-log WireGuard HTTP.",
                info.dns_name
            );
        }
        return Ok(RemoteAccessState {
            provider: "tailscale".into(),
            mode: "https".into(),
            url: format!("https://{}", info.dns_name),
            local_port,
            serve_port: 443,
            dns_name: info.dns_name.clone(),
            https_only_hosts: vec![info.dns_name.clone()],
            tcp_hosts: Vec::new(),
            updated_at: now_utc_rfc3339(),
        });
    }
    let Some(primary_ip) = info.primary_ip_authority() else {
        bail!("Tailscale node reported no TailscaleIPs");
    };
    let mut tcp_hosts = info.tailscale_ips.clone();
    if !info.dns_name.is_empty() {
        tcp_hosts.push(info.dns_name.clone());
        if let Some((short, _)) = info.dns_name.split_once('.').filter(|(s, _)| !s.is_empty()) {
            tcp_hosts.push(short.to_string());
        }
    }
    Ok(RemoteAccessState {
        provider: "tailscale".into(),
        mode: "tcp".into(),
        url: format!("http://{}:{}", primary_ip, local_port),
        local_port,
        serve_port: local_port,
        dns_name: info.dns_name.clone(),
        https_only_hosts: Vec::new(),
        tcp_hosts,
        updated_at: now_utc_rfc3339(),
    })
}

pub async fn run_remote_action(
    home: &Path,
    explicit_space: Option<&str>,
    action: RemoteAction,
) -> Result<()> {
    match action {
        RemoteAction::Tailscale { action: ts_action } => {
            run_tailscale_action(home, ts_action)?;
        }
        RemoteAction::Pair {
            ttl,
            url,
            no_qr,
            json: as_json,
        } => {
            let space = explicit_space.unwrap_or(kernel_core::branding::DEFAULT_SPACE_ID);
            let client = uds_client_for_space(home, space);
            client.ensure_daemon_running().await?;
            let (_, resp) = client
                .request(
                    Method::POST,
                    "/api/v1/auth/pair",
                    Some(json!({ "ttl_secs": ttl })),
                    None,
                    None,
                )
                .await?;
            let code = resp
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let eff_ttl = resp.get("ttl_secs").and_then(Value::as_u64).unwrap_or(ttl);
            let expires_at = resp
                .get("expires_at")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let http_port = resp
                .get("http_port")
                .and_then(Value::as_u64)
                .unwrap_or(kernel_core::branding::DEFAULT_HTTP_PORT as u64);
            let remote_url = resp
                .get("remote")
                .and_then(|r| r.get("url"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            let (base_url, is_remote) = if let Some(u) =
                url.as_deref().map(str::trim).filter(|s| !s.is_empty())
            {
                (u.trim_end_matches('/').to_string(), true)
            } else if let Some(ru) = remote_url {
                (ru.trim_end_matches('/').to_string(), true)
            } else {
                (format!("http://127.0.0.1:{}", http_port), false)
            };
            let pair_url = format!("{}/?pair={}", base_url, code);

            if as_json {
                let payload = json!({
                    "ok": true,
                    "pair_url": pair_url,
                    "base_url": base_url,
                    "code": code,
                    "ttl_secs": eff_ttl,
                    "expires_at": expires_at,
                    "remote_active": is_remote,
                });
                let rendered = serde_json::to_string_pretty(&payload)?;
                print_stdout_line(&rendered);
                return Ok(());
            }

            if !no_qr {
                let qr = render_terminal_qr(&pair_url)?;
                print_stdout_line(&qr);
            }
            print_stdout_line(&format!("Pair URL : {}", pair_url));
            print_stdout_line(&format!(
                "Security : Single-use · expires in {}s ({})",
                eff_ttl, expires_at
            ));
            if !is_remote {
                print_stdout_line(
                    "Tip      : Run `chaosfold remote tailscale on` first to generate a phone/iPad Tailscale URL.",
                );
            }
        }
    }
    Ok(())
}

fn run_tailscale_action(home: &Path, action: TailscaleAction) -> Result<()> {
    let cfg = Config::load_or_default(home);
    match action {
        TailscaleAction::On {
            mode,
            port,
            json: as_json,
        } => {
            let local_port = port.unwrap_or(cfg.http_port);
            if local_port == 0 {
                bail!("http_port is disabled (0); set a non-zero http_port in config.toml or pass --port");
            }
            let mode_norm = mode.trim().to_ascii_lowercase();
            if !matches!(mode_norm.as_str(), "auto" | "https" | "tcp") {
                bail!("invalid --mode '{}'; expected auto, https, or tcp", mode);
            }
            let bin = probe_tailscale_binary()?;
            let info = inspect_tailscale_node(&bin)?;
            if info.backend_state != "Running" {
                bail!(
                    "Tailscale is not running (BackendState='{}'); start/sign in to Tailscale first",
                    info.backend_state
                );
            }
            let effective_mode = if mode_norm == "auto" {
                if info.has_https_cert() {
                    "https"
                } else {
                    "tcp"
                }
            } else {
                mode_norm.as_str()
            };
            let next_state = build_state_for_mode(&info, effective_mode, local_port)?;

            if let Some(prev) = load_remote_state(home) {
                if prev.mode != next_state.mode || prev.serve_port != next_state.serve_port {
                    let _ = teardown_managed_serve_rule(&bin, &prev);
                }
            }

            if next_state.mode == "https" {
                let target = format!("http://127.0.0.1:{}", local_port);
                run_tailscale_cmd(&bin, &["serve", "--bg", &target])?;
            } else {
                let tcp_flag = format!("--tcp={}", local_port);
                let target = format!("tcp://127.0.0.1:{}", local_port);
                run_tailscale_cmd(&bin, &["serve", "--bg", &tcp_flag, &target])?;
            }

            save_remote_state(home, &next_state)?;
            let overlap = legacy_allowed_hosts_overlap(&cfg, &next_state);
            let snippets = build_remote_snippets(Some(&next_state), Some(&info));

            if as_json {
                let payload = json!({
                    "ok": true,
                    "state": next_state,
                    "corp_dns": info.corp_dns,
                    "legacy_allowed_hosts_overlap": overlap,
                    "snippets": snippets,
                });
                let rendered = serde_json::to_string_pretty(&payload)?;
                print_stdout_line(&rendered);
                return Ok(());
            }

            print_stdout_line(&format!(
                "Tailscale remote access enabled ({} mode): {}",
                next_state.mode, next_state.url
            ));
            print_stdout_line(
                "Dynamic allowlist updated in run/remote.state.json (daemon reloads automatically; no config.toml allowed_hosts needed).",
            );
            if !overlap.is_empty() {
                print_stdout_line(&format!(
                    "Cleanup hint: you can now remove redundant config.toml allowed_hosts entries: {}",
                    overlap.join(", ")
                ));
            }
            print_stdout_line("Next: run `chaosfold remote pair` to scan a 60s single-use QR code on iPad/iPhone.");
        }
        TailscaleAction::Off { json: as_json } => {
            let Some(prev) = load_remote_state(home) else {
                if as_json {
                    print_stdout_line(&serde_json::to_string_pretty(&json!({
                        "ok": true,
                        "already_disabled": true,
                    }))?);
                } else {
                    print_stdout_line("Tailscale remote access is already disabled.");
                }
                return Ok(());
            };
            let bin = probe_tailscale_binary()?;
            teardown_managed_serve_rule(&bin, &prev)?;
            clear_remote_state(home)?;
            if as_json {
                print_stdout_line(&serde_json::to_string_pretty(&json!({
                    "ok": true,
                    "disabled": true,
                    "removed_mode": prev.mode,
                    "removed_serve_port": prev.serve_port,
                }))?);
            } else {
                print_stdout_line(&format!(
                    "Tailscale remote access disabled (removed managed {} port {} rule and cleared run/remote.state.json).",
                    prev.mode, prev.serve_port
                ));
            }
        }
        TailscaleAction::Status { json: as_json } => {
            let state = load_remote_state(home);
            let bin_opt = probe_tailscale_binary().ok();
            let node = bin_opt
                .as_deref()
                .and_then(|b| inspect_tailscale_node(b).ok());
            let overlap = state
                .as_ref()
                .map(|st| legacy_allowed_hosts_overlap(&cfg, st))
                .unwrap_or_default();
            let snippets = build_remote_snippets(state.as_ref(), node.as_ref());

            if as_json {
                let payload = json!({
                    "ok": true,
                    "enabled": state.is_some(),
                    "state": state,
                    "tailscale_bin": bin_opt.as_ref().map(|p| p.to_string_lossy().to_string()),
                    "backend_state": node.as_ref().map(|n| n.backend_state.clone()),
                    "dns_name": node.as_ref().map(|n| n.dns_name.clone()),
                    "tailscale_ips": node.as_ref().map(|n| n.tailscale_ips.clone()),
                    "https_cert_ready": node.as_ref().map(TailscaleNodeInfo::has_https_cert),
                    "corp_dns": node.as_ref().and_then(|n| n.corp_dns),
                    "legacy_allowed_hosts_overlap": overlap,
                    "snippets": snippets,
                });
                let rendered = serde_json::to_string_pretty(&payload)?;
                print_stdout_line(&rendered);
                return Ok(());
            }

            if let Some(ref st) = state {
                print_stdout_line(&format!(
                    "Remote Tailscale : enabled ({} mode -> {})",
                    st.mode, st.url
                ));
            } else {
                print_stdout_line("Remote Tailscale : disabled");
            }
            if let Some(ref n) = node {
                print_stdout_line(&format!(
                    "Tailscale Node   : {} (state={}, https_cert_ready={}, corp_dns={:?})",
                    n.dns_name,
                    n.backend_state,
                    n.has_https_cert(),
                    n.corp_dns
                ));
            } else {
                print_stdout_line("Tailscale Node   : unavailable");
            }
            if !overlap.is_empty() {
                print_stdout_line(&format!(
                    "Legacy overlap   : {}",
                    overlap.join(", ")
                ));
            }
            if let Some(hr) = snippets.get("host_rule").and_then(Value::as_str) {
                print_stdout_line(&format!("\nRouting guidance : {}", hr));
            }
            if let Some(sd) = snippets.get("split_dns").and_then(Value::as_str) {
                print_stdout_line(&format!("Split-DNS note   : {} (CorpDNS=false)", sd));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_parse_qr_and_snippets_cover_all_branches() {
        let dir = tempfile::tempdir().unwrap();
        let fake_bin = dir.path().join("tailscale");
        std::fs::write(&fake_bin, "#!/bin/sh\necho ok\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let non_exec = dir.path().join("not_exec");
        std::fs::write(&non_exec, "plain").unwrap();
        let sub_dir = dir.path().join("subdir");
        std::fs::create_dir_all(&sub_dir).unwrap();

        assert!(!is_executable_file(&dir.path().join("missing")));
        assert!(!is_executable_file(&sub_dir));
        assert!(!is_executable_file(&non_exec));
        assert!(is_executable_file(&fake_bin));

        let cands = default_tailscale_candidates(Some(&format!("{}:", dir.path().display())));
        assert!(cands.iter().any(|p| p == &fake_bin));
        assert_eq!(default_tailscale_candidates(None).len(), 3);

        assert_eq!(
            probe_tailscale_binary_in(Some(fake_bin.to_str().unwrap()), &[]).unwrap(),
            fake_bin
        );
        assert!(probe_tailscale_binary_in(Some(non_exec.to_str().unwrap()), &[]).is_err());
        assert_eq!(probe_tailscale_binary_in(None, &[non_exec.clone(), fake_bin.clone()]).unwrap(), fake_bin);
        assert!(probe_tailscale_binary_in(None, &[non_exec]).is_err());

        let node_https = parse_tailscale_status_json(
            r#"{"BackendState":"Running","Self":{"DNSName":"Node1.Tailnet.ts.net.","TailscaleIPs":["100.64.1.2","fd7a::1"]},"CertDomains":["Node1.Tailnet.ts.net."]}"#,
            Some(false),
        )
        .unwrap();
        assert!(node_https.has_https_cert());
        assert_eq!(node_https.primary_ip_authority().as_deref(), Some("100.64.1.2"));

        let st_https = build_state_for_mode(&node_https, "https", 23653).unwrap();
        let sn_https = build_remote_snippets(Some(&st_https), Some(&node_https));
        assert!(sn_https["host_rule"].as_str().unwrap().contains("node1.tailnet.ts.net -> 100.64.1.2"));
        assert!(sn_https["split_dns"].as_str().unwrap().contains("100.100.100.100"));

        let mut node_corp_true = node_https.clone();
        node_corp_true.corp_dns = Some(true);
        let sn_corp_true = build_remote_snippets(Some(&st_https), Some(&node_corp_true));
        assert!(sn_corp_true["split_dns"].is_null());

        let node_v6 = parse_tailscale_status_json(
            r#"{"BackendState":"Running","Self":{"DNSName":"box.tailnet.ts.net.","TailscaleIPs":["fd7a::2"]},"CertDomains":[]}"#,
            None,
        )
        .unwrap();
        assert!(!node_v6.has_https_cert());
        assert_eq!(node_v6.primary_ip_authority().as_deref(), Some("[fd7a::2]"));
        assert!(build_state_for_mode(&node_v6, "https", 23653).is_err());
        let st_tcp = build_state_for_mode(&node_v6, "tcp", 23653).unwrap();
        assert_eq!(st_tcp.url, "http://[fd7a::2]:23653");
        assert!(st_tcp.tcp_hosts.contains(&"box".to_string()));
        let sn_tcp = build_remote_snippets(Some(&st_tcp), Some(&node_v6));
        assert!(sn_tcp["host_rule"].as_str().unwrap().contains("no hostname override required"));
        assert_eq!(build_remote_snippets(None, None), json!({}));

        let node_empty = parse_tailscale_status_json(r#"{"BackendState":"Running","Self":{}}"#, None).unwrap();
        assert!(build_state_for_mode(&node_empty, "tcp", 23653).is_err());

        let node_ip_only = parse_tailscale_status_json(
            r#"{"BackendState":"Running","Self":{"TailscaleIPs":["100.64.0.9"]}}"#,
            None,
        )
        .unwrap();
        let st_ip_only = build_state_for_mode(&node_ip_only, "tcp", 23653).unwrap();
        assert_eq!(st_ip_only.tcp_hosts, vec!["100.64.0.9"]);

        let node_nodot = parse_tailscale_status_json(
            r#"{"BackendState":"Running","Self":{"DNSName":"boxonly","TailscaleIPs":["100.64.0.10"]}}"#,
            None,
        )
        .unwrap();
        let st_nodot = build_state_for_mode(&node_nodot, "tcp", 23653).unwrap();
        assert_eq!(st_nodot.tcp_hosts, vec!["100.64.0.10", "boxonly"]);

        let mut cfg = Config::default();
        cfg.allowed_hosts = vec!["node1.tailnet.ts.net".into(), "other.local".into(), "bad host".into()];
        assert_eq!(
            legacy_allowed_hosts_overlap(&cfg, &st_https),
            vec!["node1.tailnet.ts.net".to_string()]
        );

        let sample_url = "https://node1.tailnet.ts.net/?pair=pair_demo123";
        let qr = render_terminal_qr(sample_url).unwrap();
        let expected =
            qrcode::QrCode::with_error_correction_level(sample_url.as_bytes(), qrcode::EcLevel::L)
                .unwrap();
        let qr_lines: Vec<&str> = qr.lines().collect();
        let expected_total = expected.width() + 4;
        assert_eq!(qr_lines.len(), expected_total);
        // Top and bottom quiet-zone rows are pure white full-cell background with ANSI reset
        let pure_white_row = format!("\x1b[48;5;231m{}\x1b[0m", "  ".repeat(expected_total));
        assert_eq!(qr_lines[0], pure_white_row);
        assert_eq!(qr_lines[expected_total - 1], pure_white_row);
        // Every row uses only full-cell ANSI background blocks (no half-block glyphs) and resets cleanly
        for line in &qr_lines {
            assert!(line.ends_with("\x1b[0m"));
            assert!(!line.contains('▀') && !line.contains('▄') && !line.contains('█'));
        }
        assert!(qr.contains("\x1b[48;5;16m"));
        assert!(render_terminal_qr(&"a".repeat(4000)).is_err());
    }
}
