use super::qr::render_terminal_qr;
use super::tailscale::{
    build_remote_snippets, build_state_for_mode, inspect_tailscale_node,
    legacy_allowed_hosts_overlap, probe_tailscale_binary, run_tailscale_cmd,
    teardown_managed_serve_rule, TailscaleNodeInfo,
};
use super::{RemoteAction, TailscaleAction};
use crate::agent_cmds::{try_print_stdout_line, uds_client_for_space};
use anyhow::{bail, Result};
use http::Method;
use kernel_core::branding::DEFAULT_SPACE_ID;
use kernel_core::config::Config;
use kernel_core::remote::{
    clear_remote_state, load_remote_state, save_remote_state, RemoteAccessState,
};
use kernel_core::space::resolve_space;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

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
            run_pair_action(home, explicit_space, ttl, url, no_qr, as_json).await?;
        }
    }
    Ok(())
}

struct PairOutput<'a> {
    space: &'a str,
    pair_url: &'a str,
    base_url: &'a str,
    code: &'a str,
    ttl_secs: u64,
    expires_at: &'a str,
    is_remote: bool,
    no_qr: bool,
    as_json: bool,
}

fn print_pair_output(out: &PairOutput<'_>) -> Result<()> {
    if out.as_json {
        let payload = json!({
            "ok": true,
            "space": out.space,
            "pair_url": out.pair_url,
            "base_url": out.base_url,
            "code": out.code,
            "ttl_secs": out.ttl_secs,
            "expires_at": out.expires_at,
            "remote_active": out.is_remote,
        });
        let rendered = serde_json::to_string_pretty(&payload)?;
        try_print_stdout_line(&rendered)?;
        return Ok(());
    }
    if !out.no_qr {
        let qr = render_terminal_qr(out.pair_url)?;
        try_print_stdout_line(&qr)?;
    }
    try_print_stdout_line(&format!("Pair URL : {}", out.pair_url))?;
    try_print_stdout_line(&format!(
        "Security : Single-use · expires in {}s ({})",
        out.ttl_secs, out.expires_at
    ))?;
    if !out.is_remote {
        try_print_stdout_line(
            "Tip      : Run `chaosfold remote tailscale on` first to generate a phone/iPad Tailscale URL.",
        )?;
    }
    Ok(())
}

