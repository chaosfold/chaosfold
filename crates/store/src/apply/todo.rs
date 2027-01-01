use super::{
    compute_todo_revision, load_tombstone, resolve_opt_workstream_id, resolve_scope_in_tx,
    upsert_tombstone, DirtyFts, TodoRevisionFields, TombstoneUpsert, KIND_TODO,
};
use anyhow::Result;
use kernel_core::ops::{OpEnvelope, OpPayload};
use rusqlite::{params, Transaction};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodoDeleteOutcome {
    pub op_id: String,
    pub id: String,
    pub deleted: bool,
    pub tombstone_recorded: bool,
    pub changed: bool,
}

fn apply_todo_upsert(tx: &Transaction<'_>, env: &OpEnvelope, hlc_sort: &str) -> Result<()> {
    let OpPayload::TodoUpsert {
        id, workstream_id, title, description, status, priority, due_at, source,
        blocker_reason, tags, attachments, timestamp,
    } = &env.payload
    else {
        unreachable!()
    };
    let todo_tomb = load_tombstone(tx, KIND_TODO, id)?;
    if todo_tomb.as_ref().is_some_and(|t| hlc_sort <= t.hlc_sort.as_str()) {
        return Ok(());
    }
    let eff_created = todo_tomb
        .as_ref()
        .map(|t| t.updated_at.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(timestamp.as_str());
    let canon_ws_id = resolve_opt_workstream_id(tx, workstream_id.as_deref())?;
    let canon_scope = resolve_scope_in_tx(tx, &env.scope_id)?;
    let tags_json = serde_json::to_string(tags)?;
    let mut clean_attachments = attachments.clone();
    for att in &mut clean_attachments {
        att.local_path.clear();
    }
    let attachments_json = serde_json::to_string(&clean_attachments)?;
    let rev = compute_todo_revision(&TodoRevisionFields {
        scope_id: &canon_scope, workstream_id: canon_ws_id.as_deref(), title, description,
        status, priority: i64::from(*priority), due_at: due_at.as_deref(), source,
        blocker_reason, tags_json: &tags_json, attachments_json: &attachments_json,
    });
    tx.execute(
        "INSERT INTO todos(id, scope_id, raw_scope_id, workstream_id, title, description, status, priority,
            due_at, source, blocker_reason, tags_json, attachments_json, revision, hlc_sort, winner_op_id,
            created_at, updated_at, deleted)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, 0)
         ON CONFLICT(id) DO UPDATE SET
            scope_id = excluded.scope_id, raw_scope_id = excluded.raw_scope_id,
            workstream_id = excluded.workstream_id, title = excluded.title,
            description = excluded.description, status = excluded.status, priority = excluded.priority,
            due_at = excluded.due_at, source = excluded.source, blocker_reason = excluded.blocker_reason,
            tags_json = excluded.tags_json, attachments_json = excluded.attachments_json,
            revision = excluded.revision, hlc_sort = excluded.hlc_sort, winner_op_id = excluded.winner_op_id,
            updated_at = excluded.updated_at, deleted = 0
         WHERE (todos.hlc_sort, todos.winner_op_id) <= (excluded.hlc_sort, excluded.winner_op_id)",
        params![
            id, canon_scope, env.scope_id, canon_ws_id, title, description, status, priority,
            due_at, source, blocker_reason, tags_json, attachments_json, rev, hlc_sort,
            env.op_id, eff_created, timestamp,
        ],
    )?;
    if let Some(t) = todo_tomb.as_ref().filter(|t| !t.updated_at.is_empty()) {
        tx.execute("UPDATE todos SET created_at = ?2 WHERE id = ?1", params![id, &t.updated_at])?;
    } else {
        tx.execute(
            "UPDATE todos SET created_at = ?2 WHERE id = ?1 AND ?2 < created_at",
            params![id, timestamp],
        )?;
    }
    Ok(())
}

fn apply_todo_delete(
    tx: &Transaction<'_>,
    env: &OpEnvelope,
    id: &str,
    timestamp: &str,
    hlc_sort: &str,
    dirty: &mut DirtyFts,
) -> Result<()> {
    let prev_tomb = load_tombstone(tx, KIND_TODO, id)?;
    upsert_tombstone(
        tx,
        &TombstoneUpsert {
            entity_kind: KIND_TODO,
            entity_id: id,
            natural_key: "",
            hlc_sort,
            source_op_id: &env.op_id,
            terminal_status: "deleted",
            pruned_through_hlc: hlc_sort,
            payload_json: "",
            updated_at: timestamp,
        },
    )?;
    let post_tomb = load_tombstone(tx, KIND_TODO, id)?;
    let tombstone_recorded = post_tomb
        .as_ref()
        .is_some_and(|t| t.source_op_id == env.op_id);
    let tomb_changed = prev_tomb
        .as_ref()
        .map(|t| (t.terminal_status.as_str(), t.hlc_sort.as_str(), t.updated_at.as_str()))
        != post_tomb
            .as_ref()
            .map(|t| (t.terminal_status.as_str(), t.hlc_sort.as_str(), t.updated_at.as_str()));
    let mut deleted = false;
    let mut surviving_updated = false;
    if let Some(ref t) = post_tomb {
        let del = tx.execute(
            "DELETE FROM todos WHERE id = ?1 AND hlc_sort <= ?2",
            params![id, &t.hlc_sort],
        )?;
        deleted = del > 0;
        if del == 0 && !t.updated_at.is_empty() {
            let upd = tx.execute(
                "UPDATE todos SET created_at = ?3 WHERE id = ?1 AND hlc_sort > ?2 AND created_at != ?3",
                params![id, &t.hlc_sort, &t.updated_at],
            )?;
            surviving_updated = upd > 0;
        }
    }
    dirty.purge_plan.todo_delete_outcomes.push(TodoDeleteOutcome {
        op_id: env.op_id.clone(),
        id: id.to_string(),
        deleted,
        tombstone_recorded,
        changed: deleted || tomb_changed || surviving_updated,
    });
    Ok(())
}

pub(super) fn apply_todo_op(
    tx: &Transaction<'_>,
    env: &OpEnvelope,
    hlc_sort: &str,
    dirty: &mut DirtyFts,
) -> Result<()> {
    match &env.payload {
        OpPayload::TodoUpsert { .. } => apply_todo_upsert(tx, env, hlc_sort),
        OpPayload::TodoDelete { id, timestamp } => {
            apply_todo_delete(tx, env, id, timestamp, hlc_sort, dirty)
        }
        _ => unreachable!(),
    }
}
