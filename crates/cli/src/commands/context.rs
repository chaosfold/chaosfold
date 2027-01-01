use crate::agent_cmds;
use anyhow::{Context, Result};
use kernel_core::branding::DEFAULT_SPACE_ID;
use kernel_core::config::resolve_home_dir;
use kernel_core::ops::ActorRef;
use kernel_core::space::ResolvedSpace;
use kernel_hooks::HookDaemonDecision;
use kernel_uds::UdsClient;
use serde_json::json;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Shared CLI execution context resolved from top-level global flags.
pub(crate) struct CliCtx {
    pub home: PathBuf,
    pub space: Option<String>,
    pub session_id: Option<String>,
}

impl CliCtx {
    pub(crate) fn new(home: Option<&Path>, space: Option<String>, session_id: Option<String>) -> Self {
        Self {
            home: resolve_home_dir(home),
            space,
            session_id,
        }
    }

    pub(crate) fn space_ref(&self) -> Option<&str> {
        self.space.as_deref()
    }

    pub(crate) fn sid_ref(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    pub(crate) fn resolve_space(&self) -> Result<ResolvedSpace> {
        resolve_active_space(&self.home, self.space_ref())
    }

    pub(crate) fn uds_client(&self, space: &str) -> UdsClient {
        agent_cmds::uds_client_for_space(&self.home, space)
    }

    /// Build a UDS client pre-populated with live `cwd`, concrete resolved `scope_id` (never
    /// mistaking filter keywords `project`/`layered`/`default`/`all` for literal scopes), and
    /// effective `session_id` (`S6_04`, `S6_05`, `S6_07`).
    pub(crate) fn context_client(
        &self,
        space: &str,
        requested_scope: Option<&str>,
    ) -> (UdsClient, Option<String>, String, String) {
        let cwd = current_cwd_string();
        let concrete_scope = requested_scope
            .map(str::trim)
            .filter(|s| !s.is_empty() && !kernel_core::scope::is_scope_filter_keyword(s));
        let active_scope =
            kernel_core::scope::resolve_project_scope(Path::new(&cwd), concrete_scope).scope_id;
        let sid = agent_cmds::resolve_cli_session_id(self.sid_ref());
        let client = self
            .uds_client(space)
            .with_cwd(&cwd)
            .with_scope(&active_scope);
        (client, sid, active_scope, cwd)
    }
}

/// Shared offline `ScopeFilter` resolver matching daemon `resolve_read_scope` semantics (`S6_04`).
pub(crate) fn resolve_offline_scope_filter(
    store: &kernel_store::Store,
    requested: Option<&str>,
    default_all_when_unscoped: bool,
) -> kernel_core::scope::ScopeFilter {
    let cwd = current_cwd_string();
    let concrete = requested
        .map(str::trim)
        .filter(|s| !s.is_empty() && !kernel_core::scope::is_scope_filter_keyword(s));
    let active_scope = store.resolve_canonical_scope(
        &kernel_core::scope::resolve_project_scope(Path::new(&cwd), concrete).scope_id,
    );
    let clean_req = requested.map(str::trim).filter(|s| !s.is_empty());
    if clean_req.is_none() && default_all_when_unscoped {
        return kernel_core::scope::ScopeFilter::All;
    }
    store.resolve_scope_filter(kernel_core::scope::build_scope_filter(
        &active_scope,
        store.config().scope_mode,
        clean_req,
    ))
}

/// Clear Stop-hook dirty session touches on offline CLI persistence mutations (`S6_07`).
pub(crate) fn mark_offline_session_persisted(
    store: &kernel_store::Store,
    sid: Option<&str>,
    cwd: &str,
) {
    let cleared = sid
        .and_then(|s| store.mark_session_persisted(s).ok())
        .unwrap_or(0);
    if cleared == 0 && !cwd.trim().is_empty() {
        let canonical = std::fs::canonicalize(cwd)
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|_| cwd.trim().to_string());
        let _ = store.mark_cwd_sessions_persisted(&canonical);
    }
}

