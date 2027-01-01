# Chaosfold User & Agent Guide

This guide walks through how humans and coding agents use Chaosfold day to day—from sharing memory across agents to organizing long-running tasks, local tables, isolated workspaces, and optional multi-device sync.

- Want an AI agent to install Chaosfold automatically? Hand it [agent-install.md](agent-install.md).
- Looking for configuration keys and environment variables? See [configuration.md](configuration.md) and [config.example.toml](config.example.toml).
- Looking for storage internals, sync protocols, or crate boundaries? See [architecture.md](architecture.md).

---

## 1. Shared Long-Term Memory

Instead of maintaining giant static instruction files (like `CLAUDE.md` or `AGENTS.md`) or relying on opaque vector search, Chaosfold keeps your notes in a structured **Memory Graph** organized by topic.

- **Automatic Project vs. Personal Separation**: Cross-project engineering principles and personal preferences stay in your `personal` memory, while repo-specific decisions and conventions stay scoped to each repository automatically.
- **Inspectable & Editable**: Browse, search, and edit every note visually in the Workbench (`chaosfold ui --open`)—you always see exactly what your agents can recall.
- **Self-Correcting Notes**: When you correct an agent or a decision changes, the agent updates or replaces the outdated note so stale advice doesn't keep coming back.

```bash
# Browse top memory topics or search across all notes, tasks, and tables
chaosfold navigate
chaosfold locate --query "rate limit" --scope all

# Create a topic router (auto-attaches under personal.root on first write), then save a reusable rule beneath it
chaosfold memory upsert ops.reliability-router \
  --title "Reliability & Resilience" --layer abstract \
  --scope-id personal \
  --body-file - <<'EOF'
Topic router for retry, backoff, and fault-tolerance conventions.
EOF

chaosfold memory upsert ops.backoff-policy \
  --title "Retry & Backoff Policy" \
  --scope-id personal --freshness conceptual \
  --parent ops.reliability-router \
  --body-file - <<'EOF'
Always add full jitter to exponential backoff and cap total retry budget per request.
EOF
```

---

## 2. Workstreams, Pinned Pitfalls & Chronological Timelines

A **Workstream** tracks a multi-step task so context survives chat compactions and tool switches across **Claude Code, Codex, Cursor, and Antigravity**.

- **Pick Up Anywhere**: Switch from Antigravity to Codex mid-task and say *"continue"*—your agent sees the current goal, progress summary, key decisions, attached Markdown docs, and open todos automatically.
- **Pin Guardrails (`Cautions`)**: Attach must-follow warnings directly to a task (`--add-caution "..."`). Every new session and sub-task sees those warnings first so agents don't repeat yesterday's mistake.
- **Break Down Large Projects**: Split multi-part refactors or parallel investigations into child workstreams with dependencies (`--parent`, `--depends-on`). Child tasks inherit the parent's cautions automatically and update progress as they finish.
- **Active Stats, Timeline Feed & Daily Log**: Inspect burst-clustered active work time alongside a day-grouped chronological **Timeline Feed** in the Workbench, or review any day's activity via `chaosfold daily get yesterday`.

```bash
# Start a tracked task with a guardrail and two dependent sub-tasks
chaosfold ws create api-latency --title "API Latency v2" \
  --goal "Reduce p99 latency below 80ms" \
  --add-caution "Never alter wire response schema without updating contract tests"

chaosfold ws create api-latency-profile --parent api-latency --status planned \
  --title "Profile Hot Path" --goal "Measure p99 breakdown across handlers"

chaosfold ws create api-latency-batch --parent api-latency --status planned \
  --depends-on api-latency-profile \
  --title "Batch Ledger Writes" --goal "Eliminate per-row fsync bottlenecks"

# Check wave readiness and full workstream detail
chaosfold ws dag api-latency
chaosfold ws get api-latency
```

---

## 3. Local Tables, External Data & Visual Views

When agents work with benchmarks, logs, or CSV/JSON exports, pasting raw rows into chat wastes tokens and loses precision. Chaosfold gives agents a local data workspace paired with visual pages in the Workbench:

1. **Versioned Local Tables (`chaosfold data`)**: Save CSV, TSV, JSONL, or Parquet outputs as versioned tables (`@ws/<name>` for task data or `@shared/<domain>/<name>` for recurring tables), update rows by key (`--pk`), and diff changes between versions (`chaosfold data diff`).
2. **Query External Files Without Copying (`chaosfold asset` / `chaosfold query`)**: Register existing local folders or S3/R2/HTTPS files and run read-only SQL queries directly against them without duplicating data.
3. **Interactive Visual Views (`chaosfold view`)**: Turn datasets into clean Workbench pages with KPI cards, multi-series charts, and automated checks so you can review results visually instead of reading raw JSON.

```bash
# Save a dataset, scaffold a visual View, verify its checks, and publish it to the Workbench
chaosfold data put @ws/service_metrics --pk service --file fixtures/service_metrics.jsonl
chaosfold view scaffold @ws/service_metrics --mount ws --category "Operations/SLO" > ./slo_view.json
chaosfold view check --file ./slo_view.json
chaosfold view put @ws/slo_overview --mount ws --category "Operations/SLO" --file ./slo_view.json
```

