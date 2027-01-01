//! Single semantic authority for Asset normalized causal total order `(version_rank, hlc_sort,
//! winner_op_id)`, canonical URI identity convergence (`asset_id_aliases`), and authoritative
//! in-tx mutation outcomes (`P1-05`, `B05-1..B05-6`).

use super::{
    attach_tombstone_natural_key, enforce_asset_tombstone_in_tx, filter_asset_row_by_tombstone,
    load_owned_asset_by, load_tombstone, load_tombstones_by_natural_key, map_string_col0,
    merge_asset_rows_canonical, migrate_tombstone_alias, EntityTombstone, OwnedAssetRow,
    KIND_ASSET, SELECT_OWNED_ASSET_BY_ID,
};
use anyhow::Result;
use kernel_core::models::compute_revision;
use rusqlite::{params, Connection, OptionalExtension, Transaction};

pub(crate) struct AssetRevisionFields<'a> {
    pub scope_id: &'a str,
    pub uri: &'a str,
    pub title: &'a str,
    pub description: &'a str,
    pub kind: &'a str,
    pub storage_mode: &'a str,
    pub source_url: &'a str,
    pub mount_name: &'a str,
    pub remote_prefix: &'a str,
    pub local_blob_sha256: &'a str,
    pub mime_type: &'a str,
    pub byte_size: i64,
    pub object_count: i64,
    pub etag: &'a str,
    pub current_version: &'a str,
    pub schema_json: &'a str,
    pub descriptor_json: &'a str,
    pub tags_json: &'a str,
    pub derived_from_json: &'a str,
    pub provenance_json: &'a str,
    pub verification_status: &'a str,
}

/// Single semantic authority for Asset CAS revision covering every mutable authoritative column
/// (`R13-P1-15`), shared by `apply_asset_upsert` and `reconcile_all_table_scopes`.
pub(crate) fn compute_asset_revision(f: &AssetRevisionFields<'_>) -> String {
    let byte_size_s = f.byte_size.to_string();
    let object_count_s = f.object_count.to_string();
    compute_revision(&[
        f.scope_id,
        f.uri,
        f.title,
        f.description,
        f.kind,
        f.storage_mode,
        f.source_url,
        f.mount_name,
        f.remote_prefix,
        f.local_blob_sha256,
        f.mime_type,
        &byte_size_s,
        &object_count_s,
        f.etag,
        f.current_version,
        f.schema_json,
        f.descriptor_json,
        f.tags_json,
        f.derived_from_json,
        f.provenance_json,
        f.verification_status,
    ])
}

pub(crate) fn recompute_asset_revisions_for_filter(
    tx: &Transaction<'_>,
    where_clause: &str,
    param: &str,
) -> rusqlite::Result<usize> {
    let sql = format!(
        "SELECT id, scope_id, uri, title, description, kind, storage_mode, source_url,
                mount_name, remote_prefix, local_blob_sha256, mime_type, byte_size, object_count,
                etag, current_version, schema_json, descriptor_json, tags_json, derived_from_json,
                provenance_json, verification_status
         FROM assets WHERE {}",
        where_clause
    );
    let rows: Vec<(String, String)> = {
        let mut stmt = tx.prepare(&sql)?;
        let mapped = stmt.query_map([param], |r| {
            let id: String = r.get(0)?;
            let scope_id: String = r.get(1)?;
            let uri: String = r.get(2)?;
            let title: String = r.get(3)?;
            let description: String = r.get(4)?;
            let kind: String = r.get(5)?;
            let storage_mode: String = r.get(6)?;
            let source_url: String = r.get(7)?;
            let mount_name: String = r.get(8)?;
            let remote_prefix: String = r.get(9)?;
            let local_blob_sha256: String = r.get(10)?;
            let mime_type: String = r.get(11)?;
            let byte_size: i64 = r.get(12)?;
            let object_count: i64 = r.get(13)?;
            let etag: String = r.get(14)?;
            let current_version: String = r.get(15)?;
            let schema_json: String = r.get(16)?;
            let descriptor_json: String = r.get(17)?;
            let tags_json: String = r.get(18)?;
            let derived_from_json: String = r.get(19)?;
            let provenance_json: String = r.get(20)?;
            let verification_status: String = r.get(21)?;
            let rev = compute_asset_revision(&AssetRevisionFields {
                scope_id: &scope_id,
                uri: &uri,
                title: &title,
                description: &description,
                kind: &kind,
                storage_mode: &storage_mode,
                source_url: &source_url,
                mount_name: &mount_name,
                remote_prefix: &remote_prefix,
                local_blob_sha256: &local_blob_sha256,
                mime_type: &mime_type,
                byte_size,
                object_count,
                etag: &etag,
                current_version: &current_version,
                schema_json: &schema_json,
                descriptor_json: &descriptor_json,
                tags_json: &tags_json,
                derived_from_json: &derived_from_json,
                provenance_json: &provenance_json,
                verification_status: &verification_status,
            });
            Ok((id, rev))
        })?;
        mapped.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut updated = 0usize;
    for (id, rev) in rows {
        updated += tx.execute("UPDATE assets SET revision = ?2 WHERE id = ?1", params![id, rev])?;
    }
    Ok(updated)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetMutationOutcome {
    pub op_id: String,
    pub requested_id: String,
    pub canonical_id: String,
    pub uri: String,
    pub revision: String,
    pub changed: bool,
}

fn alias_cycle_error(raw_id: &str, repeated: &str) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        0,
        rusqlite::types::Type::Text,
        Box::new(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("cycle detected in asset_id_aliases involving '{repeated}' (origin '{raw_id}')"),
        )),
    )
}

