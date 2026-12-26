use super::*;
use std::collections::HashSet;
use super::commit::{
    read_applied_segments, record_applied_segment_paths, write_applied_segments,
};
use super::open::persist_sealed_fingerprint;
use crate::frontier::{partition_contiguous_tail_segments, FrontierState};

pub(super) fn copy_machine_local_tables_between_conns(
    src: &Connection,
    dst: &mut Connection,
) -> Result<()> {
    let tx = dst.transaction()?;
    for &tbl in crate::replay_guard::MACHINE_LOCAL_EPHEMERAL_TABLES {
        let src_cols: Vec<String> = {
            let mut stmt = src.prepare(&format!("PRAGMA table_info(\"{}\")", tbl))?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        if src_cols.is_empty() {
            continue;
        }
        let dst_cols: HashSet<String> = {
            let mut stmt = tx.prepare(&format!("PRAGMA table_info(\"{}\")", tbl))?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
            rows.collect::<rusqlite::Result<HashSet<_>>>()?
        };
        let cols: Vec<String> = src_cols
            .into_iter()
            .filter(|c| dst_cols.contains(c))
            .collect();
        if cols.is_empty() {
            continue;
        }
        let col_list = cols
            .iter()
            .map(|c| format!("\"{}\"", c))
            .collect::<Vec<_>>()
            .join(", ");
        let placeholders = (1..=cols.len())
            .map(|i| format!("?{}", i))
            .collect::<Vec<_>>()
            .join(", ");
        let select_sql = format!("SELECT {} FROM \"{}\"", col_list, tbl);
        let insert_sql = format!(
            "INSERT OR REPLACE INTO \"{}\" ({}) VALUES ({})",
            tbl, col_list, placeholders
        );
        let mut rstmt = src.prepare(&select_sql)?;
        let mut wstmt = tx.prepare(&insert_sql)?;
        let mut rows = rstmt.query([])?;
        while let Some(row) = rows.next()? {
            let mut vals = Vec::with_capacity(cols.len());
            for i in 0..cols.len() {
                vals.push(rusqlite::types::Value::from(row.get_ref(i)?));
            }
            wstmt.execute(rusqlite::params_from_iter(vals))?;
        }
    }
    tx.commit()?;
    Ok(())
}

fn copy_machine_local_tables(src: &Connection, shadow_path: &Path) -> Result<()> {
    let mut dst = Connection::open(shadow_path).context("open shadow db for local table migration")?;
    configure_and_init(&dst)?;
    copy_machine_local_tables_between_conns(src, &mut dst)?;
    crate::apply::normalize_machine_local_tables_in_conn(&mut dst)?;
    let _ = dst.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode = DELETE;");
    Ok(())
}

pub(super) struct ShadowSwapTarget<'a> {
    pub store_dir: &'a Path,
    pub cache_dir: &'a Path,
    pub index_db_path: &'a Path,
    pub shadow_path: &'a Path,
    pub prev_snapshot_id: Option<&'a str>,
    pub prune_covered_local: bool,
    pub protected_snapshot_ids: &'a HashSet<String>,
}

