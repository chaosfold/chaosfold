//! Typed consumer publication resolution (`DatasetView`, `ResolvedPublication`,
//! `ResolvedParquet`, `ResolvedJson`) plus compatibility helpers for conflict acknowledgment
//! and monotonic version labels (`Wave 2B`).

use super::codec::decode_dataset_content_state;
use super::projection::{encode_conflict_branch_summary, encode_publication_entry};
use super::types::{
    parse_version_num, AssetContentState, BlobHash, DatasetKind, PublicationFacts, PublicationId,
    PublicationSet, Selector, VersionLabel,
};
use anyhow::{anyhow, Result};
use kernel_core::models::AssetRecord;
use kernel_core::ops::OpPayload;
use serde_json::Value;
use std::collections::BTreeSet;
use std::fmt;

/// Typed resolution error returned by [`DatasetView::resolve*`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveError {
    NotVersionedDataset {
        uri: String,
    },
    EmptyDataset {
        uri: String,
    },
    PublicationNotFound {
        uri: String,
        selector: Selector,
    },
    FormatMismatch {
        uri: String,
        selector: Selector,
        expected: &'static str,
        actual: DatasetKind,
    },
}

impl fmt::Display for ResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotVersionedDataset { uri } => {
                write!(f, "asset '{uri}' is not a versioned managed dataset")
            }
            Self::EmptyDataset { uri } => {
                write!(f, "dataset '{uri}' has no surviving publications")
            }
            Self::PublicationNotFound { uri, selector } => {
                write!(f, "publication '{selector}' not found on dataset '{uri}'")
            }
            Self::FormatMismatch {
                uri,
                selector,
                expected,
                actual,
            } => write!(
                f,
                "publication '{selector}' on '{uri}' has format '{actual}', expected {expected}"
            ),
        }
    }
}

impl std::error::Error for ResolveError {}

/// Borrowed view over a resolved dataset publication (zero cloning of historical maps).
#[derive(Clone, Copy)]
pub struct ResolvedPublication<'a> {
    uri: &'a str,
    facts: &'a PublicationFacts,
    effective_kind: DatasetKind,
    is_head: bool,
    row_fallback_blob: &'a str,
}

impl<'a> ResolvedPublication<'a> {
    pub fn uri(&self) -> &'a str {
        self.uri
    }

    pub fn facts(&self) -> &'a PublicationFacts {
        self.facts
    }

    pub fn publication_id(&self) -> &'a PublicationId {
        self.facts.id()
    }

    pub fn version(&self) -> Option<&'a VersionLabel> {
        self.facts.version()
    }

    pub fn kind(&self) -> DatasetKind {
        self.effective_kind
    }

    pub fn mime_type(&self) -> &'a str {
        let m = self.facts.mime_type();
        if !m.is_empty() {
            m
        } else {
            self.effective_kind.default_mime_type()
        }
    }

    pub fn content_hash(&self) -> Option<BlobHash> {
        self.facts.content_hash()
    }

    pub fn effective_blob_sha256(&self) -> Option<&'a str> {
        let b = self.facts.effective_local_blob_str();
        if !b.is_empty() {
            Some(b)
        } else if self.is_head && !self.row_fallback_blob.trim().is_empty() {
            Some(self.row_fallback_blob.trim())
        } else {
            None
        }
    }

    pub fn object_key(&self) -> Option<&'a str> {
        let k = self.facts.location().object_key();
        (!k.is_empty()).then_some(k)
    }

    pub fn source_url(&self) -> Option<&'a str> {
        let s = self.facts.location().source_url();
        (!s.is_empty()).then_some(s)
    }

    pub fn mount_name(&self) -> Option<&'a str> {
        let m = self.facts.location().mount_name();
        (!m.is_empty()).then_some(m)
    }

    pub fn encrypted(&self) -> bool {
        self.facts.location().effective_encrypted()
    }

    pub fn is_head(&self) -> bool {
        self.is_head
    }

    pub fn ack_token(&self) -> PublicationId {
        self.facts.ack_token()
    }

    pub fn verification_status(&self) -> Option<&'a str> {
        let st = self.facts.verification().status();
        (!st.is_empty()).then_some(st)
    }

    pub fn assertions(&self) -> Option<&'a Value> {
        self.facts.verification().assertions()
    }

    pub fn sql(&self) -> Option<&'a str> {
        self.facts.lineage().sql()
    }

    pub fn recipe_uri(&self) -> Option<&'a str> {
        self.facts.lineage().recipe_uri()
    }

    pub fn as_parquet(self) -> Option<ResolvedParquet<'a>> {
        self.effective_kind.is_parquet().then_some(ResolvedParquet(self))
    }

    pub fn as_json(self) -> Option<ResolvedJson<'a>> {
        (self.effective_kind == DatasetKind::StructuredJson).then_some(ResolvedJson(self))
    }
}