/// Strict UTF-8 non-empty ViewSpec input reader for `view check --file` / `view put --file` (`S6_11`).
/// Unlike `read_data_put_input` (which base64-encodes binary payloads), ViewSpec JSON MUST be valid
/// non-empty UTF-8 and never silently falls back to `None` when stdin is empty or non-UTF-8.
pub(crate) fn read_strict_utf8_view_input(
    file: Option<PathBuf>,
    stdin: &mut dyn Read,
) -> Result<(Option<String>, Option<String>)> {
    match file {
        Some(p) if p != Path::new("-") => {
            let resolved = resolve_cli_fs_path(p)?;
            let abs = std::fs::canonicalize(&resolved).unwrap_or(resolved);
            Ok((Some(abs.to_string_lossy().to_string()), None))
        }
        _ => {
            let mut buf = Vec::new();
            stdin.read_to_end(&mut buf)?;
            let txt = String::from_utf8(buf)
                .context("ViewSpec stdin must be valid UTF-8 JSON")?;
            if txt.trim().is_empty() {
                anyhow::bail!("ViewSpec stdin is empty; provide valid ViewSpec JSON");
            }
            Ok((None, Some(txt)))
        }
    }
}

pub(crate) fn current_cwd_string() -> String {
    std::env::current_dir()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default()
}

/// Resolve a relative filesystem path against the invoking CLI process's working directory
/// before transmitting it over UDS so daemon CWD never alters path resolution.
pub(crate) fn resolve_cli_fs_path(path: PathBuf) -> Result<PathBuf> {
    if path.is_absolute() {
        Ok(path)
    } else {
        let cwd = std::env::current_dir()
            .context("failed to resolve current directory for relative path")?;
        Ok(cwd.join(path))
    }
}

pub(crate) use crate::agent_cmds::encode_uri_path_segment;

pub(crate) fn cli_user_actor(session_id: Option<String>) -> ActorRef {
    ActorRef {
        kind: "user".into(),
        client: "cli".into(),
        session_id,
    }
}

pub(crate) fn print_pretty_json(val: &serde_json::Value) -> Result<()> {
    crate::agent_cmds::try_print_stdout_line(&serde_json::to_string_pretty(val)?)
}

pub(crate) fn empty_hook_decision() -> HookDaemonDecision {
    HookDaemonDecision {
        inject_context: None,
        reminder: None,
        touched_count: 0,
    }
}

pub(crate) fn resolve_active_space(home: &Path, explicit_sp: Option<&str>) -> Result<ResolvedSpace> {
    let cwd = std::env::current_dir().unwrap_or_default();
    agent_cmds::resolve_cli_space(home, explicit_sp, &cwd)
}

pub(crate) fn open_browser_url(url: &str) -> bool {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(url).spawn().is_ok()
    }
    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("xdg-open").arg(url).spawn().is_ok()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = url;
        false
    }
}

fn resolve_ui_base_url(port: u64, host_override: Option<&str>) -> String {
    match host_override {
        Some(raw) if !raw.trim().is_empty() => {
            let trimmed = raw.trim().trim_end_matches('/');
            if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                trimmed.to_string()
            } else if trimmed.starts_with('[') {
                if trimmed.contains("]:") {
                    format!("http://{}", trimmed)
                } else {
                    format!("http://{}:{}", trimmed, port)
                }
            } else if trimmed.matches(':').count() >= 2 {
                format!("http://[{}]:{}", trimmed, port)
            } else if trimmed.contains(':') {
                format!("http://{}", trimmed)
            } else {
                format!("http://{}:{}", trimmed, port)
            }
        }
        _ => format!("http://127.0.0.1:{}", port),
    }
}

pub fn format_ui_url(
    port: u64,
    token: &str,
    space: &str,
    host_override: Option<&str>,
) -> String {
    let base = resolve_ui_base_url(port, host_override);
    if space == DEFAULT_SPACE_ID {
        format!("{}/?token={}", base, token)
    } else {
        format!("{}/?token={}&space={}", base, token, space)
    }
}

pub(crate) fn format_ui_base_url(
    port: u64,
    space: &str,
    explicit_space: bool,
    host_override: Option<&str>,
) -> String {
    let base = resolve_ui_base_url(port, host_override);
    if !explicit_space && space == DEFAULT_SPACE_ID {
        base
    } else {
        format!("{}/?space={}", base, space)
    }
}

