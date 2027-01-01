//! Strict typed `DatasetProvenance` / `PublicationWireEntry` codec and producer-side
//! finalization hook bridging `OpPayload::AssetUpsert` / `AssetSnapRow` / `AssetRecord`
//! JSON provenance and the strongly typed [`AssetContentState`].

use super::types::{
    AssetContentState, CrystallizedLineage, DatasetKind, PublicationFacts, PublicationId,
    PublicationOrigin, PublicationSet, PublicationVerification, RankedLocation, VersionLabel,
};
use anyhow::{anyhow, bail, Context, Result};
use kernel_core::ops::OpPayload;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

/// Strict canonical wire representation of a single managed dataset publication inside
/// `AssetUpsert.provenance.versions[]`.
#[derive(Deserialize)]
pub struct PublicationWireEntry {
    pub publication_id: String,
    #[serde(default)]
    pub parent_publication_id: Option<String>,
    #[serde(default)]
    pub resolved_publication_ids: Vec<String>,
    #[serde(default)]
    pub version: Option<String>,
    pub kind: String,
    #[serde(default)]
    pub mime_type: Option<String>,
    #[serde(default)]
    pub blake3: Option<String>,
    #[serde(default)]
    pub local_blob_sha256: Option<String>,
    #[serde(default)]
    pub byte_size: Option<i64>,
    #[serde(default)]
    pub row_count: Option<Value>,
    #[serde(default)]
    pub columns: Option<Value>,
    #[serde(default)]
    pub schema: Option<Value>,
    #[serde(default)]
    pub catalog_sql_table: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    pub hlc_sort: String,
    #[serde(default)]
    pub op_id: Option<String>,
    #[serde(default)]
    pub replica_id: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub object_key: Option<String>,
    #[serde(default)]
    pub source_url: Option<String>,
    #[serde(default)]
    pub mount_name: Option<String>,
    #[serde(default)]
    pub encrypted: bool,
    #[serde(default)]
    pub location_hlc_sort: Option<String>,
    #[serde(default)]
    pub verification_status: Option<String>,
    #[serde(default)]
    pub verification_hlc_sort: Option<String>,
    #[serde(default)]
    pub assertions: Option<Value>,
    #[serde(default)]
    pub sql: Option<String>,
    #[serde(default)]
    pub recipe_uri: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Strict canonical wire representation of a managed dataset's `provenance` JSON object.
#[derive(Deserialize)]
pub struct DatasetProvenance {
    pub versions: Vec<PublicationWireEntry>,
    #[serde(default)]
    pub resolved_conflict_ids: Vec<String>,
    #[serde(default)]
    pub resolved_conflict_watermarks: BTreeMap<String, String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

fn non_empty_trimmed_opt(val: Option<&String>) -> Option<&str> {
    val.map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn obj_str_trimmed<'a>(obj: &'a Map<String, Value>, key: &str) -> &'a str {
    obj.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
}

pub(crate) const UNWATERMARKED_ACK_INFINITY_MARKER: &str = "*";

fn decode_ack_watermarks(
    raw: &BTreeMap<String, String>,
) -> Result<(BTreeMap<PublicationId, (String, String)>, BTreeSet<PublicationId>)> {
    let mut out: BTreeMap<PublicationId, (String, String)> = BTreeMap::new();
    let mut infinity_acks: BTreeSet<PublicationId> = BTreeSet::new();
    for (raw_tok, raw_wm) in raw {
        let pid = PublicationId::new(raw_tok).ok_or_else(|| {
            anyhow!(
                "invalid publication_id '{}' in resolved_conflict_watermarks",
                raw_tok
            )
        })?;
        if raw_wm.trim() == UNWATERMARKED_ACK_INFINITY_MARKER {
            infinity_acks.insert(pid.clone());
            out.remove(&pid);
            continue;
        }
        let (hlc, op) = raw_wm.split_once('|').unwrap_or((raw_wm.as_str(), ""));
        let hlc_t = hlc.trim();
        if hlc_t.is_empty() {
            bail!(
                "empty HLC watermark for resolved publication '{}' in resolved_conflict_watermarks",
                pid
            );
        }
        if infinity_acks.contains(&pid) {
            continue;
        }
        let next_wm = (hlc_t.to_string(), op.trim().to_string());
        match out.get_mut(&pid) {
            Some(prev) => {
                if (next_wm.0.as_str(), next_wm.1.as_str()) > (prev.0.as_str(), prev.1.as_str()) {
                    *prev = next_wm;
                }
            }
            None => {
                out.insert(pid, next_wm);
            }
        }
    }
    Ok((out, infinity_acks))
}

fn decode_entry_identities(
    entry: &PublicationWireEntry,
) -> Result<(PublicationId, Option<PublicationId>, BTreeSet<PublicationId>, DatasetKind)> {
    if entry.extra.contains_key("remote_key") {
        bail!("legacy alias 'remote_key' is not allowed in dataset publication; use 'object_key'");
    }
    let id = PublicationId::new(&entry.publication_id).ok_or_else(|| {
        anyhow!(
            "invalid or missing publication_id '{}'",
            entry.publication_id
        )
    })?;
    let parent = match entry.parent_publication_id.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(raw_p) => Some(PublicationId::new(raw_p).ok_or_else(|| {
            anyhow!(
                "invalid parent_publication_id '{}' on publication '{}'",
                raw_p,
                id
            )
        })?),
    };
    let mut resolved_acks = BTreeSet::new();
    for raw_ack in &entry.resolved_publication_ids {
        let ack = PublicationId::new(raw_ack).ok_or_else(|| {
            anyhow!(
                "invalid resolved_publication_id '{}' on publication '{}'",
                raw_ack,
                id
            )
        })?;
        resolved_acks.insert(ack);
    }
    let kind = DatasetKind::parse(&entry.kind).ok_or_else(|| {
        anyhow!(
            "invalid dataset kind '{}' on publication '{}'",
            entry.kind,
            id
        )
    })?;
    if entry.hlc_sort.trim().is_empty() {
        bail!("missing causal hlc_sort on publication '{}'", id);
    }
    Ok((id, parent, resolved_acks, kind))
}

