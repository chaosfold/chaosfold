//! Union-Find equivalence-class convergence for `asset_id_aliases`, `memory_id_aliases`, and
//! `workstream_id_aliases` during snapshot merge (`B05-5`), plus post-copy machine-local table
//! normalization (`3.6`).

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(crate) struct IdUnionFind {
    parent: BTreeMap<String, String>,
}

impl IdUnionFind {
    pub(crate) fn find(&mut self, x: &str) -> String {
        let mut cur = x.to_string();
        let mut trail = Vec::new();
        while let Some(p) = self.parent.get(&cur) {
            if p == &cur {
                break;
            }
            trail.push(cur.clone());
            cur = p.clone();
        }
        for node in trail {
            self.parent.insert(node, cur.clone());
        }
        cur
    }

    pub(crate) fn union(&mut self, a: &str, b: &str) {
        if a.is_empty() || b.is_empty() {
            return;
        }
        let ra = self.find(a);
        let rb = self.find(b);
        if ra == rb {
            self.parent.entry(ra.clone()).or_insert(ra);
            return;
        }
        if ra < rb {
            self.parent.insert(ra.clone(), ra.clone());
            self.parent.insert(rb, ra);
        } else {
            self.parent.insert(rb.clone(), rb.clone());
            self.parent.insert(ra, rb);
        }
    }

    /// Return flattened `(alias_id -> canonical_id)` map where `canonical_id = min(component)`.
    pub(crate) fn flatten(&mut self) -> BTreeMap<String, String> {
        let keys: Vec<String> = self.parent.keys().cloned().collect();
        let mut out = BTreeMap::new();
        for k in keys {
            let root = self.find(&k);
            if root != k {
                out.insert(k, root);
            }
        }
        out
    }
}

fn load_and_flatten_alias_table(
    tx: &Transaction<'_>,
    table: &str,
    extra_pairs: &[(String, String)],
) -> rusqlite::Result<BTreeMap<String, String>> {
    let mut uf = IdUnionFind::default();
    let sql = format!("SELECT alias_id, canonical_id FROM {}", table);
    {
        let mut stmt = tx.prepare(&sql)?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for row in rows {
            let (a, c) = row?;
            uf.union(&a, &c);
        }
    }
    for (a, c) in extra_pairs {
        uf.union(a, c);
    }
    let flat = uf.flatten();
    if flat.is_empty() {
        return Ok(flat);
    }
    tx.execute(&format!("DELETE FROM {}", table), [])?;
    let ins_sql = format!(
        "INSERT INTO {}(alias_id, canonical_id) VALUES (?1, ?2)",
        table
    );
    let mut ins = tx.prepare(&ins_sql)?;
    for (alias, canon) in &flat {
        ins.execute(params![alias, canon])?;
    }
    Ok(flat)
}

pub(crate) fn converge_asset_alias_classes(
    tx: &Transaction<'_>,
    extra_pairs: &[(String, String)],
) -> Result<()> {
    let flat = load_and_flatten_alias_table(tx, "asset_id_aliases", extra_pairs)?;
    for (alias, canon) in &flat {
        super::migrate_tombstone_alias(tx, super::KIND_ASSET, alias, canon)?;
        let Some(alias_row) =
            super::load_owned_asset_by(tx, super::SELECT_OWNED_ASSET_BY_ID, alias)?
        else {
            continue;
        };
        if let Some(canon_row) =
            super::load_owned_asset_by(tx, super::SELECT_OWNED_ASSET_BY_ID, canon)?
        {
            let mut merged = super::merge_asset_rows_canonical(&canon_row, &alias_row)?;
            merged.id = canon.clone();
            tx.execute("DELETE FROM assets WHERE id = ?1", [alias])?;
            super::update_owned_asset_row_in_place(tx, canon, canon, &merged)?;
        } else {
            tx.execute(
                "UPDATE assets SET id = ?2 WHERE id = ?1",
                params![alias, canon],
            )?;
        }
        if let Some(t) = super::load_tombstone(tx, super::KIND_ASSET, canon)? {
            super::enforce_asset_tombstone_in_tx(tx, &t)?;
        }
    }
    Ok(())
}

