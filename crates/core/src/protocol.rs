//! Centralized wire, HTTP, MIME, cryptographic, and storage protocol constants.
//! All constants in this module are permanently brand-neutral.

/// Brand-neutral UDS/HTTP request headers shared by CLI, daemon, and Web UI.
pub const HEADER_CWD: &str = "X-Kernel-Cwd";
pub const HEADER_CWD_B64: &str = "X-Kernel-Cwd-B64";
pub const HEADER_SPACE: &str = "X-Kernel-Space";
pub const HEADER_SCOPE: &str = "X-Kernel-Scope";
pub const HEADER_SCOPE_B64: &str = "X-Kernel-Scope-B64";
pub const HEADER_CLIENT: &str = "X-Kernel-Client";
pub const HEADER_SESSION_ID: &str = "X-Session-Id";
pub const CLI_CLIENT_ID: &str = "kernel-cli";

/// Exit code returned by `serve` when `run/daemon.instance.lock` is contended (`EX_TEMPFAIL`).
pub const DAEMON_LOCK_CONTENTION_EXIT_CODE: i32 = 75;

/// Declared UTF-8 byte ceilings for context headers (Producer–Consumer Closure).
pub const MAX_CONTEXT_HEADER_CWD_BYTES: usize = 4096;
pub const MAX_CONTEXT_HEADER_SCOPE_BYTES: usize = 512;

const B64URL_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Return `true` when `value` contains only HTTP header-safe printable ASCII (`0x20..=0x7E`).
pub fn is_ascii_header_safe(value: &str) -> bool {
    value.bytes().all(|b| (0x20..=0x7E).contains(&b))
}

/// Validate a decoded context header value (`cwd` or `scope`): non-control UTF-8 within `max_bytes`.
pub fn validate_context_header_value(
    name: &str,
    value: &str,
    max_bytes: usize,
) -> Result<(), String> {
    if value.len() > max_bytes {
        return Err(format!(
            "header '{}' exceeds maximum length of {} bytes",
            name, max_bytes
        ));
    }
    if value.bytes().any(|b| b < 0x20 || b == 0x7F) {
        return Err(format!("header '{}' contains control characters", name));
    }
    Ok(())
}

/// Canonical unpadded RFC 4648 base64url encoder (zero external crate dependency).
pub fn base64url_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity((input.len() * 4).div_ceil(3));
    let mut chunks = input.chunks_exact(3);
    for c in chunks.by_ref() {
        let n = ((c[0] as u32) << 16) | ((c[1] as u32) << 8) | (c[2] as u32);
        out.push(B64URL_ALPHABET[((n >> 18) & 0x3F) as usize] as char);
        out.push(B64URL_ALPHABET[((n >> 12) & 0x3F) as usize] as char);
        out.push(B64URL_ALPHABET[((n >> 6) & 0x3F) as usize] as char);
        out.push(B64URL_ALPHABET[(n & 0x3F) as usize] as char);
    }
    match chunks.remainder() {
        [a] => {
            let n = (*a as u32) << 16;
            out.push(B64URL_ALPHABET[((n >> 18) & 0x3F) as usize] as char);
            out.push(B64URL_ALPHABET[((n >> 12) & 0x3F) as usize] as char);
        }
        [a, b] => {
            let n = ((*a as u32) << 16) | ((*b as u32) << 8);
            out.push(B64URL_ALPHABET[((n >> 18) & 0x3F) as usize] as char);
            out.push(B64URL_ALPHABET[((n >> 12) & 0x3F) as usize] as char);
            out.push(B64URL_ALPHABET[((n >> 6) & 0x3F) as usize] as char);
        }
        _ => {}
    }
    out
}

fn decode_b64url_byte(b: u8) -> Result<u8, String> {
    match b {
        b'A'..=b'Z' => Ok(b - b'A'),
        b'a'..=b'z' => Ok(b - b'a' + 26),
        b'0'..=b'9' => Ok(b - b'0' + 52),
        b'-' => Ok(62),
        b'_' => Ok(63),
        _ => Err("invalid base64url character".to_string()),
    }
}

