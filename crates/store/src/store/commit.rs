use super::commit_receipts::{
    collect_committed_receipts_in_tx, normalize_committed_asset_outcomes_in_tx,
    validate_checked_local_outcomes,
};
use super::open::persist_sealed_fingerprint;
use super::revision_cas::verify_revision_in_tx;
use super::row_mappers::*;
use super::*;
use kernel_core::models::DailyNote;
use std::collections::HashMap;
use std::sync::atomic::Ordering;

#[derive(Debug, Clone, Default)]
pub struct CommitOutcome {
    pub envelopes: Vec<OpEnvelope>,
    pub assets: Vec<crate::apply::AssetMutationOutcome>,
    pub asset_records: HashMap<String, AssetRecord>,
    pub recipes: Vec<crate::apply::RecipeMutationOutcome>,
    pub recipe_records: HashMap<String, RecipeRecord>,
    pub todo_deletes: Vec<crate::apply::TodoDeleteOutcome>,
    pub workstream_refs: Vec<crate::apply::WorkstreamRefMutationOutcome>,
    pub learning_outcomes: Vec<crate::apply::LearningMutationOutcome>,
    pub daily_notes: HashMap<String, DailyNote>,
    pub memories: HashMap<String, MemoryRecord>,
    pub todos: HashMap<String, Todo>,
    pub workstreams: HashMap<String, Workstream>,
    pub learnings: HashMap<String, LearningRecord>,
    pub eval_cases: HashMap<String, EvalCaseRecord>,
    pub maintenance_warnings: Vec<String>,
}

struct DurableCommitResult {
    envelopes: Vec<OpEnvelope>,
    asset_outcomes: Vec<crate::apply::AssetMutationOutcome>,
    asset_records: HashMap<String, AssetRecord>,
    recipe_outcomes: Vec<crate::apply::RecipeMutationOutcome>,
    recipe_records: HashMap<String, RecipeRecord>,
    todo_delete_outcomes: Vec<crate::apply::TodoDeleteOutcome>,
    workstream_ref_outcomes: Vec<crate::apply::WorkstreamRefMutationOutcome>,
    learning_outcomes: Vec<crate::apply::LearningMutationOutcome>,
    daily_notes: HashMap<String, DailyNote>,
    memories: HashMap<String, MemoryRecord>,
    todos: HashMap<String, Todo>,
    workstreams: HashMap<String, Workstream>,
    learnings: HashMap<String, LearningRecord>,
    eval_cases: HashMap<String, EvalCaseRecord>,
    touches_graph: bool,
    touched_activation_keys: BTreeSet<String>,
    scope_redirects_changed: bool,
    purge_plan: crate::apply::PurgeFilePlan,
}

impl DurableCommitResult {
    fn from_committed(
        envelopes: Vec<OpEnvelope>,
        receipts: commit_receipts::CommittedReceipts,
        mut purge_plan: crate::apply::PurgeFilePlan,
        touches_graph: bool,
    ) -> Self {
        let touched_activation_keys = std::mem::take(&mut purge_plan.touched_activation_keys);
        let asset_outcomes = std::mem::take(&mut purge_plan.asset_outcomes);
        let recipe_outcomes = std::mem::take(&mut purge_plan.recipe_outcomes);
        let todo_delete_outcomes = std::mem::take(&mut purge_plan.todo_delete_outcomes);
        let workstream_ref_outcomes = std::mem::take(&mut purge_plan.workstream_ref_outcomes);
        let learning_outcomes = std::mem::take(&mut purge_plan.learning_outcomes);
        let scope_redirects_changed = purge_plan.scope_redirects_changed;
        Self {
            envelopes,
            asset_outcomes,
            asset_records: receipts.asset_records,
            recipe_outcomes,
            recipe_records: receipts.recipe_records,
            todo_delete_outcomes,
            workstream_ref_outcomes,
            learning_outcomes,
            daily_notes: receipts.daily_notes,
            memories: receipts.memories,
            todos: receipts.todos,
            workstreams: receipts.workstreams,
            learnings: receipts.learnings,
            eval_cases: receipts.eval_cases,
            touches_graph,
            touched_activation_keys,
            scope_redirects_changed,
            purge_plan,
        }
    }
}

impl CommitOutcome {
    pub fn canonical_asset_id(&self, requested_id: &str) -> Option<&str> {
        self.assets
            .iter()
            .rev()
            .find(|a| a.requested_id == requested_id || a.canonical_id == requested_id)
            .map(|a| a.canonical_id.as_str())
    }

    pub fn asset_for_op(&self, op_id: &str) -> Option<&crate::apply::AssetMutationOutcome> {
        self.assets.iter().find(|a| a.op_id == op_id)
    }

    pub fn asset_record(&self, id_or_uri: &str) -> Option<&AssetRecord> {
        self.asset_records.get(id_or_uri)
    }
}

impl Store {
    fn commit_scoped_ops_unchecked_with_outcome(
        &self,
        actor: ActorRef,
        scoped_payloads: Vec<(String, OpPayload)>,
    ) -> Result<CommitOutcome> {
        if scoped_payloads.is_empty() {
            return Ok(CommitOutcome::default());
        }
        self.with_writer(
            (actor, scoped_payloads),
            |shared, ws, (actor, scoped_payloads)| {
                shared.commit_scoped_ops_locked_with_durability(
                    ws,
                    actor,
                    scoped_payloads,
                    &[],
                    None,
                )
            },
        )
    }

    /// Atomically commit one or more domain operations to OpLog + SQLite + ArcSwap graph.
    pub fn commit_ops(
        &self,
        actor: ActorRef,
        scope_id: Option<&str>,
        payloads: Vec<OpPayload>,
    ) -> Result<Vec<OpEnvelope>> {
        Ok(self
            .commit_ops_with_outcome(actor, scope_id, payloads)?
            .envelopes)
    }

    /// Commit compile-time-verified append-only, fresh-ULID, monotonic-ledger, or idempotent ops
    /// without a CAS revision check. Mutable entity upserts are unrepresentable in [`MonotonicOp`].
    pub fn append_monotonic_ops(
        &self,
        actor: ActorRef,
        scope_id: Option<&str>,
        ops: Vec<MonotonicOp>,
    ) -> Result<Vec<OpEnvelope>> {
        let payloads = ops.into_iter().map(MonotonicOp::into_payload).collect();
        self.commit_ops(actor, scope_id, payloads)
    }

