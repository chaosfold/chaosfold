use super::date_range::{
    in_local_date_range, is_imported_json, make_tz_offset, to_local_date_time,
};
use super::sessions::collect_session_items;
use crate::store::push_scope_sql;
use anyhow::Result;
use chrono::{FixedOffset, NaiveDate};
use kernel_core::models::{DailyEventItem, DailySessionSummary};
use kernel_core::scope::ScopeFilter;
use rusqlite::Connection;
use serde_json::json;
use std::collections::HashMap;

pub(super) type WsTitlesMap = HashMap<String, (String, String, String)>;

pub(super) struct CollectedWindow {
    pub(super) items: Vec<DailyEventItem>,
    pub(super) sessions: Vec<DailySessionSummary>,
    pub(super) ws_titles: WsTitlesMap,
}

pub(super) struct WindowQuery<'a> {
    pub(super) from_date: &'a str,
    pub(super) to_date: &'a str,
    pub(super) wide_start: String,
    pub(super) wide_end: String,
    pub(super) tz: FixedOffset,
    pub(super) scope: &'a ScopeFilter,
}

fn map_ws_meta_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, (String, String, String))> {
    Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?)))
}

fn load_ws_meta(conn: &Connection) -> Result<WsTitlesMap> {
    let mut stmt = conn.prepare("SELECT id, slug, title, scope_id FROM workstreams WHERE deleted = 0")?;
    let rows = stmt.query_map([], map_ws_meta_row)?;
    let mut map = HashMap::new();
    for row in rows {
        let (id, meta) = row?;
        map.insert(id, meta);
    }
    Ok(map)
}

