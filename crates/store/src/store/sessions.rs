use super::row_mappers::*;
use super::*;

impl Store {
    // ---- Session & Workspace Hint Operations (Ephemeral Local Only) ----

    pub fn upsert_session(
        &self,
        session_id: &str,
        client_name: &str,
        cwd: &str,
        repo_root: &str,
        scope_id: &str,
    ) -> Result<SessionRecord> {
        let now = now_utc_rfc3339();
        self.with_writer(
            (session_id, client_name, scope_id, cwd, repo_root, now),
            |_, ws, (session_id, client_name, scope_id, cwd, repo_root, now)| {
                let resolved_scope = crate::apply::resolve_scope_in_tx(&ws.conn, scope_id)?;
                ws.conn
                    .query_row(
                        "INSERT INTO sessions(session_id, client_name, scope_id, cwd, repo_root, started_at, last_seen_at, status)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, 'active')
                         ON CONFLICT(session_id) DO UPDATE SET
                            client_name = CASE WHEN excluded.client_name != '' THEN excluded.client_name ELSE sessions.client_name END,
                            scope_id = CASE WHEN excluded.scope_id != '' THEN excluded.scope_id ELSE sessions.scope_id END,
                            cwd = CASE
                                WHEN excluded.cwd != '' THEN excluded.cwd
                                WHEN sessions.cwd LIKE '%/.gemini/config/plugins/%'
                                  OR sessions.cwd LIKE '%/.claude/plugins/%'
                                  OR sessions.cwd LIKE '%/.codex/plugins/%'
                                  OR sessions.cwd LIKE '%/.cursor/plugins/%' THEN ''
                                ELSE sessions.cwd
                            END,
                            repo_root = CASE
                                WHEN excluded.repo_root != '' THEN excluded.repo_root
                                WHEN sessions.repo_root LIKE '%/.gemini/config/plugins/%'
                                  OR sessions.repo_root LIKE '%/.claude/plugins/%'
                                  OR sessions.repo_root LIKE '%/.codex/plugins/%'
                                  OR sessions.repo_root LIKE '%/.cursor/plugins/%' THEN ''
                                ELSE sessions.repo_root
                            END,
                            last_seen_at = excluded.last_seen_at,
                            status = 'active'
                         RETURNING session_id, client_name, scope_id, cwd, repo_root, bound_workstream_id, transcript_path,
                                   touched_files_json, exploration_count, chat_turns_since_persist, chat_chars_since_persist,
                                   chat_total_turns, chat_nudge_cooldown_until, chat_transcript_byte_off,
                                   unbound_nudge_sent, last_reminded_touch_count, recalled_conceptual_keys_json,
                                   last_persisted_at, started_at, last_seen_at, status",
                        params![session_id, client_name, resolved_scope, cwd, repo_root, now],
                        map_session_row,
                    )
                    .map_err(Into::into)
            },
        )
    }

    pub fn set_session_transcript_path(
        &self,
        session_id: &str,
        transcript_path: &str,
        seed_eof: bool,
    ) -> Result<()> {
        let trimmed = transcript_path.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        let now = now_utc_rfc3339();
        let initial_len = if seed_eof {
            fs::metadata(trimmed).map(|m| m.len() as i64).unwrap_or(0)
        } else {
            0
        };
        self.with_writer((session_id, trimmed, initial_len, now), |_, ws, (session_id, trimmed, initial_len, now)| {
            ws.conn.execute(
                "INSERT INTO sessions(session_id, transcript_path, chat_transcript_byte_off, started_at, last_seen_at, status)
                 VALUES (?1, ?2, ?3, ?4, ?4, 'active')
                 ON CONFLICT(session_id) DO UPDATE SET
                    transcript_path = excluded.transcript_path,
                    chat_transcript_byte_off = CASE
                        WHEN sessions.transcript_path = '' THEN excluded.chat_transcript_byte_off
                        ELSE sessions.chat_transcript_byte_off
                    END,
                    last_seen_at = excluded.last_seen_at",
                params![session_id, trimmed, initial_len, now])?;
            Ok(())
        })
    }