/// Format-validated Parquet publication handle (`structured_dataset` or `parquet_dataset`).
#[derive(Clone, Copy)]
pub struct ResolvedParquet<'a>(ResolvedPublication<'a>);

impl<'a> ResolvedParquet<'a> {
    pub fn publication(&self) -> ResolvedPublication<'a> {
        self.0
    }
}

/// Format-validated JSON publication handle (`structured_json`).
#[derive(Clone, Copy)]
pub struct ResolvedJson<'a>(ResolvedPublication<'a>);

impl<'a> ResolvedJson<'a> {
    pub fn publication(&self) -> ResolvedPublication<'a> {
        self.0
    }
}

/// Decoded read-only domain view of an [`AssetRecord`] exposing typed publication resolution.
pub struct DatasetView {
    uri: String,
    row_kind: Option<DatasetKind>,
    row_local_blob: String,
    state: AssetContentState,
}

impl DatasetView {
    pub fn from_asset(asset: &AssetRecord) -> Self {
        let state = decode_dataset_content_state(&asset.provenance, &asset.kind, &asset.storage_mode)
            .unwrap_or(AssetContentState::Other);
        Self {
            uri: asset.uri.clone(),
            row_kind: DatasetKind::parse(&asset.kind),
            row_local_blob: asset.local_blob_sha256.clone(),
            state,
        }
    }

    pub fn try_from_asset(asset: &AssetRecord) -> Result<Self> {
        let state = decode_dataset_content_state(&asset.provenance, &asset.kind, &asset.storage_mode)?;
        Ok(Self {
            uri: asset.uri.clone(),
            row_kind: DatasetKind::parse(&asset.kind),
            row_local_blob: asset.local_blob_sha256.clone(),
            state,
        })
    }

    pub fn state(&self) -> &AssetContentState {
        &self.state
    }

    pub fn publication_count(&self) -> usize {
        self.publication_set().map_or(0, PublicationSet::len)
    }

    pub fn encoded_publications(&self) -> Vec<Value> {
        let Ok(set) = self.publication_set() else {
            return Vec::new();
        };
        set.ordered_entries()
            .into_iter()
            .map(|e| Value::Object(encode_publication_entry(e)))
            .collect()
    }

    pub fn encoded_conflict_branches(&self) -> Vec<Value> {
        let Ok(set) = self.publication_set() else {
            return Vec::new();
        };
        let (_, conflicts) = set.head_and_conflicts();
        conflicts
            .into_iter()
            .map(encode_conflict_branch_summary)
            .collect()
    }

    pub fn encoded_head_entry(&self) -> Option<Value> {
        self.head()
            .map(|h| Value::Object(encode_publication_entry(h.facts())))
    }

    fn publication_set(&self) -> Result<&PublicationSet, ResolveError> {
        match &self.state {
            AssetContentState::Other => Err(ResolveError::NotVersionedDataset {
                uri: self.uri.clone(),
            }),
            AssetContentState::Empty { .. } => Err(ResolveError::EmptyDataset {
                uri: self.uri.clone(),
            }),
            AssetContentState::Published(set) => Ok(set),
        }
    }

