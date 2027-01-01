pub mod bundle;
mod compaction;
pub mod crypto;
mod cursor;
pub mod git_remote;
pub mod opendal_remote;
mod pull;
pub mod transport;
mod types;

pub use cursor::{
    active_upgrade_pause_for_config, active_upgrade_pause_for_store, load_cursor_state,
    record_upgrade_pause, save_cursor_state, sync_storage_capabilities, SyncCursorState,
    SyncUpgradePauseState,
};
pub use types::{CompactReport, PublicationReceipt, SyncReport, SyncStatus};

use crate::crypto::SyncCipher;
use crate::cursor::{
    compact_interval_elapsed, list_local_segment_keys, ConfirmedSyncedKeys,
};
use crate::git_remote::GitControlPlaneRemote;
use crate::opendal_remote::OpenDalControlPlaneRemote;
use crate::pull::{collect_pending_uploads, pull_or_bootstrap, verify_or_build_manifest, PullStats};
use crate::transport::{ControlPlaneRemote, PushOutcome, SyncManifest};
use anyhow::{anyhow, Context, Result};
use kernel_core::config::{Config, CredentialsFile, SyncConfig};
use kernel_core::models::now_utc_rfc3339;
use kernel_core::upgrade::{find_upgrade_required_error, UpgradeRequiredError, UpgradeSource};
use kernel_store::oplog::OpLogManager;
use kernel_store::{SnapshotManager, Store};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

pub(crate) const MAX_PUSH_RETRIES: usize = 3;

struct PostSyncCursorSnapshot<'a> {
    remote_head: &'a Option<String>,
    synced_at: &'a str,
    last_compacted_at: Option<String>,
    active_snapshot_id: &'a Option<String>,
    verified_local_snapshot_id: Option<&'a str>,
    needs_snapshot_publish: bool,
}

pub struct SyncEngine {
    pub(crate) store: Arc<Store>,
    pub(crate) cfg: SyncConfig,
    full_cfg_snapshot: Option<(Config, CredentialsFile)>,
    preloaded_cipher: Option<std::result::Result<SyncCipher, String>>,
    expected_key_fingerprint: Option<String>,
    expected_sync_target: Option<String>,
    shutdown: Option<tokio::sync::watch::Receiver<bool>>,
}

impl SyncEngine {
    pub fn new(store: Arc<Store>, cfg: SyncConfig) -> Self {
        Self {
            store,
            cfg,
            full_cfg_snapshot: None,
            preloaded_cipher: None,
            expected_key_fingerprint: None,
            expected_sync_target: None,
            shutdown: None,
        }
    }

    /// Construct a `SyncEngine` from a single atomic `(Config, CredentialsFile, SyncCipher)`
    /// snapshot captured under `config.lock`, ensuring `[sync]`, `[mounts.<name>]`, credentials,
    /// and the key file always belong to the exact same configuration generation (and failing
    /// closed rather than rereading from disk after releasing the lock).
    pub fn from_live_snapshot(store: Arc<Store>) -> Result<Self> {
        let _cfg_lock = kernel_core::config::lock_config_mutation(store.global_home())
            .context("acquire shared config lock for sync snapshot")?;
        let (full_cfg, creds) = store.live_config_and_credentials();
        let cfg = full_cfg.sync.clone();
        let preloaded_cipher = if cfg.enabled && cfg.backend != "none" {
            Some(SyncCipher::from_config(store.home(), &cfg).map_err(|e| format!("{e:#}")))
        } else {
            None
        };
        drop(_cfg_lock);
        Ok(Self {
            store,
            cfg,
            full_cfg_snapshot: Some((full_cfg, creds)),
            preloaded_cipher,
            expected_key_fingerprint: None,
            expected_sync_target: None,
            shutdown: None,
        })
    }

