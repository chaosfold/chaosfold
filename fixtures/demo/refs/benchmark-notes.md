# Staging Latency Summary

| Stage | p50 (ms) | p99 (ms) | Error Rate |
| --- | ---: | ---: | ---: |
| `baseline` | 48.2 | 215.4 | 0.42% |
| `pool_tuning` | 36.5 | 142.8 | 0.21% |
| `read_cache` | 21.8 | 84.6 | 0.09% |
| `batch_ledger` | 17.4 | 61.2 | 0.04% |

> Open the **Views** tab to inspect live Parquet-backed charts and SQL assertions, or the **DAG (5)** tab to trace the 3-wave rollout.
