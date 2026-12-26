use super::{
    attach_tombstone_natural_key, compute_todo_revision, load_tombstone,
    load_tombstones_by_natural_key, map_string_col0, migrate_tombstone_alias,
    recompute_todo_revisions_for_filter, resolve_scope_in_tx, sweep_deleted_workstream_rows,
    upsert_tombstone, DirtyFts, TodoRevisionFields, TombstoneUpsert, KIND_TODO, KIND_WORKSTREAM,
};
use anyhow::Result;
use kernel_core::models::compute_revision;
use kernel_core::ops::{OpEnvelope, OpPayload};
use rusqlite::{params, OptionalExtension, Transaction};

pub(crate) fn resolve_workstream_canonical_id(
    tx: &Transaction<'_>,
    raw_id: &str,
) -> rusqlite::Result<String> {
    Ok(tx
        .query_row(
            "SELECT canonical_id FROM workstream_id_aliases WHERE alias_id = ?1",
            [raw_id],
            map_string_col0,
        )
        .optional()?
        .unwrap_or_else(|| raw_id.to_string()))
}

pub(crate) fn resolve_opt_workstream_id(
    tx: &Transaction<'_>,
    raw: Option<&str>,
) -> rusqlite::Result<Option<String>> {
    raw.map(|id| resolve_workstream_canonical_id(tx, id))
        .transpose()
}

struct RefRowFields {
    id: String,
    description: String,
    kind: String,
    content_md: String,
    metadata_json: String,
    hlc_sort: String,
    winner_op_id: String,
    created_at: String,
    updated_at: String,
}

pub(crate) struct WorkstreamRefLwwFields<'a> {
    pub id: &'a str,
    pub description: &'a str,
    pub kind: &'a str,
    pub content_md: &'a str,
    pub metadata_json: &'a str,
    pub hlc_sort: &'a str,
    pub winner_op_id: &'a str,
    pub updated_at: &'a str,
}

fn workstream_ref_content_digest(f: &WorkstreamRefLwwFields<'_>) -> String {
    compute_revision(&[f.description, f.kind, f.content_md, f.metadata_json])
}

/// Single semantic authority for WorkstreamRef LWW ordering (`P1-01`, `P1-02`):
/// strictly ordered by `(hlc_sort, winner_op_id, updated_at, id, content_digest)`.
/// The winning operation determines BOTH content and canonical `id`, preventing
/// deleted-lifecycle refs (`hlc <= tombstone`) from leaking their `id` into recreated refs.
pub(crate) fn workstream_ref_lww_cmp(
    a: &WorkstreamRefLwwFields<'_>,
    b: &WorkstreamRefLwwFields<'_>,
) -> std::cmp::Ordering {
    let a_digest = workstream_ref_content_digest(a);
    let b_digest = workstream_ref_content_digest(b);
    (a.hlc_sort, a.winner_op_id, a.updated_at, a.id, a_digest.as_str()).cmp(&(
        b.hlc_sort,
        b.winner_op_id,
        b.updated_at,
        b.id,
        b_digest.as_str(),
    ))
}

fn ref_row_lww_fields(r: &RefRowFields) -> WorkstreamRefLwwFields<'_> {
    WorkstreamRefLwwFields {
        id: &r.id,
        description: &r.description,
        kind: &r.kind,
        content_md: &r.content_md,
        metadata_json: &r.metadata_json,
        hlc_sort: &r.hlc_sort,
        winner_op_id: &r.winner_op_id,
        updated_at: &r.updated_at,
    }
}

fn load_ref_row(
    tx: &Transaction<'_>,
    ws_id: &str,
    name: &str,
) -> rusqlite::Result<Option<RefRowFields>> {
    tx.query_row(
        "SELECT id, description, kind, content_md, metadata_json, hlc_sort, winner_op_id, created_at, updated_at
         FROM workstream_refs WHERE workstream_id = ?1 AND name = ?2",
        params![ws_id, name],
        |r| {
            Ok(RefRowFields {
                id: r.get(0)?,
                description: r.get(1)?,
                kind: r.get(2)?,
                content_md: r.get(3)?,
                metadata_json: r.get(4)?,
                hlc_sort: r.get(5)?,
                winner_op_id: r.get(6)?,
                created_at: r.get(7)?,
                updated_at: r.get(8)?,
            })
        },
    )
    .optional()
}

