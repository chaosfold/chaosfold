//! Exact Activation Semilattice raw G-Set persistence and deterministic projection (`Wave 3`).
//!
//! Stores immutable raw activation facts (`activation_citation_days`, `activation_pulses`,
//! `activation_trace_targets`, `activation_trace_feedbacks`) without destructive rewriting, then
//! deterministically resolves `(key | id | alias_id) -> canonical memory_key` and folds sorted
//! `(ts_ms, pulse_id)` events into `memory_activation_stats`.
//!
//! Guarantees:
//! - Exact citation days past any 64-day horizon (`P1-03`).
//! - Permutation-invariant signed two-component decay without intermediate clamping (`P1-04`).
//! - Order-independent `P(id) -> M(id, key)` vs `M(id, key) -> P(id)` and alias merges.
//! - Order-independent relational join `activation_trace_targets ⋈ activation_trace_feedbacks`,
//!   fully decoupled from `recall_traces` retention pruning.

use chrono::{DateTime, NaiveDate, SecondsFormat, TimeZone, Utc};
use rusqlite::{params, OptionalExtension, Transaction};
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub const FAST_HALF_LIFE_HOURS: f64 = 72.0;
pub const SLOW_HALF_LIFE_HOURS: f64 = 2160.0;

pub fn parse_ts_ms(ts: &str) -> Option<i64> {
    match DateTime::parse_from_rfc3339(ts.trim()) {
        Ok(dt) => Some(dt.timestamp_millis()),
        Err(_) => None,
    }
}

/// Parse a canonical UTC calendar day (`YYYY-MM-DD`) in `[1970-01-01, 2199-12-31]`.
/// RFC3339 timestamps with timezone offsets are converted to UTC BEFORE extracting the date
/// so `2026-02-10T23:30:00-05:00` normalizes cleanly to `2026-02-11` (`Wave 3`).
pub fn parse_utc_day(raw: &str) -> Option<NaiveDate> {
    let trimmed = raw.trim();
    let date = if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        dt.with_timezone(&Utc).date_naive()
    } else if trimmed.len() == 10 {
        NaiveDate::parse_from_str(trimmed, "%Y-%m-%d").ok()?
    } else {
        return None;
    };
    let min_d = NaiveDate::from_ymd_opt(1970, 1, 1)?;
    let max_d = NaiveDate::from_ymd_opt(2199, 12, 31)?;
    (date >= min_d && date <= max_d).then_some(date)
}

pub(crate) const CITATION_FAST_MILLI: i64 = 1000;
pub(crate) const CITATION_SLOW_MILLI: i64 = 600;
pub(crate) const HELPFUL_FAST_MILLI: i64 = 1200;
pub(crate) const HELPFUL_SLOW_MILLI: i64 = 800;
pub(crate) const STALE_FAST_MILLI: i64 = -800;
pub(crate) const STALE_SLOW_MILLI: i64 = -400;

pub(crate) fn f64_to_milli(v: f64) -> i64 {
    (v * 1000.0).round() as i64
}

pub(crate) fn format_utc_ms_canonical(ms: i64) -> String {
    let clamped = ms.clamp(0, 253_402_300_799_999);
    let dt = Utc
        .timestamp_millis_opt(clamped)
        .single()
        .expect("clamped utc timestamp");
    let fmt = if clamped.rem_euclid(1000) == 0 {
        SecondsFormat::Secs
    } else {
        SecondsFormat::Millis
    };
    dt.to_rfc3339_opts(fmt, true)
}

fn day_utc_midnight_ms(day: NaiveDate) -> i64 {
    day.and_hms_opt(0, 0, 0)
        .expect("midnight utc")
        .and_utc()
        .timestamp_millis()
}

pub(crate) fn outcome_milli(outcome: &str) -> Option<(i64, i64)> {
    match outcome {
        "helpful" => Some((HELPFUL_FAST_MILLI, HELPFUL_SLOW_MILLI)),
        "stale" => Some((STALE_FAST_MILLI, STALE_SLOW_MILLI)),
        _ => None,
    }
}

struct TargetGroup {
    canonical_key: String,
    raw_targets: BTreeSet<String>,
    stale_stat_keys: Vec<String>,
}

