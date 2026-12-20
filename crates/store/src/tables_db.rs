use anyhow::{anyhow, Result};
use once_cell::sync::Lazy;
use regex::Regex;
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

static IDENT_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^[a-z][a-z0-9_]{0,62}$").unwrap());
const SYNC_META_TABLE: &str = "_cf_table_sync_meta";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TableImportPrecondition {
    /// Replace unconditionally (explicit local restore or user import).
    Unconditional,
    /// Only import when the table does not yet exist in `tables.db`.
    MustNotExist,
    /// Only import when the table exists, is still clean, and matches the expected generation & baseline hash.
    MustMatchClean {
        expected_gen: i64,
        expected_base_blake3: String,
    },
}

#[derive(Debug)]
pub struct TableSyncMeta {
    pub base_snapshot_blake3: String,
    pub local_dirty: bool,
    pub local_gen: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColumnDef {
    pub name: String,
    pub col_type: String, // TEXT | INTEGER | REAL | BLOB
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableInfo {
    pub name: String,
    pub columns: Vec<ColumnDef>,
    pub row_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SqlQueryResult {
    pub columns: Vec<String>,
    pub rows: Vec<Value>,
    pub row_count: usize,
    pub truncated: bool,
}

/// Isolated SQLite database (`cache/tables.db`) strictly separated from `cache/index.db`
/// so agent-generated SQL can NEVER touch or corrupt system tables.
pub struct TablesDb {
    path: PathBuf,
}

impl TablesDb {
    pub fn open(cache_dir: &Path) -> Result<Self> {
        let path = cache_dir.join("tables.db");
        let db = Self { path };
        let conn = db.open_rw_conn()?;
        ensure_sync_meta_table(&conn)?;
        Ok(db)
    }

    fn open_rw_conn(&self) -> Result<Connection> {
        let conn = Connection::open(&self.path)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;",
        )?;
        ensure_sync_meta_table(&conn)?;
        Ok(conn)
    }

    fn open_ro_conn(&self) -> Result<Connection> {
        let conn = Connection::open_with_flags(
            &self.path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.execute_batch("PRAGMA busy_timeout = 5000;")?;
        Ok(conn)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn validate_ident(name: &str) -> Result<()> {
        if !IDENT_RE.is_match(name) {
            return Err(anyhow!(
                "invalid SQL identifier '{}': must match ^[a-z][a-z0-9_]{{0,62}}$",
                name
            ));
        }
        Ok(())
    }

    pub fn get_table_sync_meta(&self, table_name: &str) -> Result<Option<TableSyncMeta>> {
        Self::validate_ident(table_name)?;
        let conn = self.open_ro_conn()?;
        let has_meta_res: rusqlite::Result<i64> = conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
            [SYNC_META_TABLE],
            |r| r.get(0),
        );
        if has_meta_res? == 0 {
            return Ok(None);
        }
        let row_res = conn.query_row(
            "SELECT base_snapshot_blake3, local_dirty, local_gen FROM _cf_table_sync_meta WHERE table_name = ?1",
            [table_name],
            |r| {
                Ok(TableSyncMeta {
                    base_snapshot_blake3: r.get(0)?,
                    local_dirty: r.get::<_, i64>(1)? != 0,
                    local_gen: r.get(2)?,
                })
            },
        );
        Ok(row_res.optional()?)
    }

    pub fn mark_table_synced(
        &self,
        table_name: &str,
        snapshot_blake3: &str,
        expected_gen: i64,
    ) -> Result<()> {
        Self::validate_ident(table_name)?;
        let conn = self.open_rw_conn()?;
        conn.execute(
            "INSERT INTO _cf_table_sync_meta(table_name, base_snapshot_blake3, local_dirty, local_gen)
             VALUES (?1, ?2, 0, ?3)
             ON CONFLICT(table_name) DO UPDATE SET
                base_snapshot_blake3 = excluded.base_snapshot_blake3,
                local_dirty = CASE WHEN local_gen = excluded.local_gen THEN 0 ELSE local_dirty END",
            params![table_name, snapshot_blake3, expected_gen],
        )?;
        Ok(())
    }

    pub fn create_table(&self, table_name: &str, columns: &[ColumnDef]) -> Result<()> {
        Self::validate_ident(table_name)?;
        let col_sql = build_column_sql_defs(columns)?;
        let ddl = format!(
            "CREATE TABLE IF NOT EXISTS \"{}\" ({})",
            table_name,
            col_sql.join(", ")
        );
        let mut conn = self.open_rw_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(&ddl)?;
        mark_table_dirty_in_tx(&tx, table_name)?;
        tx.commit()?;
        Ok(())
    }

    pub fn upsert_rows(&self, table_name: &str, rows: &[Map<String, Value>]) -> Result<usize> {
        Self::validate_ident(table_name)?;
        if rows.is_empty() {
            return Ok(0);
        }
        let mut conn = self.open_rw_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let inserted = insert_rows_in_tx(&tx, table_name, rows)?;
        if inserted > 0 {
            mark_table_dirty_in_tx(&tx, table_name)?;
        }
        tx.commit()?;
        Ok(inserted)
    }

    pub fn list_tables(&self) -> Result<Vec<TableInfo>> {
        let conn = self.open_ro_conn()?;
        let mut stmt = conn.prepare(
            "SELECT name FROM sqlite_master
             WHERE type='table'
               AND name NOT LIKE 'sqlite_%'
               AND name NOT LIKE '\\_cf\\_%' ESCAPE '\\'
             ORDER BY name ASC",
        )?;
        let name_rows = stmt.query_map([], |r| r.get(0))?;
        let names: Vec<String> = name_rows.collect::<rusqlite::Result<Vec<_>>>()?;
        let mut out = Vec::with_capacity(names.len());
        for name in names {
            if Self::validate_ident(&name).is_err() {
                continue;
            }
            let mut col_stmt = conn.prepare(&format!("PRAGMA table_info(\"{}\")", name))?;
            let col_rows = col_stmt.query_map([], map_column_def_row)?;
            let columns: Vec<ColumnDef> = col_rows.collect::<rusqlite::Result<Vec<_>>>()?;
            let row_count: i64 = conn
                .query_row(&format!("SELECT COUNT(*) FROM \"{}\"", name), [], |r| r.get(0))
                .unwrap_or(0);
            out.push(TableInfo {
                name,
                columns,
                row_count,
            });
        }
        Ok(out)
    }

    /// Execute a strictly read-only, authorizer-sandboxed SQL query with timeout & row cap.
    pub fn query_readonly(&self, sql: &str, limit: usize) -> Result<SqlQueryResult> {
        let cap = limit.clamp(1, 1000);
        let conn = self.open_ro_conn()?;

        conn.authorizer(Some(|ctx: AuthContext<'_>| match ctx.action {
            AuthAction::Read { table_name, .. } if table_name.starts_with("_cf_") => {
                Authorization::Deny
            }
            AuthAction::Select
            | AuthAction::Read { .. }
            | AuthAction::Function { .. }
            | AuthAction::Recursive => Authorization::Allow,
            _ => Authorization::Deny,
        }));

        let deadline = Instant::now() + Duration::from_millis(2000);
        conn.progress_handler(1000, Some(move || Instant::now() > deadline));

        let mut stmt = conn.prepare(sql)?;
        let columns: Vec<String> = stmt.column_names().iter().map(|s| s.to_string()).collect();
        let col_count = columns.len();
        let mut result_rows = Vec::new();
        let mut truncated = false;

        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            if result_rows.len() >= cap {
                truncated = true;
                break;
            }
            let mut obj = Map::with_capacity(col_count);
            for i in 0..col_count {
                let v = row.get_ref(i)?;
                obj.insert(columns[i].clone(), sql_ref_to_json(v));
            }
            result_rows.push(Value::Object(obj));
        }

        Ok(SqlQueryResult {
            columns,
            row_count: result_rows.len(),
            rows: result_rows,
            truncated,
        })
    }

    /// Export a crystallized table's schema and rows as a portable JSON snapshot for remote Data Plane sync.
    pub fn export_table_snapshot(&self, table_name: &str) -> Result<Value> {
        Self::validate_ident(table_name)?;
        let conn = self.open_ro_conn()?;
        let mut col_stmt = conn.prepare(&format!("PRAGMA table_info(\"{}\")", table_name))?;
        let col_rows = col_stmt.query_map([], map_column_def_row)?;
        let columns: Vec<ColumnDef> = col_rows.collect::<rusqlite::Result<Vec<_>>>()?;
        if columns.is_empty() {
            return Err(anyhow!("table '{}' not found", table_name));
        }
        let col_names: Vec<String> = columns.iter().map(|c| c.name.clone()).collect();
        let mut stmt = conn.prepare(&format!("SELECT * FROM \"{}\"", table_name))?;
        let mut rows_cur = stmt.query([])?;
        let mut rows = Vec::new();
        while let Some(row) = rows_cur.next()? {
            let mut obj = Map::with_capacity(col_names.len());
            for (i, name) in col_names.iter().enumerate() {
                obj.insert(name.clone(), sql_ref_to_json(row.get_ref(i)?));
            }
            rows.push(Value::Object(obj));
        }
        Ok(serde_json::json!({
            "table_name": table_name,
            "columns": columns,
            "rows": rows,
        }))
    }

    /// Import a portable table snapshot into `tables.db`, atomically replacing schema and rows.
    pub fn import_table_snapshot(&self, snapshot: &Value) -> Result<usize> {
        self.import_table_snapshot_with_hash(snapshot, None)
    }

    /// Atomically replace a table's schema and rows inside a single SQLite `IMMEDIATE` transaction,
    /// optionally recording the synced remote snapshot BLAKE3 baseline in `_cf_table_sync_meta`.
    pub fn import_table_snapshot_with_hash(
        &self,
        snapshot: &Value,
        synced_blake3: Option<&str>,
    ) -> Result<usize> {
        let imported = self.import_table_snapshot_checked(
            snapshot,
            synced_blake3,
            &TableImportPrecondition::Unconditional,
        )?;
        Ok(imported.unwrap_or(0))
    }

    /// Atomically replace a table's schema and rows inside a single SQLite `IMMEDIATE` transaction
    /// only if `precondition` still holds at transaction time. Returns `Ok(None)` when a concurrent
    /// local creation or write invalidated the precondition (preserving local edits).
    pub fn import_table_snapshot_checked(
        &self,
        snapshot: &Value,
        synced_blake3: Option<&str>,
        precondition: &TableImportPrecondition,
    ) -> Result<Option<usize>> {
        let table_name = snapshot
            .get("table_name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("snapshot missing table_name"))?;
        Self::validate_ident(table_name)?;
        let raw_cols = snapshot
            .get("columns")
            .cloned()
            .ok_or_else(|| anyhow!("snapshot missing columns"))?;
        let columns: Vec<ColumnDef> = serde_json::from_value(raw_cols)?;
        let col_sql = build_column_sql_defs(&columns)?;
        let raw_rows = snapshot
            .get("rows")
            .and_then(|v| v.as_array())
            .ok_or_else(|| anyhow!("snapshot missing rows array"))?;
        let row_maps: Vec<Map<String, Value>> = raw_rows
            .iter()
            .filter_map(|v| v.as_object().cloned())
            .collect();

        let stage_name = format!(
            "_cf_stage_{}",
            ulid::Ulid::new().to_string().to_ascii_lowercase()
        );
        let stage_ddl = format!(
            "CREATE TABLE \"{}\" ({})",
            stage_name,
            col_sql.join(", ")
        );
        let mut conn = self.open_rw_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        match precondition {
            TableImportPrecondition::Unconditional => {}
            TableImportPrecondition::MustNotExist => {
                let exists_res: rusqlite::Result<i64> = tx.query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                    params![table_name],
                    |r| r.get(0),
                );
                if exists_res? > 0 {
                    return Ok(None);
                }
            }
            TableImportPrecondition::MustMatchClean {
                expected_gen,
                expected_base_blake3,
            } => {
                let meta_res: rusqlite::Result<(String, i64, i64)> = tx.query_row(
                    "SELECT base_snapshot_blake3, local_dirty, local_gen FROM _cf_table_sync_meta WHERE table_name = ?1",
                    params![table_name],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                );
                let meta = meta_res.optional()?;
                let still_clean = matches!(
                    meta,
                    Some((ref base, 0, gen)) if gen == *expected_gen && base == expected_base_blake3
                );
                if !still_clean {
                    return Ok(None);
                }
            }
        }
        tx.execute_batch(&stage_ddl)?;
        let inserted = insert_rows_in_tx(&tx, &stage_name, &row_maps)?;
        tx.execute_batch(&format!(
            "DROP TABLE IF EXISTS \"{}\"; ALTER TABLE \"{}\" RENAME TO \"{}\";",
            table_name, stage_name, table_name
        ))?;
        if let Some(hash) = synced_blake3 {
            tx.execute(
                "INSERT INTO _cf_table_sync_meta(table_name, base_snapshot_blake3, local_dirty, local_gen)
                 VALUES (?1, ?2, 0, 1)
                 ON CONFLICT(table_name) DO UPDATE SET
                    base_snapshot_blake3 = excluded.base_snapshot_blake3,
                    local_dirty = 0,
                    local_gen = local_gen + 1",
                params![table_name, hash],
            )?;
        } else {
            mark_table_dirty_in_tx(&tx, table_name)?;
        }
        tx.commit()?;
        Ok(Some(inserted))
    }
}

fn ensure_sync_meta_table(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS _cf_table_sync_meta (
             table_name TEXT PRIMARY KEY,
             base_snapshot_blake3 TEXT NOT NULL DEFAULT '',
             local_dirty INTEGER NOT NULL DEFAULT 1,
             local_gen INTEGER NOT NULL DEFAULT 1
         );",
    )?;
    Ok(())
}

