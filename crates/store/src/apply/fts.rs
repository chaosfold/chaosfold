pub use crate::fts_index::reindex_memory_fts;

use super::cap_chars;
use crate::tokenizer::tokenize_to_fts_string;
use anyhow::Result;
use rusqlite::{params, OptionalExtension, Transaction};

pub fn reindex_workstream_fts(tx: &Transaction<'_>, ws_id: &str) -> Result<()> {
    tx.execute("DELETE FROM workstreams_fts WHERE workstream_id = ?1", [ws_id])?;
    let row_res = tx.query_row(
        "SELECT slug, title, goal, cautions_json, decisions_json, blockers_json, open_questions_json,
                next_steps_json, touched_files_json, current_state, deleted
         FROM workstreams WHERE id = ?1",
        [ws_id],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, String>(8)?,
                r.get::<_, String>(9)?,
                r.get::<_, i64>(10)?,
            ))
        },
    );
    let Some((slug, title, goal, caut, dec, blk, oq, ns, tf, state, deleted)) = row_res.optional()?
    else {
        return Ok(());
    };
    if deleted != 0 {
        return Ok(());
    }
    let structured = format!("{} {} {} {} {} {}", caut, dec, blk, oq, ns, tf);
    tx.execute(
        "INSERT INTO workstreams_fts(workstream_id, slug_tok, title_tok, goal_tok, structured_tok, state_tok)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            ws_id,
            tokenize_to_fts_string(&slug),
            tokenize_to_fts_string(&title),
            tokenize_to_fts_string(&goal),
            tokenize_to_fts_string(&structured),
            tokenize_to_fts_string(cap_chars(&state, 24_000)),
        ],
    )?;
    Ok(())
}

pub fn reindex_workstream_ref_fts(tx: &Transaction<'_>, ws_id: &str, name: &str) -> Result<()> {
    let row_res = tx.query_row(
        "SELECT id, name, description, content_md FROM workstream_refs WHERE workstream_id = ?1 AND name = ?2",
        params![ws_id, name],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)),
    );
    let Some((ref_id, r_name, desc, content)) = row_res.optional()? else {
        return Ok(());
    };
    tx.execute("DELETE FROM workstream_refs_fts WHERE ref_id = ?1", [&ref_id])?;
    tx.execute(
        "INSERT INTO workstream_refs_fts(ref_id, workstream_id, name_tok, desc_tok, body_tok)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            ref_id,
            ws_id,
            tokenize_to_fts_string(&r_name),
            tokenize_to_fts_string(&desc),
            tokenize_to_fts_string(cap_chars(&content, 20_000)),
        ],
    )?;
    Ok(())
}

pub fn reindex_learning_fts(tx: &Transaction<'_>, learning_id: &str) -> Result<()> {
    tx.execute("DELETE FROM learnings_fts WHERE learning_id = ?1", [learning_id])?;
    let row_res = tx.query_row(
        "SELECT COALESCE(external_dl_id, ''), pattern_key, source_slug, summary, details || ' ' || why_reusable
         FROM learnings WHERE id = ?1",
        [learning_id],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        },
    );
    let Some((dl_id, pattern_key, slug, summary, details)) = row_res.optional()? else {
        return Ok(());
    };
    tx.execute(
        "INSERT INTO learnings_fts(learning_id, dl_id_tok, pattern_tok, slug_tok, summary_tok, details_tok)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            learning_id,
            tokenize_to_fts_string(&dl_id),
            tokenize_to_fts_string(&pattern_key),
            tokenize_to_fts_string(&slug),
            tokenize_to_fts_string(&summary),
            tokenize_to_fts_string(cap_chars(&details, 12_000)),
        ],
    )?;
    Ok(())
}

pub fn reindex_transcript_turn_fts(tx: &Transaction<'_>, turn_id: &str) -> Result<()> {
    reindex_transcript_turn_fts_mode(tx, turn_id, false)
}

pub fn reindex_transcript_turn_fts_mode(
    tx: &Transaction<'_>,
    turn_id: &str,
    skip_delete: bool,
) -> Result<()> {
    if !skip_delete {
        tx.execute("DELETE FROM transcript_turns_fts WHERE turn_id = ?1", [turn_id])?;
    }
    let row_res = tx.query_row(
        "SELECT session_id, role, content, signal_tags_json FROM transcript_turns WHERE turn_id = ?1",
        [turn_id],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)),
    );
    let Some((session_id, role, content, signal_tags_json)) = row_res.optional()? else {
        return Ok(());
    };
    tx.execute(
        "INSERT INTO transcript_turns_fts(turn_id, session_id, role, content_tok, signal_tok)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            turn_id,
            session_id,
            role,
            tokenize_to_fts_string(cap_chars(&content, 16_000)),
            tokenize_to_fts_string(&signal_tags_json),
        ],
    )?;
    Ok(())
}