pub(crate) fn converge_learning_alias_classes(
    tx: &Transaction<'_>,
    extra_pairs: &[(String, String)],
) -> Result<Vec<String>> {
    let flat = load_and_flatten_alias_table(tx, "learning_id_aliases", extra_pairs)?;
    let mut dirty = Vec::new();
    for (alias, canon) in &flat {
        super::migrate_tombstone_alias(tx, super::KIND_LEARNING, alias, canon)?;
        let alias_row: Option<(String, String, String)> = tx
            .query_row(
                "SELECT status, timestamp, hlc_sort FROM learnings WHERE id = ?1",
                [alias],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((a_st, a_ts, a_hlc)) = alias_row else {
            continue;
        };
        let canon_row: Option<(String, String, String)> = tx
            .query_row(
                "SELECT status, timestamp, hlc_sort FROM learnings WHERE id = ?1",
                [canon],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        tx.execute("DELETE FROM learnings_fts WHERE learning_id = ?1", [alias])?;
        match canon_row {
            Some((c_st, c_ts, c_hlc))
                if (&a_hlc, u8::from(a_st != "inbox"), &a_ts)
                    > (&c_hlc, u8::from(c_st != "inbox"), &c_ts) =>
            {
                tx.execute("DELETE FROM learnings_fts WHERE learning_id = ?1", [canon])?;
                tx.execute("DELETE FROM learnings WHERE id = ?1", [canon])?;
                tx.execute("UPDATE learnings SET id = ?2 WHERE id = ?1", params![alias, canon])?;
            }
            Some(_) => {
                tx.execute("DELETE FROM learnings WHERE id = ?1", [alias])?;
            }
            None => {
                tx.execute("UPDATE learnings SET id = ?2 WHERE id = ?1", params![alias, canon])?;
            }
        }
        dirty.push(canon.clone());
    }
    Ok(dirty)
}

fn find_live_id_for_natural_key(
    tx: &Transaction<'_>,
    kind: &str,
    natural_key: &str,
) -> rusqlite::Result<Option<String>> {
    match kind {
        super::KIND_WORKSTREAM => tx
            .query_row("SELECT id FROM workstreams WHERE slug = ?1 LIMIT 1", [natural_key], |r| {
                r.get(0)
            })
            .optional(),
        super::KIND_ASSET => tx
            .query_row("SELECT id FROM assets WHERE uri = ?1 LIMIT 1", [natural_key], |r| {
                r.get(0)
            })
            .optional(),
        super::KIND_LEARNING => tx
            .query_row(
                "SELECT id FROM learnings WHERE external_dl_id = ?1 LIMIT 1",
                [natural_key],
                |r| r.get(0),
            )
            .optional(),
        _ => Ok(None),
    }
}

/// Converge any tombstones sharing a non-empty `natural_key` (slug / uri / external_dl_id) with
/// sibling tombstones or live rows onto `min(id)` before tombstone sweeping runs (`R13-P1-04`).
pub(crate) fn converge_natural_key_tombstones_after_merge(
    tx: &Transaction<'_>,
) -> Result<(Vec<String>, Vec<(String, String)>, Vec<String>)> {
    let mut dirty_ws = Vec::new();
    let mut dirty_refs = Vec::new();
    let mut dirty_lrns = Vec::new();
    let rows: Vec<(String, String, String)> = {
        let mut stmt = tx.prepare(
            "SELECT entity_kind, entity_id, natural_key
             FROM entity_tombstones
             WHERE natural_key != ''
             ORDER BY entity_kind ASC, natural_key ASC, entity_id ASC",
        )?;
        let iter = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        iter.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut groups: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    for (kind, id, nk) in rows {
        groups.entry((kind, nk)).or_default().push(id);
    }
    for ((kind, nk), mut ids) in groups {
        if let Some(lid) = find_live_id_for_natural_key(tx, &kind, &nk)? {
            ids.push(lid);
        }
        ids.sort();
        ids.dedup();
        if ids.len() <= 1 {
            continue;
        }
        let canon = ids[0].clone();
        for losing in &ids[1..] {
            match kind.as_str() {
                super::KIND_WORKSTREAM => {
                    let (_, moved) = super::converge_workstream_id(tx, &canon, losing)?;
                    dirty_refs.extend(moved);
                    dirty_ws.push(canon.clone());
                }
                super::KIND_ASSET => {
                    super::record_asset_alias(tx, losing, &canon)?;
                    tx.execute("UPDATE assets SET id = ?2 WHERE id = ?1", params![losing, &canon])?;
                }
                super::KIND_LEARNING => {
                    super::record_learning_alias(tx, losing, &canon)?;
                    tx.execute("DELETE FROM learnings_fts WHERE learning_id = ?1", [losing])?;
                    tx.execute("UPDATE learnings SET id = ?2 WHERE id = ?1", params![losing, &canon])?;
                    dirty_lrns.push(canon.clone());
                }
                _ => {}
            }
        }
    }
    Ok((dirty_ws, dirty_refs, dirty_lrns))
}

pub(crate) fn converge_workstream_alias_classes(
    tx: &Transaction<'_>,
    extra_pairs: &[(String, String)],
) -> Result<(Vec<String>, Vec<(String, String)>)> {
    let flat = load_and_flatten_alias_table(tx, "workstream_id_aliases", extra_pairs)?;
    let mut dirty_ws = Vec::new();
    let mut dirty_refs = Vec::new();
    for (alias, canon) in &flat {
        super::migrate_tombstone_alias(tx, super::KIND_WORKSTREAM, alias, canon)?;
        let alias_row = super::load_workstream_lww_order(tx, alias, None)?;
        let canon_row = super::load_workstream_lww_order(tx, canon, None)?;
        match (alias_row, canon_row) {
            (Some(a), Some(c)) => {
                let min_created = if a.created_at < c.created_at {
                    a.created_at.clone()
                } else {
                    c.created_at.clone()
                };
                let alias_wins = super::workstream_lww_cmp(&a.as_ref(), &c.as_ref()).is_gt();
                if alias_wins {
                    tx.execute("DELETE FROM workstreams WHERE id = ?1", [canon])?;
                    tx.execute("DELETE FROM workstreams_fts WHERE workstream_id = ?1", [canon])?;
                    let (_, moved) = super::converge_workstream_id(tx, alias, canon)?;
                    dirty_refs.extend(moved);
                } else {
                    let (_, moved) = super::converge_workstream_id(tx, canon, alias)?;
                    dirty_refs.extend(moved);
                    tx.execute("DELETE FROM workstreams WHERE id = ?1", [alias])?;
                    tx.execute("DELETE FROM workstreams_fts WHERE workstream_id = ?1", [alias])?;
                }
                tx.execute(
                    "UPDATE workstreams SET created_at = ?2 WHERE id = ?1",
                    params![canon, min_created],
                )?;
                dirty_ws.push(canon.clone());
            }
            (Some(_), None) => {
                let (_, moved) = super::converge_workstream_id(tx, alias, canon)?;
                dirty_refs.extend(moved);
                dirty_ws.push(canon.clone());
            }
            (None, _) => {
                let (_, moved) = super::converge_workstream_id(tx, canon, alias)?;
                dirty_refs.extend(moved);
            }
        }
    }
    Ok((dirty_ws, dirty_refs))
}

pub(crate) fn converge_memory_alias_classes(
    tx: &Transaction<'_>,
    extra_pairs: &[(String, String)],
) -> Result<Vec<String>> {
    let flat = load_and_flatten_alias_table(tx, "memory_id_aliases", extra_pairs)?;
    let mut dirty = BTreeSet::new();
    for (alias, canon) in &flat {
        let alias_meta: Option<(String, String)> = tx
            .query_row(
                "SELECT meta_hlc_sort, meta_op_id FROM memories WHERE id = ?1",
                [alias],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let canon_meta: Option<(String, String)> = tx
            .query_row(
                "SELECT meta_hlc_sort, meta_op_id FROM memories WHERE id = ?1",
                [canon],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        match (alias_meta, canon_meta) {
            (Some(am), Some(cm)) => {
                if am > cm {
                    tx.execute("DELETE FROM memories WHERE id = ?1", [canon])?;
                    tx.execute("DELETE FROM memories_fts WHERE memory_id = ?1", [canon])?;
                    super::converge_memory_id(tx, alias, canon)?;
                } else {
                    super::converge_memory_id(tx, canon, alias)?;
                    tx.execute("DELETE FROM memories WHERE id = ?1", [alias])?;
                    tx.execute("DELETE FROM memories_fts WHERE memory_id = ?1", [alias])?;
                }
                super::project_memory_from_mv_state_in_tx(tx, canon)?;
                dirty.insert(canon.clone());
            }
            (Some(_), None) => {
                super::converge_memory_id(tx, alias, canon)?;
                super::project_memory_from_mv_state_in_tx(tx, canon)?;
                dirty.insert(canon.clone());
            }
            (None, _) => {
                super::converge_memory_id(tx, canon, alias)?;
                super::project_memory_from_mv_state_in_tx(tx, canon)?;
            }
        }
    }
    Ok(dirty.into_iter().collect())
}

/// Post-copy machine-local table normalization (`3.6`): rewrite ephemeral local pointers
/// (`hydrated_cache_entries.asset_id`, `sessions.bound_workstream_id`,
/// `cwd_workstream_hints.last_workstream_id`, and `sessions.scope_id`) against the freshly
/// merged canonical alias & redirect tables BEFORE swapping the shadow DB into `index.db`.
pub(crate) fn normalize_machine_local_tables_in_conn(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction()?;
    tx.execute(
        "UPDATE hydrated_cache_entries
         SET asset_id = (SELECT canonical_id FROM asset_id_aliases WHERE alias_id = hydrated_cache_entries.asset_id)
         WHERE asset_id IN (SELECT alias_id FROM asset_id_aliases)",
        [],
    )?;
    tx.execute(
        "UPDATE sessions
         SET bound_workstream_id = (SELECT canonical_id FROM workstream_id_aliases WHERE alias_id = sessions.bound_workstream_id)
         WHERE bound_workstream_id IN (SELECT alias_id FROM workstream_id_aliases)",
        [],
    )?;
    tx.execute(
        "UPDATE cwd_workstream_hints
         SET last_workstream_id = (SELECT canonical_id FROM workstream_id_aliases WHERE alias_id = cwd_workstream_hints.last_workstream_id)
         WHERE last_workstream_id IN (SELECT alias_id FROM workstream_id_aliases)",
        [],
    )?;
    let resolved_scopes = super::scope::load_resolved_scope_map(&tx)?;
    for (from, to) in resolved_scopes {
        tx.execute(
            "UPDATE sessions SET scope_id = ?2 WHERE scope_id = ?1",
            params![from, to],
        )?;
    }
    tx.commit()?;
    Ok(())
}
