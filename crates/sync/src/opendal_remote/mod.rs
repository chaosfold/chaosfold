mod push;

use crate::transport::{
    validate_segment_component, CompactionPushOutcome, ControlPlaneRemote, PendingUpload,
    PushOutcome, RemoteSegmentEntry, SnapshotUpload, SyncManifest, SyncRemoteError,
};
use anyhow::{anyhow, Context, Result};
use kernel_core::config::{Config, CredentialsFile, SyncConfig};
use kernel_remote::{ControlPlaneObjectStore, RemoteListEntry};
use kernel_store::Store;
use std::cell::RefCell;
use std::future::Future;
use std::sync::Arc;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

pub(super) fn compute_remote_head(
    manifest_opt: Option<&SyncManifest>,
    segments: &[RemoteSegmentEntry],
) -> Option<String> {
    let m = manifest_opt?;
    let mut hasher = blake3::Hasher::new();
    hasher.update(
        format!(
            "manifest:{}:{}:{}:{}:{}\n",
            m.protocol_v,
            m.manifest_epoch,
            m.cipher,
            m.key_fingerprint.as_deref().unwrap_or(""),
            m.latest_snapshot.as_deref().unwrap_or("")
        )
        .as_bytes(),
    );
    for seg in segments {
        hasher.update(seg.rel_path.as_bytes());
        hasher.update(b"\n");
    }
    Some(hasher.finalize().to_hex()[..40].to_string())
}

pub struct OpenDalControlPlaneRemote {
    pub(super) object_store: ControlPlaneObjectStore,
    pub(super) key_prefix: String,
    remote_url: String,
    branch: String,
    pub(super) max_segment_mb: u64,
    pub(super) pull_concurrency: usize,
    pub(super) single_writer: bool,
    rt: Option<tokio::runtime::Runtime>,
    shutdown: Option<tokio::sync::watch::Receiver<bool>>,
    pub(super) cached_manifest: RefCell<Option<SyncManifest>>,
    pub(super) cached_segments: RefCell<Option<Vec<RemoteSegmentEntry>>>,
}

impl Drop for OpenDalControlPlaneRemote {
    fn drop(&mut self) {
        let rt = self.rt.take().expect("opendal runtime present until drop");
        std::thread::scope(|s| {
            s.spawn(move || drop(rt));
        });
    }
}

impl OpenDalControlPlaneRemote {
    pub fn from_store(store: &Store, sync_cfg: &SyncConfig) -> Result<Self> {
        let (full_cfg, creds) = store.live_config_and_credentials();
        Self::from_configs(&full_cfg, &creds, sync_cfg)
    }

    pub fn from_configs(
        full_cfg: &Config,
        creds: &CredentialsFile,
        sync_cfg: &SyncConfig,
    ) -> Result<Self> {
        let object_store = ControlPlaneObjectStore::from_configs(full_cfg, creds, sync_cfg)?;
        let (remote_url, branch) = sync_cfg.display_target_with_mounts(&full_cfg.mounts);
        let key_prefix = object_store.key_prefix().to_string();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .context("build OpenDAL sync runtime")?;

        Ok(Self {
            object_store,
            key_prefix,
            remote_url,
            branch,
            max_segment_mb: sync_cfg.git.max_segment_mb.max(1),
            pull_concurrency: sync_cfg.pull_concurrency.max(1),
            single_writer: sync_cfg.opendal.single_writer,
            rt: Some(rt),
            shutdown: None,
            cached_manifest: RefCell::new(None),
            cached_segments: RefCell::new(None),
        })
    }

    pub fn with_shutdown(mut self, shutdown: Option<tokio::sync::watch::Receiver<bool>>) -> Self {
        self.shutdown = shutdown;
        self
    }

