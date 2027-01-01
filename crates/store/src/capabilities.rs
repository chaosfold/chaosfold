use anyhow::{anyhow, Result};
use kernel_core::branding::{OPLOG_SCHEMA_VERSION, SQLITE_SCHEMA_VERSION};
use kernel_core::upgrade::{
    extract_sanitized_min_cli_version, probe_u64_version_field, saturating_version_u32,
    StorageCapabilitiesSnapshot, UpgradeLayer, UpgradeRequiredError, UpgradeRequiredInfo,
    UpgradeSource,
};
use serde_json::Value;

pub(crate) const CURRENT_SNAPSHOT_FORMAT_VERSION: u32 = 4;

pub const READABLE_SNAPSHOT_FORMATS: &[u32] = &[CURRENT_SNAPSHOT_FORMAT_VERSION];
pub const WRITABLE_SNAPSHOT_FORMATS: &[u32] = &[CURRENT_SNAPSHOT_FORMAT_VERSION];
pub const READABLE_OPLOG_SCHEMAS: &[u16] = &[OPLOG_SCHEMA_VERSION];
pub const WRITABLE_OPLOG_SCHEMAS: &[u16] = &[OPLOG_SCHEMA_VERSION];
pub const READABLE_WAL_BATCH_VERSIONS: &[u8] = &[1];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoreStorageCapabilities {
    pub readable_snapshots: &'static [u32],
    pub writable_snapshots: &'static [u32],
    pub readable_oplogs: &'static [u16],
    pub writable_oplogs: &'static [u16],
    pub readable_wal_batches: &'static [u8],
    pub sqlite_schema_version: u32,
}

impl StoreStorageCapabilities {
    pub const fn current() -> Self {
        Self {
            readable_snapshots: READABLE_SNAPSHOT_FORMATS,
            writable_snapshots: WRITABLE_SNAPSHOT_FORMATS,
            readable_oplogs: READABLE_OPLOG_SCHEMAS,
            writable_oplogs: WRITABLE_OPLOG_SCHEMAS,
            readable_wal_batches: READABLE_WAL_BATCH_VERSIONS,
            sqlite_schema_version: SQLITE_SCHEMA_VERSION,
        }
    }

    pub fn supports_read_snapshot(&self, format_v: u32) -> bool {
        self.readable_snapshots.contains(&format_v)
    }

    pub fn supports_write_snapshot(&self, format_v: u32) -> bool {
        self.writable_snapshots.contains(&format_v)
    }

    pub fn supports_read_oplog(&self, schema_v: u16) -> bool {
        self.readable_oplogs.contains(&schema_v)
    }

    pub fn supports_write_oplog(&self, schema_v: u16) -> bool {
        self.writable_oplogs.contains(&schema_v)
    }

    pub fn supports_read_wal_batch(&self, batch_v: u8) -> bool {
        self.readable_wal_batches.contains(&batch_v)
    }

    pub fn to_snapshot(&self, supported_sync_protocols: &[u32]) -> StorageCapabilitiesSnapshot {
        StorageCapabilitiesSnapshot {
            readable_snapshots: self.readable_snapshots.to_vec(),
            writable_snapshots: self.writable_snapshots.to_vec(),
            readable_oplogs: self.readable_oplogs.to_vec(),
            writable_oplogs: self.writable_oplogs.to_vec(),
            readable_wal_batches: self.readable_wal_batches.to_vec(),
            supported_sync_protocols: supported_sync_protocols.to_vec(),
            sqlite_schema_version: self.sqlite_schema_version,
        }
    }
}