pub(super) fn activate_and_swap_shadow_db(
    ws: &mut WriteState,
    t: &ShadowSwapTarget<'_>,
    manifest: &SnapshotManifest,
    rebuilt_graph: MemoryGraph,
    graph: &ArcSwap<MemoryGraph>,
    scope_redirects: &ArcSwap<BTreeMap<String, String>>,
) -> Result<()> {
    // Preserve all 7 machine-local ephemeral tables BEFORE activating the new snapshot pointer,
    // so any SQLite/disk failure here leaves `latest.json` and the live DB completely unchanged.
    if let Err(err) = copy_machine_local_tables(&ws.conn, t.shadow_path)
        .and_then(|()| SnapshotManager::activate_local_snapshot(t.store_dir, &manifest.snapshot_id))
    {
        reconcile_failed_snapshot_activation(ws, t.store_dir, t.prev_snapshot_id, &manifest.snapshot_id, Some(t.shadow_path));
        return Err(err);
    }

    let _ = ws.conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    #[cfg(windows)]
    {
        ws.wal_projection_dirty = true;
        let old_conn = std::mem::replace(&mut ws.conn, Connection::open_in_memory()?);
        drop(old_conn);
        if let Err(err) = fs::rename(t.shadow_path, t.index_db_path) {
            let reverted = reconcile_failed_snapshot_activation(
                ws, t.store_dir, t.prev_snapshot_id, &manifest.snapshot_id, Some(t.shadow_path),
            );
            if let Ok(reopened) = Connection::open(t.index_db_path) {
                if configure_and_init(&reopened).is_ok() {
                    ws.conn = reopened;
                    if reverted { ws.wal_projection_dirty = false; }
                }
            }
            return Err(err).context("rename shadow restore db into index.db");
        }
    }
    #[cfg(not(windows))]
    {
        if let Err(err) = fs::rename(t.shadow_path, t.index_db_path) {
            reconcile_failed_snapshot_activation(
                ws, t.store_dir, t.prev_snapshot_id, &manifest.snapshot_id, Some(t.shadow_path),
            );
            return Err(err).context("rename shadow restore db into index.db");
        }
        let _ = kernel_core::atomic_fs::sync_parent_dir(t.index_db_path);
        ws.wal_projection_dirty = true;
        let old_conn = std::mem::replace(&mut ws.conn, Connection::open_in_memory()?);
        drop(old_conn);
    }
    let _ = fs::remove_file(t.cache_dir.join("index.db-wal"));
    let _ = fs::remove_file(t.cache_dir.join("index.db-shm"));
    let new_conn = Connection::open(t.index_db_path).context("reopen swapped index.db")?;
    configure_and_init(&new_conn)?;
    ws.conn = new_conn;
    ws.wal_projection_dirty = false;
    graph.store(Arc::new(rebuilt_graph));
    scope_redirects.store(Arc::new(crate::apply::load_resolved_scope_map(&ws.conn)?));

    if t.prune_covered_local {
        let _ = OpLogManager::prune_covered_segments_for_manifest(t.store_dir, manifest)?;
        let _ = SnapshotManager::gc_old_local_snapshots_protecting_with_warnings(
            t.store_dir,
            &manifest.snapshot_id,
            t.protected_snapshot_ids,
        )?;
    }
    persist_sealed_fingerprint(t.store_dir, &ws.conn)?;
    Ok(())
}

struct MergeTailPlan {
    merged_frontier: BTreeMap<String, u64>,
    merged_segment_names: BTreeSet<String>,
    contiguous_seg_count: usize,
    contiguous_ops: Vec<OpEnvelope>,
    deferred_paths: Vec<PathBuf>,
    deferred_ops: Vec<OpEnvelope>,
    wal_ops: Vec<OpEnvelope>,
}

fn segment_keys_from_refs(segs: &[crate::oplog::LocalSegmentRef]) -> BTreeSet<String> {
    segs.iter()
        .map(|s| format!("{}/{}", s.replica_id, s.filename))
        .collect()
}

fn list_uncovered_merge_segments(
    store_dir: &Path,
    local_manifest: &SnapshotManifest,
    remote_manifest: Option<&SnapshotManifest>,
) -> Result<Vec<crate::oplog::LocalSegmentRef>> {
    let mut out = Vec::new();
    for seg in OpLogManager::list_sealed_segments(store_dir)? {
        let cov_local = FrontierState::is_segment_covered_by_manifest(
            local_manifest,
            &seg.replica_id,
            &seg.filename,
        );
        let cov_remote = remote_manifest.is_some_and(|rm| {
            FrontierState::is_segment_covered_by_manifest(rm, &seg.replica_id, &seg.filename)
        });
        if !cov_local && !cov_remote {
            out.push(seg);
        }
    }
    Ok(out)
}

