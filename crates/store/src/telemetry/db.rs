use super::{
    LocalRecallTraceInput, LocalRecallTraceRecord, TelemetryStats, TraceProvenance,
    LOCAL_TELEMETRY_TTL_DAYS, MAX_LOCAL_TELEMETRY_ROWS, MAX_LOCAL_TELEMETRY_TOTAL_BYTES,
    MAX_LOCAL_TRACE_ROW_BYTES, MAX_LOCAL_TRACE_STEPS, MAX_LOCAL_TRACE_STEP_BYTES,
    MAX_LOCAL_TRACE_TARGETS, MAX_LOCAL_TRACE_TARGET_LEN, MAX_SESSION_ID_LEN, MAX_TRACE_ID_LEN,
};
use crate::activation::resolve_feedback_target_keys;
use super::step_merge::{
    merge_non_empty_min, merge_opt_non_empty_min, merge_recall_steps_bounded,
    normalize_recall_step_bounded,
};
use anyhow::{Context, Result};
use chrono::{DateTime, SecondsFormat, Utc};
use kernel_core::models::checked_sub_days_utc;
use kernel_core::redact::SecretGuard;
use kernel_core::redact_ops::{sanitize_recall_trace_fields, validate_trace_token};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const EVICT_BATCH_LIMIT: usize = 256;
const MAX_LOCAL_QUESTION_BYTES: usize = 4 * 1024;
const MAX_LOCAL_TARGETS_JSON_BYTES: usize = 6 * 1024;
const MAX_LOCAL_LOCATE_STEP_BYTES: usize = 6 * 1024;
const MAX_LOCAL_STEPS_JSON_BYTES: usize = 32 * 1024;

const TELEMETRY_SCHEMA_SQL: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA busy_timeout = 1000;
PRAGMA wal_autocheckpoint = 256;
PRAGMA temp_store = MEMORY;

CREATE TABLE IF NOT EXISTS local_recall_traces (
    trace_id                TEXT PRIMARY KEY,
    provenance_kind         TEXT NOT NULL,
    raw_scope_id            TEXT NOT NULL DEFAULT '',
    session_id              TEXT,
    question                TEXT NOT NULL DEFAULT '',
    steps_json              TEXT NOT NULL DEFAULT '[]',
    target_keys_json        TEXT NOT NULL DEFAULT '[]',
    targets_truncated       INTEGER NOT NULL DEFAULT 0,
    latest_locate_step_json TEXT,
    latest_locate_seq       INTEGER NOT NULL DEFAULT 0,
    approx_bytes            INTEGER NOT NULL DEFAULT 0,
    created_at              TEXT NOT NULL,
    updated_at              TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_local_traces_updated
    ON local_recall_traces(updated_at DESC, trace_id DESC);
CREATE INDEX IF NOT EXISTS idx_local_traces_scope_updated
    ON local_recall_traces(provenance_kind, raw_scope_id, updated_at DESC, trace_id DESC);
"#;

/// Sole registered SQLite opener for per-space bounded local rolling telemetry (`cache/telemetry.db`).
fn open_telemetry_connection(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("create telemetry directory '{}'", parent.display()))?;
    }
    let conn = Connection::open(path)
        .with_context(|| format!("open local telemetry db '{}'", path.display()))?;
    conn.execute_batch(TELEMETRY_SCHEMA_SQL)
        .with_context(|| format!("initialize local telemetry schema '{}'", path.display()))?;
    Ok(conn)
}

pub(crate) struct TelemetryStore {
    db_path: PathBuf,
    conn: Mutex<Option<Connection>>,
}

impl TelemetryStore {
    pub(crate) fn new(db_path: PathBuf) -> Self {
        Self {
            db_path,
            conn: Mutex::new(None),
        }
    }

    pub(crate) fn db_path(&self) -> &Path {
        &self.db_path
    }

