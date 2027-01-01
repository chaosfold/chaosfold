use clap::Subcommand;
use std::path::PathBuf;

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
        /// Explicitly clear all upstream `derived_from` lineage edges (cannot be combined with `--derived-from`)
        #[arg(long = "clear-derived-from")]
        clear_derived_from: bool,
        #[arg(long)]
        workstream: Option<String>,
        #[arg(long)]
        encrypt: bool,
        #[arg(long)]
        scope: Option<String>,
        /// Optional semantic dataset role (`intermediate`/`raw` suppresses view reminders; `deliverable` or `state` marks user-facing datasets)
        #[arg(long)]
        role: Option<String>,
        /// Optional optimistic CAS precondition matching the asset's current revision
        #[arg(long)]
        expected_revision: Option<String>,
        /// Optional optimistic CAS precondition matching the asset's current version (e.g. `v1`, or empty for create-only)
        #[arg(long)]
        expected_version: Option<String>,
        /// Conflict branch publication_id(s) (or `all`) acknowledged by this write; requires `--expected-revision`
        #[arg(long = "resolve-conflicts", value_delimiter = ',')]
        resolve_conflicts: Vec<String>,
    },
    /// Resolve cross-machine dataset conflict branches by keeping `head` or promoting a specific `<pub_id>`
    Resolve {
        target: String,
        /// Branch to keep: `head` or a specific conflict `publication_id` (`pub_...`)
        #[arg(long)]
        keep: String,
        /// Required originating CAS revision matching the conflict state inspected by the caller
        #[arg(long)]
        expected_revision: String,
        /// Optional explicit conflict publication_id(s) to acknowledge (defaults to all active conflicts at `--expected-revision`)
        #[arg(long = "resolve-conflicts", value_delimiter = ',')]
        resolve_conflicts: Vec<String>,
        #[arg(long)]
        note: Option<String>,
        #[arg(long)]
        workstream: Option<String>,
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