fn collect_merge_tail_ops(
    store_dir: &Path,
    clock: &HlcClock,
    local_manifest: &SnapshotManifest,
    remote_manifest: Option<&SnapshotManifest>,
) -> Result<MergeTailPlan> {
    for h in local_manifest
        .max_hlc
        .iter()
        .chain(remote_manifest.and_then(|m| m.max_hlc.as_ref()).into_iter())
    {
        clock.observe(h);
    }
    let base_frontier = FrontierState::merge_claimed_frontiers(local_manifest, remote_manifest);
    let uncovered = list_uncovered_merge_segments(store_dir, local_manifest, remote_manifest)?;
    let (merged_frontier, contiguous_segs, deferred_segs) =
        partition_contiguous_tail_segments(&base_frontier, uncovered);
    let contiguous_keys = segment_keys_from_refs(&contiguous_segs);
    let merged_segment_names = FrontierState::collect_covered_segment_names(
        Some(local_manifest),
        remote_manifest,
        &contiguous_keys,
        &merged_frontier,
    );
    let contiguous_paths: Vec<PathBuf> = contiguous_segs.into_iter().map(|s| s.path).collect();
    let deferred_paths: Vec<PathBuf> = deferred_segs.into_iter().map(|s| s.path).collect();
    let mut contiguous_ops = OpLogManager::read_segments(&contiguous_paths)?;
    contiguous_ops.sort_by(|a, b| (&a.hlc, &a.op_id).cmp(&(&b.hlc, &b.op_id)));
    let mut deferred_ops = OpLogManager::read_segments(&deferred_paths)?;
    deferred_ops.sort_by(|a, b| (&a.hlc, &a.op_id).cmp(&(&b.hlc, &b.op_id)));
    let wal_ops = OpLogManager::read_wal_only(store_dir)?;
    for env in contiguous_ops
        .iter()
        .chain(deferred_ops.iter())
        .chain(wal_ops.iter())
    {
        clock.observe(&env.hlc);
    }
    Ok(MergeTailPlan {
        merged_frontier,
        merged_segment_names,
        contiguous_seg_count: contiguous_paths.len(),
        contiguous_ops,
        deferred_paths,
        deferred_ops,
        wal_ops,
    })
}

pub(super) struct ShadowMergeOutput {
    pub(super) merged_manifest: SnapshotManifest,
    pub(super) rows_loaded: usize,
    pub(super) seg_count: usize,
    pub(super) tail_ops_applied: usize,
    pub(super) rebuilt_graph: MemoryGraph,
    pub(super) purge_plan: crate::apply::PurgeFilePlan,
}

pub(super) struct ShadowRestoreOutput {
    pub(super) rows_loaded: usize,
    pub(super) tail_segments_replayed: usize,
    pub(super) tail_ops_applied: usize,
    pub(super) rebuilt_graph: MemoryGraph,
    pub(super) purge_plan: crate::apply::PurgeFilePlan,
}

pub(super) struct ShadowMergeInput<'a> {
    pub(super) local_manifest: &'a SnapshotManifest,
    pub(super) remote_manifest: Option<&'a SnapshotManifest>,
}

fn apply_shadow_merge_tx(
    shadow_conn: &mut Connection,
    store_dir: &Path,
    data_store_dir: &Path,
    input: &ShadowMergeInput<'_>,
    plan: &MergeTailPlan,
    budget: kernel_core::limits::PersistenceBudget,
) -> Result<(SnapshotManifest, usize, crate::apply::PurgeFilePlan)> {
    let tx = shadow_conn.transaction()?;
    let local_rows = SnapshotManager::restore_snapshot_in_tx(
        &tx,
        store_dir,
        Some(data_store_dir),
        input.local_manifest,
    )?;
    let remote_rows = match input.remote_manifest {
        Some(rm) => SnapshotManager::merge_snapshot_in_tx(&tx, store_dir, Some(data_store_dir), rm)?,
        None => 0,
    };
    let mut purge_plan =
        apply_ops_batch_in_tx_with_store(&tx, &plan.contiguous_ops, Some(data_store_dir))?;
    let db_max_hlc = SnapshotManager::query_max_applied_hlc(&tx)?;
    let max_hlc = [
        input.local_manifest.max_hlc.clone(),
        input.remote_manifest.and_then(|rm| rm.max_hlc.clone()),
        db_max_hlc,
    ]
    .into_iter()
    .flatten()
    .max();
    let merged = SnapshotManager::write_staged_local_snapshot_with_budget(
        &tx,
        store_dir,
        plan.merged_frontier.clone(),
        plan.merged_segment_names.clone(),
        max_hlc,
        budget.target_snapshot_raw_bytes,
        budget.max_snapshot_compressed_bytes,
    )?;
    let purge_def =
        apply_ops_batch_in_tx_with_store(&tx, &plan.deferred_ops, Some(data_store_dir))?;
    purge_plan.extend(purge_def);
    let purge_wal =
        apply_ops_batch_in_tx_with_store(&tx, &plan.wal_ops, Some(data_store_dir))?;
    purge_plan.extend(purge_wal);
    persist_snapshot_meta_in_tx(&tx, &merged)?;
    if !plan.deferred_paths.is_empty() {
        record_applied_segment_paths(&tx, store_dir, &plan.deferred_paths)?;
    }
    tx.commit()?;
    Ok((merged, local_rows + remote_rows, purge_plan))
}