    fn wrap_resolved<'a>(
        &'a self,
        facts: &'a PublicationFacts,
        is_head: bool,
    ) -> ResolvedPublication<'a> {
        let effective_kind = facts
            .kind()
            .or(self.row_kind)
            .unwrap_or(DatasetKind::StructuredParquet);
        ResolvedPublication {
            uri: &self.uri,
            facts,
            effective_kind,
            is_head,
            row_fallback_blob: &self.row_local_blob,
        }
    }

    pub fn head(&self) -> Option<ResolvedPublication<'_>> {
        let set = self.publication_set().ok()?;
        let (head, _) = set.head_and_conflicts();
        Some(self.wrap_resolved(head, true))
    }

    pub fn conflict_branches(&self) -> Vec<ResolvedPublication<'_>> {
        let Ok(set) = self.publication_set() else {
            return Vec::new();
        };
        let (_, conflicts) = set.head_and_conflicts();
        conflicts
            .into_iter()
            .map(|c| self.wrap_resolved(c, false))
            .collect()
    }

    pub fn all_publications(&self) -> Vec<ResolvedPublication<'_>> {
        let Ok(set) = self.publication_set() else {
            return Vec::new();
        };
        let (head, _) = set.head_and_conflicts();
        let head_id = head.id();
        set.ordered_entries()
            .into_iter()
            .map(|e| self.wrap_resolved(e, e.id() == head_id))
            .collect()
    }

    /// Resolve a typed [`Selector`] with Head-preferred version precedence.
    pub fn resolve(&self, selector: &Selector) -> Result<ResolvedPublication<'_>, ResolveError> {
        let set = self.publication_set()?;
        let (head, _) = set.head_and_conflicts();
        match selector {
            Selector::Head => Ok(self.wrap_resolved(head, true)),
            Selector::Publication(pid) => set
                .get(pid)
                .map(|f| self.wrap_resolved(f, f.id() == head.id()))
                .ok_or_else(|| ResolveError::PublicationNotFound {
                    uri: self.uri.clone(),
                    selector: selector.clone(),
                }),
            Selector::Version(ver) => {
                if head.version() == Some(ver) {
                    return Ok(self.wrap_resolved(head, true));
                }
                for e in set.ordered_entries().into_iter().rev() {
                    if e.version() == Some(ver) {
                        return Ok(self.wrap_resolved(e, e.id() == head.id()));
                    }
                }
                Err(ResolveError::PublicationNotFound {
                    uri: self.uri.clone(),
                    selector: selector.clone(),
                })
            }
        }
    }

    /// Resolve an untyped user/URI tag (`None | "latest" | "head"` -> Head; else exact
    /// `publication_id` first, then Head-preferred `version` label).
    pub fn resolve_tag(&self, raw_tag: Option<&str>) -> Result<ResolvedPublication<'_>, ResolveError> {
        let Some(clean) = raw_tag.map(str::trim).filter(|s| !s.is_empty()) else {
            return self.resolve(&Selector::Head);
        };
        if clean.eq_ignore_ascii_case("latest") || clean.eq_ignore_ascii_case("head") {
            return self.resolve(&Selector::Head);
        }
        if let Some(pid) = PublicationId::new(clean) {
            if let Ok(found) = self.resolve(&Selector::Publication(pid)) {
                return Ok(found);
            }
        }
        let ver = VersionLabel::new(clean).expect("non-empty tag");
        self.resolve(&Selector::Version(ver))
    }

    pub fn resolve_parquet(&self, selector: &Selector) -> Result<ResolvedParquet<'_>, ResolveError> {
        let resolved = self.resolve(selector)?;
        resolved.as_parquet().ok_or_else(|| ResolveError::FormatMismatch {
            uri: self.uri.clone(),
            selector: selector.clone(),
            expected: "parquet (structured_dataset or parquet_dataset)",
            actual: resolved.kind(),
        })
    }

    pub fn resolve_json(&self, selector: &Selector) -> Result<ResolvedJson<'_>, ResolveError> {
        let resolved = self.resolve(selector)?;
        resolved.as_json().ok_or_else(|| ResolveError::FormatMismatch {
            uri: self.uri.clone(),
            selector: selector.clone(),
            expected: "structured_json",
            actual: resolved.kind(),
        })
    }
}

