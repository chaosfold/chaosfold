use crate::crypto::SyncCipher;
use crate::cursor::compact_interval_elapsed;
use crate::pull::{
    pull_or_bootstrap, read_and_verify_remote_snapshot_manifest, verify_or_build_manifest,
    PullStats,
};
use crate::transport::{
    is_remote_not_found, CompactionPushOutcome, ControlPlaneRemote, RemoteSegmentEntry,
    SnapshotUpload, SyncManifest, SYNC_PROTOCOL_VERSION,
};
use crate::{CompactReport, SyncEngine, MAX_PUSH_RETRIES};
use anyhow::{anyhow, Context, Result};
use chrono::Utc;
use kernel_core::models::now_utc_rfc3339;
use kernel_store::oplog::extract_seq_from_seg_name;
use kernel_store::replica::atomic_write_json;
use kernel_store::{SnapshotManager, SnapshotManifest};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;

fn fetch_candidate_chunk_blobs(
    remote: &dyn ControlPlaneRemote,
    rnames: &[String],
    concurrency: usize,
) -> Result<Vec<Option<Vec<u8>>>> {
    match remote.read_snapshot_chunks_batch(rnames, concurrency) {
        Ok(blobs) => Ok(blobs.into_iter().map(Some).collect()),
        Err(err) if is_remote_not_found(&err) => {
            let mut out = Vec::with_capacity(rnames.len());
            for name in rnames {
                match remote.read_snapshot_chunks_batch(std::slice::from_ref(name), 1) {
                    Ok(mut one) => out.push(one.pop()),
                    Err(e) if is_remote_not_found(&e) => out.push(None),
                    Err(e) => return Err(e),
                }
            }
            Ok(out)
        }
        Err(err) => Err(err),
    }
}

/// Live cryptographic content health verification before inheriting any remote snapshot chunk
/// across epochs (`P1-05`): never trusts object-name existence alone; decrypts with expected
/// `(epoch, origin_snapshot_id, blake3_hash)` AAD and verifies exact BLAKE3 content integrity so
/// corrupted or missing remote chunks always self-heal via re-upload under `next_epoch`.
fn load_inheritable_chunks(
    remote: &dyn ControlPlaneRemote,
    cipher: &SyncCipher,
    current_manifest: &SyncManifest,
    remote_existing_chunks: &HashSet<String>,
    needed_hashes: &HashSet<&str>,
    concurrency: usize,
) -> Result<HashMap<String, (u64, String)>> {
    let prev_epoch = current_manifest.manifest_epoch;
    let Some(ref prev_snap_id) = current_manifest.latest_snapshot else {
        return Ok(HashMap::new());
    };
    let prev_snap =
        read_and_verify_remote_snapshot_manifest(remote, cipher, prev_epoch, prev_snap_id)?;
    let mut candidates = Vec::new();
    let mut rnames = Vec::new();
    for ch in prev_snap.chunks {
        if !needed_hashes.contains(ch.blake3_hash.as_str()) {
            continue;
        }
        let plain_cname =
            cipher.plain_chunk_name(ch.remote_epoch, &ch.origin_snapshot_id, &ch.blake3_hash)?;
        let rname =
            cipher.remote_chunk_name(ch.remote_epoch, &ch.origin_snapshot_id, &ch.blake3_hash)?;
        if remote_existing_chunks.contains(&rname) {
            rnames.push(rname);
            candidates.push((ch, plain_cname));
        }
    }
    if candidates.is_empty() {
        return Ok(HashMap::new());
    }
    let blobs = fetch_candidate_chunk_blobs(remote, &rnames, concurrency)?;
    let mut inheritable = HashMap::new();
    for ((ch, plain_cname), blob_opt) in candidates.into_iter().zip(blobs) {
        let Some(wire) = blob_opt else {
            continue;
        };
        let aad = format!("snapshots/chunks/{}", plain_cname);
        let Ok(plain_zst) = cipher.decode_segment(&aad, &wire) else {
            tracing::warn!(
                "remote snapshot chunk '{}' failed decryption/integrity verification; scheduling self-heal re-upload",
                plain_cname
            );
            continue;
        };
        let actual_hash = blake3::hash(&plain_zst).to_hex().to_string();
        if actual_hash != ch.blake3_hash {
            tracing::warn!(
                "remote snapshot chunk '{}' failed BLAKE3 verification (expected {}, got {}); scheduling self-heal re-upload",
                plain_cname,
                ch.blake3_hash,
                actual_hash
            );
            continue;
        }
        inheritable.insert(ch.blake3_hash, (ch.remote_epoch, ch.origin_snapshot_id));
    }
    Ok(inheritable)
}