pub(super) fn build_shadow_merge_db(
    prev_conn: &Connection,
    shadow_path: &Path,
    store_dir: &Path,
    data_store_dir: &Path,
    clock: &HlcClock,
    input: &ShadowMergeInput<'_>,
    budget: kernel_core::limits::PersistenceBudget,
) -> Result<ShadowMergeOutput> {
    let mut shadow_conn = Connection::open(shadow_path).context("open shadow merge db")?;
    configure_and_init(&shadow_conn)?;
    let plan = collect_merge_tail_ops(
        store_dir,
        clock,
        input.local_manifest,
        input.remote_manifest,
    )?;
    let (merged_manifest, rows_loaded, mut purge_plan) = apply_shadow_merge_tx(
        &mut shadow_conn,
        store_dir,
        data_store_dir,
        input,
        &plan,
        budget,
    )?;

    crate::apply::collect_purged_session_blobs_for_swap(
        Some(prev_conn),
        &shadow_conn,
        data_store_dir,
        &mut purge_plan,
    )?;
    let rebuilt_graph = MemoryGraph::build_from_db(&shadow_conn)?;
    shadow_conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode = DELETE;")?;
    drop(shadow_conn);
    Ok(ShadowMergeOutput {
        merged_manifest,
        rows_loaded,
        seg_count: plan.contiguous_seg_count + plan.deferred_paths.len(),
        tail_ops_applied: purge_plan.ops_newly_applied,
        rebuilt_graph,
        purge_plan,
    })
}

pub(super) fn build_shadow_restore_db(
    prev_conn: &Connection,
    shadow_path: &Path,
    store_dir: &Path,
    data_store_dir: &Path,
    clock: &HlcClock,
    manifest: &SnapshotManifest,
) -> Result<ShadowRestoreOutput> {
    let mut shadow_conn = Connection::open(shadow_path).context("open shadow restore db")?;
    configure_and_init(&shadow_conn)?;

    if let Some(ref h) = manifest.max_hlc {
        clock.observe(h);
    }
    let uncovered = OpLogManager::list_uncovered_segments_for_manifest(store_dir, manifest)?;
    let seg_paths: Vec<PathBuf> = uncovered.iter().map(|s| s.path.clone()).collect();
    let mut tail_ops = OpLogManager::read_segments(&seg_paths)?;
    tail_ops.extend(OpLogManager::read_wal_only(store_dir)?);
    tail_ops.sort_by(|a, b| (&a.hlc, &a.op_id).cmp(&(&b.hlc, &b.op_id)));
    for env in &tail_ops {
        clock.observe(&env.hlc);
    }

    let (rows_loaded, mut purge_plan) = {
        let tx = shadow_conn.transaction()?;
        let rows = SnapshotManager::restore_snapshot_in_tx(
            &tx,
            store_dir,
            Some(data_store_dir),
            manifest,
        )?;
        let purge_tail = if !tail_ops.is_empty() {
            apply_ops_batch_in_tx_with_store(&tx, &tail_ops, Some(data_store_dir))?
        } else {
            Default::default()
        };
        persist_snapshot_meta_in_tx(&tx, manifest)?;
        record_applied_segment_paths(&tx, store_dir, &seg_paths)?;
        tx.commit()?;
        (rows, purge_tail)
    };

    crate::apply::collect_purged_session_blobs_for_swap(
        Some(prev_conn),
        &shadow_conn,
        data_store_dir,
        &mut purge_plan,
    )?;
    let rebuilt_graph = MemoryGraph::build_from_db(&shadow_conn)?;
    shadow_conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode = DELETE;")?;
    drop(shadow_conn);
    Ok(ShadowRestoreOutput {
        rows_loaded,
        tail_segments_replayed: uncovered.len(),
        tail_ops_applied: purge_plan.ops_newly_applied,
        rebuilt_graph,
        purge_plan,
    })
}