fn merge_colliding_ref(
    tx: &Transaction<'_>,
    losing_ref: &RefRowFields,
    canon_ref: &RefRowFields,
) -> rusqlite::Result<()> {
    let min_created = if losing_ref.created_at < canon_ref.created_at {
        losing_ref.created_at.as_str()
    } else {
        canon_ref.created_at.as_str()
    };
    tx.execute("DELETE FROM workstream_refs WHERE id = ?1", [&losing_ref.id])?;
    tx.execute("DELETE FROM workstream_refs_fts WHERE ref_id = ?1", [&losing_ref.id])?;
    let losing_wins = workstream_ref_lww_cmp(
        &ref_row_lww_fields(losing_ref),
        &ref_row_lww_fields(canon_ref),
    )
    .is_gt();
    if losing_wins {
        if losing_ref.id != canon_ref.id {
            tx.execute("DELETE FROM workstream_refs_fts WHERE ref_id = ?1", [&canon_ref.id])?;
        }
        tx.execute(
            "UPDATE workstream_refs
             SET id = ?2, description = ?3, kind = ?4, content_md = ?5,
                 metadata_json = ?6, hlc_sort = ?7, winner_op_id = ?8, created_at = ?9, updated_at = ?10
             WHERE id = ?1",
            params![
                canon_ref.id, losing_ref.id, losing_ref.description, losing_ref.kind,
                losing_ref.content_md, losing_ref.metadata_json, losing_ref.hlc_sort,
                losing_ref.winner_op_id, min_created, losing_ref.updated_at,
            ],
        )?;
    } else if min_created != canon_ref.created_at {
        tx.execute(
            "UPDATE workstream_refs SET created_at = ?2 WHERE id = ?1",
            params![canon_ref.id, min_created],
        )?;
    }
    Ok(())
}

fn migrate_workstream_refs(
    tx: &Transaction<'_>,
    losing: &str,
    canonical: &str,
) -> rusqlite::Result<Vec<(String, String)>> {
    let names: Vec<String> = {
        let mut stmt = tx.prepare("SELECT name FROM workstream_refs WHERE workstream_id = ?1")?;
        let rows = stmt.query_map([losing], map_string_col0)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for name in &names {
        if let (Some(losing_ref), Some(canon_ref)) = (
            load_ref_row(tx, losing, name)?,
            load_ref_row(tx, canonical, name)?,
        ) {
            merge_colliding_ref(tx, &losing_ref, &canon_ref)?;
        }
    }
    tx.execute(
        "UPDATE workstream_refs SET workstream_id = ?2 WHERE workstream_id = ?1",
        params![losing, canonical],
    )?;
    tx.execute("DELETE FROM workstream_refs_fts WHERE workstream_id = ?1", [losing])?;
    Ok(names.into_iter().map(|n| (canonical.to_string(), n)).collect())
}

fn copy_workstream_row_to_canonical(
    tx: &Transaction<'_>,
    losing: &str,
    canonical: &str,
) -> rusqlite::Result<()> {
    let Some(orig_slug) = tx
        .query_row(
            "SELECT slug FROM workstreams WHERE id = ?1",
            [losing],
            map_string_col0,
        )
        .optional()?
    else {
        return Ok(());
    };
    let tmp_slug = format!("__migrating__{}", losing);
    tx.execute(
        "UPDATE workstreams SET slug = ?2 WHERE id = ?1",
        params![losing, tmp_slug],
    )?;
    tx.execute(
        "INSERT INTO workstreams(
            id, scope_id, raw_scope_id, slug, title, status, goal, current_state, cautions_json,
            decisions_json, blockers_json, open_questions_json, next_steps_json,
            touched_files_json, provenance_json, repo_refs_json, canvas_layout_json,
            revision, hlc_sort, winner_op_id, created_at, updated_at, deleted
         )
         SELECT ?2, scope_id, raw_scope_id, ?3, title, status, goal, current_state, cautions_json,
                decisions_json, blockers_json, open_questions_json, next_steps_json,
                touched_files_json, provenance_json, repo_refs_json, canvas_layout_json,
                revision, hlc_sort, winner_op_id, created_at, updated_at, deleted
         FROM workstreams WHERE id = ?1",
        params![losing, canonical, orig_slug],
    )?;
    Ok(())
}

