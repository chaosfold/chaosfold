use super::row_mappers::*;
use super::*;
use super::sessions::{collect_target_session_ids, collect_target_session_ids_with_correlated};

impl Store {
    /// Return true when any active session matched by `session_id` or `cwd` sits in a `project:*`
    /// scope and has unpersisted repo file edits (excluding `cmd:` / `tool:` markers).
    pub fn has_active_project_file_touches(
        &self,
        session_id: Option<&str>,
        cwd: Option<&str>,
    ) -> Result<bool> {
        let conn = self.open_read_conn()?;
        let sids = collect_target_session_ids(&conn, session_id, cwd)?;
        for sid in sids {
            let row_res = conn.query_row(
                "SELECT scope_id, touched_files_json FROM sessions WHERE session_id = ?1 AND status = 'active'",
                [&sid],
                map_string_pair_row,
            );
            if let Some((scope_id, touched_raw)) = row_res.optional()? {
                if scope_id != DEFAULT_SCOPE_ID {
                    let files: Vec<String> = serde_json::from_str(&touched_raw).unwrap_or_default();
                    if files.iter().any(|f| is_repo_file_touch(f)) {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }

    pub fn record_session_exploration(&self, session_id: &str) -> Result<i64> {
        let now = now_utc_rfc3339();
        self.with_writer((session_id, now), |_, ws, (session_id, now)| {
            ws.conn
                .query_row(
                    "INSERT INTO sessions(session_id, exploration_count, started_at, last_seen_at, status)
                     VALUES (?1, 1, ?2, ?2, 'active')
                     ON CONFLICT(session_id) DO UPDATE SET
                        exploration_count = sessions.exploration_count + 1,
                        last_seen_at = excluded.last_seen_at
                     RETURNING exploration_count",
                    params![session_id, now],
                    map_i64_col0,
                )
                .map_err(Into::into)
        })
    }

    pub fn advance_session_chat_density(
        &self,
        session_id: &str,
        added_chars: i64,
        new_byte_off: i64,
    ) -> Result<(i64, i64, i64, i64)> {
        let now = now_utc_rfc3339();
        self.with_writer(
            (session_id, added_chars, new_byte_off, now),
            |_, ws, (session_id, added_chars, new_byte_off, now)| {
                ws.conn
                    .query_row(
                        "INSERT INTO sessions(
                            session_id, chat_turns_since_persist, chat_chars_since_persist,
                            chat_total_turns, chat_transcript_byte_off, started_at, last_seen_at, status
                         ) VALUES (?1, 1, ?2, 1, ?3, ?4, ?4, 'active')
                         ON CONFLICT(session_id) DO UPDATE SET
                            chat_turns_since_persist = sessions.chat_turns_since_persist + 1,
                            chat_chars_since_persist = sessions.chat_chars_since_persist + excluded.chat_chars_since_persist,
                            chat_total_turns = sessions.chat_total_turns + 1,
                            chat_transcript_byte_off = excluded.chat_transcript_byte_off,
                            last_seen_at = excluded.last_seen_at
                         RETURNING chat_turns_since_persist, chat_chars_since_persist, chat_total_turns, chat_nudge_cooldown_until",
                        params![session_id, added_chars.max(0), new_byte_off.max(0), now],
                        map_chat_density_row,
                    )
                    .map_err(Into::into)
            },
        )
    }

    pub fn set_session_chat_cooldown(&self, session_id: &str, cooldown_until: i64) -> Result<()> {
        let now = now_utc_rfc3339();
        self.with_writer((session_id, cooldown_until, now), |_, ws, (session_id, cooldown_until, now)| {
            ws.conn.execute(
                "UPDATE sessions
                 SET chat_turns_since_persist = 0,
                     chat_chars_since_persist = 0,
                     chat_nudge_cooldown_until = ?2,
                     last_seen_at = ?3
                 WHERE session_id = ?1",
                params![session_id, cooldown_until, now])?;
            Ok(())
        })
    }

    /// Record a symbolic external-data-access hint (e.g. "AWS S3 / R2 (env/SDK)") for a session
    /// so the next hook nudge can remind the agent once to catalog external sources zero-copy.
    /// Returns `true` if the hint was newly added (deduplicated per session).
    pub fn record_session_external_hint(&self, session_id: &str, hint: &str) -> Result<bool> {
        let clean = hint.trim();
        if clean.is_empty() {
            return Ok(false);
        }
        let now = now_utc_rfc3339();
        self.with_writer((session_id, clean, now), |_, ws, (session_id, clean, now)| {
            let existing: Option<String> = ws
                .conn
                .query_row(
                    "SELECT pending_external_hints_json FROM sessions WHERE session_id = ?1",
                    [session_id],
                    map_string_col0,
                )
                .optional()?;
            let mut hints: Vec<String> = existing
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
            if hints.iter().any(|h| h == clean) {
                return Ok(false);
            }
            hints.push(clean.to_string());
            let json_str = serde_json::to_string(&hints)?;
            ws.conn.execute(
                "INSERT INTO sessions(session_id, pending_external_hints_json, started_at, last_seen_at, status)
                 VALUES (?1, ?2, ?3, ?3, 'active')
                 ON CONFLICT(session_id) DO UPDATE SET
                    pending_external_hints_json = excluded.pending_external_hints_json,
                    last_seen_at = excluded.last_seen_at",
                params![session_id, json_str, now])?;
            Ok(true)
        })
    }

    /// Atomically drain pending external-data-access hints for a session once delivered.
    pub fn take_session_external_hints(&self, session_id: &str) -> Result<Vec<String>> {
        self.with_writer(session_id, |_, ws, session_id| {
            let existing: Option<String> = ws
                .conn
                .query_row(
                    "SELECT pending_external_hints_json FROM sessions WHERE session_id = ?1",
                    [session_id],
                    map_string_col0,
                )
                .optional()?;
            let hints: Vec<String> = existing
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
            if !hints.is_empty() {
                ws.conn.execute(
                    "UPDATE sessions SET pending_external_hints_json = '[]' WHERE session_id = ?1",
                    [session_id])?;
            }
            Ok(hints)
        })
    }

    /// Record structured datasets written in this session with 0 linked Dynamic Views so `chaosfold ws status`
    /// and a one-shot Stop hook can suggest scaffolding a View even when called from scripts.
    pub fn record_session_unlinked_datasets(
        &self,
        session_id: Option<&str>,
        cwd: Option<&str>,
        uris: &[String],
    ) -> Result<usize> {
        if uris.is_empty() {
            return Ok(0);
        }
        let now = now_utc_rfc3339();
        self.with_writer((session_id, cwd, uris, now), |_, ws, (session_id, cwd, uris, now)| {
            let sids = collect_target_session_ids_with_correlated(&ws.conn, session_id, cwd)?;
            let mut updated = 0usize;
            for sid in &sids {
                let existing: Option<String> = ws
                    .conn
                    .query_row(
                        "SELECT pending_unlinked_datasets_json FROM sessions WHERE session_id = ?1",
                        [sid],
                        map_string_col0,
                    )
                    .optional()?;
                let mut list: Vec<String> = existing
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .unwrap_or_default();
                let mut changed = false;
                for u in uris {
                    let clean = u.trim();
                    if !clean.is_empty() && !list.iter().any(|x| x == clean) {
                        list.push(clean.to_string());
                        changed = true;
                    }
                }
                if changed {
                    let json_str = serde_json::to_string(&list)?;
                    ws.conn.execute(
                        "INSERT INTO sessions(session_id, pending_unlinked_datasets_json, started_at, last_seen_at, status)
                         VALUES (?1, ?2, ?3, ?3, 'active')
                         ON CONFLICT(session_id) DO UPDATE SET
                            pending_unlinked_datasets_json = excluded.pending_unlinked_datasets_json,
                            last_seen_at = excluded.last_seen_at",
                        params![sid, json_str, now])?;
                    updated += 1;
                }
            }
            Ok(updated)
        })
    }

    /// Remove dataset URIs from `pending_unlinked_datasets_json` once a Dynamic View binds them.
    pub fn clear_session_unlinked_datasets(
        &self,
        session_id: Option<&str>,
        cwd: Option<&str>,
        linked_uris: &[String],
    ) -> Result<usize> {
        if linked_uris.is_empty() {
            return Ok(0);
        }
        self.with_writer((session_id, cwd, linked_uris), |_, ws, (session_id, cwd, linked_uris)| {
            let sids = collect_target_session_ids_with_correlated(&ws.conn, session_id, cwd)?;
            let mut updated = 0usize;
            for sid in &sids {
                let existing: Option<String> = ws
                    .conn
                    .query_row(
                        "SELECT pending_unlinked_datasets_json FROM sessions WHERE session_id = ?1",
                        [sid],
                        map_string_col0,
                    )
                    .optional()?;
                let mut list: Vec<String> = existing
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .unwrap_or_default();
                let before = list.len();
                list.retain(|u| !linked_uris.iter().any(|lu| lu == u));
                if list.len() != before {
                    let json_str = serde_json::to_string(&list)?;
                    ws.conn.execute(
                        "UPDATE sessions SET pending_unlinked_datasets_json = ?2 WHERE session_id = ?1",
                        params![sid, json_str])?;
                    updated += 1;
                }
            }
            Ok(updated)
        })
    }

    /// Read pending unlinked dataset URIs tracked for this session / cwd (non-destructive).
    pub fn list_session_unlinked_datasets(
        &self,
        session_id: Option<&str>,
        cwd: Option<&str>,
    ) -> Result<Vec<String>> {
        let conn = self.open_read_conn()?;
        let sids = collect_target_session_ids_with_correlated(&conn, session_id, cwd)?;
        let mut out = Vec::new();
        for sid in &sids {
            let existing: Option<String> = conn
                .query_row(
                    "SELECT pending_unlinked_datasets_json FROM sessions WHERE session_id = ?1",
                    [sid],
                    map_string_col0,
                )
                .optional()?;
            let list: Vec<String> = existing
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
            for u in list {
                if !out.iter().any(|x| x == &u) {
                    out.push(u);
                }
            }
        }
        Ok(out)
    }

    /// Atomically drain pending unlinked dataset URIs for a session on Stop hook (one-shot).
    pub fn take_session_unlinked_datasets(&self, session_id: &str) -> Result<Vec<String>> {
        self.with_writer(session_id, |_, ws, session_id| {
            let existing: Option<String> = ws
                .conn
                .query_row(
                    "SELECT pending_unlinked_datasets_json FROM sessions WHERE session_id = ?1",
                    [session_id],
                    map_string_col0,
                )
                .optional()?;
            let list: Vec<String> = existing
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
            if !list.is_empty() {
                ws.conn.execute(
                    "UPDATE sessions SET pending_unlinked_datasets_json = '[]' WHERE session_id = ?1",
                    [session_id])?;
            }
            Ok(list)
        })
    }
}
