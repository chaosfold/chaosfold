# Contributing to Chaosfold

Thank you for your interest in Chaosfold!

## Solo-Maintainer Policy

Chaosfold is currently developed and maintained under a **solo-maintainer model** (similar to SQLite) to keep copyright ownership, architectural direction, and release quality cleanly unified:

- **Bug Reports & Reproductions Welcome**: Please open a GitHub Issue with minimal synthetic reproduction steps, expected vs. actual behavior, and `chaosfold --version`.
- **Feature Discussions Welcome**: Share workflows, host-agent integration gaps, and UI feedback in GitHub Issues.
- **No Unsolicited Code Pull Requests**: To keep licensing and IP provenance straightforward, unsolicited code PRs are closed by default unless discussed and agreed upon in an issue beforehand.

## Never Share Sensitive Data in Issues

When filing an issue, **never** paste:
- `cfg1_`, `cfge1_`, or `cfge2_` configuration bundles,
- `auth.token` values or remote pairing URLs / QR codes,
- raw conversation transcripts, private repository paths, or screenshots containing real credentials.

Use `chaosfold demo` or a clean temporary `CHAOSFOLD_HOME=/tmp/cf-repro` directory to build minimal reproductions.

## Synthetic Fixtures & Examples

When sharing SQL queries, schemas, or bug reproductions, prefer the canonical neutral datasets in [`fixtures/`](fixtures/README.md) with fixed UTC timestamps and RFC 2606 domains (`example.com`, `.invalid`).
