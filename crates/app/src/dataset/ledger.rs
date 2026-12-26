//! Primary-key ledger row parsing and deterministic scalar-column upsert merging.

use anyhow::{anyhow, Result};
use kernel_data::{
    canonical_cell_token, decode_scalar_parquet_rows, extract_parquet_decimal_types,
    ingest_tabular_bytes_to_parquet, PreservedDecimalType,
};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

pub const DEFAULT_INGEST_MAX_ROWS: usize = 500_000;
pub const DEFAULT_INGEST_TIMEOUT_MS: u64 = 15_000;

pub async fn parse_rows_for_ledger(
    raw_bytes: &[u8],
    format_hint: Option<&str>,
) -> Result<Vec<Map<String, Value>>> {
    let (rows, _) = parse_rows_for_ledger_with_decimals(raw_bytes, format_hint).await?;
    Ok(rows)
}

pub async fn parse_rows_for_ledger_with_decimals(
    raw_bytes: &[u8],
    format_hint: Option<&str>,
) -> Result<(Vec<Map<String, Value>>, BTreeMap<String, PreservedDecimalType>)> {
    let hint = format_hint
        .map(|s| s.trim().trim_start_matches('.').to_ascii_lowercase())
        .unwrap_or_default();
    if raw_bytes.starts_with(b"PAR1") || hint == "parquet" {
        let decimals = extract_parquet_decimal_types(raw_bytes)?;
        let rows = match decode_scalar_parquet_rows(raw_bytes, DEFAULT_INGEST_MAX_ROWS)? {
            Ok((_, rows)) => rows,
            Err(nested_msg) => return Err(anyhow!(nested_msg)),
        };
        return Ok((rows, decimals));
    }
    let trimmed_opt = matches!(hint.as_str(), "" | "json" | "jsonl" | "ndjson")
        .then(|| std::str::from_utf8(raw_bytes).ok())
        .flatten()
        .map(str::trim);
    if let Some(trimmed) = trimmed_opt {
        if trimmed.starts_with('[') {
            let arr: Vec<Map<String, Value>> = serde_json::from_str(trimmed)
                .map_err(|e| anyhow!("invalid JSON object array for ledger: {}", e))?;
            return Ok((arr, BTreeMap::new()));
        }
        if trimmed.starts_with('{') {
            let mut rows = Vec::new();
            for line in trimmed.lines().map(str::trim).filter(|l| !l.is_empty()) {
                let obj: Map<String, Value> = serde_json::from_str(line)
                    .map_err(|e| anyhow!("invalid JSONL row: {}", e))?;
                rows.push(obj);
            }
            return Ok((rows, BTreeMap::new()));
        }
    }
    let mat = ingest_tabular_bytes_to_parquet(
        raw_bytes,
        format_hint,
        DEFAULT_INGEST_MAX_ROWS,
        DEFAULT_INGEST_TIMEOUT_MS,
    )
    .await?;
    let decimals = extract_parquet_decimal_types(&mat.parquet_bytes)?;
    let rows = match decode_scalar_parquet_rows(&mat.parquet_bytes, DEFAULT_INGEST_MAX_ROWS)? {
        Ok((_, rows)) => rows,
        Err(msg) => return Err(anyhow!(msg)),
    };
    Ok((rows, decimals))
}

fn pk_tuple_for_row(
    row: &Map<String, Value>,
    pk_cols: &[String],
    decimal_cols: &BTreeMap<String, PreservedDecimalType>,
) -> Result<Vec<String>> {
    let mut key = Vec::with_capacity(pk_cols.len());
    for pk in pk_cols {
        let val = row
            .get(pk)
            .filter(|v| !v.is_null())
            .ok_or_else(|| anyhow!("every row must contain non-null --pk column '{}'", pk))?;
        key.push(canonical_cell_token(val, decimal_cols.contains_key(pk)));
    }
    Ok(key)
}

fn validate_pk_columns(pk_cols: &[String]) -> Result<()> {
    for pk in pk_cols {
        let valid = pk.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && pk.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid {
            return Err(anyhow!("invalid --pk column identifier '{}'", pk));
        }
    }
    Ok(())
}

fn normalize_decimal_cells_for_jsonl(
    row: &mut Map<String, Value>,
    decimal_cols: &BTreeMap<String, PreservedDecimalType>,
) {
    for col in decimal_cols.keys() {
        if let Some(val) = row.get_mut(col) {
            if let Value::Number(n) = val {
                *val = Value::String(n.to_string());
            } else if let Value::String(s) = val {
                let trimmed = s.trim();
                if trimmed.len() != s.len() {
                    *s = trimmed.to_string();
                }
            }
        }
    }
}

pub fn merge_rows_by_pk(
    merged: Vec<Map<String, Value>>,
    incoming: Vec<Map<String, Value>>,
    pk_cols: &[String],
) -> Result<(Vec<u8>, Vec<String>)> {
    merge_rows_by_pk_with_decimals(merged, incoming, pk_cols, &BTreeMap::new())
}

pub fn merge_rows_by_pk_with_decimals(
    mut merged: Vec<Map<String, Value>>,
    incoming: Vec<Map<String, Value>>,
    pk_cols: &[String],
    decimal_cols: &BTreeMap<String, PreservedDecimalType>,
) -> Result<(Vec<u8>, Vec<String>)> {
    validate_pk_columns(pk_cols)?;
    if incoming.is_empty() {
        return Err(anyhow!("--pk merge requires at least one incoming row"));
    }
    let had_prev = !merged.is_empty();
    let mut all_cols: Vec<String> = Vec::new();
    let mut col_set: HashSet<String> = HashSet::new();
    let mut pk_index: HashMap<Vec<String>, usize> = HashMap::with_capacity(merged.len());
    for (idx, r) in merged.iter().enumerate() {
        for k in r.keys() {
            if col_set.insert(k.clone()) {
                all_cols.push(k.clone());
            }
        }
        let key = pk_tuple_for_row(r, pk_cols, decimal_cols)?;
        if pk_index.insert(key, idx).is_some() {
            return Err(anyhow!(
                "existing dataset contains duplicate --pk key; rewrite without --pk to deduplicate first"
            ));
        }
    }
    let mut added_cols: Vec<String> = Vec::new();
    for inc in incoming {
        for (k, v) in &inc {
            if v.is_object() || v.is_array() {
                return Err(anyhow!(
                    "--pk merge only supports scalar columns; incoming column '{}' has a nested value. Rewrite without --pk instead.",
                    k
                ));
            }
        }
        let target_key = pk_tuple_for_row(&inc, pk_cols, decimal_cols)?;
        for k in inc.keys() {
            if col_set.insert(k.clone()) {
                all_cols.push(k.clone());
                if had_prev {
                    added_cols.push(k.clone());
                }
            }
        }
        if let Some(&pos) = pk_index.get(&target_key) {
            for (k, v) in inc {
                merged[pos].insert(k, v);
            }
        } else {
            let pos = merged.len();
            merged.push(inc);
            pk_index.insert(target_key, pos);
        }
    }
    let mut jsonl = Vec::new();
    for mut row in merged {
        for c in &all_cols {
            row.entry(c.clone()).or_insert(Value::Null);
        }
        if !decimal_cols.is_empty() {
            normalize_decimal_cells_for_jsonl(&mut row, decimal_cols);
        }
        let line = serde_json::to_vec(&row).expect("serialize merged row");
        jsonl.extend_from_slice(&line);
        jsonl.push(b'\n');
    }
    Ok((jsonl, added_cols))
}
