use super::row_mappers::*;
use super::*;
use super::commit::{
    ensure_projection_clean, list_unapplied_local_segments_in_conn, GraphDirtyGuard,
};
use super::open::rebuild_conn_from_snapshot_or_oplog;
use super::shadow_db::{
    activate_and_swap_shadow_db, build_shadow_merge_db, build_shadow_restore_db,
    cleanup_failed_restore_stage, compute_compaction_inputs, compute_frontier_state_in_conn,
    finalize_local_snapshot_commit, persist_snapshot_meta_in_tx,
    reconcile_failed_snapshot_activation, CompactionInputs, ShadowCommitPayload, ShadowMergeInput,
    ShadowSwapTarget, DEFAULT_SWAP_DRAIN_TIMEOUT,
};
use super::staged_tails::StagedTailEntry;
use crate::frontier::FrontierState;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorReport {
    pub ok: bool,
    pub sealed_segments: usize,
    pub total_ops_replayed: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    #[serde(default)]
    pub snapshot_chunks: usize,
    pub live_counts: BTreeMap<String, i64>,
    pub rebuilt_counts: BTreeMap<String, i64>,
    pub count_mismatches: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub content_mismatches: Vec<String>,
    pub dangling_active_load_next: Vec<String>,
}

struct DoctorLockedSnapshot {
    snap_opt: Option<SnapshotManifest>,
    sealed_segments: usize,
    total_ops_replayed: usize,
    live_counts: BTreeMap<String, i64>,
    rebuilt_counts: BTreeMap<String, i64>,
    content_mismatches: Vec<String>,
    graph: Arc<MemoryGraph>,
}

impl Store {
    pub fn table_counts(&self) -> Result<BTreeMap<String, i64>> {
        let conn = self.open_read_conn()?;
        collect_table_counts(&conn)
    }

    pub fn control_plane_digests(
        &self,
        include_local_hydrated: bool,
    ) -> Result<BTreeMap<String, crate::replay_guard::TableStateDigest>> {
        let conn = self.open_read_conn()?;
        crate::replay_guard::compute_control_plane_digests(&conn, include_local_hydrated)
    }

    pub fn diff_control_plane_with(
        &self,
        other: &Store,
        include_local_hydrated: bool,
    ) -> Result<Vec<String>> {
        if std::ptr::eq(self, other) {
            return Ok(Vec::new());
        }
        let left = self.open_read_conn()?;
        let right = other.open_read_conn()?;
        crate::replay_guard::diff_control_plane_state(&left, &right, include_local_hydrated)
    }

    /// Automated Golden Invariant check:
    /// 1. Verify BLAKE3 hashes of every sealed `.seg.zst`.
    /// 2. Replay all ops into a fresh temporary SQLite DB.
    /// 3. Compare exact row counts across every table against live `cache/index.db`.
    /// 4. Check for dangling active `load_next` edges.
    pub fn doctor_verify(&self) -> Result<DoctorReport> {
        let mut temp_conn = Connection::open_in_memory()?;
        configure_and_init(&temp_conn)?;
        let snap = self.with_writer(&mut temp_conn, StoreShared::doctor_verify_locked)?;

        let mut mismatches = Vec::new();
        for (tbl, live_val) in &snap.live_counts {
            let reb_val = snap.rebuilt_counts.get(tbl).copied().unwrap_or(-1);
            if *live_val != reb_val {
                mismatches.push(format!("{}: live={} rebuilt={}", tbl, live_val, reb_val));
            }
        }
        let mut dangling = Vec::new();
        for (k, node) in &snap.graph.nodes_by_key {
            if node.status != "active" {
                continue;
            }
            for child in &node.load_next {
                if !snap.graph.nodes_by_key.contains_key(child) {
                    dangling.push(format!("{} -> {}", k, child));
                }
            }
        }

        let (snapshot_id, snapshot_chunks) = match snap.snap_opt {
            Some(m) => (Some(m.snapshot_id), m.chunks.len()),
            None => (None, 0),
        };

        Ok(DoctorReport {
            ok: mismatches.is_empty() && snap.content_mismatches.is_empty() && dangling.is_empty(),
            sealed_segments: snap.sealed_segments,
            total_ops_replayed: snap.total_ops_replayed,
            snapshot_id,
            snapshot_chunks,
            live_counts: snap.live_counts,
            rebuilt_counts: snap.rebuilt_counts,
            count_mismatches: mismatches,
            content_mismatches: snap.content_mismatches,
            dangling_active_load_next: dangling,
        })
    }