pub(super) fn cleanup_failed_restore_stage(
    store_dir: &Path,
    shadow_path: &Path,
    prev_snapshot_id: Option<&str>,
    staged_snapshot_id: &str,
) {
    let _ = fs::remove_file(shadow_path);
    let _ = fs::remove_file(format!("{}-wal", shadow_path.display()));
    let _ = fs::remove_file(format!("{}-shm", shadow_path.display()));
    if prev_snapshot_id != Some(staged_snapshot_id) {
        SnapshotManager::remove_staged_manifest(store_dir, staged_snapshot_id);
    }
}

fn rollback_snapshot_pointer(store_dir: &Path, prev_snapshot_id: Option<&str>) {
    match prev_snapshot_id {
        Some(prev) => {
            let _ = SnapshotManager::activate_local_snapshot(store_dir, prev);
        }
        None => {
            let _ = fs::remove_file(SnapshotManager::latest_pointer_path(store_dir));
        }
    }
}

/// Centralized post-failure reconciliation for snapshot pointer activation/swap (`P1-01`).
/// Verifies the actual on-disk `latest.json` pointer, attempts rollback to `prev_snapshot_id`
/// if it drifted, and poisons `ws.wal_projection_dirty = true` whenever the prior pointer
/// cannot be confirmed (preserving `staged_snapshot_id` on disk if `latest.json` references it).
/// Returns `true` iff `latest.json` is confirmed back at `prev_snapshot_id`.
pub(super) fn reconcile_failed_snapshot_activation(
    ws: &mut WriteState,
    store_dir: &Path,
    prev_snapshot_id: Option<&str>,
    staged_snapshot_id: &str,
    shadow_path: Option<&Path>,
) -> bool {
    if let Some(sp) = shadow_path {
        let _ = fs::remove_file(sp);
        let _ = fs::remove_file(format!("{}-wal", sp.display()));
        let _ = fs::remove_file(format!("{}-shm", sp.display()));
    }
    let pointer_matches_prev = |cur: Result<Option<String>>| {
        cur.ok().is_some_and(|opt| opt.as_deref() == prev_snapshot_id)
    };
    let cur_before = SnapshotManager::latest_pointer_snapshot_id(store_dir);
    let reverted = if pointer_matches_prev(cur_before) {
        true
    } else {
        rollback_snapshot_pointer(store_dir, prev_snapshot_id);
        pointer_matches_prev(SnapshotManager::latest_pointer_snapshot_id(store_dir))
    };
    if reverted {
        if prev_snapshot_id != Some(staged_snapshot_id) {
            SnapshotManager::remove_staged_manifest(store_dir, staged_snapshot_id);
        }
    } else {
        ws.wal_projection_dirty = true;
    }
    reverted
}

pub(super) struct CompactionInputs {
    pub covered_frontier: BTreeMap<String, u64>,
    pub covered_segment_names: BTreeSet<String>,
    pub max_hlc: Option<kernel_core::hlc::Hlc>,
}