    /// Compute a deterministic digest of the effective Control Plane sync destination (backend,
    /// remote URL/branch, or resolved OpenDAL mount/provider/bucket/effective-region/endpoint/root)
    /// so callers can guard initial sync and staged activation against concurrent target changes.
    pub fn sync_target_digest(full_cfg: &Config, creds: &CredentialsFile) -> String {
        let mut h = blake3::Hasher::new();
        let sync = &full_cfg.sync;
        h.update(sync.backend.trim().as_bytes());
        h.update(b"\0");
        match sync.backend.as_str() {
            "git" => {
                h.update(sync.git.url.trim().as_bytes());
                h.update(b"\0");
                h.update(sync.git.branch.trim().as_bytes());
            }
            "opendal" => match sync.opendal.resolve_with_mounts(&full_cfg.mounts) {
                Ok(t) => {
                    let (eff_region, eff_endpoint) = match t.provider.as_str() {
                        "s3" | "r2" => t.effective_non_secret_s3_params(creds),
                        _ => (t.region.clone(), t.endpoint.clone()),
                    };
                    let eff_root = t
                        .validate_control_plane()
                        .map(|root| {
                            if t.provider == "fs" {
                                kernel_core::config::ConfigPath::from(root.as_str())
                                    .try_to_fs_root_canonical()
                                    .unwrap_or(root)
                            } else {
                                kernel_core::config::ConfigPath::from(root).to_object_prefix()
                            }
                        })
                        .unwrap_or_else(|_| {
                            format!("{}\0{}", t.mount_root.trimmed(), t.sub_root.trimmed())
                        });
                    for part in [
                        t.provider.as_str(),
                        t.mount_name.as_str(),
                        t.bucket.as_str(),
                        eff_region.as_str(),
                        eff_endpoint.as_str(),
                        eff_root.as_str(),
                        t.mount_sentinel.trimmed(),
                    ] {
                        h.update(part.as_bytes());
                        h.update(b"\0");
                    }
                    h.update(&[u8::from(t.virtual_host_style), u8::from(t.disable_if_match)]);
                }
                Err(_) => {
                    h.update(sync.opendal.mount_name.trim().as_bytes());
                    h.update(b"\0");
                    h.update(sync.opendal.provider.trim().as_bytes());
                    h.update(b"\0");
                    h.update(sync.opendal.root.trimmed().as_bytes());
                }
            },
            _ => {}
        }
        h.finalize().to_hex()[..16].to_string()
    }

    pub fn with_expected_key_fingerprint(mut self, fp: Option<String>) -> Self {
        self.expected_key_fingerprint = fp.map(|s| s.trim().to_string());
        self
    }

    pub fn with_expected_sync_target(mut self, target: Option<String>) -> Self {
        self.expected_sync_target = target.map(|s| s.trim().to_string());
        self
    }

    fn verify_expected_sync_target(&self) -> Result<()> {
        let Some(expected) = self.expected_sync_target.as_deref() else {
            return Ok(());
        };
        let actual = match &self.full_cfg_snapshot {
            Some((full_cfg, creds)) => Self::sync_target_digest(full_cfg, creds),
            None => {
                let (mut full_cfg, creds) = self.store.live_config_and_credentials();
                full_cfg.sync = self.cfg.clone();
                Self::sync_target_digest(&full_cfg, &creds)
            }
        };
        if expected.is_empty() || actual != expected {
            return Err(anyhow!(
                "sync target configuration changed concurrently before sync executed (expected '{}', live '{}'); retry sync init",
                expected,
                actual
            ));
        }
        Ok(())
    }

    fn resolve_verified_cipher(&self) -> Result<SyncCipher> {
        let cipher = match &self.preloaded_cipher {
            Some(Ok(c)) => c.clone(),
            Some(Err(msg)) => return Err(anyhow!("{msg}")),
            None => SyncCipher::from_config(self.store.home(), &self.cfg)?,
        };
        if let Some(expected) = self.expected_key_fingerprint.as_deref() {
            let actual = cipher.key_fingerprint().unwrap_or_default();
            if expected.is_empty() || !actual.eq_ignore_ascii_case(expected) {
                return Err(anyhow!(
                    "sync encryption key fingerprint mismatch: caller expected '{}', but sync engine resolved '{}' (check {} in daemon vs CLI environment, or restart the daemon after updating sync.key)",
                    expected,
                    actual,
                    crate::crypto::SYNC_KEY_ENV
                ));
            }
        }
        Ok(cipher)
    }