fn validate_entry_clocks(entry: &PublicationWireEntry, id: &PublicationId) -> Result<bool> {
    let object_key_trimmed = non_empty_trimmed_opt(entry.object_key.as_ref()).unwrap_or("");
    let location_hlc_trimmed =
        non_empty_trimmed_opt(entry.location_hlc_sort.as_ref()).unwrap_or("");
    if !object_key_trimmed.is_empty() && location_hlc_trimmed.is_empty() {
        bail!(
            "publication '{}' has object_key '{}' without causal location_hlc_sort",
            id,
            object_key_trimmed
        );
    }
    let ver_status_trimmed =
        non_empty_trimmed_opt(entry.verification_status.as_ref()).unwrap_or("");
    let has_assertions = entry.assertions.as_ref().is_some_and(|v| !v.is_null());
    let ver_hlc_trimmed =
        non_empty_trimmed_opt(entry.verification_hlc_sort.as_ref()).unwrap_or("");
    if (!ver_status_trimmed.is_empty() || has_assertions) && ver_hlc_trimmed.is_empty() {
        bail!(
            "publication '{}' has verification evidence without causal verification_hlc_sort",
            id
        );
    }
    Ok(entry.encrypted || object_key_trimmed.ends_with(".enc"))
}

fn decode_wire_entry(entry: PublicationWireEntry) -> Result<PublicationFacts> {
    let (id, parent, resolved_acks, kind) = decode_entry_identities(&entry)?;
    let encrypted = validate_entry_clocks(&entry, &id)?;
    Ok(PublicationFacts {
        id,
        parent,
        resolved_acks,
        version: entry.version.as_deref().and_then(VersionLabel::new),
        kind: Some(kind),
        mime_type: entry.mime_type,
        blake3: entry.blake3,
        local_blob_sha256: entry.local_blob_sha256,
        byte_size: entry.byte_size,
        row_count: entry.row_count.filter(|v| !v.is_null()),
        columns: entry.columns.filter(|v| !v.is_null()),
        schema: entry.schema.filter(|v| !v.is_null()),
        catalog_sql_table: entry.catalog_sql_table.filter(|s| !s.trim().is_empty()),
        note: entry.note,
        origin: PublicationOrigin {
            hlc_sort: Some(entry.hlc_sort),
            op_id: entry.op_id,
            replica_id: entry.replica_id,
            created_at: entry.created_at,
        },
        location: RankedLocation {
            object_key: entry.object_key,
            source_url: entry.source_url,
            mount_name: entry.mount_name,
            encrypted,
            location_hlc_sort: entry.location_hlc_sort,
        },
        verification: PublicationVerification {
            status: entry.verification_status.filter(|s| {
                let t = s.trim();
                !t.is_empty() && !matches!(t, "disabled" | "deprecated")
            }),
            hlc_sort: entry.verification_hlc_sort.filter(|s| !s.trim().is_empty()),
            assertions: entry.assertions.filter(|v| !v.is_null()),
        },
        lineage: CrystallizedLineage {
            sql: entry.sql.filter(|s| !s.trim().is_empty()),
            recipe_uri: entry.recipe_uri.filter(|s| !s.trim().is_empty()),
        },
        extra: entry.extra,
    })
}

