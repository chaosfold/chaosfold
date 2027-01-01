use crate::branding::CLI_BIN;
use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::error::Error as StdError;
use std::fmt;

pub const UPGRADE_REQUIRED_ERROR_CODE: &str = "upgrade_required";
const MAX_MIN_CLI_VERSION_BYTES: usize = 32;

static SEMVER_HINT_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"^v?([0-9]{1,5}\.[0-9]{1,5}\.[0-9]{1,5}(?:-[0-9A-Za-z.-]{1,16})?)$")
        .expect("valid semver hint regex")
});

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum UpgradeLayer {
    SyncProtocol,
    Snapshot,
    Oplog,
    WalBatch,
    SqliteProjection,
}

impl UpgradeLayer {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SyncProtocol => "sync_protocol",
            Self::Snapshot => "snapshot",
            Self::Oplog => "oplog",
            Self::WalBatch => "wal_batch",
            Self::SqliteProjection => "sqlite_projection",
        }
    }
}

impl fmt::Display for UpgradeLayer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum UpgradeSource {
    Local,
    Remote,
}

impl UpgradeSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Remote => "remote",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpgradeRequiredInfo {
    pub layer: UpgradeLayer,
    pub source: UpgradeSource,
    pub observed_v: u32,
    pub supported_versions: Vec<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_cli_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detected_at: Option<String>,
}

impl UpgradeRequiredInfo {
    pub fn new(
        layer: UpgradeLayer,
        source: UpgradeSource,
        observed_v: u32,
        supported_versions: Vec<u32>,
        min_cli_version: Option<String>,
    ) -> Self {
        Self {
            layer,
            source,
            observed_v,
            supported_versions,
            min_cli_version: sanitize_min_cli_version(min_cli_version.as_deref()),
            space_id: None,
            detected_at: None,
        }
    }

    pub fn with_context(
        mut self,
        space_id: Option<String>,
        detected_at: Option<String>,
    ) -> Self {
        self.space_id = space_id;
        self.detected_at = detected_at;
        self
    }

    pub fn with_source(mut self, source: UpgradeSource) -> Self {
        self.source = source;
        self
    }

    pub fn human_message(&self) -> String {
        let supported = self
            .supported_versions
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        let req_ver = self
            .min_cli_version
            .as_deref()
            .map(|v| format!(" (requires {} >= {})", crate::branding::APP_NAME, v))
            .unwrap_or_default();
        let space_prefix = self
            .space_id
            .as_deref()
            .map(|s| format!("space '{}' ", s))
            .unwrap_or_default();
        match self.source {
            UpgradeSource::Remote => format!(
                "remote {}{} uses unsupported format v{} (supported: [{}]){}; local offline reads/writes continue working while remote sync is paused. Run `{} update` to upgrade and resume.",
                space_prefix, self.layer, self.observed_v, supported, req_ver, CLI_BIN
            ),
            UpgradeSource::Local => format!(
                "local {}{} uses unsupported format v{} (supported: [{}]){}; refusing to open or modify newer storage. Run `{} update` to upgrade.",
                space_prefix, self.layer, self.observed_v, supported, req_ver, CLI_BIN
            ),
        }
    }

    pub fn http_409_body(&self) -> Value {
        json!({
            "code": UPGRADE_REQUIRED_ERROR_CODE,
            "error": self.human_message(),
            "upgrade_required": self,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpgradeRequiredError {
    pub info: UpgradeRequiredInfo,
    pub detail: String,
}

impl UpgradeRequiredError {
    pub fn new(info: UpgradeRequiredInfo, detail: impl Into<String>) -> Self {
        Self {
            info,
            detail: detail.into(),
        }
    }

    pub fn with_source(mut self, source: UpgradeSource) -> Self {
        self.info.source = source;
        self
    }

    pub fn with_context(
        mut self,
        space_id: Option<String>,
        detected_at: Option<String>,
    ) -> Self {
        self.info = self.info.with_context(space_id, detected_at);
        self
    }
}

impl fmt::Display for UpgradeRequiredError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.detail.is_empty() {
            f.write_str(&self.info.human_message())
        } else {
            write!(f, "{}: {}", self.info.human_message(), self.detail)
        }
    }
}

impl StdError for UpgradeRequiredError {}

/// Walk a standard error chain to extract a typed `UpgradeRequiredError`.
pub fn find_upgrade_required_error<'a>(
    mut err: &'a (dyn StdError + 'static),
) -> Option<&'a UpgradeRequiredError> {
    loop {
        if let Some(found) = err.downcast_ref::<UpgradeRequiredError>() {
            return Some(found);
        }
        err = err.source()?;
    }
}