fn mark_table_dirty_in_tx(tx: &rusqlite::Transaction<'_>, table_name: &str) -> Result<()> {
    tx.execute(
        "INSERT INTO _cf_table_sync_meta(table_name, base_snapshot_blake3, local_dirty, local_gen)
         VALUES (?1, '', 1, 1)
         ON CONFLICT(table_name) DO UPDATE SET
            local_dirty = 1,
            local_gen = local_gen + 1",
        [table_name],
    )?;
    Ok(())
}

fn build_column_sql_defs(columns: &[ColumnDef]) -> Result<Vec<String>> {
    if columns.is_empty() {
        return Err(anyhow!("table must have at least one column"));
    }
    let mut col_sql = Vec::with_capacity(columns.len());
    for c in columns {
        TablesDb::validate_ident(&c.name)?;
        let sql_ty = match c.col_type.to_uppercase().as_str() {
            "TEXT" | "STRING" | "UTF8" | "VARCHAR" => "TEXT",
            "INTEGER" | "INT" | "I64" | "BIGINT" => "INTEGER",
            "REAL" | "FLOAT" | "DOUBLE" | "F64" | "NUMERIC" => "REAL",
            "BLOB" => "BLOB",
            other => return Err(anyhow!("unsupported column type '{}'", other)),
        };
        col_sql.push(format!("\"{}\" {}", c.name, sql_ty));
    }
    Ok(col_sql)
}