fn resolve_target_group_in_tx(
    tx: &Transaction<'_>,
    trimmed: &str,
) -> rusqlite::Result<TargetGroup> {
    let aliased: Option<String> = tx
        .query_row(
            "SELECT canonical_id FROM memory_id_aliases WHERE alias_id = ?1 LIMIT 1",
            [trimmed],
            |r| r.get(0),
        )
        .optional()?;
    let lookup_id = aliased.as_deref().unwrap_or(trimmed);
    let found: Option<(String, String)> = tx
        .query_row(
            "SELECT id, key FROM memories WHERE key = ?1 OR id = ?2 OR id = ?1 LIMIT 1",
            params![trimmed, lookup_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((mem_id, mem_key)) = found {
        if let Some(group) = build_memory_target_group_in_tx(tx, &mem_id, &mem_key, &[])? {
            return Ok(group);
        }
    }
    let mut raw_targets = BTreeSet::new();
    raw_targets.insert(trimmed.to_string());
    Ok(TargetGroup {
        canonical_key: trimmed.to_string(),
        raw_targets,
        stale_stat_keys: Vec::new(),
    })
}

fn build_memory_target_group_in_tx(
    tx: &Transaction<'_>,
    mem_id: &str,
    mem_key: &str,
    extra_aliases: &[&str],
) -> rusqlite::Result<Option<TargetGroup>> {
    let key_trimmed = mem_key.trim();
    if key_trimmed.is_empty() {
        return Ok(None);
    }
    let mut raw_targets = BTreeSet::new();
    raw_targets.insert(key_trimmed.to_string());
    if !mem_id.trim().is_empty() {
        raw_targets.insert(mem_id.trim().to_string());
    }
    for a in extra_aliases {
        if !a.trim().is_empty() {
            raw_targets.insert(a.trim().to_string());
        }
    }
    let mut stmt = tx.prepare(
        "SELECT alias_id FROM memory_id_aliases WHERE canonical_id = ?1 ORDER BY alias_id ASC",
    )?;
    for row in stmt.query_map([mem_id], |r| r.get::<_, String>(0))? {
        let alias = row?;
        if !alias.trim().is_empty() {
            raw_targets.insert(alias);
        }
    }
    let stale_stat_keys: Vec<String> = raw_targets
        .iter()
        .filter(|t| t.as_str() != key_trimmed)
        .cloned()
        .collect();
    Ok(Some(TargetGroup {
        canonical_key: key_trimmed.to_string(),
        raw_targets,
        stale_stat_keys,
    }))
}

#[derive(Default)]
struct ActivationFactsBucket {
    days: BTreeSet<NaiveDate>,
    pulses: BTreeMap<(i64, String), (i64, i64)>,
}

fn load_group_facts_in_tx(
    tx: &Transaction<'_>,
    raw_targets: &BTreeSet<String>,
) -> rusqlite::Result<ActivationFactsBucket> {
    let mut bucket = ActivationFactsBucket::default();
    let mut day_stmt = tx.prepare_cached(
        "SELECT day_utc FROM activation_citation_days WHERE raw_target = ?1",
    )?;
    let mut pulse_stmt = tx.prepare_cached(
        "SELECT pulse_id, ts_ms, fast_milli, slow_milli FROM activation_pulses WHERE raw_target = ?1",
    )?;
    let mut fb_stmt = tx.prepare_cached(
        "SELECT f.op_id, f.outcome, f.ts_ms
         FROM activation_trace_targets t
         JOIN activation_trace_feedbacks f ON f.trace_id = t.trace_id
         WHERE t.raw_target = ?1",
    )?;
    for target in raw_targets {
        for row in day_stmt.query_map([target], |r| r.get::<_, String>(0))? {
            if let Some(d) = parse_utc_day(&row?) {
                bucket.days.insert(d);
            }
        }
        for row in pulse_stmt.query_map([target], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })? {
            let (pid, ts_ms, fm, sm) = row?;
            bucket.pulses.insert((ts_ms, pid), (fm, sm));
        }
        for row in fb_stmt.query_map([target], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })? {
            let (op_id, outcome, ts_ms) = row?;
            if let Some((fm, sm)) = outcome_milli(&outcome) {
                let pid = format!("ft:{op_id}");
                bucket.pulses.insert((ts_ms, pid), (fm, sm));
            }
        }
    }
    Ok(bucket)
}

fn compute_citation_fields(days: &BTreeSet<NaiveDate>) -> (u32, String, u64) {
    let Some(&last_day) = days.iter().next_back() else {
        return (0, String::new(), 0);
    };
    let mut mask = 0u64;
    for &d in days.iter().rev() {
        let back = (last_day - d).num_days();
        if back >= 64 {
            break;
        }
        if back >= 0 {
            mask |= 1u64 << (back as u32);
        }
    }
    (days.len() as u32, last_day.format("%Y-%m-%d").to_string(), mask)
}

