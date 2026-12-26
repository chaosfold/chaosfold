//! Shared HTTP-free control-plane error taxonomy (`Step A1`).
//!
//! Keeps domain-specific contracts intact (e.g., `DatasetConflict` stays in `crate::dataset::error`)
//! while providing a single semantic error type for pure control-plane application services.

use super::guard::GuardError;
use kernel_store::RevisionConflictError;
use serde_json::Value;
use std::fmt;

#[derive(Debug)]
pub enum ControlPlaneError {
    BadRequest(String),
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
    pub fn from_revision_or_internal(err: anyhow::Error, current: Value) -> Self {
        if let Some(conflict) = err.downcast_ref::<RevisionConflictError>() {
            return Self::RevisionConflict {
                expected: conflict.expected.clone(),
                actual: conflict.actual.clone(),
                current,
            };
        }
        Self::Internal(err.to_string())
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
