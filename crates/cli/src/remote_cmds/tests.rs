use super::tailscale::{build_state_for_mode, is_executable_file};
use super::*;
use kernel_core::config::Config;
use serde_json::json;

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
    assert_eq!(
        probe_tailscale_binary_in(None, &[non_exec.clone(), fake_bin.clone()]).unwrap(),
        fake_bin
    );
    assert!(probe_tailscale_binary_in(None, &[non_exec]).is_err());

    let node_https = parse_tailscale_status_json(
        r#"{"BackendState":"Running","Self":{"DNSName":"Node1.Tailnet.ts.net.","TailscaleIPs":["100.64.1.2","fd7a::1"]},"CertDomains":["Node1.Tailnet.ts.net."]}"#,
        Some(false),
    )
    .unwrap();
    assert!(node_https.has_https_cert());
    assert_eq!(
        node_https.primary_ip_authority().as_deref(),
        Some("100.64.1.2")
    );

    let st_https = build_state_for_mode(&node_https, "https", 23653).unwrap();
    let sn_https = build_remote_snippets(Some(&st_https), Some(&node_https));
    assert!(sn_https["host_rule"]
        .as_str()
        .unwrap()
        .contains("node1.tailnet.ts.net -> 100.64.1.2"));
    assert!(sn_https["split_dns"]
        .as_str()
        .unwrap()
        .contains("100.100.100.100"));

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
    assert_eq!(
        node_v6.primary_ip_authority().as_deref(),
        Some("[fd7a::2]")
    );
    assert!(build_state_for_mode(&node_v6, "https", 23653).is_err());
    let st_tcp = build_state_for_mode(&node_v6, "tcp", 23653).unwrap();
    assert_eq!(st_tcp.url, "http://[fd7a::2]:23653");
    assert!(st_tcp.tcp_hosts.contains(&"box".to_string()));
    let sn_tcp = build_remote_snippets(Some(&st_tcp), Some(&node_v6));
    assert!(sn_tcp["host_rule"]
        .as_str()
        .unwrap()
        .contains("no hostname override required"));
    assert_eq!(build_remote_snippets(None, None), json!({}));

    let node_empty =
        parse_tailscale_status_json(r#"{"BackendState":"Running","Self":{}}"#, None).unwrap();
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
    cfg.allowed_hosts = vec![
        "node1.tailnet.ts.net".into(),
        "other.local".into(),
        "bad host".into(),
    ];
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
