# Security Policy

## Reporting a Vulnerability

Please report security vulnerabilities privately to **security@chaosfold.dev**.
Do **not** open a public GitHub issue for suspected security flaws, credential leaks, or authentication bypasses.

Please include:
- A clear description of the vulnerability and its impact.
- Minimal reproduction steps using synthetic data (never include real tokens, `cfg1_` / `cfge1_` / `cfge2_` config bundles, pairing URLs, or private transcripts).
- Your OS, architecture, and `chaosfold --version` output.

## Security Model & Defaults

Chaosfold is designed as a **local-first** memory and data workbench:
- **Loopback by default**: The HTTP Workbench binds strictly to `127.0.0.1` (default port `23653`) and requires an `HttpOnly` session cookie (`wb_auth`) or bearer token from `~/.chaosfold/run/auth.token` (mode `0600`), plus Origin/CSRF validation on state-mutating endpoints.
- **Zero cloud uploads by default**: Control Plane sync and Data Plane remote uploads are disabled out of the box (`mode = "local"`). Opt-in remote Control Plane sync enforces mandatory fail-closed XChaCha20-Poly1305 end-to-end encryption using a 256-bit `sync.key` file (randomly generated via `OsRng` or externally supplied; Argon2id passphrase protection applies to exported `cfge2_` config bundles, so keep `sync.key` or an encrypted `cfge2_` backup safely stored), and Data Plane object sync supports optional XChaCha20-Poly1305 encryption for transcripts, tables, and attachments. See [docs/security.md](docs/security.md) for full cryptographic details.
- **Secret & Private-Tag Guard**: Chaosfold scans writes for common credential patterns and strips `<private>...</private>` blocks before persisting memories, todos, workstream refs, daily notes, and local transcripts.
- **Read-Only Analytical SQL**: Dynamic Views restrict DataFusion queries to read-only `SELECT` / `WITH` statements over declared dataset inputs, blocking DDL/DML and arbitrary filesystem readers.

## Verifying Release Provenance

Public release tarballs (`chaosfold-*.tar.xz`) are published with companion `.sha256` checksum files, and all public release artifacts (`chaosfold-*.tar.xz`, `install.sh`, and `latest.json`) are published with signed GitHub Build Provenance attestations. You can verify any downloaded artifact with the GitHub CLI:

```bash
gh attestation verify chaosfold-aarch64-apple-darwin.tar.xz --repo chaosfold/chaosfold
```
