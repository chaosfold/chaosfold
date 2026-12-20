<p align="center">
  <img src="assets/logo.svg" width="84" height="84" alt="Chaosfold logo" />
</p>

<h1 align="center">Chaosfold</h1>

<p align="center">
  <strong>Local-first long-term memory, workstreams, and live workbench for AI agents.</strong>
</p>

<p align="center">
  <a href="https://chaosfold.dev"><img src="https://img.shields.io/badge/website-chaosfold.dev-4f46e5" alt="Website: chaosfold.dev" /></a>
  <a href="https://github.com/chaosfold/chaosfold/releases"><img src="https://img.shields.io/github/v/release/chaosfold/chaosfold?display_name=tag&amp;color=6366f1" alt="Release" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-10b981" alt="License: Apache-2.0" /></a>
</p>

Chaosfold gives Claude Code, Codex, Cursor, and Antigravity shared long-term memory and workstreams across sessions, context compactions, and multi-agent handoffs—without sending your code or notes to a hosted memory SaaS.

<p align="center">
  <a href="https://chaosfold.dev/demo">
    <img src="assets/demo-poster.png" alt="Watch the 60-second Chaosfold product demo (1080p 60fps) on chaosfold.dev/demo" width="100%" />
  </a>
</p>
<p align="center">
  <sub>Click to watch the 60-second 1080p 60fps product demo on <a href="https://chaosfold.dev/demo">chaosfold.dev/demo</a> — Codex → Antigravity handoff in 5 words, 134-node Constellation, and 4-phase Dreaming.</sub>
</p>

---

## Try It Locally (Zero System Changes)

```bash
# Launch a disposable demo Workbench seeded with synthetic project data
# (uses an isolated temp directory; never touches ~/.chaosfold or host hooks)
chaosfold demo
```

---

## Architecture

<p align="center">
  <img src="assets/architecture-dark.svg" alt="Chaosfold Architecture — AI Agents, Single Rust Binary (Memory & Workflow Core, Data & Views), Live Workbench UI, and Multi-Machine E2EE Sync" width="100%" />
</p>
<p align="center">
  <sub>Single Rust binary connecting Claude Code, Codex, Cursor, and Antigravity with your local Workbench — 100% local by default, with optional E2EE multi-machine sync.</sub>
</p>

<details>
<summary><strong>📸 Expand Workbench Screenshots (Workstreams · Memory Constellation · Dynamic Views)</strong></summary>

<br />

Run `chaosfold demo` to explore every screen locally in an isolated temporary workspace with synthetic data (134-node 4-galaxy Memory Graph, 3-wave Execution DAG, and verified Parquet Views):

### Workstreams, Pinned Cautions & 3-Wave Execution DAG
Coordinate multi-session work and parallel agent waves with inherited Cautions, Markdown Refs, and live SSE Todos.

<p align="center">
  <img src="assets/workbench-workstreams.png" alt="Chaosfold Local Workbench — Workstreams, Pinned Cautions, 3-Wave Execution DAG, and Todos" width="100%" />
</p>

### White-Box Memory Constellation
Hierarchical topic routers, cross-domain semantic links, and activation decay—deterministic retrieval with zero vector-DB drift.

<p align="center">
  <img src="assets/workbench-memory-graph.png" alt="Chaosfold Memory Graph & White-Box Search Studio — 134-node 4-galaxy Constellation with 204 typed cross-domain edges" width="100%" />
</p>

### Zero-Token Parquet Analytics & Dynamic Views
Persist tabular benchmarks and telemetry as versioned ZSTD Parquet, query them with embedded DataFusion SQL, and attach pre-commit SQL assertions (`All Checks Green`) to interactive charts.

<p align="center">
  <img src="assets/workbench-views.png" alt="Chaosfold Dynamic Views — Pre-commit SQL Assertions, KPI Strip, and Multi-Layer Composed Trend Charts" width="100%" />
</p>

</details>

---

## Install

### Homebrew (macOS & Linux)

```bash
brew install chaosfold/tap/chaosfold

# Optional: run the local daemon as a background service
brew services start chaosfold
```

### Standalone Installer (macOS arm64/x86_64 & Linux x86_64/arm64)

```bash
curl -fsSL https://github.com/chaosfold/chaosfold/releases/latest/download/install.sh | sh
```

> Prebuilt Linux binaries target **glibc 2.35+** (Ubuntu 22.04+, Debian 12+, Fedora 36+, RHEL/Rocky 9+, Arch). Without `brew services`, any `chaosfold` CLI command or host hook automatically starts `chaosfold serve` on demand over a local Unix Domain Socket (`~/.chaosfold/run/daemon.sock`).