/// Converge two distinct workstream IDs colliding on the same natural `slug` onto the
/// deterministic lexicographically smallest canonical ID, recording the alias and migrating
/// refs, todos, timeline events, learnings, transcripts, and active session bindings.
pub(crate) fn converge_workstream_id(
    tx: &Transaction<'_>,
    existing_id: &str,
    incoming_id: &str,
) -> rusqlite::Result<(String, Vec<(String, String)>)> {
    if existing_id == incoming_id {
        return Ok((existing_id.to_string(), Vec::new()));
    }
    let (canonical, losing) = if incoming_id < existing_id {
        (incoming_id.to_string(), existing_id.to_string())
    } else {
        (existing_id.to_string(), incoming_id.to_string())
    };
    let losing_has_live = tx
        .query_row("SELECT 1 FROM workstreams WHERE id = ?1", [&losing], |_| Ok(true))
        .optional()?
        .unwrap_or(false);
    let canon_has_live = tx
        .query_row("SELECT 1 FROM workstreams WHERE id = ?1", [&canonical], |_| Ok(true))
        .optional()?
        .unwrap_or(false);
    if losing_has_live && !canon_has_live {
        copy_workstream_row_to_canonical(tx, &losing, &canonical)?;
    }
    let moved_refs = migrate_workstream_refs(tx, &losing, &canonical)?;
    if losing_has_live && !canon_has_live {
        tx.execute("DELETE FROM workstreams WHERE id = ?1", [&losing])?;
        tx.execute("DELETE FROM workstreams_fts WHERE workstream_id = ?1", [&losing])?;
    }
    tx.execute(
        "INSERT OR REPLACE INTO workstream_id_aliases(alias_id, canonical_id) VALUES (?1, ?2)",
        params![&losing, &canonical],
    )?;
    tx.execute(
        "UPDATE workstream_id_aliases SET canonical_id = ?2 WHERE canonical_id = ?1",
        params![&losing, &canonical],
    )?;
    migrate_tombstone_alias(tx, KIND_WORKSTREAM, &losing, &canonical)?;
    for sql in [
        "UPDATE todos SET workstream_id = ?2 WHERE workstream_id = ?1",
        "UPDATE timeline_events SET workstream_id = ?2 WHERE workstream_id = ?1",
        "UPDATE learnings SET source_workstream_id = ?2 WHERE source_workstream_id = ?1",
        "UPDATE transcript_sessions SET workstream_id = ?2 WHERE workstream_id = ?1",
        "UPDATE transcript_turns SET workstream_id = ?2 WHERE workstream_id = ?1",
        "UPDATE sessions SET bound_workstream_id = ?2 WHERE bound_workstream_id = ?1",
        "UPDATE cwd_workstream_hints SET last_workstream_id = ?2 WHERE last_workstream_id = ?1",
    ] {
        let changed = tx.execute(sql, params![&losing, &canonical])?;
        if changed > 0 && sql.starts_with("UPDATE todos ") {
            let _ = recompute_todo_revisions_for_filter(tx, "workstream_id = ?1", &canonical)?;
        }
    }
    super::reconcile_transcript_workstream_aliases(tx)?;
    Ok((canonical, moved_refs))
}

pub(crate) struct WorkstreamLwwOrder {
    pub id: String,
    pub hlc_sort: String,
    pub winner_op_id: String,
    pub raw_scope_id: String,
    pub updated_at: String,
    pub created_at: String,
    pub raw_content_rev: String,
}

pub(crate) struct WorkstreamLwwRef<'a> {
    pub hlc_sort: &'a str,
    pub winner_op_id: &'a str,
    pub raw_scope_id: &'a str,
    pub updated_at: &'a str,
    pub raw_content_rev: &'a str,
}

impl WorkstreamLwwOrder {
    pub(crate) fn as_ref(&self) -> WorkstreamLwwRef<'_> {
        WorkstreamLwwRef {
            hlc_sort: &self.hlc_sort,
            winner_op_id: &self.winner_op_id,
            raw_scope_id: &self.raw_scope_id,
            updated_at: &self.updated_at,
            raw_content_rev: &self.raw_content_rev,
        }
    }
}

/// Single semantic authority for Workstream LWW ordering (`P1-02`):
/// strictly ordered by `(hlc_sort, winner_op_id)` matching cold OpLog replay order,
/// with ScopeMerged-invariant `(raw_scope_id, updated_at, raw_content_rev)` fallback
/// so legacy snapshots with empty `winner_op_id` still converge commutatively.
pub(crate) fn workstream_lww_cmp(
    a: &WorkstreamLwwRef<'_>,
    b: &WorkstreamLwwRef<'_>,
) -> std::cmp::Ordering {
    (
        a.hlc_sort,
        a.winner_op_id,
        a.raw_scope_id,
        a.updated_at,
        a.raw_content_rev,
    )
        .cmp(&(
            b.hlc_sort,
            b.winner_op_id,
            b.raw_scope_id,
            b.updated_at,
            b.raw_content_rev,
        ))
}

