use crate::store::push_scope_sql;
use crate::Store;
use anyhow::{anyhow, Result};
use chrono::{DateTime, Datelike, Duration, FixedOffset, Local, NaiveDate, TimeZone, Utc, Weekday};
use kernel_core::models::{
    DailyDaySummary, DailyDetailResponse, DailyEventItem, DailyNote, DailySessionSummary,
    DailyWorkstreamGroup,
};
use kernel_core::scope::ScopeFilter;
use rusqlite::{Connection, OptionalExtension};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub fn default_local_tz_offset_minutes() -> i32 {
    Local::now().offset().local_minus_utc() / 60
}

pub fn make_tz_offset(tz_offset_minutes: i32) -> FixedOffset {
    let clamped = tz_offset_minutes.clamp(-720, 840);
    FixedOffset::east_opt(clamped * 60).expect("clamped timezone offset")
}

pub fn weekday_short(d: NaiveDate) -> String {
    match d.weekday() {
        Weekday::Mon => "Mon",
        Weekday::Tue => "Tue",
        Weekday::Wed => "Wed",
        Weekday::Thu => "Thu",
        Weekday::Fri => "Fri",
        Weekday::Sat => "Sat",
        Weekday::Sun => "Sun",
    }
    .to_string()
}

fn parse_weekday_name(s: &str) -> Option<Weekday> {
    match s {
        "mon" | "monday" => Some(Weekday::Mon),
        "tue" | "tues" | "tuesday" => Some(Weekday::Tue),
        "wed" | "wednesday" => Some(Weekday::Wed),
        "thu" | "thur" | "thurs" | "thursday" => Some(Weekday::Thu),
        "fri" | "friday" => Some(Weekday::Fri),
        "sat" | "saturday" => Some(Weekday::Sat),
        "sun" | "sunday" => Some(Weekday::Sun),
        _ => None,
    }
}

fn resolve_single_date(token: &str, local_today: NaiveDate) -> Result<NaiveDate> {
    let norm = token.trim().to_ascii_lowercase();
    if norm.is_empty() || norm == "today" {
        return Ok(local_today);
    }
    if norm == "yesterday" {
        return Ok(local_today - Duration::days(1));
    }
    if let Some(wd_str) = norm.strip_prefix("last-") {
        if let Some(target_wd) = parse_weekday_name(wd_str) {
            let today_num = local_today.weekday().num_days_from_monday() as i64;
            let target_num = target_wd.num_days_from_monday() as i64;
            let mut delta = (today_num - target_num).rem_euclid(7);
            if delta == 0 {
                delta = 7;
            }
            return Ok(local_today - Duration::days(delta));
        }
    }
    NaiveDate::parse_from_str(token.trim(), "%Y-%m-%d").map_err(|_| {
        anyhow!(
            "invalid date '{}': expected YYYY-MM-DD, today, yesterday, last-<weekday>, <N>d, or FROM..TO",
            token.trim()
        )
    })
}

/// Resolve a user/agent date expression into inclusive `(from_date, to_date)` local `YYYY-MM-DD` bounds.
pub fn resolve_date_spec(
    spec: &str,
    tz_offset_minutes: i32,
    now_utc: DateTime<Utc>,
) -> Result<(String, String)> {
    let tz = make_tz_offset(tz_offset_minutes);
    let local_today = now_utc.with_timezone(&tz).date_naive();
    let trimmed = spec.trim();
    if let Some((a, b)) = trimmed.split_once("..") {
        let from_d = resolve_single_date(a, local_today)?;
        let to_d = resolve_single_date(b, local_today)?;
        if from_d > to_d {
            return Err(anyhow!(
                "invalid date range '{}': start date {} is after end date {}",
                trimmed,
                from_d,
                to_d
            ));
        }
        return Ok((from_d.format("%Y-%m-%d").to_string(), to_d.format("%Y-%m-%d").to_string()));
    }
    let lower = trimmed.to_ascii_lowercase();
    let days_token = lower.strip_prefix("last-").unwrap_or(&lower);
    if let Some(num_str) = days_token.strip_suffix('d') {
        if let Ok(days) = num_str.parse::<i64>() {
            let clamped = days.clamp(1, 365);
            let from_d = local_today - Duration::days(clamped - 1);
            return Ok((
                from_d.format("%Y-%m-%d").to_string(),
                local_today.format("%Y-%m-%d").to_string(),
            ));
        }
    }
    let single = resolve_single_date(trimmed, local_today)?;
    let formatted = single.format("%Y-%m-%d").to_string();
    Ok((formatted.clone(), formatted))
}

