//! Single semantic authority for `daily_notes` CAS revision hashing and total-order LWW
//! convergence across incremental OpLog replay and Snapshot restore/merge.

use super::resolve_scope_in_tx;
use anyhow::Result;
use kernel_core::models::compute_revision;
use kernel_core::ops::{OpEnvelope, OpPayload};
use rusqlite::{params, OptionalExtension, Transaction};

pub(crate) struct DailyNoteRevisionFields<'a> {
    pub date: &'a str,
    pub scope_id: &'a str,
    pub headline: &'a str,
    pub summary: &'a str,
    pub user_notes: &'a str,
    pub highlights_json: &'a str,
    pub tags_json: &'a str,
}

/// Single semantic authority for `DailyNote` CAS revision hashing (`P1-04`), including canonical
/// `scope_id` so scope migrations are always visible to optimistic concurrency checks.
pub(crate) fn compute_daily_note_revision(f: &DailyNoteRevisionFields<'_>) -> String {
    compute_revision(&[
        f.date,
        f.scope_id,
        f.headline,
        f.summary,
        f.user_notes,
        f.highlights_json,
        f.tags_json,
    ])
}

pub(crate) fn recompute_daily_note_revisions_for_filter(
    tx: &Transaction<'_>,
    where_sql: &str,
    param: &str,
) -> rusqlite::Result<usize> {
    let sql = format!(
        "SELECT date, scope_id, headline, summary, user_notes, highlights_json, tags_json, revision
         FROM daily_notes WHERE {}",
        where_sql
    );
    let rows_data: Vec<(String, String)> = {
        let mut stmt = tx.prepare(&sql)?;
        let mapped = stmt.query_map([param], |r| {
            let date: String = r.get(0)?;
            let scope_id: String = r.get(1)?;
            let headline: String = r.get(2)?;
            let summary: String = r.get(3)?;
            let user_notes: String = r.get(4)?;
            let highlights_json: String = r.get(5)?;
            let tags_json: String = r.get(6)?;
            let cur_rev: String = r.get(7)?;
            let next_rev = compute_daily_note_revision(&DailyNoteRevisionFields {
                date: &date,
                scope_id: &scope_id,
                headline: &headline,
                summary: &summary,
                user_notes: &user_notes,
                highlights_json: &highlights_json,
                tags_json: &tags_json,
            });
            Ok((date, cur_rev, next_rev))
        })?;
        mapped
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .filter(|(_, cur, next)| cur != next)
            .map(|(date, _, next)| (date, next))
            .collect()
    };
    let mut updated = 0usize;
    for (date, next_rev) in rows_data {
        updated += tx.execute(
            "UPDATE daily_notes SET revision = ?2 WHERE date = ?1",
            params![date, next_rev],
        )?;
    }
    Ok(updated)
}

pub(crate) struct DailyNoteUpsertRow<'a> {
    pub date: &'a str,
    pub scope_id: &'a str,
    pub raw_scope_id: &'a str,
    pub headline: &'a str,
    pub summary: &'a str,
    pub user_notes: &'a str,
    pub highlights_json: &'a str,
    pub tags_json: &'a str,
    pub revision: &'a str,
    pub hlc_sort: &'a str,
    pub updated_at: &'a str,
}

fn existing_daily_note_dominates(
    tx: &Transaction<'_>,
    row: &DailyNoteUpsertRow<'_>,
) -> Result<bool> {
    let existing: Option<(String, String, String, String, String, String, String, String)> = tx
        .query_row(
            "SELECT hlc_sort, raw_scope_id, headline, summary, user_notes,
                    highlights_json, tags_json, updated_at
             FROM daily_notes WHERE date = ?1 LIMIT 1",
            [row.date],
            |r| {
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
            },
        )
        .optional()?;
    let Some((cur_hlc, cur_raw_scope, cur_hl, cur_sum, cur_notes, cur_hi, cur_tags, cur_upd)) =
        existing
    else {
        return Ok(false);
    };
    let inc_raw_rev = compute_daily_note_revision(&DailyNoteRevisionFields {
        date: row.date,
        scope_id: row.raw_scope_id,
        headline: row.headline,
        summary: row.summary,
        user_notes: row.user_notes,
        highlights_json: row.highlights_json,
        tags_json: row.tags_json,
    });
    let cur_raw_rev = compute_daily_note_revision(&DailyNoteRevisionFields {
        date: row.date,
        scope_id: &cur_raw_scope,
        headline: &cur_hl,
        summary: &cur_sum,
        user_notes: &cur_notes,
        highlights_json: &cur_hi,
        tags_json: &cur_tags,
    });
    let inc_key = (row.hlc_sort, inc_raw_rev.as_str(), row.raw_scope_id, row.updated_at);
    let cur_key = (
        cur_hlc.as_str(),
        cur_raw_rev.as_str(),
        cur_raw_scope.as_str(),
        cur_upd.as_str(),
    );
    Ok(inc_key <= cur_key)
}

