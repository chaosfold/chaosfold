use std::path::{Path, PathBuf};

/// Compute ETag-aware local hydration cache path for external assets.
pub fn hydrated_cache_path(
    cache_dir: &Path,
    backend: &str,
    bucket: &str,
    key: &str,
    etag: &str,
) -> PathBuf {
    let mut hasher = blake3::Hasher::new();
    hasher.update(format!("{}:{}:{}:{}", backend, bucket, key, etag).as_bytes());
    let h = hasher.finalize().to_hex().to_string();
    let ext = Path::new(key)
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    cache_dir.join("hydrated").join(format!("{}{}", h, ext))
}