fn collect_timeline_items(
    conn: &Connection,
    q: &WindowQuery<'_>,
    ws_titles: &WsTitlesMap,
    items: &mut Vec<DailyEventItem>,
) -> Result<()> {
    let mut sql = String::from(
        "SELECT id, scope_id, timestamp, workstream_id, kind, summary, details, commit_sha
         FROM timeline_events
         WHERE timestamp >= ?1 AND timestamp < ?2 AND kind != 'stage_transition'",
    );
    let mut pv: Vec<rusqlite::types::Value> =
        vec![q.wide_start.clone().into(), q.wide_end.clone().into()];
    push_scope_sql(&mut sql, &mut pv, "scope_id", q.scope);
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(pv), |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, String>(6)?,
            r.get::<_, String>(7)?,
        ))
    })?;
    for row in rows {
        let (id, sc, ts, ws_id, kind, summary, details, sha) = row?;
        let Some((ld, lt)) = to_local_date_time(&ts, q.tz) else {
            continue;
        };
        if !in_local_date_range(&ld, q.from_date, q.to_date) {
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
    Ok(())
}

fn collect_workstream_items(
    conn: &Connection,
    q: &WindowQuery<'_>,
    items: &mut Vec<DailyEventItem>,
) -> Result<()> {
    let mut sql = String::from(
        "SELECT id, scope_id, slug, title, status, goal, provenance_json, created_at, updated_at
         FROM workstreams
         WHERE deleted = 0 AND updated_at >= ?1 AND updated_at < ?2",
    );
    let mut pv: Vec<rusqlite::types::Value> =
        vec![q.wide_start.clone().into(), q.wide_end.clone().into()];
    push_scope_sql(&mut sql, &mut pv, "scope_id", q.scope);
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(pv), |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, String>(6)?,
            r.get::<_, String>(7)?,
            r.get::<_, String>(8)?,
        ))
    })?;
    for row in rows {
        let (id, sc, slug, title, status, goal, prov, created_at, updated_at) = row?;
        let Some((ld, lt)) = to_local_date_time(&updated_at, q.tz) else {
            continue;
        };
        if !in_local_date_range(&ld, q.from_date, q.to_date) {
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
    Ok(())
}

fn collect_workstream_ref_items(
    conn: &Connection,
    q: &WindowQuery<'_>,
    items: &mut Vec<DailyEventItem>,
) -> Result<()> {
    let mut sql = String::from(
        "SELECT r.id, r.workstream_id, w.scope_id, w.slug, r.name, r.description, r.kind,
                r.updated_at, w.provenance_json, w.created_at, r.metadata_json
         FROM workstream_refs r
         JOIN workstreams w ON w.id = r.workstream_id
         WHERE w.deleted = 0 AND r.updated_at >= ?1 AND r.updated_at < ?2",
    );
    let mut pv: Vec<rusqlite::types::Value> =
        vec![q.wide_start.clone().into(), q.wide_end.clone().into()];
    push_scope_sql(&mut sql, &mut pv, "w.scope_id", q.scope);
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(pv), |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, String>(6)?,
            r.get::<_, String>(7)?,
            r.get::<_, String>(8)?,
            r.get::<_, String>(9)?,
            r.get::<_, String>(10)?,
        ))
    })?;
    for row in rows {
        let (id, ws_id, sc, slug, name, desc, kind, updated_at, ws_prov, ws_created, ref_meta) =
            row?;
        let Some((ld, lt)) = to_local_date_time(&updated_at, q.tz) else {
            continue;
        };
        if !in_local_date_range(&ld, q.from_date, q.to_date) {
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
    Ok(())
}

fn collect_todo_items(
    conn: &Connection,
    q: &WindowQuery<'_>,
    ws_titles: &WsTitlesMap,
    items: &mut Vec<DailyEventItem>,
) -> Result<()> {
    let mut sql = String::from(
        "SELECT id, scope_id, workstream_id, title, description, status, priority, updated_at
         FROM todos
         WHERE deleted = 0 AND updated_at >= ?1 AND updated_at < ?2",
    );
    let mut pv: Vec<rusqlite::types::Value> =
        vec![q.wide_start.clone().into(), q.wide_end.clone().into()];
    push_scope_sql(&mut sql, &mut pv, "scope_id", q.scope);
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(pv), |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, i64>(6)?,
            r.get::<_, String>(7)?,
        ))
    })?;
    for row in rows {
        let (id, sc, ws_id, title, desc, status, prio, updated_at) = row?;
        let Some((ld, lt)) = to_local_date_time(&updated_at, q.tz) else {
            continue;
        };
        if !in_local_date_range(&ld, q.from_date, q.to_date) {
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
    Ok(())
}

fn collect_learning_items(
    conn: &Connection,
    q: &WindowQuery<'_>,
    ws_titles: &WsTitlesMap,
    items: &mut Vec<DailyEventItem>,
) -> Result<()> {
    let mut sql = String::from(
        "SELECT id, scope_id, timestamp, source_workstream_id, source_slug, learning_type,
                summary, details, status
         FROM learnings
         WHERE timestamp >= ?1 AND timestamp < ?2",
    );
    let mut pv: Vec<rusqlite::types::Value> =
        vec![q.wide_start.clone().into(), q.wide_end.clone().into()];
    push_scope_sql(&mut sql, &mut pv, "scope_id", q.scope);
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(pv), |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, String>(6)?,
            r.get::<_, String>(7)?,
            r.get::<_, String>(8)?,
        ))
    })?;
    for row in rows {
        let (id, sc, ts, ws_id, src_slug, ltype, summary, details, status) = row?;
        let Some((ld, lt)) = to_local_date_time(&ts, q.tz) else {
            continue;
        };
        if !in_local_date_range(&ld, q.from_date, q.to_date) {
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
    Ok(())
}

fn collect_memory_items(
    conn: &Connection,
    q: &WindowQuery<'_>,
    items: &mut Vec<DailyEventItem>,
) -> Result<()> {
    let mut sql = String::from(
        "SELECT key, scope_id, layer, title, description, status, provenance_json, last_updated_at
         FROM memories
         WHERE deleted = 0 AND last_updated_at >= ?1 AND last_updated_at < ?2",
    );
    let mut pv: Vec<rusqlite::types::Value> =
        vec![q.wide_start.clone().into(), q.wide_end.clone().into()];
    push_scope_sql(&mut sql, &mut pv, "scope_id", q.scope);
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(pv), |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, String>(6)?,
            r.get::<_, String>(7)?,
        ))
    })?;
    for row in rows {
        let (key, sc, layer, title, desc, status, prov, updated_at) = row?;
        let Some((ld, lt)) = to_local_date_time(&updated_at, q.tz) else {
            continue;
        };
        if !in_local_date_range(&ld, q.from_date, q.to_date) {
            continue;
        }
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
            is_imported: is_imported_json(&prov),
            meta: json!({}),
        });
    }
    Ok(())
}