pub(crate) fn load_workstream_lww_order(
    tx: &Transaction<'_>,
    id: &str,
    slug_opt: Option<&str>,
) -> rusqlite::Result<Option<WorkstreamLwwOrder>> {
    let mapper = |r: &rusqlite::Row<'_>| {
        let raw_scope_id: String = r.get(3)?;
        let slug: String = r.get(5)?;
        let title: String = r.get(6)?;
        let status: String = r.get(7)?;
        let goal: String = r.get(8)?;
        let current_state: String = r.get(9)?;
        let cautions_json: String = r.get(10)?;
        let decisions_json: String = r.get(11)?;
        let blockers_json: String = r.get(12)?;
        let open_questions_json: String = r.get(13)?;
        let next_steps_json: String = r.get(14)?;
        let touched_files_json: String = r.get(15)?;
        let repo_refs_json: String = r.get(16)?;
        let canvas_layout_json: String = r.get(17)?;
        let prov_json: String = r.get(18)?;
        let prov: serde_json::Value = serde_json::from_str(&prov_json).unwrap_or_default();
        let raw_content_rev = compute_workstream_rev(&WorkstreamRevisionFields {
            scope_id: &raw_scope_id,
            slug: &slug,
            title: &title,
            status: &status,
            goal: &goal,
            current_state: &current_state,
            cautions_json: &cautions_json,
            decisions_json: &decisions_json,
            blockers_json: &blockers_json,
            open_questions_json: &open_questions_json,
            next_steps_json: &next_steps_json,
            touched_files_json: &touched_files_json,
            repo_refs_json: &repo_refs_json,
            canvas_layout_json: &canvas_layout_json,
            provenance: &prov,
        });
        Ok(WorkstreamLwwOrder {
            id: r.get(0)?,
            hlc_sort: r.get(1)?,
            winner_op_id: r.get(2)?,
            raw_scope_id,
            updated_at: r.get(4)?,
            created_at: r.get(19)?,
            raw_content_rev,
        })
    };
    let select_cols = "SELECT id, hlc_sort, winner_op_id, raw_scope_id, updated_at,
                slug, title, status, goal, current_state, cautions_json, decisions_json,
                blockers_json, open_questions_json, next_steps_json, touched_files_json,
                repo_refs_json, canvas_layout_json, provenance_json, created_at
         FROM workstreams";
    if let Some(slug) = slug_opt {
        tx.query_row(
            &format!("{select_cols} WHERE id = ?1 OR slug = ?2 LIMIT 1"),
            params![id, slug],
            mapper,
        )
        .optional()
    } else {
        tx.query_row(&format!("{select_cols} WHERE id = ?1"), [id], mapper)
            .optional()
    }
}

pub(crate) struct WorkstreamRevisionFields<'a> {
    pub scope_id: &'a str,
    pub slug: &'a str,
    pub title: &'a str,
    pub status: &'a str,
    pub goal: &'a str,
    pub current_state: &'a str,
    pub cautions_json: &'a str,
    pub decisions_json: &'a str,
    pub blockers_json: &'a str,
    pub open_questions_json: &'a str,
    pub next_steps_json: &'a str,
    pub touched_files_json: &'a str,
    pub repo_refs_json: &'a str,
    pub canvas_layout_json: &'a str,
    pub provenance: &'a serde_json::Value,
}

/// Single semantic authority for Workstream revision hashing (including canonical `scope_id`)
/// shared by `apply_workstream_upsert`, `reconcile_all_table_scopes`, and `apply_workstream_snap`.
pub(crate) fn compute_workstream_rev(f: &WorkstreamRevisionFields<'_>) -> String {
    let dag_parent = kernel_core::models::extract_ws_parent_id(f.provenance);
    let dag_todo = kernel_core::models::extract_ws_parent_todo_id(f.provenance);
    let dag_deps = kernel_core::models::extract_ws_depends_on(f.provenance);
    let ws_pinned = kernel_core::models::extract_ws_pinned(f.provenance);
    let ws_stage = kernel_core::models::extract_ws_stage(f.provenance);
    let linked_assets = kernel_core::models::extract_ws_linked_asset_uris(f.provenance);
    let dag_sig = if dag_parent.is_some() || dag_todo.is_some() || !dag_deps.is_empty() {
        serde_json::json!([dag_parent, dag_todo, dag_deps]).to_string()
    } else {
        String::new()
    };
    let linked_sig = if !linked_assets.is_empty() {
        serde_json::json!(linked_assets).to_string()
    } else {
        String::new()
    };
    let stage_sig = ws_stage.map(|s| format!("stage:{s}")).unwrap_or_default();
    let mut rev_parts = vec![
        f.scope_id,
        f.slug,
        f.title,
        f.status,
        f.goal,
        f.current_state,
        f.cautions_json,
        f.decisions_json,
        f.blockers_json,
        f.open_questions_json,
        f.next_steps_json,
        f.touched_files_json,
        f.repo_refs_json,
        f.canvas_layout_json,
    ];
    if !dag_sig.is_empty() {
        rev_parts.push(&dag_sig);
    }
    if ws_pinned {
        rev_parts.push("pinned");
    }
    if !linked_sig.is_empty() {
        rev_parts.push(&linked_sig);
    }
    if !stage_sig.is_empty() {
        rev_parts.push(&stage_sig);
    }
    compute_revision(&rev_parts)
}

