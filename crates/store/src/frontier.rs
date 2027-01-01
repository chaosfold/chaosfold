use crate::oplog::{extract_hash_from_seg_name, extract_seq_from_seg_name, LocalSegmentRef};
pub use crate::snapshot::ClaimedFrontier;
use crate::snapshot::{RetentionSummary, SnapshotManifest};
use anyhow::Result;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionDeferredDueToGapsError {
    pub gap_replicas: Vec<String>,
    pub forked_replicas: Vec<String>,
    pub malformed_names: Vec<String>,
}

impl fmt::Display for CompactionDeferredDueToGapsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.malformed_names.is_empty() {
            write!(
                f,
                "compaction_deferred_due_to_gaps: gaps={:?}, forks={:?}",
                self.gap_replicas, self.forked_replicas
            )
        } else {
            write!(
                f,
                "compaction_deferred_due_to_gaps: gaps={:?}, forks={:?}, malformed_names={} (e.g. {:?})",
                self.gap_replicas,
                self.forked_replicas,
                self.malformed_names.len(),
                self.malformed_names[0]
            )
        }
    }
}

impl std::error::Error for CompactionDeferredDueToGapsError {}

/// Single semantic authority for contiguous segment coverage and retention dominance derived
/// live from `local_snap + meta_state['applied_segments'] + on-disk sealed segments + entity_tombstones`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FrontierState {
    pub snapshot_base: BTreeMap<String, u64>,
    pub verified_contiguous: BTreeMap<String, u64>,
    pub verified_segment_names: BTreeSet<String>,
    pub gap_seqs: BTreeMap<String, BTreeSet<u64>>,
    pub forked_seqs: BTreeMap<String, BTreeSet<u64>>,
    pub malformed_manifest_names: BTreeSet<String>,
    pub retention: RetentionSummary,
}

/// Result of structurally validating a [`SnapshotManifest`]'s `covered_frontier` against its
/// exact content-addressed `covered_segment_names` in a single O(N) pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManifestValidation {
    pub verified_contiguous: BTreeMap<String, u64>,
    pub unverified_claimed_seqs: BTreeMap<String, u64>,
    pub unclaimed_segment_seqs: BTreeMap<String, BTreeSet<u64>>,
    pub malformed_segment_names: BTreeSet<String>,
    segments_by_rep: ReplicaSeqHashes,
}

impl ManifestValidation {
    pub fn is_consistent(&self) -> bool {
        self.unverified_claimed_seqs.is_empty()
            && self.unclaimed_segment_seqs.is_empty()
            && self.malformed_segment_names.is_empty()
    }
}

type ReplicaSeqHashes = BTreeMap<String, BTreeMap<u64, BTreeSet<String>>>;

fn parse_segment_fname(fname: &str) -> Option<(u64, &str)> {
    let seq = extract_seq_from_seg_name(fname).filter(|&s| s > 0)?;
    let hash = extract_hash_from_seg_name(fname).filter(|h| !h.is_empty())?;
    Some((seq, hash))
}

fn parse_segment_key(key: &str) -> Option<(&str, u64, &str, &str)> {
    let (rep, fname) = key.split_once('/')?;
    if rep.is_empty() || fname.contains('/') {
        return None;
    }
    let (seq, hash) = parse_segment_fname(fname)?;
    Some((rep, seq, hash, fname))
}

fn index_applied_keys(applied_keys: &BTreeSet<String>) -> ReplicaSeqHashes {
    let mut map: ReplicaSeqHashes = BTreeMap::new();
    for key in applied_keys {
        let Some((rep, seq, hash, _)) = parse_segment_key(key) else {
            continue;
        };
        map.entry(rep.to_string())
            .or_default()
            .entry(seq)
            .or_default()
            .insert(hash.to_string());
    }
    map
}

fn index_disk_segments(segments: &[LocalSegmentRef]) -> ReplicaSeqHashes {
    let mut map: ReplicaSeqHashes = BTreeMap::new();
    for seg in segments {
        let Some((seq, hash)) = parse_segment_fname(&seg.filename) else {
            continue;
        };
        map.entry(seg.replica_id.clone())
            .or_default()
            .entry(seq)
            .or_default()
            .insert(hash.to_string());
    }
    map
}

/// Detect any sequence number for a replica that exhibits a same-sequence hash fork
/// (`> 1` distinct hash across `local_snap ∪ applied ∪ disk`) AND still has at least one
/// on-disk variant NOT yet absorbed into `local_snap ∪ applied` (`P0-01`).
/// Historical forks whose variants are already fully absorbed into `local_snap ∪ applied`
/// via the MV-Register do NOT permanently poison future compactions.
fn detect_unabsorbed_replica_forks(
    snap_seqs: Option<&BTreeMap<u64, BTreeSet<String>>>,
    applied_seqs: Option<&BTreeMap<u64, BTreeSet<String>>>,
    disk_seqs: Option<&BTreeMap<u64, BTreeSet<String>>>,
) -> BTreeSet<u64> {
    let mut combined: BTreeMap<u64, BTreeSet<&str>> = BTreeMap::new();
    let mut absorbed: BTreeMap<u64, BTreeSet<&str>> = BTreeMap::new();
    for src in [snap_seqs, applied_seqs].into_iter().flatten() {
        for (&seq, hashes) in src {
            let c_entry = combined.entry(seq).or_default();
            let a_entry = absorbed.entry(seq).or_default();
            for h in hashes {
                c_entry.insert(h.as_str());
                a_entry.insert(h.as_str());
            }
        }
    }
    if let Some(disk) = disk_seqs {
        for (&seq, hashes) in disk {
            let c_entry = combined.entry(seq).or_default();
            for h in hashes {
                c_entry.insert(h.as_str());
            }
        }
    }
    let Some(disk) = disk_seqs else {
        return BTreeSet::new();
    };
    combined
        .into_iter()
        .filter_map(|(seq, hashes)| {
            if hashes.len() <= 1 {
                return None;
            }
            let disk_hashes = disk.get(&seq)?;
            let has_unabsorbed = disk_hashes.iter().any(|h| {
                !absorbed
                    .get(&seq)
                    .is_some_and(|abs| abs.contains(h.as_str()))
            });
            has_unabsorbed.then_some(seq)
        })
        .collect()
}

fn advance_contiguous_from(
    start: u64,
    applied_seqs: Option<&BTreeMap<u64, BTreeSet<String>>>,
    forks: &BTreeSet<u64>,
    mut gaps_out: Option<&mut BTreeSet<u64>>,
) -> u64 {
    let mut cur = start;
    let mut blocked_by_fork = false;
    if let Some(seqs) = applied_seqs {
        for &seq in seqs.keys() {
            if seq <= cur {
                continue;
            }
            if forks.contains(&seq) {
                blocked_by_fork = true;
                continue;
            }
            if !blocked_by_fork && seq == cur + 1 {
                cur = seq;
            } else if let Some(gaps) = gaps_out.as_deref_mut() {
                gaps.insert(seq);
            }
        }
    }
    cur
}

