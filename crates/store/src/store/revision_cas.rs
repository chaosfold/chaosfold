//! In-transaction optimistic-concurrency (CAS) target definitions and verification
//! evaluated strictly at the SQLite `BEGIN IMMEDIATE` linearization point.

use super::row_mappers::map_string_col0;
use anyhow::Result;
use kernel_core::models::now_utc_rfc3339;
use rusqlite::{params, OptionalExtension};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RevisionTarget {
    Memory(String),
    Workstream(String),
    Todo(String),
    DailyNote(String),
    EvalCase(String),
    Asset(String),
    Recipe(String),
    ReflectionProposalStatus {
        id: String,
    },
    /// Verify a dream run's status (and optionally that its lease is still active at the
    /// SQLite `BEGIN IMMEDIATE` transaction linearization point, never a stale pre-lock timestamp).
    DreamRunStatus {
        run_id: String,
        require_active_lease: bool,
    },
    /// Verify the set of currently active dream leases evaluated strictly at the SQLite
    /// `BEGIN IMMEDIATE` transaction linearization point (`P2-04`).
    ActiveDreamLeaseSet,
    /// Verify the exact sorted `(id, status, revision)` state of non-deleted Todos linked to a
    /// workstream at the SQLite `BEGIN IMMEDIATE` transaction linearization point.
    WorkstreamLinkedTodos(String),
    /// Verify a Learning's canonical lifecycle state (`status` + `promoted_memory_ids`, resolved
    /// across `learning_id_aliases` and `external_dl_id`) at `BEGIN IMMEDIATE` (`P1-05`).
    LearningState(String),
    /// Verify the exact sorted `(id, revision)` set of all active saved views evaluated at the
    /// SQLite `BEGIN IMMEDIATE` transaction linearization point (`P1-04`).
    ActiveViewsSet,
    /// Verify the exact sorted `(id, revision)` membership of non-deleted assets under
    /// `from_folder` within `scope_filter` at the SQLite `BEGIN IMMEDIATE` linearization point
    /// so concurrent folder renames or phantom inserts retry cleanly instead of swapping state.
    AssetFolderScope {
        scope_filter: kernel_core::scope::ScopeFilter,
        from_folder: String,
    },
}

#[derive(Debug, Clone)]
pub struct RevisionCheck {
    pub target: RevisionTarget,
    pub expected_revision: String,
}

#[derive(Debug, Clone)]
pub struct RevisionConflictError {
    pub target: String,
    pub expected: String,
    pub actual: String,
}

fn revision_target_label(target: &RevisionTarget) -> String {
    match target {
        RevisionTarget::Workstream(k)
        | RevisionTarget::Todo(k)
        | RevisionTarget::Memory(k)
        | RevisionTarget::DailyNote(k)
        | RevisionTarget::EvalCase(k)
        | RevisionTarget::Asset(k)
        | RevisionTarget::Recipe(k)
        | RevisionTarget::WorkstreamLinkedTodos(k)
        | RevisionTarget::LearningState(k) => k.clone(),
        RevisionTarget::ReflectionProposalStatus { id } => id.clone(),
        RevisionTarget::DreamRunStatus { run_id, .. } => run_id.clone(),
        RevisionTarget::ActiveDreamLeaseSet => "active_dream_lease_set".into(),
        RevisionTarget::ActiveViewsSet => "active_views_set".into(),
        RevisionTarget::AssetFolderScope { from_folder, .. } => {
            format!("asset_folder:{from_folder}")
        }
    }
}

impl std::fmt::Display for RevisionConflictError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "revision conflict: expected '{}', actual '{}'",
            self.expected, self.actual
        )
    }
}

impl std::error::Error for RevisionConflictError {}

pub fn compute_linked_todos_state_token(items: &[(&str, &str, &str)]) -> String {
    let mut encoded: Vec<String> = items
        .iter()
        .map(|(id, status, rev)| format!("{id}:{status}:{rev}"))
        .collect();
    encoded.sort_unstable();
    let refs: Vec<&str> = encoded.iter().map(String::as_str).collect();
    kernel_core::models::compute_revision(&refs)
}

pub fn compute_active_views_set_token(items: &[(&str, &str)]) -> String {
    let mut encoded: Vec<String> = items.iter().map(|(id, rev)| format!("{id}:{rev}")).collect();
    encoded.sort_unstable();
    let refs: Vec<&str> = encoded.iter().map(String::as_str).collect();
    kernel_core::models::compute_revision(&refs)
}

pub fn compute_folder_assets_state_token(items: &[(&str, &str)]) -> String {
    compute_active_views_set_token(items)
}

fn query_folder_assets_state_token_in_tx(
    tx: &rusqlite::Transaction<'_>,
    scope_filter: &kernel_core::scope::ScopeFilter,
    from_folder: &str,
) -> Result<Option<String>> {
    let pairs =
        super::assets_recipes::list_folder_asset_revisions_in_tx(tx, scope_filter, from_folder)?;
    let refs: Vec<(&str, &str)> = pairs
        .iter()
        .map(|(id, rev)| (id.as_str(), rev.as_str()))
        .collect();
    Ok(Some(compute_folder_assets_state_token(&refs)))
}

