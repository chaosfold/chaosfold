//! Single semantic authority for `entity_tombstones`, LWW delete finality,
//! `workstream_refs` parent lifecycle gating, and terminal process receipts (`P1-02`).

use rusqlite::{params, OptionalExtension, Transaction};

pub(crate) const KIND_WORKSTREAM: &str = "workstream";
pub(crate) const KIND_TODO: &str = "todo";
pub(crate) const KIND_ASSET: &str = "asset";
pub(crate) const KIND_LEARNING: &str = "learning";
pub(crate) const KIND_REFLECTION_PROPOSAL: &str = "reflection_proposal";
pub(crate) const KIND_RECALL_TRACE: &str = "recall_trace";

/// Canonical sentinel HLC marking permanent retention suppression for ephemeral `recall_trace`
/// records; valid under `validate_hlc_sort_key` and strictly greater than all real timestamps.
pub(crate) const PERMANENT_PRUNE_HLC: &str = "9999999999999999-99999999-pruned";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EntityTombstone {
    pub entity_kind: String,
    pub entity_id: String,
    pub natural_key: String,
    pub hlc_sort: String,
    pub source_op_id: String,
    pub terminal_status: String,
    pub pruned_through_hlc: String,
    pub payload_json: String,
    pub updated_at: String,
}

pub(crate) struct TombstoneUpsert<'a> {
    pub entity_kind: &'a str,
    pub entity_id: &'a str,
    pub natural_key: &'a str,
    pub hlc_sort: &'a str,
    pub source_op_id: &'a str,
    pub terminal_status: &'a str,
    pub pruned_through_hlc: &'a str,
    pub payload_json: &'a str,
    pub updated_at: &'a str,
}

fn map_tombstone_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<EntityTombstone> {
    Ok(EntityTombstone {
        entity_kind: r.get(0)?,
        entity_id: r.get(1)?,
        natural_key: r.get(2)?,
        hlc_sort: r.get(3)?,
        source_op_id: r.get(4)?,
        terminal_status: r.get(5)?,
        pruned_through_hlc: r.get(6)?,
        payload_json: r.get(7)?,
        updated_at: r.get(8)?,
    })
}

pub(crate) fn load_tombstone(
    tx: &Transaction<'_>,
    entity_kind: &str,
    entity_id: &str,
) -> rusqlite::Result<Option<EntityTombstone>> {
    tx.query_row(
        "SELECT entity_kind, entity_id, natural_key, hlc_sort, source_op_id, terminal_status,
                pruned_through_hlc, payload_json, updated_at
         FROM entity_tombstones WHERE entity_kind = ?1 AND entity_id = ?2",
        params![entity_kind, entity_id],
        map_tombstone_row,
    )
    .optional()
}

pub(crate) fn load_tombstones_by_natural_key(
    tx: &Transaction<'_>,
    entity_kind: &str,
    natural_key: &str,
) -> rusqlite::Result<Vec<EntityTombstone>> {
    if natural_key.is_empty() {
        return Ok(Vec::new());
    }
    let mut stmt = tx.prepare(
        "SELECT entity_kind, entity_id, natural_key, hlc_sort, source_op_id, terminal_status,
                pruned_through_hlc, payload_json, updated_at
         FROM entity_tombstones
         WHERE entity_kind = ?1 AND natural_key = ?2
         ORDER BY entity_id ASC",
    )?;
    let rows = stmt.query_map(params![entity_kind, natural_key], map_tombstone_row)?;
    rows.collect()
}

/// Monotonically attach a discovered natural key (e.g. slug / uri / external_dl_id) onto an
/// existing tombstone whose delete op arrived before the entity creation op (`R13-P1-04`).
pub(crate) fn attach_tombstone_natural_key(
    tx: &Transaction<'_>,
    entity_kind: &str,
    entity_id: &str,
    natural_key: &str,
) -> rusqlite::Result<()> {
    if natural_key.is_empty() {
        return Ok(());
    }
    tx.execute(
        "UPDATE entity_tombstones
         SET natural_key = CASE
             WHEN natural_key = '' THEN ?3
             ELSE MIN(natural_key, ?3)
         END
         WHERE entity_kind = ?1 AND entity_id = ?2",
        params![entity_kind, entity_id, natural_key],
    )?;
    Ok(())
}

