# Third-Party Open Source Notices

Chaosfold is licensed under the [Apache License, Version 2.0](LICENSE).

Prebuilt `chaosfold` binaries embed compiled Rust dependencies (`Cargo.lock`) and the static Web UI bundle (`web-ui/dist/`). The notices below cover third-party components whose licenses require binary attribution or source-availability notices.

---

## Embedded Web UI Components

### `elkjs` (v0.12.2, bundled via `mermaid`)
- **License**: Eclipse Public License 2.0 (`EPL-2.0`) — elected from the dual license `EPL-2.0 OR GPL-3.0-or-later`.
- **License Text**: https://www.eclipse.org/legal/epl-2.0/
- **Unmodified Upstream Source**: https://github.com/kieler/elkjs (npm package: https://www.npmjs.com/package/elkjs)
- Chaosfold redistributes `elkjs` unmodified as part of the embedded Mermaid diagram renderer (`web-ui/dist/assets/elk-*.js`).

### `DOMPurify` (v3.5.0)
- **License**: Dual-licensed `MPL-2.0 OR Apache-2.0`; redistributed by Chaosfold under **Apache-2.0**.
- **Upstream**: https://github.com/cure53/DOMPurify

---

## Compiled Rust Dependencies

All external Rust crates in `Cargo.lock` are permissively licensed (`MIT`, `Apache-2.0`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `Zlib`, `BSL-1.0`, `Unlicense`, `CC0-1.0`, `CDLA-Permissive-2.0`, and `Unicode-3.0`). Binary attribution notices for non-MIT/Apache-only crates:

### `ring` (v0.17.14)
- **License**: `Apache-2.0 AND ISC` (incorporating portions from BoringSSL / OpenSSL under ISC and OpenSSL/SSLeay terms).
- **Upstream & Full License Notice**: https://github.com/briansmith/ring/blob/main/LICENSE

### `ICU4X` (`icu_*`, `litemap`, `potential_utf`, `tinystr`, `writeable`, `yoke`, `zerofrom`, `zerotrie`, `zerovec`) & `unicode-ident`
- **License**: `Unicode-3.0` (`(MIT OR Apache-2.0) AND Unicode-3.0` for `unicode-ident`).
- **License Text**: https://www.unicode.org/license.txt
- **Copyright**: Copyright © 1991–2026 Unicode, Inc. All rights reserved.

### `webpki-roots` (v1.0.12)
- **License**: `CDLA-Permissive-2.0` (derived from the Mozilla NSS Root CA Certificate List).
- **Upstream**: https://github.com/rustls/webpki-roots
