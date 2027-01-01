use super::row_mappers::*;
use super::*;
use crate::schema::UNREVIEWED_LEARNING_STATUS_SQL;

fn count_learning_statuses_in_conn(
    conn: &Connection,
    scope: &ScopeFilter,
) -> Result<BTreeMap<String, i64>> {
    let mut status_counts = BTreeMap::new();
    let mut count_where = String::from("WHERE 1=1");
    let mut cparams: Vec<rusqlite::types::Value> = Vec::new();
    push_scope_sql(&mut count_where, &mut cparams, "scope_id", scope);
    let sql = format!("SELECT status, COUNT(*) FROM learnings {} GROUP BY status", count_where);
    let mut st = conn.prepare(&sql)?;
    let rows = st.query_map(rusqlite::params_from_iter(cparams), map_string_i64_pair_row)?;
    for r in rows {
        let (k, v) = r?;
        status_counts.insert(k, v);
    }
    Ok(status_counts)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct InboxLearningSummary {
    pub total: usize,
    pub high_signal: usize,
    pub recent_observations: usize,
    pub stale_observations: usize,
}

/// Deterministic state token covering a Learning's mutable lifecycle fields (`status` and
/// `promoted_memory_ids`) regardless of whether the last update flowed through a tombstone.
pub fn compute_learning_state_token(status: &str, promoted_memory_ids: &[String]) -> String {
    let promoted_json = serde_json::to_string(promoted_memory_ids).unwrap_or_else(|_| "[]".into());
    kernel_core::models::compute_revision(&[status, &promoted_json])
}

/// Union `add` memory references into `existing` while preserving order and deduplicating.
pub fn merge_promoted_memory_ids(existing: &[String], add: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(existing.len() + add.len());
    for id in existing.iter().chain(add.iter()) {
        let trimmed = id.trim();
        if !trimmed.is_empty() && !out.iter().any(|cur| cur == trimmed) {
            out.push(trimmed.to_string());
        }
    }
    out
}

/// Build a transactional [`RevisionCheck`] asserting a Learning's current lifecycle state.
pub fn learning_state_check(rec: &LearningRecord) -> RevisionCheck {
    RevisionCheck {
        target: RevisionTarget::LearningState(rec.id.clone()),
        expected_revision: compute_learning_state_token(&rec.status, &rec.promoted_memory_ids),
    }
}

fn resolve_learning_alias_conn(conn: &Connection, raw_id: &str) -> Result<String> {
    let mut cur = raw_id.to_string();
    for _ in 0..16 {
        let next: Option<String> = conn
            .query_row(
                "SELECT canonical_id FROM learning_id_aliases WHERE alias_id = ?1",
                [&cur],
                map_string_col0,
            )
            .optional()?;
        match next {
            Some(n) if n != cur => cur = n,
            _ => break,
        }
    }
    Ok(cur)
}

pub(super) fn get_learning_by_internal_id_in_conn(
    conn: &Connection,
    raw_id: &str,
) -> Result<Option<LearningRecord>> {
    let canonical = resolve_learning_alias_conn(conn, raw_id)?;
    conn.query_row(
        "SELECT id, scope_id, external_dl_id, timestamp, source_workstream_id, source_slug,
                source_sections, learning_type, pattern_key, summary, details, why_reusable,
                suggested_targets_json, related_files_json, see_also, status, promoted_memory_ids_json
         FROM learnings
         WHERE id = ?1
         LIMIT 1",
        params![canonical],
        map_learning_row,
    )
    .optional()
    .map_err(Into::into)
}

pub(super) fn get_learning_in_conn(
    conn: &Connection,
    id_or_dl_id: &str,
) -> Result<Option<LearningRecord>> {
    let canonical = resolve_learning_alias_conn(conn, id_or_dl_id)?;
    conn.query_row(
        "SELECT id, scope_id, external_dl_id, timestamp, source_workstream_id, source_slug,
                source_sections, learning_type, pattern_key, summary, details, why_reusable,
                suggested_targets_json, related_files_json, see_also, status, promoted_memory_ids_json
         FROM learnings
         WHERE id = ?1 OR external_dl_id = ?2
         LIMIT 1",
        params![canonical, id_or_dl_id],
        map_learning_row,
    )
    .optional()
    .map_err(Into::into)
}

impl Store {
    pub fn get_learning(&self, id_or_dl_id: &str) -> Result<Option<LearningRecord>> {
        self.with_read_snapshot(|conn| get_learning_in_conn(conn, id_or_dl_id))
    }

    pub fn list_learnings(&self, status: Option<&str>, limit: usize) -> Result<Vec<LearningRecord>> {
        let conn = self.open_read_conn()?;
        let mut sql = String::from(
            "SELECT id, scope_id, external_dl_id, timestamp, source_workstream_id, source_slug,
                    source_sections, learning_type, pattern_key, summary, details, why_reusable,
                    suggested_targets_json, related_files_json, see_also, status, promoted_memory_ids_json
             FROM learnings WHERE 1=1",
        );
        let mut dyn_params: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(st) = status {
            sql.push_str(" AND status = ?");
            dyn_params.push(st.to_string().into());
        }
        sql.push_str(" ORDER BY timestamp DESC LIMIT ?");
        dyn_params.push((limit.clamp(1, 2000) as i64).into());

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(dyn_params), map_learning_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    /// List every learning within `scope` with no row cap (used by lossless vault/markdown exports).
    pub fn list_all_learnings_in_scope(&self, scope: &ScopeFilter) -> Result<Vec<LearningRecord>> {
        let conn = self.open_read_conn()?;
        let mut sql = String::from(
            "SELECT id, scope_id, external_dl_id, timestamp, source_workstream_id, source_slug,
                    source_sections, learning_type, pattern_key, summary, details, why_reusable,
                    suggested_targets_json, related_files_json, see_also, status, promoted_memory_ids_json
             FROM learnings WHERE 1=1",
        );
        let mut dyn_params: Vec<rusqlite::types::Value> = Vec::new();
        push_scope_sql(&mut sql, &mut dyn_params, "scope_id", scope);
        sql.push_str(" ORDER BY timestamp DESC, id ASC");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(dyn_params), map_learning_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    pub fn find_learning_id_by_external_dl_id(&self, dl_id: &str) -> Result<Option<String>> {
        let conn = self.open_read_conn()?;
        conn.query_row(
            "SELECT id FROM learnings WHERE external_dl_id = ?1",
            [dl_id],
            map_string_col0,
        )
        .optional()
        .map_err(Into::into)
    }


    pub fn search_learnings(
        &self,
        filter: &LearningSearchFilter<'_>,
        scope: &ScopeFilter,
    ) -> Result<(Vec<LearningRecord>, usize, BTreeMap<String, i64>)> {
        let LearningSearchFilter {
            query,
            status,
            learning_type,
            source_slug,
            limit,
            offset,
        } = *filter;
        self.with_read_snapshot(|conn| {
            let status_counts = count_learning_statuses_in_conn(conn, scope)?;
            let mut where_sql = String::from("WHERE 1=1");
            let mut base_params: Vec<rusqlite::types::Value> = Vec::new();
            push_scope_sql(&mut where_sql, &mut base_params, "scope_id", scope);
            if let Some(st) = status.filter(|s| !s.is_empty() && *s != "all") {
                where_sql.push_str(" AND status = ?");
                base_params.push(st.to_string().into());
            }
            if let Some(lt) = learning_type.filter(|s| !s.is_empty() && *s != "all") {
                where_sql.push_str(" AND learning_type = ?");
                base_params.push(lt.to_string().into());
            }
            if let Some(slug) = source_slug.filter(|s| !s.is_empty()) {
                let canon_ws = crate::apply::resolve_workstream_canonical_id(conn, slug)?;
                where_sql.push_str(
                    " AND (source_slug = ? OR source_workstream_id = ? OR source_workstream_id IN (SELECT id FROM workstreams WHERE slug = ?))",
                );
                base_params.push(slug.to_string().into());
                base_params.push(canon_ws.into());
                base_params.push(slug.to_string().into());
            }
            let mut exact_id_query: Option<String> = None;
            if let Some(q) = query.map(str::trim).filter(|s| !s.is_empty()) {
                let lowered = q.to_lowercase();
                let escaped = lowered
                    .replace('\\', "\\\\")
                    .replace('%', "\\%")
                    .replace('_', "\\_");
                let pat = format!("%{}%", escaped);
                where_sql.push_str(
                    " AND (lower(id) LIKE ? ESCAPE '\\' OR lower(summary) LIKE ? ESCAPE '\\' OR lower(details) LIKE ? ESCAPE '\\' OR lower(pattern_key) LIKE ? ESCAPE '\\' OR lower(source_slug) LIKE ? ESCAPE '\\' OR lower(external_dl_id) LIKE ? ESCAPE '\\')",
                );
                for _ in 0..6 {
                    base_params.push(pat.clone().into());
                }
                exact_id_query = Some(lowered);
            }
            let count_sql = format!("SELECT COUNT(*) FROM learnings {}", where_sql);
            let total: i64 =
                conn.query_row(&count_sql, rusqlite::params_from_iter(base_params.clone()), map_i64_col0)?;
            let mut list_params = base_params;
            let order_sql = if let Some(exact) = exact_id_query {
                list_params.push(exact.into());
                "ORDER BY CASE WHEN lower(id) = ? THEN 0 ELSE 1 END, timestamp DESC"
            } else {
                "ORDER BY timestamp DESC"
            };
            list_params.push((limit.clamp(1, 200) as i64).into());
            list_params.push((offset as i64).into());
            let list_sql = format!(
                "SELECT id, scope_id, external_dl_id, timestamp, source_workstream_id, source_slug,
                        source_sections, learning_type, pattern_key, summary, details, why_reusable,
                        suggested_targets_json, related_files_json, see_also, status, promoted_memory_ids_json
                 FROM learnings {} {} LIMIT ? OFFSET ?",
                where_sql, order_sql
            );
            let mut stmt = conn.prepare(&list_sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(list_params), map_learning_row)?;
            let items = rows.collect::<rusqlite::Result<Vec<_>>>()?;
            Ok((items, total.max(0) as usize, status_counts))
        })
    }

    pub fn inbox_learning_summary(
        &self,
        stale_obs_cutoff: &str,
        scope: &ScopeFilter,
    ) -> Result<InboxLearningSummary> {
        let conn = self.open_read_conn()?;
        let mut where_sql = format!("WHERE {}", UNREVIEWED_LEARNING_STATUS_SQL);
        let mut params: Vec<rusqlite::types::Value> = vec![
            stale_obs_cutoff.to_string().into(),
            stale_obs_cutoff.to_string().into(),
        ];
        push_scope_sql(&mut where_sql, &mut params, "scope_id", scope);
        let sql = format!(
            "SELECT COUNT(*),
                    COALESCE(SUM(CASE WHEN learning_type IN ('correction', 'pitfall') THEN 1 ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN learning_type NOT IN ('correction', 'pitfall') AND timestamp >= ? THEN 1 ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN learning_type NOT IN ('correction', 'pitfall') AND timestamp < ? THEN 1 ELSE 0 END), 0)
             FROM learnings {}",
            where_sql
        );
        let (total, high_signal, recent_observations, stale_observations) =
            conn.query_row(&sql, rusqlite::params_from_iter(params), map_inbox_summary_row)?;
        Ok(InboxLearningSummary {
            total: total.max(0) as usize,
            high_signal: high_signal.max(0) as usize,
            recent_observations: recent_observations.max(0) as usize,
            stale_observations: stale_observations.max(0) as usize,
        })
    }

    pub fn list_prioritized_inbox_learnings(
        &self,
        high_signal_limit: usize,
        recent_obs_limit: usize,
        stale_obs_cutoff: &str,
        stale_obs_limit: usize,
    ) -> Result<(Vec<LearningRecord>, Vec<LearningRecord>)> {
        const COLS: &str = "id, scope_id, external_dl_id, timestamp, source_workstream_id, source_slug,
                            source_sections, learning_type, pattern_key, summary, details, why_reusable,
                            suggested_targets_json, related_files_json, see_also, status, promoted_memory_ids_json";
        let conn = self.open_read_conn()?;
        let mut actionable = Vec::new();
        {
            let sql = format!(
                "SELECT {COLS} FROM learnings WHERE {UNREVIEWED_LEARNING_STATUS_SQL} AND learning_type IN ('correction', 'pitfall') ORDER BY timestamp DESC LIMIT ?1"
            );
            let mut stmt = conn.prepare(&sql)?;
            for r in stmt.query_map(params![high_signal_limit.clamp(1, 200) as i64], map_learning_row)? {
                actionable.push(r?);
            }
        }
        {
            let sql = format!(
                "SELECT {COLS} FROM learnings WHERE {UNREVIEWED_LEARNING_STATUS_SQL} AND learning_type NOT IN ('correction', 'pitfall') AND timestamp >= ?1 ORDER BY timestamp DESC LIMIT ?2"
            );
            let mut stmt = conn.prepare(&sql)?;
            for r in stmt.query_map(params![stale_obs_cutoff, recent_obs_limit.clamp(1, 200) as i64], map_learning_row)? {
                actionable.push(r?);
            }
        }
        let mut stale_obs = Vec::new();
        {
            let sql = format!(
                "SELECT {COLS} FROM learnings WHERE {UNREVIEWED_LEARNING_STATUS_SQL} AND learning_type NOT IN ('correction', 'pitfall') AND timestamp < ?1 ORDER BY timestamp ASC LIMIT ?2"
            );
            let mut stmt = conn.prepare(&sql)?;
            for r in stmt.query_map(params![stale_obs_cutoff, stale_obs_limit.clamp(1, 200) as i64], map_learning_row)? {
                stale_obs.push(r?);
            }
        }
        Ok((actionable, stale_obs))
    }

    pub fn select_learnings_for_archive(
        &self,
        ids: &[String],
        learning_type: Option<&str>,
        before_ts: Option<&str>,
        dl_prefix: Option<&str>,
        status: Option<&str>,
        scope: &ScopeFilter,
    ) -> Result<Vec<LearningRecord>> {
        if !ids.is_empty() {
            let mut seen = std::collections::HashSet::new();
            let mut matched = Vec::new();
            for raw in ids {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Some(rec) = self.get_learning(trimmed)? {
                    if rec.status != "archived"
                        && scope.matches(&rec.scope_id)
                        && seen.insert(rec.id.clone())
                    {
                        matched.push(rec);
                    }
                }
            }
            return Ok(matched);
        }
        let conn = self.open_read_conn()?;
        let mut where_sql = String::from("WHERE status != 'archived'");
        let mut params: Vec<rusqlite::types::Value> = Vec::new();
        push_scope_sql(&mut where_sql, &mut params, "scope_id", scope);
        let eff_status = status.unwrap_or("inbox").trim();
        if eff_status == "inbox" {
            where_sql.push_str(" AND ");
            where_sql.push_str(UNREVIEWED_LEARNING_STATUS_SQL);
        } else if !eff_status.is_empty() && eff_status != "all" {
            where_sql.push_str(" AND status = ?");
            params.push(eff_status.to_string().into());
        }
        if let Some(lt) = learning_type.map(str::trim).filter(|s| !s.is_empty() && *s != "all") {
            where_sql.push_str(" AND learning_type = ?");
            params.push(lt.to_string().into());
        }
        if let Some(before) = before_ts.map(str::trim).filter(|s| !s.is_empty()) {
            where_sql.push_str(" AND timestamp < ?");
            params.push(before.to_string().into());
        }
        if let Some(prefix) = dl_prefix.map(str::trim).filter(|s| !s.is_empty()) {
            where_sql.push_str(" AND external_dl_id IS NOT NULL AND substr(external_dl_id, 1, length(?)) = ?");
            params.push(prefix.to_string().into());
            params.push(prefix.to_string().into());
        }
        let sql = format!(
            "SELECT id, scope_id, external_dl_id, timestamp, source_workstream_id, source_slug,
                    source_sections, learning_type, pattern_key, summary, details, why_reusable,
                    suggested_targets_json, related_files_json, see_also, status, promoted_memory_ids_json
             FROM learnings {} ORDER BY timestamp ASC",
            where_sql
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params), map_learning_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

}
