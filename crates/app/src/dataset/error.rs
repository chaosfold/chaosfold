//! Structured HTTP-free dataset application errors, [`DatasetConflict`], and the
//! single authoritative CLI recovery hint formatter (`Wave 2D`).

use super::uri::{enrich_conflict_branches, find_head_summary};
use kernel_core::models::AssetRecord;
use kernel_store::{extract_head_publication_id_for_asset, RevisionConflictError, Store};
use serde_json::{json, Value};

/// Machine-readable conflict classification shared across `data put`, `data put_batch`,
/// `data resolve`, and `query materialize`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatasetConflictCode {
    DatasetConflict,
    RevisionConflict,
}

impl DatasetConflictCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DatasetConflict => "dataset_conflict",
            Self::RevisionConflict => "revision_conflict",
        }
    }

    /// Single semantic authority classifying a conflict against an asset's current state.
    pub fn for_asset(existing: Option<&AssetRecord>) -> Self {
        if existing.is_some_and(|a| !kernel_store::extract_asset_conflict_branches(&a.provenance).is_empty())
        {
            Self::DatasetConflict
        } else {
            Self::RevisionConflict
        }
    }
}

/// Structured recovery metadata enabling deterministic CLI hint formatting and programmatic
/// agent recovery without re-parsing error strings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatasetRecoveryOptions {
    pub uri: String,
    pub current_revision: String,
    pub head_selector: String,
    pub first_conflict_selector: Option<String>,
    pub crystallized_slug: Option<String>,
    pub supports_parquet_diff: bool,
}

impl DatasetRecoveryOptions {
    /// Single semantic authority rendering the actionable CLI recovery hint across
    /// structured datasets (`data://...`) and crystallized datasets (`dataset://crystallized/...`).
    pub fn format_cli_hint(&self) -> String {
        if let Some(ref first_conflict) = self.first_conflict_selector {
            let publish_cmd = match &self.crystallized_slug {
                Some(slug) => format!(
                    "chaosfold query materialize '<SQL>' --slug {slug} --expected-revision {} --resolve-conflicts all",
                    self.current_revision
                ),
                None => format!(
                    "chaosfold data put {} --file <merged> --expected-revision {} --resolve-conflicts all",
                    self.uri, self.current_revision
                ),
            };
            let diff_clause = if self.supports_parquet_diff {
                format!(
                    " or `chaosfold data diff {}@{} {}@{first_conflict}`",
                    self.uri, self.head_selector, self.uri
                )
            } else {
                String::new()
            };
            format!(
                "Inspect branches with `chaosfold data head {}@{}` / `chaosfold data head {}@{first_conflict}`{diff_clause}, then resolve with `chaosfold data resolve {} --keep <head|pub_id> --expected-revision {}` or `{publish_cmd}`.",
                self.uri,
                self.head_selector,
                self.uri,
                self.uri,
                self.current_revision
            )
        } else {
            format!(
                "Re-read current revision via `chaosfold data stat {}` and retry with `--expected-revision {}`.",
                self.uri, self.current_revision
            )
        }
    }
}

/// Authoritative structured dataset conflict payload returned on optimistic-concurrency
/// mismatches or unresolved concurrent publication forks.
#[derive(Debug, Clone)]
pub struct DatasetConflict {
    pub code: DatasetConflictCode,
    pub detail: String,
    pub uri: String,
    pub expected_revision: Option<String>,
    pub actual_revision: Option<String>,
    pub current_revision: String,
    pub current_version: String,
    pub blake3: String,
    pub head_publication_id: Option<String>,
    pub head: Value,
    pub conflict_branches: Vec<Value>,
    pub recovery: DatasetRecoveryOptions,
    pub current: Option<AssetRecord>,
}

