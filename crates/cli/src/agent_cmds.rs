use anyhow::{anyhow, Result};
use clap::Subcommand;
use http::Method;
use kernel_core::config::Config;
use kernel_core::scope::resolve_project_scope;
use kernel_core::space::{resolve_space, ResolvedSpace, SpacePaths};
use kernel_store::{Store, StoreLayout};
use kernel_uds::UdsClient;
use serde_json::{json, Map, Value};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Resolve the active space for a CLI invocation (`--space` -> `CHAOSFOLD_SPACE` -> git_remote -> path -> default).
pub fn resolve_cli_space(
    global_home: &Path,
    explicit_space: Option<&str>,
    cwd: &Path,
) -> Result<ResolvedSpace> {
    let cfg = Config::load_or_default(global_home);
    resolve_space(global_home, &cfg, cwd, explicit_space).map_err(|e| anyhow!(e))
}

/// Open an isolated offline `Store` for the resolved space layout while holding an exclusive
/// `<global_home>/run/daemon.instance.lock` guard for the entire lifetime of the returned `Store`.
pub fn open_cli_store(global_home: &Path, resolved: &ResolvedSpace) -> Result<Store> {
    let instance_lock = kernel_uds::try_acquire_instance_lock(global_home)?;
    let paths = SpacePaths {
        id: resolved.space.clone(),
        label: resolved.label.clone(),
        memory_dir: resolved.memory_dir.clone(),
        data_dir: resolved.data_dir.clone(),
        credentials_file: resolved.credentials_file.clone(),
    };
    let store = Store::open_with_layout(StoreLayout::for_space(global_home, &paths))?;
    Ok(store.with_instance_lock(instance_lock))
}

/// Build a `UdsClient` pinned to `space`.
pub fn uds_client_for_space(global_home: &Path, space: &str) -> UdsClient {
    UdsClient::new(global_home).with_space(space)
}

