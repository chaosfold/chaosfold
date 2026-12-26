use super::codex_toml::upsert_codex_hooks_feature;
use super::file_ops::{
    hook_command, marked_instructions_block, upsert_marked_file, write_if_changed,
    write_pretty_json,
};
use super::hooks_json::{
    build_hooks_json_value, claude_hooks_map, codex_hooks_map, cursor_hooks_map, merge_hooks_json,
};
use super::paths::{
    default_claude_home, default_codex_home, default_cursor_home, default_user_home,
    global_cli_command_path, project_cli_command_path,
};
use super::skills::write_builtin_skills;
use super::{
    GlobalAntigravityInstallOutcome, GlobalClaudeInstallOutcome, GlobalCodexInstallOutcome,
    GlobalCursorInstallOutcome, ProjectInstallOptions, ProjectInstallOutcome,
    ANTIGRAVITY_INSTALL_NOTICE, CODEX_DESKTOP_HOOKS_NOTICE,
};
use anyhow::Result;
use kernel_core::branding::{APP_NAME, CLI_INSTRUCTIONS, PLUGIN_NAME};
use kernel_core::scope::resolve_project_scope;
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};

/// Generate/install the native Antigravity Plugin (CLI-First + Skill + Hooks) under
/// `~/.gemini/config/plugins/<name>/` (placing `hooks.json` directly at plugin root).
pub fn install_antigravity_plugin(target_root: Option<&Path>) -> Result<PathBuf> {
    install_antigravity_plugin_with(target_root, None, None)
}

pub fn install_antigravity_plugin_with(
    target_root: Option<&Path>,
    scope_id: Option<&str>,
    bin_override: Option<&str>,
) -> Result<PathBuf> {
    Ok(install_antigravity_global_with(target_root, scope_id, bin_override)?.plugin_dir)
}

pub fn install_antigravity_global_with(
    target_root: Option<&Path>,
    scope_id: Option<&str>,
    bin_override: Option<&str>,
) -> Result<GlobalAntigravityInstallOutcome> {
    let plugin_dir = match target_root {
        Some(p) => p.to_path_buf(),
        None => default_user_home()
            .join(".gemini/config/plugins")
            .join(PLUGIN_NAME),
    };

    fs::create_dir_all(plugin_dir.join("rules"))?;
    let bin = global_cli_command_path(bin_override);

    write_pretty_json(
        &plugin_dir.join("plugin.json"),
        &json!({
            "name": PLUGIN_NAME,
            "description": format!("{} Local-First Memory Graph, Workstream, Todo, Data Asset & Dynamic View hub", APP_NAME)
        }),
    )?;

    // Remove any legacy mcp_config.json so upgraded installs run cleanly in pure CLI + Hooks mode.
    let _ = fs::remove_file(plugin_dir.join("mcp_config.json"));

    // Native AGY plugin strictly requires `hooks.json` directly at the plugin root!
    let agy_hooks = json!({
        PLUGIN_NAME: {
            "SessionStart": [
                { "type": "command", "command": hook_command(&bin, "antigravity", "session-start", scope_id), "timeout": 10 }
            ],
            "PreInvocation": [
                { "type": "command", "command": hook_command(&bin, "antigravity", "pre-invocation", scope_id), "timeout": 5 }
            ],
            "PostToolUse": [
                {
                    "matcher": "edit_file|write_file|replace_file_content|multi_replace_file_content|write_to_file|read_file|view_file|run_command",
                    "hooks": [
                        { "type": "command", "command": hook_command(&bin, "antigravity", "post-tool-use", scope_id), "timeout": 5 }
                    ]
                }
            ],
            "Stop": [
                { "type": "command", "command": hook_command(&bin, "antigravity", "stop", scope_id), "timeout": 10 }
            ]
        }
    });
    write_pretty_json(&plugin_dir.join("hooks.json"), &agy_hooks)?;

    let rules_body = format!("# {} Memory & Context Rules\n\n{}\n", APP_NAME, CLI_INSTRUCTIONS);
    write_if_changed(&plugin_dir.join("rules/AGENTS.md"), rules_body)?;
    write_builtin_skills(&plugin_dir.join("skills"))?;

    Ok(GlobalAntigravityInstallOutcome {
        plugin_dir,
        bin,
        notice: ANTIGRAVITY_INSTALL_NOTICE.to_string(),
    })
}