    pub fn end_session(&self, session_id: &str) -> Result<()> {
        let now = now_utc_rfc3339();
        self.with_writer((session_id, now), |_, ws, (session_id, now)| {
            ws.conn.execute(
                "UPDATE sessions SET status = 'ended', last_seen_at = ?2 WHERE session_id = ?1",
                params![session_id, now])?;
            Ok(())
        })
    }

    pub fn bind_session_workstream(
        &self,
        session_id: &str,
        workstream_id: &str,
        cwd_or_repo: Option<&str>,
    ) -> Result<()> {
        let now = now_utc_rfc3339();
        self.with_writer(
            (session_id, workstream_id, cwd_or_repo, now),
            |_, ws, (session_id, workstream_id, cwd_or_repo, now)| {
                let canon_ws = crate::apply::resolve_workstream_canonical_id(&ws.conn, workstream_id)?;
                let ws_scope_raw: String = ws
                    .conn
                    .query_row(
                        "SELECT scope_id FROM workstreams WHERE id = ?1",
                        [&canon_ws],
                        map_string_col0,
                    )
                    .optional()?
                    .unwrap_or_default();
                let ws_scope = crate::apply::resolve_scope_in_tx(&ws.conn, &ws_scope_raw)?;
                ws.conn.execute(
                    "INSERT INTO sessions(session_id, client_name, scope_id, cwd, repo_root, bound_workstream_id, started_at, last_seen_at, status)
                     VALUES (?1, 'unknown', ?5, COALESCE(?3, ''), COALESCE(?3, ''), ?2, ?4, ?4, 'active')
                     ON CONFLICT(session_id) DO UPDATE SET
                        bound_workstream_id = excluded.bound_workstream_id,
                        scope_id = CASE
                            WHEN sessions.scope_id = 'personal' AND excluded.scope_id != 'personal' THEN excluded.scope_id
                            ELSE sessions.scope_id
                        END,
                        last_seen_at = excluded.last_seen_at,
                        status = 'active'",
                    params![session_id, &canon_ws, cwd_or_repo, now, ws_scope])?;
                if let Some(dir) = cwd_or_repo.filter(|s| !s.trim().is_empty()) {
                    ws.conn.execute(
                        "INSERT INTO cwd_workstream_hints(repo_or_cwd, last_workstream_id, updated_at)
                         VALUES (?1, ?2, ?3)
                         ON CONFLICT(repo_or_cwd) DO UPDATE SET
                            last_workstream_id = excluded.last_workstream_id,
                            updated_at = excluded.updated_at",
                        params![dir, &canon_ws, now])?;
                }
                for (hook_sid, hook_cwd) in find_correlated_hook_sessions(&ws.conn, session_id, false)? {
                    ws.conn.execute(
                        "UPDATE sessions SET bound_workstream_id = ?2, last_seen_at = ?3 WHERE session_id = ?1",
                        params![hook_sid, &canon_ws, now])?;
                    if !hook_cwd.trim().is_empty() {
                        ws.conn.execute(
                            "INSERT INTO cwd_workstream_hints(repo_or_cwd, last_workstream_id, updated_at)
                             VALUES (?1, ?2, ?3)
                             ON CONFLICT(repo_or_cwd) DO UPDATE SET
                                last_workstream_id = excluded.last_workstream_id,
                                updated_at = excluded.updated_at",
                            params![hook_cwd, &canon_ws, now])?;
                    }
                }
                Ok(())
            },
        )
    }

    pub fn unbind_sessions_from_workstream(&self, workstream_id: &str) -> Result<usize> {
        let now = now_utc_rfc3339();
        self.with_writer((workstream_id, now), |_, ws, (workstream_id, now)| {
            let canon_ws = crate::apply::resolve_workstream_canonical_id(&ws.conn, workstream_id)?;
            let n = ws.conn.execute(
                "UPDATE sessions SET bound_workstream_id = NULL, last_seen_at = ?2 WHERE bound_workstream_id = ?1 OR bound_workstream_id = ?3",
                params![&canon_ws, now, workstream_id])?;
            ws.conn.execute(
                "DELETE FROM cwd_workstream_hints WHERE last_workstream_id = ?1 OR last_workstream_id = ?2",
                params![&canon_ws, workstream_id])?;
            Ok(n)
        })
    }

