use crate::sql_guard::{
    arrow_cell_numeric_f64, arrow_cell_to_diff_token, arrow_cell_to_json,
};
use anyhow::{anyhow, Result};
use datafusion::parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

struct DiffSide {
    columns: Vec<String>,
    col_idx: HashMap<String, usize>,
    token_rows: Vec<Vec<String>>,
    numeric_cols: Vec<Vec<f64>>,
}

fn decode_parquet_for_diff(parquet_bytes: &[u8], max_rows: usize) -> Result<DiffSide> {
    let builder =
        ParquetRecordBatchReaderBuilder::try_new(bytes::Bytes::copy_from_slice(parquet_bytes))?;
    let schema = builder.schema().clone();
    let columns: Vec<String> = schema.fields().iter().map(|f| f.name().clone()).collect();
    let col_idx: HashMap<String, usize> = columns
        .iter()
        .enumerate()
        .map(|(i, c)| (c.clone(), i))
        .collect();
    let dtypes: Vec<_> = schema
        .fields()
        .iter()
        .map(|f| f.data_type().clone())
        .collect();
    let reader = builder.build()?;
    let mut token_rows = Vec::new();
    let mut numeric_cols = vec![Vec::new(); columns.len()];
    for batch_res in reader {
        let batch = batch_res?;
        for r in 0..batch.num_rows() {
            if token_rows.len() >= max_rows {
                return Ok(DiffSide {
                    columns,
                    col_idx,
                    token_rows,
                    numeric_cols,
                });
            }
            let mut row_tokens = Vec::with_capacity(columns.len());
            for (c, dt) in dtypes.iter().enumerate() {
                let col = batch.column(c);
                row_tokens.push(arrow_cell_to_diff_token(col, r));
                let json_cell = arrow_cell_to_json(col, r);
                if let Some(num) = arrow_cell_numeric_f64(dt, &json_cell) {
                    numeric_cols[c].push(num);
                }
            }
            token_rows.push(row_tokens);
        }
    }
    Ok(DiffSide {
        columns,
        col_idx,
        token_rows,
        numeric_cols,
    })
}

fn compute_numeric_shifts(
    common_columns: &[String],
    join_keys: &[String],
    left: &DiffSide,
    right: &DiffSide,
) -> Vec<Value> {
    let mut numeric_shifts = Vec::new();
    for col in common_columns {
        if join_keys.iter().any(|k| k == col) {
            continue;
        }
        let Some(&li) = left.col_idx.get(col) else {
            continue;
        };
        let Some(&ri) = right.col_idx.get(col) else {
            continue;
        };
        let l_vals = &left.numeric_cols[li];
        let r_vals = &right.numeric_cols[ri];
        if !l_vals.is_empty() && !r_vals.is_empty() {
            let l_mean = l_vals.iter().sum::<f64>() / (l_vals.len() as f64);
            let r_mean = r_vals.iter().sum::<f64>() / (r_vals.len() as f64);
            numeric_shifts.push(json!({
                "column": col,
                "left_mean": (l_mean * 1e6).round() / 1e6,
                "right_mean": (r_mean * 1e6).round() / 1e6,
                "delta_mean": ((r_mean - l_mean) * 1e6).round() / 1e6,
            }));
        }
    }
    numeric_shifts
}

fn index_rows_by_join_keys<'a>(
    side: &'a DiffSide,
    join_keys: &[String],
    side_label: &str,
) -> Result<BTreeMap<Vec<String>, &'a [String]>> {
    let key_indices: Vec<usize> = join_keys
        .iter()
        .map(|k| {
            side.col_idx
                .get(k)
                .copied()
                .ok_or_else(|| anyhow!("join key '{}' missing in {}", k, side_label))
        })
        .collect::<Result<_>>()?;
    let mut map = BTreeMap::new();
    for row in &side.token_rows {
        let key: Vec<String> = key_indices.iter().map(|&idx| row[idx].clone()).collect();
        if map.insert(key.clone(), row.as_slice()).is_some() {
            let raw_k = serde_json::to_string(&key).expect("serialize join key tuple");
            return Err(anyhow!(
                "duplicate join key {} in {} version for --on {:?}; keyed diff requires unique keys",
                raw_k,
                side_label,
                join_keys
            ));
        }
    }
    Ok(map)
}