fn fold_and_upsert_bucket_in_tx(
    tx: &Transaction<'_>,
    canonical_key: &str,
    mut bucket: ActivationFactsBucket,
) -> rusqlite::Result<bool> {
    for &day in &bucket.days {
        let ms = day_utc_midnight_ms(day);
        let pid = format!("c:{}", day.format("%Y-%m-%d"));
        bucket
            .pulses
            .insert((ms, pid), (CITATION_FAST_MILLI, CITATION_SLOW_MILLI));
    }
    if bucket.pulses.is_empty() && bucket.days.is_empty() {
        tx.execute(
            "DELETE FROM memory_activation_stats WHERE memory_key = ?1",
            [canonical_key],
        )?;
        return Ok(false);
    }
    let (citation_days, last_cited_day, cited_days_mask) = compute_citation_fields(&bucket.days);
    let lambda_f = std::f64::consts::LN_2 / FAST_HALF_LIFE_HOURS;
    let lambda_s = std::f64::consts::LN_2 / SLOW_HALF_LIFE_HOURS;
    let mut fast_energy = 0.0_f64;
    let mut slow_energy = 0.0_f64;
    let mut prev_ms: Option<i64> = None;
    let mut last_pos_ms: Option<i64> = None;
    for ((ev_ms, _pid), (fm, sm)) in &bucket.pulses {
        if let Some(p_ms) = prev_ms {
            let dt_h = ((*ev_ms - p_ms).max(0) as f64) / 3_600_000.0;
            if dt_h > 0.0 {
                fast_energy *= (-lambda_f * dt_h).exp();
                slow_energy *= (-lambda_s * dt_h).exp();
            }
        }
        fast_energy += (*fm as f64) / 1000.0;
        slow_energy += (*sm as f64) / 1000.0;
        prev_ms = Some(*ev_ms);
        if *fm > 0 || *sm > 0 {
            last_pos_ms = Some(last_pos_ms.map_or(*ev_ms, |cur| cur.max(*ev_ms)));
        }
    }
    let ref_ts = prev_ms.map(format_utc_ms_canonical).unwrap_or_default();
    let last_touched_at = last_pos_ms.map(format_utc_ms_canonical).unwrap_or_default();
    tx.execute(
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
            canonical_key,
            citation_days as i64,
            last_cited_day,
            cited_days_mask as i64,
            fast_energy,
            slow_energy,
            ref_ts,
            last_touched_at,
        ],
    )?;
    Ok(true)
}

fn project_group_in_tx(tx: &Transaction<'_>, group: TargetGroup) -> rusqlite::Result<Option<String>> {
    for stale_key in &group.stale_stat_keys {
        tx.execute(
            "DELETE FROM memory_activation_stats WHERE memory_key = ?1",
            [stale_key],
        )?;
    }
    let bucket = load_group_facts_in_tx(tx, &group.raw_targets)?;
    let wrote = fold_and_upsert_bucket_in_tx(tx, &group.canonical_key, bucket)?;
    Ok(wrote.then_some(group.canonical_key))
}

pub(crate) fn record_citation_day_in_tx(
    tx: &Transaction<'_>,
    raw_target: &str,
    day_raw: &str,
) -> rusqlite::Result<Option<String>> {
    let trimmed = raw_target.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let Some(day) = parse_utc_day(day_raw) else {
        return Ok(None);
    };
    let day_fmt = day.format("%Y-%m-%d").to_string();
    let inserted = tx.execute(
        "INSERT OR IGNORE INTO activation_citation_days(raw_target, day_utc) VALUES (?1, ?2)",
        params![trimmed, &day_fmt],
    )?;
    let group = resolve_target_group_in_tx(tx, trimmed)?;
    if inserted == 0 {
        let already_present: Option<i64> = tx
            .query_row(
                "SELECT 1 FROM memory_activation_stats WHERE memory_key = ?1 LIMIT 1",
                [&group.canonical_key],
                |r| r.get(0),
            )
            .optional()?;
        if already_present.is_some() {
            return Ok(None);
        }
    }
    project_group_in_tx(tx, group)
}

pub(crate) fn record_pulse_in_tx(
    tx: &Transaction<'_>,
    pulse_id: &str,
    raw_target: &str,
    event_ts: &str,
    fast_milli: i64,
    slow_milli: i64,
) -> rusqlite::Result<Option<String>> {
    let trimmed = raw_target.trim();
    if trimmed.is_empty() || pulse_id.trim().is_empty() {
        return Ok(None);
    }
    let Some(ts_ms) = parse_ts_ms(event_ts) else {
        return Ok(None);
    };
    tx.execute(
        "INSERT OR IGNORE INTO activation_pulses(pulse_id, raw_target, ts_ms, fast_milli, slow_milli)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![pulse_id, trimmed, ts_ms, fast_milli, slow_milli],
    )?;
    let group = resolve_target_group_in_tx(tx, trimmed)?;
    project_group_in_tx(tx, group)
}