struct PreparedCompactionChunks {
    active_remote_chunk_filenames: Vec<String>,
    upload_chunks: Vec<(String, Vec<u8>)>,
}

fn prepare_compaction_chunks(
    store_dir: &Path,
    cipher: &SyncCipher,
    snap_manifest: &mut SnapshotManifest,
    next_epoch: u64,
    inheritable: &HashMap<String, (u64, String)>,
) -> Result<PreparedCompactionChunks> {
    let mut active_remote_chunk_filenames = Vec::with_capacity(snap_manifest.chunks.len());
    let mut upload_chunks = Vec::new();
    let snap_id = snap_manifest.snapshot_id.clone();

    for ch in &mut snap_manifest.chunks {
        if let Some((inh_epoch, inh_origin)) = inheritable.get(&ch.blake3_hash) {
            ch.remote_epoch = *inh_epoch;
            ch.origin_snapshot_id = inh_origin.clone();
            let remote_cname =
                cipher.remote_chunk_name(ch.remote_epoch, &ch.origin_snapshot_id, &ch.blake3_hash)?;
            active_remote_chunk_filenames.push(remote_cname);
            continue;
        }
        let chunk_path = SnapshotManager::chunk_path(store_dir, &ch.blake3_hash);
        let plain_zst = fs::read(&chunk_path).with_context(|| {
            format!(
                "read local snapshot chunk '{}' for upload (missing local chunk; refusing to publish incomplete snapshot)",
                ch.blake3_hash
            )
        })?;
        let actual_hash = blake3::hash(&plain_zst).to_hex().to_string();
        if actual_hash != ch.blake3_hash {
            return Err(anyhow!(
                "local snapshot chunk '{}' failed BLAKE3 verification before upload (got {})",
                ch.blake3_hash,
                actual_hash
            ));
        }
        ch.remote_epoch = next_epoch;
        ch.origin_snapshot_id = snap_id.clone();
        let plain_cname =
            cipher.plain_chunk_name(ch.remote_epoch, &ch.origin_snapshot_id, &ch.blake3_hash)?;
        let remote_cname =
            cipher.remote_chunk_name(ch.remote_epoch, &ch.origin_snapshot_id, &ch.blake3_hash)?;
        let aad = format!("snapshots/chunks/{}", plain_cname);
        let wire = cipher.encode_segment(&aad, &plain_zst)?;
        active_remote_chunk_filenames.push(remote_cname.clone());
        upload_chunks.push((remote_cname, wire));
    }
    Ok(PreparedCompactionChunks {
        active_remote_chunk_filenames,
        upload_chunks,
    })
}

fn build_snapshot_upload_bundle(
    store_dir: &Path,
    cipher: &SyncCipher,
    snap_manifest: &SnapshotManifest,
    gc_max_epoch: Option<u64>,
    next_epoch: u64,
    prepared: PreparedCompactionChunks,
    gc_grace_secs: u64,
) -> Result<(SnapshotUpload, SyncManifest, usize)> {
    atomic_write_json(
        &SnapshotManager::manifest_path(store_dir, &snap_manifest.snapshot_id),
        snap_manifest,
    )?;
    let plain_manifest_name =
        cipher.plain_snapshot_manifest_name(next_epoch, &snap_manifest.snapshot_id)?;
    let remote_manifest_filename =
        cipher.remote_snapshot_manifest_name(next_epoch, &snap_manifest.snapshot_id)?;
    let snap_json = serde_json::to_vec_pretty(snap_manifest)?;
    let snap_aad = format!("snapshots/manifests/{}", plain_manifest_name);
    let snap_wire = cipher.encode_segment(&snap_aad, &snap_json)?;
    let chunks_uploaded = prepared.upload_chunks.len();

    let snap_upload = SnapshotUpload {
        snapshot_id: snap_manifest.snapshot_id.clone(),
        remote_manifest_filename,
        manifest_bytes: snap_wire,
        chunks: prepared.upload_chunks,
        active_remote_chunk_filenames: prepared.active_remote_chunk_filenames,
        gc_grace_secs,
        gc_max_epoch,
    };
    let next_manifest = SyncManifest {
        protocol_v: SYNC_PROTOCOL_VERSION,
        min_cli_version: None,
        cipher: cipher.name().to_string(),
        key_fingerprint: cipher.key_fingerprint(),
        latest_snapshot: Some(snap_manifest.snapshot_id.clone()),
        manifest_epoch: next_epoch,
        created_at: now_utc_rfc3339(),
    };
    Ok((snap_upload, next_manifest, chunks_uploaded))
}