/// Install global Claude Code configuration non-destructively under `$CLAUDE_CONFIG_DIR` / `~/.claude/`
/// (`settings.json`, `CLAUDE.md`, and `skills/{chaosfold,chaosfold-dream,chaosfold-agent-doctor}/SKILL.md`).
pub fn install_claude_global(claude_home: Option<&Path>) -> Result<GlobalClaudeInstallOutcome> {
    install_claude_global_with(claude_home, None, None)
}

pub fn install_claude_global_with(
    claude_home: Option<&Path>,
    scope_id: Option<&str>,
    bin_override: Option<&str>,
) -> Result<GlobalClaudeInstallOutcome> {
    let claude_dir = match claude_home {
        Some(p) => p.to_path_buf(),
        None => default_claude_home(),
    };
    let bin = global_cli_command_path(bin_override);
    fs::create_dir_all(&claude_dir)?;

    // Clean up any legacy passive plugin bundle (`~/.claude/plugins/chaosfold`) from older installs.
    let _ = fs::remove_dir_all(claude_dir.join("plugins").join(PLUGIN_NAME));

    let mut written = Vec::new();

    let settings_path = claude_dir.join("settings.json");
    merge_hooks_json(&settings_path, "claude", claude_hooks_map(&bin, scope_id))?;
    written.push(settings_path);

    let claude_md_path = claude_dir.join("CLAUDE.md");
    let (start_m, end_m, block) = marked_instructions_block();
    upsert_marked_file(&claude_md_path, &start_m, &end_m, &block)?;
    written.push(claude_md_path);

    written.extend(write_builtin_skills(&claude_dir.join("skills"))?);

    Ok(GlobalClaudeInstallOutcome {
        claude_dir,
        bin,
        written,
    })
}

/// Generate Codex CLI integration bundle (hooks feature snippet, hooks.json, AGENTS.md snippet, skills).
pub fn write_codex_bundle(target_root: &Path) -> Result<PathBuf> {
    write_codex_bundle_with(target_root, None, None)
}

pub fn write_codex_bundle_with(
    target_root: &Path,
    scope_id: Option<&str>,
    bin_override: Option<&str>,
) -> Result<PathBuf> {
    fs::create_dir_all(target_root)?;
    let bin = global_cli_command_path(bin_override);

    write_if_changed(
        &target_root.join("config.toml.snippet"),
        "[features]\nhooks = true\n",
    )?;
    let codex_hooks = build_hooks_json_value(codex_hooks_map(&bin, scope_id));
    write_pretty_json(&target_root.join("hooks.json"), &codex_hooks)?;
    let agents_snip = format!(
        "<!-- {0}:start -->\n## {1}\n{2}\n<!-- {0}:end -->\n",
        PLUGIN_NAME, APP_NAME, CLI_INSTRUCTIONS
    );
    write_if_changed(&target_root.join("AGENTS.md.snippet"), agents_snip)?;
    write_builtin_skills(&target_root.join("skills"))?;
    Ok(target_root.to_path_buf())
}

/// Install global Codex configuration non-destructively under `$CODEX_HOME` / `~/.codex/`
/// (`config.toml`, `hooks.json`, `AGENTS.md`, and `skills/{chaosfold,chaosfold-dream,chaosfold-agent-doctor}/SKILL.md`).
pub fn install_codex_global(codex_home: Option<&Path>) -> Result<GlobalCodexInstallOutcome> {
    install_codex_global_with(codex_home, None, None)
}

