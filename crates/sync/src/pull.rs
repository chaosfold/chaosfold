use crate::crypto::SyncCipher;
use crate::cursor::load_cursor_state;
use crate::transport::{
    is_remote_not_found, validate_segment_component, ControlPlaneRemote, PendingUpload,
    RemoteSegmentEntry, SyncManifest, SYNC_PROTOCOL_VERSION,
};
use anyhow::{anyhow, Context, Result};
use kernel_core::models::now_utc_rfc3339;
use kernel_store::oplog::{
    extract_hash_from_seg_name, extract_seq_from_seg_name, OpLogManager,
};
use kernel_store::{RetentionSummary, SnapshotManager, SnapshotManifest, Store};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::PathBuf;

const MAX_NOT_FOUND_RETRIES: usize = 2;

pub(crate) struct PullStats {
    pub(crate) pulled_segments: usize,
    pub(crate) pulled_keys: BTreeSet<String>,
    pub(crate) ops_applied: usize,
    pub(crate) graph_changed: bool,
    pub(crate) replica_rotated: bool,
    pub(crate) snapshot_bootstrapped: bool,
    pub(crate) snapshot_id: Option<String>,
    pub(crate) needs_snapshot_publish: bool,
    pub(crate) remote_snap: Option<SnapshotManifest>,
}

impl PullStats {
    pub(crate) fn merge_retry(&mut self, retry: PullStats) {
        self.pulled_segments += retry.pulled_segments;
        self.pulled_keys.extend(retry.pulled_keys);
        self.ops_applied += retry.ops_applied;
        self.graph_changed |= retry.graph_changed;
        self.replica_rotated |= retry.replica_rotated;
        self.snapshot_bootstrapped |= retry.snapshot_bootstrapped;
        self.needs_snapshot_publish |= retry.needs_snapshot_publish;
        self.remote_snap = retry.remote_snap;
        if retry.snapshot_id.is_some() {
            self.snapshot_id = retry.snapshot_id;
        }
    }
}

pub(crate) fn verify_or_build_manifest(
    remote: &dyn ControlPlaneRemote,
    cipher: &SyncCipher,
) -> Result<SyncManifest> {
    if let Some(manifest) = remote.read_manifest()? {
        if manifest.protocol_v != SYNC_PROTOCOL_VERSION {
            return Err(anyhow!(
                "unsupported remote sync protocol_v {} (expected exact protocol_v {})",
                manifest.protocol_v,
                SYNC_PROTOCOL_VERSION
            ));
        }
        if manifest.manifest_epoch == 0 {
            return Err(anyhow!(
                "invalid remote sync manifest: manifest_epoch must be >= 1"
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
        protocol_v: SYNC_PROTOCOL_VERSION,
        cipher: cipher.name().to_string(),
        key_fingerprint: cipher.key_fingerprint(),
        latest_snapshot: None,
        manifest_epoch: 1,
        created_at: now_utc_rfc3339(),
    })
}

pub(crate) fn read_and_verify_remote_snapshot_manifest(
    remote: &dyn ControlPlaneRemote,
    cipher: &SyncCipher,
    epoch: u64,
    snapshot_id: &str,
) -> Result<SnapshotManifest> {
    let remote_name = cipher.remote_snapshot_manifest_name(epoch, snapshot_id)?;
    let wire = remote.read_snapshot_manifest(&remote_name)?;
    let plain_name = cipher.plain_snapshot_manifest_name(epoch, snapshot_id)?;
    let aad = format!("snapshots/manifests/{}", plain_name);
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
    SnapshotManager::validate_manifest_contract(&parsed)?;
    for ch in &parsed.chunks {
        if ch.remote_epoch == 0 || ch.origin_snapshot_id.is_empty() {
            return Err(anyhow!(
                "invalid published remote snapshot chunk '{}': missing remote_epoch or origin_snapshot_id",
                ch.blake3_hash
            ));
        }
    }
    Ok(parsed)
}

#[derive(Clone, Copy)]
struct LocalSnapshotMergeHint<'a> {
    snap: &'a SnapshotManifest,
    confirmed_same_remote: bool,
}

fn find_unpublished_local_snapshot<'a>(
    local_snap: &'a Option<SnapshotManifest>,
    remote_snap: &SnapshotManifest,
    cursor: &crate::cursor::SyncCursorState,
    remote: &dyn ControlPlaneRemote,
) -> Option<LocalSnapshotMergeHint<'a>> {
    local_snap.as_ref().and_then(|ls| {
        if !kernel_store::FrontierState::manifest_has_covered_history(ls)
            && ls.retention.pruned_count == 0
        {
            return None;
        }
        let confirmed_same_remote = cursor.protocol_v == SYNC_PROTOCOL_VERSION
            && cursor.remote_url == remote.remote_url()
            && cursor.branch == remote.branch()
            && !cursor.needs_snapshot_publish
            && cursor.last_snapshot_id.as_deref() == Some(ls.snapshot_id.as_str());
        if confirmed_same_remote
            && kernel_store::FrontierState::manifest_subsumes(remote_snap, ls)
        {
            return None;
        }
        Some(LocalSnapshotMergeHint {
            snap: ls,
            confirmed_same_remote,
        })
    })
}

