use kernel_cli::installer::{
    install_antigravity_plugin, install_claude_global, install_claude_global_with,
    install_codex_global, install_codex_global_with, install_cursor_global,
    install_cursor_global_with, uninstall_claude_global, uninstall_codex_global,
    uninstall_cursor_global, write_codex_bundle, ANTIGRAVITY_INSTALL_NOTICE,
    CODEX_DESKTOP_HOOKS_NOTICE,
};
use kernel_core::branding::{DOCTOR_SKILL_NAME, DREAM_SKILL_NAME, PLUGIN_NAME};
use serde_json::Value;
use std::fs;
use std::process::Command;
use tempfile::TempDir;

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
        .join(".cursor/skills")
        .join(DOCTOR_SKILL_NAME)
        .join("SKILL.md")
        .exists());
    assert!(fake_home
        .path()
        .join(".gemini/config/plugins")
        .join(PLUGIN_NAME)
        .join("skills")
        .join(DOCTOR_SKILL_NAME)
        .join("SKILL.md")
        .exists());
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
    assert!(fake_home
        .path()
        .join(".claude/skills")
        .join(DOCTOR_SKILL_NAME)
        .join("SKILL.md")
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
    assert!(fake_home
        .path()
        .join(".codex/skills")
        .join(DOCTOR_SKILL_NAME)
        .join("SKILL.md")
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
    assert_eq!(cur_with.written.len(), 5);
    assert!(custom_cursor_home
        .path()
        .join("skills")
        .join(DOCTOR_SKILL_NAME)
        .join("SKILL.md")
        .exists());
    let un_cur_direct = uninstall_cursor_global(Some(custom_cursor_home.path())).unwrap();
    assert_eq!(un_cur_direct.removed.len(), 5);
    assert!(!custom_cursor_home.path().join("skills").join(DOCTOR_SKILL_NAME).exists());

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

    assert!(install_antigravity_plugin(Some(&blocker)).is_err());
    assert!(install_claude_global(Some(&blocker)).is_err());
    assert!(write_codex_bundle(&blocker).is_err());
    assert!(install_codex_global(Some(&blocker)).is_err());
    assert!(install_cursor_global(Some(&blocker)).is_err());

    // write_pretty_json failure when a JSON file path is an existing directory
    let agy_bad = tmp.path().join("agy-dir-conflict");
    fs::create_dir_all(agy_bad.join("plugin.json")).unwrap();
    assert!(install_antigravity_plugin(Some(&agy_bad)).is_err());

    // upsert_marked_file read_to_string failure when AGENTS.md is an existing directory
    let codex_bad = tmp.path().join("codex-dir-conflict");
    fs::create_dir_all(codex_bad.join("AGENTS.md")).unwrap();
    assert!(install_codex_global(Some(&codex_bad)).is_err());
}

#[test]
fn installer_preserves_mixed_matcher_hooks_and_handles_dotted_or_inline_codex_features() {
    let tmp = TempDir::new().unwrap();

    // 1. Mixed matcher entry containing BOTH a third-party command AND a Chaosfold command
    //    must preserve the third-party command and matcher fields across reinstall AND uninstall!
    let claude_dir = tmp.path().join("mixed-hooks-claude");
    fs::create_dir_all(&claude_dir).unwrap();
    let settings_path = claude_dir.join("settings.json");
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

    install_claude_global(Some(&claude_dir)).unwrap();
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
    uninstall_claude_global(Some(&claude_dir)).unwrap();
    let after_uninstall: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).unwrap();
    let rem_arr = after_uninstall["hooks"]["PostToolUse"].as_array().unwrap();
    assert_eq!(rem_arr.len(), 1);
    assert_eq!(rem_arr[0]["matcher"], "Bash");
    assert_eq!(rem_arr[0]["hooks"][0]["command"], "my-custom-linter --check");

    // 2. Codex config.toml with dotted key `features.hooks = false` -> valid TOML with hooks = true!
    let codex_dotted = tmp.path().join("codex-dotted");
    fs::create_dir_all(&codex_dotted).unwrap();
    fs::write(
        codex_dotted.join("config.toml"),
        "model = \"o3\"\nfeatures.hooks = false\nfeatures.other_flag = true\n",
    )
    .unwrap();
    install_codex_global(Some(&codex_dotted)).unwrap();
    let dotted_raw = fs::read_to_string(codex_dotted.join("config.toml")).unwrap();
    let dotted_parsed: toml::Value = toml::from_str(&dotted_raw)
        .expect("updated dotted-key config.toml must be valid TOML");
    assert_eq!(dotted_parsed["model"].as_str(), Some("o3"));
    assert_eq!(dotted_parsed["features"]["hooks"].as_bool(), Some(true));
    assert_eq!(dotted_parsed["features"]["other_flag"].as_bool(), Some(true));

    // Inline table `features = { hooks = false, custom = 1 }` -> valid TOML with hooks = true!
    let codex_inline = tmp.path().join("codex-inline");
    fs::create_dir_all(&codex_inline).unwrap();
    fs::write(
        codex_inline.join("config.toml"),
        "features = { hooks = false, custom = 1 }\n",
    )
    .unwrap();
    install_codex_global(Some(&codex_inline)).unwrap();
    let inline_raw = fs::read_to_string(codex_inline.join("config.toml")).unwrap();
    let inline_parsed: toml::Value = toml::from_str(&inline_raw)
        .expect("updated inline-table config.toml must be valid TOML");
    assert_eq!(inline_parsed["features"]["hooks"].as_bool(), Some(true));
    assert_eq!(inline_parsed["features"]["custom"].as_integer(), Some(1));

    // Non-table `features = "invalid"` -> cleanly fails closed without corrupting file!
    let codex_nontbl = tmp.path().join("codex-nontbl");
    fs::create_dir_all(&codex_nontbl).unwrap();
    let bad_toml = "features = \"not-a-table\"\n";
    fs::write(codex_nontbl.join("config.toml"), bad_toml).unwrap();
    assert!(install_codex_global(Some(&codex_nontbl)).is_err());
    assert_eq!(
        fs::read_to_string(codex_nontbl.join("config.toml")).unwrap(),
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
        resolve_homebrew_stable_bin,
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
    // Simulate upgrading an older install lacking the new doctor skill: reinstalling must
    // deliver `chaosfold-agent-doctor/SKILL.md` without altering unchanged hooks.json/config.toml!
    fs::remove_dir_all(codex_dir.join("skills").join(DOCTOR_SKILL_NAME)).unwrap();
    install_codex_global_with(Some(&codex_dir), None, Some("/opt/homebrew/bin/chaosfold")).unwrap();
    assert!(codex_dir
        .join("skills")
        .join(DOCTOR_SKILL_NAME)
        .join("SKILL.md")
        .exists());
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

#[test]
fn installer_safety_guards_preserve_third_party_hooks_markers_toml_and_skill_extras() {
    let tmp = TempDir::new().unwrap();

    // 1. hooks_json.rs: hard-match `chaosfold` binary + known hook subcommand; never strip third-party hooks
    let claude_dir = tmp.path().join("claude-hooks-guard");
    fs::create_dir_all(&claude_dir).unwrap();
    fs::write(
        claude_dir.join("settings.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "hooks": {
                "Stop": [
                    {
                        "hooks": [
                            { "type": "command", "command": "/usr/local/bin/other-tool hook claude stop" },
                            { "type": "command", "command": "echo ' hook claude ' && custom-check" },
                            { "type": "command", "command": "chaosfold hook claude stop && notify-custom" },
                            { "type": "command", "command": "chaosfold hook claude stop --scope \"$CUSTOM_SCOPE\"" },
                            { "type": "command", "command": "\"C:\\Program Files\\Chaosfold\\chaosfold.exe\" hook claude stop" },
                            { "type": "command", "command": "'/tmp/my space/o'\\''neil/chaosfold' hook claude stop --scope project:old" }
                        ]
                    }
                ]
            }
        }))
        .unwrap(),
    )
    .unwrap();
    install_claude_global_with(Some(&claude_dir), None, Some("/opt/homebrew/bin/chaosfold")).unwrap();
    let settings_after: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(claude_dir.join("settings.json")).unwrap())
            .unwrap();
    let stop_cmds: Vec<&str> = settings_after["hooks"]["Stop"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|g| g["hooks"].as_array().unwrap().iter())
        .filter_map(|h| h["command"].as_str())
        .collect();
    assert!(stop_cmds.contains(&"/usr/local/bin/other-tool hook claude stop"));
    assert!(stop_cmds.contains(&"echo ' hook claude ' && custom-check"));
    assert!(stop_cmds.contains(&"chaosfold hook claude stop && notify-custom"));
    assert!(stop_cmds.contains(&"chaosfold hook claude stop --scope \"$CUSTOM_SCOPE\""));
    assert!(stop_cmds.contains(&"/opt/homebrew/bin/chaosfold hook claude stop"));
    assert!(
        !stop_cmds.iter().any(|c| c.contains("chaosfold.exe")),
        "double-quoted Windows chaosfold.exe hook must be recognized and replaced: {stop_cmds:?}"
    );
    assert!(
        !stop_cmds.iter().any(|c| c.contains("project:old")),
        "previous quoted Chaosfold hook must be replaced cleanly: {stop_cmds:?}"
    );

    // 2. uninstall_hosts.rs: remove only SKILL.md inside built-in skill dirs; preserve user extra files
    let user_extra = claude_dir.join("skills").join(PLUGIN_NAME).join("my-custom-notes.md");
    fs::write(&user_extra, "# User Notes\n").unwrap();
    uninstall_claude_global(Some(&claude_dir)).unwrap();
    assert!(user_extra.is_file(), "custom file inside built-in skill dir must survive uninstall");
    assert!(
        !claude_dir.join("skills").join(PLUGIN_NAME).join("SKILL.md").exists(),
        "managed SKILL.md must be removed"
    );
    assert!(
        !claude_dir.join("skills").join(DREAM_SKILL_NAME).exists(),
        "empty built-in skill dir without extra files should be removed"
    );
    let settings_uninst: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(claude_dir.join("settings.json")).unwrap())
            .unwrap();
    let rem_cmds: Vec<&str> = settings_uninst["hooks"]["Stop"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|g| g["hooks"].as_array().unwrap().iter())
        .filter_map(|h| h["command"].as_str())
        .collect();
    assert_eq!(
        rem_cmds,
        vec![
            "/usr/local/bin/other-tool hook claude stop",
            "echo ' hook claude ' && custom-check",
            "chaosfold hook claude stop && notify-custom",
            "chaosfold hook claude stop --scope \"$CUSTOM_SCOPE\"",
        ]
    );

    // 3. file_ops.rs: orphan & duplicate markers fail closed; inline backtick/fenced examples are NOT treated as managed blocks
    let bad_dir = tmp.path().join("bad-markers");
    fs::create_dir_all(&bad_dir).unwrap();
    for bad_md in [
        format!("# Keep Me\n<!-- {}:start -->\nuser prose\n", PLUGIN_NAME),
        format!("# Keep Me\n<!-- {}:end -->\nuser prose\n", PLUGIN_NAME),
        format!("<!-- {0}:start -->\na\n<!-- {0}:start -->\nb\n<!-- {0}:end -->\n", PLUGIN_NAME),
        format!("<!-- {0}:start -->\na\n<!-- {0}:end -->\n<!-- {0}:start -->\nb\n<!-- {0}:end -->\n", PLUGIN_NAME),
    ] {
        fs::write(bad_dir.join("CLAUDE.md"), &bad_md).unwrap();
        let err = install_claude_global_with(Some(&bad_dir), None, Some("chaosfold")).unwrap_err();
        assert!(err.to_string().contains("malformed"));
        assert_eq!(fs::read_to_string(bad_dir.join("CLAUDE.md")).unwrap(), bad_md);
        uninstall_claude_global(Some(&bad_dir)).unwrap();
        assert_eq!(fs::read_to_string(bad_dir.join("CLAUDE.md")).unwrap(), bad_md);
    }
    // Inline prose citing markers in backticks, indented code blocks, and inline triple-backtick spans
    // are NOT treated as managed blocks; unclosed fences fail closed.
    let prose_dir = tmp.path().join("prose-markers");
    fs::create_dir_all(&prose_dir).unwrap();
    let prose_md = format!(
        "The opening marker is `<!-- {0}:start -->`.\n\n    <!-- {0}:start -->\n\nPermanent user rules.\n\n    <!-- {0}:end -->\n\n```code``` inline span\nThe closing marker is `<!-- {0}:end -->`.\n",
        PLUGIN_NAME
    );
    fs::write(prose_dir.join("CLAUDE.md"), &prose_md).unwrap();
    install_claude_global_with(Some(&prose_dir), None, Some("chaosfold")).unwrap();
    // Reinstall is idempotent (inline ```code``` span did NOT open an unclosed fence!)
    install_claude_global_with(Some(&prose_dir), None, Some("chaosfold")).unwrap();
    let after_prose_install = fs::read_to_string(prose_dir.join("CLAUDE.md")).unwrap();
    assert!(after_prose_install.contains("Permanent user rules."));
    assert_eq!(after_prose_install.matches("\n<!-- chaosfold:start -->\n").count(), 1);
    uninstall_claude_global(Some(&prose_dir)).unwrap();
    assert_eq!(fs::read_to_string(prose_dir.join("CLAUDE.md")).unwrap(), prose_md);

    let unclosed_fence_md = "# Notes\n~~~sh\necho hi\n";
    fs::write(prose_dir.join("CLAUDE.md"), unclosed_fence_md).unwrap();
    assert!(install_claude_global_with(Some(&prose_dir), None, Some("chaosfold")).is_err());
    assert_eq!(fs::read_to_string(prose_dir.join("CLAUDE.md")).unwrap(), unclosed_fence_md);

    // 4. codex_toml.rs: quoted `#` table headers AND multiline strings containing `[mcp_servers.chaosfold]` / `[features]` survive install & uninstall
    let codex_hash = tmp.path().join("codex-hash-header");
    fs::create_dir_all(&codex_hash).unwrap();
    let hash_toml = "\
model = \"gpt-5\"
developer_instructions = \"\"\"
Example snippet:
[mcp_servers.chaosfold]
command = \"example\"
[features]
hooks = false
\"\"\"

