use super::row_mappers::*;
use super::*;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActivityItem {
    pub id: String,
    pub source_type: String, // timeline | learning | memory
    pub kind: String,
    pub timestamp: String,
    pub title: String,
    pub summary: String,
    pub entity_ref: String,
    pub workstream_slug: String,
    pub status: String,
}

/// Authoritative unpaginated timeline aggregate stats for a single workstream.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkstreamTimelineStats {
    pub event_count: usize,
    pub milestone_count: usize,
    pub decision_count: usize,
    pub first_event_at: Option<String>,
    pub last_event_at: Option<String>,
    pub has_valid_timestamp: bool,
}

fn list_timeline_in_conn(
    conn: &Connection,
    workstream_id: Option<&str>,
    limit: usize,
    scope: &ScopeFilter,
) -> Result<Vec<TimelineEvent>> {
    let mut sql = String::from(
        "SELECT id, scope_id, timestamp, workstream_id, todo_id, kind, summary, details,
                files_json, commit_sha, metadata_json
         FROM timeline_events WHERE kind != 'stage_transition'",
    );
    let mut dyn_params: Vec<rusqlite::types::Value> = Vec::new();
    if let Some(ws) = workstream_id {
        let canon_ws = crate::apply::resolve_workstream_canonical_id(conn, ws)?;
        sql.push_str(" AND workstream_id = ?");
        dyn_params.push(canon_ws.into());
    }
    push_scope_sql(&mut sql, &mut dyn_params, "scope_id", scope);
    sql.push_str(" ORDER BY timestamp DESC LIMIT ?");
    dyn_params.push((limit.clamp(1, 500) as i64).into());

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(dyn_params), map_timeline_row)?;
    rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
}

fn workstream_timeline_stats_in_conn(
    conn: &Connection,
    canon_ws: &str,
    scope: &ScopeFilter,
) -> Result<WorkstreamTimelineStats> {
    let mut sql = String::from(
        "SELECT kind, timestamp FROM timeline_events
         WHERE workstream_id = ? AND kind != 'stage_transition'",
    );
    let mut dyn_params: Vec<rusqlite::types::Value> = vec![canon_ws.to_string().into()];
    push_scope_sql(&mut sql, &mut dyn_params, "scope_id", scope);
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(dyn_params), |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut stats = WorkstreamTimelineStats::default();
    let mut first_instant: Option<(chrono::DateTime<chrono::Utc>, String)> = None;
    let mut last_instant: Option<(chrono::DateTime<chrono::Utc>, String)> = None;
    let mut first_raw: Option<String> = None;
    let mut last_raw: Option<String> = None;
    for row in rows {
        let (kind, ts) = row?;
        stats.event_count += 1;
        if kind == "milestone" {
            stats.milestone_count += 1;
        } else if kind == "decision" {
            stats.decision_count += 1;
        }
        let trimmed = ts.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(trimmed) {
            let utc = dt.with_timezone(&chrono::Utc);
            stats.has_valid_timestamp = true;
            if first_instant.as_ref().is_none_or(|(u, s)| (utc, ts.as_str()) < (*u, s.as_str())) {
                first_instant = Some((utc, ts.clone()));
            }
            if last_instant.as_ref().is_none_or(|(u, s)| (utc, ts.as_str()) > (*u, s.as_str())) {
                last_instant = Some((utc, ts));
            }
        } else if !stats.has_valid_timestamp {
            if first_raw.as_ref().is_none_or(|s| ts < *s) {
                first_raw = Some(ts.clone());
            }
            if last_raw.as_ref().is_none_or(|s| ts > *s) {
                last_raw = Some(ts);
            }
        }
    }
    stats.first_event_at = first_instant.map(|(_, s)| s).or(first_raw);
    stats.last_event_at = last_instant.map(|(_, s)| s).or(last_raw);
    Ok(stats)
}

