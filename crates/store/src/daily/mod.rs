mod collectors;
mod date_range;
mod sessions;

pub use date_range::{
    default_local_tz_offset_minutes, local_date_bounds_utc, make_tz_offset, resolve_date_spec,
    weekday_short,
};

use crate::Store;
use anyhow::Result;
use chrono::NaiveDate;
use collectors::collect_daily_window;
use date_range::parse_string_vec_json;
use kernel_core::models::{
    DailyDaySummary, DailyDetailResponse, DailyEventItem, DailyNote, DailyWorkstreamGroup,
};
use kernel_core::scope::ScopeFilter;
use rusqlite::OptionalExtension;
use std::collections::{BTreeMap, BTreeSet, HashMap};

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

pub(crate) fn get_daily_note_in_conn(conn: &rusqlite::Connection, date: &str) -> Result<Option<DailyNote>> {
    conn.query_row(
        "SELECT date, scope_id, headline, summary, user_notes, highlights_json, tags_json, revision, updated_at
         FROM daily_notes WHERE date = ?1",
        [date.trim()],
        map_daily_note_row,
    )
    .optional()
    .map_err(Into::into)
}

pub(crate) fn list_daily_notes_in_conn(
    conn: &rusqlite::Connection,
    from_date: &str,
    to_date: &str,
) -> Result<Vec<DailyNote>> {
    let mut stmt = conn.prepare(
        "SELECT date, scope_id, headline, summary, user_notes, highlights_json, tags_json, revision, updated_at
         FROM daily_notes WHERE date >= ?1 AND date <= ?2 ORDER BY date DESC",
    )?;
    let rows = stmt.query_map(rusqlite::params![from_date, to_date], map_daily_note_row)?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}

impl Store {
    pub fn get_daily_note(&self, date: &str) -> Result<Option<DailyNote>> {
        let conn = self.open_read_conn()?;
        get_daily_note_in_conn(&conn, date)
    }

    /// Daily notes are Space-global per calendar `date` (`PRIMARY KEY(date)`), so rollup,
    /// list, and single-day detail read paths share the exact same date-keyed lookup (`P1-04`).
    pub fn list_daily_notes(
        &self,
        from_date: &str,
        to_date: &str,
        _scope: &ScopeFilter,
    ) -> Result<Vec<DailyNote>> {
        let conn = self.open_read_conn()?;
        list_daily_notes_in_conn(&conn, from_date, to_date)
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
        let notes = list_daily_notes_in_conn(&conn, from_date, to_date)?;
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
            get_daily_note_in_conn(&conn, from_date)?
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