    fn ensure_conn_if_present(
        &self,
        slot: &mut Option<Connection>,
        now_rfc3339: &str,
    ) -> Result<bool> {
        if slot.is_none() {
            if !self.db_path.exists() {
                return Ok(false);
            }
            let mut conn = open_telemetry_connection(&self.db_path)?;
            let _ = evict_bounded_in_immediate_tx(&mut conn, now_rfc3339);
            *slot = Some(conn);
        }
        Ok(true)
    }

    fn ensure_conn_mut(
        &self,
        slot: &mut Option<Connection>,
        now_rfc3339: &str,
    ) -> Result<()> {
        if slot.is_none() {
            let mut conn = open_telemetry_connection(&self.db_path)?;
            let _ = evict_bounded_in_immediate_tx(&mut conn, now_rfc3339);
            *slot = Some(conn);
        }
        Ok(())
    }

    pub(crate) fn record_trace(
        &self,
        input: LocalRecallTraceInput<'_>,
        guard: &SecretGuard,
        resolve_scope: &dyn Fn(&str) -> String,
    ) -> Result<()> {
        let trace_id = validate_trace_token("trace_id", input.trace_id, MAX_TRACE_ID_LEN, false)?;
        let session_id = match input.session_id {
            Some(raw) => {
                let s = validate_trace_token("session_id", raw, MAX_SESSION_ID_LEN, true)?;
                (!s.is_empty()).then_some(s)
            }
            None => None,
        };
        let mut question = input.question.to_string();
        let mut step_opt = Some(input.step);
        let mut no_notes = None;
        let mut no_missing = None;
        sanitize_recall_trace_fields(
            &mut question,
            &mut step_opt,
            &mut no_notes,
            &mut no_missing,
            guard,
        )?;
        let sanitized_step = step_opt.expect("step present after sanitization");
        let bounded_question = truncate_utf8_bytes(&question, MAX_LOCAL_QUESTION_BYTES);
        let extracted_targets = extract_bounded_targets(&sanitized_step);
        let is_locate = sanitized_step.get("kind").and_then(Value::as_str) == Some("locate");
        let bounded_locate_step = is_locate.then(|| {
            normalize_recall_step_bounded(sanitized_step.clone(), MAX_LOCAL_LOCATE_STEP_BYTES).2
        });
        let (_, _, bounded_step) =
            normalize_recall_step_bounded(sanitized_step, MAX_LOCAL_TRACE_STEP_BYTES);
        let bounded_provenance = bound_trace_provenance(&input.provenance);

        let norm_now = normalize_utc_millis(input.timestamp);
        let now = norm_now.as_str();
        let mut slot = self.conn.lock().expect("telemetry mutex poisoned");
        self.ensure_conn_mut(&mut slot, now)?;
        let conn = slot.as_mut().expect("telemetry conn initialized");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let existing = load_local_trace_raw(&tx, &trace_id)?;
        let live_existing = existing.filter(|r| is_within_ttl(&r.updated_at, now));
        let merged = build_merged_local_row(
            &trace_id,
            live_existing,
            MergedStepInput {
                provenance: &bounded_provenance,
                session_id: session_id.as_deref(),
                question: &bounded_question,
                bounded_step,
                bounded_locate_step,
                extracted_targets,
                is_locate,
                timestamp: now,
            },
            resolve_scope,
        );
        upsert_local_row(&tx, &merged)?;
        let deleted = evict_bounded(&tx, now)?;
        tx.commit()?;
        if deleted > 0 {
            let _ = conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);");
        }
        Ok(())
    }

    pub(crate) fn get_trace(
        &self,
        trace_id: &str,
        now_rfc3339: &str,
    ) -> Result<Option<LocalRecallTraceRecord>> {
        let trimmed = trace_id.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let cutoff = ttl_cutoff_rfc3339(now_rfc3339);
        let mut slot = self.conn.lock().expect("telemetry mutex poisoned");
        if !self.ensure_conn_if_present(&mut slot, now_rfc3339)? {
            return Ok(None);
        }
        let conn = slot.as_ref().expect("telemetry conn initialized");
        let row = load_local_trace_raw(conn, trimmed)?;
        Ok(row.filter(|r| r.updated_at >= cutoff && is_within_ttl(&r.updated_at, now_rfc3339)))
    }

    pub(crate) fn list_traces(
        &self,
        limit: usize,
        now_rfc3339: &str,
    ) -> Result<Vec<LocalRecallTraceRecord>> {
        let cutoff = ttl_cutoff_rfc3339(now_rfc3339);
        let capped = limit.clamp(1, MAX_LOCAL_TELEMETRY_ROWS) as i64;
        let mut slot = self.conn.lock().expect("telemetry mutex poisoned");
        if !self.ensure_conn_if_present(&mut slot, now_rfc3339)? {
            return Ok(Vec::new());
        }
        let conn = slot.as_ref().expect("telemetry conn initialized");
        let mut stmt = conn.prepare(
            "SELECT trace_id, provenance_kind, raw_scope_id, session_id, question, steps_json,
                    target_keys_json, targets_truncated, latest_locate_step_json,
                    latest_locate_seq, created_at, updated_at
             FROM local_recall_traces
             WHERE updated_at >= ?1
             ORDER BY updated_at DESC, trace_id DESC LIMIT ?2",
        )?;
        let mapped = stmt.query_map(params![cutoff, capped], map_local_trace_row)?;
        let mut out = Vec::new();
        for item in mapped {
            let rec = item?;
            if is_within_ttl(&rec.updated_at, now_rfc3339) {
                out.push(rec);
            }
        }
        Ok(out)
    }

    pub(crate) fn stats(&self, now_rfc3339: &str) -> Result<TelemetryStats> {
        let mut slot = self.conn.lock().expect("telemetry mutex poisoned");
        if !self.ensure_conn_if_present(&mut slot, now_rfc3339)? {
            return Ok(TelemetryStats::default());
        }
        let conn = slot.as_ref().expect("telemetry conn initialized");
        read_stats(conn)
    }
}

