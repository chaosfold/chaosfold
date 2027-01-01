//! Strongly typed managed-dataset publication model, validated identity newtypes,
//! and private-field `PublicationSet` / `AssetContentState` containers (`Wave 2B`).

use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Authoritative identity of a single dataset publication (`pub_*`). Separate from
/// [`VersionLabel`] so a version tag (`v2`) can never satisfy an identity comparison.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PublicationId(String);

impl PublicationId {
    pub fn new(raw: impl AsRef<str>) -> Option<Self> {
        let trimmed = raw.as_ref().trim();
        (!trimmed.is_empty() && !trimmed.starts_with("legacy:"))
            .then(|| Self(trimmed.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PublicationId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Human-facing monotonic version tag (`v1`, `v2`, ...). Distinct from [`PublicationId`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionLabel(String);

impl VersionLabel {
    pub fn new(raw: impl AsRef<str>) -> Option<Self> {
        let trimmed = raw.as_ref().trim();
        (!trimmed.is_empty()).then(|| Self(trimmed.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn numeric_version(&self) -> u32 {
        parse_version_num(&self.0)
    }
}

impl fmt::Display for VersionLabel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

pub(crate) fn parse_version_num(ver: &str) -> u32 {
    ver.trim()
        .strip_prefix('v')
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0)
}

/// Validated non-empty content hash (typically 64-hex BLAKE3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobHash(String);

impl BlobHash {
    pub fn new(raw: impl AsRef<str>) -> Option<Self> {
        let trimmed = raw.as_ref().trim();
        (!trimmed.is_empty()).then(|| Self(trimmed.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn etag_prefix(&self) -> Option<&str> {
        (self.0.len() >= 16).then(|| &self.0[..16])
    }
}

impl fmt::Display for BlobHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Format kind of a versioned managed dataset publication.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatasetKind {
    StructuredParquet,
    StructuredJson,
    Crystallized,
}

impl DatasetKind {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "structured_dataset" => Some(Self::StructuredParquet),
            "structured_json" => Some(Self::StructuredJson),
            "parquet_dataset" => Some(Self::Crystallized),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::StructuredParquet => "structured_dataset",
            Self::StructuredJson => "structured_json",
            Self::Crystallized => "parquet_dataset",
        }
    }

    pub fn default_mime_type(self) -> &'static str {
        match self {
            Self::StructuredJson => "application/json",
            Self::StructuredParquet | Self::Crystallized => "application/vnd.apache.parquet",
        }
    }

    pub fn is_parquet(self) -> bool {
        matches!(self, Self::StructuredParquet | Self::Crystallized)
    }
}

impl fmt::Display for DatasetKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Explicit publication selector preventing version/ID ambiguity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selector {
    Head,
    Version(VersionLabel),
    Publication(PublicationId),
}

impl fmt::Display for Selector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Head => f.write_str("head"),
            Self::Version(v) => write!(f, "version:{v}"),
            Self::Publication(p) => write!(f, "publication:{p}"),
        }
    }
}

pub(super) fn canonical_opt_str(raw: Option<String>) -> Option<String> {
    raw.and_then(|s| {
        let trimmed = s.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    })
}

pub(super) fn canonicalize_json_value(v: &Value) -> Value {
    match v {
        Value::Object(map) => {
            let mut sorted = BTreeMap::new();
            for (k, val) in map {
                sorted.insert(k.clone(), canonicalize_json_value(val));
            }
            let mut out = serde_json::Map::new();
            for (k, val) in sorted {
                out.insert(k, val);
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(canonicalize_json_value).collect()),
        other => other.clone(),
    }
}

pub(super) fn canonical_json_bytes(v: &Value) -> String {
    serde_json::to_string(&canonicalize_json_value(v)).unwrap_or_default()
}

pub(super) fn canonical_opt_json(raw: Option<Value>) -> Option<Value> {
    raw.and_then(|v| (!v.is_null()).then(|| canonicalize_json_value(&v)))
}

/// Immutable creation origin and causal sort metadata for a publication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicationOrigin {
    pub(super) hlc_sort: Option<String>,
    pub(super) op_id: Option<String>,
    pub(super) replica_id: Option<String>,
    pub(super) created_at: Option<String>,
}

impl PublicationOrigin {
    pub(super) fn normalized(&self) -> Self {
        Self {
            hlc_sort: canonical_opt_str(self.hlc_sort.clone()),
            op_id: canonical_opt_str(self.op_id.clone()),
            replica_id: canonical_opt_str(self.replica_id.clone()),
            created_at: canonical_opt_str(self.created_at.clone()),
        }
    }

    pub fn hlc_sort(&self) -> &str {
        self.hlc_sort.as_deref().map(str::trim).unwrap_or("")
    }

    pub fn op_id(&self) -> &str {
        self.op_id.as_deref().map(str::trim).unwrap_or("")
    }

    pub fn replica_id(&self) -> &str {
        self.replica_id.as_deref().map(str::trim).unwrap_or("")
    }

    pub fn created_at(&self) -> Option<&str> {
        self.created_at.as_deref().map(str::trim).filter(|s| !s.is_empty())
    }
}

/// Independently ranked remote storage location authority for a publication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RankedLocation {
    pub(super) object_key: Option<String>,
    pub(super) source_url: Option<String>,
    pub(super) mount_name: Option<String>,
    pub(super) encrypted: bool,
    pub(super) location_hlc_sort: Option<String>,
}

impl RankedLocation {
    pub(super) fn normalized(&self) -> Self {
        let object_key = canonical_opt_str(self.object_key.clone());
        let encrypted = self.encrypted
            || object_key
                .as_deref()
                .is_some_and(|k| k.ends_with(".enc"));
        Self {
            object_key,
            source_url: canonical_opt_str(self.source_url.clone()),
            mount_name: canonical_opt_str(self.mount_name.clone()),
            encrypted,
            location_hlc_sort: canonical_opt_str(self.location_hlc_sort.clone()),
        }
    }

    pub fn object_key(&self) -> &str {
        self.object_key.as_deref().map(str::trim).unwrap_or("")
    }

    pub fn source_url(&self) -> &str {
        self.source_url.as_deref().map(str::trim).unwrap_or("")
    }

    pub fn mount_name(&self) -> &str {
        self.mount_name.as_deref().map(str::trim).unwrap_or("")
    }

    pub fn location_hlc_sort(&self) -> &str {
        self.location_hlc_sort.as_deref().map(str::trim).unwrap_or("")
    }

    pub fn effective_encrypted(&self) -> bool {
        self.encrypted || self.object_key().ends_with(".enc")
    }

    /// Strict total order over all coupled location fields so equal-epoch location joins
    /// never fabricate hybrid `(source_url, mount_name)` pairs.
    pub(super) fn rank(&self) -> (u8, u8, &str, &str, &str, &str) {
        let key = self.object_key();
        (
            u8::from(!key.is_empty()),
            u8::from(self.effective_encrypted()),
            self.location_hlc_sort(),
            key,
            self.source_url(),
            self.mount_name(),
        )
    }
}

/// Independently ranked verification evidence bound to a single publication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicationVerification {
    pub(super) status: Option<String>,
    pub(super) hlc_sort: Option<String>,
    pub(super) assertions: Option<Value>,
}

impl PublicationVerification {
    pub(super) fn normalized(&self) -> Self {
        Self {
            status: canonical_opt_str(self.status.clone())
                .filter(|s| !matches!(s.as_str(), "disabled" | "deprecated")),
            hlc_sort: canonical_opt_str(self.hlc_sort.clone()),
            assertions: canonical_opt_json(self.assertions.clone()),
        }
    }

    pub fn status(&self) -> &str {
        self.status.as_deref().map(str::trim).unwrap_or("")
    }

    pub fn hlc_sort(&self) -> &str {
        self.hlc_sort.as_deref().map(str::trim).unwrap_or("")
    }

    pub fn assertions(&self) -> Option<&Value> {
        self.assertions.as_ref()
    }

    pub(super) fn has_evidence(&self) -> bool {
        !self.status().is_empty() || self.assertions.is_some()
    }

    /// Strict total order over verification evidence (including canonical JSON tie-breaking
    /// so `join_verification` is always commutative and associative).
    pub(super) fn evidence_rank(&self) -> (u8, &str, &str, String) {
        let st = self.status();
        let has_ev = u8::from(self.has_evidence());
        let canon_assert = self
            .assertions
            .as_ref()
            .map(canonical_json_bytes)
            .unwrap_or_default();
        (has_ev, self.hlc_sort(), st, canon_assert)
    }
}

/// Optional crystallized query lineage bound to a single publication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrystallizedLineage {
    pub(super) sql: Option<String>,
    pub(super) recipe_uri: Option<String>,
}

impl CrystallizedLineage {
    pub(super) fn normalized(&self) -> Self {
        Self {
            sql: canonical_opt_str(self.sql.clone()),
            recipe_uri: canonical_opt_str(self.recipe_uri.clone()),
        }
    }

