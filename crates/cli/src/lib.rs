pub mod agent_cmds;
pub mod demo;
pub mod exporter;
pub mod installer;
pub mod remote_cmds;
pub mod updater;
pub mod vault_cmds;

pub use agent_cmds::{
    parse_todo_priority, write_line_safe, DailyAction, LearningAction, MemoryAction,
    ReflectAction, SessionAction, TimelineAction, TodoAction, WsAction,
};
pub use remote_cmds::{RemoteAction, TailscaleAction};
pub use vault_cmds::{ExportArgs, ImportArgs};
use agent_cmds::{print_stderr_line, print_stdout_line};

use anyhow::Result;
use clap::{Parser, Subcommand};
use http::Method;
use kernel_core::branding::DEFAULT_SPACE_ID;
use kernel_core::config::{resolve_home_dir, Config, SpaceConfig, SyncEncryptionMode};
use kernel_core::space::{
    list_space_configs, resolve_space, resolve_space_paths, validate_space_id,
    validate_space_layouts, ResolvedSpace,
};
use kernel_core::ops::ActorRef;
use kernel_core::scope::{build_scope_filter, resolve_project_scope, ScopeFilter};
use kernel_daemon::dream::{abort_dream, dream_status, prepare_dream};
use kernel_daemon::state::AppState;
use kernel_hooks::{
    format_host_hook_stdout, parse_host_hook_stdin, HookDaemonDecision, HookEventKind, HostKind,
};
use kernel_uds::UdsClient;
use kernel_search::eval_runner::{run_eval_suite, EvalRunFilter};
use kernel_search::{LocateRequest, NavigateRequest, Retriever, WhiteBoxRetriever};
use kernel_sync::crypto::{
    derive_key_from_passphrase, generate_key_bytes, key_fingerprint, resolve_key_path,
    write_key_file, SYNC_KEY_ENV,
};
use kernel_sync::{SyncEngine, SyncStatus};
use serde_json::json;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Parser)]
#[command(
    name = "chaosfold",
    version = kernel_core::branding::CLI_VERSION_LONG,
    about = "Chaosfold Local-First Multi-Agent Memory & Data CLI"
)]
pub struct Cli {
    /// Override home directory (default: ~/.chaosfold or CHAOSFOLD_HOME)
    #[arg(long, global = true)]
    pub home: Option<PathBuf>,

    /// Explicit storage space override (default: auto-routed from git remote / workspace path)
    #[arg(long = "space", visible_alias = "ns", global = true)]
    pub space: Option<String>,

    /// Explicit active session ID (overrides CHAOSFOLD_SESSION_ID; also used by `session ack`, `ingest-transcript`, and `dream search-transcripts`)
    #[arg(long = "session-id", global = true)]
    pub session_id: Option<String>,

    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Subcommand)]
