use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};

pub const FAST_HALF_LIFE_HOURS: f64 = 72.0;
pub const SLOW_HALF_LIFE_HOURS: f64 = 2160.0;

pub struct ActivationRow {
    pub citation_days: u32,
    pub last_cited_day: String,
    pub cited_days_mask: u64,
    pub fast_energy: f64,
    pub slow_energy: f64,
    pub ref_ts: String,
    pub last_touched_at: String,
}

impl ActivationRow {
    fn empty() -> Self {
        Self {
            citation_days: 0,
            last_cited_day: String::new(),
            cited_days_mask: 0,
            fast_energy: 0.0,
            slow_energy: 0.0,
            ref_ts: String::new(),
            last_touched_at: String::new(),
        }
    }
}

pub fn parse_ts_ms(ts: &str) -> Option<i64> {
    match DateTime::parse_from_rfc3339(ts.trim()) {
        Ok(dt) => Some(dt.timestamp_millis()),
        Err(_) => None,
    }
}

pub fn parse_utc_day(raw: &str) -> Option<NaiveDate> {
    let trimmed = raw.trim();
    let prefix = trimmed.get(..10)?;
    NaiveDate::parse_from_str(prefix, "%Y-%m-%d").ok()
}

pub fn hlc_ms_to_rfc3339(ms: i64) -> String {
    let clamped = ms.clamp(0, 253_402_300_799_999);
    Utc.timestamp_millis_opt(clamped)
        .single()
        .expect("clamped utc timestamp")
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub fn compute_activation_score(
    fast_energy: f64,
    slow_energy: f64,
    ref_ts: &str,
    now_ms: i64,
) -> f64 {
    let Some(ref_ms) = parse_ts_ms(ref_ts) else {
        return 0.0;
    };
    let dt_hours = ((now_ms - ref_ms).max(0) as f64) / 3_600_000.0;
    let lambda_f = std::f64::consts::LN_2 / FAST_HALF_LIFE_HOURS;
    let lambda_s = std::f64::consts::LN_2 / SLOW_HALF_LIFE_HOURS;
    let ef = fast_energy * (-lambda_f * dt_hours).exp();
    let es = slow_energy * (-lambda_s * dt_hours).exp();
    let total = (ef + es).max(0.0);
    ((1.0 + total).ln() * 1000.0).round() / 1000.0
}

fn map_string_col0(r: &rusqlite::Row<'_>) -> rusqlite::Result<String> {
    r.get(0)
}

fn map_activation_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ActivationRow> {
    let days_i64: i64 = r.get(0)?;
    let last_day: String = r.get(1)?;
    let mask_i64: i64 = r.get(2)?;
    let fast: f64 = r.get(3)?;
    let slow: f64 = r.get(4)?;
    let ref_ts: String = r.get(5)?;
    let touched: String = r.get(6)?;
    Ok(ActivationRow {
        citation_days: days_i64.max(0) as u32,
        last_cited_day: last_day,
        cited_days_mask: mask_i64 as u64,
        fast_energy: fast,
        slow_energy: slow,
        ref_ts,
        last_touched_at: touched,
    })
}

fn map_activation_keyed_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, ActivationRow)> {
    let key: String = r.get(0)?;
    let days_i64: i64 = r.get(1)?;
    let last_day: String = r.get(2)?;
    let mask_i64: i64 = r.get(3)?;
    let fast: f64 = r.get(4)?;
    let slow: f64 = r.get(5)?;
    let ref_ts: String = r.get(6)?;
    let touched: String = r.get(7)?;
    Ok((
        key,
        ActivationRow {
            citation_days: days_i64.max(0) as u32,
            last_cited_day: last_day,
            cited_days_mask: mask_i64 as u64,
            fast_energy: fast,
            slow_energy: slow,
            ref_ts,
            last_touched_at: touched,
        },
    ))
}

pub fn load_activation_map(conn: &Connection) -> rusqlite::Result<HashMap<String, ActivationRow>> {
    let mut stmt = conn.prepare(
        "SELECT memory_key, citation_days, last_cited_day, cited_days_mask,
                fast_energy, slow_energy, ref_ts, last_touched_at
         FROM memory_activation_stats",
    )?;
    let rows = stmt.query_map([], map_activation_keyed_row)?;
    let mut map = HashMap::new();
    for r in rows {
        let (k, row) = r?;
        map.insert(k, row);
    }
    Ok(map)
}

