use kernel_cli::installer::{
    install_antigravity_global_with, install_antigravity_plugin, install_antigravity_plugin_with,
    install_claude_global, install_claude_global_with, install_codex_global,
    install_codex_global_with, install_cursor_global, install_cursor_global_with,
    resolve_cli_command_path, resolve_cli_command_path_for, uninstall_antigravity_global,
    uninstall_claude_global, uninstall_codex_global, uninstall_cursor_global, write_codex_bundle,
    write_codex_bundle_with, ANTIGRAVITY_INSTALL_NOTICE, CODEX_DESKTOP_HOOKS_NOTICE,
};
use kernel_core::branding::{CLI_BIN, DOCTOR_SKILL_NAME, PLUGIN_NAME};
use serde_json::Value;
use std::fs;
use std::io;
use std::path::PathBuf;
use tempfile::TempDir;

#[test]
fn resolve_cli_command_path_handles_global_stable_and_override() {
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
            Ok(versioned_bin.clone()),
            None,
            Some(fake_home.path()),
        ),
        stable_link.to_string_lossy()
    );

    // Global mode with user_home = None keeps canonical exe path
    let canonical_ver = fs::canonicalize(&versioned_bin).unwrap();
    assert_eq!(
        resolve_cli_command_path_for(Ok(versioned_bin.clone()), None, None),
        canonical_ver.to_string_lossy()
    );

    // Explicit --bin overrides global resolution verbatim (trimmed)
    assert_eq!(
        resolve_cli_command_path_for(
            Ok(versioned_bin),
            Some("  /custom/global/chaosfold  "),
            Some(fake_home.path()),
        ),
        "/custom/global/chaosfold"
    );

    // Fallback to bare `chaosfold` only when current_exe() fails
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
    assert!(rules.len() < 3_600, "always-on rules should remain compact (~3KB), got {} bytes", rules.len());
    assert!(rules.contains("chaosfold ws status"));
    assert!(rules.contains("Dynamic View hub"));
    assert!(rules.contains("Contradiction Patch Invariant"));
    assert!(rules.contains("Zero-Context-Pollution"));
    assert!(rules.contains("domain-specific decision frameworks"));
    assert!(!rules.contains("chaosfold eval run"));
    let skill = fs::read_to_string(agy_dir.join("skills").join(PLUGIN_NAME).join("SKILL.md")).unwrap();
    assert!(skill.contains("CLI-First Workflow"));
    assert!(skill.contains("3-Tier Data-vs-View Split"));
    assert!(skill.contains("Dynamic Views"));
    assert!(skill.contains("chaosfold view scaffold"));
    assert!(skill.contains("chaosfold view classify"));
    assert!(skill.contains("chaosfold data put-batch"));
    assert!(skill.contains("--role intermediate"));
    assert!(skill.contains("@shared/<domain>/<name> --mount nav"));
    assert!(skill.contains("chaosfold view check"));
    assert!(skill.contains("@shared/<domain>/<name>|@ws/<name>"));
    assert!(skill.contains("/chaosfold-agent-doctor"));
    assert!(!skill.contains("chaosfold eval run"));
    let dream_skill = fs::read_to_string(agy_dir.join("skills/chaosfold-dream/SKILL.md")).unwrap();
    assert!(dream_skill.contains("chaosfold dream prepare"));
    assert!(dream_skill.contains("view_taxonomy"));
    assert!(dream_skill.contains("chaosfold view classify --plan-stdin"));
    assert!(dream_skill.contains("cautions[0]"));
    assert!(dream_skill.contains("NEVER bury a new correction at the tail"));
    assert!(!dream_skill.contains("dream_manage"));
    let doctor_skill = fs::read_to_string(agy_dir.join("skills").join(DOCTOR_SKILL_NAME).join("SKILL.md")).unwrap();
    for needle in [
        "name: chaosfold-agent-doctor",
        "CHAOSFOLD_HOME",
        "Settings -> Hooks",
        "trust the Chaosfold hooks",
        "stop_nudge",
        "diag-probe",
        "Legacy Project-Local Leftover Audit",
        "Mandatory Global-Overlap Preflight",
        "~/.gemini/config/skills",
        ".claude/settings.local.json",
        ".agents/plugins/chaosfold",
    ] {
        assert!(doctor_skill.contains(needle), "missing doctor section: {needle}");
    }
    assert!(!doctor_skill.contains("--project <project_dir>"));
    assert!(!doctor_skill.contains("--write-agents-md"));
    assert!(!doctor_skill.contains("Trust all"));
    assert!(!doctor_skill.contains("xattr -d"));
    assert!(!doctor_skill.contains("codesign --force"));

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
    assert!(claude_dir.join("skills").join(DOCTOR_SKILL_NAME).join("SKILL.md").exists());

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
    assert!(codex_dir.join("skills").join(DOCTOR_SKILL_NAME).join("SKILL.md").exists());
}

