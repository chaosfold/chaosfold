//! Single semantic authority for `ScopeMerged` redirects, cycle-safe canonical scope projection,
//! and canonical `Todo` revision calculation (`P1-04`, `B04-1..B04-4`).

use kernel_core::branding::DEFAULT_SCOPE_ID;
use kernel_core::models::compute_revision;
use kernel_core::ops::{OpEnvelope, OpPayload};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use std::collections::{BTreeMap, HashMap};

pub(crate) const SCOPED_CONTROL_PLANE_TABLES: &[&str] = &[
    "workstreams",
    "todos",
    "memories",
    "learnings",
    "timeline_events",
    "assets",
    "recipes",
    "eval_cases",
    "eval_runs",
    "reflection_proposals",
    "transcript_sessions",
    "dream_runs",
    "daily_notes",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScopeRedirectEdge {
    pub from_scope: String,
    pub to_scope: String,
    pub hlc_sort: String,
    pub source_op_id: String,
    pub updated_at: String,
}

pub(crate) fn load_scope_redirects(
    conn: &Connection,
) -> rusqlite::Result<BTreeMap<String, ScopeRedirectEdge>> {
    let mut stmt = conn.prepare(
        "SELECT from_scope, to_scope, hlc_sort, source_op_id, updated_at FROM scope_redirects",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(ScopeRedirectEdge {
            from_scope: r.get(0)?,
            to_scope: r.get(1)?,
            hlc_sort: r.get(2)?,
            source_op_id: r.get(3)?,
            updated_at: r.get(4)?,
        })
    })?;
    let mut out = BTreeMap::new();
    for row in rows {
        let edge = row?;
        out.insert(edge.from_scope.clone(), edge);
    }
    Ok(out)
}

/// Deterministically resolve `raw` to its canonical sink scope across `edges`.
/// If `raw` enters a cycle, breaks ONLY the weakest edge strictly inside the cycle
/// by minimum `(hlc_sort, source_op_id, from_scope)` so every node on or entering the
/// cycle converges to the exact same canonical sink independent of starting node or arrival order.
pub(crate) fn resolve_canonical_scope_in_map(
    raw: &str,
    edges: &BTreeMap<String, ScopeRedirectEdge>,
) -> String {
    let mut cur = raw;
    let mut path: Vec<&str> = Vec::new();
    let mut pos_by_node: HashMap<&str, usize> = HashMap::new();
    loop {
        if let Some(&cycle_start) = pos_by_node.get(cur) {
            let cycle_nodes = &path[cycle_start..];
            let weakest_origin = cycle_nodes
                .iter()
                .filter_map(|&node| edges.get(node))
                .min_by(|a, b| {
                    (&a.hlc_sort, &a.source_op_id, &a.from_scope)
                        .cmp(&(&b.hlc_sort, &b.source_op_id, &b.from_scope))
                })
                .map(|e| e.from_scope.as_str())
                .unwrap_or(cur);
            return weakest_origin.to_string();
        }
        let Some(edge) = edges.get(cur) else {
            return cur.to_string();
        };
        if edge.to_scope.is_empty() || edge.to_scope == cur {
            return cur.to_string();
        }
        pos_by_node.insert(cur, path.len());
        path.push(cur);
        cur = edge.to_scope.as_str();
    }
}

pub(crate) fn build_resolved_scope_map(
    edges: &BTreeMap<String, ScopeRedirectEdge>,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for from in edges.keys() {
        let target = resolve_canonical_scope_in_map(from, edges);
        if target != *from {
            out.insert(from.clone(), target);
        }
    }
    out
}

pub(crate) fn load_resolved_scope_map(conn: &Connection) -> rusqlite::Result<BTreeMap<String, String>> {
    let edges = load_scope_redirects(conn)?;
    if edges.is_empty() {
        return Ok(BTreeMap::new());
    }
    Ok(build_resolved_scope_map(&edges))
}

pub(crate) fn resolve_scope_in_tx(conn: &Connection, raw_scope: &str) -> rusqlite::Result<String> {
    let trimmed = raw_scope.trim();
    let raw = if trimmed.is_empty() {
        DEFAULT_SCOPE_ID
    } else {
        trimmed
    };
    let has_any = conn
        .query_row("SELECT 1 FROM scope_redirects LIMIT 1", [], |_| Ok(()))
        .optional()?
        .is_some();
    if !has_any {
        return Ok(raw.to_string());
    }
    let edges = load_scope_redirects(conn)?;
    Ok(resolve_canonical_scope_in_map(raw, &edges))
}

pub(crate) struct TodoRevisionFields<'a> {
    pub scope_id: &'a str,
    pub workstream_id: Option<&'a str>,
    pub title: &'a str,
    pub description: &'a str,
    pub status: &'a str,
    pub priority: i64,
    pub due_at: Option<&'a str>,
    pub source: &'a str,
    pub blocker_reason: &'a str,
    pub tags_json: &'a str,
    pub attachments_json: &'a str,
}

/// Single semantic authority for Todo revision hashing using canonical `scope_id` and
/// canonical `workstream_id` (shared by `apply_todo_upsert`, `reconcile_all_table_scopes`,
/// `converge_workstream_id`, and `apply_todo_snap`).
pub(crate) fn compute_todo_revision(f: &TodoRevisionFields<'_>) -> String {
    let prio_s = f.priority.to_string();
    compute_revision(&[
        f.scope_id,
        f.workstream_id.unwrap_or(""),
        f.title,
        f.description,
        f.status,
        &prio_s,
        f.due_at.unwrap_or(""),
        f.source,
        f.blocker_reason,
        f.tags_json,
        f.attachments_json,
    ])
}

