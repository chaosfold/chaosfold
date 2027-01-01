use super::codex_toml::remove_codex_hooks_feature;
use super::file_ops::{marked_instructions_block, remove_marked_block_from_file};
use super::hooks_json::remove_managed_hooks_from_json;
use super::paths::{default_claude_home, default_codex_home, default_cursor_home, default_user_home};
use super::skills::builtin_skill_dirs;
use super::UninstallOutcome;
use anyhow::Result;
use kernel_core::branding::PLUGIN_NAME;
use std::fs;
use std::path::{Path, PathBuf};

fn remove_dir_if_empty_tolerating_race(dir: &Path) -> Result<bool> {
    let mut entries = match fs::read_dir(dir) {
        Ok(it) => it,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    if entries.next().is_some() {
        return Ok(false);
    }
    match fs::remove_dir(dir) {
        Ok(()) => Ok(true),
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::DirectoryNotEmpty | std::io::ErrorKind::NotFound
            ) =>
        {
            Ok(false)
        }
        Err(e) => Err(e.into()),
    }
}

fn remove_builtin_skill_dirs_safely(
    skill_dirs: &[PathBuf],
    out: &mut UninstallOutcome,
) -> Result<()> {
    for dir in skill_dirs {
        let meta = match fs::symlink_metadata(dir) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        if !meta.file_type().is_dir() {
            continue;
        }
        let skill_md = dir.join("SKILL.md");
        let removed_skill = match fs::symlink_metadata(&skill_md) {
            Ok(m) if m.file_type().is_file() => match fs::remove_file(&skill_md) {
                Ok(()) => true,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
                Err(e) => return Err(e.into()),
            },
            Ok(_) => false,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => return Err(e.into()),
        };
        if remove_dir_if_empty_tolerating_race(dir)? {
            out.removed.push(dir.clone());
        } else if removed_skill {
            out.removed.push(skill_md);
        }
    }
    Ok(())
}

/// Cleanly remove only Chaosfold's entries from global Codex files (`$CODEX_HOME` / `~/.codex/`).
pub fn uninstall_codex_global(codex_home: Option<&Path>) -> Result<UninstallOutcome> {
    let codex_dir = match codex_home {
        Some(p) => p.to_path_buf(),
        None => default_codex_home(),
    };
    let mut out = UninstallOutcome::default();
    let hooks_path = codex_dir.join("hooks.json");
    remove_managed_hooks_from_json(&hooks_path, "codex", &mut out)?;
    remove_codex_hooks_feature(&codex_dir.join("config.toml"), hooks_path.is_file(), &mut out)?;
    let start_m = format!("<!-- {}:start -->", PLUGIN_NAME);
    let end_m = format!("<!-- {}:end -->", PLUGIN_NAME);
    remove_marked_block_from_file(&codex_dir.join("AGENTS.md"), &start_m, &end_m, &mut out)?;
    remove_builtin_skill_dirs_safely(&builtin_skill_dirs(&codex_dir.join("skills")), &mut out)?;
    Ok(out)
}

/// Cleanly remove Chaosfold's global Antigravity plugin directory (`~/.gemini/config/plugins/chaosfold`).
pub fn uninstall_antigravity_global(target_root: Option<&Path>) -> Result<UninstallOutcome> {
    let dir = match target_root {
        Some(p) => p.to_path_buf(),
        None => default_user_home()
            .join(".gemini/config/plugins")
            .join(PLUGIN_NAME),
    };
    let mut out = UninstallOutcome::default();
    if dir.exists() {
        fs::remove_dir_all(&dir)?;
        out.removed.push(dir);
    }
    Ok(out)
}

/// Cleanly remove only Chaosfold's entries from global Claude Code files (`$CLAUDE_CONFIG_DIR` / `~/.claude/`),
/// plus any legacy `~/.claude/plugins/chaosfold` bundle directory.
pub fn uninstall_claude_global(claude_home: Option<&Path>) -> Result<UninstallOutcome> {
    let claude_dir = match claude_home {
        Some(p) => p.to_path_buf(),
        None => default_claude_home(),
    };
    let mut out = UninstallOutcome::default();
    remove_managed_hooks_from_json(&claude_dir.join("settings.json"), "claude", &mut out)?;
    let (start_m, end_m, _) = marked_instructions_block();
    remove_marked_block_from_file(&claude_dir.join("CLAUDE.md"), &start_m, &end_m, &mut out)?;
    remove_builtin_skill_dirs_safely(&builtin_skill_dirs(&claude_dir.join("skills")), &mut out)?;
    let legacy_plugin = claude_dir.join("plugins").join(PLUGIN_NAME);
    if legacy_plugin.exists() {
        fs::remove_dir_all(&legacy_plugin)?;
        out.removed.push(legacy_plugin);
    }
    Ok(out)
}

/// Cleanly remove only Chaosfold's entries from global Cursor files (`$CURSOR_CONFIG_DIR` / `~/.cursor/`).
pub fn uninstall_cursor_global(cursor_home: Option<&Path>) -> Result<UninstallOutcome> {
    let cursor_dir = match cursor_home {
        Some(p) => p.to_path_buf(),
        None => default_cursor_home(),
    };
    let mut out = UninstallOutcome::default();
    remove_managed_hooks_from_json(&cursor_dir.join("hooks.json"), "cursor", &mut out)?;
    let rule_path = cursor_dir.join("rules").join(format!("{}.mdc", PLUGIN_NAME));
    if rule_path.is_file() {
        fs::remove_file(&rule_path)?;
        out.removed.push(rule_path);
    }
    remove_builtin_skill_dirs_safely(&builtin_skill_dirs(&cursor_dir.join("skills")), &mut out)?;
    Ok(out)
}