fn query_active_views_set_token_in_tx(tx: &rusqlite::Transaction<'_>) -> Result<Option<String>> {
    let sql = format!(
        "SELECT id, revision FROM recipes WHERE {} ORDER BY id ASC",
        super::assets_recipes::ACTIVE_VIEWS_WHERE_SQL
    );
    let mut stmt = tx.prepare(&sql)?;
    let rows: Vec<(String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let refs: Vec<(&str, &str)> = rows
        .iter()
        .map(|(id, rev)| (id.as_str(), rev.as_str()))
        .collect();
    Ok(Some(compute_active_views_set_token(&refs)))
}

fn query_dream_run_status_in_tx(
    tx: &rusqlite::Transaction<'_>,
    run_id: &str,
    require_active_lease: bool,
) -> Result<Option<String>> {
    if require_active_lease {
        let tx_now = now_utc_rfc3339();
        tx.query_row(
            "SELECT CASE
                 WHEN status = 'running' AND lease_expires_at > ?2 THEN 'running:' || executor
                 WHEN status = 'running' THEN 'expired:' || executor
                 ELSE status || ':' || executor
             END
             FROM dream_runs WHERE run_id = ?1 LIMIT 1",
            params![run_id, tx_now],
            map_string_col0,
        )
        .optional()
        .map_err(Into::into)
    } else {
        tx.query_row(
            "SELECT status || ':' || executor FROM dream_runs WHERE run_id = ?1 LIMIT 1",
            [run_id],
            map_string_col0,
        )
        .optional()
        .map_err(Into::into)
    }
}

fn query_learning_state_token_in_tx(
    tx: &rusqlite::Transaction<'_>,
    id_or_dl_id: &str,
) -> Result<Option<String>> {
    let resolved_id = crate::apply::resolve_learning_canonical_id(tx, id_or_dl_id)?;
    let row: Option<(String, String)> = tx
        .query_row(
            "SELECT status, promoted_memory_ids_json FROM learnings
             WHERE id = ?1 OR external_dl_id = ?2 LIMIT 1",
            params![resolved_id, id_or_dl_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(row.map(|(st, pj)| {
        let ids: Vec<String> = serde_json::from_str(&pj).unwrap_or_default();
        super::learnings::compute_learning_state_token(&st, &ids)
    }))
}

fn query_dream_or_proposal_target_in_tx(
    tx: &rusqlite::Transaction<'_>,
    target: &RevisionTarget,
) -> Result<Option<String>> {
    match target {
        RevisionTarget::ReflectionProposalStatus { id } => tx
            .query_row(
                "SELECT status FROM reflection_proposals WHERE id = ?1 LIMIT 1",
                [id],
                map_string_col0,
            )
            .optional()
            .map_err(Into::into),
        RevisionTarget::DreamRunStatus {
            run_id,
            require_active_lease,
        } => query_dream_run_status_in_tx(tx, run_id, *require_active_lease),
        RevisionTarget::ActiveDreamLeaseSet => {
            let tx_now = now_utc_rfc3339();
            let mut stmt = tx.prepare(
                "SELECT run_id FROM dream_runs
                 WHERE status = 'running' AND lease_expires_at > ?1
                 ORDER BY run_id ASC",
            )?;
            let ids: Vec<String> = stmt
                .query_map([tx_now], map_string_col0)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(Some(ids.join(",")))
        }
        RevisionTarget::WorkstreamLinkedTodos(ws_id) => {
            let canon_ws_id = crate::apply::resolve_workstream_canonical_id(tx, ws_id)?;
            let mut stmt = tx.prepare(
                "SELECT id, status, revision FROM todos WHERE deleted = 0 AND workstream_id = ?1 ORDER BY id ASC",
            )?;
            let rows: Vec<(String, String, String)> = stmt
                .query_map([&canon_ws_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let refs: Vec<(&str, &str, &str)> = rows
                .iter()
                .map(|(id, st, rev)| (id.as_str(), st.as_str(), rev.as_str()))
                .collect();
            Ok(Some(compute_linked_todos_state_token(&refs)))
        }
        RevisionTarget::LearningState(id_or_dl_id) => {
            query_learning_state_token_in_tx(tx, id_or_dl_id)
        }
        RevisionTarget::ActiveViewsSet => query_active_views_set_token_in_tx(tx),
        RevisionTarget::AssetFolderScope {
            scope_filter,
            from_folder,
        } => query_folder_assets_state_token_in_tx(tx, scope_filter, from_folder),
        _ => unreachable!(),
    }
}

fn query_memory_revision_in_tx(
    tx: &rusqlite::Transaction<'_>,
    id_or_key: &str,
) -> Result<Option<String>> {
    let resolved_id = crate::apply::resolve_memory_canonical_id(tx, id_or_key)?;
    Ok(tx
        .query_row(
            "SELECT revision FROM memories WHERE (id = ?1 OR key = ?2) AND deleted = 0 LIMIT 1",
            params![resolved_id, id_or_key],
            map_string_col0,
        )
        .optional()?)
}

/// Canonical content-hash CAS revision for `EvalCaseRecord` covering every writable field
/// (`P1-04`), eliminating millisecond `updated_at` collisions on metadata-only updates.
pub fn compute_eval_case_revision(c: &kernel_core::models::EvalCaseRecord) -> String {
    let mut h = blake3::Hasher::new();
    let feed = |h: &mut blake3::Hasher, tag: &str, val: &str| {
        h.update(tag.as_bytes());
        h.update(b":");
        h.update(&(val.len() as u64).to_le_bytes());
        h.update(val.as_bytes());
    };
    feed(&mut h, "id", &c.id);
    feed(&mut h, "scope_id", &c.scope_id);
    feed(&mut h, "case_id", &c.case_id);
    feed(&mut h, "suite", &c.suite);
    feed(&mut h, "case_type", &c.case_type);
    feed(&mut h, "status", &c.status);
    feed(&mut h, "description", &c.description);
    feed(&mut h, "question", &c.question);
    feed(&mut h, "active_answer_id", &c.active_answer_id);
    feed(
        &mut h,
        "current_answer",
        &serde_json::to_string(&c.current_answer).unwrap_or_default(),
    );
    feed(
        &mut h,
        "answer_history",
        &serde_json::to_string(&c.answer_history).unwrap_or_default(),
    );
    feed(
        &mut h,
        "evidence",
        &serde_json::to_string(&c.evidence).unwrap_or_default(),
    );
    feed(
        &mut h,
        "diagnostics",
        &serde_json::to_string(&c.diagnostics).unwrap_or_default(),
    );
    feed(
        &mut h,
        "tags",
        &serde_json::to_string(&c.tags).unwrap_or_default(),
    );
    feed(&mut h, "updated_at", &c.updated_at);
    h.finalize().to_hex()[..16].to_string()
}

pub(super) fn verify_revision_in_tx(
    tx: &rusqlite::Transaction<'_>,
    chk: &RevisionCheck,
) -> Result<()> {
    let actual: Option<String> = match &chk.target {
        RevisionTarget::Memory(id_or_key) => query_memory_revision_in_tx(tx, id_or_key)?,
        RevisionTarget::Workstream(id_or_slug) => {
            let resolved_id = crate::apply::resolve_workstream_canonical_id(tx, id_or_slug)?;
            tx.query_row(
                "SELECT revision FROM workstreams WHERE (id = ?1 OR slug = ?2) AND deleted = 0 LIMIT 1",
                params![resolved_id, id_or_slug],
                map_string_col0,
            )
            .optional()?
        }
        RevisionTarget::Todo(id) => tx
            .query_row(
                "SELECT revision FROM todos WHERE id = ?1 AND deleted = 0 LIMIT 1",
                [id],
                map_string_col0,
            )
            .optional()?,
        RevisionTarget::DailyNote(date) => tx
            .query_row(
                "SELECT revision FROM daily_notes WHERE date = ?1 LIMIT 1",
                [date],
                map_string_col0,
            )
            .optional()?,
        RevisionTarget::EvalCase(id_or_case_id) => {
            super::evals_reflect::get_eval_case_in_conn(tx, id_or_case_id)?
                .map(|c| compute_eval_case_revision(&c))
        }
        RevisionTarget::Asset(id_or_uri) => {
            let resolved_id = crate::apply::resolve_asset_canonical_id(tx, id_or_uri)?;
            tx.query_row(
                "SELECT revision FROM assets WHERE (id = ?1 OR uri = ?2) AND deleted = 0 LIMIT 1",
                params![resolved_id, id_or_uri],
                map_string_col0,
            )
            .optional()?
        }
        RevisionTarget::Recipe(id_or_uri) => tx
            .query_row(
                "SELECT revision FROM recipes WHERE (id = ?1 OR uri = ?1) AND deleted = 0 LIMIT 1",
                [id_or_uri],
                map_string_col0,
            )
            .optional()?,
        RevisionTarget::ReflectionProposalStatus { .. }
        | RevisionTarget::DreamRunStatus { .. }
        | RevisionTarget::ActiveDreamLeaseSet
        | RevisionTarget::WorkstreamLinkedTodos(_)
        | RevisionTarget::LearningState(_)
        | RevisionTarget::ActiveViewsSet
        | RevisionTarget::AssetFolderScope { .. } => {
            query_dream_or_proposal_target_in_tx(tx, &chk.target)?
        }
    };
    let actual_rev = actual.unwrap_or_default();
    if actual_rev != chk.expected_revision {
        return Err(anyhow::Error::new(RevisionConflictError {
            target: revision_target_label(&chk.target),
            expected: chk.expected_revision.clone(),
            actual: actual_rev,
        }));
    }
    Ok(())
}
