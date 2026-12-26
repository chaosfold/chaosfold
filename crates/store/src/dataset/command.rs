//! Closed managed-dataset write command factory (`DatasetCommand`) and unified
//! [`WritePrecondition`] (`Wave 2C`).
//!
//! Sole designated factory for managed-dataset `OpPayload::AssetUpsert` construction
//! (together with `command_publications.rs`, enforced mechanically by `ARCH-E020` in
//! `tools/arch-check` and `scripts/arch-guard.mjs`).

use super::command_publications::{
    compile_promote, compile_publish, compile_versioned_location_update,
};
use super::resolve::DatasetView;
use super::types::{BlobHash, DatasetKind, PublicationId, VersionLabel};
use anyhow::{anyhow, Result};
use kernel_core::models::{AssetDescriptor, AssetRecord};
use kernel_core::ops::OpPayload;
use serde_json::{json, Value};
use std::collections::BTreeSet;

/// Unified optimistic-concurrency precondition across single put, batch put, resolve, and
/// materialization. Preserves explicit empty-string create-only semantics (`expected_revision: ""`)
/// rather than silently dropping it into `Implicit`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WritePrecondition {
    Implicit,
    CreateOnly,
    MatchRevision(String),
}

/// Precondition mismatch detail returned when [`WritePrecondition::check`] rejects a stale write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreconditionMismatch {
    pub expected: String,
    pub actual: String,
}

impl WritePrecondition {
    pub fn from_optional_revision(raw: Option<&str>) -> Self {
        match raw {
            None => Self::Implicit,
            Some(s) => {
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    Self::CreateOnly
                } else {
                    Self::MatchRevision(trimmed.to_string())
                }
            }
        }
    }

    pub fn parse_strict_if_match(raw_header: Option<&str>) -> Result<Option<String>> {
        let Some(raw) = raw_header else {
            return Ok(None);
        };
        let trimmed = raw.trim().trim_matches('"').trim();
        if trimmed.is_empty() || trimmed == "*" || trimmed.contains(',') {
            return Err(anyhow!(
                "unsupported If-Match header: supply a single concrete revision token"
            ));
        }
        Ok(Some(trimmed.to_string()))
    }

    pub fn from_if_match_and_body(
        raw_if_match: Option<&str>,
        body_expected_revision: Option<&str>,
    ) -> Result<Self> {
        let hdr = Self::parse_strict_if_match(raw_if_match)?;
        let body = Self::from_optional_revision(body_expected_revision);
        match (body, hdr) {
            (Self::Implicit, None) => Ok(Self::Implicit),
            (Self::Implicit, Some(h)) => Ok(Self::MatchRevision(h)),
            (Self::CreateOnly, None) => Ok(Self::CreateOnly),
            (Self::CreateOnly, Some(h)) => Err(anyhow!(
                "conflicting preconditions: create-only empty expected_revision disagrees with If-Match '{h}'"
            )),
            (Self::MatchRevision(b), None) => Ok(Self::MatchRevision(b)),
            (Self::MatchRevision(b), Some(h)) if b == h => Ok(Self::MatchRevision(b)),
            (Self::MatchRevision(b), Some(h)) => Err(anyhow!(
                "conflicting preconditions: expected_revision '{b}' disagrees with If-Match '{h}'"
            )),
        }
    }

    pub fn to_optional_revision(&self) -> Option<String> {
        match self {
            Self::Implicit => None,
            Self::CreateOnly => Some(String::new()),
            Self::MatchRevision(r) => Some(r.clone()),
        }
    }

    pub fn require_match_revision(&self) -> Option<&str> {
        match self {
            Self::MatchRevision(r) => Some(r.as_str()),
            Self::Implicit | Self::CreateOnly => None,
        }
    }

    pub fn check(
        &self,
        existing: Option<&AssetRecord>,
    ) -> std::result::Result<(), PreconditionMismatch> {
        let actual = match existing {
            Some(a) => a.revision.as_str(),
            None => "",
        };
        match self {
            Self::Implicit => Ok(()),
            Self::CreateOnly => {
                if existing.is_none() {
                    Ok(())
                } else {
                    Err(PreconditionMismatch {
                        expected: String::new(),
                        actual: actual.to_string(),
                    })
                }
            }
            Self::MatchRevision(exp) => {
                if actual == exp.as_str() {
                    Ok(())
                } else {
                    Err(PreconditionMismatch {
                        expected: exp.clone(),
                        actual: actual.to_string(),
                    })
                }
            }
        }
    }
}

