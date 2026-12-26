use super::{
    apply_scope_merged, attach_tombstone_natural_key, canonicalize_incoming_asset_row,
    enforce_single_tombstone, load_tombstone, load_tombstones_by_natural_key, map_string_col0,
    migrate_tombstone_alias, resolve_asset_canonical_id, resolve_opt_workstream_id,
    resolve_scope_in_tx, upsert_asset_canonical, upsert_tombstone, DirtyFts, OwnedAssetRow,
    TombstoneUpsert, KIND_ASSET, KIND_LEARNING,
};
use anyhow::Result;
use kernel_core::models::compute_revision;
use kernel_core::ops::{OpEnvelope, OpPayload};
use rusqlite::{params, OptionalExtension, Transaction};

enum LearningTombstoneDecision {
    Suppressed,
    Proceed {
        status: String,
        promoted_json: String,
    },
}

fn resolve_learning_tombstone(
    tx: &Transaction<'_>,
    learning_id: &str,
    status: &str,
    promoted_json: String,
    hlc_sort: &str,
) -> rusqlite::Result<LearningTombstoneDecision> {
    if let Some(t) = load_tombstone(tx, KIND_LEARNING, learning_id)? {
        if !t.pruned_through_hlc.is_empty() && hlc_sort <= t.pruned_through_hlc.as_str() {
            return Ok(LearningTombstoneDecision::Suppressed);
        }
        if hlc_sort <= t.hlc_sort.as_str() {
            return Ok(LearningTombstoneDecision::Proceed {
                status: t.terminal_status,
                promoted_json: if !t.payload_json.is_empty() {
                    t.payload_json
                } else {
                    promoted_json
                },
            });
        }
    }
    Ok(LearningTombstoneDecision::Proceed {
        status: status.to_string(),
        promoted_json,
    })
}

pub(crate) struct LearningUpsertRow<'a> {
    pub id: &'a str,
    pub scope_id: &'a str,
    pub raw_scope_id: &'a str,
    pub external_dl_id: Option<&'a str>,
    pub timestamp: &'a str,
    pub source_workstream_id: Option<&'a str>,
    pub source_slug: &'a str,
    pub source_sections: &'a str,
    pub learning_type: &'a str,
    pub pattern_key: &'a str,
    pub summary: &'a str,
    pub details: &'a str,
    pub why_reusable: &'a str,
    pub suggested_targets_json: &'a str,
    pub related_files_json: &'a str,
    pub see_also: &'a str,
    pub status: &'a str,
    pub promoted_memory_ids_json: &'a str,
    pub hlc_sort: &'a str,
    pub source_op_id: &'a str,
}

struct ExistingLearningKey {
    id: String,
    status: String,
    timestamp: String,
    hlc_sort: String,
    summary: String,
    details: String,
}

fn load_matching_learnings(
    tx: &Transaction<'_>,
    id: &str,
    norm_dl_id: Option<&str>,
) -> rusqlite::Result<Vec<ExistingLearningKey>> {
    let mut stmt = tx.prepare(
        "SELECT id, status, timestamp, hlc_sort, summary, details FROM learnings
         WHERE id = ?1 OR (?2 IS NOT NULL AND external_dl_id = ?2)
         ORDER BY id ASC",
    )?;
    let rows = stmt.query_map(params![id, norm_dl_id], |r| {
        Ok(ExistingLearningKey {
            id: r.get(0)?,
            status: r.get(1)?,
            timestamp: r.get(2)?,
            hlc_sort: r.get(3)?,
            summary: r.get(4)?,
            details: r.get(5)?,
        })
    })?;
    rows.collect()
}

