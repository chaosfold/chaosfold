use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

/// Fsync the directory containing `path` so a preceding atomic `rename` or unlink
/// becomes power-loss durable on POSIX filesystems.
pub fn sync_parent_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        if let Some(parent) = path.parent() {
            let dir_path = if parent.as_os_str().is_empty() {
                Path::new(".")
            } else {
                parent
            };
            let dir = File::open(dir_path)?;
            dir.sync_all()?;
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

/// Write `bytes` durably and atomically via:
/// `create temp (mode 0600 if secure) -> write_all -> file sync_all -> rename -> parent dir sync_all`.
/// Cleans up the temp file on any pre-rename failure.
fn atomic_write_bytes_inner(
    path: &Path,
    bytes: &[u8],
    mode_600: bool,
    preserved_perms: Option<fs::Permissions>,
) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let tmp = path.with_extension(format!("tmp-{}", crate::models::new_ulid()));
    let res = (|| -> io::Result<()> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        if mode_600 || preserved_perms.is_some() {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(bytes)?;
        #[cfg(unix)]
        if mode_600 {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(fs::Permissions::from_mode(0o600))?;
        } else if let Some(perms) = preserved_perms {
            f.set_permissions(perms)?;
        }
        #[cfg(not(unix))]
        if let Some(perms) = preserved_perms {
            f.set_permissions(perms)?;
        }
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)?;
        sync_parent_dir(path)?;
        Ok(())
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

pub fn atomic_write_bytes_with_mode(path: &Path, bytes: &[u8], mode_600: bool) -> io::Result<()> {
    atomic_write_bytes_inner(path, bytes, mode_600, None)
}

pub fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    atomic_write_bytes_inner(path, bytes, false, None)
}

pub fn atomic_write_bytes_secure(path: &Path, bytes: &[u8]) -> io::Result<()> {
    atomic_write_bytes_inner(path, bytes, true, None)
}

/// Durably and atomically publish `bytes` to `path`, preserving existing regular-file permissions
/// when overwriting an already-present file.
pub fn atomic_write_bytes_preserving_permissions(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let existing_perms = fs::metadata(path)
        .ok()
        .filter(|m| m.is_file())
        .map(|m| m.permissions());
    atomic_write_bytes_inner(path, bytes, false, existing_perms)
}

/// Open (or create with mode `0600` on Unix) `path` and acquire an exclusive advisory file lock.
/// Dropping the returned `File` releases the lock.
pub fn acquire_exclusive_file_lock(path: &Path) -> io::Result<File> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let mut opts = OpenOptions::new();
    opts.create(true).read(true).write(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let lock_file = opts.open(path)?;
    lock_file.lock()?;
    Ok(lock_file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acquire_exclusive_file_lock_blocks_competing_handle_until_dropped() {
        let root = std::env::temp_dir().join(format!("cf-flock-{}", crate::models::new_ulid()));
        let lock_path = root.join("run").join("exclusive.lock");
        let guard = acquire_exclusive_file_lock(&lock_path).unwrap();
        let competing = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&lock_path)
            .unwrap();
        assert!(competing.try_lock().is_err());
        drop(guard);
        competing.try_lock().unwrap();
        drop(competing);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn atomic_write_bytes_and_secure_mode_and_cleanup() {
        let root = std::env::temp_dir().join(format!("cf-atomic-fs-{}", crate::models::new_ulid()));
        fs::create_dir_all(&root).unwrap();

        let nested = root.join("sub").join("data.bin");
        atomic_write_bytes(&nested, b"hello-durable").unwrap();
        assert_eq!(fs::read(&nested).unwrap(), b"hello-durable");

        let secret = root.join("secret.key");
        atomic_write_bytes_secure(&secret, b"top-secret").unwrap();
        assert_eq!(fs::read(&secret).unwrap(), b"top-secret");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&secret).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Preserving permissions creates new files cleanly and keeps existing file mode on overwrite.
        let preserved = root.join("preserved.conf");
        atomic_write_bytes_preserving_permissions(&preserved, b"v1").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&preserved, fs::Permissions::from_mode(0o640)).unwrap();
        }
        atomic_write_bytes_preserving_permissions(&preserved, b"v2").unwrap();
        assert_eq!(fs::read(&preserved).unwrap(), b"v2");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&preserved).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o640);
        }

        // Rename onto an existing directory fails and removes stray temp file.
        let dir_target = root.join("existing-dir");
        fs::create_dir_all(&dir_target).unwrap();
        assert!(atomic_write_bytes(&dir_target, b"fail").is_err());
        let stray: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
            .collect();
        assert!(stray.is_empty());

        // sync_parent_dir on bare filename falls back to "." cleanly.
        sync_parent_dir(Path::new("Cargo.toml")).unwrap();

        let _ = fs::remove_dir_all(&root);
    }
}