    pub fn sql(&self) -> Option<&str> {
        self.sql.as_deref().map(str::trim).filter(|s| !s.is_empty())
    }

    pub fn recipe_uri(&self) -> Option<&str> {
        self.recipe_uri.as_deref().map(str::trim).filter(|s| !s.is_empty())
    }
}

/// Strongly typed immutable + independently-ranked facts for one dataset publication.
/// All fields are private to `crate::dataset` to prevent unchecked JSON mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicationFacts {
    pub(super) id: PublicationId,
    pub(super) parent: Option<PublicationId>,
    pub(super) resolved_acks: BTreeSet<PublicationId>,
    pub(super) version: Option<VersionLabel>,
    pub(super) kind: Option<DatasetKind>,
    pub(super) mime_type: Option<String>,
    pub(super) blake3: Option<String>,
    pub(super) local_blob_sha256: Option<String>,
    pub(super) byte_size: Option<i64>,
    pub(super) row_count: Option<Value>,
    pub(super) columns: Option<Value>,
    pub(super) schema: Option<Value>,
    pub(super) catalog_sql_table: Option<String>,
    pub(super) note: Option<String>,
    pub(super) origin: PublicationOrigin,
    pub(super) location: RankedLocation,
    pub(super) verification: PublicationVerification,
    pub(super) lineage: CrystallizedLineage,
    pub(super) extra: BTreeMap<String, Value>,
}