fn keep_winning_existing_learning(
    tx: &Transaction<'_>,
    matches: &[ExistingLearningKey],
    canonical_id: &str,
    row: &LearningUpsertRow<'_>,
    eff_status: &str,
) -> rusqlite::Result<Option<Option<String>>> {
    let best = matches
        .iter()
        .max_by(|a, b| {
            (
                a.hlc_sort.as_str(),
                u8::from(a.status != "inbox"),
                a.timestamp.as_str(),
                a.summary.as_str(),
                a.details.as_str(),
                a.id.as_str(),
            )
                .cmp(&(
                    b.hlc_sort.as_str(),
                    u8::from(b.status != "inbox"),
                    b.timestamp.as_str(),
                    b.summary.as_str(),
                    b.details.as_str(),
                    b.id.as_str(),
                ))
        })
        .expect("non-empty learning matches");
    let best_ord = (
        best.hlc_sort.as_str(),
        u8::from(best.status != "inbox"),
        best.timestamp.as_str(),
        best.summary.as_str(),
        best.details.as_str(),
    );
    let inc_ord = (
        row.hlc_sort,
        u8::from(eff_status != "inbox"),
        row.timestamp,
        row.summary,
        row.details,
    );
    if best_ord < inc_ord {
        return Ok(None);
    }
    for m in matches {
        if m.id != best.id {
            tx.execute("DELETE FROM learnings_fts WHERE learning_id = ?1", [&m.id])?;
            tx.execute("DELETE FROM learnings WHERE id = ?1", [&m.id])?;
        }
    }
    if canonical_id != best.id {
        tx.execute("DELETE FROM learnings_fts WHERE learning_id = ?1", [&best.id])?;
        tx.execute(
            "UPDATE learnings SET id = ?1 WHERE id = ?2",
            params![canonical_id, &best.id],
        )?;
        return Ok(Some(Some(canonical_id.to_string())));
    }
    Ok(Some(None))
}

pub(crate) fn resolve_learning_canonical_id(
    tx: &Transaction<'_>,
    raw_id: &str,
) -> rusqlite::Result<String> {
    let mut cur = raw_id.to_string();
    for _ in 0..16 {
        let next = tx
            .query_row(
                "SELECT canonical_id FROM learning_id_aliases WHERE alias_id = ?1",
                [&cur],
                map_string_col0,
            )
            .optional()?;
        match next {
            Some(n) if n != cur => cur = n,
            _ => break,
        }
    }
    Ok(cur)
}

pub(crate) fn record_learning_alias(
    tx: &Transaction<'_>,
    losing: &str,
    canonical: &str,
) -> rusqlite::Result<()> {
    if losing == canonical {
        return Ok(());
    }
    tx.execute(
        "INSERT OR REPLACE INTO learning_id_aliases(alias_id, canonical_id) VALUES (?1, ?2)",
        params![losing, canonical],
    )?;
    tx.execute(
        "UPDATE learning_id_aliases SET canonical_id = ?2 WHERE canonical_id = ?1",
        params![losing, canonical],
    )?;
    migrate_tombstone_alias(tx, KIND_LEARNING, losing, canonical)?;
    Ok(())
}

fn resolve_learning_id_and_tombstone(
    tx: &Transaction<'_>,
    row: &LearningUpsertRow<'_>,
    resolved_incoming_id: &str,
    norm_dl_id: Option<&str>,
    matches: &[ExistingLearningKey],
) -> Result<Option<(String, String, String)>> {
    let nat_key = norm_dl_id.unwrap_or("");
    attach_tombstone_natural_key(tx, KIND_LEARNING, resolved_incoming_id, nat_key)?;
    let nk_tombs = load_tombstones_by_natural_key(tx, KIND_LEARNING, nat_key)?;
    let mut class_ids: Vec<String> = matches.iter().map(|m| m.id.clone()).collect();
    class_ids.push(resolved_incoming_id.to_string());
    for t in nk_tombs {
        class_ids.push(t.entity_id);
    }
    class_ids.sort();
    class_ids.dedup();
    let canonical_id = class_ids[0].clone();
    for other in &class_ids[1..] {
        record_learning_alias(tx, other, &canonical_id)?;
    }
    attach_tombstone_natural_key(tx, KIND_LEARNING, &canonical_id, nat_key)?;
    if row.status != "inbox" {
        upsert_tombstone(
            tx,
            &TombstoneUpsert {
                entity_kind: KIND_LEARNING,
                entity_id: &canonical_id,
                natural_key: nat_key,
                hlc_sort: row.hlc_sort,
                source_op_id: row.source_op_id,
                terminal_status: row.status,
                pruned_through_hlc: "",
                payload_json: row.promoted_memory_ids_json,
                updated_at: "",
            },
        )?;
    }
    let LearningTombstoneDecision::Proceed {
        status: eff_status,
        promoted_json: eff_promoted,
    } = resolve_learning_tombstone(
        tx,
        &canonical_id,
        row.status,
        row.promoted_memory_ids_json.to_string(),
        row.hlc_sort,
    )?
    else {
        return Ok(None);
    };
    Ok(Some((canonical_id, eff_status, eff_promoted)))
}

