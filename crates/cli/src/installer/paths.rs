use super::InstallBinMode;
use kernel_core::branding::CLI_BIN;
use std::fs;
use std::path::{Path, PathBuf};

/// Resolve the CLI binary invocation string:
/// 1. Explicit `--bin` override if non-empty (both global and project modes)
/// 2. Project-local mode (`--project <dir>`): portable bare `chaosfold`
/// 3. Global mode: absolute executable path (`current_exe()` canonicalized, preferring stable
///    `~/.local/bin/chaosfold` when it resolves to the same binary) so GUI/IDE hosts with stale `PATH`
///    snapshots never fail with `sh: chaosfold: command not found`
/// 4. Fallback `chaosfold` if `current_exe()` fails
pub fn resolve_cli_command_path(exe: std::io::Result<PathBuf>) -> String {
    let home = default_user_home();
    resolve_cli_command_path_for(InstallBinMode::Global, exe, None, Some(&home))
}

/// If `canonical_exe` lives inside a Homebrew Cellar (`<prefix>/Cellar/<formula>/<ver>/bin/<bin>`),
/// return the version-independent stable Homebrew symlink (`<prefix>/bin/<bin>` or
/// `<prefix>/opt/<formula>/bin/<bin>`) when it resolves to the same binary so `brew upgrade`
/// never breaks installed host hooks or forces re-enabling hooks.
pub fn resolve_homebrew_stable_bin(canonical_exe: &Path) -> Option<PathBuf> {
    let bin_dir = canonical_exe.parent()?;
    if bin_dir.file_name()?.to_str()? != "bin" {
        return None;
    }
    let ver_dir = bin_dir.parent()?;
    let formula_dir = ver_dir.parent()?;
    let formula_name = formula_dir.file_name()?;
    let cellar_dir = formula_dir.parent()?;
    if cellar_dir.file_name()?.to_str()? != "Cellar" {
        return None;
    }
    let prefix = cellar_dir.parent()?;
    let bin_name = canonical_exe.file_name()?;
    let direct = prefix.join("bin").join(bin_name);
    if fs::canonicalize(&direct).ok().as_deref() == Some(canonical_exe) {
        return Some(direct);
    }
    let opt_link = prefix.join("opt").join(formula_name).join("bin").join(bin_name);
    if fs::canonicalize(&opt_link).ok().as_deref() == Some(canonical_exe) {
        return Some(opt_link);
    }
    None
}

pub fn resolve_cli_command_path_for(
    mode: InstallBinMode,
    exe: std::io::Result<PathBuf>,
    explicit_bin: Option<&str>,
    user_home: Option<&Path>,
) -> String {
    if let Some(b) = explicit_bin.map(str::trim).filter(|s| !s.is_empty()) {
        return b.to_string();
    }
    if mode == InstallBinMode::Project {
        return CLI_BIN.to_string();
    }
    match exe {
        Ok(p) => {
            let canonical_exe = fs::canonicalize(&p).unwrap_or(p);
            if let Some(home) = user_home {
                let stable = home.join(".local/bin").join(CLI_BIN);
                if fs::canonicalize(&stable).ok().as_ref() == Some(&canonical_exe) {
                    return stable.to_string_lossy().to_string();
                }
            }
            if let Some(brew_stable) = resolve_homebrew_stable_bin(&canonical_exe) {
                return brew_stable.to_string_lossy().to_string();
            }
            canonical_exe.to_string_lossy().to_string()
        }
        Err(_) => CLI_BIN.to_string(),
    }
}

pub(super) fn global_cli_command_path(explicit_bin: Option<&str>) -> String {
    let home = default_user_home();
    resolve_cli_command_path_for(
        InstallBinMode::Global,
        std::env::current_exe(),
        explicit_bin,
        Some(&home),
    )
}

pub(super) fn project_cli_command_path(explicit_bin: Option<&str>) -> String {
    resolve_cli_command_path_for(
        InstallBinMode::Project,
        std::env::current_exe(),
        explicit_bin,
        None,
    )
}

pub(super) fn default_user_home() -> PathBuf {
    std::env::var("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."))
}

pub(super) fn default_claude_home() -> PathBuf {
    std::env::var("CLAUDE_CONFIG_DIR")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| default_user_home().join(".claude"))
}

pub(super) fn default_codex_home() -> PathBuf {
    std::env::var("CODEX_HOME")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| default_user_home().join(".codex"))
}

pub(super) fn default_cursor_home() -> PathBuf {
    std::env::var("CURSOR_CONFIG_DIR")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| default_user_home().join(".cursor"))
}