pub(super) fn compute_frontier_state_in_conn(
    conn: &Connection,
    store_dir: &Path,
) -> Result<FrontierState> {
    let local_snap = SnapshotManager::load_latest_local_manifest(store_dir)?;
    let applied_keys = read_applied_segments(conn)?.unwrap_or_default();
    let on_disk = OpLogManager::list_sealed_segments(store_dir)?;
    let retention = SnapshotManager::compute_retention_summary(conn)?;
    Ok(FrontierState::compute(
        local_snap.as_ref(),
        &applied_keys,
        &on_disk,
        retention,
    ))
}

pub(super) fn compute_compaction_inputs(
    conn: &Connection,
    store_dir: &Path,
) -> Result<CompactionInputs> {
    let prev_manifest = SnapshotManager::load_latest_local_manifest(store_dir)?;
    let applied_keys = read_applied_segments(conn)?.unwrap_or_default();
    let on_disk = OpLogManager::list_sealed_segments(store_dir)?;
    let retention = SnapshotManager::compute_retention_summary(conn)?;
    let frontier = FrontierState::compute(prev_manifest.as_ref(), &applied_keys, &on_disk, retention);
    frontier.check_compaction_allowed()?;
    let covered_segment_names = FrontierState::collect_covered_segment_names(
        prev_manifest.as_ref(),
        None,
        &applied_keys,
        &frontier.verified_contiguous,
    );
    let prev_max_hlc = prev_manifest.and_then(|m| m.max_hlc);
    let db_max_hlc = SnapshotManager::query_max_applied_hlc(conn)?;
    let max_hlc = match (prev_max_hlc, db_max_hlc) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    };
    Ok(CompactionInputs {
        covered_frontier: frontier.verified_contiguous,
        covered_segment_names,
        max_hlc,
    })
}

pub(super) fn persist_snapshot_meta_in_tx(
    tx: &rusqlite::Transaction<'_>,
    manifest: &SnapshotManifest,
) -> Result<()> {
    let frontier_json = FrontierState::serialize_manifest_frontier_json(manifest)?;
    tx.execute(
        "INSERT OR REPLACE INTO meta_state(key, value) VALUES ('covered_frontier', ?1)",
        [&frontier_json],
    )?;
    tx.execute(
        "INSERT OR REPLACE INTO meta_state(key, value) VALUES ('latest_snapshot_id', ?1)",
        [&manifest.snapshot_id],
    )?;
    let remaining: BTreeSet<String> = read_applied_segments(tx)?
        .unwrap_or_default()
        .into_iter()
        .filter(|key| {
            key.split_once('/').is_some_and(|(rep, fname)| {
                !FrontierState::is_segment_covered_by_manifest(manifest, rep, fname)
            })
        })
        .collect();
    write_applied_segments(tx, &remaining)?;
    Ok(())
}

