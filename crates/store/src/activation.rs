use chrono::{NaiveDate, TimeZone, Utc};
use rusqlite::{Connection, OptionalExtension, Transaction};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};

pub use crate::activation_facts::{
    parse_ts_ms, parse_utc_day, FAST_HALF_LIFE_HOURS, SLOW_HALF_LIFE_HOURS,
};
pub(crate) use crate::activation_facts::{
    activation_facts_exist_in_tx, f64_to_milli, record_citation_day_in_tx, record_pulse_in_tx,
    record_trace_feedback_in_tx, record_trace_target_in_tx, reproject_activation_for_memory_in_tx,
    reproject_all_activation_stats_in_tx,
};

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
    pub fn empty() -> Self {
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

pub fn load_activation_row(
    conn: &Connection,
    memory_key: &str,
) -> rusqlite::Result<Option<ActivationRow>> {
    conn.query_row(
        "SELECT citation_days, last_cited_day, cited_days_mask,
                fast_energy, slow_energy, ref_ts, last_touched_at
         FROM memory_activation_stats
         WHERE memory_key = ?1",
        [memory_key],
        map_activation_row,
    )
    .optional()
}

/// Record a deterministic op-scoped activation fact (`activation_citation_days` or
/// `activation_pulses`) and reproject `memory_activation_stats` for the canonical key.
pub(crate) fn record_activation_pulse_for_op(
    tx: &Transaction<'_>,
    op_id: &str,
    kind_tag: &str,
    raw_target: &str,
    event_ts: &str,
    citation_day_opt: Option<&str>,
    delta_fast: f64,
    delta_slow: f64,
) -> rusqlite::Result<Option<String>> {
    let trimmed = raw_target.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if let Some(day_raw) = citation_day_opt {
        return record_citation_day_in_tx(tx, trimmed, day_raw);
    }
    let pulse_id = format!("{kind_tag}:{op_id}:{trimmed}");
    record_pulse_in_tx(
        tx,
        &pulse_id,
        trimmed,
        event_ts,
        f64_to_milli(delta_fast),
        f64_to_milli(delta_slow),
    )
}

/// Apply a commutative two-component energy pulse or exact UTC-day citation directly.
/// Returns `Ok(Some(canonical_memory_key))` when `memory_activation_stats` was updated.
pub fn apply_activation_pulse(
    tx: &Transaction<'_>,
    raw_target: &str,
    event_ts: &str,
    citation_day_opt: Option<&str>,
    delta_fast: f64,
    delta_slow: f64,
) -> rusqlite::Result<Option<String>> {
    let trimmed = raw_target.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if let Some(day_raw) = citation_day_opt {
        if parse_ts_ms(event_ts).is_none() {
            return Ok(None);
        }
        return record_citation_day_in_tx(tx, trimmed, day_raw);
    }
    let Some(ts_ms) = parse_ts_ms(event_ts) else {
        return Ok(None);
    };
    let fm = f64_to_milli(delta_fast);
    let sm = f64_to_milli(delta_slow);
    let pulse_id = format!("d:{ts_ms}:{fm}:{sm}:{trimmed}");
    record_pulse_in_tx(tx, &pulse_id, trimmed, event_ts, fm, sm)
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
        if st["kind"].as_str() == Some("feedback_target") {
            continue;
        }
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

fn update_citation_mask_legacy(cur: &mut ActivationRow, day: NaiveDate) -> bool {
    let day_fmt = day.format("%Y-%m-%d").to_string();
    match parse_utc_day(&cur.last_cited_day) {
        None => {
            cur.last_cited_day = day_fmt;
            cur.cited_days_mask = 1u64;
            cur.citation_days += 1;
            true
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
                true
            } else {
                let back = -diff;
                if back < 64 {
                    let bit = 1u64 << (back as u32);
                    if (cur.cited_days_mask & bit) != 0 {
                        return false;
                    }
                    cur.cited_days_mask |= bit;
                }
                cur.citation_days += 1;
                true
            }
        }
    }
}

fn apply_energy_pulse_legacy(
    cur: &mut ActivationRow,
    ev_ms: i64,
    ts_trimmed: &str,
    delta_fast: f64,
    delta_slow: f64,
) {
    let lambda_f = std::f64::consts::LN_2 / FAST_HALF_LIFE_HOURS;
    let lambda_s = std::f64::consts::LN_2 / SLOW_HALF_LIFE_HOURS;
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
}

/// Legacy row-level fallback merge used only for synthetic snapshots lacking raw activation fact
/// tables; real snapshots always converge via exact G-Set union + deterministic reprojection.
pub fn merge_activation_rows(a: ActivationRow, b: ActivationRow) -> ActivationRow {
    let (mut base, other) = if (a.ref_ts.as_str(), a.last_touched_at.as_str(), a.last_cited_day.as_str())
        >= (b.ref_ts.as_str(), b.last_touched_at.as_str(), b.last_cited_day.as_str())
    {
        (a, b)
    } else {
        (b, a)
    };
    if other.last_touched_at > base.last_touched_at {
        base.last_touched_at = other.last_touched_at.clone();
    }
    let Some(other_day) = parse_utc_day(&other.last_cited_day) else {
        base.citation_days = base
            .citation_days
            .max(other.citation_days)
            .max(base.cited_days_mask.count_ones());
        return base;
    };
    let mask = if other.cited_days_mask != 0 {
        other.cited_days_mask
    } else {
        1u64
    };
    for bit_idx in 0..64u32 {
        if (mask & (1u64 << bit_idx)) == 0 {
            continue;
        }
        let Some(day) = kernel_core::models::checked_sub_days_date(other_day, i64::from(bit_idx)) else {
            continue;
        };
        if let Some(base_day) = parse_utc_day(&base.last_cited_day) {
            if (base_day - day).num_days() >= 64 {
                continue;
            }
        }
        if update_citation_mask_legacy(&mut base, day) {
            let canon_ts = format!("{}T00:00:00Z", day.format("%Y-%m-%d"));
            if let Some(canon_ms) = parse_ts_ms(&canon_ts) {
                apply_energy_pulse_legacy(&mut base, canon_ms, &canon_ts, 1.00, 0.60);
            }
        }
    }
    base.citation_days = base
        .citation_days
        .max(other.citation_days)
        .max(base.cited_days_mask.count_ones());
    base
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

fn explicit_feedback_targets(new_step: Option<&Value>) -> Option<Vec<String>> {
    let st = new_step?;
    if st["kind"].as_str() != Some("feedback_target") {
        return None;
    }
    if st.get("explicit").and_then(Value::as_bool) == Some(false) {
        return None;
    }
    let keys: Vec<String> = st["target_keys"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect();
    (!keys.is_empty()).then_some(keys)
}

pub struct RecallTraceActivationInput<'a> {
    pub op_id: &'a str,
    pub trace_id: &'a str,
    pub new_step: Option<&'a Value>,
    pub new_outcome: Option<&'a str>,
    pub timestamp: &'a str,
}

fn record_recall_step_facts_in_tx(
    tx: &Transaction<'_>,
    op_id: &str,
    trace_id: &str,
    st: &Value,
    timestamp: &str,
    touched: &mut BTreeSet<String>,
) -> rusqlite::Result<()> {
    match st["kind"].as_str().unwrap_or("") {
        "get_batch" => {
            let day = st["day"].as_str().unwrap_or(timestamp);
            for k in st["keys"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                touched.extend(record_citation_day_in_tx(tx, k, day)?);
            }
        }
        "get" => {
            for k in st["key"].as_str().into_iter() {
                touched.extend(record_citation_day_in_tx(tx, k, timestamp)?);
            }
        }
        "navigate" if st["mode"].as_str() == Some("expand") => {
            for k in st["start_ids"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                touched.extend(record_activation_pulse_for_op(
                    tx, op_id, "n", k, timestamp, None, 0.35, 0.15,
                )?);
            }
        }
        _ => {}
    }
    for k in collect_step_target_keys(std::slice::from_ref(st)) {
        touched.extend(record_trace_target_in_tx(tx, trace_id, &k)?);
    }
    Ok(())
}

pub fn apply_recall_trace_activation(
    tx: &Transaction<'_>,
    input: &RecallTraceActivationInput<'_>,
) -> rusqlite::Result<BTreeSet<String>> {
    let mut touched = BTreeSet::new();
    if let Some(st) = input.new_step {
        record_recall_step_facts_in_tx(
            tx,
            input.op_id,
            input.trace_id,
            st,
            input.timestamp,
            &mut touched,
        )?;
    }
    if let Some(out) = input.new_outcome {
        if let Some((df, ds)) = match out {
            "helpful" => Some((1.20, 0.80)),
            "stale" => Some((-0.80, -0.40)),
            _ => None,
        } {
            if let Some(explicit) = explicit_feedback_targets(input.new_step) {
                let tag = format!("fx:{out}");
                for k in explicit {
                    touched.extend(record_activation_pulse_for_op(
                        tx,
                        input.op_id,
                        &tag,
                        &k,
                        input.timestamp,
                        None,
                        df,
                        ds,
                    )?);
                }
            } else {
                touched.extend(record_trace_feedback_in_tx(
                    tx,
                    input.op_id,
                    input.trace_id,
                    out,
                    input.timestamp,
                )?);
            }
        }
    }
    Ok(touched)
}