fn resolve_canonical_memory_key(
    tx: &Transaction<'_>,
    raw_target: &str,
) -> rusqlite::Result<Option<String>> {
    let trimmed = raw_target.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let found_res = tx.query_row(
        "SELECT key FROM memories WHERE key = ?1 OR id = ?1 LIMIT 1",
        [trimmed],
        map_string_col0,
    );
    let found: Option<String> = found_res.optional()?;
    match found {
        Some(k) => Ok(Some(k)),
        None => Ok(Some(trimmed.to_string())),
    }
}

/// Apply a commutative two-component energy pulse and optional 64-day bitmask citation check.
pub fn apply_activation_pulse(
    tx: &Transaction<'_>,
    raw_target: &str,
    event_ts: &str,
    citation_day_opt: Option<&str>,
    delta_fast: f64,
    delta_slow: f64,
) -> rusqlite::Result<()> {
    let Some(mem_key) = resolve_canonical_memory_key(tx, raw_target)? else {
        return Ok(());
    };
    let Some(ev_ms) = parse_ts_ms(event_ts) else {
        return Ok(());
    };
    let cur_res = tx.query_row(
        "SELECT citation_days, last_cited_day, cited_days_mask,
                fast_energy, slow_energy, ref_ts, last_touched_at
         FROM memory_activation_stats WHERE memory_key = ?1",
        [&mem_key],
        map_activation_row,
    );
    let mut cur = match cur_res.optional()? {
        Some(r) => r,
        None => ActivationRow::empty(),
    };

    if let Some(day) = citation_day_opt.and_then(parse_utc_day) {
        let day_fmt = day.format("%Y-%m-%d").to_string();
        match parse_utc_day(&cur.last_cited_day) {
            None => {
                cur.last_cited_day = day_fmt;
                cur.cited_days_mask = 1u64;
                cur.citation_days += 1;
            }
            Some(prev_day) => {
                let diff = (day - prev_day).num_days();
                if diff > 0 {
                    cur.cited_days_mask = if diff >= 64 {
                        1u64
                    } else {
                        (cur.cited_days_mask << (diff as u32)) | 1u64
                    };
                    cur.last_cited_day = day_fmt;
                    cur.citation_days += 1;
                } else {
                    let back = (-diff) as i64;
                    if back < 64 {
                        let bit = 1u64 << (back as u32);
                        if (cur.cited_days_mask & bit) != 0 {
                            // Same-day citation already recorded (e.g. synced from another device).
                            return Ok(());
                        }
                        cur.cited_days_mask |= bit;
                        cur.citation_days += 1;
                    } else {
                        cur.citation_days += 1;
                    }
                }
            }
        }
    }

    let lambda_f = std::f64::consts::LN_2 / FAST_HALF_LIFE_HOURS;
    let lambda_s = std::f64::consts::LN_2 / SLOW_HALF_LIFE_HOURS;
    let ts_trimmed = event_ts.trim();

    match parse_ts_ms(&cur.ref_ts) {
        None => {
            cur.fast_energy = delta_fast;
            cur.slow_energy = delta_slow;
            cur.ref_ts = ts_trimmed.to_string();
        }
        Some(ref_ms) if ev_ms >= ref_ms => {
            let dt_h = ((ev_ms - ref_ms) as f64) / 3_600_000.0;
            cur.fast_energy = cur.fast_energy * (-lambda_f * dt_h).exp() + delta_fast;
            cur.slow_energy = cur.slow_energy * (-lambda_s * dt_h).exp() + delta_slow;
            cur.ref_ts = ts_trimmed.to_string();
        }
        Some(ref_ms) => {
            let dt_h = ((ref_ms - ev_ms) as f64) / 3_600_000.0;
            cur.fast_energy += delta_fast * (-lambda_f * dt_h).exp();
            cur.slow_energy += delta_slow * (-lambda_s * dt_h).exp();
        }
    }

    if (delta_fast > 0.0 || delta_slow > 0.0) && ts_trimmed > cur.last_touched_at.as_str() {
        cur.last_touched_at = ts_trimmed.to_string();
    }

    let exec_res = tx.execute(
        "INSERT INTO memory_activation_stats(
            memory_key, citation_days, last_cited_day, cited_days_mask,
            fast_energy, slow_energy, ref_ts, last_touched_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(memory_key) DO UPDATE SET
            citation_days = excluded.citation_days,
            last_cited_day = excluded.last_cited_day,
            cited_days_mask = excluded.cited_days_mask,
            fast_energy = excluded.fast_energy,
            slow_energy = excluded.slow_energy,
            ref_ts = excluded.ref_ts,
            last_touched_at = excluded.last_touched_at",
        params![
            mem_key,
            cur.citation_days as i64,
            cur.last_cited_day,
            cur.cited_days_mask as i64,
            cur.fast_energy,
            cur.slow_energy,
            cur.ref_ts,
            cur.last_touched_at,
        ],
    );
    exec_res.and(Ok(()))
}

