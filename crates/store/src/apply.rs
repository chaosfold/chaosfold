use crate::activation::{
    apply_activation_pulse, apply_recall_trace_activation, hlc_ms_to_rfc3339,
    upsert_activation_pulses,
};
use crate::tokenizer::tokenize_to_fts_string;
use anyhow::{anyhow, Context, Result};
use kernel_core::models::{compute_revision, now_utc_rfc3339, MemoryConflictBranch, TranscriptTurn};
use kernel_core::ops::{OpEnvelope, OpPayload};
use rusqlite::{params, OptionalExtension, Transaction};
use std::collections::{BTreeMap, HashSet};
use std::path::{Component, Path, PathBuf};

fn query_existing_asset_by_id(
    tx: &Transaction<'_>,
    id: &str,
) -> rusqlite::Result<Option<(String, String, String)>> {
    let map = |r: &rusqlite::Row<'_>| Ok((r.get(0)?, r.get(1)?, r.get(2)?));
    tx.query_row("SELECT uri, created_at, updated_at FROM assets WHERE id = ?1", [id], map).optional()
}

fn query_existing_asset_updated_at_by_uri(
    tx: &Transaction<'_>,
    uri: &str,
) -> rusqlite::Result<Option<String>> {
    tx.query_row("SELECT updated_at FROM assets WHERE uri = ?1", [uri], map_string_col0)
        .optional()
}

pub(crate) fn resolve_memory_canonical_id(
    tx: &Transaction<'_>,
    raw_id: &str,
) -> rusqlite::Result<String> {
    Ok(tx
        .query_row(
            "SELECT canonical_id FROM memory_id_aliases WHERE alias_id = ?1",
            [raw_id],
            map_string_col0,
        )
        .optional()?
        .unwrap_or_else(|| raw_id.to_string()))
}

/// Converge two distinct memory IDs colliding on the same natural `key` onto the deterministic
/// lexicographically smallest canonical ID, recording the alias and migrating set items & edges.
pub(crate) fn converge_memory_id(
    tx: &Transaction<'_>,
    existing_id: &str,
    incoming_id: &str,
) -> rusqlite::Result<String> {
    if existing_id == incoming_id {
        return Ok(existing_id.to_string());
    }
    let (canonical, losing, migrated_existing) = if incoming_id < existing_id {
        (incoming_id.to_string(), existing_id.to_string(), true)
    } else {
        (existing_id.to_string(), incoming_id.to_string(), false)
    };
    if migrated_existing {
        tx.execute(
            "UPDATE memories SET id = ?2 WHERE id = ?1",
            params![&losing, &canonical],
        )?;
        tx.execute("DELETE FROM memories_fts WHERE memory_id = ?1", [&losing])?;
    }
    tx.execute(
        "INSERT OR REPLACE INTO memory_id_aliases(alias_id, canonical_id) VALUES (?1, ?2)",
        params![&losing, &canonical],
    )?;
    tx.execute(
        "UPDATE memory_id_aliases SET canonical_id = ?2 WHERE canonical_id = ?1",
        params![&losing, &canonical],
    )?;
    tx.execute(
        "INSERT INTO memory_set_items(memory_id, field, value, last_hlc, deleted)
         SELECT ?2, field, value, last_hlc, deleted FROM memory_set_items WHERE memory_id = ?1
         ON CONFLICT(memory_id, field, value) DO UPDATE SET
            last_hlc = excluded.last_hlc,
            deleted = excluded.deleted
         WHERE memory_set_items.last_hlc <= excluded.last_hlc",
        params![&losing, &canonical],
    )?;
    tx.execute("DELETE FROM memory_set_items WHERE memory_id = ?1", [&losing])?;
    tx.execute(
        "INSERT INTO memory_edges(src_id, kind, dst_id, last_hlc, deleted)
         SELECT CASE WHEN src_id = ?1 THEN ?2 ELSE src_id END,
                kind,
                CASE WHEN dst_id = ?1 THEN ?2 ELSE dst_id END,
                last_hlc,
                deleted
         FROM memory_edges
         WHERE src_id = ?1 OR dst_id = ?1
         ON CONFLICT(src_id, kind, dst_id) DO UPDATE SET
            last_hlc = excluded.last_hlc,
            deleted = excluded.deleted
         WHERE memory_edges.last_hlc <= excluded.last_hlc",
        params![&losing, &canonical],
    )?;
    tx.execute(
        "DELETE FROM memory_edges WHERE src_id = ?1 OR dst_id = ?1",
        [&losing],
    )?;
    Ok(canonical)
}

#[derive(Debug, Default)]
pub struct PurgeFilePlan {
    pub files: Vec<PathBuf>,
    pub dirs: Vec<PathBuf>,
}

