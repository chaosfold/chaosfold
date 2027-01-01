# Chaosfold Compiler-Enforced Architecture Map

> Auto-generated deterministically from observed Cargo metadata (`scripts/workspace-inventory.mjs`), `tools/arch-check` (`syn` AST), the TypeScript `TypeChecker`, and `architecture/contract.json`.
> Never hand-edit this file. Regenerate via `node scripts/arch-guard.mjs generate-map` and verify via `node scripts/arch-guard.mjs check-map`.

## 1. Global Snapshot

| Dimension | Status / Count | Provenance & Authority Gate |
|---|---:|---|
| Workspace packages | 12 (11 prod, 1 tooling) | **[Observed]** `cargo metadata --locked` via `scripts/workspace-inventory.mjs` |
| Contract capability call sites | 61 declared (0 legacy debt) | **[Declared]** verified in `arch-guard check` via `clippy.toml` + `--force-warn clippy::disallowed_methods` |
| Intra-crate cyclic module edges | 38 | **[Observed]** `tools/arch-check` Tarjan SCC exact edge set |
| Web UI static boundary graph | 0 cycles, 0 reverse edges, 0 prod->test, 0 cross-feature, 0 legacy TSX | **[Observed]** TypeScript `TypeChecker` |
| Production lint escapes / exhaustiveness gaps | 0 / 0 | **[Observed]** `tools/arch-check` (`cfg_eval` + `exhaustiveness`) |

## 2. Observed Rust Workspace Topology (`[compiler-confirmed]` from Cargo metadata)

```mermaid
flowchart BT
  chaosfold_arch_check["chaosfold-arch-check (tooling)"]
  kernel_app["kernel-app (L1-application)"]
  kernel_cli["kernel-cli (L2-frontend)"]
  kernel_core["kernel-core (L0-foundation)"]
  kernel_daemon["kernel-daemon (L2-runtime)"]
  kernel_data["kernel-data (L1-engine)"]
  kernel_hooks["kernel-hooks (L1-edge)"]
  kernel_remote["kernel-remote (L0-remote)"]
  kernel_search["kernel-search (L1-engine)"]
  kernel_store["kernel-store (L0-storage)"]
  kernel_sync["kernel-sync (L1-engine)"]
  kernel_uds["kernel-uds (L1-edge)"]
  kernel_app --> kernel_core
  kernel_app --> kernel_data
  kernel_app --> kernel_store
  kernel_cli --> kernel_core
  kernel_cli --> kernel_daemon
  kernel_cli --> kernel_data
  kernel_cli --> kernel_hooks
  kernel_cli --> kernel_search
  kernel_cli --> kernel_store
  kernel_cli --> kernel_sync
  kernel_cli --> kernel_uds
  kernel_daemon --> kernel_app
  kernel_daemon --> kernel_core
  kernel_daemon --> kernel_data
  kernel_daemon --> kernel_hooks
  kernel_daemon --> kernel_remote
  kernel_daemon --> kernel_search
  kernel_daemon --> kernel_store
  kernel_daemon --> kernel_sync
  kernel_daemon -. dev .-> kernel_uds
  kernel_data --> kernel_core
  kernel_hooks --> kernel_core
  kernel_remote --> kernel_core
  kernel_search --> kernel_core
  kernel_search --> kernel_store
  kernel_store --> kernel_core
  kernel_sync --> kernel_core
  kernel_sync --> kernel_remote
  kernel_sync --> kernel_store
  kernel_uds --> kernel_core
```