/// Commutative semilattice upsert for `entity_tombstones`.
/// Mutable lifecycle receipt fields (`hlc_sort`, `source_op_id`, `terminal_status`, `payload_json`,
/// `updated_at`) join by `hlc_sort`; `pruned_through_hlc` joins independently by monotonic `MAX`
/// so a later status-only op can NEVER clear an irreversible retention prune fence (`P1-02`).
pub(crate) fn upsert_tombstone(
    tx: &Transaction<'_>,
    row: &TombstoneUpsert<'_>,
) -> rusqlite::Result<bool> {
    let terminal = if row.terminal_status.is_empty() {
        "deleted"
    } else {
        row.terminal_status
    };
    let mut stmt = tx.prepare_cached(
        "INSERT INTO entity_tombstones(
            entity_kind, entity_id, natural_key, hlc_sort, source_op_id,
            terminal_status, pruned_through_hlc, payload_json, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(entity_kind, entity_id) DO UPDATE SET
            natural_key = CASE
                WHEN entity_tombstones.natural_key = '' THEN excluded.natural_key
                WHEN excluded.natural_key = '' THEN entity_tombstones.natural_key
                WHEN excluded.hlc_sort > entity_tombstones.hlc_sort THEN excluded.natural_key
                WHEN excluded.hlc_sort = entity_tombstones.hlc_sort THEN MIN(entity_tombstones.natural_key, excluded.natural_key)
                ELSE entity_tombstones.natural_key
            END,
            hlc_sort = CASE
                WHEN excluded.hlc_sort > entity_tombstones.hlc_sort THEN excluded.hlc_sort
                ELSE entity_tombstones.hlc_sort
            END,
            source_op_id = CASE
                WHEN excluded.hlc_sort > entity_tombstones.hlc_sort THEN excluded.source_op_id
                WHEN excluded.hlc_sort = entity_tombstones.hlc_sort THEN MAX(entity_tombstones.source_op_id, excluded.source_op_id)
                ELSE entity_tombstones.source_op_id
            END,
            terminal_status = CASE
                WHEN excluded.hlc_sort > entity_tombstones.hlc_sort THEN excluded.terminal_status
                WHEN excluded.hlc_sort = entity_tombstones.hlc_sort AND excluded.terminal_status != '' THEN MAX(entity_tombstones.terminal_status, excluded.terminal_status)
                ELSE entity_tombstones.terminal_status
            END,
            pruned_through_hlc = MAX(entity_tombstones.pruned_through_hlc, excluded.pruned_through_hlc),
            payload_json = CASE
                WHEN excluded.hlc_sort > entity_tombstones.hlc_sort THEN excluded.payload_json
                WHEN excluded.hlc_sort = entity_tombstones.hlc_sort THEN MAX(entity_tombstones.payload_json, excluded.payload_json)
                ELSE entity_tombstones.payload_json
            END,
            updated_at = CASE
                WHEN excluded.hlc_sort > entity_tombstones.hlc_sort THEN excluded.updated_at
                WHEN excluded.hlc_sort = entity_tombstones.hlc_sort THEN MAX(entity_tombstones.updated_at, excluded.updated_at)
                ELSE entity_tombstones.updated_at
            END
         WHERE entity_tombstones.hlc_sort <= excluded.hlc_sort
            OR (entity_tombstones.natural_key = '' AND excluded.natural_key != '')
            OR excluded.pruned_through_hlc > entity_tombstones.pruned_through_hlc",
    )?;
    let changed = stmt.execute(params![
        row.entity_kind,
        row.entity_id,
        row.natural_key,
        row.hlc_sort,
        row.source_op_id,
        terminal,
        row.pruned_through_hlc,
        row.payload_json,
        row.updated_at,
    ])?;
    Ok(changed > 0)
}

/// Mark a process receipt (`learning` / `reflection_proposal` / `recall_trace`) as pruned through
/// `row.pruned_through_hlc` without downgrading any existing newer lifecycle receipt.
pub(crate) fn mark_tombstone_pruned(
    tx: &Transaction<'_>,
    row: &TombstoneUpsert<'_>,
) -> rusqlite::Result<()> {
    let _ = upsert_tombstone(tx, row)?;
    Ok(())
}

/// Load exact monotonic retention suppression map `(entity_kind, entity_id) -> pruned_through_hlc`.
pub(crate) fn load_pruned_retention_map(
    conn: &rusqlite::Connection,
) -> rusqlite::Result<std::collections::BTreeMap<(String, String), String>> {
    let mut stmt = conn.prepare(
        "SELECT entity_kind, entity_id, pruned_through_hlc
         FROM entity_tombstones
         WHERE pruned_through_hlc != ''
         ORDER BY entity_kind ASC, entity_id ASC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(((r.get::<_, String>(0)?, r.get::<_, String>(1)?), r.get::<_, String>(2)?))
    })?;
    rows.collect()
}