fn insert_rows_in_tx(
    tx: &rusqlite::Transaction<'_>,
    table_name: &str,
    rows: &[Map<String, Value>],
) -> Result<usize> {
    let mut inserted = 0usize;
    for row in rows {
        if row.is_empty() {
            continue;
        }
        let mut cols = Vec::with_capacity(row.len());
        let mut placeholders = Vec::with_capacity(row.len());
        let mut params_vec: Vec<rusqlite::types::Value> = Vec::with_capacity(row.len());

        for (idx, (k, v)) in row.iter().enumerate() {
            TablesDb::validate_ident(k)?;
            cols.push(format!("\"{}\"", k));
            placeholders.push(format!("?{}", idx + 1));
            params_vec.push(json_to_sql_value(v));
        }
        let sql = format!(
            "INSERT OR REPLACE INTO \"{}\" ({}) VALUES ({})",
            table_name,
            cols.join(", "),
            placeholders.join(", ")
        );
        tx.execute(&sql, rusqlite::params_from_iter(params_vec))?;
        inserted += 1;
    }
    Ok(inserted)
}

fn map_column_def_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ColumnDef> {
    Ok(ColumnDef {
        name: r.get(1)?,
        col_type: r.get::<_, String>(2).unwrap_or("TEXT".into()),
    })
}

