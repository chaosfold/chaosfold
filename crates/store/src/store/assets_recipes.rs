use super::row_mappers::*;
use super::*;

/// Narrow projection for catalog search (`NEW-P2-04`): avoids loading/deserializing full
/// `provenance_json` publication histories and unrelated blob/mount fields on hot search paths.
#[derive(Debug, Clone)]
pub struct AssetSearchCandidate {
    pub uri: String,
    pub title: String,
    pub description: String,
    pub kind: String,
    pub tags: Vec<String>,
    pub schema_json: String,
    pub descriptor: kernel_core::models::AssetDescriptor,
    pub updated_at: String,
}

#[derive(Debug, Clone)]
pub struct FolderRenameScan {
    pub matches: Vec<AssetRecord>,
    pub truncated: bool,
}

fn map_asset_search_candidate_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<AssetSearchCandidate> {
    let tags_raw: String = row.get(4)?;
    let desc_raw: String = row.get(6)?;
    Ok(AssetSearchCandidate {
        uri: row.get(0)?,
        title: row.get(1)?,
        description: row.get(2)?,
        kind: row.get(3)?,
        tags: serde_json::from_str(&tags_raw).unwrap_or_default(),
        schema_json: row.get(5)?,
        descriptor: serde_json::from_str(&desc_raw).unwrap_or_default(),
        updated_at: row.get(7)?,
    })
}

pub(super) const ACTIVE_VIEWS_WHERE_SQL: &str =
    "deleted = 0 AND tier = 'view_v1' AND verification_status NOT IN ('disabled', 'deprecated', 'archived') AND instr(uri, '#') = 0";

pub(super) fn get_recipe_in_conn(
    conn: &Connection,
    id_or_uri: &str,
) -> Result<Option<RecipeRecord>> {
    conn.query_row(
        "SELECT id, scope_id, uri, title, description, tier, version, body, input_assets_json,
                output_asset, assertions_json, last_run_at, last_run_status, provenance_json,
                verification_status, revision, updated_at
         FROM recipes WHERE deleted = 0 AND (uri = ?1 OR id = ?1)",
        [id_or_uri],
        map_recipe_row,
    )
    .optional()
    .map_err(Into::into)
}

pub(super) fn get_asset_in_conn(
    conn: &Connection,
    id_or_uri: &str,
) -> Result<Option<AssetRecord>> {
    let canonical_id = crate::apply::resolve_asset_canonical_id_conn(conn, id_or_uri)?;
    conn.query_row(
        "SELECT id, scope_id, uri, title, description, kind, storage_mode, source_url,
                mount_name, remote_prefix, local_blob_sha256, mime_type, byte_size, object_count,
                etag, schema_json, descriptor_json, current_version, tags_json, derived_from_json,
                provenance_json, verification_status, revision, created_at, updated_at
         FROM assets WHERE deleted = 0 AND (id = ?1 OR uri = ?2)",
        params![canonical_id, id_or_uri],
        map_asset_row,
    )
    .optional()
    .map_err(Into::into)
}

pub(super) fn get_asset_by_id_in_conn(
    conn: &Connection,
    id: &str,
) -> Result<Option<AssetRecord>> {
    let canonical_id = crate::apply::resolve_asset_canonical_id_conn(conn, id)?;
    conn.query_row(
        "SELECT id, scope_id, uri, title, description, kind, storage_mode, source_url,
                mount_name, remote_prefix, local_blob_sha256, mime_type, byte_size, object_count,
                etag, schema_json, descriptor_json, current_version, tags_json, derived_from_json,
                provenance_json, verification_status, revision, created_at, updated_at
         FROM assets WHERE deleted = 0 AND id = ?1",
        params![canonical_id],
        map_asset_row,
    )
    .optional()
    .map_err(Into::into)
}