    pub fn record_session_touch(&self, session_id: &str, touched_item: &str) -> Result<()> {
        let now = now_utc_rfc3339();
        self.with_writer((session_id, touched_item, now), |_, ws, (session_id, touched_item, now)| {
            let existing_res = ws.conn.query_row(
                "SELECT touched_files_json FROM sessions WHERE session_id = ?1",
                [session_id],
                map_string_col0,
            );
            let existing: Option<String> = existing_res.optional()?;
            let mut files: Vec<String> = existing
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
            if !touched_item.is_empty() && !files.contains(&touched_item.to_string()) {
                files.push(touched_item.to_string());
                if files.len() > 100 {
                    files.drain(0..(files.len() - 100));
                }
            }
            let files_json = serde_json::to_string(&files)?;
            ws.conn.execute(
                "INSERT INTO sessions(session_id, touched_files_json, started_at, last_seen_at, status)
                 VALUES (?1, ?2, ?3, ?3, 'active')
                 ON CONFLICT(session_id) DO UPDATE SET
                    touched_files_json = excluded.touched_files_json,
                    last_seen_at = excluded.last_seen_at",
                params![session_id, files_json, now])?;
            Ok(())
        })
    }

    pub fn clear_session_touches(&self, session_id: &str) -> Result<()> {
        let now = now_utc_rfc3339();
        self.with_writer((session_id, now), |_, ws, (session_id, now)| {
            ws.conn.execute(
                "UPDATE sessions
                 SET touched_files_json = '[]',
                     exploration_count = 0,
                     last_reminded_touch_count = 0,
                     last_seen_at = ?2
                 WHERE session_id = ?1",
                params![session_id, now])?;
            Ok(())
        })
    }

    pub fn mark_session_unbound_nudge_sent(&self, session_id: &str) -> Result<()> {
        let now = now_utc_rfc3339();
        self.with_writer((session_id, now), |_, ws, (session_id, now)| {
            ws.conn.execute(
                "UPDATE sessions SET unbound_nudge_sent = 1, last_seen_at = ?2 WHERE session_id = ?1",
                params![session_id, now])?;
            Ok(())
        })
    }

    pub fn set_session_last_reminded_touch_count(&self, session_id: &str, count: i64) -> Result<()> {
        let now = now_utc_rfc3339();
        self.with_writer((session_id, count, now), |_, ws, (session_id, count, now)| {
            ws.conn.execute(
                "UPDATE sessions SET last_reminded_touch_count = ?2, last_seen_at = ?3 WHERE session_id = ?1",
                params![session_id, count, now])?;
            Ok(())
        })
    }

    /// Record up to 3 most-recently recalled conceptual memory keys on the active session
    /// (matched by explicit `session_id` or `cwd`/no-project fallback) for Recall->Extend Stop nudges.
    pub fn record_session_recalled_conceptual(
        &self,
        session_id: Option<&str>,
        cwd: Option<&str>,
        keys: &[String],
    ) -> Result<()> {
        if keys.is_empty() {
            return Ok(());
        }
        let now = now_utc_rfc3339();
        self.with_writer((session_id, cwd, keys, now), |_, ws, (session_id, cwd, keys, now)| {
            let sids = collect_target_session_ids(&ws.conn, session_id, cwd)?;
            for sid in sids {
                let existing: Option<String> = ws
                    .conn
                    .query_row(
                        "SELECT recalled_conceptual_keys_json FROM sessions WHERE session_id = ?1",
                        [&sid],
                        map_string_col0,
                    )
                    .optional()?;
                let mut list: Vec<String> = existing
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .unwrap_or_default();
                for clean in keys.iter().map(|k| k.trim()).filter(|k| !k.is_empty()) {
                    list.retain(|x| x != clean);
                    list.push(clean.to_string());
                }
                if list.len() > 5 {
                    let drop_n = list.len() - 5;
                    list.drain(0..drop_n);
                }
                let json_str = serde_json::to_string(&list)?;
                ws.conn.execute(
                    "UPDATE sessions SET recalled_conceptual_keys_json = ?2, last_seen_at = ?3 WHERE session_id = ?1",
                    params![sid, json_str, now])?;
            }
            Ok(())
        })
    }