/// Single semantic authority for `learnings` natural-key (`external_dl_id`) identity convergence
/// and tombstone-aware LWW merge shared by incremental OpLog apply and snapshot restore/merge.
pub(crate) fn upsert_learning_canonical(
    tx: &Transaction<'_>,
    row: &LearningUpsertRow<'_>,
    merge_lww: bool,
) -> Result<Option<String>> {
    let norm_dl_id = row.external_dl_id.map(str::trim).filter(|s| !s.is_empty());
    let resolved_incoming_id = resolve_learning_canonical_id(tx, row.id)?;
    let matches = load_matching_learnings(tx, &resolved_incoming_id, norm_dl_id)?;
    let Some((canonical_id, eff_status, eff_promoted)) =
        resolve_learning_id_and_tombstone(tx, row, &resolved_incoming_id, norm_dl_id, &matches)?
    else {
        return Ok(None);
    };
    if merge_lww && !matches.is_empty() {
        if let Some(early) = keep_winning_existing_learning(
            tx,
            &matches,
            &canonical_id,
            row,
            &eff_status,
        )? {
            if let Some(t) = load_tombstone(tx, KIND_LEARNING, &canonical_id)? {
                enforce_single_tombstone(tx, &t)?;
            }
            return Ok(early);
        }
    }
    for m in &matches {
        if m.id != canonical_id {
            tx.execute("DELETE FROM learnings_fts WHERE learning_id = ?1", [&m.id])?;
            tx.execute("DELETE FROM learnings WHERE id = ?1", [&m.id])?;
        }
    }
    tx.execute(
        "INSERT OR REPLACE INTO learnings(id, scope_id, raw_scope_id, external_dl_id, timestamp,
            source_workstream_id, source_slug, source_sections, learning_type, pattern_key, summary,
            details, why_reusable, suggested_targets_json, related_files_json, see_also, status,
            promoted_memory_ids_json, hlc_sort)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
        params![
            canonical_id, row.scope_id, row.raw_scope_id, norm_dl_id, row.timestamp,
            row.source_workstream_id, row.source_slug, row.source_sections, row.learning_type,
            row.pattern_key, row.summary, row.details, row.why_reusable, row.suggested_targets_json,
            row.related_files_json, row.see_also, eff_status, eff_promoted, row.hlc_sort,
        ],
    )?;
    Ok(Some(canonical_id))
}

fn apply_learning_capture(
    tx: &Transaction<'_>,
    env: &OpEnvelope,
    hlc_sort: &str,
    dirty: &mut DirtyFts,
) -> Result<()> {
    let OpPayload::LearningCapture {
        id, external_dl_id, timestamp, source_workstream_id, source_slug, source_sections,
        learning_type, pattern_key, summary, details, why_reusable, suggested_targets,
        related_files, see_also, status, promoted_memory_ids,
    } = &env.payload
    else {
        unreachable!()
    };
    let canon_ws_id = resolve_opt_workstream_id(tx, source_workstream_id.as_deref())?;
    let promoted_json = serde_json::to_string(promoted_memory_ids)?;
    let suggested_json = serde_json::to_string(suggested_targets)?;
    let related_json = serde_json::to_string(related_files)?;
    let canon_scope = resolve_scope_in_tx(tx, &env.scope_id)?;
    if let Some(canon_id) = upsert_learning_canonical(
        tx,
        &LearningUpsertRow {
            id,
            scope_id: &canon_scope,
            raw_scope_id: &env.scope_id,
            external_dl_id: external_dl_id.as_deref(),
            timestamp,
            source_workstream_id: canon_ws_id.as_deref(),
            source_slug,
            source_sections,
            learning_type,
            pattern_key,
            summary,
            details,
            why_reusable,
            suggested_targets_json: &suggested_json,
            related_files_json: &related_json,
            see_also,
            status,
            promoted_memory_ids_json: &promoted_json,
            hlc_sort,
            source_op_id: &env.op_id,
        },
        true,
    )? {
        dirty.learnings.insert(canon_id);
    }
    Ok(())
}

