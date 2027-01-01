use super::open::{
    persist_sealed_fingerprint, rebuild_conn_from_snapshot_or_oplog, ExistingIndexState,
};
use super::row_mappers::map_string_col0;
use super::shadow_db::checkpoint_and_switch_to_delete_journal;
use super::*;
use crate::apply::PurgeFilePlan;
use kernel_core::atomic_fs::{
    ensure_real_dir_if_exists as core_ensure_real_dir_if_exists,
    ensure_real_file_if_exists as core_ensure_real_file_if_exists, is_real_dir, is_real_file,
    read_real_dir_entries, symlink_is_regular_file_opt as core_symlink_is_regular_file_opt,
};
use rusqlite::OpenFlags;
use std::ffi::OsString;
use std::str::FromStr;
use std::time::Duration;

pub(super) const CORRUPT_DIR_NAME: &str = "corrupt";
pub(super) const QUARANTINE_INTENT_FILE: &str = "intent.json";
pub(super) const QUARANTINE_COMPLETE_FILE: &str = "complete.json";
pub(super) const QUARANTINE_TRASH_PREFIX: &str = ".trash-";
pub(super) const MAX_COMPLETED_QUARANTINES: usize = 3;
pub(super) const SQLITE_SIDECAR_SUFFIXES: &[&str] = &["-wal", "-shm", "-journal"];
pub(super) const INDEX_FILE_NAMES: &[&str] =
    &["index.db", "index.db-wal", "index.db-shm", "index.db-journal"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct IndexMetadata {
    pub schema_version: Option<String>,
    pub sealed_fingerprint: Option<String>,
    pub latest_snapshot_id: Option<String>,
}

pub(super) enum InspectedIndex {
    Missing,
    Readable {
        conn: Connection,
        metadata: IndexMetadata,
    },
    Corrupt {
        evidence: String,
    },
}

#[derive(Debug)]
pub(super) enum PreservationError {
    SourceRead { table: String, source: rusqlite::Error },
    DestinationWrite { table: String, source: rusqlite::Error },
    IncompatibleLayout { table: String },
    Normalize(anyhow::Error),
    ShadowBuild(anyhow::Error),
}

impl std::fmt::Display for PreservationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SourceRead { table, source } => {
                write!(f, "read machine-local table '{table}' from previous index: {source}")
            }
            Self::DestinationWrite { table, source } => {
                write!(f, "write machine-local table '{table}' into shadow index: {source}")
            }
            Self::IncompatibleLayout { table } => {
                write!(
                    f,
                    "incompatible layout on machine-local table '{table}': required columns missing"
                )
            }
            Self::Normalize(err) => {
                write!(f, "normalize machine-local tables in shadow index: {err}")
            }
            Self::ShadowBuild(err) => {
                write!(f, "build shadow index from control plane: {err}")
            }
        }
    }
}

impl std::error::Error for PreservationError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::SourceRead { source, .. } | Self::DestinationWrite { source, .. } => Some(source),
            Self::Normalize(err) | Self::ShadowBuild(err) => Some(err.as_ref()),
            Self::IncompatibleLayout { .. } => None,
        }
    }
}

impl PreservationError {
    pub(super) fn is_source_corruption(&self) -> bool {
        matches!(self, Self::SourceRead { source, .. } if is_confirmed_sqlite_corruption(source))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct QuarantineIntent {
    pub generation: String,
    pub evidence: String,
    pub shadow_filename: String,
}

pub(super) fn is_confirmed_sqlite_corruption(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::SqliteFailure(f, _)
            if matches!(
                f.code,
                rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase
            )
    )
}

fn is_sqlite_busy_or_locked(err: &rusqlite::Error) -> Option<rusqlite::ErrorCode> {
    match err {
        rusqlite::Error::SqliteFailure(f, _)
            if matches!(
                f.code,
                rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
            ) =>
        {
            Some(f.code)
        }
        _ => None,
    }
}

pub(super) fn sqlite_sidecar_path(base: &Path, suffix: &str) -> PathBuf {
    let mut os = OsString::from(base.as_os_str());
    os.push(suffix);
    PathBuf::from(os)
}

pub(super) fn cleanup_temp_db_files(path: &Path) {
    let _ = fs::remove_file(path);
    for suffix in SQLITE_SIDECAR_SUFFIXES {
        let _ = fs::remove_file(sqlite_sidecar_path(path, suffix));
    }
}

fn query_meta_value(conn: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT value FROM meta_state WHERE key = ?1",
        [key],
        map_string_col0,
    )
    .optional()
}

