use super::{compute_remote_head, OpenDalControlPlaneRemote};
use crate::crypto::{parse_remote_chunk_epoch, parse_remote_snapshot_manifest_epoch};
use crate::transport::{
    validate_encrypted_manifest, validate_encrypted_segment_upload,
    validate_encrypted_snapshot_upload, CompactionPushOutcome, ControlPlaneRemote, PendingUpload,
    PushOutcome, RemoteSegmentEntry, SnapshotUpload, SyncManifest,
};
use anyhow::{anyhow, Context, Result};
use kernel_remote::{CasWriteOutcome, ControlPlaneObjectStore};
use std::collections::HashSet;
use std::sync::Arc;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

struct CompactionWritePlan {
    chunk_writes: Vec<(String, Vec<u8>)>,
    snap_manifest_key: String,
    snap_manifest_bytes: Vec<u8>,
    manifest_key: String,
    top_manifest_bytes: Vec<u8>,
    expected_manifest_exists: bool,
    live_etag: Option<String>,
    use_cas: bool,
    old_snapshot_keys: Vec<String>,
    segment_deletes: Vec<(String, String)>,
    gc_grace_secs: u64,
    limit: usize,
}

async fn execute_compaction_writes(
    store: ControlPlaneObjectStore,
    plan: CompactionWritePlan,
) -> Result<Option<Vec<String>>> {
    // 1. Upload new content-addressed snapshot chunks concurrently (strictly additive)
    if !plan.chunk_writes.is_empty() {
        let sem = Arc::new(Semaphore::new(plan.limit));
        let mut set = JoinSet::new();
        for (k, data) in plan.chunk_writes {
            let store_cl = store.clone();
            let sem_cl = Arc::clone(&sem);
            set.spawn(async move {
                let _permit = sem_cl.acquire_owned().await.expect("semaphore open");
                store_cl.write(&k, data).await.context("write snapshot chunk")
            });
        }
        while let Some(res) = set.join_next().await {
            res.context("join snapshot chunk upload")??;
        }
    }
    // 2. Write new SnapshotManifest (strictly additive, immutable per ULID)
    store
        .write(&plan.snap_manifest_key, plan.snap_manifest_bytes)
        .await
        .context("write remote snapshot manifest")?;
    // 3. Atomically switch meta/manifest.json pointer via fail-closed CAS when supported, or
    //    explicit unconditional write strictly when single_writer mode authorized non-CAS (`S1_06`).
    let switched_with_cas = if plan.use_cas {
        match store
            .write_cas(
                &plan.manifest_key,
                plan.top_manifest_bytes,
                plan.expected_manifest_exists,
                plan.live_etag.as_deref(),
            )
            .await?
        {
            CasWriteOutcome::SwitchedWithCas => true,
            CasWriteOutcome::Conflict => return Ok(None),
        }
    } else {
        store
            .write_unconditional(&plan.manifest_key, plan.top_manifest_bytes)
            .await?;
        false
    };
    // 4. Delete superseded manifests/chunks and GC'd segments ONLY when CAS succeeded.
    //    On non-CAS backends, remote GC is skipped even when `prune_now` (`gc_grace_secs == 0`)
    //    to prevent deleting objects concurrently published by another compactor.
    let mut actually_deleted_rels = Vec::new();
    if switched_with_cas {
        let eligible_snap_keys = store
            .collect_eligible_gc_keys(plan.old_snapshot_keys, plan.gc_grace_secs)
            .await;
        for dk in eligible_snap_keys {
            let _ = store.delete(&dk).await;
        }
        for (rel, dk) in plan.segment_deletes {
            if store.delete(&dk).await.is_ok() {
                actually_deleted_rels.push(rel);
            }
        }
    }
    Ok(Some(actually_deleted_rels))
}

impl OpenDalControlPlaneRemote {
    fn validate_pending_uploads(
        &self,
        manifest: &SyncManifest,
        uploads: &[PendingUpload],
    ) -> Result<()> {
        validate_encrypted_manifest(manifest)?;
        let max_bytes = self.max_segment_mb * 1024 * 1024;
        for upload in uploads {
            validate_encrypted_segment_upload(upload, max_bytes, self.max_segment_mb)?;
        }
        Ok(())
    }