impl PublicationFacts {
    pub fn id(&self) -> &PublicationId {
        &self.id
    }

    pub fn parent(&self) -> Option<&PublicationId> {
        self.parent.as_ref()
    }

    pub fn resolved_acks(&self) -> &BTreeSet<PublicationId> {
        &self.resolved_acks
    }

    pub fn version(&self) -> Option<&VersionLabel> {
        self.version.as_ref()
    }

    pub fn version_str(&self) -> &str {
        self.version.as_ref().map(VersionLabel::as_str).unwrap_or("")
    }

    pub fn kind(&self) -> Option<DatasetKind> {
        self.kind
    }

    pub fn mime_type(&self) -> &str {
        self.mime_type.as_deref().map(str::trim).unwrap_or("")
    }

    pub fn content_hash_str(&self) -> &str {
        let b = self.blake3.as_deref().map(str::trim).unwrap_or("");
        if !b.is_empty() {
            return b;
        }
        self.local_blob_sha256.as_deref().map(str::trim).unwrap_or("")
    }

    pub fn content_hash(&self) -> Option<BlobHash> {
        BlobHash::new(self.content_hash_str())
    }

    pub fn effective_local_blob_str(&self) -> &str {
        let local = self.local_blob_sha256.as_deref().map(str::trim).unwrap_or("");
        if !local.is_empty() {
            return local;
        }
        self.content_hash_str()
    }

    pub fn byte_size(&self) -> Option<i64> {
        self.byte_size
    }

    pub fn row_count(&self) -> Option<&Value> {
        self.row_count.as_ref()
    }

    pub fn columns(&self) -> Option<&Value> {
        self.columns.as_ref()
    }

    pub fn schema(&self) -> Option<&Value> {
        self.schema.as_ref()
    }

