<p align="center">
  <img src="assets/logo.svg" width="84" height="84" alt="Chaosfold logo" />
</p>

<h1 align="center">Chaosfold</h1>

<p align="center">
  <strong>Local-first shared memory, workstreams, and structured data for AI coding agents.</strong>
</p>

<p align="center">
  <a href="https://chaosfold.dev"><img src="https://img.shields.io/badge/website-chaosfold.dev-4f46e5" alt="Website: chaosfold.dev" /></a>
  <a href="https://github.com/chaosfold/chaosfold/releases"><img src="https://img.shields.io/github/v/release/chaosfold/chaosfold?display_name=tag&amp;color=6366f1" alt="Release" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-10b981" alt="License: Apache-2.0" /></a>
</p>

Chaosfold gives **Claude Code, Codex, Cursor, and Antigravity** one shared local workspace memory. Start a refactor in Antigravity, switch to Codex tomorrow and say *"continue"*—it picks up your exact goal, pinned pitfalls, open todos, and only the relevant notes, without stuffing giant static instruction files or sending your code to a cloud memory SaaS.

<p align="center">
  <a href="https://chaosfold.dev/demo">
    <img src="assets/demo-poster.png" alt="Watch the 60-second Chaosfold product demo (1080p 60fps) on chaosfold.dev/demo" width="100%" />
  </a>
</p>
<p align="center">
  <sub>Click to watch the 60-second 1080p 60fps demo on <a href="https://chaosfold.dev/demo">chaosfold.dev/demo</a> — Codex → Antigravity handoff in 5 words, live Memory Graph, and local Workbench.</sub>
</p>

---

## Architecture

<p align="center">
  <img src="assets/architecture-dark.svg" alt="Chaosfold Architecture — AI Agents, Single Rust Binary (Memory & Workflow Core, Data & Views), Live Workbench UI, and Optional Multi-Machine E2EE Sync" width="100%" />
</p>
<p align="center">
  <sub>Single local Rust binary connecting Claude Code, Codex, Cursor, and Antigravity with your local Workbench — 100% local by default, with optional end-to-end encrypted multi-device sync.</sub>
</p>

Interested in how the storage engine, rebuildable local index, and compiler-enforced 12-crate module boundaries work under the hood? See [docs/architecture.md](docs/architecture.md) and [docs/architecture-map.md](docs/architecture-map.md).

---

## Quickstart

### Let Your Coding Agent Install It

Paste this prompt into **Claude Code, Codex, Cursor, or Antigravity**:

```text
Read https://raw.githubusercontent.com/chaosfold/chaosfold/main/docs/agent-install.md and install Chaosfold for my coding agent.
```

### Or Install Manually

```bash
# Homebrew (macOS Apple Silicon & Linux)
brew install chaosfold/tap/chaosfold

# Or standalone installer (macOS Apple Silicon & Linux x86_64/arm64, glibc 2.35+)
curl -fsSL https://github.com/chaosfold/chaosfold/releases/latest/download/install.sh | sh
```

### Try It Locally (Zero System Changes)

```bash
# Launch a disposable demo Workbench seeded with synthetic project data
# (uses an isolated temp directory; never touches ~/.chaosfold or host hooks)
chaosfold demo
```

### Connect Your Coding Agents

```bash
# Install non-destructive hooks and skills for the agents you use
chaosfold install --claude --codex --cursor --antigravity

# Open the local Workbench UI (http://127.0.0.1:23653)
chaosfold ui --open
```

> **Host notes**: **Codex Desktop** users should restart Codex Desktop, open **Settings → Hooks**, and verify/trust the Chaosfold hooks (`Codex CLI`: start a new process); **Antigravity** users should start a new conversation for hooks to take effect. Run `/chaosfold-agent-doctor` in a new session to verify your setup or diagnose and repair hook, skill, PATH, or daemon issues.

### Upgrade