    /// Verify the remote manifest has not advanced to a new snapshot/epoch since our last fetch
    /// (`P1-08`, `R12-P0-02`). Returns `Ok(None)` when stale (`NonFastForward` required), or
    /// `Ok(Some(manifest_exists))` when safe to proceed.
    fn check_manifest_precondition_for_segment_push(
        &self,
        uploads: &[PendingUpload],
    ) -> Result<Option<bool>> {
        if let Some(expected) = self.cached_manifest.borrow().clone() {
            if !uploads.is_empty() {
                let (live, _) = self.fetch_manifest_with_etag_uncached()?;
                let changed = match live {
                    Some(ref cur) => {
                        cur.latest_snapshot != expected.latest_snapshot
                            || cur.manifest_epoch != expected.manifest_epoch
                    }
                    None => true,
                };
                if changed {
                    return Ok(None);
                }
            }
            return Ok(Some(true));
        }
        if self.fetch_manifest_with_etag_uncached()?.0.is_some() {
            return Ok(None);
        }
        Ok(Some(false))
    }

    fn write_segments_and_optional_manifest_async(
        &self,
        manifest_json: Option<Vec<u8>>,
        to_write: Vec<(String, Vec<u8>)>,
    ) -> Result<bool> {
        let store = self.object_store.clone();
        let manifest_key = self.manifest_key();
        self.run_async(async move {
            if let Some(m_bytes) = manifest_json {
                if store
                    .write_cas(&manifest_key, m_bytes, false, None)
                    .await?
                    == CasWriteOutcome::Conflict
                {
                    return Ok(false);
                }
            }
            for (k, bytes) in to_write {
                store.write(&k, bytes).await.context("write remote segment")?;
            }
            Ok(true)
        })
    }

    fn update_cached_segments_after_push(
        &self,
        manifest: &SyncManifest,
        uploads: &[PendingUpload],
    ) -> Option<String> {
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
        head
    }

    pub(super) fn push_segments_impl(
        &self,
        manifest: &SyncManifest,
        uploads: &[PendingUpload],
    ) -> Result<PushOutcome> {
        self.validate_pending_uploads(manifest, uploads)?;
        let Some(manifest_exists) = self.check_manifest_precondition_for_segment_push(uploads)?
        else {
            return Ok(PushOutcome::NonFastForward);
        };
        if manifest_exists && uploads.is_empty() {
            return Ok(PushOutcome::NothingToPush);
        }

        let manifest_json = if !manifest_exists {
            Some(serde_json::to_vec_pretty(manifest)?)
        } else {
            None
        };
        let to_write: Vec<(String, Vec<u8>)> = uploads
            .iter()
            .map(|u| {
                (
                    format!("{}ops/{}/{}", self.key_prefix, u.replica_id, u.remote_filename),
                    u.bytes.clone(),
                )
            })
            .collect();
        if !self.write_segments_and_optional_manifest_async(manifest_json, to_write)? {
            return Ok(PushOutcome::NonFastForward);
        }
        let head = self.update_cached_segments_after_push(manifest, uploads);
        Ok(PushOutcome::Pushed {
            count: uploads.len(),
            head,
        })
    }

    fn validate_compaction_inputs(
        &self,
        manifest: &SyncManifest,
        snapshot: &SnapshotUpload,
        delete_segment_rel_paths: &[String],
    ) -> Result<()> {
        validate_encrypted_manifest(manifest)?;
        let max_bytes = self.max_segment_mb * 1024 * 1024;
        validate_encrypted_snapshot_upload(snapshot, max_bytes, self.max_segment_mb)?;
        for rel in delete_segment_rel_paths {
            Self::validate_ops_rel_path(rel)?;
        }
        Ok(())
    }