    /// Commit scoped compile-time-verified [`MonotonicOp`] entries in one atomic transaction.
    pub fn append_scoped_monotonic_ops(
        &self,
        actor: ActorRef,
        scoped_ops: Vec<(String, MonotonicOp)>,
    ) -> Result<Vec<OpEnvelope>> {
        let payloads = scoped_ops
            .into_iter()
            .map(|(sc, op)| (sc, op.into_payload()))
            .collect();
        self.commit_scoped_ops(actor, payloads)
    }

    /// Atomically commit operations and return authoritative in-tx mutation receipts.
    pub fn commit_ops_with_outcome(
        &self,
        actor: ActorRef,
        scope_id: Option<&str>,
        payloads: Vec<OpPayload>,
    ) -> Result<CommitOutcome> {
        let scope = scope_id.unwrap_or(DEFAULT_SCOPE_ID).to_string();
        let scoped = payloads.into_iter().map(|p| (scope.clone(), p)).collect();
        self.commit_scoped_ops_unchecked_with_outcome(actor, scoped)
    }

    /// Atomically validate `revision_check` and commit ops under the
    /// serialized SQLite `BEGIN IMMEDIATE` writer transaction.
    pub fn commit_ops_checked(
        &self,
        actor: ActorRef,
        scope_id: Option<&str>,
        payloads: Vec<OpPayload>,
        revision_check: &RevisionCheck,
    ) -> Result<Vec<OpEnvelope>> {
        self.commit_ops_checked_many(
            actor,
            scope_id,
            payloads,
            std::slice::from_ref(revision_check),
        )
    }

    /// Atomically validate ALL `revision_checks` and commit ops in one `BEGIN IMMEDIATE` transaction.
    pub fn commit_ops_checked_many(
        &self,
        actor: ActorRef,
        scope_id: Option<&str>,
        payloads: Vec<OpPayload>,
        revision_checks: &[RevisionCheck],
    ) -> Result<Vec<OpEnvelope>> {
        let scope = scope_id.unwrap_or(DEFAULT_SCOPE_ID).to_string();
        let scoped = payloads.into_iter().map(|p| (scope.clone(), p)).collect();
        self.commit_scoped_ops_checked_many(actor, scoped, revision_checks)
    }

    /// Atomically validate ALL `revision_checks`, commit ops, and return receipts.
    pub fn commit_ops_checked_many_with_outcome(
        &self,
        actor: ActorRef,
        scope_id: Option<&str>,
        payloads: Vec<OpPayload>,
        revision_checks: &[RevisionCheck],
    ) -> Result<CommitOutcome> {
        let scope = scope_id.unwrap_or(DEFAULT_SCOPE_ID).to_string();
        let scoped = payloads.into_iter().map(|p| (scope.clone(), p)).collect();
        self.commit_scoped_ops_checked_many_with_outcome(actor, scoped, revision_checks)
    }

    /// Atomically validate `revision_check`, commit ops, and return receipts.
    pub fn commit_ops_checked_with_outcome(
        &self,
        actor: ActorRef,
        scope_id: Option<&str>,
        payloads: Vec<OpPayload>,
        revision_check: &RevisionCheck,
    ) -> Result<CommitOutcome> {
        let scope = scope_id.unwrap_or(DEFAULT_SCOPE_ID).to_string();
        let scoped = payloads.into_iter().map(|p| (scope.clone(), p)).collect();
        self.commit_scoped_ops_checked_with_outcome(actor, scoped, revision_check)
    }

    /// Atomically commit a batch of ops where each op carries its own explicit `scope_id`
    /// in a single SQLite transaction + OpLog batch append.
    pub fn commit_scoped_ops(
        &self,
        actor: ActorRef,
        scoped_payloads: Vec<(String, OpPayload)>,
    ) -> Result<Vec<OpEnvelope>> {
        Ok(self
            .commit_scoped_ops_unchecked_with_outcome(actor, scoped_payloads)?
            .envelopes)
    }

    /// Atomically commit scoped ops and return authoritative in-tx mutation receipts.
    pub fn commit_scoped_ops_with_outcome(
        &self,
        actor: ActorRef,
        scoped_payloads: Vec<(String, OpPayload)>,
    ) -> Result<CommitOutcome> {
        self.commit_scoped_ops_unchecked_with_outcome(actor, scoped_payloads)
    }

    /// Atomically validate `revision_check` and commit scoped ops in one
    /// serialized `BEGIN IMMEDIATE` transaction + OpLog append.
    pub fn commit_scoped_ops_checked(
        &self,
        actor: ActorRef,
        scoped_payloads: Vec<(String, OpPayload)>,
        revision_check: &RevisionCheck,
    ) -> Result<Vec<OpEnvelope>> {
        self.commit_scoped_ops_checked_many(
            actor,
            scoped_payloads,
            std::slice::from_ref(revision_check),
        )
    }

    /// Atomically validate ALL `revision_checks` and commit scoped ops in one transaction.
    pub fn commit_scoped_ops_checked_many(
        &self,
        actor: ActorRef,
        scoped_payloads: Vec<(String, OpPayload)>,
        revision_checks: &[RevisionCheck],
    ) -> Result<Vec<OpEnvelope>> {
        Ok(self
            .commit_scoped_ops_checked_many_with_outcome(actor, scoped_payloads, revision_checks)?
            .envelopes)
    }

    /// Atomically validate `revision_check`, commit scoped ops, and return receipts.
    pub fn commit_scoped_ops_checked_with_outcome(
        &self,
        actor: ActorRef,
        scoped_payloads: Vec<(String, OpPayload)>,
        revision_check: &RevisionCheck,
    ) -> Result<CommitOutcome> {
        self.commit_scoped_ops_checked_many_with_outcome(
            actor,
            scoped_payloads,
            std::slice::from_ref(revision_check),
        )
    }