pub(crate) fn format_ui_pair_url_with_explicit(
    port: u64,
    pair_code: &str,
    space: &str,
    explicit_space: bool,
    host_override: Option<&str>,
) -> String {
    let base = resolve_ui_base_url(port, host_override);
    if !explicit_space && space == DEFAULT_SPACE_ID {
        format!("{}/?pair={}", base, pair_code)
    } else {
        format!("{}/?pair={}&space={}", base, pair_code, space)
    }
}

pub fn format_ui_pair_url(
    port: u64,
    pair_code: &str,
    space: &str,
    host_override: Option<&str>,
) -> String {
    format_ui_pair_url_with_explicit(port, pair_code, space, false, host_override)
}

pub fn read_data_put_input(
    has_sql: bool,
    file: Option<PathBuf>,
    stdin: &mut dyn Read,
) -> Result<(Option<String>, Option<String>, Option<String>)> {
    let mut path_str: Option<String> = None;
    let mut content_str: Option<String> = None;
    let mut content_b64: Option<String> = None;
    if !has_sql {
        match file {
            Some(p) if p != Path::new("-") => {
                let resolved = resolve_cli_fs_path(p)?;
                let abs = std::fs::canonicalize(&resolved).unwrap_or(resolved);
                path_str = Some(abs.to_string_lossy().to_string());
            }
            _ => {
                let mut buf = Vec::new();
                stdin.read_to_end(&mut buf)?;
                match String::from_utf8(buf) {
                    Ok(txt) => content_str = Some(txt),
                    Err(e) => {
                        use base64::Engine;
                        content_b64 =
                            Some(base64::engine::general_purpose::STANDARD.encode(e.into_bytes()));
                    }
                }
            }
        }
    }
    Ok((path_str, content_str, content_b64))
}

fn load_manifest_batch_items(mpath: PathBuf, stdin: &mut dyn Read) -> Result<Vec<serde_json::Value>> {
    let (raw, base_dir) = if mpath == Path::new("-") {
        let mut txt = String::new();
        stdin.read_to_string(&mut txt)?;
        let cwd = std::env::current_dir()
            .context("failed to resolve current directory for manifest stdin")?;
        (txt, cwd)
    } else {
        let resolved = resolve_cli_fs_path(mpath)?;
        let abs = std::fs::canonicalize(&resolved).unwrap_or(resolved);
        let txt = std::fs::read_to_string(&abs)?;
        (txt, abs.parent().unwrap_or(Path::new(".")).to_path_buf())
    };
    let parsed: serde_json::Value = serde_json::from_str(&raw)?;
    if let Some(obj) = parsed.as_object() {
        let has_outer_precond = obj.get("expected_revision").is_some_and(|v| !v.is_null())
            || obj.get("expected_version").is_some_and(|v| !v.is_null())
            || obj.get("resolve_conflicts").is_some_and(|v| match v {
                serde_json::Value::Null => false,
                serde_json::Value::Array(a) => !a.is_empty(),
                serde_json::Value::String(s) => !s.trim().is_empty(),
                _ => true,
            });
        if has_outer_precond {
            anyhow::bail!(
                "`put-batch` manifest does not accept top-level expected_revision/expected_version/resolve_conflicts; specify preconditions per item in `items[]`"
            );
        }
    }
    let arr = if let Some(a) = parsed.as_array() {
        a.clone()
    } else if let Some(a) = parsed.get("items").and_then(serde_json::Value::as_array) {
        a.clone()
    } else {
        anyhow::bail!("manifest JSON must be an array of items or an object with an `items` array");
    };
    let mut items = Vec::with_capacity(arr.len());
    for mut item in arr {
        let Some(obj) = item.as_object_mut() else {
            anyhow::bail!("each manifest entry must be a JSON object");
        };
        let raw_file = obj
            .remove("file")
            .or_else(|| obj.get("path").cloned())
            .and_then(|v| v.as_str().map(ToString::to_string));
        if let Some(fstr) = raw_file.filter(|s| !s.trim().is_empty()) {
            let p = PathBuf::from(&fstr);
            let resolved = if p.is_absolute() { p } else { base_dir.join(p) };
            let abs = std::fs::canonicalize(&resolved).unwrap_or(resolved);
            obj.insert("path".into(), json!(abs.to_string_lossy().to_string()));
        }
        items.push(item);
    }
    Ok(items)
}