fn apply_asset_upsert(
    tx: &Transaction<'_>,
    env: &OpEnvelope,
    hlc_sort: &str,
    dirty: &mut DirtyFts,
) -> Result<()> {
    let OpPayload::AssetUpsert {
        id, uri, title, description, kind, storage_mode, source_url, mount_name, remote_prefix,
        local_blob_sha256, mime_type, byte_size, object_count, etag, schema, descriptor,
        current_version, tags, derived_from, provenance, verification_status, timestamp,
    } = &env.payload
    else {
        unreachable!()
    };
    let canon_scope = resolve_scope_in_tx(tx, &env.scope_id)?;
    let schema_json = serde_json::to_string(schema)?;
    let descriptor_json =
        serde_json::to_string(&descriptor.clone().normalized(kind, *object_count, description))?;
    let tags_json = serde_json::to_string(tags)?;
    let derived_json = serde_json::to_string(derived_from)?;
    let prov_json = serde_json::to_string(provenance)?;
    let mut incoming = OwnedAssetRow {
        id: id.clone(),
        scope_id: canon_scope,
        raw_scope_id: env.scope_id.clone(),
        uri: uri.clone(),
        title: title.clone(),
        description: description.clone(),
        kind: kind.clone(),
        storage_mode: storage_mode.clone(),
        source_url: source_url.clone(),
        mount_name: mount_name.clone(),
        remote_prefix: remote_prefix.clone(),
        local_blob_sha256: local_blob_sha256.clone(),
        mime_type: mime_type.clone(),
        byte_size: *byte_size,
        object_count: *object_count,
        etag: etag.clone(),
        schema_json,
        descriptor_json,
        current_version: current_version.clone(),
        tags_json,
        derived_from_json: derived_json,
        provenance_json: prov_json,
        verification_status: verification_status.clone(),
        revision: String::new(),
        version_rank: 1,
        hlc_sort: hlc_sort.to_string(),
        winner_op_id: env.op_id.clone(),
        created_at: timestamp.clone(),
        updated_at: timestamp.clone(),
        deleted: 0,
    };
    incoming.recompute_revision();
    canonicalize_incoming_asset_row(&mut incoming)?;
    let outcome = upsert_asset_canonical(tx, &env.op_id, &incoming, true)?;
    dirty.purge_plan.asset_outcomes.push(outcome);
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecipeMutationOutcome {
    pub op_id: String,
    pub canonical_id: String,
    pub uri: String,
    pub version: i64,
    pub changed: bool,
}

pub(crate) struct RecipeUpsertRow<'a> {
    pub id: &'a str,
    pub scope_id: &'a str,
    pub raw_scope_id: &'a str,
    pub uri: &'a str,
    pub title: &'a str,
    pub description: &'a str,
    pub tier: &'a str,
    pub version: i64,
    pub body: &'a str,
    pub input_assets_json: &'a str,
    pub output_asset: &'a str,
    pub assertions_json: &'a str,
    pub provenance_json: &'a str,
    pub verification_status: &'a str,
    pub hlc_sort: &'a str,
    pub winner_op_id: &'a str,
    pub updated_at: &'a str,
    pub deleted: i64,
}