    pub fn latest_local_snapshot(&self) -> Result<Option<SnapshotManifest>> {
        SnapshotManager::load_latest_local_manifest(&self.shared().store_dir)
    }

    pub fn frontier_state(&self) -> Result<FrontierState> {
        let conn = self.open_read_conn()?;
        compute_frontier_state_in_conn(&conn, &self.shared().store_dir)
    }

    pub fn applied_frontier(&self) -> Result<BTreeMap<String, u64>> {
        Ok(self.frontier_state()?.verified_contiguous)
    }

    /// Return exact monotonic retention suppression map `(entity_kind, entity_id) -> pruned_through_hlc`
    /// from the live projection for exact dominance verification against remote snapshots (`P1-02`).
    pub fn pruned_retention_map(&self) -> Result<BTreeMap<(String, String), String>> {
        let conn = self.open_read_conn()?;
        Ok(crate::apply::load_pruned_retention_map(&conn)?)
    }

    pub fn compact_local(
        &self,
        retention_days: u32,
        prune_local_segments: bool,
    ) -> Result<(SnapshotManifest, LocalCompactReport)> {
        self.compact_local_with_chunk_limit(
            retention_days,
            prune_local_segments,
            MAX_RAW_CHUNK_BYTES,
        )
    }

    pub fn compact_local_with_chunk_limit(
        &self,
        retention_days: u32,
        prune_local_segments: bool,
        max_raw_chunk_bytes: usize,
    ) -> Result<(SnapshotManifest, LocalCompactReport)> {
        self.with_writer(
            (retention_days, prune_local_segments, max_raw_chunk_bytes),
            StoreShared::compact_local_with_chunk_limit_locked,
        )
    }

    /// Stage a chunked snapshot on disk without mutating live SQLite or `snapshots/latest.json`.
    /// Used by remote compaction so a failed remote push never poisons the local snapshot pointer.
    pub fn stage_local_snapshot(&self, retention_days: u32) -> Result<StagedLocalSnapshot> {
        self.with_writer(retention_days, StoreShared::stage_local_snapshot_locked)
    }

