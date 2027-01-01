mod compile;
mod eval;
mod exact_decimal;
mod kpi;
mod ratchet;
mod scaffold;
mod schema_validate;
mod sql_security;

pub use compile::{
    compile_and_run_view, compile_and_run_view_with_limits, ViewExecLimits, ViewRunMeta,
};
pub use eval::eval_single_assertion;
pub use scaffold::{
    build_scaffold_view_spec, inspect_parquet_for_scaffold, ScaffoldCategoryCol,
    ScaffoldDatasetInput, ScaffoldParquetMeta,
};
pub use sql_security::validate_strict_view_query_sql;

use crate::AnalyticalFormat;
use datafusion::arrow::datatypes::DataType;
use kernel_core::view::{AssertionSeverity, ViewSpec, ViewTone};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub const VIEW_SQL_TIMEOUT_MS: u64 = 5_000;
pub const MAX_VIEW_EVAL_ROWS: usize = 50_000;

#[derive(Debug, Clone)]
pub enum ViewSourceData {
    File {
        path: PathBuf,
        format: AnalyticalFormat,
    },
    ParquetBytes(Vec<u8>),
}

#[derive(Debug, Clone)]
pub struct ViewInputSource {
    pub alias: String,
    pub asset_uri: String,
    pub version: String,
    pub blake3_hash: String,
    pub data: ViewSourceData,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvaluatedAssertion {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub severity: AssertionSeverity,
    pub target: String,
    pub rule_type: String,
    pub passed: bool,
    pub detail: String,
    pub observed: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvaluatedKpi {
    pub label: String,
    pub value: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<ViewTone>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuerySnapshot {
    pub columns: Vec<String>,
    pub rows: Vec<Map<String, Value>>,
    pub total_rows: usize,
    pub row_count: usize,
    pub truncated: bool,
    pub assertions: Vec<EvaluatedAssertion>,
    pub passed: bool,
    pub error_failures: usize,
    pub warn_failures: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ViewSnapshot {
    pub uri: String,
    pub title: String,
    pub description: String,
    pub version: i32,
    pub revision: String,
    pub fingerprint: String,
    pub passed: bool,
    pub error_failures: usize,
    pub warn_failures: usize,
    pub input_versions: BTreeMap<String, String>,
    pub spec: ViewSpec,
    pub queries: BTreeMap<String, QuerySnapshot>,
    pub block_kpis: BTreeMap<String, Vec<EvaluatedKpi>>,
    #[serde(default)]
    pub updated_at: String,
    pub generated_at: String,
}

pub fn compute_view_fingerprint(view_revision: &str, sources: &[ViewInputSource]) -> String {
    let mut sorted: Vec<(&str, &str, &str)> = sources
        .iter()
        .map(|s| (s.alias.as_str(), s.version.as_str(), s.blake3_hash.as_str()))
        .collect();
    sorted.sort_unstable();
    let mut hasher = blake3::Hasher::new();
    hasher.update(view_revision.as_bytes());
    for (alias, ver, hash) in sorted {
        hasher.update(b"|");
        hasher.update(alias.as_bytes());
        hasher.update(b":");
        hasher.update(ver.as_bytes());
        hasher.update(b":");
        hasher.update(hash.as_bytes());
    }
    hasher.finalize().to_hex()[..24].to_string()
}

pub fn is_numeric_arrow_type(dt: &DataType) -> bool {
    matches!(
        dt,
        DataType::Int8
            | DataType::Int16
            | DataType::Int32
            | DataType::Int64
            | DataType::UInt8
            | DataType::UInt16
            | DataType::UInt32
            | DataType::UInt64
            | DataType::Float16
            | DataType::Float32
            | DataType::Float64
            | DataType::Decimal128(_, _)
            | DataType::Decimal256(_, _)
    )
}

pub fn is_numeric_type_str(type_str: &str) -> bool {
    let u = type_str.to_ascii_uppercase();
    u.starts_with("INT")
        || u.starts_with("UINT")
        || u.starts_with("FLOAT")
        || u.starts_with("DECIMAL")
        || u.contains("DOUBLE")
}

/// Detect silent column type degradation (`Numeric -> Utf8`) across dataset versions on `chaosfold data put`.
pub fn check_dataset_schema_degradation(prev_schema: &Value, next_schema: &Value) -> Option<String> {
    let prev_fields = prev_schema.get("fields")?.as_array()?;
    let next_fields = next_schema.get("fields")?.as_array()?;
    let mut prev_map = BTreeMap::new();
    for f in prev_fields {
        if let (Some(n), Some(dt)) = (
            f.get("name").and_then(Value::as_str),
            f.get("data_type").and_then(Value::as_str),
        ) {
            prev_map.insert(n, dt);
        }
    }
    for f in next_fields {
        if let (Some(n), Some(next_dt)) = (
            f.get("name").and_then(Value::as_str),
            f.get("data_type").and_then(Value::as_str),
        ) {
            if let Some(&prev_dt) = prev_map.get(n) {
                let next_upper = next_dt.to_ascii_uppercase();
                let degraded_to_str = next_upper.contains("UTF8") || next_upper.contains("STRING");
                if is_numeric_type_str(prev_dt) && degraded_to_str {
                    return Some(format!(
                        "Column '{}' degraded from numeric ({}) to string ({}) — remove non-numeric strings (e.g. 'N/A', 'TBD', currency symbols) before saving.",
                        n, prev_dt, next_dt
                    ));
                }
            }
        }
    }
    None
}