/// Human-authored metadata patch (`Describe`). Cannot alter publications, locations, or evidence.
pub struct DatasetDescribePatch {
    pub title: Option<String>,
    pub description: Option<String>,
    pub descriptor: Option<AssetDescriptor>,
    pub tags: Option<Vec<String>>,
    pub derived_from: Option<Vec<String>>,
}

/// Asset lifecycle transition (`SetLifecycle`: disable, deprecate, restore).
pub struct DatasetLifecycleChange {
    pub next_status: String,
    pub reason: Option<String>,
    pub replaced_by: Option<String>,
}

/// Assertion verification persistence bound to an evaluated publication & optional content hash.
pub struct CheckedVerification {
    pub target_publication_id: Option<PublicationId>,
    pub expected_content_hash: Option<BlobHash>,
    pub verification_status: String,
    pub assertions: Value,
}

/// Single versioned publication remote-storage location transition from Data Plane upload/rekey.
pub struct PublicationLocationTransition {
    pub publication_id: Option<PublicationId>,
    pub version: Option<VersionLabel>,
    pub expected_blake3: BlobHash,
    pub planned_prev_key: String,
    pub planned_prev_encrypted: bool,
    pub next_remote_key: String,
    pub next_source_url: String,
    pub next_mount_name: String,
    pub next_encrypted: bool,
}

/// Crystallized query lineage & verification metadata for `Publish`.
pub struct CrystallizedPublishMeta {
    pub verification_status: String,
    pub assertions: Value,
    pub sql: String,
    pub recipe_uri: Option<String>,
}

/// New or idempotent structured/crystallized publication payload (`Publish`).
pub struct NewDatasetPublication {
    pub id: String,
    pub uri: String,
    pub title: String,
    pub description: String,
    pub publication_id: PublicationId,
    pub parent_publication_id: Option<PublicationId>,
    pub resolved_acks: Vec<PublicationId>,
    pub version: VersionLabel,
    pub kind: DatasetKind,
    pub mime_type: String,
    pub local_blob_sha256: String,
    pub blake3: BlobHash,
    pub byte_size: i64,
    pub remote_prefix: String,
    pub source_url: String,
    pub mount_name: String,
    pub encrypted: bool,
    pub schema: Value,
    pub descriptor: AssetDescriptor,
    pub tags: Vec<String>,
    pub derived_from: Vec<String>,
    pub row_count: usize,
    pub columns: Vec<String>,
    pub note: String,
    pub sql_table: Option<String>,
    pub workstream_meta: Option<(String, String)>,
    pub pk_columns: Option<Vec<String>>,
    pub role: Option<String>,
    pub content_changed: bool,
    pub crystallized: Option<CrystallizedPublishMeta>,
}

/// Monotonic conflict-acknowledgment payload (`Acknowledge` / `--keep head`).
pub struct ObservedConflictAck {
    pub ack_tokens: Vec<PublicationId>,
    pub note: Option<String>,
}

/// Conflict-branch promotion payload (`Promote` / `--keep <branch_id>`).
pub struct ObservedBranchPromotion {
    pub new_publication_id: PublicationId,
    pub parent_publication_id: Option<PublicationId>,
    pub resolved_acks: Vec<PublicationId>,
    pub next_version: VersionLabel,
    pub kind: DatasetKind,
    pub mime_type: String,
    pub local_blob_sha256: String,
    pub blake3: BlobHash,
    pub byte_size: i64,
    pub remote_prefix: String,
    pub source_url: String,
    pub mount_name: String,
    pub encrypted: bool,
    pub row_count: usize,
    pub columns: Vec<String>,
    pub schema: Value,
    pub sql_table: Option<String>,
    pub pk_columns: Option<Vec<String>>,
    pub note: String,
}

/// Closed domain command enum governing every managed-dataset and asset metadata/lifecycle write.
pub enum DatasetCommand {
    Describe(DatasetDescribePatch),
    SetLifecycle(DatasetLifecycleChange),
    RecordVerification(CheckedVerification),
    UpdateLocation(Vec<PublicationLocationTransition>),
    Publish(Box<NewDatasetPublication>),
    Acknowledge(ObservedConflictAck),
    Promote(ObservedBranchPromotion),
}

