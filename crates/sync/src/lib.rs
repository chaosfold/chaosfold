pub mod bundle;
mod compaction;
pub mod crypto;
mod cursor;
pub mod git_remote;
pub mod opendal_remote;
mod pull;
pub mod transport;

pub use cursor::{load_cursor_state, save_cursor_state, SyncCursorState};

use crate::crypto::SyncCipher;
use crate::cursor::{
    compact_interval_elapsed, list_local_segment_keys, ConfirmedSyncedKeys,
};
use crate::git_remote::GitControlPlaneRemote;
use crate::opendal_remote::OpenDalControlPlaneRemote;
use crate::pull::{collect_pending_uploads, pull_or_bootstrap, verify_or_build_manifest, PullStats};
use crate::transport::{ControlPlaneRemote, PushOutcome, SyncManifest};
use anyhow::{anyhow, Context, Result};
use kernel_core::config::SyncConfig;
use kernel_core::models::now_utc_rfc3339;
use kernel_store::oplog::OpLogManager;
use kernel_store::{SnapshotManager, Store};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

pub(crate) const MAX_PUSH_RETRIES: usize = 3;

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

struct PostSyncCursorSnapshot<'a> {
    remote_head: &'a Option<String>,
    synced_at: &'a str,
    last_compacted_at: Option<String>,
    active_snapshot_id: &'a Option<String>,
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
    pub(crate) store: Arc<Store>,
    pub(crate) cfg: SyncConfig,
    shutdown: Option<tokio::sync::watch::Receiver<bool>>,
}

impl SyncEngine {
    pub fn new(store: Arc<Store>, cfg: SyncConfig) -> Self {
        Self {
            store,
            cfg,
            shutdown: None,
        }
    }

    pub fn with_shutdown(mut self, rx: tokio::sync::watch::Receiver<bool>) -> Self {
        self.shutdown = Some(rx);
        self
    }

    fn is_shutting_down(&self) -> bool {
        self.shutdown.as_ref().is_some_and(|rx| *rx.borrow())
    }