fn index_segment_names_by_rep_seq(
    names: &BTreeSet<String>,
) -> BTreeMap<&str, BTreeMap<u64, BTreeSet<&str>>> {
    let mut out: BTreeMap<&str, BTreeMap<u64, BTreeSet<&str>>> = BTreeMap::new();
    for key in names {
        if let Some((rep, seq, _, fname)) = parse_segment_key(key) {
            out.entry(rep).or_default().entry(seq).or_default().insert(fname);
        }
    }
    out
}

fn index_manifest_segments_by_rep_seq(
    snap: &SnapshotManifest,
) -> BTreeMap<&str, BTreeMap<u64, BTreeSet<&str>>> {
    index_segment_names_by_rep_seq(&snap.covered_segment_names)
}

fn evaluate_replica_frontier(
    claimed: u64,
    base: u64,
    snap_seqs: Option<&BTreeMap<u64, BTreeSet<String>>>,
    applied_seqs: Option<&BTreeMap<u64, BTreeSet<String>>>,
    disk_seqs: Option<&BTreeMap<u64, BTreeSet<String>>>,
) -> (u64, BTreeSet<u64>, BTreeSet<u64>) {
    let claimed_snap_seqs: BTreeMap<u64, BTreeSet<String>> = snap_seqs
        .map(|s_map| {
            s_map
                .iter()
                .filter(|(&seq, _)| seq <= claimed)
                .map(|(&seq, hashes)| (seq, hashes.clone()))
                .collect()
        })
        .unwrap_or_default();
    let claimed_snap_opt = (!claimed_snap_seqs.is_empty()).then_some(&claimed_snap_seqs);
    let forks = detect_unabsorbed_replica_forks(claimed_snap_opt, applied_seqs, disk_seqs);
    let mut healing = applied_seqs.cloned().unwrap_or_default();
    for (&seq, hashes) in &claimed_snap_seqs {
        healing.entry(seq).or_default().extend(hashes.iter().cloned());
    }
    let mut rep_gaps = BTreeSet::new();
    let verified_cur = advance_contiguous_from(base, Some(&healing), &forks, Some(&mut rep_gaps));
    if claimed > verified_cur {
        rep_gaps.insert(claimed);
    }
    if let Some(s_map) = snap_seqs {
        for &seq in s_map.keys().filter(|&&s| s > claimed) {
            rep_gaps.insert(seq);
        }
    }
    (verified_cur, rep_gaps, forks)
}

impl FrontierState {
    /// True iff `manifest` claims coverage for at least one replica or names any covered segments
    /// (ensuring unclaimed segment-only manifests never bypass local-history merge safeguards).
    pub fn manifest_has_covered_history(manifest: &SnapshotManifest) -> bool {
        !manifest.covered_frontier.is_empty() || !manifest.covered_segment_names.is_empty()
    }

    /// Return the claimed frontier sequence number for `replica_id` in `manifest` (`0` if absent).
    /// Note: claimed sequence numbers are ONLY for replica-collision / WAL-floor / merge-base
    /// calculations — NEVER for irreversible GC or pull-skip (use [`Self::is_segment_covered_by_manifest`]).
    pub fn manifest_claimed_seq_for(manifest: &SnapshotManifest, replica_id: &str) -> u64 {
        manifest.covered_frontier.claimed_seq_for(replica_id)
    }

    /// True iff `manifest` claims coverage for any replica other than `replica_id`.
    pub fn manifest_has_other_replica_history(
        manifest: &SnapshotManifest,
        replica_id: &str,
    ) -> bool {
        manifest.covered_frontier.has_other_replica(replica_id)
    }

    /// Number of distinct replicas recorded in `manifest`'s covered frontier.
    pub fn manifest_covered_replica_count(manifest: &SnapshotManifest) -> usize {
        manifest.covered_frontier.replica_count()
    }

    /// Element-wise max of claimed frontiers across `local` and optional `remote` manifests.
    pub fn merge_claimed_frontiers(
        local: &SnapshotManifest,
        remote: Option<&SnapshotManifest>,
    ) -> BTreeMap<String, u64> {
        let mut merged = local.covered_frontier.as_map().clone();
        if let Some(rm) = remote {
            for (rep, &seq) in rm.covered_frontier.as_map() {
                let cur = merged.entry(rep.clone()).or_insert(0);
                *cur = (*cur).max(seq);
            }
        }
        merged
    }

    /// Serialize `manifest`'s covered frontier map for SQLite `meta_state` persistence.
    pub fn serialize_manifest_frontier_json(manifest: &SnapshotManifest) -> Result<String> {
        Ok(serde_json::to_string(&manifest.covered_frontier)?)
    }

    /// Validate `manifest.covered_frontier` against exact content-addressed `covered_segment_names`
    /// in a single O(N) pass, proving per-replica `1..=claimed` continuity and surfacing gaps,
    /// unclaimed segments (`seq > claimed`), or malformed segment keys.
    pub fn validate_manifest(manifest: &SnapshotManifest) -> ManifestValidation {
        let mut segments_by_rep: ReplicaSeqHashes = BTreeMap::new();
        let mut malformed_segment_names = BTreeSet::new();
        for key in &manifest.covered_segment_names {
            if let Some((rep, seq, hash, _)) = parse_segment_key(key) {
                segments_by_rep
                    .entry(rep.to_string())
                    .or_default()
                    .entry(seq)
                    .or_default()
                    .insert(hash.to_string());
            } else {
                malformed_segment_names.insert(key.clone());
            }
        }
        let mut all_reps: BTreeSet<&str> = manifest
            .covered_frontier
            .as_map()
            .keys()
            .map(String::as_str)
            .collect();
        all_reps.extend(segments_by_rep.keys().map(String::as_str));

        let mut verified_contiguous = BTreeMap::new();
        let mut unverified_claimed_seqs = BTreeMap::new();
        let mut unclaimed_segment_seqs: BTreeMap<String, BTreeSet<u64>> = BTreeMap::new();
        for rep in all_reps {
            let explicit_claim = manifest.covered_frontier.as_map().get(rep).copied();
            let claimed = explicit_claim.unwrap_or(0);
            let seqs = segments_by_rep.get(rep);
            let mut cur = 0u64;
            while cur < claimed && seqs.is_some_and(|m| m.contains_key(&(cur + 1))) {
                cur += 1;
            }
            if cur > 0 {
                verified_contiguous.insert(rep.to_string(), cur);
            }
            if explicit_claim == Some(0) || claimed > cur {
                unverified_claimed_seqs.insert(rep.to_string(), claimed);
            }
            if let Some(m) = seqs {
                for &seq in m.keys().filter(|&&s| s > claimed) {
                    unclaimed_segment_seqs
                        .entry(rep.to_string())
                        .or_default()
                        .insert(seq);
                }
            }
        }
        ManifestValidation {
            verified_contiguous,
            unverified_claimed_seqs,
            unclaimed_segment_seqs,
            malformed_segment_names,
            segments_by_rep,
        }
    }

    /// Fail closed if `manifest.covered_frontier` disagrees with `covered_segment_names`.
    pub fn ensure_manifest_consistent(manifest: &SnapshotManifest) -> Result<()> {
        let val = Self::validate_manifest(manifest);
        if val.is_consistent() {
            return Ok(());
        }
        anyhow::bail!(
            "inconsistent snapshot manifest '{}': unverified_claimed={:?}, unclaimed_segments={:?}, malformed_names={:?}",
            manifest.snapshot_id,
            val.unverified_claimed_seqs,
            val.unclaimed_segment_seqs,
            val.malformed_segment_names
        )
    }

