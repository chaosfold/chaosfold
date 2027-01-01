use super::row_mappers::*;
use super::*;

impl Store {
    pub fn get_hydrated_cache_entry(&self, cache_key: &str) -> Result<Option<HydratedCacheEntry>> {
        let conn = self.open_read_conn()?;
        conn.query_row(
            "SELECT cache_key, asset_id, source_url, bucket, object_key, etag,
                    rel_path, byte_size, pinned, created_at, last_accessed_at
             FROM hydrated_cache_entries WHERE cache_key = ?1",
            [cache_key],
            map_hydrated_cache_row,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn upsert_hydrated_cache_entry(&self, entry: &HydratedCacheEntry) -> Result<()> {
        let _ = self.upsert_hydrated_cache_entry_returning_old_rel_path(entry)?;
        Ok(())
    }

    pub fn upsert_hydrated_cache_entry_returning_old_rel_path(
        &self,
        entry: &HydratedCacheEntry,
    ) -> Result<Option<String>> {
        self.with_writer(entry, |_, ws, entry| {
            let old_rel_path: Option<String> = ws
                .conn
                .query_row(
                    "SELECT rel_path FROM hydrated_cache_entries WHERE cache_key = ?1",
                    [&entry.cache_key],
                    |r| r.get(0),
                )
                .optional()?;
            ws.conn.execute(
                "INSERT INTO hydrated_cache_entries(
                    cache_key, asset_id, source_url, bucket, object_key, etag,
                    rel_path, byte_size, pinned, created_at, last_accessed_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                 ON CONFLICT(cache_key) DO UPDATE SET
                    asset_id = CASE WHEN excluded.asset_id != '' THEN excluded.asset_id ELSE hydrated_cache_entries.asset_id END,
                    source_url = excluded.source_url,
                    bucket = excluded.bucket,
                    object_key = excluded.object_key,
                    etag = excluded.etag,
                    rel_path = excluded.rel_path,
                    byte_size = excluded.byte_size,
                    pinned = CASE WHEN hydrated_cache_entries.pinned = 1 THEN 1 ELSE excluded.pinned END,
                    last_accessed_at = excluded.last_accessed_at",
                params![
                    entry.cache_key,
                    entry.asset_id,
                    entry.source_url,
                    entry.bucket,
                    entry.object_key,
                    entry.etag,
                    entry.rel_path,
                    entry.byte_size,
                    i64::from(entry.pinned),
                    entry.created_at,
                    entry.last_accessed_at,
                ])?;
            Ok(old_rel_path.filter(|old| !old.is_empty() && old != &entry.rel_path))
        })
    }

    /// Transition a confirmed stale hydrated cache entry to zero-byte non-resident state before
    /// awaiting replacement network I/O so concurrent eviction sees honest `used_bytes` and a
    /// hard process abort never leaves phantom budget consumption while preserving `pinned`.
    pub fn mark_hydrated_cache_entry_non_resident(
        &self,
        cache_key: &str,
        expected_rel_path: &str,
    ) -> Result<bool> {
        self.with_writer(
            (cache_key, expected_rel_path),
            |_, ws, (cache_key, expected_rel_path)| {
                let updated = ws.conn.execute(
                    "UPDATE hydrated_cache_entries
                     SET rel_path = '', byte_size = 0
                     WHERE cache_key = ?1 AND rel_path = ?2",
                    params![cache_key, expected_rel_path],
                )?;
                Ok(updated > 0)
            },
        )
    }

    /// Reconcile any legacy blank-ETag cache entries (deleting unpinned rows and transitioning
    /// pinned rows to zero-byte non-resident state) so obsolete blank-ETag pins never consume
    /// cache budget indefinitely. Returns former resident `(rel_path, byte_size)` pairs to unlink.
    pub fn reconcile_blank_etag_cache_entries(&self) -> Result<Vec<(String, i64)>> {
        self.with_writer((), |_, ws, _| {
            let tx = ws.conn.unchecked_transaction()?;
            let mut stmt = tx.prepare(
                "SELECT rel_path, byte_size FROM hydrated_cache_entries
                 WHERE TRIM(COALESCE(etag, ''), ' ' || char(9, 10, 13)) = ''
                   AND (rel_path != '' OR byte_size != 0)",
            )?;
            let mapped = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
            let obsolete: Vec<(String, i64)> = mapped.collect::<rusqlite::Result<Vec<_>>>()?;
            drop(stmt);
            tx.execute(
                "DELETE FROM hydrated_cache_entries
                 WHERE pinned = 0
                   AND (TRIM(COALESCE(etag, ''), ' ' || char(9, 10, 13)) = ''
                        OR (rel_path = '' AND byte_size = 0))",
                [],
            )?;
            tx.execute(
                "UPDATE hydrated_cache_entries
                 SET rel_path = '', byte_size = 0
                 WHERE TRIM(COALESCE(etag, ''), ' ' || char(9, 10, 13)) = '' AND pinned = 1",
                [],
            )?;
            tx.commit()?;
            Ok(obsolete)
        })
    }

    /// Reconcile a missing/corrupt hydrated cache row after a failed or cancelled repair:
    /// delete if still unpinned, or preserve `pinned = 1` in non-resident state (`rel_path = ''`,
    /// `byte_size = 0`) so pin intent survives without inflating `used_bytes`.
    pub fn cleanup_stale_hydrated_cache_entry(
        &self,
        cache_key: &str,
        expected_rel_path: &str,
    ) -> Result<()> {
        self.with_writer(
            (cache_key, expected_rel_path),
            |_, ws, (cache_key, expected_rel_path)| {
                ws.conn.execute(
                    "DELETE FROM hydrated_cache_entries
                     WHERE cache_key = ?1 AND rel_path = ?2 AND pinned = 0",
                    params![cache_key, expected_rel_path],
                )?;
                ws.conn.execute(
                    "UPDATE hydrated_cache_entries
                     SET rel_path = '', byte_size = 0
                     WHERE cache_key = ?1 AND rel_path = ?2 AND pinned = 1",
                    params![cache_key, expected_rel_path],
                )?;
                Ok(())
            },
        )
    }

    pub fn touch_hydrated_cache_entry(&self, cache_key: &str, accessed_at: &str) -> Result<()> {
        self.with_writer((cache_key, accessed_at), |_, ws, (cache_key, accessed_at)| {
            ws.conn.execute(
                "UPDATE hydrated_cache_entries SET last_accessed_at = ?2 WHERE cache_key = ?1",
                params![cache_key, accessed_at])?;
            Ok(())
        })
    }

    pub fn remove_hydrated_cache_entry(&self, cache_key: &str) -> Result<()> {
        self.with_writer(cache_key, |_, ws, cache_key| {
            ws.conn.execute(
                "DELETE FROM hydrated_cache_entries WHERE cache_key = ?1",
                [cache_key])?;
            Ok(())
        })
    }

    pub fn list_hydrated_cache_entries(&self) -> Result<Vec<HydratedCacheEntry>> {
        let conn = self.open_read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT cache_key, asset_id, source_url, bucket, object_key, etag,
                    rel_path, byte_size, pinned, created_at, last_accessed_at
             FROM hydrated_cache_entries
             ORDER BY pinned DESC, last_accessed_at DESC, cache_key ASC")?;
        let rows = stmt.query_map([], map_hydrated_cache_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    pub fn set_hydrated_cache_pin(&self, key_or_asset: &str, pinned: bool) -> Result<usize> {
        self.with_writer((key_or_asset, pinned), |_, ws, (key_or_asset, pinned)| {
            let tx = ws.conn.unchecked_transaction()?;
            let affected = tx.execute(
                "UPDATE hydrated_cache_entries SET pinned = ?2
                 WHERE cache_key = ?1 OR asset_id = ?1",
                params![key_or_asset, i64::from(pinned)],
            )?;
            if !pinned {
                tx.execute(
                    "DELETE FROM hydrated_cache_entries
                     WHERE (cache_key = ?1 OR asset_id = ?1) AND pinned = 0 AND rel_path = ''",
                    params![key_or_asset],
                )?;
            }
            tx.commit()?;
            Ok(affected)
        })
    }

    /// Evict unpinned L3 cache entries (oldest `last_accessed_at` first) until total cache
    /// bytes fit within `max_bytes`, or evict all unpinned entries when `force_unpinned` is true.
    /// Returns evicted `(rel_path, byte_size)` tuples so the caller can unlink disk files.
    pub fn evict_unpinned_cache_entries(
        &self,
        max_bytes: u64,
        force_unpinned: bool,
    ) -> Result<Vec<(String, i64)>> {
        self.with_writer((max_bytes, force_unpinned), |_, ws, (max_bytes, force_unpinned)| {
            let max_bytes_i64 = i64::try_from(max_bytes).unwrap_or(i64::MAX);
            let mut total_bytes: i64 = ws.conn.query_row(
                "SELECT COALESCE(SUM(byte_size), 0) FROM hydrated_cache_entries",
                [],
                map_i64_col0)?;
            if !force_unpinned && total_bytes <= max_bytes_i64 {
                return Ok(Vec::new());
            }
            let mut stmt = ws.conn.prepare(
                "SELECT cache_key, rel_path, byte_size
                 FROM hydrated_cache_entries
                 WHERE pinned = 0
                 ORDER BY last_accessed_at ASC, created_at ASC, cache_key ASC")?;
            let mapped = stmt.query_map([], map_cache_evict_row)?;
            let candidates: Vec<(String, String, i64)> =
                mapped.collect::<rusqlite::Result<Vec<_>>>()?;
            drop(stmt);

            let mut evicted = Vec::new();
            for (cache_key, rel_path, byte_size) in candidates {
                if !force_unpinned && total_bytes <= max_bytes_i64 {
                    break;
                }
                ws.conn.execute(
                    "DELETE FROM hydrated_cache_entries WHERE cache_key = ?1",
                    [&cache_key])?;
                total_bytes = (total_bytes - byte_size).max(0);
                evicted.push((rel_path, byte_size));
            }
            Ok(evicted)
        })
    }

    pub fn is_data_plane_uploaded(&self, local_key: &str) -> Result<bool> {
        let conn = self.open_read_conn()?;
        let cnt: i64 = conn.query_row(
            "SELECT COUNT(*) FROM data_plane_uploads WHERE local_key = ?1",
            [local_key],
            map_i64_col0)?;
        Ok(cnt > 0)
    }

    pub fn record_data_plane_upload(
        &self,
        local_key: &str,
        remote_key: &str,
        kind: &str,
        blake3_hash: &str,
        byte_size: i64,
        encrypted: bool,
    ) -> Result<()> {
        self.with_writer(
            (local_key, remote_key, kind, blake3_hash, byte_size, encrypted),
            |_, ws, (local_key, remote_key, kind, blake3_hash, byte_size, encrypted)| {
                ws.conn.execute(
                    "INSERT OR REPLACE INTO data_plane_uploads(
                        local_key, remote_key, kind, blake3_hash, byte_size, encrypted, uploaded_at
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        local_key,
                        remote_key,
                        kind,
                        blake3_hash,
                        byte_size,
                        i64::from(encrypted),
                        now_utc_rfc3339(),
                    ])?;
                Ok(())
            },
        )
    }

    pub fn count_data_plane_uploads(&self) -> Result<(i64, i64)> {
        let conn = self.open_read_conn()?;
        conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(byte_size), 0) FROM data_plane_uploads",
            [],
            map_i64_pair_row,
        )
        .map_err(Into::into)
    }

    pub fn count_data_plane_uploads_for_destinations(
        &self,
        dest_ids: &[String],
    ) -> Result<(i64, i64)> {
        if dest_ids.is_empty() {
            return Ok((0, 0));
        }
        let conn = self.open_read_conn()?;
        let clauses: Vec<String> = (1..=dest_ids.len())
            .map(|i| format!("local_key LIKE ?{i} ESCAPE '\\'"))
            .collect();
        let sql = format!(
            "SELECT COUNT(*), COALESCE(SUM(byte_size), 0) FROM (
                SELECT remote_key, MAX(byte_size) AS byte_size
                FROM data_plane_uploads
                WHERE {}
                GROUP BY remote_key
            )",
            clauses.join(" OR ")
        );
        let pats: Vec<String> = dest_ids
            .iter()
            .map(|id| {
                let escaped = id
                    .replace('\\', "\\\\")
                    .replace('%', "\\%")
                    .replace('_', "\\_");
                format!("%:{escaped}:%")
            })
            .collect();
        let mut stmt = conn.prepare(&sql)?;
        let param_refs: Vec<&dyn rusqlite::ToSql> =
            pats.iter().map(|p| p as &dyn rusqlite::ToSql).collect();
        stmt.query_row(param_refs.as_slice(), map_i64_pair_row)
            .map_err(Into::into)
    }

    pub fn count_data_plane_uploads_for_destination(&self, dest_id: &str) -> Result<(i64, i64)> {
        self.count_data_plane_uploads_for_destinations(&[dest_id.to_string()])
    }
}