    /// Commit a previously staged snapshot locally after its remote upload succeeds.
    /// If any row pruned in the staged snapshot was concurrently modified during the upload
    /// window, atomically rebuilds live SQLite from `staged.manifest + current tail` so
    /// `live_counts` and cold replay remain 100% identical (`B02-7`).
    pub fn activate_staged_snapshot(
        &self,
        staged: &StagedLocalSnapshot,
    ) -> Result<LocalCompactReport> {
        struct ReleaseOnExit<'a> {
            set: &'a Mutex<HashSet<String>>,
            snapshot_id: String,
        }
        impl Drop for ReleaseOnExit<'_> {
            fn drop(&mut self) {
                if let Ok(mut guard) = self.set.lock() {
                    guard.remove(&self.snapshot_id);
                }
            }
        }
        let _release = ReleaseOnExit {
            set: &self.shared().in_flight_staged_snapshots,
            snapshot_id: staged.manifest.snapshot_id.clone(),
        };
        self.with_writer(staged, StoreShared::activate_staged_snapshot_locked)
    }

    pub fn abort_staged_snapshot(&self, snapshot_id: &str) {
        self.with_writer(snapshot_id, StoreShared::abort_staged_snapshot_locked);
    }

    /// Atomically install a remote chunked snapshot into a shadow SQLite DB, replay all uncovered
    /// local & remote tail segments + `current.wal`, rebuild FTS5 + MemoryGraph, and swap live `index.db`.
    /// Stages chunks/manifest first and activates `snapshots/latest.json` only after full shadow verification.
    pub fn restore_from_remote_snapshot(
        &self,
        manifest: &SnapshotManifest,
        chunks: &[(String, Vec<u8>)],
        prune_covered_local: bool,
    ) -> Result<SnapshotRestoreReport> {
        self.with_writer(
            (manifest, chunks, &[] as &[StagedTailEntry], prune_covered_local),
            StoreShared::restore_from_remote_snapshot_locked,
        )
    }

    /// Guarded remote snapshot bootstrap: verifies under `Store::writer` that the local snapshot
    /// generation has not changed since `expected_local_snapshot_id` was inspected. If a concurrent
    /// local compaction created an unpublished snapshot in the interim, atomically merges both
    /// snapshots instead of overwriting local history and returns `merged_concurrent_local = true`.
    pub fn restore_or_merge_remote_snapshot(
        &self,
        manifest: &SnapshotManifest,
        chunks: &[(String, Vec<u8>)],
        expected_local_snapshot_id: Option<&str>,
        prune_covered_local: bool,
    ) -> Result<(SnapshotRestoreReport, bool)> {
        self.restore_or_merge_remote_snapshot_with_staged_tails(
            manifest,
            chunks,
            &[],
            expected_local_snapshot_id,
            prune_covered_local,
        )
    }

    /// Guarded remote snapshot bootstrap with staged remote tail segments kept outside `store/ops/`
    /// until `snapshots/latest.json` activates atomically under `Store::writer` (`SEAM_01`).
    pub fn restore_or_merge_remote_snapshot_with_staged_tails(
        &self,
        manifest: &SnapshotManifest,
        chunks: &[(String, Vec<u8>)],
        staged_tails: &[StagedTailEntry],
        expected_local_snapshot_id: Option<&str>,
        prune_covered_local: bool,
    ) -> Result<(SnapshotRestoreReport, bool)> {
        self.with_writer(
            (
                manifest,
                chunks,
                staged_tails,
                expected_local_snapshot_id,
                prune_covered_local,
            ),
            StoreShared::restore_or_merge_remote_snapshot_locked,
        )
    }

    /// Reconcile an incoming remote snapshot with a divergent local compacted snapshot and all
    /// uncovered local tail segments in `store/ops/` into a single merged local snapshot atomically.
    pub fn merge_remote_snapshot(
        &self,
        remote_manifest: &SnapshotManifest,
        chunks: &[(String, Vec<u8>)],
        local_manifest: &SnapshotManifest,
        prune_covered_local: bool,
    ) -> Result<SnapshotRestoreReport> {
        self.merge_remote_snapshot_with_staged_tails(
            remote_manifest,
            chunks,
            local_manifest,
            &[],
            prune_covered_local,
        )
    }

    /// Reconcile an incoming remote snapshot with a divergent local compacted snapshot plus staged
    /// remote tail segments (`SEAM_01`); contiguous staged tails absorbed into the merged snapshot
    /// are never published into `store/ops/`.
    pub fn merge_remote_snapshot_with_staged_tails(
        &self,
        remote_manifest: &SnapshotManifest,
        chunks: &[(String, Vec<u8>)],
        local_manifest: &SnapshotManifest,
        staged_tails: &[StagedTailEntry],
        prune_covered_local: bool,
    ) -> Result<SnapshotRestoreReport> {
        self.with_writer(
            (
                remote_manifest,
                chunks,
                local_manifest,
                staged_tails,
                prune_covered_local,
            ),
            StoreShared::merge_remote_snapshot_locked,
        )
    }

    /// Crash-atomically fold contiguous uncovered local segments in `store/ops/` (including any
    /// late-arriving colliding variants with `seq <= local_manifest.covered_frontier[rep]`) into a
    /// new local snapshot while deferring any gapped tails outside the snapshot (`Wave 2`).
    pub fn absorb_uncovered_tails_into_local_snapshot(
        &self,
        local_manifest: &SnapshotManifest,
        prune_covered_local: bool,
    ) -> Result<SnapshotRestoreReport> {
        self.with_writer(
            (local_manifest, prune_covered_local),
            StoreShared::absorb_uncovered_tails_locked,
        )
    }
}

