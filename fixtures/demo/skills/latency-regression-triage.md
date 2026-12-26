# Latency Regression Triage Skill

## Checklist
1. Query `data://shared/ops/service_metrics` via DataFusion SQL to isolate the slowest hop.
2. Check `checkout.pool-sizing-formula` and `checkout.redis-lock-ttl` before adjusting pool or lock parameters.
3. Persist new benchmark runs as a versioned Parquet update and re-run `chaosfold view check`.