pub fn check_snapshot_format_version(
    format_v: u64,
    min_cli_version: Option<String>,
    source: UpgradeSource,
) -> Result<()> {
    let caps = StoreStorageCapabilities::current();
    let max_supported = caps.readable_snapshots.iter().copied().max().unwrap_or(0) as u64;
    if let Ok(v32) = u32::try_from(format_v) {
        if caps.supports_read_snapshot(v32) {
            return Ok(());
        }
    }
    if format_v > max_supported {
        let info = UpgradeRequiredInfo::new(
            UpgradeLayer::Snapshot,
            source,
            saturating_version_u32(format_v),
            caps.readable_snapshots.to_vec(),
            min_cli_version,
        );
        return Err(anyhow::Error::new(UpgradeRequiredError::new(
            info,
            format!(
                "unsupported snapshot format_v {} (supported: {:?})",
                format_v, caps.readable_snapshots
            ),
        )));
    }
    Err(anyhow!(
        "unsupported snapshot format_v {} (expected exact format_v {})",
        format_v,
        CURRENT_SNAPSHOT_FORMAT_VERSION
    ))
}

/// Minimal-discriminator header probe for raw `SnapshotManifest` JSON values.
/// Probes `format_v` (and best-effort sanitized `min_cli_version`) BEFORE full struct decoding
/// so future incompatible manifest shapes still yield a typed `UpgradeRequiredError`.
pub fn probe_snapshot_manifest_header(val: &Value, source: UpgradeSource) -> Result<()> {
    if let Some(obj) = val.as_object() {
        if let Some(format_v) = probe_u64_version_field(obj, "format_v") {
            let hint = extract_sanitized_min_cli_version(obj);
            check_snapshot_format_version(format_v, hint, source)?;
        }
    }
    Ok(())
}

pub fn check_oplog_schema_version(schema_v: u64, source: UpgradeSource) -> Result<()> {
    let caps = StoreStorageCapabilities::current();
    let max_supported = caps.readable_oplogs.iter().copied().max().unwrap_or(0) as u64;
    if let Ok(v16) = u16::try_from(schema_v) {
        if caps.supports_read_oplog(v16) {
            return Ok(());
        }
    }
    if schema_v > max_supported {
        let supported = caps.readable_oplogs.iter().map(|&v| u32::from(v)).collect();
        let info = UpgradeRequiredInfo::new(
            UpgradeLayer::Oplog,
            source,
            saturating_version_u32(schema_v),
            supported,
            None,
        );
        return Err(anyhow::Error::new(UpgradeRequiredError::new(
            info,
            format!(
                "unsupported OpEnvelope schema_v {} (supported: {:?})",
                schema_v, caps.readable_oplogs
            ),
        )));
    }
    Err(anyhow!(
        "unsupported OpEnvelope schema_v {} (expected exact schema_v {})",
        schema_v,
        OPLOG_SCHEMA_VERSION
    ))
}

pub fn check_wal_batch_version(batch_v: u64) -> Result<()> {
    let caps = StoreStorageCapabilities::current();
    let max_supported = caps.readable_wal_batches.iter().copied().max().unwrap_or(0) as u64;
    if let Ok(v8) = u8::try_from(batch_v) {
        if caps.supports_read_wal_batch(v8) {
            return Ok(());
        }
    }
    if batch_v > max_supported {
        let supported = caps
            .readable_wal_batches
            .iter()
            .map(|&v| u32::from(v))
            .collect();
        let info = UpgradeRequiredInfo::new(
            UpgradeLayer::WalBatch,
            UpgradeSource::Local,
            saturating_version_u32(batch_v),
            supported,
            None,
        );
        return Err(anyhow::Error::new(UpgradeRequiredError::new(
            info,
            format!(
                "unsupported wal_batch_v {} (supported: {:?})",
                batch_v, caps.readable_wal_batches
            ),
        )));
    }
    Err(anyhow!("unsupported wal_batch_v {}", batch_v))
}

/// Fallback minimal-discriminator probe run when typed `OpEnvelope` deserialization fails, so
/// future `schema_v > MAX` lines with unfamiliar payloads still yield typed `UpgradeRequiredError`.
pub fn probe_oplog_line_upgrade_required(line: &str, source: UpgradeSource) -> Option<anyhow::Error> {
    let val: Value = serde_json::from_str(line).ok()?;
    let obj = val.as_object()?;
    let schema_v = probe_u64_version_field(obj, "schema_v")?;
    check_oplog_schema_version(schema_v, source).err()
}