fn read_index_metadata(conn: &Connection) -> rusqlite::Result<IndexMetadata> {
    Ok(IndexMetadata {
        schema_version: query_meta_value(conn, "schema_version")?,
        sealed_fingerprint: query_meta_value(conn, "sealed_fingerprint")?,
        latest_snapshot_id: query_meta_value(conn, "latest_snapshot_id")?,
    })
}

fn classify_inspect_query_err(err: rusqlite::Error, context_msg: &str) -> Result<InspectedIndex> {
    if is_confirmed_sqlite_corruption(&err) {
        return Ok(InspectedIndex::Corrupt {
            evidence: err.to_string(),
        });
    }
    if let Some(code) = is_sqlite_busy_or_locked(&err) {
        return Err(anyhow!(
            "cache/index.db is locked by another process ({:?}); refusing to unlink live database",
            code
        ));
    }
    Err(anyhow::Error::new(err).context(context_msg.to_string()))
}

pub(super) fn inspect_index_owned(db_path: &Path, busy_timeout_ms: u64) -> Result<InspectedIndex> {
    let meta = match fs::symlink_metadata(db_path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(InspectedIndex::Missing),
        Err(err) => return Err(err).context("stat cache/index.db"),
    };
    if !meta.file_type().is_file() {
        return Err(anyhow!(
            "cache/index.db is not a regular file; refusing to open or overwrite"
        ));
    }
    for suffix in SQLITE_SIDECAR_SUFFIXES {
        let _ = symlink_regular_file_exists(&sqlite_sidecar_path(db_path, suffix))?;
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = match Connection::open_with_flags(db_path, flags) {
        Ok(c) => c,
        Err(err) => return classify_inspect_query_err(err, "open cache/index.db for inspection"),
    };
    conn.busy_timeout(Duration::from_millis(busy_timeout_ms))
        .context("configure busy_timeout on cache/index.db")?;
    let has_meta = match conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'meta_state' LIMIT 1",
            [],
            |_| Ok(()),
        )
        .optional()
    {
        Ok(v) => v.is_some(),
        Err(err) => return classify_inspect_query_err(err, "inspect sqlite_master on cache/index.db"),
    };
    if !has_meta {
        return Ok(InspectedIndex::Readable {
            conn,
            metadata: IndexMetadata {
                schema_version: None,
                sealed_fingerprint: None,
                latest_snapshot_id: None,
            },
        });
    }
    let metadata = match read_index_metadata(&conn) {
        Ok(m) => m,
        Err(err) => return classify_inspect_query_err(err, "read meta_state from cache/index.db"),
    };
    validate_inspected_schema_version(metadata.schema_version.as_deref())?;
    Ok(InspectedIndex::Readable { conn, metadata })
}

fn validate_inspected_schema_version(raw: Option<&str>) -> Result<()> {
    let Some(raw_ver) = raw else {
        return Ok(());
    };
    let trimmed = raw_ver.trim();
    let parsed: u32 = trimmed.parse().map_err(|_| {
        anyhow!(
            "malformed schema_version '{}' in cache/index.db meta_state",
            raw_ver
        )
    })?;
    if parsed > SQLITE_SCHEMA_VERSION {
        return Err(crate::capabilities::sqlite_projection_upgrade_required(parsed));
    }
    Ok(())
}

