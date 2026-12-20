use anyhow::Result;
use kernel_core::branding::{APP_NAME, CLI_BIN, CLI_INSTRUCTIONS, DREAM_SKILL_NAME, PLUGIN_NAME};
use kernel_core::scope::resolve_project_scope;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::fs;
use std::path::{Path, PathBuf};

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

fn global_cli_command_path(explicit_bin: Option<&str>) -> String {
    let home = default_user_home();
    resolve_cli_command_path_for(
        InstallBinMode::Global,
        std::env::current_exe(),
        explicit_bin,
        Some(&home),
    )
}

fn project_cli_command_path(explicit_bin: Option<&str>) -> String {
    resolve_cli_command_path_for(
        InstallBinMode::Project,
        std::env::current_exe(),
        explicit_bin,
        None,
    )
}

fn default_user_home() -> PathBuf {
    std::env::var("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."))
}

fn default_claude_home() -> PathBuf {
    std::env::var("CLAUDE_CONFIG_DIR")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| default_user_home().join(".claude"))
}

fn default_codex_home() -> PathBuf {
    std::env::var("CODEX_HOME")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| default_user_home().join(".codex"))
}

fn default_cursor_home() -> PathBuf {
    std::env::var("CURSOR_CONFIG_DIR")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| default_user_home().join(".cursor"))
}

fn write_if_changed(path: &Path, content: impl AsRef<[u8]>) -> Result<()> {
    let bytes = content.as_ref();
    if fs::read(path).ok().as_deref() == Some(bytes) {
        return Ok(());
    }
    let parent = path.parent().unwrap_or(Path::new("."));
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let tmp = parent.join(format!(".{}.tmp.{}", file_name, ulid::Ulid::new()));
    let existing_perms = fs::metadata(path)
        .ok()
        .filter(|m| m.is_file())
        .map(|m| m.permissions());
    fs::write(&tmp, bytes)?;
    if let Some(perms) = existing_perms {
        let _ = fs::set_permissions(&tmp, perms);
    }
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(err.into());
    }
    Ok(())
}

fn write_pretty_json(path: &Path, value: &Value) -> Result<()> {
    let text = serde_json::to_string_pretty(value)?;
    write_if_changed(path, text)
}

fn read_json_object_strict(path: &Path) -> Result<Map<String, Value>> {
    if !path.exists() {
        return Ok(Map::new());
    }
    let raw = fs::read_to_string(path)?;
    if raw.trim().is_empty() {
        return Ok(Map::new());
    }
    let val: Value = serde_json::from_str(&raw).map_err(|e| {
        anyhow::anyhow!(
            "refusing to modify malformed JSON at {}: {}",
            path.display(),
            e
        )
    })?;
    val.as_object()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("expected top-level JSON object at {}", path.display()))
}

fn shell_quote_arg(s: &str) -> String {
    if !s.is_empty()
        && s.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-' | b':' | b'@')
        })
    {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

fn hook_command(bin: &str, host: &str, event: &str, scope_id: Option<&str>) -> String {
    let quoted_bin = shell_quote_arg(bin.trim());
    match scope_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(scope) => format!(
            "{} hook {} {} --scope {}",
            quoted_bin,
            host,
            event,
            shell_quote_arg(scope)
        ),
        None => format!("{} hook {} {}", quoted_bin, host, event),
    }
}

fn marked_instructions_block() -> (String, String, String) {
    let start_m = format!("<!-- {}:start -->", PLUGIN_NAME);
    let end_m = format!("<!-- {}:end -->", PLUGIN_NAME);
    let block = format!(
        "{0}\n## {1}\n{2}\n{3}\n",
        start_m, APP_NAME, CLI_INSTRUCTIONS, end_m
    );
    (start_m, end_m, block)
}

fn claude_hooks_map(bin: &str, scope_id: Option<&str>) -> Vec<(&'static str, Value)> {
    vec![
        (
            "SessionStart",
            json!({
                "hooks": [{ "type": "command", "command": hook_command(bin, "claude", "session-start", scope_id), "timeout": 10 }]
            }),
        ),
        (
            "UserPromptSubmit",
            json!({
                "hooks": [{ "type": "command", "command": hook_command(bin, "claude", "user-prompt-submit", scope_id), "timeout": 5 }]
            }),
        ),
        (
            "PostToolUse",
            json!({
                "matcher": "Edit|MultiEdit|Write|NotebookEdit|Read|Bash",
                "hooks": [{ "type": "command", "command": hook_command(bin, "claude", "post-tool-use", scope_id), "timeout": 5 }]
            }),
        ),
        (
            "Stop",
            json!({
                "hooks": [{ "type": "command", "command": hook_command(bin, "claude", "stop", scope_id), "timeout": 10 }]
            }),
        ),
    ]
}

fn codex_hooks_map(bin: &str, scope_id: Option<&str>) -> Vec<(&'static str, Value)> {
    vec![
        (
            "SessionStart",
            json!({
                "hooks": [{ "type": "command", "command": hook_command(bin, "codex", "session-start", scope_id), "timeout": 10 }]
            }),
        ),
        (
            "UserPromptSubmit",
            json!({
                "hooks": [{ "type": "command", "command": hook_command(bin, "codex", "user-prompt-submit", scope_id), "timeout": 5 }]
            }),
        ),
        (
            "PostToolUse",
            json!({
                "matcher": "Bash|shell|apply_patch|exec_command",
                "hooks": [{ "type": "command", "command": hook_command(bin, "codex", "post-tool-use", scope_id), "timeout": 5 }]
            }),
        ),
        (
            "Stop",
            json!({
                "hooks": [{ "type": "command", "command": hook_command(bin, "codex", "stop", scope_id), "timeout": 10 }]
            }),
        ),
    ]
}