    /// Atomically validate ALL `revision_checks`, commit scoped ops, and return authoritative receipts.
    /// Rejects an empty `revision_checks` slice fail-closed when `scoped_payloads` is non-empty.
    pub fn commit_scoped_ops_checked_many_with_outcome(
        &self,
        actor: ActorRef,
        scoped_payloads: Vec<(String, OpPayload)>,
        revision_checks: &[RevisionCheck],
    ) -> Result<CommitOutcome> {
        if scoped_payloads.is_empty() {
            return Ok(CommitOutcome::default());
        }
        if revision_checks.is_empty() {
            return Err(kernel_core::error::CoreError::Validation(
                "checked commit requires at least one RevisionCheck".into(),
            )
            .into());
        }
        self.with_writer(
            (actor, scoped_payloads, revision_checks),
            |shared, ws, (actor, scoped_payloads, revision_checks)| {
                shared.commit_scoped_ops_locked_with_durability(
                    ws,
                    actor,
                    scoped_payloads,
                    revision_checks,
                    None,
                )
            },
        )
    }

    pub fn persistence_budget(&self) -> kernel_core::limits::PersistenceBudget {
        self.shared().persistence_budget()
    }

    pub fn seal_wal(&self) -> Result<Option<PathBuf>> {
        self.with_writer((), |shared, ws, ()| shared.seal_wal_and_mark_applied_locked(ws))
    }

    /// Re-home rescued `OpEnvelope`s (e.g. from an unconfirmed same-replica backup fork) into
    /// a newly sealed segment under the current (rotated) replica ID so snapshot restoration
    /// replays them safely and never deletes unpushed local history.
    pub fn seal_rescued_envelopes(&self, ops: &[OpEnvelope]) -> Result<Option<PathBuf>> {
        self.with_writer(ops, |shared, ws, ops| {
            ensure_projection_clean(ws)?;
            let sealed = ws
                .oplog
                .seal_envelopes_multi_with_limit(ops, shared.effective_sealed_segment_limit())?;
            if !sealed.is_empty() {
                record_applied_segment_paths(&ws.conn, &shared.store_dir, &sealed)?;
                persist_sealed_fingerprint(&shared.store_dir, &ws.conn)?;
            }
            Ok(sealed.into_iter().last())
        })
    }
}

impl StoreShared {
    pub(super) fn build_envelopes_for_batch(
        &self,
        actor: &ActorRef,
        scoped_payloads: Vec<(String, OpPayload)>,
    ) -> Result<(Vec<OpEnvelope>, bool, kernel_core::limits::PersistenceBudget)> {
        let mut touches_graph = false;
        let replica_id = self.replica().replica_id;
        let sec = self.live_security();
        let budget = kernel_core::limits::PersistenceBudget::from_max_segment_mb(
            sec.config.sync.git.max_segment_mb,
        );
        let mut envelopes = Vec::with_capacity(scoped_payloads.len());
        for (scope_id, mut payload) in scoped_payloads {
            OpLogManager::validate_payload_fits_segment_budget(&payload)?;
            kernel_core::redact_ops::sanitize_op_payload(
                &mut payload,
                &sec.secret_guard,
                &sec.config.redact_mode,
            )?;
            if op_affects_graph(&payload) {
                touches_graph = true;
            }
            let hlc = self.clock.try_tick().map_err(anyhow::Error::msg)?;
            let op_id = ulid::Ulid::new().to_string();
            let hlc_sort = hlc.sort_key();
            crate::dataset::codec::finalize_authored_asset_payload(
                &mut payload,
                &hlc_sort,
                &op_id,
                &replica_id,
            )?;
            envelopes.push(OpEnvelope {
                op_id,
                schema_v: OPLOG_SCHEMA_VERSION,
                hlc,
                replica_id: replica_id.clone(),
                scope_id,
                actor: actor.clone(),
                payload,
            });
        }
        OpLogManager::validate_envelopes_fit_segment_budget_for(&envelopes, budget)?;
        Ok((envelopes, touches_graph, budget))
    }

    /// Phase 1 (fallible): validate preconditions, apply to SQLite tx, append WAL, commit SQLite.
    /// This is the ONLY commit stage permitted to return `Err` (`P1-03`).
    fn commit_durable_tx(
        &self,
        ws: &mut WriteState,
        actor: ActorRef,
        scoped_payloads: Vec<(String, OpPayload)>,
        revision_checks: &[RevisionCheck],
        mut staged_blobs: Option<&mut super::transcript_ingest::StagedBlobGuard>,
    ) -> Result<DurableCommitResult> {
        ensure_projection_clean(ws)?;
        let (envelopes, touches_graph, budget) =
            self.build_envelopes_for_batch(&actor, scoped_payloads)?;
        ws.oplog
            .set_max_sealed_compressed_bytes(budget.max_oplog_compressed_bytes);
        let tx = ws
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        for chk in revision_checks {
            verify_revision_in_tx(&tx, chk)?;
        }
        let mut purge_plan =
            apply_ops_batch_in_tx_with_store(&tx, &envelopes, Some(&self.data_store_dir))?;
        normalize_committed_asset_outcomes_in_tx(&tx, &envelopes, &mut purge_plan.asset_outcomes)?;
        crate::snapshot::validate_committed_rows_fit_snapshot_budget(&tx, &envelopes, budget)?;
        let receipts = collect_committed_receipts_in_tx(&tx, &self.data_store_dir, &envelopes)?;
        if !revision_checks.is_empty() {
            validate_checked_local_outcomes(&envelopes, revision_checks, &purge_plan, &receipts)?;
        }
        if let Err(err) = ws.oplog.append_batch(&envelopes) {
            drop(tx);
            if err
                .downcast_ref::<crate::oplog::WalUncertainRollbackError>()
                .is_some()
            {
                self.mark_projection_dirty(ws);
                if let Some(blobs) = staged_blobs.as_deref_mut() {
                    blobs.disarm();
                }
            }
            return Err(err);
        }
        // Disarm staged blobs immediately upon durable WAL append so even a panic unwind during
        // `tx.commit()` or post-commit maintenance never deletes blobs referenced by durable WAL.
        if let Some(blobs) = staged_blobs.as_deref_mut() {
            blobs.disarm();
        }
        if let Err(err) =
            self.commit_tx_with_remote_gen(tx, purge_plan.transcript_remote_objects_changed)
        {
            self.mark_projection_dirty(ws);
            return Err(err.into());
        }
        if touches_graph {
            self.graph_dirty.store(true, Ordering::Release);
        }
        Ok(DurableCommitResult::from_committed(
            envelopes,
            receipts,
            purge_plan,
            touches_graph,
        ))
    }

    pub(super) fn persistence_budget(&self) -> kernel_core::limits::PersistenceBudget {
        let mb = self.live_security().config.sync.git.max_segment_mb;
        kernel_core::limits::PersistenceBudget::from_max_segment_mb(mb)
    }