struct MergedStepInput<'a> {
    provenance: &'a TraceProvenance,
    session_id: Option<&'a str>,
    question: &'a str,
    bounded_step: Value,
    bounded_locate_step: Option<Value>,
    extracted_targets: (Vec<String>, bool),
    is_locate: bool,
    timestamp: &'a str,
}

struct EncodedLocalRow {
    trace_id: String,
    provenance_kind: &'static str,
    raw_scope_id: String,
    session_id: Option<String>,
    question: String,
    steps_json: String,
    target_keys_json: String,
    targets_truncated: bool,
    latest_locate_step_json: Option<String>,
    latest_locate_seq: i64,
    approx_bytes: usize,
    created_at: String,
    updated_at: String,
}

fn cap_targets_by_serialized_budget(
    candidates: impl IntoIterator<Item = String>,
    prior_truncated: bool,
) -> (Vec<String>, bool) {
    let mut keys = Vec::new();
    let mut truncated = prior_truncated;
    let mut json_bytes = 2usize; // "[]"
    for k in candidates {
        if k.len() > MAX_LOCAL_TRACE_TARGET_LEN {
            truncated = true;
            continue;
        }
        if keys.len() >= MAX_LOCAL_TRACE_TARGETS {
            truncated = true;
            break;
        }
        let encoded_len = serde_json::to_string(&k).map_or(k.len() + 2, |s| s.len());
        let sep = usize::from(!keys.is_empty());
        if json_bytes + sep + encoded_len > MAX_LOCAL_TARGETS_JSON_BYTES {
            truncated = true;
            break;
        }
        json_bytes += sep + encoded_len;
        keys.push(k);
    }
    (keys, truncated)
}

fn extract_bounded_targets(sanitized_step: &Value) -> (Vec<String>, bool) {
    let raw_keys = resolve_feedback_target_keys(std::slice::from_ref(sanitized_step), None);
    cap_targets_by_serialized_budget(raw_keys, false)
}