/// Output of [`compile_dataset_command`].
pub struct DatasetCommandOutput {
    pub op: Option<OpPayload>,
    pub skipped: usize,
}

struct ExistingAssetOverrides {
    title: Option<String>,
    description: Option<String>,
    descriptor: Option<AssetDescriptor>,
    tags: Option<Vec<String>>,
    derived_from: Option<Vec<String>>,
    provenance: Option<Value>,
    verification_status: Option<String>,
}

impl ExistingAssetOverrides {
    fn none() -> Self {
        Self {
            title: None,
            description: None,
            descriptor: None,
            tags: None,
            derived_from: None,
            provenance: None,
            verification_status: None,
        }
    }
}

fn require_existing<'a>(existing: Option<&'a AssetRecord>, op_name: &str) -> Result<&'a AssetRecord> {
    match existing {
        Some(ast) => Ok(ast),
        None => Err(anyhow!("{op_name} requires an existing asset record")),
    }
}

pub(super) fn collect_resolved_wire_set(
    existing: Option<&AssetRecord>,
    extra: &[PublicationId],
) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    if let Some(ast) = existing {
        if let Some(arr) = ast.provenance.get("resolved_conflict_ids").and_then(Value::as_array) {
            for item in arr {
                if let Some(s) = item.as_str() {
                    let trimmed = s.trim();
                    if !trimmed.is_empty() {
                        set.insert(trimmed.to_string());
                    }
                }
            }
        }
    }
    for id in extra {
        set.insert(id.as_str().to_string());
    }
    set
}

pub(super) fn preserve_ack_watermarks(
    existing: Option<&AssetRecord>,
    fresh_acks: &[PublicationId],
    prov: &mut serde_json::Map<String, Value>,
) {
    let mut out = serde_json::Map::new();
    let fresh_set: BTreeSet<&str> = fresh_acks.iter().map(PublicationId::as_str).collect();
    if let Some(wm) = existing
        .and_then(|a| a.provenance.get("resolved_conflict_watermarks"))
        .and_then(Value::as_object)
    {
        for (k, v) in wm {
            if !fresh_set.contains(k.as_str()) {
                out.insert(k.clone(), v.clone());
            }
        }
    }
    if out.is_empty() {
        prov.remove("resolved_conflict_watermarks");
    } else {
        prov.insert("resolved_conflict_watermarks".into(), Value::Object(out));
    }
}

fn clone_existing_op(ast: &AssetRecord, ov: ExistingAssetOverrides, now: &str) -> OpPayload {
    OpPayload::AssetUpsert {
        id: ast.id.clone(),
        uri: ast.uri.clone(),
        title: ov.title.unwrap_or_else(|| ast.title.clone()),
        description: ov.description.unwrap_or_else(|| ast.description.clone()),
        kind: ast.kind.clone(),
        storage_mode: ast.storage_mode.clone(),
        source_url: ast.source_url.clone(),
        mount_name: ast.mount_name.clone(),
        remote_prefix: ast.remote_prefix.clone(),
        local_blob_sha256: ast.local_blob_sha256.clone(),
        mime_type: ast.mime_type.clone(),
        byte_size: ast.byte_size,
        object_count: ast.object_count,
        etag: ast.etag.clone(),
        schema: ast.schema.clone(),
        descriptor: ov.descriptor.unwrap_or_else(|| ast.descriptor.clone()),
        current_version: ast.current_version.clone(),
        tags: ov.tags.unwrap_or_else(|| ast.tags.clone()),
        derived_from: ov.derived_from.unwrap_or_else(|| ast.derived_from.clone()),
        provenance: ov.provenance.unwrap_or_else(|| ast.provenance.clone()),
        verification_status: ov
            .verification_status
            .unwrap_or_else(|| ast.verification_status.clone()),
        timestamp: now.to_string(),
    }
}