async fn run_pair_action(
    home: &Path,
    explicit_space: Option<&str>,
    ttl: u64,
    url: Option<String>,
    no_qr: bool,
    as_json: bool,
) -> Result<()> {
    let cfg = Config::load_strict(home)?;
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let resolved = resolve_space(home, &cfg, &cwd, explicit_space).map_err(anyhow::Error::msg)?;
    let space = resolved.space.as_str();
    let client = uds_client_for_space(home, space);
    client.ensure_daemon_running().await?;
    let resp = client
        .request_ok(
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
        .trim()
        .to_string();
    if code.is_empty() {
        bail!("daemon returned empty pairing code");
    }
    let eff_ttl = resp.get("ttl_secs").and_then(Value::as_u64).unwrap_or(ttl);
    let expires_at = resp
        .get("expires_at")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let (base_url, is_remote) = resolve_pair_base_url(&resp, url.as_deref())?;
    let include_space = explicit_space.is_some() || space != DEFAULT_SPACE_ID;
    let pair_url = if include_space {
        format!("{}/?pair={}&space={}", base_url, code, space)
    } else {
        format!("{}/?pair={}", base_url, code)
    };
    print_pair_output(&PairOutput {
        space,
        pair_url: &pair_url,
        base_url: &base_url,
        code: &code,
        ttl_secs: eff_ttl,
        expires_at: &expires_at,
        is_remote,
        no_qr,
        as_json,
    })
}

fn resolve_pair_base_url(resp: &Value, explicit_url: Option<&str>) -> Result<(String, bool)> {
    let http_port = resp
        .get("http_port")
        .and_then(Value::as_u64)
        .unwrap_or(kernel_core::branding::DEFAULT_HTTP_PORT as u64);
    if http_port == 0 {
        bail!(
            "daemon HTTP listener is disabled (http_port = 0); set a non-zero http_port in config.toml"
        );
    }
    let remote_url = resp
        .get("remote")
        .and_then(|r| r.get("url"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    if let Some(u) = explicit_url.map(str::trim).filter(|s| !s.is_empty()) {
        Ok((u.trim_end_matches('/').to_string(), true))
    } else if let Some(ru) = remote_url {
        Ok((ru.trim_end_matches('/').to_string(), true))
    } else {
        Ok((format!("http://127.0.0.1:{}", http_port), false))
    }
}

fn run_tailscale_action(home: &Path, action: TailscaleAction) -> Result<()> {
    let cfg = Config::load_or_default(home);
    match action {
        TailscaleAction::On {
            mode,
            port,
            json: as_json,
        } => run_tailscale_on(home, &cfg, &mode, port, as_json),
        TailscaleAction::Off { json: as_json } => run_tailscale_off(home, as_json),
        TailscaleAction::Status { json: as_json } => run_tailscale_status(home, &cfg, as_json),
    }
}

fn run_tailscale_on(
    home: &Path,
    cfg: &Config,
    mode: &str,
    port: Option<u16>,
    as_json: bool,
) -> Result<()> {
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
    let overlap = legacy_allowed_hosts_overlap(cfg, &next_state);
    let snippets = build_remote_snippets(Some(&next_state), Some(&info));
    print_tailscale_on_output(&next_state, &info, &overlap, &snippets, as_json)
}

fn print_tailscale_on_output(
    next_state: &RemoteAccessState,
    info: &TailscaleNodeInfo,
    overlap: &[String],
    snippets: &Value,
    as_json: bool,
) -> Result<()> {
    if as_json {
        let payload = json!({
            "ok": true,
            "state": next_state,
            "corp_dns": info.corp_dns,
            "legacy_allowed_hosts_overlap": overlap,
            "snippets": snippets,
        });
        let rendered = serde_json::to_string_pretty(&payload)?;
        try_print_stdout_line(&rendered)?;
        return Ok(());
    }

    try_print_stdout_line(&format!(
        "Tailscale remote access enabled ({} mode): {}",
        next_state.mode, next_state.url
    ))?;
    try_print_stdout_line(
        "Dynamic allowlist updated in run/remote.state.json (daemon reloads automatically; no config.toml allowed_hosts needed).",
    )?;
    if !overlap.is_empty() {
        try_print_stdout_line(&format!(
            "Cleanup hint: you can now remove redundant config.toml allowed_hosts entries: {}",
            overlap.join(", ")
        ))?;
    }
    try_print_stdout_line(
        "Next: run `chaosfold remote pair` to scan a 60s single-use QR code on iPad/iPhone.",
    )?;
    Ok(())
}

fn run_tailscale_off(home: &Path, as_json: bool) -> Result<()> {
    let Some(prev) = load_remote_state(home) else {
        if as_json {
            try_print_stdout_line(&serde_json::to_string_pretty(&json!({
                "ok": true,
                "already_disabled": true,
            }))?)?;
        } else {
            try_print_stdout_line("Tailscale remote access is already disabled.")?;
        }
        return Ok(());
    };
    let bin = probe_tailscale_binary()?;
    teardown_managed_serve_rule(&bin, &prev)?;
    clear_remote_state(home)?;
    if as_json {
        try_print_stdout_line(&serde_json::to_string_pretty(&json!({
            "ok": true,
            "disabled": true,
            "removed_mode": prev.mode,
            "removed_serve_port": prev.serve_port,
        }))?)?;
    } else {
        try_print_stdout_line(&format!(
            "Tailscale remote access disabled (removed managed {} port {} rule and cleared run/remote.state.json).",
            prev.mode, prev.serve_port
        ))?;
    }
    Ok(())
}

fn run_tailscale_status(home: &Path, cfg: &Config, as_json: bool) -> Result<()> {
    let state = load_remote_state(home);
    let bin_opt = probe_tailscale_binary().ok();
    let node = bin_opt
        .as_deref()
        .and_then(|b| inspect_tailscale_node(b).ok());
    let overlap = state
        .as_ref()
        .map(|st| legacy_allowed_hosts_overlap(cfg, st))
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
        try_print_stdout_line(&rendered)?;
        return Ok(());
    }

    print_tailscale_status_text(state.as_ref(), node.as_ref(), &overlap, &snippets)
}

fn print_tailscale_status_text(
    state: Option<&RemoteAccessState>,
    node: Option<&TailscaleNodeInfo>,
    overlap: &[String],
    snippets: &Value,
) -> Result<()> {
    if let Some(st) = state {
        try_print_stdout_line(&format!(
            "Remote Tailscale : enabled ({} mode -> {})",
            st.mode, st.url
        ))?;
    } else {
        try_print_stdout_line("Remote Tailscale : disabled")?;
    }
    if let Some(n) = node {
        try_print_stdout_line(&format!(
            "Tailscale Node   : {} (state={}, https_cert_ready={}, corp_dns={:?})",
            n.dns_name,
            n.backend_state,
            n.has_https_cert(),
            n.corp_dns
        ))?;
    } else {
        try_print_stdout_line("Tailscale Node   : unavailable")?;
    }
    if !overlap.is_empty() {
        try_print_stdout_line(&format!("Legacy overlap   : {}", overlap.join(", ")))?;
    }
    if let Some(hr) = snippets.get("host_rule").and_then(Value::as_str) {
        try_print_stdout_line(&format!("\nRouting guidance : {}", hr))?;
    }
    if let Some(sd) = snippets.get("split_dns").and_then(Value::as_str) {
        try_print_stdout_line(&format!("Split-DNS note   : {} (CorpDNS=false)", sd))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_pair_base_url_rejects_disabled_http_port_zero() {
        let resp = json!({ "http_port": 0 });
        let err = resolve_pair_base_url(&resp, None).unwrap_err().to_string();
        assert!(err.contains("http_port = 0"), "unexpected error: {err}");
    }
}