/// Strict canonical unpadded RFC 4648 base64url decoder rejecting padding, non-base64url bytes,
/// invalid lengths (`len % 4 == 1`), and non-zero trailing pad bits.
pub fn base64url_decode(input: &str) -> Result<Vec<u8>, String> {
    let bytes = input.as_bytes();
    if bytes.len() % 4 == 1 {
        return Err("invalid base64url length".into());
    }
    let mut out = Vec::with_capacity((bytes.len() * 3) / 4);
    let mut chunks = bytes.chunks_exact(4);
    for c in chunks.by_ref() {
        let a = decode_b64url_byte(c[0])?;
        let b = decode_b64url_byte(c[1])?;
        let d = decode_b64url_byte(c[2])?;
        let e = decode_b64url_byte(c[3])?;
        out.push((a << 2) | (b >> 4));
        out.push((b << 4) | (d >> 2));
        out.push((d << 6) | e);
    }
    match chunks.remainder() {
        [] => {}
        [c0, c1] => {
            let a = decode_b64url_byte(*c0)?;
            let b = decode_b64url_byte(*c1)?;
            if (b & 0x0F) != 0 {
                return Err("non-canonical trailing base64url bits".into());
            }
            out.push((a << 2) | (b >> 4));
        }
        [c0, c1, c2] => {
            let a = decode_b64url_byte(*c0)?;
            let b = decode_b64url_byte(*c1)?;
            let d = decode_b64url_byte(*c2)?;
            if (d & 0x03) != 0 {
                return Err("non-canonical trailing base64url bits".into());
            }
            out.push((a << 2) | (b >> 4));
            out.push((b << 4) | (d >> 2));
        }
        _ => unreachable!(),
    }
    Ok(out)
}

/// Encode a context header value (`cwd` or `scope`), using the raw ASCII header when safe and the
/// companion unpadded base64url header for non-ASCII UTF-8 strings (`S6_02`).
pub fn encode_context_header(
    raw_name: &'static str,
    b64_name: &'static str,
    value: &str,
    max_bytes: usize,
) -> Result<(&'static str, String), String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(format!("header '{}' cannot be empty", raw_name));
    }
    validate_context_header_value(raw_name, trimmed, max_bytes)?;
    if is_ascii_header_safe(trimmed) {
        Ok((raw_name, trimmed.to_string()))
    } else {
        Ok((b64_name, base64url_encode(trimmed.as_bytes())))
    }
}

/// Decode a context header pair (`raw_name` / `b64_name`), rejecting duplicate headers, simultaneous
/// raw+b64 headers, malformed base64url/UTF-8, control characters, and values exceeding `max_bytes`.
pub fn decode_context_header(
    raw_name: &str,
    b64_name: &str,
    raw_vals: &[&[u8]],
    b64_vals: &[&[u8]],
    max_bytes: usize,
) -> Result<Option<String>, String> {
    if raw_vals.len() > 1 {
        return Err(format!("duplicate '{}' header", raw_name));
    }
    if b64_vals.len() > 1 {
        return Err(format!("duplicate '{}' header", b64_name));
    }
    if !raw_vals.is_empty() && !b64_vals.is_empty() {
        return Err(format!(
            "conflicting '{}' and '{}' headers; send only one",
            raw_name, b64_name
        ));
    }
    if let Some(raw_bytes) = raw_vals.first() {
        let s = std::str::from_utf8(raw_bytes)
            .map_err(|_| format!("header '{}' is not valid UTF-8", raw_name))?;
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        validate_context_header_value(raw_name, trimmed, max_bytes)?;
        return Ok(Some(trimmed.to_string()));
    }
    if let Some(b64_bytes) = b64_vals.first() {
        let enc = std::str::from_utf8(b64_bytes)
            .map_err(|_| format!("header '{}' must be ASCII base64url", b64_name))?
            .trim();
        if enc.is_empty() {
            return Err(format!("header '{}' cannot be empty", b64_name));
        }
        let max_enc_len = (max_bytes * 4).div_ceil(3);
        if enc.len() > max_enc_len {
            return Err(format!(
                "header '{}' exceeds maximum encoded length of {} bytes",
                b64_name, max_enc_len
            ));
        }
        let decoded = base64url_decode(enc).map_err(|e| format!("invalid '{}': {}", b64_name, e))?;
        let text = String::from_utf8(decoded)
            .map_err(|_| format!("header '{}' decoded bytes are not valid UTF-8", b64_name))?;
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(format!("header '{}' decoded to empty value", b64_name));
        }
        validate_context_header_value(b64_name, trimmed, max_bytes)?;
        return Ok(Some(trimmed.to_string()));
    }
    Ok(None)
}