fn walk_alias_chain_conn(
    conn: &Connection,
    raw_id: &str,
    mut visited_out: Option<&mut Vec<String>>,
) -> rusqlite::Result<String> {
    let mut cur = raw_id.to_string();
    if let Some(ref mut out) = visited_out {
        out.push(cur.clone());
    }
    let mut visited: Option<std::collections::HashSet<String>> = None;
    let mut hops = 0usize;
    loop {
        let next = conn
            .query_row(
                "SELECT canonical_id FROM asset_id_aliases WHERE alias_id = ?1",
                [&cur],
                map_string_col0,
            )
            .optional()?;
        match next {
            None => return Ok(cur),
            Some(n) if n == cur => return Ok(cur),
            Some(n) => {
                hops += 1;
                if hops > 1 {
                    let set = visited.get_or_insert_with(|| {
                        let mut s = std::collections::HashSet::with_capacity(4);
                        s.insert(raw_id.to_string());
                        s.insert(cur.clone());
                        s
                    });
                    if !set.insert(n.clone()) {
                        return Err(alias_cycle_error(raw_id, &n));
                    }
                }
                if let Some(ref mut out) = visited_out {
                    out.push(n.clone());
                }
                cur = n;
            }
        }
    }
}

pub(crate) fn resolve_asset_canonical_id_conn(
    conn: &Connection,
    raw_id: &str,
) -> rusqlite::Result<String> {
    walk_alias_chain_conn(conn, raw_id, None)
}

pub(crate) fn resolve_asset_canonical_id(
    tx: &Transaction<'_>,
    raw_id: &str,
) -> rusqlite::Result<String> {
    walk_alias_chain_conn(tx, raw_id, None)
}

/// Walk the alias chain from `raw_id`, pushing every visited node (including intermediate hops)
/// into `out` and returning the terminal canonical ID while failing closed on cycles.
fn collect_alias_walk(
    tx: &Transaction<'_>,
    raw_id: &str,
    out: &mut Vec<String>,
) -> rusqlite::Result<String> {
    walk_alias_chain_conn(tx, raw_id, Some(out))
}

pub(crate) fn record_asset_alias(
    tx: &Transaction<'_>,
    losing: &str,
    canonical: &str,
) -> rusqlite::Result<()> {
    if losing == canonical {
        return Ok(());
    }
    tx.execute(
        "INSERT OR REPLACE INTO asset_id_aliases(alias_id, canonical_id) VALUES (?1, ?2)",
        params![losing, canonical],
    )?;
    tx.execute(
        "UPDATE asset_id_aliases SET canonical_id = ?2 WHERE canonical_id = ?1",
        params![losing, canonical],
    )?;
    // Ensure the chosen canonical root has no stale outgoing edge (e.g. from a non-minimal legacy
    // chain `A -> B -> C` re-rooted onto `A`) and eliminate any self-loop rows.
    tx.execute(
        "DELETE FROM asset_id_aliases WHERE alias_id = ?1 OR alias_id = canonical_id",
        [canonical],
    )?;
    tx.execute(
        "UPDATE hydrated_cache_entries SET asset_id = ?2 WHERE asset_id = ?1",
        params![losing, canonical],
    )?;
    migrate_tombstone_alias(tx, KIND_ASSET, losing, canonical)?;
    Ok(())
}