impl StoreShared {
    fn doctor_verify_locked(
        &self,
        ws: &mut WriteState,
        temp_conn: &mut Connection,
    ) -> Result<DoctorLockedSnapshot> {
        let (snap_opt, sealed_segments, total_ops_replayed, _deferred_purges) =
            rebuild_conn_from_snapshot_or_oplog(
                temp_conn,
                &self.store_dir,
                &self.data_store_dir,
                None,
            )?;
        let live_counts = collect_table_counts(&ws.conn)?;
        let rebuilt_counts = collect_table_counts(temp_conn)?;
        let content_mismatches =
            crate::replay_guard::diff_control_plane_state(&ws.conn, temp_conn, true)?;
        let graph = self.graph_with_writer_locked(ws);
        Ok(DoctorLockedSnapshot {
            snap_opt,
            sealed_segments,
            total_ops_replayed,
            live_counts,
            rebuilt_counts,
            content_mismatches,
            graph,
        })
    }

    fn compact_local_with_chunk_limit_locked(
        &self,
        ws: &mut WriteState,
        (retention_days, prune_local_segments, max_raw_chunk_bytes): (u32, bool, usize),
    ) -> Result<(SnapshotManifest, LocalCompactReport)> {
        let _ = self.seal_wal_and_mark_applied_locked(ws)?;
        let unapplied = list_unapplied_local_segments_in_conn(&ws.conn, &self.store_dir)?;
        let unapplied_paths: Vec<PathBuf> = unapplied.into_iter().map(|s| s.path).collect();
        let _ = self.apply_segment_paths_locked(ws, &unapplied_paths)?;
        let CompactionInputs {
            verified_frontier,
            covered_segment_names,
            max_hlc,
        } = compute_compaction_inputs(&ws.conn, &self.store_dir)?;
        let prev_snapshot_id = SnapshotManager::latest_pointer_snapshot_id(&self.store_dir)?;
        let prune_at = chrono::Utc::now();

        let budget = self.persistence_budget();
        let (manifest, expired_rows_pruned) = {
            let tx = ws.conn.transaction()?;
            let expired =
                SnapshotManager::prune_expired_rows_in_conn(&tx, retention_days, prune_at)?;
            let manifest = SnapshotManager::write_staged_local_snapshot_with_budget(
                &tx,
                &self.store_dir,
                verified_frontier,
                covered_segment_names,
                max_hlc,
                max_raw_chunk_bytes,
                budget.max_snapshot_compressed_bytes,
            )?;
            persist_snapshot_meta_in_tx(&tx, &manifest)?;
            if let Err(err) =
                SnapshotManager::activate_local_snapshot(&self.store_dir, &manifest.snapshot_id)
            {
                drop(tx);
                reconcile_failed_snapshot_activation(
                    ws,
                    &self.projection_dirty_for_reads,
                    &self.store_dir,
                    prev_snapshot_id.as_deref(),
                    &manifest.snapshot_id,
                    None,
                );
                return Err(err);
            }
            if let Err(err) = tx.commit() {
                self.mark_projection_dirty(ws);
                return Err(err.into());
            }
            (manifest, expired)
        };

        let mut dirty_guard = GraphDirtyGuard::arm(&self.graph_dirty, expired_rows_pruned > 0);
        let protected = self.in_flight_staged_snapshot_ids();
        let report = finalize_local_snapshot_commit(
            &self.store_dir,
            &ws.conn,
            &self.graph,
            &manifest,
            expired_rows_pruned,
            prune_local_segments,
            &protected,
        )?;
        if expired_rows_pruned > 0 {
            dirty_guard.mark_clean();
        }
        Ok((manifest, report))
    }

