//! Standalone `MemoryContentVersion` & `MemoryRetiredDotsBlock` snapshot record staging and
//! post-alias MV-Register reconciliation (`Wave 1`).
//!
//! Storing every surviving content head `H` and every chunked retired-dot block `T` as bounded
//! independent `SnapshotRecord`s closes snapshot encoding under arbitrary multi-replica merges:
//!   `S_A join S_B = ((H_A U H_B) \ (T_A U T_B), T_A U T_B)`.

use super::restore::RestoreAcc;
use super::{MemoryContentVersionSnapRow, MemoryRetiredDotsBlockSnapRow};
use crate::apply::{
    insert_head_if_unretired_in_tx, project_memory_from_mv_state_in_tx, resolve_memory_canonical_id,
    retire_dots_in_tx, MemoryHeadVersion,
};
use anyhow::Result;
use rusqlite::{params, Transaction};
use std::collections::BTreeSet;

const CREATE_TEMP_CONTENT_VERSIONS_SQL: &str = "
    CREATE TEMP TABLE IF NOT EXISTS _snap_mem_content_versions (
        memory_id   TEXT NOT NULL,
        dot_op_id   TEXT NOT NULL,
        replica_id  TEXT NOT NULL,
        hlc_sort    TEXT NOT NULL,
        updated_at  TEXT NOT NULL,
        title       TEXT NOT NULL,
        description TEXT NOT NULL,
        body        TEXT NOT NULL
    )";

const CREATE_TEMP_RETIRED_DOTS_SQL: &str = "
    CREATE TEMP TABLE IF NOT EXISTS _snap_mem_retired_dots (
        memory_id TEXT NOT NULL,
        dot_op_id TEXT NOT NULL
    )";

pub(super) fn stage_memory_content_version_in_tx(
    tx: &Transaction<'_>,
    r: MemoryContentVersionSnapRow,
    acc: &mut RestoreAcc,
) -> Result<bool> {
    if !acc.saw_mem_content_versions {
        tx.execute(CREATE_TEMP_CONTENT_VERSIONS_SQL, [])?;
        acc.saw_mem_content_versions = true;
    }
    tx.execute(
        "INSERT INTO temp._snap_mem_content_versions(
            memory_id, dot_op_id, replica_id, hlc_sort, updated_at, title, description, body
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            r.memory_id,
            r.dot_op_id,
            r.replica_id,
            r.hlc_sort,
            r.updated_at,
            r.title,
            r.description,
            r.body,
        ],
    )?;
    Ok(true)
}

pub(super) fn stage_memory_retired_dots_in_tx(
    tx: &Transaction<'_>,
    r: MemoryRetiredDotsBlockSnapRow,
    acc: &mut RestoreAcc,
) -> Result<bool> {
    if r.dot_op_ids.is_empty() {
        return Ok(false);
    }
    if !acc.saw_mem_retired_dots {
        tx.execute(CREATE_TEMP_RETIRED_DOTS_SQL, [])?;
        acc.saw_mem_retired_dots = true;
    }
    let mut stmt = tx.prepare_cached(
        "INSERT INTO temp._snap_mem_retired_dots(memory_id, dot_op_id) VALUES (?1, ?2)",
    )?;
    for dot in r.dot_op_ids {
        stmt.execute(params![&r.memory_id, dot])?;
    }
    Ok(true)
}

fn apply_staged_retired_dots_in_tx(
    tx: &Transaction<'_>,
    touched: &mut BTreeSet<String>,
) -> Result<()> {
    let rows: Vec<(String, String)> = {
        let mut stmt = tx.prepare(
            "SELECT memory_id, dot_op_id FROM temp._snap_mem_retired_dots ORDER BY memory_id ASC, dot_op_id ASC",
        )?;
        let iter = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        iter.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (raw_id, dot) in rows {
        let canon = resolve_memory_canonical_id(tx, &raw_id)?;
        retire_dots_in_tx(tx, &canon, &[dot])?;
        touched.insert(canon);
    }
    tx.execute("DROP TABLE IF EXISTS temp._snap_mem_retired_dots", [])?;
    Ok(())
}

fn apply_staged_content_versions_in_tx(
    tx: &Transaction<'_>,
    touched: &mut BTreeSet<String>,
) -> Result<()> {
    let rows: Vec<(String, MemoryHeadVersion)> = {
        let mut stmt = tx.prepare(
            "SELECT memory_id, dot_op_id, replica_id, hlc_sort, updated_at, title, description, body
             FROM temp._snap_mem_content_versions
             ORDER BY memory_id ASC, hlc_sort ASC, dot_op_id ASC",
        )?;
        let iter = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                MemoryHeadVersion {
                    dot_op_id: r.get(1)?,
                    replica_id: r.get(2)?,
                    hlc_sort: r.get(3)?,
                    updated_at: r.get(4)?,
                    title: r.get(5)?,
                    description: r.get(6)?,
                    body: r.get(7)?,
                },
            ))
        })?;
        iter.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (raw_id, head) in rows {
        let canon = resolve_memory_canonical_id(tx, &raw_id)?;
        insert_head_if_unretired_in_tx(tx, &canon, &head)?;
        touched.insert(canon);
    }
    tx.execute("DROP TABLE IF EXISTS temp._snap_mem_content_versions", [])?;
    Ok(())
}

/// Apply all staged `T` retired dots and `H` content versions onto final canonical memory IDs,
/// enforce `H \ T`, and deterministically reproject every affected memory row.
pub(super) fn reconcile_staged_memory_mv_state_in_tx(
    tx: &Transaction<'_>,
    acc: &mut RestoreAcc,
) -> Result<()> {
    let mut touched: BTreeSet<String> = acc.mem_mv_reproject_ids.iter().cloned().collect();
    // Apply T BEFORE H so retired dots always suppress stale heads in `insert_head_if_unretired_in_tx`.
    if acc.saw_mem_retired_dots {
        apply_staged_retired_dots_in_tx(tx, &mut touched)?;
    }
    if acc.saw_mem_content_versions {
        apply_staged_content_versions_in_tx(tx, &mut touched)?;
    }
    for raw_id in touched {
        let canon = resolve_memory_canonical_id(tx, &raw_id)?;
        project_memory_from_mv_state_in_tx(tx, &canon)?;
        acc.mem_fts_ids.push(canon);
    }
    Ok(())
}
