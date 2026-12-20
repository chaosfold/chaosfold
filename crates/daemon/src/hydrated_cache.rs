use anyhow::Result;
use kernel_core::models::{now_utc_rfc3339, HydratedCacheEntry};
use kernel_store::Store;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;
use tokio::sync::watch;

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
    pub remaining_bytes: i64,
    pub remaining_entries: usize,
}

#[derive(Debug, Clone, Copy)]
pub struct HydrateFetchMeta<'a> {
    pub asset_id: &'a str,
    pub source_url: &'a str,
    pub bucket: &'a str,
    pub object_key: &'a str,
    pub etag: &'a str,
}

/// Bounded L3 disk LRU cache manager with Singleflight concurrent request deduplication.
pub struct HydratedCacheManager {
    in_flight: Mutex<HashMap<String, watch::Receiver<bool>>>,
}

struct InFlightGuard<'a> {
    map: &'a Mutex<HashMap<String, watch::Receiver<bool>>>,
    key: String,
    done_tx: watch::Sender<bool>,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        self.map
            .lock()
            .expect("in_flight mutex poisoned")
            .remove(&self.key);
        let _ = self.done_tx.send(true);
    }
}

impl Default for HydratedCacheManager {
    fn default() -> Self {
        Self::new()
    }
}

impl HydratedCacheManager {
    pub fn new() -> Self {
        Self {
            in_flight: Mutex::new(HashMap::new()),
        }
    }

    pub fn compute_cache_key(bucket: &str, object_key: &str, etag: &str) -> String {
        let material = format!("{}\0{}\0{}", bucket, object_key, etag);
        blake3::hash(material.as_bytes()).to_hex().to_string()
    }

    fn rel_path_for_key(cache_key: &str) -> String {
        format!("{}/{}/{}.bin", &cache_key[0..2], &cache_key[2..4], cache_key)
    }

    pub fn cache_path_for_key(store: &Store, cache_key: &str) -> std::path::PathBuf {
        store.hydrated_cache_dir().join(Self::rel_path_for_key(cache_key))
    }

    /// Return cached object bytes from `~/.chaosfold/cache/hydrated/` or fetch once via
    /// Singleflight, write atomically to disk, index in SQLite, and enforce `max_cache_bytes`.
    /// Returns `(bytes, cache_hit)`.
    pub async fn get_or_fetch<'a, F, Fut>(
        &self,
        store: &Store,
        meta: HydrateFetchMeta<'_>,
        max_cache_bytes: u64,
        mut fetch: F,
    ) -> Result<(Vec<u8>, bool)>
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

    async fn get_or_fetch_boxed<'a>(
        &self,
        store: &Store,
        meta: HydrateFetchMeta<'_>,
        max_cache_bytes: u64,
        fetch: &mut (dyn FnMut() -> Pin<Box<dyn Future<Output = Result<Vec<u8>>> + Send + 'a>>
                     + Send),
    ) -> Result<(Vec<u8>, bool)> {
        let cache_key = Self::compute_cache_key(meta.bucket, meta.object_key, meta.etag);
        loop {
            if let Some(entry) = store.get_hydrated_cache_entry(&cache_key)? {
                let full_path = store.hydrated_cache_dir().join(&entry.rel_path);
                if let Ok(bytes) = tokio::fs::read(&full_path).await {
                    let hash_ok = meta.etag.len() != 64
                        || !meta.etag.bytes().all(|b| b.is_ascii_hexdigit())
                        || blake3::hash(&bytes).to_hex().as_str() == meta.etag;
                    if hash_ok {
                        let _ = store.touch_hydrated_cache_entry(&cache_key, &now_utc_rfc3339());
                        return Ok((bytes, true));
                    }
                    let _ = fs::remove_file(&full_path);
                }
                // Disk file was manually removed or failed BLAKE3 verification; evict and re-hydrate cleanly.
                store.remove_hydrated_cache_entry(&cache_key)?;
            }

            let leader_tx = {
                let mut guard = self.in_flight.lock().expect("in_flight mutex poisoned");
                if let Some(existing) = guard.get(&cache_key) {
                    Err(existing.clone())
                } else {
                    let (tx, rx) = watch::channel(false);
                    guard.insert(cache_key.clone(), rx);
                    Ok(tx)
                }
            };

            let done_tx = match leader_tx {
                Ok(tx) => tx,
                Err(mut existing_rx) => {
                    let _ = existing_rx.wait_for(|&done| done).await;
                    continue;
                }
            };
            let _release = InFlightGuard {
                map: &self.in_flight,
                key: cache_key.clone(),
                done_tx,
            };

            let bytes = fetch().await?;
            let rel_path = Self::rel_path_for_key(&cache_key);
            let full_path = store.hydrated_cache_dir().join(&rel_path);
            fs::create_dir_all(full_path.parent().expect("hydrated cache parent"))?;
            let tmp = full_path.with_extension(format!("tmp-{}", ulid::Ulid::new()));
            tokio::fs::write(&tmp, &bytes).await?;
            fs::rename(&tmp, &full_path)?;

            let now = now_utc_rfc3339();
            let entry = HydratedCacheEntry {
                cache_key: cache_key.clone(),
                asset_id: meta.asset_id.to_string(),
                source_url: meta.source_url.to_string(),
                bucket: meta.bucket.to_string(),
                object_key: meta.object_key.to_string(),
                etag: meta.etag.to_string(),
                rel_path,
                byte_size: bytes.len() as i64,
                pinned: false,
                created_at: now.clone(),
                last_accessed_at: now,
            };
            store.upsert_hydrated_cache_entry(&entry)?;
            self.evict_and_unlink(store, max_cache_bytes, false)?;
            break Ok((bytes, false));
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
        let (evicted_entries, freed_bytes) =
            self.evict_and_unlink(store, max_cache_bytes, force_unpinned)?;
        let st = self.status(store, max_cache_bytes)?;
        Ok(CachePruneReport {
            evicted_entries,
            freed_bytes,
            remaining_bytes: st.used_bytes,
            remaining_entries: st.entry_count,
        })
    }

    fn evict_and_unlink(
        &self,
        store: &Store,
        max_cache_bytes: u64,
        force_unpinned: bool,
    ) -> Result<(usize, i64)> {
        let evicted = store.evict_unpinned_cache_entries(max_cache_bytes, force_unpinned)?;
        let mut freed = 0i64;
        for (rel_path, size) in &evicted {
            let full = store.hydrated_cache_dir().join(rel_path);
            let _ = fs::remove_file(&full);
            freed += *size;
        }
        Ok((evicted.len(), freed))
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
        assert_eq!(cache.set_pin(&store, "ast_1", true).unwrap(), 1);
        let pruned = cache.prune(&store, 1024, true).unwrap();
        assert_eq!(pruned.evicted_entries, 1);
        assert_eq!(pruned.freed_bytes, 9);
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
        assert!(cache.in_flight.lock().unwrap().is_empty());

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
        let v_path = HydratedCacheManager::cache_path_for_key(&store, &v_ck);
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
        assert_eq!(fs::read(&v_path).unwrap(), verified_payload);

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
        assert!(!HydratedCacheManager::cache_path_for_key(&store, &ov_ck).exists());
    }
}