pub(crate) fn recompute_workstream_revisions_for_filter(
    tx: &Transaction<'_>,
    where_sql: &str,
    param: &str,
) -> rusqlite::Result<usize> {
    let sql = format!(
        "SELECT id, scope_id, slug, title, status, goal, current_state, cautions_json,
                decisions_json, blockers_json, open_questions_json, next_steps_json,
                touched_files_json, repo_refs_json, canvas_layout_json, provenance_json, revision
         FROM workstreams WHERE {}",
        where_sql
    );
    let rows_data: Vec<(String, String)> = {
        let mut stmt = tx.prepare(&sql)?;
        let mapped = stmt.query_map([param], |r| {
            let id: String = r.get(0)?;
            let scope_id: String = r.get(1)?;
            let slug: String = r.get(2)?;
            let title: String = r.get(3)?;
            let status: String = r.get(4)?;
            let goal: String = r.get(5)?;
            let current_state: String = r.get(6)?;
            let cautions_json: String = r.get(7)?;
            let decisions_json: String = r.get(8)?;
            let blockers_json: String = r.get(9)?;
            let open_questions_json: String = r.get(10)?;
            let next_steps_json: String = r.get(11)?;
            let touched_files_json: String = r.get(12)?;
            let repo_refs_json: String = r.get(13)?;
            let canvas_layout_json: String = r.get(14)?;
            let prov_json: String = r.get(15)?;
            let cur_rev: String = r.get(16)?;
            let provenance: serde_json::Value =
                serde_json::from_str(&prov_json).unwrap_or_else(|_| serde_json::json!({}));
            let next_rev = compute_workstream_rev(&WorkstreamRevisionFields {
                scope_id: &scope_id,
                slug: &slug,
                title: &title,
                status: &status,
                goal: &goal,
                current_state: &current_state,
                cautions_json: &cautions_json,
                decisions_json: &decisions_json,
                blockers_json: &blockers_json,
                open_questions_json: &open_questions_json,
                next_steps_json: &next_steps_json,
                touched_files_json: &touched_files_json,
                repo_refs_json: &repo_refs_json,
                canvas_layout_json: &canvas_layout_json,
                provenance: &provenance,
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
            "UPDATE workstreams SET revision = ?2 WHERE id = ?1",
            params![id, next_rev],
        )?;
    }
    Ok(updated)
}

struct WorkstreamJsonFields {
    cautions: String,
    decisions: String,
    blockers: String,
    open_questions: String,
    next_steps: String,
    touched_files: String,
    provenance: String,
    repo_refs: String,
    canvas_layout: String,
}

fn serialize_workstream_fields(payload: &OpPayload) -> Result<WorkstreamJsonFields> {
    let OpPayload::WorkstreamUpsert {
        cautions, decisions, blockers, open_questions, next_steps, touched_files,
        provenance, repo_refs, canvas_layout, ..
    } = payload
    else {
        unreachable!()
    };
    Ok(WorkstreamJsonFields {
        cautions: serde_json::to_string(&kernel_core::models::normalize_workstream_cautions(
            cautions.clone(),
        ))?,
        decisions: serde_json::to_string(decisions)?,
        blockers: serde_json::to_string(blockers)?,
        open_questions: serde_json::to_string(open_questions)?,
        next_steps: serde_json::to_string(next_steps)?,
        touched_files: serde_json::to_string(touched_files)?,
        provenance: serde_json::to_string(provenance)?,
        repo_refs: serde_json::to_string(repo_refs)?,
        canvas_layout: serde_json::to_string(canvas_layout)?,
    })
}

fn resolve_workstream_upsert_target(
    tx: &Transaction<'_>,
    id: &str,
    slug: &str,
    hlc_sort: &str,
    dirty: &mut DirtyFts,
) -> rusqlite::Result<Option<(String, Option<String>)>> {
    let incoming_id = resolve_workstream_canonical_id(tx, id)?;
    attach_tombstone_natural_key(tx, KIND_WORKSTREAM, &incoming_id, slug)?;
    let mut class_ids: Vec<String> = vec![incoming_id.clone()];
    if let Some(live_id) = tx
        .query_row(
            "SELECT id FROM workstreams WHERE id = ?1 OR slug = ?2 LIMIT 1",
            params![&incoming_id, slug],
            map_string_col0,
        )
        .optional()?
    {
        class_ids.push(live_id);
    }
    for t in load_tombstones_by_natural_key(tx, KIND_WORKSTREAM, slug)? {
        class_ids.push(t.entity_id);
    }
    class_ids.sort();
    class_ids.dedup();
    let canonical_ws_id = class_ids[0].clone();
    for other_id in &class_ids[1..] {
        let (_, moved_refs) = converge_workstream_id(tx, &canonical_ws_id, other_id)?;
        dirty.workstream_refs.extend(moved_refs);
    }
    attach_tombstone_natural_key(tx, KIND_WORKSTREAM, &canonical_ws_id, slug)?;
    let ws_tomb = load_tombstone(tx, KIND_WORKSTREAM, &canonical_ws_id)?;
    if let Some(ref t) = ws_tomb {
        let _ = sweep_deleted_workstream_rows(tx, &canonical_ws_id, &t.hlc_sort, &t.updated_at)?;
        if hlc_sort <= t.hlc_sort.as_str() {
            return Ok(None);
        }
    }
    let tomb_created = ws_tomb.map(|t| t.updated_at).filter(|s| !s.is_empty());
    Ok(Some((canonical_ws_id, tomb_created)))
}

fn should_apply_workstream_upsert(
    tx: &Transaction<'_>,
    canonical_ws_id: &str,
    inc_ref: &WorkstreamLwwRef<'_>,
) -> rusqlite::Result<bool> {
    let existing = load_workstream_lww_order(tx, canonical_ws_id, None)?;
    Ok(existing
        .as_ref()
        .is_none_or(|cur| workstream_lww_cmp(inc_ref, &cur.as_ref()).is_ge()))
}

fn apply_workstream_upsert(
    tx: &Transaction<'_>,
    env: &OpEnvelope,
    hlc_sort: &str,
    dirty: &mut DirtyFts,
) -> Result<()> {
    let OpPayload::WorkstreamUpsert {
        id, slug, title, status, goal, current_state, provenance, timestamp, ..
    } = &env.payload
    else {
        unreachable!()
    };
    let Some((canonical_ws_id, tomb_created)) =
        resolve_workstream_upsert_target(tx, id, slug, hlc_sort, dirty)?
    else {
        return Ok(());
    };
    let jf = serialize_workstream_fields(&env.payload)?;
    let canon_scope = resolve_scope_in_tx(tx, &env.scope_id)?;
    let rev_fields = WorkstreamRevisionFields {
        scope_id: &canon_scope, slug, title, status, goal, current_state,
        cautions_json: &jf.cautions, decisions_json: &jf.decisions, blockers_json: &jf.blockers,
        open_questions_json: &jf.open_questions, next_steps_json: &jf.next_steps,
        touched_files_json: &jf.touched_files, repo_refs_json: &jf.repo_refs,
        canvas_layout_json: &jf.canvas_layout, provenance,
    };
    let rev = compute_workstream_rev(&rev_fields);
    let raw_content_rev = if canon_scope == env.scope_id {
        rev.clone()
    } else {
        compute_workstream_rev(&WorkstreamRevisionFields { scope_id: &env.scope_id, ..rev_fields })
    };
    let inc_ref = WorkstreamLwwRef {
        hlc_sort,
        winner_op_id: &env.op_id,
        raw_scope_id: &env.scope_id,
        updated_at: timestamp,
        raw_content_rev: &raw_content_rev,
    };
    let eff_created = tomb_created.as_deref().unwrap_or(timestamp.as_str());
    if should_apply_workstream_upsert(tx, &canonical_ws_id, &inc_ref)? {
        tx.execute(
            "INSERT INTO workstreams(id, scope_id, raw_scope_id, slug, title, status, goal, current_state,
                cautions_json, decisions_json, blockers_json, open_questions_json, next_steps_json,
                touched_files_json, provenance_json, repo_refs_json, canvas_layout_json,
                revision, hlc_sort, winner_op_id, created_at, updated_at, deleted)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, 0)
             ON CONFLICT(id) DO UPDATE SET
                scope_id = excluded.scope_id, raw_scope_id = excluded.raw_scope_id,
                slug = excluded.slug, title = excluded.title,
                status = excluded.status, goal = excluded.goal, current_state = excluded.current_state,
                cautions_json = excluded.cautions_json, decisions_json = excluded.decisions_json,
                blockers_json = excluded.blockers_json, open_questions_json = excluded.open_questions_json,
                next_steps_json = excluded.next_steps_json, touched_files_json = excluded.touched_files_json,
                provenance_json = excluded.provenance_json, repo_refs_json = excluded.repo_refs_json,
                canvas_layout_json = excluded.canvas_layout_json, revision = excluded.revision,
                hlc_sort = excluded.hlc_sort, winner_op_id = excluded.winner_op_id,
                updated_at = excluded.updated_at, deleted = 0",
            params![
                canonical_ws_id, canon_scope, env.scope_id, slug, title, status, goal, current_state, jf.cautions,
                jf.decisions, jf.blockers, jf.open_questions, jf.next_steps, jf.touched_files,
                jf.provenance, jf.repo_refs, jf.canvas_layout, rev, hlc_sort, env.op_id, eff_created, timestamp,
            ],
        )?;
    }
    if let Some(ref tc) = tomb_created {
        tx.execute("UPDATE workstreams SET created_at = ?2 WHERE id = ?1", params![&canonical_ws_id, tc])?;
    } else {
        tx.execute("UPDATE workstreams SET created_at = ?2 WHERE id = ?1 AND ?2 < created_at", params![&canonical_ws_id, timestamp])?;
    }
    dirty.workstreams.insert(canonical_ws_id);
    Ok(())
}

fn apply_workstream_add_ref(
    tx: &Transaction<'_>,
    env: &OpEnvelope,
    hlc_sort: &str,
    dirty: &mut DirtyFts,
) -> Result<()> {
    let OpPayload::WorkstreamAddRef {
        ref_id, workstream_id, name, description, kind, content_md, metadata, timestamp,
    } = &env.payload
    else {
        unreachable!()
    };
    let canonical_ws_id = resolve_workstream_canonical_id(tx, workstream_id)?;
    let ws_tomb = load_tombstone(tx, KIND_WORKSTREAM, &canonical_ws_id)?;
    if ws_tomb.as_ref().is_some_and(|t| hlc_sort <= t.hlc_sort.as_str()) {
        return Ok(());
    }
    let tomb_created = ws_tomb
        .as_ref()
        .map(|t| t.updated_at.as_str())
        .filter(|s| !s.is_empty());
    let meta_json = serde_json::to_string(metadata)?;
    match load_ref_row(tx, &canonical_ws_id, name)? {
        None => {
            let eff_created = tomb_created.unwrap_or(timestamp.as_str());
            tx.execute(
                "INSERT INTO workstream_refs(id, workstream_id, name, description, kind, content_md, metadata_json, hlc_sort, winner_op_id, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![ref_id, canonical_ws_id, name, description, kind, content_md, meta_json, hlc_sort, env.op_id, eff_created, timestamp],
            )?;
        }
        Some(cur) => {
            let min_created = tomb_created.unwrap_or_else(|| {
                if timestamp.as_str() < cur.created_at.as_str() {
                    timestamp.as_str()
                } else {
                    cur.created_at.as_str()
                }
            });
            let incoming = WorkstreamRefLwwFields {
                id: ref_id,
                description,
                kind,
                content_md,
                metadata_json: &meta_json,
                hlc_sort,
                winner_op_id: &env.op_id,
                updated_at: timestamp,
            };
            if workstream_ref_lww_cmp(&incoming, &ref_row_lww_fields(&cur)).is_ge() {
                if ref_id.as_str() != cur.id.as_str() {
                    tx.execute("DELETE FROM workstream_refs_fts WHERE ref_id = ?1", [&cur.id])?;
                }
                tx.execute(
                    "UPDATE workstream_refs
                     SET id = ?2, description = ?3, kind = ?4, content_md = ?5,
                         metadata_json = ?6, hlc_sort = ?7, winner_op_id = ?8, created_at = ?9, updated_at = ?10
                     WHERE id = ?1",
                    params![cur.id, ref_id, description, kind, content_md, meta_json, hlc_sort, env.op_id, min_created, timestamp],
                )?;
            } else if min_created != cur.created_at.as_str() {
                tx.execute(
                    "UPDATE workstream_refs SET created_at = ?2 WHERE id = ?1",
                    params![cur.id, min_created],
                )?;
            }
        }
    }
    dirty.workstream_refs.insert((canonical_ws_id, name.clone()));
    Ok(())
}

fn apply_todo_upsert(tx: &Transaction<'_>, env: &OpEnvelope, hlc_sort: &str) -> Result<()> {
    let OpPayload::TodoUpsert {
        id, workstream_id, title, description, status, priority, due_at, source,
        blocker_reason, tags, attachments, timestamp,
    } = &env.payload
    else {
        unreachable!()
    };
    let todo_tomb = load_tombstone(tx, KIND_TODO, id)?;
    if todo_tomb.as_ref().is_some_and(|t| hlc_sort <= t.hlc_sort.as_str()) {
        return Ok(());
    }
    let eff_created = todo_tomb
        .as_ref()
        .map(|t| t.updated_at.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(timestamp.as_str());
    let canon_ws_id = resolve_opt_workstream_id(tx, workstream_id.as_deref())?;
    let canon_scope = resolve_scope_in_tx(tx, &env.scope_id)?;
    let tags_json = serde_json::to_string(tags)?;
    let mut clean_attachments = attachments.clone();
    for att in &mut clean_attachments {
        att.local_path.clear();
    }
    let attachments_json = serde_json::to_string(&clean_attachments)?;
    let rev = compute_todo_revision(&TodoRevisionFields {
        scope_id: &canon_scope,
        workstream_id: canon_ws_id.as_deref(),
        title,
        description,
        status,
        priority: i64::from(*priority),
        due_at: due_at.as_deref(),
        source,
        blocker_reason,
        tags_json: &tags_json,
        attachments_json: &attachments_json,
    });
    tx.execute(
        "INSERT INTO todos(id, scope_id, raw_scope_id, workstream_id, title, description, status, priority,
            due_at, source, blocker_reason, tags_json, attachments_json, revision, hlc_sort, winner_op_id,
            created_at, updated_at, deleted)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, 0)
         ON CONFLICT(id) DO UPDATE SET
            scope_id = excluded.scope_id, raw_scope_id = excluded.raw_scope_id,
            workstream_id = excluded.workstream_id, title = excluded.title,
            description = excluded.description, status = excluded.status, priority = excluded.priority,
            due_at = excluded.due_at, source = excluded.source, blocker_reason = excluded.blocker_reason,
            tags_json = excluded.tags_json, attachments_json = excluded.attachments_json,
            revision = excluded.revision, hlc_sort = excluded.hlc_sort, winner_op_id = excluded.winner_op_id,
            updated_at = excluded.updated_at, deleted = 0
         WHERE (todos.hlc_sort, todos.winner_op_id) <= (excluded.hlc_sort, excluded.winner_op_id)",
        params![
            id, canon_scope, env.scope_id, canon_ws_id, title, description, status, priority, due_at, source,
            blocker_reason, tags_json, attachments_json, rev, hlc_sort, env.op_id, eff_created, timestamp,
        ],
    )?;
    if let Some(t) = todo_tomb.as_ref().filter(|t| !t.updated_at.is_empty()) {
        tx.execute(
            "UPDATE todos SET created_at = ?2 WHERE id = ?1",
            params![id, &t.updated_at],
        )?;
    } else {
        tx.execute(
            "UPDATE todos SET created_at = ?2 WHERE id = ?1 AND ?2 < created_at",
            params![id, timestamp],
        )?;
    }
    Ok(())
}

