use anyhow::{bail, Result};
use kernel_core::models::{now_utc_rfc3339, HydratedCacheEntry};
use kernel_store::Store;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::future::Future;
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::sync::{Mutex, OnceLock};
use tokio::sync::watch;

/// Validated 64-character lowercase hexadecimal BLAKE3 cache key.
/// Prevents path traversal, invalid UTF-8 slicing, and arbitrary filesystem paths.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ValidatedCacheKey(String);

impl ValidatedCacheKey {
    pub(crate) fn from_parts(bucket: &str, object_key: &str, etag: &str) -> Self {
        let material = format!("{}\0{}\0{}", bucket, object_key, etag);
        Self(blake3::hash(material.as_bytes()).to_hex().to_string())
    }

    pub(crate) fn parse(raw: &str) -> Result<Self> {
        if raw.len() != 64 || !raw.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            bail!("invalid hydrated cache key (expected 64 lowercase hex chars)");
        }
        Ok(Self(raw.to_string()))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }

    pub(crate) fn legacy_rel_path(&self) -> String {
        format!("{}/{}/{}.bin", &self.0[0..2], &self.0[2..4], self.0)
    }

    pub(crate) fn new_generation_rel_path(&self, content_blake3: &str) -> String {
        let gen_id = ulid::Ulid::new().to_string().to_ascii_lowercase();
        format!(
            "{}/{}/{}-{}-{}.bin",
            &self.0[0..2],
            &self.0[2..4],
            self.0,
            gen_id,
            content_blake3
        )
    }

    pub(crate) fn embedded_content_blake3<'a>(&self, rel_path: &'a str) -> Option<&'a str> {
        let fname = rel_path.rsplit('/').next()?;
        let stem = fname.strip_suffix(".bin")?;
        let rest = stem.strip_prefix(&self.0)?.strip_prefix('-')?;
        let (ulid_part, hash_part) = rest.split_once('-')?;
        let valid_ulid = ulid_part.len() == 26
            && ulid_part
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
        let valid_hash = hash_part.len() == 64
            && hash_part
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        (valid_ulid && valid_hash).then_some(hash_part)
    }

    pub(crate) fn is_valid_rel_path(&self, rel_path: &str) -> bool {
        if !is_safe_cache_rel_path(rel_path) {
            return false;
        }
        let mut parts = rel_path.split('/');
        let (Some(p0), Some(p1), Some(fname), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return false;
        };
        if p0 != &self.0[0..2] || p1 != &self.0[2..4] {
            return false;
        }
        let Some(stem) = fname.strip_suffix(".bin") else {
            return false;
        };
        if stem == self.0 || self.embedded_content_blake3(rel_path).is_some() {
            return true;
        }
        stem.strip_prefix(&self.0)
            .and_then(|rest| rest.strip_prefix('-'))
            .is_some_and(|ulid_part| {
                ulid_part.len() == 26
                    && ulid_part
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            })
    }
}

fn is_safe_cache_rel_path(rel_path: &str) -> bool {
    let mut normals = Vec::new();
    for comp in Path::new(rel_path).components() {
        match comp {
            Component::Normal(s) => normals.push(s),
            _ => return false,
        }
    }
    normals.len() == 3
        && normals
            .last()
            .and_then(|s| s.to_str())
            .is_some_and(|name| name.ends_with(".bin"))
}

struct TempFileCleanupGuard {
    path: PathBuf,
    armed: bool,
}

impl TempFileCleanupGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempFileCleanupGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

pub(crate) struct PublishedBlob {
    rel_path: String,
    full_path: PathBuf,
}

/// Narrow L1 capability confining ephemeral hydrated-cache writes strictly inside
/// `store.hydrated_cache_dir()` under validated 64-char BLAKE3 cache keys.
pub(crate) struct HydratedCachePublisher {
    root: PathBuf,
}

impl HydratedCachePublisher {
    pub(crate) fn for_store(store: &Store) -> Self {
        Self {
            root: store.hydrated_cache_dir(),
        }
    }

    pub(crate) fn legacy_path_for(&self, key: &ValidatedCacheKey) -> PathBuf {
        self.root.join(key.legacy_rel_path())
    }

    pub(crate) async fn read_verified_bytes(
        &self,
        key: &ValidatedCacheKey,
        entry_rel_path: &str,
        expected_etag: &str,
        expected_byte_size: i64,
        pinned: bool,
        evict_on_invalid: bool,
    ) -> Result<Option<(Vec<u8>, PathBuf, String)>> {
        if !key.is_valid_rel_path(entry_rel_path) {
            return Ok(None);
        }
        let full_path = self.root.join(entry_rel_path);
        let bytes = match tokio::fs::read(&full_path).await {
            Ok(b) => b,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let size_ok =
            expected_byte_size >= 0 && i64::try_from(bytes.len()).ok() == Some(expected_byte_size);
        if size_ok {
            let content_blake3 = blake3::hash(&bytes).to_hex().to_string();
            let hash_ok = match key.embedded_content_blake3(entry_rel_path) {
                Some(expected_blake3) => content_blake3 == expected_blake3,
                // Preserve pinned legacy `<key>.bin` / `<key>-<ulid>.bin` rows offline (cannot
                // distinguish SHA-256 vs BLAKE3 64-hex provider ETags); unpinned legacy 64-hex
                // mismatches self-heal by refetching and publishing with an embedded BLAKE3.
                None if pinned => true,
                None => {
                    let trimmed = expected_etag.trim();
                    trimmed.len() != 64
                        || !trimmed.bytes().all(|b| b.is_ascii_hexdigit())
                        || content_blake3.eq_ignore_ascii_case(trimmed)
                }
            };
            if hash_ok {
                return Ok(Some((bytes, full_path, content_blake3)));
            }
        }
        if evict_on_invalid {
            let _ = fs::remove_file(&full_path);
        }
        Ok(None)
    }

    pub(crate) async fn publish_bytes(
        &self,
        key: &ValidatedCacheKey,
        bytes: &[u8],
        content_blake3: &str,
    ) -> Result<PublishedBlob> {
        let rel_path = key.new_generation_rel_path(content_blake3);
        let full_path = self.root.join(&rel_path);
        fs::create_dir_all(full_path.parent().expect("hydrated cache parent"))?;
        let full_for_write = full_path.clone();
        let payload = bytes.to_vec();
        // Blocking task creates the temp file exclusively (O_CREAT|O_EXCL), arms TempFileCleanupGuard
        // strictly after exclusive creation succeeds, writes + closes the file, and returns the guard.
        // If cancelled mid-write, Tokio drops the guard strictly after the blocking task finishes.
        let mut cleanup =
            tokio::task::spawn_blocking(move || -> Result<TempFileCleanupGuard> {
                let mut opts = OpenOptions::new();
                opts.write(true).create_new(true);
                let (tmp, mut file) = (0..4)
                    .find_map(|_| {
                        let cand =
                            full_for_write.with_extension(format!("tmp-{}", ulid::Ulid::new()));
                        match opts.open(&cand) {
                            Ok(f) => Some(Ok((cand, f))),
                            Err(e) if e.kind() == ErrorKind::AlreadyExists => None,
                            Err(e) => Some(Err(e)),
                        }
                    })
                    .transpose()?
                    .ok_or_else(|| anyhow::anyhow!("exhausted temp filename attempts"))?;
                let guard = TempFileCleanupGuard::new(tmp);
                let write_res = file.write_all(&payload);
                drop(file);
                write_res?;
                Ok(guard)
            })
            .await??;
        fs::rename(&cleanup.path, &full_path)?;
        cleanup.disarm();
        Ok(PublishedBlob {
            rel_path,
            full_path,
        })
    }

    pub(crate) fn rollback_unpublished(
        &self,
        store: &Store,
        key: &ValidatedCacheKey,
        published: &PublishedBlob,
    ) {
        let committed_this_gen = matches!(
            store.get_hydrated_cache_entry(key.as_str()),
            Ok(Some(ref entry)) if entry.rel_path == published.rel_path
        );
        if committed_this_gen {
            return;
        }
        let _ = fs::remove_file(&published.full_path);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CacheStatusReport {
    pub cache_dir: String,
    pub max_cache_bytes: u64,
    pub used_bytes: i64,
    pub pinned_bytes: i64,
    pub entry_count: usize,
    pub pinned_count: usize,
    pub entries: Vec<HydratedCacheEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachePruneReport {
    pub evicted_entries: usize,
    pub freed_bytes: i64,
    #[serde(default)]
    pub logical_evicted_bytes: i64,
    #[serde(default)]
    pub unlink_failures: usize,
    pub remaining_bytes: i64,
    pub remaining_entries: usize,
}

#[derive(Debug, Clone)]
pub struct HydratedFetchResult {
    pub bytes: Vec<u8>,
    pub cache_hit: bool,
    pub cached_path: Option<PathBuf>,
    pub content_blake3: String,
}

#[derive(Debug, Clone, Copy)]
pub struct HydrateFetchMeta<'a> {
    pub asset_id: &'a str,
    pub source_url: &'a str,
    pub bucket: &'a str,
    pub object_key: &'a str,
    pub etag: &'a str,
}

type FlightKey = (PathBuf, String);

fn global_in_flight() -> &'static Mutex<HashMap<FlightKey, watch::Receiver<bool>>> {
    static MAP: OnceLock<Mutex<HashMap<FlightKey, watch::Receiver<bool>>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn canonical_flight_root(root: &Path) -> PathBuf {
    let mut missing_tail = Vec::new();
    let mut cur = Some(root);
    while let Some(path) = cur {
        if let Ok(canon) = fs::canonicalize(path) {
            let mut resolved = canon;
            for part in missing_tail.into_iter().rev() {
                resolved.push(part);
            }
            return resolved;
        }
        if let Some(name) = path.file_name() {
            missing_tail.push(name.to_os_string());
        }
        cur = path.parent();
    }
    root.to_path_buf()
}

/// Bounded L3 disk LRU cache manager with process-wide Singleflight deduplication
/// keyed by `(canonical_cache_root, cache_key)` across all manager instances.
pub struct HydratedCacheManager {
    _private: (),
}

struct InFlightGuard {
    key: FlightKey,
    done_tx: watch::Sender<bool>,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        global_in_flight()
            .lock()
            .expect("in_flight mutex poisoned")
            .remove(&self.key);
        let _ = self.done_tx.send(true);
    }
}

struct StaleRepairGuard<'a> {
    store: &'a Store,
    cache_key: String,
    expected_rel_path: String,
    armed: bool,
}

impl<'a> StaleRepairGuard<'a> {
    fn new(store: &'a Store, cache_key: String, expected_rel_path: String) -> Self {
        Self {
            store,
            cache_key,
            expected_rel_path,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for StaleRepairGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let _ = self
                .store
                .cleanup_stale_hydrated_cache_entry(&self.cache_key, &self.expected_rel_path);
        }
    }
}

struct EvictionSummary {
    evicted_entries: usize,
    freed_bytes: i64,
    logical_evicted_bytes: i64,
    unlink_failures: usize,
    evicted_rel_paths: Vec<String>,
}

fn unlink_evicted_file(cache_dir: &Path, rel_path: &str) -> (i64, usize) {
    if rel_path.is_empty() {
        return (0, 0);
    }
    if !is_safe_cache_rel_path(rel_path) {
        return (0, 1);
    }
    let full = cache_dir.join(rel_path);
    let meta = match fs::symlink_metadata(&full) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return (0, 0),
        Err(_) => return (0, 1),
    };
    if !meta.file_type().is_file() {
        return (0, 1);
    }
    let file_bytes = i64::try_from(meta.len()).unwrap_or(i64::MAX);
    match fs::remove_file(&full) {
        Ok(()) => (file_bytes, 0),
        Err(e) if e.kind() == ErrorKind::NotFound => (0, 0),
        Err(_) => (0, 1),
    }
}