impl PurgeFilePlan {
    pub fn execute(self) {
        for path in self.files {
            let _ = std::fs::remove_file(path);
        }
        for dir in self.dirs {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

#[derive(Default)]
struct DirtyFts {
    memories: HashSet<String>,
    workstreams: HashSet<String>,
    workstream_refs: HashSet<(String, String)>,
    learnings: HashSet<String>,
    transcript_turns: HashSet<String>,
    purge_plan: PurgeFilePlan,
}

/// Deterministically apply a single OpEnvelope inside an active SQLite transaction.
fn apply_op_in_tx(
    tx: &Transaction<'_>,
    env: &OpEnvelope,
    store_dir: Option<&Path>,
    dirty: &mut DirtyFts,
) -> Result<()> {
    let inserted = tx.execute(
        "INSERT OR IGNORE INTO applied_ops(op_id, hlc_ms, hlc_log, replica_id, applied_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            env.op_id,
            env.hlc.physical_ms,
            env.hlc.logical as i64,
            env.replica_id,
            now_utc_rfc3339(),
        ],
    )?;
    if inserted == 0 {
        return Ok(());
    }

    let hlc_sort = env.hlc.sort_key();

    match &env.payload {
        OpPayload::WorkstreamUpsert {
            id,
            slug,
            title,
            status,
            goal,
            current_state,
            cautions,
            decisions,
            blockers,
            open_questions,
            next_steps,
            touched_files,
            provenance,
            repo_refs,
            canvas_layout,
            timestamp,
        } => {
            let cautions_norm =
                kernel_core::models::normalize_workstream_cautions(cautions.clone());
            let cautions_json = serde_json::to_string(&cautions_norm)?;
            let decisions_json = serde_json::to_string(decisions)?;
            let blockers_json = serde_json::to_string(blockers)?;
            let open_q_json = serde_json::to_string(open_questions)?;
            let next_steps_json = serde_json::to_string(next_steps)?;
            let touched_json = serde_json::to_string(touched_files)?;
            let prov_json = serde_json::to_string(provenance)?;
            let repo_json = serde_json::to_string(repo_refs)?;
            let canvas_json = serde_json::to_string(canvas_layout)?;
            let dag_parent = kernel_core::models::extract_ws_parent_id(provenance);
            let dag_todo = kernel_core::models::extract_ws_parent_todo_id(provenance);
            let dag_deps = kernel_core::models::extract_ws_depends_on(provenance);
            let ws_pinned = kernel_core::models::extract_ws_pinned(provenance);
            let dag_sig = if dag_parent.is_some() || dag_todo.is_some() || !dag_deps.is_empty() {
                serde_json::json!([dag_parent, dag_todo, dag_deps]).to_string()
            } else {
                String::new()
            };
            let mut rev_parts = vec![
                slug.as_str(),
                title.as_str(),
                status.as_str(),
                goal.as_str(),
                current_state.as_str(),
                &cautions_json,
                &decisions_json,
                &blockers_json,
                &open_q_json,
                &next_steps_json,
                &touched_json,
                &repo_json,
                &canvas_json,
            ];
            if !dag_sig.is_empty() {
                rev_parts.push(&dag_sig);
            }
            if ws_pinned {
                rev_parts.push("pinned");
            }
            let rev = compute_revision(&rev_parts);
            let canonical_ws_id: String = tx
                .query_row(
                    "SELECT id FROM workstreams WHERE id = ?1 OR slug = ?2 LIMIT 1",
                    params![id, slug],
                    map_string_col0,
                )
                .optional()?
                .unwrap_or_else(|| id.clone());
            tx.execute(
                "INSERT INTO workstreams(id, scope_id, slug, title, status, goal, current_state,
                    cautions_json, decisions_json, blockers_json, open_questions_json, next_steps_json,
                    touched_files_json, provenance_json, repo_refs_json, canvas_layout_json,
                    revision, hlc_sort, created_at, updated_at, deleted)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?19, 0)
                 ON CONFLICT(id) DO UPDATE SET
                    scope_id = excluded.scope_id,
                    slug = excluded.slug,
                    title = excluded.title,
                    status = excluded.status,
                    goal = excluded.goal,
                    current_state = excluded.current_state,
                    cautions_json = excluded.cautions_json,
                    decisions_json = excluded.decisions_json,
                    blockers_json = excluded.blockers_json,
                    open_questions_json = excluded.open_questions_json,
                    next_steps_json = excluded.next_steps_json,
                    touched_files_json = excluded.touched_files_json,
                    provenance_json = excluded.provenance_json,
                    repo_refs_json = excluded.repo_refs_json,
                    canvas_layout_json = excluded.canvas_layout_json,
                    revision = excluded.revision,
                    hlc_sort = excluded.hlc_sort,
                    updated_at = excluded.updated_at,
                    deleted = 0
                 WHERE workstreams.hlc_sort <= excluded.hlc_sort",
                params![
                    canonical_ws_id,
                    env.scope_id,
                    slug,
                    title,
                    status,
                    goal,
                    current_state,
                    cautions_json,
                    decisions_json,
                    blockers_json,
                    open_q_json,
                    next_steps_json,
                    touched_json,
                    prov_json,
                    repo_json,
                    canvas_json,
                    rev,
                    hlc_sort,
                    timestamp,
                ],
            )?;
            dirty.workstreams.insert(canonical_ws_id);
        }
        OpPayload::WorkstreamAddRef {
            ref_id,
            workstream_id,
            name,
            description,
            kind,
            content_md,
            metadata,
            timestamp,
        } => {
            let meta_json = serde_json::to_string(metadata)?;
            tx.execute(
                "INSERT INTO workstream_refs(id, workstream_id, name, description, kind, content_md, metadata_json, hlc_sort, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)
                 ON CONFLICT(workstream_id, name) DO UPDATE SET
                    description = excluded.description,
                    kind = excluded.kind,
                    content_md = excluded.content_md,
                    metadata_json = excluded.metadata_json,
                    hlc_sort = excluded.hlc_sort,
                    updated_at = excluded.updated_at
                 WHERE workstream_refs.hlc_sort <= excluded.hlc_sort",
                params![ref_id, workstream_id, name, description, kind, content_md, meta_json, hlc_sort, timestamp],
            )?;
            dirty.workstream_refs.insert((workstream_id.clone(), name.clone()));
        }
        OpPayload::WorkstreamDelete { id, timestamp } => {
            tx.execute(
                "UPDATE workstreams SET deleted = 1, updated_at = ?2, hlc_sort = ?3
                 WHERE id = ?1 AND hlc_sort <= ?3",
                params![id, timestamp, hlc_sort],
            )?;
            dirty.workstreams.insert(id.clone());
        }
        OpPayload::TodoUpsert {
            id,
            workstream_id,
            title,
            description,
            status,
            priority,
            due_at,
            source,
            blocker_reason,
            tags,
            attachments,
            timestamp,
        } => {
            let tags_json = serde_json::to_string(tags)?;
            let mut clean_attachments = attachments.clone();
            for att in &mut clean_attachments {
                att.local_path.clear();
            }
            let attachments_json = serde_json::to_string(&clean_attachments)?;
            let rev = compute_revision(&[
                &env.scope_id,
                workstream_id.as_deref().unwrap_or(""),
                title,
                description,
                status,
                &priority.to_string(),
                due_at.as_deref().unwrap_or(""),
                source,
                blocker_reason,
                &tags_json,
                &attachments_json,
            ]);
            tx.execute(
                "INSERT INTO todos(id, scope_id, workstream_id, title, description, status, priority,
                    due_at, source, blocker_reason, tags_json, attachments_json, revision, hlc_sort, created_at, updated_at, deleted)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?15, 0)
                 ON CONFLICT(id) DO UPDATE SET
                    scope_id = excluded.scope_id,
                    workstream_id = excluded.workstream_id,
                    title = excluded.title,
                    description = excluded.description,
                    status = excluded.status,
                    priority = excluded.priority,
                    due_at = excluded.due_at,
                    source = excluded.source,
                    blocker_reason = excluded.blocker_reason,
                    tags_json = excluded.tags_json,
                    attachments_json = excluded.attachments_json,
                    revision = excluded.revision,
                    hlc_sort = excluded.hlc_sort,
                    updated_at = excluded.updated_at,
                    deleted = 0
                 WHERE todos.hlc_sort <= excluded.hlc_sort",
                params![
                    id,
                    env.scope_id,
                    workstream_id,
                    title,
                    description,
                    status,
                    priority,
                    due_at,
                    source,
                    blocker_reason,
                    tags_json,
                    attachments_json,
                    rev,
                    hlc_sort,
                    timestamp,
                ],
            )?;
        }
        OpPayload::TodoDelete { id, timestamp } => {
            tx.execute(
                "UPDATE todos SET deleted = 1, updated_at = ?2, hlc_sort = ?3
                 WHERE id = ?1 AND hlc_sort <= ?3",
                params![id, timestamp, hlc_sort],
            )?;
        }
        OpPayload::MemoryUpsert {
            id,
            key,
            name,
            title,
            layer,
            status,
            is_init,
            freshness_profile,
            description,
            body,
            base_op_id,
            pattern_key,
            component,
            kind,
            stage,
            actionability,
            recurrence_count,
            last_updated_at,
            last_confirmed_at,
            verification_status,
            provenance,
        } => {
            let prov_json = serde_json::to_string(provenance)?;
            let is_init_int = i64::from(*is_init);
            let incoming_id = resolve_memory_canonical_id(tx, id)?;
            let existing: Option<ExistingMemoryRow> = tx
                .query_row(
                    "SELECT id, title, layer, status, description, body, pattern_key,
                            last_updated_at, body_base_op_id, conflict_branches_json,
                            revision, hlc_sort
                     FROM memories WHERE id = ?1 OR key = ?2 LIMIT 1",
                    params![incoming_id, key],
                    map_existing_memory_row,
                )
                .optional()?;

            let (canonical_id, final_body, final_hlc, final_conflicts_json, should_write_row) =
                match existing {
                    None => (incoming_id, body.clone(), hlc_sort.clone(), "[]".to_string(), true),
                    Some(cur) => {
                        let canonical_id = converge_memory_id(tx, &cur.id, &incoming_id)?;
                        let cur_replica = replica_from_hlc_sort(&cur.hlc_sort);
                        let is_divergent = !cur_replica.is_empty()
                            && cur_replica != env.replica_id
                            && env.actor.kind != "importer"
                            && base_op_id != &cur.revision
                            && (body != &cur.body || description != &cur.description);

                        if is_divergent {
                            let merged_body = if description == &cur.description {
                                try_merge_disjoint_markdown(&cur.body, body)
                            } else {
                                None
                            };
                            if let Some(merged) = merged_body {
                                if hlc_sort >= cur.hlc_sort {
                                    (canonical_id, merged, hlc_sort.clone(), cur.conflict_branches_json, true)
                                } else {
                                    let next_rev = compute_memory_revision(
                                        key,
                                        &cur.title,
                                        &cur.layer,
                                        &cur.status,
                                        &cur.description,
                                        &merged,
                                        &cur.pattern_key,
                                        &cur.last_updated_at,
                                        &cur.conflict_branches_json,
                                    );
                                    tx.execute(
                                        "UPDATE memories SET body = ?2, revision = ?3 WHERE id = ?1",
                                        params![canonical_id, merged, next_rev],
                                    )?;
                                    (canonical_id, String::new(), cur.hlc_sort, cur.conflict_branches_json, false)
                                }
                            } else {
                                let mut branches: Vec<MemoryConflictBranch> =
                                    serde_json::from_str(&cur.conflict_branches_json)
                                        .unwrap_or_default();
                                if hlc_sort >= cur.hlc_sort {
                                    let cur_content_rev = compute_memory_content_revision(
                                        key,
                                        &cur.title,
                                        &cur.layer,
                                        &cur.status,
                                        &cur.description,
                                        &cur.body,
                                        &cur.pattern_key,
                                        &cur.last_updated_at,
                                    );
                                    push_conflict_branch(
                                        &mut branches,
                                        MemoryConflictBranch {
                                            op_id: cur_content_rev,
                                            replica_id: cur_replica.to_string(),
                                            hlc_sort: cur.hlc_sort,
                                            base_op_id: cur.body_base_op_id,
                                            updated_at: cur.last_updated_at,
                                            title: cur.title,
                                            description: cur.description,
                                            body: cur.body,
                                        },
                                    );
                                    let cj = serde_json::to_string(&branches)?;
                                    (canonical_id, body.clone(), hlc_sort.clone(), cj, true)
                                } else {
                                    let incoming_rev = compute_memory_content_revision(
                                        key,
                                        title,
                                        layer,
                                        status,
                                        description,
                                        body,
                                        pattern_key,
                                        last_updated_at,
                                    );
                                    push_conflict_branch(
                                        &mut branches,
                                        MemoryConflictBranch {
                                            op_id: incoming_rev,
                                            replica_id: env.replica_id.clone(),
                                            hlc_sort: hlc_sort.clone(),
                                            base_op_id: base_op_id.clone(),
                                            updated_at: last_updated_at.clone(),
                                            title: title.clone(),
                                            description: description.clone(),
                                            body: body.clone(),
                                        },
                                    );
                                    let cj = serde_json::to_string(&branches)?;
                                    let next_rev = compute_memory_revision(
                                        key,
                                        &cur.title,
                                        &cur.layer,
                                        &cur.status,
                                        &cur.description,
                                        &cur.body,
                                        &cur.pattern_key,
                                        &cur.last_updated_at,
                                        &cj,
                                    );
                                    tx.execute(
                                        "UPDATE memories SET conflict_branches_json = ?2, revision = ?3 WHERE id = ?1",
                                        params![canonical_id, cj, next_rev],
                                    )?;
                                    (canonical_id, String::new(), cur.hlc_sort, cj, false)
                                }
                            }
                        } else if cur.hlc_sort <= hlc_sort {
                            let next_conflicts = if env.actor.kind == "importer"
                                || base_op_id == &cur.revision
                            {
                                "[]".to_string()
                            } else {
                                cur.conflict_branches_json
                            };
                            (canonical_id, body.clone(), hlc_sort.clone(), next_conflicts, true)
                        } else {
                            (canonical_id, String::new(), cur.hlc_sort, cur.conflict_branches_json, false)
                        }
                    }
                };

            if should_write_row {
                let rev = compute_memory_revision(
                    key,
                    title,
                    layer,
                    status,
                    description,
                    &final_body,
                    pattern_key,
                    last_updated_at,
                    &final_conflicts_json,
                );
                tx.execute(
                    "INSERT INTO memories(id, scope_id, key, name, title, layer, status, is_init,
                        freshness_profile, description, body, pattern_key, component, kind, stage,
                        actionability, recurrence_count, last_updated_at, last_confirmed_at,
                        verification_status, provenance_json, body_base_op_id, conflict_branches_json,
                        revision, hlc_sort, deleted)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, 0)
                     ON CONFLICT(id) DO UPDATE SET
                        scope_id = excluded.scope_id,
                        key = excluded.key,
                        name = excluded.name,
                        title = excluded.title,
                        layer = excluded.layer,
                        status = excluded.status,
                        is_init = excluded.is_init,
                        freshness_profile = excluded.freshness_profile,
                        description = excluded.description,
                        body = excluded.body,
                        pattern_key = excluded.pattern_key,
                        component = excluded.component,
                        kind = excluded.kind,
                        stage = excluded.stage,
                        actionability = excluded.actionability,
                        recurrence_count = excluded.recurrence_count,
                        last_updated_at = excluded.last_updated_at,
                        last_confirmed_at = excluded.last_confirmed_at,
                        verification_status = excluded.verification_status,
                        provenance_json = excluded.provenance_json,
                        body_base_op_id = excluded.body_base_op_id,
                        conflict_branches_json = excluded.conflict_branches_json,
                        revision = excluded.revision,
                        hlc_sort = excluded.hlc_sort,
                        deleted = 0",
                    params![
                        canonical_id,
                        env.scope_id,
                        key,
                        name,
                        title,
                        layer,
                        status,
                        is_init_int,
                        freshness_profile,
                        description,
                        final_body,
                        pattern_key,
                        component,
                        kind,
                        stage,
                        actionability,
                        recurrence_count,
                        last_updated_at,
                        last_confirmed_at,
                        verification_status,
                        prov_json,
                        base_op_id,
                        final_conflicts_json,
                        rev,
                        final_hlc,
                    ],
                )?;
            }
            if status == "active" {
                let (df, ds) =
                    upsert_activation_pulses(&env.actor.kind, &env.actor.client, provenance);
                apply_activation_pulse(tx, key, last_updated_at, None, df, ds)?;
            }
            dirty.memories.insert(canonical_id);
        }
        OpPayload::MemorySetAdd {
            memory_id,
            field,
            value,
        } => {
            let canon_id = resolve_memory_canonical_id(tx, memory_id)?;
            tx.execute(
                "INSERT INTO memory_set_items(memory_id, field, value, last_hlc, deleted)
                 VALUES (?1, ?2, ?3, ?4, 0)
                 ON CONFLICT(memory_id, field, value) DO UPDATE SET
                    last_hlc = excluded.last_hlc,
                    deleted = 0
                 WHERE memory_set_items.last_hlc <= excluded.last_hlc",
                params![canon_id, field.as_str(), value, hlc_sort],
            )?;
            dirty.memories.insert(canon_id);
        }
        OpPayload::MemorySetRemove {
            memory_id,
            field,
            value,
        } => {
            let canon_id = resolve_memory_canonical_id(tx, memory_id)?;
            tx.execute(
                "INSERT INTO memory_set_items(memory_id, field, value, last_hlc, deleted)
                 VALUES (?1, ?2, ?3, ?4, 1)
                 ON CONFLICT(memory_id, field, value) DO UPDATE SET
                    last_hlc = excluded.last_hlc,
                    deleted = 1
                 WHERE memory_set_items.last_hlc <= excluded.last_hlc",
                params![canon_id, field.as_str(), value, hlc_sort],
            )?;
            dirty.memories.insert(canon_id);
        }
        OpPayload::EdgeAdd {
            src_id,
            kind,
            dst_id,
        } => {
            let canon_src = resolve_memory_canonical_id(tx, src_id)?;
            let canon_dst = resolve_memory_canonical_id(tx, dst_id)?;
            tx.execute(
                "INSERT INTO memory_edges(src_id, kind, dst_id, last_hlc, deleted)
                 VALUES (?1, ?2, ?3, ?4, 0)
                 ON CONFLICT(src_id, kind, dst_id) DO UPDATE SET
                    last_hlc = excluded.last_hlc,
                    deleted = 0
                 WHERE memory_edges.last_hlc <= excluded.last_hlc",
                params![canon_src, kind.as_str(), canon_dst, hlc_sort],
            )?;
            let edge_ts = hlc_ms_to_rfc3339(env.hlc.physical_ms);
            apply_activation_pulse(tx, &canon_dst, &edge_ts, None, 0.40, 0.35)?;
        }
        OpPayload::EdgeRemove {
            src_id,
            kind,
            dst_id,
        } => {
            let canon_src = resolve_memory_canonical_id(tx, src_id)?;
            let canon_dst = resolve_memory_canonical_id(tx, dst_id)?;
            tx.execute(
                "INSERT INTO memory_edges(src_id, kind, dst_id, last_hlc, deleted)
                 VALUES (?1, ?2, ?3, ?4, 1)
                 ON CONFLICT(src_id, kind, dst_id) DO UPDATE SET
                    last_hlc = excluded.last_hlc,
                    deleted = 1
                 WHERE memory_edges.last_hlc <= excluded.last_hlc",
                params![canon_src, kind.as_str(), canon_dst, hlc_sort],
            )?;
        }
        OpPayload::LearningCapture {
            id,
            external_dl_id,
            timestamp,
            source_workstream_id,
            source_slug,
            source_sections,
            learning_type,
            pattern_key,
            summary,
            details,
            why_reusable,
            suggested_targets,
            related_files,
            see_also,
            status,
            promoted_memory_ids,
        } => {
            let norm_dl_id = external_dl_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let canonical_lrn_id: String = match norm_dl_id {
                Some(dl_id) => tx
                    .query_row(
                        "SELECT id FROM learnings WHERE id = ?1 OR external_dl_id = ?2
                         ORDER BY CASE WHEN external_dl_id = ?2 THEN 0 ELSE 1 END
                         LIMIT 1",
                        params![id, dl_id],
                        map_string_col0,
                    )
                    .optional()?
                    .unwrap_or_else(|| id.clone()),
                None => id.clone(),
            };
            let suggested_json = serde_json::to_string(suggested_targets)?;
            let related_json = serde_json::to_string(related_files)?;
            let promoted_json = serde_json::to_string(promoted_memory_ids)?;
            tx.execute(
                "INSERT INTO learnings(id, scope_id, external_dl_id, timestamp, source_workstream_id,
                    source_slug, source_sections, learning_type, pattern_key, summary, details,
                    why_reusable, suggested_targets_json, related_files_json, see_also, status,
                    promoted_memory_ids_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
                 ON CONFLICT(id) DO UPDATE SET
                    scope_id = excluded.scope_id,
                    external_dl_id = COALESCE(excluded.external_dl_id, learnings.external_dl_id),
                    timestamp = excluded.timestamp,
                    source_workstream_id = COALESCE(excluded.source_workstream_id, learnings.source_workstream_id),
                    source_slug = excluded.source_slug,
                    source_sections = excluded.source_sections,
                    learning_type = excluded.learning_type,
                    pattern_key = excluded.pattern_key,
                    summary = excluded.summary,
                    details = excluded.details,
                    why_reusable = excluded.why_reusable,
                    suggested_targets_json = excluded.suggested_targets_json,
                    related_files_json = excluded.related_files_json,
                    see_also = excluded.see_also,
                    status = excluded.status,
                    promoted_memory_ids_json = excluded.promoted_memory_ids_json",
                params![
                    canonical_lrn_id,
                    env.scope_id,
                    norm_dl_id,
                    timestamp,
                    source_workstream_id,
                    source_slug,
                    source_sections,
                    learning_type,
                    pattern_key,
                    summary,
                    details,
                    why_reusable,
                    suggested_json,
                    related_json,
                    see_also,
                    status,
                    promoted_json,
                ],
            )?;
            dirty.learnings.insert(canonical_lrn_id);
        }
        OpPayload::LearningUpdateStatus {
            id,
            status,
            promoted_memory_ids,
        } => {
            let promoted_json = serde_json::to_string(promoted_memory_ids)?;
            tx.execute(
                "UPDATE learnings SET status = ?2, promoted_memory_ids_json = ?3 WHERE id = ?1",
                params![id, status, promoted_json],
            )?;
        }
        OpPayload::TimelineAppend {
            id,
            timestamp,
            workstream_id,
            todo_id,
            kind,
            summary,
            details,
            files,
            commit_sha,
            metadata,
        } => {
            let files_json = serde_json::to_string(files)?;
            let meta_json = serde_json::to_string(metadata)?;
            tx.execute(
                "INSERT OR IGNORE INTO timeline_events(id, scope_id, timestamp, workstream_id,
                    todo_id, kind, summary, details, files_json, commit_sha, metadata_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    id,
                    env.scope_id,
                    timestamp,
                    workstream_id,
                    todo_id,
                    kind,
                    summary,
                    details,
                    files_json,
                    commit_sha,
                    meta_json,
                ],
            )?;
        }
        OpPayload::AssetUpsert {
            id,
            uri,
            title,
            description,
            kind,
            storage_mode,
            source_url,
            mount_name,
            remote_prefix,
            local_blob_sha256,
            mime_type,
            byte_size,
            object_count,
            etag,
            schema,
            descriptor,
            current_version,
            tags,
            derived_from,
            provenance,
            verification_status,
            timestamp,
        } => {
            let schema_json = serde_json::to_string(schema)?;
            let normalized_desc = descriptor.clone().normalized(kind, *object_count, description);
            let descriptor_json = serde_json::to_string(&normalized_desc)?;
            let tags_json = serde_json::to_string(tags)?;
            let derived_json = serde_json::to_string(derived_from)?;
            let prov_json = serde_json::to_string(provenance)?;
            let rev = compute_revision(&[
                uri,
                title,
                description,
                etag,
                current_version,
                &schema_json,
                &descriptor_json,
            ]);
            let mut created_at_val = timestamp.as_str();
            let mut preserved_created: Option<String> = None;
            let mut skip_stale_rename = false;
            if let Some((cur_uri, cur_created, cur_updated)) = query_existing_asset_by_id(tx, id)? {
                if cur_uri != *uri {
                    let dest_newer = query_existing_asset_updated_at_by_uri(tx, uri)?
                        .is_some_and(|dest_updated| timestamp.as_str() < dest_updated.as_str());
                    if timestamp.as_str() < cur_updated.as_str() || dest_newer {
                        skip_stale_rename = true;
                    } else {
                        preserved_created = Some(cur_created);
                        tx.execute("DELETE FROM assets WHERE id = ?1", [id])?;
                    }
                }
            }
            if let Some(ref c) = preserved_created {
                created_at_val = c.as_str();
            }
            if !skip_stale_rename {
                let p = params![
                    id,
                    env.scope_id,
                    uri,
                    title,
                    description,
                    kind,
                    storage_mode,
                    source_url,
                    mount_name,
                    remote_prefix,
                    local_blob_sha256,
                    mime_type,
                    byte_size,
                    object_count,
                    etag,
                    schema_json,
                    descriptor_json,
                    current_version,
                    tags_json,
                    derived_json,
                    prov_json,
                    verification_status,
                    rev,
                    created_at_val,
                    timestamp,
                ];
                tx.execute(
                    "INSERT INTO assets(id, scope_id, uri, title, description, kind, storage_mode,
                        source_url, mount_name, remote_prefix, local_blob_sha256, mime_type, byte_size,
                        object_count, etag, schema_json, descriptor_json, current_version, tags_json,
                        derived_from_json, provenance_json, verification_status, revision, created_at,
                        updated_at, deleted)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, 0)
                     ON CONFLICT(uri) DO UPDATE SET
                        scope_id = excluded.scope_id,
                        title = excluded.title,
                        description = excluded.description,
                        kind = excluded.kind,
                        storage_mode = excluded.storage_mode,
                        source_url = excluded.source_url,
                        mount_name = excluded.mount_name,
                        remote_prefix = excluded.remote_prefix,
                        local_blob_sha256 = excluded.local_blob_sha256,
                        mime_type = excluded.mime_type,
                        byte_size = excluded.byte_size,
                        object_count = excluded.object_count,
                        etag = excluded.etag,
                        schema_json = excluded.schema_json,
                        descriptor_json = excluded.descriptor_json,
                        current_version = excluded.current_version,
                        tags_json = excluded.tags_json,
                        derived_from_json = excluded.derived_from_json,
                        provenance_json = excluded.provenance_json,
                        verification_status = excluded.verification_status,
                        revision = excluded.revision,
                        updated_at = excluded.updated_at,
                        deleted = 0
                     WHERE assets.updated_at <= excluded.updated_at", p)?;
            }
        }
        OpPayload::AssetDelete { id, timestamp } => {
            tx.execute(
                "UPDATE assets SET deleted = 1, updated_at = ?2 WHERE id = ?1 AND updated_at <= ?2",
                params![id, timestamp],
            )?;
        }
        OpPayload::RecipeUpsert {
            id,
            uri,
            title,
            description,
            tier,
            version,
            body,
            input_assets,
            output_asset,
            assertions,
            provenance,
            verification_status,
            timestamp,
        } => {
            let input_assets_json = serde_json::to_string(input_assets)?;
            let assertions_json = serde_json::to_string(assertions)?;
            let prov_json = serde_json::to_string(provenance)?;
            let rev = compute_revision(&[uri, title, tier, &version.to_string(), body]);
            tx.execute(
                "INSERT INTO recipes(id, scope_id, uri, title, description, tier, version, body,
                    input_assets_json, output_asset, assertions_json, provenance_json,
                    verification_status, revision, updated_at, deleted)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, 0)
                 ON CONFLICT(uri) DO UPDATE SET
                    scope_id = excluded.scope_id,
                    title = excluded.title,
                    description = excluded.description,
                    tier = excluded.tier,
                    version = excluded.version,
                    body = excluded.body,
                    input_assets_json = excluded.input_assets_json,
                    output_asset = excluded.output_asset,
                    assertions_json = excluded.assertions_json,
                    provenance_json = excluded.provenance_json,
                    verification_status = excluded.verification_status,
                    revision = excluded.revision,
                    updated_at = excluded.updated_at,
                    deleted = 0
                 WHERE (excluded.updated_at, excluded.version, excluded.id) >= (recipes.updated_at, recipes.version, recipes.id)",
                params![
                    id,
                    env.scope_id,
                    uri,
                    title,
                    description,
                    tier,
                    version,
                    body,
                    input_assets_json,
                    output_asset,
                    assertions_json,
                    prov_json,
                    verification_status,
                    rev,
                    timestamp,
                ],
            )?;
        }
        OpPayload::EvalCaseUpsert {
            id,
            case_id,
            suite,
            case_type,
            status,
            description,
            question,
            active_answer_id,
            current_answer,
            answer_history,
            evidence,
            diagnostics,
            tags,
            timestamp,
        } => {
            let current_answer_json = serde_json::to_string(current_answer)?;
            let answer_history_json = serde_json::to_string(answer_history)?;
            let evidence_json = serde_json::to_string(evidence)?;
            let diagnostics_json = serde_json::to_string(diagnostics)?;
            let tags_json = serde_json::to_string(tags)?;
            tx.execute(
                "INSERT INTO eval_cases(id, scope_id, case_id, suite, case_type, status, description,
                    question, active_answer_id, current_answer_json, answer_history_json,
                    evidence_json, diagnostics_json, tags_json, hlc_sort, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
                 ON CONFLICT(case_id) DO UPDATE SET
                    scope_id = excluded.scope_id,
                    status = excluded.status,
                    description = excluded.description,
                    question = excluded.question,
                    active_answer_id = excluded.active_answer_id,
                    current_answer_json = excluded.current_answer_json,
                    answer_history_json = excluded.answer_history_json,
                    evidence_json = excluded.evidence_json,
                    diagnostics_json = excluded.diagnostics_json,
                    tags_json = excluded.tags_json,
                    hlc_sort = excluded.hlc_sort,
                    updated_at = excluded.updated_at
                 WHERE eval_cases.hlc_sort <= excluded.hlc_sort",
                params![
                    id,
                    env.scope_id,
                    case_id,
                    suite,
                    case_type,
                    status,
                    description,
                    question,
                    active_answer_id,
                    current_answer_json,
                    answer_history_json,
                    evidence_json,
                    diagnostics_json,
                    tags_json,
                    hlc_sort,
                    timestamp,
                ],
            )?;
            for m in evidence["source_memory_ids"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(serde_json::Value::as_str)
            {
                apply_activation_pulse(tx, m, timestamp, None, 0.40, 0.35)?;
            }
        }
        OpPayload::EvalRunAppend {
            run_id,
            case_id,
            verdict,
            trace_id,
            summary,
            ran_at,
        } => {
            let summary_json = serde_json::to_string(summary)?;
            tx.execute(
                "INSERT OR IGNORE INTO eval_runs(run_id, case_id, scope_id, verdict, trace_id, summary_json, ran_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![run_id, case_id, env.scope_id, verdict, trace_id, summary_json, ran_at])?;
        }
        OpPayload::RecallTraceUpsert {
            trace_id,
            session_id,
            question,
            step,
            outcome,
            notes,
            missing_target,
            timestamp,
        } => {
            let existing_res = tx.query_row(
                "SELECT steps_json, outcome, notes, missing_target FROM recall_traces WHERE trace_id = ?1",
                [trace_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            );
            let existing: Option<(String, String, String, String)> = existing_res.optional()?;

            let (mut steps, mut cur_outcome, mut cur_notes, mut cur_missing) = match existing {
                Some((s, o, n, m)) => (
                    serde_json::from_str::<Vec<serde_json::Value>>(&s).unwrap_or_default(),
                    o,
                    n,
                    m,
                ),
                None => (Vec::new(), "pending".to_string(), String::new(), String::new()),
            };
            if let Some(st) = step {
                steps.push(st.clone());
            }
            if let Some(o) = outcome {
                cur_outcome = o.clone();
            }
            if let Some(n) = notes {
                cur_notes = n.clone();
            }
            if let Some(m) = missing_target {
                cur_missing = m.clone();
            }

            let steps_json = serde_json::to_string(&steps)?;
            tx.execute(
                "INSERT INTO recall_traces(trace_id, session_id, question, steps_json, outcome, notes, missing_target, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)
                 ON CONFLICT(trace_id) DO UPDATE SET
                    steps_json = excluded.steps_json,
                    outcome = excluded.outcome,
                    notes = excluded.notes,
                    missing_target = excluded.missing_target,
                    updated_at = excluded.updated_at",
                params![
                    trace_id,
                    session_id,
                    question,
                    steps_json,
                    cur_outcome,
                    cur_notes,
                    cur_missing,
                    timestamp,
                ],
            )?;
            apply_recall_trace_activation(
                tx,
                &steps,
                step.as_ref(),
                outcome.as_deref(),
                timestamp,
            )?;
        }
        OpPayload::ReflectionProposalUpsert {
            id,
            kind,
            status,
            title,
            rationale,
            target_memory_key,
            payload,
            source_trace_ids,
            source_learning_ids,
            source_turn_refs,
            dream_run_id,
            timestamp,
        } => {
            let payload_json = serde_json::to_string(payload)?;
            let source_trace_ids_json = serde_json::to_string(source_trace_ids)?;
            let source_learning_ids_json = serde_json::to_string(source_learning_ids)?;
            let source_turn_refs_json = serde_json::to_string(source_turn_refs)?;
            tx.execute(
                "INSERT INTO reflection_proposals(id, scope_id, kind, status, title, rationale,
                    target_memory_key, payload_json, source_trace_ids_json, source_learning_ids_json,
                    source_turn_refs_json, dream_run_id, created_at, resolved_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, NULL)
                 ON CONFLICT(id) DO UPDATE SET
                    status = excluded.status,
                    title = excluded.title,
                    rationale = excluded.rationale,
                    target_memory_key = excluded.target_memory_key,
                    payload_json = excluded.payload_json,
                    source_trace_ids_json = excluded.source_trace_ids_json,
                    source_learning_ids_json = excluded.source_learning_ids_json,
                    source_turn_refs_json = excluded.source_turn_refs_json,
                    dream_run_id = COALESCE(excluded.dream_run_id, reflection_proposals.dream_run_id)",
                params![
                    id,
                    env.scope_id,
                    kind,
                    status,
                    title,
                    rationale,
                    target_memory_key,
                    payload_json,
                    source_trace_ids_json,
                    source_learning_ids_json,
                    source_turn_refs_json,
                    dream_run_id,
                    timestamp,
                ],
            )?;
        }
        OpPayload::ReflectionProposalResolve {
            id,
            status,
            timestamp,
        } => {
            tx.execute(
                "UPDATE reflection_proposals SET status = ?2, resolved_at = ?3 WHERE id = ?1",
                params![id, status, timestamp],
            )?;
        }
        OpPayload::TranscriptChunkRecorded {
            chunk_id,
            session_id,
            host,
            workstream_id,
            cwd,
            repo_root,
            blob_rel_path,
            blake3_hash,
            start_turn_index,
            end_turn_index,
            turn_count,
            user_turn_count,
            signal_count,
            first_ts,
            last_ts,
            timestamp,
        } => {
            let already_res = tx.query_row(
                "SELECT 1 FROM transcript_chunks WHERE chunk_id = ?1",
                [chunk_id],
                |_| Ok(true),
            );
            let already_recorded = already_res.optional()?.unwrap_or(false);
            let add_turns = if already_recorded { 0 } else { *turn_count };
            let add_user_turns = if already_recorded { 0 } else { *user_turn_count };
            let add_signals = if already_recorded { 0 } else { *signal_count };
            tx.execute(
                "INSERT INTO transcript_sessions(session_id, scope_id, host, cwd, repo_root, workstream_id,
                    turn_count, user_turn_count, signal_count, dreamed_up_to_turn, first_ts, last_ts, purged)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, -1, ?10, ?11, 0)
                 ON CONFLICT(session_id) DO UPDATE SET
                    host = CASE WHEN excluded.host != '' THEN excluded.host ELSE transcript_sessions.host END,
                    cwd = CASE WHEN excluded.cwd != '' THEN excluded.cwd ELSE transcript_sessions.cwd END,
                    repo_root = CASE WHEN excluded.repo_root != '' THEN excluded.repo_root ELSE transcript_sessions.repo_root END,
                    workstream_id = COALESCE(excluded.workstream_id, transcript_sessions.workstream_id),
                    turn_count = CASE WHEN transcript_sessions.purged = 0 THEN transcript_sessions.turn_count + excluded.turn_count ELSE 0 END,
                    user_turn_count = CASE WHEN transcript_sessions.purged = 0 THEN transcript_sessions.user_turn_count + excluded.user_turn_count ELSE 0 END,
                    signal_count = CASE WHEN transcript_sessions.purged = 0 THEN transcript_sessions.signal_count + excluded.signal_count ELSE 0 END,
                    first_ts = CASE WHEN transcript_sessions.first_ts = '' OR excluded.first_ts < transcript_sessions.first_ts THEN excluded.first_ts ELSE transcript_sessions.first_ts END,
                    last_ts = CASE WHEN excluded.last_ts > transcript_sessions.last_ts THEN excluded.last_ts ELSE transcript_sessions.last_ts END",
                params![
                    session_id,
                    env.scope_id,
                    host,
                    cwd,
                    repo_root,
                    workstream_id,
                    add_turns,
                    add_user_turns,
                    add_signals,
                    first_ts,
                    last_ts,
                ],
            )?;
            let purged: i64 = tx.query_row(
                "SELECT purged FROM transcript_sessions WHERE session_id = ?1",
                [session_id],
                map_i64_col0,
            )?;
            let mut indexed_local = 0i64;
            if purged == 0 {
                if let Some(root) = store_dir {
                    if let Some(blob_path) = safe_transcript_blob_path(root, blob_rel_path) {
                        if blob_path.exists() {
                            let compressed =
                                std::fs::read(&blob_path).context("read transcript chunk")?;
                            for turn_id in
                                index_transcript_chunk_bytes(tx, &compressed, blake3_hash)?
                            {
                                dirty.transcript_turns.insert(turn_id);
                            }
                            indexed_local = 1;
                        }
                    }
                }
            }
            tx.execute(
                "INSERT OR REPLACE INTO transcript_chunks(chunk_id, session_id, blob_rel_path, blake3_hash,
                    start_turn_index, end_turn_index, turn_count, indexed_local, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![chunk_id, session_id, blob_rel_path, blake3_hash, start_turn_index, end_turn_index, turn_count, indexed_local, timestamp])?;
        }
        OpPayload::TranscriptSessionPurged { session_id, .. } => {
            if let Some(root) = store_dir {
                let blob_rels: Vec<String> = {
                    let mut stmt = tx.prepare(
                        "SELECT blob_rel_path FROM transcript_chunks WHERE session_id = ?1",
                    )?;
                    let rows = stmt.query_map([session_id], |r| r.get::<_, String>(0))?;
                    rows.collect::<rusqlite::Result<Vec<_>>>()?
                };
                for rel in blob_rels {
                    if let Some(safe_path) = safe_transcript_blob_path(root, &rel) {
                        dirty.purge_plan.files.push(safe_path);
                    }
                }
                // Only remove the sanitized directory if it is now empty (never remove_dir_all,
                // because distinct raw session IDs can map to the same sanitized dir name).
                let dir = root
                    .join("blobs")
                    .join("transcripts")
                    .join(crate::store::sanitize_session_dir_name(session_id));
                dirty.purge_plan.dirs.push(dir);
            }
            tx.execute(
                "INSERT INTO transcript_sessions(session_id, scope_id, purged, turn_count, user_turn_count, signal_count)
                 VALUES (?1, ?2, 1, 0, 0, 0)
                 ON CONFLICT(session_id) DO UPDATE SET
                    purged = 1,
                    turn_count = 0,
                    user_turn_count = 0,
                    signal_count = 0",
                params![session_id, env.scope_id],
            )?;
            tx.execute(
                "DELETE FROM transcript_turns_fts WHERE session_id = ?1",
                [session_id],
            )?;
            tx.execute(
                "DELETE FROM transcript_turns WHERE session_id = ?1",
                [session_id],
            )?;
            tx.execute(
                "DELETE FROM transcript_chunks WHERE session_id = ?1",
                [session_id],
            )?;
        }
        OpPayload::TranscriptRemoteObjectRecorded {
            session_id,
            chunk_id,
            destination_id,
            remote_key,
            blake3_hash,
            encrypted,
            timestamp,
        } => {
            tx.execute(
                "INSERT INTO transcript_remote_objects(
                    destination_id, remote_key, session_id, chunk_id, blake3_hash, encrypted, deleted, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7)
                 ON CONFLICT(destination_id, remote_key) DO UPDATE SET
                    session_id = excluded.session_id,
                    chunk_id = excluded.chunk_id,
                    blake3_hash = excluded.blake3_hash,
                    encrypted = excluded.encrypted,
                    deleted = transcript_remote_objects.deleted,
                    updated_at = excluded.updated_at",
                params![
                    destination_id,
                    remote_key,
                    session_id,
                    chunk_id,
                    blake3_hash,
                    i64::from(*encrypted),
                    timestamp,
                ],
            )?;
        }
        OpPayload::TranscriptRemoteObjectDeleted {
            destination_id,
            remote_key,
            timestamp,
        } => {
            tx.execute(
                "INSERT INTO transcript_remote_objects(
                    destination_id, remote_key, session_id, chunk_id, blake3_hash, encrypted, deleted, updated_at
                 ) VALUES (?1, ?2, '', '', '', 0, 1, ?3)
                 ON CONFLICT(destination_id, remote_key) DO UPDATE SET
                    deleted = 1,
                    updated_at = excluded.updated_at",
                params![destination_id, remote_key, timestamp],
            )?;
        }
        OpPayload::DreamRunUpsert {
            run_id,
            mode,
            status,
            executor,
            lease_expires_at,
            sessions_covered,
            session_watermarks,
            turns_scanned,
            proposals_created,
            notes,
            started_at,
            completed_at,
        } => {
            let sessions_json = serde_json::to_string(sessions_covered)?;
            let watermarks_json = serde_json::to_string(session_watermarks)?;
            tx.execute(
                "INSERT INTO dream_runs(run_id, scope_id, mode, status, executor, lease_expires_at,
                    sessions_covered_json, session_watermarks_json, turns_scanned, proposals_created, notes, started_at, completed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
                 ON CONFLICT(run_id) DO UPDATE SET
                    status = excluded.status,
                    lease_expires_at = excluded.lease_expires_at,
                    sessions_covered_json = excluded.sessions_covered_json,
                    session_watermarks_json = CASE
                        WHEN excluded.session_watermarks_json != '{}' THEN excluded.session_watermarks_json
                        ELSE dream_runs.session_watermarks_json
                    END,
                    turns_scanned = excluded.turns_scanned,
                    proposals_created = excluded.proposals_created,
                    notes = excluded.notes,
                    completed_at = excluded.completed_at",
                params![
                    run_id,
                    env.scope_id,
                    mode,
                    status,
                    executor,
                    lease_expires_at,
                    sessions_json,
                    watermarks_json,
                    turns_scanned,
                    proposals_created,
                    notes,
                    started_at,
                    completed_at,
                ],
            )?;
            if status == "completed" {
                for (sid, max_turn) in session_watermarks {
                    tx.execute(
                        "UPDATE transcript_sessions
                         SET dreamed_up_to_turn = CASE WHEN dreamed_up_to_turn < ?2 THEN ?2 ELSE dreamed_up_to_turn END
                         WHERE session_id = ?1",
                        params![sid, max_turn],
                    )?;
                }
            }
        }
        OpPayload::ScopeMerged {
            from_scope,
            to_scope,
            ..
        } => {
            if !from_scope.is_empty() && !to_scope.is_empty() && from_scope != to_scope {
                for table in [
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
                ] {
                    let sql = format!("UPDATE {} SET scope_id = ?2 WHERE scope_id = ?1", table);
                    tx.execute(&sql, params![from_scope, to_scope])?;
                }
            }
        }
        OpPayload::DailyNoteUpsert {
            date,
            headline,
            summary,
            user_notes,
            highlights,
            tags,
            timestamp,
        } => {
            let existing_res = tx.query_row(
                "SELECT hlc_sort FROM daily_notes WHERE date = ?1",
                [date],
                |r| r.get(0),
            );
            let existing: Option<String> = existing_res.optional()?;
            if existing.as_deref().map(|old| hlc_sort.as_str() >= old).unwrap_or(true) {
                let highlights_json = serde_json::to_string(highlights)?;
                let tags_json = serde_json::to_string(tags)?;
                let rev = compute_revision(&[
                    date,
                    headline,
                    summary,
                    user_notes,
                    &highlights_json,
                    &tags_json,
                ]);
                tx.execute(
                    "INSERT INTO daily_notes(
                        date, scope_id, headline, summary, user_notes,
                        highlights_json, tags_json, revision, hlc_sort, updated_at
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                     ON CONFLICT(date) DO UPDATE SET
                        scope_id = excluded.scope_id,
                        headline = excluded.headline,
                        summary = excluded.summary,
                        user_notes = excluded.user_notes,
                        highlights_json = excluded.highlights_json,
                        tags_json = excluded.tags_json,
                        revision = excluded.revision,
                        hlc_sort = excluded.hlc_sort,
                        updated_at = excluded.updated_at",
                    params![
                        date,
                        &env.scope_id,
                        headline,
                        summary,
                        user_notes,
                        highlights_json,
                        tags_json,
                        rev,
                        hlc_sort,
                        timestamp,
                    ],
                )?;
            }
        }
    }

    Ok(())
}