pub(super) fn apply_workstream_or_todo_op(
    tx: &Transaction<'_>,
    env: &OpEnvelope,
    hlc_sort: &str,
    dirty: &mut DirtyFts,
) -> Result<()> {
    match &env.payload {
        OpPayload::WorkstreamUpsert { .. } => apply_workstream_upsert(tx, env, hlc_sort, dirty),
        OpPayload::WorkstreamAddRef { .. } => apply_workstream_add_ref(tx, env, hlc_sort, dirty),
        OpPayload::WorkstreamDelete { id, timestamp } => {
            let canon_id = resolve_workstream_canonical_id(tx, id)?;
            let existing_slug: String = tx
                .query_row("SELECT slug FROM workstreams WHERE id = ?1", [&canon_id], map_string_col0)
                .optional()?
                .unwrap_or_default();
            upsert_tombstone(
                tx,
                &TombstoneUpsert {
                    entity_kind: KIND_WORKSTREAM,
                    entity_id: &canon_id,
                    natural_key: &existing_slug,
                    hlc_sort,
                    source_op_id: &env.op_id,
                    terminal_status: "deleted",
                    pruned_through_hlc: hlc_sort,
                    payload_json: "",
                    updated_at: timestamp,
                },
            )?;
            if let Some(t) = load_tombstone(tx, KIND_WORKSTREAM, &canon_id)? {
                let _ = sweep_deleted_workstream_rows(tx, &canon_id, &t.hlc_sort, &t.updated_at)?;
            }
            Ok(())
        }
        OpPayload::TodoUpsert { .. } => apply_todo_upsert(tx, env, hlc_sort),
        OpPayload::TodoDelete { id, timestamp } => {
            upsert_tombstone(
                tx,
                &TombstoneUpsert {
                    entity_kind: KIND_TODO,
                    entity_id: id,
                    natural_key: "",
                    hlc_sort,
                    source_op_id: &env.op_id,
                    terminal_status: "deleted",
                    pruned_through_hlc: hlc_sort,
                    payload_json: "",
                    updated_at: timestamp,
                },
            )?;
            if let Some(t) = load_tombstone(tx, KIND_TODO, id)? {
                let del = tx.execute(
                    "DELETE FROM todos WHERE id = ?1 AND hlc_sort <= ?2",
                    params![id, &t.hlc_sort],
                )?;
                if del == 0 && !t.updated_at.is_empty() {
                    tx.execute(
                        "UPDATE todos SET created_at = ?3 WHERE id = ?1 AND hlc_sort > ?2",
                        params![id, &t.hlc_sort, &t.updated_at],
                    )?;
                }
            }
            Ok(())
        }
        _ => unreachable!(),
    }
}