fn confirmed_plain_filenames_for_manifest(
    remote_snap: &SnapshotManifest,
    my_rep: &str,
) -> HashSet<String> {
    remote_snap
        .covered_segment_names
        .iter()
        .filter_map(|key| key.split_once('/'))
        .filter(|(rep, _)| *rep == my_rep)
        .filter(|(rep, fname)| {
            kernel_store::FrontierState::is_segment_covered_by_manifest(remote_snap, rep, fname)
        })
        .map(|(_, fname)| fname.to_string())
        .collect()
}

/// Crash-safe atomic rescue of ALL uncovered local sealed segments authored under `my_rep`
/// whenever a same-replica fork is proven at `seq <= remote_snap.covered_frontier[my_rep]`
/// (`P0-01` / `P1-01`). Flushes WAL, enumerates unconfirmed segments, rescues, and rotates
/// inside a single `Store::writer` critical section so concurrent writes cannot strand on `my_rep`.
fn rescue_unconfirmed_same_replica_segments(
    store: &Store,
    remote_snap: &SnapshotManifest,
) -> Result<bool> {
    let my_rep = store.replica().replica_id;
    let my_remote_cov =
        kernel_store::FrontierState::manifest_claimed_seq_for(remote_snap, &my_rep);
    if my_remote_cov == 0 {
        return Ok(false);
    }
    let confirmed = confirmed_plain_filenames_for_manifest(remote_snap, &my_rep);
    let rotated = store.rescue_and_rotate_replica_atomic(&kernel_store::ForkRescueDecision {
        confirmed_plain_filenames: &confirmed,
        force_rotate: false,
        fork_cutoff_seq: my_remote_cov,
    })?;
    Ok(rotated.is_some())
}

enum SnapshotPrepOutcome {
    Bootstrapped(PullStats),
    Continue {
        remote_snap: Option<SnapshotManifest>,
        needs_snapshot_publish: bool,
    },
}

struct SnapshotPrepCtx<'a> {
    manifest: &'a SyncManifest,
    local_snap: &'a Option<SnapshotManifest>,
    cursor: &'a crate::cursor::SyncCursorState,
    confirmed_cursor_keys: &'a HashSet<String>,
    concurrency: usize,
}