/// Single semantic authority for folding or rekeying a live `assets` row from `losing` onto
/// `canon` without violating `PRIMARY KEY(id)` or `UNIQUE(uri)`: loads both rows, merges in
/// memory when both exist, deletes `losing` FIRST, then updates `canon` in place.
pub(crate) fn merge_or_rekey_asset_row_in_tx(
    tx: &Transaction<'_>,
    losing: &str,
    canon: &str,
) -> Result<()> {
    if losing == canon {
        return Ok(());
    }
    let Some(losing_row) = load_owned_asset_by(tx, SELECT_OWNED_ASSET_BY_ID, losing)? else {
        return Ok(());
    };
    if let Some(canon_row) = load_owned_asset_by(tx, SELECT_OWNED_ASSET_BY_ID, canon)? {
        let mut merged = merge_asset_rows_canonical(&canon_row, &losing_row)?;
        merged.id = canon.to_string();
        tx.execute("DELETE FROM assets WHERE id = ?1", [losing])?;
        update_owned_asset_row_in_place(tx, canon, canon, &merged)?;
    } else {
        tx.execute(
            "UPDATE assets SET id = ?2 WHERE id = ?1",
            params![losing, canon],
        )?;
    }
    Ok(())
}

fn insert_owned_asset_row(tx: &Transaction<'_>, row: &OwnedAssetRow) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO assets(
            id, scope_id, raw_scope_id, uri, title, description, kind, storage_mode, source_url,
            mount_name, remote_prefix, local_blob_sha256, mime_type, byte_size, object_count,
            etag, schema_json, descriptor_json, current_version, tags_json, derived_from_json,
            provenance_json, verification_status, revision, version_rank, hlc_sort, winner_op_id,
            created_at, updated_at, deleted
         ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15,
            ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30
         )",
        params![
            row.id, row.scope_id, row.raw_scope_id, row.uri, row.title, row.description, row.kind,
            row.storage_mode, row.source_url, row.mount_name, row.remote_prefix,
            row.local_blob_sha256, row.mime_type, row.byte_size, row.object_count, row.etag,
            row.schema_json, row.descriptor_json, row.current_version, row.tags_json,
            row.derived_from_json, row.provenance_json, row.verification_status, row.revision,
            row.version_rank, row.hlc_sort, row.winner_op_id, row.created_at, row.updated_at,
            row.deleted,
        ],
    )?;
    Ok(())
}

pub(crate) fn update_owned_asset_row_in_place(
    tx: &Transaction<'_>,
    target_id: &str,
    canonical_id: &str,
    row: &OwnedAssetRow,
) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE assets SET
            id = ?1, scope_id = ?2, raw_scope_id = ?3, uri = ?4, title = ?5, description = ?6,
            kind = ?7, storage_mode = ?8, source_url = ?9, mount_name = ?10, remote_prefix = ?11,
            local_blob_sha256 = ?12, mime_type = ?13, byte_size = ?14, object_count = ?15,
            etag = ?16, schema_json = ?17, descriptor_json = ?18, current_version = ?19,
            tags_json = ?20, derived_from_json = ?21, provenance_json = ?22,
            verification_status = ?23, revision = ?24, version_rank = ?25, hlc_sort = ?26,
            winner_op_id = ?27, created_at = ?28, updated_at = ?29, deleted = ?30
         WHERE id = ?31",
        params![
            canonical_id, row.scope_id, row.raw_scope_id, row.uri, row.title, row.description,
            row.kind, row.storage_mode, row.source_url, row.mount_name, row.remote_prefix,
            row.local_blob_sha256, row.mime_type, row.byte_size, row.object_count, row.etag,
            row.schema_json, row.descriptor_json, row.current_version, row.tags_json,
            row.derived_from_json, row.provenance_json, row.verification_status, row.revision,
            row.version_rank, row.hlc_sort, row.winner_op_id, row.created_at, row.updated_at,
            row.deleted, target_id,
        ],
    )?;
    Ok(())
}

fn min_str<'a>(a: &'a str, b: &'a str) -> &'a str {
    if a <= b {
        a
    } else {
        b
    }
}

