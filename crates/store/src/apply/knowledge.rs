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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LearningMutationOutcome {
    pub op_id: String,
    pub requested_id: String,
    pub canonical_id: String,
    pub status: String,
    pub row_updated: bool,
    pub tombstone_updated: bool,
    pub changed: bool,
}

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

#[derive(Clone, Copy)]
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

#[derive(Clone)]
pub(super) struct ExistingLearningKey {
    pub id: String,
    pub raw_scope_id: String,
    pub external_dl_id: String,
    pub source_workstream_id: String,
    pub timestamp: String,
    pub hlc_sort: String,
    pub summary: String,
    pub details: String,
    pub source_slug: String,
    pub source_sections: String,
    pub learning_type: String,
    pub pattern_key: String,
    pub why_reusable: String,
    pub suggested_targets_json: String,
    pub related_files_json: String,
    pub see_also: String,
}

impl ExistingLearningKey {
    /// Complete immutable-source winner order shared identically by incremental capture
    /// convergence (`knowledge.rs`) and snapshot alias convergence (`alias_uf.rs`).
    /// Excludes mutable tombstone-overlaid `status` and `promoted_memory_ids_json` (which are
    /// governed orthogonally by `entity_tombstones(KIND_LEARNING, canonical_id)`), and includes
    /// every immutable persisted learning fact so ties imply bit-for-bit identical surviving rows.
    pub(super) fn winner_order(&self) -> [&str; 15] {
        [
            self.hlc_sort.as_str(),
            self.timestamp.as_str(),
            self.summary.as_str(),
            self.details.as_str(),
            self.source_workstream_id.as_str(),
            self.source_slug.as_str(),
            self.source_sections.as_str(),
            self.learning_type.as_str(),
            self.pattern_key.as_str(),
            self.why_reusable.as_str(),
            self.suggested_targets_json.as_str(),
            self.related_files_json.as_str(),
            self.see_also.as_str(),
            self.raw_scope_id.as_str(),
            self.external_dl_id.as_str(),
        ]
    }

    pub(super) fn cmp_winner(&self, other: &Self) -> std::cmp::Ordering {
        self.winner_order().cmp(&other.winner_order())
    }
}

pub(super) fn load_learning_winner_by_id(
    tx: &Transaction<'_>,
    id: &str,
) -> rusqlite::Result<Option<ExistingLearningKey>> {
    tx.query_row(
        "SELECT id, raw_scope_id, COALESCE(external_dl_id, ''), COALESCE(source_workstream_id, ''),
                timestamp, hlc_sort, summary, details, source_slug, source_sections, learning_type,
                pattern_key, why_reusable, suggested_targets_json, related_files_json, see_also
         FROM learnings WHERE id = ?1",
        [id],
        map_existing_learning_key,
    )
    .optional()
}

fn map_existing_learning_key(r: &rusqlite::Row<'_>) -> rusqlite::Result<ExistingLearningKey> {
    Ok(ExistingLearningKey {
        id: r.get(0)?,
        raw_scope_id: r.get(1)?,
        external_dl_id: r.get(2)?,
        source_workstream_id: r.get(3)?,
        timestamp: r.get(4)?,
        hlc_sort: r.get(5)?,
        summary: r.get(6)?,
        details: r.get(7)?,
        source_slug: r.get(8)?,
        source_sections: r.get(9)?,
        learning_type: r.get(10)?,
        pattern_key: r.get(11)?,
        why_reusable: r.get(12)?,
        suggested_targets_json: r.get(13)?,
        related_files_json: r.get(14)?,
        see_also: r.get(15)?,
    })
}

fn load_matching_learnings(
    tx: &Transaction<'_>,
    id: &str,
    norm_dl_id: Option<&str>,
) -> rusqlite::Result<Vec<ExistingLearningKey>> {
    let mut stmt = tx.prepare(
        "SELECT id, raw_scope_id, COALESCE(external_dl_id, ''), COALESCE(source_workstream_id, ''),
                timestamp, hlc_sort, summary, details, source_slug, source_sections, learning_type,
                pattern_key, why_reusable, suggested_targets_json, related_files_json, see_also
         FROM learnings
         WHERE id = ?1 OR (?2 IS NOT NULL AND external_dl_id = ?2)
         ORDER BY id ASC",
    )?;
    let rows = stmt.query_map(params![id, norm_dl_id], map_existing_learning_key)?;
    rows.collect()
}

pub(super) fn merge_learning_external_dl_id(
    matches: &[ExistingLearningKey],
    incoming: Option<&str>,
) -> Option<String> {
    matches
        .iter()
        .map(|m| m.external_dl_id.trim())
        .chain(incoming.into_iter().map(str::trim))
        .filter(|s| !s.is_empty())
        .min()
        .map(ToString::to_string)
}