    pub fn compact_local_only(store: &Store, retention_days: u32) -> Result<CompactReport> {
        let (_, rep) = store.compact_local(retention_days, true)?;
        let compacted_at = now_utc_rfc3339();
        let mut cursor = load_cursor_state(store.home());
        cursor.protocol_v = crate::transport::SYNC_PROTOCOL_VERSION;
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
                tracing::warn!(
                    "skipping automatic local compaction for {}: {}",
                    space_home.display(),
                    err
                );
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
            Some(manifest) => OpLogManager::list_uncovered_segments_for_manifest(&store_dir, manifest),
            None => OpLogManager::list_sealed_segments(&store_dir),
        };
        match uncovered_res {
            Ok(segs) => segs.len() >= cfg.compact_min_segments,
            Err(err) => {
                tracing::warn!(
                    "failed to inspect local OpLog segments for {}: {}",
                    space_home.display(),
                    err
                );
                false
            }
        }
    }

    pub fn sync_once(&self, force: bool) -> Result<SyncReport> {
        if self.is_shutting_down() {
            return Err(anyhow!("sync cancelled by daemon shutdown"));
        }
        if !self.cfg.enabled || self.cfg.backend == "none" {
            return Err(anyhow!(
                "sync is disabled (run `chaosfold sync init --git <repo-url>` to enable)"
            ));
        }
        match self.cfg.backend.as_str() {
            "git" => {
                let remote = GitControlPlaneRemote::new(self.store.home(), self.cfg.git.clone())?
                    .with_shutdown(self.shutdown.clone());
                self.sync_with_remote(&remote, force)
            }
            "opendal" => {
                let remote = OpenDalControlPlaneRemote::from_store(&self.store, &self.cfg)?
                    .with_shutdown(self.shutdown.clone());
                self.sync_with_remote(&remote, force)
            }
            other => Err(anyhow!(
                "unsupported sync backend '{}' (supported: 'git' | 'opendal')",
                other
            )),
        }
    }

    pub fn compact_once(&self, local_only: bool, prune_now: bool) -> Result<CompactReport> {
        if self.is_shutting_down() {
            return Err(anyhow!("sync cancelled by daemon shutdown"));
        }
        if local_only || !self.cfg.enabled || self.cfg.backend == "none" {
            return Self::compact_local_only(&self.store, self.cfg.compact_retention_days);
        }
        match self.cfg.backend.as_str() {
            "git" => {
                let remote = GitControlPlaneRemote::new(self.store.home(), self.cfg.git.clone())?
                    .with_shutdown(self.shutdown.clone());
                self.compact_with_remote(&remote, prune_now)
            }
            "opendal" => {
                let remote = OpenDalControlPlaneRemote::from_store(&self.store, &self.cfg)?
                    .with_shutdown(self.shutdown.clone());
                self.compact_with_remote(&remote, prune_now)
            }
            other => Err(anyhow!(
                "unsupported sync backend '{}' (supported: 'git' | 'opendal')",
                other
            )),
        }
    }

    fn try_noop_sync_fast_path(
        &self,
        remote: &dyn ControlPlaneRemote,
        cipher: &SyncCipher,
        cursor: &SyncCursorState,
        local_keys: &[String],
        local_snap_id: Option<&str>,
    ) -> Result<Option<SyncReport>> {
        if cursor.protocol_v != crate::transport::SYNC_PROTOCOL_VERSION
            || cursor.needs_snapshot_publish
            || local_snap_id != cursor.last_local_snapshot_id.as_deref()
            || self.store.wal_op_count() != 0
            || cursor.remote_url != remote.remote_url()
            || cursor.branch != remote.branch()
            || cursor.cipher != cipher.name()
            || cursor.key_fingerprint != cipher.key_fingerprint()
            || cursor.last_remote_head.is_none()
            || local_keys != cursor.last_synced_segments.as_slice()
        {
            return Ok(None);
        }
        let probe_head = remote.probe_remote_head()?;
        if probe_head != cursor.last_remote_head {
            return Ok(None);
        }
        Ok(Some(SyncReport {
            noop: true,
            remote_head: probe_head,
            snapshot_id: cursor.last_snapshot_id.clone(),
            synced_at: now_utc_rfc3339(),
            ..Default::default()
        }))
    }
}

struct SyncPublishState {
    remote_head: Option<String>,
    effective_manifest: SyncManifest,
    pull: PullStats,
    pushed_segments: usize,
    push_retries: usize,
    confirmed_synced_keys: BTreeSet<String>,
    compacted: bool,
    active_snapshot_id: Option<String>,
    last_compacted_at: Option<String>,
}

impl SyncEngine {
    fn publish_required_baseline_snapshot(
        &self,
        remote: &dyn ControlPlaneRemote,
        cipher: &SyncCipher,
        state: &mut SyncPublishState,
    ) -> Result<()> {
        let comp_rep = self.execute_remote_compaction_locked(
            remote,
            cipher,
            &mut state.effective_manifest,
            state.remote_head.clone(),
            false,
            &mut state.pull,
        )?;
        state.remote_head = comp_rep.remote_head;
        state.active_snapshot_id = Some(comp_rep.snapshot_id);
        state.last_compacted_at = Some(comp_rep.compacted_at);
        state.compacted = true;
        state.pull.needs_snapshot_publish = false;
        state.pull.remote_snap = self.store.latest_local_snapshot()?;
        Ok(())
    }

    fn init_sync_publish_state(
        &self,
        remote: &dyn ControlPlaneRemote,
        cipher: &SyncCipher,
        cursor: &SyncCursorState,
        concurrency: usize,
    ) -> Result<SyncPublishState> {
        let mut remote_head = remote.fetch_and_reset()?;
        let mut effective_manifest = verify_or_build_manifest(remote, cipher)?;
        let mut pull = pull_or_bootstrap(
            &self.store,
            remote,
            cipher,
            &mut effective_manifest,
            &mut remote_head,
            concurrency,
        )?;
        if cursor.needs_snapshot_publish
            && self
                .store
                .latest_local_snapshot()?
                .as_ref()
                .is_some_and(|m| {
                    kernel_store::FrontierState::manifest_has_covered_history(m)
                        || m.retention.pruned_count > 0
                })
        {
            pull.needs_snapshot_publish = true;
        }
        let active_snapshot_id = pull
            .snapshot_id
            .clone()
            .or_else(|| effective_manifest.latest_snapshot.clone());
        Ok(SyncPublishState {
            remote_head,
            effective_manifest,
            pull,
            pushed_segments: 0,
            push_retries: 0,
            confirmed_synced_keys: BTreeSet::new(),
            compacted: false,
            active_snapshot_id,
            last_compacted_at: cursor.last_compacted_at.clone(),
        })
    }