```bash
# Homebrew:
brew upgrade chaosfold

# Standalone installer:
chaosfold update
```

> Host hooks and interactive `chaosfold` commands (such as `ws status`, `memory`, `todo`, and `ui`) start the local background daemon automatically on demand; inspection commands like `status`, `navigate`, and `locate` also work offline directly without starting the daemon (note `locate` may record conceptual recall metadata locally), or you can run `chaosfold serve` in the foreground.

---

## Why Chaosfold?

Coding agents produce two kinds of durable work: **working context** (goals, decisions, pitfalls, and long-term notes) and **structured outputs** (tables, benchmarks, and charts). Chaosfold keeps both in one local binary—so agents stop forgetting what you decided yesterday and stop burning tokens by pasting thousands of raw rows into chat.

| Problem with Coding Agents | How Chaosfold Solves It |
| :--- | :--- |
| **Memory disappears after compaction (or bloats static instruction files)** | Organizes notes into a browsable **Memory Graph** so agents load only the 1–2 relevant topics on demand—offline, instant, and with zero cloud embedding calls. |
| **Context resets when switching tools** | Shared **Workstreams** carry goals, decisions, pinned **Cautions**, docs, todos, and sub-tasks live across Claude Code, Codex, Cursor, and Antigravity. |
| **Big tables and metrics blow up chat context** | Saves tabular outputs as local versioned tables queryable with SQL, and turns them into interactive **Views** (KPIs + charts + data checks) in the Workbench. |
| **Cloud lock-in & privacy worries** | 100% local by default under `~/.chaosfold`, exportable to plain Markdown / Obsidian anytime, with optional end-to-end encrypted personal multi-device sync. |

---

## What You Can Do With It

### 1. Shared Long-Term Memory
- **Topic-First Recall**: Instead of stuffing everything into a giant prompt file or guessing with black-box vector search, notes live in an explicit topic tree you can inspect and edit in the Workbench. Agents expand only what matches the current task.
- **Project vs. Personal Separation**: Automatically keeps cross-project habits separate from repo-specific conventions, and supports physically isolated **Spaces** (e.g. separating personal repos from client or employer workspaces).
- **On-Demand Domain Skills**: Keep project runbooks and specialized skills attached to relevant memory topics so they load only when needed instead of cluttering every unrelated chat.

### 2. Cross-Agent Workstreams & Execution Continuity
- **Seamless Compaction & Tool Handoff**: Track multi-step tasks in a **Workstream** shared across Claude Code, Codex, Cursor, and Antigravity. After a compaction—or when switching tools—your agent resumes with the exact status, decisions, and next steps.
- **Pinned Pitfalls (`Cautions`)**: Pin hard guardrails directly onto a task so every future session and sub-task sees known landmines upfront instead of repeating yesterday's mistake.
- **Sub-Tasks, Dependencies & Chronological Timeline**: Break large projects into child workstreams with wave dependencies (`ws dag`), review active burst stats alongside a day-grouped chronological **Timeline Feed**, and browse everything across projects in the **Daily Log**.

### 3. Zero-Token Local Tables & Visual Views
- **Keep Raw Data Out of Chat**: Save CSV, JSONL, or Parquet outputs to versioned local tables (`chaosfold data put`), register external files or S3/R2 buckets without copying them, and let agents run SQL queries locally instead of dumping raw rows into context.
- **Interactive Workbench Views**: Turn task results or recurring metrics into clean visual pages with KPI cards, multi-series charts, and automated data-quality checks.

