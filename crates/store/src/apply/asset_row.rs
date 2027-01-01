//! Authoritative `OwnedAssetRow` persistence adapter bridging SQLite rows with the pure
//! `crate::dataset` typed state machine (`decode -> join / prune -> total HeadProjection`)
//! and deletion-epoch tombstone enforcement (`Wave 2B`).

use super::asset::{
    compute_asset_revision, update_owned_asset_row_in_place, AssetRevisionFields,
};
use super::tombstone::EntityTombstone;
use crate::dataset::codec::decode_dataset_content_state;
use crate::dataset::projection::{
    project_content_state, CanonicalAssetProjection, HeadProjection, RowMetaSlice,
};
use anyhow::{Context, Result};
use rusqlite::{params, OptionalExtension, Transaction};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OwnedAssetRow {
    pub id: String,
    pub scope_id: String,
    pub raw_scope_id: String,
    pub uri: String,
    pub title: String,
    pub description: String,
    pub kind: String,
    pub storage_mode: String,
    pub source_url: String,
    pub mount_name: String,
    pub remote_prefix: String,
    pub local_blob_sha256: String,
    pub mime_type: String,
    pub byte_size: i64,
    pub object_count: i64,
    pub etag: String,
    pub schema_json: String,
    pub descriptor_json: String,
    pub current_version: String,
    pub tags_json: String,
    pub derived_from_json: String,
    pub provenance_json: String,
    pub verification_status: String,
    pub revision: String,
    pub version_rank: i64,
    pub hlc_sort: String,
    pub winner_op_id: String,
    pub created_at: String,
    pub updated_at: String,
    pub deleted: i64,
}

impl OwnedAssetRow {
    pub(crate) fn order_key(&self) -> (i64, &str, &str) {
        (self.version_rank, &self.hlc_sort, &self.winner_op_id)
    }

    pub(crate) fn recompute_revision(&mut self) {
        self.revision = compute_asset_revision(&AssetRevisionFields {
            scope_id: &self.scope_id,
            uri: &self.uri,
            title: &self.title,
            description: &self.description,
            kind: &self.kind,
            storage_mode: &self.storage_mode,
            source_url: &self.source_url,
            mount_name: &self.mount_name,
            remote_prefix: &self.remote_prefix,
            local_blob_sha256: &self.local_blob_sha256,
            mime_type: &self.mime_type,
            byte_size: self.byte_size,
            object_count: self.object_count,
            etag: &self.etag,
            current_version: &self.current_version,
            schema_json: &self.schema_json,
            descriptor_json: &self.descriptor_json,
            tags_json: &self.tags_json,
            derived_from_json: &self.derived_from_json,
            provenance_json: &self.provenance_json,
            verification_status: &self.verification_status,
        });
    }

    fn as_meta_slice(&self) -> RowMetaSlice<'_> {
        RowMetaSlice {
            uri: &self.uri,
            verification_status: &self.verification_status,
            provenance_json: &self.provenance_json,
        }
    }
}

pub(crate) fn load_owned_asset_by(
    tx: &Transaction<'_>,
    sql: &str,
    param: &str,
) -> rusqlite::Result<Option<OwnedAssetRow>> {
    let mut stmt = tx.prepare_cached(sql)?;
    stmt.query_row([param], |r| {
        Ok(OwnedAssetRow {
            id: r.get(0)?,
            scope_id: r.get(1)?,
            raw_scope_id: r.get(2)?,
            uri: r.get(3)?,
            title: r.get(4)?,
            description: r.get(5)?,
            kind: r.get(6)?,
            storage_mode: r.get(7)?,
            source_url: r.get(8)?,
            mount_name: r.get(9)?,
            remote_prefix: r.get(10)?,
            local_blob_sha256: r.get(11)?,
            mime_type: r.get(12)?,
            byte_size: r.get(13)?,
            object_count: r.get(14)?,
            etag: r.get(15)?,
            schema_json: r.get(16)?,
            descriptor_json: r.get(17)?,
            current_version: r.get(18)?,
            tags_json: r.get(19)?,
            derived_from_json: r.get(20)?,
            provenance_json: r.get(21)?,
            verification_status: r.get(22)?,
            revision: r.get(23)?,
            version_rank: r.get(24)?,
            hlc_sort: r.get(25)?,
            winner_op_id: r.get(26)?,
            created_at: r.get(27)?,
            updated_at: r.get(28)?,
            deleted: r.get(29)?,
        })
    })
    .optional()
}

pub(crate) const SELECT_OWNED_ASSET_BY_ID: &str =
    "SELECT id, scope_id, raw_scope_id, uri, title, description, kind, storage_mode, source_url,
            mount_name, remote_prefix, local_blob_sha256, mime_type, byte_size, object_count,
            etag, schema_json, descriptor_json, current_version, tags_json, derived_from_json,
            provenance_json, verification_status, revision, version_rank, hlc_sort, winner_op_id,
            created_at, updated_at, deleted
     FROM assets WHERE id = ?1 LIMIT 1";