[mcp_servers.chaosfold]
command = \"chaosfold\"
args = [\"mcp\"]

[projects.\"/work/C#-lab\"]
trust_level = \"trusted\"
";
    fs::write(codex_hash.join("config.toml"), hash_toml).unwrap();
    install_codex_global_with(Some(&codex_hash), None, Some("/opt/homebrew/bin/chaosfold"))
        .unwrap();
    let after_toml: toml::Value =
        toml::from_str(&fs::read_to_string(codex_hash.join("config.toml")).unwrap()).unwrap();
    assert!(after_toml.get("mcp_servers").is_none());
    assert_eq!(
        after_toml["projects"]["/work/C#-lab"]["trust_level"].as_str(),
        Some("trusted"),
        "table with `#` inside quoted key must survive legacy MCP cleanup"
    );
    assert!(after_toml["developer_instructions"]
        .as_str()
        .unwrap()
        .contains("[mcp_servers.chaosfold]"));
    assert!(after_toml["developer_instructions"]
        .as_str()
        .unwrap()
        .contains("hooks = false"));
    assert_eq!(after_toml["features"]["hooks"].as_bool(), Some(true));
    uninstall_codex_global(Some(&codex_hash)).unwrap();
    let after_uninst_toml: toml::Value =
        toml::from_str(&fs::read_to_string(codex_hash.join("config.toml")).unwrap()).unwrap();
    assert_eq!(after_uninst_toml["model"].as_str(), Some("gpt-5"));
    assert!(after_uninst_toml["developer_instructions"]
        .as_str()
        .unwrap()
        .contains("[mcp_servers.chaosfold]"));

    // 5. dispatch_install.rs: reject global-only --cursor-ssh-probe with --out-dir AND reject removed project-local flags (exit code 2)
    let cf_home = tmp.path().join("cf-home-probe-reject");
    let out_dir = tmp.path().join("out-dir-probe-reject");
    fs::create_dir_all(&out_dir).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_chaosfold"))
        .args([
            "--home",
            cf_home.to_str().unwrap(),
            "install",
            "--cursor",
            "--out-dir",
            out_dir.to_str().unwrap(),
            "--cursor-ssh-probe=true",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success(), "--cursor-ssh-probe + --out-dir must fail");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("--cursor-ssh-probe") && stderr.contains("--out-dir"), "stderr: {stderr}");
    assert!(
        !cf_home.join("config.toml").exists(),
        "rejected flags must not mutate global config.toml"
    );

    let neg_home = tmp.path().join("removed-flags-user-home");
    let neg_cwd = tmp.path().join("removed-flags-cwd");
    fs::create_dir_all(&neg_home).unwrap();
    fs::create_dir_all(&neg_cwd).unwrap();
    for removed_args in [
        vec!["install", "--project", "."],
        vec!["install", "--write-agents-md"],
        vec!["uninstall", "--project", "."],
    ] {
        let res = Command::new(env!("CARGO_BIN_EXE_chaosfold"))
            .args(["--home", cf_home.to_str().unwrap()])
            .args(&removed_args)
            .current_dir(&neg_cwd)
            .env("HOME", &neg_home)
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("CODEX_HOME")
            .env_remove("CURSOR_CONFIG_DIR")
            .output()
            .unwrap();
        assert_eq!(
            res.status.code(),
            Some(2),
            "removed CLI invocation {:?} must fail clap parsing with exit code 2 (stderr: {})",
            removed_args,
            String::from_utf8_lossy(&res.stderr)
        );
    }

    // 6. Codex TOML 1.0 4/5-quote multiline closers, quoted keys, and full-AST preservation
    let codex_ml = tmp.path().join("codex-multiline-quotes");
    fs::create_dir_all(&codex_ml).unwrap();
    let ml_toml = r####"model = "o3"
examples = ["""say "hi"""", """trailing """""] # comment with " and """

[mcp_servers."chaosfold"]
command = "chaosfold"
args = ["""say "hi"""", """arg"""]

[projects."/repo"]
trust_level = "trusted"

[features]
"hooks" = false
other_flag = true
"####;
    fs::write(codex_ml.join("config.toml"), ml_toml).unwrap();
    install_codex_global_with(Some(&codex_ml), None, Some("/opt/homebrew/bin/chaosfold")).unwrap();
    let after_ml: toml::Value =
        toml::from_str(&fs::read_to_string(codex_ml.join("config.toml")).unwrap()).unwrap();
    assert!(after_ml.get("mcp_servers").is_none());
    assert_eq!(after_ml["model"].as_str(), Some("o3"));
    assert_eq!(after_ml["projects"]["/repo"]["trust_level"].as_str(), Some("trusted"));
    assert_eq!(after_ml["features"]["hooks"].as_bool(), Some(true));
    assert_eq!(after_ml["features"]["other_flag"].as_bool(), Some(true));
    uninstall_codex_global(Some(&codex_ml)).unwrap();
    let after_ml_uninst: toml::Value =
        toml::from_str(&fs::read_to_string(codex_ml.join("config.toml")).unwrap()).unwrap();
    assert_eq!(after_ml_uninst["projects"]["/repo"]["trust_level"].as_str(), Some("trusted"));
    assert_eq!(after_ml_uninst["features"]["other_flag"].as_bool(), Some(true));

    // Single-key `[features]\nhooks = false` (and quoted `"hooks" = false`) + nested array lines
    // must survive install -> uninstall cleanly without tripping empty-table AST preservation.
    for single_key_toml in [
        "model = \"o3\"\nmatrix = [\n[\"a\", \"b\"],\n]\n\n[features]\nhooks = false\n",
        "[features]\n\"hooks\" = false\n",
    ] {
        let codex_sk = tmp.path().join(format!(
            "codex-single-key-{}",
            single_key_toml.len()
        ));
        fs::create_dir_all(&codex_sk).unwrap();
        fs::write(codex_sk.join("config.toml"), single_key_toml).unwrap();
        install_codex_global_with(Some(&codex_sk), None, Some("/opt/homebrew/bin/chaosfold"))
            .unwrap();
        let installed_sk: toml::Value =
            toml::from_str(&fs::read_to_string(codex_sk.join("config.toml")).unwrap()).unwrap();
        assert_eq!(installed_sk["features"]["hooks"].as_bool(), Some(true));
        uninstall_codex_global(Some(&codex_sk)).unwrap();
    }

    // 7. file_ops.rs: CommonMark nested list/blockquote/tab fences must NOT invert fence parity
    let list_fence_dir = tmp.path().join("list-fences");
    fs::create_dir_all(&list_fence_dir).unwrap();
    let list_fence_md = format!(
        "- > note\n\n    ~~~sh\n    echo one\n  ~~~\n\n1. Outer\n   - Nested\n\n   ```sh\n   echo outer\n    ```\n\n10. > ~~~sh\n    > echo deep\n    > ~~~\n\n>\t~~~md\n> echo tab-bq\n> ~~~\n\n-\t~~~sh\n\techo tab-list\n\t~~~\n\n- list item\n>\n\n    ~~~sh\n    echo indented-code-not-a-fence\n\n~~~\n<!-- {0}:start -->\nKeep this example\n<!-- {0}:end -->\n~~~\n\n- ~~~sh\n  echo two\n  ~~~\n",
        PLUGIN_NAME
    );
    fs::write(list_fence_dir.join("CLAUDE.md"), &list_fence_md).unwrap();
    install_claude_global_with(Some(&list_fence_dir), None, Some("chaosfold")).unwrap();
    // Reinstall must also be idempotent and preserve the fenced example!
    install_claude_global_with(Some(&list_fence_dir), None, Some("chaosfold")).unwrap();
    let after_list_inst = fs::read_to_string(list_fence_dir.join("CLAUDE.md")).unwrap();
    assert!(
        after_list_inst.contains("Keep this example"),
        "example markers inside fenced block surrounded by nested container fences must survive install"
    );
    uninstall_claude_global(Some(&list_fence_dir)).unwrap();
    assert_eq!(
        fs::read_to_string(list_fence_dir.join("CLAUDE.md")).unwrap(),
        list_fence_md,
        "uninstall must restore original container-fenced document byte-for-byte"
    );

    // 8. hooks_json.rs: fail closed on non-object `hooks` or non-array event; preserve unrelated empty event arrays
    let bad_hooks_dir = tmp.path().join("bad-hooks-shape");
    fs::create_dir_all(&bad_hooks_dir).unwrap();
    let non_obj = "{\"hooks\": \"custom-string\"}";
    fs::write(bad_hooks_dir.join("settings.json"), non_obj).unwrap();
    assert!(install_claude_global_with(Some(&bad_hooks_dir), None, Some("chaosfold")).is_err());
    assert_eq!(fs::read_to_string(bad_hooks_dir.join("settings.json")).unwrap(), non_obj);

    let non_arr = "{\"hooks\": {\"Stop\": {\"not\": \"an-array\"}}}";
    fs::write(bad_hooks_dir.join("settings.json"), non_arr).unwrap();
    assert!(install_claude_global_with(Some(&bad_hooks_dir), None, Some("chaosfold")).is_err());
    assert_eq!(fs::read_to_string(bad_hooks_dir.join("settings.json")).unwrap(), non_arr);

    let keep_empty = serde_json::json!({
        "hooks": {
            "CustomEmptyEvent": [],
            "Stop": [{"hooks": [{"type": "command", "command": "chaosfold hook claude stop"}]}]
        }
    });
    fs::write(
        bad_hooks_dir.join("settings.json"),
        serde_json::to_string_pretty(&keep_empty).unwrap(),
    )
    .unwrap();
    uninstall_claude_global(Some(&bad_hooks_dir)).unwrap();
    let after_empty: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(bad_hooks_dir.join("settings.json")).unwrap())
            .unwrap();
    assert_eq!(after_empty["hooks"]["CustomEmptyEvent"], serde_json::json!([]));
    assert!(after_empty["hooks"].get("Stop").is_none());
}