fn push_non_empty_key(keys: &mut BTreeSet<String>, raw: &str) {
    let trimmed = raw.trim();
    if !trimmed.is_empty() {
        keys.insert(trimmed.to_string());
    }
}

fn collect_step_target_keys(steps: &[Value]) -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    for st in steps {
        for k in st["key"].as_str().into_iter() {
            push_non_empty_key(&mut keys, k);
        }
        for field in ["keys", "hits"] {
            for k in st[field]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                push_non_empty_key(&mut keys, k);
            }
        }
        if st["kind"].as_str() == Some("navigate") && st["mode"].as_str() == Some("expand") {
            for k in st["returned"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                push_non_empty_key(&mut keys, k);
            }
        }
    }
    keys
}

pub fn resolve_feedback_target_keys(all_steps: &[Value], new_step: Option<&Value>) -> BTreeSet<String> {
    let mut explicit = BTreeSet::new();
    if let Some(st) = new_step {
        for k in st["target_keys"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            push_non_empty_key(&mut explicit, k);
        }
    }
    if explicit.is_empty() {
        collect_step_target_keys(all_steps)
    } else {
        explicit
    }
}

pub fn upsert_activation_pulses(
    actor_kind: &str,
    actor_client: &str,
    provenance: &Value,
) -> (f64, f64) {
    if actor_kind.eq_ignore_ascii_case("importer") || actor_client.eq_ignore_ascii_case("importer")
    {
        return (0.0, 0.15);
    }
    if matches!(actor_kind, "dream" | "reflect")
        || matches!(actor_client, "dream" | "reflect")
        || provenance
            .get("reflection_proposal_id")
            .and_then(Value::as_str)
            .is_some()
    {
        return (0.25, 0.25);
    }
    (1.60, 0.25)
}

pub fn apply_recall_trace_activation(
    tx: &Transaction<'_>,
    all_steps: &[Value],
    new_step: Option<&Value>,
    new_outcome: Option<&str>,
    timestamp: &str,
) -> rusqlite::Result<()> {
    if let Some(st) = new_step {
        match st["kind"].as_str().unwrap_or("") {
            "get_batch" => {
                let day = st["day"].as_str().unwrap_or(timestamp);
                for k in st["keys"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    apply_activation_pulse(tx, k, timestamp, Some(day), 1.00, 0.60)?;
                }
            }
            "get" => {
                for k in st["key"].as_str().into_iter() {
                    apply_activation_pulse(tx, k, timestamp, Some(timestamp), 1.00, 0.60)?;
                }
            }
            "navigate" if st["mode"].as_str() == Some("expand") => {
                for k in st["start_ids"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    apply_activation_pulse(tx, k, timestamp, None, 0.35, 0.15)?;
                }
            }
            _ => {}
        }
    }

    match new_outcome {
        Some("helpful") => {
            for k in resolve_feedback_target_keys(all_steps, new_step) {
                apply_activation_pulse(tx, &k, timestamp, None, 1.20, 0.80)?;
            }
        }
        Some("stale") => {
            for k in resolve_feedback_target_keys(all_steps, new_step) {
                apply_activation_pulse(tx, &k, timestamp, None, -0.80, -0.40)?;
            }
        }
        _ => {}
    }
    Ok(())
}