fn prepare_remote_snapshot_pull(
    store: &Store,
    remote: &dyn ControlPlaneRemote,
    cipher: &SyncCipher,
    ctx: &SnapshotPrepCtx<'_>,
) -> Result<SnapshotPrepOutcome> {
    let local_snap_id = ctx.local_snap.as_ref().map(|m| m.snapshot_id.as_str());
    let Some(ref snap_id) = ctx.manifest.latest_snapshot else {
        let needs_snapshot_publish = ctx.local_snap.as_ref().is_some_and(|m| {
            kernel_store::FrontierState::manifest_has_covered_history(m)
                || m.retention.pruned_count > 0
        });
        return Ok(SnapshotPrepOutcome::Continue {
            remote_snap: None,
            needs_snapshot_publish,
        });
    };
    if local_snap_id == Some(snap_id.as_str()) {
        return Ok(SnapshotPrepOutcome::Continue {
            remote_snap: ctx.local_snap.clone(),
            needs_snapshot_publish: false,
        });
    }
    let local_frontier_state = store.frontier_state()?;
    let remote_snap = read_and_verify_remote_snapshot_manifest(
        remote,
        cipher,
        ctx.manifest.manifest_epoch,
        snap_id,
    )?;
    let rescued_fork = rescue_unconfirmed_same_replica_segments(store, &remote_snap)?;
    let unpublished_local =
        find_unpublished_local_snapshot(ctx.local_snap, &remote_snap, ctx.cursor, remote);
    if rescued_fork
        || unpublished_local.is_some()
        || !local_frontier_state.covers_manifest(&remote_snap)
    {
        let input = BootstrapSnapshotInput {
            remote_snap: &remote_snap,
            unpublished_local_snap: unpublished_local,
            local_frontier: &local_frontier_state.verified_contiguous,
            confirmed_cursor_keys: ctx.confirmed_cursor_keys,
            already_rotated: rescued_fork,
            concurrency: ctx.concurrency,
        };
        return Ok(SnapshotPrepOutcome::Bootstrapped(
            bootstrap_from_remote_snapshot(store, remote, cipher, &input)?,
        ));
    }
    Ok(SnapshotPrepOutcome::Continue {
        remote_snap: Some(remote_snap),
        needs_snapshot_publish: false,
    })
}

fn pull_or_bootstrap_attempt(
    store: &Store,
    remote: &dyn ControlPlaneRemote,
    cipher: &SyncCipher,
    manifest: &SyncManifest,
    concurrency: usize,
) -> Result<PullStats> {
    let local_snap = store.latest_local_snapshot()?;
    let cursor = load_cursor_state(store.home());
    let confirmed_cursor_keys: HashSet<String> =
        if cursor.protocol_v == SYNC_PROTOCOL_VERSION
            && cursor.remote_url == remote.remote_url()
            && cursor.branch == remote.branch()
            && cursor.cipher == cipher.name()
            && cursor.key_fingerprint == cipher.key_fingerprint()
        {
            cursor.last_synced_segments.iter().cloned().collect()
        } else {
            HashSet::new()
        };
    let prep_ctx = SnapshotPrepCtx {
        manifest,
        local_snap: &local_snap,
        cursor: &cursor,
        confirmed_cursor_keys: &confirmed_cursor_keys,
        concurrency,
    };
    let (remote_snap, needs_snapshot_publish) =
        match prepare_remote_snapshot_pull(store, remote, cipher, &prep_ctx)? {
            SnapshotPrepOutcome::Bootstrapped(stats) => return Ok(stats),
            SnapshotPrepOutcome::Continue {
                remote_snap,
                needs_snapshot_publish,
            } => (remote_snap, needs_snapshot_publish),
        };
    let mut stats = pull_missing_segments(
        store,
        remote,
        cipher,
        &PullMissingInput {
            remote_snap: remote_snap.as_ref(),
            local_snap: local_snap.as_ref(),
            confirmed_cursor_keys: &confirmed_cursor_keys,
            concurrency,
        },
    )?;
    stats.needs_snapshot_publish |= needs_snapshot_publish;
    stats.remote_snap = remote_snap;
    Ok(stats)
}

pub(crate) fn pull_or_bootstrap(
    store: &Store,
    remote: &dyn ControlPlaneRemote,
    cipher: &SyncCipher,
    manifest: &mut SyncManifest,
    remote_head: &mut Option<String>,
    concurrency: usize,
) -> Result<PullStats> {
    for retry in 0..=MAX_NOT_FOUND_RETRIES {
        match pull_or_bootstrap_attempt(store, remote, cipher, manifest, concurrency) {
            Ok(stats) => return Ok(stats),
            Err(err) if is_remote_not_found(&err) && retry < MAX_NOT_FOUND_RETRIES => {
                *remote_head = remote.fetch_and_reset()?;
                *manifest = verify_or_build_manifest(remote, cipher)?;
            }
            Err(err) => return Err(err),
        }
    }
    unreachable!("bounded NotFound retry loop always returns")
}