pub(super) fn inspect_existing_index_state(
    db_path: &Path,
    busy_timeout_ms: u64,
) -> Result<ExistingIndexState> {
    match inspect_index_owned(db_path, busy_timeout_ms)? {
        InspectedIndex::Missing => Ok(ExistingIndexState::Missing),
        InspectedIndex::Corrupt { .. } => Ok(ExistingIndexState::RebuildNeeded),
        InspectedIndex::Readable { metadata, .. } => {
            if metadata.schema_version.as_deref() != Some(&SQLITE_SCHEMA_VERSION.to_string()) {
                return Ok(ExistingIndexState::RebuildNeeded);
            }
            Ok(ExistingIndexState::Valid {
                sealed_fingerprint: metadata.sealed_fingerprint,
            })
        }
    }
}

fn required_local_table_cols(table: &str) -> &'static [&'static str] {
    match table {
        "sessions" => &["session_id"],
        "session_graph_state" => &["session_id"],
        "cwd_workstream_hints" => &["repo_or_cwd", "last_workstream_id", "updated_at"],
        "transcript_ingest_cursors" => &["source_path", "session_id", "host", "updated_at"],
        "asset_candidates" => &["path", "first_seen_at", "last_seen_at"],
        "hydrated_cache_entries" => &["cache_key", "rel_path", "created_at", "last_accessed_at"],
        "data_plane_uploads" => &["local_key", "remote_key", "kind", "blake3_hash", "uploaded_at"],
        _ => &[],
    }
}

fn src_err(table: &str, source: rusqlite::Error) -> PreservationError {
    PreservationError::SourceRead {
        table: table.into(),
        source,
    }
}

fn dst_err(table: &str, source: rusqlite::Error) -> PreservationError {
    PreservationError::DestinationWrite {
        table: table.into(),
        source,
    }
}

struct SourceReadTxGuard<'a>(&'a Connection);

impl<'a> SourceReadTxGuard<'a> {
    fn begin(conn: &'a Connection) -> std::result::Result<Self, PreservationError> {
        if let Err(source) = conn.execute_batch("BEGIN DEFERRED") {
            return Err(src_err("sqlite_master", source));
        }
        Ok(Self(conn))
    }
}

impl Drop for SourceReadTxGuard<'_> {
    fn drop(&mut self) {
        let _ = self.0.execute_batch("ROLLBACK");
    }
}

fn query_table_columns(conn: &Connection, tbl: &str) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info(\"{tbl}\")"))?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
    rows.collect()
}

fn read_row_batch(
    rows: &mut rusqlite::Rows<'_>,
    col_count: usize,
    batch_size: usize,
) -> rusqlite::Result<Vec<Vec<rusqlite::types::Value>>> {
    let mut batch = Vec::new();
    while batch.len() < batch_size {
        let Some(row) = rows.next()? else {
            break;
        };
        let mut vals = Vec::with_capacity(col_count);
        for i in 0..col_count {
            vals.push(rusqlite::types::Value::from(row.get_ref(i)?));
        }
        batch.push(vals);
    }
    Ok(batch)
}

fn write_row_batch(
    wstmt: &mut rusqlite::Statement<'_>,
    batch: Vec<Vec<rusqlite::types::Value>>,
) -> rusqlite::Result<()> {
    for vals in batch {
        wstmt.execute(rusqlite::params_from_iter(vals))?;
    }
    Ok(())
}

