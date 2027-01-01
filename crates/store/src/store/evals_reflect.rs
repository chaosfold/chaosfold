use super::row_mappers::*;
use super::*;

pub(super) fn get_eval_case_in_conn(
    conn: &rusqlite::Connection,
    case_id: &str,
) -> Result<Option<EvalCaseRecord>> {
    conn.query_row(
        "SELECT id, scope_id, case_id, suite, case_type, status, description, question,
                active_answer_id, current_answer_json, answer_history_json, evidence_json,
                diagnostics_json, tags_json, updated_at
         FROM eval_cases WHERE case_id = ?1 OR id = ?1",
        [case_id],
        map_eval_case_row,
    )
    .optional()
    .map_err(Into::into)
}

impl Store {
    pub fn get_eval_case(&self, case_id: &str) -> Result<Option<EvalCaseRecord>> {
        let conn = self.open_read_conn()?;
        get_eval_case_in_conn(&conn, case_id)
    }

    pub fn record_eval_run(
        &self,
        case_id: &str,
        scope_id: &str,
        verdict: &str,
        trace_id: &str,
        summary: &Value,
    ) -> Result<String> {
        let run_id = kernel_core::models::new_ulid();
        let now = now_utc_rfc3339();
        let eff_scope = if scope_id.trim().is_empty() {
            DEFAULT_SCOPE_ID
        } else {
            scope_id.trim()
        };
        let op = OpPayload::EvalRunAppend {
            run_id: run_id.clone(),
            case_id: case_id.to_string(),
            verdict: verdict.to_string(),
            trace_id: trace_id.to_string(),
            summary: summary.clone(),
            ran_at: now,
        };
        self.commit_ops(ActorRef::default(), Some(eff_scope), vec![op])?;
        Ok(run_id)
    }