fn parse_cli_batch_item(spec: &str) -> Result<serde_json::Value> {
    let Some((target, file_part)) = spec.split_once('=') else {
        anyhow::bail!("invalid --item '{}' (expected TARGET=FILE_PATH)", spec);
    };
    let target = target.trim();
    let file_part = file_part.trim();
    if target.is_empty() || file_part.is_empty() {
        anyhow::bail!(
            "invalid --item '{}' (both target and file path must be non-empty)",
            spec
        );
    }
    let resolved = resolve_cli_fs_path(PathBuf::from(file_part))?;
    let abs = std::fs::canonicalize(&resolved).unwrap_or(resolved);
    Ok(json!({
        "target": target,
        "path": abs.to_string_lossy().to_string(),
    }))
}

pub fn build_data_put_batch_items(
    manifest: Option<PathBuf>,
    cli_items: &[String],
    stdin: &mut dyn Read,
) -> Result<Vec<serde_json::Value>> {
    let mut out = Vec::new();
    if let Some(mpath) = manifest {
        out.extend(load_manifest_batch_items(mpath, stdin)?);
    }
    for spec in cli_items {
        out.push(parse_cli_batch_item(spec)?);
    }
    if out.is_empty() {
        anyhow::bail!(
            "chaosfold data put-batch requires --manifest <file|-> and/or --item <target=file>"
        );
    }
    Ok(out)
}

pub fn build_view_classify_body(
    target: Option<String>,
    category: Option<String>,
    plan_stdin: bool,
    rename_from: Option<String>,
    rename_to: Option<String>,
    workstream: Option<String>,
    stdin: &mut dyn Read,
) -> Result<serde_json::Value> {
    if plan_stdin {
        let mut raw = String::new();
        stdin.read_to_string(&mut raw)?;
        let parsed: serde_json::Value = serde_json::from_str(&raw)?;
        let mut body = match parsed {
            serde_json::Value::Array(arr) => json!({ "action": "classify", "items": arr }),
            serde_json::Value::Object(mut obj) => {
                obj.insert("action".into(), json!("classify"));
                serde_json::Value::Object(obj)
            }
            _ => anyhow::bail!("--plan-stdin expects a JSON object or array of classify items"),
        };
        if let Some(ws) = workstream {
            body.as_object_mut()
                .expect("classify body object")
                .insert("workstream".into(), json!(ws));
        }
        return Ok(body);
    }
    if rename_from.is_some() || rename_to.is_some() {
        let (Some(from), Some(to)) = (rename_from, rename_to) else {
            anyhow::bail!("--rename-from and --rename-to must be provided together");
        };
        return Ok(json!({
            "action": "classify",
            "rename_category": { "from": from, "to": to },
            "workstream": workstream,
        }));
    }
    let Some(t) = target else {
        anyhow::bail!(
            "chaosfold view classify requires `<target> --category <path>` (or `--workstream <slug|none>`), `--plan-stdin`, or `--rename-from <old> --rename-to <new>`"
        );
    };
    if category.is_none() && workstream.is_none() {
        anyhow::bail!(
            "chaosfold view classify requires `--category <path>` and/or `--workstream <slug|none>`"
        );
    }
    Ok(json!({
        "action": "classify",
        "target": t,
        "category": category,
        "workstream": workstream,
    }))
}

#[cfg(test)]
mod tests {
    use super::encode_uri_path_segment;

    #[test]
    fn encode_uri_path_segment_percent_encodes_delimiters_and_utf8() {
        assert_eq!(encode_uri_path_segment("abc-_.~9"), "abc-_.~9");
        assert_eq!(
            encode_uri_path_segment("a b+c%d#e/f?g"),
            "a%20b%2Bc%25d%23e%2Ff%3Fg"
        );
        assert_eq!(encode_uri_path_segment("caf\u{00e9}"), "caf%C3%A9");
    }
}