fn compile_describe(ast: &AssetRecord, p: DatasetDescribePatch, now: &str) -> OpPayload {
    let description = p.description.unwrap_or_else(|| ast.description.clone());
    let descriptor = p
        .descriptor
        .unwrap_or_else(|| ast.descriptor.clone())
        .normalized(&ast.kind, ast.object_count, &description);
    clone_existing_op(
        ast,
        ExistingAssetOverrides {
            title: p.title,
            description: Some(description),
            descriptor: Some(descriptor),
            tags: p.tags,
            derived_from: p.derived_from,
            provenance: None,
            verification_status: None,
        },
        now,
    )
}

fn non_empty_trimmed(raw: Option<&str>) -> Option<&str> {
    match raw {
        Some(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() { None } else { Some(trimmed) }
        }
        None => None,
    }
}

fn compile_set_lifecycle(ast: &AssetRecord, ch: DatasetLifecycleChange, now: &str) -> OpPayload {
    let mut prov_map = ast.provenance.as_object().cloned().unwrap_or_default();
    let mut next_desc = ast.descriptor.clone();
    let clean_reason = non_empty_trimmed(ch.reason.as_deref());
    let clean_replaced = non_empty_trimmed(ch.replaced_by.as_deref());
    match ch.next_status.as_str() {
        "disabled" => {
            prov_map.remove("deprecated_at");
            prov_map.remove("deprecation_reason");
            prov_map.remove("replaced_by");
            prov_map.insert("disabled_at".into(), json!(now));
            match clean_reason {
                Some(r) => {
                    prov_map.insert("disabled_reason".into(), json!(r));
                }
                None => {
                    prov_map.remove("disabled_reason");
                }
            }
        }
        "deprecated" => {
            prov_map.remove("disabled_at");
            prov_map.remove("disabled_reason");
            prov_map.insert("deprecated_at".into(), json!(now));
            match clean_reason {
                Some(r) => {
                    prov_map.insert("deprecation_reason".into(), json!(r));
                    if next_desc.not_for.trim().is_empty() {
                        next_desc.not_for = format!("Deprecated: {r}");
                    }
                }
                None => {
                    prov_map.remove("deprecation_reason");
                }
            }
            match clean_replaced {
                Some(rep) => {
                    prov_map.insert("replaced_by".into(), json!(rep));
                }
                None => {
                    prov_map.remove("replaced_by");
                }
            }
        }
        _ => {
            for k in [
                "disabled_at",
                "disabled_reason",
                "deprecated_at",
                "deprecation_reason",
                "replaced_by",
            ] {
                prov_map.remove(k);
            }
            if next_desc.not_for.starts_with("Deprecated: ") {
                next_desc.not_for.clear();
            }
        }
    }
    let descriptor = next_desc.normalized(&ast.kind, ast.object_count, &ast.description);
    let mut ov = ExistingAssetOverrides::none();
    ov.descriptor = Some(descriptor);
    ov.provenance = Some(Value::Object(prov_map));
    ov.verification_status = Some(ch.next_status);
    clone_existing_op(ast, ov, now)
}

fn compile_record_verification(
    ast: &AssetRecord,
    ver: CheckedVerification,
    now: &str,
) -> Result<OpPayload> {
    let view = DatasetView::try_from_asset(ast)?;
    let head = view.head();
    let target_pub = match ver.target_publication_id.as_ref() {
        Some(pid) => Some(
            view.all_publications()
                .into_iter()
                .find(|p| p.publication_id() == pid)
                .ok_or_else(|| {
                    anyhow!(
                        "verification target publication '{}' not found on '{}'",
                        pid,
                        ast.uri
                    )
                })?,
        ),
        None => head,
    };
    if let Some(ref exp_hash) = ver.expected_content_hash {
        if let Some(tp) = target_pub {
            if tp.content_hash().as_ref() != Some(exp_hash) {
                return Err(anyhow!(
                    "verification target hash mismatch on '{}': expected {}",
                    ast.uri,
                    exp_hash
                ));
            }
        }
    }
    let target_pid = target_pub.map(|p| p.publication_id().as_str().to_string());
    let is_head = head.is_none_or(|h| target_pid.as_deref() == Some(h.publication_id().as_str()));
    let mut prov = ast.provenance.as_object().cloned().unwrap_or_default();
    if is_head {
        prov.insert("assertions".into(), ver.assertions.clone());
    }
    if let Some(vers) = prov.get_mut("versions").and_then(Value::as_array_mut) {
        let mut target_idx = None;
        for (idx, item) in vers.iter().enumerate() {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let matched = match target_pid.as_deref() {
                Some(pid) => obj.get("publication_id").and_then(Value::as_str) == Some(pid),
                None => obj.get("version").and_then(Value::as_str) == Some(ast.current_version.as_str()),
            };
            if matched {
                target_idx = Some(idx);
                break;
            }
        }
        if let Some(idx) = target_idx {
            if let Some(entry) = vers[idx].as_object_mut() {
                entry.insert("verification_status".into(), json!(ver.verification_status));
                entry.insert("assertions".into(), ver.assertions);
                entry.remove("verification_hlc_sort");
            }
        }
    }
    let mut ov = ExistingAssetOverrides::none();
    ov.provenance = Some(Value::Object(prov));
    if is_head {
        ov.verification_status = Some(ver.verification_status);
    }
    Ok(clone_existing_op(ast, ov, now))
}