/// Apply a batch of ops in a single transaction, deduplicating FTS reindexing across all indexed entity tables.
pub fn apply_ops_batch_in_tx(tx: &Transaction<'_>, ops: &[OpEnvelope]) -> Result<()> {
    let _ = apply_ops_batch_in_tx_with_store(tx, ops, None)?;
    Ok(())
}

pub fn apply_ops_batch_in_tx_with_store(
    tx: &Transaction<'_>,
    ops: &[OpEnvelope],
    store_dir: Option<&Path>,
) -> Result<PurgeFilePlan> {
    let mut dirty = DirtyFts::default();
    for env in ops {
        apply_op_in_tx(tx, env, store_dir, &mut dirty)?;
    }
    for mem_id in dirty.memories {
        reindex_memory_fts(tx, &mem_id)?;
    }
    for ws_id in dirty.workstreams {
        reindex_workstream_fts(tx, &ws_id)?;
    }
    for (ws_id, name) in dirty.workstream_refs {
        reindex_workstream_ref_fts(tx, &ws_id, &name)?;
    }
    for lrn_id in dirty.learnings {
        reindex_learning_fts(tx, &lrn_id)?;
    }
    for turn_id in dirty.transcript_turns {
        reindex_transcript_turn_fts(tx, &turn_id)?;
    }
    Ok(dirty.purge_plan)
}