/// Strictly decode `provenance` for a managed dataset (`structured_dataset`, `structured_json`,
/// or `parquet_dataset`) into a closed [`AssetContentState`]. Never re-stamps clocks during
/// replay, merge, or snapshot restore. Non-managed or non-dataset assets return
/// `Ok(AssetContentState::Other)`.
pub(crate) fn decode_dataset_content_state(
    prov: &Value,
    kind: &str,
    storage_mode: &str,
) -> Result<AssetContentState> {
    if storage_mode != "managed" || DatasetKind::parse(kind).is_none() {
        return Ok(AssetContentState::Other);
    }
    if !prov.is_object() {
        bail!("managed dataset provenance must be a JSON object");
    }
    let parsed: DatasetProvenance =
        serde_json::from_value(prov.clone()).context("invalid managed dataset provenance")?;
    let (ack_watermarks, infinity_acks) = decode_ack_watermarks(&parsed.resolved_conflict_watermarks)?;

    let mut entries = Vec::with_capacity(parsed.versions.len());
    let mut entry_acks = BTreeSet::new();
    for raw_entry in parsed.versions {
        let facts = decode_wire_entry(raw_entry)?;
        entry_acks.extend(facts.resolved_acks.iter().cloned());
        entries.push(facts);
    }

    for raw_id in &parsed.resolved_conflict_ids {
        let pid = PublicationId::new(raw_id).ok_or_else(|| {
            anyhow!(
                "invalid publication_id '{}' in resolved_conflict_ids",
                raw_id
            )
        })?;
        if !ack_watermarks.contains_key(&pid)
            && !infinity_acks.contains(&pid)
            && !entry_acks.contains(&pid)
        {
            bail!(
                "resolved_conflict_ids entry '{}' missing causal watermark in resolved_conflict_watermarks",
                pid
            );
        }
    }

    Ok(PublicationSet::from_entries_with_infinity_acks(
        entries,
        ack_watermarks,
        infinity_acks,
    ))
}

fn ensure_watermarks_map(prov_obj: &mut Map<String, Value>) -> Result<&mut Map<String, Value>> {
    if !prov_obj.contains_key("resolved_conflict_watermarks") {
        prov_obj.insert("resolved_conflict_watermarks".into(), Value::Object(Map::new()));
    }
    prov_obj
        .get_mut("resolved_conflict_watermarks")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| anyhow!("resolved_conflict_watermarks must be a JSON object"))
}