/// Recompute `todos.revision` for every Todo row matching `where_sql` + `param` using its
/// currently persisted canonical `scope_id` and `workstream_id`.
pub(crate) fn recompute_todo_revisions_for_filter(
    tx: &Transaction<'_>,
    where_sql: &str,
    param: &str,
) -> rusqlite::Result<usize> {
    let sql = format!(
        "SELECT id, scope_id, workstream_id, title, description, status, priority, due_at,
                source, blocker_reason, tags_json, attachments_json, revision
         FROM todos WHERE {}",
        where_sql
    );
    let rows_data: Vec<(String, String)> = {
        let mut stmt = tx.prepare(&sql)?;
        let mapped = stmt.query_map([param], |r| {
            let id: String = r.get(0)?;
            let scope_id: String = r.get(1)?;
            let workstream_id: Option<String> = r.get(2)?;
            let title: String = r.get(3)?;
            let description: String = r.get(4)?;
            let status: String = r.get(5)?;
            let priority: i64 = r.get(6)?;
            let due_at: Option<String> = r.get(7)?;
            let source: String = r.get(8)?;
            let blocker_reason: String = r.get(9)?;
            let tags_json: String = r.get(10)?;
            let attachments_json: String = r.get(11)?;
            let cur_rev: String = r.get(12)?;
            let next_rev = compute_todo_revision(&TodoRevisionFields {
                scope_id: &scope_id,
                workstream_id: workstream_id.as_deref(),
                title: &title,
                description: &description,
                status: &status,
                priority,
                due_at: due_at.as_deref(),
                source: &source,
                blocker_reason: &blocker_reason,
                tags_json: &tags_json,
                attachments_json: &attachments_json,
            });
            Ok((id, cur_rev, next_rev))
        })?;
        mapped
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .filter(|(_, cur, next)| cur != next)
            .map(|(id, _, next)| (id, next))
            .collect()
    };
    let mut updated = 0usize;
    for (id, next_rev) in rows_data {
        updated += tx.execute(
            "UPDATE todos SET revision = ?2 WHERE id = ?1",
            params![id, next_rev],
        )?;
    }
    Ok(updated)
}

/// Re-project `scope_id = resolve(raw_scope_id, scope_redirects)` across all 13 Control Plane
/// scoped tables in a single batched pass (updating only affected `raw_scope_id` rows) and
/// recomputing canonical `todos.revision` for any Todo whose scope changed.
pub(crate) fn reconcile_all_table_scopes(tx: &Transaction<'_>) -> rusqlite::Result<usize> {
    let edges = load_scope_redirects(tx)?;
    if edges.is_empty() {
        return Ok(0);
    }
    let resolved = build_resolved_scope_map(&edges);
    let mut total = 0usize;
    for from_scope in edges.keys() {
        let target = resolved
            .get(from_scope)
            .map(String::as_str)
            .unwrap_or(from_scope.as_str());
        for &tbl in SCOPED_CONTROL_PLANE_TABLES {
            let sql = format!(
                "UPDATE {} SET scope_id = ?2 WHERE raw_scope_id = ?1 AND scope_id != ?2",
                tbl
            );
            let changed = tx.execute(&sql, params![from_scope, target])?;
            total += changed;
            if tbl == "todos" && changed > 0 {
                let _ = recompute_todo_revisions_for_filter(tx, "raw_scope_id = ?1", from_scope)?;
            } else if tbl == "workstreams" && changed > 0 {
                let _ = super::recompute_workstream_revisions_for_filter(
                    tx,
                    "raw_scope_id = ?1",
                    from_scope,
                )?;
            } else if tbl == "assets" && changed > 0 {
                let _ = super::recompute_asset_revisions_for_filter(
                    tx,
                    "raw_scope_id = ?1",
                    from_scope,
                )?;
            } else if tbl == "recipes" && changed > 0 {
                let _ = super::recompute_recipe_revisions_for_filter(
                    tx,
                    "raw_scope_id = ?1",
                    from_scope,
                )?;
            } else if tbl == "memories" && changed > 0 {
                let _ = super::recompute_memory_revisions_for_filter(
                    tx,
                    "raw_scope_id = ?1",
                    from_scope,
                )?;
            } else if tbl == "daily_notes" && changed > 0 {
                let _ = super::recompute_daily_note_revisions_for_filter(
                    tx,
                    "raw_scope_id = ?1",
                    from_scope,
                )?;
            }
        }
        if target != from_scope.as_str() {
            let _ = tx.execute(
                "UPDATE sessions SET scope_id = ?2 WHERE scope_id = ?1",
                params![from_scope, target],
            )?;
        }
    }
    Ok(total)
}

pub(crate) fn apply_scope_merged(
    tx: &Transaction<'_>,
    env: &OpEnvelope,
    hlc_sort: &str,
) -> rusqlite::Result<bool> {
    let OpPayload::ScopeMerged {
        from_scope,
        to_scope,
        timestamp,
    } = &env.payload
    else {
        unreachable!()
    };
    let from = from_scope.trim();
    let to = to_scope.trim();
    if from.is_empty() || to.is_empty() || from == to {
        return Ok(false);
    }
    let changed = tx.execute(
        "INSERT INTO scope_redirects(from_scope, to_scope, hlc_sort, source_op_id, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(from_scope) DO UPDATE SET
            to_scope = excluded.to_scope,
            hlc_sort = excluded.hlc_sort,
            source_op_id = excluded.source_op_id,
            updated_at = excluded.updated_at
         WHERE (scope_redirects.hlc_sort, scope_redirects.source_op_id)
            <= (excluded.hlc_sort, excluded.source_op_id)",
        params![from, to, hlc_sort, env.op_id, timestamp],
    )?;
    if changed > 0 {
        reconcile_all_table_scopes(tx)?;
        return Ok(true);
    }
    Ok(false)
}
