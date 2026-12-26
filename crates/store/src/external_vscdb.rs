//! Read-only SQLite adapter for external Cursor IDE `state.vscdb` databases.
//!
//! Keeps `rusqlite` strictly inside `kernel-store` so `kernel-daemon` never opens
//! SQLite databases directly. Always opens with `SQLITE_OPEN_READ_ONLY` and a short
//! busy timeout so a live Cursor IDE process is never mutated or blocked, and streams
//! rows one at a time without buffering raw JSON payloads in memory.

use anyhow::Result;
use rusqlite::{Connection, OpenFlags};
use std::path::Path;
use std::time::Duration;

const CURSOR_VSCDB_BUSY_TIMEOUT_MS: u64 = 200;

fn map_composer_header_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, String)> {
    Ok((r.get(0)?, r.get(1)?))
}

/// Stream `(composer_id, raw_json_value)` rows from a Cursor `globalStorage/state.vscdb` file.
///
/// Opens strictly read-only (`SQLITE_OPEN_READ_ONLY | SQLITE_OPEN_NO_MUTEX`) and never creates
/// or mutates the database file. Individual rows with unexpected column types (e.g. NULL values)
/// are skipped so one malformed row does not discard the remaining workspace index.
pub fn visit_cursor_composer_headers(
    state_db: &Path,
    mut on_row: impl FnMut(String, String),
) -> Result<()> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(state_db, flags)?;
    let _ = conn.busy_timeout(Duration::from_millis(CURSOR_VSCDB_BUSY_TIMEOUT_MS));
    let mut stmt = conn.prepare("SELECT composerId, value FROM composerHeaders")?;
    let rows = stmt.query_map([], map_composer_header_row)?;
    for (cid, raw_val) in rows.flatten() {
        on_row(cid, raw_val);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn missing_or_empty_vscdb_returns_err_and_never_creates_file() {
        let dir = tempdir().unwrap();
        let missing = dir.path().join("state.vscdb");
        assert!(visit_cursor_composer_headers(&missing, |_, _| {}).is_err());
        assert!(!missing.exists(), "read-only open must never create state.vscdb");

        let no_table = dir.path().join("empty.vscdb");
        Connection::open(&no_table).unwrap();
        assert!(visit_cursor_composer_headers(&no_table, |_, _| {}).is_err());
    }

    #[test]
    fn streams_valid_composer_headers_and_skips_null_rows() {
        let dir = tempdir().unwrap();
        let db = dir.path().join("state.vscdb");
        {
            let conn = Connection::open(&db).unwrap();
            conn.execute_batch(
                "CREATE TABLE composerHeaders (composerId TEXT PRIMARY KEY, value TEXT);
                 INSERT INTO composerHeaders VALUES ('cmp-1', '{\"workspaceIdentifier\":{\"uri\":{\"path\":\"/work/demo\"}}}');
                 INSERT INTO composerHeaders VALUES ('cmp-null', NULL);
                 INSERT INTO composerHeaders VALUES ('cmp-2', '{\"workspaceIdentifier\":{\"uri\":{\"scheme\":\"vscode-remote\"}}}');",
            )
            .unwrap();
        }
        let mut rows = Vec::new();
        visit_cursor_composer_headers(&db, |cid, val| rows.push((cid, val))).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].0, "cmp-1");
        assert!(rows[0].1.contains("/work/demo"));
        assert_eq!(rows[1].0, "cmp-2");
        assert!(rows[1].1.contains("vscode-remote"));
    }
}