pub(super) fn scan_assets_for_folder_rename_in_conn(
    conn: &Connection,
    scope: &ScopeFilter,
    from_folder: &str,
    max_matches: usize,
) -> Result<FolderRenameScan> {
    let norm_from = kernel_core::models::normalize_virtual_path(from_folder);
    if norm_from.is_empty() {
        return Ok(FolderRenameScan {
            matches: Vec::new(),
            truncated: false,
        });
    }
    let prefix = format!("{norm_from}/");
    let mut sql = String::from(
        "SELECT id, scope_id, uri, title, description, kind, storage_mode, source_url,
                mount_name, remote_prefix, local_blob_sha256, mime_type, byte_size, object_count,
                etag, schema_json, descriptor_json, current_version, tags_json, derived_from_json,
                provenance_json, verification_status, revision, created_at, updated_at
         FROM assets WHERE deleted = 0",
    );
    let mut dyn_params: Vec<rusqlite::types::Value> = Vec::new();
    push_scope_sql(&mut sql, &mut dyn_params, "scope_id", scope);
    sql.push_str(" ORDER BY id ASC");

    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query(rusqlite::params_from_iter(dyn_params))?;
    let mut matches = Vec::new();
    let mut truncated = false;
    while let Some(row) = rows.next()? {
        let asset = map_asset_row(row)?;
        let eff = kernel_core::models::effective_virtual_path(&asset);
        if eff == norm_from || eff.starts_with(&prefix) {
            if matches.len() >= max_matches {
                truncated = true;
                break;
            }
            matches.push(asset);
        }
    }
    Ok(FolderRenameScan { matches, truncated })
}

/// Stream minimal columns needed by [`effective_virtual_path`] + `(id, revision)` inside a
/// writer transaction for `RevisionTarget::AssetFolderScope`, avoiding `schema_json`/`provenance_json`
/// deserialization under `BEGIN IMMEDIATE`.
pub(super) fn list_folder_asset_revisions_in_tx(
    tx: &rusqlite::Transaction<'_>,
    scope: &ScopeFilter,
    from_folder: &str,
) -> Result<Vec<(String, String)>> {
    let norm_from = kernel_core::models::normalize_virtual_path(from_folder);
    if norm_from.is_empty() {
        return Ok(Vec::new());
    }
    let prefix = format!("{norm_from}/");
    let mut sql = String::from(
        "SELECT id, revision, uri, kind, mount_name, source_url, remote_prefix, tags_json, descriptor_json
         FROM assets WHERE deleted = 0",
    );
    let mut dyn_params: Vec<rusqlite::types::Value> = Vec::new();
    push_scope_sql(&mut sql, &mut dyn_params, "scope_id", scope);
    sql.push_str(" ORDER BY id ASC");

    let mut stmt = tx.prepare(&sql)?;
    let mut rows = stmt.query(rusqlite::params_from_iter(dyn_params))?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let revision: String = row.get(1)?;
        let uri: String = row.get(2)?;
        let kind: String = row.get(3)?;
        let mount_name: String = row.get(4)?;
        let source_url: String = row.get(5)?;
        let remote_prefix: String = row.get(6)?;
        let tags_raw: String = row.get(7)?;
        let desc_raw: String = row.get(8)?;
        let descriptor: kernel_core::models::AssetDescriptor =
            serde_json::from_str(&desc_raw).unwrap_or_default();
        let norm_vp = kernel_core::models::normalize_virtual_path(&descriptor.virtual_path);
        let eff = if !norm_vp.is_empty() {
            norm_vp
        } else {
            let tags: Vec<String> = serde_json::from_str(&tags_raw).unwrap_or_default();
            kernel_core::models::fallback_virtual_path(
                &uri,
                &kind,
                &mount_name,
                &source_url,
                &remote_prefix,
                &tags,
                &descriptor.entities,
            )
        };
        if eff == norm_from || eff.starts_with(&prefix) {
            out.push((id, revision));
        }
    }
    Ok(out)
}

impl Store {
    pub fn get_asset(&self, id_or_uri: &str) -> Result<Option<AssetRecord>> {
        let conn = self.open_read_conn()?;
        get_asset_in_conn(&conn, id_or_uri)
    }

    /// Look up an active Asset strictly by canonical (or aliased) asset ID.
    pub fn get_asset_by_id(&self, id: &str) -> Result<Option<AssetRecord>> {
        let conn = self.open_read_conn()?;
        get_asset_by_id_in_conn(&conn, id)
    }

