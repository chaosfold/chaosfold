//! Single semantic authority for the Exact Causal-Context Memory MV-Register `S = (H, T)`
//! (`Wave 1`).
//!
//! Invariant:
//!   `S_A join S_B = ((H_A U H_B) \ (T_A U T_B), T_A U T_B)` with `H ∩ T = empty`.
//!
//! Every content write carries an immutable `Dot(op_id)` and explicitly declares which head dots
//! it observed and retired. Neither `replica_id`, HLC ordering, download batching, pre-caching,
//! nor snapshot left/right order can silently supersede an unobserved content head.

use super::merge::{compute_memory_revision, MemoryStateRevisionFields};
use anyhow::{anyhow, Result};
use kernel_core::models::MemoryConflictBranch;
use kernel_core::ops::{MemoryCausality, MemoryContentIntent};
use rusqlite::{params, OptionalExtension, Transaction};
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MemoryHeadVersion {
    pub dot_op_id: String,
    pub replica_id: String,
    pub hlc_sort: String,
    pub updated_at: String,
    pub title: String,
    pub description: String,
    pub body: String,
}

struct MemoryProjectionRow {
    scope_id: String,
    key: String,
    name: String,
    title: String,
    layer: String,
    status: String,
    is_init: bool,
    freshness_profile: String,
    description: String,
    body: String,
    pattern_key: String,
    component: String,
    kind: String,
    stage: String,
    actionability: String,
    recurrence_count: i64,
    last_updated_at: String,
    last_confirmed_at: Option<String>,
    verification_status: String,
    provenance_json: String,
    meta_hlc_sort: String,
    meta_op_id: String,
    deleted: bool,
    revision: String,
}

fn map_head_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<MemoryHeadVersion> {
    Ok(MemoryHeadVersion {
        dot_op_id: r.get(0)?,
        replica_id: r.get(1)?,
        hlc_sort: r.get(2)?,
        updated_at: r.get(3)?,
        title: r.get(4)?,
        description: r.get(5)?,
        body: r.get(6)?,
    })
}

fn map_projection_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<MemoryProjectionRow> {
    Ok(MemoryProjectionRow {
        scope_id: r.get(0)?,
        key: r.get(1)?,
        name: r.get(2)?,
        title: r.get(3)?,
        layer: r.get(4)?,
        status: r.get(5)?,
        is_init: r.get::<_, i64>(6)? != 0,
        freshness_profile: r.get(7)?,
        description: r.get(8)?,
        body: r.get(9)?,
        pattern_key: r.get(10)?,
        component: r.get(11)?,
        kind: r.get(12)?,
        stage: r.get(13)?,
        actionability: r.get(14)?,
        recurrence_count: r.get(15)?,
        last_updated_at: r.get(16)?,
        last_confirmed_at: r.get(17)?,
        verification_status: r.get(18)?,
        provenance_json: r.get(19)?,
        meta_hlc_sort: r.get(20)?,
        meta_op_id: r.get(21)?,
        deleted: r.get::<_, i64>(22)? != 0,
        revision: r.get(23)?,
    })
}

pub(crate) fn load_memory_heads_in_tx(
    tx: &Transaction<'_>,
    memory_id: &str,
) -> rusqlite::Result<Vec<MemoryHeadVersion>> {
    let mut stmt = tx.prepare(
        "SELECT dot_op_id, replica_id, hlc_sort, updated_at, title, description, body
         FROM memory_content_versions
         WHERE memory_id = ?1
         ORDER BY hlc_sort ASC, dot_op_id ASC",
    )?;
    let rows = stmt.query_map([memory_id], map_head_row)?;
    rows.collect()
}

pub(crate) fn load_memory_retired_dots_in_tx(
    tx: &Transaction<'_>,
    memory_id: &str,
) -> rusqlite::Result<BTreeSet<String>> {
    let mut stmt = tx.prepare(
        "SELECT dot_op_id FROM memory_retired_dots WHERE memory_id = ?1 ORDER BY dot_op_id ASC",
    )?;
    let rows = stmt.query_map([memory_id], |r| r.get::<_, String>(0))?;
    rows.collect()
}

pub(crate) fn compute_retired_dots_digest(retired: &BTreeSet<String>) -> String {
    if retired.is_empty() {
        return String::new();
    }
    let mut hasher = blake3::Hasher::new();
    for dot in retired {
        hasher.update(&(dot.len() as u32).to_le_bytes());
        hasher.update(dot.as_bytes());
    }
    hasher.finalize().to_hex()[..16].to_string()
}