struct BootstrapSnapshotInput<'a> {
    remote_snap: &'a SnapshotManifest,
    unpublished_local_snap: Option<LocalSnapshotMergeHint<'a>>,
    local_frontier: &'a BTreeMap<String, u64>,
    confirmed_cursor_keys: &'a HashSet<String>,
    already_rotated: bool,
    concurrency: usize,
}

fn download_missing_snapshot_chunks(
    store: &Store,
    remote: &dyn ControlPlaneRemote,
    cipher: &SyncCipher,
    remote_snap: &SnapshotManifest,
    concurrency: usize,
) -> Result<Vec<(String, Vec<u8>)>> {
    let mut missing_meta = Vec::new();
    let mut missing_remote_names = Vec::new();
    for ch in &remote_snap.chunks {
        if !SnapshotManager::has_valid_local_chunk(store.store_dir(), &ch.blake3_hash) {
            let remote_name =
                cipher.remote_chunk_name(ch.remote_epoch, &ch.origin_snapshot_id, &ch.blake3_hash)?;
            let plain_name =
                cipher.plain_chunk_name(ch.remote_epoch, &ch.origin_snapshot_id, &ch.blake3_hash)?;
            missing_meta.push((ch.blake3_hash.clone(), plain_name));
            missing_remote_names.push(remote_name);
        }
    }
    let raw_wires = remote.read_snapshot_chunks_batch(&missing_remote_names, concurrency)?;
    let mut downloaded_chunks = Vec::with_capacity(raw_wires.len());
    for ((hash, plain_name), wire) in missing_meta.into_iter().zip(raw_wires) {
        let aad = format!("snapshots/chunks/{}", plain_name);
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
    Ok(downloaded_chunks)
}

fn remote_dominates_confirmed_local(
    store: &Store,
    remote_snap: &SnapshotManifest,
    hint: LocalSnapshotMergeHint<'_>,
    downloaded_chunks: &[(String, Vec<u8>)],
) -> Result<bool> {
    if !hint.confirmed_same_remote
        || !kernel_store::FrontierState::manifest_subsumes_segments(remote_snap, hint.snap)
    {
        return Ok(false);
    }
    let local_pruned = store.pruned_retention_map()?;
    let remote_pruned = SnapshotManager::extract_pruned_retention_map_from_chunks(
        store.store_dir(),
        remote_snap,
        downloaded_chunks,
    )?;
    Ok(RetentionSummary::exact_map_dominates(&remote_pruned, &local_pruned))
}

fn has_uncovered_segment_at_or_below_frontier(
    store: &Store,
    snap: &SnapshotManifest,
) -> Result<bool> {
    let uncovered = OpLogManager::list_uncovered_segments_for_manifest(store.store_dir(), snap)?;
    Ok(uncovered.iter().any(|seg| {
        let claimed =
            kernel_store::FrontierState::manifest_claimed_seq_for(snap, &seg.replica_id);
        claimed > 0 && extract_seq_from_seg_name(&seg.filename).is_some_and(|seq| seq <= claimed)
    }))
}

fn apply_bootstrapped_snapshot(
    store: &Store,
    remote_snap: &SnapshotManifest,
    unpublished_local_snap: Option<LocalSnapshotMergeHint<'_>>,
    downloaded_chunks: &[(String, Vec<u8>)],
) -> Result<(kernel_store::SnapshotRestoreReport, bool)> {
    if let Some(hint) = unpublished_local_snap {
        if !remote_dominates_confirmed_local(store, remote_snap, hint, downloaded_chunks)? {
            let rep = store.merge_remote_snapshot(
                remote_snap,
                downloaded_chunks,
                hint.snap,
                true,
            )?;
            return Ok((rep, true));
        }
    }
    let mut rep = store.restore_from_remote_snapshot(remote_snap, downloaded_chunks, true)?;
    let mut publish = false;
    if has_uncovered_segment_at_or_below_frontier(store, remote_snap)? {
        let absorbed = store.absorb_uncovered_tails_into_local_snapshot(remote_snap, true)?;
        rep.tail_ops_applied += absorbed.tail_ops_applied;
        rep.snapshot_id = absorbed.snapshot_id;
        publish = true;
    }
    Ok((rep, publish))
}

fn rescue_or_rotate_on_remote_snapshot_fork(
    store: &Store,
    remote_snap: &SnapshotManifest,
    input: &BootstrapSnapshotInput<'_>,
) -> Result<bool> {
    if input.already_rotated {
        return Ok(true);
    }
    let my_rep = store.replica().replica_id;
    let my_local_seq = input.local_frontier.get(&my_rep).copied().unwrap_or(0);
    let my_remote_cov =
        kernel_store::FrontierState::manifest_claimed_seq_for(remote_snap, &my_rep);
    let same_rep_local_snap_fork =
        input.unpublished_local_snap.is_some_and(|h| !h.confirmed_same_remote) && my_remote_cov > 0;
    let force_rotate = my_remote_cov > my_local_seq || same_rep_local_snap_fork;
    if !force_rotate && my_remote_cov == 0 {
        return Ok(false);
    }
    let confirmed = confirmed_plain_filenames_for_manifest(remote_snap, &my_rep);
    let rotated = store.rescue_and_rotate_replica_atomic(&kernel_store::ForkRescueDecision {
        confirmed_plain_filenames: &confirmed,
        force_rotate,
        fork_cutoff_seq: my_remote_cov,
    })?;
    Ok(rotated.is_some())
}

fn bootstrap_from_remote_snapshot(
    store: &Store,
    remote: &dyn ControlPlaneRemote,
    cipher: &SyncCipher,
    input: &BootstrapSnapshotInput<'_>,
) -> Result<PullStats> {
    let remote_snap = input.remote_snap;
    let mut replica_rotated =
        rescue_or_rotate_on_remote_snapshot_fork(store, remote_snap, input)?;

    let downloaded_chunks =
        download_missing_snapshot_chunks(store, remote, cipher, remote_snap, input.concurrency)?;

    let downloaded = download_missing_segment_files(
        store,
        remote,
        cipher,
        &PullMissingInput {
            remote_snap: Some(remote_snap),
            local_snap: input.unpublished_local_snap.map(|h| h.snap),
            confirmed_cursor_keys: input.confirmed_cursor_keys,
            concurrency: input.concurrency,
        },
    )?;
    replica_rotated |= downloaded.replica_rotated;

    let (restore, needs_snapshot_publish) = apply_bootstrapped_snapshot(
        store,
        remote_snap,
        input.unpublished_local_snap,
        &downloaded_chunks,
    )?;

    Ok(PullStats {
        pulled_segments: downloaded.paths.len(),
        pulled_keys: downloaded.pulled_keys,
        ops_applied: restore.rows_loaded + restore.tail_ops_applied,
        graph_changed: true,
        replica_rotated,
        snapshot_bootstrapped: true,
        snapshot_id: Some(restore.snapshot_id),
        needs_snapshot_publish,
        remote_snap: Some(remote_snap.clone()),
    })
}

struct PullMissingInput<'a> {
    remote_snap: Option<&'a SnapshotManifest>,
    local_snap: Option<&'a SnapshotManifest>,
    confirmed_cursor_keys: &'a HashSet<String>,
    concurrency: usize,
}

