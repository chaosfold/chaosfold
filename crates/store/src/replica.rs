use anyhow::{Context, Result};
use kernel_core::models::now_utc_rfc3339;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

pub const DEMO_HW_FINGERPRINT: &str = "demo-ephemeral-hw-fingerprint";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplicaIdentity {
    pub schema_v: u16,
    pub replica_id: String,
    pub device_label: String,
    pub hw_fingerprint_sha256: String,
    pub created_at: String,
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn parse_ioreg_platform_uuid(text: &str) -> Option<String> {
    for line in text.lines() {
        if line.contains("IOPlatformUUID") {
            if let Some(val) = line.split('"').nth(3) {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
    }
    None
}

#[cfg(target_os = "macos")]
pub(crate) fn read_os_hardware_uuid_from_cmd(program: &str, args: &[&str]) -> String {
    if let Ok(out) = std::process::Command::new(program).args(args).output() {
        let text = String::from_utf8_lossy(&out.stdout);
        if let Some(uuid) = parse_ioreg_platform_uuid(&text) {
            return uuid;
        }
    }
    "unknown-hw".to_string()
}

#[cfg(target_os = "linux")]
pub(crate) fn read_os_hardware_uuid_from_paths(paths: &[&str]) -> String {
    for p in paths {
        if let Ok(raw) = fs::read_to_string(p) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    "unknown-hw".to_string()
}

fn read_os_hardware_uuid() -> String {
    #[cfg(target_os = "macos")]
    {
        read_os_hardware_uuid_from_cmd("ioreg", &["-rd1", "-c", "IOPlatformExpertDevice"])
    }
    #[cfg(target_os = "linux")]
    {
        read_os_hardware_uuid_from_paths(&["/etc/machine-id", "/var/lib/dbus/machine-id"])
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        "unknown-hw".to_string()
    }
}

pub(crate) fn compute_hw_fingerprint_for(raw: &str) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(kernel_core::protocol::HW_FINGERPRINT_SALT);
    hasher.update(raw.as_bytes());
    hasher.finalize().to_hex().to_string()
}

pub fn compute_hw_fingerprint() -> String {
    compute_hw_fingerprint_for(&read_os_hardware_uuid())
}

pub fn mint_replica_id() -> String {
    format!("rep_{}", ulid::Ulid::new())
}

/// Load existing `replica.json`, or mint a new 128-bit replica_id.
/// If the OS hardware UUID fingerprint changed (e.g. Time Machine clone onto a new Mac),
/// automatically mints a fresh replica_id before any op is written.
pub fn load_or_init_replica(home: &Path, device_label: &str) -> Result<(ReplicaIdentity, bool)> {
    let current_hw = compute_hw_fingerprint();
    load_or_init_replica_with_hw(home, device_label, &current_hw)
}

pub(crate) fn load_or_init_replica_with_hw(
    home: &Path,
    device_label: &str,
    current_hw: &str,
) -> Result<(ReplicaIdentity, bool)> {
    let path = home.join("replica.json");

    if path.exists() {
        let raw = fs::read_to_string(&path).context("read replica.json")?;
        if let Ok(mut existing) = serde_json::from_str::<ReplicaIdentity>(&raw) {
            if existing.hw_fingerprint_sha256 == current_hw
                || existing.hw_fingerprint_sha256 == DEMO_HW_FINGERPRINT
                || current_hw == compute_unknown_fingerprint()
            {
                return Ok((existing, false));
            }
            // Hardware mismatch detected: clone protection -> rotate replica_id immediately!
            let warn_msg = format!(
                "Hardware fingerprint changed (disk/OS clone detected); rotating replica_id old_replica={}",
                existing.replica_id
            );
            tracing::warn!("{warn_msg}");
            existing.replica_id = mint_replica_id();
            existing.hw_fingerprint_sha256 = current_hw.to_string();
            existing.device_label = device_label.to_string();
            existing.created_at = now_utc_rfc3339();
            atomic_write_json(&path, &existing)?;
            return Ok((existing, true));
        }
    }

    let fresh = ReplicaIdentity {
        schema_v: 1,
        replica_id: mint_replica_id(),
        device_label: device_label.to_string(),
        hw_fingerprint_sha256: current_hw.to_string(),
        created_at: now_utc_rfc3339(),
    };
    atomic_write_json(&path, &fresh)?;
    Ok((fresh, false))
}

fn compute_unknown_fingerprint() -> String {
    compute_hw_fingerprint_for("unknown-hw")
}

pub fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    kernel_core::atomic_fs::atomic_write_bytes(path, bytes).map_err(Into::into)
}

pub fn atomic_write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(value)?;
    atomic_write_bytes(path, &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn internal_hw_uuid_parsing_and_unknown_fallback() {
        assert_eq!(parse_ioreg_platform_uuid("no uuid here\n"), None);
        assert_eq!(
            parse_ioreg_platform_uuid("  \"IOPlatformUUID\" = \"   \"\n"),
            None
        );
        assert_eq!(
            parse_ioreg_platform_uuid("  IOPlatformUUID without quotes\n"),
            None
        );
        assert_eq!(
            parse_ioreg_platform_uuid(
                "  \"IOPlatformUUID\" = \"11111111-2222-3333-4444-555555555555\"\n"
            ),
            Some("11111111-2222-3333-4444-555555555555".to_string())
        );

        #[cfg(target_os = "macos")]
        {
            assert_eq!(
                read_os_hardware_uuid_from_cmd("/nonexistent-cf-binary-xyz", &[]),
                "unknown-hw"
            );
            assert_eq!(read_os_hardware_uuid_from_cmd("true", &[]), "unknown-hw");
        }
        #[cfg(target_os = "linux")]
        {
            let tmp_id = tempdir().unwrap();
            let empty_p = tmp_id.path().join("empty-id");
            let valid_p = tmp_id.path().join("machine-id");
            fs::write(&empty_p, "   \n").unwrap();
            fs::write(&valid_p, "linux-demo-uuid-123\n").unwrap();
            assert_eq!(
                read_os_hardware_uuid_from_paths(&[
                    "/nonexistent-cf-machine-id",
                    empty_p.to_str().unwrap(),
                ]),
                "unknown-hw"
            );
            assert_eq!(
                read_os_hardware_uuid_from_paths(&[
                    empty_p.to_str().unwrap(),
                    valid_p.to_str().unwrap(),
                ]),
                "linux-demo-uuid-123"
            );
        }

        // When current_hw is unknown-hw, existing replica is NOT rotated even if hw differs.
        let dir = tempdir().unwrap();
        let hw_a = compute_hw_fingerprint_for("machine-a");
        let (first, rot1) = load_or_init_replica_with_hw(dir.path(), "mac-a", &hw_a).unwrap();
        assert!(!rot1);
        let unknown_fp = compute_unknown_fingerprint();
        let (second, rot2) =
            load_or_init_replica_with_hw(dir.path(), "mac-unknown", &unknown_fp).unwrap();
        assert!(!rot2);
        assert_eq!(first.replica_id, second.replica_id);

        // atomic_write_bytes cleans up its temporary file when rename onto a directory fails
        let target_dir = dir.path().join("cannot-overwrite-dir");
        fs::create_dir_all(&target_dir).unwrap();
        assert!(atomic_write_bytes(&target_dir, b"payload").is_err());
        let stray_tmps: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
            .collect();
        assert!(stray_tmps.is_empty());
    }
}
