use kernel_cli::installer::{
    install_antigravity_global_with, install_antigravity_plugin, install_antigravity_plugin_with,
    install_antigravity_project, install_claude_global, install_claude_global_with,
    install_claude_project, install_codex_global, install_codex_global_with,
    install_codex_project, install_cursor_global, install_cursor_global_with,
    install_cursor_project, resolve_cli_command_path, resolve_cli_command_path_for,
    uninstall_antigravity_global, uninstall_antigravity_project, uninstall_claude_global,
    uninstall_claude_project, uninstall_codex_global, uninstall_codex_project,
    uninstall_cursor_global, uninstall_cursor_project, write_codex_bundle,
    write_codex_bundle_with, InstallBinMode, ProjectInstallOptions, ANTIGRAVITY_INSTALL_NOTICE,
    CODEX_DESKTOP_HOOKS_NOTICE,
};
use kernel_core::branding::{CLI_BIN, PLUGIN_NAME};
use serde_json::Value;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::process::Command;
use tempfile::TempDir;

#[test]
fn resolve_cli_command_path_handles_global_project_stable_and_override() {
    // Global default: returns canonical/absolute exe path even without user_home match
    let ok = resolve_cli_command_path(Ok(PathBuf::from("/opt/dev/target/release/chaosfold")));
    assert_eq!(ok, "/opt/dev/target/release/chaosfold");

    // Global mode prefers stable ~/.local/bin/chaosfold when it canonicalizes to the same binary (direct or symlink)
    let fake_home = TempDir::new().unwrap();
    let local_bin = fake_home.path().join(".local/bin");
    fs::create_dir_all(&local_bin).unwrap();
    let versioned_dir = fake_home.path().join("releases/v0.1.0");
    fs::create_dir_all(&versioned_dir).unwrap();
    let versioned_bin = versioned_dir.join("chaosfold");
    fs::write(&versioned_bin, "#!/bin/sh\n").unwrap();
    let stable_link = local_bin.join("chaosfold");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&versioned_bin, &stable_link).unwrap();
    #[cfg(not(unix))]
    fs::write(&stable_link, "#!/bin/sh\n").unwrap();
    assert_eq!(
        resolve_cli_command_path_for(
            InstallBinMode::Global,
            Ok(versioned_bin.clone()),
            None,
            Some(fake_home.path()),
        ),
        stable_link.to_string_lossy()
    );

    // Global mode with user_home = None keeps canonical exe path
    let canonical_ver = fs::canonicalize(&versioned_bin).unwrap();
    assert_eq!(
        resolve_cli_command_path_for(InstallBinMode::Global, Ok(versioned_bin.clone()), None, None),
        canonical_ver.to_string_lossy()
    );

    // Project mode defaults to portable bare `chaosfold` even when exe is absolute
    assert_eq!(
        resolve_cli_command_path_for(
            InstallBinMode::Project,
            Ok(versioned_bin.clone()),
            None,
            Some(fake_home.path()),
        ),
        CLI_BIN
    );

    // Explicit --bin overrides both Global and Project modes verbatim (trimmed)
    assert_eq!(
        resolve_cli_command_path_for(
            InstallBinMode::Global,
            Ok(versioned_bin.clone()),
            Some("  /custom/global/chaosfold  "),
            Some(fake_home.path()),
        ),
        "/custom/global/chaosfold"
    );
    assert_eq!(
        resolve_cli_command_path_for(
            InstallBinMode::Project,
            Ok(versioned_bin),
            Some("  /custom/project/chaosfold  "),
            Some(fake_home.path()),
        ),
        "/custom/project/chaosfold"
    );

    // Global fallback to bare `chaosfold` only when current_exe() fails
    let fallback = resolve_cli_command_path(Err(io::Error::new(io::ErrorKind::NotFound, "missing")));
    assert_eq!(fallback, CLI_BIN);
}