fn collect_asset_items(
    conn: &Connection,
    q: &WindowQuery<'_>,
    items: &mut Vec<DailyEventItem>,
) -> Result<()> {
    let mut sql = String::from(
        "SELECT id, scope_id, uri, title, description, kind, verification_status,
                provenance_json, created_at, updated_at
         FROM assets
         WHERE deleted = 0 AND updated_at >= ?1 AND updated_at < ?2",
    );
    let mut pv: Vec<rusqlite::types::Value> =
        vec![q.wide_start.clone().into(), q.wide_end.clone().into()];
    push_scope_sql(&mut sql, &mut pv, "scope_id", q.scope);
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(pv), |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, String>(6)?,
            r.get::<_, String>(7)?,
            r.get::<_, String>(8)?,
            r.get::<_, String>(9)?,
        ))
    })?;
    for row in rows {
        let (id, sc, uri, title, desc, kind, vstat, prov, created_at, updated_at) = row?;
        let Some((ld, lt)) = to_local_date_time(&updated_at, q.tz) else {
            continue;
        };
        if !in_local_date_range(&ld, q.from_date, q.to_date) {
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
    Ok(())
}

pub(super) fn collect_daily_window(
    conn: &Connection,
    from_date: &str,
    to_date: &str,
    tz_offset_minutes: i32,
    scope: &ScopeFilter,
) -> Result<CollectedWindow> {
    let from_d = NaiveDate::parse_from_str(from_date, "%Y-%m-%d")?;
    let to_d = NaiveDate::parse_from_str(to_date, "%Y-%m-%d")?;
    // Broaden SQL bounds by ±1 day to capture timezone boundaries and date-only legacy strings,
    // then filter strictly by exact local_date in [from_date, to_date].
    let Some(wide_start) = kernel_core::models::checked_sub_days_date(from_d, 1) else {
        anyhow::bail!("daily window start date {} underflowed", from_date);
    };
    let Some(wide_end) = kernel_core::models::checked_add_days_date(to_d, 2) else {
        anyhow::bail!("daily window end date {} overflowed", to_date);
    };
    let query = WindowQuery {
        from_date,
        to_date,
        wide_start: wide_start.format("%Y-%m-%d").to_string(),
        wide_end: wide_end.format("%Y-%m-%d").to_string(),
        tz: make_tz_offset(tz_offset_minutes),
        scope,
    };

    let ws_titles = load_ws_meta(conn)?;
    let mut items: Vec<DailyEventItem> = Vec::new();
    let mut sessions: Vec<DailySessionSummary> = Vec::new();

    collect_timeline_items(conn, &query, &ws_titles, &mut items)?;
    collect_workstream_items(conn, &query, &mut items)?;
    collect_workstream_ref_items(conn, &query, &mut items)?;
    collect_todo_items(conn, &query, &ws_titles, &mut items)?;
    collect_learning_items(conn, &query, &ws_titles, &mut items)?;
    collect_memory_items(conn, &query, &mut items)?;
    collect_asset_items(conn, &query, &mut items)?;
    collect_session_items(conn, &query, &ws_titles, &mut sessions, &mut items)?;

    items.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
    sessions.sort_by(|a, b| b.last_ts.cmp(&a.last_ts));

    Ok(CollectedWindow {
        items,
        sessions,
        ws_titles,
    })
}