pub(crate) fn cap_chars(s: &str, max_chars: usize) -> &str {
    if s.len() <= max_chars {
        return s;
    }
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}

pub fn reindex_workstream_fts(tx: &Transaction<'_>, ws_id: &str) -> Result<()> {
    tx.execute("DELETE FROM workstreams_fts WHERE workstream_id = ?1", [ws_id])?;
    let row_res = tx.query_row(
        "SELECT slug, title, goal, cautions_json, decisions_json, blockers_json, open_questions_json,
                next_steps_json, touched_files_json, current_state, deleted
         FROM workstreams WHERE id = ?1",
        [ws_id],
        |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
                r.get(8)?,
                r.get(9)?,
                r.get(10)?,
            ))
        },
    );
    let row: Option<(
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        i64,
    )> = row_res.optional()?;
    let Some((slug, title, goal, caut, dec, blk, oq, ns, tf, state, deleted)) = row else {
        return Ok(());
    };
    if deleted != 0 {
        return Ok(());
    }
    let structured = format!("{} {} {} {} {} {}", caut, dec, blk, oq, ns, tf);
    tx.execute(
        "INSERT INTO workstreams_fts(workstream_id, slug_tok, title_tok, goal_tok, structured_tok, state_tok)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            ws_id,
            tokenize_to_fts_string(&slug),
            tokenize_to_fts_string(&title),
            tokenize_to_fts_string(&goal),
            tokenize_to_fts_string(&structured),
            tokenize_to_fts_string(cap_chars(&state, 24_000)),
        ],
    )?;
    Ok(())
}