    fn effective_sealed_segment_limit(&self) -> usize {
        self.persistence_budget().max_oplog_compressed_bytes
    }

    pub(super) fn seal_wal_and_mark_applied_locked(
        &self,
        ws: &mut WriteState,
    ) -> Result<Option<PathBuf>> {
        seal_wal_and_mark_applied_with_limit(
            ws,
            &self.store_dir,
            self.effective_sealed_segment_limit(),
        )
    }

    fn maybe_seal_wal_post_commit(&self, ws: &mut WriteState, warnings: &mut Vec<String>) {
        let wal_seal_ops = self.live_security().config.wal_seal_ops;
        if ws.oplog.wal_op_count() >= wal_seal_ops
            || ws.oplog.wal_raw_bytes() >= kernel_core::limits::TARGET_RAW_OPLOG_SEGMENT_BYTES
        {
            if let Err(err) = self.seal_wal_and_mark_applied_locked(ws) {
                tracing::warn!(error = %err, "post-commit WAL auto-seal failed");
                warnings.push(format!("wal_auto_seal_failed: {err}"));
            }
        }
    }

    /// Phase 2 (infallible by return type): execute post-commit derived maintenance without
    /// ever downgrading an already-durable `DurableCommitResult` into an error (`P1-03`).
    fn run_post_commit_maintenance(
        &self,
        ws: &mut WriteState,
        durable: DurableCommitResult,
    ) -> CommitOutcome {
        durable.purge_plan.execute();
        let mut maintenance_warnings = Vec::new();
        if durable.scope_redirects_changed {
            match crate::apply::load_resolved_scope_map(&ws.conn) {
                Ok(map) => self.scope_redirects.store(Arc::new(map)),
                Err(err) => {
                    tracing::warn!(error = %err, "post-commit scope redirect reload failed");
                    maintenance_warnings.push(format!("scope_redirect_reload_failed: {err}"));
                }
            }
        }
        let force_graph_rebuild =
            durable.touches_graph || self.graph_dirty.load(Ordering::Acquire);
        match refresh_graph_after_batch(
            &ws.conn,
            &self.graph,
            &self.metrics,
            force_graph_rebuild,
            &durable.touched_activation_keys,
        ) {
            Ok(_) => self.graph_dirty.store(false, Ordering::Release),
            Err(err) => {
                self.graph_dirty.store(true, Ordering::Release);
                tracing::warn!(error = %err, "post-commit memory graph refresh failed");
                maintenance_warnings.push(format!("graph_refresh_failed: {err}"));
            }
        }
        self.maybe_seal_wal_post_commit(ws, &mut maintenance_warnings);
        CommitOutcome {
            envelopes: durable.envelopes,
            assets: durable.asset_outcomes,
            asset_records: durable.asset_records,
            recipes: durable.recipe_outcomes,
            recipe_records: durable.recipe_records,
            todo_deletes: durable.todo_delete_outcomes,
            workstream_refs: durable.workstream_ref_outcomes,
            learning_outcomes: durable.learning_outcomes,
            daily_notes: durable.daily_notes,
            memories: durable.memories,
            todos: durable.todos,
            workstreams: durable.workstreams,
            learnings: durable.learnings,
            eval_cases: durable.eval_cases,
            maintenance_warnings,
        }
    }

    pub(super) fn commit_scoped_ops_locked_with_durability(
        &self,
        ws: &mut WriteState,
        actor: ActorRef,
        scoped_payloads: Vec<(String, OpPayload)>,
        revision_checks: &[RevisionCheck],
        staged_blobs: Option<&mut super::transcript_ingest::StagedBlobGuard>,
    ) -> Result<CommitOutcome> {
        let durable =
            self.commit_durable_tx(ws, actor, scoped_payloads, revision_checks, staged_blobs)?;
        Ok(self.run_post_commit_maintenance(ws, durable))
    }
}

/// Atomic decision criteria evaluated inside `Store::writer` AFTER flushing the WAL (`P1-01`),
/// eliminating any TOCTOU window where concurrent writes could land under the old `replica_id`.
pub struct ForkRescueDecision<'a> {
    /// Local plain segment filenames already confirmed on remote (MUST NOT be rescued/rewritten).
    pub confirmed_plain_filenames: &'a HashSet<String>,
    /// Always rotate/rescue even if no unconfirmed local segment has `seq <= fork_cutoff_seq`.
    pub force_rotate: bool,
    /// When `force_rotate == false`, only trigger rescue+rotation if at least one unconfirmed
    /// segment of our current `replica_id` has `seq <= fork_cutoff_seq`.
    pub fork_cutoff_seq: u64,
}

impl Store {
    /// Crash-safe atomic replica rotation for same-replica backup forks (`Wave 1/2`):
    /// acquires `writer`, seals any pending WAL FIRST, checks for any unconfirmed local segments
    /// colliding at or below `fork_cutoff_seq` (or `force_rotate`), and rotates `replica_id` for
    /// all future writes while preserving every existing sealed segment 100% immutably on disk
    /// (zero envelope mutation, zero `op_id` collision; MV-Register handles causality cleanly).
    pub fn rescue_and_rotate_replica_atomic(
        &self,
        decision: &ForkRescueDecision<'_>,
    ) -> Result<Option<ReplicaIdentity>> {
        self.with_writer(decision, StoreShared::rescue_and_rotate_replica_locked)
    }

    /// Rotate local replica_id (used on sync-time clone/fork detection when remote contains
    /// segments under our current replica_id that this machine never authored).
    pub fn rotate_replica_id(&self) -> Result<ReplicaIdentity> {
        self.with_writer((), |shared, ws, ()| {
            ensure_projection_clean(ws)?;
            let _ = shared.seal_wal_and_mark_applied_locked(ws)?;
            shared.rotate_replica_id_locked(ws)
        })
    }

    /// Incrementally replay newly downloaded remote sealed segments into live SQLite + FTS5 + ArcSwap graph.
    pub fn ingest_remote_segments(&self, seg_paths: &[PathBuf]) -> Result<RemoteIngestReport> {
        self.with_writer(seg_paths, |shared, ws, seg_paths| {
            shared.apply_segment_paths_locked(ws, seg_paths)
        })
    }

