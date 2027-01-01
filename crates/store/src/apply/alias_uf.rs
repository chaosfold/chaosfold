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
        super::merge_or_rekey_asset_row_in_tx(tx, alias, canon)?;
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
        let Some(alias_row) = super::knowledge::load_learning_winner_by_id(tx, alias)? else {
            continue;
        };
        let canon_row = super::knowledge::load_learning_winner_by_id(tx, canon)?;
        tx.execute("DELETE FROM learnings_fts WHERE learning_id = ?1", [alias])?;
        let effective_dl = match canon_row {
            Some(canon_key) => {
                let alias_wins = alias_row.cmp_winner(&canon_key).is_gt();
                let canon_dl = canon_key.external_dl_id.clone();
                let merged_dl = super::knowledge::merge_learning_external_dl_id(
                    &[alias_row, canon_key],
                    None,
                );
                if alias_wins {
                    tx.execute("DELETE FROM learnings_fts WHERE learning_id = ?1", [canon])?;
                    tx.execute("DELETE FROM learnings WHERE id = ?1", [canon])?;
                    tx.execute(
                        "UPDATE learnings SET id = ?2, external_dl_id = ?3 WHERE id = ?1",
                        params![alias, canon, merged_dl],
                    )?;
                } else {
                    tx.execute("DELETE FROM learnings WHERE id = ?1", [alias])?;
                    let current_dl = (!canon_dl.is_empty()).then_some(canon_dl.as_str());
                    if merged_dl.as_deref() != current_dl {
                        tx.execute(
                            "UPDATE learnings SET external_dl_id = ?2 WHERE id = ?1",
                            params![canon, merged_dl],
                        )?;
                    }
                }
                merged_dl
            }
            None => {
                let alias_dl = (!alias_row.external_dl_id.trim().is_empty())
                    .then(|| alias_row.external_dl_id.trim().to_string());
                tx.execute("UPDATE learnings SET id = ?2 WHERE id = ?1", params![alias, canon])?;
                alias_dl
            }
        };
        if let Some(ref dl) = effective_dl {
            super::attach_tombstone_natural_key(tx, super::KIND_LEARNING, canon, dl)?;
        }
        if let Some(t) = super::load_tombstone(tx, super::KIND_LEARNING, canon)? {
            super::enforce_single_tombstone(tx, &t)?;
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
/// Collects all natural-key edges across groups first and delegates to the authoritative
/// Union-Find class convergers so overlapping groups always flatten transitively without
/// severing previously established canonical aliases.
pub(crate) fn converge_natural_key_tombstones_after_merge(
    tx: &Transaction<'_>,
    observed_tombstone_nks: &[(String, String, String)],
) -> Result<(Vec<String>, Vec<(String, String)>, Vec<String>)> {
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
    for (kind, id, nk) in observed_tombstone_nks {
        if !nk.is_empty() {
            groups.entry((kind.clone(), nk.clone())).or_default().push(id.clone());
        }
    }
    let mut ws_pairs = Vec::new();
    let mut asset_pairs = Vec::new();
    let mut lrn_pairs = Vec::new();
    for ((kind, nk), mut ids) in groups {
        if let Some(lid) = find_live_id_for_natural_key(tx, &kind, &nk)? {
            ids.push(lid);
        }
        ids.sort();
        ids.dedup();
        if ids.len() <= 1 {
            continue;
        }
        let canon = &ids[0];
        let target = match kind.as_str() {
            super::KIND_WORKSTREAM => &mut ws_pairs,
            super::KIND_ASSET => &mut asset_pairs,
            super::KIND_LEARNING => &mut lrn_pairs,
            _ => continue,
        };
        for losing in &ids[1..] {
            target.push((losing.clone(), canon.clone()));
        }
    }
    let (dirty_ws, dirty_refs) = if ws_pairs.is_empty() {
        (Vec::new(), Vec::new())
    } else {
        converge_workstream_alias_classes(tx, &ws_pairs)?
    };
    if !asset_pairs.is_empty() {
        converge_asset_alias_classes(tx, &asset_pairs)?;
    }
    let dirty_lrns = if lrn_pairs.is_empty() {
        Vec::new()
    } else {
        converge_learning_alias_classes(tx, &lrn_pairs)?
    };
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
                    let out = super::converge_workstream_id(tx, alias, canon)?;
                    dirty_refs.extend(out.moved_refs);
                } else {
                    let out = super::converge_workstream_id(tx, canon, alias)?;
                    dirty_refs.extend(out.moved_refs);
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
                let out = super::converge_workstream_id(tx, alias, canon)?;
                dirty_refs.extend(out.moved_refs);
                dirty_ws.push(out.canonical_id);
            }
            (None, _) => {
                let out = super::converge_workstream_id(tx, canon, alias)?;
                dirty_refs.extend(out.moved_refs);
                if out.migrated_live_row {
                    dirty_ws.push(out.canonical_id);
                }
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

fn load_acyclic_alias_roots(
    tx: &Transaction<'_>,
    table: &str,
) -> Result<BTreeMap<String, String>> {
    let mut edges: BTreeMap<String, String> = BTreeMap::new();
    let sql = format!("SELECT alias_id, canonical_id FROM {table} WHERE alias_id != canonical_id");
    {
        let mut stmt = tx.prepare(&sql)?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for row in rows {
            let (a, c) = row?;
            edges.insert(a, c);
        }
    }
    let mut resolved = BTreeMap::new();
    for start in edges.keys() {
        let mut cur = start.as_str();
        let mut visited = BTreeSet::new();
        while let Some(next) = edges.get(cur) {
            if !visited.insert(cur) {
                anyhow::bail!("alias cycle detected in {table} involving '{cur}'");
            }
            cur = next.as_str();
        }
        resolved.insert(start.clone(), cur.to_string());
    }
    Ok(resolved)
}

/// Post-copy machine-local table normalization (`3.6`): rewrite ephemeral local pointers
/// (`hydrated_cache_entries.asset_id`, `sessions.bound_workstream_id`,
/// `cwd_workstream_hints.last_workstream_id`, and `sessions.scope_id`) against the freshly
/// merged canonical alias & redirect tables BEFORE swapping the shadow DB into `index.db`.
pub(crate) fn normalize_machine_local_tables_in_conn(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction()?;
    for (alias, root) in load_acyclic_alias_roots(&tx, "asset_id_aliases")? {
        tx.execute(
            "UPDATE hydrated_cache_entries SET asset_id = ?2 WHERE asset_id = ?1",
            params![alias, root],
        )?;
    }
    for (alias, root) in load_acyclic_alias_roots(&tx, "workstream_id_aliases")? {
        tx.execute(
            "UPDATE sessions SET bound_workstream_id = ?2 WHERE bound_workstream_id = ?1",
            params![alias, root],
        )?;
        tx.execute(
            "UPDATE cwd_workstream_hints SET last_workstream_id = ?2 WHERE last_workstream_id = ?1",
            params![alias, root],
        )?;
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_machine_local_tables_resolves_20_hop_chain_and_rejects_cycles() {
        let mut conn = Connection::open_in_memory().unwrap();
        crate::schema::configure_and_init(&conn).unwrap();
        for i in 1..=20 {
            let from = format!("ast_{i:02}");
            let to = format!("ast_{:02}", i - 1);
            conn.execute(
                "INSERT INTO asset_id_aliases(alias_id, canonical_id) VALUES (?1, ?2)",
                params![&from, &to],
            )
            .unwrap();
            let ws_from = format!("ws_{i:02}");
            let ws_to = format!("ws_{:02}", i - 1);
            conn.execute(
                "INSERT INTO workstream_id_aliases(alias_id, canonical_id) VALUES (?1, ?2)",
                params![&ws_from, &ws_to],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO hydrated_cache_entries(cache_key, asset_id, rel_path, byte_size, created_at, last_accessed_at)
             VALUES ('ck_v1', 'ast_20', 'hydrated/a.parquet', 10, '2026-02-12T13:20:00Z', '2026-02-12T13:20:00Z')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO cwd_workstream_hints(repo_or_cwd, last_workstream_id, updated_at)
             VALUES ('/demo-lab', 'ws_20', '2026-02-12T13:20:00Z')",
            [],
        )
        .unwrap();
        normalize_machine_local_tables_in_conn(&mut conn).unwrap();
        let resolved_asset: String = conn
            .query_row("SELECT asset_id FROM hydrated_cache_entries WHERE cache_key = 'ck_v1'", [], |r| r.get(0))
            .unwrap();
        let resolved_ws: String = conn
            .query_row("SELECT last_workstream_id FROM cwd_workstream_hints WHERE repo_or_cwd = '/demo-lab'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(resolved_asset, "ast_00");
        assert_eq!(resolved_ws, "ws_00");

        // 2-node alias cycle must fail closed explicitly instead of silently exiting.
        conn.execute("DELETE FROM asset_id_aliases", []).unwrap();
        conn.execute(
            "INSERT INTO asset_id_aliases(alias_id, canonical_id) VALUES ('ast_x', 'ast_y'), ('ast_y', 'ast_x')",
            [],
        )
        .unwrap();
        let err = normalize_machine_local_tables_in_conn(&mut conn).unwrap_err();
        assert!(
            format!("{err:#}").contains("alias cycle detected"),
            "alias cycle must fail closed, got: {err:#}"
        );
    }
}