    fn build_compaction_write_plan(
        &self,
        manifest: &SyncManifest,
        snapshot: &SnapshotUpload,
        delete_segment_rel_paths: &[String],
        expected_manifest_exists: bool,
        live_etag: Option<String>,
        use_cas: bool,
    ) -> Result<CompactionWritePlan> {
        let existing_manifests = self.list_flat_filenames(&self.snapshot_manifests_prefix())?;
        let existing_chunks = self.list_snapshot_chunks()?;
        let active_chunk_set: HashSet<&str> = snapshot
            .active_remote_chunk_filenames
            .iter()
            .map(String::as_str)
            .collect();

        let chunks_prefix = self.snapshot_chunks_prefix();
        let manifests_prefix = self.snapshot_manifests_prefix();
        let chunk_writes = snapshot
            .chunks
            .iter()
            .map(|(fname, b)| (format!("{}{}", chunks_prefix, fname), b.clone()))
            .collect();
        let mut old_snapshot_keys = Vec::new();
        if let Some(max_ep) = snapshot.gc_max_epoch {
            for old_m in existing_manifests {
                if old_m != snapshot.remote_manifest_filename
                    && parse_remote_snapshot_manifest_epoch(&old_m)
                        .is_some_and(|ep| ep <= max_ep)
                {
                    old_snapshot_keys.push(format!("{}{}", manifests_prefix, old_m));
                }
            }
            for old_c in existing_chunks {
                if !active_chunk_set.contains(old_c.as_str())
                    && parse_remote_chunk_epoch(&old_c).is_some_and(|ep| ep <= max_ep)
                {
                    old_snapshot_keys.push(format!("{}{}", chunks_prefix, old_c));
                }
            }
        }
        let segment_deletes = delete_segment_rel_paths
            .iter()
            .map(|rel| (rel.clone(), format!("{}{}", self.key_prefix, rel)))
            .collect();

        Ok(CompactionWritePlan {
            chunk_writes,
            snap_manifest_key: format!("{}{}", manifests_prefix, snapshot.remote_manifest_filename),
            snap_manifest_bytes: snapshot.manifest_bytes.clone(),
            manifest_key: self.manifest_key(),
            top_manifest_bytes: serde_json::to_vec_pretty(manifest)?,
            expected_manifest_exists,
            live_etag,
            use_cas,
            old_snapshot_keys,
            segment_deletes,
            gc_grace_secs: snapshot.gc_grace_secs,
            limit: self.pull_concurrency.max(1),
        })
    }