    pub fn catalog_sql_table(&self) -> Option<&str> {
        self.catalog_sql_table
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    pub fn note(&self) -> Option<&str> {
        self.note.as_deref()
    }

    pub fn origin(&self) -> &PublicationOrigin {
        &self.origin
    }

    pub fn location(&self) -> &RankedLocation {
        &self.location
    }

    pub fn verification(&self) -> &PublicationVerification {
        &self.verification
    }

    pub fn lineage(&self) -> &CrystallizedLineage {
        &self.lineage
    }

    pub fn ack_token(&self) -> PublicationId {
        self.id.clone()
    }

    pub(super) fn origin_rank(&self) -> (&str, &str, &str) {
        (self.origin.hlc_sort(), self.origin.op_id(), self.id.as_str())
    }

    pub(super) fn sort_key(&self) -> (&str, &str, u32, &str) {
        (
            self.origin.hlc_sort(),
            self.origin.op_id(),
            parse_version_num(self.version_str()),
            self.id.as_str(),
        )
    }

    pub(super) fn origin_epoch(&self) -> (&str, &str) {
        (self.origin.hlc_sort(), self.origin.op_id())
    }

    /// Canonicalize every field at ingress so singletons and joins share the exact same domain
    /// and strict idempotency `x ⊔ x == x` holds for every constructed `PublicationFacts`.
    pub(super) fn normalized(&self) -> Self {
        let mut extra = BTreeMap::new();
        for (k, v) in &self.extra {
            extra.insert(k.clone(), canonicalize_json_value(v));
        }
        Self {
            id: self.id.clone(),
            parent: self.parent.clone(),
            resolved_acks: self.resolved_acks.clone(),
            version: self.version.clone(),
            kind: self.kind,
            mime_type: canonical_opt_str(self.mime_type.clone()),
            blake3: canonical_opt_str(self.blake3.clone()),
            local_blob_sha256: canonical_opt_str(self.local_blob_sha256.clone()),
            byte_size: self.byte_size,
            row_count: canonical_opt_json(self.row_count.clone()),
            columns: canonical_opt_json(self.columns.clone()),
            schema: canonical_opt_json(self.schema.clone()),
            catalog_sql_table: canonical_opt_str(self.catalog_sql_table.clone()),
            note: canonical_opt_str(self.note.clone()),
            origin: self.origin.normalized(),
            location: self.location.normalized(),
            verification: self.verification.normalized(),
            lineage: self.lineage.normalized(),
            extra,
        }
    }

    pub(super) fn is_suppressed(
        &self,
        ancestors: &BTreeSet<PublicationId>,
        resolved: &BTreeSet<PublicationId>,
    ) -> bool {
        ancestors.contains(&self.id) || resolved.contains(&self.id)
    }
}

/// Non-empty set of dataset publications with monotonic conflict acknowledgments,
/// per-ack causal watermarks (for exact deletion-epoch pruning), and deterministic
/// causal DAG Head / conflict-branch derivation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicationSet {
    pub(super) entries: BTreeMap<PublicationId, PublicationFacts>,
    pub(super) resolved_acks: BTreeSet<PublicationId>,
    pub(super) ack_watermarks: BTreeMap<PublicationId, (String, String)>,
}

pub(super) fn merge_ack_watermarks(
    dst: &mut BTreeMap<PublicationId, (String, String)>,
    src: &BTreeMap<PublicationId, (String, String)>,
) {
    for (k, (h, op)) in src {
        if h.is_empty() {
            continue;
        }
        match dst.get_mut(k) {
            Some(prev) => {
                if (h.as_str(), op.as_str()) > (prev.0.as_str(), prev.1.as_str()) {
                    *prev = (h.clone(), op.clone());
                }
            }
            None => {
                dst.insert(k.clone(), (h.clone(), op.clone()));
            }
        }
    }
}

pub(super) fn merge_resolved_and_watermarks(
    r1: &BTreeSet<PublicationId>,
    w1: &BTreeMap<PublicationId, (String, String)>,
    r2: &BTreeSet<PublicationId>,
    w2: &BTreeMap<PublicationId, (String, String)>,
) -> (BTreeSet<PublicationId>, BTreeMap<PublicationId, (String, String)>) {
    let mut resolved = r1.clone();
    resolved.extend(r2.iter().cloned());
    let mut watermarks = BTreeMap::new();
    merge_ack_watermarks(&mut watermarks, w1);
    merge_ack_watermarks(&mut watermarks, w2);
    // Any ack present in `resolved` without a finite watermark represents `UnwatermarkedInfinity`,
    // which dominates every finite watermark so `prune_t(A ⊔ B) == prune_t(A) ⊔ prune_t(B)` holds
    // even if a state contains an unwatermarked legacy acknowledgement.
    for id in r1 {
        if w1.get(id).is_none_or(|(h, _)| h.is_empty()) {
            watermarks.remove(id);
        }
    }
    for id in r2 {
        if w2.get(id).is_none_or(|(h, _)| h.is_empty()) {
            watermarks.remove(id);
        }
    }
    watermarks.retain(|k, (h, _)| resolved.contains(k) && !h.is_empty());
    (resolved, watermarks)
}

impl PublicationSet {
    /// Construct canonical [`AssetContentState`] (`Empty` or `Published`) from decoded entries
    /// and causal per-ack watermarks, normalizing every entry at ingress and deriving top-level
    /// `resolved_acks` + `ack_watermarks` consistently across duplicate `PublicationId`s.
    #[cfg(test)]
    pub(crate) fn from_entries(
        raw_entries: Vec<PublicationFacts>,
        ack_watermarks: BTreeMap<PublicationId, (String, String)>,
    ) -> AssetContentState {
        Self::from_entries_with_infinity_acks(raw_entries, ack_watermarks, BTreeSet::new())
    }