| Crate | Layer | Path | Exclusive External Deps Owned | Role |
|---|---|---|---|---|
| `chaosfold-arch-check` | `tooling` | `tools/arch-check` | — | Build-time syn AST indexer for span-to-item ownership, module SCCs, lint-escape detection, and exhaustive dispatch auditing. |
| `kernel-app` | `L1-application` | `crates/app` | — | HTTP-free control-plane application services owning all 8 mutable write boundaries (common CAS/guard/request, dataset, workstream/DAG, todo, knowledge, recipe/views, eval). |
| `kernel-cli` | `L2-frontend` | `crates/cli` | — | User and agent CLI frontend, installer, self-updater, and daemon launcher. |
| `kernel-core` | `L0-foundation` | `crates/core` | zstd | Domain models, HLC, OpLog wire types, bounded ZSTD codecs, atomic FS publisher, exhaustive SecretGuard. |
| `kernel-daemon` | `L2-runtime` | `crates/daemon` | axum, flate2 | Axum HTTP/SSE control server, CAS write handlers, Data Plane orchestrator, Dream & Reflection workflows, pairing auth. |
| `kernel-data` | `L1-engine` | `crates/data` | datafusion | Managed Parquet ingestion, schema inference, and bounded DataFusion SQL query engine. |
| `kernel-hooks` | `L1-edge` | `crates/hooks` | — | Host coding-agent transcript parsers and hook formatters. |
| `kernel-remote` | `L0-remote` | `crates/remote` | opendal | Consolidated capability-gated OpenDAL + S3/FS remote object layer (sole owner of opendal). |
| `kernel-search` | `L1-engine` | `crates/search` | — | Cross-entity FTS5/BM25/graph-activation locate and retrieval engine. |
| `kernel-store` | `L0-storage` | `crates/store` | rusqlite | Control Plane WAL/OpLog, rebuildable SQLite index.db projection, chunked snapshots, algebraic merge, MemoryGraph, LiveSecurityBundle. |
| `kernel-sync` | `L1-engine` | `crates/sync` | argon2, chacha20poly1305 | Control Plane sync protocol (push/pull/compaction/GC), encrypted bundles, Git & OpenDAL control-plane remotes. |
| `kernel-uds` | `L1-edge` | `crates/uds` | — | Local Unix domain socket client, daemon bootstrap, process flock, and log rotation. |

## 3. Single-Owner Capability Matrix (`[contract-declared, Clippy & syn-AST verified in check]`)

| Rule | Capability | Sole Authoritative Owner | Owners | Ephemeral | Legacy Debt |
|---|---|---|---:|---:|---:|
| `ARCH-E010` | Durable File Publish / Replace | crates/core/src/atomic_fs.rs (atomic_write_bytes / atomic_write_bytes_secure) | 4 | 11 | 0 |
| `ARCH-E011` | Direct File Write / Create / OpenOptions | crates/core/src/atomic_fs.rs (durable files), crates/store/src/oplog/ (WAL), crates/uds/src/lib.rs & crates/daemon/src/lib.rs (flocks) | 15 | 10 | 0 |
| `ARCH-E013` | Direct SQLite Connection Opening | crates/store/src/store/ (Store::open_with_layout / open_read_conn / shadow_db) | 12 | 0 | 0 |
| `ARCH-E014` | Direct Unbounded ZSTD Codecs | crates/core/src/limits.rs (zstd_encode_bounded / zstd_decode_bounded) | 2 | 0 | 0 |
| `ARCH-E015` | Direct OpenDAL Operator Construction & Unrestricted Data Plane Resolution | crates/remote/src/config.rs (build_hardened_fs_operator / build_s3_operator) & crates/daemon/src/data_plane/config.rs (resolve_data_plane) | 4 | 0 | 0 |
| `ARCH-E016` | Raw Unchecked UDS HTTP Status Inspection | crates/uds/src/lib.rs (UdsClient::request_ok / healthz_json_once) | 1 | 1 | 0 |
| `ARCH-E041` | Direct DataFusion SessionContext Construction | crates/data/src/query.rs (build_sandboxed_session_context) | 1 | 0 | 0 |
| `ARCH-E042` | Panicking chrono::TimeDelta::days / Duration::days | crates/core/src/models/mod.rs (checked_sub_days_utc / checked_sub_days_date / checked_add_days_date) | 0 | 0 | 0 |
| `ARCH-E028` | Closed OpPayload::AssetUpsert Construction | crates/store/src/dataset/command.rs & command_publications.rs (DatasetCommand) + designated non-dataset asset factories | 11 | 0 | 0 |
| `ARCH-E028` | Closed OpPayload::WorkstreamUpsert Construction | crates/app/src/workstream/ops.rs (kernel-app workstream domain) + demo seed fixture | 5 | 0 | 0 |
| `ARCH-E028` | Closed OpPayload::TodoUpsert Construction | crates/app/src/todo/mutation.rs & crates/app/src/workstream/ops.rs + demo seed fixture | 4 | 0 | 0 |
| `ARCH-E028` | Closed OpPayload::MemoryUpsert Construction | crates/app/src/knowledge/memory_ops.rs (kernel-app knowledge domain) + vault import & demo fixtures | 4 | 0 | 0 |
| `ARCH-E028` | Closed OpPayload::LearningUpdateStatus Construction | crates/app/src/knowledge/learning.rs (kernel-app knowledge domain) | 1 | 0 | 0 |
| `ARCH-E028` | Closed OpPayload::DailyNoteUpsert Construction | crates/app/src/knowledge/daily.rs (kernel-app knowledge domain) + demo fixture | 2 | 0 | 0 |
| `ARCH-E028` | Closed OpPayload::RecipeUpsert Construction | crates/app/src/recipe/ops.rs (kernel-app recipe domain) + demo fixture | 2 | 0 | 0 |
| `ARCH-E028` | Closed OpPayload::EvalCaseUpsert Construction | crates/app/src/eval/mutation.rs (kernel-app eval domain) + demo fixture | 2 | 0 | 0 |
| `ARCH-E029` | Daemon & App Unchecked Store::commit_* CAS Bypass Guard (syn-AST) | crates/app/src/common/cas.rs (commit_with_implicit_cas) & kernel_store::RevisionCheck | 0 | 0 | 0 |
| `ARCH-E045` | Exhaustive OpPayload Variant Write Classification (syn-AST) | crates/core/src/ops.rs <-> architecture/contract.json | 28 | 0 | 0 |
| `ARCH-E046` | Raw SnapshotManifest.covered_frontier Read / Destructure Guard (syn-AST) | crates/store/src/frontier.rs (FrontierState::is_segment_covered_by_manifest / covers_manifest) | 3 | 0 | 0 |
| `ARCH-E047` | Source-Level fs::rename Cross-Platform & --skip-clippy Guard (syn-AST) | crates/core/src/atomic_fs.rs (atomic_write_bytes / atomic_write_bytes_secure) | 3 | 0 | 0 |

