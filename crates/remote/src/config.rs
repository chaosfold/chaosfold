use anyhow::{anyhow, Result};
use kernel_core::config::{Config, ConfigPath, OpenDalSyncConfig, ResolvedOpenDalSyncTarget};
use opendal::{services, Operator};
use std::fs;
use std::path::{Component, Path, PathBuf};

/// Effective `[sync.opendal]` mount parameters resolved against `[mounts.<name>]` when configured.
/// Delegates to `OpenDalSyncConfig::resolve_with_mounts` (single semantic authority).
pub(crate) fn resolve_sync_opendal_mount(
    full_cfg: &Config,
    od: &OpenDalSyncConfig,
) -> Result<ResolvedOpenDalSyncTarget> {
    od.resolve_with_mounts(&full_cfg.mounts).map_err(Into::into)
}

/// Return the first candidate whose trimmed string is non-empty.
pub fn non_empty(candidates: &[&str]) -> String {
    for c in candidates {
        let t = c.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    String::new()
}

/// Normalize an object-storage root prefix (`""` or `"prefix/"`) via `ConfigPath` (single owner).
pub fn normalize_key_prefix(raw: &str) -> String {
    ConfigPath::from(raw).to_object_prefix()
}

fn read_non_empty_env(name: &str) -> Option<String> {
    let key = name.trim();
    if key.is_empty() {
        return None;
    }
    let val = std::env::var(key).ok()?;
    let trimmed = val.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// Resolve a secret/credential with precedence: configured env var -> credentials file -> fallback env vars.
pub fn resolve_secret_with_creds(
    configured_env: Option<&str>,
    cred_val: Option<&str>,
    fallback_envs: &[&str],
) -> String {
    if let Some(env_name) = configured_env {
        if let Some(v) = read_non_empty_env(env_name) {
            return v;
        }
    }
    if let Some(val) = cred_val.map(str::trim).filter(|s| !s.is_empty()) {
        return val.to_string();
    }
    for env_name in fallback_envs {
        if let Some(v) = read_non_empty_env(env_name) {
            return v;
        }
    }
    String::new()
}

pub(crate) fn is_tmp_entry_path(path: &str) -> bool {
    path.split('/').any(|seg| seg == ".tmp")
}

/// Detects standard OS removable/network volume mountpoint roots (`/Volumes/<vol>`, `/mnt/<vol>`,
/// `/media/<user>/<vol>`, `/run/media/<user>/<vol>`) so `provider = "fs"` fails closed when a
/// shared SMB/NAS/cloud drive is disconnected rather than creating a local shadow directory.
pub fn detect_volume_mountpoint(path: &Path) -> Option<PathBuf> {
    let mut comps = path.components();
    if !matches!(comps.next(), Some(Component::RootDir)) {
        return None;
    }
    let first = comps.next()?.as_os_str().to_str()?;
    match first {
        "Volumes" | "mnt" => {
            let vol = comps.next()?;
            Some(Path::new("/").join(first).join(vol))
        }
        "media" => {
            let user = comps.next()?;
            let vol = comps.next()?;
            Some(Path::new("/media").join(user).join(vol))
        }
        "run" => {
            if comps.next()?.as_os_str().to_str()? != "media" {
                return None;
            }
            let user = comps.next()?;
            let vol = comps.next()?;
            Some(Path::new("/run/media").join(user).join(vol))
        }
        _ => None,
    }
}

fn validate_fs_mount_sentinel(root_path: &Path, sentinel: &ConfigPath) -> Result<()> {
    if sentinel.is_empty() {
        return Ok(());
    }
    let sp = sentinel.try_expand_tilde()?;
    let ok = if sp.is_absolute() {
        sp.exists()
    } else {
        root_path.join(&sp).exists() || root_path.parent().is_some_and(|p| p.join(&sp).exists())
    };
    if !ok {
        return Err(anyhow!(
            "fs mount sentinel '{}' not found for root '{}' (volume unmounted?); refusing to write",
            sp.display(),
            root_path.display()
        ));
    }
    Ok(())
}

/// Canonicalize an OpenDAL `fs` root path string via `ConfigPath` (trimming whitespace, expanding
/// leading `~`, stripping trailing `/` while preserving `/`).
#[cfg(test)]
pub(crate) fn canonicalize_fs_root_str(raw: &str) -> String {
    ConfigPath::from(raw).to_fs_root_canonical_display()
}

/// Builds a hardened OpenDAL `fs` operator for shared SMB/NAS/mounted cloud drives and returns
/// `(operator, canonical_root)` from a single canonicalization pass:
/// 1. Expands leading `~` fail-closed via `ConfigPath` on both `root` and `mount_sentinel`.
/// 2. Fails closed when a standard volume mountpoint, optional `mount_sentinel`, or the root's
///    immediate parent directory is missing (preventing local shadow-directory creation).
/// 3. Configures `.atomic_write_dir("<root>/.tmp")` so every write uses temp-file + atomic rename.
/// Hardened local-FS OpenDAL operator builder (`ARCH-E015`) parameterized by `require_writable`:
/// - `require_writable == true`: creates `<root>` (if parent exists) and `<root>/.tmp` for atomic staging.
/// - `require_writable == false` (`ReadDataPlane`): never mutates disk (`create_dir` / `.tmp`),
///   enabling OS-enforced read-only mounts (`0555`, `ro` NFS/SMB) to hydrate cleanly.
pub(crate) fn build_hardened_fs_operator(
    root: &ConfigPath,
    mount_sentinel: &ConfigPath,
    require_writable: bool,
) -> Result<(Operator, String)> {
    let canonical = root.try_to_fs_root_canonical()?;
    if canonical.is_empty() {
        return Err(anyhow!("fs backend requires non-empty root directory"));
    }
    let expanded_root = PathBuf::from(&canonical);
    if !expanded_root.is_absolute() {
        return Err(anyhow!(
            "fs root '{}' must be an absolute path (or start with '~/')",
            root.trimmed()
        ));
    }
    let root_path = expanded_root.as_path();
    match detect_volume_mountpoint(root_path) {
        Some(vol) if !vol.is_dir() => {
            return Err(anyhow!(
                "fs root '{}' is on an unmounted volume (mountpoint '{}' does not exist); refusing to create local shadow directory",
                root_path.display(),
                vol.display()
            ));
        }
        _ => {}
    }
    validate_fs_mount_sentinel(root_path, mount_sentinel)?;
    if root_path.exists() {
        if !root_path.is_dir() {
            return Err(anyhow!(
                "fs root '{}' exists but is not a directory",
                root_path.display()
            ));
        }
    } else if !require_writable {
        return Err(anyhow!(
            "read-only fs root '{}' does not exist",
            root_path.display()
        ));
    } else {
        match root_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            Some(p) if !p.is_dir() => {
                return Err(anyhow!(
                    "fs root '{}' parent directory '{}' does not exist (mountpoint disconnected?); refusing to create ancestor directories",
                    root_path.display(),
                    p.display()
                ));
            }
            _ => {}
        }
        fs::create_dir(root_path)?;
    }
    let mut builder = services::Fs::default().root(&canonical);
    if require_writable {
        let atomic_dir = root_path.join(".tmp");
        fs::create_dir_all(&atomic_dir)?;
        builder = builder.atomic_write_dir(&atomic_dir.to_string_lossy());
    }
    Ok((Operator::new(builder)?.finish(), canonical))
}

pub(crate) struct S3OperatorParams<'a> {
    pub bucket: &'a str,
    pub region: &'a str,
    pub endpoint: &'a str,
    pub access_key_id: &'a str,
    pub secret_access_key: &'a str,
    pub virtual_host_style: bool,
    pub disable_write_with_if_match: bool,
}

