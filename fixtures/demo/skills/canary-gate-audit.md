# Canary Gate Audit Skill

## Steps
1. Run `chaosfold view check view://shared/release/canary_trend` and confirm **All Checks Green**.
2. Confirm `MAX(err_pct) < 0.15` and `MAX(p99_ms) < 120.0` across all 12 windows.
3. Verify kill-switch fallback flag drains micro-batches within 2 seconds.