pub(super) fn finalize_local_snapshot_commit(
    store_dir: &Path,
    conn: &Connection,
    graph: &ArcSwap<MemoryGraph>,
    manifest: &SnapshotManifest,
    expired_rows_pruned: usize,
    prune_local_segments: bool,
    protected_snapshot_ids: &HashSet<String>,
) -> Result<LocalCompactReport> {
    if expired_rows_pruned > 0 {
        let rebuilt = MemoryGraph::build_from_db(conn)?;
        graph.store(Arc::new(rebuilt));
    }

    let mut warnings = Vec::new();
    let (covered_segments_pruned, old_snapshots_pruned) = if prune_local_segments {
        let (segs, seg_warns) =
            OpLogManager::prune_covered_segments_for_manifest(store_dir, manifest)?;
        let (snaps, snap_warns) = SnapshotManager::gc_old_local_snapshots_protecting_with_warnings(
            store_dir,
            &manifest.snapshot_id,
            protected_snapshot_ids,
        )?;
        warnings.extend(seg_warns);
        warnings.extend(snap_warns);
        (segs, snaps)
    } else {
        (0, 0)
    };

    persist_sealed_fingerprint(store_dir, conn)?;

    let compressed_bytes: u64 = manifest.chunks.iter().map(|c| c.compressed_bytes).sum();
    Ok(LocalCompactReport {
        snapshot_id: manifest.snapshot_id.clone(),
        chunks_total: manifest.chunks.len(),
        compressed_bytes,
        covered_replicas: FrontierState::manifest_covered_replica_count(manifest),
        covered_segments_pruned,
        old_snapshots_pruned,
        expired_rows_pruned,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use kernel_core::models::{new_ulid, MemorySetField};
    use tempfile::tempdir;

    #[test]
    fn golden_invariant_cache_wipe_and_rebuild() {
        let dir = tempdir().unwrap();
        {
            let store = Store::open(dir.path()).unwrap();
            let mem_id = new_ulid();
            store
                .commit_ops(
                    ActorRef::default(),
                    None,
                    vec![
                        OpPayload::MemoryUpsert {
                            id: mem_id.clone(),
                            key: "test.golden".into(),
                            name: "test-golden".into(),
                            title: "Golden Invariant".into(),
                            layer: "abstract".into(),
                            status: "active".into(),
                            is_init: true,
                            freshness_profile: "conceptual".into(),
                            description: "Verifies lossless rebuild after cache wipe".into(),
                            body: "Full details about concurrent execution and locking.".into(),
                            base_op_id: String::new(),
                            causality: None,
                            pattern_key: "test.golden.key".into(),
                            component: "store".into(),
                            kind: "workflow".into(),
                            stage: "design".into(),
                            actionability: "required".into(),
                            recurrence_count: 1,
                            last_updated_at: now_utc_rfc3339(),
                            last_confirmed_at: None,
                            verification_status: "verified".into(),
                            provenance: Value::Object(Default::default()),
                        },
                        OpPayload::MemoryUpsert {
                            id: format!("mem_{}", ulid::Ulid::new()),
                            key: "test.child".into(),
                            name: "test.child".into(),
                            title: "Golden Child".into(),
                            layer: "detailed".into(),
                            status: "active".into(),
                            is_init: false,
                            freshness_profile: "conceptual".into(),
                            description: "Target child node for LoadNext edge".into(),
                            body: "Child memory body.".into(),
                            base_op_id: String::new(),
                            causality: None,
                            pattern_key: String::new(),
                            component: "store".into(),
                            kind: "workflow".into(),
                            stage: "design".into(),
                            actionability: "required".into(),
                            recurrence_count: 1,
                            last_updated_at: now_utc_rfc3339(),
                            last_confirmed_at: None,
                            verification_status: "verified".into(),
                            provenance: Value::Object(Default::default()),
                        },
                        OpPayload::MemorySetAdd {
                            memory_id: mem_id.clone(),
                            field: MemorySetField::Aliases,
                            value: "golden-invariant".into(),
                        },
                        OpPayload::EdgeAdd {
                            src_id: "test.golden".into(),
                            kind: EdgeKind::LoadNext,
                            dst_id: "test.child".into(),
                        },
                    ],
                )
                .unwrap();
            let seg = store.seal_wal().unwrap();
            assert!(seg.is_some());
            let doc = store.doctor_verify().unwrap();
            assert!(doc.ok);
            assert_eq!(doc.sealed_segments, 1);
        }

        // Wipe the entire cache directory and reopen!
        fs::remove_dir_all(dir.path().join("cache")).unwrap();
        let reopened = Store::open(dir.path()).unwrap();
        let mem = reopened.get_memory("test.golden").unwrap().unwrap();
        assert_eq!(mem.title, "Golden Invariant");
        assert!(mem.is_init);
        assert_eq!(mem.aliases, vec!["golden-invariant".to_string()]);
        assert_eq!(reopened.graph().init_keys, vec!["test.golden".to_string()]);
    }


    #[test]
    fn snapshot_swap_leaves_latest_pointer_untouched_when_local_table_copy_fails() {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        store
            .commit_ops(
                ActorRef::default(),
                None,
                vec![OpPayload::WorkstreamUpsert {
                    id: "ws_swap_guard".into(),
                    slug: "swap-guard-ws".into(),
                    title: "Snapshot Swap Base".into(),
                    status: "active".into(),
                    goal: "verify atomic pointer order".into(),
                    current_state: "base".into(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: serde_json::json!({}),
                    repo_refs: vec![],
                    canvas_layout: serde_json::json!({}),
                    timestamp: now_utc_rfc3339(),
                }],
            )
            .unwrap();
        let (prev, _) = store.compact_local(30, false).unwrap();
        let prev_id = prev.snapshot_id.clone();

        // Prepare a new manifest whose staged file exists, plus a directory at shadow_path so copy_machine_local_tables fails
        let mut next_manifest = prev.clone();
        next_manifest.snapshot_id = "snap-20260115000000-failed".into();
        let staged_manifest_path =
            SnapshotManager::manifest_path(&store.store_dir(), &next_manifest.snapshot_id);
        crate::replica::atomic_write_json(&staged_manifest_path, &next_manifest).unwrap();
        let bad_shadow = store.cache_dir.join("shadow-is-a-dir");
        fs::create_dir_all(&bad_shadow).unwrap();

        let mut ws = store.writer.lock().unwrap();
        let empty_protected = HashSet::new();
        let err = activate_and_swap_shadow_db(
            &mut ws,
            &ShadowSwapTarget {
                store_dir: &store.store_dir,
                cache_dir: &store.cache_dir,
                index_db_path: &store.index_db_path,
                shadow_path: &bad_shadow,
                prev_snapshot_id: Some(&prev_id),
                prune_covered_local: false,
                protected_snapshot_ids: &empty_protected,
            },
            &next_manifest,
            MemoryGraph::default(),
            &store.graph,
            &store.scope_redirects,
        );
        drop(ws);
        assert!(err.is_err());

        // `latest.json` MUST still point to `prev_id` and the failed staged manifest must be cleaned up!
        assert_eq!(
            store.latest_local_snapshot().unwrap().unwrap().snapshot_id,
            prev_id
        );
        assert!(!staged_manifest_path.exists());
    }

    #[test]
    fn p1_01_reconcile_failed_snapshot_activation_rolls_back_or_poisons_projection() {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let (prev, _) = store.compact_local(30, false).unwrap();
        let prev_id = prev.snapshot_id.clone();

        // Case 1: pointer moved to staged snapshot on disk -> rollback restores prev_id & removes staged
        let mut staged = prev.clone();
        staged.snapshot_id = "snap-20260115000001-drifted".into();
        let staged_path = SnapshotManager::manifest_path(store.store_dir(), &staged.snapshot_id);
        crate::replica::atomic_write_json(&staged_path, &staged).unwrap();
        SnapshotManager::activate_local_snapshot(store.store_dir(), &staged.snapshot_id).unwrap();
        {
            let mut ws = store.writer.lock().unwrap();
            let reverted = reconcile_failed_snapshot_activation(
                &mut ws,
                &store.store_dir,
                Some(&prev_id),
                &staged.snapshot_id,
                None,
            );
            assert!(reverted);
            assert!(!ws.wal_projection_dirty);
        }
        assert_eq!(
            SnapshotManager::latest_pointer_snapshot_id(store.store_dir()).unwrap().as_deref(),
            Some(prev_id.as_str())
        );
        assert!(!staged_path.exists());

        // Case 2: pointer moved to staged snapshot AND rollback to prev_id cannot succeed
        // (e.g., prev manifest missing) -> MUST poison `wal_projection_dirty = true` and keep staged manifest!
        let mut staged2 = prev.clone();
        staged2.snapshot_id = "snap-20260115000002-poison".into();
        let staged2_path = SnapshotManager::manifest_path(store.store_dir(), &staged2.snapshot_id);
        crate::replica::atomic_write_json(&staged2_path, &staged2).unwrap();
        SnapshotManager::activate_local_snapshot(store.store_dir(), &staged2.snapshot_id).unwrap();
        {
            let mut ws = store.writer.lock().unwrap();
            let reverted = reconcile_failed_snapshot_activation(
                &mut ws,
                &store.store_dir,
                Some("snap-missing-prev"),
                &staged2.snapshot_id,
                None,
            );
            assert!(!reverted);
            assert!(ws.wal_projection_dirty);
        }
        assert!(staged2_path.exists(), "must preserve active staged manifest when rollback fails");
    }
}
