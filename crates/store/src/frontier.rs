use crate::oplog::{extract_hash_from_seg_name, extract_seq_from_seg_name, LocalSegmentRef};
use crate::snapshot::{RetentionSummary, SnapshotManifest};
use anyhow::Result;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionDeferredDueToGapsError {
    pub gap_replicas: Vec<String>,
    pub forked_replicas: Vec<String>,
}

impl fmt::Display for CompactionDeferredDueToGapsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "compaction_deferred_due_to_gaps: gaps={:?}, forks={:?}",
            self.gap_replicas, self.forked_replicas
        )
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
    pub retention: RetentionSummary,
}

type ReplicaSeqHashes = BTreeMap<String, BTreeMap<u64, BTreeSet<String>>>;

fn index_applied_keys(applied_keys: &BTreeSet<String>) -> ReplicaSeqHashes {
    let mut map: ReplicaSeqHashes = BTreeMap::new();
    for key in applied_keys {
        let Some((rep, fname)) = key.split_once('/') else {
            continue;
        };
        let (Some(seq), Some(hash)) = (
            extract_seq_from_seg_name(fname),
            extract_hash_from_seg_name(fname),
        ) else {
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
        let (Some(seq), Some(hash)) = (
            extract_seq_from_seg_name(&seg.filename),
            extract_hash_from_seg_name(&seg.filename),
        ) else {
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
        if let Some((rep, fname)) = key.split_once('/') {
            if let Some(seq) = extract_seq_from_seg_name(fname) {
                out.entry(rep).or_default().entry(seq).or_default().insert(fname);
            }
        }
    }
    out
}

fn index_manifest_segments_by_rep_seq(
    snap: &SnapshotManifest,
) -> BTreeMap<&str, BTreeMap<u64, BTreeSet<&str>>> {
    index_segment_names_by_rep_seq(&snap.covered_segment_names)
}

impl FrontierState {
    /// True iff `manifest` claims coverage for at least one replica.
    pub fn manifest_has_covered_history(manifest: &SnapshotManifest) -> bool {
        !manifest.covered_frontier.is_empty()
    }

    /// Return the claimed frontier sequence number for `replica_id` in `manifest` (`0` if absent).
    /// Note: claimed sequence numbers are ONLY for replica-collision / WAL-floor / merge-base
    /// calculations — NEVER for irreversible GC or pull-skip (use [`Self::is_segment_covered_by_manifest`]).
    pub fn manifest_claimed_seq_for(manifest: &SnapshotManifest, replica_id: &str) -> u64 {
        manifest.covered_frontier.get(replica_id).copied().unwrap_or(0)
    }

    /// True iff `manifest` claims coverage for any replica other than `replica_id`.
    pub fn manifest_has_other_replica_history(
        manifest: &SnapshotManifest,
        replica_id: &str,
    ) -> bool {
        manifest.covered_frontier.keys().any(|rep| rep != replica_id)
    }

    /// Number of distinct replicas recorded in `manifest`'s covered frontier.
    pub fn manifest_covered_replica_count(manifest: &SnapshotManifest) -> usize {
        manifest.covered_frontier.len()
    }

    /// Element-wise max of claimed frontiers across `local` and optional `remote` manifests.
    pub fn merge_claimed_frontiers(
        local: &SnapshotManifest,
        remote: Option<&SnapshotManifest>,
    ) -> BTreeMap<String, u64> {
        let mut merged = local.covered_frontier.clone();
        if let Some(rm) = remote {
            for (rep, &seq) in &rm.covered_frontier {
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

    /// Return the verified covered frontier map of `manifest` (`format_v == 3` guarantees all
    /// manifests carry verified contiguous frontiers and exact content-addressed segment names).
    pub fn verified_frontier_for_manifest(manifest: &SnapshotManifest) -> BTreeMap<String, u64> {
        manifest.covered_frontier.clone()
    }

    /// Single semantic authority proving whether a specific segment `(replica_id, plain_filename)`
    /// is explicitly absorbed and safe for replay deduplication, pull-skip, or irreversible GC
    /// under `manifest`. Requires exact content-addressed filename membership in `covered_segment_names`.
    pub fn is_segment_covered_by_manifest(
        manifest: &SnapshotManifest,
        replica_id: &str,
        plain_filename: &str,
    ) -> bool {
        let Some(seq) = extract_seq_from_seg_name(plain_filename) else {
            return false;
        };
        let covered_seq = manifest.covered_frontier.get(replica_id).copied().unwrap_or(0);
        seq <= covered_seq
            && manifest
                .covered_segment_names
                .contains(&format!("{replica_id}/{plain_filename}"))
    }

    /// Collect the cumulative `"{replica_id}/{plain_filename}"` set of segments covered by a new
    /// snapshot built from optional parent manifest(s) plus `applied_keys` within `frontier`.
    pub fn collect_covered_segment_names(
        local_snap: Option<&SnapshotManifest>,
        remote_snap: Option<&SnapshotManifest>,
        applied_keys: &BTreeSet<String>,
        frontier: &BTreeMap<String, u64>,
    ) -> BTreeSet<String> {
        let mut names = BTreeSet::new();
        for snap in [local_snap, remote_snap].into_iter().flatten() {
            for key in &snap.covered_segment_names {
                if let Some((rep, fname)) = key.split_once('/') {
                    let cov = frontier.get(rep).copied().unwrap_or(0);
                    if extract_seq_from_seg_name(fname).is_some_and(|seq| seq <= cov) {
                        names.insert(key.clone());
                    }
                }
            }
        }
        for key in applied_keys {
            if let Some((rep, fname)) = key.split_once('/') {
                let cov = frontier.get(rep).copied().unwrap_or(0);
                if extract_seq_from_seg_name(fname).is_some_and(|seq| seq <= cov) {
                    names.insert(key.clone());
                }
            }
        }
        names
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
        let snapshot_base = local_snap
            .map(|m| m.covered_frontier.clone())
            .unwrap_or_default();
        let snap_by_rep = local_snap
            .map(|m| index_applied_keys(&m.covered_segment_names))
            .unwrap_or_default();
        let applied_by_rep = index_applied_keys(applied_keys);
        let disk_by_rep = index_disk_segments(on_disk_segments);

        let mut all_reps: BTreeSet<String> = snapshot_base.keys().cloned().collect();
        all_reps.extend(snap_by_rep.keys().cloned());
        all_reps.extend(applied_by_rep.keys().cloned());
        all_reps.extend(disk_by_rep.keys().cloned());

        let mut verified_contiguous = BTreeMap::new();
        let mut gap_seqs = BTreeMap::new();
        let mut forked_seqs = BTreeMap::new();

        for rep in all_reps {
            let forks = detect_unabsorbed_replica_forks(
                snap_by_rep.get(&rep),
                applied_by_rep.get(&rep),
                disk_by_rep.get(&rep),
            );
            let base = snapshot_base.get(&rep).copied().unwrap_or(0);
            let mut rep_gaps = BTreeSet::new();
            let verified_cur =
                advance_contiguous_from(base, applied_by_rep.get(&rep), &forks, Some(&mut rep_gaps));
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

        let mut verified_segment_names = BTreeSet::new();
        if let Some(snap) = local_snap {
            verified_segment_names.extend(snap.covered_segment_names.iter().cloned());
        }
        verified_segment_names.extend(applied_keys.iter().cloned());

        Self {
            snapshot_base,
            verified_contiguous,
            verified_segment_names,
            gap_seqs,
            forked_seqs,
            retention,
        }
    }

    pub fn has_gaps(&self) -> bool {
        !self.gap_seqs.is_empty()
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
        if !self.retention.dominates_header(&target.retention) {
            return false;
        }
        if target.covered_frontier.is_empty() && target.covered_segment_names.is_empty() {
            return true;
        }
        if target.covered_segment_names.is_empty() || !self.covers(&target.covered_frontier) {
            return false;
        }
        target
            .covered_segment_names
            .iter()
            .all(|name| self.verified_segment_names.contains(name))
    }

    /// Segment-and-frontier subsumption only (MUST be paired with [`RetentionSummary::exact_map_dominates`]
    /// over loaded chunks before permitting destructive replacement).
    pub fn manifest_subsumes_segments(
        candidate: &SnapshotManifest,
        existing: &SnapshotManifest,
    ) -> bool {
        if existing.covered_frontier.is_empty() && existing.covered_segment_names.is_empty() {
            return true;
        }
        !existing.covered_segment_names.is_empty()
            && existing
                .covered_segment_names
                .is_subset(&candidate.covered_segment_names)
            && existing.covered_frontier.iter().all(|(rep, &seq)| {
                candidate.covered_frontier.get(rep).copied().unwrap_or(0) >= seq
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
        }))
    }
}

/// Partition uncovered segments for a shadow snapshot merge into:
/// - `merged_frontier`: strictly contiguous prefix advancing from `base_frontier` without forks
/// - `contiguous_segments`: segments folded into the merged snapshot (`seq <= merged_frontier[rep]`)
/// - `deferred_tail_segments`: gapped or forked segments kept strictly OUTSIDE the snapshot so
///   `Snapshot ∩ Tail == ∅` always holds (`B01-1`).
pub fn partition_contiguous_tail_segments(
    base_frontier: &BTreeMap<String, u64>,
    segments: Vec<LocalSegmentRef>,
) -> (
    BTreeMap<String, u64>,
    Vec<LocalSegmentRef>,
    Vec<LocalSegmentRef>,
) {
    let mut by_rep: BTreeMap<String, BTreeMap<u64, Vec<LocalSegmentRef>>> = BTreeMap::new();
    let mut malformed = Vec::new();
    for seg in segments {
        if let (Some(seq), Some(_)) = (
            extract_seq_from_seg_name(&seg.filename),
            extract_hash_from_seg_name(&seg.filename),
        ) {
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

    for (rep, seq_map) in by_rep {
        let mut cur = merged_frontier.get(&rep).copied().unwrap_or(0);
        let mut halted = false;
        for (seq, mut group) in seq_map {
            if seq <= cur {
                // Late-arriving colliding variant within already-verified prefix: safe to fold
                // via the immutable MV-Register while adding its exact filename to covered names.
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
            created_at: "2026-01-01T00:00:00Z".into(),
            max_hlc: None,
            covered_frontier: BTreeMap::from([("rep_a".to_string(), 2)]),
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
            created_at: "2026-01-01T00:00:00Z".into(),
            max_hlc: None,
            covered_frontier: BTreeMap::from([("rep_a".to_string(), 2)]),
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
            covered_frontier: BTreeMap::from([("rep_a".to_string(), 1)]),
            covered_segment_names: BTreeSet::from([format!("rep_a/{seg1}")]),
            ..verified.clone()
        };
        let newer = SnapshotManifest {
            snapshot_id: "snap-newer".into(),
            covered_frontier: BTreeMap::from([("rep_a".to_string(), 3)]),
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
            covered_frontier: BTreeMap::from([("rep_b".to_string(), 1)]),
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
    }
}
