use super::row_mappers::*;
use super::*;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkstreamSummary {
    pub id: String,
    pub scope_id: String,
    pub slug: String,
    pub title: String,
    pub status: String,
    pub goal: String,
    pub repo_refs: Vec<String>,
    pub revision: String,
    pub created_at: String,
    pub updated_at: String,
    pub refs_count: i64,
    pub open_todos_count: i64,
    #[serde(default)]
    pub done_todos_count: i64,
    #[serde(default)]
    pub blocked_todos_count: i64,
    #[serde(default)]
    pub cautions_count: i64,
    #[serde(default)]
    pub caution_preview: String,
    #[serde(default)]
    pub blockers_count: i64,
    #[serde(default)]
    pub blocker_preview: String,
    #[serde(default)]
    pub next_step_preview: String,
    #[serde(default)]
    pub stage_preview: String,
    #[serde(default)]
    pub latest_milestone: String,
    #[serde(default)]
    pub latest_milestone_at: Option<String>,
    pub state_bytes: i64,
    pub has_canvas: bool,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_workstream_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_todo_id: Option<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub child_workstreams_count: i64,
    #[serde(default)]
    pub active_children_count: i64,
    #[serde(default)]
    pub ready_children_count: i64,
    #[serde(default)]
    pub waiting_children_count: i64,
    #[serde(default)]
    pub done_children_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkstreamRefMeta {
    pub id: String,
    pub workstream_id: String,
    pub name: String,
    pub description: String,
    pub kind: String,
    pub content_bytes: i64,
    pub created_at: String,
    pub updated_at: String,
}

pub(super) fn load_workstream_id_aliases_in_conn(
    conn: &Connection,
) -> Result<std::collections::BTreeMap<String, String>> {
    let mut stmt = conn.prepare("SELECT alias_id, canonical_id FROM workstream_id_aliases")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut out = std::collections::BTreeMap::new();
    for pair in rows {
        let (alias, canon) = pair?;
        out.insert(alias, canon);
    }
    Ok(out)
}

pub(super) fn get_workstream_in_conn(
    conn: &Connection,
    id_or_slug: &str,
) -> Result<Option<Workstream>> {
    let resolved_id = crate::apply::resolve_workstream_canonical_id(conn, id_or_slug)?;
    let mut ws = conn
        .query_row(
            "SELECT id, scope_id, slug, title, status, goal, current_state,
                    decisions_json, blockers_json, open_questions_json, next_steps_json,
                    touched_files_json, provenance_json, repo_refs_json,
                    canvas_layout_json, revision, created_at, updated_at, cautions_json
             FROM workstreams
             WHERE deleted = 0 AND (id = ?1 OR slug = ?2)",
            params![resolved_id, id_or_slug],
            map_workstream_row,
        )
        .optional()?;
    if let Some(ref mut w) = ws {
        let aliases = load_workstream_id_aliases_in_conn(conn)?;
        crate::workstream_dag::canonicalize_workstream_dag_refs(w, &aliases);
    }
    Ok(ws)
}

impl Store {
    /// Scope-level fallback for fresh Git worktrees and unbound first-mutation nudges:
    /// returns up to `limit` recently updated active workstreams matching `scope_id` or sharing
    /// the workspace repo name in `repo_refs`.
    pub fn list_recent_workstreams_for_scope(
        &self,
        scope_id: &str,
        cwd: &str,
        limit: usize,
    ) -> Result<Vec<Workstream>> {
        if scope_id.trim().is_empty() || scope_id == DEFAULT_SCOPE_ID {
            return Ok(Vec::new());
        }
        let all = self.list_workstreams(Some("active"), &ScopeFilter::All)?;
        let repo_hint = scope_id
            .rsplit('/')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        let cwd_lower = cwd.to_ascii_lowercase();
        let mut matched: Vec<(bool, Workstream)> = Vec::new();
        for w in all {
            let cwd_ref_match = !cwd_lower.is_empty()
                && w.repo_refs.iter().any(|r| {
                    let rl = r.trim().trim_end_matches('/').to_ascii_lowercase();
                    !rl.is_empty() && (cwd_lower == rl || cwd_lower.starts_with(&format!("{}/", rl)))
                });
            let scope_match = w.scope_id == scope_id;
            let personal_ref_match = w.scope_id == DEFAULT_SCOPE_ID
                && (cwd_ref_match
                    || (!repo_hint.is_empty()
                        && w.repo_refs
                            .iter()
                            .any(|r| r.to_ascii_lowercase().contains(&repo_hint))));
            if scope_match || personal_ref_match {
                matched.push((cwd_ref_match, w));
            }
        }
        matched.sort_by(|a, b| b.0.cmp(&a.0));
        Ok(matched.into_iter().take(limit).map(|(_, w)| w).collect())
    }

    /// Return `(total_chars, first_user_preview, last_assistant_preview)` for a Layer 0 transcript
    /// session so `/chaosfold-dream` never overlooks high-density open discussions with `signal_count == 0`.

    pub fn list_workstream_id_aliases(&self) -> Result<std::collections::BTreeMap<String, String>> {
        let conn = self.open_read_conn()?;
        load_workstream_id_aliases_in_conn(&conn)
    }

    pub fn get_workstream_by_id_or_slug(&self, id_or_slug: &str) -> Result<Option<Workstream>> {
        self.with_read_snapshot(|conn| get_workstream_in_conn(conn, id_or_slug))
    }

    pub fn list_workstreams(&self, status: Option<&str>, scope: &ScopeFilter) -> Result<Vec<Workstream>> {
        self.with_read_snapshot(|conn| {
            let mut sql = String::from(
                "SELECT id, scope_id, slug, title, status, goal, current_state,
                        decisions_json, blockers_json, open_questions_json, next_steps_json,
                        touched_files_json, provenance_json, repo_refs_json,
                        canvas_layout_json, revision, created_at, updated_at, cautions_json
                 FROM workstreams WHERE deleted = 0",
            );
            let mut dyn_params: Vec<rusqlite::types::Value> = Vec::new();
            if let Some(st) = status {
                sql.push_str(" AND status = ?");
                dyn_params.push(st.to_string().into());
            }
            push_scope_sql(&mut sql, &mut dyn_params, "scope_id", scope);
            sql.push_str(
                " ORDER BY MAX(
                    updated_at,
                    COALESCE((SELECT MAX(t.updated_at) FROM todos t WHERE t.deleted = 0 AND t.workstream_id = workstreams.id), ''),
                    COALESCE((SELECT MAX(te.timestamp) FROM timeline_events te WHERE te.workstream_id = workstreams.id AND te.kind != 'stage_transition'), ''),
                    COALESCE((SELECT MAX(r.updated_at) FROM workstream_refs r WHERE r.workstream_id = workstreams.id), '')
                ) DESC, slug ASC",
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(dyn_params), map_workstream_row)?;
            let mut out = rows.collect::<rusqlite::Result<Vec<_>>>()?;
            let aliases = load_workstream_id_aliases_in_conn(conn)?;
            if !aliases.is_empty() {
                for w in &mut out {
                    crate::workstream_dag::canonicalize_workstream_dag_refs(w, &aliases);
                }
            }
            out.sort_by(|a, b| b.pinned.cmp(&a.pinned));
            Ok(out)
        })
    }

    pub fn list_workstream_refs(&self, workstream_id: &str) -> Result<Vec<WorkstreamRef>> {
        self.with_read_snapshot(|conn| {
            let canon_ws = crate::apply::resolve_workstream_canonical_id(conn, workstream_id)?;
            let mut stmt = conn.prepare(
                "SELECT r.id, r.workstream_id, r.name, r.description, r.kind, r.content_md, r.metadata_json, r.created_at, r.updated_at
                 FROM workstream_refs r
                 JOIN workstreams w ON w.id = r.workstream_id AND w.deleted = 0
                 WHERE r.workstream_id = ?1
                 ORDER BY r.name ASC")?;
            let rows = stmt.query_map([&canon_ws], map_workstream_ref_row)?;
            rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
        })
    }

    pub fn list_workstream_summaries(
        &self,
        status: Option<&str>,
        scope: &ScopeFilter,
    ) -> Result<Vec<WorkstreamSummary>> {
        self.with_read_snapshot(|conn| {
            let mut sql = String::from(
                "SELECT w.id, w.scope_id, w.slug, w.title, w.status, w.goal, w.repo_refs_json,
                        w.revision, w.created_at,
                        MAX(
                            w.updated_at,
                            COALESCE((SELECT MAX(t.updated_at) FROM todos t WHERE t.deleted = 0 AND t.workstream_id = w.id), ''),
                            COALESCE((SELECT MAX(te.timestamp) FROM timeline_events te WHERE te.workstream_id = w.id AND te.kind != 'stage_transition'), ''),
                            COALESCE((SELECT MAX(r.updated_at) FROM workstream_refs r WHERE r.workstream_id = w.id), '')
                        ) AS last_activity_at,
                        (SELECT COUNT(*) FROM workstream_refs r WHERE r.workstream_id = w.id) AS refs_cnt,
                        (SELECT COUNT(*) FROM todos t WHERE t.deleted = 0 AND t.workstream_id = w.id AND t.status NOT IN ('done', 'cancelled')) AS open_todos_cnt,
                        (SELECT COUNT(*) FROM todos t WHERE t.deleted = 0 AND t.workstream_id = w.id AND t.status = 'done') AS done_todos_cnt,
                        (SELECT COUNT(*) FROM todos t WHERE t.deleted = 0 AND t.workstream_id = w.id AND t.status = 'blocked') AS blocked_todos_cnt,
                        w.blockers_json,
                        w.next_steps_json,
                        w.current_state,
                        (SELECT te.summary FROM timeline_events te WHERE te.workstream_id = w.id AND te.kind != 'stage_transition' ORDER BY te.timestamp DESC LIMIT 1) AS latest_ms,
                        (SELECT te.timestamp FROM timeline_events te WHERE te.workstream_id = w.id AND te.kind != 'stage_transition' ORDER BY te.timestamp DESC LIMIT 1) AS latest_ms_at,
                        LENGTH(w.current_state) AS state_bytes,
                        CASE WHEN w.canvas_layout_json IS NOT NULL AND w.canvas_layout_json != '{}' AND w.canvas_layout_json != '' THEN 1 ELSE 0 END AS has_canvas,
                        w.cautions_json,
                        w.provenance_json
                 FROM workstreams w WHERE w.deleted = 0",
            );
            let mut dyn_params: Vec<rusqlite::types::Value> = Vec::new();
            if let Some(st) = status.filter(|s| !s.is_empty()) {
                sql.push_str(" AND w.status = ?");
                dyn_params.push(st.to_string().into());
            }
            push_scope_sql(&mut sql, &mut dyn_params, "w.scope_id", scope);
            sql.push_str(" ORDER BY last_activity_at DESC, w.slug ASC");
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(
                rusqlite::params_from_iter(dyn_params),
                map_workstream_summary_row)?;
            let mut out: Vec<WorkstreamSummary> = rows.collect::<rusqlite::Result<Vec<_>>>()?;
            enrich_workstream_summary_dag_stats(conn, &mut out)?;
            out.sort_by(|a, b| b.pinned.cmp(&a.pinned));
            Ok(out)
        })
    }

    /// Return up to `limit` most recent unreviewed (`status IN ('inbox', 'new')`) `correction` / `pitfall`
    /// learnings linked to `ws_id` or `ws_slug` as a zero-latency bridge before `chaosfold dream` runs.
    pub fn list_workstream_pending_corrections(
        &self,
        ws_id: &str,
        ws_slug: &str,
        limit: usize,
    ) -> Result<Vec<LearningRecord>> {
        self.with_read_snapshot(|conn| {
            let canon_ws = crate::apply::resolve_workstream_canonical_id(conn, ws_id)?;
            let cap = limit.clamp(1, 20) as i64;
            let sql = format!(
                "SELECT id, scope_id, external_dl_id, timestamp, source_workstream_id, source_slug,
                        source_sections, learning_type, pattern_key, summary, details, why_reusable,
                        suggested_targets_json, related_files_json, see_also, status, promoted_memory_ids_json
                 FROM learnings
                 WHERE {}
                   AND learning_type IN ('correction', 'pitfall')
                   AND (source_workstream_id = ?1 OR (?2 != '' AND source_slug = ?2))
                 ORDER BY timestamp DESC
                 LIMIT ?3",
                crate::schema::UNREVIEWED_LEARNING_STATUS_SQL
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params![canon_ws, ws_slug.trim(), cap], map_learning_row)?;
            rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
        })
    }

    pub fn search_workstream_refs(
        &self,
        workstream_id: &str,
        query: Option<&str>,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<WorkstreamRefMeta>, usize)> {
        self.with_read_snapshot(|conn| {
            let canon_ws = crate::apply::resolve_workstream_canonical_id(conn, workstream_id)?;
            let mut where_sql = String::from(
                "WHERE workstream_id = ? AND EXISTS (SELECT 1 FROM workstreams w WHERE w.id = workstream_refs.workstream_id AND w.deleted = 0)",
            );
            let mut base_params: Vec<rusqlite::types::Value> = vec![canon_ws.into()];
            if let Some(q) = query.filter(|s| !s.trim().is_empty()) {
                let pat = format!("%{}%", q.to_lowercase());
                where_sql.push_str(" AND (lower(name) LIKE ? OR lower(description) LIKE ?)");
                base_params.push(pat.clone().into());
                base_params.push(pat.into());
            }
            let count_sql = format!("SELECT COUNT(*) FROM workstream_refs {}", where_sql);
            let total: i64 = conn.query_row(
                &count_sql,
                rusqlite::params_from_iter(base_params.clone()),
                map_i64_col0)?;
            let mut list_params = base_params;
            list_params.push((limit.clamp(1, 200) as i64).into());
            list_params.push((offset as i64).into());
            let list_sql = format!(
                "SELECT id, workstream_id, name, description, kind, LENGTH(content_md), created_at, updated_at
                 FROM workstream_refs {} ORDER BY updated_at DESC, name ASC LIMIT ? OFFSET ?",
                where_sql
            );
            let mut stmt = conn.prepare(&list_sql)?;
            let rows = stmt.query_map(
                rusqlite::params_from_iter(list_params),
                map_workstream_ref_meta_row)?;
            let items = rows.collect::<rusqlite::Result<Vec<_>>>()?;
            Ok((items, total.max(0) as usize))
        })
    }

    pub fn get_workstream_ref(&self, workstream_id: &str, ref_id_or_name: &str) -> Result<Option<WorkstreamRef>> {
        self.with_read_snapshot(|conn| {
            let canon_ws = crate::apply::resolve_workstream_canonical_id(conn, workstream_id)?;
            conn.query_row(
                "SELECT r.id, r.workstream_id, r.name, r.description, r.kind, r.content_md, r.metadata_json, r.created_at, r.updated_at
                 FROM workstream_refs r
                 JOIN workstreams w ON w.id = r.workstream_id AND w.deleted = 0
                 WHERE r.workstream_id = ?1
                   AND (r.id = ?2 OR r.name = ?2)",
                params![canon_ws, ref_id_or_name],
                map_workstream_ref_row,
            )
            .optional()
            .map_err(Into::into)
        })
    }

    /// Look up any workstream reference directly by its `ref_*` ID across all workstreams
    /// (read-only; returns `(workstream_slug, WorkstreamRef)` without requiring session bind).
    pub fn get_workstream_ref_by_id(&self, ref_id: &str) -> Result<Option<(String, WorkstreamRef)>> {
        let conn = self.open_read_conn()?;
        let res = conn.query_row(
            "SELECT r.id, r.workstream_id, r.name, r.description, r.kind, r.content_md,
                    r.metadata_json, r.created_at, r.updated_at, w.slug
             FROM workstream_refs r
             JOIN workstreams w ON w.id = r.workstream_id
             WHERE r.id = ?1 AND w.deleted = 0",
            [ref_id],
            |r| {
                let wr = map_workstream_ref_row(r)?;
                let slug: String = r.get(9)?;
                Ok((slug, wr))
            },
        );
        let row = res.optional()?;
        Ok(row)
    }
}

fn clean_preview_line(raw: &str, max_chars: usize) -> String {
    let trimmed = raw
        .trim()
        .trim_start_matches(|c: char| matches!(c, '#' | '-' | '*' | '>' | ' '))
        .replace("**", "")
        .replace('`', "");
    let compact = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: String = compact.chars().take(max_chars).collect();
    if compact.chars().count() > max_chars {
        out.push('…');
    }
    out
}

fn first_preview_item(items: &[String]) -> String {
    items
        .iter()
        .map(|s| clean_preview_line(s, 140))
        .find(|s| !s.is_empty())
        .unwrap_or_default()
}

fn extract_stage_preview(current_state: &str) -> String {
    let mut in_status = false;
    let mut fallback = String::new();
    for raw_line in current_state.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed == "---" {
            continue;
        }
        if trimmed.starts_with('#') {
            let lower = trimmed.to_lowercase();
            in_status = lower.contains("status") || lower.contains("current");
            continue;
        }
        let cleaned = clean_preview_line(trimmed, 140);
        if cleaned.is_empty() {
            continue;
        }
        if in_status {
            return cleaned;
        }
        if fallback.is_empty() {
            fallback = cleaned;
        }
    }
    fallback
}