### Upgrade

```bash
# If installed via Homebrew:
brew upgrade chaosfold

# If installed via standalone installer:
chaosfold update
```

---

## Connect Your Coding Agents

Install non-destructive hooks and CLI skills for the agents you use:

```bash
chaosfold install --claude --codex --cursor --antigravity
```

> **Host notes**: **Codex Desktop** users should restart Codex Desktop and open **Settings → Hooks** to confirm all Chaosfold hooks are enabled (`Codex CLI`: start a new process); **Antigravity** users should start a new conversation for hooks to take effect.

Open the local Workbench UI (`http://127.0.0.1:23653`):

```bash
chaosfold ui --open
```

### Default Privacy & Local-First Behavior
- **100% local by default**: Everything stays under `~/.chaosfold`; Control Plane sync and Data Plane remote uploads are disabled out of the box (`mode = "local"`).
- **Local transcript archive**: Installed hooks archive local session transcripts into `~/.chaosfold` for `/chaosfold-dream` offline consolidation; exclude any path via `[transcripts].exclude_paths` or disable via `enabled = false` in `~/.chaosfold/config.toml`.
- **Quiet Stop hooks by default**: Casual Q&A stays silent while background transcript archiving and edit/retraction guards stay active (`[hooks] stop_nudge = "edits_only"` by default in `~/.chaosfold/config.toml`; set `"all"` for strict discussion nudges or `"off"` to silence all reminders).
- **Automatic secret & `<private>` scrubbing**: Common credential tokens and `<private>...</private>` spans are stripped before persisting memories, todos, notes, and transcripts.
- **Selective purge**: Delete any archived session anytime via `chaosfold purge-transcript <session_id>` or the Workbench UI.
- **Clean uninstall**: Remove all host hooks, rules, and skills without touching third-party config via `chaosfold uninstall --claude --codex --cursor --antigravity`.

---

## Why Chaosfold?

| Problem with Coding Agents | How Chaosfold Solves It |
| :--- | :--- |
| **Memory evaporates after compaction (or bloats `CLAUDE.md`)** | Hierarchical **Memory Graph** (`navigate` / `locate`) with topic routers, activation decay, freshness advisories, and guardrail Evals—white-box retrieval in ~2ms with zero vector-DB drift. |
| **Repeated mistakes & lost context across tools** | **Workstreams** persist goals, decisions, pinned **Cautions**, Markdown refs, Todos, and multi-wave child DAGs shared live across Claude Code, Codex, Cursor, and Antigravity. |
| **Noisy uncurated agent logs** | **4-phase Dreaming** (`/chaosfold-dream`) consolidates cold transcripts, recall misses, and inbox learnings into typed reflection proposals using your existing host agent (zero extra LLM API key). |
| **Token bloat from dumping CSV/JSON tables into chat** | Versioned ZSTD **Parquet datasets** (`chaosfold data put`) + embedded **DataFusion SQL** + declarative **Dynamic Views** (`chaosfold view put`) with KPI strips, charts, and pre-commit SQL assertions. |
| **Cloud lock-in & multi-machine drift** | Append-only ZSTD **OpLog + Snapshots** with disposable rebuildable SQLite index (`chaosfold doctor`), optional end-to-end encrypted (`XChaCha20-Poly1305`) Git / OpenDAL sync, and optional Tailscale mobile/iPad pairing. |

---

## Core Capabilities

### 1. Long-Term Agent Memory (Graph-First + Dreaming)
- **Progressive Disclosure Without Vector-DB Drift**: Instead of dumping a 3,000-line `CLAUDE.md` into every prompt or relying on fuzzy black-box embeddings, Chaosfold organizes knowledge into explicit `abstract` topic routers → `summary` → `detailed` leaves linked by typed edges (`load_next`, `related`, `supersedes`, `governs_asset`, `routes_skill`). Agents start from compact `init_set` roots and drill into only the 1–2 relevant branches over local UDS (~2ms).
- **Activation Decay, Freshness & Guardrail Evals**: Tracks citation recency and separates evergreen principles (`conceptual`) from time-sensitive specs (`workflow` / `volatile`). Surfaces stale advisories automatically, handles explicit contradiction patching (`supersedes`), records recall feedback (`helpful` / `missed` / `stale`), and runs guardrail **Evals** so critical rules never silently regress.
- **4-Phase Offline Dreaming (`/chaosfold-dream`)**: Periodically consolidates archived cold transcripts, recall misses, and Learning Inbox corrections into structured Reflection Proposals (`promote_learning`, `update_memory`, `prune`) using your existing host coding agent—compounding knowledge across weeks with **zero extra LLM API key**.
- **Scoped Isolation & On-Demand Portable Skills**: Automatically separates personal habits (`personal.*`) from per-repo memory (`project:<repo>`), with optional multi-space physical isolation (e.g., work vs. open-source). Domain skills attach to graph routers via `chaosfold skill save --link-memory` for on-demand loading without polluting host auto-loaded skill folders.