pub fn install_codex_global_with(
    codex_home: Option<&Path>,
    scope_id: Option<&str>,
    bin_override: Option<&str>,
) -> Result<GlobalCodexInstallOutcome> {
    let codex_dir = match codex_home {
        Some(p) => p.to_path_buf(),
        None => default_codex_home(),
    };
    let bin = global_cli_command_path(bin_override);
    fs::create_dir_all(&codex_dir)?;

    let mut written = Vec::new();

    let config_path = codex_dir.join("config.toml");
    upsert_codex_hooks_feature(&config_path)?;
    written.push(config_path);

    let hooks_path = codex_dir.join("hooks.json");
    merge_hooks_json(&hooks_path, "codex", codex_hooks_map(&bin, scope_id))?;
    written.push(hooks_path);

    let agents_path = codex_dir.join("AGENTS.md");
    let (start_m, end_m, agents_block) = marked_instructions_block();
    upsert_marked_file(&agents_path, &start_m, &end_m, &agents_block)?;
    written.push(agents_path);

    written.extend(write_builtin_skills(&codex_dir.join("skills"))?);

    Ok(GlobalCodexInstallOutcome {
        codex_dir,
        bin,
        written,
        notice: CODEX_DESKTOP_HOOKS_NOTICE.to_string(),
    })
}

fn install_cursor_dir_with(
    cursor_dir: &Path,
    scope_id: Option<&str>,
    bin: &str,
) -> Result<Vec<PathBuf>> {
    let rules_dir = cursor_dir.join("rules");
    fs::create_dir_all(&rules_dir)?;

    let mut written = Vec::new();

    let hooks_path = cursor_dir.join("hooks.json");
    merge_hooks_json(&hooks_path, "cursor", cursor_hooks_map(bin, scope_id))?;
    written.push(hooks_path);

    let rule_path = rules_dir.join(format!("{}.mdc", PLUGIN_NAME));
    let rule_body = format!(
        "---\ndescription: {} Memory Graph, Daily Episodic Log, Workstream, Todo, Data Asset, and Dynamic View workflow\nglobs: *\nalwaysApply: true\n---\n\n# {} Memory & Context Rules\n\n{}\n",
        APP_NAME, APP_NAME, CLI_INSTRUCTIONS
    );
    write_if_changed(&rule_path, rule_body)?;
    written.push(rule_path);

    written.extend(write_builtin_skills(&cursor_dir.join("skills"))?);

    Ok(written)
}

/// Install global Cursor configuration non-destructively under `$CURSOR_CONFIG_DIR` / `~/.cursor/`
/// (`hooks.json`, `rules/chaosfold.mdc`, and `skills/{chaosfold,chaosfold-dream,chaosfold-agent-doctor}/SKILL.md`).
pub fn install_cursor_global(cursor_home: Option<&Path>) -> Result<GlobalCursorInstallOutcome> {
    install_cursor_global_with(cursor_home, None, None)
}

pub fn install_cursor_global_with(
    cursor_home: Option<&Path>,
    scope_id: Option<&str>,
    bin_override: Option<&str>,
) -> Result<GlobalCursorInstallOutcome> {
    let cursor_dir = match cursor_home {
        Some(p) => p.to_path_buf(),
        None => default_cursor_home(),
    };
    let bin = global_cli_command_path(bin_override);
    let written = install_cursor_dir_with(&cursor_dir, scope_id, &bin)?;
    Ok(GlobalCursorInstallOutcome {
        cursor_dir,
        bin,
        written,
    })
}

/// Install project-local Cursor configuration non-destructively under `<project>/.cursor/`.
pub fn install_cursor_project(
    project_root: &Path,
    opts: &ProjectInstallOptions,
) -> Result<ProjectInstallOutcome> {
    let resolved = resolve_project_scope(project_root, opts.scope_override.as_deref());
    let cursor_dir = project_root.join(".cursor");
    let bin = project_cli_command_path(opts.bin_override.as_deref());
    let written = install_cursor_dir_with(&cursor_dir, Some(&resolved.scope_id), &bin)?;
    Ok(ProjectInstallOutcome {
        scope_id: resolved.scope_id,
        scope_source: resolved.source,
        bin,
        written,
        notice: None,
    })
}