fn map_workstream_summary_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<WorkstreamSummary> {
    let repos: String = r.get(6)?;
    let blockers_raw: String = r.get(14)?;
    let next_steps_raw: String = r.get(15)?;
    let current_state: String = r.get(16)?;
    let latest_ms: Option<String> = r.get(17)?;
    let latest_ms_at: Option<String> = r.get(18)?;
    let cautions_raw: String = r.get(21)?;
    let provenance_raw: String = r.get(22)?;
    let cautions: Vec<String> = serde_json::from_str(&cautions_raw).unwrap_or_default();
    let blockers: Vec<String> = serde_json::from_str(&blockers_raw).unwrap_or_default();
    let next_steps: Vec<String> = serde_json::from_str(&next_steps_raw).unwrap_or_default();
    let provenance: Value =
        serde_json::from_str(&provenance_raw).unwrap_or(Value::Object(Default::default()));
    Ok(WorkstreamSummary {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        slug: r.get(2)?,
        title: r.get(3)?,
        status: r.get(4)?,
        goal: r.get(5)?,
        repo_refs: serde_json::from_str(&repos).unwrap_or_default(),
        revision: r.get(7)?,
        created_at: r.get(8)?,
        updated_at: r.get(9)?,
        refs_count: r.get(10)?,
        open_todos_count: r.get(11)?,
        done_todos_count: r.get(12)?,
        blocked_todos_count: r.get(13)?,
        cautions_count: cautions.len() as i64,
        caution_preview: first_preview_item(&cautions),
        blockers_count: blockers.len() as i64,
        blocker_preview: first_preview_item(&blockers),
        next_step_preview: first_preview_item(&next_steps),
        stage_preview: extract_stage_preview(&current_state),
        latest_milestone: latest_ms.map(|s| clean_preview_line(&s, 140)).unwrap_or_default(),
        latest_milestone_at: latest_ms_at,
        state_bytes: r.get(19)?,
        has_canvas: r.get::<_, i64>(20)? != 0,
        pinned: kernel_core::models::extract_ws_pinned(&provenance),
        parent_workstream_id: kernel_core::models::extract_ws_parent_id(&provenance),
        parent_todo_id: kernel_core::models::extract_ws_parent_todo_id(&provenance),
        depends_on: kernel_core::models::extract_ws_depends_on(&provenance),
        child_workstreams_count: 0,
        active_children_count: 0,
        ready_children_count: 0,
        waiting_children_count: 0,
        done_children_count: 0,
    })
}

