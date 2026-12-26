use anyhow::{bail, Result};
use kernel_core::config::{normalize_allowed_host, Config};
use kernel_core::models::now_utc_rfc3339;
use kernel_core::remote::RemoteAccessState;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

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

pub(super) fn is_executable_file(path: &Path) -> bool {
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

pub(super) fn probe_tailscale_binary() -> Result<PathBuf> {
    let env_bin = std::env::var("TAILSCALE_BIN").ok();
    let path_env = std::env::var("PATH").ok();
    let candidates = default_tailscale_candidates(path_env.as_deref());
    probe_tailscale_binary_in(env_bin.as_deref(), &candidates)
}

pub(super) fn run_tailscale_cmd(bin: &Path, args: &[&str]) -> Result<String> {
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

pub(super) fn teardown_managed_serve_rule(bin: &Path, state: &RemoteAccessState) -> Result<()> {
    let flag = if state.mode == "https" {
        format!("--https={}", state.serve_port)
    } else {
        format!("--tcp={}", state.serve_port)
    };
    let _ = run_tailscale_cmd(bin, &["serve", &flag, "off"])?;
    Ok(())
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

pub(super) fn build_state_for_mode(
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