struct DownloadedSegments {
    paths: Vec<PathBuf>,
    pulled_keys: BTreeSet<String>,
    replica_rotated: bool,
}

type PlannedMissingSegment = (RemoteSegmentEntry, String, u64, String);

fn plan_missing_segments(
    remote_entries: Vec<RemoteSegmentEntry>,
    local_set: &HashSet<(String, String)>,
    my_replica_id: &str,
    cipher: &SyncCipher,
    input: &PullMissingInput<'_>,
) -> Result<(Vec<PlannedMissingSegment>, bool)> {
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
        // R13-P1-02: `is_segment_covered_by_manifest` verifies exact content-addressed filename
        // membership (`covered_segment_names`). A forked variant at the same sequence with a
        // different hash returns `false` and is still downloaded, while the variant already in
        // `remote_snap` is skipped so `Snapshot ∩ Tail = ∅` holds even during fork recovery.
        let remote_covered = input.remote_snap.is_some_and(|m| {
            kernel_store::FrontierState::is_segment_covered_by_manifest(
                m,
                &entry.replica_id,
                &local_name,
            )
        });
        if remote_covered {
            continue;
        }
        if local_set.contains(&(entry.replica_id.clone(), local_name.clone())) {
            continue;
        }
        let seg_key = format!("{}/{}", entry.replica_id, local_name);
        let local_covered = input.local_snap.is_some_and(|ls| {
            kernel_store::FrontierState::is_segment_covered_by_manifest(
                ls,
                &entry.replica_id,
                &local_name,
            )
        });
        if local_covered && input.confirmed_cursor_keys.contains(&seg_key) {
            continue;
        }
        if entry.replica_id == my_replica_id {
            clone_fork_detected = true;
        }
        mapped_missing.push((entry, local_name, seg_seq, expected_hash));
    }
    Ok((mapped_missing, clone_fork_detected))
}