    pub(super) fn run_async<T, F>(&self, fut: F) -> Result<T>
    where
        T: Send,
        F: Future<Output = Result<T>> + Send,
    {
        let rt = self.rt.as_ref().expect("opendal runtime active");
        let mut shutdown_rx = self.shutdown.clone();
        std::thread::scope(|s| {
            s.spawn(move || {
                rt.block_on(async move {
                    match shutdown_rx.as_mut() {
                        Some(rx) => {
                            tokio::select! {
                                biased;
                                _ = rx.wait_for(|v| *v) => Err(anyhow!("sync cancelled by daemon shutdown")),
                                res = fut => res,
                            }
                        }
                        None => fut.await,
                    }
                })
            })
            .join()
            .expect("opendal sync worker thread")
        })
    }

    pub(super) fn manifest_key(&self) -> String {
        format!("{}meta/manifest.json", self.key_prefix)
    }

    fn ops_prefix(&self) -> String {
        format!("{}ops/", self.key_prefix)
    }

    pub(super) fn snapshot_manifests_prefix(&self) -> String {
        format!("{}snapshots/manifests/", self.key_prefix)
    }

    pub(super) fn snapshot_chunks_prefix(&self) -> String {
        format!("{}snapshots/chunks/", self.key_prefix)
    }

    pub(super) fn validate_ops_rel_path(rel_path: &str) -> Result<()> {
        let parts: Vec<&str> = rel_path.split('/').collect();
        if parts.len() != 3 || parts[0] != "ops" {
            return Err(anyhow!("forbidden remote segment path: {}", rel_path));
        }
        validate_segment_component(parts[1])?;
        validate_segment_component(parts[2])
    }

    fn read_keys_concurrent(&self, full_keys: Vec<String>, concurrency: usize) -> Result<Vec<Vec<u8>>> {
        if full_keys.is_empty() {
            return Ok(Vec::new());
        }
        let store = self.object_store.clone();
        let limit = concurrency.max(1);
        self.run_async(async move {
            let sem = Arc::new(Semaphore::new(limit));
            let mut set = JoinSet::new();
            for (idx, key) in full_keys.into_iter().enumerate() {
                let store_cl = store.clone();
                let sem_cl = Arc::clone(&sem);
                set.spawn(async move {
                    let _permit = sem_cl.acquire_owned().await.expect("semaphore open");
                    let data = store_cl
                        .read_optional(&key)
                        .await
                        .context("read remote key")?
                        .ok_or_else(|| {
                            anyhow::Error::new(SyncRemoteError::NotFound { path: key.clone() })
                        })?;
                    Ok::<(usize, Vec<u8>), anyhow::Error>((idx, data))
                });
            }
            let mut results: Vec<Option<Vec<u8>>> = (0..set.len()).map(|_| None).collect();
            while let Some(joined) = set.join_next().await {
                let (idx, data) = joined.context("join opendal concurrent read")??;
                results[idx] = Some(data);
            }
            Ok(results
                .into_iter()
                .map(|opt| opt.expect("all indexed tasks completed"))
                .collect())
        })
    }

    fn try_fetch_manifest_with_etag_once(
        &self,
    ) -> Result<Option<(Option<SyncManifest>, Option<String>)>> {
        let key = self.manifest_key();
        let store = self.object_store.clone();
        self.run_async(async move {
            let Some(meta1) = store.stat_optional(&key).await? else {
                return Ok(Some((None, None)));
            };
            let etag1 = meta1.etag;
            let Some(buf) = store
                .read_optional(&key)
                .await
                .context("read remote meta/manifest.json")?
            else {
                return Ok(Some((None, None)));
            };
            if etag1.is_some() {
                let Some(meta2) = store.stat_optional(&key).await? else {
                    return Ok(Some((None, None)));
                };
                if meta2.etag != etag1 {
                    return Ok(None);
                }
            }
            let parsed = crate::transport::parse_sync_manifest_checked(&buf)?;
            Ok(Some((Some(parsed), etag1)))
        })
    }