fn copy_single_local_table(
    src: &Connection,
    tx: &rusqlite::Transaction<'_>,
    tbl: &str,
) -> std::result::Result<(), PreservationError> {
    let src_cols = match query_table_columns(src, tbl) {
        Ok(cols) => cols,
        Err(err) => return Err(src_err(tbl, err)),
    };
    if src_cols.is_empty() {
        return Ok(());
    }
    let dst_cols: HashSet<String> = match query_table_columns(tx, tbl) {
        Ok(cols) => cols.into_iter().collect(),
        Err(err) => return Err(dst_err(tbl, err)),
    };
    let cols: Vec<String> = src_cols.into_iter().filter(|c| dst_cols.contains(c)).collect();
    let col_set: HashSet<&str> = cols.iter().map(String::as_str).collect();
    for req in required_local_table_cols(tbl) {
        if !col_set.contains(req) {
            return Err(PreservationError::IncompatibleLayout { table: tbl.into() });
        }
    }
    let col_list = cols.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join(", ");
    let placeholders = (1..=cols.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(", ");
    let select_sql = format!("SELECT {col_list} FROM \"{tbl}\"");
    let insert_sql = format!("INSERT INTO \"{tbl}\" ({col_list}) VALUES ({placeholders})");
    let mut rstmt = match src.prepare(&select_sql) {
        Ok(s) => s,
        Err(err) => return Err(src_err(tbl, err)),
    };
    let mut wstmt = match tx.prepare(&insert_sql) {
        Ok(s) => s,
        Err(err) => return Err(dst_err(tbl, err)),
    };
    let mut rows = match rstmt.query([]) {
        Ok(r) => r,
        Err(err) => return Err(src_err(tbl, err)),
    };
    loop {
        let batch = match read_row_batch(&mut rows, cols.len(), 256) {
            Ok(b) => b,
            Err(err) => return Err(src_err(tbl, err)),
        };
        if batch.is_empty() {
            break;
        }
        if let Err(err) = write_row_batch(&mut wstmt, batch) {
            return Err(dst_err(tbl, err));
        }
    }
    Ok(())
}

fn copy_recipe_execution_state(
    src: &Connection,
    tx: &rusqlite::Transaction<'_>,
) -> std::result::Result<(), PreservationError> {
    let src_cols = match query_table_columns(src, "recipes") {
        Ok(cols) => cols,
        Err(err) => return Err(src_err("recipes", err)),
    };
    let has_run_cols = ["id", "uri", "last_run_at", "last_run_status"]
        .iter()
        .all(|col| src_cols.iter().any(|c| c == col));
    if !has_run_cols {
        return Ok(());
    }
    let rows: Vec<(String, String, Option<String>, String)> = match (|| -> rusqlite::Result<_> {
        let mut stmt = src.prepare(
            "SELECT id, uri, last_run_at, last_run_status FROM recipes
             WHERE last_run_at IS NOT NULL OR last_run_status != 'never'",
        )?;
        let iter = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
        iter.collect()
    })() {
        Ok(r) => r,
        Err(err) => return Err(src_err("recipes", err)),
    };
    for (id, uri, last_run_at, last_run_status) in rows {
        let res = match tx.execute(
            "UPDATE recipes SET last_run_at = ?2, last_run_status = ?3 WHERE id = ?1",
            rusqlite::params![&id, &last_run_at, &last_run_status],
        ) {
            Ok(0) => tx.execute(
                "UPDATE recipes SET last_run_at = ?2, last_run_status = ?3 WHERE uri = ?1 AND id < ?4",
                rusqlite::params![&uri, &last_run_at, &last_run_status, &id],
            ),
            other => other,
        };
        if let Err(err) = res {
            return Err(dst_err("recipes", err));
        }
    }
    Ok(())
}

fn reconcile_legacy_blank_etag_cache_rows(
    tx: &rusqlite::Transaction<'_>,
) -> std::result::Result<Vec<String>, PreservationError> {
    let mut obsolete_paths = Vec::new();
    {
        let mut stmt = match tx.prepare(
            "SELECT rel_path FROM hydrated_cache_entries
             WHERE TRIM(COALESCE(etag, ''), ' ' || char(9, 10, 13)) = ''
               AND rel_path != ''
               AND rel_path NOT IN (
                   SELECT rel_path FROM hydrated_cache_entries
                   WHERE TRIM(COALESCE(etag, ''), ' ' || char(9, 10, 13)) != ''
                     AND rel_path != ''
               )",
        ) {
            Ok(s) => s,
            Err(err) => return Err(dst_err("hydrated_cache_entries", err)),
        };
        let rows = match stmt.query_map([], |r| r.get::<_, String>(0)) {
            Ok(r) => r,
            Err(err) => return Err(dst_err("hydrated_cache_entries", err)),
        };
        for row in rows {
            match row {
                Ok(p) => obsolete_paths.push(p),
                Err(err) => return Err(dst_err("hydrated_cache_entries", err)),
            }
        }
    }
    if let Err(err) = tx.execute(
        "DELETE FROM hydrated_cache_entries
         WHERE pinned = 0 AND (TRIM(COALESCE(etag, ''), ' ' || char(9, 10, 13)) = '' OR (rel_path = '' AND byte_size = 0))",
        [],
    ) {
        return Err(dst_err("hydrated_cache_entries", err));
    }
    if let Err(err) = tx.execute(
        "UPDATE hydrated_cache_entries
         SET rel_path = '', byte_size = 0
         WHERE TRIM(COALESCE(etag, ''), ' ' || char(9, 10, 13)) = '' AND pinned = 1",
        [],
    ) {
        return Err(dst_err("hydrated_cache_entries", err));
    }
    Ok(obsolete_paths)
}

pub(super) fn append_safe_hydrated_cache_purge_paths(
    hydrated_cache_dir: &Path,
    rel_paths: Vec<String>,
    plan: &mut PurgeFilePlan,
) {
    for rel in rel_paths {
        let p = Path::new(&rel);
        let safe = !rel.is_empty()
            && p.components()
                .all(|c| matches!(c, std::path::Component::Normal(_)));
        if safe {
            plan.files.push(hydrated_cache_dir.join(p));
        }
    }
}

pub(super) fn copy_machine_local_tables_checked(
    src: &Connection,
    dst: &mut Connection,
) -> std::result::Result<Vec<String>, PreservationError> {
    let _src_guard = SourceReadTxGuard::begin(src)?;
    let tx = match dst.transaction() {
        Ok(tx) => tx,
        Err(err) => return Err(dst_err("transaction", err)),
    };
    for &tbl in crate::replay_guard::MACHINE_LOCAL_EPHEMERAL_TABLES {
        copy_single_local_table(src, &tx, tbl)?;
    }
    let obsolete = reconcile_legacy_blank_etag_cache_rows(&tx)?;
    copy_recipe_execution_state(src, &tx)?;
    if let Err(err) = tx.commit() {
        return Err(dst_err("commit", err));
    }
    Ok(obsolete)
}

fn is_canonical_ulid(s: &str) -> bool {
    s.len() == 26 && ulid::Ulid::from_str(s).ok().is_some_and(|u| u.to_string() == s)
}

pub(super) fn is_valid_quarantine_gen_name(name: &str) -> bool {
    name.strip_prefix("gen-").is_some_and(is_canonical_ulid)
}

pub(super) fn is_valid_quarantine_trash_name(name: &str) -> bool {
    name.strip_prefix(QUARANTINE_TRASH_PREFIX)
        .is_some_and(is_canonical_ulid)
}

pub(super) fn is_exact_rebuild_shadow_db_name(name: &str) -> bool {
    name.strip_prefix("index.db.rebuild-")
        .is_some_and(is_canonical_ulid)
}

pub(super) fn is_abandoned_rebuild_shadow_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("index.db.rebuild-") else {
        return false;
    };
    let core = SQLITE_SIDECAR_SUFFIXES
        .iter()
        .find_map(|s| rest.strip_suffix(s))
        .unwrap_or(rest);
    is_canonical_ulid(core)
}