/// Sole authorized S3/R2 OpenDAL operator builder across Control Plane, Data Plane, and External Cloud Assets.
pub(crate) fn build_s3_operator(params: &S3OperatorParams<'_>) -> Result<Operator> {
    let mut builder = services::S3::default()
        .bucket(params.bucket)
        .region(params.region)
        .access_key_id(params.access_key_id)
        .secret_access_key(params.secret_access_key);
    if !params.endpoint.is_empty() {
        builder = builder.endpoint(params.endpoint);
    }
    if params.virtual_host_style {
        builder = builder.enable_virtual_host_style();
    }
    if params.disable_write_with_if_match {
        builder = builder.disable_write_with_if_match();
    }
    Ok(Operator::new(builder)?.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn volume_mountpoint_detection_and_hardened_fs_guards() -> Result<()> {
        assert_eq!(detect_volume_mountpoint(Path::new("relative/sync")), None);
        assert_eq!(detect_volume_mountpoint(Path::new("/tmp/local-sync")), None);
        assert_eq!(detect_volume_mountpoint(Path::new("/run/other/sync")), None);
        assert_eq!(
            detect_volume_mountpoint(Path::new("/Volumes/SyncDrive/memory-sync/cp")),
            Some(PathBuf::from("/Volumes/SyncDrive"))
        );
        assert_eq!(
            detect_volume_mountpoint(Path::new("/mnt/smb_share/cp")),
            Some(PathBuf::from("/mnt/smb_share"))
        );
        assert_eq!(
            detect_volume_mountpoint(Path::new("/media/demo/drive1/cp")),
            Some(PathBuf::from("/media/demo/drive1"))
        );
        assert_eq!(
            detect_volume_mountpoint(Path::new("/run/media/demo/drive2/cp")),
            Some(PathBuf::from("/run/media/demo/drive2"))
        );

        let tmp = tempdir()?;
        let empty = ConfigPath::default();
        assert!(build_hardened_fs_operator(&ConfigPath::from("   "), &empty, true).is_err());
        let unmounted = "/Volumes/__cf_definitely_unmounted_test_vol_999__/cp";
        let err_vol =
            build_hardened_fs_operator(&ConfigPath::from(unmounted), &empty, true).unwrap_err();
        assert!(err_vol.to_string().contains("unmounted volume"));

        let file_as_root = tmp.path().join("not_a_dir");
        fs::write(&file_as_root, b"occupied")?;
        assert!(
            build_hardened_fs_operator(
                &ConfigPath::from(file_as_root.to_string_lossy().as_ref()),
                &empty,
                true,
            )
            .unwrap_err()
            .to_string()
            .contains("not a directory")
        );

        let missing_ancestor = tmp.path().join("disconnected_nas").join("cp");
        assert!(
            build_hardened_fs_operator(
                &ConfigPath::from(missing_ancestor.to_string_lossy().as_ref()),
                &empty,
                true,
            )
            .unwrap_err()
            .to_string()
            .contains("parent directory")
        );

        let guarded_root = tmp.path().join("guarded-cp");
        let guarded_cp = ConfigPath::from(guarded_root.to_string_lossy().as_ref());
        let abs_sentinel = tmp.path().join("nas-online.flag");
        let abs_sent_cp = ConfigPath::from(abs_sentinel.to_string_lossy().as_ref());
        assert!(build_hardened_fs_operator(&guarded_cp, &abs_sent_cp, true).is_err());
        assert!(!guarded_root.exists());
        assert!(build_hardened_fs_operator(&guarded_cp, &ConfigPath::from(".mounted"), true).is_err());

        fs::write(&abs_sentinel, b"online")?;
        // Read-only lookup on a missing root fails closed without creating the directory.
        assert!(build_hardened_fs_operator(&guarded_cp, &abs_sent_cp, false).is_err());
        assert!(!guarded_root.exists());

        let _op_abs = build_hardened_fs_operator(&guarded_cp, &abs_sent_cp, true)?;
        assert!(guarded_root.join(".tmp").is_dir());

        fs::write(tmp.path().join(".parent-sentinel"), b"ok")?;
        let _op_rel_parent =
            build_hardened_fs_operator(&guarded_cp, &ConfigPath::from(".parent-sentinel"), true)?;
        fs::write(guarded_root.join(".root-sentinel"), b"ok")?;
        let _op_rel_root =
            build_hardened_fs_operator(&guarded_cp, &ConfigPath::from(".root-sentinel"), true)?;

        // Leading `~` expands against HOME for both `root` and `mount_sentinel`
        if let Ok(home_env) = std::env::var("HOME") {
            let home_base = PathBuf::from(&home_env);
            let expected_parent = home_base.join("__cf_nonexistent_parent_xyz__");
            let tilde_root_err = build_hardened_fs_operator(
                &ConfigPath::from("~/__cf_nonexistent_parent_xyz__/cp"),
                &empty,
                true,
            )
            .unwrap_err()
            .to_string();
            assert!(
                tilde_root_err.contains(&expected_parent.to_string_lossy().to_string()),
                "expected tilde-expanded HOME path in error, got: {tilde_root_err}"
            );
            let expected_sentinel = home_base.join("__cf_nonexistent_sentinel_xyz__.flag");
            let tilde_sent_err = build_hardened_fs_operator(
                &guarded_cp,
                &ConfigPath::from("~/__cf_nonexistent_sentinel_xyz__.flag"),
                true,
            )
            .unwrap_err()
            .to_string();
            assert!(
                tilde_sent_err.contains(&expected_sentinel.to_string_lossy().to_string()),
                "expected tilde-expanded sentinel path in error, got: {tilde_sent_err}"
            );
        }
        Ok(())
    }

    #[test]
    fn helpers_normalize_prefix_non_empty_and_secrets() {
        assert_eq!(non_empty(&["", "  ", "alpha", "beta"]), "alpha");
        assert_eq!(non_empty(&["", "   "]), "");
        assert_eq!(normalize_key_prefix(" / "), "");
        assert_eq!(normalize_key_prefix("/team-alpha/cp/"), "team-alpha/cp/");
        assert!(is_tmp_entry_path("ops/.tmp/part"));
        assert!(!is_tmp_entry_path("ops/rep/0001.seg.zst"));
        assert_eq!(
            resolve_secret_with_creds(Some(" "), Some("  cred-secret "), &[]),
            "cred-secret"
        );
        assert_eq!(
            resolve_secret_with_creds(None, Some(""), &["__CF_NONEXISTENT_TEST_SECRET__"]),
            ""
        );
    }
}