fn compute_keyed_diff(
    join_keys: &[String],
    left_set: &HashSet<&str>,
    right_set: &HashSet<&str>,
    common_columns: &[String],
    left: &DiffSide,
    right: &DiffSide,
) -> Result<Value> {
    if join_keys.is_empty() {
        return Ok(Value::Null);
    }
    for k in join_keys {
        if !left_set.contains(k.as_str()) || !right_set.contains(k.as_str()) {
            return Err(anyhow!(
                "join key '{}' must exist in both left and right versions",
                k
            ));
        }
    }
    let common_pairs: Vec<(usize, usize)> = common_columns
        .iter()
        .map(|c| (left.col_idx[c], right.col_idx[c]))
        .collect();
    let l_map = index_rows_by_join_keys(left, join_keys, "left")?;
    let r_map = index_rows_by_join_keys(right, join_keys, "right")?;
    let mut added_keys = 0usize;
    let mut removed_keys = 0usize;
    let mut modified_keys = 0usize;
    let mut unchanged_keys = 0usize;
    for (k, r_row) in &r_map {
        match l_map.get(k) {
            None => added_keys += 1,
            Some(l_row) => {
                let changed = common_pairs.iter().any(|&(li, ri)| l_row[li] != r_row[ri]);
                if changed {
                    modified_keys += 1;
                } else {
                    unchanged_keys += 1;
                }
            }
        }
    }
    for k in l_map.keys() {
        if !r_map.contains_key(k) {
            removed_keys += 1;
        }
    }
    Ok(json!({
        "join_keys": join_keys,
        "added_keys": added_keys,
        "removed_keys": removed_keys,
        "modified_keys": modified_keys,
        "unchanged_keys": unchanged_keys,
    }))
}

/// Compute a deterministic CPU diff between two Parquet snapshots (schema delta, row count delta,
/// optional keyed row additions/removals/modifications, and numeric column mean shifts).
pub fn diff_parquet_bytes(
    left_bytes: &[u8],
    right_bytes: &[u8],
    join_keys: &[String],
) -> Result<Value> {
    diff_parquet_bytes_with_limit(left_bytes, right_bytes, join_keys, 500_000)
}

pub fn diff_parquet_bytes_with_limit(
    left_bytes: &[u8],
    right_bytes: &[u8],
    join_keys: &[String],
    max_rows: usize,
) -> Result<Value> {
    let cap = max_rows.clamp(1, 500_000);
    let left_total =
        ParquetRecordBatchReaderBuilder::try_new(bytes::Bytes::copy_from_slice(left_bytes))?
            .metadata()
            .file_metadata()
            .num_rows()
            .max(0) as usize;
    let right_total =
        ParquetRecordBatchReaderBuilder::try_new(bytes::Bytes::copy_from_slice(right_bytes))?
            .metadata()
            .file_metadata()
            .num_rows()
            .max(0) as usize;
    if left_total > cap || right_total > cap {
        return Err(anyhow!(
            "parquet diff exceeds maximum row limit of {} rows (left={}, right={})",
            cap,
            left_total,
            right_total
        ));
    }
    let left_side = decode_parquet_for_diff(left_bytes, cap)?;
    let right_side = decode_parquet_for_diff(right_bytes, cap)?;
    let left_set: HashSet<&str> = left_side.columns.iter().map(String::as_str).collect();
    let right_set: HashSet<&str> = right_side.columns.iter().map(String::as_str).collect();

    let added_columns: Vec<String> = right_side
        .columns
        .iter()
        .filter(|c| !left_set.contains(c.as_str()))
        .cloned()
        .collect();
    let removed_columns: Vec<String> = left_side
        .columns
        .iter()
        .filter(|c| !right_set.contains(c.as_str()))
        .cloned()
        .collect();
    let common_columns: Vec<String> = right_side
        .columns
        .iter()
        .filter(|c| left_set.contains(c.as_str()))
        .cloned()
        .collect();

    let numeric_shifts = compute_numeric_shifts(&common_columns, join_keys, &left_side, &right_side);
    let keyed_diff = compute_keyed_diff(
        join_keys,
        &left_set,
        &right_set,
        &common_columns,
        &left_side,
        &right_side,
    )?;

    Ok(json!({
        "left_rows": left_side.token_rows.len(),
        "right_rows": right_side.token_rows.len(),
        "row_delta": (right_side.token_rows.len() as i64) - (left_side.token_rows.len() as i64),
        "added_columns": added_columns,
        "removed_columns": removed_columns,
        "common_columns": common_columns,
        "keyed_diff": keyed_diff,
        "numeric_shifts": numeric_shifts,
    }))
}