/// Convert inclusive local `[from_date, to_date]` (`YYYY-MM-DD`) into UTC `[start, end_exclusive)` RFC3339 strings.
pub fn local_date_bounds_utc(
    from_date: &str,
    to_date: &str,
    tz_offset_minutes: i32,
) -> Result<(String, String)> {
    let from_d = NaiveDate::parse_from_str(from_date.trim(), "%Y-%m-%d")
        .map_err(|_| anyhow!("invalid from_date '{}'", from_date))?;
    let to_d = NaiveDate::parse_from_str(to_date.trim(), "%Y-%m-%d")
        .map_err(|_| anyhow!("invalid to_date '{}'", to_date))?;
    if from_d > to_d {
        return Err(anyhow!("from_date {} is after to_date {}", from_date, to_date));
    }
    let tz = make_tz_offset(tz_offset_minutes);
    let start_local = tz
        .from_local_datetime(&from_d.and_hms_opt(0, 0, 0).expect("midnight"))
        .single()
        .expect("fixed offset is unambiguous");
    let end_day = to_d + Duration::days(1);
    let end_local = tz
        .from_local_datetime(&end_day.and_hms_opt(0, 0, 0).expect("midnight"))
        .single()
        .expect("fixed offset is unambiguous");
    Ok((
        start_local
            .with_timezone(&Utc)
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        end_local
            .with_timezone(&Utc)
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
    ))
}

fn to_local_date_time(ts: &str, tz: FixedOffset) -> Option<(String, String)> {
    let trimmed = ts.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        let local = dt.with_timezone(&tz);
        return Some((
            local.format("%Y-%m-%d").to_string(),
            local.format("%H:%M").to_string(),
        ));
    }
    if let Some(prefix) = trimmed.get(..10) {
        if NaiveDate::parse_from_str(prefix, "%Y-%m-%d").is_ok() {
            return Some((prefix.to_string(), "00:00".to_string()));
        }
    }
    None
}

fn in_local_date_range(local_date: &str, from_date: &str, to_date: &str) -> bool {
    local_date >= from_date && local_date <= to_date
}

fn parse_string_vec_json(raw: &str) -> Vec<String> {
    serde_json::from_str(raw).unwrap_or_default()
}

fn map_daily_note_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<DailyNote> {
    let highlights_raw: String = r.get(5)?;
    let tags_raw: String = r.get(6)?;
    Ok(DailyNote {
        date: r.get(0)?,
        scope_id: r.get(1)?,
        headline: r.get(2)?,
        summary: r.get(3)?,
        user_notes: r.get(4)?,
        highlights: parse_string_vec_json(&highlights_raw),
        tags: parse_string_vec_json(&tags_raw),
        revision: r.get(7)?,
        updated_at: r.get(8)?,
    })
}

struct CollectedWindow {
    items: Vec<DailyEventItem>,
    sessions: Vec<DailySessionSummary>,
    ws_titles: HashMap<String, (String, String, String)>, // id -> (slug, title, scope_id)
}

fn map_ws_meta_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, (String, String, String))> {
    Ok((
        r.get(0)?,
        (r.get(1)?, r.get(2)?, r.get(3)?),
    ))
}

fn map_timeline_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<(String, String, String, Option<String>, String, String, String, String)> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
        r.get(6)?,
        r.get(7)?,
    ))
}

fn map_workstream_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<(String, String, String, String, String, String, String, String, String)> {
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
    ))
}

fn is_imported_json(raw: &str) -> bool {
    raw.contains("\"imported_from\"") || raw.contains("\"legacy_source\"")
}

fn map_asset_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<(String, String, String, String, String, String, String, String, String, String)> {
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
    ))
}

fn map_ref_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<(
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
    String,
)> {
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
}

fn map_todo_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<(String, String, Option<String>, String, String, String, i64, String)> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
        r.get(6)?,
        r.get(7)?,
    ))
}