/// Extract unresolved conflict branch objects from an Asset's provenance (single semantic authority).
pub fn extract_asset_conflict_branches(provenance: &Value) -> Vec<Value> {
    provenance
        .get("conflict_branches")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// Canonical acknowledgment token for a conflict branch object (`publication_id`).
pub fn conflict_branch_ack_token(branch: &Value) -> Option<String> {
    let obj = branch.as_object()?;
    let pid = PublicationId::new(obj.get("publication_id")?.as_str()?)?;
    Some(pid.as_str().to_string())
}

/// Single semantic authority validating and resolving `--resolve-conflicts` tokens against
/// an asset's active `conflict_branches`, returning canonical acknowledgment tokens.
pub fn resolve_requested_conflict_ack_tokens(
    uri: &str,
    provenance: &Value,
    requested: &[String],
) -> Result<Vec<String>> {
    let conflicts = extract_asset_conflict_branches(provenance);
    let active_acks: BTreeSet<String> = conflicts
        .iter()
        .filter_map(conflict_branch_ack_token)
        .collect();
    if active_acks.is_empty() {
        return Err(anyhow!(
            "dataset '{}' has no unresolved conflict branches to resolve",
            uri
        ));
    }
    let mut resolved = BTreeSet::new();
    for raw in requested {
        let tok = raw.trim();
        if tok.is_empty() {
            continue;
        }
        if tok.eq_ignore_ascii_case("all") {
            resolved.extend(active_acks.iter().cloned());
        } else if active_acks.contains(tok) {
            resolved.insert(tok.to_string());
        } else {
            return Err(anyhow!(
                "unknown conflict publication_id '{}' on '{}' (active conflicts: {:?})",
                tok,
                uri,
                active_acks
            ));
        }
    }
    let missing: Vec<String> = active_acks.difference(&resolved).cloned().collect();
    if !missing.is_empty() {
        return Err(anyhow!(
            "all active conflict branches on '{}' must be acknowledged (missing: {:?})",
            uri,
            missing
        ));
    }
    Ok(resolved.into_iter().collect())
}

/// Extract the authoritative Head `publication_id` from an Asset's provenance JSON.
pub fn extract_head_publication_id(provenance: &Value) -> Option<String> {
    if let Some(id) = provenance
        .get("head_publication_id")
        .and_then(Value::as_str)
        .and_then(PublicationId::new)
    {
        return Some(id.as_str().to_string());
    }
    let arr = provenance.get("versions").and_then(Value::as_array)?;
    let last = arr.last()?.as_object()?;
    let pid = last
        .get("publication_id")
        .and_then(Value::as_str)
        .and_then(PublicationId::new)?;
    Some(pid.as_str().to_string())
}

/// Extract the authoritative Head `publication_id` from an [`AssetRecord`] via [`DatasetView`].
pub fn extract_head_publication_id_for_asset(asset: &AssetRecord) -> Option<String> {
    DatasetView::from_asset(asset)
        .head()
        .map(|h| h.publication_id().as_str().to_string())
}

/// Count publications carried in an authored `OpPayload::AssetUpsert`.
pub fn publication_count_from_asset_op(op: &OpPayload) -> usize {
    let OpPayload::AssetUpsert { provenance, .. } = op else {
        return 0;
    };
    provenance
        .get("versions")
        .and_then(Value::as_array)
        .map_or(0, Vec::len)
}

/// Compute the next strictly monotonic version label (`vN`) across ALL known publications on an
/// asset using checked `u32` arithmetic, preventing version collisions after forks.
pub fn next_version_label_from_asset(
    existing: Option<&AssetRecord>,
    changed: bool,
) -> Result<String> {
    let Some(ast) = existing else {
        return Ok("v1".into());
    };
    if !changed {
        return Ok(if ast.current_version.is_empty() {
            "v1".into()
        } else {
            ast.current_version.clone()
        });
    }
    let mut max_n = parse_version_num(&ast.current_version);
    for pub_item in DatasetView::from_asset(ast).all_publications() {
        if let Some(ver) = pub_item.version() {
            max_n = max_n.max(ver.numeric_version());
        }
    }
    let next = max_n
        .checked_add(1)
        .ok_or_else(|| anyhow!("dataset version counter overflow on '{}'", ast.uri))?;
    Ok(format!("v{next}"))
}