/// Fail-closed check ensuring an existing directory path is a real directory (never a symlink,
/// regular file, or special node). Returns `Ok(false)` when absent.
pub(super) fn ensure_real_dir_if_exists(path: &Path, label: &str) -> Result<bool> {
    core_ensure_real_dir_if_exists(path, label)
        .with_context(|| format!("inspect {label} directory {}", path.display()))
}

/// Allocate a quarantine generation ID strictly greater than any existing valid `gen-<ULID>`
/// persisted under `corrupt_dir`, guaranteeing monotonic pruning order even across clock rollbacks.
pub(super) fn allocate_monotonic_quarantine_gen_id(corrupt_dir: &Path) -> String {
    let now = ulid::Ulid::new();
    let max_existing = read_real_dir_entries(corrupt_dir)
        .into_iter()
        .filter_map(|(name, _)| name.strip_prefix("gen-").filter(|r| is_canonical_ulid(r)).and_then(|r| ulid::Ulid::from_str(r).ok()))
        .max();
    let id = match max_existing {
        Some(max) if max >= now => ulid::Ulid::from(max.0.saturating_add(1)),
        _ => now,
    };
    format!("gen-{id}")
}

/// Fallible symlink-safe check for a regular file in the live SQLite namespace.
/// Rejects symlinks, directories, FIFOs, and other non-regular entries.
pub(super) fn symlink_regular_file_exists(path: &Path) -> Result<bool> {
    core_ensure_real_file_if_exists(path, "SQLite namespace")
        .with_context(|| format!("inspect SQLite namespace entry {}", path.display()))
}

