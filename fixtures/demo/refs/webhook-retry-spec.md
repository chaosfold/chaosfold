# Webhook Delivery & Replay Spec

- **Signature**: HMAC-SHA256 over `timestamp + "." + raw_body`, constant-time verified.
- **Retry Schedule**: `5s -> 30s -> 2m -> 15m -> 1h` (max 5 attempts before dead-letter queue).
- **Idempotency**: Deduplicate by `event_id` with 72h TTL before invoking merchant handlers.