pub(crate) fn format_dot_base_op_id(heads: &[MemoryHeadVersion]) -> String {
    let mut dots: Vec<&str> = heads.iter().map(|h| h.dot_op_id.as_str()).collect();
    dots.sort_unstable();
    dots.dedup();
    dots.into_iter()
        .map(|d| format!("dot:{d}"))
        .collect::<Vec<_>>()
        .join(",")
}

pub(crate) fn retire_dots_in_tx(
    tx: &Transaction<'_>,
    memory_id: &str,
    dots: &[String],
) -> rusqlite::Result<()> {
    for dot in dots {
        let trimmed = dot.trim();
        if trimmed.is_empty() {
            continue;
        }
        tx.execute(
            "INSERT OR IGNORE INTO memory_retired_dots(memory_id, dot_op_id) VALUES (?1, ?2)",
            params![memory_id, trimmed],
        )?;
        tx.execute(
            "DELETE FROM memory_content_versions
             WHERE memory_id = ?1
               AND (dot_op_id = ?2 OR ('legacy_vv:' || replica_id || '=' || hlc_sort) = ?2)",
            params![memory_id, trimmed],
        )?;
    }
    Ok(())
}

pub(crate) fn insert_head_if_unretired_in_tx(
    tx: &Transaction<'_>,
    memory_id: &str,
    head: &MemoryHeadVersion,
) -> Result<()> {
    let legacy_token = format!("legacy_vv:{}={}", head.replica_id, head.hlc_sort);
    let retired: Option<i64> = tx
        .query_row(
            "SELECT 1 FROM memory_retired_dots
             WHERE memory_id = ?1 AND (dot_op_id = ?2 OR dot_op_id = ?3)
             LIMIT 1",
            params![memory_id, &head.dot_op_id, &legacy_token],
            |r| r.get(0),
        )
        .optional()?;
    if retired.is_some() {
        return Ok(());
    }
    let existing = tx
        .query_row(
            "SELECT dot_op_id, replica_id, hlc_sort, updated_at, title, description, body
             FROM memory_content_versions
             WHERE memory_id = ?1 AND dot_op_id = ?2",
            params![memory_id, &head.dot_op_id],
            map_head_row,
        )
        .optional()?;
    if let Some(cur) = existing {
        if cur != *head {
            return Err(anyhow!(
                "conflicting content version for immutable dot '{}' on memory '{}'",
                head.dot_op_id,
                memory_id
            ));
        }
        return Ok(());
    }
    tx.execute(
        "INSERT INTO memory_content_versions(
            memory_id, dot_op_id, replica_id, hlc_sort, updated_at, title, description, body
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            memory_id,
            &head.dot_op_id,
            &head.replica_id,
            &head.hlc_sort,
            &head.updated_at,
            &head.title,
            &head.description,
            &head.body,
        ],
    )?;
    Ok(())
}

pub(crate) fn migrate_memory_mv_tables_in_tx(
    tx: &Transaction<'_>,
    from_id: &str,
    to_id: &str,
) -> rusqlite::Result<()> {
    if from_id == to_id {
        return Ok(());
    }
    tx.execute(
        "INSERT OR IGNORE INTO memory_retired_dots(memory_id, dot_op_id)
         SELECT ?2, dot_op_id FROM memory_retired_dots WHERE memory_id = ?1",
        params![from_id, to_id],
    )?;
    tx.execute("DELETE FROM memory_retired_dots WHERE memory_id = ?1", [from_id])?;
    tx.execute(
        "INSERT OR IGNORE INTO memory_content_versions(
            memory_id, dot_op_id, replica_id, hlc_sort, updated_at, title, description, body
         )
         SELECT ?2, dot_op_id, replica_id, hlc_sort, updated_at, title, description, body
         FROM memory_content_versions WHERE memory_id = ?1",
        params![from_id, to_id],
    )?;
    tx.execute("DELETE FROM memory_content_versions WHERE memory_id = ?1", [from_id])?;
    tx.execute(
        "DELETE FROM memory_content_versions
         WHERE memory_id = ?1
           AND (dot_op_id IN (SELECT dot_op_id FROM memory_retired_dots WHERE memory_id = ?1)
                OR ('legacy_vv:' || replica_id || '=' || hlc_sort)
                   IN (SELECT dot_op_id FROM memory_retired_dots WHERE memory_id = ?1))",
        [to_id],
    )?;
    Ok(())
}