    /// Unified Snapshot-First publish state machine (`B01-5`): every initial pass AND every
    /// `NonFastForward` retry checks whether a baseline snapshot MUST be published BEFORE pushing
    /// any uncovered tail segments, refreshing authoritative manifest/head/coverage after compaction.
    fn run_snapshot_first_sync_loop(
        &self,
        remote: &dyn ControlPlaneRemote,
        cipher: &SyncCipher,
        cursor: &SyncCursorState,
        concurrency: usize,
    ) -> Result<SyncPublishState> {
        let mut state = self.init_sync_publish_state(remote, cipher, cursor, concurrency)?;

        for attempt in 0..MAX_PUSH_RETRIES {
            if state.pull.needs_snapshot_publish {
                self.publish_required_baseline_snapshot(remote, cipher, &mut state)?;
            }
            let (uploads, snapshot_keys) = collect_pending_uploads(
                &self.store,
                remote,
                cipher,
                state.pull.remote_snap.as_ref(),
            )?;
            let commit_msg = format!(
                "sync({}): +{} segment(s)",
                self.store.replica().replica_id,
                uploads.len()
            );
            match remote.push_segments(&state.effective_manifest, &uploads, &commit_msg)? {
                PushOutcome::Pushed { count, head } => {
                    state.pushed_segments = count;
                    state.remote_head = head;
                    state.confirmed_synced_keys = snapshot_keys;
                    return Ok(state);
                }
                PushOutcome::NothingToPush => {
                    state.confirmed_synced_keys = snapshot_keys;
                    return Ok(state);
                }
                PushOutcome::NonFastForward => {
                    state.push_retries += 1;
                    if attempt + 1 == MAX_PUSH_RETRIES {
                        return Err(anyhow!(
                            "remote push rejected after {} retries (concurrent non-fast-forward updates)",
                            MAX_PUSH_RETRIES
                        ));
                    }
                    state.remote_head = remote.fetch_and_reset()?;
                    state.effective_manifest = verify_or_build_manifest(remote, cipher)?;
                    let retry_pull = pull_or_bootstrap(
                        &self.store,
                        remote,
                        cipher,
                        &mut state.effective_manifest,
                        &mut state.remote_head,
                        concurrency,
                    )?;
                    state.pull.merge_retry(retry_pull);
                    state.active_snapshot_id = state
                        .pull
                        .snapshot_id
                        .clone()
                        .or_else(|| state.effective_manifest.latest_snapshot.clone());
                }
            }
        }
        Ok(state)
    }

    fn maybe_run_auto_compaction(
        &self,
        remote: &dyn ControlPlaneRemote,
        cipher: &SyncCipher,
        state: &mut SyncPublishState,
    ) {
        if state.compacted
            || !self.should_auto_compact(remote, state.last_compacted_at.as_deref())
        {
            return;
        }
        match self.execute_remote_compaction_locked(
            remote,
            cipher,
            &mut state.effective_manifest,
            state.remote_head.clone(),
            false,
            &mut state.pull,
        ) {
            Ok(comp_rep) => {
                state.remote_head = comp_rep.remote_head;
                state.active_snapshot_id = Some(comp_rep.snapshot_id);
                state.last_compacted_at = Some(comp_rep.compacted_at);
                state.compacted = true;
            }
            Err(err) => {
                tracing::warn!("automatic background remote compaction failed: {}", err);
            }
        }
    }