    pub fn mark_session_persisted(&self, session_id: &str) -> Result<usize> {
        let now = now_utc_rfc3339();
        self.with_writer((session_id, now), |_, ws, (session_id, now)| {
            let mut sids = vec![session_id.to_string()];
            for (hook_sid, _) in find_correlated_hook_sessions(&ws.conn, session_id, true)? {
                sids.push(hook_sid);
            }
            let mut updated = 0usize;
            for sid in &sids {
                let byte_off = current_session_transcript_len(&ws.conn, sid);
                let n = ws.conn.execute(
                    "UPDATE sessions
                     SET last_persisted_at = ?2,
                         touched_files_json = '[]',
                         exploration_count = 0,
                         last_reminded_touch_count = 0,
                         unbound_nudge_sent = 0,
                         chat_turns_since_persist = 0,
                         chat_chars_since_persist = 0,
                         chat_nudge_cooldown_until = 0,
                         chat_transcript_byte_off = CASE WHEN ?3 > 0 THEN ?3 ELSE chat_transcript_byte_off END,
                         last_seen_at = ?2
                     WHERE session_id = ?1",
                    params![sid, now, byte_off])?;
                updated += n;
            }
            Ok(updated)
        })
    }

    /// Clear dirty Stop-hook counters for active sessions whose `cwd` or `repo_root` matches
    /// the CLI command's workspace directory (or recent no-project personal sessions when `cwd`
    /// is empty / non-project like `/` or `$HOME`).
    pub fn mark_cwd_sessions_persisted(&self, cwd: &str) -> Result<()> {
        let dir = cwd.trim();
        let now = now_utc_rfc3339();
        self.with_writer((dir, now), |_, ws, (dir, now)| {
            let matching = find_active_session_ids_for_cwd(&ws.conn, dir)?;
            for sid in &matching {
                let byte_off = current_session_transcript_len(&ws.conn, sid);
                ws.conn.execute(
                    "UPDATE sessions
                     SET last_persisted_at = ?2,
                         touched_files_json = '[]',
                         exploration_count = 0,
                         last_reminded_touch_count = 0,
                         unbound_nudge_sent = 0,
                         chat_turns_since_persist = 0,
                         chat_chars_since_persist = 0,
                         chat_nudge_cooldown_until = 0,
                         chat_transcript_byte_off = CASE WHEN ?3 > 0 THEN ?3 ELSE chat_transcript_byte_off END,
                         last_seen_at = ?2
                     WHERE session_id = ?1",
                    params![sid, now, byte_off])?;
            }
            Ok(())
        })
    }

    /// Explicitly acknowledge a casual/off-topic turn without creating fake workstream entries:
    /// clears mutation, exploration, and chat-density counters and advances cooldown by 5 turns.
    pub fn ack_sessions(&self, session_id: Option<&str>, cwd: Option<&str>) -> Result<usize> {
        let now = now_utc_rfc3339();
        self.with_writer((session_id, cwd, now), |_, ws, (session_id, cwd, now)| {
            let sids = collect_target_session_ids(&ws.conn, session_id, cwd)?;
            let mut updated = 0usize;
            for sid in &sids {
                let byte_off = current_session_transcript_len(&ws.conn, sid);
                let n = ws.conn.execute(
                    "UPDATE sessions
                     SET last_persisted_at = ?2,
                         touched_files_json = '[]',
                         pending_unlinked_datasets_json = '[]',
                         exploration_count = 0,
                         last_reminded_touch_count = 0,
                         unbound_nudge_sent = 0,
                         chat_turns_since_persist = 0,
                         chat_chars_since_persist = 0,
                         chat_nudge_cooldown_until = chat_total_turns + 5,
                         chat_transcript_byte_off = CASE WHEN ?3 > 0 THEN ?3 ELSE chat_transcript_byte_off END,
                         last_seen_at = ?2
                     WHERE session_id = ?1",
                    params![sid, now, byte_off])?;
                updated += n;
            }
            Ok(updated)
        })
    }

