//! HTTP-free secret & privacy guard wrappers delegating to [`crate::common::guard`].

use super::error::DatasetError;
use crate::common::guard::{self, GuardError};
use kernel_store::Store;
use serde_json::Value;

impl From<GuardError> for DatasetError {
    fn from(err: GuardError) -> Self {
        match err {
            GuardError::SecretDetected(hits) => Self::SecretDetected(hits),
            GuardError::Unprocessable(msg) => Self::Unprocessable(msg),
            GuardError::Internal(msg) => Self::Internal(msg),
        }
    }
}

pub fn guard_text(store: &Store, text: &str) -> Result<String, DatasetError> {
    guard::guard_text(store, text).map_err(Into::into)
}

pub fn guard_mut(store: &Store, text: &mut String) -> Result<(), DatasetError> {
    guard::guard_mut(store, text).map_err(Into::into)
}

pub fn guard_fields_mut(store: &Store, fields: &mut [&mut String]) -> Result<(), DatasetError> {
    guard::guard_fields_mut(store, fields).map_err(Into::into)
}

pub fn guard_opt_mut(store: &Store, field: &mut Option<String>) -> Result<(), DatasetError> {
    guard::guard_opt_mut(store, field).map_err(Into::into)
}

pub fn guard_vec_mut(store: &Store, items: &mut [String]) -> Result<(), DatasetError> {
    guard::guard_vec_mut(store, items).map_err(Into::into)
}

pub fn guard_json_value(store: &Store, val: &mut Value) -> Result<(), DatasetError> {
    guard::guard_json_value(store, val).map_err(Into::into)
}