    pub(crate) fn from_entries_with_infinity_acks(
        raw_entries: Vec<PublicationFacts>,
        mut ack_watermarks: BTreeMap<PublicationId, (String, String)>,
        infinity_acks: BTreeSet<PublicationId>,
    ) -> AssetContentState {
        ack_watermarks.retain(|k, (h, _)| !h.is_empty() && !infinity_acks.contains(k));
        let mut entries: BTreeMap<PublicationId, PublicationFacts> = BTreeMap::new();
        let mut resolved_acks: BTreeSet<PublicationId> = ack_watermarks
            .keys()
            .chain(infinity_acks.iter())
            .cloned()
            .collect();
        for raw_entry in raw_entries {
            let entry = raw_entry.normalized();
            let e_hlc = entry.origin.hlc_sort().to_string();
            let e_op = entry.origin.op_id().to_string();
            for ack in &entry.resolved_acks {
                resolved_acks.insert(ack.clone());
                if !e_hlc.is_empty() && !infinity_acks.contains(ack) {
                    let replace = ack_watermarks.get(ack).is_none_or(|(ph, pop)| {
                        (e_hlc.as_str(), e_op.as_str()) > (ph.as_str(), pop.as_str())
                    });
                    if replace {
                        ack_watermarks.insert(ack.clone(), (e_hlc.clone(), e_op.clone()));
                    }
                }
            }
            let id = entry.id.clone();
            match entries.get(&id) {
                Some(prev) => {
                    let joined = prev.join(&entry);
                    entries.insert(id, joined);
                }
                None => {
                    entries.insert(id, entry);
                }
            }
        }
        ack_watermarks.retain(|k, (h, _)| {
            resolved_acks.contains(k) && !infinity_acks.contains(k) && !h.is_empty()
        });
        if entries.is_empty() {
            AssetContentState::Empty {
                resolved_acks,
                ack_watermarks,
            }
        } else {
            AssetContentState::Published(Self {
                entries,
                resolved_acks,
                ack_watermarks,
            })
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn resolved_acks(&self) -> &BTreeSet<PublicationId> {
        &self.resolved_acks
    }

    pub(crate) fn ack_watermarks(&self) -> &BTreeMap<PublicationId, (String, String)> {
        &self.ack_watermarks
    }

    pub fn get(&self, id: &PublicationId) -> Option<&PublicationFacts> {
        self.entries.get(id)
    }

    /// Publications in deterministic wire order `(hlc_sort, op_id, version_num, publication_id)`.
    pub fn ordered_entries(&self) -> Vec<&PublicationFacts> {
        let mut list: Vec<&PublicationFacts> = self.entries.values().collect();
        list.sort_by(|a, b| a.sort_key().cmp(&b.sort_key()));
        list
    }

    /// Single semantic authority computing `(Head, conflict_branches)` from the causal DAG.
    pub fn head_and_conflicts(&self) -> (&PublicationFacts, Vec<&PublicationFacts>) {
        let ordered = self.ordered_entries();
        let mut ancestors: BTreeSet<PublicationId> = BTreeSet::new();
        for e in &ordered {
            if let Some(parent) = &e.parent {
                ancestors.insert(parent.clone());
            }
        }
        let mut tips: Vec<&PublicationFacts> = ordered
            .iter()
            .copied()
            .filter(|e| !e.is_suppressed(&ancestors, &self.resolved_acks))
            .collect();
        if tips.is_empty() {
            tips = ordered;
            tips.sort_by(|a, b| b.origin_rank().cmp(&a.origin_rank()));
            return (tips[0], Vec::new());
        }
        tips.sort_by(|a, b| b.origin_rank().cmp(&a.origin_rank()));
        let head = tips[0];
        let conflicts = tips[1..].to_vec();
        (head, conflicts)
    }
}

/// Closed content-state machine for any `assets` row:
/// - `Other`: external, raw blob, skill bundle, or non-versioned asset (untouched by dataset join)
/// - `Empty`: versioned managed dataset whose publications are empty or all pruned by a tombstone
/// - `Published`: versioned managed dataset with a non-empty [`PublicationSet`]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssetContentState {
    Other,
    Empty {
        resolved_acks: BTreeSet<PublicationId>,
        ack_watermarks: BTreeMap<PublicationId, (String, String)>,
    },
    Published(PublicationSet),
}

impl AssetContentState {
    pub fn is_versioned(&self) -> bool {
        !matches!(self, Self::Other)
    }
}
