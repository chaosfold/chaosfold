use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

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

/// Fallback direct `O_CREAT | O_EXCL` writer used strictly when the target filesystem reports
/// hard links unsupported (`Unsupported`, or Linux `EPERM` after proving parent directory
/// writability). Enforces strict no-replace creation and unlinks `path` on write/fsync failure,
/// though unlike the primary hard-link path, a process crash mid-write on such a filesystem
/// cannot be published atomically without OS-specific rename-noreplace syscalls.
fn create_new_direct_with_mode(path: &Path, bytes: &[u8], mode_600: bool) -> io::Result<()> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    if mode_600 {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path)?;
    let write_res = (|| -> io::Result<()> {
        f.write_all(bytes)?;
        #[cfg(unix)]
        if mode_600 {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        f.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        drop(f);
        let _ = fs::remove_file(path);
        return Err(err);
    }
    drop(f);
    sync_parent_dir(path)?;
    Ok(())
}

fn is_hard_link_unsupported_err(err: &io::Error) -> bool {
    if err.kind() == io::ErrorKind::Unsupported {
        return true;
    }
    #[cfg(target_os = "linux")]
    if err.raw_os_error() == Some(1) {
        // Linux link(2) returns EPERM (1) on vfat/exfat/SMB/FUSE filesystems lacking hard links;
        // safe because we already created & synced our temp file in the exact same parent dir.
        return true;
    }
    false
}

/// Atomically create a brand-new durable file at `path` (optionally with mode `0600`), failing
/// closed with `io::ErrorKind::AlreadyExists` strictly when `path` itself already exists.
/// Stages `bytes` into an fsynced temp file in the same directory and publishes via POSIX
/// `hard_link` so concurrent readers never observe partial contents on standard filesystems,
/// falling back to `create_new` (`O_CREAT | O_EXCL`) only on filesystems lacking hard-link support.
pub fn atomic_write_bytes_create_new_with_mode(
    path: &Path,
    bytes: &[u8],
    mode_600: bool,
) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            if let Err(err) = fs::create_dir_all(parent) {
                if err.kind() == io::ErrorKind::AlreadyExists {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("parent path '{}' is not a directory", parent.display()),
                    ));
                }
                return Err(err);
            }
        }
    }
    let mut staged_tmp = None;
    for _ in 0..3 {
        let candidate = path.with_extension(format!("tmp-{}", crate::models::new_ulid()));
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        if mode_600 {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&candidate) {
            Ok(f) => {
                staged_tmp = Some((candidate, f));
                break;
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    let Some((tmp, mut f)) = staged_tmp else {
        return Err(io::Error::other(format!(
            "failed to allocate unique staging file for '{}'",
            path.display()
        )));
    };
    let stage_res = (|| -> io::Result<()> {
        f.write_all(bytes)?;
        #[cfg(unix)]
        if mode_600 {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        f.sync_all()?;
        Ok(())
    })();
    drop(f);
    if let Err(err) = stage_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    let link_res = fs::hard_link(&tmp, path);
    let _ = fs::remove_file(&tmp);
    match link_res {
        Ok(()) => {
            sync_parent_dir(path)?;
            Ok(())
        }
        Err(err) if is_hard_link_unsupported_err(&err) => {
            create_new_direct_with_mode(path, bytes, mode_600)
        }
        Err(err) => Err(err),
    }
}

/// Atomically create a brand-new mode-`0600` durable file at `path`, failing closed with
/// `io::ErrorKind::AlreadyExists` if `path` already exists.
pub fn atomic_write_bytes_create_new_secure(path: &Path, bytes: &[u8]) -> io::Result<()> {
    atomic_write_bytes_create_new_with_mode(path, bytes, true)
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

/// Return `true` strictly when `path` is a real directory (never following symlinks).
pub fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_dir())
}

/// Return `true` strictly when `path` is a regular file (never following symlinks).
pub fn is_real_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_file())
}

