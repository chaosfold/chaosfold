# Chaosfold Configuration Reference

Chaosfold runs **100% locally by default** with zero configuration required. When you want to tune hook noise, isolate work/personal spaces, enable end-to-end encrypted multi-machine sync, or mount external S3/R2 buckets, configure `~/.chaosfold/config.toml` and (for secrets) `~/.chaosfold/credentials.toml`.

> Start from the copy-ready template in [config.example.toml](config.example.toml).

---

## Directory Layout (`~/.chaosfold/`)

| Path | Purpose | Synced / Rebuildable? |
| :--- | :--- | :--- |
| `config.toml` | Non-secret daemon, hook, transcript, dream, sync, mount, and space configuration | Machine-local (portable via `chaosfold config export --passphrase "<passphrase>"`; always pass `--passphrase` when exporting credentials or sync keys) |
| `credentials.toml` | Secret keys (`chmod 0600`) for object mounts and private release mirrors | Machine-local only — never written to OpLog or synced to Git |
| `sync.key` | Base64-encoded random 256-bit `XChaCha20-Poly1305` encryption key (`chmod 0600`) | Machine-local (back up and transfer via Argon2id-encrypted `chaosfold config export --passphrase "<passphrase>"`) |
| `store/` | Append-only ZSTD OpLog segments & baseline snapshots (authoritative Control Plane state) | Replicated when `[sync]` is enabled |
| `cache/index.db` | Derived SQLite + FTS5 index | Disposable — Control Plane domain & FTS tables are 100% rebuildable from `store/` (`chaosfold doctor`); machine-local ephemeral tables (session state, cursors, LRU metadata) reset cleanly on rebuild |
| `cache/skills/` | Materialized portable domain skill bundles (`skill://...`) | Local materialized cache (safe to delete once local edits are pushed or intentionally discarded) |
| `cache/hydrated/` | Bounded L3 hydration cache for remote Parquet/CSV/JSONL assets | Disposable LRU cache (capped by `max_cache_gb`) |
| `spaces/<id>/` | Isolated Control Plane & Data Plane root for each named `[spaces.<id>]` | Strictly isolated per space |
| `run/` | Runtime files: `auth.token` (`chmod 0600`), `daemon.pid`, `daemon.sock`, `daemon.lock`, `daemon.instance.lock`, `remote.state.json` | Ephemeral runtime state |
| `logs/daemon.log` | Auto-rotated daemon diagnostic log (`daemon.log.1` above 5 MiB) | Local diagnostics |

> **Applying config changes**: `credentials.toml` hot-reloads live for secret redaction and sync credentials. After editing `config.toml` (ports, hooks, sync, or space layout), restart a running daemon cleanly via verified UDS shutdown with `chaosfold serve --restart-if-running` (or `chaosfold --home "$CHAOSFOLD_HOME" serve --restart-if-running` for a custom home). If no daemon is running yet, the next host hook or interactive `chaosfold` command (such as `ws status` or `ui`) automatically starts a fresh daemon (or run `chaosfold serve` directly).

---

## `config.toml` Reference

### Top-Level Settings

| Key | Default | Values / Description |
| :--- | :--- | :--- |
| `http_port` | `23653` | Localhost Workbench HTTP port (`127.0.0.1:<port>`). Set `0` to disable TCP HTTP while keeping the local UDS socket active. |
| `allowed_hosts` | `[]` | Extra `Host` / `Origin` allowlist entries (bare hostnames or IPs, e.g. `["workstation.example.ts.net", "100.64.0.42"]`) for Tailscale or reverse-proxy access. |
| `device_label` | `HOSTNAME` / `COMPUTERNAME` / `"local-device"` | Human-readable replica label shown in the Workbench and sync metadata. |
| `release_repo` | `""` (`chaosfold/chaosfold`) | Optional GitHub `owner/repo` override for `chaosfold update`. |
| `redact_mode` | `"block"` | Secret guard applied before persisting Control Plane writes (memories, todos, workstreams, notes, learnings, evals, recipes, and assets): `"block"` (reject write), `"mask"` (replace token with placeholder), or `"off"` (disable). Layer 0 transcript archiving and recall trace logging always enforce mandatory masking (`"mask"`) regardless of `redact_mode`. |
| `scope_mode` | `"layered"` | Default recall scope visibility: `"layered"` (active project scope + `personal`) or `"unified"` (all scopes together). |
| `wal_seal_ops` | `200` | Maximum OpLog operations buffered before sealing a segment. |
| `wal_seal_idle_secs` | `300` | Idle seconds before sealing an open OpLog segment. |
| `max_cache_gb` | `20` | Default L3 disk hydration cache cap in GiB (clamped to `>= 1`; overridden when `[data_plane] max_cache_gb` or `[spaces.<id>.data_plane] max_cache_gb` is set explicitly). |