### 2. Cross-Agent Workstreams & Execution Continuity
- **Instant Compaction Recovery & Multi-Agent Handoff**: Bind multi-step engineering tasks to a **Workstream** carrying `goal`, `current_state`, `decisions`, `open_questions`, `next_steps`, `touched_files`, Markdown Refs, Timeline, and Todos. Whether a chat compacts mid-task or you hand off between **Claude Code, Codex, Cursor, and Antigravity**, `chaosfold ws status` restores exact state in ~2ms.
- **Pinned Cautions & Learning Loop**: Pin hard task guardrails directly onto a Workstream (`cautions`) and capture corrections via `chaosfold learning capture` auto-linked to the active stream—every subsequent session and child branch sees those warnings upfront so agents stop repeating yesterday's mistake.
- **1-Level Child Workstreams & Multi-Wave DAGs**: Decompose complex refactors, parallel RCAs, or staged rollouts (`W1 + W2 → W3`) into child workstreams with `--parent` and `--depends-on`. Children live-inherit master Cautions, compute wave readiness automatically (`chaosfold ws dag`), and auto-complete their linked parent Todo on close.
- **Daily Episodic Log & Live SSE Workbench**: Automatically weaves each day's workstreams, docs, commits, and archived sessions into date-navigable logs (`chaosfold daily get yesterday`), mirrored in real time over SSE to the local Workbench (with optimistic concurrency control and optional Tailscale mobile/iPad access).

### 3. Zero-Token Data & Views · Multi-Machine E2EE Sync
- **Catalog-Guided Analytics (`Data Plane` → `Dynamic Views`)**: Control Plane's Asset Catalog (`schemas`, `when_to_use`, SQL `access_recipe`) teaches agents how to query versioned ZSTD Parquet tables and zero-copy external files via embedded Apache DataFusion SQL, then publish verifiable KPI strips and multi-layer charts (`All Checks Green`) for rapid human review.
- **Conflict-Free Replication (`OpLog + Snapshots`)**: All Control Plane state persists as append-only ZSTD OpLog + Snapshots—guaranteeing zero SQLite merge conflicts, 100% rebuildable local SQLite parity (`chaosfold doctor`), and optional end-to-end encrypted (`XChaCha20-Poly1305`) Git / OpenDAL multi-machine sync alongside content-addressed Parquet blob backup.

---

## Everyday CLI Cheat Sheet

```bash
# Inspect active workstream, cautions & top memory routers
chaosfold ws status && chaosfold navigate

# Search across memories, workstreams, todos, refs, assets & views
chaosfold locate --query "idempotency" --scope all

# Track a multi-step task with cautions and todos
chaosfold ws create checkout-v2 --title "Checkout Latency v2" --goal "Cut p99 below 80ms"
chaosfold todo create --workstream checkout-v2 --priority p1 "Benchmark batch ledger writes"

# Store a versioned Parquet dataset and scaffold a visual View
chaosfold data put @ws/latency_bench --file bench.jsonl
chaosfold view scaffold data://ws/checkout-v2/latency_bench --mount ws

# Consolidate undreamed sessions & learnings (zero extra LLM key)
chaosfold dream status

# Verify replayability parity between live SQLite index and OpLog/Snapshots
chaosfold doctor
```

---

## Building from Source

Requires Rust (stable) and Node.js 20+:

```bash
cd web-ui && npm ci && npm run build && cd ..
KERNEL_REQUIRE_EMBEDDED_UI=1 cargo build --release -p kernel-cli
./target/release/chaosfold --version
```

---

## License & Governance

- Licensed under the **Apache License 2.0** ([LICENSE](LICENSE)); third-party embedded component notices in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
- Security disclosures: see [SECURITY.md](SECURITY.md) (`security@chaosfold.dev`).
- Contributions & issue policy: see [CONTRIBUTING.md](CONTRIBUTING.md) (solo-maintainer model; issues & reproductions welcome).
