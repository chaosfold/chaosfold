# Chaosfold Architecture & Storage Foundation Contract

> Authoritative structural map for contributors and coding agents. Mechanical architecture governance lives in `architecture/contract.json` and `scripts/arch-guard.mjs` (backed by `tools/arch-check`, Clippy, and TypeScript `TypeChecker`); the auto-generated living topology map lives in `docs/architecture-map.md`. Every file path cited in these documents is verified by CI.

## 1. Three-Layer Storage-First Architecture

Chaosfold separates its **frozen storage & replication kernel** from domain projections and upper-layer interactive capabilities so new features can evolve rapidly without destabilizing persistence, sync, or recovery:

```text
Layer 2 — Upper Capabilities & Ephemeral Runtimes (CLI / HTTP / Web UI / Skills / Dream / Future Agent Runners)
            Must reuse Layer 0 primitives; ephemeral runtime state stays machine-local & non-replicated.
            |
            v
Layer 1 — Core Domain Projections (Memory Graph, Workstreams/DAG, Todos, Daily, Learnings, Evals, Views, Assets)
            Read projections & domain handlers; writes go through CAS-guarded OpPayloads.
            |
            v
Layer 0 — Frozen Storage, Replication & Isolation Kernel (crates/core, crates/store, crates/sync)
            Append-only WAL/OpLog -> Rebuildable SQLite projection -> Chunked Snapshot + Data Plane + SecretGuard.
```

### Unidirectional Crate Topology
- `crates/core`: models, HLC, OpLog wire types, bounded codecs (`crates/core/src/limits.rs`), atomic FS publisher (`crates/core/src/atomic_fs.rs`), exhaustive secret guard (`crates/core/src/redact_ops.rs`).
- `crates/remote`: consolidated capability-gated OpenDAL + S3/R2/FS object layer (`crates/remote/src/config.rs`, `ControlPlaneObjectStore`, `DataPlaneObjectStore`, `ReadOnlyCloudAsset`; sole owner of `opendal`).
- `crates/store`: Control Plane WAL/OpLog, rebuildable SQLite `cache/index.db` (`SQLITE_SCHEMA_VERSION=31`), chunked snapshots (`crates/store/src/snapshot/budget.rs`), algebraic merge/tombstones, narrow FTS5 search session (`crates/store/src/store/search_queries.rs`), read-only Cursor `state.vscdb` reader (`crates/store/src/external_vscdb.rs`), `MemoryGraph`, `LiveSecurityBundle` (sole production owner of `rusqlite`).
- `crates/data`: pure DataFusion analytical/Parquet engine depending strictly on `core` (decoupled from `store` and SQLite).
- `crates/app`: HTTP-free L1-application write-boundary layer owning the application write authorities for managed datasets, workstreams, todos, memories, learnings, daily notes, recipes, and eval cases (`common/`, `dataset/`, `workstream/`, `todo/`, `knowledge/`, `recipe/`, `eval/`) with zero internal module cycles and zero HTTP/OpenDAL/SQLite/search dependencies. Non-dataset external/skill `OpPayload::AssetUpsert` factories in `crates/daemon` remain explicitly closed and audited under `ARCH-E028`.
- `crates/sync`, `crates/search`: peer domain engines depending strictly on `core` + `store` (+ `remote` for `sync`; never on `daemon`).
- `crates/daemon`: Axum HTTP/SSE control server, `ws_write_lock` / `commit_with_implicit_cas` handlers, Data Plane orchestrator, Dream & Reflection workflows, pairing auth.
- `crates/cli`, `crates/hooks`, `crates/uds`, `web-ui`: thin UX/IPC/browser frontends over the daemon API.

## 2. Six Core Data-Flow Call Chains

1. **Control Plane Write (`API/CLI -> Store`)**:
   `crates/daemon/src/handlers/request_ctx.rs` (`commit_with_implicit_cas`) -> `crates/store/src/store/commit.rs` (`commit_durable_tx` under `BEGIN IMMEDIATE` + `verify_revision_in_tx` + `redact_ops` + WAL append + `apply_op_in_tx` + authoritative in-tx `CommitOutcome` receipts) -> `run_post_commit_maintenance` (infallible post-commit `MemoryGraph` patch with `graph_dirty` self-healing + optional WAL seal; never turns a durable commit into `Err`).