fn json_to_sql_value(v: &Value) -> rusqlite::types::Value {
    match v {
        Value::Null => rusqlite::types::Value::Null,
        Value::Bool(b) => rusqlite::types::Value::Integer(if *b { 1 } else { 0 }),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                rusqlite::types::Value::Integer(i)
            } else {
                rusqlite::types::Value::Real(n.as_f64().unwrap_or_default())
            }
        }
        Value::String(s) => rusqlite::types::Value::Text(s.clone()),
        other => rusqlite::types::Value::Text(other.to_string()),
    }
}

fn sql_ref_to_json(v: rusqlite::types::ValueRef<'_>) -> Value {
    match v {
        rusqlite::types::ValueRef::Null => Value::Null,
        rusqlite::types::ValueRef::Integer(i) => Value::from(i),
        rusqlite::types::ValueRef::Real(f) => Value::from(f),
        rusqlite::types::ValueRef::Text(bytes) => {
            Value::String(String::from_utf8_lossy(bytes).to_string())
        }
        rusqlite::types::ValueRef::Blob(bytes) => Value::String(hex::encode(bytes)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn sandbox_allows_select_and_blocks_drop() {
        let dir = tempdir().unwrap();
        let db = TablesDb::open(dir.path()).unwrap();
        db.create_table(
            "service_metrics",
            &[
                ColumnDef {
                    name: "period".into(),
                    col_type: "TEXT".into(),
                },
                ColumnDef {
                    name: "requests".into(),
                    col_type: "REAL".into(),
                },
            ],
        )
        .unwrap();

        let mut r = Map::new();
        r.insert("period".into(), Value::String("2026-W10".into()));
        r.insert("requests".into(), Value::from(24.5));
        db.upsert_rows("service_metrics", &[r]).unwrap();

        let q = db
            .query_readonly("SELECT period, requests FROM service_metrics", 10)
            .unwrap();
        assert_eq!(q.row_count, 1);

        // Attempted destructive SQL or PRAGMA must be denied by authorizer
        assert!(db.query_readonly("DROP TABLE service_metrics", 10).is_err());
        assert!(db.query_readonly("PRAGMA table_info(service_metrics)", 10).is_err());
    }
}
