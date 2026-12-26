//! Single authoritative HTTP-free SecretGuard field sanitization helpers (`Step A1`).
//!
//! Operates directly over [`Store::guard_text`] and propagates non-secret internal errors
//! cleanly (never silently degrading via `unwrap_or_default`).

use kernel_core::error::CoreError;
use kernel_store::Store;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardError {
    SecretDetected(Vec<String>),
    Unprocessable(String),
    Internal(String),
}

pub fn guard_text(store: &Store, text: &str) -> Result<String, GuardError> {
    match store.guard_text(text) {
        Ok(clean) => Ok(clean),
        Err(CoreError::SecretDetected(hits)) => Err(GuardError::SecretDetected(hits)),
        Err(other) => Err(GuardError::Internal(other.to_string())),
    }
}

pub fn guard_mut(store: &Store, text: &mut String) -> Result<(), GuardError> {
    *text = guard_text(store, text)?;
    Ok(())
}

pub fn guard_fields_mut(store: &Store, fields: &mut [&mut String]) -> Result<(), GuardError> {
    for field in fields {
        guard_mut(store, field)?;
    }
    Ok(())
}

pub fn guard_opt_mut(store: &Store, field: &mut Option<String>) -> Result<(), GuardError> {
    if let Some(s) = field.as_mut() {
        guard_mut(store, s)?;
    }
    Ok(())
}

pub fn guard_vec_mut(store: &Store, items: &mut [String]) -> Result<(), GuardError> {
    for item in items {
        guard_mut(store, item)?;
    }
    Ok(())
}

pub fn guard_opt_vec_mut(store: &Store, items: &mut Option<Vec<String>>) -> Result<(), GuardError> {
    if let Some(v) = items.as_mut() {
        guard_vec_mut(store, v)?;
    }
    Ok(())
}

pub fn guard_json_value(store: &Store, val: &mut Value) -> Result<(), GuardError> {
    match val {
        Value::String(s) => guard_mut(store, s),
        Value::Array(arr) => {
            for item in arr {
                guard_json_value(store, item)?;
            }
            Ok(())
        }
        Value::Object(map) => {
            for (k, v) in map.iter_mut() {
                let clean_k = guard_text(store, k)?;
                if clean_k != *k {
                    return Err(GuardError::Unprocessable(
                        "JSON object field names cannot contain secrets or <private> tags".into(),
                    ));
                }
                guard_json_value(store, v)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}