struct AuthoredAssetCtx<'a> {
    kind: &'a str,
    mime_type: &'a str,
    remote_prefix: &'a str,
    source_url: &'a str,
    mount_name: &'a str,
    schema: &'a Value,
    top_sql_table: Option<String>,
    hlc_sort: &'a str,
    op_id: &'a str,
    replica_id: &'a str,
}

fn finalize_single_authored_entry(
    obj: &mut Map<String, Value>,
    ctx: &AuthoredAssetCtx<'_>,
    entry_ack_watermarks: &mut Vec<(String, String)>,
) -> Result<()> {
    if obj.contains_key("remote_key") {
        bail!("legacy alias 'remote_key' is not allowed in authored dataset publication");
    }
    let raw_pid = obj_str_trimmed(obj, "publication_id");
    if PublicationId::new(raw_pid).is_none() {
        bail!("authored dataset publication missing valid publication_id");
    }
    if obj_str_trimmed(obj, "kind").is_empty() {
        obj.insert("kind".into(), Value::String(ctx.kind.to_string()));
    }
    if obj_str_trimmed(obj, "hlc_sort").is_empty() {
        obj.insert("hlc_sort".into(), Value::String(ctx.hlc_sort.to_string()));
        obj.insert("op_id".into(), Value::String(ctx.op_id.to_string()));
        if !ctx.replica_id.trim().is_empty() {
            obj.insert(
                "replica_id".into(),
                Value::String(ctx.replica_id.to_string()),
            );
        }
        if obj_str_trimmed(obj, "mime_type").is_empty() && !ctx.mime_type.trim().is_empty() {
            obj.insert("mime_type".into(), Value::String(ctx.mime_type.to_string()));
        }
        if !obj.contains_key("schema") && ctx.schema.as_object().is_some_and(|m| !m.is_empty()) {
            obj.insert("schema".into(), ctx.schema.clone());
        }
        let eff_kind = obj_str_trimmed(obj, "kind");
        if obj_str_trimmed(obj, "catalog_sql_table").is_empty() && eff_kind != "structured_json" {
            if let Some(ref tbl) = ctx.top_sql_table {
                obj.insert("catalog_sql_table".into(), Value::String(tbl.clone()));
            }
        }
    }
    let obj_key = obj_str_trimmed(obj, "object_key").to_string();
    if !obj_key.is_empty() {
        if obj_str_trimmed(obj, "location_hlc_sort").is_empty() {
            obj.insert(
                "location_hlc_sort".into(),
                Value::String(ctx.hlc_sort.to_string()),
            );
        }
        if obj_key == ctx.remote_prefix {
            if obj_str_trimmed(obj, "source_url").is_empty() && !ctx.source_url.is_empty() {
                obj.insert("source_url".into(), Value::String(ctx.source_url.to_string()));
            }
            if obj_str_trimmed(obj, "mount_name").is_empty() && !ctx.mount_name.is_empty() {
                obj.insert("mount_name".into(), Value::String(ctx.mount_name.to_string()));
            }
        }
    }
    let has_ver_ev = !obj_str_trimmed(obj, "verification_status").is_empty()
        || obj.get("assertions").is_some_and(|v| !v.is_null());
    if has_ver_ev && obj_str_trimmed(obj, "verification_hlc_sort").is_empty() {
        obj.insert(
            "verification_hlc_sort".into(),
            Value::String(ctx.hlc_sort.to_string()),
        );
    }
    if let Some(acks) = obj.get("resolved_publication_ids").and_then(Value::as_array) {
        let e_hlc = obj_str_trimmed(obj, "hlc_sort").to_string();
        let e_op = obj_str_trimmed(obj, "op_id").to_string();
        let wm = format!("{e_hlc}|{e_op}");
        for raw in acks.iter().filter_map(Value::as_str) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                entry_ack_watermarks.push((trimmed.to_string(), wm.clone()));
            }
        }
    }
    Ok(())
}