/// Strictly sanitize an optional `min_cli_version` hint. Malformed, oversized, URL-like, or
/// non-semver values degrade cleanly to `None` so they never suppress `UpgradeRequired` detection.
pub fn sanitize_min_cli_version(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_MIN_CLI_VERSION_BYTES {
        return None;
    }
    let caps = SEMVER_HINT_RE.captures(trimmed)?;
    Some(caps[1].to_string())
}

/// Best-effort extraction of `min_cli_version` from a raw JSON object map; ignores non-string or
/// malformed values without erroring.
pub fn extract_sanitized_min_cli_version(obj: &Map<String, Value>) -> Option<String> {
    obj.get("min_cli_version")
        .and_then(Value::as_str)
        .and_then(|s| sanitize_min_cli_version(Some(s)))
}

/// Parse a minimal positive integer version discriminator from a raw JSON object, clamping values
/// above `u32::MAX` to `u32::MAX` so huge future version numbers still trigger `UpgradeRequired`.
pub fn probe_u64_version_field(obj: &Map<String, Value>, field: &str) -> Option<u64> {
    obj.get(field).and_then(Value::as_u64)
}

pub fn saturating_version_u32(v: u64) -> u32 {
    u32::try_from(v).unwrap_or(u32::MAX)
}

/// Serializable capability snapshot exposed over daemon `/api/v1/status` and used for explicit
/// membership checks during `ReprobePending` recovery.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StorageCapabilitiesSnapshot {
    pub readable_snapshots: Vec<u32>,
    pub writable_snapshots: Vec<u32>,
    pub readable_oplogs: Vec<u16>,
    pub writable_oplogs: Vec<u16>,
    pub readable_wal_batches: Vec<u8>,
    pub supported_sync_protocols: Vec<u32>,
    pub sqlite_schema_version: u32,
}

impl StorageCapabilitiesSnapshot {
    pub fn supports_read(&self, layer: UpgradeLayer, observed_v: u32) -> bool {
        match layer {
            UpgradeLayer::Snapshot => self.readable_snapshots.contains(&observed_v),
            UpgradeLayer::Oplog => {
                u16::try_from(observed_v).is_ok_and(|v| self.readable_oplogs.contains(&v))
            }
            UpgradeLayer::WalBatch => {
                u8::try_from(observed_v).is_ok_and(|v| self.readable_wal_batches.contains(&v))
            }
            UpgradeLayer::SyncProtocol => self.supported_sync_protocols.contains(&observed_v),
            UpgradeLayer::SqliteProjection => observed_v <= self.sqlite_schema_version,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct WrappedErr(UpgradeRequiredError);

    impl fmt::Display for WrappedErr {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "wrapped: {}", self.0)
        }
    }

    impl StdError for WrappedErr {
        fn source(&self) -> Option<&(dyn StdError + 'static)> {
            Some(&self.0)
        }
    }

    #[test]
    fn sanitize_min_cli_version_accepts_semver_and_rejects_untrusted_inputs() {
        assert_eq!(sanitize_min_cli_version(Some("0.3.0")), Some("0.3.0".into()));
        assert_eq!(
            sanitize_min_cli_version(Some(" v1.2.3-rc.1 ")),
            Some("1.2.3-rc.1".into())
        );
        for bad in [
            "",
            "   ",
            "https://evil.example.com/v0.3.0",
            "0.3.0; rm -rf /",
            "0.3",
            "abc",
            "1.2.3.4",
            "1.2.3-this-prerelease-tag-is-far-too-long",
        ] {
            assert_eq!(sanitize_min_cli_version(Some(bad)), None, "bad={bad:?}");
        }
        assert_eq!(sanitize_min_cli_version(None), None);
    }

