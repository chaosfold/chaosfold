mod codex_toml;
mod file_ops;
mod hooks_json;
mod install_hosts;
mod paths;
mod skills;
mod summary;
mod uninstall_hosts;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub use install_hosts::{
    install_antigravity_global_with, install_antigravity_plugin, install_antigravity_plugin_with,
    install_antigravity_project, install_claude_global, install_claude_global_with,
    install_claude_project, install_codex_global, install_codex_global_with, install_codex_project,
    install_cursor_global, install_cursor_global_with, install_cursor_project, write_codex_bundle,
    write_codex_bundle_with,
};
pub use paths::{
    resolve_cli_command_path, resolve_cli_command_path_for, resolve_homebrew_stable_bin,
};
pub use summary::{
    custom_global_host_gui_notice, custom_host_dir_gui_notice, format_install_summary,
    resolve_ansi_color, stdout_supports_color, InstallSummaryEntry,
};
pub use uninstall_hosts::{
    uninstall_antigravity_global, uninstall_antigravity_project, uninstall_claude_global,
    uninstall_claude_project, uninstall_codex_global, uninstall_codex_project,
    uninstall_cursor_global, uninstall_cursor_project,
};

pub const ANTIGRAVITY_INSTALL_NOTICE: &str =
    "Antigravity: start a new conversation for Chaosfold hooks to take effect (restart Antigravity if context injection does not appear).";

pub const CODEX_DESKTOP_HOOKS_NOTICE: &str =
    "Codex Desktop: restart Codex Desktop and open Settings -> Hooks to confirm all hooks are enabled; Codex CLI: start a new Codex CLI process for hooks to take effect.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallBinMode {
    Global,
    Project,
}

#[derive(Debug, Clone, Default)]
pub struct ProjectInstallOptions {
    pub scope_override: Option<String>,
    pub bin_override: Option<String>,
    pub write_agents_md: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectInstallOutcome {
    pub scope_id: String,
    pub scope_source: String,
    pub bin: String,
    pub written: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GlobalAntigravityInstallOutcome {
    pub plugin_dir: PathBuf,
    pub bin: String,
    pub notice: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GlobalClaudeInstallOutcome {
    pub claude_dir: PathBuf,
    pub bin: String,
    pub written: Vec<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GlobalCodexInstallOutcome {
    pub codex_dir: PathBuf,
    pub bin: String,
    pub written: Vec<PathBuf>,
    pub notice: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GlobalCursorInstallOutcome {
    pub cursor_dir: PathBuf,
    pub bin: String,
    pub written: Vec<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProjectUninstallOutcome {
    pub updated: Vec<PathBuf>,
    pub removed: Vec<PathBuf>,
}