### `[hooks]`

| Key | Default | Values / Description |
| :--- | :--- | :--- |
| `stop_nudge` | `"edits_only"` | Controls end-of-turn Stop hook reminders across all connected agents:<br>• `"edits_only"` — silent on casual Q&A and read-only exploration; nudges only on unpersisted code edits, explicit memory retractions, or unlinked datasets/views.<br>• `"all"` — strict reminders including deep discussions, exploration, and micro-taxonomy nudges.<br>• `"off"` — silence all Stop chat nudges.<br>Background transcript archiving, citation flushes, and headless auto-dream always stay active regardless of mode. |

### `[transcripts]` & `[transcripts.custom_signal_cues]`

| Key | Default | Values / Description |
| :--- | :--- | :--- |
| `enabled` | `true` | Enable local Layer 0 transcript archiving into `~/.chaosfold` for Daily Logs and `/chaosfold-dream`. |
| `exclude_paths` | `[]` | Directory prefixes or glob patterns skipped during local transcript archiving (e.g. `["/Users/demo/private-notes", "**/secrets/**"]`). |
| `max_turn_chars` | `32768` | Maximum character length stored per archived conversation turn. |
| `cursor_ssh_probe` | `false` | Opt-in SSH git-remote probing for Cursor Remote-SSH sessions (`chaosfold install --cursor --cursor-ssh-probe=true`). |
| `custom_signal_cues.{retraction,correction,durable_rule,decision,preference}` | `[]` | Additional custom phrase lists used when classifying high-signal turns for offline dreaming. |

### `[dream]`

| Key | Default | Values / Description |
| :--- | :--- | :--- |
| `nudge_min_sessions` | `5` | Undreamed session count threshold before suggesting `/chaosfold-dream`. |
| `nudge_min_signal_turns` | `10` | Undreamed high-signal turn count threshold before suggesting `/chaosfold-dream`. |
| `lease_ttl_secs` | `900` | Lease expiration (seconds) for `chaosfold dream prepare`. |
| `max_packet_chars` | `36000` | Maximum character budget for the bounded `DreamPacket` JSON. |
| `headless_runner` | `""` | Headless background dreaming executor: `""` or `"none"` (manual `/chaosfold-dream` in your host agent), `"auto"` (auto-detect via `chaosfold dream probe`), or an explicit binary path. |

### `[sync]`, `[sync.git]` & `[sync.opendal]`

Control Plane replication (OpLog segments and baseline snapshots):