2. **Multi-Replica Sync & Compaction (`Sync <-> Store`)**:
   `crates/sync/src/pull.rs` (strict `SYNC_PROTOCOL_VERSION=5` / `SNAPSHOT_FORMAT_VERSION=4` / `OPLOG_SCHEMA_VERSION=2` gates; download remote OpLog segments & epoch-scoped snapshots under bounded ZSTD limits; verify live manifest generation in `crates/sync/src/opendal_remote/push.rs` before normal segment uploads) -> `crates/store/src/store/shadow_db.rs` (rebuild/merge into shadow SQLite DB -> `enforce_tombstones_after_merge` with unified monotonic `pruned_through_hlc` suppression -> atomic DB swap + `sync_parent_dir`, poisoning `wal_projection_dirty` on swap failure) -> `crates/store/src/frontier.rs` (`FrontierState` computes contiguous `verified_contiguous` frontiers, enforces unified retention dominance, and proves content-addressed segment coverage via `covered_segment_names` + `is_segment_covered_by_manifest` across Pull, Upload, Rebuild, Local Prune, and Remote GC).
3. **Transcript Ingest & Dream Consolidation (`Hooks -> Store -> Dream`)**:
   `crates/cli/src/commands/dispatch_core.rs` (fail-closed explicit/broken space resolution; never falls back to `default`) -> `crates/store/src/store/transcript_ingest.rs` (secret-guarded chunk publish + interval coverage via `merge_covered_turn_intervals` instead of `MAX` proxy) -> `crates/daemon/src/data_plane/sync_transcripts.rs` & `crates/daemon/src/data_plane/purge.rs` (receipt-only `transcript_remote_objects` state machine with atomic `uploaded + retiring` transitions, exact `key_fingerprint` selection, and `stat`-verified `delete_recheck_pending` for all unconfirmed `intent` objects) -> `crates/daemon/src/dream/gather.rs` (bounded pagination) -> `crates/daemon/src/dream/prepare.rs` & `crates/daemon/src/dream/commit.rs` (lease checks evaluated at SQLite `BEGIN IMMEDIATE` linearization point).
4. **Data Plane Managed Parquet Datasets (`Data Plane <-> Managed Blobs`)**:
   `crates/app/src/dataset/put.rs` (domain write orchestration, same-machine `expected_revision` / `expected_version` / `If-Match` CAS, unique `-{ulid}` upload keys, and cross-asset pre-commit view-gate read-set CAS via `RevisionTarget::ActiveViewsSet` + sibling `RevisionTarget::Asset`) & `crates/daemon/src/data_handlers/commit.rs` (HTTP adapter & post-commit SSE/hydration) -> `crates/store/src/dataset/codec.rs` (strict typed `DatasetProvenance` / `PublicationWireEntry` codec + producer-side finalization after envelope allocation in `crates/store/src/store/commit.rs`) & `crates/daemon/src/data_plane/sync_artifacts.rs` + `crates/daemon/src/data_plane/patch.rs` (content-addressed versioned Parquet/JSON artifact uploads with head `latest_blake3` alignment CAS via `RevisionTarget::Asset`).
5. **Web UI Live State & Optimistic Editing (`SSE -> React Hooks`)**:
   `web-ui/src/lib/useDraftSaveGuard.ts` & `web-ui/src/lib/useLatestRequest.ts` protect editors, composers, and async list/detail loaders (`web-ui/src/components/inbox/useEvalsState.ts`, `web-ui/src/components/inbox/useLearningsState.ts`, `web-ui/src/components/assets/useAssetModals.ts`, `web-ui/src/components/workstreams/useWorkstreamUiState.ts`, `web-ui/src/components/now/useNowDashboardData.ts`) so background SSE `refreshTick` and space switches never clobber unsaved drafts or write stale responses.
6. **Plane 8 — Instance Lifecycle Ownership, Atomic Config/Credential Generation & Fail-Closed Space Isolation**:
   `crates/daemon/src/state/registry.rs` binds exclusive write ownership to canonicalized physical `memory_dir` (refusing hot storage-layout rebinding while daemon is running with `409 Conflict` instead of opening a second writer over live WAL) -> `crates/store/src/store/security.rs` (`LiveSecurityBundle` dynamically re-resolves space `credentials_file` on config reload and serves atomic `(Config, CredentialsFile)` generations via `Store::live_config_and_credentials`).

