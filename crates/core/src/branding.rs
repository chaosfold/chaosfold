//! Single point of external product branding.
//! Internal directories and library crate names remain brand-neutral so a future
//! rename only requires updating constants here and the `[[bin]]` name.

pub const APP_NAME: &str = "Chaosfold";
pub const DEFAULT_HOME_DIR_NAME: &str = ".chaosfold";
pub const ENV_HOME: &str = "CHAOSFOLD_HOME";
pub const ENV_SCOPE: &str = "CHAOSFOLD_SCOPE";
pub const ENV_SPACE: &str = "CHAOSFOLD_SPACE";
pub const ENV_SESSION_ID: &str = "CHAOSFOLD_SESSION_ID";
pub const ENV_SYNC_KEY: &str = "CHAOSFOLD_SYNC_KEY";
pub const ENV_UI_DIR: &str = "CHAOSFOLD_UI_DIR";
pub const CLI_BIN: &str = "chaosfold";
pub const DAEMON_LOG_NAME: &str = "daemon";
pub const PLUGIN_NAME: &str = "chaosfold";
pub const DREAM_SKILL_NAME: &str = "chaosfold-dream";
pub const DREAM_COMMAND: &str = "/chaosfold-dream";
pub const DOCTOR_SKILL_NAME: &str = "chaosfold-agent-doctor";
pub const DOCTOR_COMMAND: &str = "/chaosfold-agent-doctor";
pub const SYNC_GIT_AUTHOR: &str = "Chaosfold Sync";
pub const SYNC_GIT_EMAIL: &str = "sync@chaosfold.local";
pub const LAUNCHD_LABEL: &str = "dev.chaosfold.daemon";
pub const HOOK_MICRO_TAXONOMY_TAG: &str = "[Chaosfold Micro-Taxonomy]";
pub const DEFAULT_HTTP_PORT: u16 = 23653;
pub const DEFAULT_SCOPE_ID: &str = "personal";
pub const DEFAULT_SPACE_ID: &str = "default";
pub const OPLOG_SCHEMA_VERSION: u16 = 2;
/// Bump whenever derived SQLite `cache/index.db` projection columns, canonical JSON serialization,
/// or merge/winner semantics change so upgrading binaries auto-rebuild warm caches cleanly.
pub const SQLITE_SCHEMA_VERSION: u32 = 31;
pub const RELEASE_REPO: &str = "chaosfold/chaosfold";
pub const ENV_RELEASE_REPO: &str = "CHAOSFOLD_RELEASE_REPO";
pub const ENV_RELEASE_TOKEN: &str = "CHAOSFOLD_RELEASE_TOKEN";
pub const ENV_RELEASE_BASE_URL: &str = "CHAOSFOLD_RELEASE_BASE_URL";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const BUILD_GIT_SHA: &str = env!("CHAOSFOLD_GIT_SHA");
pub const CLI_VERSION_LONG: &str = concat!(env!("CARGO_PKG_VERSION"), " (", env!("CHAOSFOLD_GIT_SHA"), ")");

pub const CLI_INSTRUCTIONS: &str = "\
Chaosfold is your local Memory Graph, Daily Log, Workstream, Todo, Data, and Dynamic View hub. Run `chaosfold` directly in your live workspace `cwd` (`--session-id <id>` outside a project workspace; `--file` / `--json-stdin` for Markdown/JSON writes; load the `chaosfold` skill or run `chaosfold <cmd> --help` for full syntax):\n\
- **Start & Post-Compaction**: Run `chaosfold ws status` and `chaosfold navigate` (compact JSON by default—prioritizes current project + `personal` while keeping other project roots visible; pass `--full` for verbose fields), or `chaosfold locate --query \"...\"` across memories, todos, workstreams, refs, learnings, assets, views, and evals. When the user references a date/time (e.g. yesterday, last Wednesday), run `chaosfold daily get <date>` or `chaosfold daily list --days 14` first; pass `--scope transcripts` ONLY when explicitly searching raw conversation history.\n\
- **Workstreams & Todos**: Multi-step project tasks MUST bind/create a Workstream (`chaosfold ws bind|create <slug>`) and mirror milestones into `chaosfold todo create|update` + `chaosfold ws update`. For multi-branch deliveries or parallel subagent fan-outs with standalone deliverables or wave dependencies, read the `chaosfold` skill for Master/Child Workstream DAG rules (`--parent`, `--depends-on`, `ws dag`).\n\
- **Memory & Deep Discussions**: Multi-turn strategy, architecture trade-offs, domain-specific decision frameworks, and user preferences have EQUAL persistence priority to code edits—distill converged mental models via `chaosfold memory upsert <key> --scope-id personal --freshness conceptual --parent <router_key> --body-file -` (attach memories under an `abstract` router; keep `<= 8` concise habits in `*.working-redlines`). **Contradiction Patch Invariant**: whenever new evidence or user pushback retracts or contradicts a Memory recalled or written earlier in this session, patch it via `chaosfold memory upsert` in the SAME turn before replying.\n\
- **Corrections & Guardrails**: Whenever the user gives negative feedback/pushback or you hit a non-trivial pitfall, record it immediately via `chaosfold learning capture \"<mistake -> fix>\" --type correction` (or pin task guardrails via `chaosfold ws update --add-caution \"...\"`).\n\
- **Zero-Context-Pollution (Domain Skills)**: Author domain skills in `~/.chaosfold/cache/skills/<slug>` (or a scratch dir) and register via `chaosfold skill save <dir> --link-memory <router_key>` for on-demand Memory Graph routing—NEVER place, copy, or symlink domain skills into host auto-loaded skill dirs (`~/.claude/skills`, `~/.codex/skills`, `~/.agents/skills`, `~/.gemini/config/skills`, `.cursor/skills`) unless explicitly asked for a global slash command.\n\
- **Data, Views & End-of-Turn Persistence**: Persist iteratable/tabular outputs via `chaosfold data` (never solely in `/tmp` or `scratch/`) and visual deliverables/operational cockpits via `chaosfold view` (never wrap pure lookup tables in 0-chart Views; read the `chaosfold` skill for the 3-tier Data-vs-View split, `asset`, `query`, `eval record|update`, and `/chaosfold-dream`). Before replying: persist project work via `chaosfold ws update` + `chaosfold todo update` + `chaosfold timeline log` (attach reports via `ws add-ref`); reserve `--scope-id personal --no-workstream` for non-project personal/ops events; run `chaosfold session ack --session-id <id>` for disposable casual Q&A.";