| Key | Default | Values / Description |
| :--- | :--- | :--- |
| `enabled` | `false` | Master switch for background Control Plane sync. |
| `backend` | `"none"` | `"none"`, `"git"`, or `"opendal"`. |
| `interval_secs` | `60` | Background sync reconciliation cadence in seconds. |
| `encryption` | `"xchacha20poly1305"` | Mandatory client-side authenticated encryption (`XChaCha20-Poly1305`) for all remote Control Plane sync (`"none"` is rejected fail-closed). Requires a Base64-encoded random 256-bit key created via `chaosfold sync keygen` (or supplied via `CHAOSFOLD_SYNC_KEY`). See [security.md](security.md). |
| `key_file` | `"sync.key"` | Path to the Base64-encoded 32-byte key file (resolved relative to `CHAOSFOLD_HOME`, or relative to `memory_dir` for a named `[spaces.<id>]`, or absolute; overridden by `CHAOSFOLD_SYNC_KEY` when set and non-empty). |
| `compact_min_segments` | `200` | Minimum sealed OpLog segments before auto-compaction into a snapshot. |
| `compact_min_interval_secs` | `86400` | Minimum interval (seconds) between automatic compactions. |
| `compact_gc_grace_secs` | `600` | Grace period before pruning superseded remote segments after compaction. |
| `compact_retention_days` | `90` | Age-based compaction retention window (days, applies during automatic local compaction too even when remote sync is off): prunes historical recall traces (excluding `missed`/`stale`), non-inbox learnings, and non-pending reflection proposals older than this window. Set `0` to disable age-based pruning (memories, workstreams, todos, views, and datasets are never pruned; covered OpLog segments are reclaimed separately once captured in a snapshot). |
| `pull_concurrency` | `16` | Parallel download concurrency during remote pulls. |
| `git.{url,branch,author_name,author_email,max_segment_mb}` | `""`, `"main"`, `"Chaosfold Sync"`, `"sync@chaosfold.local"`, `10` | Private Git mirror settings when `backend = "git"`. Configured via `chaosfold sync keygen` followed by `chaosfold sync init --git <url>`. |
| `opendal.{mount_name,provider,bucket,region,endpoint,root,mount_sentinel,access_key_id_env,secret_access_key_env,virtual_host_style,disable_write_with_if_match,single_writer}` | `""` / `false` | Gitless object-storage or synced-folder sync (`provider`: `"s3"`, `"r2"`, or `"fs"`, including local Dropbox / Google Drive / iCloud Drive folders marked offline-available). Can reference a named `[mounts.<name>]` via `mount_name` (which MUST set `access_mode = "read_write"`; the default `"read_only"` fails closed) or specify inline fields. Set `single_writer = true` only when permitting remote compaction (or publishing an initial baseline snapshot from an already-locally-compacted workspace) from a single primary writer on a non-CAS backend (such as `fs`). Configured via `chaosfold sync init-opendal`. |

### `[data_plane]`

Versioned Parquet datasets, crystallized tables, and optional encrypted cold transcript sync:

| Key | Default | Values / Description |
| :--- | :--- | :--- |
| `mode` | `"local"` | `"local"` (local disk only) or `"opendal"` (sync objects to configured bucket/filesystem). |
| `share_sync_opendal` | `true` | Automatically reuse `[sync.opendal]` bucket & credentials when `sync.backend = "opendal"`. |
| `mount_name`, `root`, `mount_sentinel` | `""` | Dedicated mount and prefix when not sharing `[sync.opendal]`. Named `[mounts.<name>]` entries used for Data Plane uploads/sync/purge (directly or via `share_sync_opendal = true`) MUST set `access_mode = "read_write"` (`"read_only"` permits read-only hydration and external asset reads only). |
| `sync_transcripts` | `false` | Sync archived Layer 0 cold transcripts to the Data Plane. |
| `transcript_encryption` | `"unset"` | Explicit-consent guardrail: `"unset"` blocks transcript upload until you explicitly choose `"xchacha20poly1305"` (recommended) or `"none"`. |
| `sync_tables` | `true` | Sync versioned Parquet datasets & crystallized tables when `mode = "opendal"`. |
| `encrypt_tables` | `false` | Encrypt synced Parquet tables with `sync.key` (`XChaCha20-Poly1305`). |
| `sync_todo_images` | `false` | Sync committed Todo image attachments to the Data Plane when `mode = "opendal"`. |
| `todo_image_encryption` | `"unset"` | Explicit-consent guardrail for Todo attachments: `"unset"` blocks plaintext upload unless encryption is already active (enabled Control Plane sync, `encrypt_tables`, or `transcript_encryption`), or you explicitly set `"xchacha20poly1305"` / `"none"`. |
| `max_cache_gb` | inherited (`20`) | Optional per-Data-Plane L3 local hydration cache cap in GiB; overrides top-level `max_cache_gb` when explicitly set (remove an explicit nested `max_cache_gb` to inherit top-level `max_cache_gb`; minimum effective value: 1 GiB). |