fn apply_same_id_asset_update(
    tx: &Transaction<'_>,
    op_id: &str,
    cur: &OwnedAssetRow,
    row: &OwnedAssetRow,
    asset_tomb: Option<&EntityTombstone>,
    merge_lww: bool,
) -> Result<AssetMutationOutcome> {
    let mut incoming_owned = row.clone();
    incoming_owned.id = cur.id.clone();
    let mut merged = if merge_lww {
        merge_asset_rows_canonical(cur, &incoming_owned)?
    } else {
        incoming_owned.created_at = min_str(&cur.created_at, &incoming_owned.created_at).to_string();
        incoming_owned
    };
    merged.id = cur.id.clone();
    if let Some(t) = asset_tomb {
        if !t.updated_at.is_empty() {
            merged.created_at = t.updated_at.clone();
        }
        let _ = filter_asset_row_by_tombstone(&mut merged, t)?;
    }

    if !merge_lww || merged != *cur {
        update_owned_asset_row_in_place(tx, &cur.id, &cur.id, &merged)?;
    }
    let changed = !merge_lww
        || merged.revision != cur.revision
        || merged.hlc_sort != cur.hlc_sort
        || merged.winner_op_id != cur.winner_op_id;
    Ok(AssetMutationOutcome {
        op_id: op_id.to_string(),
        requested_id: row.id.clone(),
        canonical_id: cur.id.clone(),
        uri: merged.uri,
        revision: merged.revision,
        changed,
    })
}

fn converge_asset_uri_tombstone_class(
    tx: &Transaction<'_>,
    incoming_id: &str,
    uri: &str,
) -> Result<(String, Option<EntityTombstone>, bool)> {
    attach_tombstone_natural_key(tx, KIND_ASSET, incoming_id, uri)?;
    let mut raw_ids: Vec<String> = vec![incoming_id.to_string()];
    if let Some(live_id) = tx
        .query_row("SELECT id FROM assets WHERE uri = ?1 LIMIT 1", [uri], map_string_col0)
        .optional()?
    {
        raw_ids.push(live_id);
    }
    for t in load_tombstones_by_natural_key(tx, KIND_ASSET, uri)? {
        raw_ids.push(t.entity_id);
    }
    let mut class_ids: Vec<String> = Vec::with_capacity(raw_ids.len() * 2);
    for id in raw_ids {
        let _ = collect_alias_walk(tx, &id, &mut class_ids)?;
    }
    class_ids.sort();
    class_ids.dedup();
    let canonical = class_ids[0].clone();

    let mut live_rows: Vec<OwnedAssetRow> = Vec::new();
    let mut canon_has_live = false;
    for cid in &class_ids {
        if let Some(r) = load_owned_asset_by(tx, SELECT_OWNED_ASSET_BY_ID, cid)? {
            if r.id == canonical {
                canon_has_live = true;
            }
            live_rows.push(r);
        }
    }

    for other_id in &class_ids[1..] {
        record_asset_alias(tx, other_id, &canonical)?;
    }

    // Safe delete-before-update convergence: when multiple live rows exist across the merged
    // equivalence class (e.g. `X/u` and `Y/v`), fold them in memory first, DELETE all losing
    // live rows BEFORE updating/inserting `canonical` so SQLite `UNIQUE(uri)` is never violated
    // even when a non-canonical row holds the winning URI.
    let mut mutated_live = false;
    if live_rows.len() > 1 {
        let mut iter = live_rows.into_iter();
        let mut merged = iter.next().expect("live_rows has at least two rows");
        for next_row in iter {
            merged = merge_asset_rows_canonical(&merged, &next_row)?;
        }
        merged.id = canonical.clone();
        for other_id in &class_ids[1..] {
            tx.execute("DELETE FROM assets WHERE id = ?1", [other_id])?;
        }
        if canon_has_live {
            update_owned_asset_row_in_place(tx, &canonical, &canonical, &merged)?;
        } else {
            insert_owned_asset_row(tx, &merged)?;
        }
        mutated_live = true;
    } else if let Some(only) = live_rows.into_iter().next() {
        if only.id != canonical {
            tx.execute(
                "UPDATE assets SET id = ?2 WHERE id = ?1",
                params![&only.id, &canonical],
            )?;
        }
    }

    attach_tombstone_natural_key(tx, KIND_ASSET, &canonical, uri)?;
    let tomb = load_tombstone(tx, KIND_ASSET, &canonical)?;
    if let Some(ref t) = tomb {
        enforce_asset_tombstone_in_tx(tx, t)?;
    }
    Ok((canonical, tomb, mutated_live))
}

fn insert_new_asset_row(
    tx: &Transaction<'_>,
    op_id: &str,
    incoming_id: &str,
    eff_row_created: &str,
    row: &OwnedAssetRow,
    tomb_ref: Option<&EntityTombstone>,
) -> Result<AssetMutationOutcome> {
    let mut owned = row.clone();
    owned.id = incoming_id.to_string();
    owned.created_at = eff_row_created.to_string();
    if let Some(t) = tomb_ref {
        let _ = filter_asset_row_by_tombstone(&mut owned, t)?;
    }
    insert_owned_asset_row(tx, &owned)?;
    Ok(AssetMutationOutcome {
        op_id: op_id.to_string(),
        requested_id: row.id.clone(),
        canonical_id: incoming_id.to_string(),
        uri: owned.uri,
        revision: owned.revision,
        changed: true,
    })
}