#[test]
fn global_installers_non_destructive_merge_toml_features_and_uninstall() {
    let tmp = TempDir::new().unwrap();
    let scope = Some("project:demo-app");
    let custom_bin = Some("/opt/bin/chaosfold");

    // Verify global binary defaults and explicit override
    let fake_bin_dir = TempDir::new().unwrap();
    let fake_cli = fake_bin_dir.path().join("chaosfold");
    fs::write(&fake_cli, "").unwrap();
    assert_eq!(
        resolve_cli_command_path_for(Ok(fake_cli.clone()), Some("  /custom/chaosfold  "), None),
        "/custom/chaosfold"
    );
    assert_eq!(
        resolve_cli_command_path_for(Ok(fake_cli.clone()), None, None),
        fs::canonicalize(&fake_cli).unwrap().to_string_lossy()
    );

    // 1. Fresh global Antigravity + Claude + Codex + Cursor installs against temp global roots
    let agy_dir = tmp.path().join("agy");
    let claude_dir = tmp.path().join("claude");
    let codex_dir = tmp.path().join("codex");
    let cursor_dir = tmp.path().join("cursor");

    let agy_res = install_antigravity_global_with(Some(&agy_dir), scope, custom_bin).unwrap();
    assert_eq!(agy_res.bin, "/opt/bin/chaosfold");
    assert_eq!(agy_res.notice, ANTIGRAVITY_INSTALL_NOTICE);
    assert!(agy_dir.join("hooks.json").exists());
    assert!(!agy_dir.join("mcp_config.json").exists());
    assert!(agy_dir.join("skills/chaosfold-dream/SKILL.md").exists());
    assert!(agy_dir.join("skills").join(DOCTOR_SKILL_NAME).join("SKILL.md").exists());

    let claude_res = install_claude_global_with(Some(&claude_dir), scope, custom_bin).unwrap();
    assert_eq!(claude_res.bin, "/opt/bin/chaosfold");
    assert_eq!(claude_res.written.len(), 5);
    assert!(claude_dir.join("settings.json").exists());
    assert!(claude_dir.join("CLAUDE.md").exists());
    assert!(claude_dir.join("skills/chaosfold-dream/SKILL.md").exists());
    assert!(claude_dir.join("skills").join(DOCTOR_SKILL_NAME).join("SKILL.md").exists());

    let cursor_res = install_cursor_global_with(Some(&cursor_dir), scope, custom_bin).unwrap();
    assert_eq!(cursor_res.bin, "/opt/bin/chaosfold");
    assert_eq!(cursor_res.written.len(), 5);
    assert!(cursor_dir.join("hooks.json").exists());
    let cursor_mdc_path = cursor_dir.join(format!("rules/{}.mdc", PLUGIN_NAME));
    assert!(cursor_mdc_path.exists());
    let cursor_mdc = fs::read_to_string(&cursor_mdc_path).unwrap();
    assert!(
        cursor_mdc.contains("\nglobs: \"*\"\n"),
        "Cursor rule YAML must quote wildcard glob, got:\n{cursor_mdc}"
    );
    assert!(
        !cursor_mdc.contains("\nglobs: *\n"),
        "Cursor rule YAML must not contain unquoted globs: *"
    );
    assert!(cursor_mdc.contains("\nalwaysApply: true\n"));
    assert!(cursor_dir.join("skills/chaosfold-dream/SKILL.md").exists());
    assert!(cursor_dir.join("skills").join(DOCTOR_SKILL_NAME).join("SKILL.md").exists());

    let codex_res = install_codex_global_with(Some(&codex_dir), scope, custom_bin).unwrap();
    assert_eq!(codex_res.bin, "/opt/bin/chaosfold");
    assert_eq!(codex_res.notice, CODEX_DESKTOP_HOOKS_NOTICE);
    assert_eq!(codex_res.written.len(), 6);
    assert!(codex_dir.join("skills/chaosfold-dream/SKILL.md").exists());
    assert!(codex_dir.join("skills").join(DOCTOR_SKILL_NAME).join("SKILL.md").exists());
    let cfg_text = fs::read_to_string(codex_dir.join("config.toml")).unwrap();
    assert!(!cfg_text.contains("mcp_servers"));
    let _: toml::Value = toml::from_str(&cfg_text).unwrap();

    // 2. Non-destructive JSON deep-merge: preserves existing Claude permissions and third-party hooks!
    let existing_claude_settings = serde_json::json!({
        "permissions": { "allow": ["Bash(cargo test:*)"] },
        "hooks": {
            "SessionStart": [{ "hooks": [{ "type": "command", "command": "echo user-hook" }] }],
            "PreToolUse": [{ "hooks": [{ "type": "command", "command": "echo keep-me" }] }]
        }
    });
    fs::write(
        claude_dir.join("settings.json"),
        serde_json::to_string_pretty(&existing_claude_settings).unwrap(),
    )
    .unwrap();
    let existing_codex_hooks = serde_json::json!({
        "hooks": {
            "Stop": [{ "hooks": [{ "type": "command", "command": "echo codex-custom-stop" }] }]
        }
    });
    fs::write(
        codex_dir.join("hooks.json"),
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
        cursor_dir.join("hooks.json"),
        serde_json::to_string_pretty(&existing_cursor_hooks).unwrap(),
    )
    .unwrap();

    install_claude_global_with(Some(&claude_dir), scope, custom_bin).unwrap();
    install_claude_global_with(Some(&claude_dir), scope, custom_bin).unwrap(); // idempotent re-install!
    install_codex_global_with(Some(&codex_dir), scope, custom_bin).unwrap();
    install_codex_global_with(Some(&codex_dir), scope, custom_bin).unwrap(); // idempotent re-install!
    install_cursor_global_with(Some(&cursor_dir), scope, custom_bin).unwrap();
    install_cursor_global_with(Some(&cursor_dir), scope, custom_bin).unwrap(); // idempotent re-install!

    let merged_settings: Value =
        serde_json::from_str(&fs::read_to_string(claude_dir.join("settings.json")).unwrap())
            .unwrap();
    assert_eq!(merged_settings["permissions"]["allow"][0], "Bash(cargo test:*)");
    assert_eq!(merged_settings["hooks"]["SessionStart"].as_array().unwrap().len(), 2);
    assert!(merged_settings["hooks"]["PreToolUse"].is_array());

    let merged_codex_hooks: Value =
        serde_json::from_str(&fs::read_to_string(codex_dir.join("hooks.json")).unwrap()).unwrap();
    assert_eq!(merged_codex_hooks["hooks"]["Stop"].as_array().unwrap().len(), 2);
    let merged_cursor_hooks: Value =
        serde_json::from_str(&fs::read_to_string(cursor_dir.join("hooks.json")).unwrap()).unwrap();
    assert_eq!(merged_cursor_hooks["version"], 1);
    assert_eq!(merged_cursor_hooks["hooks"]["stop"].as_array().unwrap().len(), 2);

    // 2b. Codex TOML with pre-existing [features] does NOT emit duplicate [features] table
    //     and strips any legacy Chaosfold MCP server block cleanly.
    let p_toml = TempDir::new().unwrap();
    fs::write(
        p_toml.path().join("config.toml"),
        format!(
            "[features]\nweb_search = true\n\n[mcp_servers.other]\ncommand = \"other\"\n# {0}:start\n[mcp_servers.{0}]\ncommand = \"chaosfold\"\n# {0}:end\n",
            PLUGIN_NAME
        ),
    )
    .unwrap();
    install_codex_global(Some(p_toml.path())).unwrap();
    let toml_text = fs::read_to_string(p_toml.path().join("config.toml")).unwrap();
    assert_eq!(toml_text.matches("[features]").count(), 1);
    assert!(toml_text.contains("hooks = true"));
    let parsed_toml: toml::Value = toml::from_str(&toml_text).unwrap();
    assert_eq!(parsed_toml["features"]["web_search"], toml::Value::Boolean(true));
    assert_eq!(parsed_toml["features"]["hooks"], toml::Value::Boolean(true));
    assert!(parsed_toml["mcp_servers"]["other"].is_table());
    assert!(parsed_toml["mcp_servers"].get(PLUGIN_NAME).is_none());

    // Also test existing [features] at EOF without hooks=true AND with hooks=true already present
    let p_toml_eof = TempDir::new().unwrap();
    fs::write(p_toml_eof.path().join("config.toml"), "[features]\nfoo = true\n").unwrap();
    install_codex_global(Some(p_toml_eof.path())).unwrap();
    let eof_text = fs::read_to_string(p_toml_eof.path().join("config.toml")).unwrap();
    assert!(eof_text.contains("hooks = true"));
    let _: toml::Value = toml::from_str(&eof_text).unwrap();
    install_codex_global(Some(p_toml_eof.path())).unwrap();
    let eof_text2 = fs::read_to_string(p_toml_eof.path().join("config.toml")).unwrap();
    assert_eq!(eof_text2.matches("hooks = true").count(), 1);

    // Non-empty config.toml without [features] appends [features] block cleanly
    let p_toml_other = TempDir::new().unwrap();
    fs::write(p_toml_other.path().join("config.toml"), "[model]\nname = \"gpt-5\"\n").unwrap();
    install_codex_global(Some(p_toml_other.path())).unwrap();
    let other_text = fs::read_to_string(p_toml_other.path().join("config.toml")).unwrap();
    let parsed_other: toml::Value = toml::from_str(&other_text).unwrap();
    assert_eq!(parsed_other["features"]["hooks"], toml::Value::Boolean(true));

    // 2c. Symmetric uninstall preserves third-party entries and removes empty Chaosfold-only files!
    let un_claude = uninstall_claude_global(Some(&claude_dir)).unwrap();
    assert!(!un_claude.updated.is_empty());
    let after_settings: Value =
        serde_json::from_str(&fs::read_to_string(claude_dir.join("settings.json")).unwrap())
            .unwrap();
    assert_eq!(after_settings["hooks"]["SessionStart"].as_array().unwrap().len(), 1);
    assert!(!claude_dir.join("skills/chaosfold-dream").exists());
    assert!(!claude_dir.join("skills").join(DOCTOR_SKILL_NAME).exists());
    assert!(!claude_dir.join("CLAUDE.md").exists());

    let un_codex = uninstall_codex_global(Some(&codex_dir)).unwrap();
    assert!(!un_codex.updated.is_empty() || !un_codex.removed.is_empty());
    let after_codex_hooks: Value =
        serde_json::from_str(&fs::read_to_string(codex_dir.join("hooks.json")).unwrap()).unwrap();
    assert_eq!(after_codex_hooks["hooks"]["Stop"].as_array().unwrap().len(), 1);
    assert!(!codex_dir.join("skills").join(DOCTOR_SKILL_NAME).exists());
    assert!(!codex_dir.join("AGENTS.md").exists());

    let un_agy = uninstall_antigravity_global(Some(&agy_dir)).unwrap();
    assert_eq!(un_agy.removed.len(), 1);
    assert!(!agy_dir.exists());

    let un_cursor = uninstall_cursor_global(Some(&cursor_dir)).unwrap();
    assert!(!un_cursor.updated.is_empty());
    let after_cursor_hooks: Value =
        serde_json::from_str(&fs::read_to_string(cursor_dir.join("hooks.json")).unwrap()).unwrap();
    assert_eq!(after_cursor_hooks["hooks"]["stop"].as_array().unwrap().len(), 1);
    assert!(!cursor_dir.join("skills").join(DOCTOR_SKILL_NAME).exists());
    assert!(!cursor_dir.join(format!("rules/{}.mdc", PLUGIN_NAME)).exists());

    // Pure Chaosfold-only global dirs: uninstall removes all Chaosfold files cleanly and repeats as no-op
    let clean_root = TempDir::new().unwrap();
    let clean_claude = clean_root.path().join("claude");
    let clean_codex = clean_root.path().join("codex");
    let clean_agy = clean_root.path().join("agy");
    let clean_cursor = clean_root.path().join("cursor");
    install_claude_global(Some(&clean_claude)).unwrap();
    install_codex_global(Some(&clean_codex)).unwrap();
    install_antigravity_global_with(Some(&clean_agy), None, None).unwrap();
    install_cursor_global(Some(&clean_cursor)).unwrap();
    uninstall_claude_global(Some(&clean_claude)).unwrap();
    uninstall_codex_global(Some(&clean_codex)).unwrap();
    uninstall_antigravity_global(Some(&clean_agy)).unwrap();
    uninstall_cursor_global(Some(&clean_cursor)).unwrap();
    assert!(!clean_claude.join("settings.json").exists());
    assert!(!clean_codex.join("hooks.json").exists());
    assert!(!clean_codex.join("config.toml").exists());
    assert!(!clean_cursor.join("hooks.json").exists());
    assert!(uninstall_claude_global(Some(&clean_claude)).unwrap().removed.is_empty());
    assert!(uninstall_codex_global(Some(&clean_codex)).unwrap().removed.is_empty());
    assert!(uninstall_antigravity_global(Some(&clean_agy)).unwrap().removed.is_empty());
    assert!(uninstall_cursor_global(Some(&clean_cursor)).unwrap().removed.is_empty());

    // Uninstall when third-party-only or non-Chaosfold files exist -> clean no-op without mutating
    let third_party = TempDir::new().unwrap();
    let tp_claude = third_party.path().join("claude");
    let tp_codex = third_party.path().join("codex");
    fs::create_dir_all(&tp_claude).unwrap();
    fs::create_dir_all(&tp_codex).unwrap();
    fs::write(
        tp_claude.join("settings.json"),
        r#"{"hooks":{"SessionStart":"not-an-array","Stop":[{"hooks":[{"type":"command","command":"echo custom"}]}]}}"#,
    )
    .unwrap();
    fs::write(tp_codex.join("hooks.json"), r#"{"other":true}"#).unwrap();
    fs::write(
        tp_codex.join("config.toml"),
        format!("# {0}:end\n[model]\nname = \"x\"\n# {0}:start\n", PLUGIN_NAME),
    )
    .unwrap();
    fs::write(tp_codex.join("AGENTS.md"), "# User instructions only\n").unwrap();
    let noop_claude = uninstall_claude_global(Some(&tp_claude)).unwrap();
    assert!(noop_claude.updated.is_empty() && noop_claude.removed.is_empty());
    let noop_codex = uninstall_codex_global(Some(&tp_codex)).unwrap();
    assert!(noop_codex.updated.is_empty() && noop_codex.removed.is_empty());

    // 3. Idempotent re-install preserves surrounding custom text in AGENTS.md & config.toml
    //    and fails closed on malformed / non-object JSON files.
    let p_mal = TempDir::new().unwrap();
    let mal_codex = p_mal.path().join("codex");
    let mal_claude = p_mal.path().join("claude");
    install_codex_global_with(Some(&mal_codex), scope, custom_bin).unwrap();
    let existing_agents = fs::read_to_string(mal_codex.join("AGENTS.md")).unwrap();
    fs::write(
        mal_codex.join("AGENTS.md"),
        format!("# Custom Header\n\n{}\n# Custom Footer\n", existing_agents),
    )
    .unwrap();
    let existing_cfg = fs::read_to_string(mal_codex.join("config.toml")).unwrap();
    fs::write(
        mal_codex.join("config.toml"),
        format!("# top comment\n{}\n# bottom\n", existing_cfg),
    )
    .unwrap();
    fs::write(mal_codex.join("hooks.json"), r#"{"hooks":"not-an-object"}"#).unwrap();
    fs::create_dir_all(&mal_claude).unwrap();
    fs::write(
        mal_claude.join("settings.json"),
        r#"{"hooks":{"SessionStart":"not-array"}}"#,
    )
    .unwrap();

    assert!(install_codex_global_with(Some(&mal_codex), scope, custom_bin).is_err());
    assert!(install_claude_global_with(Some(&mal_claude), scope, custom_bin).is_err());
    assert_eq!(
        fs::read_to_string(mal_codex.join("hooks.json")).unwrap(),
        r#"{"hooks":"not-an-object"}"#
    );
    assert_eq!(
        fs::read_to_string(mal_claude.join("settings.json")).unwrap(),
        r#"{"hooks":{"SessionStart":"not-array"}}"#
    );

    fs::write(mal_codex.join("hooks.json"), "{}").unwrap();
    fs::write(mal_claude.join("settings.json"), "{}").unwrap();
    install_codex_global_with(Some(&mal_codex), scope, custom_bin).unwrap();
    install_claude_global_with(Some(&mal_claude), scope, custom_bin).unwrap();

    let updated_agents = fs::read_to_string(mal_codex.join("AGENTS.md")).unwrap();
    assert!(updated_agents.starts_with("# Custom Header\n\n"));
    assert!(updated_agents.contains("# Custom Footer\n"));

    // Uninstall preserves both header & footer in AGENTS.md and suffix-only files
    uninstall_codex_global(Some(&mal_codex)).unwrap();
    let stripped_agents = fs::read_to_string(mal_codex.join("AGENTS.md")).unwrap();
    assert!(stripped_agents.contains("# Custom Header"));
    assert!(stripped_agents.contains("# Custom Footer"));
    assert!(!stripped_agents.contains("<!-- chaosfold:start -->"));

    let p_suf = TempDir::new().unwrap();
    install_codex_global_with(Some(p_suf.path()), scope, custom_bin).unwrap();
    let a = fs::read_to_string(p_suf.path().join("AGENTS.md")).unwrap();
    fs::write(p_suf.path().join("AGENTS.md"), format!("{}\n# Trailing\n", a)).unwrap();
    uninstall_codex_global(Some(p_suf.path())).unwrap();
    assert_eq!(
        fs::read_to_string(p_suf.path().join("AGENTS.md")).unwrap().trim(),
        "# Trailing"
    );

    // Existing files without markers: newline, no newline, empty, reversed markers
    let p_nl = TempDir::new().unwrap();
    fs::write(p_nl.path().join("AGENTS.md"), "# Existing Rules\n").unwrap();
    install_codex_global_with(Some(p_nl.path()), scope, custom_bin).unwrap();
    assert!(fs::read_to_string(p_nl.path().join("AGENTS.md"))
        .unwrap()
        .starts_with("# Existing Rules\n\n<!-- "));

    let p_no_nl = TempDir::new().unwrap();
    fs::write(p_no_nl.path().join("AGENTS.md"), "# No Trailing Newline").unwrap();
    install_codex_global_with(Some(p_no_nl.path()), scope, custom_bin).unwrap();
    assert!(fs::read_to_string(p_no_nl.path().join("AGENTS.md"))
        .unwrap()
        .starts_with("# No Trailing Newline\n\n<!-- "));

    let p_empty = TempDir::new().unwrap();
    fs::write(p_empty.path().join("AGENTS.md"), "").unwrap();
    install_codex_global_with(Some(p_empty.path()), scope, custom_bin).unwrap();
    assert!(fs::read_to_string(p_empty.path().join("AGENTS.md"))
        .unwrap()
        .contains(&format!("<!-- {}:start -->", PLUGIN_NAME)));

    let p_bad = TempDir::new().unwrap();
    fs::write(
        p_bad.path().join("config.toml"),
        format!("# {}:start\nunclosed_key = true\n", PLUGIN_NAME),
    )
    .unwrap();
    let rev_agents = format!(
        "<!-- {0}:end -->\nreversed\n<!-- {0}:start -->\n",
        PLUGIN_NAME
    );
    fs::write(p_bad.path().join("AGENTS.md"), &rev_agents).unwrap();
    let bad_err = install_codex_global_with(Some(p_bad.path()), scope, custom_bin).unwrap_err();
    assert!(bad_err.to_string().contains("malformed"));
    let bad_agents = fs::read_to_string(p_bad.path().join("AGENTS.md")).unwrap();
    assert_eq!(bad_agents, rev_agents);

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
    assert_eq!(clg_default.written.len(), 5);
    assert!(!claude_global_custom.join("plugins").join(PLUGIN_NAME).exists());
    let clg_with = install_claude_global_with(
        Some(&claude_global_custom),
        Some("project:claude-global"),
        Some("chaosfold"),
    )
    .unwrap();
    assert_eq!(clg_with.written.len(), 5);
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
    assert_eq!(un_claude_g.removed.len(), 4); // 3 skills + legacy plugins/chaosfold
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
    assert_eq!(cg_default.written.len(), 6);
    write_codex_bundle_with(&bundle_custom, Some("project:b"), Some("chaosfold")).unwrap();
    assert!(bundle_custom.join("hooks.json").exists());

    let un_agy_g = uninstall_antigravity_global(Some(&agy_custom)).unwrap();
    assert_eq!(un_agy_g.removed.len(), 1);
    assert!(uninstall_antigravity_global(Some(&agy_custom))
        .unwrap()
        .removed
        .is_empty());

    let un_codex_g = uninstall_codex_global(Some(&codex_custom)).unwrap();
    assert_eq!(un_codex_g.removed.len(), 6);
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
    assert_eq!(res.written.len(), 6);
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

    let bad_claude_global = tmp.path().join("bad-claude-global");
    fs::create_dir_all(&bad_claude_global).unwrap();
    fs::write(bad_claude_global.join("settings.json"), "{bad").unwrap();
    assert!(install_claude_global(Some(&bad_claude_global)).is_err());
    assert!(uninstall_claude_global(Some(&bad_claude_global)).is_err());
}