### 4. Local-First by Default, Portable Everywhere
- **Live Local Workbench**: Explore your Memory Graph, Workstreams, Todos, Daily Logs, Tables, and Views in a local web UI (`chaosfold ui --open`)—plus optional private mobile/iPad access over Tailscale.
- **No Lock-In**: Export any Space to standard Markdown / Obsidian (`chaosfold export`) or import existing Obsidian vaults and Claude memory folders (`chaosfold import`).
- **Optional Encrypted Multi-Device Sync**: Keep everything on one machine by default, or enable optional end-to-end encrypted (`XChaCha20-Poly1305`) personal Control Plane sync across your devices over a private Git repo, a local synced cloud folder (Dropbox / Google Drive / iCloud Drive), or S3/R2 (optional Data Plane Parquet table encryption is configurable via `encrypt_tables = true`).

---

## Default Privacy & Local-First Behavior

- **100% local by default**: Everything stays on your machine under `~/.chaosfold`; remote sync and uploads are off out of the box.
- **Configurable local session history**: Local session transcripts can be excluded by directory or turned off completely.
- **Quiet by default**: Casual Q&A stays silent; end-of-turn reminders trigger only on unpersisted work and can be tuned or silenced.
- **Automatic secret & `<private>` scrubbing**: Common credentials and `<private>...</private>` blocks are blocked or masked before saving.
- **Selective delete & clean uninstall**: Remove any archived session anytime, or uninstall host integrations cleanly without touching third-party agent configs.

See [docs/features.md](docs/features.md) and [docs/configuration.md](docs/configuration.md) for privacy toggles and cleanup commands.

---

## Everyday Commands

```bash
# Check active workstream, pinned cautions & memory topics
chaosfold ws status && chaosfold navigate

# Search across memories, workstreams, todos, docs, tables & views
chaosfold locate --query "idempotency" --scope all

# Track a multi-step task with guardrails and todos
chaosfold ws create checkout-v2 --title "Checkout Latency v2" --goal "Cut p99 below 80ms"
chaosfold todo create --workstream checkout-v2 --priority p1 "Benchmark batch ledger writes"

# Save a local versioned table and scaffold a visual View
chaosfold data put @ws/latency_bench --format jsonl --file - <<'JSONL'
{"stage":"baseline","p99_ms":215.4}
{"stage":"batch_ledger","p99_ms":61.2}
JSONL
chaosfold view scaffold data://ws/checkout-v2/latency_bench --mount ws

# Verify local storage integrity
chaosfold doctor
```

---

## Documentation

- [docs/agent-install.md](docs/agent-install.md) — Self-contained install guide you can hand directly to Claude Code, Codex, Cursor, or Antigravity.
- [docs/features.md](docs/features.md) — User & Agent Guide covering Memory, Workstreams, Data & Views, Multi-Space isolation, optional Multi-Device Sync, Tailscale mobile access, and Obsidian export/import.
- [docs/config.example.toml](docs/config.example.toml) — Copy-ready annotated `config.toml` template with safe local-first defaults.
- [docs/configuration.md](docs/configuration.md) — Full `config.toml`, `credentials.toml`, directory layout, and environment variable reference.
- [docs/security.md](docs/security.md) — Cryptography and security model (`XChaCha20-Poly1305`, `OsRng` `sync.key`, Argon2id `cfge2_` config bundles, and `SecretGuard`).
- [docs/architecture.md](docs/architecture.md) & [docs/architecture-map.md](docs/architecture-map.md) — Storage engine design, consistency invariants, and live compiler-verified 12-crate + Web UI architecture map.

---

## Building from Source

Requires Rust (stable) and Node.js 22+ (`>= 22.12`):

```bash
cd web-ui && npm ci && npm run build && cd ..
KERNEL_REQUIRE_EMBEDDED_UI=1 cargo build --release -p kernel-cli
./target/release/chaosfold --version
```

---

## License & Governance

- Licensed under the **Apache License 2.0** ([LICENSE](LICENSE)); third-party notices in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
- Security disclosures & release provenance verification: [SECURITY.md](SECURITY.md) (`security@chaosfold.dev`).
- Contributions & community standards: [CONTRIBUTING.md](CONTRIBUTING.md) (solo-maintainer model; issues & discussions welcome) and [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md).