fn build_recovery_options(
    uri: &str,
    cur_rev: &str,
    existing: Option<&AssetRecord>,
    head_publication_id: Option<&str>,
    head: &Value,
    conflict_branches: &[Value],
) -> DatasetRecoveryOptions {
    let head_selector = head
        .get("publication_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or(head_publication_id)
        .unwrap_or("head")
        .to_string();
    let first_conflict_selector = conflict_branches.first().map(|c| {
        c.get("publication_id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("<pub_id>")
            .to_string()
    });
    let head_kind = head
        .get("kind")
        .and_then(Value::as_str)
        .or_else(|| existing.map(|a| a.kind.as_str()))
        .unwrap_or("");
    let first_conflict_kind = conflict_branches
        .first()
        .and_then(|c| c.get("kind").and_then(Value::as_str))
        .unwrap_or(head_kind);
    DatasetRecoveryOptions {
        uri: uri.to_string(),
        current_revision: cur_rev.to_string(),
        head_selector,
        first_conflict_selector,
        crystallized_slug: uri.strip_prefix("dataset://crystallized/").map(ToString::to_string),
        supports_parquet_diff: head_kind != "structured_json"
            && first_conflict_kind != "structured_json",
    }
}

impl DatasetConflict {
    pub fn from_store(
        store: &Store,
        uri: &str,
        existing: Option<&AssetRecord>,
        code: DatasetConflictCode,
        detail: String,
        expected_revision: Option<String>,
        actual_revision: Option<String>,
    ) -> Self {
        let cur_rev = existing
            .map(|a| a.revision.clone())
            .or_else(|| actual_revision.clone())
            .unwrap_or_default();
        let cur_ver = existing
            .map(|a| a.current_version.clone())
            .unwrap_or_default();
        let cur_b3 = existing
            .and_then(|a| {
                a.provenance
                    .get("latest_blake3")
                    .or_else(|| a.provenance.get("blake3_hash"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .or_else(|| (!a.local_blob_sha256.is_empty()).then_some(a.local_blob_sha256.as_str()))
            })
            .unwrap_or("")
            .to_string();
        let head_publication_id = existing.and_then(extract_head_publication_id_for_asset);
        let head = existing
            .map(|a| find_head_summary(store, a))
            .unwrap_or(Value::Null);
        let conflict_branches = existing
            .map(|a| enrich_conflict_branches(store, a))
            .unwrap_or_default();
        let recovery = build_recovery_options(
            uri,
            &cur_rev,
            existing,
            head_publication_id.as_deref(),
            &head,
            &conflict_branches,
        );
        Self {
            code,
            detail,
            uri: uri.to_string(),
            expected_revision,
            actual_revision,
            current_revision: cur_rev,
            current_version: cur_ver,
            blake3: cur_b3,
            head_publication_id,
            head,
            conflict_branches,
            recovery,
            current: existing.cloned(),
        }
    }

    pub fn from_revision_conflict(store: &Store, rc: &RevisionConflictError) -> Self {
        let existing = (!rc.target.is_empty())
            .then(|| store.get_asset(&rc.target).ok().flatten())
            .flatten();
        let uri = existing
            .as_ref()
            .map(|a| a.uri.clone())
            .unwrap_or_else(|| rc.target.clone());
        let code = DatasetConflictCode::for_asset(existing.as_ref());
        Self::from_store(
            store,
            &uri,
            existing.as_ref(),
            code,
            rc.to_string(),
            Some(rc.expected.clone()),
            Some(rc.actual.clone()),
        )
    }

    pub fn format_recovery_hint(&self) -> String {
        self.recovery.format_cli_hint()
    }

    /// Canonical wire JSON body shared across all HTTP 409 conflict endpoints.
    pub fn to_wire_json(&self) -> Value {
        let mut obj = json!({
            "error": self.detail,
            "code": self.code.as_str(),
            "uri": self.uri,
            "current_revision": self.current_revision,
            "current_version": self.current_version,
            "blake3": self.blake3,
            "head_publication_id": self.head_publication_id,
            "head": self.head,
            "conflict_branches": self.conflict_branches,
            "recovery_hint": self.format_recovery_hint(),
            "current": self.current,
        });
        let map = obj.as_object_mut().expect("conflict json object");
        if let Some(ref exp) = self.expected_revision {
            map.insert("expected_revision".into(), json!(exp));
        }
        if let Some(ref act) = self.actual_revision {
            map.insert("actual_revision".into(), json!(act));
        }
        obj
    }
}

/// Transport-agnostic domain error returned by all `kernel-app` dataset use cases.
#[derive(Debug)]
pub enum DatasetError {
    BadRequest(String),
    NotFound(String),
    Conflict(Box<DatasetConflict>),
    SecretDetected(Vec<String>),
    Unprocessable(String),
    UnprocessableJson(Value),
    BadGateway(String),
    Internal(String),
    InternalJson(Value),
}

impl DatasetError {
    pub fn conflict(conflict: DatasetConflict) -> Self {
        Self::Conflict(Box::new(conflict))
    }

    pub fn bad_request(err: impl std::fmt::Display) -> Self {
        Self::BadRequest(err.to_string())
    }

    pub fn internal(err: impl std::fmt::Display) -> Self {
        Self::Internal(err.to_string())
    }

    /// Map a `Store::commit_*` error into a structured [`DatasetConflict`] on
    /// [`RevisionConflictError`] or [`DatasetError::Internal`] otherwise.
    pub fn from_commit_error(store: &Store, err: anyhow::Error, context: Option<&str>) -> Self {
        if let Some(rc) = err.downcast_ref::<RevisionConflictError>() {
            return Self::conflict(DatasetConflict::from_revision_conflict(store, rc));
        }
        match context {
            Some(prefix) => Self::Internal(format!("{}: {}", prefix, err)),
            None => Self::Internal(err.to_string()),
        }
    }
}