#[test]
fn explicit_target_installers_produce_cli_first_bundles_and_remove_legacy_mcp() {
    let tmp = TempDir::new().unwrap();

    // Antigravity plugin (auto-cleans any legacy mcp_config.json)
    let agy_dir = tmp.path().join("agy");
    fs::create_dir_all(&agy_dir).unwrap();
    fs::write(agy_dir.join("mcp_config.json"), r#"{"mcpServers":{}}"#).unwrap();
    let agy_global = install_antigravity_global_with(Some(&agy_dir), None, None).unwrap();
    assert_eq!(agy_global.plugin_dir, agy_dir);
    assert!(PathBuf::from(&agy_global.bin).is_absolute());
    assert_eq!(agy_global.notice, ANTIGRAVITY_INSTALL_NOTICE);
    let agy_out = install_antigravity_plugin(Some(&agy_dir)).unwrap();
    assert_eq!(agy_out, agy_dir);
    assert!(!agy_dir.join("mcp_config.json").exists());
    let plugin_json: Value =
        serde_json::from_str(&fs::read_to_string(agy_dir.join("plugin.json")).unwrap()).unwrap();
    assert_eq!(plugin_json["name"], PLUGIN_NAME);
    let hooks_json: Value =
        serde_json::from_str(&fs::read_to_string(agy_dir.join("hooks.json")).unwrap()).unwrap();
    assert!(hooks_json[PLUGIN_NAME]["SessionStart"].is_array());
    assert!(hooks_json[PLUGIN_NAME]["PreInvocation"].is_array());
    assert!(hooks_json[PLUGIN_NAME]["PostToolUse"].is_array());
    assert!(hooks_json[PLUGIN_NAME]["PostToolUse"][0]["matcher"]
        .as_str()
        .unwrap()
        .contains("read_file"));
    assert!(hooks_json[PLUGIN_NAME]["Stop"].is_array());
    let rules = fs::read_to_string(agy_dir.join("rules/AGENTS.md")).unwrap();
    assert!(rules.contains("chaosfold ws status"));
    assert!(rules.contains("Dynamic View hub"));
    assert!(rules.contains("Data-vs-View split"));
    assert!(rules.contains("chaosfold view scaffold"));
    assert!(rules.contains("chaosfold view classify"));
    assert!(rules.contains("chaosfold data put-batch"));
    assert!(rules.contains("--role intermediate"));
    assert!(rules.contains("@shared/<domain>/<name> --mount nav"));
    assert!(rules.contains("chaosfold view check"));
    assert!(rules.contains("domain-specific decision frameworks"));
    let skill = fs::read_to_string(agy_dir.join("skills").join(PLUGIN_NAME).join("SKILL.md")).unwrap();
    assert!(skill.contains("CLI-First Workflow"));
    assert!(skill.contains("Dynamic Views"));
    assert!(skill.contains("chaosfold view scaffold"));
    assert!(skill.contains("chaosfold view classify"));
    assert!(skill.contains("chaosfold data put-batch"));
    assert!(skill.contains("@shared/<domain>/<name>|@ws/<name>"));
    let dream_skill = fs::read_to_string(agy_dir.join("skills/chaosfold-dream/SKILL.md")).unwrap();
    assert!(dream_skill.contains("chaosfold dream prepare"));
    assert!(dream_skill.contains("view_taxonomy"));
    assert!(dream_skill.contains("chaosfold view classify --plan-stdin"));
    assert!(dream_skill.contains("cautions[0]"));
    assert!(dream_skill.contains("NEVER bury a new correction at the tail"));
    assert!(!dream_skill.contains("dream_manage"));

    // Claude global (auto-cleans any legacy plugins/chaosfold directory)
    let claude_dir = tmp.path().join("claude");
    fs::create_dir_all(claude_dir.join("plugins").join(PLUGIN_NAME)).unwrap();
    let claude_out = install_claude_global(Some(&claude_dir)).unwrap();
    assert_eq!(claude_out.claude_dir, claude_dir);
    assert!(!claude_dir.join("plugins").join(PLUGIN_NAME).exists());
    let chooks: Value =
        serde_json::from_str(&fs::read_to_string(claude_dir.join("settings.json")).unwrap())
            .unwrap();
    assert!(chooks["hooks"]["UserPromptSubmit"].is_array());
    assert!(chooks["hooks"]["Stop"].is_array());
    assert!(claude_dir.join("CLAUDE.md").exists());
    assert!(claude_dir.join("skills").join(PLUGIN_NAME).join("SKILL.md").exists());
    assert!(claude_dir.join("skills/chaosfold-dream/SKILL.md").exists());

    // Codex bundle (hooks feature snippet + hooks + skills, no MCP server config)
    let codex_dir = tmp.path().join("codex");
    let codex_out = write_codex_bundle(&codex_dir).unwrap();
    assert_eq!(codex_out, codex_dir);
    let toml_snip = fs::read_to_string(codex_dir.join("config.toml.snippet")).unwrap();
    assert!(toml_snip.contains("hooks = true"));
    assert!(!toml_snip.contains("mcp_servers"));
    let codex_hooks: Value =
        serde_json::from_str(&fs::read_to_string(codex_dir.join("hooks.json")).unwrap()).unwrap();
    assert!(codex_hooks["hooks"]["UserPromptSubmit"].is_array());
    assert!(codex_hooks["hooks"]["PostToolUse"].is_array());
    assert_eq!(
        codex_hooks["hooks"]["PostToolUse"][0]["matcher"],
        "Bash|shell|apply_patch|exec_command"
    );
    let agents_snip = fs::read_to_string(codex_dir.join("AGENTS.md.snippet")).unwrap();
    assert!(agents_snip.contains(&format!("<!-- {}:start -->", PLUGIN_NAME)));
    assert!(codex_dir.join("skills").join(PLUGIN_NAME).join("SKILL.md").exists());
    assert!(codex_dir.join("skills/chaosfold-dream/SKILL.md").exists());
}

#[test]
fn project_installers_non_destructive_merge_toml_features_and_uninstall() {
    let project = TempDir::new().unwrap();
    let default_opts = ProjectInstallOptions::default();
    let agents_opts = ProjectInstallOptions {
        write_agents_md: true,
        scope_override: Some("project:demo-app".into()),
        bin_override: Some("/opt/bin/chaosfold".into()),
    };

    // Verify global vs project binary defaults and explicit override
    let fake_bin_dir = TempDir::new().unwrap();
    let fake_cli = fake_bin_dir.path().join("chaosfold");
    fs::write(&fake_cli, "").unwrap();
    assert_eq!(
        resolve_cli_command_path_for(InstallBinMode::Global, Ok(fake_cli.clone()), Some("  /custom/chaosfold  "), None),
        "/custom/chaosfold"
    );
    assert_eq!(
        resolve_cli_command_path_for(InstallBinMode::Project, Ok(fake_cli.clone()), None, None),
        CLI_BIN
    );
    assert_eq!(
        resolve_cli_command_path_for(InstallBinMode::Global, Ok(fake_cli.clone()), None, None),
        fs::canonicalize(&fake_cli).unwrap().to_string_lossy()
    );

    // 1. Fresh Antigravity + Claude + Codex + Cursor project installs default to portable bare `chaosfold`
    let agy_proj = install_antigravity_project(project.path(), &default_opts).unwrap();
    assert_eq!(agy_proj.bin, CLI_BIN);
    assert_eq!(agy_proj.notice.as_deref(), Some(ANTIGRAVITY_INSTALL_NOTICE));
    assert!(agy_proj.written[0].join("hooks.json").exists());
    assert!(!agy_proj.written[0].join("mcp_config.json").exists());
    assert!(agy_proj.written[0].join("skills/chaosfold-dream/SKILL.md").exists());
    assert!(!agy_proj.scope_id.is_empty());

    let claude_res = install_claude_project(project.path(), &default_opts).unwrap();
    assert_eq!(claude_res.bin, CLI_BIN);
    assert_eq!(claude_res.written.len(), 3);
    assert!(!project.path().join(".mcp.json").exists());
    assert!(!project.path().join("CLAUDE.md").exists());
    assert!(project.path().join(".claude/settings.local.json").exists());
    assert!(project.path().join(".claude/skills/chaosfold-dream/SKILL.md").exists());

    let cursor_res = install_cursor_project(project.path(), &default_opts).unwrap();
    assert_eq!(cursor_res.bin, CLI_BIN);
    assert_eq!(cursor_res.written.len(), 4);
    assert!(project.path().join(".cursor/hooks.json").exists());
    assert!(project
        .path()
        .join(format!(".cursor/rules/{}.mdc", PLUGIN_NAME))
        .exists());
    assert!(project.path().join(".cursor/skills/chaosfold-dream/SKILL.md").exists());

    // Default Codex project install is zero-intrusion (does NOT create or modify AGENTS.md) and writes bare `chaosfold`
    let codex_default = install_codex_project(project.path(), &default_opts).unwrap();
    assert_eq!(codex_default.bin, CLI_BIN);
    assert_eq!(codex_default.notice.as_deref(), Some(CODEX_DESKTOP_HOOKS_NOTICE));
    assert_eq!(codex_default.written.len(), 4);
    assert!(project.path().join(".agents/skills/chaosfold-dream/SKILL.md").exists());
    let cfg_path = project.path().join(".codex/config.toml");
    let agents_path = project.path().join("AGENTS.md");
    assert!(cfg_path.exists());
    assert!(!agents_path.exists());
    let cfg_text = fs::read_to_string(&cfg_path).unwrap();
    assert!(!cfg_text.contains("mcp_servers"));
    let _: toml::Value = toml::from_str(&cfg_text).unwrap();

    // Opt-in write_agents_md=true + explicit scope/bin writes the marked section into AGENTS.md
    let codex_res = install_codex_project(project.path(), &agents_opts).unwrap();
    assert_eq!(codex_res.written.len(), 5);
    assert_eq!(codex_res.scope_id, "project:demo-app");
    assert_eq!(codex_res.bin, "/opt/bin/chaosfold");
    assert!(agents_path.exists());

    // 2. Non-destructive JSON deep-merge: preserves existing Claude permissions and third-party hooks!
    // Also plant a legacy `.mcp.json` with third-party + Chaosfold servers to verify uninstall cleans only ours.
    let legacy_mcp = serde_json::json!({
        "customTop": true,
        "mcpServers": {
            "github": { "command": "npx", "args": ["-y", "github-mcp"] },
            "chaosfold": { "command": "chaosfold", "args": ["mcp"] }
        }
    });
    fs::write(
        project.path().join(".mcp.json"),
        serde_json::to_string_pretty(&legacy_mcp).unwrap(),
    )
    .unwrap();
    let existing_claude_settings = serde_json::json!({
        "permissions": { "allow": ["Bash(cargo test:*)"] },
        "hooks": {
            "SessionStart": [{ "hooks": [{ "type": "command", "command": "echo user-hook" }] }],
            "PreToolUse": [{ "hooks": [{ "type": "command", "command": "echo keep-me" }] }]
        }
    });
    fs::write(
        project.path().join(".claude/settings.local.json"),
        serde_json::to_string_pretty(&existing_claude_settings).unwrap(),
    )
    .unwrap();
    let existing_codex_hooks = serde_json::json!({
        "hooks": {
            "Stop": [{ "hooks": [{ "type": "command", "command": "echo codex-custom-stop" }] }]
        }
    });
    fs::write(
        project.path().join(".codex/hooks.json"),
        serde_json::to_string_pretty(&existing_codex_hooks).unwrap(),
    )
    .unwrap();
    let existing_cursor_hooks = serde_json::json!({
        "version": 1,
        "hooks": {
            "stop": [{ "command": "echo cursor-custom-stop" }]
        }
    });
    fs::write(
        project.path().join(".cursor/hooks.json"),
        serde_json::to_string_pretty(&existing_cursor_hooks).unwrap(),
    )
    .unwrap();

    let claude_opts_res = install_claude_project(project.path(), &agents_opts).unwrap();
    assert_eq!(claude_opts_res.written.len(), 4);
    assert!(project.path().join("CLAUDE.md").exists());
    install_claude_project(project.path(), &agents_opts).unwrap(); // idempotent re-install!
    install_codex_project(project.path(), &agents_opts).unwrap();
    install_codex_project(project.path(), &agents_opts).unwrap(); // idempotent re-install!
    install_cursor_project(project.path(), &agents_opts).unwrap();
    install_cursor_project(project.path(), &agents_opts).unwrap(); // idempotent re-install!

    let merged_settings: Value = serde_json::from_str(
        &fs::read_to_string(project.path().join(".claude/settings.local.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        merged_settings["permissions"]["allow"][0],
        "Bash(cargo test:*)"
    );
    assert_eq!(
        merged_settings["hooks"]["SessionStart"].as_array().unwrap().len(),
        2
    );
    assert!(merged_settings["hooks"]["PreToolUse"].is_array());

    let merged_codex_hooks: Value = serde_json::from_str(
        &fs::read_to_string(project.path().join(".codex/hooks.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        merged_codex_hooks["hooks"]["Stop"].as_array().unwrap().len(),
        2
    );
    let merged_cursor_hooks: Value = serde_json::from_str(
        &fs::read_to_string(project.path().join(".cursor/hooks.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(merged_cursor_hooks["version"], 1);
    assert_eq!(
        merged_cursor_hooks["hooks"]["stop"].as_array().unwrap().len(),
        2
    );

    // 2b. Codex TOML with pre-existing [features] does NOT emit duplicate [features] table
    //     and strips any legacy Chaosfold MCP server block cleanly.
    let p_toml = TempDir::new().unwrap();
    fs::create_dir_all(p_toml.path().join(".codex")).unwrap();
    fs::write(
        p_toml.path().join(".codex/config.toml"),
        format!(
            "[features]\nweb_search = true\n\n[mcp_servers.other]\ncommand = \"other\"\n# {0}:start\n[mcp_servers.{0}]\ncommand = \"chaosfold\"\n# {0}:end\n",
            PLUGIN_NAME
        ),
    )
    .unwrap();
    install_codex_project(p_toml.path(), &default_opts).unwrap();
    let toml_text = fs::read_to_string(p_toml.path().join(".codex/config.toml")).unwrap();
    assert_eq!(toml_text.matches("[features]").count(), 1);
    assert!(toml_text.contains("hooks = true"));
    let parsed_toml: toml::Value = toml::from_str(&toml_text).unwrap();
    assert_eq!(parsed_toml["features"]["web_search"], toml::Value::Boolean(true));
    assert_eq!(parsed_toml["features"]["hooks"], toml::Value::Boolean(true));
    assert!(parsed_toml["mcp_servers"]["other"].is_table());
    assert!(parsed_toml["mcp_servers"].get(PLUGIN_NAME).is_none());

    // Also test existing [features] at EOF without hooks=true AND with hooks=true already present
    let p_toml_eof = TempDir::new().unwrap();
    fs::create_dir_all(p_toml_eof.path().join(".codex")).unwrap();
    fs::write(p_toml_eof.path().join(".codex/config.toml"), "[features]\nfoo = true\n").unwrap();
    install_codex_project(p_toml_eof.path(), &default_opts).unwrap();
    let eof_text = fs::read_to_string(p_toml_eof.path().join(".codex/config.toml")).unwrap();
    assert!(eof_text.contains("hooks = true"));
    let _: toml::Value = toml::from_str(&eof_text).unwrap();
    // Re-install when hooks = true is already present
    install_codex_project(p_toml_eof.path(), &default_opts).unwrap();
    let eof_text2 = fs::read_to_string(p_toml_eof.path().join(".codex/config.toml")).unwrap();
    assert_eq!(eof_text2.matches("hooks = true").count(), 1);

    // Non-empty config.toml without [features] appends marked [features] block cleanly
    let p_toml_other = TempDir::new().unwrap();
    fs::create_dir_all(p_toml_other.path().join(".codex")).unwrap();
    fs::write(p_toml_other.path().join(".codex/config.toml"), "[model]\nname = \"gpt-5\"\n").unwrap();
    install_codex_project(p_toml_other.path(), &default_opts).unwrap();
    let other_text = fs::read_to_string(p_toml_other.path().join(".codex/config.toml")).unwrap();
    let parsed_other: toml::Value = toml::from_str(&other_text).unwrap();
    assert_eq!(parsed_other["features"]["hooks"], toml::Value::Boolean(true));

    // 2c. Symmetric uninstall preserves third-party entries and removes empty Chaosfold-only files!
    let un_claude = uninstall_claude_project(project.path()).unwrap();
    assert!(!un_claude.updated.is_empty());
    let after_mcp: Value =
        serde_json::from_str(&fs::read_to_string(project.path().join(".mcp.json")).unwrap())
            .unwrap();
    assert!(after_mcp["mcpServers"]["github"].is_object());
    assert!(after_mcp["mcpServers"].get(PLUGIN_NAME).is_none());
    let after_settings: Value = serde_json::from_str(
        &fs::read_to_string(project.path().join(".claude/settings.local.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        after_settings["hooks"]["SessionStart"].as_array().unwrap().len(),
        1
    );
    assert!(!project.path().join(".claude/skills/chaosfold-dream").exists());
    assert!(!project.path().join("CLAUDE.md").exists());

    let un_codex = uninstall_codex_project(project.path()).unwrap();
    assert!(!un_codex.updated.is_empty() || !un_codex.removed.is_empty());
    let after_codex_hooks: Value = serde_json::from_str(
        &fs::read_to_string(project.path().join(".codex/hooks.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        after_codex_hooks["hooks"]["Stop"].as_array().unwrap().len(),
        1
    );
    assert!(!project.path().join("AGENTS.md").exists());

    let un_agy = uninstall_antigravity_project(project.path()).unwrap();
    assert_eq!(un_agy.removed.len(), 1);
    assert!(!project.path().join(".agents/plugins").join(PLUGIN_NAME).exists());

    let un_cursor = uninstall_cursor_project(project.path()).unwrap();
    assert!(!un_cursor.updated.is_empty());
    let after_cursor_hooks: Value = serde_json::from_str(
        &fs::read_to_string(project.path().join(".cursor/hooks.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        after_cursor_hooks["hooks"]["stop"].as_array().unwrap().len(),
        1
    );
    assert!(!project
        .path()
        .join(format!(".cursor/rules/{}.mdc", PLUGIN_NAME))
        .exists());

    // Pure Chaosfold-only project (with legacy single-server .mcp.json): uninstall removes all Chaosfold files cleanly
    let clean_proj = TempDir::new().unwrap();
    install_claude_project(clean_proj.path(), &default_opts).unwrap();
    fs::write(
        clean_proj.path().join(".mcp.json"),
        serde_json::json!({"mcpServers": { PLUGIN_NAME: {"command": "chaosfold"} }}).to_string(),
    )
    .unwrap();
    install_codex_project(clean_proj.path(), &default_opts).unwrap();
    install_antigravity_project(clean_proj.path(), &default_opts).unwrap();
    install_cursor_project(clean_proj.path(), &default_opts).unwrap();
    uninstall_claude_project(clean_proj.path()).unwrap();
    uninstall_codex_project(clean_proj.path()).unwrap();
    uninstall_antigravity_project(clean_proj.path()).unwrap();
    uninstall_cursor_project(clean_proj.path()).unwrap();
    assert!(!clean_proj.path().join(".mcp.json").exists());
    assert!(!clean_proj.path().join(".claude/settings.local.json").exists());
    assert!(!clean_proj.path().join(".codex/hooks.json").exists());
    assert!(!clean_proj.path().join(".codex/config.toml").exists());
    assert!(!clean_proj.path().join(".cursor/hooks.json").exists());
    // Uninstall on empty project is a clean no-op
    uninstall_claude_project(clean_proj.path()).unwrap();
    uninstall_codex_project(clean_proj.path()).unwrap();
    uninstall_antigravity_project(clean_proj.path()).unwrap();
    uninstall_cursor_project(clean_proj.path()).unwrap();

    // Uninstall when third-party-only or non-Chaosfold/malformed files exist -> clean no-op without mutating
    let third_party = TempDir::new().unwrap();
    fs::create_dir_all(third_party.path().join(".claude")).unwrap();
    fs::create_dir_all(third_party.path().join(".codex")).unwrap();
    fs::write(
        third_party.path().join(".mcp.json"),
        r#"{"mcpServers":{"other":{"command":"other"}}}"#,
    )
    .unwrap();
    fs::write(
        third_party.path().join(".claude/settings.local.json"),
        r#"{"hooks":{"SessionStart":"not-an-array","Stop":[{"hooks":[{"type":"command","command":"echo custom"}]}]}}"#,
    )
    .unwrap();
    fs::write(
        third_party.path().join(".codex/hooks.json"),
        r#"{"other":true}"#,
    )
    .unwrap();
    fs::write(
        third_party.path().join(".codex/config.toml"),
        format!("# {0}:end\n[model]\nname = \"x\"\n# {0}:start\n", PLUGIN_NAME),
    )
    .unwrap();
    fs::write(third_party.path().join("AGENTS.md"), "# User instructions only\n").unwrap();
    let noop_claude = uninstall_claude_project(third_party.path()).unwrap();
    assert!(noop_claude.updated.is_empty() && noop_claude.removed.is_empty());
    let noop_codex = uninstall_codex_project(third_party.path()).unwrap();
    assert!(noop_codex.updated.is_empty() && noop_codex.removed.is_empty());
    // Also test .mcp.json without mcpServers key at all
    fs::write(third_party.path().join(".mcp.json"), r#"{"other":1}"#).unwrap();
    let noop_claude2 = uninstall_claude_project(third_party.path()).unwrap();
    assert!(noop_claude2.updated.is_empty() && noop_claude2.removed.is_empty());

    // 3. Idempotent re-install preserves surrounding custom text in AGENTS.md & config.toml
    //    and recovers malformed / non-object JSON files cleanly.
    let p_mal = TempDir::new().unwrap();
    install_codex_project(p_mal.path(), &agents_opts).unwrap();
    let existing_agents = fs::read_to_string(p_mal.path().join("AGENTS.md")).unwrap();
    fs::write(
        p_mal.path().join("AGENTS.md"),
        format!("# Custom Header\n\n{}\n# Custom Footer\n", existing_agents),
    )
    .unwrap();
    let existing_cfg = fs::read_to_string(p_mal.path().join(".codex/config.toml")).unwrap();
    fs::write(
        p_mal.path().join(".codex/config.toml"),
        format!("# top comment\n{}\n# bottom\n", existing_cfg),
    )
    .unwrap();
    fs::write(p_mal.path().join(".codex/hooks.json"), r#"{"hooks":"not-an-object"}"#).unwrap();
    fs::create_dir_all(p_mal.path().join(".claude")).unwrap();
    fs::write(
        p_mal.path().join(".claude/settings.local.json"),
        r#"{"hooks":{"SessionStart":"not-array"}}"#,
    )
    .unwrap();

    install_codex_project(p_mal.path(), &agents_opts).unwrap();
    install_claude_project(p_mal.path(), &agents_opts).unwrap();

    let updated_agents = fs::read_to_string(p_mal.path().join("AGENTS.md")).unwrap();
    assert!(updated_agents.starts_with("# Custom Header\n\n"));
    assert!(updated_agents.contains("# Custom Footer\n"));

    // Uninstall preserves both header & footer in AGENTS.md and suffix-only files
    uninstall_codex_project(p_mal.path()).unwrap();
    let stripped_agents = fs::read_to_string(p_mal.path().join("AGENTS.md")).unwrap();
    assert!(stripped_agents.contains("# Custom Header"));
    assert!(stripped_agents.contains("# Custom Footer"));
    assert!(!stripped_agents.contains("<!-- chaosfold:start -->"));

    // Suffix-only marked file removal
    let p_suf = TempDir::new().unwrap();
    install_codex_project(p_suf.path(), &agents_opts).unwrap();
    let a = fs::read_to_string(p_suf.path().join("AGENTS.md")).unwrap();
    fs::write(p_suf.path().join("AGENTS.md"), format!("{}\n# Trailing\n", a)).unwrap();
    uninstall_codex_project(p_suf.path()).unwrap();
    assert_eq!(
        fs::read_to_string(p_suf.path().join("AGENTS.md")).unwrap().trim(),
        "# Trailing"
    );

    // Existing files without markers: newline, no newline, empty, reversed markers
    let p_nl = TempDir::new().unwrap();
    fs::write(p_nl.path().join("AGENTS.md"), "# Existing Rules\n").unwrap();
    install_codex_project(p_nl.path(), &agents_opts).unwrap();
    assert!(fs::read_to_string(p_nl.path().join("AGENTS.md"))
        .unwrap()
        .starts_with("# Existing Rules\n\n<!-- "));

    let p_no_nl = TempDir::new().unwrap();
    fs::write(p_no_nl.path().join("AGENTS.md"), "# No Trailing Newline").unwrap();
    install_codex_project(p_no_nl.path(), &agents_opts).unwrap();
    assert!(fs::read_to_string(p_no_nl.path().join("AGENTS.md"))
        .unwrap()
        .starts_with("# No Trailing Newline\n\n<!-- "));

    let p_empty = TempDir::new().unwrap();
    fs::write(p_empty.path().join("AGENTS.md"), "").unwrap();
    install_codex_project(p_empty.path(), &agents_opts).unwrap();
    assert!(fs::read_to_string(p_empty.path().join("AGENTS.md"))
        .unwrap()
        .contains(&format!("<!-- {}:start -->", PLUGIN_NAME)));

    let p_bad = TempDir::new().unwrap();
    fs::create_dir_all(p_bad.path().join(".codex")).unwrap();
    fs::write(
        p_bad.path().join(".codex/config.toml"),
        format!("# {}:start\nunclosed_key = true\n", PLUGIN_NAME),
    )
    .unwrap();
    fs::write(
        p_bad.path().join("AGENTS.md"),
        format!(
            "<!-- {0}:end -->\nreversed\n<!-- {0}:start -->\n",
            PLUGIN_NAME
        ),
    )
    .unwrap();
    install_codex_project(p_bad.path(), &agents_opts).unwrap();
    let bad_agents = fs::read_to_string(p_bad.path().join("AGENTS.md")).unwrap();
    assert!(bad_agents.contains("reversed"));

    // Explicit `*_with` plugin/global installers and explicit-target global uninstallers
    let direct_tmp = TempDir::new().unwrap();
    let agy_custom = direct_tmp.path().join("a");
    let claude_global_custom = direct_tmp.path().join("claude-home");
    let codex_custom = direct_tmp.path().join("codex-home");
    let bundle_custom = direct_tmp.path().join("bundle");
    install_antigravity_plugin_with(Some(&agy_custom), Some("project:x"), Some("chaosfold")).unwrap();
    // Plant a legacy `.claude/plugins/chaosfold` + user permissions/CLAUDE.md to verify non-destructive global Claude install & uninstall
    fs::create_dir_all(claude_global_custom.join("plugins").join(PLUGIN_NAME)).unwrap();
    fs::write(
        claude_global_custom.join("settings.json"),
        r#"{"permissions":{"allow":["Bash(git status)"]},"hooks":{"Stop":[{"hooks":[{"type":"command","command":"echo user-claude-stop"}]}]}}"#,
    )
    .unwrap();
    fs::write(claude_global_custom.join("CLAUDE.md"), "# User Global Claude Rules\n").unwrap();
    let clg_default = install_claude_global(Some(&claude_global_custom)).unwrap();
    assert_eq!(clg_default.claude_dir, claude_global_custom);
    assert_eq!(clg_default.written.len(), 4);
    assert!(!claude_global_custom.join("plugins").join(PLUGIN_NAME).exists());
    let clg_with = install_claude_global_with(
        Some(&claude_global_custom),
        Some("project:claude-global"),
        Some("chaosfold"),
    )
    .unwrap();
    assert_eq!(clg_with.written.len(), 4);
    let clg_settings: Value = serde_json::from_str(
        &fs::read_to_string(claude_global_custom.join("settings.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(clg_settings["permissions"]["allow"][0], "Bash(git status)");
    assert_eq!(clg_settings["hooks"]["Stop"].as_array().unwrap().len(), 2);
    assert_eq!(
        clg_settings["hooks"]["PostToolUse"][0]["matcher"],
        "Edit|MultiEdit|Write|NotebookEdit|Read|Bash"
    );
    // Re-plant legacy plugins dir to verify uninstall_claude_global also cleans it
    fs::create_dir_all(claude_global_custom.join("plugins").join(PLUGIN_NAME)).unwrap();
    let un_claude_g = uninstall_claude_global(Some(&claude_global_custom)).unwrap();
    assert_eq!(un_claude_g.updated.len(), 2); // settings.json & CLAUDE.md kept user entries
    assert_eq!(un_claude_g.removed.len(), 3); // 2 skills + legacy plugins/chaosfold
    assert!(
        fs::read_to_string(claude_global_custom.join("CLAUDE.md"))
            .unwrap()
            .contains("# User Global Claude Rules")
    );
    assert!(uninstall_claude_global(Some(&claude_global_custom))
        .unwrap()
        .removed
        .is_empty());

    let cg_default = install_codex_global(Some(&codex_custom)).unwrap();
    assert_eq!(cg_default.codex_dir, codex_custom);
    assert_eq!(cg_default.written.len(), 5);
    write_codex_bundle_with(&bundle_custom, Some("project:b"), Some("chaosfold")).unwrap();
    assert!(bundle_custom.join("hooks.json").exists());

    let un_agy_g = uninstall_antigravity_global(Some(&agy_custom)).unwrap();
    assert_eq!(un_agy_g.removed.len(), 1);
    assert!(uninstall_antigravity_global(Some(&agy_custom))
        .unwrap()
        .removed
        .is_empty());

    let un_codex_g = uninstall_codex_global(Some(&codex_custom)).unwrap();
    assert_eq!(un_codex_g.removed.len(), 5);
    assert!(uninstall_codex_global(Some(&codex_custom))
        .unwrap()
        .removed
        .is_empty());
}

#[test]
fn codex_global_hardening_covers_hooks_false_flip_permissions_quoting_and_strict_parsers() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new().unwrap();

    // 1. Existing [features] with `hooks = false`, inline comments, `hooks_timeout = 5`, and 0600 mode
    let codex_home = tmp.path().join("codex1");
    fs::create_dir_all(&codex_home).unwrap();
    let cfg_path = codex_home.join("config.toml");
    fs::write(
        &cfg_path,
        "[features] # user comment\nhooks_timeout = 5\nhooks = false # disabled earlier\n\n[model]\nname = \"gpt-5\"\n",
    )
    .unwrap();
    fs::set_permissions(&cfg_path, fs::Permissions::from_mode(0o600)).unwrap();
    // Empty hooks.json is safely initialized as {}
    fs::write(codex_home.join("hooks.json"), "   \n").unwrap();

    let res = install_codex_global_with(
        Some(&codex_home),
        Some("project:my app"),
        Some("/Users/Alice's Mac/bin/chaosfold"),
    )
    .unwrap();
    assert_eq!(res.written.len(), 5);
    let mode_after = fs::metadata(&cfg_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode_after, 0o600);

    let cfg_text = fs::read_to_string(&cfg_path).unwrap();
    let parsed_toml: toml::Value = toml::from_str(&cfg_text).unwrap();
    assert_eq!(parsed_toml["features"]["hooks"], toml::Value::Boolean(true));
    assert_eq!(
        parsed_toml["features"]["hooks_timeout"],
        toml::Value::Integer(5)
    );

    // Verify shell quoting for paths with spaces/quotes and Bash matcher
    let hooks_val: Value =
        serde_json::from_str(&fs::read_to_string(codex_home.join("hooks.json")).unwrap()).unwrap();
    let stop_cmd = hooks_val["hooks"]["Stop"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap();
    assert_eq!(
        stop_cmd,
        "'/Users/Alice'\\''s Mac/bin/chaosfold' hook codex stop --scope 'project:my app'"
    );

    // Uninstall when no third-party hooks remain removes the managed `hooks = true # chaosfold` line
    let un1 = uninstall_codex_global(Some(&codex_home)).unwrap();
    assert!(un1.updated.contains(&cfg_path));
    assert!(!codex_home.join("hooks.json").exists());
    let cfg_after_un = fs::read_to_string(&cfg_path).unwrap();
    assert!(!cfg_after_un.contains("hooks = true"));
    assert!(cfg_after_un.contains("hooks_timeout = 5"));

    // 2. When a third-party hook remains in hooks.json, uninstall keeps `hooks = true` intact
    let codex_home2 = tmp.path().join("codex2");
    fs::create_dir_all(&codex_home2).unwrap();
    fs::write(codex_home2.join("config.toml"), "[features]\nfoo = true\n").unwrap();
    fs::write(
        codex_home2.join("hooks.json"),
        r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"echo custom-stop"}]}]}}"#,
    )
    .unwrap();
    install_codex_global(Some(&codex_home2)).unwrap();
    let un2 = uninstall_codex_global(Some(&codex_home2)).unwrap();
    assert!(un2.updated.contains(&codex_home2.join("hooks.json")));
    let cfg2_after = fs::read_to_string(codex_home2.join("config.toml")).unwrap();
    assert!(cfg2_after.contains("hooks = true"));

    // 3. Strict parsers refuse to overwrite malformed TOML, malformed JSON, or non-object JSON
    let bad_toml_dir = tmp.path().join("bad-toml");
    fs::create_dir_all(&bad_toml_dir).unwrap();
    let bad_toml_path = bad_toml_dir.join("config.toml");
    fs::write(&bad_toml_path, "[features\nbroken =").unwrap();
    assert!(install_codex_global(Some(&bad_toml_dir)).is_err());
    assert_eq!(fs::read_to_string(&bad_toml_path).unwrap(), "[features\nbroken =");

    let bad_json_dir = tmp.path().join("bad-json");
    fs::create_dir_all(&bad_json_dir).unwrap();
    let bad_hooks_path = bad_json_dir.join("hooks.json");
    fs::write(&bad_hooks_path, "{malformed").unwrap();
    assert!(install_codex_global(Some(&bad_json_dir)).is_err());
    assert!(uninstall_codex_global(Some(&bad_json_dir)).is_err());
    assert_eq!(fs::read_to_string(&bad_hooks_path).unwrap(), "{malformed");

    let arr_json_dir = tmp.path().join("arr-json");
    fs::create_dir_all(&arr_json_dir).unwrap();
    fs::write(arr_json_dir.join("hooks.json"), "[1, 2, 3]").unwrap();
    assert!(install_codex_global(Some(&arr_json_dir)).is_err());

    let bad_mcp_proj = tmp.path().join("bad-mcp-proj");
    fs::create_dir_all(&bad_mcp_proj).unwrap();
    fs::write(bad_mcp_proj.join(".mcp.json"), "{bad").unwrap();
    assert!(uninstall_claude_project(&bad_mcp_proj).is_err());

    let bad_claude_global = tmp.path().join("bad-claude-global");
    fs::create_dir_all(&bad_claude_global).unwrap();
    fs::write(bad_claude_global.join("settings.json"), "{bad").unwrap();
    assert!(install_claude_global(Some(&bad_claude_global)).is_err());
    assert!(uninstall_claude_global(Some(&bad_claude_global)).is_err());
}

#[test]
fn global_install_via_subprocess_uses_temp_home_and_handles_unset_home() {
    let bin = env!("CARGO_BIN_EXE_chaosfold");

    // 1. Global install with isolated temp HOME (even with binary dir on PATH, global hooks MUST embed absolute path)
    let fake_home = TempDir::new().unwrap();
    let cf_home = TempDir::new().unwrap();
    let bin_parent = std::path::Path::new(bin).parent().unwrap();
    let canonical_bin = fs::canonicalize(bin).unwrap();
    let out = Command::new(bin)
        .args(["--home", cf_home.path().to_str().unwrap(), "install", "--json"])
        .env("HOME", fake_home.path())
        .env("PATH", bin_parent)
        .env_remove("CODEX_HOME")
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("CURSOR_CONFIG_DIR")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(v.get("claude").is_some());
    assert!(v.get("antigravity").is_some());
    assert_eq!(
        v["antigravity"]["bin"].as_str(),
        Some(canonical_bin.to_string_lossy().as_ref())
    );
    assert_eq!(
        v["antigravity"]["notice"].as_str(),
        Some(ANTIGRAVITY_INSTALL_NOTICE)
    );
    assert_eq!(
        v["claude"]["bin"].as_str(),
        Some(canonical_bin.to_string_lossy().as_ref())
    );
    assert_eq!(
        v["codex"]["bin"].as_str(),
        Some(canonical_bin.to_string_lossy().as_ref())
    );
    assert_eq!(
        v["cursor"]["bin"].as_str(),
        Some(canonical_bin.to_string_lossy().as_ref())
    );
    assert!(v.get("codex").is_some());
    assert_eq!(
        v["codex"]["notice"].as_str(),
        Some(CODEX_DESKTOP_HOOKS_NOTICE)
    );
    let all_stderr = String::from_utf8_lossy(&out.stderr);
    assert!(all_stderr.contains("start a new conversation"));
    assert!(all_stderr.contains("restart Antigravity"));
    assert!(all_stderr.contains("restart Codex Desktop"));
    assert!(all_stderr.contains("Settings -> Hooks"));
    assert!(all_stderr.contains("Codex CLI"));
    let agy_hooks_raw = fs::read_to_string(
        fake_home
            .path()
            .join(".gemini/config/plugins")
            .join(PLUGIN_NAME)
            .join("hooks.json"),
    )
    .unwrap();
    assert!(agy_hooks_raw.contains(&format!("{} hook antigravity session-start", canonical_bin.display())));
    assert!(v.get("cursor").is_some());
    assert!(fake_home.path().join(".cursor/hooks.json").exists());
    assert!(fake_home
        .path()
        .join(".gemini/config/plugins")
        .join(PLUGIN_NAME)
        .join("hooks.json")
        .exists());
    assert!(!fake_home
        .path()
        .join(".gemini/config/plugins")
        .join(PLUGIN_NAME)
        .join("mcp_config.json")
        .exists());
    assert!(fake_home.path().join(".claude/settings.json").exists());
    assert!(fake_home.path().join(".claude/CLAUDE.md").exists());
    assert!(fake_home
        .path()
        .join(".claude/skills")
        .join(PLUGIN_NAME)
        .join("SKILL.md")
        .exists());
    assert!(fake_home
        .path()
        .join(".claude/skills/chaosfold-dream/SKILL.md")
        .exists());
    assert!(fake_home.path().join(".codex/config.toml").exists());
    assert!(fake_home.path().join(".codex/hooks.json").exists());
    assert!(fake_home.path().join(".codex/AGENTS.md").exists());
    assert!(fake_home
        .path()
        .join(".codex/skills")
        .join(PLUGIN_NAME)
        .join("SKILL.md")
        .exists());
    assert!(fake_home
        .path()
        .join(".codex/skills/chaosfold-dream/SKILL.md")
        .exists());

    // 1a. CLAUDE_CONFIG_DIR override env var routes global Claude install & uninstall to custom dir
    let custom_claude_home = TempDir::new().unwrap();
    let out_cl = Command::new(bin)
        .args(["--home", cf_home.path().to_str().unwrap(), "install", "--claude"])
        .env("HOME", fake_home.path())
        .env("CLAUDE_CONFIG_DIR", custom_claude_home.path())
        .output()
        .unwrap();
    assert!(out_cl.status.success());
    assert!(custom_claude_home.path().join("settings.json").exists());
    assert!(custom_claude_home.path().join("CLAUDE.md").exists());
    let un_cl = Command::new(bin)
        .args([
            "--home",
            cf_home.path().to_str().unwrap(),
            "uninstall",
            "--claude",
        ])
        .env("HOME", fake_home.path())
        .env("CLAUDE_CONFIG_DIR", custom_claude_home.path())
        .output()
        .unwrap();
    assert!(un_cl.status.success());
    assert!(!custom_claude_home.path().join("settings.json").exists());
    assert!(!custom_claude_home.path().join("CLAUDE.md").exists());

    // 1b. CODEX_HOME override env var routes global Codex install & uninstall to custom dir
    let custom_codex_home = TempDir::new().unwrap();
    let out_ch = Command::new(bin)
        .args(["--home", cf_home.path().to_str().unwrap(), "install", "--codex"])
        .env("HOME", fake_home.path())
        .env("CODEX_HOME", custom_codex_home.path())
        .output()
        .unwrap();
    assert!(out_ch.status.success());
    assert!(custom_codex_home.path().join("hooks.json").exists());
    let un_ch = Command::new(bin)
        .args([
            "--home",
            cf_home.path().to_str().unwrap(),
            "uninstall",
            "--codex",
        ])
        .env("HOME", fake_home.path())
        .env("CODEX_HOME", custom_codex_home.path())
        .output()
        .unwrap();
    assert!(un_ch.status.success());
    assert!(!custom_codex_home.path().join("hooks.json").exists());

    // 1c. CURSOR_CONFIG_DIR override + direct install_cursor_global / uninstall_cursor_global
    let custom_cursor_home = TempDir::new().unwrap();
    let cur_direct = install_cursor_global(Some(custom_cursor_home.path())).unwrap();
    assert_eq!(cur_direct.cursor_dir, custom_cursor_home.path());
    let cur_with = install_cursor_global_with(
        Some(custom_cursor_home.path()),
        Some("project:cur"),
        Some("chaosfold"),
    )
    .unwrap();
    assert_eq!(cur_with.written.len(), 4);
    let un_cur_direct = uninstall_cursor_global(Some(custom_cursor_home.path())).unwrap();
    assert_eq!(un_cur_direct.removed.len(), 4);

    let custom_cursor_env = TempDir::new().unwrap();
    let out_cur = Command::new(bin)
        .args([
            "--home",
            cf_home.path().to_str().unwrap(),
            "install",
            "--cursor",
        ])
        .env("HOME", fake_home.path())
        .env("CURSOR_CONFIG_DIR", custom_cursor_env.path())
        .output()
        .unwrap();
    assert!(out_cur.status.success());
    assert!(custom_cursor_env.path().join("hooks.json").exists());
    let un_cur = Command::new(bin)
        .args([
            "--home",
            cf_home.path().to_str().unwrap(),
            "uninstall",
            "--cursor",
        ])
        .env("HOME", fake_home.path())
        .env("CURSOR_CONFIG_DIR", custom_cursor_env.path())
        .output()
        .unwrap();
    assert!(un_cur.status.success());
    assert!(!custom_cursor_env.path().join("hooks.json").exists());

    // 2. Global install with HOME unset -> falls back to "." inside isolated temp current_dir
    let temp_cwd = TempDir::new().unwrap();
    let cf_home2 = TempDir::new().unwrap();
    let out2 = Command::new(bin)
        .args([
            "--home",
            cf_home2.path().to_str().unwrap(),
            "install",
            "--claude",
            "--antigravity",
        ])
        .current_dir(temp_cwd.path())
        .env_remove("HOME")
        .env_remove("CODEX_HOME")
        .env_remove("CLAUDE_CONFIG_DIR")
        .output()
        .unwrap();
    assert!(
        out2.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out2.stderr)
    );
    assert!(temp_cwd
        .path()
        .join(".gemini/config/plugins")
        .join(PLUGIN_NAME)
        .join("plugin.json")
        .exists());
    assert!(temp_cwd.path().join(".claude/settings.json").exists());
    assert!(temp_cwd.path().join(".claude/CLAUDE.md").exists());
}

#[test]
fn installer_error_paths_when_target_is_regular_file() {
    let tmp = TempDir::new().unwrap();
    let blocker = tmp.path().join("blocker");
    fs::write(&blocker, "not a dir").unwrap();

    let default_opts = ProjectInstallOptions::default();
    let agents_opts = ProjectInstallOptions {
        write_agents_md: true,
        ..Default::default()
    };
    assert!(install_antigravity_plugin(Some(&blocker)).is_err());
    assert!(install_claude_global(Some(&blocker)).is_err());
    assert!(write_codex_bundle(&blocker).is_err());
    assert!(install_codex_global(Some(&blocker)).is_err());
    assert!(install_cursor_global(Some(&blocker)).is_err());
    assert!(install_codex_project(&blocker, &default_opts).is_err());
    assert!(install_claude_project(&blocker, &default_opts).is_err());
    assert!(install_cursor_project(&blocker, &default_opts).is_err());

    // write_pretty_json failure when a JSON file path is an existing directory
    let agy_bad = tmp.path().join("agy-dir-conflict");
    fs::create_dir_all(agy_bad.join("plugin.json")).unwrap();
    assert!(install_antigravity_plugin(Some(&agy_bad)).is_err());

    // upsert_marked_file read_to_string failure when AGENTS.md is an existing directory (with opt-in write_agents_md)
    let codex_bad = tmp.path().join("codex-dir-conflict");
    fs::create_dir_all(codex_bad.join("AGENTS.md")).unwrap();
    assert!(install_codex_project(&codex_bad, &agents_opts).is_err());
}

#[test]
fn installer_preserves_mixed_matcher_hooks_and_handles_dotted_or_inline_codex_features() {
    let tmp = TempDir::new().unwrap();

    // 1. Mixed matcher entry containing BOTH a third-party command AND a Chaosfold command
    //    must preserve the third-party command and matcher fields across reinstall AND uninstall!
    let proj = tmp.path().join("mixed-hooks-proj");
    let claude_dir = proj.join(".claude");
    fs::create_dir_all(&claude_dir).unwrap();
    let settings_path = claude_dir.join("settings.local.json");
    fs::write(
        &settings_path,
        serde_json::to_string_pretty(&serde_json::json!({
            "hooks": {
                "PostToolUse": [
                    {
                        "matcher": "Bash",
                        "extra_field": "keep-me",
                        "hooks": [
                            { "type": "command", "command": "my-custom-linter --check" },
                            { "type": "command", "command": "chaosfold hook claude post-tool-use" }
                        ]
                    }
                ]
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let opts = ProjectInstallOptions::default();
    install_claude_project(&proj, &opts).unwrap();
    let after_install: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).unwrap();
    let post_arr = after_install["hooks"]["PostToolUse"].as_array().unwrap();
    let bash_entry = post_arr
        .iter()
        .find(|e| e["matcher"] == "Bash")
        .expect("mixed matcher entry with third-party hook must survive reinstall");
    assert_eq!(bash_entry["extra_field"], "keep-me");
    let bash_cmds: Vec<&str> = bash_entry["hooks"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|h| h["command"].as_str())
        .collect();
    assert_eq!(bash_cmds, vec!["my-custom-linter --check"]);

    // Uninstall removes only Chaosfold entries and keeps the third-party Bash entry intact
    uninstall_claude_project(&proj).unwrap();
    let after_uninstall: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).unwrap();
    let rem_arr = after_uninstall["hooks"]["PostToolUse"].as_array().unwrap();
    assert_eq!(rem_arr.len(), 1);
    assert_eq!(rem_arr[0]["matcher"], "Bash");
    assert_eq!(rem_arr[0]["hooks"][0]["command"], "my-custom-linter --check");

    // 2. Codex config.toml with dotted key `features.hooks = false` -> valid TOML with hooks = true!
    let codex_dotted = tmp.path().join("codex-dotted");
    fs::create_dir_all(codex_dotted.join(".codex")).unwrap();
    fs::write(
        codex_dotted.join(".codex/config.toml"),
        "model = \"o3\"\nfeatures.hooks = false\nfeatures.other_flag = true\n",
    )
    .unwrap();
    install_codex_project(&codex_dotted, &opts).unwrap();
    let dotted_raw = fs::read_to_string(codex_dotted.join(".codex/config.toml")).unwrap();
    let dotted_parsed: toml::Value = toml::from_str(&dotted_raw)
        .expect("updated dotted-key config.toml must be valid TOML");
    assert_eq!(dotted_parsed["model"].as_str(), Some("o3"));
    assert_eq!(dotted_parsed["features"]["hooks"].as_bool(), Some(true));
    assert_eq!(dotted_parsed["features"]["other_flag"].as_bool(), Some(true));

    // Inline table `features = { hooks = false, custom = 1 }` -> valid TOML with hooks = true!
    let codex_inline = tmp.path().join("codex-inline");
    fs::create_dir_all(codex_inline.join(".codex")).unwrap();
    fs::write(
        codex_inline.join(".codex/config.toml"),
        "features = { hooks = false, custom = 1 }\n",
    )
    .unwrap();
    install_codex_project(&codex_inline, &opts).unwrap();
    let inline_raw = fs::read_to_string(codex_inline.join(".codex/config.toml")).unwrap();
    let inline_parsed: toml::Value = toml::from_str(&inline_raw)
        .expect("updated inline-table config.toml must be valid TOML");
    assert_eq!(inline_parsed["features"]["hooks"].as_bool(), Some(true));
    assert_eq!(inline_parsed["features"]["custom"].as_integer(), Some(1));

    // Non-table `features = "invalid"` -> cleanly fails closed without corrupting file!
    let codex_nontbl = tmp.path().join("codex-nontbl");
    fs::create_dir_all(codex_nontbl.join(".codex")).unwrap();
    let bad_toml = "features = \"not-a-table\"\n";
    fs::write(codex_nontbl.join(".codex/config.toml"), bad_toml).unwrap();
    assert!(install_codex_project(&codex_nontbl, &opts).is_err());
    assert_eq!(
        fs::read_to_string(codex_nontbl.join(".codex/config.toml")).unwrap(),
        bad_toml
    );
}

#[test]
fn install_summary_formatting_and_ansi_color_resolution() {
    use kernel_cli::installer::{
        format_install_summary, resolve_ansi_color, InstallSummaryEntry,
    };

    // Truth table for resolve_ansi_color
    assert!(resolve_ansi_color(true, false, false, false));
    assert!(!resolve_ansi_color(false, false, false, false));
    assert!(resolve_ansi_color(false, false, true, false));
    assert!(!resolve_ansi_color(true, true, true, false));
    assert!(!resolve_ansi_color(true, false, true, true));

    // Singular "1 file", plural "4 files", no file_count, and header without bin
    let no_bin_entries = vec![
        InstallSummaryEntry {
            host: "Codex",
            target: "/tmp/bundle".into(),
            file_count: None,
            bin: None,
            notices: vec!["Restart Codex Desktop".into()],
        },
        InstallSummaryEntry {
            host: "Claude Code",
            target: "/tmp/claude".into(),
            file_count: Some(1),
            bin: None,
            notices: Vec::new(),
        },
    ];
    let plain_nobin = format_install_summary(&no_bin_entries, false);
    assert!(plain_nobin.starts_with("✓ Installed Chaosfold hooks\n"));
    assert!(plain_nobin.contains("/tmp/claude (1 file)"));
    assert!(plain_nobin.contains("! Next steps:\n  • Restart Codex Desktop"));
    assert!(!plain_nobin.contains("\x1b["));

    // Colorized with bin + plural files + no notices
    let with_bin_entries = vec![InstallSummaryEntry {
        host: "Cursor",
        target: "/tmp/cursor".into(),
        file_count: Some(4),
        bin: Some("/usr/local/bin/chaosfold".into()),
        notices: Vec::new(),
    }];
    let colored = format_install_summary(&with_bin_entries, true);
    assert!(colored.contains("\x1b[1;32m✓\x1b[0m"));
    assert!(colored.contains("(/usr/local/bin/chaosfold)"));
    assert!(colored.contains("/tmp/cursor (4 files)"));
    assert!(!colored.contains("! Next steps:"));
}

#[test]
fn homebrew_stable_bin_resolution_and_noop_unchanged_hook_writes() {
    use kernel_cli::installer::{
        install_antigravity_global_with, install_codex_global_with, resolve_cli_command_path_for,
        resolve_homebrew_stable_bin, InstallBinMode,
    };

    let tmp = TempDir::new().unwrap();
    // Non-bin & non-Cellar paths return None
    assert_eq!(resolve_homebrew_stable_bin(&tmp.path().join("chaosfold")), None);
    assert_eq!(
        resolve_homebrew_stable_bin(&tmp.path().join("other/pkg/0.1.2/bin/chaosfold")),
        None
    );

    // Build synthetic Homebrew Cellar layout: <prefix>/Cellar/chaosfold/0.1.2/bin/chaosfold
    let prefix = tmp.path().join("brew");
    let cellar_bin_dir = prefix.join("Cellar/chaosfold/0.1.2/bin");
    let brew_bin_dir = prefix.join("bin");
    let opt_bin_dir = prefix.join("opt/chaosfold/bin");
    fs::create_dir_all(&cellar_bin_dir).unwrap();
    fs::create_dir_all(&brew_bin_dir).unwrap();
    fs::create_dir_all(&opt_bin_dir).unwrap();
    let cellar_exe = cellar_bin_dir.join("chaosfold");
    fs::write(&cellar_exe, "#!/bin/sh\nexit 0\n").unwrap();
    let canon_exe = fs::canonicalize(&cellar_exe).unwrap();

    // Neither symlink exists yet -> None
    assert_eq!(resolve_homebrew_stable_bin(&canon_exe), None);

    // Only opt symlink exists -> resolves to <prefix>/opt/chaosfold/bin/chaosfold
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let opt_link = opt_bin_dir.join("chaosfold");
        symlink(&cellar_exe, &opt_link).unwrap();
        let resolved_opt = resolve_homebrew_stable_bin(&canon_exe).unwrap();
        assert_eq!(
            fs::canonicalize(&resolved_opt).unwrap(),
            canon_exe
        );
        assert!(resolved_opt.to_string_lossy().ends_with("opt/chaosfold/bin/chaosfold"));

        // Direct <prefix>/bin/chaosfold symlink takes priority over opt/
        let direct_link = brew_bin_dir.join("chaosfold");
        symlink(&cellar_exe, &direct_link).unwrap();
        let resolved_direct = resolve_homebrew_stable_bin(&canon_exe).unwrap();
        assert!(resolved_direct.to_string_lossy().ends_with("brew/bin/chaosfold"));

        let resolved_via_cli = resolve_cli_command_path_for(
            InstallBinMode::Global,
            Ok(cellar_exe.clone()),
            None,
            Some(tmp.path()),
        );
        assert!(resolved_via_cli.ends_with("brew/bin/chaosfold"));
    }

    // Re-running global installs with identical inputs skips rewriting unchanged hook files
    let codex_dir = tmp.path().join("codex-noop");
    install_codex_global_with(Some(&codex_dir), None, Some("/opt/homebrew/bin/chaosfold")).unwrap();
    let hooks_path = codex_dir.join("hooks.json");
    let cfg_path = codex_dir.join("config.toml");
    let before_hooks = fs::read(&hooks_path).unwrap();
    let before_cfg = fs::read(&cfg_path).unwrap();
    install_codex_global_with(Some(&codex_dir), None, Some("/opt/homebrew/bin/chaosfold")).unwrap();
    assert_eq!(fs::read(&hooks_path).unwrap(), before_hooks);
    assert_eq!(fs::read(&cfg_path).unwrap(), before_cfg);

    let agy_dir = tmp.path().join("agy-noop");
    install_antigravity_global_with(Some(&agy_dir), None, Some("/opt/homebrew/bin/chaosfold")).unwrap();
    let agy_before = fs::read(agy_dir.join("hooks.json")).unwrap();
    install_antigravity_global_with(Some(&agy_dir), None, Some("/opt/homebrew/bin/chaosfold")).unwrap();
    assert_eq!(fs::read(agy_dir.join("hooks.json")).unwrap(), agy_before);

    // Atomic rewrite preserves existing file permissions and leaves zero temp files behind
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hooks_path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    install_codex_global_with(Some(&codex_dir), None, Some("/usr/local/bin/chaosfold")).unwrap();
    let updated_hooks = fs::read_to_string(&hooks_path).unwrap();
    assert!(updated_hooks.contains("/usr/local/bin/chaosfold"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&hooks_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    let leftover_tmp: Vec<_> = fs::read_dir(&codex_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
        .collect();
    assert!(leftover_tmp.is_empty());

    // Atomic rename failure (target is a directory) cleans up its temporary file
    let agy_conflict = tmp.path().join("agy-atomic-conflict");
    fs::create_dir_all(agy_conflict.join("plugin.json")).unwrap();
    assert!(install_antigravity_global_with(Some(&agy_conflict), None, Some("chaosfold")).is_err());
    let conflict_tmp: Vec<_> = fs::read_dir(&agy_conflict)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
        .collect();
    assert!(conflict_tmp.is_empty());
}

#[test]
fn codex_config_preserves_desktop_hook_trust_state_and_emits_custom_env_gui_notices() {
    use kernel_cli::installer::{
        custom_host_dir_gui_notice, install_codex_global_with, uninstall_codex_global,
    };

    let tmp = TempDir::new().unwrap();

    // 1. Fresh install writes clean `[features] # chaosfold` without `# chaosfold:start/end` markers
    //    so Codex Desktop's `toml_edit` can never insert `[hooks.state.*]` inside a marker range.
    let fresh = tmp.path().join("codex-fresh");
    install_codex_global_with(Some(&fresh), None, Some("/opt/homebrew/bin/chaosfold")).unwrap();
    let fresh_cfg = fs::read_to_string(fresh.join("config.toml")).unwrap();
    assert!(!fresh_cfg.contains("# chaosfold:start"));
    assert!(!fresh_cfg.contains("# chaosfold:end"));
    assert!(fresh_cfg.contains("[features] # chaosfold"));
    assert!(fresh_cfg.contains("hooks = true # chaosfold"));

    // User adds another feature key under `[features] # chaosfold` -> uninstall keeps `[features]` + user key!
    fs::write(
        fresh.join("config.toml"),
        format!("{}multi_agent = true\n", fresh_cfg),
    )
    .unwrap();
    uninstall_codex_global(Some(&fresh)).unwrap();
    let kept_user_feat = fs::read_to_string(fresh.join("config.toml")).unwrap();
    assert!(kept_user_feat.contains("[features] # chaosfold"));
    assert!(kept_user_feat.contains("multi_agent = true"));
    assert!(!kept_user_feat.contains("hooks = true # chaosfold"));

    // 2. Regression: Codex Desktop inserted `[hooks.state."..."]` INSIDE legacy
    //    `# chaosfold:start` .. `# chaosfold:end` markers -> reinstall MUST NOT touch config.toml
    //    and uninstall MUST preserve all `[hooks.state."..."]` trust tables!
    let desktop = tmp.path().join("codex-desktop-trust");
    fs::create_dir_all(&desktop).unwrap();
    let desktop_cfg_before = "\
model = \"gpt-5\"

# chaosfold:start
[features]
hooks = true

[hooks.state.\"/Users/demo/.codex/hooks.json:session_start:0:0\"]
trusted_hash = \"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"

[hooks.state.\"/Users/demo/.codex/hooks.json:stop:0:0\"]
trusted_hash = \"sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\"
# chaosfold:end
";
    fs::write(desktop.join("config.toml"), desktop_cfg_before).unwrap();
    install_codex_global_with(Some(&desktop), None, Some("/opt/homebrew/bin/chaosfold")).unwrap();
    let desktop_cfg_after_install = fs::read_to_string(desktop.join("config.toml")).unwrap();
    assert_eq!(
        desktop_cfg_after_install, desktop_cfg_before,
        "reinstall must leave config.toml untouched when features.hooks = true and no legacy MCP exists"
    );

    uninstall_codex_global(Some(&desktop)).unwrap();
    let desktop_cfg_after_un = fs::read_to_string(desktop.join("config.toml")).unwrap();
    let parsed_un: toml::Value = toml::from_str(&desktop_cfg_after_un).unwrap();
    assert_eq!(parsed_un["model"].as_str(), Some("gpt-5"));
    assert!(parsed_un.get("features").is_none());
    assert!(parsed_un["hooks"]["state"].as_table().unwrap().len() == 2);
    assert!(!desktop_cfg_after_un.contains("# chaosfold:start"));
    assert!(!desktop_cfg_after_un.contains("# chaosfold:end"));

    // Leading-blank-line cleanup (when legacy block starts at top of config.toml) +
    // trailing-blank-line cleanup (when `[features] # chaosfold` sits at bottom after blank line) +
    // prefix-only AGENTS.md strip on uninstall.
    let lead_dir = tmp.path().join("codex-leading-blank");
    fs::create_dir_all(&lead_dir).unwrap();
    fs::write(
        lead_dir.join("config.toml"),
        "# chaosfold:start\n[features]\nhooks = true\n\n[hooks.state.\"/Users/demo/.codex/hooks.json:stop:0:0\"]\ntrusted_hash = \"sha256:dddd\"\n# chaosfold:end\n",
    )
    .unwrap();
    uninstall_codex_global(Some(&lead_dir)).unwrap();
    let lead_after = fs::read_to_string(lead_dir.join("config.toml")).unwrap();
    assert!(lead_after.starts_with("[hooks.state."));

    let trail_dir = tmp.path().join("codex-trailing-blank");
    fs::create_dir_all(&trail_dir).unwrap();
    fs::write(trail_dir.join("config.toml"), "model = \"gpt-5\"\n").unwrap();
    fs::write(trail_dir.join("AGENTS.md"), "# Prefix Only\n").unwrap();
    install_codex_global_with(Some(&trail_dir), None, Some("/opt/homebrew/bin/chaosfold")).unwrap();
    uninstall_codex_global(Some(&trail_dir)).unwrap();
    assert_eq!(
        fs::read_to_string(trail_dir.join("config.toml")).unwrap(),
        "model = \"gpt-5\"\n"
    );
    assert_eq!(
        fs::read_to_string(trail_dir.join("AGENTS.md")).unwrap(),
        "# Prefix Only\n"
    );

    // Reversed HTML comment markers in AGENTS.md -> strip_marked_block leaves file untouched
    let rev_agents = format!("<!-- {0}:end -->\n# Keep\n<!-- {0}:start -->\n", PLUGIN_NAME);
    fs::write(trail_dir.join("AGENTS.md"), &rev_agents).unwrap();
    uninstall_codex_global(Some(&trail_dir)).unwrap();
    assert_eq!(
        fs::read_to_string(trail_dir.join("AGENTS.md")).unwrap(),
        rev_agents
    );

    // 3. Legacy `[mcp_servers.chaosfold]` + `[hooks.state.*]` inside `# chaosfold:start..end`:
    //    strips ONLY `[mcp_servers.chaosfold]` while keeping `[hooks.state.*]` and enabling hooks!
    let legacy = tmp.path().join("codex-legacy-mcp");
    fs::create_dir_all(&legacy).unwrap();
    let legacy_cfg = "\
model = \"gpt-5\"

# chaosfold:start
[mcp_servers.chaosfold]
command = \"chaosfold\"
args = [\"mcp\"]

[hooks.state.\"/Users/demo/.codex/hooks.json:stop:0:0\"]
trusted_hash = \"sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc\"
# chaosfold:end
";
    fs::write(legacy.join("config.toml"), legacy_cfg).unwrap();
    install_codex_global_with(Some(&legacy), None, Some("/opt/homebrew/bin/chaosfold")).unwrap();
    let legacy_after = fs::read_to_string(legacy.join("config.toml")).unwrap();
    let parsed_leg: toml::Value = toml::from_str(&legacy_after).unwrap();
    assert!(parsed_leg.get("mcp_servers").is_none());
    assert_eq!(parsed_leg["features"]["hooks"].as_bool(), Some(true));
    assert!(parsed_leg["hooks"]["state"].as_table().unwrap().len() == 1);

    // 4. `custom_host_dir_gui_notice` + end-to-end CLI notice for custom CLAUDE_CONFIG_DIR / CODEX_HOME / CURSOR_CONFIG_DIR
    let fake_home = tmp.path().join("fake-home");
    let def_codex = fake_home.join(".codex");
    let def_claude = fake_home.join(".claude");
    let def_cursor = fake_home.join(".cursor");
    let custom_codex = tmp.path().join("custom-codex");
    let custom_claude = tmp.path().join("custom-claude");
    let custom_cursor = tmp.path().join("custom-cursor");
    // When default dir does not exist yet or matches installed_dir -> None
    assert_eq!(
        custom_host_dir_gui_notice("Codex", "CODEX_HOME", "--codex", &def_codex, &def_codex),
        None
    );
    assert_eq!(
        custom_host_dir_gui_notice("Codex", "CODEX_HOME", "--codex", &custom_codex, &def_codex),
        None
    );
    // Once default dirs exist -> CLI emits GUI notice under `! Next steps:`
    fs::create_dir_all(&def_codex).unwrap();
    fs::create_dir_all(&def_claude).unwrap();
    fs::create_dir_all(&def_cursor).unwrap();
    let cf_home = tmp.path().join("cf-home");
    let out = Command::new(env!("CARGO_BIN_EXE_chaosfold"))
        .args([
            "--home",
            cf_home.to_str().unwrap(),
            "install",
            "--claude",
            "--codex",
            "--cursor",
        ])
        .env("HOME", &fake_home)
        .env("CLAUDE_CONFIG_DIR", &custom_claude)
        .env("CODEX_HOME", &custom_codex)
        .env("CURSOR_CONFIG_DIR", &custom_cursor)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("CLAUDE_CONFIG_DIR"));
    assert!(stdout.contains("CODEX_HOME"));
    assert!(stdout.contains("CURSOR_CONFIG_DIR"));
}