/// Guard against stale historical renames (`A03`): when `resolved_id` already has a causally
/// newer live row at a DIFFERENT URI (`cur_id.uri != row.uri && inc_key < cur_id.order_key()`),
/// the incoming op predates `resolved_id` moving away from `row.uri`. It MUST NOT alias or merge
/// whatever unrelated entity now occupies `row.uri`; it only reconciles against `cur_id` itself.
fn try_apply_stale_rename_same_id(
    tx: &Transaction<'_>,
    op_id: &str,
    resolved_id: &str,
    row: &OwnedAssetRow,
) -> Result<Option<AssetMutationOutcome>> {
    let Some(cur_id) = load_owned_asset_by(tx, SELECT_OWNED_ASSET_BY_ID, resolved_id)? else {
        return Ok(None);
    };
    if cur_id.uri == row.uri || row.order_key() >= cur_id.order_key() {
        return Ok(None);
    }
    // Preserve deterministic MIN-semilattice tombstone natural_key enrichment for `resolved_id`
    // ONLY when `row.uri` is not claimed by another live asset or tombstone, so an unrelated
    // entity occupying `row.uri` can never be poisoned into aliasing with `resolved_id`.
    let uri_claimed_by_other = tx
        .query_row(
            "SELECT 1 FROM assets WHERE uri = ?1 AND id != ?2 LIMIT 1",
            params![&row.uri, resolved_id],
            |_| Ok(()),
        )
        .optional()?
        .is_some()
        || load_tombstones_by_natural_key(tx, KIND_ASSET, &row.uri)?
            .iter()
            .any(|t| t.entity_id != resolved_id);
    if !uri_claimed_by_other {
        attach_tombstone_natural_key(tx, KIND_ASSET, resolved_id, &row.uri)?;
    }
    let cur_tomb = load_tombstone(tx, KIND_ASSET, resolved_id)?;
    if cur_tomb
        .as_ref()
        .is_some_and(|t| row.order_key() <= (1, t.hlc_sort.as_str(), t.source_op_id.as_str()))
    {
        return Ok(Some(AssetMutationOutcome {
            op_id: op_id.to_string(),
            requested_id: row.id.clone(),
            canonical_id: resolved_id.to_string(),
            uri: cur_id.uri,
            revision: cur_id.revision,
            changed: false,
        }));
    }
    let out = apply_same_id_asset_update(tx, op_id, &cur_id, row, cur_tomb.as_ref(), true)?;
    Ok(Some(out))
}

/// Single authoritative Asset upsert & convergence transition shared by incremental OpLog apply
/// and snapshot restore/merge. Uses per-row normalized total order `(version_rank, hlc_sort,
/// winner_op_id)` and deterministic `min(id)` canonicalization on natural-key (`uri`) collisions.
pub(crate) fn upsert_asset_canonical(
    tx: &Transaction<'_>,
    op_id: &str,
    row: &OwnedAssetRow,
    merge_lww: bool,
) -> Result<AssetMutationOutcome> {
    let resolved_id = resolve_asset_canonical_id(tx, &row.id)?;
    if merge_lww {
        if let Some(stale_out) = try_apply_stale_rename_same_id(tx, op_id, &resolved_id, row)? {
            return Ok(stale_out);
        }
    }
    let inc_key = row.order_key();
    let (incoming_id, asset_tomb, class_mutated) =
        converge_asset_uri_tombstone_class(tx, &resolved_id, &row.uri)?;
    if asset_tomb
        .as_ref()
        .is_some_and(|t| inc_key <= (1, t.hlc_sort.as_str(), t.source_op_id.as_str()))
    {
        return Ok(AssetMutationOutcome {
            op_id: op_id.to_string(),
            requested_id: row.id.clone(),
            canonical_id: incoming_id,
            uri: row.uri.clone(),
            revision: String::new(),
            changed: false,
        });
    }
    let eff_row_created = asset_tomb
        .as_ref()
        .map(|t| t.updated_at.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(&row.created_at);
    let tomb_ref = asset_tomb.as_ref();
    let mut out = match load_owned_asset_by(tx, SELECT_OWNED_ASSET_BY_ID, &incoming_id)? {
        None => insert_new_asset_row(tx, op_id, &incoming_id, eff_row_created, row, tomb_ref)?,
        Some(cur) => apply_same_id_asset_update(tx, op_id, &cur, row, tomb_ref, merge_lww)?,
    };
    if class_mutated {
        out.changed = true;
    }
    Ok(out)
}
