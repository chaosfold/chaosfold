//! Structured HTTP-free dataset application errors, [`DatasetConflict`], and the
//! single authoritative CLI recovery hint formatter (`Wave 2D`).

use super::uri::{enrich_conflict_branches, find_head_summary};
use kernel_core::error::CoreError;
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
            let uri = if self.uri.is_empty() { "<uri>" } else { &self.uri };
            let rev = if self.current_revision.is_empty() {
                "<current_revision>"
            } else {
                &self.current_revision
            };
            format!(
                "Re-read current revision via `chaosfold data stat {uri}` and retry with `--expected-revision {rev}`."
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
    Forbidden(String),
    NotFound(String),
    Conflict(Box<DatasetConflict>),
    ConflictMessage(String),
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

    pub fn from_commit_error_scoped(
        store: &Store,
        err: anyhow::Error,
        context: Option<&str>,
        read_cap: &crate::common::CallerReadCap,
    ) -> Self {
        if let Some(rc) = err.downcast_ref::<RevisionConflictError>() {
            if !rc.target.is_empty() {
                match store.get_asset(&rc.target) {
                    Ok(Some(ex)) => {
                        if let Err(cp_err) =
                            read_cap.ensure_entity_in_scope(store, "dataset", &rc.target, &ex.scope_id)
                        {
                            return match cp_err {
                                crate::common::ControlPlaneError::Forbidden(msg) => Self::Forbidden(msg),
                                other => Self::Internal(other.to_string()),
                            };
                        }
                        let code = DatasetConflictCode::for_asset(Some(&ex));
                        return Self::conflict(DatasetConflict::from_store(
                            store,
                            &ex.uri,
                            Some(&ex),
                            code,
                            rc.to_string(),
                            Some(rc.expected.clone()),
                            Some(rc.actual.clone()),
                        ));
                    }
                    Ok(None) => match store.get_recipe_by_id_or_uri(&rc.target) {
                        Ok(Some(rcp)) => {
                            if let Err(cp_err) = read_cap.ensure_entity_in_scope(
                                store,
                                "recipe",
                                &rc.target,
                                &rcp.scope_id,
                            ) {
                                return match cp_err {
                                    crate::common::ControlPlaneError::Forbidden(msg) => Self::Forbidden(msg),
                                    other => Self::Internal(other.to_string()),
                                };
                            }
                        }
                        Ok(None) => {}
                        Err(lookup_err) => return Self::Internal(lookup_err.to_string()),
                    },
                    Err(lookup_err) => return Self::Internal(lookup_err.to_string()),
                }
            }
            let code = DatasetConflictCode::for_asset(None);
            return Self::conflict(DatasetConflict::from_store(
                store,
                &rc.target,
                None,
                code,
                rc.to_string(),
                Some(rc.expected.clone()),
                Some(rc.actual.clone()),
            ));
        }
        Self::from_commit_error(store, err, context)
    }

    /// Map a `Store::commit_*` error into its domain [`DatasetError`] classification:
    /// [`RevisionConflictError`] / [`CoreError::RevisionConflict`] -> `Conflict` (409),
    /// [`CoreError::Conflict`] -> `ConflictMessage` (409),
    /// [`CoreError::SecretDetected`] -> `SecretDetected` (422),
    /// [`CoreError::Validation`] / `InvalidIdentifier` / `InvalidUrl` -> `BadRequest` (400),
    /// [`CoreError::NotFound`] -> `NotFound` (404),
    /// fallback -> [`DatasetError::Internal`] (500).
    pub fn from_commit_error(store: &Store, err: anyhow::Error, context: Option<&str>) -> Self {
        if let Some(rc) = err.downcast_ref::<RevisionConflictError>() {
            return Self::conflict(DatasetConflict::from_revision_conflict(store, rc));
        }
        if let Some(core_err) = err.downcast_ref::<CoreError>() {
            match core_err {
                CoreError::RevisionConflict { expected, actual } => {
                    let rc = RevisionConflictError {
                        target: String::new(),
                        expected: expected.clone(),
                        actual: actual.clone(),
                    };
                    return Self::conflict(DatasetConflict::from_revision_conflict(store, &rc));
                }
                CoreError::SecretDetected(hits) => return Self::SecretDetected(hits.clone()),
                CoreError::Validation(msg)
                | CoreError::InvalidIdentifier(msg)
                | CoreError::InvalidUrl(msg) => return Self::BadRequest(msg.clone()),
                CoreError::Conflict(msg) => return Self::ConflictMessage(msg.clone()),
                CoreError::NotFound(msg) => return Self::NotFound(msg.clone()),
                CoreError::Forbidden(msg) => return Self::Forbidden(msg.clone()),
                CoreError::Io(_) | CoreError::Serde(_) => {}
            }
        }
        match context {
            Some(prefix) => Self::Internal(format!("{}: {}", prefix, err)),
            None => Self::Internal(err.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dataset_from_commit_error_maps_core_and_revision_variants() {
        let td = tempfile::tempdir().unwrap();
        let store = Store::open(td.path()).unwrap();

        let rc = DatasetError::from_commit_error(
            &store,
            RevisionConflictError {
                target: "data://shared/demo/t".into(),
                expected: "r1".into(),
                actual: "r2".into(),
            }
            .into(),
            None,
        );
        assert!(matches!(rc, DatasetError::Conflict(ref c) if c.expected_revision.as_deref() == Some("r1")));

        let core_rc = DatasetError::from_commit_error(
            &store,
            CoreError::RevisionConflict {
                expected: "e1".into(),
                actual: "a1".into(),
            }
            .into(),
            None,
        );
        match core_rc {
            DatasetError::Conflict(ref c) => {
                assert_eq!(c.actual_revision.as_deref(), Some("a1"));
                let hint = c.format_recovery_hint();
                assert!(hint.contains("chaosfold data stat <uri>"), "hint: {hint}");
                assert!(hint.contains("--expected-revision a1"), "hint: {hint}");
            }
            other => panic!("expected Conflict, got {other:?}"),
        }

        let sec = DatasetError::from_commit_error(
            &store,
            CoreError::SecretDetected(vec!["token".into()]).into(),
            None,
        );
        assert!(matches!(sec, DatasetError::SecretDetected(ref hits) if hits == &vec!["token".to_string()]));

        for bad in [
            CoreError::Validation("invalid schema".into()),
            CoreError::InvalidIdentifier("bad slug".into()),
            CoreError::InvalidUrl("bad url".into()),
        ] {
            let mapped = DatasetError::from_commit_error(&store, bad.into(), None);
            assert!(matches!(mapped, DatasetError::BadRequest(_)));
        }

        let conf = DatasetError::from_commit_error(
            &store,
            CoreError::Conflict("concurrent mutation".into()).into(),
            None,
        );
        assert!(matches!(conf, DatasetError::ConflictMessage(ref m) if m == "concurrent mutation"));

        let empty_hint = DatasetRecoveryOptions {
            uri: String::new(),
            current_revision: String::new(),
            head_selector: "head".into(),
            first_conflict_selector: None,
            crystallized_slug: None,
            supports_parquet_diff: true,
        }
        .format_cli_hint();
        assert!(empty_hint.contains("chaosfold data stat <uri>"));
        assert!(empty_hint.contains("--expected-revision <current_revision>"));

        let missing = DatasetError::from_commit_error(
            &store,
            CoreError::NotFound("missing asset".into()).into(),
            None,
        );
        assert!(matches!(missing, DatasetError::NotFound(ref m) if m == "missing asset"));

        let io_err = DatasetError::from_commit_error(
            &store,
            CoreError::Io(std::io::Error::other("io fail")).into(),
            Some("commit failed"),
        );
        assert!(matches!(io_err, DatasetError::Internal(ref m) if m.starts_with("commit failed:")));

        let plain = DatasetError::from_commit_error(&store, anyhow::anyhow!("plain err"), None);
        assert!(matches!(plain, DatasetError::Internal(ref m) if m == "plain err"));
    }
}