fn cursor_hooks_map(bin: &str, scope_id: Option<&str>) -> Vec<(&'static str, Value)> {
    vec![
        (
            "sessionStart",
            json!({
                "command": hook_command(bin, "cursor", "session-start", scope_id),
                "timeout": 10
            }),
        ),
        (
            "postToolUse",
            json!({
                "command": hook_command(bin, "cursor", "post-tool-use", scope_id),
                "matcher": "Write|StrReplace|Edit|ApplyPatch|Read|ReadFile|Shell",
                "timeout": 5
            }),
        ),
        (
            "stop",
            json!({
                "command": hook_command(bin, "cursor", "stop", scope_id),
                "timeout": 10
            }),
        ),
    ]
}

fn build_hooks_json_value(events: Vec<(&'static str, Value)>) -> Value {
    let mut map = Map::new();
    for (ev, entry) in events {
        map.insert(ev.to_string(), Value::Array(vec![entry]));
    }
    json!({ "hooks": Value::Object(map) })
}

fn strip_managed_hooks_from_array(arr: &mut Vec<Value>, host: &str) -> bool {
    let sig = format!(" hook {} ", host);
    let mut changed = false;
    let mut kept = Vec::with_capacity(arr.len());
    for mut entry in arr.drain(..) {
        if entry
            .get("command")
            .and_then(|c| c.as_str())
            .is_some_and(|cmd| cmd.contains(&sig))
        {
            changed = true;
            continue;
        }
        if let Some(nested) = entry.get_mut("hooks").and_then(|h| h.as_array_mut()) {
            let before = nested.len();
            nested.retain(|item| {
                !item
                    .get("command")
                    .and_then(|c| c.as_str())
                    .is_some_and(|cmd| cmd.contains(&sig))
            });
            if nested.len() != before {
                changed = true;
                if nested.is_empty() {
                    continue;
                }
            }
        }
        kept.push(entry);
    }
    *arr = kept;
    changed
}

/// Non-destructively merge Chaosfold hooks into `.claude/settings.local.json`, `.codex/hooks.json`,
/// or `.cursor/hooks.json`, preserving all non-hook keys and all third-party hook entries.
fn merge_hooks_json(
    path: &Path,
    host: &str,
    desired_events: Vec<(&'static str, Value)>,
) -> Result<()> {
    let mut root = read_json_object_strict(path)?;
    if host == "cursor" {
        root.entry("version".to_string()).or_insert_with(|| json!(1));
    }
    let hooks_val = root
        .entry("hooks".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !hooks_val.is_object() {
        *hooks_val = Value::Object(Map::new());
    }
    let hooks_obj = hooks_val.as_object_mut().expect("hooks object");
    for (event_name, entry) in desired_events {
        let list = hooks_obj
            .entry(event_name.to_string())
            .or_insert_with(|| Value::Array(Vec::new()));
        if !list.is_array() {
            *list = Value::Array(Vec::new());
        }
        let arr = list.as_array_mut().expect("event hooks array");
        let _ = strip_managed_hooks_from_array(arr, host);
        arr.push(entry);
    }
    write_pretty_json(path, &Value::Object(root))
}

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
    fs::create_dir_all(plugin_dir.join("skills").join(PLUGIN_NAME))?;
    fs::create_dir_all(plugin_dir.join("skills").join(DREAM_SKILL_NAME))?;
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
    let cli_skill = render_cli_skill();
    write_if_changed(&plugin_dir.join("skills").join(PLUGIN_NAME).join("SKILL.md"), cli_skill)?;
    let dream_skill = render_cli_dream_skill();
    write_if_changed(&plugin_dir.join("skills").join(DREAM_SKILL_NAME).join("SKILL.md"), dream_skill)?;

    Ok(GlobalAntigravityInstallOutcome {
        plugin_dir,
        bin,
        notice: ANTIGRAVITY_INSTALL_NOTICE.to_string(),
    })
}

/// Install global Claude Code configuration non-destructively under `$CLAUDE_CONFIG_DIR` / `~/.claude/`
/// (`settings.json`, `CLAUDE.md`, and `skills/{chaosfold,chaosfold-dream}/SKILL.md`).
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
    let skill_dir = claude_dir.join("skills").join(PLUGIN_NAME);
    let dream_skill_dir = claude_dir.join("skills").join(DREAM_SKILL_NAME);
    fs::create_dir_all(&skill_dir)?;
    fs::create_dir_all(&dream_skill_dir)?;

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

    let skill_path = skill_dir.join("SKILL.md");
    write_if_changed(&skill_path, render_cli_skill())?;
    written.push(skill_path);

    let dream_skill_path = dream_skill_dir.join("SKILL.md");
    write_if_changed(&dream_skill_path, render_cli_dream_skill())?;
    written.push(dream_skill_path);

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

    write_if_changed(&target_root.join("config.toml.snippet"), "[features]\nhooks = true\n")?;
    let codex_hooks = build_hooks_json_value(codex_hooks_map(&bin, scope_id));
    write_pretty_json(&target_root.join("hooks.json"), &codex_hooks)?;
    let agents_snip = format!(
        "<!-- {0}:start -->\n## {1}\n{2}\n<!-- {0}:end -->\n",
        PLUGIN_NAME, APP_NAME, CLI_INSTRUCTIONS
    );
    write_if_changed(&target_root.join("AGENTS.md.snippet"), agents_snip)?;
    let skill_dir = target_root.join("skills").join(PLUGIN_NAME);
    fs::create_dir_all(&skill_dir)?;
    write_if_changed(&skill_dir.join("SKILL.md"), render_cli_skill())?;
    let dream_skill_dir = target_root.join("skills").join(DREAM_SKILL_NAME);
    fs::create_dir_all(&dream_skill_dir)?;
    write_if_changed(&dream_skill_dir.join("SKILL.md"), render_cli_dream_skill())?;
    Ok(target_root.to_path_buf())
}

/// Install global Codex configuration non-destructively under `$CODEX_HOME` / `~/.codex/`
/// (`config.toml`, `hooks.json`, `AGENTS.md`, and `skills/{chaosfold,chaosfold-dream}/SKILL.md`).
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
    let skill_dir = codex_dir.join("skills").join(PLUGIN_NAME);
    let dream_skill_dir = codex_dir.join("skills").join(DREAM_SKILL_NAME);
    fs::create_dir_all(&skill_dir)?;
    fs::create_dir_all(&dream_skill_dir)?;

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

    let skill_path = skill_dir.join("SKILL.md");
    write_if_changed(&skill_path, render_cli_skill())?;
    written.push(skill_path);

    let dream_skill_path = dream_skill_dir.join("SKILL.md");
    write_if_changed(&dream_skill_path, render_cli_dream_skill())?;
    written.push(dream_skill_path);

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
    let skill_dir = cursor_dir.join("skills").join(PLUGIN_NAME);
    let dream_skill_dir = cursor_dir.join("skills").join(DREAM_SKILL_NAME);
    fs::create_dir_all(&rules_dir)?;
    fs::create_dir_all(&skill_dir)?;
    fs::create_dir_all(&dream_skill_dir)?;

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

    let skill_path = skill_dir.join("SKILL.md");
    write_if_changed(&skill_path, render_cli_skill())?;
    written.push(skill_path);

    let dream_skill_path = dream_skill_dir.join("SKILL.md");
    write_if_changed(&dream_skill_path, render_cli_dream_skill())?;
    written.push(dream_skill_path);

    Ok(written)
}