fn map_learning_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<(String, String, String, Option<String>, String, String, String, String, String)> {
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
    ))
}

fn map_memory_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<(String, String, String, String, String, String, String, String)> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
        r.get(6)?,
        r.get(7)?,
    ))
}

fn map_turn_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<(
    String,
    String,
    String,
    String,
    String,
    Option<String>,
    String,
    String,
    String,
    String,
    i64,
    i64,
)> {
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
        r.get(11)?,
    ))
}

fn load_ws_meta(conn: &Connection) -> Result<HashMap<String, (String, String, String)>> {
    let mut stmt = conn.prepare("SELECT id, slug, title, scope_id FROM workstreams WHERE deleted = 0")?;
    let rows = stmt.query_map([], map_ws_meta_row)?;
    let mut map = HashMap::new();
    for row in rows {
        let (id, meta) = row?;
        map.insert(id, meta);
    }
    Ok(map)
}

fn preview_snippet(text: &str, max_chars: usize) -> String {
    let single_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    for (idx, ch) in single_line.chars().enumerate() {
        if idx >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

fn collect_daily_window(
    conn: &Connection,
    from_date: &str,
    to_date: &str,
    tz_offset_minutes: i32,
    scope: &ScopeFilter,
) -> Result<CollectedWindow> {
    let tz = make_tz_offset(tz_offset_minutes);
    // Broaden SQL bounds by ±1 day to capture timezone boundaries and date-only legacy strings,
    // then filter strictly by exact local_date in [from_date, to_date].
    let from_d = NaiveDate::parse_from_str(from_date, "%Y-%m-%d")?;
    let to_d = NaiveDate::parse_from_str(to_date, "%Y-%m-%d")?;
    let wide_start = (from_d - Duration::days(1)).format("%Y-%m-%d").to_string();
    let wide_end = (to_d + Duration::days(2)).format("%Y-%m-%d").to_string();

    let ws_titles = load_ws_meta(conn)?;
    let mut items: Vec<DailyEventItem> = Vec::new();
    let mut sessions: Vec<DailySessionSummary> = Vec::new();

    // 1. Timeline events
    {
        let mut sql = String::from(
            "SELECT id, scope_id, timestamp, workstream_id, kind, summary, details, commit_sha
             FROM timeline_events
             WHERE timestamp >= ?1 AND timestamp < ?2",
        );
        let mut pv: Vec<rusqlite::types::Value> = vec![wide_start.clone().into(), wide_end.clone().into()];
        push_scope_sql(&mut sql, &mut pv, "scope_id", scope);
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(pv), map_timeline_row)?;
        for row in rows {
            let (id, sc, ts, ws_id, kind, summary, details, sha) = row?;
            let Some((ld, lt)) = to_local_date_time(&ts, tz) else { continue };
            if !in_local_date_range(&ld, from_date, to_date) {
                continue;
            }
            let ws_slug = ws_id
                .as_deref()
                .and_then(|wid| ws_titles.get(wid))
                .map(|m| m.0.clone())
                .unwrap_or_default();
            items.push(DailyEventItem {
                id: id.clone(),
                source_type: "timeline".into(),
                kind,
                timestamp: ts,
                local_date: ld,
                local_time: lt,
                title: summary,
                summary: details,
                entity_ref: id,
                workstream_id: ws_id,
                workstream_slug: ws_slug,
                scope_id: sc,
                status: "recorded".into(),
                is_imported: false,
                meta: json!({ "commit_sha": sha }),
            });
        }
    }

    // 2. Workstreams updated/created
    {
        let mut sql = String::from(
            "SELECT id, scope_id, slug, title, status, goal, provenance_json, created_at, updated_at
             FROM workstreams
             WHERE deleted = 0 AND updated_at >= ?1 AND updated_at < ?2",
        );
        let mut pv: Vec<rusqlite::types::Value> = vec![wide_start.clone().into(), wide_end.clone().into()];
        push_scope_sql(&mut sql, &mut pv, "scope_id", scope);
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(pv), map_workstream_row)?;
        for row in rows {
            let (id, sc, slug, title, status, goal, prov, created_at, updated_at) = row?;
            let Some((ld, lt)) = to_local_date_time(&updated_at, tz) else { continue };
            if !in_local_date_range(&ld, from_date, to_date) {
                continue;
            }
            let is_imported = is_imported_json(&prov) && created_at == updated_at;
            items.push(DailyEventItem {
                id: format!("ws:{}", id),
                source_type: "workstream".into(),
                kind: "workstream_update".into(),
                timestamp: updated_at,
                local_date: ld,
                local_time: lt,
                title,
                summary: goal,
                entity_ref: slug.clone(),
                workstream_id: Some(id),
                workstream_slug: slug,
                scope_id: sc,
                status,
                is_imported,
                meta: json!({}),
            });
        }
    }

    // 3. Workstream reference docs added/updated
    {
        let mut sql = String::from(
            "SELECT r.id, r.workstream_id, w.scope_id, w.slug, r.name, r.description, r.kind,
                    r.updated_at, w.provenance_json, w.created_at, r.metadata_json
             FROM workstream_refs r
             JOIN workstreams w ON w.id = r.workstream_id
             WHERE w.deleted = 0 AND r.updated_at >= ?1 AND r.updated_at < ?2",
        );
        let mut pv: Vec<rusqlite::types::Value> = vec![wide_start.clone().into(), wide_end.clone().into()];
        push_scope_sql(&mut sql, &mut pv, "w.scope_id", scope);
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(pv), map_ref_row)?;
        for row in rows {
            let (id, ws_id, sc, slug, name, desc, kind, updated_at, ws_prov, ws_created, ref_meta) =
                row?;
            let Some((ld, lt)) = to_local_date_time(&updated_at, tz) else { continue };
            if !in_local_date_range(&ld, from_date, to_date) {
                continue;
            }
            let is_imported = is_imported_json(&ref_meta)
                || (is_imported_json(&ws_prov) && updated_at <= ws_created);
            items.push(DailyEventItem {
                id: id.clone(),
                source_type: "workstream_ref".into(),
                kind,
                timestamp: updated_at,
                local_date: ld,
                local_time: lt,
                title: name,
                summary: desc,
                entity_ref: id,
                workstream_id: Some(ws_id),
                workstream_slug: slug,
                scope_id: sc,
                status: "saved".into(),
                is_imported,
                meta: json!({}),
            });
        }
    }

    // 4. Todos created/updated
    {
        let mut sql = String::from(
            "SELECT id, scope_id, workstream_id, title, description, status, priority, updated_at
             FROM todos
             WHERE deleted = 0 AND updated_at >= ?1 AND updated_at < ?2",
        );
        let mut pv: Vec<rusqlite::types::Value> = vec![wide_start.clone().into(), wide_end.clone().into()];
        push_scope_sql(&mut sql, &mut pv, "scope_id", scope);
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(pv), map_todo_row)?;
        for row in rows {
            let (id, sc, ws_id, title, desc, status, prio, updated_at) = row?;
            let Some((ld, lt)) = to_local_date_time(&updated_at, tz) else { continue };
            if !in_local_date_range(&ld, from_date, to_date) {
                continue;
            }
            let ws_slug = ws_id
                .as_deref()
                .and_then(|wid| ws_titles.get(wid))
                .map(|m| m.0.clone())
                .unwrap_or_default();
            items.push(DailyEventItem {
                id: id.clone(),
                source_type: "todo".into(),
                kind: format!("P{}", prio),
                timestamp: updated_at,
                local_date: ld,
                local_time: lt,
                title,
                summary: desc,
                entity_ref: id,
                workstream_id: ws_id,
                workstream_slug: ws_slug,
                scope_id: sc,
                status,
                is_imported: false,
                meta: json!({ "priority": prio }),
            });
        }
    }

    // 5. Learnings captured
    {
        let mut sql = String::from(
            "SELECT id, scope_id, timestamp, source_workstream_id, source_slug, learning_type,
                    summary, details, status
             FROM learnings
             WHERE timestamp >= ?1 AND timestamp < ?2",
        );
        let mut pv: Vec<rusqlite::types::Value> = vec![wide_start.clone().into(), wide_end.clone().into()];
        push_scope_sql(&mut sql, &mut pv, "scope_id", scope);
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(pv), map_learning_row)?;
        for row in rows {
            let (id, sc, ts, ws_id, src_slug, ltype, summary, details, status) = row?;
            let Some((ld, lt)) = to_local_date_time(&ts, tz) else { continue };
            if !in_local_date_range(&ld, from_date, to_date) {
                continue;
            }
            let ws_slug = if !src_slug.is_empty() {
                src_slug
            } else {
                ws_id
                    .as_deref()
                    .and_then(|wid| ws_titles.get(wid))
                    .map(|m| m.0.clone())
                    .unwrap_or_default()
            };
            items.push(DailyEventItem {
                id: id.clone(),
                source_type: "learning".into(),
                kind: ltype,
                timestamp: ts,
                local_date: ld,
                local_time: lt,
                title: summary,
                summary: details,
                entity_ref: id,
                workstream_id: ws_id,
                workstream_slug: ws_slug,
                scope_id: sc,
                status,
                is_imported: false,
                meta: json!({}),
            });
        }
    }

    // 6. Memories created/updated
    {
        let mut sql = String::from(
            "SELECT key, scope_id, layer, title, description, status, provenance_json, last_updated_at
             FROM memories
             WHERE deleted = 0 AND last_updated_at >= ?1 AND last_updated_at < ?2",
        );
        let mut pv: Vec<rusqlite::types::Value> = vec![wide_start.clone().into(), wide_end.clone().into()];
        push_scope_sql(&mut sql, &mut pv, "scope_id", scope);
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(pv), map_memory_row)?;
        for row in rows {
            let (key, sc, layer, title, desc, status, prov, updated_at) = row?;
            let Some((ld, lt)) = to_local_date_time(&updated_at, tz) else { continue };
            if !in_local_date_range(&ld, from_date, to_date) {
                continue;
            }
            let is_imported = is_imported_json(&prov);
            items.push(DailyEventItem {
                id: format!("mem:{}", key),
                source_type: "memory".into(),
                kind: layer,
                timestamp: updated_at,
                local_date: ld,
                local_time: lt,
                title,
                summary: desc,
                entity_ref: key,
                workstream_id: None,
                workstream_slug: String::new(),
                scope_id: sc,
                status,
                is_imported,
                meta: json!({}),
            });
        }
    }

    // 7. Data Assets registered/updated
    {
        let mut sql = String::from(
            "SELECT id, scope_id, uri, title, description, kind, verification_status,
                    provenance_json, created_at, updated_at
             FROM assets
             WHERE deleted = 0 AND updated_at >= ?1 AND updated_at < ?2",
        );
        let mut pv: Vec<rusqlite::types::Value> = vec![wide_start.clone().into(), wide_end.clone().into()];
        push_scope_sql(&mut sql, &mut pv, "scope_id", scope);
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(pv), map_asset_row)?;
        for row in rows {
            let (id, sc, uri, title, desc, kind, vstat, prov, created_at, updated_at) = row?;
            let Some((ld, lt)) = to_local_date_time(&updated_at, tz) else { continue };
            if !in_local_date_range(&ld, from_date, to_date) {
                continue;
            }
            let is_imported = is_imported_json(&prov) && created_at == updated_at;
            items.push(DailyEventItem {
                id: id.clone(),
                source_type: "asset".into(),
                kind,
                timestamp: updated_at,
                local_date: ld,
                local_time: lt,
                title,
                summary: desc,
                entity_ref: uri,
                workstream_id: None,
                workstream_slug: String::new(),
                scope_id: sc,
                status: vstat,
                is_imported,
                meta: json!({}),
            });
        }
    }

    // 8. Layer 0 Transcript Sessions active on each exact local calendar day (turn-accurate)
    {
        let mut sql = String::from(
            "SELECT t.session_id, s.scope_id, s.host, s.cwd, s.repo_root, s.workstream_id,
                    t.role, t.timestamp, t.content, t.signal_tags_json, t.turn_index, s.turn_count
             FROM transcript_turns t
             JOIN transcript_sessions s ON s.session_id = t.session_id
             WHERE s.purged = 0 AND t.timestamp >= ?1 AND t.timestamp < ?2",
        );
        let mut pv: Vec<rusqlite::types::Value> = vec![wide_start.into(), wide_end.into()];
        push_scope_sql(&mut sql, &mut pv, "s.scope_id", scope);
        sql.push_str(" ORDER BY t.session_id ASC, t.turn_index ASC");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(pv), map_turn_row)?;

        struct SessionDayAcc {
            session_id: String,
            local_date: String,
            scope_id: String,
            host: String,
            cwd: String,
            repo_root: String,
            workstream_id: Option<String>,
            turn_count: i64,
            session_turn_count: i64,
            user_turn_count: i64,
            signal_count: i64,
            total_chars: i64,
            first_turn_index: i64,
            last_turn_index: i64,
            first_ts: String,
            last_ts: String,
            last_local_time: String,
            first_user_preview: String,
            latest_user_preview: String,
            first_any_preview: String,
            latest_any_preview: String,
        }
        let mut by_session_day: BTreeMap<(String, String), SessionDayAcc> = BTreeMap::new();
        for row in rows {
            let (
                sid,
                sc,
                host,
                cwd,
                repo_root,
                ws_id,
                role,
                ts,
                content,
                sig_json,
                turn_index,
                s_turn_count,
            ) = row?;
            let Some((ld, lt)) = to_local_date_time(&ts, tz) else { continue };
            if !in_local_date_range(&ld, from_date, to_date) {
                continue;
            }
            let acc = by_session_day
                .entry((sid.clone(), ld.clone()))
                .or_insert_with(|| SessionDayAcc {
                    session_id: sid,
                    local_date: ld,
                    scope_id: sc,
                    host,
                    cwd,
                    repo_root,
                    workstream_id: ws_id,
                    turn_count: 0,
                    session_turn_count: s_turn_count,
                    user_turn_count: 0,
                    signal_count: 0,
                    total_chars: 0,
                    first_turn_index: turn_index,
                    last_turn_index: turn_index,
                    first_ts: ts.clone(),
                    last_ts: ts.clone(),
                    last_local_time: lt.clone(),
                    first_user_preview: String::new(),
                    latest_user_preview: String::new(),
                    first_any_preview: String::new(),
                    latest_any_preview: String::new(),
                });
            acc.turn_count += 1;
            acc.session_turn_count = acc
                .session_turn_count
                .max(s_turn_count)
                .max(turn_index + 1);
            acc.total_chars += content.chars().count() as i64;
            if role == "user" {
                acc.user_turn_count += 1;
            }
            let snip = preview_snippet(&content, 180);
            if !snip.is_empty() && acc.first_any_preview.is_empty() {
                acc.first_any_preview.clone_from(&snip);
            }
            if !snip.is_empty() && role != "user" {
                acc.latest_any_preview.clone_from(&snip);
            }
            if role == "user" && !snip.is_empty() {
                if acc.first_user_preview.is_empty() {
                    acc.first_user_preview.clone_from(&snip);
                }
                acc.latest_user_preview = snip;
            }
            if !parse_string_vec_json(&sig_json).is_empty() {
                acc.signal_count += 1;
            }
            acc.last_turn_index = turn_index;
            acc.last_ts = ts;
            acc.last_local_time = lt;
        }

        for (_, acc) in by_session_day {
            let ws_slug = acc
                .workstream_id
                .as_deref()
                .and_then(|wid| ws_titles.get(wid))
                .map(|m| m.0.clone())
                .unwrap_or_default();
            let (preview, cand_latest) = if acc.first_user_preview.is_empty() {
                (acc.first_any_preview, acc.latest_any_preview)
            } else {
                (acc.first_user_preview, acc.latest_user_preview)
            };
            let latest_preview = if !preview.is_empty() && cand_latest != preview {
                cand_latest
            } else {
                String::new()
            };
            let loc_label = if acc.cwd.trim().is_empty() {
                "no project"
            } else {
                acc.cwd.as_str()
            };
            let base_stats = format!(
                "{} turns ({} user, {} signals) · {}",
                acc.turn_count, acc.user_turn_count, acc.signal_count, loc_label
            );
            let (item_title, item_summary) = if latest_preview.is_empty() {
                (preview.clone(), base_stats)
            } else {
                (
                    latest_preview.clone(),
                    format!("Started: {} · {}", preview, base_stats),
                )
            };
            let deep_discussion = acc.signal_count > 0 || acc.total_chars >= 3500;
            sessions.push(DailySessionSummary {
                session_id: acc.session_id.clone(),
                host: acc.host.clone(),
                scope_id: acc.scope_id.clone(),
                cwd: acc.cwd.clone(),
                repo_root: acc.repo_root.clone(),
                workstream_id: acc.workstream_id.clone(),
                workstream_slug: ws_slug.clone(),
                turn_count: acc.turn_count,
                session_turn_count: acc.session_turn_count,
                user_turn_count: acc.user_turn_count,
                signal_count: acc.signal_count,
                total_chars: acc.total_chars,
                deep_discussion,
                first_turn_index: acc.first_turn_index,
                last_turn_index: acc.last_turn_index,
                first_ts: acc.first_ts,
                last_ts: acc.last_ts.clone(),
                local_time: acc.last_local_time.clone(),
                preview,
                latest_preview: latest_preview.clone(),
            });
            items.push(DailyEventItem {
                id: format!("ses:{}:{}", acc.session_id, acc.local_date),
                source_type: "session".into(),
                kind: acc.host,
                timestamp: acc.last_ts,
                local_date: acc.local_date,
                local_time: acc.last_local_time,
                title: item_title,
                summary: item_summary,
                entity_ref: acc.session_id,
                workstream_id: acc.workstream_id,
                workstream_slug: ws_slug,
                scope_id: acc.scope_id,
                status: "archived".into(),
                is_imported: false,
                meta: json!({
                    "turn_count": acc.turn_count,
                    "session_turn_count": acc.session_turn_count,
                    "user_turn_count": acc.user_turn_count,
                    "signal_count": acc.signal_count,
                    "total_chars": acc.total_chars,
                    "deep_discussion": deep_discussion,
                    "first_turn_index": acc.first_turn_index,
                    "last_turn_index": acc.last_turn_index,
                    "latest_preview": latest_preview,
                    "cwd": acc.cwd,
                }),
            });
        }
    }

    items.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
    sessions.sort_by(|a, b| b.last_ts.cmp(&a.last_ts));

    Ok(CollectedWindow {
        items,
        sessions,
        ws_titles,
    })
}