struct ChildDagMeta {
    id: String,
    status: String,
    parent_id: Option<String>,
    depends_on: Vec<String>,
    has_blockers: bool,
    ws_updated_at: String,
    last_activity_at: String,
}

#[derive(Default)]
struct ParentDagAgg {
    total: i64,
    active: i64,
    ready: i64,
    waiting: i64,
    done: i64,
    max_updated: String,
}

fn load_workstream_dag_children(
    conn: &Connection,
) -> Result<(
    std::collections::HashMap<String, String>,
    Vec<ChildDagMeta>,
    crate::workstream_dag::EffectiveWorkstreamDag,
)> {
    let mut stmt = conn.prepare(
        "SELECT w.id, w.status, w.blockers_json, w.provenance_json, w.updated_at,
                MAX(
                    w.updated_at,
                    COALESCE((SELECT MAX(t.updated_at) FROM todos t WHERE t.deleted = 0 AND t.workstream_id = w.id), ''),
                    COALESCE((SELECT MAX(te.timestamp) FROM timeline_events te WHERE te.workstream_id = w.id AND te.kind != 'stage_transition'), ''),
                    COALESCE((SELECT MAX(r.updated_at) FROM workstream_refs r WHERE r.workstream_id = w.id), '')
                )
         FROM workstreams w WHERE w.deleted = 0",
    )?;
    let mut status_by_id = std::collections::HashMap::new();
    let mut metas = Vec::new();
    let iter = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
        ))
    })?;
    for item in iter {
        let (id, status, blockers_raw, prov_raw, ws_updated_at, last_activity_at) = item?;
        let blockers: Vec<String> = serde_json::from_str(&blockers_raw).unwrap_or_default();
        let prov: Value =
            serde_json::from_str(&prov_raw).unwrap_or(Value::Object(Default::default()));
        status_by_id.insert(id.clone(), status.clone());
        metas.push(ChildDagMeta {
            id,
            status,
            parent_id: kernel_core::models::extract_ws_parent_id(&prov),
            depends_on: kernel_core::models::extract_ws_depends_on(&prov),
            has_blockers: !blockers.is_empty(),
            ws_updated_at,
            last_activity_at,
        });
    }
    let aliases = load_workstream_id_aliases_in_conn(conn)?;
    let dag_nodes: Vec<crate::workstream_dag::WorkstreamDagNode> = metas
        .iter()
        .map(|m| crate::workstream_dag::WorkstreamDagNode {
            id: m.id.clone(),
            parent_workstream_id: m.parent_id.clone(),
            depends_on: m.depends_on.clone(),
            updated_at: m.ws_updated_at.clone(),
        })
        .collect();
    let eff = crate::workstream_dag::project_acyclic_workstream_dag_with_aliases(&dag_nodes, &aliases);
    for m in &mut metas {
        m.parent_id = eff.parent_by_id.get(&m.id).cloned();
        m.depends_on = eff.depends_on_by_id.get(&m.id).cloned().unwrap_or_default();
    }
    Ok((status_by_id, metas, eff))
}

