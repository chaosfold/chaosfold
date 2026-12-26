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
        let ws = self.writer.lock().expect("store writer mutex poisoned");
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
        Ok(())
    }

    pub fn touch_hydrated_cache_entry(&self, cache_key: &str, accessed_at: &str) -> Result<()> {
        let ws = self.writer.lock().expect("store writer mutex poisoned");
        ws.conn.execute(
            "UPDATE hydrated_cache_entries SET last_accessed_at = ?2 WHERE cache_key = ?1",
            params![cache_key, accessed_at])?;
        Ok(())
    }

    pub fn remove_hydrated_cache_entry(&self, cache_key: &str) -> Result<()> {
        let ws = self.writer.lock().expect("store writer mutex poisoned");
        ws.conn.execute(
            "DELETE FROM hydrated_cache_entries WHERE cache_key = ?1",
            [cache_key])?;
        Ok(())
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
        let ws = self.writer.lock().expect("store writer mutex poisoned");
        let affected = ws.conn.execute(
            "UPDATE hydrated_cache_entries SET pinned = ?2
             WHERE cache_key = ?1 OR asset_id = ?1",
            params![key_or_asset, i64::from(pinned)])?;
        Ok(affected)
    }

    /// Evict unpinned L3 cache entries (oldest `last_accessed_at` first) until total cache
    /// bytes fit within `max_bytes`, or evict all unpinned entries when `force_unpinned` is true.
    /// Returns evicted `(rel_path, byte_size)` tuples so the caller can unlink disk files.
    pub fn evict_unpinned_cache_entries(
        &self,
        max_bytes: u64,
        force_unpinned: bool,
    ) -> Result<Vec<(String, i64)>> {
        let ws = self.writer.lock().expect("store writer mutex poisoned");
        let mut total_bytes: i64 = ws.conn.query_row(
            "SELECT COALESCE(SUM(byte_size), 0) FROM hydrated_cache_entries",
            [],
            map_i64_col0)?;
        if !force_unpinned && total_bytes <= max_bytes as i64 {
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
            if !force_unpinned && total_bytes <= max_bytes as i64 {
                break;
            }
            ws.conn.execute(
                "DELETE FROM hydrated_cache_entries WHERE cache_key = ?1",
                [&cache_key])?;
            total_bytes = (total_bytes - byte_size).max(0);
            evicted.push((rel_path, byte_size));
        }
        Ok(evicted)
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
        let ws = self.writer.lock().expect("store writer mutex poisoned");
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
            .map(|i| format!("local_key LIKE ?{i}"))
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
        let pats: Vec<String> = dest_ids.iter().map(|id| format!("%:{}:%", id)).collect();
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