/// Single semantic authority for `DailyNote` total-order LWW convergence across both incremental
/// OpLog replay and Snapshot merge: compares `(hlc_sort, raw_content_rev, raw_scope_id, updated_at)`
/// using the raw scope fact so identical-HLC updates are strictly commutative and `ScopeMerged`-invariant,
/// while persisted `revision` hashes the canonical `scope_id` (`P1-04`).
pub(crate) fn upsert_daily_note_canonical(
    tx: &Transaction<'_>,
    row: &DailyNoteUpsertRow<'_>,
    merge_lww: bool,
) -> Result<bool> {
    if merge_lww && existing_daily_note_dominates(tx, row)? {
        return Ok(false);
    }
    let eff_scope = if merge_lww {
        resolve_scope_in_tx(tx, row.raw_scope_id)?
    } else {
        row.scope_id.to_string()
    };
    let eff_rev = if merge_lww {
        compute_daily_note_revision(&DailyNoteRevisionFields {
            date: row.date,
            scope_id: &eff_scope,
            headline: row.headline,
            summary: row.summary,
            user_notes: row.user_notes,
            highlights_json: row.highlights_json,
            tags_json: row.tags_json,
        })
    } else {
        row.revision.to_string()
    };
    tx.execute(
        "INSERT INTO daily_notes(
            date, scope_id, raw_scope_id, headline, summary, user_notes,
            highlights_json, tags_json, revision, hlc_sort, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT(date) DO UPDATE SET
            scope_id = excluded.scope_id, raw_scope_id = excluded.raw_scope_id,
            headline = excluded.headline, summary = excluded.summary,
            user_notes = excluded.user_notes, highlights_json = excluded.highlights_json,
            tags_json = excluded.tags_json, revision = excluded.revision,
            hlc_sort = excluded.hlc_sort, updated_at = excluded.updated_at",
        params![
            row.date, eff_scope, row.raw_scope_id, row.headline, row.summary, row.user_notes,
            row.highlights_json, row.tags_json, eff_rev, row.hlc_sort, row.updated_at,
        ],
    )?;
    Ok(true)
}

pub(super) fn apply_daily_note_upsert(
    tx: &Transaction<'_>,
    env: &OpEnvelope,
    hlc_sort: &str,
) -> Result<()> {
    let OpPayload::DailyNoteUpsert {
        date, headline, summary, user_notes, highlights, tags, timestamp,
    } = &env.payload
    else {
        unreachable!()
    };
    let highlights_json = serde_json::to_string(highlights)?;
    let tags_json = serde_json::to_string(tags)?;
    let canon_scope = resolve_scope_in_tx(tx, &env.scope_id)?;
    let rev = compute_daily_note_revision(&DailyNoteRevisionFields {
        date,
        scope_id: &canon_scope,
        headline,
        summary,
        user_notes,
        highlights_json: &highlights_json,
        tags_json: &tags_json,
    });
    let _ = upsert_daily_note_canonical(
        tx,
        &DailyNoteUpsertRow {
            date,
            scope_id: &canon_scope,
            raw_scope_id: &env.scope_id,
            headline,
            summary,
            user_notes,
            highlights_json: &highlights_json,
            tags_json: &tags_json,
            revision: &rev,
            hlc_sort,
            updated_at: timestamp,
        },
        true,
    )?;
    Ok(())
}