/// Install global Cursor configuration non-destructively under `$CURSOR_CONFIG_DIR` / `~/.cursor/`
/// (`hooks.json`, `rules/chaosfold.mdc`, and `skills/{chaosfold,chaosfold-dream}/SKILL.md`).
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

fn toml_section_header(trimmed: &str) -> Option<&str> {
    let head = trimmed.split('#').next().unwrap_or("").trim();
    if head.starts_with('[') && head.ends_with(']') {
        Some(head)
    } else {
        None
    }
}

fn parse_features_hooks_value(trimmed: &str) -> Option<&str> {
    let (k, rhs) = trimmed.split_once('=')?;
    if k.trim() == "hooks" {
        Some(rhs.split('#').next().unwrap_or("").trim())
    } else {
        None
    }
}

fn is_legacy_codex_mcp_header(header: &str) -> bool {
    let exact = format!("[mcp_servers.{}]", PLUGIN_NAME);
    let prefix = format!("[mcp_servers.{}.", PLUGIN_NAME);
    header == exact || header.starts_with(&prefix)
}

fn has_valid_codex_markers(text: &str, start_marker: &str, end_marker: &str) -> bool {
    let mut saw_start = false;
    for line in text.lines() {
        let t = line.trim();
        if t == start_marker {
            saw_start = true;
        } else if t == end_marker && saw_start {
            return true;
        }
    }
    false
}

fn parse_codex_config_toml(path: &Path, raw: &str) -> Result<Option<toml::Value>> {
    if raw.trim().is_empty() {
        return Ok(None);
    }
    let val = toml::from_str::<toml::Value>(raw).map_err(|e| {
        anyhow::anyhow!(
            "refusing to modify malformed TOML at {}: {}",
            path.display(),
            e
        )
    })?;
    Ok(Some(val))
}

/// Surgically remove Chaosfold-owned entries from Codex `config.toml` WITHOUT ever deleting
/// user-owned or Codex Desktop-managed tables (such as `[hooks.state."..."]`) even when
/// Codex's `toml_edit` appended them between legacy `# chaosfold:start` and `# chaosfold:end`
/// comment markers.
fn clean_codex_config_toml(existing: &str, remove_hooks_flag: bool) -> String {
    let start_marker = format!("# {}:start", PLUGIN_NAME);
    let end_marker = format!("# {}:end", PLUGIN_NAME);
    let managed_hdr = format!("[features] # {}", PLUGIN_NAME);
    let managed_line = format!("hooks = true # {}", PLUGIN_NAME);
    let valid_markers = has_valid_codex_markers(existing, &start_marker, &end_marker);

    let mut kept: Vec<(String, bool)> = Vec::new();
    let mut modified = false;
    let mut in_legacy_mcp = false;
    let mut just_saw_start = false;
    let mut in_legacy_marked_features = false;

    for line in existing.lines() {
        let trimmed = line.trim();
        if valid_markers && trimmed == start_marker {
            just_saw_start = true;
            modified = true;
            continue;
        }
        if valid_markers && trimmed == end_marker {
            in_legacy_mcp = false;
            just_saw_start = false;
            in_legacy_marked_features = false;
            modified = true;
            continue;
        }
        if let Some(sec) = toml_section_header(trimmed) {
            in_legacy_mcp = is_legacy_codex_mcp_header(sec);
            if in_legacy_mcp {
                just_saw_start = false;
                in_legacy_marked_features = false;
                modified = true;
                continue;
            }
            let is_managed_hdr = trimmed == managed_hdr || (just_saw_start && sec == "[features]");
            in_legacy_marked_features = just_saw_start && sec == "[features]";
            just_saw_start = false;
            kept.push((line.to_string(), is_managed_hdr));
            continue;
        }
        if in_legacy_mcp {
            modified = true;
            continue;
        }
        if !trimmed.is_empty() {
            just_saw_start = false;
        }
        if remove_hooks_flag
            && (trimmed == managed_line || (in_legacy_marked_features && trimmed == "hooks = true"))
        {
            modified = true;
            continue;
        }
        kept.push((line.to_string(), false));
    }

    let mut final_lines: Vec<String> = Vec::new();
    for i in 0..kept.len() {
        let (ref line, is_managed_hdr) = kept[i];
        if is_managed_hdr {
            let mut has_body = false;
            for (next_line, _) in &kept[(i + 1)..] {
                let nt = next_line.trim();
                if toml_section_header(nt).is_some() {
                    break;
                }
                if !nt.is_empty() && !nt.starts_with('#') {
                    has_body = true;
                    break;
                }
            }
            if !has_body {
                modified = true;
                continue;
            }
        }
        final_lines.push(line.clone());
    }

    if !modified {
        return existing.to_string();
    }
    while final_lines.first().is_some_and(|l| l.trim().is_empty()) {
        final_lines.remove(0);
    }
    while final_lines.last().is_some_and(|l| l.trim().is_empty()) {
        final_lines.pop();
    }
    if final_lines.is_empty() {
        String::new()
    } else {
        format!("{}\n", final_lines.join("\n"))
    }
}