    /// Replay any sealed segments present under `store/ops/` that are neither covered by the active
    /// snapshot frontier nor recorded as applied in live `cache/index.db`.
    pub fn ingest_unapplied_local_segments(&self) -> Result<RemoteIngestReport> {
        self.with_writer((), |shared, ws, ()| {
            let unapplied = list_unapplied_local_segments_in_conn(&ws.conn, &shared.store_dir)?;
            let paths: Vec<PathBuf> = unapplied.into_iter().map(|s| s.path).collect();
            shared.apply_segment_paths_locked(ws, &paths)
        })
    }
}

impl StoreShared {
    fn rotate_replica_id_locked(&self, ws: &mut WriteState) -> Result<ReplicaIdentity> {
        let new_id = mint_replica_id();
        let mut updated = self.replica();
        updated.replica_id = new_id.clone();
        updated.created_at = now_utc_rfc3339();
        // R13-P1-11: Durably publish `replica.json` BEFORE mutating in-memory replica/clock/oplog.
        atomic_write_json(&self.home.join("replica.json"), &updated)?;
        if let Err(err) = ws.oplog.set_replica_id(new_id.clone()) {
            self.mark_projection_dirty(ws);
            return Err(err);
        }
        *self.replica.write().expect("replica lock poisoned") = updated.clone();
        self.clock.set_replica_id(new_id);
        let _ = persist_sealed_fingerprint(&self.store_dir, &ws.conn);
        Ok(updated)
    }

    fn rescue_and_rotate_replica_locked(
        &self,
        ws: &mut WriteState,
        decision: &ForkRescueDecision<'_>,
    ) -> Result<Option<ReplicaIdentity>> {
        ensure_projection_clean(ws)?;
        let _ = self.seal_wal_and_mark_applied_locked(ws)?;
        let old_id = self.replica().replica_id;
        let mut has_fork_at_or_below = false;
        for seg in OpLogManager::list_sealed_segments(&self.store_dir)? {
            if seg.replica_id != old_id
                || decision.confirmed_plain_filenames.contains(&seg.filename)
            {
                continue;
            }
            if crate::oplog::extract_seq_from_seg_name(&seg.filename)
                .is_some_and(|seq| seq <= decision.fork_cutoff_seq)
            {
                has_fork_at_or_below = true;
            }
        }
        if !decision.force_rotate && !has_fork_at_or_below {
            return Ok(None);
        }
        let updated = self.rotate_replica_id_locked(ws)?;
        Ok(Some(updated))
    }

    pub(super) fn apply_segment_paths_locked(
        &self,
        ws: &mut WriteState,
        seg_paths: &[PathBuf],
    ) -> Result<RemoteIngestReport> {
        ensure_projection_clean(ws)?;
        if seg_paths.is_empty() {
            return Ok(RemoteIngestReport::default());
        }
        let ops = OpLogManager::read_segments(seg_paths)?;
        let mut touches_graph = false;
        for env in &ops {
            self.clock.try_observe(&env.hlc).map_err(anyhow::Error::msg)?;
            if op_affects_graph(&env.payload) {
                touches_graph = true;
            }
        }
        let tx = ws.conn.transaction()?;
        let mut purge_plan =
            apply_ops_batch_in_tx_with_store(&tx, &ops, Some(&self.data_store_dir))?;
        record_applied_segment_paths(&tx, &self.store_dir, seg_paths)?;
        self.commit_tx_with_remote_gen(tx, purge_plan.transcript_remote_objects_changed)?;
        let touched_activation_keys = std::mem::take(&mut purge_plan.touched_activation_keys);
        let was_previously_dirty = self.graph_dirty.load(Ordering::Acquire);
        // P2-03: Mark graph dirty for BOTH structural graph ops AND activation-only batches via
        // RAII guard so any fallible maintenance step (`load_resolved_scope_map`,
        // `persist_sealed_fingerprint`, `refresh_graph_after_batch`) never leaves a stale graph.
        let mut dirty_guard =
            GraphDirtyGuard::arm(&self.graph_dirty, touches_graph || !touched_activation_keys.is_empty());
        let scope_redirects_changed = purge_plan.scope_redirects_changed;
        let ops_decoded = purge_plan.ops_decoded;
        let ops_newly_applied = purge_plan.ops_newly_applied;
        let ops_duplicate = purge_plan.ops_duplicate;
        purge_plan.execute();
        if scope_redirects_changed {
            let map = crate::apply::load_resolved_scope_map(&ws.conn)?;
            self.scope_redirects.store(Arc::new(map));
        }
        persist_sealed_fingerprint(&self.store_dir, &ws.conn)?;
        let force_graph_rebuild = touches_graph || was_previously_dirty;
        let graph_changed = refresh_graph_after_batch(
            &ws.conn,
            &self.graph,
            &self.metrics,
            force_graph_rebuild,
            &touched_activation_keys,
        )?;
        dirty_guard.mark_clean();
        Ok(RemoteIngestReport {
            segments_ingested: seg_paths.len(),
            ops_applied: ops_newly_applied,
            ops_decoded,
            ops_duplicate,
            graph_changed,
        })
    }
}

pub(super) struct GraphDirtyGuard<'a> {
    flag: &'a std::sync::atomic::AtomicBool,
    armed: bool,
}

impl<'a> GraphDirtyGuard<'a> {
    pub(super) fn arm(flag: &'a std::sync::atomic::AtomicBool, needs_refresh: bool) -> Self {
        if needs_refresh {
            flag.store(true, Ordering::Release);
        }
        Self {
            flag,
            armed: needs_refresh,
        }
    }

    pub(super) fn mark_clean(&mut self) {
        self.flag.store(false, Ordering::Release);
        self.armed = false;
    }
}

impl Drop for GraphDirtyGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.flag.store(true, Ordering::Release);
        }
    }
}

pub(super) fn ensure_projection_clean(ws: &WriteState) -> Result<()> {
    if ws.wal_projection_dirty {
        return Err(anyhow!(
            "store SQLite projection is behind WAL after a prior commit failure; reopen store to replay WAL"
        ));
    }
    Ok(())
}

pub(super) fn seal_wal_and_mark_applied_with_limit(
    ws: &mut WriteState,
    store_dir: &Path,
    max_compressed_bytes: usize,
) -> Result<Option<PathBuf>> {
    ensure_projection_clean(ws)?;
    ws.oplog.set_max_sealed_compressed_bytes(max_compressed_bytes);
    let sealed = ws.oplog.seal_wal_multi()?;
    if !sealed.is_empty() {
        record_applied_segment_paths(&ws.conn, store_dir, &sealed)?;
        persist_sealed_fingerprint(store_dir, &ws.conn)?;
    }
    Ok(sealed.into_iter().last())
}