### Legacy Capability Debt Ledger (Ratcheted to Shrink Only)

| Rule | Target Wave | File | Item | Callee | Sites |
|---|---|---|---|---|---:|

## 4. Intra-Crate Module SCC Debt Ledger (`[source-inferred]` via `tools/arch-check`)

| Package | Top Modules | Cyclic Edges (Observed) | Non-Trivial SCCs | Unresolved Refs |
|---|---:|---:|---|---:|
| `chaosfold-arch-check` | 7 | 0 | none (acyclic) | 0 |
| `kernel-app` | 7 | 0 | none (acyclic) | 0 |
| `kernel-cli` | 7 | 2 | 2-mod SCC: commands, demo | 0 |
| `kernel-core` | 19 | 0 | none (acyclic) | 0 |
| `kernel-daemon` | 22 | 21 | 8-mod SCC: analytical, asset_store, auto_dream, daily_handlers, data_handlers, dream, handlers, view_handlers | 0 |
| `kernel-data` | 6 | 0 | none (acyclic) | 0 |
| `kernel-hooks` | 3 | 0 | none (acyclic) | 0 |
| `kernel-remote` | 5 | 0 | none (acyclic) | 0 |
| `kernel-search` | 6 | 0 | none (acyclic) | 0 |
| `kernel-store` | 24 | 15 | 7-mod SCC: apply, daily, frontier, oplog, replay_guard, snapshot, store | 0 |
| `kernel-sync` | 9 | 0 | none (acyclic) | 0 |
| `kernel-uds` | 2 | 0 | none (acyclic) | 0 |

## 5. Web UI 5-Layer Topology (`[observed]` via TypeScript `TypeChecker`)

Strict unidirectional value-import order: `types -> lib -> api -> components -> app` (observed: 0 cycles, 0 reverse edges, 0 prod->test imports, 0 cross-feature imports; shared component domains: `markdown`; independent `.tsx` raw-API ban enforced).

| Layer | Boundary Owners / Policy |
|---|---|
| `types` | Pure TypeScript domain contracts (`web-ui/src/types.ts`, `web-ui/src/types/`). |
| `lib` | Pure UI utilities & race/draft guards (`useDraftSaveGuard`, `useLatestRequest`). |
| `api` | Sole owners of `fetch` (`web-ui/src/lib/api/client.ts`, `web-ui/src/lib/api/dataApi.ts`) and `EventSource` (`web-ui/src/lib/api/events.ts`); external callers must import `web-ui/src/lib/api.ts`. |
| `components` | React views & guarded feature hooks (29 registered `.ts` API hooks; `.tsx` views permanently banned from raw `api`; sibling feature slices isolated under `ARCH-E048`). |
| `app` | Top-level application shell, daemon session orchestration, and entrypoint (`App.tsx`, `main.tsx`, `web-ui/src/app/`). |

## 6. Agent & Maintainer Commands

- Full verification gate: `node scripts/arch-guard.mjs check`
- Governance canary self-test: `node scripts/arch-guard.mjs --self-test`
- Inspect local neighborhood before editing: `node scripts/arch-guard.mjs inspect <crate|file|ARCH-E0XX>`
- Open interactive HTML Architecture Cockpit: `node scripts/arch-guard.mjs view`
