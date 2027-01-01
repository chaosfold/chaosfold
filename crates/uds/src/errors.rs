use http::StatusCode;
use kernel_core::upgrade::{UpgradeRequiredInfo, UPGRADE_REQUIRED_ERROR_CODE};
use serde_json::Value;
use std::fmt;

/// Typed HTTP error returned by `UdsClient::request_ok` so CLI callers can inspect structured
/// status codes and machine-readable payloads (such as `409 upgrade_required`) without bypassing
/// `ARCH-E016` via `request_raw`.
#[derive(Debug, Clone)]
pub struct UdsHttpError {
    pub status: StatusCode,
    pub body: Value,
    pub message: String,
}

impl UdsHttpError {
    pub fn from_response(status: StatusCode, body: Value) -> Self {
        let message = format_uds_http_error_message(status, &body);
        Self {
            status,
            body,
            message,
        }
    }

    pub fn upgrade_required(&self) -> Option<UpgradeRequiredInfo> {
        if self.status != StatusCode::CONFLICT {
            return None;
        }
        if self.body.get("code").and_then(Value::as_str) != Some(UPGRADE_REQUIRED_ERROR_CODE) {
            return None;
        }
        let info_val = self.body.get("upgrade_required")?.clone();
        serde_json::from_value::<UpgradeRequiredInfo>(info_val).ok()
    }
}

impl fmt::Display for UdsHttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for UdsHttpError {}

pub(crate) fn format_uds_http_error_message(status: StatusCode, val: &Value) -> String {
    if status != StatusCode::CONFLICT && val.as_object().is_some_and(|m| m.len() == 1) {
        if let Some(msg) = val
            .get("error")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return format!("daemon returned HTTP {}: {}", status.as_u16(), msg);
        }
    }
    format!("daemon returned HTTP {}: {}", status.as_u16(), val)
}

pub(crate) fn format_uds_http_error(status: StatusCode, val: &Value) -> anyhow::Error {
    anyhow::Error::new(UdsHttpError::from_response(status, val.clone()))
}

pub fn find_uds_http_error(err: &anyhow::Error) -> Option<&UdsHttpError> {
    err.chain().find_map(|c| c.downcast_ref::<UdsHttpError>())
}

pub fn find_uds_upgrade_required(err: &anyhow::Error) -> Option<UpgradeRequiredInfo> {
    find_uds_http_error(err).and_then(UdsHttpError::upgrade_required)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kernel_core::upgrade::{UpgradeLayer, UpgradeSource};
    use serde_json::json;

    #[test]
    fn uds_http_error_preserves_display_and_extracts_upgrade_required() {
        let simple = format_uds_http_error(StatusCode::BAD_REQUEST, &json!({"error": "bad req"}));
        assert_eq!(simple.to_string(), "daemon returned HTTP 400: bad req");
        assert!(find_uds_upgrade_required(&simple).is_none());

        let info = UpgradeRequiredInfo::new(
            UpgradeLayer::Snapshot,
            UpgradeSource::Remote,
            5,
            vec![4],
            Some("0.3.0".into()),
        );
        let err = format_uds_http_error(StatusCode::CONFLICT, &info.http_409_body());
        let http_err = find_uds_http_error(&err).unwrap();
        assert_eq!(http_err.status, StatusCode::CONFLICT);
        assert_eq!(find_uds_upgrade_required(&err).unwrap(), info);

        let other_409 = format_uds_http_error(
            StatusCode::CONFLICT,
            &json!({"code": "revision_conflict", "error": "stale"}),
        );
        assert!(find_uds_upgrade_required(&other_409).is_none());
        let wrong_status = format_uds_http_error(StatusCode::BAD_REQUEST, &info.http_409_body());
        assert!(find_uds_upgrade_required(&wrong_status).is_none());
    }
}