---

## 4. Multi-Space Isolation (Personal vs. Work)

If you use the same machine for personal projects and separate client or employer repositories, **Spaces** keep each world completely isolated—separate memories, tasks, tables, credentials, and sync settings—while sharing one local Workbench UI with a top-bar switcher.

- Routes automatically by Git remote or workspace folder (or explicitly via `--space <id>`).
- Named spaces never accidentally inherit your default space's mounts, sync remotes, or credentials.

```bash
# Create an isolated space routed by Git remote and folder path
chaosfold space init team-alpha \
  --label "Team Alpha" \
  --git-remote git.example.com/team-alpha \
  --path "/Users/demo/workspace/team-alpha/**"

# Confirm which space applies to your current directory
chaosfold space resolve
chaosfold space list
```

---

## 5. On-Demand Domain Skills

Instead of copying dozens of project-specific runbooks into your agent's global skill folder (where they bloat every unrelated chat), attach domain skills to a Memory Graph topic:

```bash
chaosfold skill save ./my-runbook-skill --link-memory ops.reliability-router --detach-host
```

Agents discover the skill automatically when working in that topic and load it only when needed.

---

## 6. Optional Encrypted Multi-Device Sync

Chaosfold is 100% local by default. If you work across multiple personal machines (for example, a laptop and a desktop or remote dev box), you can opt in to **mandatory end-to-end encrypted (`XChaCha20-Poly1305`)** sync over a **private Git repo**, a **synced cloud folder** (Dropbox, Google Drive Desktop, iCloud Drive, or Syncthing), or **S3 / R2**.

> **Encryption scope & key prerequisite**: Remote Control Plane sync (`[sync]`: memories, workstreams, todos, views) never uploads plaintext data payloads (only minimal sync coordination metadata such as `meta/manifest.json` and the Git mirror `README.md` are readable)—even if you forget a flag or an agent runs `sync init` for you. Create a random 256-bit key first (`chaosfold sync keygen`, written `chmod 0600`) and back it up with `chaosfold config export --passphrase "<strong-passphrase>"` (Argon2id + `XChaCha20-Poly1305`, stored in your password manager). For keys generated via `chaosfold sync keygen`, zero passphrase-derived material is stored in the cloud, so remote storage compromises are immune to offline passphrase guessing (note: `config export` packages on-disk key files, so any `CHAOSFOLD_SYNC_KEY` environment override must be transferred separately). See [security.md](security.md). *(Note: optional Data Plane `[data_plane]` open Parquet tables default to `encrypt_tables = false` for DuckDB/BI interop; set `encrypt_tables = true` in `config.toml` if you also want remote Parquet tables encrypted.)*

### Option A: Private Git Sync (Recommended Free Default)

```bash
chaosfold sync keygen
chaosfold sync init \
  --git https://git.example.com/demo-lab/chaosfold-sync.git
chaosfold sync status
```

### Option B: Synced Cloud Folder (Dropbox / Google Drive / iCloud Drive)

Point Chaosfold's filesystem sync backend at any folder synced by your desktop cloud drive client:

```bash
chaosfold sync keygen
chaosfold sync init-opendal \
  --provider fs \
  --root ~/Dropbox/chaosfold-sync
chaosfold sync status
```

> **Tips for cloud-drive folders**:
> - Mark the sync folder as **Available Offline / Always Keep on This Device** in your Dropbox, Google Drive, or iCloud client so sync files are not evicted to online-only placeholders.
> - Cloud-drive folders do not support atomic compare-and-swap writes, so remote snapshot compaction is disabled by default for safety. Everyday incremental sync on a fresh workspace works out of the box; however, if an **existing local workspace has already run automatic local compaction**, publishing its initial baseline snapshot to an empty cloud folder requires setting `single_writer = true` under `[sync.opendal]` (use only one primary writer for compaction). For automatic multi-device compaction without `single_writer`, prefer a private Git repo (Option A) or S3/R2 (Option C).

### Option C: S3 / R2 Sync

Define a named bucket mount in `~/.chaosfold/config.toml` and store its access keys in `~/.chaosfold/credentials.toml` (`chmod 0600` — hot-reloaded live by the running daemon and included when exporting to a second device via `chaosfold config export`; see [configuration.md](configuration.md)):

```toml
# ~/.chaosfold/config.toml
[mounts.demo_r2]
backend = "r2"
bucket = "demo-lab-memory"
region = "auto"
endpoint = "https://r2.example.com"
access_mode = "read_write"
```

```toml
# ~/.chaosfold/credentials.toml (chmod 0600)
[mounts.demo_r2]
access_key_id = "<your-access-key-id>"
secret_access_key = "<your-secret-access-key>"
```

Then create your encryption key and bind Control Plane sync to that mount:

```bash
chaosfold sync keygen
chaosfold sync init-opendal --mount demo_r2 --root control-plane
chaosfold sync status
```

*(Alternatively, you can pass `--provider s3|r2 --bucket ...` directly with `AWS_ACCESS_KEY_ID` / `AWS_SECRET_ACCESS_KEY` set in the daemon's environment—note that shell-local `export`s are not inherited by an already-running background daemon.)*

### Setting Up a Second Device

Export your settings, credentials, and encryption key as a single Argon2id + `XChaCha20-Poly1305` passphrase-protected bundle (`cfge2_...`) and import it on your second machine:

```bash
# On Machine A:
chaosfold config export --passphrase "choose-a-strong-passphrase"

# On Machine B:
chaosfold config import "<cfge2_...>" \
  --passphrase "choose-a-strong-passphrase" \
  --device-label "demo-laptop"
```

> **Synced cloud-folder note (Option B)**: `chaosfold sync init-opendal --provider fs` stores the local directory path in `[sync.opendal].root`. If Machine B uses a different home directory or cloud-drive folder location, update `[sync.opendal].root` in `~/.chaosfold/config.toml` on Machine B (and restart the daemon via `chaosfold serve --restart-if-running`) before running `chaosfold sync now`. If you enabled `single_writer = true` on Machine A for Option B remote compaction, keep `single_writer = false` on Machine B so only one device runs non-CAS remote compaction.

If two devices edit the same Memory article or versioned Data dataset offline at the same time, Chaosfold preserves both versions as inspectable conflict branches rather than silently dropping work (while scalar metadata fields and Daily Notes converge deterministically via HLC last-writer-wins).

---

## 7. Mobile & iPad Workbench Access (Tailscale)

Browse your Workstreams, Todos, Memory Graph, and Views from your phone or iPad over your private Tailscale network using a single-use 60-second QR code:

```bash
chaosfold remote tailscale on
chaosfold remote pair               # prints a 60s single-use pairing URL + terminal QR
chaosfold remote tailscale status
chaosfold remote tailscale off
```

---

## 8. Markdown & Obsidian Export / Import

Your data is never locked in. Export any Space into clean Markdown files with an `INDEX.md` (compatible with Obsidian and plain editors), or import existing Obsidian vaults and Claude memory folders:

```bash
# Export active space as Markdown / Obsidian vault
chaosfold export ./my-vault --link-style wikilink

# Preview and import an Obsidian vault or Claude memory directory under `personal.root`
# (on a brand-new space, first bootstrap a `--scope-id personal` memory as in Section 1 so `personal.root` exists;
#  omit `--scope-id` and `--parent` to import into the current workspace project scope)
chaosfold import ./existing-vault --format obsidian --scope-id personal --parent personal.root --dry-run
chaosfold import ./existing-vault --format obsidian --scope-id personal --parent personal.root
```

---

## 9. Agent Integrations, Upgrades & Troubleshooting

- **Global Agent Install**: Run `chaosfold install --claude --codex --cursor --antigravity` once; per-project scope is resolved automatically from each workspace `cwd` without scattering dotfiles into your repositories.
- **Safe Upgrades**: Run `chaosfold update` (standalone install, or delegates to Homebrew when Homebrew-managed) to update the binary, restart the local daemon, and refresh built-in skills without resetting your agent settings. If you run `brew upgrade chaosfold` directly, re-run `chaosfold install --<agent>` afterward whenever you want to refresh built-in agent skills immediately (running daemons auto-upgrade lazily on the next daemon-backed CLI/hook call, or restart immediately via `chaosfold serve --restart-if-running`).
- **Clean Uninstall**: `chaosfold uninstall --claude --codex --cursor --antigravity` removes only Chaosfold entries and leaves all third-party hooks and configs untouched.
- **Privacy & Reminder Controls**: Exclude directories from local session archiving via `[transcripts].exclude_paths` (or disable archiving via `enabled = false`), tune reminder verbosity via `[hooks] stop_nudge = "edits_only" | "all" | "off"` in `~/.chaosfold/config.toml`, and delete any archived session anytime via `chaosfold purge-transcript <session_id>`.
- **Self-Diagnosis**:
  - Run `chaosfold doctor` to verify local storage health.
  - Run **`/chaosfold-agent-doctor`** inside Claude Code, Codex, Cursor, or Antigravity if hooks stop firing, context isn't appearing, or `PATH` / config directories are out of sync.

---

## 10. Offline Memory Consolidation (`/chaosfold-dream`, Experimental)

When you run `/chaosfold-dream` inside a connected agent, it reviews recent locally archived conversations and captured corrections using your existing agent (with no extra API key), records consolidation proposals, and **automatically applies clear, high-confidence updates** (such as promoting unambiguous facts, superseding contradicted notes, or pruning obsolete items) while leaving ambiguous or higher-risk proposals pending for your review in the Workbench Inbox. This workflow is still evolving and strictly optional; you can also disable local transcript archiving altogether via `[transcripts] enabled = false` in `~/.chaosfold/config.toml`.