    fn stage_local_snapshot_locked(
        &self,
        ws: &mut WriteState,
        retention_days: u32,
    ) -> Result<StagedLocalSnapshot> {
        let _ = self.seal_wal_and_mark_applied_locked(ws)?;
        let unapplied = list_unapplied_local_segments_in_conn(&ws.conn, &self.store_dir)?;
        let unapplied_paths: Vec<PathBuf> = unapplied.into_iter().map(|s| s.path).collect();
        let _ = self.apply_segment_paths_locked(ws, &unapplied_paths)?;
        let CompactionInputs {
            verified_frontier,
            covered_segment_names,
            max_hlc,
        } = compute_compaction_inputs(&ws.conn, &self.store_dir)?;
        let base_snapshot_id = SnapshotManager::load_latest_local_manifest(&self.store_dir)?
            .map(|m| m.snapshot_id);
        let prune_at = chrono::Utc::now();
        let tx = ws.conn.transaction()?;
        let prune_plan = SnapshotManager::plan_expired_prunes(&tx, retention_days, prune_at)?;
        let _ = SnapshotManager::execute_prune_plan(&tx, &prune_plan)?;
        let budget = self.persistence_budget();
        let manifest = SnapshotManager::write_staged_local_snapshot_with_budget(
            &tx,
            &self.store_dir,
            verified_frontier,
            covered_segment_names,
            max_hlc,
            budget.target_snapshot_raw_bytes,
            budget.max_snapshot_compressed_bytes,
        )?;
        tx.rollback()?;
        let lease = crate::snapshot::StagedSnapshotLease::acquire(
            Arc::clone(&self.in_flight_staged_snapshots),
            manifest.snapshot_id.clone(),
        );
        Ok(StagedLocalSnapshot {
            manifest,
            base_snapshot_id,
            retention_days,
            prune_at,
            prune_plan,
            _lease: Some(lease),
        })
    }

    fn verify_staged_snapshot_generation(
        &self,
        staged: &StagedLocalSnapshot,
    ) -> Result<Option<String>> {
        let live_snap = SnapshotManager::load_latest_local_manifest(&self.store_dir)?;
        let live_id = live_snap.as_ref().map(|m| m.snapshot_id.clone());
        if live_id == staged.base_snapshot_id {
            return Ok(live_id);
        }
        let subsumes_live = live_snap
            .as_ref()
            .is_some_and(|live| FrontierState::manifest_subsumes(&staged.manifest, live));
        if subsumes_live {
            return Ok(live_id);
        }
        self.in_flight_staged_snapshots
            .lock()
            .expect("in-flight staged snapshots mutex poisoned")
            .remove(&staged.manifest.snapshot_id);
        Err(anyhow!(
            "refusing to activate obsolete staged snapshot '{}' (staged on base {:?}, live snapshot is {:?})",
            staged.manifest.snapshot_id,
            staged.base_snapshot_id,
            live_id
        ))
    }

    fn try_commit_staged_snapshot_in_place(
        &self,
        ws: &mut WriteState,
        staged: &StagedLocalSnapshot,
        prev_snapshot_id: Option<&str>,
    ) -> Result<(usize, bool)> {
        let tx = ws.conn.transaction()?;
        let (expired, mismatch) =
            SnapshotManager::execute_prune_plan_checked(&tx, &staged.prune_plan)?;
        if mismatch {
            tx.rollback()?;
            return Ok((expired, true));
        }
        persist_snapshot_meta_in_tx(&tx, &staged.manifest)?;
        if let Err(err) =
            SnapshotManager::activate_local_snapshot(&self.store_dir, &staged.manifest.snapshot_id)
        {
            drop(tx);
            reconcile_failed_snapshot_activation(
                ws,
                &self.projection_dirty_for_reads,
                &self.store_dir,
                prev_snapshot_id,
                &staged.manifest.snapshot_id,
                None,
            );
            return Err(err);
        }
        if let Err(err) = tx.commit() {
            self.mark_projection_dirty(ws);
            return Err(err.into());
        }
        Ok((expired, false))
    }

    fn abort_staged_snapshot_locked(&self, _ws: &mut WriteState, snapshot_id: &str) {
        {
            self.in_flight_staged_snapshots
                .lock()
                .expect("in-flight staged snapshots mutex poisoned")
                .remove(snapshot_id);
        }
        SnapshotManager::remove_staged_manifest(&self.store_dir, snapshot_id);
    }