    /// Return the verified contiguous covered frontier proven by `manifest.covered_segment_names`
    /// (capped at `manifest.covered_frontier`). Unproven claims are never returned.
    pub fn verified_frontier_for_manifest(manifest: &SnapshotManifest) -> BTreeMap<String, u64> {
        Self::validate_manifest(manifest).verified_contiguous
    }

    /// Single semantic authority proving whether a specific segment `(replica_id, plain_filename)`
    /// is explicitly absorbed and safe for replay deduplication, pull-skip, or irreversible GC
    /// under `manifest`. Requires valid segment name (`seq >= 1` + hash), `seq <= claimed`, and
    /// exact content-addressed filename membership in `covered_segment_names`.
    pub fn is_segment_covered_by_manifest(
        manifest: &SnapshotManifest,
        replica_id: &str,
        plain_filename: &str,
    ) -> bool {
        let Some((seq, _)) = parse_segment_fname(plain_filename) else {
            return false;
        };
        let covered_seq = manifest.covered_frontier.claimed_seq_for(replica_id);
        seq <= covered_seq
            && manifest
                .covered_segment_names
                .contains(&format!("{replica_id}/{plain_filename}"))
    }

    /// Collect the cumulative `"{replica_id}/{plain_filename}"` set of segments covered by a new
    /// snapshot built from optional parent manifest(s) plus `applied_keys` within `frontier`.
    /// Parent manifest entries are strictly bounded by their own claimed frontier so unclaimed
    /// `seq > claimed` variants in an inconsistent parent manifest can never enter `verified_segment_names`.
    pub fn collect_covered_segment_names(
        local_snap: Option<&SnapshotManifest>,
        remote_snap: Option<&SnapshotManifest>,
        applied_keys: &BTreeSet<String>,
        frontier: &BTreeMap<String, u64>,
    ) -> BTreeSet<String> {
        let mut names = BTreeSet::new();
        for parent in local_snap.into_iter().chain(remote_snap) {
            for key in &parent.covered_segment_names {
                if let Some((rep, seq, _, _)) = parse_segment_key(key) {
                    let parent_claimed = parent.covered_frontier.claimed_seq_for(rep);
                    let target_seq = frontier.get(rep).copied().unwrap_or(0);
                    if seq <= parent_claimed && seq <= target_seq {
                        names.insert(key.clone());
                    }
                }
            }
        }
        for key in applied_keys {
            if let Some((rep, seq, _, _)) = parse_segment_key(key) {
                if seq <= frontier.get(rep).copied().unwrap_or(0) {
                    names.insert(key.clone());
                }
            }
        }
        names
    }

    /// Return each replica's claimed sequence numbers (`1..=claimed`) present in `manifest.covered_segment_names`.
    pub(crate) fn claimed_segment_seqs(manifest: &SnapshotManifest) -> BTreeMap<String, BTreeSet<u64>> {
        let mut out: BTreeMap<String, BTreeSet<u64>> = BTreeMap::new();
        for key in &manifest.covered_segment_names {
            if let Some((rep, seq, _, _)) = parse_segment_key(key) {
                if seq <= manifest.covered_frontier.claimed_seq_for(rep) {
                    out.entry(rep.to_string()).or_default().insert(seq);
                }
            }
        }
        out
    }

    /// Validate `local_manifest` and optional `remote_manifest` for shadow merge, returning
    /// `(base_frontier, local_claimed_seqs, needs_gap_heal)`. Rejects inconsistent `remote_manifest`
    /// and any malformed, unclaimed, or zero-claimed `local_manifest` fail-closed; permits a
    /// gap-only `local_manifest` ONLY so newly pulled missing segments can be checked for full healing.
    pub(crate) fn prepare_shadow_merge_base(
        local_manifest: &SnapshotManifest,
        remote_manifest: Option<&SnapshotManifest>,
    ) -> Result<(BTreeMap<String, u64>, BTreeMap<String, BTreeSet<u64>>, bool)> {
        if let Some(rm) = remote_manifest {
            Self::ensure_manifest_consistent(rm)?;
        }
        let local_val = Self::validate_manifest(local_manifest);
        if !local_val.malformed_segment_names.is_empty()
            || !local_val.unclaimed_segment_seqs.is_empty()
            || local_manifest.covered_frontier.as_map().values().any(|&c| c == 0)
        {
            Self::ensure_manifest_consistent(local_manifest)?;
        }
        if local_val.is_consistent() {
            return Ok((
                Self::merge_claimed_frontiers(local_manifest, remote_manifest),
                BTreeMap::new(),
                false,
            ));
        }
        let mut base_frontier = local_val.verified_contiguous;
        if let Some(rm) = remote_manifest {
            for (rep, &seq) in rm.covered_frontier.as_map() {
                let cur = base_frontier.entry(rep.clone()).or_insert(0);
                *cur = (*cur).max(seq);
            }
        }
        Ok((base_frontier, Self::claimed_segment_seqs(local_manifest), true))
    }

    /// Verify that a gap-only `local_manifest` was fully healed through every claimed sequence.
    pub(crate) fn ensure_gap_heal_complete(
        local_manifest: &SnapshotManifest,
        merged_frontier: &BTreeMap<String, u64>,
    ) -> Result<()> {
        let fully_healed = local_manifest
            .covered_frontier
            .as_map()
            .iter()
            .all(|(rep, &claimed)| claimed > 0 && merged_frontier.get(rep).copied().unwrap_or(0) >= claimed);
        if !fully_healed {
            Self::ensure_manifest_consistent(local_manifest)?;
        }
        Ok(())
    }

    /// Return the set of replicas whose covered segment names already exhibit a same-sequence
    /// fork (`> 1` distinct content-addressed filename at the same seq) (`P0-01`).
    pub fn forked_replicas_in_segment_names(segment_names: &BTreeSet<String>) -> BTreeSet<String> {
        index_segment_names_by_rep_seq(segment_names)
            .into_iter()
            .filter_map(|(rep, seqs)| {
                seqs.values()
                    .any(|fnames| fnames.len() > 1)
                    .then(|| rep.to_string())
            })
            .collect()
    }

    /// Return the set of replicas whose `covered_segment_names` in `manifest` already exhibit
    /// a same-sequence fork (`> 1` distinct content-addressed filename at the same seq) (`P0-01`).
    pub fn forked_replicas_in_manifest(manifest: &SnapshotManifest) -> BTreeSet<String> {
        Self::forked_replicas_in_segment_names(&manifest.covered_segment_names)
    }

