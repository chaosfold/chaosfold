pub mod bundle;
pub mod crypto;
pub mod git_remote;
pub mod opendal_remote;
pub mod transport;

use crate::crypto::SyncCipher;
use crate::git_remote::GitControlPlaneRemote;
use crate::opendal_remote::OpenDalControlPlaneRemote;
use crate::transport::{
    validate_segment_component, ControlPlaneRemote, PendingUpload, PushOutcome, RemoteSegmentEntry,
    SnapshotUpload, SyncManifest, SYNC_LEGACY_PROTOCOL_VERSION, SYNC_PROTOCOL_VERSION,
};
use anyhow::{anyhow, Context, Result};
use chrono::{DateTime, Utc};
use kernel_core::config::SyncConfig;
use kernel_core::models::now_utc_rfc3339;
use kernel_store::oplog::{extract_hash_from_seg_name, extract_seq_from_seg_name, OpLogManager};
use kernel_store::{SnapshotManager, SnapshotManifest, Store, SNAPSHOT_FORMAT_VERSION};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MAX_PUSH_RETRIES: usize = 3;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SyncCursorState {
    #[serde(default)]
    pub remote_url: String,
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub cipher: String,
    #[serde(default)]
    pub last_remote_head: Option<String>,
    #[serde(default)]
    pub last_synced_segments: Vec<String>,
    #[serde(default)]
    pub last_sync_at: Option<String>,
    #[serde(default)]
    pub last_compacted_at: Option<String>,
    #[serde(default)]
    pub last_snapshot_id: Option<String>,
    #[serde(default)]
    pub last_local_snapshot_id: Option<String>,
    #[serde(default)]
    pub needs_snapshot_publish: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncStatus {
    pub enabled: bool,
    pub backend: String,
    pub remote_url: String,
    pub branch: String,
    pub interval_secs: u64,
    pub encryption: String,
    pub in_progress: bool,
    pub last_sync_at: Option<String>,
    pub last_remote_head: Option<String>,
    #[serde(default)]
    pub last_compacted_at: Option<String>,
    #[serde(default)]
    pub last_snapshot_id: Option<String>,
    pub last_pushed_segments: usize,
    pub last_pulled_segments: usize,
    pub last_ops_applied: usize,
    pub last_noop: bool,
    pub last_error: Option<String>,
    pub total_pushes: u64,
    pub total_pulls: u64,
}

impl SyncStatus {
    pub fn from_config(home: &Path, cfg: &SyncConfig) -> Self {
        let cursor = load_cursor_state(home);
        let (remote_url, branch) = cfg.display_target();
        Self {
            enabled: cfg.enabled,
            backend: cfg.backend.clone(),
            remote_url,
            branch,
            interval_secs: cfg.interval_secs,
            encryption: cfg.encryption.as_str().to_string(),
            in_progress: false,
            last_sync_at: cursor.last_sync_at,
            last_remote_head: cursor.last_remote_head,
            last_compacted_at: cursor.last_compacted_at,
            last_snapshot_id: cursor.last_snapshot_id,
            last_pushed_segments: 0,
            last_pulled_segments: 0,
            last_ops_applied: 0,
            last_noop: false,
            last_error: None,
            total_pushes: 0,
            total_pulls: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SyncReport {
    pub noop: bool,
    pub pushed_segments: usize,
    pub pulled_segments: usize,
    pub ops_applied: usize,
    pub graph_changed: bool,
    pub replica_rotated: bool,
    pub push_retries: usize,
    #[serde(default)]
    pub snapshot_bootstrapped: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    #[serde(default)]
    pub compacted: bool,
    pub remote_head: Option<String>,
    pub synced_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CompactReport {
    pub local_only: bool,
    pub snapshot_id: String,
    pub chunks_total: usize,
    pub chunks_uploaded: usize,
    pub compressed_bytes: u64,
    pub covered_replicas: usize,
    pub local_segments_pruned: usize,
    pub remote_segments_deleted: usize,
    pub expired_rows_pruned: usize,
    pub push_retries: usize,
    pub remote_head: Option<String>,
    pub compacted_at: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

pub struct SyncEngine {
    store: Arc<Store>,
    cfg: SyncConfig,
}

impl SyncEngine {
    pub fn new(store: Arc<Store>, cfg: SyncConfig) -> Self {
        Self { store, cfg }
    }

    pub fn compact_local_only(store: &Store, retention_days: u32) -> Result<CompactReport> {
        let (_, rep) = store.compact_local(retention_days, true)?;
        let compacted_at = now_utc_rfc3339();
        let mut cursor = load_cursor_state(store.home());
        cursor.last_compacted_at = Some(compacted_at.clone());
        cursor.last_snapshot_id = Some(rep.snapshot_id.clone());
        cursor.last_local_snapshot_id = Some(rep.snapshot_id.clone());
        cursor.needs_snapshot_publish = true;
        save_cursor_state(store.home(), &cursor)
            .context("persist sync cursor state after local compaction")?;
        Ok(CompactReport {
            local_only: true,
            snapshot_id: rep.snapshot_id,
            chunks_total: rep.chunks_total,
            chunks_uploaded: 0,
            compressed_bytes: rep.compressed_bytes,
            covered_replicas: rep.covered_replicas,
            local_segments_pruned: rep.covered_segments_pruned,
            remote_segments_deleted: 0,
            expired_rows_pruned: rep.expired_rows_pruned,
            push_retries: 0,
            remote_head: None,
            compacted_at,
            warnings: rep.warnings,
        })
    }

    /// Check whether a local-only space (remote Control Plane sync disabled) has accumulated
    /// enough uncovered sealed OpLog segments to warrant automatic local compaction. Operates
    /// directly on the filesystem without opening SQLite so dormant spaces stay cold.
    pub fn should_auto_compact_local(space_home: &Path, cfg: &SyncConfig) -> bool {
        if cfg.compact_min_segments == 0 {
            return false;
        }
        let store_dir = space_home.join("store");
        let latest_snap = match SnapshotManager::load_latest_local_manifest(&store_dir) {
            Ok(snap) => snap,
            Err(err) => {
                tracing::warn!("skipping automatic local compaction for {}: {}", space_home.display(), err);
                return false;
            }
        };
        let cursor = load_cursor_state(space_home);
        let effective_last_compacted = cursor
            .last_compacted_at
            .as_deref()
            .or_else(|| latest_snap.as_ref().map(|m| m.created_at.as_str()));
        if !compact_interval_elapsed(effective_last_compacted, cfg.compact_min_interval_secs) {
            return false;
        }
        let uncovered_res = match latest_snap.as_ref() {
            Some(manifest) => {
                OpLogManager::list_uncovered_segments(&store_dir, &manifest.covered_frontier)
            }
            None => OpLogManager::list_sealed_segments(&store_dir),
        };
        match uncovered_res {
            Ok(segs) => segs.len() >= cfg.compact_min_segments,
            Err(err) => {
                tracing::warn!("failed to inspect local OpLog segments for {}: {}", space_home.display(), err);
                false
            }
        }
    }

    pub fn sync_once(&self, force: bool) -> Result<SyncReport> {
        if !self.cfg.enabled || self.cfg.backend == "none" {
            return Err(anyhow!(
                "sync is disabled (run `chaosfold sync init --git <repo-url>` to enable)"
            ));
        }
        match self.cfg.backend.as_str() {
            "git" => {
                let remote = GitControlPlaneRemote::new(self.store.home(), self.cfg.git.clone())?;
                self.sync_with_remote(&remote, force)
            }
            "opendal" => {
                let remote = OpenDalControlPlaneRemote::from_store(&self.store, &self.cfg)?;
                self.sync_with_remote(&remote, force)
            }
            other => Err(anyhow!(
                "unsupported sync backend '{}' (supported: 'git' | 'opendal')",
                other
            )),
        }
    }

    pub fn compact_once(&self, local_only: bool, prune_now: bool) -> Result<CompactReport> {
        if local_only || !self.cfg.enabled || self.cfg.backend == "none" {
            return Self::compact_local_only(&self.store, self.cfg.compact_retention_days);
        }
        match self.cfg.backend.as_str() {
            "git" => {
                let remote = GitControlPlaneRemote::new(self.store.home(), self.cfg.git.clone())?;
                self.compact_with_remote(&remote, prune_now)
            }
            "opendal" => {
                let remote = OpenDalControlPlaneRemote::from_store(&self.store, &self.cfg)?;
                self.compact_with_remote(&remote, prune_now)
            }
            other => Err(anyhow!(
                "unsupported sync backend '{}' (supported: 'git' | 'opendal')",
                other
            )),
        }
    }

    pub fn sync_with_remote(
        &self,
        remote: &dyn ControlPlaneRemote,
        force: bool,
    ) -> Result<SyncReport> {
        let cipher = SyncCipher::from_config(self.store.home(), &self.cfg)?;
        let cursor = load_cursor_state(self.store.home());
        let local_keys = list_local_segment_keys(self.store.store_dir())?;
        let local_snap_id = self.store.latest_local_snapshot()?.map(|m| m.snapshot_id);
        let concurrency = self.cfg.pull_concurrency.max(1);

        // Step 0: Cheap change-only detection when scheduled (not forced).
        if !force
            && !cursor.needs_snapshot_publish
            && local_snap_id == cursor.last_local_snapshot_id
            && self.store.wal_op_count() == 0
            && cursor.remote_url == remote.remote_url()
            && cursor.branch == remote.branch()
            && cursor.cipher == cipher.name()
            && cursor.last_remote_head.is_some()
            && local_keys == cursor.last_synced_segments
        {
            let probe_head = remote.probe_remote_head()?;
            if probe_head == cursor.last_remote_head {
                let now = now_utc_rfc3339();
                return Ok(SyncReport {
                    noop: true,
                    remote_head: probe_head,
                    snapshot_id: cursor.last_snapshot_id,
                    synced_at: now,
                    ..Default::default()
                });
            }
        }

        // Step 1: Seal any pending WAL into an immutable content-addressed segment.
        let _ = self.store.seal_wal()?;

        // Step 2: Fetch & hard-reset the isolated remote mirror.
        let mut remote_head = remote.fetch_and_reset()?;

        // Step 3: Validate remote protocol & cipher compatibility.
        let mut effective_manifest = verify_or_build_manifest(remote, &cipher)?;

        // Step 4: Bootstrap from remote snapshot (if needed) or pull missing incremental segments.
        let initial_pull = pull_or_bootstrap(&self.store, remote, &cipher, &effective_manifest, concurrency)?;
        let mut pulled_segments = initial_pull.pulled_segments;
        let mut ops_applied = initial_pull.ops_applied;
        let mut graph_changed = initial_pull.graph_changed;
        let mut replica_rotated = initial_pull.replica_rotated;
        let mut snapshot_bootstrapped = initial_pull.snapshot_bootstrapped;
        let mut needs_snapshot_publish = initial_pull.needs_snapshot_publish;
        let mut remote_covered_frontier = initial_pull.remote_covered_frontier;
        let mut active_snapshot_id = initial_pull
            .snapshot_id
            .or_else(|| effective_manifest.latest_snapshot.clone());

        // Step 5: Push local segments absent on remote (and > covered_frontier) with CAS retry.
        let mut pushed_segments = 0usize;
        let mut push_retries = 0usize;
        let mut confirmed_synced_keys = BTreeSet::new();
        for attempt in 0..MAX_PUSH_RETRIES {
            let (uploads, snapshot_keys) =
                collect_pending_uploads(&self.store, remote, &cipher, &remote_covered_frontier)?;
            let commit_msg = format!(
                "sync({}): +{} segment(s)",
                self.store.replica().replica_id,
                uploads.len()
            );
            match remote.push_segments(&effective_manifest, &uploads, &commit_msg)? {
                PushOutcome::Pushed { count, head } => {
                    pushed_segments = count;
                    remote_head = head;
                    confirmed_synced_keys = snapshot_keys;
                    break;
                }
                PushOutcome::NothingToPush => {
                    confirmed_synced_keys = snapshot_keys;
                    break;
                }
                PushOutcome::NonFastForward => {
                    push_retries += 1;
                    if attempt + 1 == MAX_PUSH_RETRIES {
                        return Err(anyhow!(
                            "remote push rejected after {} retries (concurrent non-fast-forward updates)",
                            MAX_PUSH_RETRIES
                        ));
                    }
                    remote_head = remote.fetch_and_reset()?;
                    effective_manifest = verify_or_build_manifest(remote, &cipher)?;
                    let retry_pull = pull_or_bootstrap(
                        &self.store,
                        remote,
                        &cipher,
                        &effective_manifest,
                        concurrency)?;
                    pulled_segments += retry_pull.pulled_segments;
                    ops_applied += retry_pull.ops_applied;
                    graph_changed |= retry_pull.graph_changed;
                    replica_rotated |= retry_pull.replica_rotated;
                    snapshot_bootstrapped |= retry_pull.snapshot_bootstrapped;
                    needs_snapshot_publish |= retry_pull.needs_snapshot_publish;
                    remote_covered_frontier = retry_pull.remote_covered_frontier;
                    if retry_pull.snapshot_id.is_some() {
                        active_snapshot_id = retry_pull.snapshot_id;
                    }
                }
            }
        }

        // Step 5a/5b: Reconcile unpublished local compacted state onto remote (fail-closed)
        // OR run optional threshold-triggered automatic background compaction.
        let mut compacted = false;
        let mut last_compacted_at = cursor.last_compacted_at.clone();
        if needs_snapshot_publish {
            let comp_rep = self.execute_remote_compaction_locked(
                remote,
                &cipher,
                remote_head.clone(),
                false,
            )?;
            compacted = true;
            remote_head = comp_rep.remote_head;
            active_snapshot_id = Some(comp_rep.snapshot_id);
            last_compacted_at = Some(comp_rep.compacted_at);
        } else if self.should_auto_compact(remote, last_compacted_at.as_deref()) {
            match self.execute_remote_compaction_locked(
                remote,
                &cipher,
                remote_head.clone(),
                false,
            ) {
                Ok(comp_rep) => {
                    compacted = true;
                    remote_head = comp_rep.remote_head;
                    active_snapshot_id = Some(comp_rep.snapshot_id);
                    last_compacted_at = Some(comp_rep.compacted_at);
                }
                Err(err) => {
                    tracing::warn!("automatic background remote compaction failed: {}", err);
                }
            }
        }

        // Step 6: Persist sync cursor state atomically, acknowledging only segments
        // confirmed synced by this pass (any segment sealed concurrently mid-push stays unacked).
        let synced_at = now_utc_rfc3339();
        let final_local_keys =
            filter_confirmed_local_keys(self.store.store_dir(), &confirmed_synced_keys)?;
        let final_local_snap_id = self.store.latest_local_snapshot()?.map(|m| m.snapshot_id);
        let new_cursor = SyncCursorState {
            remote_url: remote.remote_url().to_string(),
            branch: remote.branch().to_string(),
            cipher: cipher.name().to_string(),
            last_remote_head: remote_head.clone(),
            last_synced_segments: final_local_keys,
            last_sync_at: Some(synced_at.clone()),
            last_compacted_at,
            last_snapshot_id: active_snapshot_id.clone(),
            last_local_snapshot_id: final_local_snap_id,
            needs_snapshot_publish: false,
        };
        save_cursor_state(self.store.home(), &new_cursor)?;

        Ok(SyncReport {
            noop: false,
            pushed_segments,
            pulled_segments,
            ops_applied,
            graph_changed,
            replica_rotated,
            push_retries,
            snapshot_bootstrapped,
            snapshot_id: active_snapshot_id,
            compacted,
            remote_head,
            synced_at,
        })
    }

    pub fn compact_with_remote(
        &self,
        remote: &dyn ControlPlaneRemote,
        prune_now: bool,
    ) -> Result<CompactReport> {
        let cipher = SyncCipher::from_config(self.store.home(), &self.cfg)?;
        let concurrency = self.cfg.pull_concurrency.max(1);

        // First reconcile any unsealed WAL, remote updates, and local pending uploads
        let _ = self.store.seal_wal()?;
        let mut remote_head = remote.fetch_and_reset()?;
        let mut effective_manifest = verify_or_build_manifest(remote, &cipher)?;
        let mut remote_covered_frontier =
            pull_or_bootstrap(&self.store, remote, &cipher, &effective_manifest, concurrency)?
                .remote_covered_frontier;

        let mut confirmed_synced_keys = BTreeSet::new();
        for attempt in 0..MAX_PUSH_RETRIES {
            let (uploads, snapshot_keys) =
                collect_pending_uploads(&self.store, remote, &cipher, &remote_covered_frontier)?;
            if uploads.is_empty() {
                confirmed_synced_keys = snapshot_keys;
                break;
            }
            let msg = format!(
                "sync({}): +{} segment(s) pre-compact",
                self.store.replica().replica_id,
                uploads.len()
            );
            match remote.push_segments(&effective_manifest, &uploads, &msg)? {
                PushOutcome::Pushed { head, .. } => {
                    remote_head = head;
                    confirmed_synced_keys = snapshot_keys;
                    break;
                }
                PushOutcome::NothingToPush => {
                    confirmed_synced_keys = snapshot_keys;
                    break;
                }
                PushOutcome::NonFastForward if attempt + 1 < MAX_PUSH_RETRIES => {
                    remote_head = remote.fetch_and_reset()?;
                    effective_manifest = verify_or_build_manifest(remote, &cipher)?;
                    remote_covered_frontier =
                        pull_or_bootstrap(&self.store, remote, &cipher, &effective_manifest, concurrency)?
                            .remote_covered_frontier;
                }
                PushOutcome::NonFastForward => {
                    return Err(anyhow!(
                        "pre-compaction push rejected after {} retries",
                        MAX_PUSH_RETRIES
                    ));
                }
            }
        }

        let rep = self.execute_remote_compaction_locked(remote, &cipher, remote_head, prune_now)?;
        let prev_cursor = load_cursor_state(self.store.home());
        let final_local_keys =
            filter_confirmed_local_keys(self.store.store_dir(), &confirmed_synced_keys)?;
        let new_cursor = SyncCursorState {
            remote_url: remote.remote_url().to_string(),
            branch: remote.branch().to_string(),
            cipher: cipher.name().to_string(),
            last_remote_head: rep.remote_head.clone(),
            last_synced_segments: final_local_keys,
            last_sync_at: Some(rep.compacted_at.clone()).or(prev_cursor.last_sync_at),
            last_compacted_at: Some(rep.compacted_at.clone()),
            last_snapshot_id: Some(rep.snapshot_id.clone()),
            last_local_snapshot_id: Some(rep.snapshot_id.clone()),
            needs_snapshot_publish: false,
        };
        save_cursor_state(self.store.home(), &new_cursor)?;
        Ok(rep)
    }

    fn should_auto_compact(
        &self,
        remote: &dyn ControlPlaneRemote,
        last_compacted_at: Option<&str>,
    ) -> bool {
        if self.cfg.compact_min_segments == 0
            || !compact_interval_elapsed(last_compacted_at, self.cfg.compact_min_interval_secs)
        {
            return false;
        }
        remote
            .list_segments()
            .map(|segs| segs.len() >= self.cfg.compact_min_segments)
            .unwrap_or(false)
    }

    fn execute_remote_compaction_locked(
        &self,
        remote: &dyn ControlPlaneRemote,
        cipher: &SyncCipher,
        mut expected_head: Option<String>,
        prune_now: bool,
    ) -> Result<CompactReport> {
        let concurrency = self.cfg.pull_concurrency.max(1);
        let mut push_retries = 0usize;

        for attempt in 0..MAX_PUSH_RETRIES {
            let staged = self
                .store
                .stage_local_snapshot(self.cfg.compact_retention_days)?;
            let snap_manifest = &staged.manifest;

            let push_attempt_res = (|| -> Result<(PushOutcome, usize, usize)> {
                let remote_existing_chunks: HashSet<String> =
                    remote.list_snapshot_chunks()?.into_iter().collect();
                let mut active_remote_chunk_filenames =
                    Vec::with_capacity(snap_manifest.chunks.len());
                let mut upload_chunks = Vec::new();

                for ch in &snap_manifest.chunks {
                    let remote_cname = cipher.remote_chunk_name(&ch.blake3_hash);
                    active_remote_chunk_filenames.push(remote_cname.clone());
                    if !remote_existing_chunks.contains(&remote_cname) {
                        let plain_zst = fs::read(SnapshotManager::chunk_path(
                            self.store.store_dir(),
                            &ch.blake3_hash,
                        ))?;
                        let aad = format!("snapshots/chunks/{}.chunk.zst", ch.blake3_hash);
                        let wire = cipher.encode_segment(&aad, &plain_zst)?;
                        upload_chunks.push((remote_cname, wire));
                    }
                }

                let remote_manifest_filename =
                    cipher.remote_snapshot_manifest_name(&snap_manifest.snapshot_id);
                let snap_json = serde_json::to_vec_pretty(snap_manifest)?;
                let snap_aad = format!("snapshots/manifests/{}.json", snap_manifest.snapshot_id);
                let snap_wire = cipher.encode_segment(&snap_aad, &snap_json)?;

                let chunks_uploaded = upload_chunks.len();
                let gc_grace_secs = if prune_now {
                    0
                } else {
                    self.cfg.compact_gc_grace_secs
                };
                let snap_upload = SnapshotUpload {
                    snapshot_id: snap_manifest.snapshot_id.clone(),
                    remote_manifest_filename,
                    manifest_bytes: snap_wire,
                    chunks: upload_chunks,
                    active_remote_chunk_filenames,
                    gc_grace_secs,
                };

                let next_manifest = SyncManifest {
                    protocol_v: SYNC_PROTOCOL_VERSION,
                    cipher: cipher.name().to_string(),
                    key_fingerprint: cipher.key_fingerprint(),
                    latest_snapshot: Some(snap_manifest.snapshot_id.clone()),
                    created_at: now_utc_rfc3339(),
                };

                let remote_segs = remote.list_segments()?;
                let delete_rels = select_segments_for_remote_gc(
                    &remote_segs,
                    cipher,
                    &snap_manifest.covered_frontier,
                    gc_grace_secs,
                );

                let commit_msg = format!(
                    "compact({}): {} (-{} segs)",
                    self.store.replica().replica_id,
                    snap_manifest.snapshot_id,
                    delete_rels.len()
                );

                let out = remote.push_compaction(
                    expected_head.as_deref(),
                    &next_manifest,
                    &snap_upload,
                    &delete_rels,
                    &commit_msg,
                )?;
                Ok((out, chunks_uploaded, delete_rels.len()))
            })();

            let (out, chunks_uploaded, remote_deleted) = match push_attempt_res {
                Ok(v) => v,
                Err(err) => {
                    self.store.abort_staged_snapshot(&staged.manifest.snapshot_id);
                    return Err(err);
                }
            };

            match out {
                PushOutcome::Pushed { .. } | PushOutcome::NothingToPush => {
                    let final_head = match out {
                        PushOutcome::Pushed { head: Some(h), .. } => Some(h),
                        _ => expected_head,
                    };
                    let local_rep = self.store.activate_staged_snapshot(&staged)?;
                    return Ok(CompactReport {
                        local_only: false,
                        snapshot_id: local_rep.snapshot_id,
                        chunks_total: local_rep.chunks_total,
                        chunks_uploaded,
                        compressed_bytes: local_rep.compressed_bytes,
                        covered_replicas: local_rep.covered_replicas,
                        local_segments_pruned: local_rep.covered_segments_pruned,
                        remote_segments_deleted: remote_deleted,
                        expired_rows_pruned: local_rep.expired_rows_pruned,
                        push_retries,
                        remote_head: final_head,
                        compacted_at: now_utc_rfc3339(),
                        warnings: local_rep.warnings,
                    });
                }
                PushOutcome::NonFastForward if attempt + 1 < MAX_PUSH_RETRIES => {
                    self.store.abort_staged_snapshot(&staged.manifest.snapshot_id);
                    push_retries += 1;
                    expected_head = remote.fetch_and_reset()?;
                    let refreshed = verify_or_build_manifest(remote, cipher)?;
                    let _ = pull_or_bootstrap(
                        &self.store,
                        remote,
                        cipher,
                        &refreshed,
                        concurrency,
                    )?;
                }
                PushOutcome::NonFastForward => {
                    self.store.abort_staged_snapshot(&staged.manifest.snapshot_id);
                }
            }
        }
        Err(anyhow!(
            "remote compaction rejected after {} retries (concurrent updates)",
            MAX_PUSH_RETRIES
        ))
    }
}

struct PullStats {
    pulled_segments: usize,
    ops_applied: usize,
    graph_changed: bool,
    replica_rotated: bool,
    snapshot_bootstrapped: bool,
    snapshot_id: Option<String>,
    needs_snapshot_publish: bool,
    remote_covered_frontier: BTreeMap<String, u64>,
}

fn verify_or_build_manifest(
    remote: &dyn ControlPlaneRemote,
    cipher: &SyncCipher,
) -> Result<SyncManifest> {
    if let Some(manifest) = remote.read_manifest()? {
        if manifest.protocol_v > SYNC_PROTOCOL_VERSION {
            return Err(anyhow!(
                "remote sync protocol version {} is newer than supported version {}",
                manifest.protocol_v,
                SYNC_PROTOCOL_VERSION
            ));
        }
        if manifest.cipher != cipher.name() {
            return Err(anyhow!(
                "remote sync cipher '{}' does not match local config '{}'",
                manifest.cipher,
                cipher.name()
            ));
        }
        if manifest.key_fingerprint != cipher.key_fingerprint() {
            return Err(anyhow!(
                "remote sync encryption key fingerprint mismatch (wrong sync key)"
            ));
        }
        return Ok(manifest);
    }
    Ok(SyncManifest {
        protocol_v: SYNC_LEGACY_PROTOCOL_VERSION,
        cipher: cipher.name().to_string(),
        key_fingerprint: cipher.key_fingerprint(),
        latest_snapshot: None,
        created_at: now_utc_rfc3339(),
    })
}

fn frontier_covers(
    local_frontier: &BTreeMap<String, u64>,
    target: &BTreeMap<String, u64>,
) -> bool {
    target
        .iter()
        .all(|(rep, seq)| local_frontier.get(rep).copied().unwrap_or(0) >= *seq)
}

fn read_and_verify_remote_snapshot_manifest(
    remote: &dyn ControlPlaneRemote,
    cipher: &SyncCipher,
    snapshot_id: &str,
) -> Result<SnapshotManifest> {
    let remote_name = cipher.remote_snapshot_manifest_name(snapshot_id);
    let wire = remote.read_snapshot_manifest(&remote_name)?;
    let aad = format!("snapshots/manifests/{}.json", snapshot_id);
    let plain = cipher.decode_segment(&aad, &wire)?;
    let parsed: SnapshotManifest =
        serde_json::from_slice(&plain).context("parse decrypted remote snapshot manifest")?;
    if parsed.snapshot_id != snapshot_id {
        return Err(anyhow!(
            "remote snapshot manifest id mismatch: expected '{}', got '{}'",
            snapshot_id,
            parsed.snapshot_id
        ));
    }
    if parsed.format_v > SNAPSHOT_FORMAT_VERSION {
        return Err(anyhow!(
            "remote snapshot format_v {} is newer than supported {}",
            parsed.format_v,
            SNAPSHOT_FORMAT_VERSION
        ));
    }
    Ok(parsed)
}

fn find_unpublished_local_snapshot<'a>(
    local_snap: &'a Option<SnapshotManifest>,
    remote_snap: &SnapshotManifest,
) -> Option<&'a SnapshotManifest> {
    local_snap.as_ref().filter(|ls| {
        !ls.covered_frontier.is_empty()
            && !frontier_covers(&remote_snap.covered_frontier, &ls.covered_frontier)
    })
}

fn pull_or_bootstrap(
    store: &Store,
    remote: &dyn ControlPlaneRemote,
    cipher: &SyncCipher,
    manifest: &SyncManifest,
    concurrency: usize,
) -> Result<PullStats> {
    let local_frontier = store.applied_frontier()?;
    let local_snap = store.latest_local_snapshot()?;
    let local_snap_id = local_snap.as_ref().map(|m| m.snapshot_id.as_str());
    let mut needs_snapshot_publish = false;
    let mut remote_covered_frontier = BTreeMap::new();

    if let Some(ref snap_id) = manifest.latest_snapshot {
        if local_snap_id != Some(snap_id.as_str()) {
            let remote_snap = read_and_verify_remote_snapshot_manifest(remote, cipher, snap_id)?;
            let unpublished_local = find_unpublished_local_snapshot(&local_snap, &remote_snap);
            if !frontier_covers(&local_frontier, &remote_snap.covered_frontier) {
                return bootstrap_from_remote_snapshot(
                    store,
                    remote,
                    cipher,
                    &remote_snap,
                    unpublished_local,
                    &local_frontier,
                    concurrency,
                );
            }
            needs_snapshot_publish = unpublished_local.is_some();
            remote_covered_frontier = remote_snap.covered_frontier;
        } else {
            remote_covered_frontier = local_snap
                .as_ref()
                .expect("matched local snapshot id")
                .covered_frontier
                .clone();
        }
    } else {
        needs_snapshot_publish = local_snap
            .as_ref()
            .is_some_and(|ls| !ls.covered_frontier.is_empty());
    }

    match pull_missing_segments(store, remote, cipher, concurrency) {
        Ok(mut stats) => {
            stats.needs_snapshot_publish = needs_snapshot_publish;
            stats.remote_covered_frontier = remote_covered_frontier;
            Ok(stats)
        }
        Err(e) => {
            // In-flight compaction fallback: if an old segment was GC'd mid-pull, refresh manifest & fast-forward
            let msg = e.to_string().to_lowercase();
            if msg.contains("not found") || msg.contains("notfound") {
                let _ = remote.fetch_and_reset()?;
                let refreshed = verify_or_build_manifest(remote, cipher)?;
                if let Some(ref snap_id) = refreshed.latest_snapshot {
                    let remote_snap =
                        read_and_verify_remote_snapshot_manifest(remote, cipher, snap_id)?;
                    let unpublished_local =
                        find_unpublished_local_snapshot(&local_snap, &remote_snap);
                    return bootstrap_from_remote_snapshot(
                        store,
                        remote,
                        cipher,
                        &remote_snap,
                        unpublished_local,
                        &local_frontier,
                        concurrency,
                    );
                }
            }
            Err(e)
        }
    }
}

fn bootstrap_from_remote_snapshot(
    store: &Store,
    remote: &dyn ControlPlaneRemote,
    cipher: &SyncCipher,
    remote_snap: &SnapshotManifest,
    unpublished_local_snap: Option<&SnapshotManifest>,
    local_frontier: &BTreeMap<String, u64>,
    concurrency: usize,
) -> Result<PullStats> {
    let my_rep = store.replica().replica_id;
    let my_local_seq = local_frontier.get(&my_rep).copied().unwrap_or(0);
    let my_remote_cov = remote_snap
        .covered_frontier
        .get(&my_rep)
        .copied()
        .unwrap_or(0);
    let mut replica_rotated = false;
    if my_remote_cov > my_local_seq {
        store.rotate_replica_id()?;
        replica_rotated = true;
    }

    // 1. Download missing or locally corrupted chunks concurrently
    let mut missing_hashes = Vec::new();
    let mut missing_remote_names = Vec::new();
    for ch in &remote_snap.chunks {
        if !SnapshotManager::has_valid_local_chunk(store.store_dir(), &ch.blake3_hash) {
            missing_hashes.push(ch.blake3_hash.clone());
            missing_remote_names.push(cipher.remote_chunk_name(&ch.blake3_hash));
        }
    }
    let raw_wires = remote.read_snapshot_chunks_batch(&missing_remote_names, concurrency)?;
    let mut downloaded_chunks = Vec::with_capacity(raw_wires.len());
    for (hash, wire) in missing_hashes.into_iter().zip(raw_wires) {
        let aad = format!("snapshots/chunks/{}.chunk.zst", hash);
        let plain_zst = cipher.decode_segment(&aad, &wire)?;
        let actual_hash = blake3::hash(&plain_zst).to_hex().to_string();
        if actual_hash != hash {
            return Err(anyhow!(
                "remote snapshot chunk '{}' failed BLAKE3 integrity check (got {})",
                hash,
                actual_hash
            ));
        }
        downloaded_chunks.push((hash, plain_zst));
    }

    // 2. Download any remote tail segments after snapshot.covered_frontier without applying yet
    let (tail_downloaded, tail_rotated) = download_missing_segment_files(
        store,
        remote,
        cipher,
        &remote_snap.covered_frontier,
        concurrency)?;
    replica_rotated |= tail_rotated;

    // 3. Reconcile divergent local compacted snapshot if present; otherwise fast-forward restore
    let (restore, needs_snapshot_publish) = match unpublished_local_snap {
        Some(local_snap) => (
            store.merge_remote_snapshot(remote_snap, &downloaded_chunks, local_snap, true)?,
            true,
        ),
        None => (
            store.restore_from_remote_snapshot(remote_snap, &downloaded_chunks, true)?,
            false,
        ),
    };

    Ok(PullStats {
        pulled_segments: tail_downloaded.len(),
        ops_applied: restore.rows_loaded + restore.tail_ops_applied,
        graph_changed: true,
        replica_rotated,
        snapshot_bootstrapped: true,
        snapshot_id: Some(restore.snapshot_id),
        needs_snapshot_publish,
        remote_covered_frontier: remote_snap.covered_frontier.clone(),
    })
}

fn download_missing_segment_files(
    store: &Store,
    remote: &dyn ControlPlaneRemote,
    cipher: &SyncCipher,
    covered_frontier: &BTreeMap<String, u64>,
    concurrency: usize,
) -> Result<(Vec<PathBuf>, bool)> {
    let remote_entries = remote.list_segments()?;
    let local_segs = OpLogManager::list_sealed_segments(store.store_dir())?;
    let local_set: HashSet<(String, String)> = local_segs
        .into_iter()
        .map(|s| (s.replica_id, s.filename))
        .collect();

    let my_replica_id = store.replica().replica_id;
    let mut mapped_missing = Vec::new();
    let mut clone_fork_detected = false;

    for entry in remote_entries {
        let Some(raw_local_name) = cipher.local_filename(&entry.filename) else {
            return Err(anyhow!(
                "remote segment '{}' does not match configured cipher '{}'",
                entry.rel_path,
                cipher.name()
            ));
        };
        let local_name = raw_local_name.to_string();
        validate_segment_component(&entry.replica_id)?;
        validate_segment_component(&local_name)?;

        let (seg_seq, expected_hash) = match (
            extract_seq_from_seg_name(&local_name),
            extract_hash_from_seg_name(&local_name),
        ) {
            (Some(s), Some(h)) => (s, h.to_string()),
            _ => {
                return Err(anyhow!(
                    "remote segment '{}' missing sequence prefix or blake3 hash suffix",
                    local_name
                ));
            }
        };
        let covered_seq = covered_frontier.get(&entry.replica_id).copied().unwrap_or(0);
        if seg_seq <= covered_seq {
            continue;
        }
        if local_set.contains(&(entry.replica_id.clone(), local_name.clone())) {
            continue;
        }
        if entry.replica_id == my_replica_id {
            clone_fork_detected = true;
        }
        mapped_missing.push((entry, local_name, expected_hash));
    }

    let mut replica_rotated = false;
    if clone_fork_detected {
        store.rotate_replica_id()?;
        replica_rotated = true;
    }

    if mapped_missing.is_empty() {
        return Ok((Vec::new(), replica_rotated));
    }

    let rel_paths: Vec<String> = mapped_missing
        .iter()
        .map(|(e, _, _)| e.rel_path.clone())
        .collect();
    let wire_batches = remote.read_segments_batch(&rel_paths, concurrency)?;

    let mut validated = Vec::with_capacity(mapped_missing.len());
    for ((entry, local_name, expected_hash), wire_bytes) in
        mapped_missing.into_iter().zip(wire_batches)
    {
        let aad = format!("ops/{}/{}", entry.replica_id, local_name);
        let plain_zst = cipher.decode_segment(&aad, &wire_bytes)?;
        let actual_hash = blake3::hash(&plain_zst).to_hex()[..16].to_string();
        if actual_hash != expected_hash {
            return Err(anyhow!(
                "remote segment '{}' failed BLAKE3 integrity check (expected {}, got {})",
                entry.rel_path,
                expected_hash,
                actual_hash
            ));
        }
        validated.push((entry.replica_id, local_name, plain_zst));
    }

    let mut downloaded_paths = Vec::with_capacity(validated.len());
    for (replica_id, local_name, plain_zst) in validated {
        let target_dir = store.store_dir().join("ops").join(&replica_id);
        fs::create_dir_all(&target_dir)?;
        let target_path = target_dir.join(&local_name);
        kernel_store::replica::atomic_write_bytes(&target_path, &plain_zst)?;
        downloaded_paths.push(target_path);
    }

    Ok((downloaded_paths, replica_rotated))
}

fn pull_missing_segments(
    store: &Store,
    remote: &dyn ControlPlaneRemote,
    cipher: &SyncCipher,
    concurrency: usize,
) -> Result<PullStats> {
    let snap_covered_frontier = store
        .latest_local_snapshot()?
        .map(|m| m.covered_frontier)
        .unwrap_or_default();
    let (downloaded_paths, replica_rotated) = download_missing_segment_files(
        store,
        remote,
        cipher,
        &snap_covered_frontier,
        concurrency,
    )?;

    let ingest = store.ingest_unapplied_local_segments()?;
    let pulled_segments = downloaded_paths.len().max(ingest.segments_ingested);
    Ok(PullStats {
        pulled_segments,
        ops_applied: ingest.ops_applied,
        graph_changed: ingest.graph_changed,
        replica_rotated,
        snapshot_bootstrapped: false,
        snapshot_id: None,
        needs_snapshot_publish: false,
        remote_covered_frontier: BTreeMap::new(),
    })
}

fn filter_confirmed_local_keys(
    store_dir: &Path,
    confirmed: &BTreeSet<String>,
) -> Result<Vec<String>> {
    Ok(list_local_segment_keys(store_dir)?
        .into_iter()
        .filter(|k| confirmed.contains(k))
        .collect())
}

fn collect_pending_uploads(
    store: &Store,
    remote: &dyn ControlPlaneRemote,
    cipher: &SyncCipher,
    remote_covered_frontier: &BTreeMap<String, u64>,
) -> Result<(Vec<PendingUpload>, BTreeSet<String>)> {
    let remote_entries = remote.list_segments()?;
    let remote_set: HashSet<(String, String)> = remote_entries
        .into_iter()
        .map(|e| (e.replica_id, e.filename))
        .collect();

    let mut covered_frontier = store
        .latest_local_snapshot()?
        .map(|m| m.covered_frontier)
        .unwrap_or_default();
    for (rep, &seq) in remote_covered_frontier {
        let cur = covered_frontier.entry(rep.clone()).or_insert(0);
        *cur = (*cur).max(seq);
    }

    let local_segs = OpLogManager::list_sealed_segments(store.store_dir())?;
    let mut synced_snapshot = BTreeSet::new();
    let mut uploads = Vec::new();
    for seg in local_segs {
        synced_snapshot.insert(format!("{}/{}", seg.replica_id, seg.filename));
        let covered_seq = covered_frontier.get(&seg.replica_id).copied().unwrap_or(0);
        if extract_seq_from_seg_name(&seg.filename).is_some_and(|seq| seq <= covered_seq) {
            continue;
        }
        let remote_name = cipher.remote_filename(&seg.filename);
        if remote_set.contains(&(seg.replica_id.clone(), remote_name.clone())) {
            continue;
        }
        let plain_zst = fs::read(&seg.path)?;
        let aad = format!("ops/{}/{}", seg.replica_id, seg.filename);
        let bytes = cipher.encode_segment(&aad, &plain_zst)?;
        uploads.push(PendingUpload {
            replica_id: seg.replica_id,
            remote_filename: remote_name,
            bytes,
        });
    }
    Ok((uploads, synced_snapshot))
}

fn select_segments_for_remote_gc(
    remote_entries: &[RemoteSegmentEntry],
    cipher: &SyncCipher,
    covered_frontier: &BTreeMap<String, u64>,
    grace_secs: u64,
) -> Vec<String> {
    let now_ms = Utc::now().timestamp_millis();
    let grace_ms = (grace_secs as i64).saturating_mul(1000);
    let mut out = Vec::new();
    for entry in remote_entries {
        let Some(local_name) = cipher.local_filename(&entry.filename) else {
            continue;
        };
        let Some(seq) = extract_seq_from_seg_name(local_name) else {
            continue;
        };
        let covered_seq = covered_frontier.get(&entry.replica_id).copied().unwrap_or(0);
        if seq > covered_seq {
            continue;
        }
        if grace_ms > 0 {
            if let Some(mod_ms) = entry.modified_ms {
                if now_ms.saturating_sub(mod_ms) < grace_ms {
                    continue;
                }
            }
        }
        out.push(entry.rel_path.clone());
    }
    out
}

fn compact_interval_elapsed(last_compacted_at: Option<&str>, min_interval_secs: u64) -> bool {
    if let Some(ts) = last_compacted_at {
        if let Ok(prev_dt) = DateTime::parse_from_rfc3339(ts) {
            let elapsed = (Utc::now() - prev_dt.with_timezone(&Utc))
                .num_seconds()
                .max(0) as u64;
            if elapsed < min_interval_secs {
                return false;
            }
        }
    }
    true
}

fn list_local_segment_keys(store_dir: &Path) -> Result<Vec<String>> {
    let segs = OpLogManager::list_sealed_segments(store_dir)?;
    Ok(segs
        .into_iter()
        .map(|s| format!("{}/{}", s.replica_id, s.filename))
        .collect())
}

fn cursor_state_path(home: &Path) -> PathBuf {
    home.join("sync").join("state.json")
}

pub fn load_cursor_state(home: &Path) -> SyncCursorState {
    let path = cursor_state_path(home);
    if let Ok(raw) = fs::read_to_string(&path) {
        if let Ok(state) = serde_json::from_str::<SyncCursorState>(&raw) {
            return state;
        }
    }
    SyncCursorState::default()
}

pub fn save_cursor_state(home: &Path, state: &SyncCursorState) -> Result<()> {
    let path = cursor_state_path(home);
    kernel_store::replica::atomic_write_json(&path, state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_segments_for_remote_gc_covers_cipher_seq_frontier_and_grace_window() {
        let cipher = SyncCipher::None;
        let now_ms = Utc::now().timestamp_millis();
        let mut frontier = BTreeMap::new();
        frontier.insert("rep_a".to_string(), 5);

        let entries = vec![
            RemoteSegmentEntry {
                rel_path: "ops/rep_a/00000001-0123456789abcdef.seg.zst.enc".into(),
                replica_id: "rep_a".into(),
                filename: "00000001-0123456789abcdef.seg.zst.enc".into(),
                modified_ms: Some(now_ms - 900_000),
            },
            RemoteSegmentEntry {
                rel_path: "ops/rep_a/notaseq.seg.zst".into(),
                replica_id: "rep_a".into(),
                filename: "notaseq.seg.zst".into(),
                modified_ms: Some(now_ms - 900_000),
            },
            RemoteSegmentEntry {
                rel_path: "ops/rep_a/00000006-0123456789abcdef.seg.zst".into(),
                replica_id: "rep_a".into(),
                filename: "00000006-0123456789abcdef.seg.zst".into(),
                modified_ms: Some(now_ms - 900_000),
            },
            RemoteSegmentEntry {
                rel_path: "ops/rep_a/00000004-0123456789abcdef.seg.zst".into(),
                replica_id: "rep_a".into(),
                filename: "00000004-0123456789abcdef.seg.zst".into(),
                modified_ms: Some(now_ms),
            },
            RemoteSegmentEntry {
                rel_path: "ops/rep_a/00000003-0123456789abcdef.seg.zst".into(),
                replica_id: "rep_a".into(),
                filename: "00000003-0123456789abcdef.seg.zst".into(),
                modified_ms: Some(now_ms - 900_000),
            },
            RemoteSegmentEntry {
                rel_path: "ops/rep_a/00000002-0123456789abcdef.seg.zst".into(),
                replica_id: "rep_a".into(),
                filename: "00000002-0123456789abcdef.seg.zst".into(),
                modified_ms: None,
            },
        ];

        let gc = select_segments_for_remote_gc(&entries, &cipher, &frontier, 600);
        let expected = vec![
            "ops/rep_a/00000003-0123456789abcdef.seg.zst".to_string(),
            "ops/rep_a/00000002-0123456789abcdef.seg.zst".to_string(),
        ];
        assert_eq!(gc, expected);
        let gc_now = select_segments_for_remote_gc(&entries, &cipher, &frontier, 0);
        assert_eq!(gc_now.len(), 3);
    }
}