fn compile_acknowledge(ast: &AssetRecord, ack: ObservedConflictAck, now: &str) -> OpPayload {
    let mut prov = ast.provenance.as_object().cloned().unwrap_or_default();
    let all_resolved: Vec<String> = collect_resolved_wire_set(Some(ast), &ack.ack_tokens)
        .into_iter()
        .collect();
    prov.insert("resolved_conflict_ids".into(), json!(all_resolved));
    preserve_ack_watermarks(Some(ast), &ack.ack_tokens, &mut prov);
    if let Some(note) = non_empty_trimmed(ack.note.as_deref()) {
        prov.insert("last_resolution_note".into(), json!(note));
        prov.insert("last_resolved_at".into(), json!(now));
    }
    prov.remove("conflict_branches");
    let mut ov = ExistingAssetOverrides::none();
    ov.provenance = Some(Value::Object(prov));
    clone_existing_op(ast, ov, now)
}

/// Exhaustive single-authority compiler from closed [`DatasetCommand`] into frozen wire
/// `OpPayload::AssetUpsert`. Governed by `tools/arch-check` exhaustive-dispatch auditing.
pub fn compile_dataset_command(
    existing: Option<&AssetRecord>,
    cmd: DatasetCommand,
    now: &str,
) -> Result<DatasetCommandOutput> {
    match cmd {
        DatasetCommand::Describe(patch) => Ok(DatasetCommandOutput {
            op: Some(compile_describe(require_existing(existing, "Describe")?, patch, now)),
            skipped: 0,
        }),
        DatasetCommand::SetLifecycle(change) => Ok(DatasetCommandOutput {
            op: Some(compile_set_lifecycle(
                require_existing(existing, "SetLifecycle")?,
                change,
                now,
            )),
            skipped: 0,
        }),
        DatasetCommand::RecordVerification(ver) => Ok(DatasetCommandOutput {
            op: Some(compile_record_verification(
                require_existing(existing, "RecordVerification")?,
                ver,
                now,
            )?),
            skipped: 0,
        }),
        DatasetCommand::UpdateLocation(trs) => Ok(compile_versioned_location_update(
            require_existing(existing, "UpdateLocation")?,
            trs,
            now,
        )),
        DatasetCommand::Publish(pub_cmd) => Ok(DatasetCommandOutput {
            op: Some(compile_publish(existing, *pub_cmd, now)),
            skipped: 0,
        }),
        DatasetCommand::Acknowledge(ack) => Ok(DatasetCommandOutput {
            op: Some(compile_acknowledge(
                require_existing(existing, "Acknowledge")?,
                ack,
                now,
            )),
            skipped: 0,
        }),
        DatasetCommand::Promote(prom) => Ok(DatasetCommandOutput {
            op: Some(compile_promote(require_existing(existing, "Promote")?, prom, now)),
            skipped: 0,
        }),
    }
}

/// Convenience wrapper for commands that always emit an `OpPayload::AssetUpsert`.
pub fn build_dataset_upsert_op(
    existing: Option<&AssetRecord>,
    cmd: DatasetCommand,
    now: &str,
) -> Result<OpPayload> {
    match compile_dataset_command(existing, cmd, now)?.op {
        Some(op) => Ok(op),
        None => Err(anyhow!("dataset command produced no op")),
    }
}