/// Verify that `path` lies lexically inside `root`, `root` itself is a real directory, and every
/// existing intermediate ancestor directory between `root` and `path` (exclusive of the final leaf)
/// is a real non-symlink directory. Prevents symlinked parent traversal before file unlinks.
pub fn is_real_path_under_dir(root: &Path, path: &Path) -> bool {
    if !is_real_dir(root) {
        return false;
    }
    let Ok(rel) = path.strip_prefix(root) else {
        return false;
    };
    if !matches!(rel.components().next_back(), Some(std::path::Component::Normal(_))) {
        return false;
    }
    let Some(parent_rel) = rel.parent() else {
        return false;
    };
    let mut cur = root.to_path_buf();
    for comp in parent_rel.components() {
        match comp {
            std::path::Component::Normal(seg) => {
                cur.push(seg);
                if !is_real_dir(&cur) {
                    return false;
                }
            }
            std::path::Component::CurDir => {}
            _ => return false,
        }
    }
    true
}

/// Fail-closed check ensuring an existing directory path is a real directory (never a symlink,
/// regular file, or special node). Returns `Ok(false)` when absent.
pub fn ensure_real_dir_if_exists(path: &Path, label: &str) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_dir() => Ok(true),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{label} is not a real directory: {}", path.display()),
        )),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

/// Fail-closed check ensuring an existing file path is a regular file (never a symlink, directory,
/// FIFO, or other non-regular entry). Returns `Ok(false)` when absent.
pub fn ensure_real_file_if_exists(path: &Path, label: &str) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_file() => Ok(true),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("unexpected non-regular entry in {label}: {}", path.display()),
        )),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