    pub(super) fn fetch_manifest_with_etag_uncached(
        &self,
    ) -> Result<(Option<SyncManifest>, Option<String>)> {
        for _ in 0..3 {
            if let Some(stable) = self.try_fetch_manifest_with_etag_once()? {
                return Ok(stable);
            }
        }
        Err(anyhow!(
            "remote meta/manifest.json ETag changed continuously during read"
        ))
    }

    /// Reads remote `ops/` strictly BEFORE `meta/manifest.json` (`S1_07`) so concurrent
    /// compaction+GC (which publishes the new manifest before deleting covered segments) can never
    /// yield a torn `(stale_manifest, post_gc_empty_ops)` observation. Retries boundedly if
    /// `meta/manifest.json` ETag mutates mid-read.
    pub(super) fn fetch_consistent_remote_state(
        &self,
    ) -> Result<(Option<SyncManifest>, Option<String>, Vec<RemoteSegmentEntry>)> {
        for _ in 0..3 {
            let segs = self.fetch_segments_uncached()?;
            if let Some((manifest, etag)) = self.try_fetch_manifest_with_etag_once()? {
                return Ok((manifest, etag, segs));
            }
        }
        Err(anyhow!(
            "remote meta/manifest.json ETag changed continuously during consistent state fetch"
        ))
    }

    fn list_entries_recursive(&self, prefix: &str) -> Result<Vec<RemoteListEntry>> {
        let list_prefix = prefix.to_string();
        let store = self.object_store.clone();
        self.run_async(async move { store.list_recursive_non_tmp(&list_prefix).await })
    }

    pub(super) fn fetch_segments_uncached(&self) -> Result<Vec<RemoteSegmentEntry>> {
        let prefix = self.ops_prefix();
        let entries = self.list_entries_recursive(&prefix)?;
        let store = self.object_store.clone();
        let mut candidates = Vec::new();
        for entry in entries {
            if entry.meta.is_dir {
                continue;
            }
            let p = entry.path;
            let rel_ops = p.strip_prefix(&prefix).unwrap_or(&p);
            let parts: Vec<&str> = rel_ops.split('/').collect();
            if parts.len() != 2 || parts[0].is_empty() {
                continue;
            }
            let replica_id = parts[0].to_string();
            let filename = parts[1].to_string();
            if filename.ends_with(".seg.zst") || filename.ends_with(".seg.zst.enc") {
                candidates.push((p, replica_id, filename));
            }
        }
        let stat_fut = async move {
            let mut resolved = Vec::with_capacity(candidates.len());
            for (p, replica_id, filename) in candidates {
                let modified_ms = store
                    .stat_optional(&p)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|m| m.last_modified_ms);
                resolved.push(RemoteSegmentEntry {
                    rel_path: format!("ops/{}/{}", replica_id, filename),
                    replica_id,
                    filename,
                    modified_ms,
                });
            }
            Ok(resolved)
        };
        let mut out = self.run_async(stat_fut)?;
        out.sort_by(|a, b| (&a.replica_id, &a.filename).cmp(&(&b.replica_id, &b.filename)));
        Ok(out)
    }

    pub(super) fn list_flat_filenames(&self, prefix: &str) -> Result<Vec<String>> {
        let entries = self.list_entries_recursive(prefix)?;
        let mut out = Vec::new();
        for entry in entries {
            if entry.meta.is_dir {
                continue;
            }
            let p = entry.path.as_str();
            let rel = p.strip_prefix(prefix).unwrap_or(p).trim_matches('/');
            if !rel.is_empty() && !rel.contains('/') {
                out.push(rel.to_string());
            }
        }
        out.sort();
        Ok(out)
    }
}

impl ControlPlaneRemote for OpenDalControlPlaneRemote {
    fn remote_url(&self) -> &str {
        &self.remote_url
    }

    fn branch(&self) -> &str {
        &self.branch
    }

    fn probe_remote_head(&self) -> Result<Option<String>> {
        let (manifest, _, segs) = self.fetch_consistent_remote_state()?;
        Ok(compute_remote_head(manifest.as_ref(), &segs))
    }