pub fn sqlite_projection_upgrade_required(observed_v: u32) -> anyhow::Error {
    let info = UpgradeRequiredInfo::new(
        UpgradeLayer::SqliteProjection,
        UpgradeSource::Local,
        observed_v,
        vec![SQLITE_SCHEMA_VERSION],
        None,
    );
    anyhow::Error::new(UpgradeRequiredError::new(
        info,
        format!(
            "cache/index.db schema_version {} is newer than supported version {}",
            observed_v, SQLITE_SCHEMA_VERSION
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kernel_core::upgrade::find_upgrade_required_error;
    use serde_json::json;

    #[test]
    fn capabilities_checks_cover_supported_future_and_legacy_versions() {
        let caps = StoreStorageCapabilities::current();
        assert_eq!(caps, caps.clone());
        assert!(format!("{caps:?}").contains("StoreStorageCapabilities"));
        assert!(caps.supports_read_snapshot(4));
        assert!(!caps.supports_read_snapshot(5));
        assert!(caps.supports_write_snapshot(4));
        assert!(caps.supports_read_oplog(2));
        assert!(caps.supports_write_oplog(2));
        assert!(caps.supports_read_wal_batch(1));
        let snap = caps.to_snapshot(&[5]);
        assert!(snap.supports_read(UpgradeLayer::Snapshot, 4));
        assert!(snap.supports_read(UpgradeLayer::SyncProtocol, 5));

        assert!(check_snapshot_format_version(4, None, UpgradeSource::Local).is_ok());
        let snap_fut =
            check_snapshot_format_version(5, Some("0.3.0".into()), UpgradeSource::Remote)
                .unwrap_err();
        assert!(find_upgrade_required_error(snap_fut.as_ref()).is_some());
        let snap_leg = check_snapshot_format_version(3, None, UpgradeSource::Local).unwrap_err();
        assert!(find_upgrade_required_error(snap_leg.as_ref()).is_none());

        assert!(probe_snapshot_manifest_header(&json!([1, 2]), UpgradeSource::Local).is_ok());
        assert!(probe_snapshot_manifest_header(&json!({}), UpgradeSource::Local).is_ok());
        assert!(
            probe_snapshot_manifest_header(&json!({"format_v": 5}), UpgradeSource::Local).is_err()
        );

        assert!(check_oplog_schema_version(2, UpgradeSource::Local).is_ok());
        let op_fut = check_oplog_schema_version(3, UpgradeSource::Remote).unwrap_err();
        assert!(find_upgrade_required_error(op_fut.as_ref()).is_some());
        let op_leg = check_oplog_schema_version(1, UpgradeSource::Local).unwrap_err();
        assert!(find_upgrade_required_error(op_leg.as_ref()).is_none());

        assert!(check_wal_batch_version(1).is_ok());
        let wal_fut = check_wal_batch_version(2).unwrap_err();
        assert!(find_upgrade_required_error(wal_fut.as_ref()).is_some());
        let wal_leg = check_wal_batch_version(0).unwrap_err();
        assert!(find_upgrade_required_error(wal_leg.as_ref()).is_none());

        assert!(probe_oplog_line_upgrade_required("not-json", UpgradeSource::Local).is_none());
        assert!(probe_oplog_line_upgrade_required("[1]", UpgradeSource::Local).is_none());
        assert!(
            probe_oplog_line_upgrade_required(r#"{"schema_v":2}"#, UpgradeSource::Local).is_none()
        );
        assert!(
            probe_oplog_line_upgrade_required(r#"{"schema_v":3}"#, UpgradeSource::Local).is_some()
        );
        let sq = sqlite_projection_upgrade_required(SQLITE_SCHEMA_VERSION + 2);
        assert!(find_upgrade_required_error(sq.as_ref()).is_some());
    }
}