pub(crate) fn record_trace_target_in_tx(
    tx: &Transaction<'_>,
    trace_id: &str,
    raw_target: &str,
) -> rusqlite::Result<Option<String>> {
    let tid = trace_id.trim();
    let target = raw_target.trim();
    if tid.is_empty() || target.is_empty() {
        return Ok(None);
    }
    tx.execute(
        "INSERT OR IGNORE INTO activation_trace_targets(trace_id, raw_target) VALUES (?1, ?2)",
        params![tid, target],
    )?;
    let has_feedback: Option<i64> = tx
        .query_row(
            "SELECT 1 FROM activation_trace_feedbacks WHERE trace_id = ?1 LIMIT 1",
            [tid],
            |r| r.get(0),
        )
        .optional()?;
    if has_feedback.is_none() {
        return Ok(None);
    }
    let group = resolve_target_group_in_tx(tx, target)?;
    project_group_in_tx(tx, group)
}

pub(crate) fn record_trace_feedback_in_tx(
    tx: &Transaction<'_>,
    op_id: &str,
    trace_id: &str,
    outcome: &str,
    event_ts: &str,
) -> rusqlite::Result<BTreeSet<String>> {
    let mut touched = BTreeSet::new();
    let tid = trace_id.trim();
    if tid.is_empty() || op_id.trim().is_empty() || outcome_milli(outcome).is_none() {
        return Ok(touched);
    }
    let Some(ts_ms) = parse_ts_ms(event_ts) else {
        return Ok(touched);
    };
    tx.execute(
        "INSERT OR IGNORE INTO activation_trace_feedbacks(op_id, trace_id, outcome, ts_ms)
         VALUES (?1, ?2, ?3, ?4)",
        params![op_id, tid, outcome, ts_ms],
    )?;
    let targets: Vec<String> = {
        let mut stmt = tx.prepare(
            "SELECT raw_target FROM activation_trace_targets WHERE trace_id = ?1 ORDER BY raw_target ASC",
        )?;
        let rows = stmt.query_map([tid], |r| r.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut seen_canon = BTreeSet::new();
    for target in targets {
        let trimmed = target.trim();
        if trimmed.is_empty() {
            continue;
        }
        let group = resolve_target_group_in_tx(tx, trimmed)?;
        if seen_canon.insert(group.canonical_key.clone()) {
            if let Some(k) = project_group_in_tx(tx, group)? {
                touched.insert(k);
            }
        }
    }
    Ok(touched)
}

pub(crate) fn reproject_activation_for_memory_in_tx(
    tx: &Transaction<'_>,
    mem_id: &str,
    mem_key: &str,
    extra_aliases: &[&str],
) -> rusqlite::Result<Option<String>> {
    let Some(group) = build_memory_target_group_in_tx(tx, mem_id, mem_key, extra_aliases)? else {
        return Ok(None);
    };
    project_group_in_tx(tx, group)
}

pub(crate) fn activation_facts_exist_in_tx(tx: &Transaction<'_>) -> rusqlite::Result<bool> {
    let exists: i64 = tx.query_row(
        "SELECT
            EXISTS(SELECT 1 FROM activation_citation_days LIMIT 1)
          | EXISTS(SELECT 1 FROM activation_pulses LIMIT 1)
          | EXISTS(SELECT 1 FROM activation_trace_feedbacks LIMIT 1)",
        [],
        |r| r.get(0),
    )?;
    Ok(exists != 0)
}

fn load_raw_target_canonical_map(tx: &Transaction<'_>) -> rusqlite::Result<HashMap<String, String>> {
    let mut id_to_key: HashMap<String, String> = HashMap::new();
    let mut map: HashMap<String, String> = HashMap::new();
    {
        let mut stmt = tx.prepare("SELECT id, key FROM memories")?;
        for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (id, key) = row?;
            id_to_key.insert(id.clone(), key.clone());
            map.insert(id, key.clone());
            map.insert(key.clone(), key);
        }
    }
    {
        let mut stmt = tx.prepare("SELECT alias_id, canonical_id FROM memory_id_aliases")?;
        for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (alias_id, canonical_id) = row?;
            if let Some(key) = id_to_key.get(&canonical_id) {
                map.insert(alias_id, key.clone());
            }
        }
    }
    Ok(map)
}

