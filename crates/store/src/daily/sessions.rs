use super::collectors::{WindowQuery, WsTitlesMap};
use super::date_range::{
    in_local_date_range, parse_string_vec_json, preview_snippet, to_local_date_time,
};
use crate::store::push_scope_sql;
use anyhow::Result;
use kernel_core::models::{DailyEventItem, DailySessionSummary};
use rusqlite::Connection;
use serde_json::json;
use std::collections::BTreeMap;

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

struct TurnRow {
    sid: String,
    sc: String,
    host: String,
    cwd: String,
    repo_root: String,
    ws_id: Option<String>,
    role: String,
    ts: String,
    content: String,
    sig_json: String,
    turn_index: i64,
    s_turn_count: i64,
}

fn map_turn_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<TurnRow> {
    Ok(TurnRow {
        sid: r.get(0)?,
        sc: r.get(1)?,
        host: r.get(2)?,
        cwd: r.get(3)?,
        repo_root: r.get(4)?,
        ws_id: r.get(5)?,
        role: r.get(6)?,
        ts: r.get(7)?,
        content: r.get(8)?,
        sig_json: r.get(9)?,
        turn_index: r.get(10)?,
        s_turn_count: r.get(11)?,
    })
}

fn accumulate_turn(
    by_session_day: &mut BTreeMap<(String, String), SessionDayAcc>,
    row: TurnRow,
    ld: String,
    lt: String,
) {
    let acc = by_session_day
        .entry((row.sid.clone(), ld.clone()))
        .or_insert_with(|| SessionDayAcc {
            session_id: row.sid,
            local_date: ld,
            scope_id: row.sc,
            host: row.host,
            cwd: row.cwd,
            repo_root: row.repo_root,
            workstream_id: row.ws_id,
            turn_count: 0,
            session_turn_count: row.s_turn_count,
            user_turn_count: 0,
            signal_count: 0,
            total_chars: 0,
            first_turn_index: row.turn_index,
            last_turn_index: row.turn_index,
            first_ts: row.ts.clone(),
            last_ts: row.ts.clone(),
            last_local_time: lt.clone(),
            first_user_preview: String::new(),
            latest_user_preview: String::new(),
            first_any_preview: String::new(),
            latest_any_preview: String::new(),
        });
    acc.turn_count += 1;
    acc.session_turn_count = acc
        .session_turn_count
        .max(row.s_turn_count)
        .max(row.turn_index + 1);
    acc.total_chars += row.content.chars().count() as i64;
    if row.role == "user" {
        acc.user_turn_count += 1;
    }
    let snip = preview_snippet(&row.content, 180);
    if !snip.is_empty() && acc.first_any_preview.is_empty() {
        acc.first_any_preview.clone_from(&snip);
    }
    if !snip.is_empty() && row.role != "user" {
        acc.latest_any_preview.clone_from(&snip);
    }
    if row.role == "user" && !snip.is_empty() {
        if acc.first_user_preview.is_empty() {
            acc.first_user_preview.clone_from(&snip);
        }
        acc.latest_user_preview = snip;
    }
    if !parse_string_vec_json(&row.sig_json).is_empty() {
        acc.signal_count += 1;
    }
    acc.last_turn_index = row.turn_index;
    acc.last_ts = row.ts;
    acc.last_local_time = lt;
}

fn build_session_event_item(
    acc: SessionDayAcc,
    ws_slug: String,
    item_title: String,
    item_summary: String,
    latest_preview: String,
    deep_discussion: bool,
) -> DailyEventItem {
    DailyEventItem {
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
    }
}

fn finalize_session_day(
    acc: SessionDayAcc,
    ws_titles: &WsTitlesMap,
    sessions: &mut Vec<DailySessionSummary>,
    items: &mut Vec<DailyEventItem>,
) {
    let ws_slug = acc
        .workstream_id
        .as_deref()
        .and_then(|wid| ws_titles.get(wid))
        .map(|m| m.0.clone())
        .unwrap_or_default();
    let (preview, cand_latest) = if acc.first_user_preview.is_empty() {
        (acc.first_any_preview.clone(), acc.latest_any_preview.clone())
    } else {
        (
            acc.first_user_preview.clone(),
            acc.latest_user_preview.clone(),
        )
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
        first_ts: acc.first_ts.clone(),
        last_ts: acc.last_ts.clone(),
        local_time: acc.last_local_time.clone(),
        preview,
        latest_preview: latest_preview.clone(),
    });
    items.push(build_session_event_item(
        acc,
        ws_slug,
        item_title,
        item_summary,
        latest_preview,
        deep_discussion,
    ));
}

pub(super) fn collect_session_items(
    conn: &Connection,
    q: &WindowQuery<'_>,
    ws_titles: &WsTitlesMap,
    sessions: &mut Vec<DailySessionSummary>,
    items: &mut Vec<DailyEventItem>,
) -> Result<()> {
    let mut sql = String::from(
        "SELECT t.session_id, s.scope_id, s.host, s.cwd, s.repo_root, s.workstream_id,
                t.role, t.timestamp, t.content, t.signal_tags_json, t.turn_index, s.turn_count
         FROM transcript_turns t
         JOIN transcript_sessions s ON s.session_id = t.session_id
         WHERE s.purged = 0 AND t.timestamp >= ?1 AND t.timestamp < ?2",
    );
    let mut pv: Vec<rusqlite::types::Value> =
        vec![q.wide_start.clone().into(), q.wide_end.clone().into()];
    push_scope_sql(&mut sql, &mut pv, "s.scope_id", q.scope);
    sql.push_str(" ORDER BY t.session_id ASC, t.turn_index ASC");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(pv), map_turn_row)?;

    let mut by_session_day: BTreeMap<(String, String), SessionDayAcc> = BTreeMap::new();
    for row in rows {
        let row = row?;
        let Some((ld, lt)) = to_local_date_time(&row.ts, q.tz) else {
            continue;
        };
        if !in_local_date_range(&ld, q.from_date, q.to_date) {
            continue;
        }
        accumulate_turn(&mut by_session_day, row, ld, lt);
    }
    for (_, acc) in by_session_day {
        finalize_session_day(acc, ws_titles, sessions, items);
    }
    Ok(())
}