/// Write one line to `writer`, treating `BrokenPipe` (e.g. `chaosfold ... | head`) as clean EOF.
pub fn write_line_safe(writer: &mut dyn Write, text: &str) -> Result<()> {
    match writeln!(writer, "{}", text) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn print_stdout_line(text: &str) {
    let mut out = std::io::stdout().lock();
    let _ = write_line_safe(&mut out, text);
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

fn insert_opt_str(map: &mut Map<String, Value>, key: &str, val: Option<String>) {
    if let Some(v) = val {
        map.insert(key.into(), Value::String(v));
    }
}

fn insert_opt_json(map: &mut Map<String, Value>, key: &str, val: Option<Value>) {
    if let Some(v) = val {
        map.insert(key.into(), v);
    }
}

fn push_opt_qs_encoded(qs: &mut Vec<String>, key: &str, val: Option<&str>) {
    if let Some(v) = val {
        let enc: String = url::form_urlencoded::byte_serialize(v.as_bytes()).collect();
        qs.push(format!("{}={}", key, enc));
    }
}

fn insert_non_empty_vec(map: &mut Map<String, Value>, key: &str, vals: Vec<String>) {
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

/// Call the local daemon over UDS with automatic `cwd`, space, logical project `scope_id`, and `session_id` headers.
#[allow(clippy::too_many_arguments)]
pub async fn call_daemon_json(
    home: &Path,
    space_override: Option<&str>,
    scope_override: Option<&str>,
    cwd_override: Option<&str>,
    session_override: Option<&str>,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> Result<Value> {
    let cwd = cwd_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| {
            std::env::current_dir()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default()
        });
    let resolved_sp = resolve_cli_space(home, space_override, Path::new(&cwd))?;
    let resolved_scope = resolve_project_scope(Path::new(&cwd), scope_override).scope_id;
    let client = UdsClient::new(home)
        .with_space(&resolved_sp.space)
        .with_scope(&resolved_scope)
        .with_cwd(&cwd);
    client.ensure_daemon_running().await?;
    let sid = resolve_cli_session_id(session_override);
    let (status, val) = client
        .request(method, path, body, sid.as_deref(), None)
        .await?;
    if !status.is_success() {
        return Err(anyhow!("daemon returned HTTP {}: {}", status.as_u16(), val));
    }
    Ok(val)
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

#[derive(Subcommand)]
pub enum MemoryAction {
    /// Fetch full Memory details, reverse linked_evals, and OCC revision (also accepts `lrn_*` / `DL-*` IDs)
    Get {
        id_or_key: String,
    },
    /// Create or update a curated Memory node (supports `--body-file <path|->` and `--json-stdin`)
    Upsert {
        key: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        description: Option<String>,
        #[arg(long)]
        body: Option<String>,
        #[arg(long)]
        body_file: Option<PathBuf>,
        #[arg(long)]
        scope_id: Option<String>,
        #[arg(long)]
        layer: Option<String>,
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        freshness: Option<String>,
        #[arg(long)]
        init: Option<bool>,
        #[arg(long)]
        pattern_key: Option<String>,
        #[arg(long = "tag")]
        tags: Vec<String>,
        #[arg(long = "alias")]
        aliases: Vec<String>,
        #[arg(long = "file")]
        related_files: Vec<String>,
        #[arg(long = "symbol")]
        related_symbols: Vec<String>,
        /// Attach this memory under one or more existing parent router keys via `load_next` edges (validated)
        #[arg(long = "parent")]
        parents: Vec<String>,
        /// Add outgoing `load_next` edge(s) from this memory to child keys
        #[arg(long = "load-next")]
        load_next: Vec<String>,
        /// Add outgoing `related` edge(s) from this memory to related keys
        #[arg(long = "related")]
        related: Vec<String>,
        #[arg(long = "promote-learning")]
        promote_learnings: Vec<String>,
        #[arg(long)]
        expected_revision: Option<String>,
        #[arg(long)]
        json_stdin: bool,
    },
    /// List active memories unreachable from `init_set` (graph islands)
    Orphans {
        #[arg(long)]
        scope: Option<String>,
    },
    /// Record explicit recall quality feedback (helpful | missed | stale) for a trace_id
    Feedback {
        trace_id: String,
        outcome: String,
        #[arg(long)]
        notes: Option<String>,
        /// Optional memory key(s) to target specifically instead of every memory in the trace
        #[arg(long = "key")]
        keys: Vec<String>,
    },
    /// Flatten deep leaf chains (`<= 2` tiers) or apply an LLM semantic topic grouping plan (`--plan-stdin`)
    Rebalance {
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        scope: Option<String>,
        #[arg(long)]
        plan_stdin: bool,
    },
}

#[derive(Subcommand)]
pub enum WsAction {
    /// Show current workspace workstream status (or inspect a specific `--slug` read-only without rebinding)
    Status {
        #[arg(long)]
        slug: Option<String>,
        #[arg(long)]
        scope: Option<String>,
        #[arg(long)]
        cwd: Option<String>,
    },
    /// Read-only inspection of any workstream's full state, refs, todos, learnings, and timeline
    Get {
        slug: Option<String>,
        #[arg(long)]
        scope: Option<String>,
    },
    /// Inspect the execution DAG (waves, edges, readiness, ready_to_launch) and roadmap context of a workstream
    Dag {
        slug: Option<String>,
        #[arg(long)]
        scope: Option<String>,
    },
    /// List workstreams in the active (or explicit `--scope`) scope
    List {
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        scope: Option<String>,
    },
    /// Create a new workstream and bind the current folder to it (unless `--status planned`)
    Create {
        slug: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        goal: Option<String>,
        #[arg(long)]
        state: Option<String>,
        #[arg(long)]
        state_file: Option<PathBuf>,
        /// Initial status (`active` by default; `planned` is only supported on child workstreams with `--parent <master>`)
        #[arg(long)]
        status: Option<String>,
        /// Optional parent master workstream slug or ID (strict max depth 1)
        #[arg(long = "parent", alias = "parent-workstream")]
        parent: Option<String>,
        /// Optional parent todo ID (`tod_*`) to auto-complete when this child workstream closes
        #[arg(long = "parent-todo")]
        parent_todo: Option<String>,
        /// Prerequisite workstream slug(s)/ID(s) (comma-separated or repeated; acyclic)
        #[arg(long = "depends-on", value_delimiter = ',')]
        depends_on: Vec<String>,
        #[arg(long = "add-caution", alias = "caution")]
        add_cautions: Vec<String>,
        /// Link existing data asset ID(s) or URI(s) to this workstream
        #[arg(long = "add-asset", value_delimiter = ',')]
        add_assets: Vec<String>,
        /// Pin this top-level workstream as a standing active stream (cannot be marked done until unpinned)
        #[arg(long)]
        pin: bool,
        #[arg(long)]
        scope: Option<String>,
        #[arg(long)]
        json_stdin: bool,
    },
    /// Bind the current workspace directory to an existing workstream slug
    Bind {
        slug: String,
    },
    /// Pin a top-level workstream as a standing active stream (auto-reopens if done; blocks marking done until unpinned)
    Pin {
        slug: Option<String>,
    },
    /// Unpin a top-level workstream so it can be marked done
    Unpin {
        slug: Option<String>,
    },
    /// Update workstream progress, structured decisions/blockers/next-steps, cautions, DAG links, or full state Markdown
    Update {
        slug: Option<String>,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        goal: Option<String>,
        #[arg(long)]
        state: Option<String>,
        #[arg(long)]
        state_file: Option<PathBuf>,
        #[arg(long)]
        status: Option<String>,
        /// Pin this top-level workstream as a standing active stream (auto-reopens if done)
        #[arg(long, conflicts_with = "unpin")]
        pin: bool,
        /// Unpin this top-level workstream so it can be marked done
        #[arg(long, conflicts_with = "pin")]
        unpin: bool,
        /// Attach/change parent master workstream slug or ID (pass empty `""` to detach)
        #[arg(long = "parent", alias = "parent-workstream")]
        parent: Option<String>,
        /// Attach/change parent todo ID (`tod_*`; pass empty `""` to detach)
        #[arg(long = "parent-todo")]
        parent_todo: Option<String>,
        /// Replace prerequisite workstream slug(s)/ID(s) (comma-separated or repeated)
        #[arg(long = "depends-on", value_delimiter = ',')]
        depends_on: Vec<String>,
        /// Add prerequisite workstream slug(s)/ID(s)
        #[arg(long = "add-depends-on", value_delimiter = ',')]
        add_depends_on: Vec<String>,
        /// Remove prerequisite workstream slug(s)/ID(s)
        #[arg(long = "remove-depends-on", value_delimiter = ',')]
        remove_depends_on: Vec<String>,
        /// Also mark any remaining open todos in this workstream as `cancelled`
        #[arg(long)]
        cancel_open_todos: bool,
        /// Also mark any remaining open todos in this workstream as `done`
        #[arg(long)]
        complete_open_todos: bool,
        #[arg(long = "add-caution", alias = "caution")]
        add_cautions: Vec<String>,
        #[arg(long = "remove-caution")]
        remove_cautions: Vec<String>,
        /// Link existing data asset ID(s) or URI(s) to this workstream
        #[arg(long = "add-asset", value_delimiter = ',')]
        add_assets: Vec<String>,
        /// Unlink data asset ID(s) or URI(s) from this workstream
        #[arg(long = "remove-asset", value_delimiter = ',')]
        remove_assets: Vec<String>,
        #[arg(long = "decision")]
        decisions: Vec<String>,
        #[arg(long = "blocker")]
        blockers: Vec<String>,
        #[arg(long = "next-step")]
        next_steps: Vec<String>,
        #[arg(long = "open-question")]
        open_questions: Vec<String>,
        #[arg(long = "touched-file")]
        touched_files: Vec<String>,
        #[arg(long)]
        expected_revision: Option<String>,
        #[arg(long)]
        json_stdin: bool,
    },
    /// Attach a raw reference Markdown/text document (supports `--file <path|->` to avoid LLM copy tokens)
    AddRef {
        slug: String,
        ref_name: String,
        #[arg(long)]
        description: Option<String>,
        #[arg(long)]
        content: Option<String>,
        #[arg(long)]
        file: Option<PathBuf>,
    },
    /// Search reference documents attached to a workstream
    SearchRefs {
        slug: Option<String>,
        #[arg(long)]
        query: Option<String>,
    },
    /// Read a reference document by direct `ref_*` ID (cross-workstream) or by filename with `--slug`
    GetRef {
        ref_name: String,
        #[arg(long)]
        slug: Option<String>,
    },
    /// Compact a workstream and return structured summary
    Compact {
        slug: Option<String>,
    },
}

#[derive(Subcommand)]
pub enum TodoAction {
    /// List open/blocked/done todos
    List {
        #[arg(long)]
        workstream: Option<String>,
        #[arg(long)]
        status: Option<String>,
        #[arg(long, alias = "scope-id")]
        scope: Option<String>,
    },
    /// Fetch a single todo by exact ID (`tod_*`)
    Get {
        id: String,
    },
    /// Create a first-class todo or blocker (accepts workstream ID or slug)
    Create {
        title: String,
        #[arg(long)]
        description: Option<String>,
        #[arg(long, help = "Workstream ID (ws_*) or slug")]
        workstream: Option<String>,
        #[arg(
            long,
            value_parser = parse_todo_priority,
            help = "Priority: 0/p0/urgent, 1/p1/high, 2/p2/normal, 3/p3/low"
        )]
        priority: Option<u8>,
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        blocker_reason: Option<String>,
        #[arg(long)]
        due_at: Option<String>,
        #[arg(long = "tag")]
        tags: Vec<String>,
        #[arg(long, alias = "scope-id")]
        scope: Option<String>,
    },
    /// Update an existing todo's status, priority, workstream, scope, title, or blocker reason
    Update {
        id: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        description: Option<String>,
        #[arg(long)]
        status: Option<String>,
        #[arg(
            long,
            value_parser = parse_todo_priority,
            help = "Priority: 0/p0/urgent, 1/p1/high, 2/p2/normal, 3/p3/low"
        )]
        priority: Option<u8>,
        #[arg(long, help = "Rebind todo to a workstream ID (ws_*) or slug")]
        workstream: Option<String>,
        #[arg(long, help = "Detach todo from its current workstream")]
        clear_workstream: bool,
        #[arg(long)]
        blocker_reason: Option<String>,
        #[arg(long)]
        due_at: Option<String>,
        #[arg(long = "tag")]
        tags: Vec<String>,
        #[arg(long, alias = "scope-id")]
        scope: Option<String>,
        #[arg(long)]
        expected_revision: Option<String>,
    },
    /// Soft-delete a todo by ID (`tod_*`)
    Delete {
        id: String,
    },
}