fn op_affects_graph(payload: &OpPayload) -> bool {
    matches!(
        payload,
        OpPayload::MemoryUpsert { .. }
            | OpPayload::MemorySetAdd { .. }
            | OpPayload::MemorySetRemove { .. }
            | OpPayload::EdgeAdd { .. }
            | OpPayload::EdgeRemove { .. }
            | OpPayload::ScopeMerged { .. }
            | OpPayload::AssetUpsert { .. }
            | OpPayload::AssetDelete { .. }
    )
}

fn segment_rel_key(store_dir: &Path, seg_path: &Path) -> Option<String> {
    let rel = seg_path.strip_prefix(store_dir.join("ops")).ok()?;
    let rep = rel.parent()?.file_name()?.to_str()?;
    let fname = rel.file_name()?.to_str()?;
    Some(format!("{rep}/{fname}"))
}

pub(super) fn read_applied_segments(conn: &Connection) -> Result<Option<BTreeSet<String>>> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM meta_state WHERE key = 'applied_segments'",
            [],
            map_string_col0,
        )
        .optional()?;
    match raw {
        Some(s) => Ok(Some(
            serde_json::from_str::<BTreeSet<String>>(&s)
                .context("parse meta_state applied_segments")?,
        )),
        None => Ok(None),
    }
}

pub(super) fn write_applied_segments(conn: &Connection, applied: &BTreeSet<String>) -> Result<()> {
    let json = serde_json::to_string(applied)?;
    conn.execute(
        "INSERT OR REPLACE INTO meta_state(key, value) VALUES ('applied_segments', ?1)",
        [&json],
    )?;
    Ok(())
}

pub(super) fn record_applied_segment_keys(conn: &Connection, keys: &[String]) -> Result<()> {
    if keys.is_empty() {
        return Ok(());
    }
    let mut applied = read_applied_segments(conn)?.unwrap_or_default();
    for key in keys {
        applied.insert(key.clone());
    }
    write_applied_segments(conn, &applied)
}

pub(super) fn record_applied_segment_paths(
    conn: &Connection,
    store_dir: &Path,
    seg_paths: &[PathBuf],
) -> Result<()> {
    let keys: Vec<String> = seg_paths
        .iter()
        .filter_map(|path| segment_rel_key(store_dir, path))
        .collect();
    record_applied_segment_keys(conn, &keys)
}