/// Verify BLAKE3 hash of a zstd-compressed transcript chunk, decompress its JSONL turns,
/// and upsert them into `transcript_turns`. Returns the list of turn IDs needing FTS reindexing.
pub(crate) fn index_transcript_chunk_bytes(
    tx: &Transaction<'_>,
    compressed: &[u8],
    expected_blake3: &str,
) -> Result<Vec<String>> {
    let actual_hash = blake3::hash(compressed).to_hex().to_string();
    if actual_hash != expected_blake3 {
        return Err(anyhow!(
            "corrupt transcript chunk: expected {}, got {}",
            expected_blake3,
            actual_hash
        ));
    }
    let raw = zstd::decode_all(compressed).context("decompress transcript chunk")?;
    let text = String::from_utf8(raw)?;
    let mut turn_ids = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let turn: TranscriptTurn = serde_json::from_str(line)?;
        let tc_json = serde_json::to_string(&turn.tool_calls)?;
        let sig_json = serde_json::to_string(&turn.signal_tags)?;
        tx.execute(
            "INSERT OR REPLACE INTO transcript_turns(turn_id, session_id, workstream_id, host,
                turn_index, source_seq, role, phase, timestamp, content, tool_calls_json,
                signal_tags_json, redacted, char_len)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                turn.turn_id,
                turn.session_id,
                turn.workstream_id,
                turn.host,
                turn.turn_index,
                turn.source_seq,
                turn.role,
                turn.phase,
                turn.timestamp,
                turn.content,
                tc_json,
                sig_json,
                i64::from(turn.redacted),
                turn.char_len,
            ],
        )?;
        turn_ids.push(turn.turn_id);
    }
    Ok(turn_ids)
}

