use crate::tokenizer::tokenize_to_fts_string;
use anyhow::Result;
use rusqlite::{params, OptionalExtension, Transaction};
use std::collections::HashSet;

fn map_string_pair_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, String)> {
    Ok((r.get(0)?, r.get(1)?))
}

/// Re-tokenize a single memory row + its active aliases/symbols/files into `memories_fts`.
/// When `skip_delete` is true (brand-new insert in this batch or empty snapshot restore),
/// avoids an O(N) linear scan over `UNINDEXED memory_id` in `memories_fts`.
pub fn reindex_memory_fts_mode(
    tx: &Transaction<'_>,
    memory_id: &str,
    skip_delete: bool,
) -> Result<()> {
    if !skip_delete {
        tx.execute("DELETE FROM memories_fts WHERE memory_id = ?1", [memory_id])?;
    }

    let row_res = tx.query_row(
        "SELECT key, title, pattern_key, description, body, deleted FROM memories WHERE id = ?1",
        [memory_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
    );
    let row: Option<(String, String, String, String, String, i64)> = row_res.optional()?;

    let Some((key, title, pattern_key, description, body, deleted)) = row else {
        return Ok(());
    };
    if deleted != 0 {
        return Ok(());
    }

    let mut aliases = Vec::new();
    let mut symbols = Vec::new();
    {
        let mut stmt = tx.prepare(
            "SELECT field, value FROM memory_set_items WHERE memory_id = ?1 AND deleted = 0",
        )?;
        let rows = stmt.query_map([memory_id], map_string_pair_row)?;
        for r in rows {
            let (field, val) = r?;
            match field.as_str() {
                "aliases" | "tags" => aliases.push(val),
                "related_symbols" | "related_files" => symbols.push(val),
                _ => {}
            }
        }
    }

    tx.execute(
        "INSERT INTO memories_fts(memory_id, key_tok, title_tok, pattern_tok, aliases_tok, symbols_tok, desc_tok, body_tok)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            memory_id,
            tokenize_to_fts_string(&key),
            tokenize_to_fts_string(&title),
            tokenize_to_fts_string(&pattern_key),
            tokenize_to_fts_string(&aliases.join(" ")),
            tokenize_to_fts_string(&symbols.join(" ")),
            tokenize_to_fts_string(&description),
            tokenize_to_fts_string(&body),
        ],
    )?;

    Ok(())
}

pub fn reindex_memory_fts(tx: &Transaction<'_>, memory_id: &str) -> Result<()> {
    reindex_memory_fts_mode(tx, memory_id, false)
}

/// Reindex a batch of memory IDs (deduplicated). When `prefer_skip_delete` is true and
/// `memories_fts` is currently empty (e.g. cold snapshot restore), skips per-row
/// `DELETE FROM memories_fts WHERE memory_id = ?1` scans (O(N) total instead of O(N^2)).
pub fn reindex_memories_fts_batch(
    tx: &Transaction<'_>,
    ids: &[String],
    prefer_skip_delete: bool,
) -> Result<()> {
    let fts_empty = if prefer_skip_delete {
        tx.query_row("SELECT EXISTS(SELECT 1 FROM memories_fts LIMIT 1)", [], |r| {
            r.get::<_, i64>(0)
        })? == 0
    } else {
        false
    };
    let mut seen = HashSet::with_capacity(ids.len());
    for id in ids {
        if seen.insert(id.as_str()) {
            reindex_memory_fts_mode(tx, id, fts_empty)?;
        }
    }
    Ok(())
}