    fn activate_staged_snapshot_locked(
        &self,
        ws: &mut WriteState,
        staged: &StagedLocalSnapshot,
    ) -> Result<LocalCompactReport> {
        ensure_projection_clean(ws)?;
        let prev_snapshot_id = self.verify_staged_snapshot_generation(staged)?;
        let (expired_rows_pruned, mismatch) =
            self.try_commit_staged_snapshot_in_place(ws, staged, prev_snapshot_id.as_deref())?;
        let protected = self.in_flight_staged_snapshot_ids();
        if mismatch {
            let shadow_path = self
                .cache_dir
                .join(format!("index.db.activate-{}", ulid::Ulid::new()));
            let built = build_shadow_restore_db(
                &ws.conn,
                &shadow_path,
                &self.store_dir,
                &self.data_store_dir,
                &self.clock,
                &staged.manifest,
                &[],
            )?;
            activate_and_swap_shadow_db(
                ws,
                &ShadowSwapTarget {
                    store_dir: &self.store_dir,
                    cache_dir: &self.cache_dir,
                    data_store_dir: &self.data_store_dir,
                    index_db_path: &self.index_db_path,
                    shadow_path: &shadow_path,
                    prev_snapshot_id: prev_snapshot_id.as_deref(),
                    prune_covered_local: true,
                    protected_snapshot_ids: &protected,
                    swap_gate: &self.swap_gate,
                    drain_timeout: DEFAULT_SWAP_DRAIN_TIMEOUT,
                    projection_dirty_for_reads: &self.projection_dirty_for_reads,
                    transcript_remote_objects_gen: &self.transcript_remote_objects_gen,
                    tails_to_publish: &[],
                },
                &staged.manifest,
                ShadowCommitPayload {
                    rebuilt_graph: built.rebuilt_graph,
                    purge_plan: built.purge_plan,
                },
                &self.graph,
                &self.scope_redirects,
            )?;
        }
        let needs_graph_refresh = !mismatch && expired_rows_pruned > 0;
        let mut dirty_guard = GraphDirtyGuard::arm(&self.graph_dirty, needs_graph_refresh);
        let report = finalize_local_snapshot_commit(
            &self.store_dir,
            &ws.conn,
            &self.graph,
            &staged.manifest,
            expired_rows_pruned,
            !mismatch,
            &protected,
        )?;
        if needs_graph_refresh {
            dirty_guard.mark_clean();
        }
        Ok(report)
    }

    fn restore_or_merge_remote_snapshot_locked(
        &self,
        ws: &mut WriteState,
        (manifest, chunks, staged_tails, expected_local_snapshot_id, prune_covered_local): (
            &SnapshotManifest,
            &[(String, Vec<u8>)],
            &[StagedTailEntry],
            Option<&str>,
            bool,
        ),
    ) -> Result<(SnapshotRestoreReport, bool)> {
        ensure_projection_clean(ws)?;
        let live_local = SnapshotManager::load_latest_local_manifest(&self.store_dir)?;
        let live_id = live_local.as_ref().map(|m| m.snapshot_id.as_str());
        if live_id != expected_local_snapshot_id {
            if let Some(live_manifest) = live_local.as_ref() {
                if live_manifest.snapshot_id != manifest.snapshot_id
                    && (crate::FrontierState::manifest_has_covered_history(live_manifest)
                        || live_manifest.retention.pruned_count > 0)
                {
                    let rep = self.merge_remote_snapshot_locked(
                        ws,
                        (manifest, chunks, live_manifest, staged_tails, prune_covered_local),
                    )?;
                    return Ok((rep, true));
                }
            }
        }
        let rep = self.restore_from_remote_snapshot_locked(
            ws,
            (manifest, chunks, staged_tails, prune_covered_local),
        )?;
        Ok((rep, false))
    }