    #[test]
    fn extract_and_probe_helpers_degrade_malformed_hints_without_failing() {
        let obj: Map<String, Value> = serde_json::from_value(json!({
            "format_v": 5,
            "min_cli_version": ["not", "a", "string"]
        }))
        .unwrap();
        assert_eq!(probe_u64_version_field(&obj, "format_v"), Some(5));
        assert_eq!(extract_sanitized_min_cli_version(&obj), None);
        assert_eq!(saturating_version_u32(5), 5);
        assert_eq!(saturating_version_u32(u64::MAX), u32::MAX);

        let good: Map<String, Value> = serde_json::from_value(json!({
            "min_cli_version": "v0.3.0"
        }))
        .unwrap();
        assert_eq!(
            extract_sanitized_min_cli_version(&good),
            Some("0.3.0".into())
        );
    }

    #[test]
    fn upgrade_required_info_messages_wire_body_and_error_chain() {
        let remote = UpgradeRequiredInfo::new(
            UpgradeLayer::Snapshot,
            UpgradeSource::Remote,
            5,
            vec![4],
            Some("v0.3.0".into()),
        )
        .with_context(Some("team".into()), Some("2026-01-15T00:00:00Z".into()));
        assert_eq!(remote.layer.as_str(), "snapshot");
        assert_eq!(remote.source.as_str(), "remote");
        let msg = remote.human_message();
        assert!(msg.contains("remote space 'team' snapshot uses unsupported format v5"));
        assert!(msg.contains("requires Chaosfold >= 0.3.0"));
        assert!(msg.contains("local offline reads/writes continue working"));

        let body = remote.http_409_body();
        assert_eq!(body["code"], UPGRADE_REQUIRED_ERROR_CODE);
        assert_eq!(body["upgrade_required"]["observed_v"], 5);

        let local = remote.clone().with_source(UpgradeSource::Local);
        assert_eq!(local.source.as_str(), "local");
        assert!(local.human_message().contains("refusing to open or modify newer storage"));

        let err = UpgradeRequiredError::new(remote, "manifest check")
            .with_source(UpgradeSource::Local)
            .with_context(Some("default".into()), None);
        assert!(err.to_string().contains("manifest check"));
        let plain = UpgradeRequiredError::new(local, "");
        assert!(!plain.to_string().ends_with(": "));

        let wrapped = WrappedErr(err.clone());
        let found = find_upgrade_required_error(&wrapped).unwrap();
        assert_eq!(found, &err);
        let io_err = std::io::Error::other("nope");
        assert!(find_upgrade_required_error(&io_err).is_none());
    }

    #[test]
    fn capabilities_supports_read_checks_explicit_membership_per_layer() {
        let caps = StorageCapabilitiesSnapshot {
            readable_snapshots: vec![4, 6],
            writable_snapshots: vec![4],
            readable_oplogs: vec![2],
            writable_oplogs: vec![2],
            readable_wal_batches: vec![1],
            supported_sync_protocols: vec![5],
            sqlite_schema_version: 31,
        };
        assert!(caps.supports_read(UpgradeLayer::Snapshot, 4));
        assert!(!caps.supports_read(UpgradeLayer::Snapshot, 5));
        assert!(caps.supports_read(UpgradeLayer::Snapshot, 6));
        assert!(caps.supports_read(UpgradeLayer::Oplog, 2));
        assert!(!caps.supports_read(UpgradeLayer::Oplog, 3));
        assert!(!caps.supports_read(UpgradeLayer::Oplog, u32::MAX));
        assert!(caps.supports_read(UpgradeLayer::WalBatch, 1));
        assert!(!caps.supports_read(UpgradeLayer::WalBatch, 2));
        assert!(caps.supports_read(UpgradeLayer::SyncProtocol, 5));
        assert!(!caps.supports_read(UpgradeLayer::SyncProtocol, 6));
        assert!(caps.supports_read(UpgradeLayer::SqliteProjection, 31));
        assert!(!caps.supports_read(UpgradeLayer::SqliteProjection, 32));
        assert_eq!(UpgradeLayer::SyncProtocol.as_str(), "sync_protocol");
        assert_eq!(UpgradeLayer::Oplog.as_str(), "oplog");
        assert_eq!(UpgradeLayer::WalBatch.as_str(), "wal_batch");
        assert_eq!(UpgradeLayer::SqliteProjection.as_str(), "sqlite_projection");
    }
}