fn merge_target_keys(
    existing: Vec<String>,
    existing_trunc: bool,
    incoming: Vec<String>,
    incoming_trunc: bool,
) -> (Vec<String>, bool) {
    let mut union = BTreeSet::new();
    let mut truncated = existing_trunc || incoming_trunc;
    for k in existing.into_iter().chain(incoming) {
        if k.len() <= MAX_LOCAL_TRACE_TARGET_LEN {
            union.insert(k);
        } else {
            truncated = true;
        }
    }
    cap_targets_by_serialized_budget(union, truncated)
}

struct MergedLocalFields {
    provenance: TraceProvenance,
    session_id: Option<String>,
    question: String,
    steps: Vec<Value>,
    targets: Vec<String>,
    targets_truncated: bool,
    locate_step: Option<Value>,
    locate_seq: i64,
    created_at: String,
    updated_at: String,
}

fn merge_local_fields(
    existing: Option<LocalRecallTraceRecord>,
    inc: MergedStepInput<'_>,
    resolve_scope: &dyn Fn(&str) -> String,
) -> MergedLocalFields {
    match existing {
        None => MergedLocalFields {
            provenance: inc.provenance.clone(),
            session_id: inc.session_id.map(ToString::to_string),
            question: inc.question.to_string(),
            locate_step: inc.bounded_locate_step,
            locate_seq: i64::from(inc.is_locate),
            steps: merge_recall_steps_bounded(
                Vec::new(),
                vec![inc.bounded_step],
                MAX_LOCAL_TRACE_STEPS,
                MAX_LOCAL_TRACE_STEP_BYTES,
            ),
            targets: inc.extracted_targets.0,
            targets_truncated: inc.extracted_targets.1,
            created_at: inc.timestamp.to_string(),
            updated_at: inc.timestamp.to_string(),
        },
        Some(cur) => {
            let (locate_step, locate_seq) = if inc.is_locate {
                (inc.bounded_locate_step, cur.latest_locate_seq + 1)
            } else {
                (cur.latest_locate_step, cur.latest_locate_seq)
            };
            let (targets, targets_truncated) = merge_target_keys(
                cur.target_keys,
                cur.targets_truncated,
                inc.extracted_targets.0,
                inc.extracted_targets.1,
            );
            let updated_at = if inc.timestamp >= cur.updated_at.as_str() {
                inc.timestamp.to_string()
            } else {
                cur.updated_at
            };
            MergedLocalFields {
                provenance: cur.provenance.join(inc.provenance, resolve_scope),
                session_id: merge_opt_non_empty_min(cur.session_id.as_deref(), inc.session_id),
                question: merge_non_empty_min(&cur.question, inc.question),
                steps: merge_recall_steps_bounded(
                    cur.steps,
                    vec![inc.bounded_step],
                    MAX_LOCAL_TRACE_STEPS,
                    MAX_LOCAL_TRACE_STEP_BYTES,
                ),
                targets,
                targets_truncated,
                locate_step,
                locate_seq,
                created_at: merge_non_empty_min(&cur.created_at, inc.timestamp),
                updated_at,
            }
        }
    }
}