    fn restore_from_remote_snapshot_locked(
        &self,
        ws: &mut WriteState,
        (manifest, chunks, staged_tails, prune_covered_local): (
            &SnapshotManifest,
            &[(String, Vec<u8>)],
            &[StagedTailEntry],
            bool,
        ),
    ) -> Result<SnapshotRestoreReport> {
        ensure_projection_clean(ws)?;
        SnapshotManager::validate_manifest_contract(manifest)?;
        FrontierState::ensure_manifest_consistent(manifest)?;
        let prev_snapshot_id = SnapshotManager::load_latest_local_manifest(&self.store_dir)?
            .map(|m| m.snapshot_id);
        SnapshotManager::stage_remote_snapshot_locally(&self.store_dir, manifest, chunks)?;

        let shadow_path = self
            .cache_dir
            .join(format!("index.db.restore-{}", ulid::Ulid::new()));
        let built = match build_shadow_restore_db(
            &ws.conn,
            &shadow_path,
            &self.store_dir,
            &self.data_store_dir,
            &self.clock,
            manifest,
            staged_tails,
        ) {
            Ok(built) => built,
            Err(err) => {
                cleanup_failed_restore_stage(
                    &self.store_dir,
                    &shadow_path,
                    prev_snapshot_id.as_deref(),
                    &manifest.snapshot_id,
                );
                return Err(err);
            }
        };

        let tails_to_publish: Vec<&StagedTailEntry> = built
            .tails_to_publish_indices
            .iter()
            .map(|&idx| &staged_tails[idx])
            .collect();
        let protected = self.in_flight_staged_snapshot_ids();
        activate_and_swap_shadow_db(
            ws,
            &ShadowSwapTarget {
                store_dir: &self.store_dir,
                cache_dir: &self.cache_dir,
                data_store_dir: &self.data_store_dir,
                index_db_path: &self.index_db_path,
                shadow_path: &shadow_path,
                prev_snapshot_id: prev_snapshot_id.as_deref(),
                prune_covered_local,
                protected_snapshot_ids: &protected,
                swap_gate: &self.swap_gate,
                drain_timeout: DEFAULT_SWAP_DRAIN_TIMEOUT,
                projection_dirty_for_reads: &self.projection_dirty_for_reads,
                transcript_remote_objects_gen: &self.transcript_remote_objects_gen,
                tails_to_publish: &tails_to_publish,
            },
            manifest,
            ShadowCommitPayload {
                rebuilt_graph: built.rebuilt_graph,
                purge_plan: built.purge_plan,
            },
            &self.graph,
            &self.scope_redirects,
        )?;

        Ok(SnapshotRestoreReport {
            snapshot_id: manifest.snapshot_id.clone(),
            chunks_loaded: manifest.chunks.len(),
            rows_loaded: built.rows_loaded,
            tail_segments_replayed: built.tail_segments_replayed,
            tail_ops_applied: built.tail_ops_applied,
        })
    }

    fn merge_remote_snapshot_locked(
        &self,
        ws: &mut WriteState,
        (remote_manifest, chunks, local_manifest, staged_tails, prune_covered_local): (
            &SnapshotManifest,
            &[(String, Vec<u8>)],
            &SnapshotManifest,
            &[StagedTailEntry],
            bool,
        ),
    ) -> Result<SnapshotRestoreReport> {
        ensure_projection_clean(ws)?;
        let live_local = SnapshotManager::load_latest_local_manifest(&self.store_dir)?;
        let prev_snapshot_id = live_local.as_ref().map(|m| m.snapshot_id.clone());
        let effective_local = live_local.as_ref().unwrap_or(local_manifest);
        SnapshotManager::validate_manifest_contract(effective_local)?;
        SnapshotManager::validate_manifest_contract(remote_manifest)?;
        let _ = FrontierState::prepare_shadow_merge_base(effective_local, Some(remote_manifest))?;
        SnapshotManager::stage_remote_snapshot_locally(&self.store_dir, remote_manifest, chunks)?;
        let res = self.run_shadow_merge_locked(
            ws,
            prev_snapshot_id.as_deref(),
            &ShadowMergeInput {
                local_manifest: effective_local,
                remote_manifest: Some(remote_manifest),
            },
            staged_tails,
            remote_manifest.chunks.len(),
            Some(remote_manifest.snapshot_id.as_str()),
            prune_covered_local,
        );
        if res.is_err() && prev_snapshot_id.as_deref() != Some(remote_manifest.snapshot_id.as_str())
        {
            SnapshotManager::remove_staged_manifest(&self.store_dir, &remote_manifest.snapshot_id);
        }
        res
    }