fn parse_legacy_causality(
    self_op_id: &str,
    base_op_id: &str,
) -> (MemoryContentIntent, Vec<String>) {
    if base_op_id.split(',').any(|tok| tok.trim().starts_with("keep:")) {
        return (MemoryContentIntent::MetadataOnly, Vec::new());
    }
    let mut observed: BTreeSet<String> = BTreeSet::new();
    for tok in base_op_id.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        if let Some(dot) = tok.strip_prefix("dot:") {
            if !dot.is_empty() && dot != self_op_id {
                observed.insert(dot.to_string());
            }
        } else if let Some(rest) = tok.strip_prefix("vv:") {
            if let Some((rep, hlc)) = rest.split_once('=') {
                if !rep.is_empty() && !hlc.is_empty() {
                    observed.insert(format!("legacy_vv:{rep}={hlc}"));
                }
            }
        }
    }
    (MemoryContentIntent::ContentUpdate, observed.into_iter().collect())
}

pub(crate) fn resolve_upsert_causality(
    self_op_id: &str,
    base_op_id: &str,
    causality: Option<&MemoryCausality>,
) -> Result<(MemoryContentIntent, Vec<String>)> {
    if let Some(c) = causality {
        if c.v != 1 {
            return Err(anyhow!(
                "unsupported MemoryCausality version {} on op '{}'",
                c.v,
                self_op_id
            ));
        }
        let observed: Vec<String> = c
            .observed_heads
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty() && *s != self_op_id)
            .map(ToString::to_string)
            .collect();
        return Ok((c.intent, observed));
    }
    Ok(parse_legacy_causality(self_op_id, base_op_id))
}

fn head_to_conflict_branch(h: &MemoryHeadVersion) -> MemoryConflictBranch {
    MemoryConflictBranch {
        op_id: h.dot_op_id.clone(),
        replica_id: h.replica_id.clone(),
        hlc_sort: h.hlc_sort.clone(),
        base_op_id: String::new(),
        updated_at: h.updated_at.clone(),
        title: h.title.clone(),
        description: h.description.clone(),
        body: h.body.clone(),
    }
}

struct ProjectedMemoryColumns {
    winner_dot: String,
    body: String,
    description: String,
    last_updated_at: String,
    hlc_sort: String,
    body_base_op_id: String,
    conflict_branches_json: String,
    revision: String,
}

fn build_projected_columns(
    cur: &MemoryProjectionRow,
    heads: &[MemoryHeadVersion],
    retired: &BTreeSet<String>,
) -> ProjectedMemoryColumns {
    let retired_digest = compute_retired_dots_digest(retired);
    let body_base_op_id = format_dot_base_op_id(heads);
    let (winner_dot, body, description, last_updated_at, hlc_sort, branches) =
        if let Some((winner, losers)) = heads.split_last() {
            let max_hlc = if winner.hlc_sort >= cur.meta_hlc_sort {
                winner.hlc_sort.clone()
            } else {
                cur.meta_hlc_sort.clone()
            };
            let br: Vec<MemoryConflictBranch> = losers.iter().map(head_to_conflict_branch).collect();
            (
                winner.dot_op_id.clone(),
                winner.body.clone(),
                winner.description.clone(),
                winner.updated_at.clone(),
                max_hlc,
                br,
            )
        } else {
            (
                String::new(),
                cur.body.clone(),
                cur.description.clone(),
                cur.last_updated_at.clone(),
                cur.meta_hlc_sort.clone(),
                Vec::new(),
            )
        };
    let conflict_branches_json =
        serde_json::to_string(&branches).expect("serialize MemoryConflictBranch list");
    let revision = compute_memory_revision(&MemoryStateRevisionFields {
        scope_id: &cur.scope_id,
        key: &cur.key,
        name: &cur.name,
        title: &cur.title,
        layer: &cur.layer,
        status: &cur.status,
        is_init: cur.is_init,
        freshness_profile: &cur.freshness_profile,
        description: &description,
        body: &body,
        pattern_key: &cur.pattern_key,
        component: &cur.component,
        kind: &cur.kind,
        stage: &cur.stage,
        actionability: &cur.actionability,
        recurrence_count: cur.recurrence_count,
        last_updated_at: &last_updated_at,
        last_confirmed_at: cur.last_confirmed_at.as_deref(),
        verification_status: &cur.verification_status,
        provenance_json: &cur.provenance_json,
        body_base_op_id: &body_base_op_id,
        conflict_branches_json: &conflict_branches_json,
        winner_dot: &winner_dot,
        meta_hlc_sort: &cur.meta_hlc_sort,
        meta_op_id: &cur.meta_op_id,
        retired_digest: &retired_digest,
        hlc_sort: &hlc_sort,
        deleted: cur.deleted,
    });
    ProjectedMemoryColumns {
        winner_dot,
        body,
        description,
        last_updated_at,
        hlc_sort,
        body_base_op_id,
        conflict_branches_json,
        revision,
    }
}