pub fn reindex_workstream_ref_fts(tx: &Transaction<'_>, ws_id: &str, name: &str) -> Result<()> {
    let row_res = tx.query_row(
        "SELECT id, name, description, content_md FROM workstream_refs WHERE workstream_id = ?1 AND name = ?2",
        params![ws_id, name],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    );
    let row: Option<(String, String, String, String)> = row_res.optional()?;
    let Some((ref_id, r_name, desc, content)) = row else {
        return Ok(());
    };
    tx.execute("DELETE FROM workstream_refs_fts WHERE ref_id = ?1", [&ref_id])?;
    tx.execute(
        "INSERT INTO workstream_refs_fts(ref_id, workstream_id, name_tok, desc_tok, body_tok)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            ref_id,
            ws_id,
            tokenize_to_fts_string(&r_name),
            tokenize_to_fts_string(&desc),
            tokenize_to_fts_string(cap_chars(&content, 20_000)),
        ],
    )?;
    Ok(())
}

pub fn reindex_learning_fts(tx: &Transaction<'_>, learning_id: &str) -> Result<()> {
    tx.execute("DELETE FROM learnings_fts WHERE learning_id = ?1", [learning_id])?;
    let row_res = tx.query_row(
        "SELECT COALESCE(external_dl_id, ''), pattern_key, source_slug, summary, details || ' ' || why_reusable
         FROM learnings WHERE id = ?1",
        [learning_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    );
    let row: Option<(String, String, String, String, String)> = row_res.optional()?;
    let Some((dl_id, pattern_key, slug, summary, details)) = row else {
        return Ok(());
    };
    tx.execute(
        "INSERT INTO learnings_fts(learning_id, dl_id_tok, pattern_tok, slug_tok, summary_tok, details_tok)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            learning_id,
            tokenize_to_fts_string(&dl_id),
            tokenize_to_fts_string(&pattern_key),
            tokenize_to_fts_string(&slug),
            tokenize_to_fts_string(&summary),
            tokenize_to_fts_string(cap_chars(&details, 12_000)),
        ],
    )?;
    Ok(())
}