    fn absorb_uncovered_tails_locked(
        &self,
        ws: &mut WriteState,
        (local_manifest, prune_covered_local): (&SnapshotManifest, bool),
    ) -> Result<SnapshotRestoreReport> {
        ensure_projection_clean(ws)?;
        let live_local = SnapshotManager::load_latest_local_manifest(&self.store_dir)?;
        let prev_snapshot_id = live_local.as_ref().map(|m| m.snapshot_id.clone());
        let effective_local = live_local.as_ref().unwrap_or(local_manifest);
        self.run_shadow_merge_locked(
            ws,
            prev_snapshot_id.as_deref(),
            &ShadowMergeInput {
                local_manifest: effective_local,
                remote_manifest: None,
            },
            &[],
            0,
            None,
            prune_covered_local,
        )
    }

    fn run_shadow_merge_locked(
        &self,
        ws: &mut WriteState,
        prev_snapshot_id: Option<&str>,
        input: &ShadowMergeInput<'_>,
        staged_tails: &[StagedTailEntry],
        chunks_loaded: usize,
        staged_remote_snap_id: Option<&str>,
        prune_covered_local: bool,
    ) -> Result<SnapshotRestoreReport> {
        let shadow_path = self
            .cache_dir
            .join(format!("index.db.merge-{}", ulid::Ulid::new()));
        let budget = self.persistence_budget();
        let built = match build_shadow_merge_db(
            &ws.conn,
            &shadow_path,
            &self.store_dir,
            &self.data_store_dir,
            &self.clock,
            input,
            staged_tails,
            budget,
        ) {
            Ok(built) => built,
            Err(err) => {
                if let Some(sid) = staged_remote_snap_id {
                    cleanup_failed_restore_stage(&self.store_dir, &shadow_path, prev_snapshot_id, sid);
                } else {
                    let _ = fs::remove_file(&shadow_path);
                }
                return Err(err);
            }
        };
        if let Some(sid) = staged_remote_snap_id.filter(|&sid| prev_snapshot_id != Some(sid)) {
            SnapshotManager::remove_staged_manifest(&self.store_dir, sid);
        }
        let tails_to_publish: Vec<&StagedTailEntry> = built
            .tails_to_publish_indices
            .iter()
            .map(|&idx| &staged_tails[idx])
            .collect();
        let protected = self.in_flight_staged_snapshot_ids();
        activate_and_swap_shadow_db(
            ws,
            &ShadowSwapTarget {
                store_dir: &self.store_dir,
                cache_dir: &self.cache_dir,
                data_store_dir: &self.data_store_dir,
                index_db_path: &self.index_db_path,
                shadow_path: &shadow_path,
                prev_snapshot_id,
                prune_covered_local,
                protected_snapshot_ids: &protected,
                swap_gate: &self.swap_gate,
                drain_timeout: DEFAULT_SWAP_DRAIN_TIMEOUT,
                projection_dirty_for_reads: &self.projection_dirty_for_reads,
                transcript_remote_objects_gen: &self.transcript_remote_objects_gen,
                tails_to_publish: &tails_to_publish,
            },
            &built.merged_manifest,
            ShadowCommitPayload {
                rebuilt_graph: built.rebuilt_graph,
                purge_plan: built.purge_plan,
            },
            &self.graph,
            &self.scope_redirects,
        )?;

        Ok(SnapshotRestoreReport {
            snapshot_id: built.merged_manifest.snapshot_id,
            chunks_loaded,
            rows_loaded: built.rows_loaded,
            tail_segments_replayed: built.seg_count,
            tail_ops_applied: built.tail_ops_applied,
        })
    }
}

fn collect_table_counts(conn: &Connection) -> Result<BTreeMap<String, i64>> {
    let mut map = BTreeMap::new();
    for spec in crate::replay_guard::REPLAYED_TABLE_SPECS {
        let sql = format!("SELECT COUNT(*) FROM {}", spec.name);
        let cnt: i64 = conn.query_row(&sql, [], map_i64_col0)?;
        map.insert(spec.name.to_string(), cnt);
    }
    Ok(map)
}