impl SyncEngine {
    pub(crate) fn should_auto_compact(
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

    fn prepare_and_push_compaction_attempt(
        &self,
        remote: &dyn ControlPlaneRemote,
        cipher: &SyncCipher,
        current_manifest: &SyncManifest,
        snap_manifest: &mut SnapshotManifest,
        expected_head: Option<&str>,
        prune_now: bool,
    ) -> Result<(CompactionPushOutcome, SyncManifest, usize)> {
        let prev_epoch = current_manifest.manifest_epoch;
        let had_prev_snapshot = current_manifest.latest_snapshot.is_some();
        let next_epoch = if had_prev_snapshot {
            prev_epoch.saturating_add(1)
        } else {
            prev_epoch.max(1)
        };
        let gc_max_epoch = had_prev_snapshot.then_some(prev_epoch);
        let remote_existing_chunks: HashSet<String> =
            remote.list_snapshot_chunks()?.into_iter().collect();
        let needed_hashes: HashSet<&str> = snap_manifest
            .chunks
            .iter()
            .map(|c| c.blake3_hash.as_str())
            .collect();
        let inheritable = load_inheritable_chunks(
            remote,
            cipher,
            current_manifest,
            &remote_existing_chunks,
            &needed_hashes,
            self.cfg.pull_concurrency.max(1),
        )?;
        let prepared = prepare_compaction_chunks(
            self.store.store_dir(),
            cipher,
            snap_manifest,
            next_epoch,
            &inheritable,
        )?;
        let gc_grace_secs = if prune_now {
            0
        } else {
            self.cfg.compact_gc_grace_secs
        };
        let (snap_upload, next_manifest, chunks_uploaded) = build_snapshot_upload_bundle(
            self.store.store_dir(),
            cipher,
            snap_manifest,
            gc_max_epoch,
            next_epoch,
            prepared,
            gc_grace_secs,
        )?;
        let remote_segs = remote.list_segments()?;
        let delete_rels = select_segments_for_remote_gc(
            &remote_segs,
            cipher,
            snap_manifest,
            gc_grace_secs,
        );
        let commit_msg = format!(
            "compact({}): {} (-{} segs)",
            self.store.replica().replica_id,
            snap_manifest.snapshot_id,
            delete_rels.len()
        );
        let out = remote.push_compaction(
            expected_head,
            &next_manifest,
            &snap_upload,
            &delete_rels,
            &commit_msg,
        )?;
        Ok((out, next_manifest, chunks_uploaded))
    }

    fn finalize_committed_compaction(
        &self,
        staged: &kernel_store::StagedLocalSnapshot,
        out: CompactionPushOutcome,
        expected_head: Option<String>,
        chunks_uploaded: usize,
        push_retries: usize,
    ) -> Result<CompactReport> {
        let (final_head, remote_deleted) = match out {
            CompactionPushOutcome::Pushed {
                deleted_segments,
                head,
                ..
            } => (head.or(expected_head), deleted_segments),
            _ => (expected_head, 0),
        };
        let local_rep = self.store.activate_staged_snapshot(staged)?;
        Ok(CompactReport {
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
            publication_receipt: None,
        })
    }

    pub(crate) fn execute_remote_compaction_locked(
        &self,
        remote: &dyn ControlPlaneRemote,
        cipher: &SyncCipher,
        current_manifest: &mut SyncManifest,
        mut expected_head: Option<String>,
        prune_now: bool,
        pull_acc: &mut PullStats,
    ) -> Result<(CompactReport, SnapshotManifest)> {
        let concurrency = self.cfg.pull_concurrency.max(1);
        let mut push_retries = 0usize;

        for attempt in 0..MAX_PUSH_RETRIES {
            let mut staged = self
                .store
                .stage_local_snapshot(self.cfg.compact_retention_days)?;
            let push_attempt_res = self.prepare_and_push_compaction_attempt(
                remote,
                cipher,
                current_manifest,
                &mut staged.manifest,
                expected_head.as_deref(),
                prune_now,
            );
            let (out, next_manifest, chunks_uploaded) = match push_attempt_res {
                Ok(v) => v,
                Err(err) if is_remote_not_found(&err) => {
                    (CompactionPushOutcome::NonFastForward, current_manifest.clone(), 0)
                }
                Err(err) => {
                    self.store.abort_staged_snapshot(&staged.manifest.snapshot_id);
                    return Err(err);
                }
            };
            match out {
                CompactionPushOutcome::Pushed { .. } | CompactionPushOutcome::NothingToPush => {
                    *current_manifest = next_manifest;
                    let rep = self.finalize_committed_compaction(
                        &staged,
                        out,
                        expected_head,
                        chunks_uploaded,
                        push_retries,
                    )?;
                    return Ok((rep, staged.manifest));
                }
                CompactionPushOutcome::NonFastForward if attempt + 1 < MAX_PUSH_RETRIES => {
                    self.store.abort_staged_snapshot(&staged.manifest.snapshot_id);
                    push_retries += 1;
                    expected_head = remote.fetch_and_reset()?;
                    *current_manifest = verify_or_build_manifest(remote, cipher)?;
                    let retry_pull = pull_or_bootstrap(
                        &self.store,
                        remote,
                        cipher,
                        current_manifest,
                        &mut expected_head,
                        concurrency,
                    )?;
                    pull_acc.merge_retry(retry_pull);
                }
                CompactionPushOutcome::NonFastForward => {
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

pub(crate) fn select_segments_for_remote_gc(
    remote_entries: &[RemoteSegmentEntry],
    cipher: &SyncCipher,
    snap_manifest: &SnapshotManifest,
    grace_secs: u64,
) -> Vec<String> {
    let now_ms = Utc::now().timestamp_millis();
    let grace_ms = (grace_secs as i64).saturating_mul(1000);
    // P1-09 + R12-P0-02: Detect any `(replica_id, seq)` with >1 distinct remote filename AND
    // require exact content-addressed proof via `FrontierState::is_segment_covered_by_manifest`.
    let mut names_by_seq: BTreeMap<(&str, u64), HashSet<&str>> = BTreeMap::new();
    for entry in remote_entries {
        if let Some(local_name) = cipher.local_filename(&entry.filename) {
            if let Some(seq) = extract_seq_from_seg_name(local_name) {
                names_by_seq
                    .entry((entry.replica_id.as_str(), seq))
                    .or_default()
                    .insert(local_name);
            }
        }
    }
    let mut out = Vec::new();
    for entry in remote_entries {
        let Some(local_name) = cipher.local_filename(&entry.filename) else {
            continue;
        };
        let Some(seq) = extract_seq_from_seg_name(local_name) else {
            continue;
        };
        if names_by_seq
            .get(&(entry.replica_id.as_str(), seq))
            .is_some_and(|s| s.len() > 1)
        {
            continue;
        }
        if !kernel_store::FrontierState::is_segment_covered_by_manifest(
            snap_manifest,
            &entry.replica_id,
            local_name,
        ) {
            continue;
        }
        if grace_ms > 0 {
            let Some(mod_ms) = entry.modified_ms else {
                continue;
            };
            if now_ms.saturating_sub(mod_ms) < grace_ms {
                continue;
            }
        }
        out.push(entry.rel_path.clone());
    }
    out
}

#[cfg(test)]
#[path = "compaction_tests.rs"]
mod tests;