    pub(super) fn push_compaction_impl(
        &self,
        expected_head: Option<&str>,
        manifest: &SyncManifest,
        snapshot: &SnapshotUpload,
        delete_segment_rel_paths: &[String],
    ) -> Result<CompactionPushOutcome> {
        let cap = self.object_store.capabilities();
        let has_cas = cap.write_with_if_match && cap.write_with_if_not_exists;
        if !has_cas && !self.single_writer {
            return Err(anyhow!(
                "refusing remote compaction on non-CAS OpenDAL backend '{}': use a CAS-capable S3/R2 backend, Git sync, or explicitly set sync.opendal.single_writer = true for single-writer mode",
                self.remote_url
            ));
        }
        let (live_manifest, live_etag, live_segs) = self.fetch_consistent_remote_state()?;
        let live_head = compute_remote_head(live_manifest.as_ref(), &live_segs);
        if expected_head != live_head.as_deref() {
            return Ok(CompactionPushOutcome::NonFastForward);
        }
        self.validate_compaction_inputs(manifest, snapshot, delete_segment_rel_paths)?;
        let plan = self.build_compaction_write_plan(
            manifest,
            snapshot,
            delete_segment_rel_paths,
            live_manifest.is_some(),
            live_etag,
            has_cas,
        )?;
        let store = self.object_store.clone();
        let Some(actually_deleted_rels) =
            self.run_async(execute_compaction_writes(store, plan))?
        else {
            return Ok(CompactionPushOutcome::NonFastForward);
        };

        let deleted_set: HashSet<&str> = actually_deleted_rels
            .iter()
            .map(String::as_str)
            .collect();
        let mut segs: Vec<RemoteSegmentEntry> = live_segs
            .into_iter()
            .filter(|s| !deleted_set.contains(s.rel_path.as_str()))
            .collect();
        segs.sort_by(|a, b| (&a.replica_id, &a.filename).cmp(&(&b.replica_id, &b.filename)));
        *self.cached_manifest.borrow_mut() = Some(manifest.clone());
        let head = compute_remote_head(Some(manifest), &segs);
        *self.cached_segments.borrow_mut() = Some(segs);

        Ok(CompactionPushOutcome::Pushed {
            count: 1 + snapshot.chunks.len(),
            deleted_segments: actually_deleted_rels.len(),
            head,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kernel_core::config::{Config, CredentialsFile, SyncConfig};

    fn make_fs_remote(root: &std::path::Path) -> Result<OpenDalControlPlaneRemote> {
        let mut sync_cfg = SyncConfig::default();
        sync_cfg.enabled = true;
        sync_cfg.backend = "opendal".into();
        sync_cfg.opendal.provider = "fs".into();
        sync_cfg.opendal.root = root.to_string_lossy().into_owned().into();
        OpenDalControlPlaneRemote::from_configs(
            &Config::default(),
            &CredentialsFile::default(),
            &sync_cfg,
        )
    }

    #[test]
    fn r12_p0_02_push_segments_returns_non_fast_forward_on_manifest_drift_or_removal() -> Result<()>
    {
        let tmp = tempfile::tempdir()?;
        let remote = make_fs_remote(tmp.path())?;
        let m1 = SyncManifest {
            protocol_v: crate::transport::SYNC_PROTOCOL_VERSION,
            min_cli_version: None,
            cipher: "xchacha20poly1305".into(),
            key_fingerprint: Some("test-fp".into()),
            latest_snapshot: Some("snap_01".into()),
            manifest_epoch: 1,
            created_at: "2026-01-01T00:00:00Z".into(),
        };
        let meta_dir = tmp.path().join("meta");
        std::fs::create_dir_all(&meta_dir)?;
        let manifest_path = meta_dir.join("manifest.json");
        std::fs::write(&manifest_path, serde_json::to_vec_pretty(&m1)?)?;

        let mut enc_bytes = kernel_core::protocol::ENC_MAGIC.to_vec();
        enc_bytes.extend_from_slice(b"seg-bytes");
        let upload = PendingUpload {
            replica_id: "rep-demo".into(),
            remote_filename: "00000001-aaaaaaaaaaaaaaaa.seg.zst.enc".into(),
            bytes: enc_bytes,
        };

        // Case 1: uncached client sees pre-existing remote manifest -> NonFastForward.
        let out_uncached = remote.push_segments(&m1, std::slice::from_ref(&upload), "test")?;
        assert!(matches!(out_uncached, PushOutcome::NonFastForward));
        assert!(!tmp.path().join("ops/rep-demo").exists());

        // Populate cache from m1 via fetch_and_reset, then verify empty upload is a no-op.
        let _head = remote.fetch_and_reset()?;
        let fetched = remote.read_manifest()?;
        assert_eq!(fetched.as_ref().map(|m| m.manifest_epoch), Some(1));
        assert!(matches!(
            remote.push_segments(&m1, &[], "test")?,
            PushOutcome::NothingToPush
        ));

        // Case 2: concurrent compactor advances remote manifest epoch/snapshot -> NonFastForward.
        let mut m2 = m1.clone();
        m2.latest_snapshot = Some("snap_02".into());
        m2.manifest_epoch = 2;
        std::fs::write(&manifest_path, serde_json::to_vec_pretty(&m2)?)?;
        let out_advanced = remote.push_segments(&m1, std::slice::from_ref(&upload), "test")?;
        assert!(matches!(out_advanced, PushOutcome::NonFastForward));
        assert!(!tmp.path().join("ops/rep-demo").exists());

        // Case 3: remote manifest deleted while client holds stale cached manifest -> NonFastForward.
        std::fs::remove_file(&manifest_path)?;
        let out_removed = remote.push_segments(&m1, std::slice::from_ref(&upload), "test")?;
        assert!(matches!(out_removed, PushOutcome::NonFastForward));
        assert!(!tmp.path().join("ops/rep-demo").exists());

        Ok(())
    }
}