/// Fallible symlink-safe check returning `Ok(true)` only for a regular file and `Ok(false)`
/// for missing or non-regular paths (propagating non-NotFound OS errors).
pub(super) fn symlink_is_regular_file_opt(path: &Path) -> Result<bool> {
    core_symlink_is_regular_file_opt(path)
        .with_context(|| format!("stat regular file candidate {}", path.display()))
}

/// Verify and remove all live SQLite sidecars (`-wal`, `-shm`, `-journal`) before publishing a
/// `DELETE`-mode shadow DB into `index_db_path`. Fails closed on removal errors or non-regular files.
pub(super) fn remove_sqlite_sidecars_checked(index_db_path: &Path) -> Result<()> {
    for suffix in SQLITE_SIDECAR_SUFFIXES {
        let sidecar = sqlite_sidecar_path(index_db_path, suffix);
        if symlink_regular_file_exists(&sidecar)? {
            if let Err(err) = fs::remove_file(&sidecar) {
                return Err(anyhow!("remove stale SQLite sidecar {}: {err}", sidecar.display()));
            }
        }
    }
    Ok(())
}

pub(super) fn sweep_quarantine_trash(corrupt_dir: &Path) {
    for (name, path) in read_real_dir_entries(corrupt_dir) {
        if is_valid_quarantine_trash_name(&name) && is_real_dir(&path) {
            let _ = fs::remove_dir_all(&path);
        }
    }
}

pub(super) fn cleanup_abandoned_rebuild_shadows(cache_dir: &Path) {
    for (name, path) in read_real_dir_entries(cache_dir) {
        if is_abandoned_rebuild_shadow_name(&name) && is_real_file(&path) {
            let _ = fs::remove_file(&path);
        }
    }
}

/// Return completed `gen-<ULID>` directories exceeding `MAX_COMPLETED_QUARANTINES`, ordered by
/// monotonic ULID generation name (never wall-clock `mtime`) so oldest generations prune first.
pub(super) fn collect_quarantine_generations_for_pruning(corrupt_dir: &Path) -> Vec<PathBuf> {
    let mut completed: Vec<(String, PathBuf)> = read_real_dir_entries(corrupt_dir)
        .into_iter()
        .filter(|(name, path)| {
            is_valid_quarantine_gen_name(name)
                && is_real_dir(path)
                && is_real_file(&path.join(QUARANTINE_COMPLETE_FILE))
        })
        .collect();
    completed.sort_by(|a, b| a.0.cmp(&b.0));
    let excess = completed.len().saturating_sub(MAX_COMPLETED_QUARANTINES);
    completed
        .into_iter()
        .take(excess)
        .map(|(_, path)| path)
        .collect()
}

