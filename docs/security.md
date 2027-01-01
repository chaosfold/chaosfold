# Chaosfold Cryptography & Security Model

Chaosfold is local-first by default and enforces mandatory client-side authenticated encryption whenever Control Plane sync is enabled.

## 1. Remote Sync Encryption (`sync.key`)

- **Cipher**: `XChaCha20-Poly1305` with fresh 192-bit `OsRng` nonces per object and path-bound Associated Authenticated Data (`AAD`, e.g., `ops/<replica_id>/<segment>` or `snapshots/manifests/<manifest>`), preventing object substitution or cross-path replay.
- **Key Generation**: `chaosfold sync keygen` exclusively generates a 256-bit random key from the OS CSPRNG (`OsRng`) and writes it atomically with `0600` permissions.
- **Zero Cloud Passphrase Surface**: Remote Git mirrors and S3/R2 buckets store encrypted Control Plane data payloads (`XChaCha20-Poly1305`, using random 256-bit `OsRng` keys for newly generated keys; pre-existing or externally provided 32-byte key files remain supported) alongside readable coordination metadata (`meta/manifest.json`, Git mirror `README.md`), and never store passphrase-derived key material or salt envelopes. For randomly generated keys, even if a remote bucket or repository is compromised, offline passphrase guessing cannot recover data.
- **Non-Sensitive Key Identifier (`kid2_<16hex>`)**: `meta/manifest.json` and local status/cursor metadata record a domain-separated key identifier computed via `blake3::derive_key("Kernel Sync Key Identifier v2", key)` (first 8 bytes hex-encoded with a `kid2_` prefix) rather than a raw unsalted `blake3(key)` hash.

## 2. Encrypted Config Bundles (`cfge2_...`)

Multi-device onboarding and backup use `chaosfold config export --passphrase "<strong-passphrase>"` to produce a single URL-safe Base64 token prefixed with `cfge2_`.

- **KDF**: `Argon2id` v0x13 (`argon2` crate, pure Rust with `zeroize` working-memory scrubbing, crate-level ownership enforced on `kernel-sync` via `architecture/contract.json` and implemented exclusively in `kernel-sync::crypto`):
  - **Defaults**: `m = 65,536 KiB` (64 MiB), `t = 3` iterations, `p = 1` lane, 32-byte derived key, fresh 16-byte `OsRng` salt per export.
  - **Consumer Validation Bounds**: Decoders reject any parameter outside `m ∈ [16,384, 262,144]` KiB, `t ∈ [1, 10]`, `p ∈ [1, 4]`, or non-16-byte salt before running Argon2id (preventing parameter-downgrade and memory-exhaustion DoS).
  - **Passphrase Handling**: Blank or whitespace-only passphrases are rejected; exact UTF-8 passphrase bytes are hashed with no silent trimming.
- **Authenticated 32-Byte Header**:
  - Bytes `0..8`: `CFGB02\0\0` magic
  - Byte `8`: KDF ID (`1` = Argon2id v0x13)
  - Byte `9`: `p_cost` (`u8`)
  - Bytes `10..12`: `t_cost` (`u16`, little-endian)
  - Bytes `12..16`: `m_cost_kib` (`u32`, little-endian)
  - Bytes `16..32`: random 16-byte salt
  - The complete 32-byte header is bound into `XChaCha20-Poly1305` AAD (`b"config-bundle-v2\0" || header`), so tampering with magic, KDF ID, cost parameters, or salt fails decryption.
- **SecretGuard Redaction**: When top-level `redact_mode` is enabled (`"block"` by default to reject writes containing secrets, or `"mask"` to replace them; disabled for user-authored writes only if explicitly set to `"off"`), both plaintext (`cfg1_...`) and encrypted (`cfge1_...` / `cfge2_...`) bundle tokens are matched and guarded by `SecretGuard` so exported tokens are not persisted accidentally into memories or workstreams. Layer 0 transcript archiving always enforces mandatory `"mask"` redaction regardless of `redact_mode`.
- **Legacy `cfge1_` Rejection & Recovery**: Legacy `cfge1_` bundles (which used unsalted BLAKE3 stretching) are rejected fail-closed by `chaosfold config import`. To migrate a legacy backup, re-export from an existing configured machine via `chaosfold config export --passphrase "<strong-passphrase>"` (or, if recovering solely from a `cfge1_` token, restore it into an isolated home using v0.2.0, verify the restored key files, then re-export with v0.2.1).
- **Environment-Provided Sync Keys (`CHAOSFOLD_SYNC_KEY`)**: `chaosfold config export` packages on-disk `sync.key` files and never reads environment variables. If you supply a sync key via `CHAOSFOLD_SYNC_KEY`, transfer that secret separately to your second machine.

## 3. Threat Model Boundaries

- **Defended**: Compromised remote S3/R2 buckets or Git mirrors, offline GPU/ASIC brute-force of exported `cfge2_` bundles, cross-user rainbow tables, AAD/header tampering, parameter-downgrade/OOM DoS, accidental plaintext sync or leaked bundle tokens.
- **Outside Scope**: A local attacker with arbitrary write/root access to `~/.chaosfold` or the user's running OS session. Keep `sync.key` and `cfge2_...` exports stored safely in a password manager.