fn list_workstream_pulse_timestamps_in_conn(
    conn: &Connection,
    canon_ws: &str,
    scope: &ScopeFilter,
) -> Result<Vec<String>> {
    let mut sql = String::from(
        "SELECT timestamp FROM timeline_events
         WHERE workstream_id = ? AND kind != 'stage_transition' AND timestamp != ''",
    );
    let mut dyn_params: Vec<rusqlite::types::Value> = vec![canon_ws.to_string().into()];
    push_scope_sql(&mut sql, &mut dyn_params, "scope_id", scope);
    sql.push_str(" ORDER BY timestamp ASC");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(dyn_params), |row| {
        row.get::<_, String>(0)
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
}

fn load_workstream_activity_parts_in_conn(
    conn: &Connection,
    canon_ws: &str,
    scope: &ScopeFilter,
) -> Result<(
    WorkstreamTimelineStats,
    super::transcripts::WorkstreamActivityEvidence,
    Vec<String>,
)> {
    let stats = workstream_timeline_stats_in_conn(conn, canon_ws, scope)?;
    let evidence =
        super::transcript_activity::workstream_activity_evidence_in_conn(conn, canon_ws, scope)?;
    let pulse_ts = if evidence.session_turn_timestamps.is_empty()
        && evidence.unhydrated_chunk_count == 0
        && stats.has_valid_timestamp
        && stats.event_count >= 2
    {
        list_workstream_pulse_timestamps_in_conn(conn, canon_ws, scope)?
    } else {
        Vec::new()
    };
    Ok((stats, evidence, pulse_ts))
}


fn apply_memory_set_item(mem: &mut MemoryRecord, field: &str, val: String) {
    match field {
        "tags" => mem.tags.push(val),
        "aliases" => mem.aliases.push(val),
        "related_files" => mem.related_files.push(val),
        "related_symbols" => mem.related_symbols.push(val),
        "source_learning_ids" => mem.source_learning_ids.push(val),
        "recent_confirmation_ids" => mem.recent_confirmation_ids.push(val),
        _ => {}
    }
}

pub(super) fn resolve_memory_canonical_id_in_conn(
    conn: &Connection,
    id_or_key: &str,
) -> rusqlite::Result<String> {
    Ok(conn
        .query_row(
            "SELECT canonical_id FROM memory_id_aliases WHERE alias_id = ?1 LIMIT 1",
            [id_or_key],
            map_string_col0,
        )
        .optional()?
        .unwrap_or_else(|| id_or_key.to_string()))
}

impl Store {
    // ---- Entity Query Helpers ----

    /// Compute exact structured causal context (`MemoryCausality`) for authoring a Memory write
    /// on top of an existing row (`Wave 1` MV-Register):
    /// - `MetadataOnly`: empty `observed_heads` (never creates or retires content dots).
    /// - `ContentUpdate` / `ResolveConflicts`: exact sorted list of currently surviving `Dot(op_id)`s
    ///   in `memory_content_versions` for this memory.
    pub fn memory_causality(
        &self,
        id_or_key: &str,
        intent: kernel_core::ops::MemoryContentIntent,
    ) -> Result<kernel_core::ops::MemoryCausality> {
        let observed_heads = if intent != kernel_core::ops::MemoryContentIntent::MetadataOnly {
            self.with_read_snapshot(|conn| {
                let resolved_id = resolve_memory_canonical_id_in_conn(conn, id_or_key)?;
                let mem_id: Option<String> = conn
                    .query_row(
                        "SELECT id FROM memories WHERE deleted = 0 AND (id = ?1 OR key = ?2) LIMIT 1",
                        params![resolved_id, id_or_key],
                        map_string_col0,
                    )
                    .optional()?;
                let Some(id) = mem_id else {
                    return Ok(Vec::new());
                };
                let mut stmt = conn.prepare(
                    "SELECT dot_op_id FROM memory_content_versions
                     WHERE memory_id = ?1
                     ORDER BY hlc_sort ASC, dot_op_id ASC",
                )?;
                let rows = stmt.query_map([id], map_string_col0)?;
                rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
            })?
        } else {
            Vec::new()
        };
        Ok(kernel_core::ops::MemoryCausality {
            v: 1,
            intent,
            observed_heads,
        })
    }

    /// Compute the string `base_op_id` (`dot:<op_id>,...` or `keep:`) for callers that pass
    /// string causality tokens. New callers should prefer `memory_causality`.
    pub fn memory_base_op_id(&self, id_or_key: &str, resolves_content: bool) -> Result<String> {
        if !resolves_content {
            return Ok("keep:".to_string());
        }
        let causality = self.memory_causality(
            id_or_key,
            kernel_core::ops::MemoryContentIntent::ContentUpdate,
        )?;
        Ok(causality
            .observed_heads
            .into_iter()
            .map(|d| format!("dot:{d}"))
            .collect::<Vec<_>>()
            .join(","))
    }
}

pub(super) fn enrich_todo_attachments_in_dir(data_store_dir: &Path, todo: &mut Todo) {
    let img_dir = data_store_dir.join("blobs").join("images");
    for att in &mut todo.attachments {
        let candidate = img_dir.join(&att.blob_file);
        if candidate.is_file() {
            att.local_path = candidate.to_string_lossy().to_string();
        }
    }
}

pub(super) fn get_todo_in_conn(
    conn: &Connection,
    id: &str,
    data_store_dir: &Path,
) -> Result<Option<Todo>> {
    let mut opt = conn
        .query_row(
            "SELECT id, scope_id, workstream_id, title, description, status, priority, due_at,
                    source, blocker_reason, tags_json, attachments_json, revision, created_at, updated_at
             FROM todos WHERE deleted = 0 AND id = ?1",
            [id],
            map_todo_row,
        )
        .optional()?;
    if let Some(ref mut t) = opt {
        enrich_todo_attachments_in_dir(data_store_dir, t);
    }
    Ok(opt)
}

pub(super) fn get_memory_in_conn(conn: &Connection, id_or_key: &str) -> Result<Option<MemoryRecord>> {
    let resolved_id = resolve_memory_canonical_id_in_conn(conn, id_or_key)?;
    let row_res = conn.query_row(
        "SELECT id, scope_id, key, name, title, layer, status, is_init, freshness_profile,
                description, body, pattern_key, component, kind, stage, actionability,
                recurrence_count, last_updated_at, last_confirmed_at, verification_status,
                provenance_json, revision, conflict_branches_json
         FROM memories
         WHERE deleted = 0 AND (id = ?1 OR key = ?2)
         LIMIT 1",
        params![resolved_id, id_or_key],
        map_memory_row,
    );
    let Some(mut mem) = row_res.optional()? else {
        return Ok(None);
    };

    {
        let mut stmt = conn.prepare(
            "SELECT field, value FROM memory_set_items WHERE memory_id = ?1 AND deleted = 0 ORDER BY value ASC",
        )?;
        let rows = stmt.query_map([&mem.id], map_string_pair_row)?;
        for r in rows {
            let (field, val) = r?;
            apply_memory_set_item(&mut mem, &field, val);
        }
    }
    {
        let mut stmt = conn.prepare(
            "SELECT src_id, kind, dst_id FROM memory_edges
             WHERE deleted = 0 AND (src_id = ?1 OR src_id = ?2)
             ORDER BY kind ASC, dst_id ASC",
        )?;
        let rows = stmt.query_map(params![&mem.id, &mem.key], map_string_triple_row)?;
        for r in rows {
            let (src, kind_str, dst) = r?;
            if let Some(kind) = EdgeKind::parse(&kind_str) {
                mem.edges.push(MemoryEdge {
                    src_id: src,
                    kind,
                    dst_id: dst,
                });
            }
        }
    }

    Ok(Some(mem))
}

impl Store {
    pub fn get_memory(&self, id_or_key: &str) -> Result<Option<MemoryRecord>> {
        self.with_read_snapshot(|conn| get_memory_in_conn(conn, id_or_key))
    }

    pub fn list_memories(&self, include_inactive: bool) -> Result<Vec<MemoryRecord>> {
        let conn = self.open_read_conn()?;
        let sql = if include_inactive {
            "SELECT id, scope_id, key, name, title, layer, status, is_init, freshness_profile,
                    description, body, pattern_key, component, kind, stage, actionability,
                    recurrence_count, last_updated_at, last_confirmed_at, verification_status,
                    provenance_json, revision, conflict_branches_json
             FROM memories WHERE deleted = 0 ORDER BY key ASC"
        } else {
            "SELECT id, scope_id, key, name, title, layer, status, is_init, freshness_profile,
                    description, body, pattern_key, component, kind, stage, actionability,
                    recurrence_count, last_updated_at, last_confirmed_at, verification_status,
                    provenance_json, revision, conflict_branches_json
             FROM memories WHERE deleted = 0 AND status = 'active' ORDER BY key ASC"
        };
        let mut out: Vec<MemoryRecord> = {
            let mut stmt = conn.prepare(sql)?;
            let rows = stmt.query_map([], map_memory_row)?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        if out.is_empty() {
            return Ok(out);
        }
        let mut id_to_idx = std::collections::HashMap::with_capacity(out.len());
        let mut key_to_idx = std::collections::HashMap::with_capacity(out.len());
        for (idx, mem) in out.iter().enumerate() {
            id_to_idx.insert(mem.id.clone(), idx);
            key_to_idx.insert(mem.key.clone(), idx);
        }
        {
            let mut stmt = conn.prepare(
                "SELECT memory_id, field, value FROM memory_set_items
                 WHERE deleted = 0 ORDER BY value ASC",
            )?;
            let rows = stmt.query_map([], map_string_triple_row)?;
            for r in rows {
                let (mem_id, field, val) = r?;
                if let Some(&idx) = id_to_idx.get(&mem_id) {
                    apply_memory_set_item(&mut out[idx], &field, val);
                }
            }
        }
        {
            let mut stmt = conn.prepare(
                "SELECT src_id, kind, dst_id FROM memory_edges
                 WHERE deleted = 0 ORDER BY kind ASC, dst_id ASC",
            )?;
            let rows = stmt.query_map([], map_string_triple_row)?;
            for r in rows {
                let (src, kind_str, dst) = r?;
                if let Some(&idx) = id_to_idx.get(&src).or_else(|| key_to_idx.get(&src)) {
                    if let Some(kind) = EdgeKind::parse(&kind_str) {
                        out[idx].edges.push(MemoryEdge {
                            src_id: src,
                            kind,
                            dst_id: dst,
                        });
                    }
                }
            }
        }
        Ok(out)
    }



    pub fn list_todos(
        &self,
        workstream_id: Option<&str>,
        status: Option<&str>,
        limit: usize,
        scope: &ScopeFilter,
    ) -> Result<Vec<Todo>> {
        let mut todos = self.with_read_snapshot(|conn| {
            let mut sql = String::from(
                "SELECT id, scope_id, workstream_id, title, description, status, priority, due_at,
                        source, blocker_reason, tags_json, attachments_json, revision, created_at, updated_at
                 FROM todos WHERE deleted = 0",
            );
            let mut dyn_params: Vec<rusqlite::types::Value> = Vec::new();
            if let Some(ws) = workstream_id {
                let canon_ws = crate::apply::resolve_workstream_canonical_id(conn, ws)?;
                sql.push_str(" AND workstream_id = ?");
                dyn_params.push(canon_ws.into());
            }
            if let Some(st) = status {
                if st == "open" {
                    sql.push_str(" AND status NOT IN ('done', 'cancelled')");
                } else if st != "all" {
                    sql.push_str(" AND status = ?");
                    dyn_params.push(st.to_string().into());
                }
            }
            push_scope_sql(&mut sql, &mut dyn_params, "scope_id", scope);
            sql.push_str(
                " ORDER BY CASE WHEN status IN ('done', 'cancelled') THEN 1 ELSE 0 END ASC, updated_at DESC, priority ASC LIMIT ?",
            );
            dyn_params.push((limit.clamp(1, 500) as i64).into());

            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(dyn_params), map_todo_row)?;
            rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
        })?;
        for t in &mut todos {
            self.enrich_todo_attachments(t);
        }
        Ok(todos)
    }

    /// Return every non-deleted Todo linked to `workstream_id` across all scopes with no row cap.
    /// Used by workstream cascade, scope migration, and open-todo warnings so >500-todo streams stay exact.
    pub fn list_all_todos_for_workstream(&self, workstream_id: &str) -> Result<Vec<Todo>> {
        let mut todos = self.with_read_snapshot(|conn| {
            let canon_ws = crate::apply::resolve_workstream_canonical_id(conn, workstream_id)?;
            let mut stmt = conn.prepare(
                "SELECT id, scope_id, workstream_id, title, description, status, priority, due_at,
                        source, blocker_reason, tags_json, attachments_json, revision, created_at, updated_at
                 FROM todos WHERE deleted = 0 AND workstream_id = ?1
                 ORDER BY CASE WHEN status IN ('done', 'cancelled') THEN 1 ELSE 0 END ASC, updated_at DESC, priority ASC",
            )?;
            let rows = stmt.query_map([&canon_ws], map_todo_row)?;
            rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
        })?;
        for t in &mut todos {
            self.enrich_todo_attachments(t);
        }
        Ok(todos)
    }

    /// List all non-deleted todos within `scope` (unbounded, used by white-box `locate` search).
    pub fn list_all_todos_in_scope(&self, scope: &ScopeFilter) -> Result<Vec<Todo>> {
        let conn = self.open_read_conn()?;
        let mut sql = String::from(
            "SELECT id, scope_id, workstream_id, title, description, status, priority, due_at,
                    source, blocker_reason, tags_json, attachments_json, revision, created_at, updated_at
             FROM todos WHERE deleted = 0",
        );
        let mut dyn_params: Vec<rusqlite::types::Value> = Vec::new();
        push_scope_sql(&mut sql, &mut dyn_params, "scope_id", scope);
        sql.push_str(" ORDER BY updated_at DESC, priority ASC");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(dyn_params), map_todo_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    pub fn get_todo(&self, id: &str) -> Result<Option<Todo>> {
        let conn = self.open_read_conn()?;
        get_todo_in_conn(&conn, id, &self.shared().data_store_dir)
    }


    pub fn list_timeline(
        &self,
        workstream_id: Option<&str>,
        limit: usize,
        scope: &ScopeFilter,
    ) -> Result<Vec<TimelineEvent>> {
        self.with_read_snapshot(|conn| list_timeline_in_conn(conn, workstream_id, limit, scope))
    }

    /// Compute authoritative, unpaginated O(1)-memory timeline stats for a workstream,
    /// excluding historical `stage_transition` records before aggregation.
    pub fn workstream_timeline_stats(
        &self,
        workstream_id: &str,
    ) -> Result<WorkstreamTimelineStats> {
        self.with_read_snapshot(|conn| {
            let canon_ws = crate::apply::resolve_workstream_canonical_id(conn, workstream_id)?;
            workstream_timeline_stats_in_conn(conn, &canon_ws, &ScopeFilter::All)
        })
    }

    /// Load timeline stats, chunk-attributed transcript evidence, and lazy timeline pulse
    /// fallback timestamps inside ONE MVCC read snapshot.
    pub fn workstream_activity_snapshot(
        &self,
        workstream_id: &str,
    ) -> Result<(
        WorkstreamTimelineStats,
        super::transcripts::WorkstreamActivityEvidence,
        Vec<String>,
    )> {
        self.with_read_snapshot(|conn| {
            let canon_ws = crate::apply::resolve_workstream_canonical_id(conn, workstream_id)?;
            load_workstream_activity_parts_in_conn(conn, &canon_ws, &ScopeFilter::All)
        })
    }

    /// Load paginated timeline feed alongside unpaginated stats and transcript activity evidence
    /// inside ONE MVCC read snapshot so counts, summary, and feed never observe skew.
    pub fn workstream_timeline_and_activity(
        &self,
        workstream_id: &str,
        timeline_limit: usize,
    ) -> Result<(
        Vec<TimelineEvent>,
        WorkstreamTimelineStats,
        super::transcripts::WorkstreamActivityEvidence,
        Vec<String>,
    )> {
        self.workstream_timeline_and_activity_scoped(workstream_id, timeline_limit, &ScopeFilter::All)
    }

    pub fn workstream_timeline_and_activity_scoped(
        &self,
        workstream_id: &str,
        timeline_limit: usize,
        scope: &ScopeFilter,
    ) -> Result<(
        Vec<TimelineEvent>,
        WorkstreamTimelineStats,
        super::transcripts::WorkstreamActivityEvidence,
        Vec<String>,
    )> {
        let canon_scope = self.try_resolve_scope_filter(scope.clone())?;
        self.with_read_snapshot(|conn| {
            let canon_ws = crate::apply::resolve_workstream_canonical_id(conn, workstream_id)?;
            let feed = list_timeline_in_conn(conn, Some(&canon_ws), timeline_limit, &canon_scope)?;
            let (stats, evidence, pulse_ts) =
                load_workstream_activity_parts_in_conn(conn, &canon_ws, &canon_scope)?;
            Ok((feed, stats, evidence, pulse_ts))
        })
    }

    /// List every timeline event within `scope` with no row cap (used by lossless vault/markdown exports).
    pub fn list_all_timeline_in_scope(&self, scope: &ScopeFilter) -> Result<Vec<TimelineEvent>> {
        let conn = self.open_read_conn()?;
        let mut sql = String::from(
            "SELECT id, scope_id, timestamp, workstream_id, todo_id, kind, summary, details,
                    files_json, commit_sha, metadata_json
             FROM timeline_events WHERE 1=1",
        );
        let mut dyn_params: Vec<rusqlite::types::Value> = Vec::new();
        push_scope_sql(&mut sql, &mut dyn_params, "scope_id", scope);
        sql.push_str(" ORDER BY timestamp DESC, id ASC");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(dyn_params), map_timeline_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    pub fn list_scopes(&self) -> Result<Vec<ScopeSummary>> {
        fn ensure_scope<'a>(
            m: &'a mut BTreeMap<String, ScopeSummary>,
            sid: &str,
        ) -> &'a mut ScopeSummary {
            m.entry(sid.to_string()).or_insert_with(|| ScopeSummary {
                scope_id: sid.to_string(),
                memory_count: 0,
                workstream_count: 0,
                todo_count: 0,
                learning_count: 0,
                eval_count: 0,
            })
        }

        let conn = self.open_read_conn()?;
        let mut map: BTreeMap<String, ScopeSummary> = BTreeMap::new();
        ensure_scope(&mut map, DEFAULT_SCOPE_ID);

        for (sql, idx) in [
            ("SELECT scope_id, COUNT(*) FROM memories WHERE deleted = 0 GROUP BY scope_id", 0usize),
            ("SELECT scope_id, COUNT(*) FROM workstreams WHERE deleted = 0 GROUP BY scope_id", 1),
            ("SELECT scope_id, COUNT(*) FROM todos WHERE deleted = 0 GROUP BY scope_id", 2),
            ("SELECT scope_id, COUNT(*) FROM learnings GROUP BY scope_id", 3),
            ("SELECT scope_id, COUNT(*) FROM eval_cases GROUP BY scope_id", 4),
        ] {
            let mut st = conn.prepare(sql)?;
            let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
            for row in rows {
                let (sid, cnt) = row?;
                let entry = ensure_scope(&mut map, &sid);
                match idx {
                    0 => entry.memory_count = cnt,
                    1 => entry.workstream_count = cnt,
                    2 => entry.todo_count = cnt,
                    3 => entry.learning_count = cnt,
                    _ => entry.eval_count = cnt,
                }
            }
        }
        Ok(map.into_values().collect())
    }

    pub fn merge_scope(
        &self,
        from_scope: &str,
        to_scope: &str,
        actor: ActorRef,
    ) -> Result<Value> {
        let from = from_scope.trim();
        let to = to_scope.trim();
        if from.is_empty() || to.is_empty() || from == to {
            return Err(anyhow!("from_scope and to_scope must be non-empty and distinct"));
        }
        let now = now_utc_rfc3339();
        let ops = self.commit_ops(
            actor,
            Some(to),
            vec![OpPayload::ScopeMerged {
                from_scope: from.to_string(),
                to_scope: to.to_string(),
                timestamp: now.clone(),
            }])?;
        let canonical_to = self.resolve_canonical_scope(to);
        Ok(serde_json::json!({
            "ok": true,
            "from_scope": from,
            "to_scope": canonical_to,
            "op_id": ops.first().map(|o| o.op_id.clone()),
            "timestamp": now,
        }))
    }

    pub fn entity_history(&self, entity_id_or_key: &str, limit: usize) -> Result<Vec<Value>> {
        self.entity_history_scoped(entity_id_or_key, limit, &ScopeFilter::All)
    }

    pub fn entity_history_scoped(
        &self,
        entity_id_or_key: &str,
        limit: usize,
        scope: &ScopeFilter,
    ) -> Result<Vec<Value>> {
        let needle = entity_id_or_key.trim();
        if needle.is_empty() {
            return Ok(Vec::new());
        }
        let canon_scope_filter = self.try_resolve_scope_filter(scope.clone())?;
        let resolved_mem_id = self.get_memory(needle)?.map(|m| m.id);
        let resolved_ws_id = self.get_workstream_by_id_or_slug(needle)?.map(|w| w.id);
        let (all_ops, _, _) = OpLogManager::read_all_ops(&self.shared().store_dir)?;
        let mut matched: Vec<Value> = Vec::new();
        for env in all_ops.into_iter().rev() {
            let canon_scope = self.try_resolve_canonical_scope(&env.scope_id)?;
            if !canon_scope_filter.matches(&canon_scope) {
                continue;
            }
            let payload_val = serde_json::to_value(&env.payload).unwrap_or(Value::Null);
            let data = payload_val.get("data").unwrap_or(&payload_val);
            let matches_field = |k: &str| {
                data.get(k)
                    .and_then(|v| v.as_str())
                    .map(|s| {
                        s == needle
                            || resolved_mem_id.as_deref() == Some(s)
                            || resolved_ws_id.as_deref() == Some(s)
                    })
                    .unwrap_or(false)
            };
            if matches_field("id")
                || matches_field("key")
                || matches_field("slug")
                || matches_field("memory_id")
                || matches_field("workstream_id")
                || matches_field("case_id")
                || matches_field("session_id")
                || matches_field("src_id")
                || matches_field("from_scope")
                || matches_field("to_scope")
            {
                matched.push(serde_json::json!({
                    "op_id": env.op_id,
                    "hlc_ms": env.hlc.physical_ms,
                    "scope_id": env.scope_id,
                    "actor": env.actor,
                    "op": payload_val.get("op").and_then(|v| v.as_str()).unwrap_or("unknown"),
                    "data": data,
                }));
                if matched.len() >= limit.clamp(1, 200) {
                    break;
                }
            }
        }
        Ok(matched)
    }

    pub fn list_unified_activity(&self, limit: usize, scope: &ScopeFilter) -> Result<Vec<ActivityItem>> {
        let conn = self.open_read_conn()?;
        let lim = limit.clamp(1, 200) as i64;
        let mut items = Vec::new();

        // 1. Explicit timeline_events
        {
            let mut sql = String::from(
                "SELECT t.id, t.kind, t.timestamp, t.summary, t.details, COALESCE(w.slug, '')
                 FROM timeline_events t
                 LEFT JOIN workstreams w ON w.id = t.workstream_id
                 WHERE t.kind != 'stage_transition'",
            );
            let mut params_v: Vec<rusqlite::types::Value> = Vec::new();
            push_scope_sql(&mut sql, &mut params_v, "t.scope_id", scope);
            sql.push_str(" ORDER BY t.timestamp DESC LIMIT ?");
            params_v.push(lim.into());
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(params_v), map_timeline_activity_row)?;
            for r in rows {
                items.push(r?);
            }
        }

        // 2. Historical learnings
        {
            let mut sql = String::from(
                "SELECT id, learning_type, timestamp, COALESCE(external_dl_id, id), summary, source_slug, status
                 FROM learnings WHERE 1=1",
            );
            let mut params_v: Vec<rusqlite::types::Value> = Vec::new();
            push_scope_sql(&mut sql, &mut params_v, "scope_id", scope);
            sql.push_str(" ORDER BY timestamp DESC LIMIT ?");
            params_v.push(lim.into());
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(params_v), map_learning_activity_row)?;
            for r in rows {
                items.push(r?);
            }
        }

        // 3. Recently updated memories
        {
            let mut sql = String::from(
                "SELECT key, layer, last_updated_at, title, description, status
                 FROM memories
                 WHERE deleted = 0 AND last_updated_at != ''",
            );
            let mut params_v: Vec<rusqlite::types::Value> = Vec::new();
            push_scope_sql(&mut sql, &mut params_v, "scope_id", scope);
            sql.push_str(" ORDER BY last_updated_at DESC LIMIT ?");
            params_v.push((lim / 2 + 10).into());
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(params_v), map_memory_activity_row)?;
            for r in rows {
                items.push(r?);
            }
        }

        items.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
        items.truncate(limit.clamp(1, 200));
        Ok(items)
    }

}