    /// Detect any replica whose `covered_segment_names` diverged (same sequence number, different
    /// content-addressed filename set) between `local_snap` and `remote_snap` (`P0-01` / `P1-01`).
    pub fn detect_forked_replicas_between_manifests(
        local_snap: &SnapshotManifest,
        remote_snap: &SnapshotManifest,
    ) -> BTreeSet<String> {
        let local_idx = index_manifest_segments_by_rep_seq(local_snap);
        let remote_idx = index_manifest_segments_by_rep_seq(remote_snap);
        let mut forked = BTreeSet::new();
        for (rep, local_seqs) in &local_idx {
            let Some(remote_seqs) = remote_idx.get(rep) else {
                continue;
            };
            if local_seqs.iter().any(|(seq, local_set)| {
                remote_seqs
                    .get(seq)
                    .is_some_and(|remote_set| remote_set != local_set)
            }) {
                forked.insert((*rep).to_string());
            }
        }
        forked
    }

    pub fn compute(
        local_snap: Option<&SnapshotManifest>,
        applied_keys: &BTreeSet<String>,
        on_disk_segments: &[LocalSegmentRef],
        retention: RetentionSummary,
    ) -> Self {
        let (snapshot_base, malformed_manifest_names, unverified_claimed_seqs, snap_by_rep) =
            match local_snap.map(Self::validate_manifest) {
                Some(v) => (
                    v.verified_contiguous,
                    v.malformed_segment_names,
                    v.unverified_claimed_seqs,
                    v.segments_by_rep,
                ),
                None => Default::default(),
            };
        let applied_by_rep = index_applied_keys(applied_keys);
        let disk_by_rep = index_disk_segments(on_disk_segments);

        let mut all_reps: BTreeSet<String> = local_snap
            .map(|m| m.covered_frontier.as_map().keys().cloned().collect())
            .unwrap_or_default();
        all_reps.extend(snap_by_rep.keys().cloned());
        all_reps.extend(applied_by_rep.keys().cloned());
        all_reps.extend(disk_by_rep.keys().cloned());

        let mut verified_contiguous = BTreeMap::new();
        let mut gap_seqs = BTreeMap::new();
        let mut forked_seqs = BTreeMap::new();

        for rep in all_reps {
            let claimed = local_snap
                .map(|m| m.covered_frontier.claimed_seq_for(&rep))
                .unwrap_or(0);
            let base = snapshot_base.get(&rep).copied().unwrap_or(0);
            let (verified_cur, mut rep_gaps, forks) = evaluate_replica_frontier(
                claimed,
                base,
                snap_by_rep.get(&rep),
                applied_by_rep.get(&rep),
                disk_by_rep.get(&rep),
            );
            if unverified_claimed_seqs.get(&rep) == Some(&0) {
                rep_gaps.insert(0);
            }
            if !rep_gaps.is_empty() {
                gap_seqs.insert(rep.clone(), rep_gaps);
            }
            if !forks.is_empty() {
                forked_seqs.insert(rep.clone(), forks);
            }
            if verified_cur > 0 {
                verified_contiguous.insert(rep, verified_cur);
            }
        }

        let verified_segment_names = Self::collect_covered_segment_names(
            local_snap,
            None,
            applied_keys,
            &verified_contiguous,
        );

        Self {
            snapshot_base,
            verified_contiguous,
            verified_segment_names,
            gap_seqs,
            forked_seqs,
            malformed_manifest_names,
            retention,
        }
    }

    pub fn has_gaps(&self) -> bool {
        !self.gap_seqs.is_empty() || !self.malformed_manifest_names.is_empty()
    }

    pub fn has_forks(&self) -> bool {
        !self.forked_seqs.is_empty()
    }

    pub fn is_clean_for_compaction(&self) -> bool {
        !self.has_gaps() && !self.has_forks()
    }

    pub fn covers(&self, target: &BTreeMap<String, u64>) -> bool {
        target.iter().all(|(rep, &req_seq)| {
            if req_seq == 0 {
                return true;
            }
            let have = self.verified_contiguous.get(rep).copied().unwrap_or(0);
            let no_fork_at_or_below = self
                .forked_seqs
                .get(rep)
                .is_none_or(|fs| fs.iter().all(|&s| s > req_seq));
            have >= req_seq && no_fork_at_or_below
        })
    }

    /// Sound header-only coverage check (`P1-02`): local state may skip installing `target` ONLY
    /// when local state provably covers both `target`'s exact segments/frontier AND dominates
    /// `target.retention` (zero prunes or identical canonical retention digest).
    pub fn covers_manifest(&self, target: &SnapshotManifest) -> bool {
        if !self.retention.dominates_header(&target.retention)
            || !Self::validate_manifest(target).is_consistent()
        {
            return false;
        }
        if target.covered_frontier.is_empty() && target.covered_segment_names.is_empty() {
            return true;
        }
        if target.covered_segment_names.is_empty() || !self.covers(target.covered_frontier.as_map()) {
            return false;
        }
        target
            .covered_segment_names
            .iter()
            .all(|name| self.verified_segment_names.contains(name))
    }

    /// Segment-and-frontier subsumption only (MUST be paired with [`RetentionSummary::exact_map_dominates`]
    /// over loaded chunks before permitting destructive replacement).
    /// Validates BOTH `candidate` and `existing` fail-closed so an inconsistent local manifest is
    /// never destructively replaced without preserving its state.
    pub fn manifest_subsumes_segments(
        candidate: &SnapshotManifest,
        existing: &SnapshotManifest,
    ) -> bool {
        let cand_val = Self::validate_manifest(candidate);
        let exist_val = Self::validate_manifest(existing);
        if !cand_val.is_consistent() || !exist_val.is_consistent() {
            return false;
        }
        if existing.covered_frontier.is_empty() && existing.covered_segment_names.is_empty() {
            return true;
        }
        !existing.covered_segment_names.is_empty()
            && existing
                .covered_segment_names
                .is_subset(&candidate.covered_segment_names)
            && existing.covered_frontier.as_map().iter().all(|(rep, &seq)| {
                cand_val.verified_contiguous.get(rep).copied().unwrap_or(0) >= seq
            })
    }

    /// Return `true` iff `candidate` demonstrably subsumes `existing` across exact content-addressed
    /// segment names, covered frontiers, AND monotonic retention state (`P1-02`).
    pub fn manifest_subsumes(candidate: &SnapshotManifest, existing: &SnapshotManifest) -> bool {
        candidate.retention.dominates_header(&existing.retention)
            && Self::manifest_subsumes_segments(candidate, existing)
    }

    pub fn check_compaction_allowed(&self) -> Result<()> {
        if self.is_clean_for_compaction() {
            return Ok(());
        }
        Err(anyhow::Error::new(CompactionDeferredDueToGapsError {
            gap_replicas: self.gap_seqs.keys().cloned().collect(),
            forked_replicas: self.forked_seqs.keys().cloned().collect(),
            malformed_names: self.malformed_manifest_names.iter().cloned().collect(),
        }))
    }
}

/// Partition uncovered segments for a shadow snapshot merge into:
/// - `merged_frontier`: strictly contiguous prefix advancing from `base_frontier` (same-seq
///   variants sharing a contiguous sequence are folded together so `Snapshot ∩ Tail == ∅`)
/// - `contiguous_segments`: segments folded into the merged snapshot (`seq <= merged_frontier[rep]`)
/// - `deferred_tail_segments`: gapped or malformed (`seq == 0` / empty hash) segments kept
///   strictly OUTSIDE the snapshot so `Snapshot ∩ Tail == ∅` always holds.
pub fn partition_contiguous_tail_segments(
    base_frontier: &BTreeMap<String, u64>,
    segments: Vec<LocalSegmentRef>,
) -> (
    BTreeMap<String, u64>,
    Vec<LocalSegmentRef>,
    Vec<LocalSegmentRef>,
) {
    partition_contiguous_tail_segments_with_manifest_seqs(
        base_frontier,
        &BTreeMap::new(),
        segments,
    )
}

