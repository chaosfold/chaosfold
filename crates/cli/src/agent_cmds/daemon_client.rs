use anyhow::{anyhow, Result};
use http::Method;
use kernel_core::config::Config;
use kernel_core::scope::resolve_project_scope;
use kernel_core::space::{
    resolve_space, resolve_space_paths, validate_space_layouts, ResolvedSpace,
};
use kernel_store::{Store, StoreLayout};
use kernel_uds::UdsClient;
use serde_json::{Map, Value};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Resolve the active space for a CLI invocation (`--space` -> `CHAOSFOLD_SPACE` -> git_remote -> path -> default).
pub fn resolve_cli_space(
    global_home: &Path,
    explicit_space: Option<&str>,
    cwd: &Path,
) -> Result<ResolvedSpace> {
    let cfg = Config::load_strict(global_home)?;
    resolve_space(global_home, &cfg, cwd, explicit_space).map_err(|e| anyhow!(e))
}

/// Open an isolated offline `Store` for the resolved space layout while holding an exclusive
/// `<global_home>/run/daemon.instance.lock` guard for the entire lifetime of the returned `Store`.
pub fn open_cli_store(global_home: &Path, resolved: &ResolvedSpace) -> Result<Store> {
    let instance_lock = kernel_uds::try_acquire_instance_lock(global_home)?;
    let cfg = Config::load_strict(global_home)?;
    validate_space_layouts(global_home, &cfg).map_err(|e| anyhow!(e))?;
    let paths = resolve_space_paths(global_home, &cfg, &resolved.space).map_err(|e| anyhow!(e))?;
    if paths.memory_dir != resolved.memory_dir
        || paths.data_dir != resolved.data_dir
        || paths.credentials_file != resolved.credentials_file
    {
        return Err(anyhow!(
            "space '{}' layout changed concurrently before opening offline store; retry command",
            resolved.space
        ));
    }
    let store = Store::open_with_layout(StoreLayout::for_space(global_home, &paths))?;
    Ok(store.with_instance_lock(instance_lock))
}

/// Build a `UdsClient` pinned to `space`.
pub fn uds_client_for_space(global_home: &Path, space: &str) -> UdsClient {
    UdsClient::new(global_home).with_space(space)
}

/// Percent-encode a single RFC 3986 URI path segment using the unreserved allowlist.
pub(crate) fn encode_uri_path_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

/// Write one line to `writer` and flush, treating `BrokenPipe` (e.g. `chaosfold ... | head`) as clean EOF.
pub fn write_line_safe(writer: &mut dyn Write, text: &str) -> Result<()> {
    match writeln!(writer, "{}", text).and_then(|()| writer.flush()) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn try_print_stdout_line(text: &str) -> Result<()> {
    let mut out = std::io::stdout().lock();
    write_line_safe(&mut out, text)
}

pub(crate) fn print_stderr_line(text: &str) {
    let mut err = std::io::stderr().lock();
    let _ = write_line_safe(&mut err, text);
}

/// Read optional text from `--file <path|->` (with `-` reading stdin) or fall back to inline value.
pub fn read_text_arg(
    inline: Option<String>,
    file: Option<PathBuf>,
    stdin: &mut dyn Read,
) -> Result<Option<String>> {
    if let Some(p) = file {
        if p == Path::new("-") {
            let mut buf = String::new();
            stdin.read_to_string(&mut buf)?;
            return Ok(Some(buf));
        }
        return Ok(Some(std::fs::read_to_string(&p)?));
    }
    Ok(inline)
}

/// Merge a JSON object read from `stdin` into `base` when `enabled` is true.
pub fn merge_json_reader(mut base: Value, enabled: bool, stdin: &mut dyn Read) -> Result<Value> {
    if !enabled {
        return Ok(base);
    }
    let mut raw = String::new();
    stdin.read_to_string(&mut raw)?;
    let parsed: Value = serde_json::from_str(&raw)?;
    let patch = parsed
        .as_object()
        .ok_or_else(|| anyhow!("--json-stdin expects a JSON object"))?;
    let obj = base.as_object_mut().expect("JSON object base");
    for (k, v) in patch {
        obj.insert(k.clone(), v.clone());
    }
    Ok(base)
}

pub(super) fn insert_opt_str(map: &mut Map<String, Value>, key: &str, val: Option<String>) {
    if let Some(v) = val {
        map.insert(key.into(), Value::String(v));
    }
}

pub(super) fn insert_opt_json(map: &mut Map<String, Value>, key: &str, val: Option<Value>) {
    if let Some(v) = val {
        map.insert(key.into(), v);
    }
}

pub(super) fn push_opt_qs_encoded(qs: &mut Vec<String>, key: &str, val: Option<&str>) {
    if let Some(v) = val {
        let enc: String = url::form_urlencoded::byte_serialize(v.as_bytes()).collect();
        qs.push(format!("{}={}", key, enc));
    }
}

pub(super) fn insert_non_empty_vec(map: &mut Map<String, Value>, key: &str, vals: Vec<String>) {
    if !vals.is_empty() {
        map.insert(
            key.into(),
            Value::Array(vals.into_iter().map(Value::String).collect()),
        );
    }
}

/// Resolve active session ID from explicit `--session-id` or host environment variables
/// (`CHAOSFOLD_SESSION_ID`, `ANTIGRAVITY_CONVERSATION_ID`, `CLAUDE_SESSION_ID`,
/// `CODEX_THREAD_ID`, or `ANTIGRAVITY_SOURCE_METADATA.tool.conversationId`).
pub fn resolve_cli_session_id_with(
    explicit: Option<&str>,
    env_get: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    if let Some(s) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(s.to_string());
    }
    for key in [
        kernel_core::branding::ENV_SESSION_ID,
        "ANTIGRAVITY_CONVERSATION_ID",
        "CLAUDE_SESSION_ID",
        "CODEX_THREAD_ID",
    ] {
        if let Some(val) = env_get(key)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            return Some(val);
        }
    }
    if let Some(raw) = env_get("ANTIGRAVITY_SOURCE_METADATA") {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            let cid = v
                .pointer("/tool/conversationId")
                .or_else(|| v.get("conversationId"))
                .and_then(|x| x.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if let Some(id) = cid {
                return Some(id.to_string());
            }
        }
    }
    None
}