### `[mounts.<name>]`

Named storage backends shared by zero-copy external Data Assets (`chaosfold asset register`), `[sync.opendal]`, and `[data_plane]`:

| Key | Default | Values / Description |
| :--- | :--- | :--- |
| `backend` | *Required* | `"s3"`, `"r2"`, `"fs"`, or `"http"`. |
| `bucket`, `region`, `endpoint`, `root` | `""` | Bucket/path coordinates for object storage or local filesystem mounts. |
| `access_mode` | `"read_only"` | `"read_only"` (default: external asset reads and read-only Data Plane hydration only) or `"read_write"` (required for `[sync.opendal]` and writable `[data_plane]` sync/uploads). Unknown values are rejected fail-closed on both read and write paths. |
| `access_key_id_env`, `secret_access_key_env` | `""` | Optional environment variable names holding credentials (alternative to `credentials.toml`). |
| `virtual_host_style` | `false` | Force virtual-hosted-style S3 URLs (`<bucket>.<endpoint>`) instead of path-style. |
| `disable_write_with_if_match` | `false` | Compatibility toggle for S3-compatible providers that do not support conditional `If-Match` writes. |

### `[spaces.<id>]`

Physical multi-space isolation (for example, separating personal/open-source repos from work repos).

> **Strict isolation guarantee**: A named space (`[spaces.<id>]`) **never** inherits top-level `[mounts.*]`, `[sync]`, `[data_plane]` remotes/buckets, or top-level credential entries from `credentials.toml`. It only inherits global daemon/UX settings (`http_port`, `allowed_hosts`, `device_label`, `max_cache_gb`, `hooks`, `transcripts`, `dream`) and optionally overrides `redact_mode`, `scope_mode`, and `[spaces.<id>.data_plane] max_cache_gb`.

| Key | Default | Values / Description |
| :--- | :--- | :--- |
| `label` | `""` | Human-readable display label shown in the Workbench space switcher. |
| `priority` | `0` | Tie-break priority (higher wins) when two routing rules have equal prefix specificity. |
| `git_remotes` | `[]` | Normalized Git remote prefixes routed to this space (e.g. `["git.example.com/team-alpha"]`). |
| `paths` | `[]` | Local workspace path patterns routed to this space (e.g. `["/Users/demo/workspace/team-alpha/**"]`). |
| `root_dir` | `~/.chaosfold/spaces/<id>` | Unified root directory (used as default for both `memory_dir` and `data_dir`). Relative paths in `config.toml` resolve against `CHAOSFOLD_HOME`; `chaosfold space init` resolves relative `--root-dir`/`--memory-dir`/`--data-dir` arguments against your current working directory. |
| `memory_dir`, `data_dir` | `""` | Optional split directories for Control Plane vs Data Plane storage. Two spaces cannot share the same physical `memory_dir`, and changing `data_dir` on an already-active space requires restarting the daemon (hot-rebind returns `409 Conflict`). |
| `credentials_file` | `""` | Optional dedicated `0600` credentials TOML file for this space (relative paths resolve against `CHAOSFOLD_HOME`; otherwise uses `[spaces.<id>.mounts.*]` in global `credentials.toml`). |
| `redact_mode`, `scope_mode` | inherited | Optional per-space overrides for secret redaction and scope visibility. |
| `mounts`, `sync`, `data_plane` | isolated empty/local | Per-space mount, sync, and Data Plane sub-tables with the exact same schema as top-level. |

---

## `credentials.toml` Reference (`chmod 0600`)

Store machine-local secrets in `~/.chaosfold/credentials.toml` (mode `0600`). Chaosfold never writes this file to OpLog or Git sync mirrors.