/// Re-tokenize a single memory row + its active aliases/symbols/files into `memories_fts`.
pub fn reindex_memory_fts(tx: &Transaction<'_>, memory_id: &str) -> Result<()> {
    tx.execute("DELETE FROM memories_fts WHERE memory_id = ?1", [memory_id])?;

    let row_res = tx.query_row(
        "SELECT key, title, pattern_key, description, body, deleted FROM memories WHERE id = ?1",
        [memory_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
    );
    let row: Option<(String, String, String, String, String, i64)> = row_res.optional()?;

    let Some((key, title, pattern_key, description, body, deleted)) = row else {
        return Ok(());
    };
    if deleted != 0 {
        return Ok(());
    }

    let mut aliases = Vec::new();
    let mut symbols = Vec::new();
    {
        let mut stmt = tx.prepare(
            "SELECT field, value FROM memory_set_items WHERE memory_id = ?1 AND deleted = 0",
        )?;
        let rows = stmt.query_map([memory_id], map_string_pair_row)?;
        for r in rows {
            let (field, val) = r?;
            match field.as_str() {
                "aliases" | "tags" => aliases.push(val),
                "related_symbols" | "related_files" => symbols.push(val),
                _ => {}
            }
        }
    }

    tx.execute(
        "INSERT INTO memories_fts(memory_id, key_tok, title_tok, pattern_tok, aliases_tok, symbols_tok, desc_tok, body_tok)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            memory_id,
            tokenize_to_fts_string(&key),
            tokenize_to_fts_string(&title),
            tokenize_to_fts_string(&pattern_key),
            tokenize_to_fts_string(&aliases.join(" ")),
            tokenize_to_fts_string(&symbols.join(" ")),
            tokenize_to_fts_string(&description),
            tokenize_to_fts_string(&body),
        ],
    )?;

    Ok(())
}

struct ExistingMemoryRow {
    id: String,
    title: String,
    layer: String,
    status: String,
    description: String,
    body: String,
    pattern_key: String,
    last_updated_at: String,
    body_base_op_id: String,
    conflict_branches_json: String,
    revision: String,
    hlc_sort: String,
}

fn map_existing_memory_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ExistingMemoryRow> {
    Ok(ExistingMemoryRow {
        id: r.get(0)?,
        title: r.get(1)?,
        layer: r.get(2)?,
        status: r.get(3)?,
        description: r.get(4)?,
        body: r.get(5)?,
        pattern_key: r.get(6)?,
        last_updated_at: r.get(7)?,
        body_base_op_id: r.get(8)?,
        conflict_branches_json: r.get(9)?,
        revision: r.get(10)?,
        hlc_sort: r.get(11)?,
    })
}

#[allow(clippy::too_many_arguments)]
fn compute_memory_content_revision(
    key: &str,
    title: &str,
    layer: &str,
    status: &str,
    description: &str,
    body: &str,
    pattern_key: &str,
    last_updated_at: &str,
) -> String {
    compute_revision(&[
        key,
        title,
        layer,
        status,
        description,
        body,
        pattern_key,
        last_updated_at,
    ])
}

#[allow(clippy::too_many_arguments)]
fn compute_memory_revision(
    key: &str,
    title: &str,
    layer: &str,
    status: &str,
    description: &str,
    body: &str,
    pattern_key: &str,
    last_updated_at: &str,
    conflict_branches_json: &str,
) -> String {
    if conflict_branches_json == "[]" {
        compute_memory_content_revision(
            key,
            title,
            layer,
            status,
            description,
            body,
            pattern_key,
            last_updated_at,
        )
    } else {
        compute_revision(&[
            key,
            title,
            layer,
            status,
            description,
            body,
            pattern_key,
            last_updated_at,
            conflict_branches_json,
        ])
    }
}

fn map_string_col0(r: &rusqlite::Row<'_>) -> rusqlite::Result<String> {
    r.get(0)
}

fn replica_from_hlc_sort(hlc_sort: &str) -> &str {
    hlc_sort.splitn(3, '-').nth(2).unwrap_or("")
}

