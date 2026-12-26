use crate::agent_cmds::{
    DailyAction, LearningAction, MemoryAction, ReflectAction, SessionAction, TimelineAction,
    TodoAction, WsAction,
};
use crate::remote_cmds::RemoteAction;
use crate::vault_cmds::{ExportArgs, ImportArgs};
use clap::{Parser, Subcommand};
use std::path::PathBuf;

use super::args_data::{AssetAction, DataAction, SkillAction, ViewAction};
use super::args_ops::{
    CacheAction, ConfigAction, DataPlaneAction, DreamAction, EvalAction, QueryAction, ScopeAction,
    SpaceAction, SyncAction,
};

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
    #[arg(long = "space", global = true)]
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
        /// Gracefully stop any running daemon bound to this home via UDS and restart it with this binary (no-op if not running)
        #[arg(long, conflicts_with_all = ["http_port", "ui_dir"])]
        restart_if_running: bool,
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
        /// Print full verbose pretty-printed JSON instead of attention-prioritized compact CLI output
        #[arg(long)]
        full: bool,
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
        /// Print full verbose pretty-printed JSON instead of compact CLI output
        #[arg(long)]
        full: bool,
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
    /// Manage encrypted multi-machine Control Plane sync (Git, S3/R2, or synced folder)
    Sync {
        #[command(subcommand)]
        action: SyncAction,
    },
    /// Inspect and manage the bounded L3 disk hydration cache (~/.chaosfold/cache/hydrated)
    Cache {
        #[command(subcommand)]
        action: CacheAction,
    },
    /// Inspect and sync the OpenDAL Data Plane (transcripts & tables; configurable E2EE)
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
    /// Manage regression eval cases (list, get, record, update)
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