```toml
# Optional private release mirror credentials for `chaosfold update`
release_repo = "demo-lab/chaosfold-releases"
release_token = "<your-fine-grained-pat>"

# Credentials for top-level (default space) [mounts.<name>]
[mounts.demo_s3]
access_key_id = "<your-access-key-id>"
secret_access_key = "<your-secret-access-key>"
region = "us-east-1"
endpoint = "https://s3.example.com"

# Strictly isolated credentials for [spaces.team_alpha.mounts.<name>]
[spaces.team_alpha.mounts.alpha_r2]
access_key_id = "<your-space-access-key-id>"
secret_access_key = "<your-space-secret-access-key>"
region = "auto"
endpoint = "https://r2.example.com"
```

---

## Environment Variables

### Chaosfold Runtime Variables

| Variable | Overrides / Purpose |
| :--- | :--- |
| `CHAOSFOLD_HOME` | Overrides `~/.chaosfold` (overridden in turn by `--home <dir>`). |
| `CHAOSFOLD_SPACE` | Forces the active storage space ID (precedence: `--space` -> `CHAOSFOLD_SPACE` -> `git_remotes` -> `paths` -> `default`). |
| `CHAOSFOLD_SCOPE` | Forces the logical project scope ID (precedence: `--scope` -> `CHAOSFOLD_SCOPE` -> Git remote -> local path). Note: on `chaosfold locate`, `--scope` selects entity categories (`--scope all` still excludes transcripts, which require explicit `--scope transcripts`), while `--project-scope` controls project visibility (defaulting to all projects when omitted). |
| `CHAOSFOLD_SESSION_ID` | Default session ID when `--session-id` is omitted (also checks host variables such as `ANTIGRAVITY_CONVERSATION_ID` and `CLAUDE_SESSION_ID`). |
| `CHAOSFOLD_SYNC_KEY` | Base64-encoded 32-byte encryption key for sync/Data Plane operations; takes precedence over `sync.key_file` when set and non-empty (must be present in the daemon process environment if used instead of `sync.key`). |
| `CHAOSFOLD_UI_DIR` | Overrides the embedded Workbench UI assets with a local `web-ui/dist` directory during development. |
| `CHAOSFOLD_DAEMON_START_TIMEOUT_MS` | Override auto-spawn daemon readiness timeout (default: `120000` ms). |
| `CHAOSFOLD_RELEASE_REPO` | Overrides `release_repo` for `chaosfold update`. |
| `CHAOSFOLD_RELEASE_TOKEN` | Overrides `credentials.toml` `release_token` for `chaosfold update`. |
| `CHAOSFOLD_RELEASE_BASE_URL` | Custom release download base URL (primarily for internal mirrors or testing). |

### Host Config Directory Variables & GUI Caveat

| Variable | Default Host Directory |
| :--- | :--- |
| `CLAUDE_CONFIG_DIR` | `~/.claude` |
| `CODEX_HOME` | `~/.codex` |
| `CURSOR_CONFIG_DIR` | `~/.cursor` |

> **Shell vs. GUI Desktop caveat**: Desktop GUI apps (Antigravity, Cursor, Codex Desktop) launched from macOS Finder/Dock or a desktop launcher do **not** inherit environment variables exported only in `.zshrc` / `.bashrc`.
> - If you set `CHAOSFOLD_HOME` only in your shell, GUI-triggered hooks will still look at `~/.chaosfold` unless you configure it in your system/launchd environment or symlink `~/.chaosfold` to your custom directory.
> - Similarly, if a host override variable is set in your shell while its default desktop directory also exists, install into the matching default GUI directory with `env -u`:
>   - Codex Desktop (`~/.codex`): `env -u CODEX_HOME chaosfold install --codex`
>   - Claude Code (`~/.claude`): `env -u CLAUDE_CONFIG_DIR chaosfold install --claude`
>   - Cursor (`~/.cursor`): `env -u CURSOR_CONFIG_DIR chaosfold install --cursor`
> - Run `/chaosfold-agent-doctor` inside any connected agent to detect and fix these mismatches automatically.