    /// Look up an active Asset strictly by exact URI.
    pub fn get_asset_by_uri(&self, uri: &str) -> Result<Option<AssetRecord>> {
        let conn = self.open_read_conn()?;
        conn.query_row(
            "SELECT id, scope_id, uri, title, description, kind, storage_mode, source_url,
                    mount_name, remote_prefix, local_blob_sha256, mime_type, byte_size, object_count,
                    etag, schema_json, descriptor_json, current_version, tags_json, derived_from_json,
                    provenance_json, verification_status, revision, created_at, updated_at
             FROM assets WHERE deleted = 0 AND uri = ?1",
            params![uri],
            map_asset_row,
        )
        .optional()
        .map_err(Into::into)
    }

    /// Resolve a `skill` asset by exact ID, `skill://...` URI, or unambiguous short slug.
    pub fn resolve_skill_asset(
        &self,
        id_uri_or_slug: &str,
        scope: &ScopeFilter,
    ) -> Result<Option<AssetRecord>> {
        let key = id_uri_or_slug.trim();
        if key.is_empty() {
            return Ok(None);
        }
        if let Some(a) = self.get_asset(key)?.filter(|a| a.kind == "skill") {
            return Ok(Some(a));
        }
        if key.contains("://") {
            return Ok(None);
        }
        for filt in [scope, &ScopeFilter::All] {
            let mut matches: Vec<AssetRecord> = self
                .list_all_assets_of_kind_in_scope("skill", filt, true)?
                .into_iter()
                .filter(|a| kernel_core::skill_bundle::derive_skill_cache_slug(&a.uri, &a.id) == key)
                .collect();
            if matches.len() == 1 {
                return Ok(matches.pop());
            }
            if matches.len() > 1 {
                matches.sort_by(|a, b| a.uri.cmp(&b.uri));
                let uris: Vec<&str> = matches.iter().map(|a| a.uri.as_str()).collect();
                return Err(kernel_core::error::CoreError::Conflict(format!(
                    "ambiguous skill slug '{}': matches [{}]; pass the exact skill:// URI or skill_id",
                    key,
                    uris.join(", ")
                ))
                .into());
            }
        }
        Ok(None)
    }

    pub fn list_assets(
        &self,
        query: Option<&str>,
        kind: Option<&str>,
        limit: usize,
        scope: &ScopeFilter,
    ) -> Result<Vec<AssetRecord>> {
        self.list_assets_filtered(query, kind, limit, scope, false)
    }

    pub fn list_assets_filtered(
        &self,
        query: Option<&str>,
        kind: Option<&str>,
        limit: usize,
        scope: &ScopeFilter,
        include_inactive: bool,
    ) -> Result<Vec<AssetRecord>> {
        self.list_assets_filtered_excluding_kind(query, kind, None, limit, scope, include_inactive)
    }