pub enum Commands {
    /// Run the local daemon in the foreground
    #[command(visible_alias = "daemon")]
    Serve {
        /// Override localhost HTTP port (0 disables TCP HTTP listener)
        #[arg(long)]
        http_port: Option<u16>,
        /// Override built web UI directory (default: auto-discover web-ui/dist)
        #[arg(long)]
        ui_dir: Option<PathBuf>,
    },
    /// Launch a disposable demo Workbench with synthetic sample data (never touches ~/.chaosfold or host hooks)
    Demo {
        /// HTTP port to bind (0 selects an available ephemeral port)
        #[arg(long, default_value_t = 0)]
        port: u16,
        /// Do not automatically open a browser window
        #[arg(long)]
        no_open: bool,
        /// Seed the disposable demo workspace, print its JSON summary, and exit immediately
        #[arg(long)]
        seed_only: bool,
    },
    /// Print (and optionally open) the authenticated Workbench UI URL
    Ui {
        #[arg(long)]
        open: bool,
        /// Optional remote host or base URL (e.g. 100.x.y.z or https://node.ts.net)
        #[arg(long)]
        host: Option<String>,
    },
    /// Manage remote mobile/iPad access (Tailscale Serve + 60s single-use QR pairing)
    Remote {
        #[command(subcommand)]
        action: RemoteAction,
    },
    /// Show daemon status, replica identity, and entity counts
    Status,
    /// Unified fast hook entrypoint for Claude Code, Codex CLI, Cursor, and Antigravity
    Hook {
        /// Host: claude | codex | cursor | antigravity
        host: String,
        /// Event: session-start | user-prompt-submit | pre-invocation | post-tool-use | stop
        event: String,
        #[arg(long)]
        scope: Option<String>,
    },
    /// Graph-First recall: inspect init_set or expand specific memory nodes
    Navigate {
        start_ids: Vec<String>,
        #[arg(long)]
        depth: Option<u8>,
        #[arg(long)]
        include_inactive: bool,
        #[arg(long = "all")]
        include_all_children: bool,
        #[arg(long)]
        scope: Option<String>,
    },
    /// White-box search with term_doc_freq diagnostics
    Locate {
        #[arg(long)]
        query: Option<String>,
        #[arg(long)]
        file: Option<String>,
        #[arg(long)]
        symbol: Option<String>,
        #[arg(long)]
        pattern_key: Option<String>,
        #[arg(long)]
        asset_uri: Option<String>,
        #[arg(long = "scope")]
        scopes: Vec<String>,
        #[arg(long)]
        project_scope: Option<String>,
        /// Optional inclusive local start date filter (YYYY-MM-DD, today, yesterday, last-wednesday)
        #[arg(long)]
        from: Option<String>,
        /// Optional inclusive local end date filter (YYYY-MM-DD, today, yesterday)
        #[arg(long)]
        to: Option<String>,
        /// Optional timezone offset in minutes (default: machine local offset)
        #[arg(long)]
        tz_offset: Option<i32>,
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
    /// Episodic Daily Log: list recent days, inspect a day/range dossier, write Daily Notes, or sync local transcripts
    Daily {
        #[command(subcommand)]
        action: DailyAction,
    },
    /// Manage session persistence state (e.g. `chaosfold session ack` to cleanly dismiss Stop-hook reminders on casual Q&A)
    Session {
        #[command(subcommand)]
        action: SessionAction,
    },
    /// Read, upsert, or send recall feedback on curated Memory Graph nodes (and full `lrn_*` lookup)
    Memory {
        #[command(subcommand)]
        action: MemoryAction,
    },
    /// Inspect, bind, update, and attach reference files to task Workstreams (CLI-first)
    #[command(visible_alias = "workstream")]
    Ws {
        #[command(subcommand)]
        action: WsAction,
    },
    /// List, create, or update first-class Todos and blockers
    Todo {
        #[command(subcommand)]
        action: TodoAction,
    },
    /// Record milestones, decisions, and commits into the chronological Timeline
    Timeline {
        #[command(subcommand)]
        action: TimelineAction,
    },
    /// Capture or fetch full untruncated Learning Inbox entries
    Learning {
        #[command(subcommand)]
        action: LearningAction,
    },
    /// List, scan, create, apply, or reject offline Reflection proposals
    Reflect {
        #[command(subcommand)]
        action: ReflectAction,
    },
    /// Incrementally archive a raw host conversation JSONL file into cold Layer 0 storage
    IngestTranscript {
        path: PathBuf,
        #[arg(long, default_value = "auto")]
        host: String,
        #[arg(long)]
        workstream_id: Option<String>,
        #[arg(long, default_value = "")]
        cwd: String,
    },
    /// Permanently purge an archived conversation session (blobs + FTS + turns)
    PurgeTranscript {
        session_id: String,
    },
    /// Manage Mode 0/1 Dreaming (status, prepare bounded DreamPacket, or abort lease)
    Dream {
        #[command(subcommand)]
        action: DreamAction,
    },
    /// Register an external S3/R2/object-storage/HTTPS/file:// URL zero-copy
    AssetRegister {
        source_url: String,
        #[arg(long)]
        uri: Option<String>,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        description: Option<String>,
        #[arg(long)]
        virtual_path: Option<String>,
        #[arg(long = "link-memory")]
        link_memories: Vec<String>,
    },
    /// Manage zero-copy Data Asset index, smart virtual directory tree, candidates, and object browsing
    Asset {
        #[command(subcommand)]
        action: AssetAction,
    },
    /// Manage portable Control Plane Skill bundles (`SKILL.md` + scripts) across machines
    Skill {
        #[command(subcommand)]
        action: SkillAction,
    },
    /// Manage structured task artifacts (`@ws/<name>`, `data://shared/...`) with versioned ZSTD Parquet and DataFusion SQL evolution
    #[command(visible_alias = "fs")]
    Data {
        #[command(subcommand)]
        action: DataAction,
    },
    /// Manage declarative assertion-guarded Dynamic Views (`@ws/<name>`, `view://shared/<domain>/<name>`) over `chaosfold data` tables
    #[command(visible_alias = "views")]
    View {
        #[command(subcommand)]
        action: ViewAction,
    },
    /// Export active Space into a portable Markdown + INDEX.md Vault (Obsidian & coding-agent compatible)
    Export(ExportArgs),
    /// One-way import an Obsidian Vault, Chaosfold export, or Claude Code memory directory into the active Space
    Import(ImportArgs),
    /// Verify segment BLAKE3 integrity and Golden Invariant cache rebuild parity
    Doctor,
    /// Manage multi-machine Control Plane sync (Private Git mirror)
    Sync {
        #[command(subcommand)]
        action: SyncAction,
    },
    /// Inspect and manage the bounded L3 disk hydration cache (~/.chaosfold/cache/hydrated)
    Cache {
        #[command(subcommand)]
        action: CacheAction,
    },
    /// Inspect and sync the OpenDAL Data Plane (encrypted transcripts & tables)
    DataPlane {
        #[command(subcommand)]
        action: DataPlaneAction,
    },
    /// Run embedded Apache DataFusion unified read-only SQL, inspect catalog, or materialize Parquet
    Query {
        #[command(subcommand)]
        action: QueryAction,
    },
    /// Manage strictly isolated physical storage spaces (list, resolve, init)
    #[command(visible_alias = "ns", alias = "namespace")]
    Space {
        #[command(subcommand)]
        action: SpaceAction,
    },
    /// Export or import the complete environment configuration (config.toml + credentials.toml + sync.key) as a single Base64 string
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Manage project scopes (resolve, list, merge)
    Scope {
        #[command(subcommand)]
        action: ScopeAction,
    },
    /// Manage and run deterministic behavior/grounding regression eval cases
    Eval {
        #[command(subcommand)]
        action: EvalAction,
    },
    /// Inspect OpLog revision history for any memory key, workstream slug, or entity ID
    History {
        entity_id: String,
        #[arg(long, default_value_t = 30)]
        limit: usize,
    },
    /// Generate/install host plugin bundles globally or project-locally (--project <dir>)
    Install {
        #[arg(long)]
        claude: bool,
        #[arg(long)]
        codex: bool,
        #[arg(long)]
        antigravity: bool,
        #[arg(long)]
        cursor: bool,
        /// Enable or disable SSH git-remote probing for Cursor Remote-SSH Layer 0 sessions (default: off; pass `--cursor-ssh-probe` or `--cursor-ssh-probe=false`)
        #[arg(long, num_args = 0..=1, default_missing_value = "true", require_equals = true)]
        cursor_ssh_probe: Option<bool>,
        /// Install project-locally inside <dir> without touching global user configs
        #[arg(long)]
        project: Option<PathBuf>,
        /// Explicit scope_id to pin into project configs (auto-resolved from Git remote / folder by default)
        #[arg(long)]
        scope: Option<String>,
        /// Explicit CLI binary path/name to write into generated host configs (defaults to absolute executable path for global installs, bare `chaosfold` for `--project`)
        #[arg(long)]
        bin: Option<String>,
        /// Also append/update a Chaosfold section in `<project>/AGENTS.md` / `<project>/CLAUDE.md` (opt-in; off by default)
        #[arg(long)]
        write_agents_md: bool,
        #[arg(long)]
        out_dir: Option<PathBuf>,
        /// Output machine-readable JSON instead of the human-readable summary
        #[arg(long)]
        json: bool,
    },
    /// Cleanly remove only Chaosfold entries from global user configs or a target project (--project <dir>)
    Uninstall {
        #[arg(long)]
        claude: bool,
        #[arg(long)]
        codex: bool,
        #[arg(long)]
        antigravity: bool,
        #[arg(long)]
        cursor: bool,
        /// Target project directory (omit to uninstall from global user configs)
        #[arg(long)]
        project: Option<PathBuf>,
    },
    /// Check for updates and atomically update the local CLI/daemon binary from release repository
    Update {
        /// Only check remote latest version without downloading or modifying binaries
        #[arg(long)]
        check: bool,
        /// Install a specific release tag (e.g. `v0.1.0`) instead of `latest`
        #[arg(long)]
        tag: Option<String>,
        /// Reinstall even when the running version and git_sha already match `latest`
        #[arg(long)]
        force: bool,
        /// Override destination binary directory (default: directory of running `chaosfold` or `~/.local/bin`)
        #[arg(long)]
        install_dir: Option<PathBuf>,
        /// Optional release GitHub repository (`owner/name`; defaults to `CHAOSFOLD_RELEASE_REPO`, `config.toml`/`credentials.toml` `release_repo`, or default public channel)
        #[arg(long)]
        repo: Option<String>,
        /// Optional GitHub Fine-grained PAT override (defaults to `CHAOSFOLD_RELEASE_TOKEN` or `credentials.toml` `release_token`)
        #[arg(long)]
        token: Option<String>,
        /// Output machine-readable JSON instead of human-readable summary
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
pub enum DataAction {
    /// List structured artifacts under `@ws` (bound Workstream) or a `data://` prefix
    #[command(visible_alias = "list")]
    Ls {
        target: Option<String>,
        #[arg(long)]
        workstream: Option<String>,
        #[arg(long)]
        scope: Option<String>,
    },
    /// Save or evolve a structured artifact (`@ws/<name>` or `data://shared/<domain>/<name>`) from file, stdin, or SQL
    Put {
        target: String,
        /// Input file path (use `-` or omit when piping via stdin)
        #[arg(long)]
        file: Option<PathBuf>,
        /// Materialize directly from a read-only DataFusion SQL query
        #[arg(long)]
        sql: Option<String>,
        /// Optional input format override (`jsonl`, `csv`, `tsv`, `parquet`, `json`, `json-doc`)
        #[arg(long)]
        format: Option<String>,
        /// Optional key columns to merge/upsert incoming rows onto the previous snapshot into a new ZSTD Parquet version
        #[arg(long = "pk", value_delimiter = ',')]
        pk: Vec<String>,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        description: Option<String>,
        #[arg(long)]
        note: Option<String>,
        #[arg(long = "derived-from")]
        derived_from: Vec<String>,
        #[arg(long)]
        workstream: Option<String>,
        #[arg(long)]
        encrypt: bool,
        #[arg(long)]
        scope: Option<String>,
        /// Optional semantic dataset role (`intermediate`/`raw` suppresses view reminders; `deliverable` or `state` marks user-facing datasets)
        #[arg(long)]
        role: Option<String>,
    },
    /// Atomically save or evolve multiple structured datasets in one transaction with joint View assertion verification
    #[command(name = "put-batch")]
    PutBatch {
        /// JSON manifest file describing items (`[{"target":"...","file":"...","pk":[...]}, ...]`, or `-` for stdin)
        #[arg(long)]
        manifest: Option<PathBuf>,
        /// Repeatable `TARGET=FILE_PATH` pairs (e.g. `--item @ws/a=a.csv --item @ws/b=b.parquet`)
        #[arg(long = "item")]
        items: Vec<String>,
        #[arg(long)]
        workstream: Option<String>,
        #[arg(long)]
        scope: Option<String>,
    },
    /// Inspect full schema, column statistics, SQL table name, and version history of an artifact
    Stat {
        target: String,
        #[arg(long)]
        workstream: Option<String>,
    },
    /// Preview the top rows (or JSON value) of a structured artifact version
    Head {
        target: String,
        #[arg(long)]
        version: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[arg(long)]
        workstream: Option<String>,
    },
    /// Materialize an artifact version to local disk cache (`.parquet` / `.json`) for script consumption
    #[command(visible_alias = "materialize")]
    Get {
        target: String,
        #[arg(long)]
        version: Option<String>,
        /// Print only the local cached file path to stdout for shell/Python/Polars scripting
        #[arg(long)]
        materialize_path: bool,
        #[arg(long)]
        workstream: Option<String>,
    },
    /// Compute CPU schema, row-count, keyed-row, and numeric-column mean diff across two versions
    Diff {
        left: String,
        right: Option<String>,
        #[arg(long = "on", value_delimiter = ',')]
        on: Vec<String>,
        #[arg(long)]
        workstream: Option<String>,
    },
}

#[derive(Subcommand)]
pub enum ViewAction {
    /// Print the authoritative `view_v1` JSON schema contract (pass `--example` for a complete runnable spec)
    Schema {
        #[arg(long)]
        example: bool,
    },
    /// Generate a runnable `view_v1` JSON spec directly from one or more `chaosfold data` datasets
    Scaffold {
        /// One or more dataset URIs or `@ws/<name>` shorthands (max 8)
        #[arg(required = true)]
        targets: Vec<String>,
        /// Optional mount override (`ws` for Workstream sub-tab, `nav` for top-bar Views)
        #[arg(long)]
        mount: Option<String>,
        /// Optional hierarchical category path (e.g. `Engineering/Benchmarks`, max 4 levels)
        #[arg(long)]
        category: Option<String>,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        description: Option<String>,
        #[arg(long)]
        workstream: Option<String>,
        #[arg(long)]
        scope: Option<String>,
    },
    /// List active Dynamic Views (`@ws`, `@shared/<domain>`, or `view://...`)
    #[command(visible_alias = "list")]
    Ls {
        target: Option<String>,
        #[arg(long)]
        mount: Option<String>,
        #[arg(long)]
        workstream: Option<String>,
        #[arg(long)]
        scope: Option<String>,
        #[arg(long)]
        include_inactive: bool,
    },
    /// Validate, compile, run assertions (with Red-Flip Ban ratchet), and publish a Dynamic View
    Put {
        target: String,
        /// Path to ViewSpec JSON file (use `-` or omit when piping via stdin)
        #[arg(long)]
        file: Option<PathBuf>,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        description: Option<String>,
        /// Optional hierarchical category path (e.g. `Engineering/Benchmarks`, max 4 levels)
        #[arg(long)]
        category: Option<String>,
        /// Optional mount override (`nav` for top-bar Views, `ws` for Workstream sub-tab)
        #[arg(long)]
        mount: Option<String>,
        #[arg(long)]
        workstream: Option<String>,
        #[arg(long)]
        scope: Option<String>,
    },
    /// Assign or reorganize hierarchical smart categories on Dynamic Views (preserves updated_at & assertions)
    Classify {
        target: Option<String>,
        /// Hierarchical category path (e.g. `Engineering/Benchmarks`, max 4 levels)
        #[arg(long)]
        category: Option<String>,
        /// Read batch classification JSON from stdin (`{"items":[...],"rename_category":...}`)
        #[arg(long)]
        plan_stdin: bool,
        /// Rename/merge an existing category prefix (must be paired with `--rename-to`)
        #[arg(long)]
        rename_from: Option<String>,
        /// Destination category prefix for `--rename-from`
        #[arg(long)]
        rename_to: Option<String>,
        #[arg(long)]
        workstream: Option<String>,
    },
    /// Dry-run a draft ViewSpec (`--file <path|->`) or re-evaluate a saved View against live data
    Check {
        target: Option<String>,
        #[arg(long)]
        file: Option<PathBuf>,
        #[arg(long)]
        workstream: Option<String>,
        #[arg(long)]
        scope: Option<String>,
    },
    /// Inspect a saved View's metadata, ViewSpec JSON, and version provenance
    #[command(visible_alias = "inspect")]
    Get {
        target: String,
        #[arg(long)]
        workstream: Option<String>,
    },
    /// Temporarily pause a View without deleting its spec
    Disable {
        target: String,
        #[arg(long)]
        reason: Option<String>,
        #[arg(long)]
        workstream: Option<String>,
    },
    /// Re-enable a disabled View
    Enable {
        target: String,
        #[arg(long)]
        reason: Option<String>,
        #[arg(long)]
        workstream: Option<String>,
    },
    /// Retire a currently passing View with an immutable historical snapshot (blocked if assertions are failing)
    Deprecate {
        target: String,
        #[arg(long)]
        reason: Option<String>,
        #[arg(long)]
        replaced_by: Option<String>,
        #[arg(long)]
        workstream: Option<String>,
    },
}

#[derive(Subcommand)]
pub enum SkillAction {
    /// List portable Control Plane skill bundles (`skill://...`)
    #[command(visible_alias = "list")]
    Ls {
        #[arg(long)]
        query: Option<String>,
        #[arg(long)]
        scope: Option<String>,
        #[arg(long, default_value_t = 100)]
        limit: usize,
        /// Also include disabled and deprecated skills
        #[arg(long)]
        include_inactive: bool,
    },
    /// Package and save a skill directory (or `SKILL.md`) inline into the Control Plane
    Save {
        path: PathBuf,
        #[arg(long)]
        slug: Option<String>,
        #[arg(long)]
        uri: Option<String>,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        description: Option<String>,
        #[arg(long)]
        when_to_use: Option<String>,
        #[arg(long = "link-memory")]
        link_memories: Vec<String>,
        /// Materialize into ~/.chaosfold/cache/skills/<slug> and remove any host skills/ symlink or copy
        #[arg(long)]
        detach_host: bool,
        #[arg(long)]
        scope: Option<String>,
    },
    /// Materialize a portable skill bundle into local cache (`chmod +x` on scripts)
    #[command(visible_alias = "materialize")]
    Use {
        target: String,
        #[arg(long)]
        subpath: Option<String>,
        /// Print only the materialized local directory (or subpath) to stdout for shell scripting
        #[arg(long)]
        path_only: bool,
        #[arg(long)]
        scope: Option<String>,
    },
    /// Push in-place edits from a materialized cache (or explicit `--path`) back to the Control Plane
    Push {
        target: String,
        #[arg(long)]
        path: Option<PathBuf>,
        #[arg(long)]
        scope: Option<String>,
    },
    /// Read a skill's metadata and `SKILL.md` (or `--file <rel_path>`) without materializing to disk
    Inspect {
        target: String,
        #[arg(long)]
        file: Option<String>,
        #[arg(long)]
        scope: Option<String>,
    },
    /// Temporarily pause a skill (hides from default `ls`/routing, blocks `use`, and purges local cache)
    Disable {
        target: String,
        #[arg(long)]
        reason: Option<String>,
        #[arg(long)]
        scope: Option<String>,
    },
    /// Re-enable a disabled or deprecated skill back to active `verified` status
    Enable {
        target: String,
        #[arg(long)]
        scope: Option<String>,
    },
    /// Permanently retire a superseded/obsolete skill without losing Control Plane lineage
    Deprecate {
        target: String,
        #[arg(long)]
        reason: Option<String>,
        #[arg(long)]
        replaced_by: Option<String>,
        #[arg(long)]
        scope: Option<String>,
    },
}

#[derive(Subcommand)]
pub enum AssetAction {
    /// Inspect the smart multi-level virtual directory tree (never moves physical files)
    Tree {
        #[arg(long)]
        query: Option<String>,
        #[arg(long)]
        kind: Option<String>,
        /// Also include `skill` bundles in the tree (skills are managed via `chaosfold skill` by default)
        #[arg(long)]
        include_skills: bool,
        /// Also include disabled and deprecated assets
        #[arg(long)]
        include_inactive: bool,
    },
    /// Assign or move an asset in the logical virtual directory tree (never moves physical files)
    Classify {
        asset_id: String,
        #[arg(long)]
        virtual_path: String,
    },
    /// Rename or move an entire virtual directory subtree (logical only)
    RenameFolder {
        #[arg(long)]
        from: String,
        #[arg(long)]
        to: String,
    },
    /// List passively discovered unindexed data-file candidates from agent sessions
    Candidates {
        #[arg(long, default_value = "pending")]
        status: String,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// Dismiss a discovered data-file candidate
    DismissCandidate {
        path: String,
    },
    /// List entries inside a local directory or object-storage prefix asset zero-copy
    Objects {
        asset_id: String,
        #[arg(long)]
        prefix: Option<String>,
        #[arg(long, default_value_t = 100)]
        limit: usize,
    },
    /// Register an external local or cloud dataset (or portable inline skill bundle) into the Data Panel
    Register {
        source_url: String,
        #[arg(long)]
        uri: Option<String>,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        description: Option<String>,
        #[arg(long)]
        virtual_path: Option<String>,
        #[arg(long)]
        when_to_use: Option<String>,
        #[arg(long = "link-memory")]
        link_memories: Vec<String>,
        /// Pack SKILL.md and companion scripts/references inline into asset.schema.files for cross-machine sync
        #[arg(long)]
        inline_bundle: bool,
        /// Optional target scope_id (defaults to existing asset's scope on update, or active workspace scope)
        #[arg(long)]
        scope: Option<String>,
        #[arg(long)]
        json_stdin: bool,
    },
    /// Update semantic Data Card fields (`description`, `when_to_use`, `access_recipe`, `virtual_path`, `--link-memory`)
    Describe {
        asset_id: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        description: Option<String>,
        #[arg(long)]
        virtual_path: Option<String>,
        #[arg(long)]
        when_to_use: Option<String>,
        #[arg(long)]
        access_recipe: Option<String>,
        #[arg(long = "link-memory")]
        link_memories: Vec<String>,
        #[arg(long)]
        json_stdin: bool,
    },
    /// Discover cataloged assets matching a query/kind
    Discover {
        #[arg(long)]
        query: Option<String>,
        #[arg(long)]
        kind: Option<String>,
        /// Also include `skill` bundles (skills are managed via `chaosfold skill` by default)
        #[arg(long)]
        include_skills: bool,
        /// Also include disabled and deprecated assets
        #[arg(long)]
        include_inactive: bool,
    },
    /// Inspect an asset's Data Card, linked memories, health, or materialize an inline skill bundle to local cache
    Access {
        asset_id: String,
        #[arg(long)]
        subpath: Option<String>,
        /// Materialize an inline skill bundle (`skill://...`) to `<space_cache>/skills/<slug>/` (`chmod +x` on scripts) and return `local_dir`
        #[arg(long)]
        materialize: bool,
    },
    /// Re-probe an external asset's source metadata and health status
    Refresh {
        asset_id: String,
    },
    /// Temporarily pause an asset (hides from default catalog/SQL discovery while keeping metadata intact)
    Disable {
        asset_id: String,
        #[arg(long)]
        reason: Option<String>,
    },
    /// Re-enable a disabled or deprecated asset back to active `verified` status
    Enable {
        asset_id: String,
    },
    /// Permanently retire a superseded or obsolete asset without losing lineage
    Deprecate {
        asset_id: String,
        #[arg(long)]
        reason: Option<String>,
        #[arg(long)]
        replaced_by: Option<String>,
    },
}

#[derive(Subcommand)]
pub enum SyncAction {
    /// Configure Private Git Control Plane sync and run an initial sync
    Init {
        /// Private Git repository URL (HTTPS or SSH)
        #[arg(long)]
        git: String,
        /// Target branch name
        #[arg(long, default_value = "main")]
        branch: String,
        /// Background change-check interval in seconds (default: 60)
        #[arg(long, default_value_t = 60)]
        interval: u64,
        /// Enable optional XChaCha20-Poly1305 client-side encryption (default: off)
        #[arg(long)]
        encrypt: bool,
        /// Write config.toml without running an immediate sync
        #[arg(long)]
        no_initial_sync: bool,
    },
    /// Configure gitless Object-Storage (S3-compatible / R2 / FS) Control Plane sync via OpenDAL
    InitOpendal {
        /// Optional mount name in [mounts.<name>] / credentials.toml
        #[arg(long, default_value = "")]
        mount: String,
        /// Provider (s3 | r2 | fs); inherited from mount when omitted
        #[arg(long, default_value = "")]
        provider: String,
        /// Bucket name; inherited from mount when omitted
        #[arg(long, default_value = "")]
        bucket: String,
        /// Region; inherited from mount when omitted
        #[arg(long, default_value = "")]
        region: String,
        /// Endpoint URL; inherited from mount when omitted
        #[arg(long, default_value = "")]
        endpoint: String,
        /// Object key prefix / directory root (e.g. "control-plane")
        #[arg(long, default_value = "control-plane")]
        root: String,
        /// Background change-check interval in seconds (default: 60)
        #[arg(long, default_value_t = 60)]
        interval: u64,
        /// Enable XChaCha20-Poly1305 client-side encryption
        #[arg(long)]
        encrypt: bool,
        /// Optional sync key file path (supports ~/... or absolute path to share a key across spaces)
        #[arg(long)]
        key_file: Option<String>,
        /// Write config.toml without running an immediate sync
        #[arg(long)]
        no_initial_sync: bool,
    },
    /// Show multi-machine sync configuration and latest status
    Status,
    /// Run a Control Plane sync immediately
    Now {
        /// Force full mirror reconciliation instead of cheap change-only short-circuit
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        force: bool,
    },
    /// Compact Control Plane OpLog segments into a chunked baseline snapshot and GC superseded segments
    Compact {
        /// Compact local store/ops into a local snapshot without touching any remote
        #[arg(long)]
        local_only: bool,
        /// Immediately delete superseded remote segments without waiting for compact_gc_grace_secs
        #[arg(long)]
        prune_now: bool,
    },
    /// Generate a 32-byte XChaCha20-Poly1305 sync key file (chmod 600)
    Keygen {
        /// Overwrite an existing sync key file
        #[arg(long)]
        force: bool,
        /// Derive deterministic 32-byte key from a user-chosen passphrase instead of random bytes
        #[arg(long)]
        passphrase: Option<String>,
    },
    /// Disable automatic Control Plane sync while preserving local data
    Disable,
}

#[derive(Subcommand)]
pub enum ConfigAction {
    /// Export config.toml, credentials.toml, and sync.key(s) as a single URL-safe Base64 string ('cfg1_...' or 'cfge1_...')
    Export {
        /// Optional passphrase to XChaCha20-Poly1305 encrypt the exported string ('cfge1_...')
        #[arg(long)]
        passphrase: Option<String>,
        /// Output JSON summary instead of bare single-line Base64 token
        #[arg(long)]
        json: bool,
    },
    /// Import a Base64 config bundle string ('cfg1_...' or 'cfge1_...') into --home / ~/.chaosfold
    Import {
        /// Base64 string output by `chaosfold config export`
        bundle: Option<String>,
        /// Read bundle string from file or '-' for stdin
        #[arg(long)]
        file: Option<PathBuf>,
        /// Passphrase when importing an encrypted 'cfge1_...' bundle
        #[arg(long)]
        passphrase: Option<String>,
        /// Allow overwriting existing config.toml, credentials.toml, or sync.key files
        #[arg(long)]
        force: bool,
        /// Optional device_label override for the target machine
        #[arg(long)]
        device_label: Option<String>,
    },
}

#[derive(Subcommand)]
pub enum CacheAction {
    /// Show L3 disk cache usage, budget, and cached entries
    Status,
    /// Pin a cached object (by cache_key or asset_id) to exempt it from LRU eviction
    Pin {
        target: String,
    },
    /// Unpin a cached object so it can be evicted by LRU
    Unpin {
        target: String,
    },
    /// Evict unpinned L3 cache entries (over budget, or all unpinned with --force-unpinned)
    Prune {
        #[arg(long)]
        force_unpinned: bool,
    },
}

#[derive(Subcommand)]
pub enum DataPlaneAction {
    /// Show Personal Data Plane configuration, encryption key readiness, and hydration counts
    Status,
    /// Sync encrypted Layer 0 cold transcripts and crystallized tables.db snapshots
    Sync {
        #[arg(long, conflicts_with = "tables_only")]
        transcripts_only: bool,
        #[arg(long)]
        tables_only: bool,
        /// Force re-upload of local transcripts/tables/artifacts to the current Data Plane prefix and encryption key
        #[arg(long)]
        rekey: bool,
    },
}

#[derive(Subcommand)]
pub enum QueryAction {
    /// List all queryable DataFusion catalog sources (tables.db + local & cloud Parquet/CSV/JSONL)
    Catalog,
    /// Execute a strictly read-only analytical SQL query via embedded DataFusion
    Sql {
        sql: String,
        #[arg(long, default_value_t = 200)]
        limit: usize,
        #[arg(long)]
        engine: Option<String>,
        #[arg(long = "asset")]
        assets: Vec<String>,
    },
    /// Materialize a SQL query into immutable ZSTD Parquet on the Data Plane with CPU assertions
    Materialize {
        sql: String,
        #[arg(long)]
        slug: Option<String>,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        virtual_path: Option<String>,
        #[arg(long)]
        min_rows: Option<usize>,
    },
}

#[derive(Subcommand)]
pub enum SpaceAction {
    /// List configured storage spaces and their isolated paths
    List,
    /// Resolve which space owns a given directory or Git repository
    Resolve {
        #[arg(default_value = ".")]
        path: PathBuf,
    },
    /// Create or update a strictly isolated storage space in global config.toml
    Init {
        /// Unique lowercase space ID (e.g. work, research)
        name: String,
        /// Optional human-readable display label
        #[arg(long)]
        label: Option<String>,
        /// Optional unified root directory (memory_dir and data_dir both default here)
        #[arg(long)]
        root_dir: Option<String>,
        /// Optional dedicated Control Plane (memory/OpLog/index) directory
        #[arg(long)]
        memory_dir: Option<String>,
        /// Optional dedicated Data Panel (blobs/tables/hydrated cache) directory
        #[arg(long)]
        data_dir: Option<String>,
        /// Optional explicit credentials file path (mode 0600); defaults to partitioned global credentials.toml
        #[arg(long)]
        credentials_file: Option<String>,
        /// Git remote prefix rule(s) to route into this space (repeatable, e.g. git.example.com/ai)
        #[arg(long = "git-remote")]
        git_remotes: Vec<String>,
        /// Local workspace path rule(s) to route into this space (repeatable, e.g. ~/work/corp/**)
        #[arg(long = "path")]
        paths: Vec<String>,
        /// Tie-break priority when rules have equal specificity
        #[arg(long, default_value_t = 0)]
        priority: i32,
    },
}

#[derive(Subcommand)]
pub enum ScopeAction {
    /// Resolve the deterministic logical project scope for a directory
    Resolve {
        #[arg(default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        scope: Option<String>,
    },
    /// List all scopes and entity counts
    List,
    /// Merge all entities from one scope into another (idempotent OpLog op)
    Merge {
        #[arg(long)]
        from: String,
        #[arg(long)]
        to: String,
    },
}

#[derive(Subcommand)]
pub enum EvalAction {
    /// List eval cases and latest verdicts (supports --query, --source-memory, --tag, --limit, --offset)
    List {
        #[arg(long)]
        query: Option<String>,
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        tag: Option<String>,
        #[arg(long)]
        source_memory: Option<String>,
        #[arg(long)]
        limit: Option<usize>,
        #[arg(long)]
        offset: Option<usize>,
        #[arg(long)]
        scope: Option<String>,
    },
    /// Fetch a single eval case by slug or `evl_*` ID
    Get {
        case_id: String,
    },
    /// Record a new eval case
    Record {
        #[arg(long)]
        case_id: String,
        #[arg(long)]
        question: String,
        #[arg(long, default_value = "")]
        answer: String,
        #[arg(long = "required")]
        required_facts: Vec<String>,
        #[arg(long = "forbidden")]
        forbidden_facts: Vec<String>,
        #[arg(long = "source-memory")]
        source_memory_ids: Vec<String>,
        #[arg(long = "tag")]
        tags: Vec<String>,
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        scope: Option<String>,
    },
    /// Update an existing eval case (preserves diagnostics/recall_surface; supports --json-stdin)
    Update {
        case_id: String,
        #[arg(long)]
        question: Option<String>,
        #[arg(long)]
        answer: Option<String>,
        #[arg(long = "required")]
        required_facts: Vec<String>,
        #[arg(long = "forbidden")]
        forbidden_facts: Vec<String>,
        #[arg(long = "retire-claim")]
        retire_claims: Vec<String>,
        #[arg(long = "source-memory")]
        source_memory_ids: Vec<String>,
        #[arg(long = "tag")]
        tags: Vec<String>,
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        json_stdin: bool,
    },
    /// Run targeted (or explicit --full-suite) deterministic regression evals
    Run {
        #[arg(long = "case-id")]
        case_ids: Vec<String>,
        #[arg(long)]
        source_memory_id: Option<String>,
        #[arg(long)]
        tag: Option<String>,
        #[arg(long)]
        scope: Option<String>,
        #[arg(long)]
        full_suite: bool,
    },
}

#[derive(Subcommand)]
pub enum DreamAction {
    /// Show undreamed conversation backlog, active lease, and recent dream runs
    Status,
    /// Probe local machine, NVM/Homebrew, and IDE extensions for headless AutoDream CLI runners
    Probe,
    /// Acquire a dream lease and output a bounded DreamPacket JSON
    Prepare {
        #[arg(long, default_value = "cli")]
        executor: String,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        max_chars: Option<usize>,
    },
    /// Commit dream proposals and advance watermarks atomically (supports --json-stdin)
    Complete {
        #[arg(long)]
        run_id: Option<String>,
        #[arg(long)]
        notes: Option<String>,
        #[arg(long)]
        json_stdin: bool,
    },
    /// Release an active dream lease without advancing session watermarks
    Abort {
        run_id: String,
        #[arg(long, default_value = "")]
        notes: String,
    },
    /// Read bounded raw turns from an archived Layer 0 transcript session
    ReadTranscript {
        session_id: String,
        #[arg(long, default_value_t = 0)]
        from_turn: usize,
        #[arg(long, default_value_t = 30)]
        limit: usize,
    },
    /// Search archived cold Layer 0 transcripts via FTS5
    SearchTranscripts {
        query: String,
        #[arg(long, default_value_t = 15)]
        limit: usize,
    },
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
                let abs = std::fs::canonicalize(&p).unwrap_or(p);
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

pub fn build_data_put_batch_items(
    manifest: Option<PathBuf>,
    cli_items: &[String],
    stdin: &mut dyn Read,
) -> Result<Vec<serde_json::Value>> {
    let mut out = Vec::new();
    if let Some(mpath) = manifest {
        let (raw, base_dir) = if mpath == Path::new("-") {
            let mut txt = String::new();
            stdin.read_to_string(&mut txt)?;
            (txt, std::env::current_dir().unwrap_or_default())
        } else {
            let abs = std::fs::canonicalize(&mpath).unwrap_or(mpath);
            let txt = std::fs::read_to_string(&abs)?;
            (txt, abs.parent().unwrap_or(Path::new(".")).to_path_buf())
        };
        let parsed: serde_json::Value = serde_json::from_str(&raw)?;
        let arr = if let Some(a) = parsed.as_array() {
            a.clone()
        } else if let Some(a) = parsed.get("items").and_then(serde_json::Value::as_array) {
            a.clone()
        } else {
            anyhow::bail!("manifest JSON must be an array of items or an object with an `items` array");
        };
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
            out.push(item);
        }
    }
    for spec in cli_items {
        let Some((target, file_part)) = spec.split_once('=') else {
            anyhow::bail!("invalid --item '{}' (expected TARGET=FILE_PATH)", spec);
        };
        let target = target.trim();
        let file_part = file_part.trim();
        if target.is_empty() || file_part.is_empty() {
            anyhow::bail!("invalid --item '{}' (both target and file path must be non-empty)", spec);
        }
        let p = PathBuf::from(file_part);
        let abs = std::fs::canonicalize(&p).unwrap_or(p);
        out.push(json!({
            "target": target,
            "path": abs.to_string_lossy().to_string(),
        }));
    }
    if out.is_empty() {
        anyhow::bail!("chaosfold data put-batch requires --manifest <file|-> and/or --item <target=file>");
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

fn empty_hook_decision() -> HookDaemonDecision {
    HookDaemonDecision {
        inject_context: None,
        reminder: None,
        touched_count: 0,
    }
}

fn resolve_active_space(home: &Path, explicit_sp: Option<&str>) -> Result<ResolvedSpace> {
    let cwd = std::env::current_dir().unwrap_or_default();
    agent_cmds::resolve_cli_space(home, explicit_sp, &cwd)
}

pub(crate) fn open_browser_url(url: &str) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(url).spawn();
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

pub fn format_ui_url(
    port: u64,
    token: &str,
    space: &str,
    host_override: Option<&str>,
) -> String {
    let base = match host_override {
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
    };
    if space == DEFAULT_SPACE_ID {
        format!("{}/?token={}", base, token)
    } else {
        format!("{}/?token={}&space={}", base, token, space)
    }
}

/// Execute a parsed CLI invocation and return the desired process exit code.
pub async fn run_cli(cli: Cli) -> Result<i32> {
    let home = resolve_home_dir(cli.home.as_deref());
    let explicit_ns = cli.space;
    let explicit_sid = cli.session_id;

    match cli.command {
        Commands::Serve { http_port, ui_dir } => {
            kernel_daemon::run_daemon_with_ui(&home, http_port, ui_dir.as_deref()).await?;
        }
        Commands::Demo {
            port,
            no_open,
            seed_only,
        } => {
            demo::run_demo_command(port, no_open, seed_only).await?;
        }
        Commands::Space { action } => {
            let out = match action {
                SpaceAction::List => {
                    let client = UdsClient::new(&home);
                    if client.healthz().await {
                        let (_, v) = client
                            .request(Method::GET, "/api/v1/spaces", None, None, None)
                            .await?;
                        v
                    } else {
                        let cfg = Config::load_or_default(&home);
                        let listed = list_space_configs(&home, &cfg);
                        let rows: Vec<serde_json::Value> = listed
                            .into_iter()
                            .map(|(id, p)| {
                                let eff = cfg.effective_for_space(&id);
                                let (git_remotes, paths) = cfg
                                    .spaces
                                    .get(&id)
                                    .map(|n| (n.git_remotes.clone(), n.paths.clone()))
                                    .unwrap_or_default();
                                json!({
                                    "id": id,
                                    "label": p.label,
                                    "memory_dir": p.memory_dir,
                                    "data_dir": p.data_dir,
                                    "git_remotes": git_remotes,
                                    "paths": paths,
                                    "sync_enabled": eff.sync.enabled && eff.sync.backend != "none",
                                    "data_plane_mode": eff.data_plane.mode,
                                    "loaded": false,
                                })
                            })
                            .collect();
                        json!({
                            "active_space": resolve_active_space(&home, explicit_ns.as_deref())
                                .map(|r| r.space)
                                .unwrap_or_else(|_| DEFAULT_SPACE_ID.to_string()),
                            "spaces": rows,
                        })
                    }
                }
                SpaceAction::Resolve { path } => {
                    let cfg = Config::load_or_default(&home);
                    let resolved = resolve_space(&home, &cfg, &path, explicit_ns.as_deref())
                        .map_err(|e| anyhow::anyhow!(e))?;
                    serde_json::to_value(resolved)?
                }
                SpaceAction::Init {
                    name,
                    label,
                    root_dir,
                    memory_dir,
                    data_dir,
                    credentials_file,
                    git_remotes,
                    paths,
                    priority,
                } => {
                    validate_space_id(&name).map_err(|e| anyhow::anyhow!(e))?;
                    let mut cfg = Config::load_or_default(&home);
                    let mut entry = cfg.spaces.get(&name).cloned().unwrap_or_default();
                    if let Some(l) = label {
                        entry.label = l;
                    }
                    if let Some(r) = root_dir {
                        entry.root_dir = r;
                    }
                    if let Some(m) = memory_dir {
                        entry.memory_dir = m;
                    }
                    if let Some(d) = data_dir {
                        entry.data_dir = d;
                    }
                    if let Some(c) = credentials_file {
                        entry.credentials_file = c;
                    }
                    if !git_remotes.is_empty() {
                        entry.git_remotes = git_remotes;
                    }
                    if !paths.is_empty() {
                        entry.paths = paths;
                    }
                    entry.priority = priority;
                    cfg.spaces.insert(name.clone(), entry);
                    validate_space_layouts(&home, &cfg).map_err(|e| anyhow::anyhow!(e))?;
                    let sp_paths = resolve_space_paths(&home, &cfg, &name)
                        .expect("inserted space must resolve");
                    std::fs::create_dir_all(&sp_paths.memory_dir)?;
                    std::fs::create_dir_all(&sp_paths.data_dir)?;
                    cfg.save(&home)?;
                    json!({
                        "ok": true,
                        "space": sp_paths,
                    })
                }
            };
            print_stdout_line(&serde_json::to_string_pretty(&out)?);
        }
        Commands::Ui { open, host } => {
            let resolved_ns = resolve_active_space(&home, explicit_ns.as_deref())?;
            let client = agent_cmds::uds_client_for_space(&home, &resolved_ns.space);
            client.ensure_daemon_running().await?;
            let (_, st) = client
                .request(Method::GET, "/api/v1/status", None, None, None)
                .await?;
            let port = match st.get("http_port").and_then(|v| v.as_u64()) {
                Some(p) => p,
                None => kernel_core::branding::DEFAULT_HTTP_PORT as u64,
            };
            let token_path = home.join("run").join("auth.token");
            let token = std::fs::read_to_string(&token_path)
                .unwrap_or_default()
                .trim()
                .to_string();
            let url = format_ui_url(port, &token, &resolved_ns.space, host.as_deref());
            print_stdout_line(&url);
            if open {
                open_browser_url(&url);
            }
        }
        Commands::Remote { action } => {
            remote_cmds::run_remote_action(&home, explicit_ns.as_deref(), action).await?;
        }
        Commands::Status => {
            let resolved_ns = resolve_active_space(&home, explicit_ns.as_deref())?;
            let client = agent_cmds::uds_client_for_space(&home, &resolved_ns.space);
            if client.healthz().await {
                let (_, val) = client
                    .request(Method::GET, "/api/v1/status", None, None, None)
                    .await?;
                print_stdout_line(&serde_json::to_string_pretty(&val)?);
            } else {
                let store = agent_cmds::open_cli_store(&home, &resolved_ns)?;
                let counts = store.table_counts()?;
                print_stdout_line(&
                    serde_json::to_string_pretty(&json!({
                        "daemon_running": false,
                        "version": kernel_core::branding::APP_VERSION,
                        "git_sha": kernel_core::branding::BUILD_GIT_SHA,
                        "space": resolved_ns.space,
                        "home": store.home(),
                        "memory_dir": store.home(),
                        "data_dir": store.data_dir(),
                        "replica": store.replica(),
                        "counts": counts,
                        "init_memory_count": store.graph().init_keys.len(),
                    }))?
                );
            }
        }
        Commands::Hook { host, event, scope } => {
            let host_kind = HostKind::parse(&host)?;
            let event_kind = HookEventKind::parse(&event)?;
            let mut raw = String::new();
            let _ = std::io::stdin().read_to_string(&mut raw);
            let mut normalized = parse_host_hook_stdin(host_kind, event_kind, &raw);
            let resolved_scope = scope
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .unwrap_or_else(|| {
                    resolve_project_scope(Path::new(&normalized.cwd), None).scope_id
                });
            normalized.scope_id = Some(resolved_scope.clone());
            let resolved_sp_id = agent_cmds::resolve_cli_space(
                &home,
                explicit_ns.as_deref(),
                Path::new(&normalized.cwd),
            )
            .map(|r| r.space)
            .unwrap_or_else(|_| DEFAULT_SPACE_ID.to_string());

            let client = UdsClient::new(&home)
                .with_space(&resolved_sp_id)
                .with_scope(&resolved_scope)
                .with_cwd(&normalized.cwd);
            let decision: HookDaemonDecision = if client.ensure_daemon_running().await.is_ok() {
                match client
                    .request(
                        Method::POST,
                        "/api/v1/hooks",
                        Some(serde_json::to_value(&normalized)?),
                        Some(&normalized.session_id),
                        None,
                    )
                    .await
                {
                    Ok((_, v)) => serde_json::from_value(v).unwrap_or_else(|_| empty_hook_decision()),
                    Err(_) => empty_hook_decision(),
                }
            } else {
                empty_hook_decision()
            };

            let out = format_host_hook_stdout(host_kind, event_kind, &decision);
            print_stdout_line(&serde_json::to_string(&out)?);
        }
        Commands::Navigate {
            start_ids,
            depth,
            include_inactive,
            include_all_children,
            scope,
        } => {
            let resolved_ns = resolve_active_space(&home, explicit_ns.as_deref())?;
            let client = agent_cmds::uds_client_for_space(&home, &resolved_ns.space);
            let out = if client.healthz().await {
                let sid = agent_cmds::resolve_cli_session_id(explicit_sid.as_deref());
                let cwd = std::env::current_dir().map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
                let body = json!({
                    "start_ids": start_ids,
                    "depth": depth,
                    "include_inactive": include_inactive,
                    "include_all_children": include_all_children,
                    "scope": scope.as_deref().unwrap_or("all"),
                    "session_id": sid,
                });
                let req_client = client.with_cwd(&cwd);
                let (_, val) = req_client.request(Method::POST, "/api/v1/memories/navigate", Some(body), sid.as_deref(), None).await?;
                val
            } else {
                let store = agent_cmds::open_cli_store(&home, &resolved_ns)?;
                let scope_filter = scope.as_deref().map(|s| {
                    build_scope_filter(s, store.config().scope_mode, Some(s))
                });
                let ret = WhiteBoxRetriever::new(&store);
                let nav_req = NavigateRequest {
                    start_ids,
                    depth,
                    include_inactive,
                    include_all_children,
                    scope: scope_filter,
                    ..Default::default()
                };
                let resp = ret.navigate(nav_req)?;
                serde_json::to_value(resp)?
            };
            print_stdout_line(&serde_json::to_string_pretty(&out)?);
        }
        Commands::Locate {
            query,
            file,
            symbol,
            pattern_key,
            asset_uri,
            scopes,
            project_scope,
            from,
            to,
            tz_offset,
            limit,
        } => {
            let resolved_ns = resolve_active_space(&home, explicit_ns.as_deref())?;
            let client = agent_cmds::uds_client_for_space(&home, &resolved_ns.space);
            let out = if client.healthz().await {
                let sid = agent_cmds::resolve_cli_session_id(explicit_sid.as_deref());
                let cwd = std::env::current_dir().map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
                let body = json!({
                    "query": query,
                    "file": file,
                    "symbol": symbol,
                    "pattern_key": pattern_key,
                    "asset_uri": asset_uri,
                    "scopes": scopes,
                    "limit": limit,
                    "scope": project_scope.as_deref().unwrap_or("all"),
                    "from": from,
                    "to": to,
                    "tz_offset": tz_offset,
                    "session_id": sid,
                });
                let req_client = client.with_cwd(&cwd);
                let (status, val) = req_client.request(Method::POST, "/api/v1/memories/locate", Some(body), sid.as_deref(), None).await?;
                if status.as_u16() >= 400 {
                    let msg = val.get("error").and_then(|e| e.as_str()).unwrap_or("locate failed");
                    anyhow::bail!("{}", msg);
                }
                val
            } else {
                let store = agent_cmds::open_cli_store(&home, &resolved_ns)?;
                let scope_filter = project_scope.as_deref().map(|s| {
                    build_scope_filter(s, store.config().scope_mode, Some(s))
                });
                let (from_ts, to_ts) = if from.is_some() || to.is_some() {
                    let tz = tz_offset.unwrap_or_else(kernel_store::daily::default_local_tz_offset_minutes);
                    let f_raw = from.as_deref().map(str::trim).unwrap_or("");
                    let t_raw = to.as_deref().map(str::trim).unwrap_or("");
                    let spec = match (f_raw.is_empty(), t_raw.is_empty()) {
                        (false, false) => format!("{}..{}", f_raw, t_raw),
                        (false, true) => format!("{}..today", f_raw),
                        (true, false) => format!("2000-01-01..{}", t_raw),
                        (true, true) => String::new(),
                    };
                    if spec.is_empty() {
                        (None, None)
                    } else {
                        let (fd, td) = kernel_store::daily::resolve_date_spec(&spec, tz, chrono::Utc::now())?;
                        let (u_start, u_end) = kernel_store::daily::local_date_bounds_utc(&fd, &td, tz)?;
                        (
                            (!f_raw.is_empty()).then_some(u_start),
                            (!t_raw.is_empty()).then_some(u_end),
                        )
                    }
                } else {
                    (None, None)
                };
                let ret = WhiteBoxRetriever::new(&store);
                let loc_req = LocateRequest {
                    query,
                    file,
                    symbol,
                    pattern_key,
                    asset_uri,
                    scopes,
                    limit: Some(limit),
                    scope: scope_filter,
                    from_ts,
                    to_ts,
                    session_id: explicit_sid.clone(),
                    ..Default::default()
                };
                let resp = ret.locate(loc_req)?;
                let g = store.graph();
                let conceptual_keys: Vec<String> = resp
                    .hits
                    .iter()
                    .filter(|h| {
                        g.nodes_by_key
                            .get(&h.key)
                            .map(|n| n.freshness_profile == "conceptual")
                            .unwrap_or(false)
                    })
                    .map(|h| h.key.clone())
                    .collect();
                if !conceptual_keys.is_empty() {
                    let cwd = std::env::current_dir()
                        .map(|p| p.to_string_lossy().to_string())
                        .unwrap_or_default();
                    let sid_owned = agent_cmds::resolve_cli_session_id(explicit_sid.as_deref());
                    let _ = store.record_session_recalled_conceptual(
                        sid_owned.as_deref(),
                        (!cwd.is_empty()).then_some(cwd.as_str()),
                        &conceptual_keys,
                    );
                }
                serde_json::to_value(resp)?
            };
            print_stdout_line(&serde_json::to_string_pretty(&out)?);
        }
        Commands::Daily { action } => {
            let out = agent_cmds::run_daily_action(
                &home,
                explicit_ns.as_deref(),
                explicit_sid.as_deref(),
                action,
            )
            .await?;
            print_stdout_line(&serde_json::to_string_pretty(&out)?);
        }
        Commands::Session { action } => {
            let out = agent_cmds::run_session_action(
                &home,
                explicit_ns.as_deref(),
                explicit_sid.as_deref(),
                action,
            )
            .await?;
            print_stdout_line(&serde_json::to_string_pretty(&out)?);
        }
        Commands::Memory { action } => {
            let out = agent_cmds::run_memory_action(
                &home,
                explicit_ns.as_deref(),
                explicit_sid.as_deref(),
                action,
            )
            .await?;
            print_stdout_line(&serde_json::to_string_pretty(&out)?);
        }
        Commands::Ws { action } => {
            let out = agent_cmds::run_ws_action(
                &home,
                explicit_ns.as_deref(),
                explicit_sid.as_deref(),
                action,
            )
            .await?;
            print_stdout_line(&serde_json::to_string_pretty(&out)?);
        }
        Commands::Todo { action } => {
            let out = agent_cmds::run_todo_action(
                &home,
                explicit_ns.as_deref(),
                explicit_sid.as_deref(),
                action,
            )
            .await?;
            print_stdout_line(&serde_json::to_string_pretty(&out)?);
        }
        Commands::Timeline { action } => {
            let out = agent_cmds::run_timeline_action(
                &home,
                explicit_ns.as_deref(),
                explicit_sid.as_deref(),
                action,
            )
            .await?;
            print_stdout_line(&serde_json::to_string_pretty(&out)?);
        }
        Commands::Learning { action } => {
            let out = agent_cmds::run_learning_action(
                &home,
                explicit_ns.as_deref(),
                explicit_sid.as_deref(),
                action,
            )
            .await?;
            print_stdout_line(&serde_json::to_string_pretty(&out)?);
        }
        Commands::Reflect { action } => {
            let out = agent_cmds::run_reflect_action(
                &home,
                explicit_ns.as_deref(),
                explicit_sid.as_deref(),
                action,
            )
            .await?;
            print_stdout_line(&serde_json::to_string_pretty(&out)?);
        }
        Commands::IngestTranscript {
            path,
            host,
            workstream_id,
            cwd,
        } => {
            let session_id = explicit_sid;
            let resolved_ns = resolve_active_space(&home, explicit_ns.as_deref())?;
            let client = agent_cmds::uds_client_for_space(&home, &resolved_ns.space);
            let out = if client.healthz().await {
                let (_, val) = client
                    .request(
                        Method::POST,
                        "/api/v1/transcripts/ingest",
                        Some(json!({
                            "path": path,
                            "host": host,
                            "session_id": session_id,
                            "workstream_id": workstream_id,
                            "cwd": cwd,
                            "repo_root": cwd,
                        })),
                        None,
                        None,
                    )
                    .await?;
                val
            } else {
                let store = agent_cmds::open_cli_store(&home, &resolved_ns)?;
                let actor = ActorRef {
                    kind: "user".into(),
                    client: "cli".into(),
                    session_id: session_id.clone(),
                };
                let report_res = store.ingest_transcript_file(
                    &path,
                    &host,
                    session_id.as_deref(),
                    workstream_id.as_deref(),
                    &cwd,
                    &cwd,
                    actor,
                );
                let report = report_res?;
                serde_json::to_value(report)?
            };
            print_stdout_line(&serde_json::to_string_pretty(&out)?);
        }
        Commands::PurgeTranscript { session_id } => {
            let resolved_ns = resolve_active_space(&home, explicit_ns.as_deref())?;
            let client = agent_cmds::uds_client_for_space(&home, &resolved_ns.space);
            let out = if client.healthz().await {
                let (_, val) = client
                    .request(
                        Method::DELETE,
                        &format!("/api/v1/transcripts/{}", session_id),
                        None,
                        None,
                        None,
                    )
                    .await?;
                val
            } else {
                let store = agent_cmds::open_cli_store(&home, &resolved_ns)?;
                let actor = ActorRef {
                    kind: "user".into(),
                    client: "cli".into(),
                    session_id: None,
                };
                let report = kernel_daemon::data_plane::purge_transcript_session_with_remote(
                    &store,
                    &session_id,
                    actor,
                )
                .await?;
                serde_json::to_value(report)?
            };
            print_stdout_line(&serde_json::to_string_pretty(&out)?);
        }
        Commands::Dream { action } => {
            let resolved_ns = resolve_active_space(&home, explicit_ns.as_deref())?;
            let client = agent_cmds::uds_client_for_space(&home, &resolved_ns.space);
            let out = if client.healthz().await {
                let body = match action {
                    DreamAction::Status => json!({ "action": "status" }),
                    DreamAction::Probe => json!({ "action": "probe" }),
                    DreamAction::Prepare {
                        executor,
                        force,
                        max_chars,
                    } => json!({
                        "action": "prepare",
                        "executor": executor,
                        "force": force,
                        "max_chars": max_chars,
                    }),
                    DreamAction::Complete {
                        run_id,
                        notes,
                        json_stdin,
                    } => {
                        let mut stdin = std::io::stdin();
                        let base = json!({
                            "action": "complete",
                            "run_id": run_id,
                            "notes": notes,
                        });
                        agent_cmds::merge_json_reader(base, json_stdin, &mut stdin)?
                    }
                    DreamAction::Abort { run_id, notes } => json!({
                        "action": "abort",
                        "run_id": run_id,
                        "notes": notes,
                    }),
                    DreamAction::ReadTranscript {
                        session_id,
                        from_turn,
                        limit,
                    } => json!({
                        "action": "read_transcript",
                        "session_id": session_id,
                        "from_turn": from_turn,
                        "limit": limit,
                    }),
                    DreamAction::SearchTranscripts { query, limit } => json!({
                        "action": "search_transcripts",
                        "query": query,
                        "session_id": explicit_sid,
                        "limit": limit,
                    }),
                };
                let (_, val) = client
                    .request(Method::POST, "/api/v1/dream/manage", Some(body), None, None)
                    .await?;
                val
            } else {
                let store = Arc::new(agent_cmds::open_cli_store(&home, &resolved_ns)?);
                let state = AppState::new(store, 0)?;
                let actor = ActorRef {
                    kind: "user".into(),
                    client: "cli".into(),
                    session_id: None,
                };
                match action {
                    DreamAction::Status => serde_json::to_value(dream_status(&state)?)?,
                    DreamAction::Probe => json!({
                        "runners": kernel_daemon::auto_dream::probe_system_headless_runners(),
                    }),
                    DreamAction::Prepare {
                        executor,
                        force,
                        max_chars,
                    } => prepare_dream(&state, actor, &executor, force, max_chars)?,
                    DreamAction::Abort { run_id, notes } => {
                        abort_dream(&state, actor, &run_id, &notes)?
                    }
                    DreamAction::Complete { .. }
                    | DreamAction::ReadTranscript { .. }
                    | DreamAction::SearchTranscripts { .. } => {
                        return Err(anyhow::anyhow!(
                            "daemon is not running; start `{} serve` to run dream complete/read-transcript/search-transcripts",
                            kernel_core::branding::CLI_BIN
                        ));
                    }
                }
            };
            print_stdout_line(&serde_json::to_string_pretty(&out)?);
        }
        Commands::AssetRegister {
            source_url,
            uri,
            title,
            description,
            virtual_path,
            link_memories,
        } => {
            let resolved_ns = resolve_active_space(&home, explicit_ns.as_deref())?;
            let client = agent_cmds::uds_client_for_space(&home, &resolved_ns.space);
            client.ensure_daemon_running().await?;
            let (_, val) = client
                .request(
                    Method::POST,
                    "/api/v1/assets/register",
                    Some(json!({
                        "source_url": source_url,
                        "uri": uri,
                        "title": title,
                        "description": description,
                        "virtual_path": virtual_path,
                        "link_memory_ids": link_memories,
                    })),
                    None,
                    None,
                )
                .await?;
            print_stdout_line(&serde_json::to_string_pretty(&val)?);
        }
        Commands::Data { action } => {
            let mut stdin = std::io::stdin();
            let (body, scope_opt, raw_path_only) = match action {
                DataAction::Ls {
                    target,
                    workstream,
                    scope,
                } => (
                    json!({
                        "action": "ls",
                        "target": target,
                        "workstream": workstream,
                        "scope": scope,
                    }),
                    scope,
                    false,
                ),
                DataAction::Put {
                    target,
                    file,
                    sql,
                    format,
                    pk,
                    title,
                    description,
                    note,
                    derived_from,
                    workstream,
                    encrypt,
                    scope,
                    role,
                } => {
                    let (path_str, content_str, content_b64) =
                        read_data_put_input(sql.is_some(), file, &mut stdin)?;
                    (
                        json!({
                            "action": "put",
                            "target": target,
                            "path": path_str,
                            "content": content_str,
                            "content_base64": content_b64,
                            "sql": sql,
                            "format": format,
                            "pk": pk,
                            "title": title,
                            "description": description,
                            "note": note,
                            "derived_from": derived_from,
                            "workstream": workstream,
                            "encrypt": encrypt,
                            "scope": scope,
                            "role": role,
                        }),
                        scope,
                        false,
                    )
                }
                DataAction::PutBatch {
                    manifest,
                    items,
                    workstream,
                    scope,
                } => {
                    let batch_items = build_data_put_batch_items(manifest, &items, &mut stdin)?;
                    (
                        json!({
                            "action": "put_batch",
                            "items": batch_items,
                            "workstream": workstream,
                            "scope": scope,
                        }),
                        scope,
                        false,
                    )
                }
                DataAction::Stat { target, workstream } => (
                    json!({
                        "action": "stat",
                        "target": target,
                        "workstream": workstream,
                    }),
                    None,
                    false,
                ),
                DataAction::Head {
                    target,
                    version,
                    limit,
                    workstream,
                } => (
                    json!({
                        "action": "head",
                        "target": target,
                        "version": version,
                        "limit": limit,
                        "workstream": workstream,
                    }),
                    None,
                    false,
                ),
                DataAction::Get {
                    target,
                    version,
                    materialize_path,
                    workstream,
                } => (
                    json!({
                        "action": "get",
                        "target": target,
                        "version": version,
                        "workstream": workstream,
                    }),
                    None,
                    materialize_path,
                ),
                DataAction::Diff {
                    left,
                    right,
                    on,
                    workstream,
                } => (
                    json!({
                        "action": "diff",
                        "target": left,
                        "right_target": right,
                        "on": on,
                        "workstream": workstream,
                    }),
                    None,
                    false,
                ),
            };
            let val = agent_cmds::call_daemon_json(
                &home,
                explicit_ns.as_deref(),
                scope_opt.as_deref(),
                None,
                explicit_sid.as_deref(),
                Method::POST,
                "/api/v1/data/manage",
                Some(body),
            )
            .await?;
            if raw_path_only {
                let lp = val.get("local_path").and_then(|v| v.as_str()).unwrap_or_default();
                print_stdout_line(lp);
            } else {
                print_stdout_line(&serde_json::to_string_pretty(&val)?);
            }
        }
        Commands::View { action } => {
            let mut stdin = std::io::stdin();
            let (body, scope_opt, raw_spec_only) = match action {
                ViewAction::Schema { example } => (
                    json!({ "action": "schema", "example": example }),
                    None,
                    false,
                ),
                ViewAction::Scaffold {
                    targets,
                    mount,
                    category,
                    title,
                    description,
                    workstream,
                    scope,
                } => (
                    json!({
                        "action": "scaffold",
                        "targets": targets,
                        "mount": mount,
                        "category": category,
                        "title": title,
                        "description": description,
                        "workstream": workstream,
                        "scope": scope,
                    }),
                    scope,
                    true,
                ),
                ViewAction::Ls {
                    target,
                    mount,
                    workstream,
                    scope,
                    include_inactive,
                } => (
                    json!({
                        "action": "ls",
                        "target": target,
                        "mount": mount,
                        "workstream": workstream,
                        "scope": scope,
                        "include_inactive": include_inactive,
                    }),
                    scope,
                    false,
                ),
                ViewAction::Put {
                    target,
                    file,
                    title,
                    description,
                    category,
                    mount,
                    workstream,
                    scope,
                } => {
                    let (path_str, content_str, _) = read_data_put_input(false, file, &mut stdin)?;
                    (
                        json!({
                            "action": "put",
                            "target": target,
                            "path": path_str,
                            "content": content_str,
                            "title": title,
                            "description": description,
                            "category": category,
                            "mount": mount,
                            "workstream": workstream,
                            "scope": scope,
                        }),
                        scope,
                        false,
                    )
                }
                ViewAction::Classify {
                    target,
                    category,
                    plan_stdin,
                    rename_from,
                    rename_to,
                    workstream,
                } => (
                    build_view_classify_body(
                        target,
                        category,
                        plan_stdin,
                        rename_from,
                        rename_to,
                        workstream,
                        &mut stdin,
                    )?,
                    None,
                    false,
                ),
                ViewAction::Check {
                    target,
                    file,
                    workstream,
                    scope,
                } => {
                    let (path_str, content_str) = match file {
                        Some(f) => {
                            let (p, c, _) = read_data_put_input(false, Some(f), &mut stdin)?;
                            (p, c)
                        }
                        None => (None, None),
                    };
                    (
                        json!({
                            "action": "check",
                            "target": target,
                            "path": path_str,
                            "content": content_str,
                            "workstream": workstream,
                            "scope": scope,
                        }),
                        scope,
                        false,
                    )
                }
                ViewAction::Get { target, workstream } => (
                    json!({
                        "action": "get",
                        "target": target,
                        "workstream": workstream,
                    }),
                    None,
                    false,
                ),
                ViewAction::Disable {
                    target,
                    reason,
                    workstream,
                } => (
                    json!({
                        "action": "disable",
                        "target": target,
                        "reason": reason,
                        "workstream": workstream,
                    }),
                    None,
                    false,
                ),
                ViewAction::Enable {
                    target,
                    reason,
                    workstream,
                } => (
                    json!({
                        "action": "enable",
                        "target": target,
                        "reason": reason,
                        "workstream": workstream,
                    }),
                    None,
                    false,
                ),
                ViewAction::Deprecate {
                    target,
                    reason,
                    replaced_by,
                    workstream,
                } => (
                    json!({
                        "action": "deprecate",
                        "target": target,
                        "reason": reason,
                        "replaced_by": replaced_by,
                        "workstream": workstream,
                    }),
                    None,
                    false,
                ),
            };
            let val = agent_cmds::call_daemon_json(
                &home,
                explicit_ns.as_deref(),
                scope_opt.as_deref(),
                None,
                explicit_sid.as_deref(),
                Method::POST,
                "/api/v1/views/manage",
                Some(body),
            )
            .await?;
            if raw_spec_only {
                let spec_val = val.get("spec").unwrap_or(&val);
                print_stdout_line(&serde_json::to_string_pretty(spec_val)?);
            } else {
                print_stdout_line(&serde_json::to_string_pretty(&val)?);
            }
        }
        Commands::Skill { action } => {
            let (body, scope_opt, path_only, has_subpath) = match action {
                SkillAction::Ls {
                    query,
                    scope,
                    limit,
                    include_inactive,
                } => (
                    json!({
                        "action": "list",
                        "query": query,
                        "scope": scope,
                        "limit": limit,
                        "include_inactive": include_inactive,
                    }),
                    scope,
                    false,
                    false,
                ),
                SkillAction::Save {
                    path,
                    slug,
                    uri,
                    title,
                    description,
                    when_to_use,
                    link_memories,
                    detach_host,
                    scope,
                } => (
                    json!({
                        "action": "save",
                        "path": path.to_string_lossy(),
                        "slug": slug,
                        "uri": uri,
                        "title": title,
                        "description": description,
                        "when_to_use": when_to_use,
                        "link_memory_ids": link_memories,
                        "detach_host": detach_host,
                        "scope": scope,
                    }),
                    scope,
                    false,
                    false,
                ),
                SkillAction::Use {
                    target,
                    subpath,
                    path_only,
                    scope,
                } => {
                    let has_sub = subpath.as_deref().is_some_and(|s| !s.trim().is_empty());
                    (
                        json!({
                            "action": "use",
                            "target": target,
                            "subpath": subpath,
                            "scope": scope,
                        }),
                        scope,
                        path_only,
                        has_sub,
                    )
                }
                SkillAction::Push {
                    target,
                    path,
                    scope,
                } => (
                    json!({
                        "action": "push",
                        "target": target,
                        "path": path.map(|p| p.to_string_lossy().to_string()),
                        "scope": scope,
                    }),
                    scope,
                    false,
                    false,
                ),
                SkillAction::Inspect {
                    target,
                    file,
                    scope,
                } => (
                    json!({
                        "action": "inspect",
                        "target": target,
                        "file": file,
                        "scope": scope,
                    }),
                    scope,
                    false,
                    false,
                ),
                SkillAction::Disable {
                    target,
                    reason,
                    scope,
                } => (
                    json!({
                        "action": "disable",
                        "target": target,
                        "reason": reason,
                        "scope": scope,
                    }),
                    scope,
                    false,
                    false,
                ),
                SkillAction::Enable { target, scope } => (
                    json!({
                        "action": "enable",
                        "target": target,
                        "scope": scope,
                    }),
                    scope,
                    false,
                    false,
                ),
                SkillAction::Deprecate {
                    target,
                    reason,
                    replaced_by,
                    scope,
                } => (
                    json!({
                        "action": "deprecate",
                        "target": target,
                        "reason": reason,
                        "replaced_by": replaced_by,
                        "scope": scope,
                    }),
                    scope,
                    false,
                    false,
                ),
            };
            let val = agent_cmds::call_daemon_json(
                &home,
                explicit_ns.as_deref(),
                scope_opt.as_deref(),
                None,
                explicit_sid.as_deref(),
                Method::POST,
                "/api/v1/skills/manage",
                Some(body),
            )
            .await?;
            if path_only {
                let key = if has_subpath { "local_path" } else { "local_dir" };
                let out_path = val.get(key).and_then(|v| v.as_str()).unwrap_or_default();
                print_stdout_line(out_path);
            } else {
                print_stdout_line(&serde_json::to_string_pretty(&val)?);
            }
        }
        Commands::Asset { action } => {
            let resolved_ns = resolve_active_space(&home, explicit_ns.as_deref())?;
            let client = agent_cmds::uds_client_for_space(&home, &resolved_ns.space);
            let out = if client.healthz().await {
                let body = match action {
                    AssetAction::Tree {
                        query,
                        kind,
                        include_skills,
                        include_inactive,
                    } => json!({
                        "action": "tree",
                        "exclude_skills": !include_skills && kind.is_none(),
                        "include_inactive": include_inactive,
                        "query": query,
                        "kind": kind,
                    }),
                    AssetAction::Classify {
                        asset_id,
                        virtual_path,
                    } => json!({
                        "action": "classify",
                        "asset_id": asset_id,
                        "virtual_path": virtual_path,
                    }),
                    AssetAction::RenameFolder { from, to } => json!({
                        "action": "classify",
                        "rename_folder": { "from": from, "to": to },
                    }),
                    AssetAction::Candidates { status, limit } => json!({
                        "action": "candidates",
                        "status": status,
                        "limit": limit,
                    }),
                    AssetAction::DismissCandidate { path } => json!({
                        "action": "dismiss_candidate",
                        "path": path,
                    }),
                    AssetAction::Objects {
                        asset_id,
                        prefix,
                        limit,
                    } => json!({
                        "action": "list_objects",
                        "asset_id": asset_id,
                        "prefix": prefix,
                        "limit": limit,
                    }),
                    AssetAction::Register {
                        source_url,
                        uri,
                        title,
                        description,
                        virtual_path,
                        when_to_use,
                        link_memories,
                        inline_bundle,
                        scope,
                        json_stdin,
                    } => {
                        let mut stdin = std::io::stdin();
                        let base = json!({
                            "action": "register",
                            "source_url": source_url,
                            "uri": uri,
                            "title": title,
                            "description": description,
                            "virtual_path": virtual_path,
                            "when_to_use": when_to_use,
                            "link_memory_ids": link_memories,
                            "inline_bundle": inline_bundle,
                            "scope_id": scope,
                        });
                        agent_cmds::merge_json_reader(base, json_stdin, &mut stdin)?
                    }
                    AssetAction::Describe {
                        asset_id,
                        title,
                        description,
                        virtual_path,
                        when_to_use,
                        access_recipe,
                        link_memories,
                        json_stdin,
                    } => {
                        let mut stdin = std::io::stdin();
                        let base = json!({
                            "action": "describe",
                            "asset_id": asset_id,
                            "title": title,
                            "description": description,
                            "virtual_path": virtual_path,
                            "when_to_use": when_to_use,
                            "access_recipe": access_recipe,
                            "link_memory_ids": link_memories,
                        });
                        agent_cmds::merge_json_reader(base, json_stdin, &mut stdin)?
                    }
                    AssetAction::Discover {
                        query,
                        kind,
                        include_skills,
                        include_inactive,
                    } => json!({
                        "action": "discover",
                        "exclude_skills": !include_skills && kind.is_none(),
                        "include_inactive": include_inactive,
                        "query": query,
                        "kind": kind,
                    }),
                    AssetAction::Access {
                        asset_id,
                        subpath,
                        materialize,
                    } => json!({
                        "action": "access",
                        "asset_id": asset_id,
                        "subpath": subpath,
                        "materialize": materialize,
                    }),
                    AssetAction::Refresh { asset_id } => json!({
                        "action": "refresh",
                        "asset_id": asset_id,
                    }),
                    AssetAction::Disable { asset_id, reason } => json!({
                        "action": "disable",
                        "asset_id": asset_id,
                        "reason": reason,
                    }),
                    AssetAction::Enable { asset_id } => json!({
                        "action": "enable",
                        "asset_id": asset_id,
                    }),
                    AssetAction::Deprecate {
                        asset_id,
                        reason,
                        replaced_by,
                    } => json!({
                        "action": "deprecate",
                        "asset_id": asset_id,
                        "reason": reason,
                        "replaced_by": replaced_by,
                    }),
                };
                let cwd = std::env::current_dir()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_default();
                let res = client
                    .with_cwd(&cwd)
                    .request(Method::POST, "/api/v1/assets/manage", Some(body), None, None)
                    .await;
                let (status, val) = res?;
                if !status.is_success() {
                    let msg = val
                        .get("error")
                        .and_then(|e| e.as_str())
                        .unwrap_or("asset operation failed");
                    anyhow::bail!("{}", msg);
                }
                val
            } else {
                let store = agent_cmds::open_cli_store(&home, &resolved_ns)?;
                match action {
                    AssetAction::Tree {
                        query,
                        kind,
                        include_skills,
                        include_inactive,
                    } => {
                        let assets_res = store.list_assets_filtered(
                            query.as_deref(),
                            kind.as_deref(),
                            500,
                            &ScopeFilter::All,
                            include_inactive,
                        );
                        let mut assets = assets_res?;
                        assets.retain(|a| include_skills || kind.is_some() || a.kind != "skill");
                        let (root, folders, unclassified) =
                            kernel_core::models::build_virtual_tree(&assets);
                        json!({
                            "root": root,
                            "folders": folders,
                            "total_assets": assets.len(),
                            "unclassified_count": unclassified,
                        })
                    }
                    AssetAction::Candidates { status, limit } => {
                        let cands = store.list_asset_candidates(Some(&status), limit)?;
                        json!({ "candidates": cands, "total": cands.len() })
                    }
                    AssetAction::DismissCandidate { path } => {
                        let dismissed = store.set_asset_candidate_status(&path, "dismissed")?;
                        json!({ "status": "ok", "dismissed": dismissed })
                    }
                    AssetAction::Classify { .. }
                    | AssetAction::RenameFolder { .. }
                    | AssetAction::Objects { .. }
                    | AssetAction::Register { .. }
                    | AssetAction::Describe { .. }
                    | AssetAction::Discover { .. }
                    | AssetAction::Access { .. }
                    | AssetAction::Refresh { .. }
                    | AssetAction::Disable { .. }
                    | AssetAction::Enable { .. }
                    | AssetAction::Deprecate { .. } => {
                        return Err(anyhow::anyhow!(
                            "daemon is not running; start `{} serve` to run this asset subcommand",
                            kernel_core::branding::CLI_BIN
                        ));
                    }
                }
            };
            print_stdout_line(&serde_json::to_string_pretty(&out)?);
        }
        Commands::Export(args) => {
            let resolved_ns = resolve_active_space(&home, explicit_ns.as_deref())?;
            vault_cmds::run_export_command(&home, &resolved_ns, args).await?;
        }
        Commands::Import(args) => {
            let resolved_ns = resolve_active_space(&home, explicit_ns.as_deref())?;
            vault_cmds::run_import_command(&home, &resolved_ns, args).await?;
        }
        Commands::Doctor => {
            let resolved_ns = resolve_active_space(&home, explicit_ns.as_deref())?;
            let client = agent_cmds::uds_client_for_space(&home, &resolved_ns.space);
            let (ok, val) = if client.healthz().await {
                let (_, v) = client
                    .request(Method::POST, "/api/v1/doctor", None, None, None)
                    .await?;
                let is_ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                (is_ok, v)
            } else {
                let store = agent_cmds::open_cli_store(&home, &resolved_ns)?;
                let report = store.doctor_verify()?;
                (report.ok, serde_json::to_value(&report)?)
            };
            print_stdout_line(&serde_json::to_string_pretty(&val)?);
            if !ok {
                return Ok(1);
            }
        }
        Commands::Scope { action } => {
            let resolved_ns = resolve_active_space(&home, explicit_ns.as_deref())?;
            let client = agent_cmds::uds_client_for_space(&home, &resolved_ns.space);
            let out = match action {
                ScopeAction::Resolve { path, scope } => {
                    serde_json::to_value(resolve_project_scope(&path, scope.as_deref()))?
                }
                ScopeAction::List => {
                    if client.healthz().await {
                        let (_, v) = client
                            .request(Method::GET, "/api/v1/scopes", None, None, None)
                            .await?;
                        v
                    } else {
                        let store = agent_cmds::open_cli_store(&home, &resolved_ns)?;
                        json!({
                            "scopes": store.list_scopes()?,
                            "scope_mode": store.config().scope_mode,
                        })
                    }
                }
                ScopeAction::Merge { from, to } => {
                    if client.healthz().await {
                        let (status, v) = client
                            .request(
                                Method::POST,
                                "/api/v1/scopes/merge",
                                Some(json!({ "from_scope": from, "to_scope": to })),
                                None,
                                None,
                            )
                            .await?;
                        if !status.is_success() {
                            print_stdout_line(&serde_json::to_string_pretty(&v)?);
                            return Ok(1);
                        }
                        v
                    } else {
                        let store = agent_cmds::open_cli_store(&home, &resolved_ns)?;
                        let merged = store.merge_scope(
                            &from,
                            &to,
                            ActorRef {
                                kind: "user".into(),
                                client: "cli".into(),
                                session_id: None,
                            },
                        );
                        merged?
                    }
                }
            };
            print_stdout_line(&serde_json::to_string_pretty(&out)?);
        }
        Commands::Eval { action } => {
            let resolved_ns = resolve_active_space(&home, explicit_ns.as_deref())?;
            let client = agent_cmds::uds_client_for_space(&home, &resolved_ns.space);
            let out = match action {
                EvalAction::List {
                    query,
                    status,
                    tag,
                    source_memory,
                    limit,
                    offset,
                    scope,
                } => {
                    if client.healthz().await {
                        let (_, v) = client
                            .request(
                                Method::POST,
                                "/api/v1/evals/manage",
                                Some(json!({
                                    "action": "list",
                                    "query": query,
                                    "status": status,
                                    "tag": tag,
                                    "source_memory_id": source_memory,
                                    "limit": limit,
                                    "offset": offset,
                                    "scope": scope.unwrap_or_else(|| "all".into()),
                                })),
                                None,
                                None,
                            )
                            .await?;
                        v
                    } else {
                        let store = agent_cmds::open_cli_store(&home, &resolved_ns)?;
                        let filter = scope
                            .as_deref()
                            .map(|s| build_scope_filter(s, store.config().scope_mode, Some(s)))
                            .unwrap_or(ScopeFilter::All);
                        let src_targets =
                            store.resolve_memory_ref_targets(source_memory.as_deref());
                        let lim = limit.unwrap_or(200);
                        let off = offset.unwrap_or(0);
                        let found = store.search_eval_cases_filtered(
                            query.as_deref(),
                            status.as_deref(),
                            tag.as_deref(),
                            &src_targets,
                            lim,
                            off,
                            &filter,
                        );
                        let (cases, total) = found?;
                        json!({
                            "eval_cases": cases,
                            "total": total,
                            "truncated": off + cases.len() < total,
                            "latest_runs": store.latest_eval_runs(200)?,
                        })
                    }
                }
                EvalAction::Get { case_id } => {
                    agent_cmds::call_daemon_json(
                        &home,
                        explicit_ns.as_deref(),
                        None,
                        None,
                        explicit_sid.as_deref(),
                        Method::POST,
                        "/api/v1/evals/manage",
                        Some(json!({ "action": "get", "case_id": case_id })),
                    )
                    .await?
                }
                EvalAction::Update {
                    case_id,
                    question,
                    answer,
                    required_facts,
                    forbidden_facts,
                    retire_claims,
                    source_memory_ids,
                    tags,
                    status,
                    json_stdin,
                } => {
                    let mut stdin = std::io::stdin();
                    let base = json!({
                        "action": "update",
                        "case_id": case_id,
                        "question": question,
                        "answer": answer,
                        "required_facts": required_facts,
                        "forbidden_facts": forbidden_facts,
                        "retire_claims": retire_claims,
                        "source_memory_ids": source_memory_ids,
                        "tags": tags,
                        "status": status,
                    });
                    let payload = agent_cmds::merge_json_reader(base, json_stdin, &mut stdin)?;
                    agent_cmds::call_daemon_json(
                        &home,
                        explicit_ns.as_deref(),
                        None,
                        None,
                        explicit_sid.as_deref(),
                        Method::POST,
                        "/api/v1/evals/manage",
                        Some(payload),
                    )
                    .await?
                }
                EvalAction::Record {
                    case_id,
                    question,
                    answer,
                    required_facts,
                    forbidden_facts,
                    source_memory_ids,
                    tags,
                    status,
                    scope,
                } => {
                    let body = json!({
                        "action": "record",
                        "case_id": case_id,
                        "question": question,
                        "answer": answer,
                        "required_facts": required_facts,
                        "forbidden_facts": forbidden_facts,
                        "source_memory_ids": source_memory_ids,
                        "tags": tags,
                        "status": status,
                        "scope": scope,
                    });
                    if client.healthz().await {
                        let (_, v) = client
                            .request(Method::POST, "/api/v1/evals/manage", Some(body), None, None)
                            .await?;
                        v
                    } else {
                        let store = agent_cmds::open_cli_store(&home, &resolved_ns)?;
                        let now = kernel_core::models::now_utc_rfc3339();
                        let op = kernel_core::ops::OpPayload::EvalCaseUpsert {
                            id: format!("evc_{}", kernel_core::models::new_ulid()),
                            case_id: case_id.clone(),
                            suite: "memory-behavior".into(),
                            case_type: "behavior".into(),
                            status: status.unwrap_or_else(|| "active".into()),
                            description: String::new(),
                            question,
                            active_answer_id: format!("ans_{}", kernel_core::models::new_ulid()),
                            current_answer: json!({
                                "answer": answer,
                                "required_facts": required_facts,
                                "forbidden_facts": forbidden_facts,
                                "updated_at": now,
                            }),
                            answer_history: json!([]),
                            evidence: json!({ "source_memory_ids": source_memory_ids }),
                            diagnostics: json!({}),
                            tags,
                            timestamp: now,
                        };
                        let commit_res = store.commit_ops(
                            ActorRef {
                                kind: "user".into(),
                                client: "cli".into(),
                                session_id: None,
                            },
                            scope.as_deref(),
                            vec![op],
                        );
                        commit_res?;
                        json!({ "ok": true, "eval_case": store.get_eval_case(&case_id)? })
                    }
                }
                EvalAction::Run {
                    case_ids,
                    source_memory_id,
                    tag,
                    scope,
                    full_suite,
                } => {
                    let out_val = if client.healthz().await {
                        let (_, v) = client
                            .request(
                                Method::POST,
                                "/api/v1/evals/manage",
                                Some(json!({
                                    "action": "run",
                                    "case_ids": case_ids,
                                    "source_memory_id": source_memory_id,
                                    "tag": tag,
                                    "scope": scope.unwrap_or_else(|| "all".into()),
                                    "full_suite": full_suite,
                                })),
                                None,
                                None,
                            )
                            .await?;
                        v
                    } else {
                        let store = agent_cmds::open_cli_store(&home, &resolved_ns)?;
                        let filter = EvalRunFilter {
                            case_ids,
                            source_memory_id,
                            tag,
                            scope: scope
                                .as_deref()
                                .map(|s| build_scope_filter(s, store.config().scope_mode, Some(s)))
                                .unwrap_or(ScopeFilter::All),
                            full_suite,
                            limit: None,
                            offset: None,
                        };
                        serde_json::to_value(run_eval_suite(&store, &filter)?)?
                    };
                    let failed = out_val.get("failed").and_then(|v| v.as_u64()).unwrap_or(0);
                    print_stdout_line(&serde_json::to_string_pretty(&out_val)?);
                    if failed > 0 {
                        return Ok(1);
                    }
                    return Ok(0);
                }
            };
            print_stdout_line(&serde_json::to_string_pretty(&out)?);
        }
        Commands::History { entity_id, limit } => {
            let resolved_ns = resolve_active_space(&home, explicit_ns.as_deref())?;
            let client = agent_cmds::uds_client_for_space(&home, &resolved_ns.space);
            let out = if client.healthz().await {
                let (_, v) = client
                    .request(
                        Method::GET,
                        &format!("/api/v1/history/{}?limit={}", entity_id, limit),
                        None,
                        None,
                        None,
                    )
                    .await?;
                v
            } else {
                let store = agent_cmds::open_cli_store(&home, &resolved_ns)?;
                json!({
                    "entity_id": entity_id,
                    "history": store.entity_history(&entity_id, limit)?,
                })
            };
            print_stdout_line(&serde_json::to_string_pretty(&out)?);
        }
        Commands::Install {
            claude,
            codex,
            antigravity,
            cursor,
            cursor_ssh_probe,
            project,
            scope,
            bin,
            write_agents_md,
            out_dir,
            json,
        } => {
            let mut results = serde_json::Map::new();
            let mut summary_entries = Vec::new();
            let all = !claude && !codex && !antigravity && !cursor;
            if let Some(probe_enabled) = cursor_ssh_probe {
                let mut cfg = Config::load_or_default(&home);
                cfg.transcripts.cursor_ssh_probe = probe_enabled;
                cfg.save(&home)?;
            }
            if let Some(project_dir) = project {
                std::fs::create_dir_all(&project_dir)?;
                let target_display = project_dir.display().to_string();
                let opts = installer::ProjectInstallOptions {
                    scope_override: scope,
                    bin_override: bin,
                    write_agents_md,
                };
                if claude || all {
                    let res = installer::install_claude_project(&project_dir, &opts)?;
                    summary_entries.push(installer::InstallSummaryEntry {
                        host: "Claude Code (project)",
                        target: target_display.clone(),
                        file_count: Some(res.written.len()),
                        bin: Some(res.bin.clone()),
                        notices: res.notice.iter().cloned().collect(),
                    });
                    results.insert("claude_project".into(), json!(res));
                }
                if antigravity || all {
                    let res = installer::install_antigravity_project(&project_dir, &opts)?;
                    summary_entries.push(installer::InstallSummaryEntry {
                        host: "Antigravity (project)",
                        target: target_display.clone(),
                        file_count: Some(res.written.len()),
                        bin: Some(res.bin.clone()),
                        notices: res.notice.iter().cloned().collect(),
                    });
                    results.insert("antigravity_project".into(), json!(res));
                }
                if codex || all {
                    let res = installer::install_codex_project(&project_dir, &opts)?;
                    summary_entries.push(installer::InstallSummaryEntry {
                        host: "Codex (project)",
                        target: target_display.clone(),
                        file_count: Some(res.written.len()),
                        bin: Some(res.bin.clone()),
                        notices: res.notice.iter().cloned().collect(),
                    });
                    results.insert("codex_project".into(), json!(res));
                }
                if cursor || all {
                    let res = installer::install_cursor_project(&project_dir, &opts)?;
                    summary_entries.push(installer::InstallSummaryEntry {
                        host: "Cursor (project)",
                        target: target_display,
                        file_count: Some(res.written.len()),
                        bin: Some(res.bin.clone()),
                        notices: res.notice.iter().cloned().collect(),
                    });
                    results.insert("cursor_project".into(), json!(res));
                }
            } else {
                if claude || all {
                    let out_claude = out_dir.as_ref().map(|d| d.join("claude"));
                    let res = installer::install_claude_global_with(
                        out_claude.as_deref(),
                        scope.as_deref(),
                        bin.as_deref(),
                    )?;
                    let mut notices = Vec::new();
                    if out_dir.is_none() {
                        if let Some(n) = installer::custom_global_host_gui_notice(
                            "Claude Code",
                            "CLAUDE_CONFIG_DIR",
                            "--claude",
                            ".claude",
                            &res.claude_dir,
                        ) {
                            notices.push(n);
                        }
                    }
                    summary_entries.push(installer::InstallSummaryEntry {
                        host: "Claude Code",
                        target: res.claude_dir.display().to_string(),
                        file_count: Some(res.written.len()),
                        bin: Some(res.bin.clone()),
                        notices,
                    });
                    results.insert("claude".into(), json!(res));
                }
                if antigravity || all {
                    let res = installer::install_antigravity_global_with(
                        out_dir
                            .as_ref()
                            .map(|d| d.join("antigravity-plugin"))
                            .as_deref(),
                        scope.as_deref(),
                        bin.as_deref(),
                    )?;
                    summary_entries.push(installer::InstallSummaryEntry {
                        host: "Antigravity",
                        target: res.plugin_dir.display().to_string(),
                        file_count: None,
                        bin: Some(res.bin.clone()),
                        notices: vec![res.notice.clone()],
                    });
                    results.insert("antigravity".into(), json!(res));
                }
                if codex || all {
                    if let Some(d) = out_dir.as_ref() {
                        let out_codex = d.join("codex");
                        let p = installer::write_codex_bundle_with(&out_codex, scope.as_deref(), bin.as_deref())?;
                        summary_entries.push(installer::InstallSummaryEntry {
                            host: "Codex",
                            target: p.display().to_string(),
                            file_count: None,
                            bin: None,
                            notices: vec![installer::CODEX_DESKTOP_HOOKS_NOTICE.to_string()],
                        });
                        results.insert(
                            "codex".into(),
                            json!({
                                "bundle_dir": p,
                                "notice": installer::CODEX_DESKTOP_HOOKS_NOTICE,
                            }),
                        );
                    } else {
                        let res = installer::install_codex_global_with(None, scope.as_deref(), bin.as_deref())?;
                        let mut notices = vec![res.notice.clone()];
                        if let Some(n) = installer::custom_global_host_gui_notice(
                            "Codex",
                            "CODEX_HOME",
                            "--codex",
                            ".codex",
                            &res.codex_dir,
                        ) {
                            notices.push(n);
                        }
                        summary_entries.push(installer::InstallSummaryEntry {
                            host: "Codex",
                            target: res.codex_dir.display().to_string(),
                            file_count: Some(res.written.len()),
                            bin: Some(res.bin.clone()),
                            notices,
                        });
                        results.insert("codex".into(), json!(res));
                    }
                }
                if cursor || all {
                    let out_cursor = out_dir.as_ref().map(|d| d.join("cursor"));
                    let res = installer::install_cursor_global_with(
                        out_cursor.as_deref(),
                        scope.as_deref(),
                        bin.as_deref(),
                    )?;
                    let eff_probe = Config::load_or_default(&home).transcripts.cursor_ssh_probe;
                    let mut notices = Vec::new();
                    if out_dir.is_none() {
                        if let Some(n) = installer::custom_global_host_gui_notice(
                            "Cursor",
                            "CURSOR_CONFIG_DIR",
                            "--cursor",
                            ".cursor",
                            &res.cursor_dir,
                        ) {
                            notices.push(n);
                        }
                    }
                    summary_entries.push(installer::InstallSummaryEntry {
                        host: "Cursor",
                        target: res.cursor_dir.display().to_string(),
                        file_count: Some(res.written.len()),
                        bin: Some(res.bin.clone()),
                        notices,
                    });
                    let mut val = json!(res);
                    val.as_object_mut()
                        .expect("cursor install json object")
                        .insert("cursor_ssh_probe".into(), json!(eff_probe));
                    results.insert("cursor".into(), val);
                }
            }
            if json {
                print_stdout_line(&serde_json::to_string_pretty(&results)?);
                for entry in &summary_entries {
                    for notice in &entry.notices {
                        print_stderr_line(&format!(
                            "[{}] {}",
                            kernel_core::branding::APP_NAME,
                            notice
                        ));
                    }
                }
            } else {
                print_stdout_line(&installer::format_install_summary(
                    &summary_entries,
                    installer::stdout_supports_color(),
                ));
            }
        }
        Commands::Uninstall {
            claude,
            codex,
            antigravity,
            cursor,
            project,
        } => {
            let mut results = serde_json::Map::new();
            let all = !claude && !codex && !antigravity && !cursor;
            if let Some(project_dir) = project {
                if claude || all {
                    results.insert(
                        "claude_project".into(),
                        json!(installer::uninstall_claude_project(&project_dir)?),
                    );
                }
                if antigravity || all {
                    results.insert(
                        "antigravity_project".into(),
                        json!(installer::uninstall_antigravity_project(&project_dir)?),
                    );
                }
                if codex || all {
                    results.insert(
                        "codex_project".into(),
                        json!(installer::uninstall_codex_project(&project_dir)?),
                    );
                }
                if cursor || all {
                    results.insert(
                        "cursor_project".into(),
                        json!(installer::uninstall_cursor_project(&project_dir)?),
                    );
                }
            } else {
                if claude || all {
                    results.insert(
                        "claude".into(),
                        json!(installer::uninstall_claude_global(None)?),
                    );
                }
                if antigravity || all {
                    results.insert(
                        "antigravity".into(),
                        json!(installer::uninstall_antigravity_global(None)?),
                    );
                }
                if codex || all {
                    let mut res = installer::uninstall_codex_global(None)?;
                    let legacy_bundle = home.join("integrations/codex");
                    if legacy_bundle.exists() {
                        std::fs::remove_dir_all(&legacy_bundle)?;
                        res.removed.push(legacy_bundle);
                    }
                    results.insert("codex".into(), json!(res));
                }
                if cursor || all {
                    results.insert(
                        "cursor".into(),
                        json!(installer::uninstall_cursor_global(None)?),
                    );
                }
            }
            print_stdout_line(&serde_json::to_string_pretty(&results)?);
        }
        Commands::Update {
            check,
            tag,
            force,
            install_dir,
            repo,
            token,
            json,
        } => {
            let opts = updater::SelfUpdateOptions::from_cli(
                home,
                install_dir,
                check,
                tag,
                force,
                repo,
                token,
            );
            let report = updater::run_self_update(&opts)?;
            if json {
                print_stdout_line(&serde_json::to_string_pretty(&report)?);
            } else {
                print_stdout_line(&updater::format_human_update_summary_with_color(
                    &report,
                    installer::stdout_supports_color(),
                ));
            }
        }
        Commands::Sync { action } => {
            let resolved_ns = resolve_active_space(&home, explicit_ns.as_deref())?;
            match action {
                SyncAction::Init {
                    git,
                    branch,
                    interval,
                    encrypt,
                    no_initial_sync,
                } => {
                    let mut cfg = Config::load_or_default(&home);
                    let target_sync = if resolved_ns.space == DEFAULT_SPACE_ID {
                        &mut cfg.sync
                    } else {
                        &mut cfg
                            .spaces
                            .entry(resolved_ns.space.clone())
                            .or_insert_with(SpaceConfig::default)
                            .sync
                    };
                    target_sync.enabled = true;
                    target_sync.backend = "git".into();
                    target_sync.interval_secs = interval;
                    target_sync.git.url = git;
                    target_sync.git.branch = branch;
                    let mut key_generated = false;
                    if encrypt {
                        target_sync.encryption = SyncEncryptionMode::XChaCha20Poly1305;
                        let key_path =
                            resolve_key_path(&resolved_ns.memory_dir, &target_sync.key_file);
                        let env_has_key = !std::env::var(SYNC_KEY_ENV)
                            .unwrap_or_default()
                            .trim()
                            .is_empty();
                        if !key_path.exists() && !env_has_key {
                            let key = generate_key_bytes();
                            write_key_file(&key_path, &key, false)?;
                            key_generated = true;
                        }
                    } else {
                        target_sync.encryption = SyncEncryptionMode::None;
                    }
                    let summary_sync = target_sync.clone();
                    cfg.save(&home)?;

                    let report = if no_initial_sync {
                        serde_json::Value::Null
                    } else {
                        run_sync_now(&home, &resolved_ns, true).await?
                    };
                    print_stdout_line(&
                        serde_json::to_string_pretty(&json!({
                            "ok": true,
                            "space": resolved_ns.space,
                            "enabled": summary_sync.enabled,
                            "backend": summary_sync.backend,
                            "remote_url": summary_sync.git.url,
                            "branch": summary_sync.git.branch,
                            "interval_secs": summary_sync.interval_secs,
                            "encryption": summary_sync.encryption.as_str(),
                            "key_generated": key_generated,
                            "sync": report,
                        }))?
                    );
                }
                SyncAction::InitOpendal {
                    mount,
                    provider,
                    bucket,
                    region,
                    endpoint,
                    root,
                    interval,
                    encrypt,
                    key_file,
                    no_initial_sync,
                } => {
                    let mut cfg = Config::load_or_default(&home);
                    let target_sync = if resolved_ns.space == DEFAULT_SPACE_ID {
                        &mut cfg.sync
                    } else {
                        &mut cfg
                            .spaces
                            .entry(resolved_ns.space.clone())
                            .or_insert_with(SpaceConfig::default)
                            .sync
                    };
                    target_sync.enabled = true;
                    target_sync.backend = "opendal".into();
                    target_sync.interval_secs = interval;
                    target_sync.opendal.mount_name = mount;
                    target_sync.opendal.provider = provider;
                    target_sync.opendal.bucket = bucket;
                    target_sync.opendal.region = region;
                    target_sync.opendal.endpoint = endpoint;
                    target_sync.opendal.root = root;
                    if let Some(kf) = key_file.filter(|s| !s.trim().is_empty()) {
                        target_sync.key_file = kf;
                    }
                    let mut key_generated = false;
                    if encrypt {
                        target_sync.encryption = SyncEncryptionMode::XChaCha20Poly1305;
                        let key_path =
                            resolve_key_path(&resolved_ns.memory_dir, &target_sync.key_file);
                        let env_has_key = !std::env::var(SYNC_KEY_ENV)
                            .unwrap_or_default()
                            .trim()
                            .is_empty();
                        if !key_path.exists() && !env_has_key {
                            let key = generate_key_bytes();
                            write_key_file(&key_path, &key, false)?;
                            key_generated = true;
                        }
                    } else {
                        target_sync.encryption = SyncEncryptionMode::None;
                    }
                    let summary_sync = target_sync.clone();
                    cfg.save(&home)?;

                    let report = if no_initial_sync {
                        serde_json::Value::Null
                    } else {
                        run_sync_now(&home, &resolved_ns, true).await?
                    };
                    let (remote_url, branch) = summary_sync.display_target();
                    print_stdout_line(&serde_json::to_string_pretty(&json!({
                        "ok": true,
                        "space": resolved_ns.space,
                        "enabled": summary_sync.enabled,
                        "backend": summary_sync.backend,
                        "remote_url": remote_url,
                        "branch": branch,
                        "interval_secs": summary_sync.interval_secs,
                        "encryption": summary_sync.encryption.as_str(),
                        "key_file": summary_sync.key_file,
                        "key_generated": key_generated,
                        "sync": report,
                    }))?);
                }
                SyncAction::Status => {
                    let client =
                        agent_cmds::uds_client_for_space(&home, &resolved_ns.space);
                    let out = if client.healthz().await {
                        let (_, v) = client
                            .request(Method::GET, "/api/v1/sync/status", None, None, None)
                            .await?;
                        v
                    } else {
                        let cfg = Config::load_or_default(&home)
                            .effective_for_space(&resolved_ns.space)
                            .sync;
                        json!(SyncStatus::from_config(&resolved_ns.memory_dir, &cfg))
                    };
                    print_stdout_line(&serde_json::to_string_pretty(&out)?);
                }
                SyncAction::Now { force } => {
                    let out = run_sync_now(&home, &resolved_ns, force).await?;
                    print_stdout_line(&serde_json::to_string_pretty(&out)?);
                }
                SyncAction::Compact {
                    local_only,
                    prune_now,
                } => {
                    let out =
                        run_sync_compact(&home, &resolved_ns, local_only, prune_now).await?;
                    print_stdout_line(&serde_json::to_string_pretty(&out)?);
                }
                SyncAction::Keygen { force, passphrase } => {
                    let cfg = Config::load_or_default(&home)
                        .effective_for_space(&resolved_ns.space)
                        .sync;
                    let key_path = resolve_key_path(&resolved_ns.memory_dir, &cfg.key_file);
                    let derived_from_passphrase = passphrase.is_some();
                    let key = match passphrase {
                        Some(p) => derive_key_from_passphrase(&p)?,
                        None => generate_key_bytes(),
                    };
                    write_key_file(&key_path, &key, force)?;
                    print_stdout_line(&
                        serde_json::to_string_pretty(&json!({
                            "ok": true,
                            "space": resolved_ns.space,
                            "key_file": key_path.to_string_lossy(),
                            "fingerprint": key_fingerprint(&key),
                            "derived_from_passphrase": derived_from_passphrase,
                        }))?
                    );
                }
                SyncAction::Disable => {
                    let mut cfg = Config::load_or_default(&home);
                    match cfg.spaces.get_mut(&resolved_ns.space) {
                        Some(ns_cfg) => ns_cfg.sync.enabled = false,
                        None => cfg.sync.enabled = false,
                    }
                    cfg.save(&home)?;
                    print_stdout_line(&
                        serde_json::to_string_pretty(&json!({
                            "ok": true,
                            "space": resolved_ns.space,
                            "enabled": false,
                        }))?
                    );
                }
            }
        }
        Commands::Cache { action } => {
            let resolved_ns = resolve_active_space(&home, explicit_ns.as_deref())?;
            let client = agent_cmds::uds_client_for_space(&home, &resolved_ns.space);
            let online = client.healthz().await;
            let out = match action {
                CacheAction::Status => {
                    if online {
                        let (_, v) = client
                            .request(Method::GET, "/api/v1/cache/status", None, None, None)
                            .await?;
                        v
                    } else {
                        let store = agent_cmds::open_cli_store(&home, &resolved_ns)?;
                        let max_bytes = store.live_config().data_plane.max_cache_bytes();
                        let mgr = kernel_daemon::hydrated_cache::HydratedCacheManager::new();
                        let st = mgr.status(&store, max_bytes)?;
                        serde_json::to_value(st)?
                    }
                }
                CacheAction::Pin { target } => {
                    run_cache_pin(&client, online, &home, &resolved_ns, &target, true).await?
                }
                CacheAction::Unpin { target } => {
                    run_cache_pin(&client, online, &home, &resolved_ns, &target, false).await?
                }
                CacheAction::Prune { force_unpinned } => {
                    if online {
                        let (_, v) = client
                            .request(
                                Method::POST,
                                "/api/v1/cache/prune",
                                Some(json!({ "force_unpinned": force_unpinned })),
                                None,
                                None,
                            )
                            .await?;
                        v
                    } else {
                        let store = agent_cmds::open_cli_store(&home, &resolved_ns)?;
                        let max_bytes = store.live_config().data_plane.max_cache_bytes();
                        let mgr = kernel_daemon::hydrated_cache::HydratedCacheManager::new();
                        let rep = mgr.prune(&store, max_bytes, force_unpinned)?;
                        serde_json::to_value(rep)?
                    }
                }
            };
            print_stdout_line(&serde_json::to_string_pretty(&out)?);
        }
        Commands::DataPlane { action } => {
            let resolved_ns = resolve_active_space(&home, explicit_ns.as_deref())?;
            let client = agent_cmds::uds_client_for_space(&home, &resolved_ns.space);
            let online = client.healthz().await;
            let out = match action {
                DataPlaneAction::Status => {
                    if online {
                        let (_, v) = client
                            .request(Method::GET, "/api/v1/data-plane/status", None, None, None)
                            .await?;
                        v
                    } else {
                        let store = agent_cmds::open_cli_store(&home, &resolved_ns)?;
                        serde_json::to_value(kernel_daemon::data_plane::data_plane_status(&store)?)?
                    }
                }
                DataPlaneAction::Sync {
                    transcripts_only,
                    tables_only,
                    rekey,
                } => {
                    let req = kernel_daemon::data_plane::DataPlaneSyncRequest {
                        sync_transcripts: if tables_only {
                            Some(false)
                        } else if transcripts_only {
                            Some(true)
                        } else {
                            None
                        },
                        sync_tables: if transcripts_only {
                            Some(false)
                        } else if tables_only {
                            Some(true)
                        } else {
                            None
                        },
                        sync_todo_images: if transcripts_only || tables_only {
                            Some(false)
                        } else {
                            None
                        },
                        rekey,
                    };
                    let res = if online {
                        let (status, v) = client
                            .request(
                                Method::POST,
                                "/api/v1/data-plane/sync",
                                Some(serde_json::to_value(&req)?),
                                None,
                                None,
                            )
                            .await?;
                        if status.as_u16() >= 400 {
                            let msg = v
                                .get("error")
                                .and_then(|e| e.as_str())
                                .unwrap_or("data-plane sync failed");
                            anyhow::bail!("{}", msg);
                        }
                        v
                    } else {
                        let store = agent_cmds::open_cli_store(&home, &resolved_ns)?;
                        let report =
                            kernel_daemon::data_plane::sync_data_plane(&store, req).await?;
                        json!({
                            "ok": !report.incomplete,
                            "report": report,
                            "status": kernel_daemon::data_plane::data_plane_status(&store)?,
                        })
                    };
                    let skipped = res
                        .pointer("/report/skipped_missing_blobs")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                    if rekey && skipped > 0 {
                        print_stdout_line(&serde_json::to_string_pretty(&res)?);
                        anyhow::bail!(
                            "data-plane rekey incomplete: {} missing blob(s) skipped; hydrate missing objects before cutover",
                            skipped
                        );
                    }
                    res
                }
            };
            print_stdout_line(&serde_json::to_string_pretty(&out)?);
        }
        Commands::Query { action } => {
            let resolved_ns = resolve_active_space(&home, explicit_ns.as_deref())?;
            let client = agent_cmds::uds_client_for_space(&home, &resolved_ns.space);
            let online = client.healthz().await;
            let out = match action {
                QueryAction::Catalog => {
                    if online {
                        let (_, v) = client
                            .request(Method::GET, "/api/v1/query/catalog", None, None, None)
                            .await?;
                        v
                    } else {
                        let store = agent_cmds::open_cli_store(&home, &resolved_ns)?;
                        let cat = kernel_daemon::analytical::list_analytical_catalog(&store)?;
                        json!({ "catalog": cat })
                    }
                }
                QueryAction::Sql {
                    sql,
                    limit,
                    engine,
                    assets,
                } => {
                    if online {
                        let (status, v) = client
                            .request(
                                Method::POST,
                                "/api/v1/query",
                                Some(json!({
                                    "action": "query_sql",
                                    "sql": sql,
                                    "limit": limit,
                                    "engine": engine,
                                    "assets": assets,
                                })),
                                None,
                                None,
                            )
                            .await?;
                        if status.as_u16() >= 400 {
                            let msg = v
                                .get("error")
                                .and_then(|e| e.as_str())
                                .unwrap_or("query failed");
                            anyhow::bail!("{}", msg);
                        }
                        v
                    } else {
                        let store = Arc::new(agent_cmds::open_cli_store(&home, &resolved_ns)?);
                        let state = kernel_daemon::state::AppState::new(store, 0)?;
                        let req = kernel_daemon::analytical::UnifiedSqlRequest {
                            sql,
                            limit: Some(limit),
                            engine,
                            assets,
                            max_cloud_files: None,
                        };
                        let res = kernel_daemon::analytical::run_unified_sql(&state, &req).await?;
                        serde_json::to_value(res)?
                    }
                }
                QueryAction::Materialize {
                    sql,
                    slug,
                    title,
                    virtual_path,
                    min_rows,
                } => {
                    let assertions = match min_rows {
                        Some(n) => json!([{ "type": "min_rows", "value": n }]),
                        None => json!([]),
                    };
                    if online {
                        let (status, v) = client
                            .request(
                                Method::POST,
                                "/api/v1/query",
                                Some(json!({
                                    "action": "materialize",
                                    "sql": sql,
                                    "slug": slug,
                                    "title": title,
                                    "virtual_path": virtual_path,
                                    "assertions": assertions,
                                })),
                                None,
                                None,
                            )
                            .await?;
                        if status.as_u16() >= 400 {
                            let msg = v
                                .get("error")
                                .and_then(|e| e.as_str())
                                .unwrap_or("materialize failed");
                            anyhow::bail!("{}", msg);
                        }
                        v
                    } else {
                        let store = Arc::new(agent_cmds::open_cli_store(&home, &resolved_ns)?);
                        let state = kernel_daemon::state::AppState::new(store, 0)?;
                        let req = kernel_daemon::analytical::MaterializeRequest {
                            sql,
                            slug,
                            title,
                            virtual_path,
                            assertions,
                            ..Default::default()
                        };
                        let rep = kernel_daemon::analytical::materialize_and_verify(
                            &state,
                            ActorRef {
                                kind: "user".into(),
                                client: "cli".into(),
                                session_id: None,
                            },
                            kernel_core::branding::DEFAULT_SCOPE_ID,
                            &req,
                        )
                        .await?;
                        serde_json::to_value(rep)?
                    }
                }
            };
            print_stdout_line(&serde_json::to_string_pretty(&out)?);
        }
        Commands::Config { action } => match action {
            ConfigAction::Export { passphrase, json } => {
                let summary =
                    kernel_sync::bundle::export_config_bundle(&home, passphrase.as_deref())?;
                if json {
                    print_stdout_line(&serde_json::to_string_pretty(&summary)?);
                } else {
                    print_stdout_line(&summary.bundle);
                }
            }
            ConfigAction::Import {
                bundle,
                file,
                passphrase,
                force,
                device_label,
            } => {
                let raw =
                    agent_cmds::read_text_arg(bundle, file, &mut std::io::stdin().lock())?
                        .ok_or_else(|| {
                            anyhow::anyhow!(
                                "missing config bundle string (pass `chaosfold config import <cfg1_...>` or `--file -`)"
                            )
                        })?;
                let import_res = kernel_sync::bundle::import_config_bundle(
                    &home,
                    &raw,
                    passphrase.as_deref(),
                    force,
                    device_label.as_deref(),
                );
                let summary = import_res?;
                print_stdout_line(&serde_json::to_string_pretty(&summary)?);
            }
        },
    }

    Ok(0)
}

async fn run_cache_pin(
    client: &UdsClient,
    online: bool,
    home: &Path,
    resolved_ns: &ResolvedSpace,
    target: &str,
    pinned: bool,
) -> Result<serde_json::Value> {
    if online {
        let (_, v) = client
            .request(
                Method::POST,
                "/api/v1/cache/pin",
                Some(json!({ "target": target, "pinned": pinned })),
                None,
                None,
            )
            .await?;
        Ok(v)
    } else {
        let store = agent_cmds::open_cli_store(home, resolved_ns)?;
        let updated = kernel_daemon::hydrated_cache::HydratedCacheManager::new()
            .set_pin(&store, target, pinned)?;
        Ok(json!({
            "ok": true,
            "target": target,
            "pinned": pinned,
            "updated": updated,
        }))
    }
}

async fn run_sync_now(
    home: &Path,
    resolved_ns: &ResolvedSpace,
    force: bool,
) -> Result<serde_json::Value> {
    let client = agent_cmds::uds_client_for_space(home, &resolved_ns.space);
    if client.healthz().await {
        let (status, v) = client
            .request(
                Method::POST,
                "/api/v1/sync/now",
                Some(json!({ "force": force })),
                None,
                None,
            )
            .await?;
        if status.as_u16() >= 400 {
            let msg = v
                .get("error")
                .and_then(|e| e.as_str())
                .unwrap_or("sync failed");
            anyhow::bail!("{}", msg);
        }
        Ok(v)
    } else {
        let cfg = Config::load_or_default(home)
            .effective_for_space(&resolved_ns.space)
            .sync;
        let store = Arc::new(agent_cmds::open_cli_store(home, resolved_ns)?);
        let report = SyncEngine::new(store, cfg).sync_once(force)?;
        Ok(json!({ "ok": true, "report": report }))
    }
}

fn format_sync_compact_http_error(status: u16, body: &serde_json::Value) -> String {
    body.get("error")
        .and_then(|e| e.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("sync compact failed (HTTP {}): {}", status, body))
}

async fn run_sync_compact(
    home: &Path,
    resolved_ns: &ResolvedSpace,
    local_only: bool,
    prune_now: bool,
) -> Result<serde_json::Value> {
    let client = agent_cmds::uds_client_for_space(home, &resolved_ns.space);
    if client.healthz().await {
        let (status, v) = client
            .request(
                Method::POST,
                "/api/v1/sync/compact",
                Some(json!({
                    "local_only": local_only,
                    "prune_now": prune_now,
                })),
                None,
                None,
            )
            .await?;
        if status.as_u16() >= 400 {
            anyhow::bail!("{}", format_sync_compact_http_error(status.as_u16(), &v));
        }
        Ok(v)
    } else {
        let cfg = Config::load_or_default(home)
            .effective_for_space(&resolved_ns.space)
            .sync;
        let store = Arc::new(agent_cmds::open_cli_store(home, resolved_ns)?);
        let report = SyncEngine::new(store, cfg).compact_once(local_only, prune_now)?;
        Ok(json!({ "ok": true, "report": report }))
    }
}

#[cfg(test)]
mod compact_cli_tests {
    use super::*;

    #[test]
    fn format_sync_compact_http_error_preserves_message_or_status() {
        assert_eq!(
            format_sync_compact_http_error(400, &json!({ "error": "invalid backend" })),
            "invalid backend"
        );
        assert_eq!(
            format_sync_compact_http_error(500, &json!({ "_raw": "disk full" })),
            r#"sync compact failed (HTTP 500): {"_raw":"disk full"}"#
        );
    }
}