impl Store {
    pub fn get_daily_note(&self, date: &str) -> Result<Option<DailyNote>> {
        let conn = self.open_read_conn()?;
        conn.query_row(
            "SELECT date, scope_id, headline, summary, user_notes, highlights_json, tags_json, revision, updated_at
             FROM daily_notes WHERE date = ?1",
            [date.trim()],
            map_daily_note_row,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn list_daily_notes(
        &self,
        from_date: &str,
        to_date: &str,
        scope: &ScopeFilter,
    ) -> Result<Vec<DailyNote>> {
        let conn = self.open_read_conn()?;
        let mut sql = String::from(
            "SELECT date, scope_id, headline, summary, user_notes, highlights_json, tags_json, revision, updated_at
             FROM daily_notes WHERE date >= ?1 AND date <= ?2",
        );
        let mut pv: Vec<rusqlite::types::Value> = vec![from_date.to_string().into(), to_date.to_string().into()];
        push_scope_sql(&mut sql, &mut pv, "scope_id", scope);
        sql.push_str(" ORDER BY date DESC");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(pv), map_daily_note_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    /// Return a chronological day-by-day summary (newest first) across `[from_date, to_date]`.
    pub fn daily_rollup(
        &self,
        from_date: &str,
        to_date: &str,
        tz_offset_minutes: i32,
        scope: &ScopeFilter,
        include_imported: bool,
    ) -> Result<Vec<DailyDaySummary>> {
        let _ = local_date_bounds_utc(from_date, to_date, tz_offset_minutes)?;
        let conn = self.open_read_conn()?;
        let collected = collect_daily_window(&conn, from_date, to_date, tz_offset_minutes, scope)?;
        let notes = self.list_daily_notes(from_date, to_date, scope)?;
        let mut notes_by_date: HashMap<String, DailyNote> = HashMap::new();
        for n in notes {
            notes_by_date.insert(n.date.clone(), n);
        }

        #[derive(Default)]
        struct DayBucket {
            total: usize,
            imported: usize,
            sessions: usize,
            counts: BTreeMap<String, usize>,
            workstreams: BTreeSet<String>,
        }

        let mut buckets: BTreeMap<String, DayBucket> = BTreeMap::new();
        for d in notes_by_date.keys() {
            buckets.entry(d.clone()).or_default();
        }
        for item in &collected.items {
            let b = buckets.entry(item.local_date.clone()).or_default();
            if item.is_imported {
                b.imported += 1;
                if !include_imported {
                    continue;
                }
            }
            b.total += 1;
            if item.source_type == "session" {
                b.sessions += 1;
            }
            *b.counts.entry(item.source_type.clone()).or_insert(0) += 1;
            if !item.workstream_slug.is_empty() {
                b.workstreams.insert(item.workstream_slug.clone());
            }
        }

        let mut out: Vec<DailyDaySummary> = Vec::with_capacity(buckets.len());
        for (date, b) in buckets.into_iter().rev() {
            let note = notes_by_date.get(&date);
            if b.total == 0 && note.is_none() && (!include_imported || b.imported == 0) {
                continue;
            }
            let nd = NaiveDate::parse_from_str(&date, "%Y-%m-%d")?;
            out.push(DailyDaySummary {
                date,
                weekday: weekday_short(nd),
                headline: note.map(|n| n.headline.clone()).unwrap_or_default(),
                has_note: note.is_some(),
                total_events: b.total,
                imported_events: b.imported,
                session_count: b.sessions,
                counts: b.counts,
                workstreams: b.workstreams.into_iter().collect(),
            });
        }
        Ok(out)
    }

    /// Return the full structured Daily Dossier for a single local date or range `[from_date, to_date]`.
    pub fn daily_detail(
        &self,
        from_date: &str,
        to_date: &str,
        tz_offset_minutes: i32,
        scope: &ScopeFilter,
        include_imported: bool,
    ) -> Result<DailyDetailResponse> {
        let _ = local_date_bounds_utc(from_date, to_date, tz_offset_minutes)?;
        let conn = self.open_read_conn()?;
        let collected = collect_daily_window(&conn, from_date, to_date, tz_offset_minutes, scope)?;
        let note = if from_date == to_date {
            self.get_daily_note(from_date)?
        } else {
            None
        };

        let mut visible_items = Vec::new();
        let mut imported_hidden = 0usize;
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        let mut by_ws: HashMap<String, Vec<DailyEventItem>> = HashMap::new();
        let mut unassigned = Vec::new();

        for item in collected.items {
            if item.is_imported && !include_imported {
                imported_hidden += 1;
                continue;
            }
            *counts.entry(item.source_type.clone()).or_insert(0) += 1;
            if let Some(ws_id) = item.workstream_id.clone() {
                by_ws.entry(ws_id).or_default().push(item.clone());
            } else {
                unassigned.push(item.clone());
            }
            visible_items.push(item);
        }

        let mut workstream_groups: Vec<DailyWorkstreamGroup> = by_ws
            .into_iter()
            .map(|(ws_id, ws_items)| {
                let (slug, title, sc) = collected.ws_titles.get(&ws_id).cloned().unwrap_or_else(|| {
                    let first = &ws_items[0];
                    (
                        first.workstream_slug.clone(),
                        first.workstream_slug.clone(),
                        first.scope_id.clone(),
                    )
                });
                DailyWorkstreamGroup {
                    workstream_id: ws_id,
                    workstream_slug: slug,
                    workstream_title: title,
                    scope_id: sc,
                    item_count: ws_items.len(),
                    items: ws_items,
                }
            })
            .collect();
        workstream_groups.sort_by(|a, b| b.items[0].timestamp.cmp(&a.items[0].timestamp));

        let nd = NaiveDate::parse_from_str(from_date, "%Y-%m-%d")?;
        let weekday = if from_date == to_date {
            weekday_short(nd)
        } else {
            let end_nd = NaiveDate::parse_from_str(to_date, "%Y-%m-%d")?;
            format!("{}..{}", weekday_short(nd), weekday_short(end_nd))
        };

        Ok(DailyDetailResponse {
            from_date: from_date.to_string(),
            to_date: to_date.to_string(),
            weekday,
            tz_offset_minutes,
            note,
            total_events: visible_items.len(),
            imported_events_hidden: imported_hidden,
            counts,
            workstream_groups,
            unassigned_items: unassigned,
            sessions: collected.sessions,
            items: visible_items,
        })
    }
}
