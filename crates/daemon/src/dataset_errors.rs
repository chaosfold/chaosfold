//! Leaf HTTP/anyhow error mapping for transport-agnostic `kernel_app::dataset::DatasetError`
//! (`Wave 2D`). Zero intra-crate imports so every daemon module can depend on it acyclically.

use anyhow::anyhow;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_app::dataset::DatasetError;
use kernel_store::RevisionConflictError;
use serde_json::json;

fn plain_err_resp(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(json!({ "error": msg.into() }))).into_response()
}

/// Map transport-agnostic [`DatasetError`] into a canonical Axum HTTP response.
pub(crate) fn dataset_error_to_response(err: DatasetError) -> Response {
    match err {
        DatasetError::BadRequest(msg) => plain_err_resp(StatusCode::BAD_REQUEST, msg),
        DatasetError::Forbidden(msg) => plain_err_resp(StatusCode::FORBIDDEN, msg),
        DatasetError::NotFound(msg) => plain_err_resp(StatusCode::NOT_FOUND, msg),
        DatasetError::Conflict(conflict) => {
            (StatusCode::CONFLICT, Json(conflict.to_wire_json())).into_response()
        }
        DatasetError::ConflictMessage(msg) => plain_err_resp(StatusCode::CONFLICT, msg),
        DatasetError::SecretDetected(patterns) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({
                "error": "secret_detected",
                "message": "Refused to persist content containing potential secrets",
                "patterns": patterns,
                "hint": "Remove secrets or set redact_mode = \"mask\" (or \"off\") in config.toml",
            })),
        )
            .into_response(),
        DatasetError::Unprocessable(msg) => plain_err_resp(StatusCode::UNPROCESSABLE_ENTITY, msg),
        DatasetError::UnprocessableJson(val) => {
            (StatusCode::UNPROCESSABLE_ENTITY, Json(val)).into_response()
        }
        DatasetError::BadGateway(msg) => plain_err_resp(StatusCode::BAD_GATEWAY, msg),
        DatasetError::Internal(msg) => plain_err_resp(StatusCode::INTERNAL_SERVER_ERROR, msg),
        DatasetError::InternalJson(val) => {
            (StatusCode::INTERNAL_SERVER_ERROR, Json(val)).into_response()
        }
    }
}

/// Map [`DatasetError`] for analytical query endpoints (`materialize`, `run_assertions`),
/// preserving structured 409 conflict JSON while prefixing plain bad-request errors.
pub(crate) fn dataset_error_to_prefixed_response(err: DatasetError, prefix: &str) -> Response {
    match err {
        DatasetError::BadRequest(msg) => {
            plain_err_resp(StatusCode::BAD_REQUEST, format!("{}: {}", prefix, msg))
        }
        other => dataset_error_to_response(other),
    }
}

/// Convert [`DatasetError`] to `anyhow::Error` for direct Rust callers (CLI / tests),
/// preserving [`RevisionConflictError`] downcasting when available.
pub(crate) fn dataset_error_to_anyhow(err: DatasetError) -> anyhow::Error {
    match err {
        DatasetError::Conflict(c) => {
            if let (Some(expected), Some(actual)) = (c.expected_revision, c.actual_revision) {
                return RevisionConflictError {
                    target: c.uri,
                    expected,
                    actual,
                }
                .into();
            }
            anyhow!("{}", c.detail)
        }
        DatasetError::BadRequest(m)
        | DatasetError::Forbidden(m)
        | DatasetError::NotFound(m)
        | DatasetError::ConflictMessage(m)
        | DatasetError::Unprocessable(m)
        | DatasetError::BadGateway(m)
        | DatasetError::Internal(m) => anyhow!("{}", m),
        DatasetError::SecretDetected(pats) => {
            anyhow!("secret detected: {}", pats.join(", "))
        }
        DatasetError::UnprocessableJson(v) | DatasetError::InternalJson(v) => anyhow!("{}", v),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dataset_conflict_message_maps_to_http_409_and_anyhow() {
        let resp = dataset_error_to_response(DatasetError::ConflictMessage("lease held".into()));
        assert_eq!(resp.status(), StatusCode::CONFLICT);
        let err = dataset_error_to_anyhow(DatasetError::ConflictMessage("lease held".into()));
        assert_eq!(err.to_string(), "lease held");
    }
}