    pub fn list_assets_filtered_excluding_kind(
        &self,
        query: Option<&str>,
        kind: Option<&str>,
        exclude_kind: Option<&str>,
        limit: usize,
        scope: &ScopeFilter,
        include_inactive: bool,
    ) -> Result<Vec<AssetRecord>> {
        let conn = self.open_read_conn()?;
        let mut sql = String::from(
            "SELECT id, scope_id, uri, title, description, kind, storage_mode, source_url,
                    mount_name, remote_prefix, local_blob_sha256, mime_type, byte_size, object_count,
                    etag, schema_json, descriptor_json, current_version, tags_json, derived_from_json,
                    provenance_json, verification_status, revision, created_at, updated_at
             FROM assets WHERE deleted = 0",
        );
        if !include_inactive {
            sql.push_str(" AND verification_status NOT IN ('disabled', 'deprecated')");
        }
        let mut dyn_params: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(k) = kind {
            sql.push_str(" AND kind = ?");
            dyn_params.push(k.to_string().into());
        } else if let Some(ek) = exclude_kind {
            sql.push_str(" AND kind != ?");
            dyn_params.push(ek.to_string().into());
        }
        if let Some(q) = query.filter(|s| !s.trim().is_empty()) {
            let pat = format!("%{}%", q.to_lowercase());
            sql.push_str(" AND (lower(uri) LIKE ? OR lower(title) LIKE ? OR lower(description) LIKE ? OR lower(tags_json) LIKE ? OR lower(descriptor_json) LIKE ? OR lower(schema_json) LIKE ?)");
            for _ in 0..6 {
                dyn_params.push(pat.clone().into());
            }
        }
        push_scope_sql(&mut sql, &mut dyn_params, "scope_id", scope);
        sql.push_str(" ORDER BY updated_at DESC LIMIT ?");
        dyn_params.push((limit.clamp(1, 500) as i64).into());

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(dyn_params), map_asset_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    /// List every non-deleted asset matching `kind` & `scope` with no row cap (used by lossless exports).
    pub fn list_all_assets_of_kind_in_scope(
        &self,
        kind: &str,
        scope: &ScopeFilter,
        include_inactive: bool,
    ) -> Result<Vec<AssetRecord>> {
        let conn = self.open_read_conn()?;
        let mut sql = String::from(
            "SELECT id, scope_id, uri, title, description, kind, storage_mode, source_url,
                    mount_name, remote_prefix, local_blob_sha256, mime_type, byte_size, object_count,
                    etag, schema_json, descriptor_json, current_version, tags_json, derived_from_json,
                    provenance_json, verification_status, revision, created_at, updated_at
             FROM assets WHERE deleted = 0 AND kind = ?",
        );
        if !include_inactive {
            sql.push_str(" AND verification_status NOT IN ('disabled', 'deprecated')");
        }
        let mut dyn_params: Vec<rusqlite::types::Value> = vec![kind.to_string().into()];
        push_scope_sql(&mut sql, &mut dyn_params, "scope_id", scope);
        sql.push_str(" ORDER BY updated_at DESC, id ASC");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(dyn_params), map_asset_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    /// List every non-deleted asset across all scopes (including `disabled` and `deprecated`)
    /// without the 500-row UI cap. Used by key-rotation (`--rekey`) preflight, upload, and
    /// post-commit coverage verification so inactive datasets are never stranded on old keys (`P1-03`).
    pub fn list_all_non_deleted_assets(&self) -> Result<Vec<AssetRecord>> {
        let conn = self.open_read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, scope_id, uri, title, description, kind, storage_mode, source_url,
                    mount_name, remote_prefix, local_blob_sha256, mime_type, byte_size, object_count,
                    etag, schema_json, descriptor_json, current_version, tags_json, derived_from_json,
                    provenance_json, verification_status, revision, created_at, updated_at
             FROM assets
             WHERE deleted = 0
             ORDER BY updated_at DESC",
        )?;
        let rows = stmt.query_map([], map_asset_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    /// Stream non-deleted assets within `scope` (including inactive records) and collect up to
    /// `max_matches` records whose effective virtual path equals `from_folder` or sits under
    /// `from_folder/`. Sets `truncated = true` and stops immediately if a `(max_matches + 1)`-th
    /// match is encountered, keeping bulk folder renames strictly scoped and bounded.
    pub fn list_assets_for_folder_rename(
        &self,
        scope: &ScopeFilter,
        from_folder: &str,
        max_matches: usize,
    ) -> Result<FolderRenameScan> {
        let conn = self.open_read_conn()?;
        scan_assets_for_folder_rename_in_conn(&conn, scope, from_folder, max_matches)
    }

    /// Narrow SQL-filtered asset catalog scan for search (`NEW-P2-04`): pushes scope and optional
    /// timestamp window predicates directly into SQLite before ordering and optional truncation.
    pub fn list_asset_search_candidates(
        &self,
        scope: &ScopeFilter,
        from_ts: Option<&str>,
        to_ts: Option<&str>,
        limit: Option<usize>,
    ) -> Result<Vec<AssetSearchCandidate>> {
        let conn = self.open_read_conn()?;
        let mut sql = String::from(
            "SELECT uri, title, description, kind, tags_json, schema_json, descriptor_json, updated_at
             FROM assets
             WHERE deleted = 0 AND verification_status NOT IN ('disabled', 'deprecated')",
        );
        let mut dyn_params: Vec<rusqlite::types::Value> = Vec::new();
        push_scope_sql(&mut sql, &mut dyn_params, "scope_id", scope);
        let from_norm = from_ts.map(str::trim).filter(|s| !s.is_empty());
        let to_norm = to_ts.map(str::trim).filter(|s| !s.is_empty());
        super::search_queries::append_timestamp_window_clauses(
            &mut sql,
            &mut dyn_params,
            "updated_at",
            from_norm,
            to_norm,
        );
        sql.push_str(" ORDER BY updated_at DESC, uri ASC");
        if let Some(lim) = limit {
            sql.push_str(" LIMIT ?");
            dyn_params.push((lim as i64).into());
        }
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(
            rusqlite::params_from_iter(dyn_params),
            map_asset_search_candidate_row,
        )?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    /// List every active non-deleted asset across all scopes without the 500-row UI cap.
    /// Used by background Data Plane sync sweeps and prefix/source deduplication.
    pub fn list_all_active_assets(&self) -> Result<Vec<AssetRecord>> {
        let conn = self.open_read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, scope_id, uri, title, description, kind, storage_mode, source_url,
                    mount_name, remote_prefix, local_blob_sha256, mime_type, byte_size, object_count,
                    etag, schema_json, descriptor_json, current_version, tags_json, derived_from_json,
                    provenance_json, verification_status, revision, created_at, updated_at
             FROM assets
             WHERE deleted = 0 AND verification_status NOT IN ('disabled', 'deprecated')
             ORDER BY updated_at DESC",
        )?;
        let rows = stmt.query_map([], map_asset_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    /// List active non-deleted assets matching an exact URI or URI prefix directly in SQL
    /// (filtering before ordering with no 500-row truncation prior to prefix match).
    pub fn list_assets_by_uri_prefix(
        &self,
        exact: &str,
        prefix: &str,
        scope: &ScopeFilter,
    ) -> Result<Vec<AssetRecord>> {
        let conn = self.open_read_conn()?;
        let escaped_prefix = prefix
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let like_pat = format!("{}%", escaped_prefix);
        let mut sql = String::from(
            "SELECT id, scope_id, uri, title, description, kind, storage_mode, source_url,
                    mount_name, remote_prefix, local_blob_sha256, mime_type, byte_size, object_count,
                    etag, schema_json, descriptor_json, current_version, tags_json, derived_from_json,
                    provenance_json, verification_status, revision, created_at, updated_at
             FROM assets
             WHERE deleted = 0 AND verification_status NOT IN ('disabled', 'deprecated')
               AND (uri = ? OR uri LIKE ? ESCAPE '\\')",
        );
        let mut dyn_params: Vec<rusqlite::types::Value> =
            vec![exact.to_string().into(), like_pat.into()];
        push_scope_sql(&mut sql, &mut dyn_params, "scope_id", scope);
        sql.push_str(" ORDER BY updated_at DESC");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(dyn_params), map_asset_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    /// Check if an active asset already indexes the exact path/URL or an enclosing directory prefix.
    pub fn find_asset_by_source_or_prefix(&self, path_or_url: &str) -> Result<Option<AssetRecord>> {
        let needle = path_or_url.trim().trim_end_matches('/');
        if needle.is_empty() {
            return Ok(None);
        }
        let assets = self.list_all_active_assets()?;
        for a in assets {
            let src = a.source_url.trim().trim_end_matches('/');
            let pref = a.remote_prefix.trim().trim_end_matches('/');
            let norm_needle = needle.strip_prefix("file://").unwrap_or(needle);
            let norm_src = src.strip_prefix("file://").unwrap_or(src);
            if (!src.is_empty() && (src == needle || norm_src == norm_needle))
                || (!pref.is_empty() && (pref == norm_needle || pref == needle))
            {
                return Ok(Some(a));
            }
            if !src.is_empty() && (needle.starts_with(&format!("{}/", src)) || norm_needle.starts_with(&format!("{}/", norm_src))) {
                return Ok(Some(a));
            }
            if !pref.is_empty() && norm_needle.starts_with(&format!("{}/", pref)) {
                return Ok(Some(a));
            }
        }
        Ok(None)
    }

    /// Record or update a passively discovered unindexed data-file candidate (local ephemeral).
    /// Preserves `dismissed`/`indexed` status so previously dismissed files are not resurfaced.
    pub fn record_asset_candidate(&self, cand: &AssetCandidateInput<'_>) -> Result<bool> {
        let now = now_utc_rfc3339();
        self.with_writer((cand, now), |_, ws, (cand, now)| {
            let status: String = ws.conn.query_row(
                "INSERT INTO asset_candidates(path, kind_hint, ext, byte_size, first_seen_at, last_seen_at, seen_count, session_id, cwd, suggested_virtual_path, status)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5, 1, ?6, ?7, ?8, 'pending')
                 ON CONFLICT(path) DO UPDATE SET
                    kind_hint = excluded.kind_hint,
                    ext = excluded.ext,
                    byte_size = excluded.byte_size,
                    last_seen_at = excluded.last_seen_at,
                    seen_count = asset_candidates.seen_count + 1,
                    session_id = CASE WHEN excluded.session_id != '' THEN excluded.session_id ELSE asset_candidates.session_id END,
                    cwd = CASE WHEN excluded.cwd != '' THEN excluded.cwd ELSE asset_candidates.cwd END,
                    suggested_virtual_path = CASE WHEN excluded.suggested_virtual_path != '' THEN excluded.suggested_virtual_path ELSE asset_candidates.suggested_virtual_path END
                 RETURNING status",
                params![
                    cand.path,
                    cand.kind_hint,
                    cand.ext,
                    cand.byte_size,
                    now,
                    cand.session_id,
                    cand.cwd,
                    cand.suggested_virtual_path
                ],
                map_string_col0,
            )?;
            Ok(status == "pending")
        })
    }

    pub fn get_asset_candidate(&self, path: &str) -> Result<Option<AssetCandidateRecord>> {
        let conn = self.open_read_conn()?;
        conn.query_row(
            "SELECT path, kind_hint, ext, byte_size, first_seen_at, last_seen_at,
                    seen_count, session_id, cwd, suggested_virtual_path, status
             FROM asset_candidates WHERE path = ?1",
            [path],
            map_asset_candidate_row,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn list_asset_candidates(
        &self,
        status: Option<&str>,
        limit: usize,
    ) -> Result<Vec<AssetCandidateRecord>> {
        let conn = self.open_read_conn()?;
        let cap = limit.clamp(1, 200) as i64;
        if let Some(st) = status.filter(|s| !s.is_empty() && *s != "all") {
            let mut stmt = conn.prepare(
                "SELECT path, kind_hint, ext, byte_size, first_seen_at, last_seen_at,
                        seen_count, session_id, cwd, suggested_virtual_path, status
                 FROM asset_candidates WHERE status = ?1
                 ORDER BY last_seen_at DESC, path ASC LIMIT ?2")?;
            let rows = stmt.query_map(params![st, cap], map_asset_candidate_row)?;
            return rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into);
        }
        let mut stmt = conn.prepare(
            "SELECT path, kind_hint, ext, byte_size, first_seen_at, last_seen_at,
                    seen_count, session_id, cwd, suggested_virtual_path, status
             FROM asset_candidates
             ORDER BY last_seen_at DESC, path ASC LIMIT ?1")?;
        let rows = stmt.query_map([cap], map_asset_candidate_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    pub fn list_unnudged_asset_candidates(
        &self,
        session_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<AssetCandidateRecord>> {
        let conn = self.open_read_conn()?;
        let cap = limit.clamp(1, 50) as i64;
        if let Some(sid) = session_id.filter(|s| !s.trim().is_empty()) {
            let mut stmt = conn.prepare(
                "SELECT path, kind_hint, ext, byte_size, first_seen_at, last_seen_at,
                        seen_count, session_id, cwd, suggested_virtual_path, status
                 FROM asset_candidates
                 WHERE status = 'pending' AND nudged_at = '' AND session_id = ?1
                 ORDER BY last_seen_at DESC, path ASC LIMIT ?2")?;
            let rows = stmt.query_map(params![sid, cap], map_asset_candidate_row)?;
            return rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into);
        }
        let mut stmt = conn.prepare(
            "SELECT path, kind_hint, ext, byte_size, first_seen_at, last_seen_at,
                    seen_count, session_id, cwd, suggested_virtual_path, status
             FROM asset_candidates
             WHERE status = 'pending' AND nudged_at = ''
             ORDER BY last_seen_at DESC, path ASC LIMIT ?1")?;
        let rows = stmt.query_map([cap], map_asset_candidate_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    pub fn mark_asset_candidates_nudged(&self, paths: &[String]) -> Result<usize> {
        if paths.is_empty() {
            return Ok(0);
        }
        let now = now_utc_rfc3339();
        self.with_writer((paths, now), |_, ws, (paths, now)| {
            let mut updated = 0usize;
            for p in paths {
                updated += ws.conn.execute(
                    "UPDATE asset_candidates SET nudged_at = ?2 WHERE path = ?1 AND nudged_at = ''",
                    params![p, now])?;
            }
            Ok(updated)
        })
    }

    pub fn set_asset_candidate_status(&self, path: &str, status: &str) -> Result<bool> {
        self.with_writer((path, status), |_, ws, (path, status)| {
            let n = ws.conn.execute(
                "UPDATE asset_candidates SET status = ?2 WHERE path = ?1",
                params![path, status])?;
            Ok(n > 0)
        })
    }

    /// Mark any pending candidate matching `source_path` (exact or child path) as `'indexed'`.
    pub fn mark_candidates_indexed_for_source(&self, source_path: &str) -> Result<usize> {
        let norm = source_path
            .trim()
            .strip_prefix("file://")
            .unwrap_or(source_path.trim())
            .trim_end_matches('/');
        if norm.is_empty() {
            return Ok(0);
        }
        let prefix_pat = format!("{}/%", norm);
        self.with_writer((norm, prefix_pat), |_, ws, (norm, prefix_pat)| {
            let n = ws.conn.execute(
                "UPDATE asset_candidates SET status = 'indexed'
                 WHERE status = 'pending' AND (path = ?1 OR path LIKE ?2)",
                params![norm, prefix_pat])?;
            Ok(n)
        })
    }

    pub fn list_recipes(&self, limit: usize) -> Result<Vec<RecipeRecord>> {
        self.list_recipes_scoped(&ScopeFilter::All, limit)
    }

    pub fn list_recipes_scoped(
        &self,
        scope: &ScopeFilter,
        limit: usize,
    ) -> Result<Vec<RecipeRecord>> {
        let conn = self.open_read_conn()?;
        let mut where_sql = String::from(
            "WHERE deleted = 0 AND tier != 'view_v1' AND uri NOT LIKE 'view://%'",
        );
        let mut params_v: Vec<rusqlite::types::Value> = Vec::new();
        push_scope_sql(&mut where_sql, &mut params_v, "scope_id", scope);
        let limit_idx = params_v.len() + 1;
        params_v.push(rusqlite::types::Value::Integer(limit.clamp(1, 500) as i64));
        let sql = format!(
            "SELECT id, scope_id, uri, title, description, tier, version, body, input_assets_json,
                    output_asset, assertions_json, last_run_at, last_run_status, provenance_json,
                    verification_status, revision, updated_at
             FROM recipes {} ORDER BY updated_at DESC LIMIT ?{}",
            where_sql, limit_idx
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params_v), map_recipe_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    pub fn get_recipe_by_id_or_uri(&self, id_or_uri: &str) -> Result<Option<RecipeRecord>> {
        let conn = self.open_read_conn()?;
        get_recipe_in_conn(&conn, id_or_uri)
    }

    pub fn list_views(&self, scope: &ScopeFilter, include_inactive: bool) -> Result<Vec<RecipeRecord>> {
        let conn = self.open_read_conn()?;
        let mut where_sql = if include_inactive {
            String::from("WHERE deleted = 0 AND tier = 'view_v1'")
        } else {
            format!("WHERE {}", ACTIVE_VIEWS_WHERE_SQL)
        };
        let mut params_v: Vec<rusqlite::types::Value> = Vec::new();
        push_scope_sql(&mut where_sql, &mut params_v, "scope_id", scope);
        let sql = format!(
            "SELECT id, scope_id, uri, title, description, tier, version, body, input_assets_json,
                    output_asset, assertions_json, last_run_at, last_run_status, provenance_json,
                    verification_status, revision, updated_at
             FROM recipes {} ORDER BY updated_at DESC, uri ASC",
            where_sql
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params_v), map_recipe_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    pub fn update_recipe_run_status_local(
        &self,
        id: &str,
        expected_revision: &str,
        last_run_at: &str,
        last_run_status: &str,
    ) -> Result<bool> {
        self.with_writer(
            (id, expected_revision, last_run_at, last_run_status),
            |_, ws, (id, expected_revision, last_run_at, last_run_status)| {
                let updated = ws.conn.execute(
                    "UPDATE recipes SET last_run_at = ?2, last_run_status = ?3 WHERE id = ?1 AND revision = ?4",
                    params![id, last_run_at, last_run_status, expected_revision],
                )?;
                Ok(updated > 0)
            },
        )
    }
}