    pub fn find_latest_active_session_for_cwd(&self, cwd: &str) -> Result<Option<SessionRecord>> {
        let dir = cwd.trim();
        if dir.is_empty() {
            return Ok(None);
        }
        let conn = self.open_read_conn()?;
        conn.query_row(
            "SELECT session_id, client_name, scope_id, cwd, repo_root, bound_workstream_id, transcript_path,
                    touched_files_json, exploration_count, chat_turns_since_persist, chat_chars_since_persist,
                    chat_total_turns, chat_nudge_cooldown_until, chat_transcript_byte_off,
                    unbound_nudge_sent, last_reminded_touch_count, recalled_conceptual_keys_json,
                    last_persisted_at, started_at, last_seen_at, status
             FROM sessions
             WHERE status = 'active'
               AND session_id != 'default'
               AND session_id NOT LIKE 'default:%'
               AND (cwd = ?1 OR repo_root = ?1 OR (repo_root != '' AND ?1 LIKE repo_root || '/%'))
             ORDER BY last_seen_at DESC
             LIMIT 1",
            [dir],
            map_session_row,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn get_session(&self, session_id: &str) -> Result<Option<SessionRecord>> {
        let conn = self.open_read_conn()?;
        conn.query_row(
            "SELECT session_id, client_name, scope_id, cwd, repo_root, bound_workstream_id, transcript_path,
                    touched_files_json, exploration_count, chat_turns_since_persist, chat_chars_since_persist,
                    chat_total_turns, chat_nudge_cooldown_until, chat_transcript_byte_off,
                    unbound_nudge_sent, last_reminded_touch_count, recalled_conceptual_keys_json,
                    last_persisted_at, started_at, last_seen_at, status
             FROM sessions WHERE session_id = ?1",
            [session_id],
            map_session_row,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn list_active_sessions(&self) -> Result<Vec<SessionRecord>> {
        let conn = self.open_read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT session_id, client_name, scope_id, cwd, repo_root, bound_workstream_id, transcript_path,
                    touched_files_json, exploration_count, chat_turns_since_persist, chat_chars_since_persist,
                    chat_total_turns, chat_nudge_cooldown_until, chat_transcript_byte_off,
                    unbound_nudge_sent, last_reminded_touch_count, recalled_conceptual_keys_json,
                    last_persisted_at, started_at, last_seen_at, status
             FROM sessions WHERE status = 'active' ORDER BY last_seen_at DESC")?;
        let rows = stmt.query_map([], map_session_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }



    pub fn get_cwd_hint_workstream(&self, dir: &str) -> Result<Option<Workstream>> {
        if dir.trim().is_empty() {
            return Ok(None);
        }
        self.with_read_snapshot(|conn| {
            let ws_res = conn.query_row(
                "SELECT last_workstream_id FROM cwd_workstream_hints WHERE repo_or_cwd = ?1",
                [dir],
                map_string_col0,
            );
            let ws_id: Option<String> = ws_res.optional()?;
            if let Some(id) = ws_id {
                let ws = super::workstreams::get_workstream_in_conn(conn, &id)?;
                return Ok(ws.filter(|w| w.status != "done" && w.status != "completed"));
            }
            Ok(None)
        })
    }

}

fn find_correlated_hook_sessions(
    conn: &Connection,
    session_id: &str,
    only_dirty: bool,
) -> Result<Vec<(String, String)>> {
    if !session_id.starts_with("ses_") {
        return Ok(Vec::new());
    }
    let Some((client_name, cwd, repo_root, scope_id)) = conn
        .query_row(
            "SELECT client_name, cwd, repo_root, scope_id FROM sessions WHERE session_id = ?1",
            [session_id],
            map_session_corr_row,
        )
        .optional()?
    else {
        return Ok(Vec::new());
    };
    if client_name.trim().is_empty() || client_name == "unknown" {
        return Ok(Vec::new());
    }
    let dirty_clause = if only_dirty {
        " AND touched_files_json != '[]'"
    } else {
        ""
    };
    let exact_sql = format!(
        "SELECT session_id, cwd FROM sessions
         WHERE session_id != ?1
           AND session_id NOT LIKE 'ses_%'
           AND status = 'active'
           AND client_name = ?2{dirty_clause}
           AND (
               (?3 != '' AND (cwd = ?3 OR repo_root = ?3))
               OR (?4 != '' AND (cwd = ?4 OR repo_root = ?4))
               OR (?5 != '' AND ?5 != 'personal' AND scope_id = ?5)
           )
         ORDER BY last_seen_at DESC"
    );
    let mut stmt = conn.prepare(&exact_sql)?;
    let exact_rows = stmt.query_map(
        params![session_id, client_name, cwd, repo_root, scope_id],
        map_string_pair_row)?;
    let exact: Vec<(String, String)> = exact_rows.collect::<rusqlite::Result<Vec<_>>>()?;
    if !exact.is_empty() {
        return Ok(exact);
    }

    let recent_sql = format!(
        "SELECT session_id, cwd FROM sessions
         WHERE session_id != ?1
           AND session_id NOT LIKE 'ses_%'
           AND status = 'active'
           AND client_name = ?2{dirty_clause}
         ORDER BY last_seen_at DESC
         LIMIT 1"
    );
    let mut recent_stmt = conn.prepare(&recent_sql)?;
    let recent_rows = recent_stmt.query_map(params![session_id, client_name], map_string_pair_row)?;
    let recent: Vec<(String, String)> = recent_rows.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(recent)
}


pub fn is_repo_file_touch(item: &str) -> bool {
    let t = item.trim();
    !t.is_empty() && !t.starts_with("cmd:") && !t.starts_with("tool:")
}


pub(super) fn collect_target_session_ids(
    conn: &Connection,
    session_id: Option<&str>,
    cwd: Option<&str>,
) -> Result<Vec<String>> {
    if let Some(sid) = session_id.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(vec![sid.to_string()]);
    }
    if let Some(dir) = cwd.map(str::trim) {
        return find_active_session_ids_for_cwd(conn, dir);
    }
    Ok(Vec::new())
}

pub(super) fn collect_target_session_ids_with_correlated(
    conn: &Connection,
    session_id: Option<&str>,
    cwd: Option<&str>,
) -> Result<Vec<String>> {
    let mut sids = collect_target_session_ids(conn, session_id, cwd)?;
    if let Some(sid) = session_id.map(str::trim).filter(|s| !s.is_empty()) {
        for (hook_sid, _) in find_correlated_hook_sessions(conn, sid, false)? {
            sids.push(hook_sid);
        }
    }
    Ok(sids)
}

pub(super) fn find_active_session_ids_for_cwd(conn: &Connection, dir: &str) -> Result<Vec<String>> {
    if dir.is_empty() || is_non_project_path(Path::new(dir)) {
        let cutoff = (chrono::Utc::now() - chrono::Duration::minutes(15))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let mut stmt = conn.prepare(
            "SELECT session_id FROM sessions
             WHERE status = 'active'
               AND cwd = ''
               AND scope_id = 'personal'
               AND last_seen_at >= ?1
             ORDER BY last_seen_at DESC")?;
        let rows = stmt.query_map([cutoff], map_string_col0)?;
        return rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into);
    }
    let mut stmt = conn.prepare(
        "SELECT session_id FROM sessions
         WHERE status = 'active'
           AND (cwd = ?1 OR repo_root = ?1 OR (repo_root != '' AND ?1 LIKE repo_root || '/%'))")?;
    let rows = stmt.query_map([dir], map_string_col0)?;
    rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
}

fn current_session_transcript_len(conn: &Connection, session_id: &str) -> i64 {
    let tp: Option<String> = conn
        .query_row(
            "SELECT transcript_path FROM sessions WHERE session_id = ?1",
            [session_id],
            map_string_col0,
        )
        .optional()
        .ok()
        .flatten();
    tp.as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|p| fs::metadata(p).ok())
        .map(|m| m.len() as i64)
        .unwrap_or(0)
}