    fn persist_post_sync_cursor(
        &self,
        remote: &dyn ControlPlaneRemote,
        cipher: &SyncCipher,
        confirmed_synced_keys: &ConfirmedSyncedKeys,
        snapshot: PostSyncCursorSnapshot<'_>,
    ) -> Result<()> {
        let final_local_keys = confirmed_synced_keys.filter_local_keys(self.store.store_dir())?;
        let final_local_snap_id = self.store.latest_local_snapshot()?.map(|m| m.snapshot_id);
        let new_cursor = SyncCursorState {
            protocol_v: crate::transport::SYNC_PROTOCOL_VERSION,
            remote_url: remote.remote_url().to_string(),
            branch: remote.branch().to_string(),
            cipher: cipher.name().to_string(),
            key_fingerprint: cipher.key_fingerprint(),
            last_remote_head: snapshot.remote_head.clone(),
            last_synced_segments: final_local_keys,
            last_sync_at: Some(snapshot.synced_at.to_string()),
            last_compacted_at: snapshot.last_compacted_at,
            last_snapshot_id: snapshot.active_snapshot_id.clone(),
            last_local_snapshot_id: final_local_snap_id,
            needs_snapshot_publish: false,
        };
        save_cursor_state(self.store.home(), &new_cursor)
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

        if !force {
            if let Some(report) = self.try_noop_sync_fast_path(
                remote,
                &cipher,
                &cursor,
                &local_keys,
                local_snap_id.as_deref(),
            )? {
                return Ok(report);
            }
        }

        let _ = self.store.seal_wal()?;
        let mut state =
            self.run_snapshot_first_sync_loop(remote, &cipher, &cursor, concurrency)?;
        self.maybe_run_auto_compaction(remote, &cipher, &mut state);

        let synced_at = now_utc_rfc3339();
        let confirmed = ConfirmedSyncedKeys::from_set(state.confirmed_synced_keys);
        self.persist_post_sync_cursor(
            remote,
            &cipher,
            &confirmed,
            PostSyncCursorSnapshot {
                remote_head: &state.remote_head,
                synced_at: &synced_at,
                last_compacted_at: state.last_compacted_at,
                active_snapshot_id: &state.active_snapshot_id,
            },
        )?;

        Ok(SyncReport {
            noop: false,
            pushed_segments: state.pushed_segments,
            pulled_segments: state.pull.pulled_segments,
            ops_applied: state.pull.ops_applied,
            graph_changed: state.pull.graph_changed,
            replica_rotated: state.pull.replica_rotated,
            push_retries: state.push_retries,
            snapshot_bootstrapped: state.pull.snapshot_bootstrapped,
            snapshot_id: state.active_snapshot_id,
            compacted: state.compacted,
            remote_head: state.remote_head,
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

        let _ = self.store.seal_wal()?;
        let mut remote_head = remote.fetch_and_reset()?;
        let mut effective_manifest = verify_or_build_manifest(remote, &cipher)?;
        let mut pull = pull_or_bootstrap(
            &self.store,
            remote,
            &cipher,
            &mut effective_manifest,
            &mut remote_head,
            concurrency,
        )?;

        let rep = self.execute_remote_compaction_locked(
            remote,
            &cipher,
            &mut effective_manifest,
            remote_head,
            prune_now,
            &mut pull,
        )?;
        let prev_cursor = load_cursor_state(self.store.home());
        let mut confirmed = ConfirmedSyncedKeys::from_cursor_for_remote(
            &prev_cursor,
            remote.remote_url(),
            remote.branch(),
            cipher.name(),
            cipher.key_fingerprint().as_deref(),
        );
        confirmed.extend(pull.pulled_keys);
        let synced_at = rep.compacted_at.clone();
        let active_snap = Some(rep.snapshot_id.clone());
        self.persist_post_sync_cursor(
            remote,
            &cipher,
            &confirmed,
            PostSyncCursorSnapshot {
                remote_head: &rep.remote_head,
                synced_at: &synced_at,
                last_compacted_at: Some(rep.compacted_at.clone()),
                active_snapshot_id: &active_snap,
            },
        )?;
        Ok(rep)
    }
}