fn rotate_or_rescue_local_fork(
    store: &Store,
    cipher: &SyncCipher,
    my_replica_id: &str,
    remote_entries: &[RemoteSegmentEntry],
) -> Result<()> {
    let confirmed_plain: HashSet<String> = remote_entries
        .iter()
        .filter(|e| e.replica_id == my_replica_id)
        .filter_map(|e| cipher.local_filename(&e.filename))
        .map(ToString::to_string)
        .collect();
    let _ = store.rescue_and_rotate_replica_atomic(&kernel_store::ForkRescueDecision {
        confirmed_plain_filenames: &confirmed_plain,
        force_rotate: true,
        fork_cutoff_seq: u64::MAX,
    })?;
    Ok(())
}

fn write_downloaded_segments(
    store: &Store,
    validated: Vec<(String, String, u64, Vec<u8>)>,
    replica_rotated: bool,
) -> Result<DownloadedSegments> {
    let mut paths = Vec::with_capacity(validated.len());
    let mut pulled_keys = BTreeSet::new();
    for (replica_id, local_name, _, plain_zst) in validated {
        let target_dir = store.store_dir().join("ops").join(&replica_id);
        fs::create_dir_all(&target_dir)?;
        let target_path = target_dir.join(&local_name);
        kernel_store::replica::atomic_write_bytes(&target_path, &plain_zst)?;
        pulled_keys.insert(format!("{replica_id}/{local_name}"));
        paths.push(target_path);
    }
    Ok(DownloadedSegments {
        paths,
        pulled_keys,
        replica_rotated,
    })
}

fn download_missing_segment_files(
    store: &Store,
    remote: &dyn ControlPlaneRemote,
    cipher: &SyncCipher,
    input: &PullMissingInput<'_>,
) -> Result<DownloadedSegments> {
    let remote_entries = remote.list_segments()?;
    let local_segs = OpLogManager::list_sealed_segments(store.store_dir())?;
    let local_set: HashSet<(String, String)> = local_segs
        .iter()
        .map(|s| (s.replica_id.clone(), s.filename.clone()))
        .collect();
    let my_replica_id = store.replica().replica_id;
    let (mapped_missing, clone_fork_detected) = plan_missing_segments(
        remote_entries.clone(),
        &local_set,
        &my_replica_id,
        cipher,
        input,
    )?;

    let mut replica_rotated = false;
    if clone_fork_detected {
        rotate_or_rescue_local_fork(store, cipher, &my_replica_id, &remote_entries)?;
        replica_rotated = true;
    }
    if mapped_missing.is_empty() {
        return Ok(DownloadedSegments {
            paths: Vec::new(),
            pulled_keys: BTreeSet::new(),
            replica_rotated,
        });
    }

    let rel_paths: Vec<String> = mapped_missing.iter().map(|(e, _, _, _)| e.rel_path.clone()).collect();
    let wire_batches = remote.read_segments_batch(&rel_paths, input.concurrency)?;
    let mut validated = Vec::with_capacity(mapped_missing.len());
    for ((entry, local_name, seg_seq, expected_hash), wire_bytes) in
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
        kernel_store::OpLogManager::decode_and_validate_compressed_segment(
            &plain_zst,
            &entry.rel_path,
        )?;
        validated.push((entry.replica_id, local_name, seg_seq, plain_zst));
    }

    write_downloaded_segments(store, validated, replica_rotated)
}