/// Exhaustive, field-by-field application of [`CanonicalAssetProjection`] onto `row`.
/// No `..` rest pattern: adding any field to [`HeadProjection`] fails compilation here.
fn apply_canonical_projection(row: &mut OwnedAssetRow, proj: CanonicalAssetProjection) {
    let CanonicalAssetProjection {
        columns:
            HeadProjection {
                kind,
                storage_mode,
                mime_type,
                current_version,
                local_blob_sha256,
                byte_size,
                etag,
                remote_prefix,
                source_url,
                mount_name,
                schema_json,
                verification_status,
            },
        provenance_json,
    } = proj;
    row.kind = kind;
    row.storage_mode = storage_mode;
    row.mime_type = mime_type;
    row.current_version = current_version;
    row.local_blob_sha256 = local_blob_sha256;
    row.byte_size = byte_size;
    row.etag = etag;
    row.remote_prefix = remote_prefix;
    row.source_url = source_url;
    row.mount_name = mount_name;
    row.schema_json = schema_json;
    row.verification_status = verification_status;
    row.provenance_json = provenance_json;
    row.recompute_revision();
}

fn find_legacy_head_entry_mut(
    prov_val: &mut Value,
) -> Option<&mut serde_json::Map<String, Value>> {
    let prov_obj = prov_val.as_object_mut()?;
    let head_pid = prov_obj
        .get("head_publication_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let versions = prov_obj.get_mut("versions").and_then(Value::as_array_mut)?;
    let target_idx = if let Some(hpid) = head_pid.as_deref() {
        let mut matched: Option<usize> = None;
        for (idx, v) in versions.iter().enumerate() {
            if v.get("publication_id")
                .and_then(Value::as_str)
                .map(str::trim)
                == Some(hpid)
            {
                if matched.is_some() {
                    // Ambiguous duplicate head_publication_id: do not hydrate based on array order.
                    return None;
                }
                matched = Some(idx);
            }
        }
        matched
    } else if versions.len() == 1 {
        Some(0)
    } else {
        None
    };
    target_idx.and_then(|i| versions[i].as_object_mut())
}

/// Deterministic single-row legacy ingress hydration: when a legacy wire `AssetUpsert` or
/// snapshot row has an unambiguous head entry in `provenance.versions[]` whose `local_blob_sha256`
/// / `version` / `byte_size` / `mime_type` / `schema` were omitted from the entry and supplied on
/// the incoming op's own top-level columns, materialize them onto that entry ONCE before decode.
/// Never invoked during `merge_asset_rows_canonical`, preserving strict join associativity.
fn hydrate_legacy_head_from_incoming_row(prov_val: &mut Value, row: &OwnedAssetRow) {
    if row.storage_mode != "managed" || crate::dataset::DatasetKind::parse(&row.kind).is_none() {
        return;
    }
    let Some(entry) = find_legacy_head_entry_mut(prov_val) else {
        return;
    };
    let non_empty = |m: &serde_json::Map<String, Value>, k: &str| {
        m.get(k)
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
    };
    if !non_empty(entry, "blake3")
        && !non_empty(entry, "local_blob_sha256")
        && !row.local_blob_sha256.trim().is_empty()
    {
        entry.insert(
            "local_blob_sha256".into(),
            Value::String(row.local_blob_sha256.trim().to_string()),
        );
    }
    if !non_empty(entry, "version") && !row.current_version.trim().is_empty() {
        entry.insert(
            "version".into(),
            Value::String(row.current_version.trim().to_string()),
        );
    }
    if !entry.get("byte_size").and_then(Value::as_i64).is_some_and(|n| n > 0) && row.byte_size > 0 {
        entry.insert("byte_size".into(), serde_json::json!(row.byte_size));
    }
    if !non_empty(entry, "mime_type") && !row.mime_type.trim().is_empty() {
        entry.insert(
            "mime_type".into(),
            Value::String(row.mime_type.trim().to_string()),
        );
    }
    let has_schema = entry.get("schema").and_then(Value::as_object).is_some_and(|m| !m.is_empty());
    if !has_schema {
        if let Ok(Value::Object(m)) = serde_json::from_str::<Value>(&row.schema_json) {
            if !m.is_empty() {
                entry.insert("schema".into(), Value::Object(m));
            }
        }
    }
}

/// Strict incoming wire canonicalization shared by incremental OpLog apply (`apply_asset_upsert`)
/// and snapshot restore/merge (`apply_asset_snap`): decodes wire provenance into
/// `AssetContentState` without re-stamping clocks and applies the single total [`HeadProjection`].
pub(crate) fn canonicalize_incoming_asset_row(row: &mut OwnedAssetRow) -> Result<()> {
    let mut prov_val: Value = serde_json::from_str(&row.provenance_json)
        .with_context(|| format!("invalid JSON in asset '{}' provenance_json", row.uri))?;
    hydrate_legacy_head_from_incoming_row(&mut prov_val, row);
    if let Ok(updated) = serde_json::to_string(&prov_val) {
        row.provenance_json = updated;
    }
    let state = decode_dataset_content_state(&prov_val, &row.kind, &row.storage_mode)?;
    let meta = row.as_meta_slice();
    if let Some(proj) = project_content_state(&state, &meta)? {
        apply_canonical_projection(row, proj);
    }
    Ok(())
}

/// Canonical commutative, associative, idempotent join of two Asset rows sharing the same entity.
/// Used identically across incremental OpLog apply, snapshot restore/merge, and alias convergence.
pub(crate) fn merge_asset_rows_canonical(
    a: &OwnedAssetRow,
    b: &OwnedAssetRow,
) -> Result<OwnedAssetRow> {
    let (meta_win, meta_lose) =
        if (a.order_key(), a.id.as_str()) >= (b.order_key(), b.id.as_str()) {
            (a, b)
        } else {
            (b, a)
        };
    let min_created = if a.created_at <= b.created_at {
        a.created_at.clone()
    } else {
        b.created_at.clone()
    };

    let prov_win: Value = serde_json::from_str(&meta_win.provenance_json)
        .with_context(|| format!("invalid JSON in asset '{}' provenance_json", meta_win.uri))?;
    let prov_lose: Value = serde_json::from_str(&meta_lose.provenance_json)
        .with_context(|| format!("invalid JSON in asset '{}' provenance_json", meta_lose.uri))?;

    let state_win =
        decode_dataset_content_state(&prov_win, &meta_win.kind, &meta_win.storage_mode)?;
    let state_lose =
        decode_dataset_content_state(&prov_lose, &meta_lose.kind, &meta_lose.storage_mode)?;
    let joined_state = state_win.join(&state_lose);

    let mut merged = meta_win.clone();
    merged.created_at = min_created;
    // Closed join homomorphism: whenever either input carries versioned managed dataset state,
    // `joined_state` is versioned (`Empty` or `Published`) and MUST be projected onto `merged`
    // (normalizing `storage_mode = "managed"` and canonical `DatasetKind`) so `(A ⊔ B) ⊔ C == A ⊔ (B ⊔ C)`
    // even across mixed `managed`/`Other` rows. When both inputs are `Other`, `project_content_state`
    // returns `Ok(None)`, preserving unmanaged/reference rows untouched.
    if let Some(proj) = project_content_state(&joined_state, &meta_win.as_meta_slice())? {
        apply_canonical_projection(&mut merged, proj);
    }
    Ok(merged)
}

/// Prune any publications created on or before `tomb` (`(hlc_sort, op_id) <= (tomb.hlc_sort,
/// tomb.source_op_id)`) so `A -> D -> B`, `A -> B -> D`, and snapshot merges converge identically
/// without resurrecting pre-delete publications (`P0-01`).
pub(crate) fn filter_asset_row_by_tombstone(
    row: &mut OwnedAssetRow,
    tomb: &EntityTombstone,
) -> Result<bool> {
    if tomb.hlc_sort.is_empty() {
        return Ok(false);
    }
    let prov_val: Value = serde_json::from_str(&row.provenance_json)
        .with_context(|| format!("invalid JSON in asset '{}' provenance_json", row.uri))?;
    let state = decode_dataset_content_state(&prov_val, &row.kind, &row.storage_mode)?;
    let (pruned_state, pruned_any) = state.prune_through(&tomb.hlc_sort, &tomb.source_op_id);
    if !pruned_any {
        return Ok(false);
    }
    let meta = row.as_meta_slice();
    if let Some(proj) = project_content_state(&pruned_state, &meta)? {
        apply_canonical_projection(row, proj);
    }
    Ok(true)
}

/// Single semantic authority for enforcing an Asset tombstone against `assets` rows: deletes
/// rows at or before the tombstone epoch, anchors `created_at` on surviving recreated rows, and
/// prunes pre-delete publications from surviving `provenance.versions[]` (`P0-01`).
pub(crate) fn enforce_asset_tombstone_in_tx(
    tx: &Transaction<'_>,
    t: &EntityTombstone,
) -> Result<()> {
    let deleted = {
        let mut stmt = tx.prepare_cached(
            "DELETE FROM assets WHERE id = ?1 AND (version_rank, hlc_sort, winner_op_id) <= (1, ?2, ?3)",
        )?;
        stmt.execute(params![&t.entity_id, &t.hlc_sort, &t.source_op_id])?
    };
    if deleted > 0 {
        return Ok(());
    }
    let Some(mut cur) = load_owned_asset_by(tx, SELECT_OWNED_ASSET_BY_ID, &t.entity_id)? else {
        return Ok(());
    };
    if cur.order_key() <= (1, t.hlc_sort.as_str(), t.source_op_id.as_str()) {
        return Ok(());
    }
    let mut changed = false;
    if !t.updated_at.is_empty() && cur.created_at != t.updated_at {
        cur.created_at = t.updated_at.clone();
        changed = true;
    }
    if filter_asset_row_by_tombstone(&mut cur, t)? {
        changed = true;
    }
    if changed {
        update_owned_asset_row_in_place(tx, &cur.id, &cur.id, &cur)?;
    }
    Ok(())
}