fn aggregate_parent_dag_stats(
    status_by_id: &std::collections::HashMap<String, String>,
    metas: Vec<ChildDagMeta>,
) -> std::collections::HashMap<String, ParentDagAgg> {
    let mut by_parent: std::collections::HashMap<String, ParentDagAgg> =
        std::collections::HashMap::new();
    for m in metas {
        let Some(pid) = m.parent_id else {
            continue;
        };
        let agg = by_parent.entry(pid).or_default();
        agg.total += 1;
        if m.last_activity_at > agg.max_updated {
            agg.max_updated = m.last_activity_at;
        }
        if kernel_core::models::is_closed_workstream_status(&m.status) {
            agg.done += 1;
        } else if m.status == "planned" {
            let deps_done = m.depends_on.iter().all(|dep| {
                status_by_id
                    .get(dep)
                    .is_some_and(|st| kernel_core::models::is_closed_workstream_status(st))
            });
            if deps_done && !m.has_blockers {
                agg.ready += 1;
            } else {
                agg.waiting += 1;
            }
        } else {
            agg.active += 1;
        }
    }
    by_parent
}

fn enrich_workstream_summary_dag_stats(
    conn: &Connection,
    rows: &mut [WorkstreamSummary],
) -> Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let (status_by_id, metas, eff) = load_workstream_dag_children(conn)?;
    let by_parent = aggregate_parent_dag_stats(&status_by_id, metas);
    for row in rows.iter_mut() {
        row.parent_workstream_id = eff.parent_by_id.get(&row.id).cloned();
        row.depends_on = eff.depends_on_by_id.get(&row.id).cloned().unwrap_or_default();
        if let Some(agg) = by_parent.get(&row.id) {
            row.child_workstreams_count = agg.total;
            row.active_children_count = agg.active;
            row.ready_children_count = agg.ready;
            row.waiting_children_count = agg.waiting;
            row.done_children_count = agg.done;
            if agg.max_updated > row.updated_at {
                row.updated_at = agg.max_updated.clone();
            }
        }
    }
    if !by_parent.is_empty() {
        rows.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.slug.cmp(&b.slug))
        });
    }
    Ok(())
}

fn map_workstream_ref_meta_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<WorkstreamRefMeta> {
    Ok(WorkstreamRefMeta {
        id: r.get(0)?,
        workstream_id: r.get(1)?,
        name: r.get(2)?,
        description: r.get(3)?,
        kind: r.get(4)?,
        content_bytes: r.get(5)?,
        created_at: r.get(6)?,
        updated_at: r.get(7)?,
    })
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_workstream_stage_and_preview_lines() {
        assert_eq!(clean_preview_line("- **Status**: `active`  now", 140), "Status: active now");
        assert!(clean_preview_line(&"a".repeat(200), 10).ends_with('…'));
        assert_eq!(first_preview_item(&["---".into(), "  ".into(), "- Ship v2".into()]), "Ship v2");
        assert_eq!(
            extract_stage_preview("\n---\n# Goal\n-\nFirst fallback line\n## Status\n- **Phase 2** live\n"),
            "Phase 2 live"
        );
        assert_eq!(extract_stage_preview("# Goal\nFallback only\nSecond line\n"), "Fallback only");
    }

}