/// Deterministically rebuild the entire `memory_activation_stats` projection from the 4 exact
/// G-Set raw fact tables (`activation_citation_days`, `activation_pulses`,
/// `activation_trace_targets`, `activation_trace_feedbacks`) + current `memories` / aliases.
pub(crate) fn reproject_all_activation_stats_in_tx(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    let canon_map = load_raw_target_canonical_map(tx)?;
    let resolve = |raw: &str| -> String {
        canon_map
            .get(raw)
            .cloned()
            .unwrap_or_else(|| raw.to_string())
    };
    let mut buckets: BTreeMap<String, ActivationFactsBucket> = BTreeMap::new();
    {
        let mut stmt = tx.prepare("SELECT raw_target, day_utc FROM activation_citation_days")?;
        for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (raw, day_s) = row?;
            if let Some(d) = parse_utc_day(&day_s) {
                buckets.entry(resolve(&raw)).or_default().days.insert(d);
            }
        }
    }
    {
        let mut stmt =
            tx.prepare("SELECT pulse_id, raw_target, ts_ms, fast_milli, slow_milli FROM activation_pulses")?;
        for row in stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
            ))
        })? {
            let (pid, raw, ts_ms, fm, sm) = row?;
            buckets
                .entry(resolve(&raw))
                .or_default()
                .pulses
                .insert((ts_ms, pid), (fm, sm));
        }
    }
    {
        let mut stmt = tx.prepare(
            "SELECT t.raw_target, f.op_id, f.outcome, f.ts_ms
             FROM activation_trace_targets t
             JOIN activation_trace_feedbacks f ON f.trace_id = t.trace_id",
        )?;
        for row in stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })? {
            let (raw, op_id, outcome, ts_ms) = row?;
            if let Some((fm, sm)) = outcome_milli(&outcome) {
                let pid = format!("ft:{op_id}");
                buckets
                    .entry(resolve(&raw))
                    .or_default()
                    .pulses
                    .insert((ts_ms, pid), (fm, sm));
            }
        }
    }
    tx.execute("DELETE FROM memory_activation_stats", [])?;
    for (canon_key, bucket) in buckets {
        fold_and_upsert_bucket_in_tx(tx, &canon_key, bucket)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::configure_and_init;
    use rusqlite::Connection;

    #[test]
    fn activation_facts_empty_invalid_and_empty_bucket_delete_paths() {
        let mut conn = Connection::open_in_memory().unwrap();
        configure_and_init(&conn).unwrap();
        let tx = conn.transaction().unwrap();
        assert!(!activation_facts_exist_in_tx(&tx).unwrap());
        assert!(record_citation_day_in_tx(&tx, " ", "2026-02-01").unwrap().is_none());
        assert!(record_citation_day_in_tx(&tx, "demo.k", "bad-day").unwrap().is_none());
        assert!(record_pulse_in_tx(&tx, "", "demo.k", "2026-02-01T00:00:00Z", 100, 100)
            .unwrap()
            .is_none());
        assert!(record_pulse_in_tx(&tx, "p1", "demo.k", "bad-ts", 100, 100)
            .unwrap()
            .is_none());
        assert!(record_trace_target_in_tx(&tx, "", "demo.k").unwrap().is_none());
        assert!(record_trace_feedback_in_tx(&tx, "", "trc_1", "helpful", "2026-02-01T00:00:00Z")
            .unwrap()
            .is_empty());
        assert!(record_trace_feedback_in_tx(&tx, "op1", "trc_1", "helpful", "bad-ts")
            .unwrap()
            .is_empty());
        assert!(reproject_activation_for_memory_in_tx(&tx, "m1", "   ", &[])
            .unwrap()
            .is_none());

        // First citation writes stats; duplicate citation hits the fast-path `None`.
        assert_eq!(
            record_citation_day_in_tx(&tx, "demo.dup", "2026-02-01").unwrap().as_deref(),
            Some("demo.dup")
        );
        assert!(record_citation_day_in_tx(&tx, "demo.dup", "2026-02-01").unwrap().is_none());
        assert!(activation_facts_exist_in_tx(&tx).unwrap());

        // Empty bucket deletes any stale projection row cleanly.
        assert!(!fold_and_upsert_bucket_in_tx(&tx, "demo.dup", ActivationFactsBucket::default())
            .unwrap());
        assert!(crate::activation::load_activation_row(&tx, "demo.dup")
            .unwrap()
            .is_none());
    }
}
