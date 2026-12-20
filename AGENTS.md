# Chaosfold Engineering Rules

## Mandatory 100% Test Coverage & Multi-Layer Verification Gate
- **Hard Gate (Existing + All New Code)**: Every change in this repository MUST preserve **100% automated test coverage** AND pass end-to-end contract/browser verification:
  - **Rust (`crates/*`)**: 100% line & function coverage via LLVM `llvm-cov` — refactor dead/unreachable branches and test every error/edge path rather than skipping tests.
  - **Write-to-UI-Read Contracts (`crates/daemon/tests/ui_contracts_e2e.rs`)**: Verify real unmocked backend invariants (mutations immediately visible to UI read endpoints, `access_recipe` SQL executable against DataFusion catalog, newest-first ref ordering, Parquet/binary previews free of raw binary garbage).
  - **Frontend (`web-ui/`)**: `npm run test:cov` with strict Vitest V8 `100%` thresholds on `lines`, `statements`, `functions`, and `branches`, plus clean `npm run build` (`tsc -b && vite build`).
  - **Real-Browser Smoke & Workspace Cleanliness**: Run `node scripts/browser-smoke.mjs` against a real isolated `chaosfold serve` whenever UI or API code changes (0 console/page/HTTP errors, 0 garbled `\uFFFD`/`PAR1` text, Parquet renders as table) and ensure no stray `*.profraw` files remain in the workspace.
- **Regression Rule**: Whenever a user or visual inspection catches a real UX, rendering, or persistence bug, add a permanent contract or browser-smoke assertion that reproduces it before closing the fix.
- **SQLite Control Plane Replayability Invariant (`crates/store/src/replay_guard.rs`)**:
  - `cache/index.db` is a disposable derived projection rebuilt from `Snapshot + Tail OpLog` on `SQLITE_SCHEMA_VERSION` upgrades and remote snapshot restores. Never persist irreplaceable Control Plane domain state directly via `conn.execute` without a matching `OpPayload` (`apply.rs`) and `SnapshotRecord` (`snapshot.rs`).
  - Every table and column in `crates/store/src/schema.rs` MUST be explicitly registered in `replay_guard.rs` (`verify_sqlite_schema_classification`), and all API/CLI handlers MUST preserve 100% canonical row+column digest parity (`Store::doctor_verify` + `ui_contracts_e2e.rs` cache-wipe rebuild gate).
- **SSE / Live-Refresh State-Preservation Invariant (Frontend + E2E)**:
  - **Architecture Rule**: Never mix *entity/navigation reset* (`selectedSlug`, `workstream.id`, `memoryKey`) and *background SSE revalidation* (`refreshTick`) in the same `useEffect`. `refreshTick` must only revalidate server data — it must NEVER clear open docs (`activeRef`), search filters/pagination, expanded panels, graph-walk breadcrumbs (`navHistory`), or unsaved editor drafts (`editing === true`).
  - **Backend SSE Hygiene**: Idempotent heartbeats (e.g., `POST /api/v1/sessions/register`) must not emit spurious SSE broadcasts when session state is unchanged.
  - **Mandatory Test Axis**: Every interactive Workbench view that consumes `refreshTick` MUST include a Vitest **state-preservation-under-SSE** test, and `scripts/browser-smoke.mjs` MUST mutate the live `chaosfold serve` backend concurrently while Chrome is viewing interactive content to verify real EventSource SSE delivery does not reset the UI.
- Run `./scripts/check-coverage.sh` before committing or marking any task complete.

## Neutral Fixtures & Examples
- Use `fixtures/` (`fixtures/README.md`) as the default source for test data, SQL examples, documentation, and demo content.
- Prefer service reliability and deployment scenarios (`demo-lab`, `team-alpha`, `service_metrics`, `p99_ms`, `requests`), fixed UTC timestamps, mixed synthetic timezone offsets (`0`, `120`, `-300`, `330`), and RFC 2606 domains (`example.com`, `.invalid`).
- Never derive tests, fixtures, or examples from real user data, recalled agent memory, local workstation paths, or unrelated repositories. Always reuse the canonical scenarios in `fixtures/` rather than inventing new domains; when a test needs extra tables or fields, use minimal generic placeholders (`demo_*`, `sample_*`, `item_a`, `example.com`) only.
- Run `node scripts/check-fixtures.mjs` (also enforced in CI) to verify canonical fixtures and generic open-source hygiene.

## Git & Delivery Workflow
- Keep code, comments, identifiers, docs, and commits in English.
- Never write temporary test data or coverage directories into the repo root or modify `.gitignore` without explicit user permission.
- **Release Boundary**: Never directly push, tag, or trigger releases without explicit maintainer approval.
