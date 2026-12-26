use super::paths::default_user_home;
use kernel_core::branding::{APP_NAME, CLI_BIN};
use std::path::Path;

/// Return an actionable notice when a host config env var (`CODEX_HOME`, `CLAUDE_CONFIG_DIR`,
/// `CURSOR_CONFIG_DIR`) points to a non-default directory while the standard default directory
/// also exists on disk (desktop GUI apps launched from Dock/Finder typically read the default dir).
pub fn custom_host_dir_gui_notice(
    host_label: &str,
    env_var: &str,
    flag: &str,
    installed_dir: &Path,
    default_dir: &Path,
) -> Option<String> {
    if installed_dir == default_dir || !default_dir.exists() {
        return None;
    }
    Some(format!(
        "{host_label}: installed into custom {env_var} ({}); desktop GUI apps launched from Dock/Finder typically read {} — if needed, also run `{env_var}={} {} install {flag}`.",
        installed_dir.display(),
        default_dir.display(),
        default_dir.display(),
        CLI_BIN
    ))
}

pub fn custom_global_host_gui_notice(
    host_label: &str,
    env_var: &str,
    flag: &str,
    default_rel: &str,
    installed_dir: &Path,
) -> Option<String> {
    let default_dir = default_user_home().join(default_rel);
    custom_host_dir_gui_notice(host_label, env_var, flag, installed_dir, &default_dir)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallSummaryEntry {
    pub host: &'static str,
    pub target: String,
    pub file_count: Option<usize>,
    pub bin: Option<String>,
    pub notices: Vec<String>,
}

pub fn resolve_ansi_color(
    is_tty: bool,
    no_color: bool,
    force_color: bool,
    term_dumb: bool,
) -> bool {
    if no_color || term_dumb {
        return false;
    }
    force_color || is_tty
}

pub fn stdout_supports_color() -> bool {
    use std::io::IsTerminal;
    let no_color = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
    let force_color = std::env::var("CLICOLOR_FORCE")
        .or_else(|_| std::env::var("FORCE_COLOR"))
        .is_ok_and(|v| !v.is_empty() && v != "0");
    let term_dumb = std::env::var("TERM").is_ok_and(|v| v.eq_ignore_ascii_case("dumb"));
    resolve_ansi_color(
        std::io::stdout().is_terminal(),
        no_color,
        force_color,
        term_dumb,
    )
}

pub fn format_install_summary(entries: &[InstallSummaryEntry], color: bool) -> String {
    let (green, bold_green, bold, dim, yellow, bold_yellow, reset) = if color {
        (
            "\x1b[32m",
            "\x1b[1;32m",
            "\x1b[1m",
            "\x1b[2m",
            "\x1b[33m",
            "\x1b[1;33m",
            "\x1b[0m",
        )
    } else {
        ("", "", "", "", "", "", "")
    };
    let mut lines = Vec::new();
    let header_bin = entries.iter().find_map(|e| e.bin.as_deref());
    match header_bin {
        Some(bin) => lines.push(format!(
            "{bold_green}✓{reset} {bold}Installed {} hooks{reset} {dim}({bin}){reset}",
            APP_NAME
        )),
        None => lines.push(format!(
            "{bold_green}✓{reset} {bold}Installed {} hooks{reset}",
            APP_NAME
        )),
    }
    let pad = entries.iter().map(|e| e.host.len()).max().unwrap_or(0);
    for entry in entries {
        match entry.file_count {
            Some(n) => {
                let unit = if n == 1 { "file" } else { "files" };
                lines.push(format!(
                    "  {green}✓{reset} {:<width$}  {dim}{} ({} {}){reset}",
                    entry.host,
                    entry.target,
                    n,
                    unit,
                    width = pad
                ));
            }
            None => lines.push(format!(
                "  {green}✓{reset} {:<width$}  {dim}{}{reset}",
                entry.host,
                entry.target,
                width = pad
            )),
        }
    }
    let notices: Vec<&str> = entries
        .iter()
        .flat_map(|e| e.notices.iter().map(String::as_str))
        .collect();
    if !notices.is_empty() {
        lines.push(String::new());
        lines.push(format!("{bold_yellow}! Next steps:{reset}"));
        for notice in notices {
            lines.push(format!("  {bold_yellow}•{reset} {yellow}{notice}{reset}"));
        }
    }
    lines.join("\n")
}