/// Migrate a tombstone from a losing alias ID onto its canonical ID (merging by semilattice max).
pub(crate) fn migrate_tombstone_alias(
    tx: &Transaction<'_>,
    entity_kind: &str,
    losing_id: &str,
    canonical_id: &str,
) -> rusqlite::Result<()> {
    if losing_id == canonical_id {
        return Ok(());
    }
    let Some(t) = load_tombstone(tx, entity_kind, losing_id)? else {
        return Ok(());
    };
    tx.execute(
        "DELETE FROM entity_tombstones WHERE entity_kind = ?1 AND entity_id = ?2",
        params![entity_kind, losing_id],
    )?;
    let _ = upsert_tombstone(
        tx,
        &TombstoneUpsert {
            entity_kind,
            entity_id: canonical_id,
            natural_key: &t.natural_key,
            hlc_sort: &t.hlc_sort,
            source_op_id: &t.source_op_id,
            terminal_status: &t.terminal_status,
            pruned_through_hlc: &t.pruned_through_hlc,
            payload_json: &t.payload_json,
            updated_at: &t.updated_at,
        },
    )?;
    Ok(())
}

/// Remove a live workstream row (`hlc_sort <= deleted_hlc`), its FTS entry, and any
/// `workstream_refs` (+ FTS) from that deleted lifecycle (`hlc_sort <= deleted_hlc`).
/// For any surviving recreated row (`hlc_sort > deleted_hlc`), anchor `created_at` to the
/// deterministic tombstone boundary `deleted_at` so all arrival orders converge identically.
pub(crate) fn sweep_deleted_workstream_rows(
    tx: &Transaction<'_>,
    ws_id: &str,
    deleted_hlc: &str,
    deleted_at: &str,
) -> rusqlite::Result<bool> {
    let deleted_ws = tx.execute(
        "DELETE FROM workstreams WHERE id = ?1 AND hlc_sort <= ?2",
        params![ws_id, deleted_hlc],
    )?;
    if deleted_ws > 0 {
        tx.execute("DELETE FROM workstreams_fts WHERE workstream_id = ?1", [ws_id])?;
    } else if !deleted_at.is_empty() {
        tx.execute(
            "UPDATE workstreams SET created_at = ?3 WHERE id = ?1 AND hlc_sort > ?2",
            params![ws_id, deleted_hlc, deleted_at],
        )?;
    }
    tx.execute(
        "DELETE FROM workstream_refs_fts
         WHERE ref_id IN (
             SELECT id FROM workstream_refs WHERE workstream_id = ?1 AND hlc_sort <= ?2
         )",
        params![ws_id, deleted_hlc],
    )?;
    tx.execute(
        "DELETE FROM workstream_refs WHERE workstream_id = ?1 AND hlc_sort <= ?2",
        params![ws_id, deleted_hlc],
    )?;
    if !deleted_at.is_empty() {
        tx.execute(
            "UPDATE workstream_refs SET created_at = ?3 WHERE workstream_id = ?1 AND hlc_sort > ?2",
            params![ws_id, deleted_hlc, deleted_at],
        )?;
    }
    Ok(deleted_ws > 0)
}

/// Populate empty `entity_tombstones.natural_key` from any matching live entity row BEFORE
/// natural-key convergence or tombstone sweeping runs, ensuring `merge(A, B) == merge(B, A)`
/// and live == cold-restore parity regardless of whether tombstone or live row arrived first.
pub(crate) fn enrich_empty_tombstone_natural_keys(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE entity_tombstones
         SET natural_key = (SELECT slug FROM workstreams WHERE id = entity_tombstones.entity_id)
         WHERE entity_kind = ?1 AND natural_key = ''
           AND EXISTS (SELECT 1 FROM workstreams WHERE id = entity_tombstones.entity_id AND slug != '')",
        [KIND_WORKSTREAM],
    )?;
    tx.execute(
        "UPDATE entity_tombstones
         SET natural_key = (SELECT uri FROM assets WHERE id = entity_tombstones.entity_id)
         WHERE entity_kind = ?1 AND natural_key = ''
           AND EXISTS (SELECT 1 FROM assets WHERE id = entity_tombstones.entity_id AND uri != '')",
        [KIND_ASSET],
    )?;
    tx.execute(
        "UPDATE entity_tombstones
         SET natural_key = (SELECT COALESCE(external_dl_id, '') FROM learnings WHERE id = entity_tombstones.entity_id)
         WHERE entity_kind = ?1 AND natural_key = ''
           AND EXISTS (SELECT 1 FROM learnings WHERE id = entity_tombstones.entity_id AND COALESCE(external_dl_id, '') != '')",
        [KIND_LEARNING],
    )?;
    Ok(())
}

