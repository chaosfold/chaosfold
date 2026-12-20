# Chaosfold Canonical Neutral Fixtures

Use these fixtures as the default source for test data, SQL examples, documentation, and demo content across Rust, TypeScript/Vitest, and browser smoke tests.

## Canonical Scenario (Service Reliability & Operations)

| Concept | Canonical Values |
|---|---|
| Organizations & Teams | `demo-lab`, `team-alpha`, `ops-core`, `platform-eng` |
| Workstreams | `api-latency`, `cache-rollout`, `schema-migration` |
| Datasets & Tables | `service_metrics`, `service_catalog`, `deployment_batches`, `data://shared/ops/service_metrics` |
| Columns | `service`, `owner_team`, `batch_id`, `p99_ms`, `requests`, `error_rate`, `lower_bound`, `upper_bound` |
| Status Labels | `BELOW_TARGET`, `ABOVE_TARGET`, `NOMINAL` |
| Timestamps & Offsets | Fixed UTC ISO-8601 (`2026-01-15T10:00:00Z`); offset tests use mixed values (`0`, `120`, `-300`, `330`) |
| Domains & URLs | `example.com`, `git.example.com`, `.invalid`, synthetic temp paths |
| Internationalization | Multi-script Unicode (`αβ-テスト-한글`), combining marks, emoji |

## Files

- `services.csv` — Service SLO target bounds and request volume table.
- `service_metrics.jsonl` — Line-delimited JSON metrics matching `services.csv`.
- `sample_view.json` — Minimal valid Dynamic View specification over `service_metrics`.
- `neutral_cases.json` — Reusable neutral identifiers, timestamps, timezone offsets, and multi-script Unicode strings.