fn finalize_ack_watermarks(
    prov_obj: &mut Map<String, Value>,
    entry_ack_watermarks: Vec<(String, String)>,
    hlc_sort: &str,
    op_id: &str,
) -> Result<()> {
    let top_resolved: Vec<String> = prov_obj
        .get("resolved_conflict_ids")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    if top_resolved.is_empty() && entry_ack_watermarks.is_empty() {
        return Ok(());
    }
    let wm_map = ensure_watermarks_map(prov_obj)?;
    for (ack, wm) in entry_ack_watermarks {
        let missing = wm_map
            .get(&ack)
            .and_then(Value::as_str)
            .is_none_or(|s| s.trim().is_empty());
        if missing {
            wm_map.insert(ack, Value::String(wm));
        }
    }
    let op_wm = format!("{hlc_sort}|{op_id}");
    for ack in top_resolved {
        let missing = wm_map
            .get(&ack)
            .and_then(Value::as_str)
            .is_none_or(|s| s.trim().is_empty());
        if missing {
            wm_map.insert(ack, Value::String(op_wm.clone()));
        }
    }
    Ok(())
}

fn finalize_authored_versions_array(
    prov_obj: &mut Map<String, Value>,
    uri: &str,
    ctx: &AuthoredAssetCtx<'_>,
) -> Result<Vec<(String, String)>> {
    let versions = prov_obj
        .get_mut("versions")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| {
            anyhow!(
                "managed dataset '{}' AssetUpsert missing required provenance.versions array",
                uri
            )
        })?;
    let mut entry_ack_watermarks = Vec::new();
    let mut seen_pids = BTreeSet::new();
    for item in versions.iter_mut() {
        let obj = item.as_object_mut().ok_or_else(|| {
            anyhow!("managed dataset '{}' publication entry must be a JSON object", uri)
        })?;
        if let Some(pid) = obj
            .get("publication_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if !seen_pids.insert(pid.to_string()) {
                bail!(
                    "managed dataset '{}' AssetUpsert contains duplicate publication_id '{}'",
                    uri,
                    pid
                );
            }
        }
        finalize_single_authored_entry(obj, ctx, &mut entry_ack_watermarks)?;
    }
    Ok(entry_ack_watermarks)
}

/// Producer-side finalization hook called inside `Store::build_envelopes_for_batch` right after
/// allocating `(hlc_sort, op_id, replica_id)` and before budget validation, WAL append, and apply.
/// Stamps ONLY newly authored unstamped publication origins, location clocks, verification clocks,
/// and conflict resolution watermarks, leaving all historical entries untouched, then validates
/// the finalized payload strictly via [`decode_dataset_content_state`].
pub(crate) fn finalize_authored_asset_payload(
    payload: &mut OpPayload,
    hlc_sort: &str,
    op_id: &str,
    replica_id: &str,
) -> Result<()> {
    let OpPayload::AssetUpsert {
        uri,
        kind,
        storage_mode,
        source_url,
        mount_name,
        remote_prefix,
        mime_type,
        schema,
        provenance,
        ..
    } = payload
    else {
        return Ok(());
    };
    if storage_mode != "managed" || DatasetKind::parse(kind).is_none() {
        return Ok(());
    }
    let prov_obj = provenance.as_object_mut().ok_or_else(|| {
        anyhow!(
            "managed dataset '{}' AssetUpsert provenance must be a JSON object",
            uri
        )
    })?;
    let top_sql_table = prov_obj
        .get("sql_table")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let ctx = AuthoredAssetCtx {
        kind,
        mime_type,
        remote_prefix,
        source_url,
        mount_name,
        schema,
        top_sql_table,
        hlc_sort,
        op_id,
        replica_id,
    };
    let entry_ack_watermarks = finalize_authored_versions_array(prov_obj, uri, &ctx)?;
    finalize_ack_watermarks(prov_obj, entry_ack_watermarks, hlc_sort, op_id)?;
    let _ = decode_dataset_content_state(provenance, kind, storage_mode)
        .with_context(|| format!("authored dataset '{}' failed strict provenance validation", uri))?;
    Ok(())
}
