use thiserror::Error;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("invalid identifier: {0}")]
    InvalidIdentifier(String),
    #[error("invalid URL: {0}")]
    InvalidUrl(String),
    #[error("secret detected in payload: {0:?}")]
    SecretDetected(Vec<String>),
    #[error("revision conflict: expected {expected}, actual {actual}")]
    RevisionConflict { expected: String, actual: String },
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("forbidden: {0}")]
    Forbidden(String),
    #[error("validation error: {0}")]
    Validation(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
}