/// Brand-neutral preview MIME types for DataFusion tables and opaque binaries.
pub const MIME_TABLE_PREVIEW: &str = "application/vnd.kernel.table+json";
pub const MIME_BINARY_PREVIEW: &str = "application/vnd.kernel.binary+json";

/// Synthetic primary-key column emitted by Dynamic View scaffolding when a table has no natural PK.
pub const VIEW_SYNTHETIC_ROW_ID: &str = "_row_id";

/// Encrypted segment/blob magic header.
pub const ENC_MAGIC: &[u8; 8] = b"KENC01\0\0";

/// Authenticated v2 encrypted config bundle header magic (`cfge2_`).
pub const BUNDLE_V2_MAGIC: &[u8; 8] = b"CFGB02\0\0";

/// Domain-separated context for non-sensitive sync key identifiers (`kid2_<16hex>`).
pub const KEY_ID_CONTEXT: &str = "Kernel Sync Key Identifier v2";

/// Config bundle checksum domain prefix.
pub const BUNDLE_CHECKSUM_PREFIX: &[u8] = b"kernel-bundle-v1\0";

/// Machine hardware fingerprint salt.
pub const HW_FINGERPRINT_SALT: &[u8] = b"kernel-hw-salt-v1:";

/// Portable Markdown Vault manifest, markers, and frontmatter field names.
pub const VAULT_MANIFEST_FILENAME: &str = ".vault-export-manifest.json";
pub const VAULT_LINKS_BEGIN: &str = "<!-- kernel:links:begin -->";
pub const VAULT_LINKS_END: &str = "<!-- kernel:links:end -->";
pub const VAULT_KEY_FIELD: &str = "memory_key";
pub const VAULT_ID_FIELD: &str = "memory_id";
pub const VAULT_SPACE_FIELD: &str = "memory_space";
pub const VAULT_URI_FIELD: &str = "asset_uri";

/// Materialized Control Plane skill bundle manifest filename.
pub const SKILL_BUNDLE_MANIFEST_FILE: &str = ".skill-bundle.json";

/// Legacy HttpOnly browser/iPad Workbench authentication cookie name (still accepted for
/// backward-compatible session upgrades onto per-instance cookies).
pub const AUTH_COOKIE_NAME: &str = "wb_auth";

/// Dedicated ephemeral session cookie name used exclusively by `chaosfold demo` so launching
/// a demo Workbench never overwrites a persistent daemon's auth cookie on `127.0.0.1`.
pub const DEMO_AUTH_COOKIE_NAME: &str = "wb_auth_demo";

/// Derive a deterministic RFC 6265-safe per-instance auth cookie name for a daemon `home`
/// directory (`wb_auth_<12hex>` for persistent instances; `wb_auth_demo` for demo mode).
pub fn auth_cookie_name_for_home(home: &std::path::Path, demo_mode: bool) -> String {
    if demo_mode {
        return DEMO_AUTH_COOKIE_NAME.to_string();
    }
    let canonical = crate::space::normalize_path_comparable(home);
    let digest = blake3::hash(canonical.to_string_lossy().as_bytes()).to_hex();
    format!("{}_{}", AUTH_COOKIE_NAME, &digest[..12])
}

/// Unified optimistic-concurrency precondition across all Control Plane and Dataset writes.
/// Preserves explicit empty-string create-only semantics (`expected_revision: ""`)
/// rather than silently dropping it into `Implicit`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WritePrecondition {
    Implicit,
    CreateOnly,
    MatchRevision(String),
}

/// Precondition mismatch detail returned when a revision check rejects a stale write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreconditionMismatch {
    pub expected: String,
    pub actual: String,
}