/// Deterministically project the `memories` display/CAS columns from `(H, T, MetadataRegister)`.
/// Returns `true` iff `revision` changed.
pub(crate) fn project_memory_from_mv_state_in_tx(
    tx: &Transaction<'_>,
    memory_id: &str,
) -> rusqlite::Result<bool> {
    tx.execute(
        "DELETE FROM memory_content_versions
         WHERE memory_id = ?1
           AND (dot_op_id IN (SELECT dot_op_id FROM memory_retired_dots WHERE memory_id = ?1)
                OR ('legacy_vv:' || replica_id || '=' || hlc_sort)
                   IN (SELECT dot_op_id FROM memory_retired_dots WHERE memory_id = ?1))",
        [memory_id],
    )?;
    let Some(cur) = tx
        .query_row(
            "SELECT scope_id, key, name, title, layer, status, is_init, freshness_profile,
                    description, body, pattern_key, component, kind, stage, actionability,
                    recurrence_count, last_updated_at, last_confirmed_at, verification_status,
                    provenance_json, meta_hlc_sort, meta_op_id, deleted, revision
             FROM memories WHERE id = ?1",
            [memory_id],
            map_projection_row,
        )
        .optional()?
    else {
        return Ok(false);
    };
    let heads = load_memory_heads_in_tx(tx, memory_id)?;
    let retired = load_memory_retired_dots_in_tx(tx, memory_id)?;
    let proj = build_projected_columns(&cur, &heads, &retired);
    tx.execute(
        "UPDATE memories SET
            description = ?2, body = ?3, last_updated_at = ?4, body_base_op_id = ?5,
            conflict_branches_json = ?6, winner_dot = ?7, hlc_sort = ?8, revision = ?9
         WHERE id = ?1",
        params![
            memory_id,
            proj.description,
            proj.body,
            proj.last_updated_at,
            proj.body_base_op_id,
            proj.conflict_branches_json,
            proj.winner_dot,
            proj.hlc_sort,
            proj.revision,
        ],
    )?;
    Ok(proj.revision != cur.revision)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::configure_and_init;
    use rusqlite::Connection;

    #[test]
    fn insert_head_detects_immutable_dot_conflict_and_allows_idempotent_replay() {
        let mut conn = Connection::open_in_memory().unwrap();
        configure_and_init(&conn).unwrap();
        let tx = conn.transaction().unwrap();
        let h1 = MemoryHeadVersion {
            dot_op_id: "op_dot_1".into(),
            replica_id: "rep_a".into(),
            hlc_sort: "0000000000001000-00000000-rep_a".into(),
            updated_at: "2026-02-01T00:00:00Z".into(),
            title: "T".into(),
            description: "D".into(),
            body: "B1".into(),
        };
        insert_head_if_unretired_in_tx(&tx, "mem_1", &h1).unwrap();
        // Exact idempotent replay succeeds cleanly.
        insert_head_if_unretired_in_tx(&tx, "mem_1", &h1).unwrap();
        // Divergent body under the same immutable dot MUST fail closed.
        let mut h_bad = h1.clone();
        h_bad.body = "B2".into();
        let err = insert_head_if_unretired_in_tx(&tx, "mem_1", &h_bad).unwrap_err();
        assert!(err.to_string().contains("conflicting content version"));
        // Migrating onto the same ID is a clean no-op, and projecting missing memory returns false.
        migrate_memory_mv_tables_in_tx(&tx, "mem_1", "mem_1").unwrap();
        assert!(!project_memory_from_mv_state_in_tx(&tx, "mem_absent").unwrap());
    }
}