fn select_winning_existing_learning(matches: &[ExistingLearningKey]) -> &ExistingLearningKey {
    matches
        .iter()
        .max_by(|a, b| a.cmp_winner(b))
        .expect("non-empty learning matches")
}

fn converge_existing_learning_matches(
    tx: &Transaction<'_>,
    matches: &[ExistingLearningKey],
    canonical_id: &str,
) -> rusqlite::Result<bool> {
    let best = select_winning_existing_learning(matches);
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
        return Ok(true);
    }
    Ok(false)
}

fn keep_winning_existing_learning(
    tx: &Transaction<'_>,
    matches: &[ExistingLearningKey],
    canonical_id: &str,
    row: &LearningUpsertRow<'_>,
    merged_dl_id: Option<&str>,
) -> Result<Option<Option<String>>> {
    let best = select_winning_existing_learning(matches);
    let inc = ExistingLearningKey {
        id: String::new(),
        raw_scope_id: row.raw_scope_id.to_string(),
        external_dl_id: merged_dl_id.unwrap_or("").to_string(),
        source_workstream_id: row.source_workstream_id.unwrap_or("").to_string(),
        timestamp: row.timestamp.to_string(),
        hlc_sort: row.hlc_sort.to_string(),
        summary: row.summary.to_string(),
        details: row.details.to_string(),
        source_slug: row.source_slug.to_string(),
        source_sections: row.source_sections.to_string(),
        learning_type: row.learning_type.to_string(),
        pattern_key: row.pattern_key.to_string(),
        why_reusable: row.why_reusable.to_string(),
        suggested_targets_json: row.suggested_targets_json.to_string(),
        related_files_json: row.related_files_json.to_string(),
        see_also: row.see_also.to_string(),
    };
    if best.cmp_winner(&inc).is_lt() {
        return Ok(None);
    }
    let migrated = converge_existing_learning_matches(tx, matches, canonical_id)?;
    let dl_updated = if let Some(dl) = merged_dl_id {
        if best.external_dl_id.trim() != dl {
            tx.execute(
                "UPDATE learnings SET external_dl_id = ?1 WHERE id = ?2",
                params![dl, canonical_id],
            )?;
            true
        } else {
            false
        }
    } else {
        false
    };
    if let Some(t) = load_tombstone(tx, KIND_LEARNING, canonical_id)? {
        enforce_single_tombstone(tx, &t)?;
    }
    if migrated || dl_updated {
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

enum LearningResolveOutcome {
    Suppressed {
        canonical_id: String,
    },
    Proceed {
        canonical_id: String,
        eff_status: String,
        eff_promoted: String,
    },
}

fn resolve_learning_id_and_tombstone(
    tx: &Transaction<'_>,
    row: &LearningUpsertRow<'_>,
    resolved_incoming_id: &str,
    norm_dl_id: Option<&str>,
    matches: &[ExistingLearningKey],
) -> Result<LearningResolveOutcome> {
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
    match resolve_learning_tombstone(
        tx,
        &canonical_id,
        row.status,
        row.promoted_memory_ids_json.to_string(),
        row.hlc_sort,
    )? {
        LearningTombstoneDecision::Proceed {
            status: eff_status,
            promoted_json: eff_promoted,
        } => Ok(LearningResolveOutcome::Proceed {
            canonical_id,
            eff_status,
            eff_promoted,
        }),
        LearningTombstoneDecision::Suppressed => {
            Ok(LearningResolveOutcome::Suppressed { canonical_id })
        }
    }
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
    let merged_dl_id = merge_learning_external_dl_id(&matches, norm_dl_id);
    let (canonical_id, eff_status, eff_promoted) = match resolve_learning_id_and_tombstone(
        tx,
        row,
        &resolved_incoming_id,
        merged_dl_id.as_deref(),
        &matches,
    )? {
            LearningResolveOutcome::Proceed {
                canonical_id,
                eff_status,
                eff_promoted,
            } => (canonical_id, eff_status, eff_promoted),
            LearningResolveOutcome::Suppressed { canonical_id } => {
                let migrated = if !matches.is_empty() {
                    converge_existing_learning_matches(tx, &matches, &canonical_id)?
                } else {
                    false
                };
                if let Some(t) = load_tombstone(tx, KIND_LEARNING, &canonical_id)? {
                    enforce_single_tombstone(tx, &t)?;
                }
                if migrated {
                    let survived = tx
                        .query_row("SELECT 1 FROM learnings WHERE id = ?1", [&canonical_id], |_| {
                            Ok(true)
                        })
                        .optional()?
                        .unwrap_or(false);
                    if survived {
                        return Ok(Some(canonical_id));
                    }
                }
                return Ok(None);
            }
        };
    if merge_lww && !matches.is_empty() {
        if let Some(early) = keep_winning_existing_learning(
            tx,
            &matches,
            &canonical_id,
            row,
            merged_dl_id.as_deref(),
        )? {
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
            canonical_id, row.scope_id, row.raw_scope_id, merged_dl_id.as_deref(), row.timestamp,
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
    dirty: &mut DirtyFts,
) -> Result<()> {
    let canon_id = resolve_learning_canonical_id(tx, id)?;
    let prior_live: Option<(String, String, String)> = tx
        .query_row(
            "SELECT COALESCE(external_dl_id, ''), status, promoted_memory_ids_json
             FROM learnings WHERE id = ?1",
            [&canon_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let existing_dl = prior_live.as_ref().map(|(dl, _, _)| dl.as_str()).unwrap_or("");
    let prev_tomb = load_tombstone(tx, KIND_LEARNING, &canon_id)?;
    let promoted_json = serde_json::to_string(promoted_memory_ids)?;
    upsert_tombstone(
        tx,
        &TombstoneUpsert {
            entity_kind: KIND_LEARNING, entity_id: &canon_id, natural_key: existing_dl,
            hlc_sort, source_op_id: &env.op_id, terminal_status: status,
            pruned_through_hlc: "", payload_json: &promoted_json, updated_at: "",
        },
    )?;
    let post_tomb = load_tombstone(tx, KIND_LEARNING, &canon_id)?;
    if let Some(ref t) = post_tomb {
        enforce_single_tombstone(tx, t)?;
    }
    let post_live: Option<(String, String)> = tx
        .query_row(
            "SELECT status, promoted_memory_ids_json FROM learnings WHERE id = ?1",
            [&canon_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let row_updated = prior_live
        .as_ref()
        .map(|(_, st, pm)| (st.as_str(), pm.as_str()))
        != post_live.as_ref().map(|(st, pm)| (st.as_str(), pm.as_str()));
    let tombstone_updated = prev_tomb
        .as_ref()
        .map(|t| (t.terminal_status.as_str(), t.payload_json.as_str()))
        != post_tomb
            .as_ref()
            .map(|t| (t.terminal_status.as_str(), t.payload_json.as_str()));
    let effective_status = post_live
        .as_ref()
        .map(|(st, _)| st.clone())
        .or_else(|| post_tomb.as_ref().map(|t| t.terminal_status.clone()))
        .unwrap_or_else(|| status.to_string());
    let changed = if prior_live.is_some() && post_live.is_some() {
        row_updated
    } else {
        row_updated || tombstone_updated
    };
    dirty.purge_plan.learning_outcomes.push(LearningMutationOutcome {
        op_id: env.op_id.clone(),
        requested_id: id.to_string(),
        canonical_id: canon_id,
        status: effective_status,
        row_updated,
        tombstone_updated,
        changed,
    });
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
            apply_learning_update_status(tx, env, id, status, promoted_memory_ids, hlc_sort, dirty)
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

#[cfg(test)]
mod learning_winner_oracle_tests {
    use super::*;
    use rusqlite::Connection;

    #[test]
    fn existing_learning_winner_order_is_total_and_ignores_tombstone_overlaid_status() {
        let base = ExistingLearningKey {
            id: "lrn_1".into(),
            raw_scope_id: "project:demo-alpha".into(),
            external_dl_id: "DL-1".into(),
            hlc_sort: "0001700000010000-00000000-ra".into(),
            timestamp: "2026-01-01T00:00:00Z".into(),
            source_workstream_id: "ws_1".into(),
            source_slug: "s1".into(),
            source_sections: "sec".into(),
            learning_type: "correction".into(),
            pattern_key: "pk".into(),
            summary: "sum".into(),
            details: "det".into(),
            why_reusable: "why".into(),
            suggested_targets_json: "[]".into(),
            related_files_json: "[]".into(),
            see_also: String::new(),
        };
        let mut diff_raw_scope = base.clone();
        diff_raw_scope.raw_scope_id = "project:demo-beta".into();
        let mut diff_ws = base.clone();
        diff_ws.source_workstream_id = "ws_2".into();
        assert_ne!(base.winner_order(), diff_raw_scope.winner_order());
        assert_ne!(base.winner_order(), diff_ws.winner_order());
        assert!(base.winner_order() < diff_raw_scope.winner_order());
        assert!(base.winner_order() < diff_ws.winner_order());

        // Verify keep_winning_existing_learning enforces KIND_LEARNING tombstone on surviving row
        // regardless of arrival order when tombstone HLC >= surviving row HLC (same HLC, lower tie-break).
        let row_hi = LearningUpsertRow {
            id: "lrn_a",
            scope_id: "project:demo-alpha",
            raw_scope_id: "project:demo-alpha",
            external_dl_id: Some("DL-ORACLE-1"),
            timestamp: "2026-01-01T00:00:02Z",
            source_workstream_id: None,
            source_slug: "s",
            source_sections: "",
            learning_type: "correction",
            pattern_key: "pk",
            summary: "winner",
            details: "d",
            why_reusable: "w",
            suggested_targets_json: "[]",
            related_files_json: "[]",
            see_also: "",
            status: "inbox",
            promoted_memory_ids_json: "[]",
            hlc_sort: "0001700000020000-00000000-rb",
            source_op_id: "op_2",
        };
        let row_lo_archived = LearningUpsertRow {
            id: "lrn_b",
            status: "archived",
            hlc_sort: "0001700000020000-00000000-rb",
            source_op_id: "op_1",
            summary: "loser",
            ..row_hi
        };
        for pair in [[&row_hi, &row_lo_archived], [&row_lo_archived, &row_hi]] {
            let mut conn = Connection::open_in_memory().unwrap();
            conn.execute_batch(crate::schema::SCHEMA_SQL).unwrap();
            let tx = conn.transaction().unwrap();
            upsert_learning_canonical(&tx, pair[0], true).unwrap();
            upsert_learning_canonical(&tx, pair[1], true).unwrap();
            let (surviving_id, surviving_summary, surviving_status): (String, String, String) = tx
                .query_row(
                    "SELECT id, summary, status FROM learnings WHERE external_dl_id = 'DL-ORACLE-1'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap();
            assert_eq!(surviving_id, "lrn_a");
            assert_eq!(surviving_summary, "winner");
            assert_eq!(
                surviving_status, "archived",
                "tombstone must be enforced on surviving winning learning row in both arrival orders"
            );
        }
    }

    #[test]
    fn three_way_learning_captures_preserve_external_dl_id_monotonically_across_all_permutations() {
        let base = LearningUpsertRow {
            id: "lrn_a",
            scope_id: "project:demo-alpha",
            raw_scope_id: "project:demo-alpha",
            external_dl_id: Some("DL-7"),
            timestamp: "2026-01-01T00:00:01Z",
            source_workstream_id: None,
            source_slug: "ws-alpha",
            source_sections: "",
            learning_type: "correction",
            pattern_key: "pk",
            summary: "capture_x",
            details: "d",
            why_reusable: "w",
            suggested_targets_json: "[]",
            related_files_json: "[]",
            see_also: "",
            status: "inbox",
            promoted_memory_ids_json: "[]",
            hlc_sort: "0001700000010000-00000000-ra",
            source_op_id: "op_1",
        };
        let cap_x = base;
        let cap_y = LearningUpsertRow {
            id: "lrn_a",
            external_dl_id: None,
            timestamp: "2026-01-01T00:00:03Z",
            summary: "capture_y_newest",
            hlc_sort: "0001700000030000-00000000-rc",
            source_op_id: "op_3",
            ..base
        };
        let cap_z = LearningUpsertRow {
            id: "lrn_b",
            external_dl_id: Some("DL-7"),
            timestamp: "2026-01-01T00:00:02Z",
            summary: "capture_z_mid",
            hlc_sort: "0001700000020000-00000000-rb",
            source_op_id: "op_2",
            ..base
        };
        let ops = [&cap_x, &cap_y, &cap_z];
        let perms = [
            [0, 1, 2],
            [0, 2, 1],
            [1, 0, 2],
            [1, 2, 0],
            [2, 0, 1],
            [2, 1, 0],
        ];
        for perm in perms {
            let mut conn = Connection::open_in_memory().unwrap();
            conn.execute_batch(crate::schema::SCHEMA_SQL).unwrap();
            let tx = conn.transaction().unwrap();
            for idx in perm {
                upsert_learning_canonical(&tx, ops[idx], true).unwrap();
            }
            let rows: Vec<(String, Option<String>, String)> = {
                let mut stmt = tx
                    .prepare("SELECT id, external_dl_id, summary FROM learnings ORDER BY id")
                    .unwrap();
                stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                    .unwrap()
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .unwrap()
            };
            assert_eq!(
                rows,
                vec![(
                    "lrn_a".to_string(),
                    Some("DL-7".to_string()),
                    "capture_y_newest".to_string()
                )],
                "perm {perm:?} diverged on learning identity/external_dl_id convergence"
            );
        }
    }
}
