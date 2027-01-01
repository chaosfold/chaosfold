//! Shared HTTP-free control-plane error taxonomy (`Step A1`).
//!
//! Keeps domain-specific contracts intact (e.g., `DatasetConflict` stays in `crate::dataset::error`)
//! while providing a single semantic error type for pure control-plane application services.

use super::guard::GuardError;
use kernel_core::error::CoreError;
use kernel_store::RevisionConflictError;
use serde_json::Value;
use std::fmt;

#[derive(Debug)]
pub enum ControlPlaneError {
    BadRequest(String),
    Forbidden(String),
    NotFound(String),
    ConflictMessage(String),
    RevisionConflict {
        expected: String,
        actual: String,
        current: Value,
    },
    SecretDetected(Vec<String>),
    Unprocessable(String),
    Internal(String),
}

impl ControlPlaneError {
    /// Single semantic authority mapping `Store::commit_*` errors into HTTP-free domain errors:
    /// `RevisionConflictError` / `CoreError::RevisionConflict` -> `RevisionConflict` (409),
    /// `CoreError::SecretDetected` -> `SecretDetected` (422),
    /// `CoreError::Validation` / `InvalidIdentifier` / `InvalidUrl` -> `BadRequest` (400),
    /// `CoreError::Conflict` -> `ConflictMessage` (409),
    /// `CoreError::NotFound` -> `NotFound` (404),
    /// fallback -> `Internal` (500).
    pub fn from_commit_error(err: anyhow::Error, current: Value) -> Self {
        if let Some(conflict) = err.downcast_ref::<RevisionConflictError>() {
            return Self::RevisionConflict {
                expected: conflict.expected.clone(),
                actual: conflict.actual.clone(),
                current,
            };
        }
        if let Some(core_err) = err.downcast_ref::<CoreError>() {
            return match core_err {
                CoreError::RevisionConflict { expected, actual } => Self::RevisionConflict {
                    expected: expected.clone(),
                    actual: actual.clone(),
                    current,
                },
                CoreError::SecretDetected(hits) => Self::SecretDetected(hits.clone()),
                CoreError::Validation(msg)
                | CoreError::InvalidIdentifier(msg)
                | CoreError::InvalidUrl(msg) => Self::BadRequest(msg.clone()),
                CoreError::Conflict(msg) => Self::ConflictMessage(msg.clone()),
                CoreError::NotFound(msg) => Self::NotFound(msg.clone()),
                CoreError::Forbidden(msg) => Self::Forbidden(msg.clone()),
                CoreError::Io(_) | CoreError::Serde(_) => Self::Internal(err.to_string()),
            };
        }
        Self::Internal(err.to_string())
    }

    pub fn from_revision_or_internal(err: anyhow::Error, current: Value) -> Self {
        Self::from_commit_error(err, current)
    }
}

impl From<GuardError> for ControlPlaneError {
    fn from(err: GuardError) -> Self {
        match err {
            GuardError::SecretDetected(hits) => Self::SecretDetected(hits),
            GuardError::Unprocessable(msg) => Self::Unprocessable(msg),
            GuardError::Internal(msg) => Self::Internal(msg),
        }
    }
}

impl fmt::Display for ControlPlaneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadRequest(msg)
            | Self::Forbidden(msg)
            | Self::NotFound(msg)
            | Self::ConflictMessage(msg)
            | Self::Unprocessable(msg)
            | Self::Internal(msg) => f.write_str(msg),
            Self::RevisionConflict { expected, actual, .. } => {
                write!(f, "revision conflict: expected '{expected}', actual '{actual}'")
            }
            Self::SecretDetected(hits) => {
                write!(f, "secret_detected: {}", hits.join(", "))
            }
        }
    }
}

impl std::error::Error for ControlPlaneError {}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn from_commit_error_classifies_all_domain_error_variants() {
        let rev = ControlPlaneError::from_commit_error(
            RevisionConflictError {
                target: "ws_1".into(),
                expected: "r1".into(),
                actual: "r2".into(),
            }
            .into(),
            json!({ "id": "ws_1" }),
        );
        assert!(matches!(
            rev,
            ControlPlaneError::RevisionConflict { ref expected, ref actual, .. }
            if expected == "r1" && actual == "r2"
        ));

        let core_rev = ControlPlaneError::from_commit_error(
            CoreError::RevisionConflict {
                expected: "e1".into(),
                actual: "a1".into(),
            }
            .into(),
            json!(null),
        );
        assert!(matches!(
            core_rev,
            ControlPlaneError::RevisionConflict { ref expected, ref actual, .. }
            if expected == "e1" && actual == "a1"
        ));

        let secret = ControlPlaneError::from_commit_error(
            CoreError::SecretDetected(vec!["api_key".into()]).into(),
            json!(null),
        );
        assert!(matches!(secret, ControlPlaneError::SecretDetected(ref hits) if hits == &vec!["api_key".to_string()]));

        for bad in [
            CoreError::Validation("bad field".into()),
            CoreError::InvalidIdentifier("bad id".into()),
            CoreError::InvalidUrl("bad url".into()),
        ] {
            let mapped = ControlPlaneError::from_commit_error(bad.into(), json!(null));
            assert!(matches!(mapped, ControlPlaneError::BadRequest(_)));
        }

        let conflict = ControlPlaneError::from_commit_error(
            CoreError::Conflict("lease held".into()).into(),
            json!(null),
        );
        assert!(matches!(conflict, ControlPlaneError::ConflictMessage(ref m) if m == "lease held"));

        let missing = ControlPlaneError::from_commit_error(
            CoreError::NotFound("missing row".into()).into(),
            json!(null),
        );
        assert!(matches!(missing, ControlPlaneError::NotFound(ref m) if m == "missing row"));

        let io_err = ControlPlaneError::from_commit_error(
            CoreError::Io(std::io::Error::other("disk")).into(),
            json!(null),
        );
        assert!(matches!(io_err, ControlPlaneError::Internal(ref m) if m.contains("disk")));

        let fallback = ControlPlaneError::from_revision_or_internal(
            anyhow::anyhow!("unexpected boom"),
            json!(null),
        );
        assert!(matches!(fallback, ControlPlaneError::Internal(ref m) if m == "unexpected boom"));
    }
}