pub(super) fn build_validated_shadow(
    rebuild_path: &Path,
    store_dir: &Path,
    data_store_dir: &Path,
    clock: &HlcClock,
    old_conn: Option<&Connection>,
) -> std::result::Result<PurgeFilePlan, PreservationError> {
    let mut rebuild_conn = match Connection::open(rebuild_path) {
        Ok(c) => c,
        Err(err) => return Err(dst_err("shadow_open", err)),
    };
    if let Err(err) = configure_and_init(&rebuild_conn) {
        return Err(dst_err("shadow_init", err));
    }
    let (_, _, _, mut purge_plan) =
        rebuild_conn_from_snapshot_or_oplog(&mut rebuild_conn, store_dir, data_store_dir, Some(clock))
            .map_err(PreservationError::ShadowBuild)?;
    if let Some(src) = old_conn {
        let obsolete_cache = copy_machine_local_tables_checked(src, &mut rebuild_conn)?;
        append_safe_hydrated_cache_purge_paths(
            &data_store_dir.join("cache").join("hydrated"),
            obsolete_cache,
            &mut purge_plan,
        );
        crate::apply::normalize_machine_local_tables_in_conn(&mut rebuild_conn)
            .map_err(PreservationError::Normalize)?;
    }
    persist_sealed_fingerprint(store_dir, &rebuild_conn).map_err(PreservationError::ShadowBuild)?;
    checkpoint_and_switch_to_delete_journal(&rebuild_conn, "shadow rebuild db")
        .map_err(PreservationError::ShadowBuild)?;
    if let Err((_, err)) = rebuild_conn.close() {
        return Err(dst_err("shadow_close", err));
    }
    Ok(purge_plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error as StdError;

    #[test]
    fn preservation_error_display_source_and_canonical_ulid_grammar() {
        let cases = [
            (
                PreservationError::SourceRead {
                    table: "sessions".into(),
                    source: rusqlite::Error::InvalidQuery,
                },
                true,
                "read machine-local table 'sessions'",
            ),
            (
                PreservationError::DestinationWrite {
                    table: "sessions".into(),
                    source: rusqlite::Error::InvalidQuery,
                },
                true,
                "write machine-local table 'sessions'",
            ),
            (
                PreservationError::IncompatibleLayout {
                    table: "sessions".into(),
                },
                false,
                "incompatible layout on machine-local table 'sessions'",
            ),
            (
                PreservationError::Normalize(anyhow!("cycle detected")),
                true,
                "normalize machine-local tables in shadow index: cycle detected",
            ),
            (
                PreservationError::ShadowBuild(anyhow!("bad segment")),
                true,
                "build shadow index from control plane: bad segment",
            ),
        ];
        for (err, has_src, needle) in cases {
            assert!(err.to_string().contains(needle));
            assert_eq!(err.source().is_some(), has_src);
        }

        // Canonical ULID grammar rejects lowercase and ambiguous Crockford Base32 spellings (`i`/`l`/`o`).
        let valid = ulid::Ulid::new().to_string();
        assert!(is_canonical_ulid(&valid));
        assert!(!is_canonical_ulid(&valid.to_lowercase()));
        assert!(!is_canonical_ulid("01ARZ3NDEKTSV4RRFFQ69G5FAi"));
        assert!(!is_valid_quarantine_trash_name(".trash-backup"));
        assert!(is_valid_quarantine_trash_name(&format!(".trash-{valid}")));

        let missing = std::env::temp_dir().join(format!("cf-missing-dir-{valid}"));
        assert!(read_real_dir_entries(&missing).is_empty());
    }
}
