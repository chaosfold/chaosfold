# Canary Promotion & Rollback Runbook

1. Confirm `Checkout Latency Optimization Benchmarks` and `Canary Ramp & Tail-Latency Trend` views report **All Checks Green**.
2. Shift 5% traffic and hold 15m; auto-abort if `5xx > 0.15%` or `p99 > 120ms`.
3. Emergency kill-switch: toggle `checkout.batch_ledger.enabled=false` (drains micro-batches within 2s).