    fn build_opendal_remote(&self) -> Result<OpenDalControlPlaneRemote> {
        match &self.full_cfg_snapshot {
            Some((full_cfg, creds)) => {
                OpenDalControlPlaneRemote::from_configs(full_cfg, creds, &self.cfg)
            }
            None => OpenDalControlPlaneRemote::from_store(&self.store, &self.cfg),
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
        cursor.receipt_verified = false;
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
            publication_receipt: None,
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
        // Validate target generation, encryption key, and caller-expected fingerprint ONCE before
        // constructing any remote operator so a mismatched target/key never touches remote state.
        self.verify_expected_sync_target()?;
        let cipher = self.resolve_verified_cipher()?;
        match self.cfg.backend.as_str() {
            "git" => {
                let remote = GitControlPlaneRemote::new(self.store.home(), self.cfg.git.clone())?
                    .with_shutdown(self.shutdown.clone());
                self.sync_with_remote_cipher(&remote, &cipher, force)
            }
            "opendal" => {
                let remote = self
                    .build_opendal_remote()?
                    .with_shutdown(self.shutdown.clone());
                self.sync_with_remote_cipher(&remote, &cipher, force)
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
        self.verify_expected_sync_target()?;
        let cipher = self.resolve_verified_cipher()?;
        match self.cfg.backend.as_str() {
            "git" => {
                let remote = GitControlPlaneRemote::new(self.store.home(), self.cfg.git.clone())?
                    .with_shutdown(self.shutdown.clone());
                self.compact_with_remote_cipher(&remote, &cipher, prune_now)
            }
            "opendal" => {
                let remote = self
                    .build_opendal_remote()?
                    .with_shutdown(self.shutdown.clone());
                self.compact_with_remote_cipher(&remote, &cipher, prune_now)
            }
            other => Err(anyhow!(
                "unsupported sync backend '{}' (supported: 'git' | 'opendal')",
                other
            )),
        }
    }

    fn current_target_digest(&self) -> String {
        match &self.full_cfg_snapshot {
            Some((full_cfg, creds)) => Self::sync_target_digest(full_cfg, creds),
            None => {
                let (mut full_cfg, creds) = self.store.live_config_and_credentials();
                full_cfg.sync = self.cfg.clone();
                Self::sync_target_digest(&full_cfg, &creds)
            }
        }
    }

    fn try_noop_sync_fast_path(
        &self,
        remote: &dyn ControlPlaneRemote,
        cipher: &SyncCipher,
        cursor: &SyncCursorState,
        local_keys: &[String],
        local_snap: Option<&kernel_store::SnapshotManifest>,
    ) -> Result<Option<SyncReport>> {
        let local_snap_id = local_snap.map(|m| m.snapshot_id.as_str());
        if cursor.protocol_v != crate::transport::SYNC_PROTOCOL_VERSION
            || cursor.upgrade_pause.is_some()
            || !cursor.receipt_verified
            || cursor.needs_snapshot_publish
            || local_snap_id != cursor.last_local_snapshot_id.as_deref()
            || local_snap.is_some_and(|m| {
                !kernel_store::FrontierState::validate_manifest(m).is_consistent()
            })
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
        let receipt = PublicationReceipt {
            remote_url: remote.remote_url().to_string(),
            branch: remote.branch().to_string(),
            target_digest: self.current_target_digest(),
            remote_head: probe_head.clone(),
            confirmed_segment_keys: cursor.last_synced_segments.iter().cloned().collect(),
            confirmed_snapshot: local_snap.cloned(),
            verified_local_snapshot_id: cursor.last_local_snapshot_id.clone(),
        };
        Ok(Some(SyncReport {
            noop: true,
            remote_head: probe_head,
            snapshot_id: cursor.last_snapshot_id.clone(),
            synced_at: now_utc_rfc3339(),
            publication_receipt: Some(receipt),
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
    needs_snapshot_publish: bool,
}

impl SyncEngine {
    fn publish_required_baseline_snapshot(
        &self,
        remote: &dyn ControlPlaneRemote,
        cipher: &SyncCipher,
        state: &mut SyncPublishState,
    ) -> Result<()> {
        let (comp_rep, published_snap) = self.execute_remote_compaction_locked(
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
        state.pull.remote_snap = Some(published_snap.clone());
        state.pull.verified_local_snap = Some(published_snap);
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
            needs_snapshot_publish: false,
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
                state.pull.verified_local_snap.as_ref(),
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

    fn annotate_and_record_upgrade_err(
        &self,
        cipher: &SyncCipher,
        err: anyhow::Error,
    ) -> anyhow::Error {
        let Some(found) = find_upgrade_required_error(err.as_ref()) else {
            return err;
        };
        let detected_at = now_utc_rfc3339();
        let enriched = found.clone().with_context(
            Some(self.store.space_id().to_string()),
            Some(detected_at),
        );
        if enriched.info.source == UpgradeSource::Remote {
            let target_digest = self.current_target_digest();
            let _ = record_upgrade_pause(
                self.store.home(),
                target_digest,
                cipher.key_fingerprint(),
                enriched.info.clone(),
            );
        }
        anyhow::Error::new(UpgradeRequiredError::new(enriched.info, enriched.detail))
    }

    fn maybe_run_auto_compaction(
        &self,
        remote: &dyn ControlPlaneRemote,
        cipher: &SyncCipher,
        state: &mut SyncPublishState,
    ) -> Result<()> {
        if state.compacted
            || !self.should_auto_compact(remote, state.last_compacted_at.as_deref())
        {
            return Ok(());
        }
        // Isolate speculative auto-compaction retries so a failed retry never corrupts the
        // coherent pre-compaction head/snapshot/receipt or stamps an unpublished merged snapshot.
        let mut cand_manifest = state.effective_manifest.clone();
        let mut cand_pull = PullStats::default();
        match self.execute_remote_compaction_locked(
            remote,
            cipher,
            &mut cand_manifest,
            state.remote_head.clone(),
            false,
            &mut cand_pull,
        ) {
            Ok((comp_rep, published_snap)) => {
                state.effective_manifest = cand_manifest;
                state.pull.pulled_segments += cand_pull.pulled_segments;
                state.pull.ops_applied += cand_pull.ops_applied;
                state.pull.graph_changed |= cand_pull.graph_changed;
                state.pull.replica_rotated |= cand_pull.replica_rotated;
                state.pull.snapshot_bootstrapped |= cand_pull.snapshot_bootstrapped;
                state.confirmed_synced_keys.extend(cand_pull.pulled_keys);
                state.remote_head = comp_rep.remote_head;
                state.active_snapshot_id = Some(comp_rep.snapshot_id);
                state.last_compacted_at = Some(comp_rep.compacted_at);
                state.compacted = true;
                state.pull.remote_snap = Some(published_snap.clone());
                state.pull.verified_local_snap = Some(published_snap);
                state.needs_snapshot_publish = false;
                Ok(())
            }
            Err(err) => {
                if find_upgrade_required_error(err.as_ref()).is_some() {
                    return Err(err);
                }
                // Propagate already-committed local pull telemetry while keeping remote head,
                // snapshot identity, and publication receipt strictly at the coherent pre-compaction state.
                state.pull.pulled_segments += cand_pull.pulled_segments;
                state.pull.ops_applied += cand_pull.ops_applied;
                state.pull.graph_changed |= cand_pull.graph_changed;
                state.pull.replica_rotated |= cand_pull.replica_rotated;
                state.pull.snapshot_bootstrapped |= cand_pull.snapshot_bootstrapped;
                if cand_pull.needs_snapshot_publish {
                    state.needs_snapshot_publish = true;
                }
                tracing::warn!("automatic background remote compaction failed: {}", err);
                Ok(())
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
            last_local_snapshot_id: snapshot.verified_local_snapshot_id.map(ToString::to_string),
            needs_snapshot_publish: snapshot.needs_snapshot_publish,
            receipt_verified: !snapshot.needs_snapshot_publish,
            upgrade_pause: None,
        };
        save_cursor_state(self.store.home(), &new_cursor)
    }

    pub fn sync_with_remote(
        &self,
        remote: &dyn ControlPlaneRemote,
        force: bool,
    ) -> Result<SyncReport> {
        self.verify_expected_sync_target()?;
        let cipher = self.resolve_verified_cipher()?;
        self.sync_with_remote_cipher(remote, &cipher, force)
    }

    fn sync_with_remote_cipher(
        &self,
        remote: &dyn ControlPlaneRemote,
        cipher: &SyncCipher,
        force: bool,
    ) -> Result<SyncReport> {
        self.sync_with_remote_cipher_inner(remote, cipher, force)
            .map_err(|err| self.annotate_and_record_upgrade_err(cipher, err))
    }

    fn sync_with_remote_cipher_inner(
        &self,
        remote: &dyn ControlPlaneRemote,
        cipher: &SyncCipher,
        force: bool,
    ) -> Result<SyncReport> {
        let cursor = load_cursor_state(self.store.home());
        let local_keys = list_local_segment_keys(self.store.store_dir())?;
        let local_snap = self.store.latest_local_snapshot()?;
        let concurrency = self.cfg.pull_concurrency.max(1);

        if !force {
            if let Some(report) = self.try_noop_sync_fast_path(
                remote,
                cipher,
                &cursor,
                &local_keys,
                local_snap.as_ref(),
            )? {
                return Ok(report);
            }
        }

        let _ = self.store.seal_wal()?;
        let mut state =
            self.run_snapshot_first_sync_loop(remote, cipher, &cursor, concurrency)?;
        self.maybe_run_auto_compaction(remote, cipher, &mut state)?;

        let synced_at = now_utc_rfc3339();
        let verified_local_snap_id = state
            .pull
            .verified_local_snap
            .as_ref()
            .map(|m| m.snapshot_id.as_str());
        let receipt = PublicationReceipt {
            remote_url: remote.remote_url().to_string(),
            branch: remote.branch().to_string(),
            target_digest: self.current_target_digest(),
            remote_head: state.remote_head.clone(),
            confirmed_segment_keys: state.confirmed_synced_keys.clone(),
            confirmed_snapshot: state.pull.remote_snap.clone(),
            verified_local_snapshot_id: verified_local_snap_id.map(ToString::to_string),
        };
        let confirmed = ConfirmedSyncedKeys::from_set(state.confirmed_synced_keys);
        self.persist_post_sync_cursor(
            remote,
            cipher,
            &confirmed,
            PostSyncCursorSnapshot {
                remote_head: &state.remote_head,
                synced_at: &synced_at,
                last_compacted_at: state.last_compacted_at,
                active_snapshot_id: &state.active_snapshot_id,
                verified_local_snapshot_id: verified_local_snap_id,
                needs_snapshot_publish: state.needs_snapshot_publish,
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
            publication_receipt: (!state.needs_snapshot_publish).then_some(receipt),
        })
    }

    pub fn compact_with_remote(
        &self,
        remote: &dyn ControlPlaneRemote,
        prune_now: bool,
    ) -> Result<CompactReport> {
        self.verify_expected_sync_target()?;
        let cipher = self.resolve_verified_cipher()?;
        self.compact_with_remote_cipher(remote, &cipher, prune_now)
    }

    fn compact_with_remote_cipher(
        &self,
        remote: &dyn ControlPlaneRemote,
        cipher: &SyncCipher,
        prune_now: bool,
    ) -> Result<CompactReport> {
        self.compact_with_remote_cipher_inner(remote, cipher, prune_now)
            .map_err(|err| self.annotate_and_record_upgrade_err(cipher, err))
    }

    fn compact_with_remote_cipher_inner(
        &self,
        remote: &dyn ControlPlaneRemote,
        cipher: &SyncCipher,
        prune_now: bool,
    ) -> Result<CompactReport> {
        let concurrency = self.cfg.pull_concurrency.max(1);

        let _ = self.store.seal_wal()?;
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

        let (mut rep, published_snap) = self.execute_remote_compaction_locked(
            remote,
            cipher,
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
        let receipt = PublicationReceipt {
            remote_url: remote.remote_url().to_string(),
            branch: remote.branch().to_string(),
            target_digest: self.current_target_digest(),
            remote_head: rep.remote_head.clone(),
            confirmed_segment_keys: confirmed.as_set().clone(),
            confirmed_snapshot: Some(published_snap.clone()),
            verified_local_snapshot_id: Some(published_snap.snapshot_id.clone()),
        };
        self.persist_post_sync_cursor(
            remote,
            cipher,
            &confirmed,
            PostSyncCursorSnapshot {
                remote_head: &rep.remote_head,
                synced_at: &synced_at,
                last_compacted_at: Some(rep.compacted_at.clone()),
                active_snapshot_id: &active_snap,
                verified_local_snapshot_id: Some(published_snap.snapshot_id.as_str()),
                needs_snapshot_publish: false,
            },
        )?;
        rep.publication_receipt = Some(receipt);
        Ok(rep)
    }
}

#[cfg(test)]
mod snapshot_guard_tests {
    use super::*;
    use crate::crypto::{generate_key_bytes, key_fingerprint, write_key_file};
    use std::fs;

    #[test]
    fn from_live_snapshot_pins_cipher_generation_and_verifies_sync_target() {
        let tmp = tempfile::tempdir().unwrap();
        let remote_a = tmp.path().join("remote-a");
        let remote_b = tmp.path().join("remote-b");
        fs::create_dir_all(&remote_a).unwrap();
        fs::create_dir_all(&remote_b).unwrap();

        let key_a = generate_key_bytes();
        let key_b = generate_key_bytes();
        let fp_a = key_fingerprint(&key_a);
        write_key_file(&tmp.path().join("sync.key"), &key_a, false).unwrap();

        let mut cfg = Config::default();
        cfg.sync.enabled = true;
        cfg.sync.backend = "opendal".into();
        cfg.sync.encryption = kernel_core::config::SyncEncryptionMode::XChaCha20Poly1305;
        cfg.sync.opendal.provider = "fs".into();
        cfg.sync.opendal.root = remote_a.to_string_lossy().to_string().into();
        cfg.save(tmp.path()).unwrap();

        let store = Arc::new(Store::open(tmp.path()).unwrap());
        let empty_creds = CredentialsFile::default();
        let digest_a = SyncEngine::sync_target_digest(&cfg, &empty_creds);
        let engine = SyncEngine::from_live_snapshot(store.clone()).unwrap();

        // Overwrite sync.key on disk AFTER engine construction: engine retains generation A cipher.
        write_key_file(&tmp.path().join("sync.key"), &key_b, true).unwrap();
        let resolved = engine.resolve_verified_cipher().unwrap();
        assert_eq!(resolved.key_fingerprint().as_deref(), Some(fp_a.as_str()));

        // Missing key at snapshot time preserves the preload failure and never rereads a later key.
        fs::remove_file(tmp.path().join("sync.key")).unwrap();
        let failed_snap = SyncEngine::from_live_snapshot(store.clone()).unwrap();
        write_key_file(&tmp.path().join("sync.key"), &key_b, true).unwrap();
        assert!(failed_snap.resolve_verified_cipher().is_err());

        // Expected target digest rejects concurrent destination change before remote I/O
        // (for both sync_once and compact_once).
        let mut cfg_b = cfg.clone();
        cfg_b.sync.opendal.root = remote_b.to_string_lossy().to_string().into();
        let digest_b = SyncEngine::sync_target_digest(&cfg_b, &empty_creds);
        assert_ne!(digest_a, digest_b);
        let err = SyncEngine::from_live_snapshot(store.clone())
            .unwrap()
            .with_expected_sync_target(Some(digest_b.clone()))
            .sync_once(false)
            .unwrap_err();
        assert!(err.to_string().contains("sync target configuration changed concurrently"));
        let compact_err = SyncEngine::from_live_snapshot(store.clone())
            .unwrap()
            .with_expected_sync_target(Some(digest_b))
            .compact_once(false, false)
            .unwrap_err();
        assert!(compact_err.to_string().contains("sync target configuration changed concurrently"));

        // Credential-inherited S3 endpoint changes the effective target digest.
        let mut s3_cfg = Config::default();
        s3_cfg.sync.backend = "opendal".into();
        s3_cfg.sync.opendal.provider = "s3".into();
        s3_cfg.sync.opendal.bucket = "demo-bucket".into();
        s3_cfg.sync.opendal.root = "team-alpha/sync".into();
        let mut creds_a = CredentialsFile::default();
        creds_a.mounts.insert(
            "s3".into(),
            kernel_core::config::MountCredentials {
                endpoint: "https://s3-a.example.com".into(),
                region: "us-west-2".into(),
                ..Default::default()
            },
        );
        let mut creds_b = creds_a.clone();
        creds_b.mounts.get_mut("s3").unwrap().endpoint = "https://s3-b.example.com".into();
        assert_ne!(
            SyncEngine::sync_target_digest(&s3_cfg, &creds_a),
            SyncEngine::sync_target_digest(&s3_cfg, &creds_b)
        );

        // Exercise SyncEngine::new (no preloaded full_cfg_snapshot) + git/missing-mount/none digests.
        let err_empty = SyncEngine::new(store.clone(), cfg.sync.clone())
            .with_expected_sync_target(Some(String::new()))
            .verify_expected_sync_target()
            .unwrap_err();
        assert!(err_empty.to_string().contains("changed concurrently"));
        assert!(SyncEngine::new(store, cfg.sync.clone())
            .with_expected_sync_target(Some(digest_a))
            .verify_expected_sync_target()
            .is_ok());

        let mut git_cfg = Config::default();
        git_cfg.sync.backend = "git".into();
        git_cfg.sync.git.url = "https://example.com/team-alpha/sync.git".into();
        git_cfg.sync.git.branch = "main".into();
        let git_digest = SyncEngine::sync_target_digest(&git_cfg, &empty_creds);
        assert_eq!(git_digest.len(), 16);

        let mut missing_mount_cfg = Config::default();
        missing_mount_cfg.sync.backend = "opendal".into();
        missing_mount_cfg.sync.opendal.mount_name = "missing-mount".into();
        missing_mount_cfg.sync.opendal.root = "/tmp/demo-lab/fallback".into();
        let missing_digest = SyncEngine::sync_target_digest(&missing_mount_cfg, &empty_creds);
        assert_eq!(missing_digest.len(), 16);

        // Invalid/unsupported OpenDAL provider falls back to hashing raw mount/sub roots.
        let mut invalid_provider_cfg = Config::default();
        invalid_provider_cfg.sync.backend = "opendal".into();
        invalid_provider_cfg.sync.opendal.provider = "http".into();
        invalid_provider_cfg.sync.opendal.root = "sub/path".into();
        let invalid_digest = SyncEngine::sync_target_digest(&invalid_provider_cfg, &empty_creds);
        assert_eq!(invalid_digest.len(), 16);
        assert_ne!(invalid_digest, missing_digest);

        let none_digest = SyncEngine::sync_target_digest(&Config::default(), &empty_creds);
        assert_ne!(git_digest, none_digest);
    }
}