/// Fallible symlink-safe check returning `Ok(true)` strictly for a regular file and `Ok(false)`
/// for missing or non-regular paths, while propagating non-`NotFound` OS errors.
pub fn symlink_is_regular_file_opt(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(meta.file_type().is_file()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

/// Enumerate valid UTF-8 `(file_name, full_path)` entries directly inside `dir`, returning empty
/// when `dir` is absent or is not a real non-symlink directory.
pub fn read_real_dir_entries(dir: &Path) -> Vec<(String, PathBuf)> {
    if !is_real_dir(dir) {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            let name = path.file_name()?.to_str()?.to_string();
            Some((name, path))
        })
        .collect()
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

    #[test]
    fn atomic_write_bytes_create_new_secure_is_race_free_no_replace() {
        use std::sync::{Arc, Barrier};

        let root = std::env::temp_dir().join(format!("cf-create-new-{}", crate::models::new_ulid()));
        fs::create_dir_all(&root).unwrap();

        // Direct fallback helper works (both mode_600 true/false) and rejects AlreadyExists cleanly
        let direct_path = root.join("direct.key");
        create_new_direct_with_mode(&direct_path, b"direct-v1", true).unwrap();
        assert_eq!(fs::read(&direct_path).unwrap(), b"direct-v1");
        assert_eq!(
            create_new_direct_with_mode(&direct_path, b"direct-v2", true)
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(&direct_path).unwrap(), b"direct-v1");
        let plain_path = root.join("plain.toml");
        atomic_write_bytes_create_new_with_mode(&plain_path, b"plain-v1", false).unwrap();
        assert_eq!(fs::read(&plain_path).unwrap(), b"plain-v1");
        assert_eq!(
            atomic_write_bytes_create_new_with_mode(&plain_path, b"plain-v2", false)
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        assert!(is_hard_link_unsupported_err(&io::Error::new(
            io::ErrorKind::Unsupported,
            "unsupported"
        )));
        assert!(!is_hard_link_unsupported_err(&io::Error::new(
            io::ErrorKind::AlreadyExists,
            "exists"
        )));

        // Concurrent 16-thread barrier race: exactly ONE creator succeeds, 15 fail AlreadyExists
        let target = Arc::new(root.join("nested").join("sync.key"));
        let threads = 16usize;
        let barrier = Arc::new(Barrier::new(threads));
        let mut handles = Vec::with_capacity(threads);
        for idx in 0..threads {
            let t = Arc::clone(&target);
            let b = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                let payload = format!("key-payload-{idx:02}\n");
                b.wait();
                match atomic_write_bytes_create_new_secure(&t, payload.as_bytes()) {
                    Ok(()) => Some(payload),
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => None,
                    Err(e) => panic!("unexpected create_new error: {e}"),
                }
            }));
        }
        let winners: Vec<String> = handles
            .into_iter()
            .filter_map(|h| h.join().unwrap())
            .collect();
        assert_eq!(winners.len(), 1, "exactly one concurrent creator must win");
        assert_eq!(fs::read_to_string(&*target).unwrap(), winners[0]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&*target).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Non-directory parent fails with non-AlreadyExists error without leaving temp files
        let blocker = root.join("regular-file");
        fs::write(&blocker, b"x").unwrap();
        let parent_err =
            atomic_write_bytes_create_new_secure(&blocker.join("child.key"), b"y").unwrap_err();
        assert_ne!(
            parent_err.kind(),
            io::ErrorKind::AlreadyExists,
            "parent-is-file must never masquerade as destination AlreadyExists"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn no_symlink_path_primitives_reject_symlinks_and_non_regular_entries() {
        let root = std::env::temp_dir().join(format!(
            "cf-atomic-fs-nosym-{}",
            crate::models::new_ulid()
        ));
        let real_dir = root.join("real_dir");
        fs::create_dir_all(&real_dir).unwrap();
        let real_file = real_dir.join("data.bin");
        fs::write(&real_file, b"ok").unwrap();
        let missing = root.join("missing");

        assert!(is_real_dir(&real_dir));
        assert!(!is_real_dir(&real_file));
        assert!(!is_real_dir(&missing));
        assert!(is_real_file(&real_file));
        assert!(!is_real_file(&real_dir));
        assert!(!is_real_file(&missing));

        assert_eq!(ensure_real_dir_if_exists(&real_dir, "test dir").unwrap(), true);
        assert_eq!(ensure_real_dir_if_exists(&missing, "test dir").unwrap(), false);
        assert_eq!(
            ensure_real_dir_if_exists(&real_file, "test dir").unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );

        assert_eq!(ensure_real_file_if_exists(&real_file, "test ns").unwrap(), true);
        assert_eq!(ensure_real_file_if_exists(&missing, "test ns").unwrap(), false);
        let dir_err = ensure_real_file_if_exists(&real_dir, "test ns").unwrap_err();
        assert_eq!(dir_err.kind(), io::ErrorKind::InvalidInput);
        assert!(dir_err.to_string().contains("unexpected non-regular entry in test ns"));

        assert_eq!(symlink_is_regular_file_opt(&real_file).unwrap(), true);
        assert_eq!(symlink_is_regular_file_opt(&real_dir).unwrap(), false);
        assert_eq!(symlink_is_regular_file_opt(&missing).unwrap(), false);
        assert!(is_real_path_under_dir(&root, &real_file));
        assert!(!is_real_path_under_dir(&root, &root.join("..")));
        assert!(!is_real_path_under_dir(&root, &real_dir.join("..")));
        assert!(!is_real_path_under_dir(&real_file, &real_file));
        assert!(!is_real_path_under_dir(&real_dir, &root.join("outside.bin")));

        let entries = read_real_dir_entries(&real_dir);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].0, "data.bin");
        assert!(read_real_dir_entries(&missing).is_empty());

        #[cfg(unix)]
        {
            let dir_link = root.join("dir_link");
            let file_link = root.join("file_link");
            std::os::unix::fs::symlink(&real_dir, &dir_link).unwrap();
            std::os::unix::fs::symlink(&real_file, &file_link).unwrap();
            assert!(!is_real_dir(&dir_link));
            assert!(!is_real_file(&file_link));
            assert!(!is_real_path_under_dir(&root, &dir_link.join("data.bin")));
            assert_eq!(
                ensure_real_dir_if_exists(&dir_link, "test dir").unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
            assert_eq!(
                ensure_real_file_if_exists(&file_link, "test ns").unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
            assert_eq!(symlink_is_regular_file_opt(&file_link).unwrap(), false);
            assert!(read_real_dir_entries(&dir_link).is_empty());
        }

        let _ = fs::remove_dir_all(&root);
    }
}