pub fn resolve_cli_session_id(explicit: Option<&str>) -> Option<String> {
    resolve_cli_session_id_with(explicit, &|k| std::env::var(k).ok())
}

#[derive(Clone, Copy, Default)]
pub struct DaemonCallHeaders<'a> {
    pub space: Option<&'a str>,
    pub scope: Option<&'a str>,
    pub cwd: Option<&'a str>,
    pub session_id: Option<&'a str>,
}

/// Call the local daemon over UDS with automatic `cwd`, space, logical project `scope_id`, and `session_id` headers.
pub async fn call_daemon_json(
    home: &Path,
    headers: DaemonCallHeaders<'_>,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> Result<Value> {
    let cwd = headers
        .cwd
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| {
            std::env::current_dir()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default()
        });
    let resolved_sp = resolve_cli_space(home, headers.space, Path::new(&cwd))?;
    let concrete_scope = headers
        .scope
        .map(str::trim)
        .filter(|s| !s.is_empty() && !kernel_core::scope::is_scope_filter_keyword(s));
    let resolved_scope = resolve_project_scope(Path::new(&cwd), concrete_scope).scope_id;
    let client = UdsClient::new(home)
        .with_space(&resolved_sp.space)
        .with_scope(&resolved_scope)
        .with_cwd(&cwd);
    client.ensure_daemon_running().await?;
    let sid = resolve_cli_session_id(headers.session_id);
    client
        .request_ok(method, path, body, sid.as_deref(), None)
        .await
}

#[derive(Clone, Copy)]
pub(super) struct DaemonCallCtx<'a> {
    pub home: &'a Path,
    pub ns: Option<&'a str>,
    pub session_id: Option<&'a str>,
}

impl<'a> DaemonCallCtx<'a> {
    pub(super) fn new(home: &'a Path, ns: Option<&'a str>, session_id: Option<&'a str>) -> Self {
        Self {
            home,
            ns,
            session_id,
        }
    }

    pub(super) async fn call(
        self,
        scope: Option<&str>,
        cwd: Option<&str>,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value> {
        call_daemon_json(
            self.home,
            DaemonCallHeaders {
                space: self.ns,
                scope,
                cwd,
                session_id: self.session_id,
            },
            method,
            path,
            body,
        )
        .await
    }
}

/// Parse Todo priority accepting numeric `0..3` or aliases (`p0`/`urgent`, `p1`/`high`, `p2`/`normal`/`medium`, `p3`/`low`).
pub fn parse_todo_priority(raw: &str) -> std::result::Result<u8, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "0" | "p0" | "urgent" | "critical" => Ok(0),
        "1" | "p1" | "high" => Ok(1),
        "2" | "p2" | "normal" | "medium" | "med" => Ok(2),
        "3" | "p3" | "low" => Ok(3),
        other => Err(format!(
            "invalid priority '{}': expected 0/p0/urgent, 1/p1/high, 2/p2/normal, or 3/p3/low",
            other
        )),
    }
}