/// Install project-local Antigravity native plugin under `<project>/.agents/plugins/chaosfold/`.
pub fn install_antigravity_project(
    project_root: &Path,
    opts: &ProjectInstallOptions,
) -> Result<ProjectInstallOutcome> {
    let resolved = resolve_project_scope(project_root, opts.scope_override.as_deref());
    let bin = project_cli_command_path(opts.bin_override.as_deref());
    let target = project_root
        .join(".agents")
        .join("plugins")
        .join(PLUGIN_NAME);
    let p = install_antigravity_plugin_with(
        Some(&target),
        Some(&resolved.scope_id),
        Some(&bin),
    )?;
    Ok(ProjectInstallOutcome {
        scope_id: resolved.scope_id,
        scope_source: resolved.source,
        bin,
        written: vec![p],
        notice: Some(ANTIGRAVITY_INSTALL_NOTICE.to_string()),
    })
}

/// Install project-local Codex configuration non-destructively under `<project>/.codex/` and `<project>/.agents/skills/`.
/// Does not touch `<project>/AGENTS.md` unless `opts.write_agents_md` is explicitly enabled.
pub fn install_codex_project(
    project_root: &Path,
    opts: &ProjectInstallOptions,
) -> Result<ProjectInstallOutcome> {
    let resolved = resolve_project_scope(project_root, opts.scope_override.as_deref());
    let bin = project_cli_command_path(opts.bin_override.as_deref());
    let codex_dir = project_root.join(".codex");
    fs::create_dir_all(&codex_dir)?;

    let mut written = Vec::new();

    // 1. .codex/config.toml (TOML-safe: enables `[features] hooks = true` without MCP servers)
    let config_path = codex_dir.join("config.toml");
    upsert_codex_hooks_feature(&config_path)?;
    written.push(config_path);

    // 2. .codex/hooks.json (non-destructive merge preserving existing hooks)
    let hooks_path = codex_dir.join("hooks.json");
    let desired_hooks = codex_hooks_map(&bin, Some(&resolved.scope_id));
    merge_hooks_json(&hooks_path, "codex", desired_hooks)?;
    written.push(hooks_path);

    // 3. .agents/skills/{chaosfold,chaosfold-dream,chaosfold-agent-doctor}/SKILL.md
    written.extend(write_builtin_skills(&project_root.join(".agents/skills"))?);

    // 4. Optional opt-in project root AGENTS.md (off by default to keep user repos zero-intrusion)
    if opts.write_agents_md {
        let agents_path = project_root.join("AGENTS.md");
        let (start_m, end_m, agents_block) = marked_instructions_block();
        upsert_marked_file(&agents_path, &start_m, &end_m, &agents_block)?;
        written.push(agents_path);
    }

    Ok(ProjectInstallOutcome {
        scope_id: resolved.scope_id,
        scope_source: resolved.source,
        bin,
        written,
        notice: Some(CODEX_DESKTOP_HOOKS_NOTICE.to_string()),
    })
}

/// Install project-local Claude Code configuration non-destructively under
/// `<project>/.claude/settings.local.json` and `<project>/.claude/skills/`.
/// Does not touch `<project>/CLAUDE.md` unless `opts.write_agents_md` is explicitly enabled.
pub fn install_claude_project(
    project_root: &Path,
    opts: &ProjectInstallOptions,
) -> Result<ProjectInstallOutcome> {
    let resolved = resolve_project_scope(project_root, opts.scope_override.as_deref());
    let bin = project_cli_command_path(opts.bin_override.as_deref());
    let claude_dir = project_root.join(".claude");
    fs::create_dir_all(&claude_dir)?;
    let mut written = Vec::new();

    let settings_path = claude_dir.join("settings.local.json");
    let desired_hooks = claude_hooks_map(&bin, Some(&resolved.scope_id));
    merge_hooks_json(&settings_path, "claude", desired_hooks)?;
    written.push(settings_path);

    written.extend(write_builtin_skills(&claude_dir.join("skills"))?);

    if opts.write_agents_md {
        let claude_md_path = project_root.join("CLAUDE.md");
        let (start_m, end_m, claude_block) = marked_instructions_block();
        upsert_marked_file(&claude_md_path, &start_m, &end_m, &claude_block)?;
        written.push(claude_md_path);
    }

    Ok(ProjectInstallOutcome {
        scope_id: resolved.scope_id,
        scope_source: resolved.source,
        bin,
        written,
        notice: None,
    })
}
