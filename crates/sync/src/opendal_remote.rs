use crate::transport::{
    validate_segment_component, ControlPlaneRemote, PendingUpload, PushOutcome, RemoteSegmentEntry,
    SnapshotUpload, SyncManifest,
};
use anyhow::{anyhow, Context, Result};
use kernel_core::config::{Config, CredentialsFile, MountConfig, MountCredentials, SyncConfig};
use kernel_store::Store;
use opendal::{services, ErrorKind, Operator};
use std::cell::RefCell;
use std::collections::HashSet;
use std::fs;
use std::future::Future;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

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

fn validate_fs_mount_sentinel(root_path: &Path, sentinel: &str) -> Result<()> {
    let trimmed = sentinel.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let sp = Path::new(trimmed);
    let ok = if sp.is_absolute() {
        sp.exists()
    } else {
        root_path.join(sp).exists()
            || root_path.parent().is_some_and(|p| p.join(sp).exists())
    };
    if !ok {
        return Err(anyhow!(
            "fs mount sentinel '{}' not found for root '{}' (volume unmounted?); refusing to write",
            trimmed,
            root_path.display()
        ));
    }
    Ok(())
}

/// Builds a hardened OpenDAL `fs` operator for shared SMB/NAS/mounted cloud drives:
/// 1. Fails closed when a standard volume mountpoint (`/Volumes/<vol>`, `/mnt/<vol>`,
///    `/media/<user>/<vol>`, `/run/media/<user>/<vol>`), an optional `mount_sentinel`, or the
///    root's immediate parent directory is missing (preventing local shadow-directory creation).
/// 2. Configures `.atomic_write_dir("<root>/.tmp")` so every write uses temp-file + atomic rename,
///    eliminating torn reads across polling replicas.
pub fn build_hardened_fs_operator(root: &str, mount_sentinel: &str) -> Result<Operator> {
    let trimmed = root.trim();
    if trimmed.is_empty() {
        return Err(anyhow!("fs backend requires non-empty root directory"));
    }
    let root_path = Path::new(trimmed);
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
    let atomic_dir = root_path.join(".tmp");
    fs::create_dir_all(&atomic_dir)?;
    let builder = services::Fs::default()
        .root(trimmed)
        .atomic_write_dir(&atomic_dir.to_string_lossy());
    Ok(Operator::new(builder)?.finish())
}

fn is_tmp_entry_path(path: &str) -> bool {
    path.split('/').any(|seg| seg == ".tmp")
}

/// Switches or initializes `meta/manifest.json` using atomic conditional writes when the remote
/// backend advertises CAS capability (`write_with_if_match` / `write_with_if_not_exists`, e.g.
/// AWS S3 / R2). Maps `ErrorKind::ConditionNotMatch` (HTTP 412) to `Ok(false)` so callers cleanly
/// retry as `PushOutcome::NonFastForward` without deleting another replica's active snapshot chunks.
///
/// For backends without `write_with_if_match` (such as `fs`/SMB/NAS or S3-compatible stores with
/// `disable_write_with_if_match = true`), falls back to an atomic rename write on `fs` (via
/// `atomic_write_dir`); multi-machine deployments on those backends MUST enforce single-leader
/// compaction by setting `compact_min_segments = 0` on all follower machines.
async fn write_manifest_cas(
    op: &Operator,
    manifest_key: &str,
    bytes: Vec<u8>,
    expected_exists: bool,
    expected_etag: Option<&str>,
) -> Result<bool> {
    let cap = op.info().full_capability();
    let res = match (expected_exists, expected_etag) {
        (false, _) if cap.write_with_if_not_exists => {
            op.write_with(manifest_key, bytes).if_not_exists(true).await
        }
        (true, Some(etag)) if cap.write_with_if_match => {
            op.write_with(manifest_key, bytes).if_match(etag).await
        }
        _ => op.write(manifest_key, bytes).await,
    };
    match res {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == ErrorKind::ConditionNotMatch => Ok(false),
        Err(e) => Err(e).context("write remote meta/manifest.json"),
    }
}