/// Reconcile all persisted `entity_tombstones` against live Control Plane tables & FTS
/// after a snapshot merge or alias Union-Find pass so arrival/merge order never diverges.
pub(crate) fn enforce_tombstones_after_merge(tx: &Transaction<'_>) -> anyhow::Result<()> {
    let has_rows = |table: &str| -> rusqlite::Result<bool> {
        let sql = format!("SELECT EXISTS(SELECT 1 FROM {table} LIMIT 1)");
        tx.query_row(&sql, [], |r| r.get::<_, i64>(0)).map(|v| v != 0)
    };
    let has_ws = has_rows("workstreams")? || has_rows("workstream_refs")?;
    let has_todos = has_rows("todos")?;
    let has_assets = has_rows("assets")?;
    let has_learnings = has_rows("learnings")?;
    let has_proposals = has_rows("reflection_proposals")?;
    let has_traces = has_rows("recall_traces")?;
    if !(has_ws || has_todos || has_assets || has_learnings || has_proposals || has_traces) {
        return Ok(());
    }
    enrich_empty_tombstone_natural_keys(tx)?;
    let all: Vec<EntityTombstone> = {
        let mut stmt = tx.prepare(
            "SELECT entity_kind, entity_id, natural_key, hlc_sort, source_op_id, terminal_status,
                    pruned_through_hlc, payload_json, updated_at
             FROM entity_tombstones",
        )?;
        let rows = stmt.query_map([], map_tombstone_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for t in all {
        let active = match t.entity_kind.as_str() {
            KIND_WORKSTREAM => has_ws,
            KIND_TODO => has_todos,
            KIND_ASSET => has_assets,
            KIND_LEARNING => has_learnings,
            KIND_REFLECTION_PROPOSAL => has_proposals,
            KIND_RECALL_TRACE => has_traces,
            _ => false,
        };
        if active {
            enforce_single_tombstone(tx, &t)?;
        }
    }
    Ok(())
}

pub(crate) fn enforce_single_tombstone(
    tx: &Transaction<'_>,
    t: &EntityTombstone,
) -> anyhow::Result<()> {
    match t.entity_kind.as_str() {
        KIND_WORKSTREAM => {
            let _ = sweep_deleted_workstream_rows(tx, &t.entity_id, &t.hlc_sort, &t.updated_at)?;
        }
        KIND_TODO => {
            tx.prepare_cached("DELETE FROM todos WHERE id = ?1 AND hlc_sort <= ?2")?
                .execute(params![&t.entity_id, &t.hlc_sort])?;
            if !t.updated_at.is_empty() {
                tx.prepare_cached("UPDATE todos SET created_at = ?3 WHERE id = ?1 AND hlc_sort > ?2")?
                    .execute(params![&t.entity_id, &t.hlc_sort, &t.updated_at])?;
            }
        }
        KIND_ASSET => {
            super::enforce_asset_tombstone_in_tx(tx, t)?;
        }
        KIND_LEARNING => {
            if !t.pruned_through_hlc.is_empty() {
                let del = tx
                    .prepare_cached("DELETE FROM learnings WHERE id = ?1 AND hlc_sort <= ?2")?
                    .execute(params![&t.entity_id, &t.pruned_through_hlc])?;
                if del > 0 {
                    tx.prepare_cached("DELETE FROM learnings_fts WHERE learning_id = ?1")?
                        .execute([&t.entity_id])?;
                }
            }
            tx.prepare_cached(
                "UPDATE learnings
                 SET status = ?2,
                     promoted_memory_ids_json = CASE WHEN ?3 != '' THEN ?3 ELSE promoted_memory_ids_json END
                 WHERE id = ?1 AND hlc_sort <= ?4",
            )?
            .execute(params![&t.entity_id, &t.terminal_status, &t.payload_json, &t.hlc_sort])?;
        }
        KIND_REFLECTION_PROPOSAL => {
            if !t.pruned_through_hlc.is_empty() {
                tx.prepare_cached("DELETE FROM reflection_proposals WHERE id = ?1 AND hlc_sort <= ?2")?
                    .execute(params![&t.entity_id, &t.pruned_through_hlc])?;
            }
            tx.prepare_cached(
                "UPDATE reflection_proposals
                 SET status = ?2,
                     resolved_at = CASE WHEN ?3 != '' THEN ?3 ELSE resolved_at END
                 WHERE id = ?1 AND hlc_sort <= ?4",
            )?
            .execute(params![&t.entity_id, &t.terminal_status, &t.updated_at, &t.hlc_sort])?;
        }
        KIND_RECALL_TRACE => {
            if !t.pruned_through_hlc.is_empty() {
                tx.prepare_cached("DELETE FROM recall_traces WHERE trace_id = ?1")?
                    .execute([&t.entity_id])?;
            }
        }
        _ => {}
    }
    Ok(())
}
