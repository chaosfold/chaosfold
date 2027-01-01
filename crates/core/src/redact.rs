use crate::config::{CredentialsFile, RedactMode};
use crate::error::CoreError;
use aho_corasick::{AhoCorasick, MatchKind};
use once_cell::sync::Lazy;
use regex::Regex;
use std::collections::BTreeSet;
use std::sync::Arc;

/// Minimum length for a dynamic known secret registered into the Aho-Corasick matcher
/// so short generic tokens (e.g. `"true"`, `"dev"`) never cause false positives.
pub const MIN_KNOWN_SECRET_LEN: usize = 8;

const PRIVATE_OPEN: &str = "<private>";
const PRIVATE_CLOSE: &str = "</private>";

struct SecretPattern {
    name: &'static str,
    regex: Regex,
}

static SECRET_PATTERNS: Lazy<Vec<SecretPattern>> = Lazy::new(|| {
    vec![
        SecretPattern {
            name: "openai_or_anthropic_key",
            regex: Regex::new(r"\bsk-(?:proj-|ant-)?[A-Za-z0-9_-]{20,}\b").unwrap(),
        },
        SecretPattern {
            name: "aws_access_key",
            regex: Regex::new(r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b").unwrap(),
        },
        SecretPattern {
            name: "gcp_api_key",
            regex: Regex::new(r"\bAIza[0-9A-Za-z_-]{35}\b").unwrap(),
        },
        SecretPattern {
            name: "cloud_access_key",
            regex: Regex::new(r"\b(?:LTAI[A-Za-z0-9]{12,24}|AKID[A-Za-z0-9]{32})\b").unwrap(),
        },
        SecretPattern {
            name: "github_pat",
            regex: Regex::new(r"\b(?:gh[pousr]_[A-Za-z0-9]{36}|github_pat_[A-Za-z0-9_]{22,})\b")
                .unwrap(),
        },
        SecretPattern {
            name: "slack_token",
            regex: Regex::new(r"\bxox[baprs]-[A-Za-z0-9-]{10,}\b").unwrap(),
        },
        SecretPattern {
            name: "stripe_key",
            regex: Regex::new(r"\b(?:sk|rk)_live_[0-9A-Za-z]{20,}\b").unwrap(),
        },
        SecretPattern {
            name: "discord_webhook",
            regex: Regex::new(
                r"https://(?:ptb\.|canary\.)?discord(?:app)?\.com/api/webhooks/\d+/[A-Za-z0-9_-]+",
            )
            .unwrap(),
        },
        SecretPattern {
            name: "private_key_pem",
            regex: Regex::new(
                r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----(?:.*?-----END [A-Z ]*PRIVATE KEY-----|[^\r\n]*(?:\r?\n[A-Za-z0-9+/=\t ]{4,})*)",
            )
            .unwrap(),
        },
        SecretPattern {
            name: "config_bundle",
            regex: Regex::new(r"(?-u:\b)cfge?[12]_[A-Za-z0-9_-]{32,}").unwrap(),
        },
    ]
});

/// Strip all `<private>...</private>` blocks case-insensitively before persistence,
/// tracking nesting depth so nested blocks never leak outer tails.
/// An unclosed `<private>` block fails closed by stripping through the end of the string.
pub fn strip_private_tags(text: &str) -> (String, bool) {
    if !text
        .as_bytes()
        .windows(PRIVATE_OPEN.len())
        .any(|w| w.eq_ignore_ascii_case(PRIVATE_OPEN.as_bytes()))
    {
        return (text.to_string(), false);
    }
    let lower_bytes: Vec<u8> = text.bytes().map(|b| b.to_ascii_lowercase()).collect();
    let lower = String::from_utf8(lower_bytes).expect("ascii lowercase preserves utf8");
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    let mut pos = 0usize;
    let mut depth = 0usize;
    while pos < lower.len() {
        let next_open = lower[pos..].find(PRIVATE_OPEN).map(|rel| pos + rel);
        let next_close = lower[pos..].find(PRIVATE_CLOSE).map(|rel| pos + rel);
        let take_open = match (next_open, next_close) {
            (Some(open), Some(close)) => open < close,
            (Some(_), None) => true,
            _ => false,
        };
        if take_open {
            let open = next_open.expect("open present");
            if depth == 0 {
                out.push_str(&text[cursor..open]);
            }
            depth += 1;
            pos = open + PRIVATE_OPEN.len();
        } else if let Some(close) = next_close {
            pos = close + PRIVATE_CLOSE.len();
            if depth > 0 {
                depth -= 1;
                if depth == 0 {
                    cursor = pos;
                }
            }
        } else {
            break;
        }
    }
    if depth == 0 {
        out.push_str(&text[cursor..]);
    }
    (out, true)
}

/// Return true if an environment variable name holds a sensitive credential value
/// (explicitly excluding paths, directories, files, sockets, env-var indirections, and public keys).
pub fn is_sensitive_env_key(key: &str) -> bool {
    let u = key.trim().to_ascii_uppercase();
    if u.is_empty()
        || u.contains("PUBLIC")
        || u.ends_with("_PATH")
        || u.ends_with("_DIR")
        || u.ends_with("_FILE")
        || u.ends_with("_ENV")
        || u.ends_with("_SOCK")
        || u.ends_with("_URL_BASE")
    {
        return false;
    }
    u.ends_with("_TOKEN")
        || u.ends_with("_SECRET")
        || u.ends_with("_API_KEY")
        || u.ends_with("_ACCESS_KEY")
        || u.ends_with("_ACCESS_KEY_ID")
        || u.ends_with("_SECRET_KEY")
        || u.ends_with("_PRIVATE_KEY")
        || u.ends_with("_PASSWORD")
        || u.ends_with("_PASSWD")
        || u.ends_with("_SYNC_KEY")
        || u == "DATABASE_URL"
}

fn push_non_empty(out: &mut Vec<String>, val: &str) {
    let trimmed = val.trim();
    if !trimmed.is_empty() {
        out.push(trimmed.to_string());
    }
}

/// Extract non-empty credential secret values from a space's `credentials.toml`.
pub fn extract_known_secrets_from_credentials(creds: &CredentialsFile) -> Vec<String> {
    let mut out = Vec::new();
    push_non_empty(&mut out, &creds.release_token);
    for m in creds.mounts.values() {
        push_non_empty(&mut out, &m.access_key_id);
        push_non_empty(&mut out, &m.secret_access_key);
    }
    for sp in creds.spaces.values() {
        for m in sp.mounts.values() {
            push_non_empty(&mut out, &m.access_key_id);
            push_non_empty(&mut out, &m.secret_access_key);
        }
    }
    out
}

/// Combined static-regex + dynamic Aho-Corasick known-secret + `<private>` tag guardrail.
#[derive(Debug, Clone, Default)]
pub struct SecretGuard {
    known_ac: Option<Arc<AhoCorasick>>,
}

impl SecretGuard {
    pub fn from_known_secrets(secrets: &[String]) -> Self {
        let mut dedup = BTreeSet::new();
        for raw in secrets {
            let trimmed = raw.trim();
            if trimmed.len() >= MIN_KNOWN_SECRET_LEN {
                dedup.insert(trimmed.to_string());
            }
        }
        if dedup.is_empty() {
            return Self { known_ac: None };
        }
        let list: Vec<String> = dedup.into_iter().collect();
        let ac = AhoCorasick::builder()
            .match_kind(MatchKind::LeftmostLongest)
            .build(&list)
            .expect("build known-secret Aho-Corasick automaton");
        Self {
            known_ac: Some(Arc::new(ac)),
        }
    }

    pub fn from_credentials_and_env(
        creds_list: &[&CredentialsFile],
        env_vars: &[(String, String)],
    ) -> Self {
        let mut secrets = Vec::new();
        for creds in creds_list {
            secrets.extend(extract_known_secrets_from_credentials(creds));
        }
        for (k, v) in env_vars {
            if is_sensitive_env_key(k) {
                let trimmed = v.trim();
                if trimmed.len() >= MIN_KNOWN_SECRET_LEN {
                    secrets.push(trimmed.to_string());
                }
            }
        }
        Self::from_known_secrets(&secrets)
    }

    pub fn from_runtime(creds_list: &[&CredentialsFile]) -> Self {
        let env_vars: Vec<(String, String)> = std::env::vars().collect();
        Self::from_credentials_and_env(creds_list, &env_vars)
    }

    pub fn detect_secrets(&self, text: &str) -> Vec<String> {
        let mut hits = Vec::new();
        for pat in SECRET_PATTERNS.iter() {
            if pat.regex.is_match(text) {
                hits.push(pat.name.to_string());
            }
        }
        if let Some(ref ac) = self.known_ac {
            if ac.is_match(text) {
                hits.push("known_secret".to_string());
            }
        }
        hits
    }

    pub fn apply(&self, text: &str, mode: &RedactMode) -> Result<String, CoreError> {
        match mode {
            RedactMode::Off => Ok(text.to_string()),
            RedactMode::Block => {
                let (clean, _) = strip_private_tags(text);
                let hits = self.detect_secrets(&clean);
                if hits.is_empty() {
                    Ok(clean)
                } else {
                    Err(CoreError::SecretDetected(hits))
                }
            }
            RedactMode::Mask => {
                let (mut out, _) = strip_private_tags(text);
                if let Some(ref ac) = self.known_ac {
                    let mut masked = String::with_capacity(out.len());
                    ac.replace_all_with(&out, &mut masked, |_, _, dst| {
                        dst.push_str("[REDACTED:known_secret]");
                        true
                    });
                    out = masked;
                }
                for pat in SECRET_PATTERNS.iter() {
                    out = pat
                        .regex
                        .replace_all(&out, format!("[REDACTED:{}]", pat.name))
                        .to_string();
                }
                Ok(out)
            }
        }
    }
}

pub fn detect_secrets(text: &str) -> Vec<String> {
    SecretGuard::default().detect_secrets(text)
}

pub fn apply_secret_guard(text: &str, mode: &RedactMode) -> Result<String, CoreError> {
    SecretGuard::default().apply(text, mode)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{MountCredentials, SpaceCredentials};

    #[test]
    fn detects_and_masks_secrets() {
        let sample = format!(
            "webhook https://{0}/api/webhooks/123456/abcdef_123456 and {1}IOSFODNN7EXAMPLE",
            "discord.com", "AKIA"
        );
        let hits = detect_secrets(&sample);
        assert!(hits.contains(&"discord_webhook".to_string()));
        assert!(hits.contains(&"aws_access_key".to_string()));
        assert!(apply_secret_guard(&sample, &RedactMode::Block).is_err());
        let masked = apply_secret_guard(&sample, &RedactMode::Mask).unwrap();
        assert!(masked.contains("[REDACTED:discord_webhook]"));
        assert!(masked.contains("[REDACTED:aws_access_key]"));

        // Off mode passes secrets untouched
        assert_eq!(apply_secret_guard(&sample, &RedactMode::Off).unwrap(), sample);

        // Block mode passes clean text untouched
        let clean = "normal non-secret content";
        assert_eq!(apply_secret_guard(clean, &RedactMode::Block).unwrap(), clean);

        let multi_cloud = format!(
            "gcp={0}SyDummyKeyValue1234567890ABCDEFGHIJ \
             slack={1}-1234567890-abcdef1234 \
             stripe={2}_0123456789abcdefghijkl \
             gh={3}_0123456789abcdefghijklmnop \
             cloud={4}0123456789abcdef",
            "AIza", "xoxb", "sk_live", "github_pat", "LTAI"
        );
        let mc_hits = detect_secrets(&multi_cloud);
        assert!(mc_hits.contains(&"gcp_api_key".to_string()));
        assert!(mc_hits.contains(&"slack_token".to_string()));
        assert!(mc_hits.contains(&"stripe_key".to_string()));
        assert!(mc_hits.contains(&"github_pat".to_string()));
        assert!(mc_hits.contains(&"cloud_access_key".to_string()));

        // Detects & masks exported config bundle tokens (cfg1_/cfge1_/cfge2_)
        let bundle_cmd = "chaosfold config import cfg1_KLUv_SQBYQAA_fake_bundle_payload_token_1234567890";
        assert!(detect_secrets(bundle_cmd).contains(&"config_bundle".to_string()));
        let masked_bundle = apply_secret_guard(bundle_cmd, &RedactMode::Mask).unwrap();
        assert!(masked_bundle.contains("[REDACTED:config_bundle]"));
        let enc_bundle_cmd =
            "chaosfold config import cfge1_KLUv_SQBYQAA_fake_bundle_payload_token_1234567890";
        assert!(detect_secrets(enc_bundle_cmd).contains(&"config_bundle".to_string()));
        let enc_v2_bundle_cmd =
            "chaosfold config import cfge2_Q0ZHQjAyAAABAAgAAQAB_fake_argon2_bundle_payload_1234567890";
        assert!(detect_secrets(enc_v2_bundle_cmd).contains(&"config_bundle".to_string()));

        // Trailing '-' (exact 32-char body and realistic long body) and adjacent CJK characters
        let trailing_dash_exact = format!("cfge2_{}-", "A".repeat(31));
        assert!(detect_secrets(&trailing_dash_exact).contains(&"config_bundle".to_string()));
        assert_eq!(
            apply_secret_guard(&trailing_dash_exact, &RedactMode::Mask).unwrap(),
            "[REDACTED:config_bundle]"
        );
        let cjk_wrapped = format!("配置cfge2_{}-{}请保存", "A".repeat(40), "B".repeat(40));
        assert!(detect_secrets(&cjk_wrapped).contains(&"config_bundle".to_string()));
        assert_eq!(
            apply_secret_guard(&cjk_wrapped, &RedactMode::Mask).unwrap(),
            "配置[REDACTED:config_bundle]请保存"
        );
        let trailing_dash_quoted = format!("\"cfge2_{}-\"", "A".repeat(60));
        assert_eq!(
            apply_secret_guard(&trailing_dash_quoted, &RedactMode::Mask).unwrap(),
            "\"[REDACTED:config_bundle]\""
        );
        let embedded_ident = format!("mycfge2_{}", "A".repeat(40));
        assert!(detect_secrets(&embedded_ident).is_empty());
    }

    #[test]
    fn strips_private_tags_and_guards_known_secrets_via_aho_corasick() {
        // 1. `<private>...</private>` stripping (paired, case-insensitive, CJK, multi-block, unclosed fail-closed)
        assert_eq!(
            strip_private_tags("plain text without tags"),
            ("plain text without tags".to_string(), false)
        );
        assert_eq!(
            strip_private_tags("lead<PRIVATE>secret123</private>mid<private>second</PRIVATE>tail"),
            ("leadmidtail".to_string(), true)
        );
        assert_eq!(
            strip_private_tags("visible <private>unclosed secret tail"),
            ("visible ".to_string(), true)
        );
        // Nested `<private>` blocks strip the entire outer span (never leaking outer tail or stray close)
        assert_eq!(
            strip_private_tags("lead <private>outer <PRIVATE>inner</PRIVATE> outer_tail</private> ok"),
            ("lead  ok".to_string(), true)
        );
        assert_eq!(
            strip_private_tags("lead <private>outer <private>inner</private> unclosed_outer"),
            ("lead ".to_string(), true)
        );
        assert_eq!(
            strip_private_tags("a <private>x</private> stray </private> b"),
            ("a  stray </private> b".to_string(), true)
        );
        // Secret inside `<private>` is cleanly stripped in Block mode; secret outside still blocks!
        assert_eq!(
            apply_secret_guard(
                "safe note <private>AKIAIOSFODNN7EXAMPLE</private> done",
                &RedactMode::Block
            )
            .unwrap(),
            "safe note  done"
        );
        assert!(apply_secret_guard(
            "leaked AKIAIOSFODNN7EXAMPLE <private>hidden</private>",
            &RedactMode::Block
        )
        .is_err());

        // 2. Sensitive env key classifier
        assert!(is_sensitive_env_key("GITHUB_TOKEN"));
        assert!(is_sensitive_env_key("my_api_key"));
        assert!(is_sensitive_env_key("AWS_ACCESS_KEY_ID"));
        assert!(is_sensitive_env_key("S3_SECRET_KEY"));
        assert!(is_sensitive_env_key("DATABASE_URL"));
        assert!(!is_sensitive_env_key(""));
        assert!(!is_sensitive_env_key("SSH_PUBLIC_KEY"));
        assert!(!is_sensitive_env_key("KEY_FILE"));
        assert!(!is_sensitive_env_key("TOKEN_PATH"));
        assert!(!is_sensitive_env_key("SECRET_DIR"));
        assert!(!is_sensitive_env_key("ACCESS_KEY_ID_ENV"));
        assert!(!is_sensitive_env_key("SSH_AUTH_SOCK"));
        assert!(!is_sensitive_env_key("HOME"));

        // 3. Extract credentials + env into Aho-Corasick SecretGuard (ignoring < 8-char values)
        let mut creds = CredentialsFile {
            release_token: "pat_custom_release_987654".into(),
            ..Default::default()
        };
        creds.mounts.insert(
            "m1".into(),
            MountCredentials {
                access_key_id: "mount_key_12345678".into(),
                secret_access_key: "mount_secret_abcdefgh".into(),
                region: "us-east-1".into(),
                endpoint: String::new(),
            },
        );
        let mut sp_creds = SpaceCredentials::default();
        sp_creds.mounts.insert(
            "m2".into(),
            MountCredentials {
                access_key_id: "space_key_87654321".into(),
                secret_access_key: "space_secret_zyxwvuts".into(),
                region: String::new(),
                endpoint: String::new(),
            },
        );
        creds.spaces.insert("corp".into(), sp_creds);

        let guard = SecretGuard::from_credentials_and_env(
            &[&creds],
            &[
                ("CUSTOM_API_TOKEN".into(), "env_secret_value_999".into()),
                ("SHORT_SECRET".into(), "short".into()),
                ("PATH".into(), "/usr/bin:/bin".into()),
            ],
        );
        // Empty runtime creds + empty env falls back cleanly to None automaton
        assert!(
            SecretGuard::from_known_secrets(&["short".into(), "   ".into()])
                .detect_secrets("short")
                .is_empty()
        );
        let _runtime = SecretGuard::from_runtime(&[&CredentialsFile::default()]);

        // Block mode catches registered arbitrary known secrets with zero regex pattern!
        let text = "leaked mount_secret_abcdefgh and env_secret_value_999 and pat_custom_release_987654 and space_secret_zyxwvuts";
        let hits = guard.detect_secrets(text);
        assert!(hits.contains(&"known_secret".to_string()));
        assert!(guard.apply(text, &RedactMode::Block).is_err());

        // Mask mode replaces every known secret + strips <private> + masks regex secrets
        let mixed = "a=mount_key_12345678 b=env_secret_value_999 <private>hidden</private> c=AKIAIOSFODNN7EXAMPLE";
        let masked = guard.apply(mixed, &RedactMode::Mask).unwrap();
        assert!(!masked.contains("mount_key_12345678"));
        assert!(!masked.contains("env_secret_value_999"));
        assert!(!masked.contains("hidden"));
        assert!(!masked.contains("AKIAIOSFODNN7EXAMPLE"));
        assert_eq!(masked.matches("[REDACTED:known_secret]").count(), 2);
        assert!(masked.contains("[REDACTED:aws_access_key]"));
        assert!(guard.detect_secrets("completely benign text").is_empty());

        // Full multi-line PEM private key body (and truncated PEM without footer) MUST be completely masked
        let full_pem = "prefix\n-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEA1234567890abcdef\nXYZ9876543210secretkeybody==\n-----END RSA PRIVATE KEY-----\nsuffix";
        let masked_pem = guard.apply(full_pem, &RedactMode::Mask).unwrap();
        assert!(masked_pem.contains("[REDACTED:private_key_pem]"));
        assert!(!masked_pem.contains("MIIEpAIBAAKCAQEA"));
        assert!(!masked_pem.contains("secretkeybody"));
        assert!(masked_pem.contains("prefix") && masked_pem.contains("suffix"));

        let trunc_pem = "-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcw";
        let masked_trunc = guard.apply(trunc_pem, &RedactMode::Mask).unwrap();
        assert_eq!(masked_trunc, "[REDACTED:private_key_pem]");
    }
}