    pub fn latest_eval_runs(&self, limit: usize) -> Result<Vec<Value>> {
        let conn = self.open_read_conn()?;
        let sql = "SELECT run_id, case_id, scope_id, verdict, trace_id, summary_json, ran_at
             FROM (
                 SELECT run_id, case_id, scope_id, verdict, trace_id, summary_json, ran_at,
                        ROW_NUMBER() OVER (PARTITION BY case_id ORDER BY ran_at DESC, run_id DESC) AS rn
                 FROM eval_runs
             )
             WHERE rn = 1
             ORDER BY ran_at DESC, run_id DESC LIMIT ?1";
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map([limit.clamp(1, 500) as i64], map_eval_run_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    /// Fetch the latest `eval_runs` row for each requested `case_id` (`P2-04`), avoiding
    /// silent drop-off when filtered/paginated cases fall outside a global top-N window.
    pub fn latest_eval_runs_for_cases(&self, case_ids: &[String]) -> Result<Vec<Value>> {
        let unique: Vec<&str> = case_ids
            .iter()
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        if unique.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.open_read_conn()?;
        let mut out = Vec::new();
        for chunk in unique.chunks(250) {
            let placeholders = (1..=chunk.len())
                .map(|i| format!("?{i}"))
                .collect::<Vec<_>>()
                .join(", ");
            let sql = format!(
                "SELECT run_id, case_id, scope_id, verdict, trace_id, summary_json, ran_at
                 FROM (
                     SELECT run_id, case_id, scope_id, verdict, trace_id, summary_json, ran_at,
                            ROW_NUMBER() OVER (PARTITION BY case_id ORDER BY ran_at DESC, run_id DESC) AS rn
                     FROM eval_runs
                     WHERE case_id IN ({placeholders})
                 )
                 WHERE rn = 1
                 ORDER BY ran_at DESC, run_id DESC"
            );
            let mut stmt = conn.prepare(&sql)?;
            let params_v: Vec<rusqlite::types::Value> = chunk
                .iter()
                .map(|s| rusqlite::types::Value::Text((*s).to_string()))
                .collect();
            let rows = stmt.query_map(rusqlite::params_from_iter(params_v), map_eval_run_row)?;
            for row in rows {
                out.push(row?);
            }
        }
        Ok(out)
    }

    pub fn list_eval_cases(&self, limit: usize) -> Result<Vec<EvalCaseRecord>> {
        let conn = self.open_read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, scope_id, case_id, suite, case_type, status, description, question,
                    active_answer_id, current_answer_json, answer_history_json, evidence_json,
                    diagnostics_json, tags_json, updated_at
             FROM eval_cases ORDER BY case_id ASC LIMIT ?1")?;
        let rows = stmt.query_map([limit.clamp(1, 2000) as i64], map_eval_case_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    pub fn get_recall_trace(&self, trace_id: &str) -> Result<Option<RecallTraceRecord>> {
        let conn = self.open_read_conn()?;
        conn.query_row(
            "SELECT trace_id, session_id, question, steps_json, outcome, notes, missing_target, created_at, updated_at
             FROM recall_traces WHERE trace_id = ?1",
            [trace_id],
            map_recall_trace_row,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn search_eval_cases(
        &self,
        query: Option<&str>,
        status: Option<&str>,
        limit: usize,
        offset: usize,
        scope: &ScopeFilter,
    ) -> Result<(Vec<EvalCaseRecord>, usize)> {
        let conn = self.open_read_conn()?;
        let mut where_sql = String::from("WHERE 1=1");
        let mut base_params: Vec<rusqlite::types::Value> = Vec::new();
        push_scope_sql(&mut where_sql, &mut base_params, "scope_id", scope);
        if let Some(st) = status.filter(|s| !s.is_empty() && *s != "all") {
            where_sql.push_str(" AND status = ?");
            base_params.push(st.to_string().into());
        }
        if let Some(q) = query.filter(|s| !s.trim().is_empty()) {
            let pat = format!("%{}%", q.to_lowercase());
            where_sql.push_str(" AND (lower(case_id) LIKE ? OR lower(question) LIKE ? OR lower(description) LIKE ? OR lower(tags_json) LIKE ?)");
            for _ in 0..4 {
                base_params.push(pat.clone().into());
            }
        }
        let count_sql = format!("SELECT COUNT(*) FROM eval_cases {}", where_sql);
        let total: i64 = conn.query_row(
            &count_sql,
            rusqlite::params_from_iter(base_params.clone()),
            map_i64_col0)?;
        let mut list_params = base_params;
        list_params.push((limit.clamp(1, 200) as i64).into());
        list_params.push((offset as i64).into());
        let list_sql = format!(
            "SELECT id, scope_id, case_id, suite, case_type, status, description, question,
                    active_answer_id, current_answer_json, answer_history_json, evidence_json,
                    diagnostics_json, tags_json, updated_at
             FROM eval_cases {} ORDER BY case_id ASC LIMIT ? OFFSET ?",
            where_sql
        );
        let mut stmt = conn.prepare(&list_sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(list_params), map_eval_case_row)?;
        let items = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok((items, total.max(0) as usize))
    }

    /// Return ALL eval cases matching `scope` (unbounded; used by eval case listing, memory reverse links,
    /// and filtered MCP listing so late-alphabet cases like `z*` are never silently truncated).
    pub fn list_all_eval_cases_in_scope(&self, scope: &ScopeFilter) -> Result<Vec<EvalCaseRecord>> {
        let conn = self.open_read_conn()?;
        let mut where_sql = String::from("WHERE 1=1");
        let mut params_v: Vec<rusqlite::types::Value> = Vec::new();
        push_scope_sql(&mut where_sql, &mut params_v, "scope_id", scope);
        let sql = format!(
            "SELECT id, scope_id, case_id, suite, case_type, status, description, question,
                    active_answer_id, current_answer_json, answer_history_json, evidence_json,
                    diagnostics_json, tags_json, updated_at
             FROM eval_cases {} ORDER BY case_id ASC",
            where_sql
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params_v), map_eval_case_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    /// Resolve an optional memory identifier (key, alias, or ULID) into all canonical target
    /// strings (`[raw, node.key, node.id]` deduplicated) for matching eval case references.
    pub fn resolve_memory_ref_targets(&self, src: Option<&str>) -> Vec<String> {
        let Some(raw) = src.map(str::trim).filter(|s| !s.is_empty()) else {
            return Vec::new();
        };
        let mut targets = vec![raw.to_string()];
        let graph = self.graph();
        if let Some(node) = graph
            .resolve_key(raw)
            .and_then(|k| graph.nodes_by_key.get(k))
        {
            if !targets.iter().any(|x| x == &node.key) {
                targets.push(node.key.clone());
            }
            if !targets.iter().any(|x| x == &node.id) {
                targets.push(node.id.clone());
            }
        }
        targets
    }

    /// Return all eval cases referencing `mem_id` or `mem_key` in `evidence` or `diagnostics.recall_surface`.
    pub fn list_eval_cases_for_memory(
        &self,
        mem_id: &str,
        mem_key: &str,
    ) -> Result<Vec<EvalCaseRecord>> {
        let targets = [mem_id.to_string(), mem_key.to_string()];
        let all = self.list_all_eval_cases_in_scope(&ScopeFilter::All)?;
        Ok(all
            .into_iter()
            .filter(|c| eval_case_matches_memory_refs(c, &targets))
            .collect())
    }

    /// Search and paginate eval cases with full `query`, `status`, `tag`, and `source_memory_keys` support.
    pub fn search_eval_cases_filtered(
        &self,
        filter: &EvalSearchFilter<'_>,
        scope: &ScopeFilter,
    ) -> Result<(Vec<EvalCaseRecord>, usize)> {
        let EvalSearchFilter {
            query,
            status,
            tag,
            source_memory_keys,
            limit,
            offset,
        } = *filter;
        let all = self.list_all_eval_cases_in_scope(scope)?;
        let q_lower = query
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_lowercase());
        let st_filter = status.filter(|s| !s.is_empty() && *s != "all");
        let tag_filter = tag.map(str::trim).filter(|s| !s.is_empty());

        let matched: Vec<EvalCaseRecord> = all
            .into_iter()
            .filter(|c| {
                if let Some(st) = st_filter {
                    if c.status != st {
                        return false;
                    }
                }
                if let Some(tg) = tag_filter {
                    if !c.tags.iter().any(|t| t.eq_ignore_ascii_case(tg)) {
                        return false;
                    }
                }
                if !source_memory_keys.is_empty()
                    && !eval_case_matches_memory_refs(c, source_memory_keys)
                {
                    return false;
                }
                if let Some(ref ql) = q_lower {
                    let hay = format!(
                        "{} {} {} {} {} {}",
                        c.case_id,
                        c.question,
                        c.description,
                        c.current_answer,
                        c.evidence,
                        c.tags.join(" ")
                    )
                    .to_lowercase();
                    if !hay.contains(ql.as_str()) {
                        return false;
                    }
                }
                true
            })
            .collect();
        let total = matched.len();
        let page = matched
            .into_iter()
            .skip(offset)
            .take(limit.clamp(1, 500))
            .collect();
        Ok((page, total))
    }

    /// Authoritative Control Plane recall trace list (reads exclusively from `cache/index.db`).
    /// Used by decision-making and verification consumers (`reflection`, `dream`, `compaction`,
    /// `doctor_verify`) so unpromoted local diagnostic searches never crowd or drive replicated state.
    pub fn list_recall_traces(&self, limit: usize) -> Result<Vec<RecallTraceRecord>> {
        let conn = self.open_read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT trace_id, session_id, question, steps_json, outcome, notes, missing_target, created_at, updated_at
             FROM recall_traces ORDER BY updated_at DESC, trace_id DESC LIMIT ?1")?;
        let rows = stmt.query_map([limit.clamp(1, 200) as i64], map_recall_trace_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    /// Inspect Control Plane durable trace state for `trace_id` under a single read snapshot,
    /// returning `Some((provenance, eligible_targets))` when the trace exists in the Control Plane.
    /// Excludes explicit `feedback_target` steps recorded for a different outcome so mixed
    /// explicit-`helpful` followed by keyless-`stale` never short-circuits local promotion.
    pub fn resolve_control_plane_recall_targets(
        &self,
        trace_id: &str,
        outcome: &str,
    ) -> Result<Option<(crate::telemetry::TraceProvenance, Vec<String>)>> {
        let trimmed = trace_id.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let redirects = self.shared().scope_redirects.load_full();
        let resolve = |raw: &str| resolve_scope_from_redirects(&redirects, raw);
        self.with_read_snapshot(|conn| {
            let steps_json: Option<String> = conn
                .query_row(
                    "SELECT steps_json FROM recall_traces WHERE trace_id = ?1",
                    [trimmed],
                    |r| r.get(0),
                )
                .optional()?;
            let mut stmt = conn.prepare(
                "SELECT raw_target FROM activation_trace_targets WHERE trace_id = ?1 ORDER BY raw_target ASC",
            )?;
            let durable_targets: Vec<String> = stmt
                .query_map([trimmed], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            if steps_json.is_none() && durable_targets.is_empty() {
                return Ok(None);
            }
            let steps: Vec<serde_json::Value> = steps_json
                .as_deref()
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_default();
            let provenance = crate::telemetry::TraceProvenance::from_control_plane_steps(&steps, &resolve);
            let eligible = collect_cp_eligible_targets(&steps, &durable_targets, outcome);
            Ok(Some((provenance, eligible)))
        })
    }

    pub fn has_control_plane_recall_targets(&self, trace_id: &str) -> Result<bool> {
        Ok(self
            .resolve_control_plane_recall_targets(trace_id, "helpful")?
            .is_some_and(|(_, targets)| !targets.is_empty()))
    }

    pub fn record_local_recall_trace(
        &self,
        input: crate::telemetry::LocalRecallTraceInput<'_>,
    ) -> Result<()> {
        let guard = self.secret_guard();
        let redirects = self.shared().scope_redirects.load_full();
        let resolve = |raw: &str| resolve_scope_from_redirects(&redirects, raw);
        self.shared().telemetry.record_trace(input, &guard, &resolve)
    }

    pub fn get_local_recall_trace(
        &self,
        trace_id: &str,
    ) -> Result<Option<crate::telemetry::LocalRecallTraceRecord>> {
        let now = now_utc_rfc3339();
        self.shared().telemetry.get_trace(trace_id, &now)
    }

    pub fn local_telemetry_stats(&self) -> Result<crate::telemetry::TelemetryStats> {
        let now = now_utc_rfc3339();
        self.shared().telemetry.stats(&now)
    }

    pub fn local_telemetry_db_path(&self) -> PathBuf {
        self.shared().telemetry.db_path().to_path_buf()
    }

    /// Merged diagnostic recall trace view combining Control Plane `recall_traces` and local
    /// `cache/telemetry.db` with non-overlapping lock phases, tombstone suppression, authoritative
    /// outcome overlay, and conservative capture-time scope provenance filtering.
    pub fn list_diagnostic_recall_traces(
        &self,
        limit: usize,
        scope: &ScopeFilter,
    ) -> Result<Vec<RecallTraceRecord>> {
        let capped = limit.clamp(1, 200);
        let now = now_utc_rfc3339();
        let resolved_filter = self.resolve_scope_filter(scope.clone());
        let redirects = self.shared().scope_redirects.load_full();
        let local_rows = self
            .shared()
            .telemetry
            .list_traces(crate::telemetry::MAX_LOCAL_TELEMETRY_ROWS, &now)?;
        let local_ids: Vec<String> = local_rows.iter().map(|r| r.trace_id.clone()).collect();

        let mut cp_window = (capped * 4).clamp(256, 2_048);
        loop {
            let (cp_rows, cp_window_full, last_cp_key, pruned_tombstones) =
                load_cp_traces_and_tombstones(self, cp_window, &local_ids)?;
            let merged = crate::telemetry::merge::merge_diagnostic_recall_traces(
                cp_rows,
                local_rows.clone(),
                &pruned_tombstones,
                &resolved_filter,
                &redirects,
                capped,
            );
            let worst_returned_beats_unseen_cp = merged.len() >= capped
                && match (&last_cp_key, merged.last()) {
                    (Some((lu, lt)), Some(last_vis)) => {
                        (last_vis.updated_at.as_str(), last_vis.trace_id.as_str())
                            >= (lu.as_str(), lt.as_str())
                    }
                    _ => true,
                };
            if worst_returned_beats_unseen_cp || !cp_window_full || cp_window >= 2_048 {
                return Ok(merged);
            }
            cp_window = (cp_window * 2).min(2_048);
        }
    }

    /// Unified chronological activity stream combining explicit timeline_events,
    /// historical daily learnings, and recently updated memories.

    pub fn list_reflection_proposals(
        &self,
        status: Option<&str>,
        limit: usize,
        scope: &ScopeFilter,
    ) -> Result<Vec<ReflectionProposal>> {
        let conn = self.open_read_conn()?;
        let mut sql = String::from(
            "SELECT id, scope_id, kind, status, title, rationale, target_memory_key,
                    payload_json, source_trace_ids_json, source_learning_ids_json,
                    source_turn_refs_json, dream_run_id, created_at, resolved_at
             FROM reflection_proposals WHERE 1=1",
        );
        let mut dyn_params: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(st) = status.filter(|s| !s.is_empty() && *s != "all") {
            sql.push_str(" AND status = ?");
            dyn_params.push(st.to_string().into());
        }
        push_scope_sql(&mut sql, &mut dyn_params, "scope_id", scope);
        sql.push_str(" ORDER BY created_at DESC LIMIT ?");
        dyn_params.push((limit.clamp(1, 200) as i64).into());
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(dyn_params), map_reflection_proposal_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    pub fn get_reflection_proposal(&self, id: &str) -> Result<Option<ReflectionProposal>> {
        let conn = self.open_read_conn()?;
        conn.query_row(
            "SELECT id, scope_id, kind, status, title, rationale, target_memory_key,
                    payload_json, source_trace_ids_json, source_learning_ids_json,
                    source_turn_refs_json, dream_run_id, created_at, resolved_at
             FROM reflection_proposals WHERE id = ?1",
            [id],
            map_reflection_proposal_row,
        )
        .optional()
        .map_err(Into::into)
    }
}

fn resolve_scope_from_redirects(redirects: &BTreeMap<String, String>, raw: &str) -> String {
    let mut cur = raw.trim().to_string();
    for _ in 0..16 {
        let Some(next) = redirects.get(&cur) else {
            break;
        };
        if next == &cur {
            break;
        }
        cur = next.clone();
    }
    cur
}

fn collect_cp_eligible_targets(
    steps: &[serde_json::Value],
    durable_targets: &[String],
    outcome: &str,
) -> Vec<String> {
    let mut keys = std::collections::BTreeSet::new();
    let mut has_retrieval_or_promoted_step = false;
    let mut has_matching_explicit_step = false;
    for st in steps {
        let kind = st.get("kind").and_then(serde_json::Value::as_str);
        if kind == Some("feedback_target") {
            let fb_out = st.get("feedback_outcome").and_then(serde_json::Value::as_str);
            if fb_out.is_none() || fb_out == Some(outcome) {
                has_matching_explicit_step = true;
                for k in st
                    .get("target_keys")
                    .and_then(serde_json::Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    keys.insert(k.to_string());
                }
            }
        } else {
            has_retrieval_or_promoted_step = true;
        }
    }
    let step_targets = crate::activation::resolve_feedback_target_keys(steps, None);
    keys.extend(step_targets);
    if steps.is_empty() || has_retrieval_or_promoted_step || has_matching_explicit_step {
        for k in durable_targets {
            let t = k.trim();
            if !t.is_empty() {
                keys.insert(t.to_string());
            }
        }
    }
    keys.into_iter().collect()
}

type LoadedCpTraceWindow = (
    Vec<RecallTraceRecord>,
    bool,
    Option<(String, String)>,
    std::collections::HashSet<String>,
);

fn load_cp_traces_and_tombstones(
    store: &Store,
    cp_window: usize,
    local_trace_ids: &[String],
) -> Result<LoadedCpTraceWindow> {
    store.with_read_snapshot(|conn| {
        let mut stmt = conn.prepare(
            "SELECT trace_id, session_id, question, steps_json, outcome, notes, missing_target, created_at, updated_at
             FROM recall_traces ORDER BY updated_at DESC, trace_id DESC LIMIT ?1",
        )?;
        let mut rows = stmt
            .query_map([cp_window as i64], map_recall_trace_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let cp_window_full = rows.len() >= cp_window;
        let last_cp_key = rows
            .last()
            .map(|r| (r.updated_at.clone(), r.trace_id.clone()));
        let mut seen: std::collections::HashSet<String> =
            rows.iter().map(|r| r.trace_id.clone()).collect();
        let missing_local_ids: Vec<&String> = local_trace_ids
            .iter()
            .filter(|id| !seen.contains(id.as_str()))
            .collect();
        for chunk in missing_local_ids.chunks(200) {
            let placeholders = std::iter::repeat_n("?", chunk.len())
                .collect::<Vec<_>>()
                .join(",");
            let sql = format!(
                "SELECT trace_id, session_id, question, steps_json, outcome, notes, missing_target, created_at, updated_at
                 FROM recall_traces WHERE trace_id IN ({placeholders})"
            );
            let mut extra_stmt = conn.prepare(&sql)?;
            let params_iter = chunk.iter().map(|s| s.as_str());
            let extra_rows = extra_stmt
                .query_map(rusqlite::params_from_iter(params_iter), map_recall_trace_row)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for row in extra_rows {
                if seen.insert(row.trace_id.clone()) {
                    rows.push(row);
                }
            }
        }
        let mut t_stmt = conn.prepare(
            "SELECT entity_id FROM entity_tombstones
             WHERE entity_kind = 'recall_trace' AND pruned_through_hlc != ''",
        )?;
        let tombstones = t_stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<std::collections::HashSet<String>>>()?;
        Ok((rows, cp_window_full, last_cp_key, tombstones))
    })
}

pub fn eval_case_matches_memory_refs(c: &EvalCaseRecord, targets: &[String]) -> bool {
    let mut refs: Vec<&str> = Vec::new();
    for key in ["source_memory_ids", "memory_ids", "memories"] {
        if let Some(arr) = c.evidence.get(key).and_then(|v| v.as_array()) {
            refs.extend(arr.iter().filter_map(serde_json::Value::as_str));
        }
    }
    for key in ["expected_memory_ids", "start_memory_ids"] {
        if let Some(arr) = c
            .diagnostics
            .get("recall_surface")
            .and_then(|rs| rs.get(key))
            .and_then(|v| v.as_array())
        {
            refs.extend(arr.iter().filter_map(serde_json::Value::as_str));
        }
    }
    refs.iter()
        .any(|r| targets.iter().any(|t| !t.is_empty() && t == r))
}