fn build_merged_local_row(
    trace_id: &str,
    existing: Option<LocalRecallTraceRecord>,
    inc: MergedStepInput<'_>,
    resolve_scope: &dyn Fn(&str) -> String,
) -> EncodedLocalRow {
    let mut merged = merge_local_fields(existing, inc, resolve_scope);
    merged.question = truncate_utf8_bytes(&merged.question, MAX_LOCAL_QUESTION_BYTES);
    let (provenance_kind, raw_scope_str) = merged.provenance.to_db_cols();
    let raw_scope_id = raw_scope_str.to_string();
    let target_keys_json = serde_json::to_string(&merged.targets).unwrap_or_else(|_| "[]".into());
    let latest_locate_step_json = merged
        .locate_step
        .as_ref()
        .map(|v| normalize_recall_step_bounded(v.clone(), MAX_LOCAL_LOCATE_STEP_BYTES).2)
        .and_then(|v| serde_json::to_string(&v).ok());
    let mut steps_json = serde_json::to_string(&merged.steps).unwrap_or_else(|_| "[]".into());
    while steps_json.len() > MAX_LOCAL_STEPS_JSON_BYTES && !merged.steps.is_empty() {
        merged.steps.remove(0);
        steps_json = serde_json::to_string(&merged.steps).unwrap_or_else(|_| "[]".into());
    }

    let fixed_bytes = trace_id.len()
        + raw_scope_id.len()
        + merged.session_id.as_ref().map_or(0, String::len)
        + target_keys_json.len()
        + latest_locate_step_json.as_ref().map_or(0, String::len);
    let approx_bytes = fixed_bytes + merged.question.len() + steps_json.len();
    debug_assert!(
        approx_bytes <= MAX_LOCAL_TRACE_ROW_BYTES,
        "local telemetry row exceeded 64 KiB budget: {approx_bytes}"
    );

    EncodedLocalRow {
        trace_id: trace_id.to_string(),
        provenance_kind,
        raw_scope_id,
        session_id: merged.session_id,
        question: merged.question,
        steps_json,
        target_keys_json,
        targets_truncated: merged.targets_truncated,
        latest_locate_step_json,
        latest_locate_seq: merged.locate_seq,
        approx_bytes,
        created_at: merged.created_at,
        updated_at: merged.updated_at,
    }
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

fn upsert_local_row(conn: &Connection, row: &EncodedLocalRow) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO local_recall_traces(
            trace_id, provenance_kind, raw_scope_id, session_id, question, steps_json,
            target_keys_json, targets_truncated, latest_locate_step_json, latest_locate_seq,
            approx_bytes, created_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        params![
            row.trace_id,
            row.provenance_kind,
            row.raw_scope_id,
            row.session_id,
            row.question,
            row.steps_json,
            row.target_keys_json,
            i64::from(row.targets_truncated),
            row.latest_locate_step_json,
            row.latest_locate_seq,
            row.approx_bytes as i64,
            row.created_at,
            row.updated_at,
        ],
    )?;
    Ok(())
}

fn load_local_trace_raw(
    conn: &Connection,
    trace_id: &str,
) -> Result<Option<LocalRecallTraceRecord>> {
    conn.query_row(
        "SELECT trace_id, provenance_kind, raw_scope_id, session_id, question, steps_json,
                target_keys_json, targets_truncated, latest_locate_step_json,
                latest_locate_seq, created_at, updated_at
         FROM local_recall_traces WHERE trace_id = ?1",
        [trace_id],
        map_local_trace_row,
    )
    .optional()
    .map_err(Into::into)
}

fn map_local_trace_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<LocalRecallTraceRecord> {
    let prov_kind: String = r.get(1)?;
    let raw_scope_id: String = r.get(2)?;
    let steps_raw: String = r.get(5)?;
    let targets_raw: String = r.get(6)?;
    let targets_truncated: i64 = r.get(7)?;
    let locate_raw: Option<String> = r.get(8)?;
    Ok(LocalRecallTraceRecord {
        trace_id: r.get(0)?,
        provenance: TraceProvenance::from_db_cols(&prov_kind, &raw_scope_id),
        session_id: r.get(3)?,
        question: r.get(4)?,
        steps: serde_json::from_str(&steps_raw).unwrap_or_default(),
        target_keys: serde_json::from_str(&targets_raw).unwrap_or_default(),
        targets_truncated: targets_truncated != 0,
        latest_locate_step: locate_raw.and_then(|s| serde_json::from_str(&s).ok()),
        latest_locate_seq: r.get(9)?,
        created_at: r.get(10)?,
        updated_at: r.get(11)?,
    })
}