impl WritePrecondition {
    pub fn from_optional_revision(raw: Option<&str>) -> Self {
        match raw {
            None => Self::Implicit,
            Some(s) => {
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    Self::CreateOnly
                } else {
                    Self::MatchRevision(trimmed.to_string())
                }
            }
        }
    }

    /// Parse physical `If-Match` header values strictly:
    /// - rejects duplicate physical headers (`len > 1`),
    /// - rejects non-ASCII or control bytes,
    /// - rejects empty values, wildcards (`*`), comma-separated lists, internal whitespace,
    ///   and malformed/unmatched/repeated quote runs (e.g. `""`, `"rev`, `"""rev"""`, `W/"rev"`),
    /// - accepts a single bare revision token or a single outer-quoted `"rev"` token.
    pub fn parse_strict_if_match_headers(raw_values: &[&[u8]]) -> Result<Option<String>, String> {
        if raw_values.is_empty() {
            return Ok(None);
        }
        if raw_values.len() > 1 {
            return Err(
                "duplicate If-Match header: supply a single concrete revision token".into(),
            );
        }
        let raw = std::str::from_utf8(raw_values[0])
            .map_err(|_| "invalid non-ASCII If-Match header".to_string())?;
        let trimmed = raw.trim_matches([' ', '\t']);
        if !is_ascii_header_safe(trimmed) {
            return Err("invalid non-ASCII If-Match header".into());
        }
        let token = if trimmed.starts_with('"') || trimmed.ends_with('"') {
            if trimmed.len() < 2 || !trimmed.starts_with('"') || !trimmed.ends_with('"') {
                return Err(
                    "malformed If-Match header: unbalanced quotes; supply a single concrete revision token"
                        .into(),
                );
            }
            let inner = &trimmed[1..trimmed.len() - 1];
            if inner.contains('"') {
                return Err(
                    "malformed If-Match header: repeated or nested quotes; supply a single concrete revision token"
                        .into(),
                );
            }
            inner.trim()
        } else {
            if trimmed.contains('"') {
                return Err(
                    "malformed If-Match header: unexpected quote; supply a single concrete revision token"
                        .into(),
                );
            }
            trimmed
        };
        if token.is_empty()
            || token == "*"
            || token.contains(',')
            || token.chars().any(char::is_whitespace)
        {
            return Err(
                "unsupported If-Match header: supply a single concrete revision token".into(),
            );
        }
        Ok(Some(token.to_string()))
    }

    pub fn parse_strict_if_match(raw_header: Option<&str>) -> Result<Option<String>, String> {
        match raw_header {
            None => Ok(None),
            Some(raw) => Self::parse_strict_if_match_headers(&[raw.as_bytes()]),
        }
    }

    fn merge_parsed_if_match_and_body(
        hdr: Option<String>,
        body_expected_revision: Option<&str>,
    ) -> Result<Self, String> {
        let body = Self::from_optional_revision(body_expected_revision);
        match (body, hdr) {
            (Self::Implicit, None) => Ok(Self::Implicit),
            (Self::Implicit, Some(h)) => Ok(Self::MatchRevision(h)),
            (Self::CreateOnly, None) => Ok(Self::CreateOnly),
            (Self::CreateOnly, Some(h)) => Err(format!(
                "conflicting preconditions: create-only empty expected_revision disagrees with If-Match '{h}'"
            )),
            (Self::MatchRevision(b), None) => Ok(Self::MatchRevision(b)),
            (Self::MatchRevision(b), Some(h)) if b == h => Ok(Self::MatchRevision(b)),
            (Self::MatchRevision(b), Some(h)) => Err(format!(
                "conflicting preconditions: expected_revision '{b}' disagrees with If-Match '{h}'"
            )),
        }
    }

    pub fn from_if_match_headers_and_body(
        raw_if_match_values: &[&[u8]],
        body_expected_revision: Option<&str>,
    ) -> Result<Self, String> {
        let hdr = Self::parse_strict_if_match_headers(raw_if_match_values)?;
        Self::merge_parsed_if_match_and_body(hdr, body_expected_revision)
    }

    pub fn from_if_match_and_body(
        raw_if_match: Option<&str>,
        body_expected_revision: Option<&str>,
    ) -> Result<Self, String> {
        let hdr = Self::parse_strict_if_match(raw_if_match)?;
        Self::merge_parsed_if_match_and_body(hdr, body_expected_revision)
    }

    pub fn to_optional_revision(&self) -> Option<String> {
        match self {
            Self::Implicit => None,
            Self::CreateOnly => Some(String::new()),
            Self::MatchRevision(r) => Some(r.clone()),
        }
    }

    pub fn require_match_revision(&self) -> Option<&str> {
        match self {
            Self::MatchRevision(r) => Some(r.as_str()),
            Self::Implicit | Self::CreateOnly => None,
        }
    }

    pub fn check_revision(
        &self,
        existing_revision: Option<&str>,
    ) -> Result<(), PreconditionMismatch> {
        let actual = existing_revision.unwrap_or("");
        match self {
            Self::Implicit => Ok(()),
            Self::CreateOnly => {
                if existing_revision.is_none() {
                    Ok(())
                } else {
                    Err(PreconditionMismatch {
                        expected: String::new(),
                        actual: actual.to_string(),
                    })
                }
            }
            Self::MatchRevision(exp) => {
                if actual == exp.as_str() {
                    Ok(())
                } else {
                    Err(PreconditionMismatch {
                        expected: exp.clone(),
                        actual: actual.to_string(),
                    })
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_precondition_strict_if_match_and_body_matrix() {
        assert_eq!(WritePrecondition::parse_strict_if_match_headers(&[]).unwrap(), None);
        assert_eq!(
            WritePrecondition::parse_strict_if_match_headers(&[b"rev_1"])
                .unwrap()
                .as_deref(),
            Some("rev_1")
        );
        assert_eq!(
            WritePrecondition::parse_strict_if_match_headers(&[b" \"rev_1\" "])
                .unwrap()
                .as_deref(),
            Some("rev_1")
        );
        assert_eq!(
            WritePrecondition::parse_strict_if_match_headers(&[b"\t\" rev_1 \"\t"])
                .unwrap()
                .as_deref(),
            Some("rev_1")
        );
        // Duplicate physical headers rejected even when identical
        assert!(WritePrecondition::parse_strict_if_match_headers(&[b"rev_1", b"rev_1"]).is_err());
        assert!(WritePrecondition::parse_strict_if_match_headers(&[b"rev_1", b"rev_2"]).is_err());
        // Non-ASCII and control characters rejected
        assert!(WritePrecondition::parse_strict_if_match_headers(&[&[0xFF]]).is_err());
        assert!(WritePrecondition::parse_strict_if_match_headers(&["rev_é".as_bytes()]).is_err());
        assert!(WritePrecondition::parse_strict_if_match_headers(&[b"rev\n1"]).is_err());
        assert!(WritePrecondition::parse_strict_if_match_headers(&[b"rev\x001"]).is_err());
        // Empty, wildcard, comma list, whitespace, and malformed/repeated quotes rejected
        for bad in [
            "",
            "   ",
            "\"\"",
            "\"   \"",
            "*",
            "\"*\"",
            "r1,r2",
            "\"r1\",\"r2\"",
            "\"\"\"rev\"\"\"",
            "\"rev",
            "rev\"",
            "\"",
            "W/\"rev\"",
            "a\"b",
            "r1 r2",
        ] {
            assert!(
                WritePrecondition::parse_strict_if_match(Some(bad)).is_err(),
                "expected If-Match '{bad}' to be rejected"
            );
        }

        // Merge with body expected_revision
        assert_eq!(
            WritePrecondition::from_if_match_headers_and_body(&[], None).unwrap(),
            WritePrecondition::Implicit
        );
        assert_eq!(
            WritePrecondition::from_if_match_headers_and_body(&[], Some("")).unwrap(),
            WritePrecondition::CreateOnly
        );
        assert_eq!(
            WritePrecondition::from_if_match_headers_and_body(&[b"\"rev_1\""], Some(" rev_1 "))
                .unwrap(),
            WritePrecondition::MatchRevision("rev_1".into())
        );
        assert!(WritePrecondition::from_if_match_headers_and_body(&[b"rev_1"], Some("")).is_err());
        assert!(
            WritePrecondition::from_if_match_headers_and_body(&[b"rev_1"], Some("rev_2")).is_err()
        );
        assert!(WritePrecondition::Implicit.check_revision(None).is_ok());
        assert!(WritePrecondition::CreateOnly.check_revision(None).is_ok());
        assert_eq!(
            WritePrecondition::CreateOnly.check_revision(Some("r1")).unwrap_err(),
            PreconditionMismatch {
                expected: String::new(),
                actual: "r1".into(),
            }
        );
        assert!(WritePrecondition::MatchRevision("r1".into())
            .check_revision(Some("r1"))
            .is_ok());
        assert!(WritePrecondition::MatchRevision("r1".into())
            .check_revision(None)
            .is_err());
    }

    #[test]
    fn context_header_codec_covers_all_validation_branches() {
        assert_eq!(base64url_decode(&base64url_encode(b"f")).unwrap(), b"f");
        assert_eq!(base64url_decode(&base64url_encode(b"fo")).unwrap(), b"fo");
        assert_eq!(base64url_decode(&base64url_encode(b"foo")).unwrap(), b"foo");
        assert!(base64url_decode("A").is_err());
        assert!(base64url_decode("ab+c").is_err());
        assert!(base64url_decode("Zh").is_err());
        assert!(base64url_decode("Zm9").is_err());

        let (k_raw, v_raw) = encode_context_header(HEADER_CWD, HEADER_CWD_B64, "/demo", 64).unwrap();
        assert_eq!((k_raw, v_raw.as_str()), (HEADER_CWD, "/demo"));
        let (k_b64, v_b64) =
            encode_context_header(HEADER_CWD, HEADER_CWD_B64, "/中文", 64).unwrap();
        assert_eq!(k_b64, HEADER_CWD_B64);
        assert_eq!(
            decode_context_header(HEADER_CWD, HEADER_CWD_B64, &[], &[v_b64.as_bytes()], 64)
                .unwrap()
                .as_deref(),
            Some("/中文")
        );
        assert_eq!(
            decode_context_header(HEADER_CWD, HEADER_CWD_B64, &[b"   "], &[], 64).unwrap(),
            None
        );
        assert_eq!(
            decode_context_header(HEADER_CWD, HEADER_CWD_B64, &[], &[], 64).unwrap(),
            None
        );
        assert!(decode_context_header(HEADER_CWD, HEADER_CWD_B64, &[&[0xFF]], &[], 64).is_err());
        assert!(decode_context_header(HEADER_CWD, HEADER_CWD_B64, &[], &[&[0xFF]], 64).is_err());
        assert!(decode_context_header(HEADER_CWD, HEADER_CWD_B64, &[], &[b""], 64).is_err());
        assert!(decode_context_header(
            HEADER_CWD,
            HEADER_CWD_B64,
            &[],
            &[base64url_encode(b"   ").as_bytes()],
            64
        )
        .is_err());
        assert!(decode_context_header(
            HEADER_CWD,
            HEADER_CWD_B64,
            &[],
            &[base64url_encode(&[0xFF, 0xFE]).as_bytes()],
            64
        )
        .is_err());
        assert!(decode_context_header(
            HEADER_CWD,
            HEADER_CWD_B64,
            &[],
            &[b"ab+c"],
            64
        )
        .is_err());
        assert!(decode_context_header(
            HEADER_CWD,
            HEADER_CWD_B64,
            &[],
            &[base64url_encode(b"12345").as_bytes()],
            4
        )
        .is_err());
        assert!(decode_context_header(HEADER_CWD, HEADER_CWD_B64, &[b"12345"], &[], 4).is_err());
        assert!(decode_context_header(HEADER_CWD, HEADER_CWD_B64, &[b"a\nb"], &[], 64).is_err());
        assert!(
            decode_context_header(HEADER_CWD, HEADER_CWD_B64, &[b"a", b"b"], &[], 64).is_err()
        );
        assert!(
            decode_context_header(HEADER_CWD, HEADER_CWD_B64, &[], &[b"Zg", b"Zg"], 64).is_err()
        );
        assert!(
            decode_context_header(HEADER_CWD, HEADER_CWD_B64, &[b"a"], &[b"Zg"], 64).is_err()
        );
        assert!(encode_context_header(HEADER_CWD, HEADER_CWD_B64, " ", 64).is_err());
    }

    #[test]
    fn auth_cookie_name_isolates_homes_and_demo_mode() {
        let dir_a = std::env::temp_dir().join("cf_cookie_home_a_nonexistent");
        let dir_b = std::env::temp_dir().join("cf_cookie_home_b_nonexistent");
        let name_a = auth_cookie_name_for_home(&dir_a, false);
        let name_b = auth_cookie_name_for_home(&dir_b, false);
        let name_demo = auth_cookie_name_for_home(&dir_a, true);
        assert_eq!(name_demo, DEMO_AUTH_COOKIE_NAME);
        assert!(name_a.starts_with("wb_auth_"));
        assert_eq!(name_a.len(), "wb_auth_".len() + 12);
        assert_eq!(name_a, auth_cookie_name_for_home(&dir_a, false));
        assert_ne!(name_a, name_b);
        assert_ne!(name_a, name_demo);
    }
}