pub(super) fn list_unapplied_local_segments_in_conn(
    conn: &Connection,
    store_dir: &Path,
) -> Result<Vec<LocalSegmentRef>> {
    let manifest_opt = SnapshotManager::load_latest_local_manifest(store_dir)?;
    let applied = read_applied_segments(conn)?.unwrap_or_default();
    let mut out = Vec::new();
    for seg in OpLogManager::list_sealed_segments(store_dir)? {
        let is_covered = manifest_opt.as_ref().is_some_and(|manifest| {
            crate::frontier::FrontierState::is_segment_covered_by_manifest(
                manifest,
                &seg.replica_id,
                &seg.filename,
            )
        });
        if is_covered {
            continue;
        }
        let key = format!("{}/{}", seg.replica_id, seg.filename);
        if !applied.contains(&key) {
            out.push(seg);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod p1_01_commit_failure_tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn wal_appended_then_sqlite_commit_failure_seals_fail_closed_and_preserves_blob() {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();

        let tx_path = dir.path().join("demo_tx_commit_fail.jsonl");
        fs::write(
            &tx_path,
            concat!(
                "{\"role\":\"user\",\"content\":\"Verify tx commit failure safety\",\"timestamp\":\"2026-02-12T10:00:00Z\"}\n",
                "{\"role\":\"assistant\",\"content\":\"Blob must survive WAL-then-commit failure\",\"timestamp\":\"2026-02-12T10:00:05Z\"}\n"
            ),
        )
        .unwrap();

        // Install a real SQLite deferred FK violation on `applied_ops` so apply + WAL append
        // both succeed, then `tx.commit()` itself fails deterministically.
        store.with_writer((), |_, ws, ()| {
            ws.conn
                .execute_batch(
                    "PRAGMA foreign_keys = ON;
                     CREATE TEMP TABLE fk_parent(id INTEGER PRIMARY KEY);
                     CREATE TEMP TABLE fk_child(pid INTEGER REFERENCES fk_parent(id) DEFERRABLE INITIALLY DEFERRED);
                     CREATE TEMP TRIGGER fail_tx_commit AFTER INSERT ON applied_ops BEGIN
                         INSERT INTO fk_child VALUES (999);
                     END;",
                )
                .unwrap();
        });

        let err = store
            .ingest_transcript_file(crate::TranscriptIngestInput { source_path: &tx_path, host_hint: "generic", session_id_override: Some("ses_p1_01_tx_fail"), workstream_id: None, cwd: "/Users/dev/demo-lab", repo_root: "/Users/dev/demo-lab", actor: ActorRef::default() })
            .expect_err("deferred FK violation must fail tx.commit() after WAL append");
        assert!(
            err.to_string().to_lowercase().contains("foreign key"),
            "unexpected commit error: {err}"
        );

        // Local transcript blob MUST remain intact because WAL already durably recorded it.
        let blob_dir = store
            .data_store_dir()
            .join("blobs")
            .join("transcripts")
            .join("ses_p1_01_tx_fail");
        let zst_count = fs::read_dir(&blob_dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".jsonl.zst"))
            .count();
        assert_eq!(zst_count, 1, "WAL-recorded blob must not be unlinked");

        // R13-P0-01: Retrying the exact same transcript ingest BEFORE reopening MUST fail closed
        // and MUST NOT unlink the previously WAL-committed content-addressed blob!
        let retry_err = store
            .ingest_transcript_file(crate::TranscriptIngestInput { source_path: &tx_path, host_hint: "generic", session_id_override: Some("ses_p1_01_tx_fail"), workstream_id: None, cwd: "/Users/dev/demo-lab", repo_root: "/Users/dev/demo-lab", actor: ActorRef::default() })
            .expect_err("retry after WAL-dirty failure must fail closed");
        assert!(retry_err.to_string().contains("behind WAL"), "unexpected retry err: {retry_err}");
        let zst_count_after_retry = fs::read_dir(&blob_dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".jsonl.zst"))
            .count();
        assert_eq!(zst_count_after_retry, 1, "R13-P0-01: retry must preserve pre-existing WAL blob");

        // All subsequent mutating / sealing / ingest / compaction / hydration operations MUST fail closed.
        assert!(store.seal_wal().unwrap_err().to_string().contains("behind WAL"));
        assert!(store.ingest_remote_segments(&[]).unwrap_err().to_string().contains("behind WAL"));
        assert!(store.compact_local(30, false).unwrap_err().to_string().contains("behind WAL"));
        assert!(
            store
                .hydrate_local_transcript_chunk(
                    "tchk_dirty",
                    "blobs/transcripts/ses_wal_dirty_tx_fail/tchk_dirty.jsonl.zst",
                    "0000",
                    b"unused",
                )
                .unwrap_err()
                .to_string()
                .contains("behind WAL")
        );
        assert!(
            store
                .commit_ops(
                    ActorRef::default(),
                    None,
                    vec![OpPayload::WorkstreamDelete {
                        id: "ws_noop".into(),
                        timestamp: "2026-02-12T10:01:00Z".into(),
                    }],
                )
                .unwrap_err()
                .to_string()
                .contains("behind WAL")
        );

        // Reopening the store replays the WAL cleanly and restores full parity.
        drop(store);
        let reopened = Store::open(dir.path()).unwrap();
        let turns = reopened
            .read_transcript_turns("ses_p1_01_tx_fail", 0, 20)
            .unwrap();
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].content, "Verify tx commit failure safety");
        assert!(reopened.doctor_verify().unwrap().ok);
    }

    #[test]
    fn r12_p2_12_graph_dirty_self_heals_on_next_graph_read() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        store
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::MemoryUpsert {
                    id: "mem_gdirty".into(),
                    key: "demo.graph-heal".into(),
                    name: "graph-heal".into(),
                    title: "Graph Heal".into(),
                    layer: "detailed".into(),
                    status: "active".into(),
                    is_init: true,
                    freshness_profile: "conceptual".into(),
                    description: "Heals stale ArcSwap graph".into(),
                    body: "Body".into(),
                    base_op_id: String::new(),
                    causality: None,
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: "knowledge".into(),
                    stage: String::new(),
                    actionability: "reference".into(),
                    recurrence_count: 1,
                    last_updated_at: "2026-02-12T10:00:00Z".into(),
                    last_confirmed_at: None,
                    verification_status: "verified".into(),
                    provenance: serde_json::json!({}),
                }],
            )
            .unwrap();
        // Simulate a failed post-commit graph refresh leaving an empty stale ArcSwap + dirty flag.
        store.shared().graph.store(Arc::new(MemoryGraph::default()));
        store.shared().graph_dirty.store(true, Ordering::Release);

        // R13-P1-13: Calling `doctor_verify()` while `graph_dirty` is true MUST NOT deadlock
        // (self-heals using already-held writer connection instead of re-locking `self.writer`).
        let doc = store.doctor_verify().unwrap();
        assert!(doc.ok, "doctor_verify must pass cleanly: {:?}", doc);
        assert!(store.graph().nodes_by_key.contains_key("demo.graph-heal"));
        assert!(!store.shared().graph_dirty.load(Ordering::Acquire));
    }

    #[test]
    fn r13_p0_03_p1_10_p1_11_p1_12_p3_02_wave13a_durability_and_recovery_guards() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();

        // R13-P0-03: Activating an obsolete staged snapshot S1 after S2 compacted A+B must fail closed.
        store
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::DailyNoteUpsert {
                    date: "2026-02-10".into(),
                    headline: "Note A".into(),
                    summary: "Summary A".into(),
                    user_notes: "Body A".into(),
                    highlights: vec![],
                    tags: vec![],
                    timestamp: "2026-02-10T10:00:00Z".into(),
                }],
            )
            .unwrap();
        let staged_s1 = store.stage_local_snapshot(0).unwrap();
        store
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::DailyNoteUpsert {
                    date: "2026-02-11".into(),
                    headline: "Note B".into(),
                    summary: "Summary B".into(),
                    user_notes: "Body B".into(),
                    highlights: vec![],
                    tags: vec![],
                    timestamp: "2026-02-11T10:00:00Z".into(),
                }],
            )
            .unwrap();
        let (s2, _) = store.compact_local(0, true).unwrap();
        let err = store
            .activate_staged_snapshot(&staged_s1)
            .expect_err("obsolete staged snapshot S1 MUST NOT overwrite newer S2");
        assert!(err.to_string().contains("obsolete staged snapshot"), "unexpected err: {err}");
        assert_eq!(
            store.latest_local_snapshot().unwrap().unwrap().snapshot_id,
            s2.snapshot_id
        );

        // R13-P1-10: remove_staged_manifest refuses to unlink an actively referenced manifest.
        SnapshotManager::remove_staged_manifest(store.store_dir(), &s2.snapshot_id);
        assert!(SnapshotManager::manifest_path(store.store_dir(), &s2.snapshot_id).exists());

        // R13-P1-11: Failed replica.json publish leaves in-memory replica_id unchanged.
        let orig_rep = store.replica().replica_id;
        let rep_path = store.home().join("replica.json");
        fs::remove_file(&rep_path).unwrap();
        fs::create_dir_all(&rep_path).unwrap();
        assert!(store.rotate_replica_id().is_err());
        assert_eq!(store.replica().replica_id, orig_rep);
        fs::remove_dir_all(&rep_path).unwrap();
        crate::replica::atomic_write_json(&rep_path, &store.replica()).unwrap();

        // R13-P1-12: Failure in persist_sealed_fingerprint after tx.commit() still marks graph_dirty.
        let peer_dir = tempfile::tempdir().unwrap();
        let peer = Store::open(peer_dir.path()).unwrap();
        peer.commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::MemoryUpsert {
                id: "mem_r13_p12".into(),
                key: "demo.p12-dirty".into(),
                name: "p12-dirty".into(),
                title: "P12 Dirty".into(),
                layer: "detailed".into(),
                status: "active".into(),
                is_init: true,
                freshness_profile: "conceptual".into(),
                description: "Remote memory".into(),
                body: "Body".into(),
                base_op_id: String::new(),
                causality: None,
                pattern_key: String::new(),
                component: String::new(),
                kind: "knowledge".into(),
                stage: String::new(),
                actionability: "reference".into(),
                recurrence_count: 1,
                last_updated_at: "2026-02-12T10:00:00Z".into(),
                last_confirmed_at: None,
                verification_status: "verified".into(),
                provenance: serde_json::json!({}),
            }],
        )
        .unwrap();
        let seg_path = peer.seal_wal().unwrap().expect("peer segment");
        store.with_writer((), |_, ws, ()| {
            ws.conn
                .execute_batch(
                    "CREATE TEMP TRIGGER fail_fp_insert BEFORE INSERT ON meta_state
                     WHEN NEW.key = 'sealed_fingerprint'
                     BEGIN SELECT RAISE(ABORT, 'injected_fp_error'); END;",
                )
                .unwrap();
        });
        let ingest_err = store
            .ingest_remote_segments(&[seg_path])
            .expect_err("injected fingerprint error must surface");
        assert!(ingest_err.to_string().contains("injected_fp_error"));
        assert!(store.shared().graph_dirty.load(Ordering::Acquire), "graph_dirty must be set before maintenance");
        assert!(store.graph().nodes_by_key.contains_key("demo.p12-dirty"));

        // P1-01: When `wal_projection_dirty` is set (e.g., failed rotation or tx commit), shadow-swap
        // snapshot activation/restore/merge/absorb MUST fail closed and never clear the dirty flag.
        let staged_for_dirty = store.stage_local_snapshot(0).unwrap();
        let live_snap = store.latest_local_snapshot().unwrap().unwrap();
        store.with_writer((), |_, ws, ()| {
            ws.wal_projection_dirty = true;
        });
        assert!(store
            .activate_staged_snapshot(&staged_for_dirty)
            .unwrap_err()
            .to_string()
            .contains("behind WAL"));
        assert!(store
            .restore_from_remote_snapshot(&live_snap, &[], false)
            .unwrap_err()
            .to_string()
            .contains("behind WAL"));
        assert!(store
            .merge_remote_snapshot(&live_snap, &[], &live_snap, false)
            .unwrap_err()
            .to_string()
            .contains("behind WAL"));
        assert!(store
            .absorb_uncovered_tails_into_local_snapshot(&live_snap, false)
            .unwrap_err()
            .to_string()
            .contains("behind WAL"));
        assert!(store.with_writer((), |_, ws, ()| ws.wal_projection_dirty));
        store.with_writer((), |_, ws, ()| {
            ws.wal_projection_dirty = false;
        });

        // R13-P3-02: PRAGMA table_xinfo detects unregistered virtual generated columns.
        let mem_conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::schema::configure_and_init(&mem_conn).unwrap();
        mem_conn
            .execute_batch(
                "ALTER TABLE daily_notes ADD COLUMN v_len INTEGER GENERATED ALWAYS AS (length(summary)) VIRTUAL;",
            )
            .unwrap();
        let schema_err = crate::replay_guard::verify_sqlite_schema_classification(&mem_conn)
            .expect_err("generated virtual column must be detected by table_xinfo");
        assert!(schema_err.to_string().contains("v_len"), "unexpected err: {schema_err}");
    }

    #[test]
    fn p1_02_panic_after_wal_append_preserves_staged_transcript_blob_and_p2_03_arms_graph_dirty() {
        // P1-02: StagedBlobGuard is disarmed inside `commit_durable_tx` immediately upon WAL
        // append so even an unwind during post-WAL maintenance never deletes durable blobs.
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let blob_path = store.data_store_dir().join("blobs").join("unwind-proof.zst");
        fs::create_dir_all(blob_path.parent().unwrap()).unwrap();
        fs::write(&blob_path, b"durable-blob-bytes").unwrap();
        let unwind_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            store.with_writer(&blob_path, |shared, ws, bp| {
                let mut guard = super::super::transcript_ingest::StagedBlobGuard::new();
                guard.track(bp.clone());
                let _ = shared
                    .commit_durable_tx(
                        ws,
                        ActorRef::default(),
                        vec![(
                            DEFAULT_SCOPE_ID.to_string(),
                            OpPayload::DailyNoteUpsert {
                                date: "2026-02-12".into(),
                                headline: "Unwind Proof".into(),
                                summary: "Summary".into(),
                                user_notes: "Body".into(),
                                highlights: vec![],
                                tags: vec![],
                                timestamp: "2026-02-12T10:00:00Z".into(),
                            },
                        )],
                        &[],
                        Some(&mut guard),
                    )
                    .unwrap();
                assert!(guard.is_disarmed());
                panic!("simulated post-WAL maintenance panic");
            });
        }));
        assert!(unwind_res.is_err());
        assert!(blob_path.exists(), "WAL-durable blob must survive panic unwind");

        // P2-03: If compaction finalization fails after committing expired-row pruning,
        // `graph_dirty` MUST remain armed so the next `graph()` read self-heals.
        let dir2 = tempdir().unwrap();
        let store2 = Store::open(dir2.path()).unwrap();
        store2
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::RecallTraceUpsert {
                    trace_id: "trc_prune_me".into(),
                    session_id: None,
                    question: "expired trace".into(),
                    step: None,
                    outcome: Some("resolved".into()),
                    notes: None,
                    missing_target: None,
                    timestamp: "2020-01-01T00:00:00Z".into(),
                }],
            )
            .unwrap();
        store2.seal_wal().unwrap();
        store2.with_writer((), |_, ws, ()| {
            ws.conn
                .execute_batch(
                    "CREATE TEMP TRIGGER fail_compact_fp BEFORE INSERT ON meta_state
                     WHEN NEW.key = 'sealed_fingerprint'
                     BEGIN SELECT RAISE(ABORT, 'injected_compact_fp_error'); END;",
                )
                .unwrap();
        });
        let comp_err = store2
            .compact_local(1, false)
            .expect_err("injected finalize failure must surface");
        assert!(comp_err.to_string().contains("injected_compact_fp_error"));
        assert!(
            store2.shared().graph_dirty.load(Ordering::Acquire),
            "P2-03: compaction finalize error after pruning commit must leave graph_dirty armed"
        );
        let _ = store2.graph();
        assert!(!store2.shared().graph_dirty.load(Ordering::Acquire));
    }
}