async fn collect_eligible_gc_keys(
    op: &Operator,
    candidate_keys: Vec<String>,
    grace_secs: u64,
) -> Vec<String> {
    if grace_secs == 0 {
        return candidate_keys;
    }
    let cutoff_ms = chrono::Utc::now().timestamp_millis() - (grace_secs as i64 * 1000);
    let mut eligible = Vec::new();
    for key in candidate_keys {
        let is_old = op
            .stat(&key)
            .await
            .ok()
            .and_then(|m| m.last_modified())
            .is_some_and(|dt| dt.timestamp_millis() <= cutoff_ms);
        if is_old {
            eligible.push(key);
        }
    }
    eligible
}

fn non_empty(candidates: &[&str]) -> String {
    for c in candidates {
        let t = c.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    String::new()
}

fn normalize_key_prefix(root: &str) -> String {
    let trimmed = root.trim().trim_matches('/');
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("{}/", trimmed)
    }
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

fn resolve_secret_with_creds(
    configured_env: &str,
    cred_val: &str,
    fallback_envs: &[&str],
) -> String {
    if let Some(v) = read_non_empty_env(configured_env) {
        return v;
    }
    let cv = cred_val.trim();
    if !cv.is_empty() {
        return cv.to_string();
    }
    for env_name in fallback_envs {
        if let Some(v) = read_non_empty_env(env_name) {
            return v;
        }
    }
    String::new()
}

fn compute_remote_head(
    manifest_opt: Option<&SyncManifest>,
    segments: &[RemoteSegmentEntry],
) -> Option<String> {
    let m = manifest_opt?;
    let mut hasher = blake3::Hasher::new();
    hasher.update(
        format!(
            "manifest:{}:{}:{}:{}\n",
            m.protocol_v,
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
    op: Operator,
    key_prefix: String,
    remote_url: String,
    branch: String,
    max_segment_mb: u64,
    pull_concurrency: usize,
    rt: Option<tokio::runtime::Runtime>,
    cached_manifest: RefCell<Option<SyncManifest>>,
    cached_segments: RefCell<Option<Vec<RemoteSegmentEntry>>>,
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
        let full_cfg = store.live_config();
        let creds = store.live_credentials();
        Self::from_configs(&full_cfg, &creds, sync_cfg)
    }

    pub fn from_configs(
        full_cfg: &Config,
        creds: &CredentialsFile,
        sync_cfg: &SyncConfig,
    ) -> Result<Self> {
        let od = &sync_cfg.opendal;
        let mount_ref = od.mount_name.trim();
        let default_mount = MountConfig::default();
        let mount_cfg = if !mount_ref.is_empty() {
            full_cfg.mounts.get(mount_ref).ok_or_else(|| {
                anyhow!(
                    "sync.opendal.mount_name '{}' not found in [mounts]",
                    mount_ref
                )
            })?
        } else {
            &default_mount
        };

        let provider = non_empty(&[od.provider.as_str(), mount_cfg.backend.as_str()])
            .to_ascii_lowercase();
        let bucket = non_empty(&[od.bucket.as_str(), mount_cfg.bucket.as_str()]);
        let region = non_empty(&[od.region.as_str(), mount_cfg.region.as_str()]);
        let endpoint = non_empty(&[od.endpoint.as_str(), mount_cfg.endpoint.as_str()]);
        let ak_env = non_empty(&[
            od.access_key_id_env.as_str(),
            mount_cfg.access_key_id_env.as_str(),
        ]);
        let sk_env = non_empty(&[
            od.secret_access_key_env.as_str(),
            mount_cfg.secret_access_key_env.as_str(),
        ]);
        let virtual_host_style = od.virtual_host_style || mount_cfg.virtual_host_style;
        let disable_if_match =
            od.disable_write_with_if_match || mount_cfg.disable_write_with_if_match;
        let cred_lookup_key = if !mount_ref.is_empty() {
            mount_ref
        } else {
            provider.as_str()
        };
        let default_cred = MountCredentials::default();
        let cred = creds
            .find_mount(cred_lookup_key, &bucket)
            .unwrap_or(&default_cred);

        let (op, key_prefix) = match provider.as_str() {
            "fs" => (
                build_hardened_fs_operator(&od.root, &od.mount_sentinel)?,
                String::new(),
            ),
            "s3" | "r2" => {
                let eff_region = non_empty(&[
                    region.as_str(),
                    cred.region.as_str(),
                    &std::env::var("AWS_REGION").unwrap_or_default(),
                    "us-east-1",
                ]);
                let ak = resolve_secret_with_creds(
                    &ak_env,
                    &cred.access_key_id,
                    &["AWS_ACCESS_KEY_ID"],
                );
                let sk = resolve_secret_with_creds(
                    &sk_env,
                    &cred.secret_access_key,
                    &["AWS_SECRET_ACCESS_KEY"],
                );
                if bucket.is_empty() || ak.is_empty() || sk.is_empty() {
                    return Err(anyhow!(
                        "S3/R2 credentials or bucket missing for sync.opendal '{}'",
                        cred_lookup_key
                    ));
                }
                let mut builder = services::S3::default()
                    .bucket(&bucket)
                    .region(&eff_region)
                    .access_key_id(&ak)
                    .secret_access_key(&sk);
                let eff_ep = non_empty(&[endpoint.as_str(), cred.endpoint.as_str()]);
                if !eff_ep.is_empty() {
                    builder = builder.endpoint(&eff_ep);
                }
                if virtual_host_style {
                    builder = builder.enable_virtual_host_style();
                }
                if disable_if_match {
                    builder = builder.disable_write_with_if_match();
                }
                (
                    Operator::new(builder)?.finish(),
                    normalize_key_prefix(&od.root),
                )
            }
            other => {
                return Err(anyhow!(
                    "unsupported sync.opendal provider '{}' (expected s3 | r2 | fs)",
                    other
                ));
            }
        };

        let mut display_cfg = sync_cfg.clone();
        display_cfg.opendal.provider = provider;
        display_cfg.opendal.bucket = bucket;
        let (remote_url, branch) = display_cfg.display_target();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .context("build OpenDAL sync runtime")?;

        Ok(Self {
            op,
            key_prefix,
            remote_url,
            branch,
            max_segment_mb: sync_cfg.git.max_segment_mb.max(1),
            pull_concurrency: sync_cfg.pull_concurrency.max(1),
            rt: Some(rt),
            cached_manifest: RefCell::new(None),
            cached_segments: RefCell::new(None),
        })
    }

    fn run_async<T, F>(&self, fut: F) -> Result<T>
    where
        T: Send,
        F: Future<Output = Result<T>> + Send,
    {
        let rt = self.rt.as_ref().expect("opendal runtime active");
        std::thread::scope(|s| {
            s.spawn(move || rt.block_on(fut))
                .join()
                .expect("opendal sync worker thread")
        })
    }

    fn manifest_key(&self) -> String {
        format!("{}meta/manifest.json", self.key_prefix)
    }

    fn ops_prefix(&self) -> String {
        format!("{}ops/", self.key_prefix)
    }

    fn snapshot_manifests_prefix(&self) -> String {
        format!("{}snapshots/manifests/", self.key_prefix)
    }

    fn snapshot_chunks_prefix(&self) -> String {
        format!("{}snapshots/chunks/", self.key_prefix)
    }

    fn validate_ops_rel_path(rel_path: &str) -> Result<()> {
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
        let op = self.op.clone();
        let limit = concurrency.max(1);
        self.run_async(async move {
            let sem = Arc::new(Semaphore::new(limit));
            let mut set = JoinSet::new();
            for (idx, key) in full_keys.into_iter().enumerate() {
                let op_cl = op.clone();
                let sem_cl = Arc::clone(&sem);
                set.spawn(async move {
                    let _permit = sem_cl.acquire_owned().await.expect("semaphore open");
                    let buf = op_cl.read(&key).await.context("read remote key")?;
                    Ok::<(usize, Vec<u8>), anyhow::Error>((idx, buf.to_vec()))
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

    fn fetch_manifest_with_etag_uncached(&self) -> Result<(Option<SyncManifest>, Option<String>)> {
        let key = self.manifest_key();
        let op = self.op.clone();
        self.run_async(async move {
            let meta = match op.stat(&key).await {
                Ok(m) => m,
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok((None, None)),
                Err(e) => return Err(e.into()),
            };
            let etag = meta.etag().map(|s| s.to_string());
            let buf = op.read(&key).await.context("read remote meta/manifest.json")?;
            let parsed: SyncManifest = serde_json::from_slice(&buf.to_vec())
                .context("parse remote meta/manifest.json")?;
            Ok((Some(parsed), etag))
        })
    }

    fn list_entries_recursive(&self, prefix: &str) -> Result<Vec<opendal::Entry>> {
        let list_prefix = prefix.to_string();
        let op = self.op.clone();
        self.run_async(async move {
            let entries = op
                .list_with(&list_prefix)
                .recursive(true)
                .await
                .context("list remote prefix")?;
            Ok(entries
                .into_iter()
                .filter(|e| !is_tmp_entry_path(e.path()))
                .collect())
        })
    }

    fn fetch_segments_uncached(&self) -> Result<Vec<RemoteSegmentEntry>> {
        let prefix = self.ops_prefix();
        let entries = self.list_entries_recursive(&prefix)?;
        let op = self.op.clone();
        let mut candidates = Vec::new();
        for entry in entries {
            if entry.metadata().is_dir() {
                continue;
            }
            let p = entry.path().to_string();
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
                let modified_ms = op
                    .stat(&p)
                    .await
                    .ok()
                    .and_then(|m| m.last_modified())
                    .map(|dt| dt.timestamp_millis());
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

    fn list_flat_filenames(&self, prefix: &str) -> Result<Vec<String>> {
        let entries = self.list_entries_recursive(prefix)?;
        let mut out = Vec::new();
        for entry in entries {
            if entry.metadata().is_dir() {
                continue;
            }
            let p = entry.path();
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
        let (manifest, _) = self.fetch_manifest_with_etag_uncached()?;
        let segs = self.fetch_segments_uncached()?;
        Ok(compute_remote_head(manifest.as_ref(), &segs))
    }

    fn fetch_and_reset(&self) -> Result<Option<String>> {
        let (manifest, _) = self.fetch_manifest_with_etag_uncached()?;
        let segs = self.fetch_segments_uncached()?;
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
        let op = self.op.clone();
        self.run_async(async move {
            let buf = op.read(&key).await.context("read remote segment")?;
            Ok(buf.to_vec())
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
        let key = format!("{}{}", self.snapshot_manifests_prefix(), remote_manifest_filename);
        let op = self.op.clone();
        self.run_async(async move {
            let buf = op.read(&key).await.context("read snapshot manifest")?;
            Ok(buf.to_vec())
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
        let max_bytes = self.max_segment_mb * 1024 * 1024;
        let manifest_exists = self.cached_manifest.borrow().is_some()
            || self.fetch_manifest_with_etag_uncached()?.0.is_some();
        if manifest_exists && uploads.is_empty() {
            return Ok(PushOutcome::NothingToPush);
        }

        for upload in uploads {
            validate_segment_component(&upload.replica_id)?;
            validate_segment_component(&upload.remote_filename)?;
            if !(upload.remote_filename.ends_with(".seg.zst")
                || upload.remote_filename.ends_with(".seg.zst.enc"))
            {
                return Err(anyhow!(
                    "refusing to push non-segment file '{}'",
                    upload.remote_filename
                ));
            }
            if upload.bytes.len() as u64 > max_bytes {
                return Err(anyhow!(
                    "segment '{}' ({} bytes) exceeds max_segment_mb limit ({} MB)",
                    upload.remote_filename,
                    upload.bytes.len(),
                    self.max_segment_mb
                ));
            }
        }

        let op = self.op.clone();
        let manifest_key = self.manifest_key();
        let prefix = self.key_prefix.clone();
        let manifest_json = if !manifest_exists {
            Some(serde_json::to_vec_pretty(manifest)?)
        } else {
            None
        };
        let to_write: Vec<(String, Vec<u8>)> = uploads
            .iter()
            .map(|u| {
                (
                    format!("{}ops/{}/{}", prefix, u.replica_id, u.remote_filename),
                    u.bytes.clone(),
                )
            })
            .collect();

        let pushed = self.run_async(async move {
            if let Some(m_bytes) = manifest_json {
                if !write_manifest_cas(&op, &manifest_key, m_bytes, false, None).await? {
                    return Ok(false);
                }
            }
            for (k, bytes) in to_write {
                op.write(&k, bytes).await.context("write remote segment")?;
            }
            Ok(true)
        })?;
        if !pushed {
            return Ok(PushOutcome::NonFastForward);
        }

        *self.cached_manifest.borrow_mut() = Some(manifest.clone());
        let mut segs = self.cached_segments.borrow().clone().unwrap_or_default();
        let now_ms = chrono::Utc::now().timestamp_millis();
        for u in uploads {
            let rel_path = format!("ops/{}/{}", u.replica_id, u.remote_filename);
            segs.retain(|s| s.rel_path != rel_path);
            segs.push(RemoteSegmentEntry {
                rel_path,
                replica_id: u.replica_id.clone(),
                filename: u.remote_filename.clone(),
                modified_ms: Some(now_ms),
            });
        }
        segs.sort_by(|a, b| (&a.replica_id, &a.filename).cmp(&(&b.replica_id, &b.filename)));
        let head = compute_remote_head(Some(manifest), &segs);
        *self.cached_segments.borrow_mut() = Some(segs);

        Ok(PushOutcome::Pushed {
            count: uploads.len(),
            head,
        })
    }

    fn push_compaction(
        &self,
        expected_head: Option<&str>,
        manifest: &SyncManifest,
        snapshot: &SnapshotUpload,
        delete_segment_rel_paths: &[String],
        _commit_message: &str,
    ) -> Result<PushOutcome> {
        let (live_manifest, live_etag) = self.fetch_manifest_with_etag_uncached()?;
        let live_segs = self.fetch_segments_uncached()?;
        let live_head = compute_remote_head(live_manifest.as_ref(), &live_segs);
        if expected_head != live_head.as_deref() {
            return Ok(PushOutcome::NonFastForward);
        }
        let expected_manifest_exists = live_manifest.is_some();

        let max_bytes = self.max_segment_mb * 1024 * 1024;
        validate_segment_component(&snapshot.remote_manifest_filename)?;
        for (fname, bytes) in &snapshot.chunks {
            validate_segment_component(fname)?;
            if bytes.len() as u64 > max_bytes {
                return Err(anyhow!(
                    "snapshot chunk '{}' ({} bytes) exceeds max_segment_mb limit ({} MB)",
                    fname,
                    bytes.len(),
                    self.max_segment_mb
                ));
            }
        }
        for rel in delete_segment_rel_paths {
            Self::validate_ops_rel_path(rel)?;
        }

        let existing_manifests = self.list_flat_filenames(&self.snapshot_manifests_prefix())?;
        let existing_chunks = self.list_snapshot_chunks()?;
        let active_chunk_set: HashSet<&str> = snapshot
            .active_remote_chunk_filenames
            .iter()
            .map(String::as_str)
            .collect();

        let chunks_prefix = self.snapshot_chunks_prefix();
        let manifests_prefix = self.snapshot_manifests_prefix();
        let manifest_key = self.manifest_key();
        let top_manifest_bytes = serde_json::to_vec_pretty(manifest)?;

        let chunk_writes: Vec<(String, Vec<u8>)> = snapshot
            .chunks
            .iter()
            .map(|(fname, b)| (format!("{}{}", chunks_prefix, fname), b.clone()))
            .collect();
        let snap_manifest_key = format!(
            "{}{}",
            manifests_prefix, snapshot.remote_manifest_filename
        );
        let snap_manifest_bytes = snapshot.manifest_bytes.clone();

        let mut old_snapshot_keys: Vec<String> = Vec::new();
        for old_m in existing_manifests {
            if old_m != snapshot.remote_manifest_filename {
                old_snapshot_keys.push(format!("{}{}", manifests_prefix, old_m));
            }
        }
        for old_c in existing_chunks {
            if !active_chunk_set.contains(old_c.as_str()) {
                old_snapshot_keys.push(format!("{}{}", chunks_prefix, old_c));
            }
        }
        let segment_delete_keys: Vec<String> = delete_segment_rel_paths
            .iter()
            .map(|rel| format!("{}{}", self.key_prefix, rel))
            .collect();

        let op = self.op.clone();
        let limit = self.pull_concurrency.max(1);
        let gc_grace_secs = snapshot.gc_grace_secs;
        let write_fut = async move {
            // 1. Upload new content-addressed snapshot chunks concurrently (strictly additive)
            if !chunk_writes.is_empty() {
                let sem = Arc::new(Semaphore::new(limit));
                let mut set = JoinSet::new();
                for (k, data) in chunk_writes {
                    let op_cl = op.clone();
                    let sem_cl = Arc::clone(&sem);
                    set.spawn(async move {
                        let _permit = sem_cl.acquire_owned().await.expect("semaphore open");
                        op_cl.write(&k, data).await.context("write snapshot chunk")
                    });
                }
                while let Some(res) = set.join_next().await {
                    res.context("join snapshot chunk upload")??;
                }
            }
            // 2. Write new SnapshotManifest (strictly additive, immutable per ULID)
            op.write(&snap_manifest_key, snap_manifest_bytes)
                .await
                .context("write remote snapshot manifest")?;
            // 3. Atomically switch meta/manifest.json pointer via CAS when supported
            let switched = write_manifest_cas(
                &op,
                &manifest_key,
                top_manifest_bytes,
                expected_manifest_exists,
                live_etag.as_deref(),
            )
            .await?;
            if !switched {
                return Ok(false);
            }
            // 4. Delete superseded manifests/chunks (respecting grace window) and GC'd segments ONLY after CAS succeeds
            let eligible_snap_keys =
                collect_eligible_gc_keys(&op, old_snapshot_keys, gc_grace_secs).await;
            for dk in eligible_snap_keys.into_iter().chain(segment_delete_keys) {
                let _ = op.delete(&dk).await;
            }
            Ok(true)
        };
        if !self.run_async(write_fut)? {
            return Ok(PushOutcome::NonFastForward);
        }

        let deleted_set: HashSet<&str> = delete_segment_rel_paths.iter().map(String::as_str).collect();
        let mut segs: Vec<RemoteSegmentEntry> = live_segs
            .into_iter()
            .filter(|s| !deleted_set.contains(s.rel_path.as_str()))
            .collect();
        segs.sort_by(|a, b| (&a.replica_id, &a.filename).cmp(&(&b.replica_id, &b.filename)));
        *self.cached_manifest.borrow_mut() = Some(manifest.clone());
        let head = compute_remote_head(Some(manifest), &segs);
        *self.cached_segments.borrow_mut() = Some(segs);

        Ok(PushOutcome::Pushed {
            count: 1 + snapshot.chunks.len(),
            head,
        })
    }
}