#[derive(Subcommand)]
pub enum TimelineAction {
    /// Append a milestone, decision, or commit to the chronological Timeline
    Log {
        summary: String,
        #[arg(long)]
        details: Option<String>,
        #[arg(long)]
        details_file: Option<PathBuf>,
        #[arg(long, default_value = "milestone")]
        kind: String,
        #[arg(long)]
        commit_sha: Option<String>,
        #[arg(long, help = "Workstream ID (ws_*) or slug")]
        workstream: Option<String>,
        #[arg(long)]
        todo_id: Option<String>,
        #[arg(long, help = "Explicit scope_id (e.g. personal for cross-topic/ops logs)")]
        scope_id: Option<String>,
        #[arg(long, help = "Log without attaching to the active bound workstream")]
        no_workstream: bool,
        #[arg(long = "file")]
        files: Vec<String>,
    },
}

#[derive(Subcommand)]
pub enum SessionAction {
    /// Acknowledge a casual/off-topic turn without writing fake project entries (clears Stop-hook counters + sets cooldown)
    Ack {
        #[arg(long)]
        reason: Option<String>,
    },
}

#[derive(Subcommand)]
pub enum LearningAction {
    /// Append a non-trivial lesson, user correction, or pitfall to the Learning Inbox
    Capture {
        summary: String,
        #[arg(long)]
        details: Option<String>,
        #[arg(long)]
        details_file: Option<PathBuf>,
        #[arg(long = "type", default_value = "observation")]
        learning_type: String,
        #[arg(long)]
        why: Option<String>,
        #[arg(long)]
        pattern_key: Option<String>,
        #[arg(long)]
        workstream: Option<String>,
        #[arg(long)]
        scope_id: Option<String>,
        #[arg(long = "file")]
        related_files: Vec<String>,
        #[arg(long = "target")]
        suggested_targets: Vec<String>,
    },
    /// Fetch full untruncated body of a `lrn_*` or `DL-*` learning record
    Get {
        id: String,
    },
    /// List learnings with optional status, type, query, and workstream filters
    #[command(visible_alias = "ls")]
    List {
        #[arg(long, default_value = "inbox")]
        status: String,
        #[arg(long = "type")]
        learning_type: Option<String>,
        #[arg(long)]
        query: Option<String>,
        #[arg(long)]
        workstream: Option<String>,
        #[arg(long)]
        scope: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: usize,
        #[arg(long, default_value_t = 0)]
        offset: usize,
    },
    /// Archive learnings by explicit IDs (`lrn_*` / `DL-*`) or batch filters (`--type`, `--before`, `--dl-prefix`)
    Archive {
        ids: Vec<String>,
        #[arg(long = "type")]
        learning_type: Option<String>,
        /// Archive items older than YYYY-MM-DD, RFC3339, or relative days like 30d
        #[arg(long)]
        before: Option<String>,
        /// Archive items whose external_dl_id starts with this prefix (e.g. DL-)
        #[arg(long)]
        dl_prefix: Option<String>,
        /// Source status filter when archiving by filter (default: inbox)
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        scope: Option<String>,
        /// Preview matched count and sample items without committing changes
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
pub enum ReflectAction {
    /// List reflection proposals
    List {
        #[arg(long)]
        status: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// Run deterministic offline reflection scan over traces, learnings, and stale roots
    Scan,
    /// Apply a pending reflection proposal into the Memory Graph
    Apply {
        id: String,
    },
    /// Reject a pending reflection proposal (optionally archiving its source learnings)
    Reject {
        id: String,
        #[arg(long)]
        archive_sources: bool,
    },
    /// Create a custom reflection proposal via `--json-stdin`
    #[command(visible_alias = "create")]
    Propose {
        #[arg(long)]
        json_stdin: bool,
    },
}

pub async fn run_memory_action(
    home: &Path,
    ns: Option<&str>,
    session_id: Option<&str>,
    action: MemoryAction,
) -> Result<Value> {
    let mut stdin = std::io::stdin();
    match action {
        MemoryAction::Get { id_or_key } => {
            call_daemon_json(
                home,
                ns,
                None,
                None,
                session_id,
                Method::GET,
                &format!("/api/v1/memories/{}", id_or_key),
                None,
            )
            .await
        }
        MemoryAction::Upsert {
            key,
            title,
            description,
            body,
            body_file,
            scope_id,
            layer,
            status,
            freshness,
            init,
            pattern_key,
            tags,
            aliases,
            related_files,
            related_symbols,
            parents,
            load_next,
            related,
            promote_learnings,
            expected_revision,
            json_stdin,
        } => {
            let mut map = Map::new();
            insert_opt_str(&mut map, "title", title);
            insert_opt_str(&mut map, "description", description);
            insert_opt_str(&mut map, "body", read_text_arg(body, body_file, &mut stdin)?);
            insert_opt_str(&mut map, "scope_id", scope_id);
            insert_opt_str(&mut map, "layer", layer);
            insert_opt_str(&mut map, "status", status);
            insert_opt_str(&mut map, "freshness_profile", freshness);
            insert_opt_json(&mut map, "is_init", init.map(Value::Bool));
            insert_opt_str(&mut map, "pattern_key", pattern_key);
            insert_non_empty_vec(&mut map, "add_tags", tags);
            insert_non_empty_vec(&mut map, "add_aliases", aliases);
            insert_non_empty_vec(&mut map, "add_related_files", related_files);
            insert_non_empty_vec(&mut map, "add_related_symbols", related_symbols);
            insert_non_empty_vec(&mut map, "add_parents", parents);
            insert_non_empty_vec(&mut map, "add_load_next", load_next);
            insert_non_empty_vec(&mut map, "add_related", related);
            insert_non_empty_vec(&mut map, "promote_learning_ids", promote_learnings);
            insert_opt_str(&mut map, "expected_revision", expected_revision);
            let payload = merge_json_reader(Value::Object(map), json_stdin, &mut stdin)?;
            call_daemon_json(
                home,
                ns,
                None,
                None,
                session_id,
                Method::PUT,
                &format!("/api/v1/memories/{}", key),
                Some(payload),
            )
            .await
        }
        MemoryAction::Orphans { scope } => {
            let mut qs = Vec::new();
            push_opt_qs_encoded(&mut qs, "scope", scope.as_deref());
            let path = if qs.is_empty() {
                "/api/v1/memories/orphans".to_string()
            } else {
                format!("/api/v1/memories/orphans?{}", qs.join("&"))
            };
            call_daemon_json(
                home,
                ns,
                scope.as_deref(),
                None,
                session_id,
                Method::GET,
                &path,
                None,
            )
            .await
        }
        MemoryAction::Feedback {
            trace_id,
            outcome,
            notes,
            keys,
        } => {
            let mut m = Map::new();
            m.insert("trace_id".into(), trace_id.into());
            m.insert("outcome".into(), outcome.into());
            m.insert("notes".into(), notes.unwrap_or_default().into());
            insert_non_empty_vec(&mut m, "keys", keys);
            call_daemon_json(
                home,
                ns,
                None,
                None,
                session_id,
                Method::POST,
                "/api/v1/memories/feedback",
                Some(Value::Object(m)),
            )
            .await
        }
        MemoryAction::Rebalance {
            dry_run,
            scope,
            plan_stdin,
        } => {
            let mut m = Map::new();
            m.insert("dry_run".into(), Value::Bool(dry_run));
            insert_opt_str(&mut m, "scope", scope.clone());
            let payload = merge_json_reader(Value::Object(m), plan_stdin, &mut stdin)?;
            call_daemon_json(
                home,
                ns,
                scope.as_deref(),
                None,
                session_id,
                Method::POST,
                "/api/v1/memories/rebalance",
                Some(payload),
            )
            .await
        }
    }
}

pub async fn run_ws_action(
    home: &Path,
    ns: Option<&str>,
    session_id: Option<&str>,
    action: WsAction,
) -> Result<Value> {
    let mut stdin = std::io::stdin();
    let (scope_opt, cwd_opt, payload) = match action {
        WsAction::Status { slug, scope, cwd } => {
            let mut m = Map::new();
            m.insert("action".into(), "status".into());
            insert_opt_str(&mut m, "slug", slug);
            insert_opt_str(&mut m, "scope", scope.clone());
            insert_opt_str(&mut m, "cwd", cwd.clone());
            (scope, cwd, Value::Object(m))
        }
        WsAction::Get { slug, scope } => {
            let mut m = Map::new();
            m.insert("action".into(), "get".into());
            insert_opt_str(&mut m, "slug", slug);
            insert_opt_str(&mut m, "scope", scope.clone());
            (scope, None, Value::Object(m))
        }
        WsAction::Dag { slug, scope } => {
            let mut m = Map::new();
            m.insert("action".into(), "dag".into());
            insert_opt_str(&mut m, "slug", slug);
            insert_opt_str(&mut m, "scope", scope.clone());
            (scope, None, Value::Object(m))
        }
        WsAction::List { status, scope } => {
            let mut m = Map::new();
            m.insert("action".into(), "list".into());
            insert_opt_str(&mut m, "status", status);
            insert_opt_str(&mut m, "scope", scope.clone());
            (scope, None, Value::Object(m))
        }
        WsAction::Create {
            slug,
            title,
            goal,
            state,
            state_file,
            status,
            parent,
            parent_todo,
            depends_on,
            add_cautions,
            add_assets,
            pin,
            scope,
            json_stdin,
        } => {
            let mut m = Map::new();
            m.insert("action".into(), "create".into());
            m.insert("slug".into(), slug.into());
            insert_opt_str(&mut m, "title", title);
            insert_opt_str(&mut m, "goal", goal);
            insert_opt_str(
                &mut m,
                "current_state",
                read_text_arg(state, state_file, &mut stdin)?,
            );
            insert_opt_str(&mut m, "status", status);
            insert_opt_str(&mut m, "parent_workstream", parent);
            insert_opt_str(&mut m, "parent_todo_id", parent_todo);
            insert_non_empty_vec(&mut m, "depends_on", depends_on);
            insert_non_empty_vec(&mut m, "add_cautions", add_cautions);
            insert_non_empty_vec(&mut m, "add_assets", add_assets);
            if pin {
                m.insert("pinned".into(), Value::Bool(true));
            }
            insert_opt_str(&mut m, "scope", scope.clone());
            (
                scope,
                None,
                merge_json_reader(Value::Object(m), json_stdin, &mut stdin)?,
            )
        }
        WsAction::Bind { slug } => (
            None,
            None,
            json!({ "action": "bind", "slug": slug }),
        ),
        WsAction::Pin { slug } => {
            let mut m = Map::new();
            m.insert("action".into(), "pin".into());
            insert_opt_str(&mut m, "slug", slug);
            (None, None, Value::Object(m))
        }
        WsAction::Unpin { slug } => {
            let mut m = Map::new();
            m.insert("action".into(), "unpin".into());
            insert_opt_str(&mut m, "slug", slug);
            (None, None, Value::Object(m))
        }
        WsAction::Update {
            slug,
            title,
            goal,
            state,
            state_file,
            status,
            pin,
            unpin,
            parent,
            parent_todo,
            depends_on,
            add_depends_on,
            remove_depends_on,
            cancel_open_todos,
            complete_open_todos,
            add_cautions,
            remove_cautions,
            add_assets,
            remove_assets,
            decisions,
            blockers,
            next_steps,
            open_questions,
            touched_files,
            expected_revision,
            json_stdin,
        } => {
            let mut m = Map::new();
            m.insert("action".into(), "update".into());
            insert_opt_str(&mut m, "slug", slug);
            insert_opt_str(&mut m, "title", title);
            insert_opt_str(&mut m, "goal", goal);
            insert_opt_str(
                &mut m,
                "current_state",
                read_text_arg(state, state_file, &mut stdin)?,
            );
            insert_opt_str(&mut m, "status", status);
            if pin {
                m.insert("pinned".into(), Value::Bool(true));
            } else if unpin {
                m.insert("pinned".into(), Value::Bool(false));
            }
            insert_opt_str(&mut m, "parent_workstream", parent);
            insert_opt_str(&mut m, "parent_todo_id", parent_todo);
            insert_non_empty_vec(&mut m, "depends_on", depends_on);
            insert_non_empty_vec(&mut m, "add_depends_on", add_depends_on);
            insert_non_empty_vec(&mut m, "remove_depends_on", remove_depends_on);
            if cancel_open_todos {
                m.insert("cancel_open_todos".into(), Value::Bool(true));
            }
            if complete_open_todos {
                m.insert("complete_open_todos".into(), Value::Bool(true));
            }
            insert_non_empty_vec(&mut m, "add_cautions", add_cautions);
            insert_non_empty_vec(&mut m, "remove_cautions", remove_cautions);
            insert_non_empty_vec(&mut m, "add_assets", add_assets);
            insert_non_empty_vec(&mut m, "remove_assets", remove_assets);
            insert_non_empty_vec(&mut m, "decisions", decisions);
            insert_non_empty_vec(&mut m, "blockers", blockers);
            insert_non_empty_vec(&mut m, "next_steps", next_steps);
            insert_non_empty_vec(&mut m, "open_questions", open_questions);
            insert_non_empty_vec(&mut m, "touched_files", touched_files);
            insert_opt_str(&mut m, "expected_revision", expected_revision);
            (
                None,
                None,
                merge_json_reader(Value::Object(m), json_stdin, &mut stdin)?,
            )
        }
        WsAction::AddRef {
            slug,
            ref_name,
            description,
            content,
            file,
        } => {
            let mut m = Map::new();
            m.insert("action".into(), "add_ref".into());
            m.insert("slug".into(), slug.into());
            m.insert("ref_name".into(), ref_name.into());
            insert_opt_str(&mut m, "ref_description", description);
            insert_opt_str(
                &mut m,
                "ref_content",
                read_text_arg(content, file, &mut stdin)?,
            );
            (None, None, Value::Object(m))
        }
        WsAction::SearchRefs { slug, query } => {
            let mut m = Map::new();
            m.insert("action".into(), "search_refs".into());
            insert_opt_str(&mut m, "slug", slug);
            insert_opt_str(&mut m, "query", query);
            (None, None, Value::Object(m))
        }
        WsAction::GetRef { ref_name, slug } => {
            let mut m = Map::new();
            m.insert("action".into(), "get_ref".into());
            m.insert("ref_name".into(), ref_name.into());
            insert_opt_str(&mut m, "slug", slug);
            (None, None, Value::Object(m))
        }
        WsAction::Compact { slug } => {
            let mut m = Map::new();
            m.insert("action".into(), "compact".into());
            insert_opt_str(&mut m, "slug", slug);
            (None, None, Value::Object(m))
        }
    };
    call_daemon_json(
        home,
        ns,
        scope_opt.as_deref(),
        cwd_opt.as_deref(),
        session_id,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(payload),
    )
    .await
}

pub async fn run_todo_action(
    home: &Path,
    ns: Option<&str>,
    session_id: Option<&str>,
    action: TodoAction,
) -> Result<Value> {
    let (scope_opt, payload) = match action {
        TodoAction::List {
            workstream,
            status,
            scope,
        } => {
            let mut m = Map::new();
            m.insert("action".into(), "list".into());
            insert_opt_str(&mut m, "workstream_id", workstream);
            insert_opt_str(&mut m, "status", status);
            insert_opt_str(&mut m, "scope", scope.clone());
            (scope, Value::Object(m))
        }
        TodoAction::Get { id } => {
            let mut m = Map::new();
            m.insert("action".into(), "get".into());
            m.insert("id".into(), id.into());
            (None, Value::Object(m))
        }
        TodoAction::Create {
            title,
            description,
            workstream,
            priority,
            status,
            blocker_reason,
            due_at,
            tags,
            scope,
        } => {
            let mut m = Map::new();
            m.insert("action".into(), "create".into());
            m.insert("title".into(), title.into());
            insert_opt_str(&mut m, "description", description);
            insert_opt_str(&mut m, "workstream_id", workstream);
            insert_opt_json(&mut m, "priority", priority.map(|p| json!(p)));
            insert_opt_str(&mut m, "status", status);
            insert_opt_str(&mut m, "blocker_reason", blocker_reason);
            insert_opt_str(&mut m, "due_at", due_at);
            insert_non_empty_vec(&mut m, "tags", tags);
            insert_opt_str(&mut m, "scope", scope.clone());
            (scope, Value::Object(m))
        }
        TodoAction::Update {
            id,
            title,
            description,
            status,
            priority,
            workstream,
            clear_workstream,
            blocker_reason,
            due_at,
            tags,
            scope,
            expected_revision,
        } => {
            let mut m = Map::new();
            m.insert("action".into(), "update".into());
            m.insert("id".into(), id.into());
            insert_opt_str(&mut m, "title", title);
            insert_opt_str(&mut m, "description", description);
            insert_opt_str(&mut m, "status", status);
            if let Some(p) = priority {
                m.insert("priority".into(), json!(p));
            }
            insert_opt_str(&mut m, "workstream_id", workstream);
            if clear_workstream {
                m.insert("clear_workstream".into(), Value::Bool(true));
            }
            insert_opt_str(&mut m, "blocker_reason", blocker_reason);
            insert_opt_str(&mut m, "due_at", due_at);
            insert_non_empty_vec(&mut m, "tags", tags);
            insert_opt_str(&mut m, "scope", scope.clone());
            insert_opt_str(&mut m, "expected_revision", expected_revision);
            (scope, Value::Object(m))
        }
        TodoAction::Delete { id } => {
            let mut m = Map::new();
            m.insert("action".into(), "delete".into());
            m.insert("id".into(), id.into());
            (None, Value::Object(m))
        }
    };
    call_daemon_json(
        home,
        ns,
        scope_opt.as_deref(),
        None,
        session_id,
        Method::POST,
        "/api/v1/todos/manage",
        Some(payload),
    )
    .await
}

pub async fn run_timeline_action(
    home: &Path,
    ns: Option<&str>,
    session_id: Option<&str>,
    action: TimelineAction,
) -> Result<Value> {
    let mut stdin = std::io::stdin();
    let TimelineAction::Log {
        summary,
        details,
        details_file,
        kind,
        commit_sha,
        workstream,
        todo_id,
        scope_id,
        no_workstream,
        files,
    } = action;
    let mut m = Map::new();
    m.insert("summary".into(), summary.into());
    m.insert("kind".into(), kind.into());
    insert_opt_str(
        &mut m,
        "details",
        read_text_arg(details, details_file, &mut stdin)?,
    );
    insert_opt_str(&mut m, "commit_sha", commit_sha);
    insert_opt_str(&mut m, "workstream_id", workstream);
    insert_opt_str(&mut m, "todo_id", todo_id);
    insert_opt_str(&mut m, "scope_id", scope_id);
    insert_opt_json(&mut m, "no_workstream", no_workstream.then_some(Value::Bool(true)));
    insert_non_empty_vec(&mut m, "files", files);
    call_daemon_json(
        home,
        ns,
        None,
        None,
        session_id,
        Method::POST,
        "/api/v1/timeline",
        Some(Value::Object(m)),
    )
    .await
}

pub async fn run_session_action(
    home: &Path,
    ns: Option<&str>,
    session_id: Option<&str>,
    action: SessionAction,
) -> Result<Value> {
    let SessionAction::Ack { reason } = action;
    let mut m = Map::new();
    insert_opt_str(&mut m, "reason", reason);
    insert_opt_str(&mut m, "session_id", session_id.map(ToString::to_string));
    call_daemon_json(
        home,
        ns,
        None,
        None,
        session_id,
        Method::POST,
        "/api/v1/sessions/ack",
        Some(Value::Object(m)),
    )
    .await
}

pub async fn run_learning_action(
    home: &Path,
    ns: Option<&str>,
    session_id: Option<&str>,
    action: LearningAction,
) -> Result<Value> {
    let mut stdin = std::io::stdin();
    match action {
        LearningAction::Capture {
            summary,
            details,
            details_file,
            learning_type,
            why,
            pattern_key,
            workstream,
            scope_id,
            related_files,
            suggested_targets,
        } => {
            let mut m = Map::new();
            m.insert("summary".into(), summary.into());
            m.insert("learning_type".into(), learning_type.into());
            insert_opt_str(
                &mut m,
                "details",
                read_text_arg(details, details_file, &mut stdin)?,
            );
            insert_opt_str(&mut m, "why_reusable", why);
            insert_opt_str(&mut m, "pattern_key", pattern_key);
            insert_opt_str(&mut m, "workstream_id", workstream);
            insert_opt_str(&mut m, "scope_id", scope_id);
            insert_non_empty_vec(&mut m, "related_files", related_files);
            insert_non_empty_vec(&mut m, "suggested_targets", suggested_targets);
            call_daemon_json(
                home,
                ns,
                None,
                None,
                session_id,
                Method::POST,
                "/api/v1/learnings",
                Some(Value::Object(m)),
            )
            .await
        }
        LearningAction::Get { id } => {
            call_daemon_json(
                home,
                ns,
                None,
                None,
                session_id,
                Method::GET,
                &format!("/api/v1/learnings/{}", id),
                None,
            )
            .await
        }
        LearningAction::List {
            status,
            learning_type,
            query,
            workstream,
            scope,
            limit,
            offset,
        } => {
            let mut qs = url::form_urlencoded::Serializer::new(String::new());
            qs.append_pair("status", &status);
            qs.append_pair("limit", &limit.to_string());
            qs.append_pair("offset", &offset.to_string());
            if let Some(lt) = learning_type.as_deref() {
                qs.append_pair("type", lt);
            }
            if let Some(q) = query.as_deref() {
                qs.append_pair("q", q);
            }
            if let Some(ws) = workstream.as_deref() {
                qs.append_pair("source_slug", ws);
            }
            if let Some(sc) = scope.as_deref() {
                qs.append_pair("scope", sc);
            }
            call_daemon_json(
                home,
                ns,
                scope.as_deref(),
                None,
                session_id,
                Method::GET,
                &format!("/api/v1/learnings?{}", qs.finish()),
                None,
            )
            .await
        }
        LearningAction::Archive {
            ids,
            learning_type,
            before,
            dl_prefix,
            status,
            scope,
            dry_run,
        } => {
            let mut m = Map::new();
            insert_non_empty_vec(&mut m, "ids", ids);
            insert_opt_str(&mut m, "learning_type", learning_type);
            insert_opt_str(&mut m, "before", before);
            insert_opt_str(&mut m, "dl_prefix", dl_prefix);
            insert_opt_str(&mut m, "status", status);
            insert_opt_str(&mut m, "scope", scope.clone());
            m.insert("dry_run".into(), Value::Bool(dry_run));
            call_daemon_json(
                home,
                ns,
                scope.as_deref(),
                None,
                session_id,
                Method::POST,
                "/api/v1/learnings/archive-batch",
                Some(Value::Object(m)),
            )
            .await
        }
    }
}

pub async fn run_reflect_action(
    home: &Path,
    ns: Option<&str>,
    session_id: Option<&str>,
    action: ReflectAction,
) -> Result<Value> {
    let mut stdin = std::io::stdin();
    let payload = match action {
        ReflectAction::List { status, limit } => {
            let mut m = Map::new();
            m.insert("action".into(), "list".into());
            insert_opt_str(&mut m, "status", status);
            m.insert("limit".into(), json!(limit));
            Value::Object(m)
        }
        ReflectAction::Scan => json!({ "action": "scan" }),
        ReflectAction::Apply { id } => json!({ "action": "apply", "id": id }),
        ReflectAction::Reject {
            id,
            archive_sources,
        } => json!({ "action": "reject", "id": id, "archive_sources": archive_sources }),
        ReflectAction::Propose { json_stdin } => {
            merge_json_reader(json!({ "action": "propose" }), json_stdin, &mut stdin)?
        }
    };
    call_daemon_json(
        home,
        ns,
        None,
        None,
        session_id,
        Method::POST,
        "/api/v1/reflections/manage",
        Some(payload),
    )
    .await
}

#[derive(Subcommand)]
pub enum DailyAction {
    /// List recent days with headlines, event counts, active workstreams, and archived sessions
    List {
        #[arg(long, default_value_t = 14)]
        days: usize,
        #[arg(long)]
        from: Option<String>,
        #[arg(long)]
        to: Option<String>,
        #[arg(long)]
        tz_offset: Option<i32>,
        #[arg(long)]
        scope: Option<String>,
    },
    /// Inspect a full Daily Dossier for a date or range (YYYY-MM-DD, today, yesterday, last-wednesday, 7d, FROM..TO)
    Get {
        #[arg(default_value = "today")]
        date: String,
        #[arg(long)]
        to: Option<String>,
        #[arg(long)]
        tz_offset: Option<i32>,
        #[arg(long)]
        scope: Option<String>,
    },
    /// Save or update a Daily Brief / personal journal note for a calendar date (synced via OpLog)
    Note {
        #[arg(default_value = "today")]
        date: String,
        #[arg(long)]
        headline: Option<String>,
        #[arg(long)]
        summary: Option<String>,
        #[arg(long)]
        summary_file: Option<PathBuf>,
        #[arg(long)]
        notes: Option<String>,
        #[arg(long)]
        notes_file: Option<PathBuf>,
        #[arg(long = "highlight")]
        highlights: Vec<String>,
        #[arg(long = "tag")]
        tags: Vec<String>,
        #[arg(long)]
        scope_id: Option<String>,
        #[arg(long)]
        tz_offset: Option<i32>,
        #[arg(long)]
        json_stdin: bool,
    },
    /// Incrementally archive local Antigravity, Codex, Claude Code, and Cursor transcripts into Layer 0 for Daily & Dream indexing
    SyncTranscripts {
        #[arg(long)]
        brain_dir: Option<String>,
        #[arg(long)]
        codex_sessions_dir: Option<String>,
        #[arg(long)]
        claude_projects_dir: Option<String>,
        #[arg(long)]
        cursor_projects_dir: Option<String>,
    },
}

pub async fn run_daily_action(
    home: &Path,
    ns: Option<&str>,
    session_id: Option<&str>,
    action: DailyAction,
) -> Result<Value> {
    let mut stdin = std::io::stdin();
    match action {
        DailyAction::List {
            days,
            from,
            to,
            tz_offset,
            scope,
        } => {
            let mut qs = vec![format!("days={}", days)];
            push_opt_qs_encoded(&mut qs, "from", from.as_deref());
            push_opt_qs_encoded(&mut qs, "to", to.as_deref());
            push_opt_qs_encoded(&mut qs, "tz_offset", tz_offset.map(|tz| tz.to_string()).as_deref());
            push_opt_qs_encoded(&mut qs, "scope", scope.as_deref());
            let path = format!("/api/v1/daily?{}", qs.join("&"));
            call_daemon_json(home, ns, scope.as_deref(), None, session_id, Method::GET, &path, None)
                .await
        }
        DailyAction::Get {
            date,
            to,
            tz_offset,
            scope,
        } => {
            let mut qs = Vec::new();
            if let Some(t) = to {
                qs.push(format!("to={}", url::form_urlencoded::byte_serialize(t.as_bytes()).collect::<String>()));
            }
            if let Some(tz) = tz_offset {
                qs.push(format!("tz_offset={}", tz));
            }
            if let Some(sc) = scope.as_deref() {
                qs.push(format!("scope={}", url::form_urlencoded::byte_serialize(sc.as_bytes()).collect::<String>()));
            }
            let encoded_date: String =
                url::form_urlencoded::byte_serialize(date.as_bytes()).collect();
            let path = if qs.is_empty() {
                format!("/api/v1/daily/{}", encoded_date)
            } else {
                format!("/api/v1/daily/{}?{}", encoded_date, qs.join("&"))
            };
            call_daemon_json(home, ns, scope.as_deref(), None, session_id, Method::GET, &path, None)
                .await
        }
        DailyAction::Note {
            date,
            headline,
            summary,
            summary_file,
            notes,
            notes_file,
            highlights,
            tags,
            scope_id,
            tz_offset,
            json_stdin,
        } => {
            let mut m = Map::new();
            insert_opt_str(&mut m, "headline", headline);
            let sum_val = read_text_arg(summary, summary_file, &mut stdin)?;
            insert_opt_str(&mut m, "summary", sum_val);
            let notes_val = read_text_arg(notes, notes_file, &mut stdin)?;
            insert_opt_str(&mut m, "user_notes", notes_val);
            insert_non_empty_vec(&mut m, "highlights", highlights);
            insert_non_empty_vec(&mut m, "tags", tags);
            insert_opt_str(&mut m, "scope_id", scope_id.clone());
            insert_opt_json(&mut m, "tz_offset", tz_offset.map(|tz| json!(tz)));
            let payload = merge_json_reader(Value::Object(m), json_stdin, &mut stdin)?;
            let encoded_date: String =
                url::form_urlencoded::byte_serialize(date.as_bytes()).collect();
            let path = format!("/api/v1/daily/{}", encoded_date);
            call_daemon_json(
                home,
                ns,
                scope_id.as_deref(),
                None,
                session_id,
                Method::PUT,
                &path,
                Some(payload),
            )
            .await
        }
        DailyAction::SyncTranscripts {
            brain_dir,
            codex_sessions_dir,
            claude_projects_dir,
            cursor_projects_dir,
        } => {
            let mut m = Map::new();
            insert_opt_str(&mut m, "brain_dir", brain_dir);
            insert_opt_str(&mut m, "codex_sessions_dir", codex_sessions_dir);
            insert_opt_str(&mut m, "claude_projects_dir", claude_projects_dir);
            insert_opt_str(&mut m, "cursor_projects_dir", cursor_projects_dir);
            call_daemon_json(
                home,
                ns,
                None,
                None,
                session_id,
                Method::POST,
                "/api/v1/transcripts/sync-local",
                Some(Value::Object(m)),
            )
            .await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use tempfile::tempdir;

    #[test]
    fn text_and_json_stdin_helpers_cover_inline_file_stdin_and_errors() {
        let mut empty = Cursor::new("");
        assert_eq!(
            read_text_arg(Some("inline".into()), None, &mut empty).unwrap(),
            Some("inline".into())
        );
        assert_eq!(read_text_arg(None, None, &mut empty).unwrap(), None);

        let mut from_stdin = Cursor::new("from-stdin-body");
        assert_eq!(
            read_text_arg(None, Some(PathBuf::from("-")), &mut from_stdin).unwrap(),
            Some("from-stdin-body".into())
        );

        let dir = tempdir().unwrap();
        let file_path = dir.path().join("doc.md");
        std::fs::write(&file_path, "# From Disk").unwrap();
        assert_eq!(
            read_text_arg(None, Some(file_path), &mut empty).unwrap(),
            Some("# From Disk".into())
        );

        let unchanged = merge_json_reader(json!({"a": 1}), false, &mut empty).unwrap();
        assert_eq!(unchanged, json!({"a": 1}));

        let mut patch = Cursor::new(r#"{"b": 2, "a": 9}"#);
        let merged = merge_json_reader(json!({"a": 1}), true, &mut patch).unwrap();
        assert_eq!(merged, json!({"a": 9, "b": 2}));

        let mut non_obj = Cursor::new(r#"[1, 2]"#);
        assert!(merge_json_reader(json!({}), true, &mut non_obj).is_err());

        for (raw, expected) in [
            ("0", 0),
            ("p0", 0),
            ("P0", 0),
            ("urgent", 0),
            ("critical", 0),
            ("1", 1),
            ("p1", 1),
            ("high", 1),
            ("2", 2),
            ("p2", 2),
            ("normal", 2),
            ("medium", 2),
            ("med", 2),
            ("3", 3),
            ("p3", 3),
            ("low", 3),
        ] {
            assert_eq!(parse_todo_priority(raw).unwrap(), expected);
        }
        assert!(parse_todo_priority("p9").is_err());

        // Host session ID auto-detection priority & fallback
        fn empty_env(_: &str) -> Option<String> {
            None
        }
        assert_eq!(
            resolve_cli_session_id_with(Some(" explicit-sid "), &empty_env).as_deref(),
            Some("explicit-sid")
        );
        assert_eq!(
            resolve_cli_session_id_with(None, &|k| {
                (k == "ANTIGRAVITY_CONVERSATION_ID").then(|| "agy-conv-123".into())
            })
            .as_deref(),
            Some("agy-conv-123")
        );
        assert_eq!(
            resolve_cli_session_id_with(None, &|k| {
                (k == "ANTIGRAVITY_SOURCE_METADATA")
                    .then(|| r#"{"tool":{"conversationId":"meta-conv-456"}}"#.into())
            })
            .as_deref(),
            Some("meta-conv-456")
        );
        assert_eq!(
            resolve_cli_session_id_with(None, &|k| {
                (k == "ANTIGRAVITY_SOURCE_METADATA")
                    .then(|| r#"{"conversationId":"top-conv-789"}"#.into())
            })
            .as_deref(),
            Some("top-conv-789")
        );
        assert_eq!(
            resolve_cli_session_id_with(None, &|k| {
                (k == "ANTIGRAVITY_SOURCE_METADATA").then(|| r#"{"tool":{}}"#.into())
            }),
            None
        );
        assert_eq!(
            resolve_cli_session_id_with(None, &|k| {
                (k == "ANTIGRAVITY_SOURCE_METADATA").then(|| "not-json".into())
            }),
            None
        );
        assert_eq!(resolve_cli_session_id_with(Some("  "), &empty_env), None);
    }
}