## 3. Single Semantic Authority Map

| Invariant / Concern | Single Owning Module | Enforcement Layer |
|---|---|---|
| Durable atomic file publish (`tmp + fsync + rename + dir fsync`) | `crates/core/src/atomic_fs.rs` | L1 API + L2 `ARCH-E010` / `ARCH-E047` (`architecture/contract.json`) |
| Bounded ZSTD & frame/chunk size ceilings | `crates/core/src/limits.rs` | L1 shared codecs + L3 fuzz/unit bounds |
| Exhaustive secret redaction across every `OpPayload` | `crates/core/src/redact_ops.rs` | L1 exhaustive match + 100% LLVM sentinel |
| Hot-reloaded monotonic `SecretGuard` & atomic `(Config, CredentialsFile)` generation | `crates/store/src/store/security.rs` | L1 `ArcSwap<LiveSecurityBundle>` + dynamic `credentials_file` re-resolution |
| Physical `memory_dir` exclusive writer ownership & fail-closed space routing | `crates/daemon/src/state/registry.rs`, `crates/cli/src/commands/dispatch_core.rs` | L1 canonical `memory_dir` conflict check (`409`) + hook fail-closed guard |
| Durable commit vs post-commit maintenance split & authoritative in-tx receipts | `crates/store/src/store/commit.rs` | L1 two-phase `CommitOutcome` receipts + `graph_dirty` self-heal |
| Contiguous verified frontier, monotonic retention dominance & segment coverage proof | `crates/store/src/frontier.rs` (`FrontierState`), `crates/store/src/snapshot/types.rs` (`ClaimedFrontier`) | L1 opaque `ClaimedFrontier` + `is_segment_covered_by_manifest` (`covered_segment_names`) + `pruned_through_hlc` dominance + L2 `ARCH-E046` (`architecture/contract.json`) |
| Control Plane table classification & replay coverage | `crates/store/src/replay_specs.rs` | L2 live `sqlite_master` audit + 100% sentinel |
| All-table algebraic convergence & idempotent repeated snapshot merge | `crates/store/src/apply/eval_merge.rs`, `crates/store/src/apply/workstream.rs`, `crates/store/src/apply/tombstone.rs`, `crates/store/src/apply/knowledge.rs`, `crates/store/src/apply/transcript.rs` | L1 shared canonical upserts + L3 100% table Oracle Fuzz (`crates/store/tests/store_suite/all_tables_convergence_matrix_tests.rs`) |
| Deterministic acyclic Workstream DAG projection | `crates/store/src/workstream_dag.rs` | L1 single pure projector used by store + app + daemon |
| Canonical `Todo` & `Workstream` scope-aware revisions | `crates/store/src/apply/scope.rs`, `crates/store/src/apply/workstream.rs` | L1 shared revision calculators |
| Closed control-plane `OpPayload` write authorities (`AssetUpsert`, `WorkstreamUpsert`, `TodoUpsert`, `MemoryUpsert`, `LearningUpdateStatus`, `DailyNoteUpsert`, `RecipeUpsert`, `EvalCaseUpsert`) | `crates/app/src/{dataset,workstream,todo,knowledge,recipe,eval}`, `crates/store/src/dataset/command.rs` & `command_publications.rs`, plus audited non-dataset external/skill/vault-import factories (`crates/daemon`, `crates/store/src/vault_import/{skills,plan}.rs`) and deterministic `crates/cli/src/demo/*` seed factories in `architecture/contract.json` | L1 sole factory closures + L2 `ARCH-E028` (`0` daemon factories across the 7 non-asset variants; `0` unauthorized raw constructions across all 8 closed variants) + `ARCH-E045` (exhaustive 28-variant `OpPayload` classification) |
| Read-modify-write implicit CAS, source-identity validation & Dream lease linearization | `crates/app/src/common/cas.rs`, `crates/daemon/src/handlers/asset_refresh.rs`, `crates/store/src/store/commit.rs` | L1 `commit_with_implicit_cas` / `RevisionTarget` + L2 `ARCH-E029` (`tools/arch-check` `syn` AST via `architecture/contract.json`) |
| Capability-gated OpenDAL S3/R2/FS builders (`ControlPlaneObjectStore`, `DataPlaneObjectStore`, `ReadOnlyCloudAsset`) | `crates/remote/src/config.rs` | L1 exclusive `opendal` ownership + `ARCH-E015` |
| Read-only external Cursor `state.vscdb` reader | `crates/store/src/external_vscdb.rs` | L1 exclusive `rusqlite` ownership + `ARCH-E013` |
| Exact post-serialization snapshot chunk byte budget | `crates/store/src/snapshot/budget.rs` | L1 pre-WAL commit check + `StreamingChunkWriter` hard ceiling |
| Web UI draft/request/submit/space race guards & scoped async primitives | `web-ui/src/lib/useDraftSaveGuard.ts`, `web-ui/src/lib/useLatestRequest.ts`, `web-ui/src/lib/useAsyncSubmit.ts`, `web-ui/src/lib/api/scopedHooks.ts` | L1 `useScopedQuery`/`useScopedMutation`/`useScopedKeyedMutation` + L2 `ARCH-E039` (`architecture/contract.json`) + Vitest |
| Hydrated L3 cache disk publisher confinement | `crates/daemon/src/hydrated_cache.rs` (`ValidatedCacheKey`, `HydratedCachePublisher`) | L1 validated 64-char BLAKE3 key & root-confined publish + L2 `ARCH-E010`/`ARCH-E011` |
| Web UI feature-slice horizontal isolation & independent `.tsx` API ban | `web-ui/src/lib/api.ts`, `web-ui/src/lib/decimalMath.ts` | L2 `ARCH-E037`, `ARCH-E038`, `ARCH-E048` (`architecture/contract.json`, `scripts/arch_guard/ts_checks.mjs`) |