/// Variant of [`partition_contiguous_tail_segments`] that also accounts for already-present claimed
/// sequence numbers from a gap-only local manifest so newly pulled missing segments heal across
/// pre-existing higher sequences contiguously.
pub(crate) fn partition_contiguous_tail_segments_with_manifest_seqs(
    base_frontier: &BTreeMap<String, u64>,
    existing_claimed_seqs: &BTreeMap<String, BTreeSet<u64>>,
    segments: Vec<LocalSegmentRef>,
) -> (
    BTreeMap<String, u64>,
    Vec<LocalSegmentRef>,
    Vec<LocalSegmentRef>,
) {
    let mut by_rep: BTreeMap<String, BTreeMap<u64, Vec<LocalSegmentRef>>> = BTreeMap::new();
    let mut malformed = Vec::new();
    for seg in segments {
        if let Some((seq, _)) = parse_segment_fname(&seg.filename) {
            by_rep
                .entry(seg.replica_id.clone())
                .or_default()
                .entry(seq)
                .or_default()
                .push(seg);
        } else {
            malformed.push(seg);
        }
    }

    let mut merged_frontier = base_frontier.clone();
    let mut contiguous = Vec::new();
    let mut deferred = malformed;
    let all_reps: BTreeSet<String> = by_rep
        .keys()
        .chain(existing_claimed_seqs.keys())
        .cloned()
        .collect();

    for rep in all_reps {
        let mut seq_map = by_rep.remove(&rep).unwrap_or_default();
        let mut candidate_seqs: BTreeSet<u64> = seq_map.keys().copied().collect();
        if let Some(ex_seqs) = existing_claimed_seqs.get(&rep) {
            candidate_seqs.extend(ex_seqs.iter().copied());
        }
        let mut cur = merged_frontier.get(&rep).copied().unwrap_or(0);
        let mut halted = false;
        for seq in candidate_seqs {
            let mut group = seq_map.remove(&seq).unwrap_or_default();
            if seq <= cur {
                contiguous.append(&mut group);
            } else if !halted && seq == cur + 1 {
                cur = seq;
                contiguous.append(&mut group);
            } else {
                halted = true;
                deferred.append(&mut group);
            }
        }
        if cur > 0 {
            merged_frontier.insert(rep, cur);
        }
    }

    (merged_frontier, contiguous, deferred)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn seg(rep: &str, fname: &str) -> LocalSegmentRef {
        LocalSegmentRef {
            replica_id: rep.to_string(),
            filename: fname.to_string(),
            path: PathBuf::from(format!("ops/{}/{}", rep, fname)),
            byte_size: 16,
        }
    }

    #[test]
    fn frontier_state_detects_contiguous_gaps_forks_and_retention_dominance() {
        let mut applied = BTreeSet::new();
        applied.insert("rep_a/000001-0123456789abcdef.seg.zst".to_string());
        applied.insert("rep_a/000002-1123456789abcdef.seg.zst".to_string());
        applied.insert("rep_b/000002-2123456789abcdef.seg.zst".to_string());
        applied.insert("rep_c/000001-3123456789abcdef.seg.zst".to_string());
        applied.insert("rep_c/000002-4123456789abcdef.seg.zst".to_string());
        applied.insert("bad-key-without-slash".to_string());
        applied.insert("rep_a/not-a-segment.txt".to_string());

        let disk = vec![
            seg("rep_a", "000001-0123456789abcdef.seg.zst"),
            seg("rep_a", "000002-1123456789abcdef.seg.zst"),
            seg("rep_b", "000002-2123456789abcdef.seg.zst"),
            seg("rep_c", "000001-3123456789abcdef.seg.zst"),
            seg("rep_c", "000001-aaaaaaaaaaaaaaaa.seg.zst"),
            seg("rep_c", "not-a-segment.txt"),
        ];

        let state = FrontierState::compute(None, &applied, &disk, RetentionSummary::default());
        assert_eq!(state.verified_contiguous.get("rep_a"), Some(&2));
        assert_eq!(state.verified_contiguous.get("rep_b"), None);
        assert_eq!(state.verified_contiguous.get("rep_c"), None);
        assert!(state.has_gaps());
        assert!(state.has_forks());
        assert_eq!(
            state.gap_seqs.get("rep_b").unwrap(),
            &BTreeSet::from([2u64])
        );
        assert_eq!(
            state.forked_seqs.get("rep_c").unwrap(),
            &BTreeSet::from([1u64])
        );
        let err = state.check_compaction_allowed().unwrap_err();
        assert!(err
            .to_string()
            .contains("compaction_deferred_due_to_gaps"));

        let mut target_ok = BTreeMap::new();
        target_ok.insert("rep_a".to_string(), 2);
        target_ok.insert("rep_zero".to_string(), 0);
        assert!(state.covers(&target_ok));
        let mut target_gap = BTreeMap::new();
        target_gap.insert("rep_b".to_string(), 1);
        assert!(!state.covers(&target_gap));
        let mut target_fork = BTreeMap::new();
        target_fork.insert("rep_c".to_string(), 1);
        assert!(!state.covers(&target_fork));

        // P1-02: identical segment coverage with extra remote retention prunes MUST NOT fast-skip
        let ret_x = RetentionSummary::from_pruned_map(&BTreeMap::from([(
            ("learning".to_string(), "lrn_x".to_string()),
            "0000000000001000-00000000-rep_a".to_string(),
        )]));
        let snap_pruned = SnapshotManifest {
            snapshot_id: "snap-pruned".into(),
            format_v: crate::SNAPSHOT_FORMAT_VERSION,
            min_cli_version: None,
            created_at: "2026-01-01T00:00:00Z".into(),
            max_hlc: None,
            covered_frontier: ClaimedFrontier::from(BTreeMap::from([("rep_a".to_string(), 2)])),
            covered_segment_names: BTreeSet::from([
                "rep_a/000001-0123456789abcdef.seg.zst".to_string(),
                "rep_a/000002-1123456789abcdef.seg.zst".to_string(),
            ]),
            chunks: Vec::new(),
            table_counts: BTreeMap::new(),
            retention: ret_x.clone(),
        };
        assert!(!state.covers_manifest(&snap_pruned));
        let state_with_ret = FrontierState::compute(None, &applied, &disk, ret_x);
        assert!(state_with_ret.covers_manifest(&snap_pruned));
    }

    #[test]
    fn partition_contiguous_tail_segments_keeps_gaps_deferred_and_folds_same_seq_variants() {
        let base = BTreeMap::from([("rep_a".to_string(), 1)]);
        let segs = vec![
            seg("rep_a", "000002-0123456789abcdef.seg.zst"),
            seg("rep_a", "000004-1123456789abcdef.seg.zst"),
            seg("rep_b", "000001-2123456789abcdef.seg.zst"),
            seg("rep_b", "000001-3123456789abcdef.seg.zst"),
            seg("rep_c", "malformed.seg.zst"),
        ];
        let (merged, contiguous, deferred) = partition_contiguous_tail_segments(&base, segs);
        assert_eq!(merged.get("rep_a"), Some(&2));
        assert_eq!(merged.get("rep_b"), Some(&1));
        assert_eq!(contiguous.len(), 3);
        assert_eq!(deferred.len(), 2);
    }

    #[test]
    fn covered_manifest_subsumption_and_carry_forward_segment_names() {
        let seg1 = "000001-0123456789abcdef.seg.zst";
        let seg2 = "000002-1123456789abcdef.seg.zst";
        let seg3 = "000003-2123456789abcdef.seg.zst";
        let verified = SnapshotManifest {
            snapshot_id: "snap-verified".into(),
            format_v: crate::SNAPSHOT_FORMAT_VERSION,
            min_cli_version: None,
            created_at: "2026-01-01T00:00:00Z".into(),
            max_hlc: None,
            covered_frontier: ClaimedFrontier::from(BTreeMap::from([("rep_a".to_string(), 2)])),
            covered_segment_names: BTreeSet::from([format!("rep_a/{seg1}"), format!("rep_a/{seg2}")]),
            chunks: Vec::new(),
            table_counts: BTreeMap::new(),
            retention: RetentionSummary::default(),
        };
        assert!(FrontierState::is_segment_covered_by_manifest(&verified, "rep_a", seg2));
        assert!(!FrontierState::is_segment_covered_by_manifest(&verified, "rep_a", seg3));
        assert!(!FrontierState::is_segment_covered_by_manifest(&verified, "rep_a", "bad.txt"));
        assert_eq!(FrontierState::verified_frontier_for_manifest(&verified).get("rep_a"), Some(&2));
        let older = SnapshotManifest {
            snapshot_id: "snap-older".into(),
            covered_frontier: ClaimedFrontier::from(BTreeMap::from([("rep_a".to_string(), 1)])),
            covered_segment_names: BTreeSet::from([format!("rep_a/{seg1}")]),
            ..verified.clone()
        };
        let newer = SnapshotManifest {
            snapshot_id: "snap-newer".into(),
            covered_frontier: ClaimedFrontier::from(BTreeMap::from([("rep_a".to_string(), 3)])),
            ..verified.clone()
        };
        let pruned_older = SnapshotManifest {
            retention: RetentionSummary::from_pruned_map(&BTreeMap::from([(
                ("learning".to_string(), "lrn_1".to_string()),
                "0000000000001000-00000000-rep_a".to_string(),
            )])),
            ..older.clone()
        };
        assert!(FrontierState::manifest_subsumes(&verified, &older));
        assert!(!FrontierState::manifest_subsumes(&verified, &pruned_older));
        assert!(!FrontierState::manifest_subsumes(&verified, &newer));

        let remote_snap = SnapshotManifest {
            snapshot_id: "snap-remote".into(),
            covered_frontier: ClaimedFrontier::from(BTreeMap::from([("rep_b".to_string(), 1)])),
            covered_segment_names: BTreeSet::from([
                format!("rep_b/{seg1}"),
                format!("rep_b/{seg3}"),
                "malformed_no_slash".into(),
            ]),
            ..verified.clone()
        };
        let frontier = BTreeMap::from([("rep_a".to_string(), 2), ("rep_b".to_string(), 1)]);
        let applied = BTreeSet::from([format!("rep_a/{seg3}"), format!("rep_b/{seg2}")]);
        let collected = FrontierState::collect_covered_segment_names(
            Some(&verified),
            Some(&remote_snap),
            &applied,
            &frontier,
        );
        assert_eq!(
            collected,
            BTreeSet::from([
                format!("rep_a/{seg1}"),
                format!("rep_a/{seg2}"),
                format!("rep_b/{seg1}"),
            ])
        );

        assert!(FrontierState::manifest_has_covered_history(&verified));
        assert_eq!(FrontierState::manifest_claimed_seq_for(&verified, "rep_a"), 2);
        assert_eq!(FrontierState::manifest_claimed_seq_for(&verified, "rep_z"), 0);
        assert!(!FrontierState::manifest_has_other_replica_history(&verified, "rep_a"));
        assert!(FrontierState::manifest_has_other_replica_history(&verified, "rep_b"));
        assert_eq!(FrontierState::manifest_covered_replica_count(&verified), 1);
        assert_eq!(
            FrontierState::merge_claimed_frontiers(&verified, Some(&remote_snap)),
            BTreeMap::from([("rep_a".to_string(), 2), ("rep_b".to_string(), 1)])
        );
        assert_eq!(
            FrontierState::merge_claimed_frontiers(&verified, None),
            BTreeMap::from([("rep_a".to_string(), 2)])
        );
        assert_eq!(
            FrontierState::serialize_manifest_frontier_json(&verified).unwrap(),
            r#"{"rep_a":2}"#
        );
        // Exact map dominance partial order
        let map_x = BTreeMap::from([(
            ("learning".to_string(), "l1".to_string()),
            "0000000000001000-00000000-rep_a".to_string(),
        )]);
        let map_xy = BTreeMap::from([
            (
                ("learning".to_string(), "l1".to_string()),
                "0000000000002000-00000000-rep_a".to_string(),
            ),
            (
                ("recall_trace".to_string(), "t1".to_string()),
                crate::apply::PERMANENT_PRUNE_HLC.to_string(),
            ),
        ]);
        assert!(RetentionSummary::exact_map_dominates(&map_xy, &map_x));
        assert!(!RetentionSummary::exact_map_dominates(&map_x, &map_xy));

        // ClaimedFrontier wire-transparent JSON parity & capability methods
        let empty_cf = ClaimedFrontier::new();
        assert!(empty_cf.is_empty());
        assert_eq!(empty_cf.replica_count(), 0);
        assert_eq!(serde_json::to_string(&empty_cf).unwrap(), "{}");
        let parsed_cf: ClaimedFrontier = serde_json::from_str(r#"{"rep_a":2}"#).unwrap();
        assert_eq!(
            parsed_cf,
            ClaimedFrontier::from_claimed_map(BTreeMap::from([("rep_a".to_string(), 2)]))
        );
        assert_eq!(parsed_cf.claimed_seq_for("rep_a"), 2);
        assert_eq!(parsed_cf.claimed_seq_for("rep_missing"), 0);
        assert!(!parsed_cf.has_other_replica("rep_a"));
        assert!(parsed_cf.has_other_replica("rep_b"));
    }

    #[test]
    fn frontier_state_exhaustive_manifest_continuity_oracle() {
        let fname = |seq: u64, tag: char| format!("{seq:06}-{tag}123456789abcdef.seg.zst");
        let make_manifest = |claimed: u64, snap_mask: u8, malformed: bool| -> SnapshotManifest {
            let mut frontier = BTreeMap::new();
            if claimed > 0 {
                frontier.insert("rep_a".to_string(), claimed);
            }
            let mut names = BTreeSet::new();
            for seq in 1..=4u64 {
                if (snap_mask & (1 << (seq - 1))) != 0 {
                    names.insert(format!("rep_a/{}", fname(seq, 'a')));
                }
            }
            if malformed {
                names.insert("rep_a/000000-0123456789abcdef.seg.zst".to_string());
            }
            SnapshotManifest {
                snapshot_id: "snap-oracle".into(),
                format_v: crate::SNAPSHOT_FORMAT_VERSION,
                min_cli_version: None,
                created_at: "2026-01-01T00:00:00Z".into(),
                max_hlc: None,
                covered_frontier: ClaimedFrontier::from(frontier),
                covered_segment_names: names,
                chunks: Vec::new(),
                table_counts: BTreeMap::new(),
                retention: RetentionSummary::default(),
            }
        };

        // Pass 1: 5 * 16 * 16 * 2 = 2,560 exhaustive states across claimed × snap × applied × malformed.
        let mut checked = 0usize;
        for claimed in 0..=4u64 {
            for snap_mask in 0..16u8 {
                for applied_mask in 0..16u8 {
                    for malformed in [false, true] {
                        let manifest = make_manifest(claimed, snap_mask, malformed);
                        let mut applied = BTreeSet::new();
                        for seq in 1..=4u64 {
                            if (applied_mask & (1 << (seq - 1))) != 0 {
                                applied.insert(format!("rep_a/{}", fname(seq, 'a')));
                            }
                        }

                        // Independent bitmask oracle (zero calls to production helpers).
                        let mut exp_base = 0u64;
                        while exp_base < claimed && (snap_mask & (1 << exp_base)) != 0 {
                            exp_base += 1;
                        }
                        let claimed_bits: u8 = if claimed == 0 { 0 } else { (1u8 << claimed) - 1 };
                        let healing_mask = applied_mask | (snap_mask & claimed_bits);
                        let mut exp_verified = exp_base;
                        while exp_verified < 4 && (healing_mask & (1 << exp_verified)) != 0 {
                            exp_verified += 1;
                        }
                        let higher_healing_gap =
                            (1..=4u64).any(|s| s > exp_verified && (healing_mask & (1 << (s - 1))) != 0);
                        let unclaimed_extra =
                            (1..=4u64).any(|s| s > claimed && (snap_mask & (1 << (s - 1))) != 0);
                        let unverified_claim = claimed > exp_verified;
                        let exp_has_gaps =
                            malformed || higher_healing_gap || unclaimed_extra || unverified_claim;
                        let exp_consistent = !malformed && exp_base == claimed && !unclaimed_extra;

                        let val = FrontierState::validate_manifest(&manifest);
                        assert_eq!(
                            val.is_consistent(),
                            exp_consistent,
                            "validate_manifest mismatch: claimed={claimed} snap={snap_mask:#06b} malformed={malformed}"
                        );
                        assert_eq!(
                            FrontierState::verified_frontier_for_manifest(&manifest)
                                .get("rep_a")
                                .copied()
                                .unwrap_or(0),
                            exp_base
                        );

                        let st = FrontierState::compute(
                            Some(&manifest),
                            &applied,
                            &[],
                            RetentionSummary::default(),
                        );
                        assert_eq!(
                            st.snapshot_base.get("rep_a").copied().unwrap_or(0),
                            exp_base,
                            "snapshot_base mismatch: claimed={claimed} snap={snap_mask:#06b} app={applied_mask:#06b}"
                        );
                        assert_eq!(
                            st.verified_contiguous.get("rep_a").copied().unwrap_or(0),
                            exp_verified,
                            "verified_contiguous mismatch: claimed={claimed} snap={snap_mask:#06b} app={applied_mask:#06b}"
                        );
                        assert_eq!(
                            st.has_gaps(),
                            exp_has_gaps,
                            "has_gaps mismatch: claimed={claimed} snap={snap_mask:#06b} app={applied_mask:#06b} mal={malformed}"
                        );
                        assert_eq!(st.is_clean_for_compaction(), !exp_has_gaps);
                        for name in &st.verified_segment_names {
                            let (_, seq, _, _) = parse_segment_key(name).unwrap();
                            assert!(seq <= exp_verified);
                        }
                        checked += 1;
                    }
                }
            }
        }
        assert_eq!(checked, 2560);

        // Pass 2: 4 * 8 * 8 * 4 = 1,024 fork-interaction states.
        let mut fork_checked = 0usize;
        for claimed in 0..=3u64 {
            for snap_mask in 0..8u8 {
                for applied_mask in 0..8u8 {
                    for fork_seq in 0..=3u64 {
                        let manifest = make_manifest(claimed, snap_mask, false);
                        let mut applied = BTreeSet::new();
                        let mut disk = Vec::new();
                        for seq in 1..=3u64 {
                            if (applied_mask & (1 << (seq - 1))) != 0 {
                                applied.insert(format!("rep_a/{}", fname(seq, 'a')));
                                disk.push(seg("rep_a", &fname(seq, 'a')));
                            }
                        }
                        if fork_seq > 0 {
                            disk.push(seg("rep_a", &fname(fork_seq, 'b')));
                        }
                        let st = FrontierState::compute(
                            Some(&manifest),
                            &applied,
                            &disk,
                            RetentionSummary::default(),
                        );
                        let claimed_snap_mask = snap_mask & ((1u8 << claimed) - 1);
                        let absorbed_has_fork_seq = fork_seq > 0
                            && (((claimed_snap_mask | applied_mask) & (1 << (fork_seq - 1))) != 0);
                        assert_eq!(st.has_forks(), absorbed_has_fork_seq);
                        if absorbed_has_fork_seq {
                            assert!(!st.is_clean_for_compaction());
                            assert!(!st.covers(&BTreeMap::from([("rep_a".to_string(), fork_seq)])));
                        }
                        fork_checked += 1;
                    }
                }
            }
        }
        assert_eq!(fork_checked, 1024);
    }

    #[test]
    fn unclaimed_manifest_variants_never_satisfy_covers_manifest_or_absorb_forks_and_subsumption_validates_existing() {
        let seg1_a = "000001-aaaaaaaaaaaaaaaa.seg.zst";
        let seg2_x = "000002-xxxxxxxxxxxxxxxx.seg.zst";
        let seg2_y = "000002-yyyyyyyyyyyyyyyy.seg.zst";
        let make_snap = |id: &str, claimed: u64, names: &[&str]| SnapshotManifest {
            snapshot_id: id.into(),
            format_v: crate::SNAPSHOT_FORMAT_VERSION,
            min_cli_version: None,
            created_at: "2026-01-01T00:00:00Z".into(),
            max_hlc: None,
            covered_frontier: ClaimedFrontier::from(BTreeMap::from([("rep_a".to_string(), claimed)])),
            covered_segment_names: names.iter().map(|s| format!("rep_a/{s}")).collect(),
            chunks: Vec::new(),
            table_counts: BTreeMap::new(),
            retention: RetentionSummary::default(),
        };

        // Local claims R=1 with unclaimed 2:X; only 2:Y was actually applied.
        let local_unclaimed = make_snap("snap-local-unclaimed", 1, &[seg1_a, seg2_x]);
        let applied = BTreeSet::from([format!("rep_a/{seg2_y}")]);
        let disk = vec![
            LocalSegmentRef { replica_id: "rep_a".into(), filename: seg2_y.into(), path: std::path::PathBuf::from(seg2_y), byte_size: 16 },
            LocalSegmentRef { replica_id: "rep_a".into(), filename: seg2_x.into(), path: std::path::PathBuf::from(seg2_x), byte_size: 16 },
        ];
        let st = FrontierState::compute(Some(&local_unclaimed), &applied, &disk, RetentionSummary::default());
        assert!(!st.verified_segment_names.contains(&format!("rep_a/{seg2_x}")));
        assert!(st.has_forks(), "unclaimed 2:X on disk must NOT be credited as absorbed");

        // Even without 2:X on disk, valid remote snapshot containing {1:A, 2:X} must NOT be covered.
        let st_no_disk_x = FrontierState::compute(Some(&local_unclaimed), &applied, &disk[..1], RetentionSummary::default());
        let remote_x = make_snap("snap-remote-x", 2, &[seg1_a, seg2_x]);
        assert!(!st_no_disk_x.covers_manifest(&remote_x));

        // manifest_subsumes_segments MUST validate existing manifest fail-closed too.
        let broken_existing = make_snap("snap-broken-existing", 2, &[seg1_a]);
        assert!(!FrontierState::manifest_subsumes_segments(&remote_x, &broken_existing));
        assert!(!FrontierState::manifest_subsumes(&remote_x, &broken_existing));

        // validate_manifest rejects explicit claimed==0 entries consistently.
        let zero_claim = make_snap("snap-zero-claim", 0, &[]);
        assert!(!FrontierState::validate_manifest(&zero_claim).is_consistent());

        // Malformed-only compaction failure reports offending name cleanly.
        let mut malformed_only = make_snap("snap-mal-only", 1, &[seg1_a]);
        malformed_only.covered_segment_names.insert("rep_a/bad_seg_name.seg.zst".into());
        let st_mal = FrontierState::compute(Some(&malformed_only), &BTreeSet::new(), &[], RetentionSummary::default());
        let err_msg = st_mal.check_compaction_allowed().unwrap_err().to_string();
        assert!(err_msg.contains("malformed_names=1") && err_msg.contains("bad_seg_name.seg.zst"), "{err_msg}");

        // partition_contiguous_tail_segments routes seq==0 to deferred (malformed).
        let zero_seg = LocalSegmentRef {
            replica_id: "rep_a".into(),
            filename: "000000-aaaaaaaaaaaaaaaa.seg.zst".into(),
            path: std::path::PathBuf::from("000000-aaaaaaaaaaaaaaaa.seg.zst"),
            byte_size: 16,
        };
        let (_, contig, deferred) = partition_contiguous_tail_segments(&BTreeMap::new(), vec![zero_seg]);
        assert!(contig.is_empty());
        assert_eq!(deferred.len(), 1);
    }

    #[test]
    fn manifest_validation_and_subsumption_reject_inconsistent_manifests() {
        let seg1 = "000001-0123456789abcdef.seg.zst";
        let seg2 = "000002-1123456789abcdef.seg.zst";
        let empty_existing = SnapshotManifest {
            snapshot_id: "snap-empty".into(),
            format_v: crate::SNAPSHOT_FORMAT_VERSION,
            min_cli_version: None,
            created_at: "2026-01-01T00:00:00Z".into(),
            max_hlc: None,
            covered_frontier: ClaimedFrontier::new(),
            covered_segment_names: BTreeSet::new(),
            chunks: Vec::new(),
            table_counts: BTreeMap::new(),
            retention: RetentionSummary::default(),
        };
        let mut unverified_claim = empty_existing.clone();
        unverified_claim.snapshot_id = "snap-unverified".into();
        unverified_claim.covered_frontier =
            ClaimedFrontier::from(BTreeMap::from([("rep_a".to_string(), 2)]));
        unverified_claim.covered_segment_names = BTreeSet::from([format!("rep_a/{seg1}")]);
        assert!(FrontierState::ensure_manifest_consistent(&unverified_claim).is_err());
        assert!(!FrontierState::manifest_subsumes_segments(&unverified_claim, &empty_existing));
        assert!(!FrontierState::manifest_subsumes(&unverified_claim, &empty_existing));

        let mut unclaimed_extra = empty_existing.clone();
        unclaimed_extra.snapshot_id = "snap-unclaimed".into();
        unclaimed_extra.covered_frontier =
            ClaimedFrontier::from(BTreeMap::from([("rep_a".to_string(), 1)]));
        unclaimed_extra.covered_segment_names =
            BTreeSet::from([format!("rep_a/{seg1}"), format!("rep_a/{seg2}")]);
        assert!(FrontierState::ensure_manifest_consistent(&unclaimed_extra).is_err());
        assert!(!FrontierState::manifest_subsumes_segments(&unclaimed_extra, &empty_existing));

        let mut malformed_zero = empty_existing.clone();
        malformed_zero.snapshot_id = "snap-zero".into();
        malformed_zero.covered_segment_names = BTreeSet::from([
            "rep_a/000000-0123456789abcdef.seg.zst".to_string(),
            "rep_a/000001.seg.zst".to_string(),
            "/000001-0123456789abcdef.seg.zst".to_string(),
            "rep_a/sub/000001-0123456789abcdef.seg.zst".to_string(),
        ]);
        let val = FrontierState::validate_manifest(&malformed_zero);
        assert_eq!(val.malformed_segment_names.len(), 4);
        assert!(!val.is_consistent());
        assert!(!FrontierState::is_segment_covered_by_manifest(
            &malformed_zero,
            "rep_a",
            "000000-0123456789abcdef.seg.zst"
        ));

        // covers_manifest MUST fail closed on an inconsistent target even when local covers seq 1..=2.
        let local = FrontierState::compute(
            None,
            &BTreeSet::from([format!("rep_a/{seg1}"), format!("rep_a/{seg2}")]),
            &[],
            RetentionSummary::default(),
        );
        assert!(!local.covers_manifest(&unclaimed_extra));
        assert!(!local.covers_manifest(&unverified_claim));

        // Explicit zero claim (`covered_frontier = {A:1, B:0}`) MUST fail both validate_manifest
        // and FrontierState::compute compaction checks.
        let mut zero_claim = empty_existing.clone();
        zero_claim.snapshot_id = "snap-zero-claim".into();
        zero_claim.covered_frontier = ClaimedFrontier::from(BTreeMap::from([
            ("rep_a".to_string(), 1),
            ("rep_b".to_string(), 0),
        ]));
        zero_claim.covered_segment_names = BTreeSet::from([format!("rep_a/{seg1}")]);
        assert!(!FrontierState::validate_manifest(&zero_claim).is_consistent());
        let st_zero = FrontierState::compute(
            Some(&zero_claim),
            &BTreeSet::new(),
            &[],
            RetentionSummary::default(),
        );
        assert!(st_zero.has_gaps());
        assert!(!st_zero.is_clean_for_compaction());
        assert!(st_zero.check_compaction_allowed().is_err());
    }
}