fn pull_missing_segments(
    store: &Store,
    remote: &dyn ControlPlaneRemote,
    cipher: &SyncCipher,
    input: &PullMissingInput<'_>,
) -> Result<PullStats> {
    let downloaded = download_missing_segment_files(store, remote, cipher, input)?;
    if let Some(ls) = input.local_snap {
        if has_uncovered_segment_at_or_below_frontier(store, ls)? {
            let rep = store.absorb_uncovered_tails_into_local_snapshot(ls, true)?;
            return Ok(PullStats {
                pulled_segments: downloaded.paths.len(),
                pulled_keys: downloaded.pulled_keys,
                ops_applied: rep.tail_ops_applied,
                graph_changed: true,
                replica_rotated: downloaded.replica_rotated,
                snapshot_bootstrapped: false,
                snapshot_id: Some(rep.snapshot_id),
                needs_snapshot_publish: true,
                remote_snap: None,
            });
        }
    }

    let ingest = store.ingest_unapplied_local_segments()?;
    let pulled_segments = downloaded.paths.len().max(ingest.segments_ingested);
    Ok(PullStats {
        pulled_segments,
        pulled_keys: downloaded.pulled_keys,
        ops_applied: ingest.ops_applied,
        graph_changed: ingest.graph_changed,
        replica_rotated: downloaded.replica_rotated,
        snapshot_bootstrapped: false,
        snapshot_id: None,
        needs_snapshot_publish: false,
        remote_snap: None,
    })
}

pub(crate) fn collect_pending_uploads(
    store: &Store,
    remote: &dyn ControlPlaneRemote,
    cipher: &SyncCipher,
    remote_snap: Option<&SnapshotManifest>,
) -> Result<(Vec<PendingUpload>, BTreeSet<String>)> {
    let remote_entries = remote.list_segments()?;
    let remote_set: HashSet<(String, String)> = remote_entries
        .into_iter()
        .map(|e| (e.replica_id, e.filename))
        .collect();
    let local_snap = store.latest_local_snapshot()?;

    let mut local_segs = OpLogManager::list_sealed_segments(store.store_dir())?;
    local_segs.sort_by(|a, b| {
        a.replica_id
            .cmp(&b.replica_id)
            .then_with(|| {
                extract_seq_from_seg_name(&a.filename)
                    .unwrap_or(u64::MAX)
                    .cmp(&extract_seq_from_seg_name(&b.filename).unwrap_or(u64::MAX))
            })
            .then_with(|| a.filename.cmp(&b.filename))
    });
    let mut synced_snapshot = BTreeSet::new();
    let mut uploads = Vec::new();
    for seg in local_segs {
        synced_snapshot.insert(format!("{}/{}", seg.replica_id, seg.filename));
        let covered_local = local_snap.as_ref().is_some_and(|m| {
            kernel_store::FrontierState::is_segment_covered_by_manifest(
                m,
                &seg.replica_id,
                &seg.filename,
            )
        });
        let covered_remote = remote_snap.is_some_and(|m| {
            kernel_store::FrontierState::is_segment_covered_by_manifest(
                m,
                &seg.replica_id,
                &seg.filename,
            )
        });
        if covered_local || covered_remote {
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