## 4. Layer 2 Extension Contract (Reusing the 5 Storage Primitives)

When adding a new Layer 2 capability (for example, an interactive Codex/Claude CLI runner, automation workflow, or plugin UI), **do not invent parallel storage tables, custom sync engines, or new `OpPayload` variants unless strictly required**. Reuse the 5 existing Layer 0/1 primitives and keep transient runtime state machine-local:

1. **Structured Work Context (`Workstream` + `Todo` + `workstream_refs`)**: bind task state, checklists, and long-form run artifacts/reports to a Workstream (`crates/store/src/store/workstreams.rs`).
2. **Long-Term Knowledge (`MemoryGraph` + `Learnings`)**: persist distilled mental models and reusable rules into the causal Memory Graph (`crates/store/src/apply/memory.rs`).
3. **Tabular & Binary Outputs (`Data` Parquet + `Asset` + `View`)**: store iteratable datasets as managed Parquet assets (`chaosfold data put`, orchestrated by `crates/app/src/dataset/put.rs` and served via `crates/daemon/src/data_handlers/commit.rs`) and visual dashboards as saved `View` recipes.
4. **Immutable Audit & Conversation History (`TimelineEvent` + `TranscriptChunk`)**: record lifecycle milestones in `timeline_events` and conversation/agent logs via bounded transcript chunks (`crates/store/src/store/transcript_ingest.rs`).
5. **Machine-Local Ephemeral Runtime State (Non-Replicated)**: PTY buffers, running child PIDs, transient streaming output, local process locks, and live socket state belong strictly in in-memory daemon registries or `MachineLocal` tables (classified in `crates/store/src/replay_specs.rs`) — never replicate ephemeral runtime chatter through Control Plane OpLogs.

## 5. Verification Gates

- **Fast incremental check**: `scripts/check-changed.sh` (fixtures, `scripts/arch-guard.mjs`, size ratchet, touched crates & Web UI tests).
- **Canonical full gate**: `scripts/check-coverage.sh` (fixtures, `scripts/arch-guard.mjs` `--self-test` + single-pass `check --check-map` with Clippy span ownership & TypeScript boundary verification, Web UI V8 coverage + build, structural ratchet, Rust LLVM coverage with 100% sentinels, Chrome E2E smoke, embedded-UI smoke).
- **Interactive Architecture Cockpit**: `node scripts/arch-guard.mjs view` (self-contained HTML global view) or `node scripts/arch-guard.mjs inspect <crate|file|ARCH-E0XX>`.
- **Scale & RSS benchmark**: `scripts/bench-scale.py` against a Release build whenever touching `store`, `search`, `data`, or `daemon` hot paths.
