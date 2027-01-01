use clap::Subcommand;
use std::path::PathBuf;

#[derive(Subcommand)]
pub enum SyncAction {
    /// Configure Private Git Control Plane sync (always XChaCha20-Poly1305 encrypted; run `sync keygen` first)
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
        /// Deprecated compatibility flag (XChaCha20-Poly1305 encryption is always enforced)
        #[arg(long, hide = true)]
        encrypt: bool,
        /// Write config.toml without running an immediate sync
        #[arg(long)]
        no_initial_sync: bool,
    },
    /// Configure gitless Object-Storage / Cloud-Folder Control Plane sync (always XChaCha20-Poly1305 encrypted; run `sync keygen` first)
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
        /// Deprecated compatibility flag (XChaCha20-Poly1305 encryption is always enforced)
        #[arg(long, hide = true)]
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
    /// Generate a random 256-bit XChaCha20-Poly1305 sync key file (chmod 600)
    Keygen {
        /// Overwrite an existing sync key file
        #[arg(long)]
        force: bool,
    },
    /// Disable automatic Control Plane sync while preserving local data
    Disable,
}

#[derive(Subcommand)]
pub enum ConfigAction {
    /// Export config.toml, credentials.toml, and sync.key(s) as a single URL-safe Base64 string ('cfg1_...' or 'cfge2_...')
    Export {
        /// Optional passphrase to Argon2id + XChaCha20-Poly1305 encrypt the exported string ('cfge2_...')
        #[arg(long)]
        passphrase: Option<String>,
        /// Output JSON summary instead of bare single-line Base64 token
        #[arg(long)]
        json: bool,
    },
    /// Import a Base64 config bundle string ('cfg1_...' or 'cfge2_...') into --home / ~/.chaosfold
    Import {
        /// Base64 string output by `chaosfold config export`
        bundle: Option<String>,
        /// Read bundle string from file or '-' for stdin
        #[arg(long)]
        file: Option<PathBuf>,
        /// Passphrase when importing an encrypted 'cfge2_...' bundle
        #[arg(long)]
        passphrase: Option<String>,
        /// Allow overwriting existing config.toml, credentials.toml, or sync.key files
        #[arg(long)]
        force: bool,
        /// Optional device_label override for the target machine
        #[arg(long)]
        device_label: Option<String>,
        /// Allow writing bundled key or credential slots outside target --home
        #[arg(long)]
        allow_external_paths: bool,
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
    /// Sync Layer 0 cold transcripts and managed Parquet datasets (configurable E2EE)
    Sync {
        #[arg(long, conflicts_with = "tables_only")]
        transcripts_only: bool,
        #[arg(long)]
        tables_only: bool,
        /// Force re-upload of local transcripts/datasets/artifacts to the current Data Plane prefix and encryption key
        #[arg(long)]
        rekey: bool,
    },
}

#[derive(Subcommand)]
pub enum QueryAction {
    /// List all queryable DataFusion catalog sources (managed, local & cloud Parquet/CSV/JSONL)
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
        /// Optional CAS precondition matching the existing crystallized asset revision
        #[arg(long)]
        expected_revision: Option<String>,
        /// Conflict branch publication_id(s) (or `all`) acknowledged by this materialization; requires `--expected-revision`
        #[arg(long = "resolve-conflicts", value_delimiter = ',')]
        resolve_conflicts: Vec<String>,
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
        /// Optional dedicated Data Plane (blobs/tables/hydrated cache) directory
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
        /// Tie-break priority when rules have equal specificity (defaults to 0 on new spaces; preserved on updates when omitted)
        #[arg(long)]
        priority: Option<i32>,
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
        /// Explicitly clear all linked source memories on this eval case
        #[arg(long = "clear-source-memories")]
        clear_source_memories: bool,
        #[arg(long = "tag")]
        tags: Vec<String>,
        /// Explicitly clear all tags on this eval case
        #[arg(long = "clear-tags")]
        clear_tags: bool,
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        json_stdin: bool,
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