fn push_conflict_branch(branches: &mut Vec<MemoryConflictBranch>, branch: MemoryConflictBranch) {
    if !branches.iter().any(|b| b.hlc_sort == branch.hlc_sort && b.op_id == branch.op_id) {
        branches.push(branch);
        branches.sort_by(|a, b| a.hlc_sort.cmp(&b.hlc_sort).then_with(|| a.op_id.cmp(&b.op_id)));
    }
}

fn split_h2_sections(md: &str) -> Option<(String, BTreeMap<String, String>)> {
    let mut preamble = Vec::new();
    let mut sections: BTreeMap<String, String> = BTreeMap::new();
    let mut cur_heading: Option<String> = None;
    let mut cur_lines: Vec<&str> = Vec::new();
    for line in md.lines() {
        if line.starts_with("## ") {
            if let Some(h) = cur_heading.take() {
                if sections.insert(h, cur_lines.join("\n").trim().to_string()).is_some() {
                    return None;
                }
                cur_lines.clear();
            }
            cur_heading = Some(line.trim().to_string());
        } else if cur_heading.is_some() {
            cur_lines.push(line);
        } else {
            preamble.push(line);
        }
    }
    if let Some(h) = cur_heading {
        if sections.insert(h, cur_lines.join("\n").trim().to_string()).is_some() {
            return None;
        }
    }
    Some((preamble.join("\n").trim().to_string(), sections))
}

/// Deterministic order-independent merge for two concurrent Markdown bodies.
/// Succeeds ONLY when merge is mathematically unambiguous without ancestor text:
/// (1) one body is a strict prefix/append of the other, OR
/// (2) both bodies have unique `## ` sections, identical preambles, and all overlapping `## ` headings match identically.
fn try_merge_disjoint_markdown(a: &str, b: &str) -> Option<String> {
    let at = a.trim();
    let bt = b.trim();
    if at.starts_with(bt) {
        return Some(at.to_string());
    }
    if bt.starts_with(at) {
        return Some(bt.to_string());
    }
    let (pre_a, sec_a) = split_h2_sections(at)?;
    let (pre_b, sec_b) = split_h2_sections(bt)?;
    if sec_a.is_empty() || sec_b.is_empty() || pre_a != pre_b {
        return None;
    }
    let mut merged = sec_a;
    for (k, v) in sec_b {
        if let Some(existing) = merged.get(&k) {
            if existing != &v {
                return None;
            }
        } else {
            merged.insert(k, v);
        }
    }
    let mut parts = Vec::new();
    if !pre_a.is_empty() {
        parts.push(pre_a);
    }
    for (h, content) in merged {
        parts.push(format!("{}\n\n{}", h, content));
    }
    Some(parts.join("\n\n"))
}

fn map_string_pair_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, String)> {
    Ok((r.get(0)?, r.get(1)?))
}

fn map_i64_col0(r: &rusqlite::Row<'_>) -> rusqlite::Result<i64> {
    r.get(0)
}

pub fn reindex_transcript_turn_fts(tx: &Transaction<'_>, turn_id: &str) -> Result<()> {
    tx.execute("DELETE FROM transcript_turns_fts WHERE turn_id = ?1", [turn_id])?;
    let row_res = tx.query_row(
        "SELECT session_id, role, content, signal_tags_json FROM transcript_turns WHERE turn_id = ?1",
        [turn_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    );
    let row: Option<(String, String, String, String)> = row_res.optional()?;
    let Some((session_id, role, content, signal_tags_json)) = row else {
        return Ok(());
    };
    tx.execute(
        "INSERT INTO transcript_turns_fts(turn_id, session_id, role, content_tok, signal_tok)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            turn_id,
            session_id,
            role,
            tokenize_to_fts_string(cap_chars(&content, 16_000)),
            tokenize_to_fts_string(&signal_tags_json),
        ],
    )?;
    Ok(())
}

pub fn safe_transcript_blob_path(root: &Path, rel: &str) -> Option<PathBuf> {
    if rel.is_empty() || rel.contains('\0') || rel.contains('\\') {
        return None;
    }
    let p = Path::new(rel);
    let mut parts = Vec::new();
    for comp in p.components() {
        match comp {
            Component::Normal(seg) => parts.push(seg),
            _ => return None,
        }
    }
    if parts.len() < 3 || parts[0] != "blobs" || parts[1] != "transcripts" {
        return None;
    }
    Some(root.join(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cap_chars_handles_ascii_and_multibyte_boundaries() {
        assert_eq!(cap_chars("hello", 10), "hello");
        // Byte len (6) > max_chars (4), but char count (2) <= max_chars (4) -> returns full str
        assert_eq!(cap_chars("€€", 4), "€€");
        // Multi-byte UTF-8 truncated cleanly at char boundary
        assert_eq!(cap_chars("€£¥₩αβ", 2), "€£");
    }

    #[test]
    fn disjoint_markdown_merge_and_conflict_branch_ordering() {
        assert_eq!(replica_from_hlc_sort("0000000000000100-00000001-rep_a"), "rep_a");
        assert_eq!(replica_from_hlc_sort("invalid"), "");

        // Strict append (symmetric)
        assert_eq!(
            try_merge_disjoint_markdown("Base", "Base\nExtra").as_deref(),
            Some("Base\nExtra")
        );
        assert_eq!(
            try_merge_disjoint_markdown("Base\nExtra", "Base").as_deref(),
            Some("Base\nExtra")
        );

        // Disjoint ## sections with identical preamble & shared section
        let a = "Intro\n\n## Alpha\nKeep\n\n## Beta\nFrom A";
        let b = "Intro\n\n## Alpha\nKeep\n\n## Gamma\nFrom B";
        let m_ab = try_merge_disjoint_markdown(a, b).unwrap();
        let m_ba = try_merge_disjoint_markdown(b, a).unwrap();
        assert_eq!(m_ab, m_ba);
        assert!(m_ab.contains("## Beta\n\nFrom A"));
        assert!(m_ab.contains("## Gamma\n\nFrom B"));

        // Disjoint sections without preamble
        assert_eq!(
            try_merge_disjoint_markdown("## Alpha\n1", "## Beta\n2").unwrap(),
            "## Alpha\n\n1\n\n## Beta\n\n2"
        );

        // Colliding shared section, duplicate heading, or missing sections -> None (preserves conflict branch!)
        assert_eq!(
            try_merge_disjoint_markdown("## Limits\nMax 180ms", "## Limits\nMax 150ms"),
            None
        );
        assert_eq!(
            try_merge_disjoint_markdown("## Dup\n1\n\n## Dup\n2\n\n## Tail\n3", "## Other\n4"),
            None
        );
        assert_eq!(
            try_merge_disjoint_markdown("## Head\n1\n\n## Dup\n2\n\n## Dup\n3", "## Other\n4"),
            None
        );
        assert_eq!(try_merge_disjoint_markdown("Plain A", "Plain B"), None);

        // Dedup & sort conflict branches (including same hlc_sort tie-break on op_id)
        let mut branches = Vec::new();
        let b2 = MemoryConflictBranch {
            op_id: "r2".into(),
            replica_id: "rep_b".into(),
            hlc_sort: "0002-0-rep_b".into(),
            base_op_id: "r0".into(),
            updated_at: "t2".into(),
            title: "T".into(),
            description: "D".into(),
            body: "B2".into(),
        };
        let b1 = MemoryConflictBranch {
            op_id: "r1".into(),
            replica_id: "rep_a".into(),
            hlc_sort: "0001-0-rep_a".into(),
            base_op_id: "r0".into(),
            updated_at: "t1".into(),
            title: "T".into(),
            description: "D".into(),
            body: "B1".into(),
        };
        let b1_tie = MemoryConflictBranch {
            op_id: "r0".into(),
            ..b1.clone()
        };
        push_conflict_branch(&mut branches, b2.clone());
        push_conflict_branch(&mut branches, b1.clone());
        push_conflict_branch(&mut branches, b1);
        push_conflict_branch(&mut branches, b1_tie);
        assert_eq!(branches.len(), 3);
        assert_eq!(branches[0].op_id, "r0");
        assert_eq!(branches[1].op_id, "r1");

        // safe_transcript_blob_path blocks traversal, absolute paths, NUL, backslash, and non-transcript prefixes
        let root = Path::new("/tmp/cf-store");
        assert_eq!(
            safe_transcript_blob_path(root, "blobs/transcripts/s1/c1.zst"),
            Some(root.join("blobs/transcripts/s1/c1.zst"))
        );
        for bad in [
            "",
            "blobs/transcripts/s1/c1\0.zst",
            "blobs\\transcripts\\s1\\c1.zst",
            "/etc/passwd",
            "blobs/transcripts/../../config.toml",
            "blobs/other/x.zst",
            "blobs/transcripts",
        ] {
            assert_eq!(safe_transcript_blob_path(root, bad), None, "expected None for {bad:?}");
        }
        assert!(format!("{:?}", PurgeFilePlan::default()).contains("PurgeFilePlan"));
    }
}