fn read_stats(conn: &Connection) -> Result<TelemetryStats> {
    let (count, bytes): (i64, i64) = conn.query_row(
        "SELECT COUNT(*), COALESCE(SUM(approx_bytes), 0) FROM local_recall_traces",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok(TelemetryStats {
        row_count: count.max(0) as usize,
        total_approx_bytes: bytes.max(0) as usize,
    })
}

fn evict_expired_ttl_rows(conn: &Connection, cutoff: &str) -> Result<usize> {
    let mut deleted = 0usize;
    loop {
        let n = conn.execute(
            "DELETE FROM local_recall_traces WHERE trace_id IN (
                SELECT trace_id FROM local_recall_traces
                WHERE updated_at < ?1
                ORDER BY updated_at ASC, trace_id ASC LIMIT ?2
             )",
            params![cutoff, EVICT_BATCH_LIMIT as i64],
        )?;
        deleted += n;
        if n < EVICT_BATCH_LIMIT {
            break;
        }
    }
    Ok(deleted)
}

fn select_eviction_batch_ids(
    conn: &Connection,
    excess_rows: usize,
    excess_bytes: usize,
) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT trace_id, approx_bytes FROM local_recall_traces
         ORDER BY updated_at ASC, trace_id ASC LIMIT ?1",
    )?;
    let rows = stmt.query_map([EVICT_BATCH_LIMIT as i64], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?.max(0) as usize))
    })?;
    let mut ids = Vec::new();
    let mut freed_bytes = 0usize;
    for item in rows {
        let (tid, sz) = item?;
        ids.push(tid);
        freed_bytes += sz;
        if ids.len() >= excess_rows && freed_bytes >= excess_bytes {
            break;
        }
    }
    Ok(ids)
}

fn evict_bounded(conn: &Connection, now_rfc3339: &str) -> Result<usize> {
    let cutoff = ttl_cutoff_rfc3339(now_rfc3339);
    let mut deleted = evict_expired_ttl_rows(conn, &cutoff)?;
    loop {
        let stats = read_stats(conn)?;
        let excess_rows = stats.row_count.saturating_sub(MAX_LOCAL_TELEMETRY_ROWS);
        let excess_bytes = stats
            .total_approx_bytes
            .saturating_sub(MAX_LOCAL_TELEMETRY_TOTAL_BYTES);
        if excess_rows == 0 && excess_bytes == 0 {
            break;
        }
        let victim_ids = select_eviction_batch_ids(conn, excess_rows, excess_bytes)?;
        if victim_ids.is_empty() {
            break;
        }
        let mut del_stmt = conn.prepare_cached("DELETE FROM local_recall_traces WHERE trace_id = ?1")?;
        for tid in &victim_ids {
            deleted += del_stmt.execute([tid])?;
        }
    }
    Ok(deleted)
}

fn evict_bounded_in_immediate_tx(conn: &mut Connection, now_rfc3339: &str) -> Result<usize> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let deleted = evict_bounded(&tx, now_rfc3339)?;
    tx.commit()?;
    Ok(deleted)
}

fn bound_trace_provenance(prov: &TraceProvenance) -> TraceProvenance {
    const MAX_PROVENANCE_SCOPE_BYTES: usize = 512;
    let (_, raw_scope) = prov.to_db_cols();
    if raw_scope.len() > MAX_PROVENANCE_SCOPE_BYTES {
        TraceProvenance::AllOrUnknown
    } else {
        prov.clone()
    }
}

fn parse_utc(ts: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(ts).ok().map(|dt| dt.with_timezone(&Utc))
}

fn normalize_utc_millis(ts: &str) -> String {
    match parse_utc(ts.trim()) {
        Some(dt) => dt.to_rfc3339_opts(SecondsFormat::Millis, true),
        None => Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
    }
}

fn ttl_cutoff_rfc3339(now_rfc3339: &str) -> String {
    let now = parse_utc(now_rfc3339).unwrap_or_else(Utc::now);
    checked_sub_days_utc(now, LOCAL_TELEMETRY_TTL_DAYS)
        .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn is_within_ttl(updated_at: &str, now_rfc3339: &str) -> bool {
    let Some(upd) = parse_utc(updated_at) else {
        return false;
    };
    let now = parse_utc(now_rfc3339).unwrap_or_else(Utc::now);
    let cutoff = checked_sub_days_utc(now, LOCAL_TELEMETRY_TTL_DAYS)
        .unwrap_or(DateTime::<Utc>::UNIX_EPOCH);
    upd >= cutoff
}