/// Safely ensure `[features]\nhooks = true` is enabled in `.codex/config.toml` without creating
/// a duplicate `[features]` table header, flipping `hooks = false` to `true`, validating TOML,
/// preserving Codex Desktop `[hooks.state.*]` trust entries, and stripping any legacy Chaosfold
/// MCP server table.
fn upsert_codex_hooks_feature(path: &Path) -> Result<()> {
    let existing_raw = if path.exists() {
        fs::read_to_string(path)?
    } else {
        String::new()
    };

    let parsed_initial = parse_codex_config_toml(path, &existing_raw)?;
    let has_legacy_mcp = parsed_initial
        .as_ref()
        .and_then(|v| v.get("mcp_servers"))
        .and_then(|m| m.get(PLUGIN_NAME))
        .is_some();

    let base_text = if has_legacy_mcp {
        clean_codex_config_toml(&existing_raw, false)
    } else {
        existing_raw
    };
    let parsed_val = parse_codex_config_toml(path, &base_text)?;
    let already_enabled = parsed_val
        .as_ref()
        .and_then(|v| v.get("features"))
        .and_then(|f| f.get("hooks"))
        .and_then(toml::Value::as_bool)
        == Some(true);
    if already_enabled {
        return write_if_changed(path, base_text);
    }

    let managed_line = format!("hooks = true # {}", PLUGIN_NAME);
    let user_has_features = base_text
        .lines()
        .any(|l| toml_section_header(l.trim()) == Some("[features]"));
    let parsed_has_features = parsed_val
        .as_ref()
        .and_then(|v| v.get("features"))
        .is_some();

    let final_text = if user_has_features {
        let mut out_lines: Vec<String> = Vec::new();
        let mut in_features = false;
        let mut saw_hooks = false;
        for line in base_text.lines() {
            let trimmed = line.trim();
            if let Some(sec) = toml_section_header(trimmed) {
                if in_features && !saw_hooks {
                    out_lines.push(managed_line.clone());
                    saw_hooks = true;
                }
                in_features = sec == "[features]";
                out_lines.push(line.to_string());
            } else if in_features {
                if parse_features_hooks_value(trimmed).is_some() {
                    saw_hooks = true;
                    out_lines.push(managed_line.clone());
                } else {
                    out_lines.push(line.to_string());
                }
            } else {
                out_lines.push(line.to_string());
            }
        }
        if in_features && !saw_hooks {
            out_lines.push(managed_line);
        }
        format!("{}\n", out_lines.join("\n"))
    } else if parsed_has_features {
        // User declared `features` via dotted keys (`features.hooks = false`) or inline table:
        // update structurally so we never emit a duplicate `[features]` table declaration.
        let mut doc = parsed_val.expect("parsed_has_features guarantees parsed_val is Some");
        let Some(features_tbl) = doc.get_mut("features").and_then(|v| v.as_table_mut()) else {
            anyhow::bail!(
                "refusing to modify non-table `features` entry in {}",
                path.display()
            );
        };
        features_tbl.insert("hooks".to_string(), toml::Value::Boolean(true));
        toml::to_string_pretty(&doc)?
    } else {
        let block = format!("[features] # {0}\nhooks = true # {0}\n", PLUGIN_NAME);
        if base_text.trim().is_empty() {
            block
        } else {
            format!("{}\n\n{}", base_text.trim_end(), block)
        }
    };
    toml::from_str::<toml::Value>(&final_text)?;
    write_if_changed(path, final_text)?;
    Ok(())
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
    let skill_dir = project_root
        .join(".agents")
        .join("skills")
        .join(PLUGIN_NAME);
    fs::create_dir_all(&codex_dir)?;
    fs::create_dir_all(&skill_dir)?;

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

    // 3. .agents/skills/{chaosfold,chaosfold-dream}/SKILL.md
    let skill_path = skill_dir.join("SKILL.md");
    write_if_changed(&skill_path, render_cli_skill())?;
    written.push(skill_path);

    let dream_skill_dir = project_root.join(".agents").join("skills").join(DREAM_SKILL_NAME);
    fs::create_dir_all(&dream_skill_dir)?;
    let dream_skill_path = dream_skill_dir.join("SKILL.md");
    write_if_changed(&dream_skill_path, render_cli_dream_skill())?;
    written.push(dream_skill_path);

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
    let skill_dir = claude_dir.join("skills").join(PLUGIN_NAME);
    fs::create_dir_all(&skill_dir)?;
    let mut written = Vec::new();

    let settings_path = claude_dir.join("settings.local.json");
    let desired_hooks = claude_hooks_map(&bin, Some(&resolved.scope_id));
    merge_hooks_json(&settings_path, "claude", desired_hooks)?;
    written.push(settings_path);

    let skill_path = skill_dir.join("SKILL.md");
    write_if_changed(&skill_path, render_cli_skill())?;
    written.push(skill_path);

    let dream_skill_dir = claude_dir.join("skills").join(DREAM_SKILL_NAME);
    fs::create_dir_all(&dream_skill_dir)?;
    let dream_skill_path = dream_skill_dir.join("SKILL.md");
    write_if_changed(&dream_skill_path, render_cli_dream_skill())?;
    written.push(dream_skill_path);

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

/// Cleanly remove only Chaosfold's entries from a project's Claude Code files.
pub fn uninstall_claude_project(project_root: &Path) -> Result<ProjectUninstallOutcome> {
    let mut out = ProjectUninstallOutcome::default();

    // Clean up any legacy `.mcp.json` Chaosfold entry if present
    let mcp_path = project_root.join(".mcp.json");
    if mcp_path.is_file() {
        let mut root = read_json_object_strict(&mcp_path)?;
        let mut changed = false;
        if let Some(servers) = root.get_mut("mcpServers").and_then(|v| v.as_object_mut()) {
            if servers.remove(PLUGIN_NAME).is_some() {
                changed = true;
            }
            if servers.is_empty() {
                root.remove("mcpServers");
            }
        }
        if changed {
            if root.is_empty() {
                fs::remove_file(&mcp_path)?;
                out.removed.push(mcp_path);
            } else {
                write_pretty_json(&mcp_path, &Value::Object(root))?;
                out.updated.push(mcp_path);
            }
        }
    }

    let settings_path = project_root.join(".claude/settings.local.json");
    remove_managed_hooks_from_json(&settings_path, "claude", &mut out)?;
    let (start_m, end_m, _) = marked_instructions_block();
    remove_marked_block_from_file(&project_root.join("CLAUDE.md"), &start_m, &end_m, &mut out)?;

    for rel in [
        format!(".claude/skills/{}", PLUGIN_NAME),
        format!(".claude/skills/{}", DREAM_SKILL_NAME),
    ] {
        let dir = project_root.join(rel);
        if dir.exists() {
            fs::remove_dir_all(&dir)?;
            out.removed.push(dir);
        }
    }

    Ok(out)
}

fn remove_codex_hooks_feature(
    path: &Path,
    hooks_still_exist: bool,
    out: &mut ProjectUninstallOutcome,
) -> Result<()> {
    if !path.is_file() {
        return Ok(());
    }
    let existing = fs::read_to_string(path)?;
    let next = clean_codex_config_toml(&existing, !hooks_still_exist);
    if next != existing {
        if next.trim().is_empty() {
            fs::remove_file(path)?;
            out.removed.push(path.to_path_buf());
        } else {
            write_if_changed(path, next)?;
            out.updated.push(path.to_path_buf());
        }
    }
    Ok(())
}

fn uninstall_codex_paths(
    cfg_path: &Path,
    hooks_path: &Path,
    agents_path: &Path,
    skill_dirs: &[PathBuf],
) -> Result<ProjectUninstallOutcome> {
    let mut out = ProjectUninstallOutcome::default();

    remove_managed_hooks_from_json(hooks_path, "codex", &mut out)?;
    remove_codex_hooks_feature(cfg_path, hooks_path.is_file(), &mut out)?;
    let start_m = format!("<!-- {}:start -->", PLUGIN_NAME);
    let end_m = format!("<!-- {}:end -->", PLUGIN_NAME);
    remove_marked_block_from_file(agents_path, &start_m, &end_m, &mut out)?;

    for dir in skill_dirs {
        if dir.exists() {
            fs::remove_dir_all(dir)?;
            out.removed.push(dir.clone());
        }
    }

    Ok(out)
}

/// Cleanly remove only Chaosfold's entries from a project's Codex files.
pub fn uninstall_codex_project(project_root: &Path) -> Result<ProjectUninstallOutcome> {
    uninstall_codex_paths(
        &project_root.join(".codex/config.toml"),
        &project_root.join(".codex/hooks.json"),
        &project_root.join("AGENTS.md"),
        &[
            project_root.join(".agents/skills").join(PLUGIN_NAME),
            project_root.join(".agents/skills").join(DREAM_SKILL_NAME),
        ],
    )
}

/// Cleanly remove only Chaosfold's entries from global Codex files (`$CODEX_HOME` / `~/.codex/`).
pub fn uninstall_codex_global(codex_home: Option<&Path>) -> Result<ProjectUninstallOutcome> {
    let codex_dir = match codex_home {
        Some(p) => p.to_path_buf(),
        None => default_codex_home(),
    };
    uninstall_codex_paths(
        &codex_dir.join("config.toml"),
        &codex_dir.join("hooks.json"),
        &codex_dir.join("AGENTS.md"),
        &[
            codex_dir.join("skills").join(PLUGIN_NAME),
            codex_dir.join("skills").join(DREAM_SKILL_NAME),
        ],
    )
}

fn uninstall_dir_if_exists(dir: PathBuf) -> Result<ProjectUninstallOutcome> {
    let mut out = ProjectUninstallOutcome::default();
    if dir.exists() {
        fs::remove_dir_all(&dir)?;
        out.removed.push(dir);
    }
    Ok(out)
}

/// Cleanly remove Chaosfold's project-local Antigravity plugin directory.
pub fn uninstall_antigravity_project(project_root: &Path) -> Result<ProjectUninstallOutcome> {
    uninstall_dir_if_exists(project_root.join(".agents/plugins").join(PLUGIN_NAME))
}

/// Cleanly remove Chaosfold's global Antigravity plugin directory (`~/.gemini/config/plugins/chaosfold`).
pub fn uninstall_antigravity_global(target_root: Option<&Path>) -> Result<ProjectUninstallOutcome> {
    let dir = match target_root {
        Some(p) => p.to_path_buf(),
        None => default_user_home()
            .join(".gemini/config/plugins")
            .join(PLUGIN_NAME),
    };
    uninstall_dir_if_exists(dir)
}

/// Cleanly remove only Chaosfold's entries from global Claude Code files (`$CLAUDE_CONFIG_DIR` / `~/.claude/`),
/// plus any legacy `~/.claude/plugins/chaosfold` bundle directory.
pub fn uninstall_claude_global(claude_home: Option<&Path>) -> Result<ProjectUninstallOutcome> {
    let claude_dir = match claude_home {
        Some(p) => p.to_path_buf(),
        None => default_claude_home(),
    };
    let mut out = ProjectUninstallOutcome::default();
    remove_managed_hooks_from_json(&claude_dir.join("settings.json"), "claude", &mut out)?;
    let (start_m, end_m, _) = marked_instructions_block();
    remove_marked_block_from_file(&claude_dir.join("CLAUDE.md"), &start_m, &end_m, &mut out)?;
    for dir in [
        claude_dir.join("skills").join(PLUGIN_NAME),
        claude_dir.join("skills").join(DREAM_SKILL_NAME),
        claude_dir.join("plugins").join(PLUGIN_NAME),
    ] {
        if dir.exists() {
            fs::remove_dir_all(&dir)?;
            out.removed.push(dir);
        }
    }
    Ok(out)
}

fn uninstall_cursor_dir(cursor_dir: &Path) -> Result<ProjectUninstallOutcome> {
    let mut out = ProjectUninstallOutcome::default();
    remove_managed_hooks_from_json(&cursor_dir.join("hooks.json"), "cursor", &mut out)?;
    let rule_path = cursor_dir.join("rules").join(format!("{}.mdc", PLUGIN_NAME));
    if rule_path.is_file() {
        fs::remove_file(&rule_path)?;
        out.removed.push(rule_path);
    }
    for dir in [
        cursor_dir.join("skills").join(PLUGIN_NAME),
        cursor_dir.join("skills").join(DREAM_SKILL_NAME),
    ] {
        if dir.exists() {
            fs::remove_dir_all(&dir)?;
            out.removed.push(dir);
        }
    }
    Ok(out)
}

/// Cleanly remove only Chaosfold's entries from a project's `.cursor/` files.
pub fn uninstall_cursor_project(project_root: &Path) -> Result<ProjectUninstallOutcome> {
    uninstall_cursor_dir(&project_root.join(".cursor"))
}

/// Cleanly remove only Chaosfold's entries from global Cursor files (`$CURSOR_CONFIG_DIR` / `~/.cursor/`).
pub fn uninstall_cursor_global(cursor_home: Option<&Path>) -> Result<ProjectUninstallOutcome> {
    let cursor_dir = match cursor_home {
        Some(p) => p.to_path_buf(),
        None => default_cursor_home(),
    };
    uninstall_cursor_dir(&cursor_dir)
}

fn remove_managed_hooks_from_json(
    path: &Path,
    host: &str,
    out: &mut ProjectUninstallOutcome,
) -> Result<()> {
    if !path.is_file() {
        return Ok(());
    }
    let mut root = read_json_object_strict(path)?;
    let mut changed = false;
    if let Some(hooks_obj) = root.get_mut("hooks").and_then(|v| v.as_object_mut()) {
        let keys: Vec<String> = hooks_obj.keys().cloned().collect();
        for k in keys {
            if let Some(arr) = hooks_obj.get_mut(&k).and_then(|v| v.as_array_mut()) {
                if strip_managed_hooks_from_array(arr, host) {
                    changed = true;
                }
                if arr.is_empty() {
                    hooks_obj.remove(&k);
                }
            }
        }
        if hooks_obj.is_empty() {
            root.remove("hooks");
        }
    }
    if changed {
        if host == "cursor" && root.len() == 1 && root.contains_key("version") {
            root.remove("version");
        }
        if root.is_empty() {
            fs::remove_file(path)?;
            out.removed.push(path.to_path_buf());
        } else {
            write_pretty_json(path, &Value::Object(root))?;
            out.updated.push(path.to_path_buf());
        }
    }
    Ok(())
}

fn strip_marked_block(existing: &str, start_marker: &str, end_marker: &str) -> String {
    if let (Some(s), Some(e)) = (existing.find(start_marker), existing.find(end_marker)) {
        if s <= e {
            let after = e + end_marker.len();
            let prefix = existing[..s].trim_end();
            let suffix = existing[after..].trim_start();
            return match (prefix.is_empty(), suffix.is_empty()) {
                (true, true) => String::new(),
                (false, true) => format!("{}\n", prefix),
                (true, false) => format!("{}\n", suffix.trim_end()),
                (false, false) => format!("{}\n\n{}\n", prefix, suffix.trim_end()),
            };
        }
    }
    existing.to_string()
}

fn remove_marked_block_from_file(
    path: &Path,
    start_marker: &str,
    end_marker: &str,
    out: &mut ProjectUninstallOutcome,
) -> Result<()> {
    if !path.is_file() {
        return Ok(());
    }
    let existing = fs::read_to_string(path)?;
    let stripped = strip_marked_block(&existing, start_marker, end_marker);
    if stripped != existing {
        if stripped.trim().is_empty() {
            fs::remove_file(path)?;
            out.removed.push(path.to_path_buf());
        } else {
            write_if_changed(path, stripped)?;
            out.updated.push(path.to_path_buf());
        }
    }
    Ok(())
}

fn upsert_marked_file(path: &Path, start_marker: &str, end_marker: &str, block: &str) -> Result<()> {
    if path.exists() {
        let existing = fs::read_to_string(path)?;
        if let (Some(s), Some(e)) = (existing.find(start_marker), existing.find(end_marker)) {
            if s <= e {
                let after = e + end_marker.len();
                let mut next = String::new();
                next.push_str(&existing[..s]);
                next.push_str(block.trim_end());
                next.push_str(&existing[after..]);
                return write_if_changed(path, next);
            }
        }
        let sep = if existing.ends_with('\n') || existing.is_empty() { "\n" } else { "\n\n" };
        write_if_changed(path, format!("{}{}{}", existing, sep, block))?;
    } else {
        write_if_changed(path, block)?;
    }
    Ok(())
}

fn render_cli_skill() -> String {
    format!(
        "---\nname: {0}\ndescription: Use the `chaosfold` CLI (direct local UDS execution, exact workspace cwd & --file/--json-stdin) for Graph-First memory recall, Workstreams, Todos, Timeline, Learnings, Evals, Reflections, Data Assets, and Dynamic Views.\n---\n\n# {1} CLI-First Workflow\n\n{2}\n\n## Command Quick Reference (run `chaosfold <cmd> --help` for full flags)\n\n- **Memory Graph**: `chaosfold navigate [--all] [ids...]`, `chaosfold locate --query \"...\" --scope all [--from YYYY-MM-DD --to YYYY-MM-DD]`, `chaosfold memory get <key_or_lrn_id>`, `chaosfold memory upsert <key> --title ... --parent <router_key> [--load-next <child>] [--related <peer>] [--scope-id personal --freshness conceptual] [--promote-learning <lrn_id>] --body-file -`, `chaosfold memory rebalance [--dry-run | --plan-stdin]`, `chaosfold memory orphans [--scope all]`, `chaosfold memory feedback <trace_id> <helpful|missed|stale>`\n- **Daily Episodic Log**: `chaosfold daily list [--days 14]`, `chaosfold daily get <YYYY-MM-DD|today|yesterday|last-wednesday|FROM..TO>`, `chaosfold daily note <date> --headline \"...\" [--notes-file -]`, `chaosfold daily sync-transcripts`\n- **Workstreams**: `chaosfold ws status [--slug ...]`, `chaosfold ws get <slug>`, `chaosfold ws dag [slug]`, `chaosfold ws list`, `chaosfold ws create <slug> --title \"...\" --goal \"...\" [--status active|planned] [--parent <master>] [--parent-todo <tod_id>] [--depends-on <w1,w2>] [--add-caution \"...\"]`, `chaosfold ws bind <slug>`, `chaosfold ws update [slug] [--parent <master|\"\"> --parent-todo <tod_id|\"\"> --depends-on|--add-depends-on|--remove-depends-on <slugs>] [--add-caution \"...\" --remove-caution \"...\"] [--complete-open-todos | --cancel-open-todos] --json-stdin`, `chaosfold ws add-ref <slug> <name> --file <path>`, `chaosfold ws get-ref <ref_id>`\n- **Todos, Timeline & Session**: `chaosfold todo list|get|create|update|delete [--workstream <id_or_slug>] [--priority 0..3|high|normal|low]`, `chaosfold timeline log \"summary\" [--commit-sha <sha>] [--workstream <id_or_slug> | --scope-id personal --no-workstream]`, `chaosfold session ack [--session-id <id>] [--reason \"...\"]` (pass global `--session-id <id>` from the SessionStart/Stop banner in No-Project or multi-session contexts)\n- **Learnings & Reflections**: `chaosfold learning capture \"<mistake -> fix>\" --type correction --details-file -`, `chaosfold learning list [--status inbox --type correction]`, `chaosfold learning get <id>`, `chaosfold learning archive [<id>...] [--type observation --before 30d --dl-prefix DL- --dry-run]`, `chaosfold reflect list|scan|apply|reject [--archive-sources]`\n- **Evals**: `chaosfold eval list --query ... --source-memory ...`, `chaosfold eval get <id>`, `chaosfold eval record|update`, `chaosfold eval run --case-id <id> | --source-memory-id <key> | --full-suite`\n- **Portable Skills (`skill://...`)**: `chaosfold skill save <dir> [--slug <name> --link-memory <key> --detach-host]` (author in `~/.chaosfold/cache/skills/<slug>` or scratch dir; NEVER copy/symlink domain skills into host `skills/` dirs), `chaosfold skill use <slug_or_uri> [--path-only]`, `chaosfold skill push <slug_or_uri>`, `chaosfold skill ls [--query ... --include-inactive]`, `chaosfold skill inspect <slug_or_uri> [--file <rel_path>]`, `chaosfold skill disable|enable|deprecate <slug_or_uri> [--reason \"...\" --replaced-by <uri>]`\n- **Structured Artifacts (`@ws/<name>`, `@shared/<domain>/<name>`, `data://...`)**: `chaosfold data put <@ws/<name>|@shared/<domain>/<name>> [--pk <col>...] [--role intermediate|deliverable|state] [--file <path|-> | --sql \"...\"] [--derived-from <uri>]`, `chaosfold data put-batch [--manifest <file|->] [--item <target=file>...]`, `chaosfold data ls [@ws | data://shared/...]`, `chaosfold data stat <target>`, `chaosfold data head <target> [--version vN]`, `chaosfold data diff <target[@vA]> [target@vB] [--on <cols>]`, `chaosfold data get <target[@vN]> --materialize-path`\n- **Dynamic Views (`@shared/<domain>/<name>`, `@ws/<name>`, `view://...`)**: `chaosfold view scaffold <data_uri...> [--mount ws|nav] [--category \"<Domain>/<Topic>\"] [--title \"...\"]`, `chaosfold view schema [--example]`, `chaosfold view put <@shared/<domain>/<name>|@ws/<name>> [--mount nav|ws] [--category \"<Domain>/<Topic>\"] --file <spec.json|->`, `chaosfold view classify [<target> --category \"<Domain>/<Topic>\" | --plan-stdin | --rename-from <old> --rename-to <new>]`, `chaosfold view check [target] [--file <spec.json|->]`, `chaosfold view ls [--mount nav|ws --include-inactive]`, `chaosfold view get <target>`, `chaosfold view disable|enable|deprecate <target>`\n- **External Data Assets & SQL**: `chaosfold asset tree [--include-inactive]|register [--link-memory <key> --scope <id>]|describe [--link-memory <key>]|discover|access|refresh|disable|enable|deprecate|classify|candidates|dismiss-candidate|objects`, `chaosfold query catalog|sql|materialize`\n- **Dreaming (`/chaosfold-dream`)**: `chaosfold dream status|probe|prepare|complete --json-stdin|abort|read-transcript|search-transcripts`\n",
        PLUGIN_NAME, APP_NAME, CLI_INSTRUCTIONS
    )
}

fn render_cli_dream_skill() -> String {
    format!(
        "---\nname: chaosfold-dream\ndescription: Run Chaosfold's 4-phase memory dreaming consolidation (Orient -> Gather -> Consolidate -> Prune) over undreamed cold conversations, recall misses, and inbox learnings using the host agent via `chaosfold dream` CLI (zero extra LLM key).\n---\n\n# {} Dreaming Playbook (`/chaosfold-dream`, CLI-First)\n\nUse this workflow to consolidate archived Layer 0 conversations, workstream-specific negative feedback/pitfalls, unreachable graph islands, overloaded flat buckets, missed recall traces, inbox learnings, and stale memories into structured Reflection Proposals and semantic Topic Routers using your existing host session.\n\n## 4-Phase Protocol\n\n1. **Orient & Acquire Lease**: Run `chaosfold daily sync-transcripts` (if local transcripts may have new turns) and `chaosfold dream status` (or `chaosfold dream probe` to inspect local headless runners) to check undreamed backlog. If there is work to consolidate (or the user asked to dream now), run `chaosfold dream prepare --executor <host>` to acquire a timed lease and receive a bounded `DreamPacket` (`<= 36,000` chars).\n2. **Gather Targeted Evidence**: Review `packet.gather.workstream_correction_candidates` (per-workstream `inbox_corrections` + Layer 0 `user_correction` / `self_retraction` turns + `caution_slots_full`), `high_signal_slices`, `unpersisted_sessions` (prioritizing entries with `deep_discussion: true` or high `total_chars` / `recalled_memory_keys`), `overloaded_routers` (`> 25` flat leaves needing semantic Topic Routers), `view_taxonomy` (active Dynamic Views + `uncategorized_count` + `existing_categories`), `orphan_nodes`, `missed_traces`, `inbox_learnings`, and `stale_memories`. Only drill down into specific sessions with `chaosfold dream read-transcript <session_id> --from-turn <n> --limit <n>` or `chaosfold dream search-transcripts \"<query>\"` when surrounding context is needed.\n3. **Consolidate High-Value Knowledge, Workstream Cautions & Semantic Routers**: Apply the 3-way routing rubric: (a) for active-workstream landmines in `workstream_correction_candidates`, emit `update_ws_cautions` (`target_memory_key: \"ws:<slug>\"`, `payload: {{\"workstream_slug\": \"<slug>\", \"cautions\": [...]}}`, capped at `<= 5` standalone `<= 160`-char items ordered by recency/recurrence so new or repeated user corrections sit at `cautions[0]` for collapsed UI visibility; when `5/5` slots are full, evict resolved or low-frequency items already hardened in code/Topic Routers—NEVER bury a new correction at the tail of an unrelated caution—and cite `source_learning_ids` / `source_turn_refs`); (b) for reusable domain/module pitfalls (or pitfalls on `completed` workstreams), synthesize typed proposals (`promote_learning`, `update_description`, `merge_memory`, `add_alias`, `add_edge`, `fix_stale`, `promote_scope`) under the governing Topic Router; (c) keep `<scope>.working-redlines` (`personal.working-redlines` or `<project_slug>.working-redlines`, shown statically at `SessionStart` only) strictly `<= 8` one-line bullets. For `overloaded_routers`, group coherent sibling leaves (`Depth <= 2`) via `chaosfold memory rebalance --plan-stdin`. For `view_taxonomy`, assign clean `<= 3`-level hierarchical categories to uncategorized views (`category: null`) or merge fragmented category trees via `chaosfold view classify --plan-stdin` (`{{\"items\":[{{\"target\":\"...\",\"category\":\"Domain/Topic\"}}],\"rename_category\":{{\"from\":\"...\",\"to\":\"...\"}}}}`; preserves view `updated_at` and never modifies SQL/assertions). Every proposal MUST cite provenance via `source_turn_refs` (`<session_id>#<turn_index>`), `source_learning_ids`, or `source_trace_ids`. Never dump raw chat logs into curated memories.\n4. **Prune, Commit & Auto-Apply**: Use `supersede_memory` (`payload: {{\"superseded_by\": \"<new_key>\"}}`) or `prune_memory` (`payload: {{\"status\": \"archived\"}}`) for contradicted or obsolete memories, and emit batched `archive_learning` proposals (`target_memory_key: \"inbox:archive\"`, listing all resolved/low-value/aged ids in `source_learning_ids`) to clear noise and `stale_observations_to_archive` from the Learning Inbox. Commit all proposals and advance session watermarks in one atomic call: pipe JSON to `chaosfold dream complete --run-id <run_id> --json-stdin` (`{{\"proposals\":[...],\"notes\":\"...\"}}`). Then **immediately apply** every clear, high-confidence proposal via `chaosfold reflect apply <proposal_id>` so the user does not have to click through proposals manually (leave `pending` ONLY if genuinely ambiguous). If you must cancel early, run `chaosfold dream abort --run-id <run_id>` so watermarks are preserved.\n\n## Scheduling\n- Tip: In Antigravity or Claude Code, you can run `/chaosfold-dream` on a recurring schedule (e.g. nightly via `/schedule`) without configuring any separate LLM API key.\n",
        APP_NAME
    )
}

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