    fn fetch_and_reset(&self) -> Result<Option<String>> {
        let (manifest, _, segs) = self.fetch_consistent_remote_state()?;
        let head = compute_remote_head(manifest.as_ref(), &segs);
        *self.cached_manifest.borrow_mut() = manifest;
        *self.cached_segments.borrow_mut() = Some(segs);
        Ok(head)
    }

    fn read_manifest(&self) -> Result<Option<SyncManifest>> {
        if self.cached_segments.borrow().is_some() {
            return Ok(self.cached_manifest.borrow().clone());
        }
        Ok(self.fetch_manifest_with_etag_uncached()?.0)
    }

    fn list_segments(&self) -> Result<Vec<RemoteSegmentEntry>> {
        if let Some(segs) = self.cached_segments.borrow().as_ref() {
            return Ok(segs.clone());
        }
        self.fetch_segments_uncached()
    }

    fn read_segment(&self, rel_path: &str) -> Result<Vec<u8>> {
        Self::validate_ops_rel_path(rel_path)?;
        let key = format!("{}{}", self.key_prefix, rel_path);
        let store = self.object_store.clone();
        self.run_async(async move {
            store
                .read_optional(&key)
                .await
                .context("read remote segment")?
                .ok_or_else(|| anyhow::Error::new(SyncRemoteError::NotFound { path: key.clone() }))
        })
    }

    fn read_segments_batch(&self, rel_paths: &[String], concurrency: usize) -> Result<Vec<Vec<u8>>> {
        let mut full_keys = Vec::with_capacity(rel_paths.len());
        for rel in rel_paths {
            Self::validate_ops_rel_path(rel)?;
            full_keys.push(format!("{}{}", self.key_prefix, rel));
        }
        self.read_keys_concurrent(full_keys, concurrency.max(self.pull_concurrency))
    }

    fn list_snapshot_chunks(&self) -> Result<Vec<String>> {
        let files = self.list_flat_filenames(&self.snapshot_chunks_prefix())?;
        Ok(files
            .into_iter()
            .filter(|f| f.ends_with(".chunk.zst") || f.ends_with(".chunk.zst.enc"))
            .collect())
    }

    fn read_snapshot_manifest(&self, remote_manifest_filename: &str) -> Result<Vec<u8>> {
        validate_segment_component(remote_manifest_filename)?;
        let key = format!(
            "{}{}",
            self.snapshot_manifests_prefix(),
            remote_manifest_filename
        );
        let store = self.object_store.clone();
        self.run_async(async move {
            store
                .read_optional(&key)
                .await
                .context("read snapshot manifest")?
                .ok_or_else(|| anyhow::Error::new(SyncRemoteError::NotFound { path: key.clone() }))
        })
    }

    fn read_snapshot_chunks_batch(
        &self,
        remote_chunk_filenames: &[String],
        concurrency: usize,
    ) -> Result<Vec<Vec<u8>>> {
        let prefix = self.snapshot_chunks_prefix();
        let mut full_keys = Vec::with_capacity(remote_chunk_filenames.len());
        for fname in remote_chunk_filenames {
            validate_segment_component(fname)?;
            full_keys.push(format!("{}{}", prefix, fname));
        }
        self.read_keys_concurrent(full_keys, concurrency.max(self.pull_concurrency))
    }

    fn push_segments(
        &self,
        manifest: &SyncManifest,
        uploads: &[PendingUpload],
        _commit_message: &str,
    ) -> Result<PushOutcome> {
        self.push_segments_impl(manifest, uploads)
    }

    fn push_compaction(
        &self,
        expected_head: Option<&str>,
        manifest: &SyncManifest,
        snapshot: &SnapshotUpload,
        delete_segment_rel_paths: &[String],
        _commit_message: &str,
    ) -> Result<CompactionPushOutcome> {
        self.push_compaction_impl(expected_head, manifest, snapshot, delete_segment_rel_paths)
    }
}