struct PublishCommitCtx<'a> {
    store: &'a Store,
    publisher: &'a HydratedCachePublisher,
    validated_key: &'a ValidatedCacheKey,
    meta: HydrateFetchMeta<'a>,
    published: &'a PublishedBlob,
    byte_len: usize,
    max_cache_bytes: u64,
}

impl Default for HydratedCacheManager {
    fn default() -> Self {
        Self::new()
    }
}

impl HydratedCacheManager {
    pub fn new() -> Self {
        Self { _private: () }
    }

    pub fn compute_cache_key(bucket: &str, object_key: &str, etag: &str) -> String {
        ValidatedCacheKey::from_parts(bucket, object_key, etag).0
    }

    pub fn cache_path_for_key(store: &Store, cache_key: &str) -> Result<PathBuf> {
        let validated = ValidatedCacheKey::parse(cache_key)?;
        let publisher = HydratedCachePublisher::for_store(store);
        if let Some(entry) = store.get_hydrated_cache_entry(validated.as_str())? {
            if validated.is_valid_rel_path(&entry.rel_path) {
                return Ok(publisher.root.join(entry.rel_path));
            }
        }
        Ok(publisher.legacy_path_for(&validated))
    }

    /// Return cached object bytes from `~/.chaosfold/cache/hydrated/` or fetch once via
    /// Singleflight, write atomically to disk, index in SQLite, and enforce `max_cache_bytes`.
    /// Returns `(bytes, cache_hit)`.
    pub async fn get_or_fetch<'a, F, Fut>(
        &self,
        store: &Store,
        meta: HydrateFetchMeta<'_>,
        max_cache_bytes: u64,
        fetch: F,
    ) -> Result<(Vec<u8>, bool)>
    where
        F: FnMut() -> Fut + Send,
        Fut: Future<Output = Result<Vec<u8>>> + Send + 'a,
    {
        let res = self
            .get_or_fetch_with_path(store, meta, max_cache_bytes, fetch)
            .await?;
        Ok((res.bytes, res.cache_hit))
    }

    /// Same as [`Self::get_or_fetch`], additionally returning the verified resident disk path
    /// (when cached and not immediately evicted) and the verified BLAKE3 content digest.
    pub async fn get_or_fetch_with_path<'a, F, Fut>(
        &self,
        store: &Store,
        meta: HydrateFetchMeta<'_>,
        max_cache_bytes: u64,
        mut fetch: F,
    ) -> Result<HydratedFetchResult>
    where
        F: FnMut() -> Fut + Send,
        Fut: Future<Output = Result<Vec<u8>>> + Send + 'a,
    {
        let mut runner = move || -> Pin<Box<dyn Future<Output = Result<Vec<u8>>> + Send + 'a>> {
            Box::pin(fetch())
        };
        self.get_or_fetch_boxed(store, meta, max_cache_bytes, &mut runner)
            .await
    }

    async fn try_read_verified_hit(
        store: &Store,
        publisher: &HydratedCachePublisher,
        validated_key: &ValidatedCacheKey,
        evict_on_invalid: bool,
    ) -> Result<(Option<(Vec<u8>, PathBuf, String)>, Option<String>)> {
        let cache_key = validated_key.as_str();
        let Some(entry) = store.get_hydrated_cache_entry(cache_key)? else {
            return Ok((None, None));
        };
        if let Some((bytes, full_path, content_blake3)) = publisher
            .read_verified_bytes(
                validated_key,
                &entry.rel_path,
                &entry.etag,
                entry.byte_size,
                entry.pinned,
                evict_on_invalid,
            )
            .await?
        {
            let _ = store.touch_hydrated_cache_entry(cache_key, &now_utc_rfc3339());
            return Ok((Some((bytes, full_path, content_blake3)), None));
        }
        Ok((None, Some(entry.rel_path)))
    }

    fn arm_stale_repair_guard<'a>(
        store: &'a Store,
        cache_key: &str,
        stale_rel: Option<String>,
    ) -> Option<StaleRepairGuard<'a>> {
        let rel = stale_rel?;
        let expected_rel = if !rel.is_empty()
            && !matches!(
                store.mark_hydrated_cache_entry_non_resident(cache_key, &rel),
                Ok(true)
            ) {
            rel
        } else {
            String::new()
        };
        Some(StaleRepairGuard::new(
            store,
            cache_key.to_string(),
            expected_rel,
        ))
    }

    fn acquire_singleflight(
        flight_key: &FlightKey,
    ) -> std::result::Result<InFlightGuard, watch::Receiver<bool>> {
        let mut guard = global_in_flight().lock().expect("in_flight mutex poisoned");
        if let Some(existing) = guard.get(flight_key) {
            Err(existing.clone())
        } else {
            let (tx, rx) = watch::channel(false);
            guard.insert(flight_key.clone(), rx);
            Ok(InFlightGuard {
                key: flight_key.clone(),
                done_tx: tx,
            })
        }
    }

    fn commit_published_entry(
        &self,
        ctx: &PublishCommitCtx<'_>,
        stale_guard: &mut Option<StaleRepairGuard<'_>>,
    ) -> Result<Option<PathBuf>> {
        let now = now_utc_rfc3339();
        let entry = HydratedCacheEntry {
            cache_key: ctx.validated_key.as_str().to_string(),
            asset_id: ctx.meta.asset_id.to_string(),
            source_url: ctx.meta.source_url.to_string(),
            bucket: ctx.meta.bucket.to_string(),
            object_key: ctx.meta.object_key.to_string(),
            etag: ctx.meta.etag.to_string(),
            rel_path: ctx.published.rel_path.clone(),
            byte_size: ctx.byte_len as i64,
            pinned: false,
            created_at: now.clone(),
            last_accessed_at: now,
        };
        let old_rel_path = match ctx
            .store
            .upsert_hydrated_cache_entry_returning_old_rel_path(&entry)
        {
            Ok(old) => old,
            Err(err) => {
                ctx.publisher
                    .rollback_unpublished(ctx.store, ctx.validated_key, ctx.published);
                return Err(err);
            }
        };
        if let Some(guard) = stale_guard.as_mut() {
            guard.disarm();
        }
        if let Some(old) = old_rel_path {
            if ctx.validated_key.is_valid_rel_path(&old) {
                let _ = fs::remove_file(ctx.publisher.root.join(old));
            }
        }
        let evicted = self.evict_and_unlink(ctx.store, ctx.max_cache_bytes, false)?;
        let evicted_ours = evicted
            .evicted_rel_paths
            .iter()
            .any(|p| p == &ctx.published.rel_path);
        Ok((!evicted_ours).then(|| ctx.published.full_path.clone()))
    }

    async fn get_or_fetch_boxed<'a>(
        &self,
        store: &Store,
        meta: HydrateFetchMeta<'_>,
        max_cache_bytes: u64,
        fetch: &mut (dyn FnMut() -> Pin<Box<dyn Future<Output = Result<Vec<u8>>> + Send + 'a>>
                     + Send),
    ) -> Result<HydratedFetchResult> {
        if meta.etag.trim().is_empty() {
            let bytes = fetch().await?;
            let content_blake3 = blake3::hash(&bytes).to_hex().to_string();
            return Ok(HydratedFetchResult {
                bytes,
                cache_hit: false,
                cached_path: None,
                content_blake3,
            });
        }
        let validated_key = ValidatedCacheKey::from_parts(meta.bucket, meta.object_key, meta.etag);
        let cache_key = validated_key.as_str().to_string();
        let publisher = HydratedCachePublisher::for_store(store);
        let flight_key: FlightKey = (canonical_flight_root(&publisher.root), cache_key.clone());
        loop {
            let (fast_hit, _) =
                Self::try_read_verified_hit(store, &publisher, &validated_key, false).await?;
            if let Some((bytes, path, content_blake3)) = fast_hit {
                return Ok(HydratedFetchResult {
                    content_blake3,
                    bytes,
                    cache_hit: true,
                    cached_path: Some(path),
                });
            }
            let _release = match Self::acquire_singleflight(&flight_key) {
                Ok(guard) => guard,
                Err(mut existing_rx) => {
                    let _ = existing_rx.wait_for(|&done| done).await;
                    continue;
                }
            };
            let (locked_hit, stale_rel) =
                Self::try_read_verified_hit(store, &publisher, &validated_key, true).await?;
            if let Some((bytes, path, content_blake3)) = locked_hit {
                return Ok(HydratedFetchResult {
                    content_blake3,
                    bytes,
                    cache_hit: true,
                    cached_path: Some(path),
                });
            }
            let mut stale_guard = Self::arm_stale_repair_guard(store, &cache_key, stale_rel);
            let bytes = fetch().await?;
            let content_blake3 = blake3::hash(&bytes).to_hex().to_string();
            let published = publisher
                .publish_bytes(&validated_key, &bytes, &content_blake3)
                .await?;
            let commit_ctx = PublishCommitCtx {
                store,
                publisher: &publisher,
                validated_key: &validated_key,
                meta,
                published: &published,
                byte_len: bytes.len(),
                max_cache_bytes,
            };
            let cached_path = self.commit_published_entry(&commit_ctx, &mut stale_guard)?;
            break Ok(HydratedFetchResult {
                bytes,
                cache_hit: false,
                cached_path,
                content_blake3,
            });
        }
    }

    pub fn status(&self, store: &Store, max_cache_bytes: u64) -> Result<CacheStatusReport> {
        let entries = store.list_hydrated_cache_entries()?;
        let used_bytes: i64 = entries.iter().map(|e| e.byte_size).sum();
        let pinned_bytes: i64 = entries.iter().filter(|e| e.pinned).map(|e| e.byte_size).sum();
        let pinned_count = entries.iter().filter(|e| e.pinned).count();
        Ok(CacheStatusReport {
            cache_dir: store.hydrated_cache_dir().to_string_lossy().to_string(),
            max_cache_bytes,
            used_bytes,
            pinned_bytes,
            entry_count: entries.len(),
            pinned_count,
            entries,
        })
    }

    pub fn set_pin(&self, store: &Store, key_or_asset: &str, pinned: bool) -> Result<usize> {
        store.set_hydrated_cache_pin(key_or_asset, pinned)
    }

    pub fn prune(
        &self,
        store: &Store,
        max_cache_bytes: u64,
        force_unpinned: bool,
    ) -> Result<CachePruneReport> {
        let evicted = self.evict_and_unlink(store, max_cache_bytes, force_unpinned)?;
        let st = self.status(store, max_cache_bytes)?;
        Ok(CachePruneReport {
            evicted_entries: evicted.evicted_entries,
            freed_bytes: evicted.freed_bytes,
            logical_evicted_bytes: evicted.logical_evicted_bytes,
            unlink_failures: evicted.unlink_failures,
            remaining_bytes: st.used_bytes,
            remaining_entries: st.entry_count,
        })
    }

    fn evict_and_unlink(
        &self,
        store: &Store,
        max_cache_bytes: u64,
        force_unpinned: bool,
    ) -> Result<EvictionSummary> {
        let mut evicted = store.reconcile_blank_etag_cache_entries()?;
        evicted.extend(store.evict_unpinned_cache_entries(max_cache_bytes, force_unpinned)?);
        let cache_dir = store.hydrated_cache_dir();
        let evicted_entries = evicted.len();
        let mut freed_bytes = 0i64;
        let mut logical_evicted_bytes = 0i64;
        let mut unlink_failures = 0usize;
        let mut evicted_rel_paths = Vec::with_capacity(evicted_entries);
        for (rel_path, size) in evicted {
            logical_evicted_bytes += size;
            if !rel_path.is_empty() {
                let (freed, failed) = unlink_evicted_file(&cache_dir, &rel_path);
                freed_bytes += freed;
                unlink_failures += failed;
                evicted_rel_paths.push(rel_path);
            }
        }
        Ok(EvictionSummary {
            evicted_entries,
            freed_bytes,
            logical_evicted_bytes,
            unlink_failures,
            evicted_rel_paths,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::anyhow;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tempfile::tempdir;
    use tokio::time::{sleep, Duration};

    #[tokio::test]
    async fn hydrated_cache_hit_miss_singleflight_pin_evict_and_self_heal() {
        let dir = tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path()).unwrap());
        let cache = Arc::new(HydratedCacheManager::default());
        let calls = Arc::new(AtomicUsize::new(0));

        // 1. Concurrent Singleflight: two callers request the exact same remote object; fetch runs ONCE!
        async fn fetch_once(calls: Arc<AtomicUsize>) -> Result<Vec<u8>> {
            calls.fetch_add(1, Ordering::SeqCst);
            sleep(Duration::from_millis(40)).await;
            Ok(b"alpha,beta\n1,2\n".to_vec())
        }
        let spawn_fetch = |c: Arc<HydratedCacheManager>, s: Arc<Store>, f: Arc<AtomicUsize>| {
            tokio::spawn(async move {
                c.get_or_fetch(
                    &s,
                    HydrateFetchMeta {
                        asset_id: "ast_1",
                        source_url: "s3://analytics/a.csv",
                        bucket: "metrics",
                        object_key: "a.csv",
                        etag: "e1",
                    },
                    1024,
                    || fetch_once(f.clone()),
                )
                .await
            })
        };
        let t1 = spawn_fetch(cache.clone(), store.clone(), calls.clone());
        sleep(Duration::from_millis(10)).await;
        let t2 = spawn_fetch(cache.clone(), store.clone(), calls.clone());

        let (r1, hit1) = t1.await.unwrap().unwrap();
        let (r2, hit2) = t2.await.unwrap().unwrap();
        assert_eq!(r1, b"alpha,beta\n1,2\n");
        assert_eq!(r2, b"alpha,beta\n1,2\n");
        assert!(!hit1);
        assert!(hit2);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // 2. Pin ast_1, insert second object that exceeds 20-byte budget -> pinned ast_1 survives!
        assert_eq!(cache.set_pin(&store, "ast_1", true).unwrap(), 1);
        let (b2, hit_b2) = cache
            .get_or_fetch(
                &store,
                HydrateFetchMeta {
                    asset_id: "ast_2",
                    source_url: "s3://analytics/b.csv",
                    bucket: "metrics",
                    object_key: "b.csv",
                    etag: "e2",
                },
                20,
                || async { Ok(vec![b'x'; 12]) },
            )
            .await
            .unwrap();
        assert_eq!(b2.len(), 12);
        assert!(!hit_b2);
        // Budget 20 was exceeded (15 + 12 = 27), so unpinned b.csv got evicted while pinned a.csv stayed!
        let st = cache.status(&store, 20).unwrap();
        assert_eq!(st.entry_count, 1);
        assert_eq!(st.pinned_count, 1);
        assert_eq!(st.pinned_bytes, 15);

        // 3. Self-healing when cached file on disk disappears
        let rel = st.entries[0].rel_path.clone();
        fs::remove_file(store.hydrated_cache_dir().join(&rel)).unwrap();
        let (healed, healed_hit) = cache
            .get_or_fetch(
                &store,
                HydrateFetchMeta {
                    asset_id: "ast_1",
                    source_url: "s3://analytics/a.csv",
                    bucket: "metrics",
                    object_key: "a.csv",
                    etag: "e1",
                },
                1024,
                || async { Ok(b"healed_payload".to_vec()) },
            )
            .await
            .unwrap();
        assert_eq!(healed, b"healed_payload");
        assert!(!healed_hit);
        // Wave B: pin intent MUST survive self-healing!
        let st_after_heal = cache.status(&store, 1024).unwrap();
        assert_eq!(st_after_heal.pinned_count, 1);
        assert!(st_after_heal.entries[0].pinned);

        // 4. Prune unpinned frees entry
        let (c_bytes, _) = cache
            .get_or_fetch(
                &store,
                HydrateFetchMeta {
                    asset_id: "ast_3",
                    source_url: "s3://analytics/c.csv",
                    bucket: "metrics",
                    object_key: "c.csv",
                    etag: "e3",
                },
                1024,
                || async { Ok(b"temp_data".to_vec()) },
            )
            .await
            .unwrap();
        assert_eq!(c_bytes, b"temp_data");
        let pruned = cache.prune(&store, 1024, true).unwrap();
        assert_eq!(pruned.evicted_entries, 1);
        assert_eq!(pruned.freed_bytes, 9);
        assert_eq!(pruned.logical_evicted_bytes, 9);
        assert_eq!(pruned.unlink_failures, 0);
        assert_eq!(pruned.remaining_entries, 1);

        // 5. Fetch error releases Singleflight lock cleanly without deadlock
        let err = cache
            .get_or_fetch(
                &store,
                HydrateFetchMeta {
                    asset_id: "ast_err",
                    source_url: "s3://analytics/err.csv",
                    bucket: "metrics",
                    object_key: "err.csv",
                    etag: "e_err",
                },
                1024,
                || async { Err(anyhow!("upstream 503")) },
            )
            .await;
        assert!(err.is_err());
        let err_ck = HydratedCacheManager::compute_cache_key("metrics", "err.csv", "e_err");
        let err_flight_key = (canonical_flight_root(&store.hydrated_cache_dir()), err_ck);
        assert!(!global_in_flight().lock().unwrap().contains_key(&err_flight_key));

        // 6. BLAKE3 verification on cache hit: corrupted cached file is evicted and re-fetched
        let verified_payload = b"intact_blake3_verified_payload_782".to_vec();
        let verified_etag = blake3::hash(&verified_payload).to_hex().to_string();
        let b3_calls = Arc::new(AtomicUsize::new(0));
        let fetch_verified = || {
            let p = verified_payload.clone();
            let c = b3_calls.clone();
            async move {
                c.fetch_add(1, Ordering::SeqCst);
                Ok(p)
            }
        };
        let (v1, v1_hit) = cache
            .get_or_fetch(
                &store,
                HydrateFetchMeta {
                    asset_id: "ast_b3",
                    source_url: "s3://analytics/v.parquet",
                    bucket: "metrics",
                    object_key: "v.parquet",
                    etag: &verified_etag,
                },
                4096,
                fetch_verified,
            )
            .await
            .unwrap();
        assert_eq!(v1, verified_payload);
        assert!(!v1_hit);
        assert_eq!(b3_calls.load(Ordering::SeqCst), 1);

        let v_ck = HydratedCacheManager::compute_cache_key("metrics", "v.parquet", &verified_etag);
        let v_path = HydratedCacheManager::cache_path_for_key(&store, &v_ck).unwrap();
        // Intact hit succeeds without re-fetch
        let (v2, v2_hit) = cache
            .get_or_fetch(
                &store,
                HydrateFetchMeta {
                    asset_id: "ast_b3",
                    source_url: "s3://analytics/v.parquet",
                    bucket: "metrics",
                    object_key: "v.parquet",
                    etag: &verified_etag,
                },
                4096,
                fetch_verified,
            )
            .await
            .unwrap();
        assert_eq!(v2, verified_payload);
        assert!(v2_hit);
        assert_eq!(b3_calls.load(Ordering::SeqCst), 1);

        // Truncate cached file on disk -> cache hit MUST detect BLAKE3 mismatch, evict, and re-fetch!
        fs::write(&v_path, &verified_payload[..10]).unwrap();
        let (v3, v3_hit) = cache
            .get_or_fetch(
                &store,
                HydrateFetchMeta {
                    asset_id: "ast_b3",
                    source_url: "s3://analytics/v.parquet",
                    bucket: "metrics",
                    object_key: "v.parquet",
                    etag: &verified_etag,
                },
                4096,
                fetch_verified,
            )
            .await
            .unwrap();
        assert_eq!(v3, verified_payload);
        assert!(!v3_hit);
        assert_eq!(b3_calls.load(Ordering::SeqCst), 2);
        let v_path_healed = HydratedCacheManager::cache_path_for_key(&store, &v_ck).unwrap();
        assert_ne!(v_path_healed, v_path, "self-heal must publish a new generation path");
        assert!(!v_path.exists(), "corrupted prior generation must be unlinked");
        assert_eq!(fs::read(&v_path_healed).unwrap(), verified_payload);

        // 7. Oversized object (byte_size > max_cache_bytes) is immediately evicted from LRU
        //    after get_or_fetch yet returns exact bytes cleanly without failing!
        let oversized_payload = b"oversized-parquet-bytes-exceeding-1-byte-budget".to_vec();
        let (ov_bytes, ov_hit) = cache
            .get_or_fetch(
                &store,
                HydrateFetchMeta {
                    asset_id: "ast_oversized",
                    source_url: "s3://analytics/huge.parquet",
                    bucket: "metrics",
                    object_key: "huge.parquet",
                    etag: "etag-huge",
                },
                1,
                || {
                    let p = oversized_payload.clone();
                    async move { Ok(p) }
                },
            )
            .await
            .unwrap();
        assert_eq!(ov_bytes, oversized_payload);
        assert!(!ov_hit);
        let ov_ck = HydratedCacheManager::compute_cache_key("metrics", "huge.parquet", "etag-huge");
        assert!(!HydratedCacheManager::cache_path_for_key(&store, &ov_ck).unwrap().exists());
    }

    #[tokio::test]
    async fn validated_cache_key_and_publisher_reject_traversal_and_clean_tmp_on_error() {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        for bad in [
            "",
            "short",
            "../etc/passwd",
            "aa/bb/cccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
            &"A".repeat(64),
            &"g".repeat(64),
        ] {
            assert!(
                ValidatedCacheKey::parse(bad).is_err(),
                "expected ValidatedCacheKey::parse to reject {bad:?}"
            );
            assert!(
                HydratedCacheManager::cache_path_for_key(&store, bad).is_err(),
                "expected cache_path_for_key to fail closed on {bad:?}"
            );
        }
        assert!(is_safe_cache_rel_path("ab/cd/file.bin"));
        assert!(!is_safe_cache_rel_path(""));
        assert!(!is_safe_cache_rel_path("views/part_0000.parquet"));
        assert!(!is_safe_cache_rel_path("../escape.bin"));
        assert!(!is_safe_cache_rel_path("/abs/escape.bin"));
        assert!(!is_safe_cache_rel_path("ab/../escape.bin"));

        // Dropping an armed TempFileCleanupGuard removes the staged temp file (async cancellation path).
        let cancel_tmp = dir.path().join("cancelled.tmp-01");
        fs::write(&cancel_tmp, b"partial").unwrap();
        {
            let _guard = TempFileCleanupGuard::new(cancel_tmp.clone());
        }
        assert!(!cancel_tmp.exists(), "TempFileCleanupGuard must remove temp file on drop");

        let key = ValidatedCacheKey::from_parts("metrics", "bad_target.parquet", "e_err");
        let publisher = HydratedCachePublisher::for_store(&store);
        let shard_parent = publisher.legacy_path_for(&key).parent().unwrap().to_path_buf();
        fs::create_dir_all(shard_parent.parent().unwrap()).unwrap();
        // Pre-occupy shard dir with a regular file so publish_bytes fails cleanly without leaking temps.
        fs::write(&shard_parent, b"blocker").unwrap();
        assert!(publisher.publish_bytes(&key, b"payload", &"a".repeat(64)).await.is_err());
        let leftovers: Vec<_> = fs::read_dir(shard_parent.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "temp file leaked after publish error: {leftovers:?}");
    }

    #[tokio::test]
    async fn hydrated_cache_concurrency_integrity_cancellation_and_rollback_safety() {
        let dir = tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path()).unwrap());

        // 1. Two independent HydratedCacheManager instances share process-wide Singleflight leadership!
        let m1 = Arc::new(HydratedCacheManager::new());
        let m2 = Arc::new(HydratedCacheManager::new());
        let shared_calls = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(tokio::sync::Notify::new());

        let m1_c = m1.clone();
        let s1 = store.clone();
        let c1 = shared_calls.clone();
        let b1 = barrier.clone();
        let t1 = tokio::spawn(async move {
            m1_c.get_or_fetch(
                &s1,
                HydrateFetchMeta {
                    asset_id: "ast_sf",
                    source_url: "s3://analytics/sf.bin",
                    bucket: "metrics",
                    object_key: "sf.bin",
                    etag: "etag-sf",
                },
                4096,
                || {
                    let c = c1.clone();
                    let b = b1.clone();
                    async move {
                        c.fetch_add(1, Ordering::SeqCst);
                        b.notify_one();
                        sleep(Duration::from_millis(35)).await;
                        Ok(b"singleflight-shared-payload".to_vec())
                    }
                },
            )
            .await
        });
        barrier.notified().await;
        let (r2, hit2) = m2
            .get_or_fetch(
                &store,
                HydrateFetchMeta {
                    asset_id: "ast_sf",
                    source_url: "s3://analytics/sf.bin",
                    bucket: "metrics",
                    object_key: "sf.bin",
                    etag: "etag-sf",
                },
                4096,
                || async {
                    shared_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(b"must-not-run".to_vec())
                },
            )
            .await
            .unwrap();
        let (r1, hit1) = t1.await.unwrap().unwrap();
        assert_eq!(r1, b"singleflight-shared-payload");
        assert_eq!(r2, b"singleflight-shared-payload");
        assert!(!hit1 && hit2);
        assert_eq!(shared_calls.load(Ordering::SeqCst), 1);

        // 2. Truncated file with opaque (non-BLAKE3) ETag MUST fail byte_size check and self-heal!
        let sf_ck = HydratedCacheManager::compute_cache_key("metrics", "sf.bin", "etag-sf");
        let sf_path = HydratedCacheManager::cache_path_for_key(&store, &sf_ck).unwrap();
        fs::write(&sf_path, b"tru").unwrap();
        let (healed_opaque, hit_opaque) = m1
            .get_or_fetch(
                &store,
                HydrateFetchMeta {
                    asset_id: "ast_sf",
                    source_url: "s3://analytics/sf.bin",
                    bucket: "metrics",
                    object_key: "sf.bin",
                    etag: "etag-sf",
                },
                4096,
                || async { Ok(b"singleflight-shared-payload".to_vec()) },
            )
            .await
            .unwrap();
        assert_eq!(healed_opaque, b"singleflight-shared-payload");
        assert!(!hit_opaque);
        let sf_path_healed = HydratedCacheManager::cache_path_for_key(&store, &sf_ck).unwrap();
        assert_ne!(sf_path_healed, sf_path);
        assert_eq!(fs::read(&sf_path_healed).unwrap(), b"singleflight-shared-payload");

        // 3. Optimistic unlocked read (evict_on_invalid=false) on corrupt file MUST NOT delete disk or SQLite entry!
        let publisher = HydratedCachePublisher::for_store(&store);
        let sf_key = ValidatedCacheKey::parse(&sf_ck).unwrap();
        fs::write(&sf_path_healed, b"bad").unwrap();
        let (fast_res, _) =
            HydratedCacheManager::try_read_verified_hit(&store, &publisher, &sf_key, false)
                .await
                .unwrap();
        assert!(fast_res.is_none());
        assert!(sf_path_healed.exists(), "unlocked fast path must never unlink file");
        assert!(
            store.get_hydrated_cache_entry(&sf_ck).unwrap().is_some(),
            "unlocked fast path must never remove SQLite row"
        );
        // Re-publishing valid content while unlocked reader yields is preserved cleanly!
        let valid_pub = publisher
            .publish_bytes(
                &sf_key,
                b"singleflight-shared-payload",
                blake3::hash(b"singleflight-shared-payload").to_hex().as_str(),
            )
            .await
            .unwrap();
        assert_eq!(fs::read(&valid_pub.full_path).unwrap(), b"singleflight-shared-payload");

        // 4. rollback_unpublished removes ONLY its own uncommitted generation and preserves newer or committed files!
        let rb_key = ValidatedCacheKey::from_parts("metrics", "rollback.bin", "etag-rb");
        let first_pub = publisher
            .publish_bytes(&rb_key, b"first-bytes", blake3::hash(b"first-bytes").to_hex().as_str())
            .await
            .unwrap();
        let second_pub = publisher
            .publish_bytes(&rb_key, b"second-winner", blake3::hash(b"second-winner").to_hex().as_str())
            .await
            .unwrap();
        assert_ne!(first_pub.rel_path, second_pub.rel_path);
        publisher.rollback_unpublished(&store, &rb_key, &first_pub);
        assert!(!first_pub.full_path.exists(), "uncommitted own generation must be unlinked");
        assert_eq!(fs::read(&second_pub.full_path).unwrap(), b"second-winner");
        // When metadata IS committed in SQLite for second_pub, rollback preserves the file on ALL platforms!
        let now = now_utc_rfc3339();
        store
            .upsert_hydrated_cache_entry(&HydratedCacheEntry {
                cache_key: rb_key.as_str().to_string(),
                asset_id: "ast_rb".to_string(),
                source_url: "s3://analytics/rollback.bin".to_string(),
                bucket: "metrics".to_string(),
                object_key: "rollback.bin".to_string(),
                etag: "etag-rb".to_string(),
                rel_path: second_pub.rel_path.clone(),
                byte_size: 13,
                pinned: false,
                created_at: now.clone(),
                last_accessed_at: now,
            })
            .unwrap();
        publisher.rollback_unpublished(&store, &rb_key, &second_pub);
        assert!(second_pub.full_path.exists(), "rollback must never unlink a committed entry");

        // 5. Real async cancellation of an actually in-flight publish_bytes leaves ZERO orphan .tmp-* files!
        let cancel_key = ValidatedCacheKey::from_parts("metrics", "cancel.bin", "etag-cancel");
        let cancel_dst = publisher.legacy_path_for(&cancel_key);
        let cancel_root = store.hydrated_cache_dir();
        let big_payload = vec![b'z'; 4 * 1024 * 1024];
        let handle = tokio::spawn(async move {
            let p = HydratedCachePublisher { root: cancel_root };
            p.publish_bytes(&cancel_key, &big_payload, &"c".repeat(64)).await
        });
        // Yield until the spawned task has actually entered `publish_bytes` (so abort exercises live cleanup).
        tokio::task::yield_now().await;
        handle.abort();
        let _ = handle.await;
        // Wait briefly for any already-started blocking write to unwind and drop its temp-file guard.
        sleep(Duration::from_millis(80)).await;
        if let Some(parent) = cancel_dst.parent() {
            if parent.exists() {
                let tmps: Vec<_> = fs::read_dir(parent)
                    .unwrap()
                    .filter_map(|e| e.ok())
                    .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
                    .collect();
                assert!(tmps.is_empty(), "aborted publish_bytes leaked temp files: {tmps:?}");
            }
        }

        // 6. Uppercase 64-char hex BLAKE3 ETag matches case-insensitively without spurious eviction.
        let up_payload = b"uppercase-blake3-etag-verification".to_vec();
        let up_etag = blake3::hash(&up_payload).to_hex().to_string().to_uppercase();
        let (_, hit_u1) = m1
            .get_or_fetch(
                &store,
                HydrateFetchMeta {
                    asset_id: "ast_up",
                    source_url: "s3://analytics/up.bin",
                    bucket: "metrics",
                    object_key: "up.bin",
                    etag: &up_etag,
                },
                4096,
                || {
                    let p = up_payload.clone();
                    async move { Ok(p) }
                },
            )
            .await
            .unwrap();
        let (u2, hit_u2) = m1
            .get_or_fetch(
                &store,
                HydrateFetchMeta {
                    asset_id: "ast_up",
                    source_url: "s3://analytics/up.bin",
                    bucket: "metrics",
                    object_key: "up.bin",
                    etag: &up_etag,
                },
                4096,
                || async { Err(anyhow!("must hit cache")) },
            )
            .await
            .unwrap();
        assert!(!hit_u1 && hit_u2);
        assert_eq!(u2, up_payload);
    }

    #[tokio::test]
    async fn wave_b_empty_etag_bypasses_cache_and_revalidates_live() {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let cache = HydratedCacheManager::new();
        let version = Arc::new(AtomicUsize::new(0));

        for raw_etag in ["", "   "] {
            let v = version.clone();
            let r1 = cache
                .get_or_fetch_with_path(
                    &store,
                    HydrateFetchMeta {
                        asset_id: "ast_no_etag",
                        source_url: "s3://analytics/live.csv",
                        bucket: "metrics",
                        object_key: "live.csv",
                        etag: raw_etag,
                    },
                    4096,
                    || {
                        let c = v.clone();
                        async move {
                            let n = c.fetch_add(1, Ordering::SeqCst) + 1;
                            Ok(format!("rev-{n}").into_bytes())
                        }
                    },
                )
                .await
                .unwrap();
            assert!(!r1.cache_hit);
            assert!(r1.cached_path.is_none());
            assert_eq!(
                r1.content_blake3,
                blake3::hash(&r1.bytes).to_hex().to_string()
            );
        }
        assert_eq!(version.load(Ordering::SeqCst), 2);
        assert_eq!(cache.status(&store, 4096).unwrap().entry_count, 0);
    }

    #[tokio::test]
    async fn wave_b_pin_preserved_across_failed_repair_concurrent_pin_toggle_and_legacy_read() {
        let dir = tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path()).unwrap());
        let cache = Arc::new(HydratedCacheManager::new());

        // 1. Legacy `<key>.bin` row is readable (backward compatibility) and heals to `<key>-<ulid>.bin`.
        let leg_key = ValidatedCacheKey::from_parts("metrics", "legacy.csv", "etag-leg");
        let leg_rel = leg_key.legacy_rel_path();
        let leg_full = store.hydrated_cache_dir().join(&leg_rel);
        fs::create_dir_all(leg_full.parent().unwrap()).unwrap();
        fs::write(&leg_full, b"legacy-ok").unwrap();
        let now = now_utc_rfc3339();
        store
            .upsert_hydrated_cache_entry(&HydratedCacheEntry {
                cache_key: leg_key.as_str().to_string(),
                asset_id: "ast_leg".into(),
                source_url: "s3://analytics/legacy.csv".into(),
                bucket: "metrics".into(),
                object_key: "legacy.csv".into(),
                etag: "etag-leg".into(),
                rel_path: leg_rel.clone(),
                byte_size: 9,
                pinned: true,
                created_at: now.clone(),
                last_accessed_at: now.clone(),
            })
            .unwrap();
        let leg_hit = cache
            .get_or_fetch_with_path(
                &store,
                HydrateFetchMeta {
                    asset_id: "ast_leg",
                    source_url: "s3://analytics/legacy.csv",
                    bucket: "metrics",
                    object_key: "legacy.csv",
                    etag: "etag-leg",
                },
                4096,
                || async { Err(anyhow!("must hit legacy file")) },
            )
            .await
            .unwrap();
        assert!(leg_hit.cache_hit);
        assert_eq!(leg_hit.bytes, b"legacy-ok");

        // 2. Delete pinned file on disk -> FAILING repair keeps pinned=true in non-resident state (byte_size=0)!
        fs::remove_file(&leg_full).unwrap();
        assert!(cache
            .get_or_fetch(
                &store,
                HydrateFetchMeta {
                    asset_id: "ast_leg",
                    source_url: "s3://analytics/legacy.csv",
                    bucket: "metrics",
                    object_key: "legacy.csv",
                    etag: "etag-leg",
                },
                4096,
                || async { Err(anyhow!("transient S3 503")) },
            )
            .await
            .is_err());
        let non_res = store.get_hydrated_cache_entry(leg_key.as_str()).unwrap().unwrap();
        assert!(non_res.pinned, "pinned intent must survive failed repair");
        assert!(non_res.rel_path.is_empty(), "non-resident pinned row must clear rel_path");
        assert_eq!(non_res.byte_size, 0, "non-resident pinned row must report 0 bytes");
        assert_eq!(cache.status(&store, 4096).unwrap().used_bytes, 0);

        // Subsequent successful repair restores resident bytes AND preserves pinned=true!
        let healed = cache
            .get_or_fetch_with_path(
                &store,
                HydrateFetchMeta {
                    asset_id: "ast_leg",
                    source_url: "s3://analytics/legacy.csv",
                    bucket: "metrics",
                    object_key: "legacy.csv",
                    etag: "etag-leg",
                },
                4096,
                || async { Ok(b"legacy-repaired".to_vec()) },
            )
            .await
            .unwrap();
        assert!(!healed.cache_hit);
        assert!(healed.cached_path.as_ref().unwrap().exists());
        let after = store.get_hydrated_cache_entry(leg_key.as_str()).unwrap().unwrap();
        assert!(after.pinned);
        assert_ne!(after.rel_path, leg_rel);
        assert_eq!(after.byte_size, 15);

        // 3. Concurrent set_pin(false) during a failing repair removes the row cleanly!
        let healed_path = store.hydrated_cache_dir().join(&after.rel_path);
        fs::remove_file(&healed_path).unwrap();
        let store_for_unpin = store.clone();
        let unpin_key = leg_key.as_str().to_string();
        assert!(cache
            .get_or_fetch(
                &store,
                HydrateFetchMeta {
                    asset_id: "ast_leg",
                    source_url: "s3://analytics/legacy.csv",
                    bucket: "metrics",
                    object_key: "legacy.csv",
                    etag: "etag-leg",
                },
                4096,
                || {
                    let s = store_for_unpin.clone();
                    let k = unpin_key.clone();
                    async move {
                        assert_eq!(s.set_hydrated_cache_pin(&k, false).unwrap(), 1);
                        Err(anyhow!("failed after concurrent unpin"))
                    }
                },
            )
            .await
            .is_err());
        assert!(
            store.get_hydrated_cache_entry(leg_key.as_str()).unwrap().is_none(),
            "concurrently unpinned stale entry must be deleted on repair failure"
        );
    }

    #[tokio::test]
    async fn wave_b_honest_prune_accounting_and_generation_isolation() {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let cache = HydratedCacheManager::new();
        let now = now_utc_rfc3339();

        // 1. Real resident file (10 bytes)
        let r_real = cache
            .get_or_fetch_with_path(
                &store,
                HydrateFetchMeta {
                    asset_id: "ast_p1",
                    source_url: "s3://b/p1",
                    bucket: "b",
                    object_key: "p1",
                    etag: "e1",
                },
                4096,
                || async { Ok(vec![b'a'; 10]) },
            )
            .await
            .unwrap();
        let real_path = r_real.cached_path.unwrap();
        assert!(real_path.exists());

        // 2. Missing file on disk (logical 20 bytes, physical 0 bytes, 0 unlink failures)
        let k_miss = ValidatedCacheKey::from_parts("b", "p2", "e2");
        store
            .upsert_hydrated_cache_entry(&HydratedCacheEntry {
                cache_key: k_miss.as_str().into(),
                asset_id: "ast_p2".into(),
                source_url: "s3://b/p2".into(),
                bucket: "b".into(),
                object_key: "p2".into(),
                etag: "e2".into(),
                rel_path: k_miss.new_generation_rel_path(&"2".repeat(64)),
                byte_size: 20,
                pinned: false,
                created_at: now.clone(),
                last_accessed_at: now.clone(),
            })
            .unwrap();

        // 3. Unsafe traversal rel_path (logical 30 bytes, physical 0 bytes, 1 unlink failure)
        let k_bad = ValidatedCacheKey::from_parts("b", "p3", "e3");
        store
            .upsert_hydrated_cache_entry(&HydratedCacheEntry {
                cache_key: k_bad.as_str().into(),
                asset_id: "ast_p3".into(),
                source_url: "s3://b/p3".into(),
                bucket: "b".into(),
                object_key: "p3".into(),
                etag: "e3".into(),
                rel_path: "../escape.bin".into(),
                byte_size: 30,
                pinned: false,
                created_at: now.clone(),
                last_accessed_at: now.clone(),
            })
            .unwrap();

        // 4. Directory occupying rel_path (non-regular file: logical 40 bytes, physical 0, 1 unlink failure)
        let k_dir = ValidatedCacheKey::from_parts("b", "p4", "e4");
        let dir_rel = k_dir.new_generation_rel_path(&"4".repeat(64));
        fs::create_dir_all(store.hydrated_cache_dir().join(&dir_rel)).unwrap();
        store
            .upsert_hydrated_cache_entry(&HydratedCacheEntry {
                cache_key: k_dir.as_str().into(),
                asset_id: "ast_p4".into(),
                source_url: "s3://b/p4".into(),
                bucket: "b".into(),
                object_key: "p4".into(),
                etag: "e4".into(),
                rel_path: dir_rel,
                byte_size: 40,
                pinned: false,
                created_at: now.clone(),
                last_accessed_at: now,
            })
            .unwrap();

        let rep = cache.prune(&store, 4096, true).unwrap();
        assert_eq!(rep.evicted_entries, 4);
        assert_eq!(rep.freed_bytes, 10, "freed_bytes must count ONLY actually unlinked regular files");
        assert_eq!(rep.logical_evicted_bytes, 100);
        assert_eq!(rep.unlink_failures, 2);
        assert!(!real_path.exists());
    }

    #[tokio::test]
    async fn warm_cache_upgrade_v30_reconciles_blank_etag_pins_preserves_legacy_paths_and_matches_cold_digest() {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let now = now_utc_rfc3339();
        // Seed one control-plane memory so doctor_verify computes a non-trivial canonical digest.
        store
            .commit_ops(
                kernel_core::ops::ActorRef::default(),
                Some("personal"),
                vec![kernel_core::ops::OpPayload::MemoryUpsert {
                    id: "mem_v30_warm_1".into(),
                    key: "personal.v30-warm".into(),
                    name: "v30-warm".into(),
                    title: "V30 Warm Upgrade".into(),
                    layer: "principle".into(),
                    status: "active".into(),
                    is_init: true,
                    freshness_profile: "conceptual".into(),
                    description: "Warm cache upgrade baseline".into(),
                    body: "Must preserve legacy pins and match cold rebuild digest.".into(),
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: String::new(),
                    stage: String::new(),
                    actionability: String::new(),
                    recurrence_count: 1,
                    last_updated_at: now.clone(),
                    last_confirmed_at: Some(now.clone()),
                    verification_status: "verified".into(),
                    provenance: serde_json::json!({}),
                    base_op_id: String::new(),
                    causality: None,
                }],
            )
            .unwrap();
        let baseline_digest = store.doctor_verify().unwrap();
        assert!(baseline_digest.ok);

        // Seed 3 legacy v30 hydrated_cache_entries:
        // (1) legacy `<key>.bin` pinned valid non-empty ETag row (must stay resident & hit!)
        let k_valid = ValidatedCacheKey::from_parts("b", "legacy.parquet", "etag-v30");
        let valid_rel = k_valid.legacy_rel_path();
        let valid_path = store.hydrated_cache_dir().join(&valid_rel);
        fs::create_dir_all(valid_path.parent().unwrap()).unwrap();
        fs::write(&valid_path, b"LEGACY_V30_BYTES").unwrap();
        store
            .upsert_hydrated_cache_entry(&HydratedCacheEntry {
                cache_key: k_valid.as_str().into(),
                asset_id: "ast_v30_valid".into(),
                source_url: "s3://b/legacy.parquet".into(),
                bucket: "b".into(),
                object_key: "legacy.parquet".into(),
                etag: "etag-v30".into(),
                rel_path: valid_rel,
                byte_size: 16,
                pinned: true,
                created_at: now.clone(),
                last_accessed_at: now.clone(),
            })
            .unwrap();

        // (2) legacy pinned blank-ETag row (100 MiB) -> upgrade MUST reconcile to rel_path='', byte_size=0, pinned=1
        let k_blank_pin = ValidatedCacheKey::from_parts("b", "blank-pin.csv", "");
        let blank_pin_rel = k_blank_pin.legacy_rel_path();
        let blank_pin_path = store.hydrated_cache_dir().join(&blank_pin_rel);
        fs::create_dir_all(blank_pin_path.parent().unwrap()).unwrap();
        fs::write(&blank_pin_path, b"OBSOLETE_BLANK_PIN").unwrap();
        store
            .upsert_hydrated_cache_entry(&HydratedCacheEntry {
                cache_key: k_blank_pin.as_str().into(),
                asset_id: "ast_v30_blank_pin".into(),
                source_url: "s3://b/blank-pin.csv".into(),
                bucket: "b".into(),
                object_key: "blank-pin.csv".into(),
                etag: String::new(),
                rel_path: blank_pin_rel,
                byte_size: 100 * 1024 * 1024,
                pinned: true,
                created_at: now.clone(),
                last_accessed_at: now.clone(),
            })
            .unwrap();

        // (3) legacy unpinned blank-ETag row -> upgrade MUST delete completely
        let k_blank_unpin = ValidatedCacheKey::from_parts("b", "blank-unpin.csv", "");
        store
            .upsert_hydrated_cache_entry(&HydratedCacheEntry {
                cache_key: k_blank_unpin.as_str().into(),
                asset_id: "ast_v30_blank_unpin".into(),
                source_url: "s3://b/blank-unpin.csv".into(),
                bucket: "b".into(),
                object_key: "blank-unpin.csv".into(),
                etag: "   ".into(),
                rel_path: k_blank_unpin.legacy_rel_path(),
                byte_size: 4096,
                pinned: false,
                created_at: now.clone(),
                last_accessed_at: now,
            })
            .unwrap();
        drop(store);

        // Downgrade physical cache/index.db schema_version to v30 (last published v0.2.0 baseline)
        let db_path = dir.path().join("cache").join("index.db");
        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute(
                "UPDATE meta_state SET value = '30' WHERE key = 'schema_version'",
                [],
            )
            .unwrap();
            let ver: String = conn
                .query_row("SELECT value FROM meta_state WHERE key = 'schema_version'", [], |r| r.get(0))
                .unwrap();
            assert_eq!(ver, "30", "physical DB must be at v30 before warm upgrade open");
        }

        // Warm upgrade open (v30 -> current v31)
        let upgraded = Store::open(dir.path()).unwrap();
        let upgraded_doc = upgraded.doctor_verify().unwrap();
        assert!(upgraded_doc.ok, "doctor_verify failed after v30 warm upgrade: {upgraded_doc:?}");
        assert!(upgraded_doc.count_mismatches.is_empty());
        assert!(upgraded_doc.content_mismatches.is_empty());
        assert_eq!(upgraded_doc.live_counts, baseline_digest.live_counts);
        assert_eq!(upgraded_doc.rebuilt_counts, upgraded_doc.live_counts);

        let cache = HydratedCacheManager::new();
        // Legacy valid pinned `<key>.bin` row is still resident & hits cache without re-fetch!
        let hit = cache
            .get_or_fetch_with_path(
                &upgraded,
                HydrateFetchMeta {
                    asset_id: "ast_v30_valid",
                    source_url: "s3://b/legacy.parquet",
                    bucket: "b",
                    object_key: "legacy.parquet",
                    etag: "etag-v30",
                },
                1024 * 1024,
                || async { anyhow::bail!("must not refetch valid legacy v30 pin") },
            )
            .await
            .unwrap();
        assert!(hit.cache_hit);
        assert_eq!(hit.bytes, b"LEGACY_V30_BYTES");

        // Legacy unpinned blank-ETag row is gone; pinned blank-ETag row is preserved at byte_size=0!
        assert!(upgraded.get_hydrated_cache_entry(k_blank_unpin.as_str()).unwrap().is_none());
        let blank_pin_row = upgraded
            .get_hydrated_cache_entry(k_blank_pin.as_str())
            .unwrap()
            .expect("pinned blank-ETag intent preserved");
        assert!(blank_pin_row.pinned);
        assert_eq!(blank_pin_row.rel_path, "");
        assert_eq!(blank_pin_row.byte_size, 0);
        let st = cache.status(&upgraded, 1024 * 1024).unwrap();
        assert_eq!(st.used_bytes, 16, "reconciled blank-ETag pin must consume 0 budget bytes");

        // Unpinning a non-resident row MUST delete the zero-byte ghost row cleanly!
        let affected = cache.set_pin(&upgraded, k_blank_pin.as_str(), false).unwrap();
        assert_eq!(affected, 1);
        assert!(
            upgraded.get_hydrated_cache_entry(k_blank_pin.as_str()).unwrap().is_none(),
            "unpinning a non-resident row must remove the zero-byte ghost row"
        );
    }

    #[tokio::test]
    async fn non_blake3_64_hex_etag_hits_cache_preserves_pinned_offline_and_catches_bitflip() {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let cache = HydratedCacheManager::new();
        let sha256_like_etag = "a".repeat(64);
        let payload = b"decrypted-plaintext-or-sha256-etag-object".to_vec();

        // 1. Cold fetch succeeds even though 64-hex ETag != blake3(payload).
        let r1 = cache
            .get_or_fetch_with_path(
                &store,
                HydrateFetchMeta {
                    asset_id: "ast_sha256",
                    source_url: "s3://analytics/sha256.parquet",
                    bucket: "analytics",
                    object_key: "sha256.parquet",
                    etag: &sha256_like_etag,
                },
                1024 * 1024,
                || {
                    let p = payload.clone();
                    async move { Ok(p) }
                },
            )
            .await
            .unwrap();
        assert!(!r1.cache_hit);
        assert_eq!(r1.bytes, payload);
        let cached_path = r1.cached_path.expect("cached path");

        // 2. Pin + second read while remote is offline MUST hit cache cleanly without evicting!
        let ck = HydratedCacheManager::compute_cache_key(
            "analytics",
            "sha256.parquet",
            &sha256_like_etag,
        );
        assert_eq!(cache.set_pin(&store, &ck, true).unwrap(), 1);
        let r2 = cache
            .get_or_fetch_with_path(
                &store,
                HydrateFetchMeta {
                    asset_id: "ast_sha256",
                    source_url: "s3://analytics/sha256.parquet",
                    bucket: "analytics",
                    object_key: "sha256.parquet",
                    etag: &sha256_like_etag,
                },
                1024 * 1024,
                || async { anyhow::bail!("offline remote must not be called on valid cache hit") },
            )
            .await
            .unwrap();
        assert!(r2.cache_hit);
        assert_eq!(r2.bytes, payload);

        // 3. Same-length bit-flip corruption on disk MUST be caught via embedded content BLAKE3 and self-heal!
        let mut corrupted = payload.clone();
        corrupted[0] ^= 0xFF;
        fs::write(&cached_path, &corrupted).unwrap();
        let r3 = cache
            .get_or_fetch_with_path(
                &store,
                HydrateFetchMeta {
                    asset_id: "ast_sha256",
                    source_url: "s3://analytics/sha256.parquet",
                    bucket: "analytics",
                    object_key: "sha256.parquet",
                    etag: &sha256_like_etag,
                },
                1024 * 1024,
                || {
                    let p = payload.clone();
                    async move { Ok(p) }
                },
            )
            .await
            .unwrap();
        assert!(!r3.cache_hit);
        assert_eq!(r3.bytes, payload);

        // 4. Legacy pre-v0.2.1 `<key>.bin` pinned entry with a non-BLAKE3 64-hex ETag MUST survive
        //    an offline read without being destroyed!
        let leg_etag = "b".repeat(64);
        let leg_key = ValidatedCacheKey::from_parts("analytics", "legacy-sha256.parquet", &leg_etag);
        let leg_rel = leg_key.legacy_rel_path();
        let leg_full = store.hydrated_cache_dir().join(&leg_rel);
        fs::create_dir_all(leg_full.parent().unwrap()).unwrap();
        fs::write(&leg_full, b"legacy-sha256-offline-pin").unwrap();
        let now = now_utc_rfc3339();
        store
            .upsert_hydrated_cache_entry(&HydratedCacheEntry {
                cache_key: leg_key.as_str().into(),
                asset_id: "ast_leg_sha256".into(),
                source_url: "s3://analytics/legacy-sha256.parquet".into(),
                bucket: "analytics".into(),
                object_key: "legacy-sha256.parquet".into(),
                etag: leg_etag.clone(),
                rel_path: leg_rel,
                byte_size: b"legacy-sha256-offline-pin".len() as i64,
                pinned: true,
                created_at: now.clone(),
                last_accessed_at: now,
            })
            .unwrap();
        let leg_hit = cache
            .get_or_fetch_with_path(
                &store,
                HydrateFetchMeta {
                    asset_id: "ast_leg_sha256",
                    source_url: "s3://analytics/legacy-sha256.parquet",
                    bucket: "analytics",
                    object_key: "legacy-sha256.parquet",
                    etag: &leg_etag,
                },
                1024 * 1024,
                || async { anyhow::bail!("offline remote must not be called for valid legacy 64-hex pin") },
            )
            .await
            .unwrap();
        assert!(leg_hit.cache_hit);
        assert_eq!(leg_hit.bytes, b"legacy-sha256-offline-pin");

        // 5. Unpinned legacy `<key>.bin` with a 64-hex BLAKE3 ETag MUST catch same-length
        //    corruption, refetch, and upgrade to an embedded-BLAKE3 generation!
        let unpin_payload = b"legacy-unpinned-blake3-ok".to_vec();
        let unpin_etag = blake3::hash(&unpin_payload).to_hex().to_string();
        let unpin_key = ValidatedCacheKey::from_parts("analytics", "legacy-unpin.bin", &unpin_etag);
        let unpin_rel = unpin_key.legacy_rel_path();
        let unpin_full = store.hydrated_cache_dir().join(&unpin_rel);
        fs::create_dir_all(unpin_full.parent().unwrap()).unwrap();
        let mut damaged = unpin_payload.clone();
        damaged[0] ^= 0xFF;
        fs::write(&unpin_full, &damaged).unwrap();
        let now2 = now_utc_rfc3339();
        store
            .upsert_hydrated_cache_entry(&HydratedCacheEntry {
                cache_key: unpin_key.as_str().into(),
                asset_id: "ast_leg_unpin".into(),
                source_url: "s3://analytics/legacy-unpin.bin".into(),
                bucket: "analytics".into(),
                object_key: "legacy-unpin.bin".into(),
                etag: unpin_etag.clone(),
                rel_path: unpin_rel,
                byte_size: damaged.len() as i64,
                pinned: false,
                created_at: now2.clone(),
                last_accessed_at: now2,
            })
            .unwrap();
        let unpin_healed = cache
            .get_or_fetch_with_path(
                &store,
                HydrateFetchMeta {
                    asset_id: "ast_leg_unpin",
                    source_url: "s3://analytics/legacy-unpin.bin",
                    bucket: "analytics",
                    object_key: "legacy-unpin.bin",
                    etag: &unpin_etag,
                },
                1024 * 1024,
                || {
                    let p = unpin_payload.clone();
                    async move { Ok(p) }
                },
            )
            .await
            .unwrap();
        assert!(!unpin_healed.cache_hit);
        assert_eq!(unpin_healed.bytes, unpin_payload);
    }
}