pub(crate) fn compute_recipe_revision(row: &RecipeUpsertRow<'_>) -> String {
    let ver_s = row.version.to_string();
    compute_revision(&[
        row.scope_id,
        row.uri,
        row.title,
        row.description,
        row.tier,
        &ver_s,
        row.body,
        row.input_assets_json,
        row.output_asset,
        row.assertions_json,
        row.provenance_json,
        row.verification_status,
    ])
}

pub(crate) fn recompute_recipe_revisions_for_filter(
    tx: &Transaction<'_>,
    where_clause: &str,
    param: &str,
) -> rusqlite::Result<usize> {
    let sql = format!(
        "SELECT id, scope_id, raw_scope_id, uri, title, description, tier, version, body,
                input_assets_json, output_asset, assertions_json, provenance_json,
                verification_status, hlc_sort, winner_op_id, updated_at, deleted
         FROM recipes WHERE {}",
        where_clause
    );
    let rows: Vec<(String, String)> = {
        let mut stmt = tx.prepare(&sql)?;
        let mapped = stmt.query_map([param], |r| {
            let id: String = r.get(0)?;
            let scope_id: String = r.get(1)?;
            let raw_scope_id: String = r.get(2)?;
            let uri: String = r.get(3)?;
            let title: String = r.get(4)?;
            let description: String = r.get(5)?;
            let tier: String = r.get(6)?;
            let version: i64 = r.get(7)?;
            let body: String = r.get(8)?;
            let input_assets_json: String = r.get(9)?;
            let output_asset: String = r.get(10)?;
            let assertions_json: String = r.get(11)?;
            let provenance_json: String = r.get(12)?;
            let verification_status: String = r.get(13)?;
            let hlc_sort: String = r.get(14)?;
            let winner_op_id: String = r.get(15)?;
            let updated_at: String = r.get(16)?;
            let deleted: i64 = r.get(17)?;
            let rev = compute_recipe_revision(&RecipeUpsertRow {
                id: &id,
                scope_id: &scope_id,
                raw_scope_id: &raw_scope_id,
                uri: &uri,
                title: &title,
                description: &description,
                tier: &tier,
                version,
                body: &body,
                input_assets_json: &input_assets_json,
                output_asset: &output_asset,
                assertions_json: &assertions_json,
                provenance_json: &provenance_json,
                verification_status: &verification_status,
                hlc_sort: &hlc_sort,
                winner_op_id: &winner_op_id,
                updated_at: &updated_at,
                deleted,
            });
            Ok((id, rev))
        })?;
        mapped.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut updated = 0usize;
    for (id, rev) in rows {
        updated += tx.execute("UPDATE recipes SET revision = ?2 WHERE id = ?1", params![id, rev])?;
    }
    Ok(updated)
}

/// Single authoritative Recipe identity, canonical revision & LWW merge decision shared by
/// incremental OpLog apply and snapshot merge/restore. Converges duplicate natural-key (`uri`)
/// creates deterministically to `min(cur_id, incoming_id)` while picking content strictly by
/// causal-first total order `(hlc_sort, version, winner_op_id, updated_at)` (`P1-04`).
pub(crate) fn upsert_recipe_canonical(
    tx: &Transaction<'_>,
    row: &RecipeUpsertRow<'_>,
    merge_lww: bool,
) -> Result<bool> {
    let canonical_rev = compute_recipe_revision(row);
    let existing: Option<(String, String, i64, String, String)> = tx
        .query_row(
            "SELECT id, updated_at, version, hlc_sort, winner_op_id FROM recipes WHERE uri = ?1 OR id = ?2 LIMIT 1",
            params![row.uri, row.id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?;
    let inc_winner = if row.winner_op_id.is_empty() {
        row.id
    } else {
        row.winner_op_id
    };
    if let Some((cur_id, cur_upd, cur_ver, cur_hlc, cur_win)) = existing {
        let canonical_id = if row.id < cur_id.as_str() { row.id } else { cur_id.as_str() };
        let eff_cur_win = if cur_win.is_empty() {
            cur_id.as_str()
        } else {
            cur_win.as_str()
        };
        let content_wins = !merge_lww
            || (row.hlc_sort, row.version, inc_winner, row.updated_at)
                >= (cur_hlc.as_str(), cur_ver, eff_cur_win, cur_upd.as_str());
        if !content_wins {
            if canonical_id != cur_id {
                tx.execute("UPDATE recipes SET id = ?1 WHERE id = ?2", params![canonical_id, &cur_id])?;
            }
            return Ok(false);
        }
        tx.execute(
            "UPDATE recipes SET
                id = ?1, scope_id = ?2, raw_scope_id = ?3, uri = ?4, title = ?5, description = ?6,
                tier = ?7, version = ?8, body = ?9, input_assets_json = ?10,
                output_asset = ?11, assertions_json = ?12, provenance_json = ?13,
                verification_status = ?14, revision = ?15, hlc_sort = ?16, winner_op_id = ?17,
                updated_at = ?18, deleted = ?19
             WHERE id = ?20",
            params![
                canonical_id, row.scope_id, row.raw_scope_id, row.uri, row.title, row.description,
                row.tier, row.version, row.body, row.input_assets_json, row.output_asset,
                row.assertions_json, row.provenance_json, row.verification_status,
                &canonical_rev, row.hlc_sort, inc_winner, row.updated_at, row.deleted, &cur_id,
            ],
        )?;
        return Ok(true);
    }
    tx.execute(
        "INSERT INTO recipes(
            id, scope_id, raw_scope_id, uri, title, description, tier, version, body,
            input_assets_json, output_asset, assertions_json, last_run_at,
            last_run_status, provenance_json, verification_status, revision,
            hlc_sort, winner_op_id, updated_at, deleted
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, NULL, 'never', ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
        params![
            row.id, row.scope_id, row.raw_scope_id, row.uri, row.title, row.description, row.tier,
            row.version, row.body, row.input_assets_json, row.output_asset, row.assertions_json,
            row.provenance_json, row.verification_status, &canonical_rev, row.hlc_sort, inc_winner,
            row.updated_at, row.deleted,
        ],
    )?;
    Ok(true)
}

fn apply_recipe_upsert(
    tx: &Transaction<'_>,
    env: &OpEnvelope,
    hlc_sort: &str,
    dirty: &mut DirtyFts,
) -> Result<()> {
    let OpPayload::RecipeUpsert {
        id, uri, title, description, tier, version, body, input_assets, output_asset,
        assertions, provenance, verification_status, timestamp,
    } = &env.payload
    else {
        unreachable!()
    };
    let input_assets_json = serde_json::to_string(input_assets)?;
    let assertions_json = serde_json::to_string(assertions)?;
    let prov_json = serde_json::to_string(provenance)?;
    let canon_scope = resolve_scope_in_tx(tx, &env.scope_id)?;
    let changed = upsert_recipe_canonical(
        tx,
        &RecipeUpsertRow {
            id,
            scope_id: &canon_scope,
            raw_scope_id: &env.scope_id,
            uri,
            title,
            description,
            tier,
            version: i64::from(*version),
            body,
            input_assets_json: &input_assets_json,
            output_asset,
            assertions_json: &assertions_json,
            provenance_json: &prov_json,
            verification_status,
            hlc_sort,
            winner_op_id: &env.op_id,
            updated_at: timestamp,
            deleted: 0,
        },
        true,
    )?;
    let (canonical_id, persisted_ver): (String, i64) = tx
        .query_row(
            "SELECT id, version FROM recipes WHERE uri = ?1 LIMIT 1",
            [uri],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .unwrap_or_else(|| (id.clone(), i64::from(*version)));
    dirty.purge_plan.recipe_outcomes.push(RecipeMutationOutcome {
        op_id: env.op_id.clone(),
        canonical_id,
        uri: uri.clone(),
        version: persisted_ver,
        changed,
    });
    Ok(())
}

fn apply_learning_update_status(
    tx: &Transaction<'_>,
    env: &OpEnvelope,
    id: &str,
    status: &str,
    promoted_memory_ids: &[String],
    hlc_sort: &str,
) -> Result<()> {
    let canon_id = resolve_learning_canonical_id(tx, id)?;
    let existing_dl: String = tx
        .query_row(
            "SELECT COALESCE(external_dl_id, '') FROM learnings WHERE id = ?1",
            [&canon_id],
            map_string_col0,
        )
        .optional()?
        .unwrap_or_default();
    let promoted_json = serde_json::to_string(promoted_memory_ids)?;
    upsert_tombstone(
        tx,
        &TombstoneUpsert {
            entity_kind: KIND_LEARNING,
            entity_id: &canon_id,
            natural_key: &existing_dl,
            hlc_sort,
            source_op_id: &env.op_id,
            terminal_status: status,
            pruned_through_hlc: "",
            payload_json: &promoted_json,
            updated_at: "",
        },
    )?;
    if let Some(t) = load_tombstone(tx, KIND_LEARNING, &canon_id)? {
        enforce_single_tombstone(tx, &t)?;
    }
    Ok(())
}

fn apply_asset_delete(
    tx: &Transaction<'_>,
    env: &OpEnvelope,
    id: &str,
    timestamp: &str,
    hlc_sort: &str,
) -> Result<()> {
    let canon_id = resolve_asset_canonical_id(tx, id)?;
    let existing_uri: String = tx
        .query_row("SELECT uri FROM assets WHERE id = ?1", [&canon_id], map_string_col0)
        .optional()?
        .unwrap_or_default();
    upsert_tombstone(
        tx,
        &TombstoneUpsert {
            entity_kind: KIND_ASSET,
            entity_id: &canon_id,
            natural_key: &existing_uri,
            hlc_sort,
            source_op_id: &env.op_id,
            terminal_status: "deleted",
            pruned_through_hlc: hlc_sort,
            payload_json: "",
            updated_at: timestamp,
        },
    )?;
    if let Some(t) = load_tombstone(tx, KIND_ASSET, &canon_id)? {
        super::enforce_asset_tombstone_in_tx(tx, &t)?;
    }
    Ok(())
}

pub(super) fn apply_knowledge_op(
    tx: &Transaction<'_>,
    env: &OpEnvelope,
    hlc_sort: &str,
    dirty: &mut DirtyFts,
) -> Result<()> {
    match &env.payload {
        OpPayload::LearningCapture { .. } => apply_learning_capture(tx, env, hlc_sort, dirty),
        OpPayload::LearningUpdateStatus { id, status, promoted_memory_ids } => {
            apply_learning_update_status(tx, env, id, status, promoted_memory_ids, hlc_sort)
        }
        OpPayload::TimelineAppend {
            id, timestamp, workstream_id, todo_id, kind, summary, details, files, commit_sha, metadata,
        } => {
            let canon_ws_id = resolve_opt_workstream_id(tx, workstream_id.as_deref())?;
            let canon_scope = resolve_scope_in_tx(tx, &env.scope_id)?;
            let files_json = serde_json::to_string(files)?;
            let meta_json = serde_json::to_string(metadata)?;
            tx.execute(
                "INSERT OR IGNORE INTO timeline_events(id, scope_id, raw_scope_id, timestamp, workstream_id,
                    todo_id, kind, summary, details, files_json, commit_sha, metadata_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![id, canon_scope, env.scope_id, timestamp, canon_ws_id, todo_id, kind, summary, details, files_json, commit_sha, meta_json],
            )?;
            Ok(())
        }
        OpPayload::AssetUpsert { .. } => apply_asset_upsert(tx, env, hlc_sort, dirty),
        OpPayload::AssetDelete { id, timestamp } => apply_asset_delete(tx, env, id, timestamp, hlc_sort),
        OpPayload::RecipeUpsert { .. } => apply_recipe_upsert(tx, env, hlc_sort, dirty),
        OpPayload::ScopeMerged { .. } => {
            if apply_scope_merged(tx, env, hlc_sort)? {
                dirty.purge_plan.scope_redirects_changed = true;
            }
            Ok(())
        }
        OpPayload::DailyNoteUpsert { .. } => super::daily_note::apply_daily_note_upsert(tx, env, hlc_sort),
        _ => unreachable!(),
    }
}
